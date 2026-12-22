//! Audio input, as one stream of 16 kHz mono samples on the file's own clock.
//!
//! Symphonia reads the common formats first. On Windows, Media Foundation
//! takes whatever it leaves, which includes WMA. Every path downmixes to mono
//! by averaging the channels and uses the file's default audio track.

mod priming;
mod resample;
mod timeline;

use std::fmt;
use std::fs::File;
use std::io::{ErrorKind, Read, Seek, SeekFrom};
use std::num::{NonZeroU32, NonZeroU64};
use std::path::Path;

use symphonia::core::codecs::audio::well_known::{
    CODEC_ID_MP1, CODEC_ID_MP2, CODEC_ID_MP3, CODEC_ID_OPUS, CODEC_ID_VORBIS,
};
use symphonia::core::codecs::audio::{AudioCodecParameters, AudioDecoderOptions};
use symphonia::core::codecs::registry::CodecRegistry;
use symphonia::core::common::Tier;
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::{FormatOptions, FormatReader, TrackType};
use symphonia::core::io::{MediaSource, MediaSourceStream};
use symphonia::core::meta::MetadataOptions;
use symphonia::core::units::TimeBase;

use crate::priming::{Edits, Priming, dops_pre_skip, mp4_edits, opus_pre_skip};
use crate::resample::To16k;
pub use crate::timeline::Damage;
use crate::timeline::{Declared, Exactness, Origin, Step, Timeline, frames_to_ticks};
#[cfg(windows)]
use umayado_core::RATE;
use umayado_core::SamplePos;
#[cfg(windows)]
use windows::Win32::Foundation::RPC_E_CHANGED_MODE;
#[cfg(windows)]
use windows::Win32::Media::MediaFoundation::{
    IMFMediaBuffer, IMFMediaType, IMFSample, IMFSourceReader, MF_MT_AUDIO_NUM_CHANNELS,
    MF_MT_AUDIO_SAMPLES_PER_SECOND, MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE, MF_PD_DURATION,
    MF_SOURCE_READER_ALL_STREAMS, MF_SOURCE_READER_FIRST_AUDIO_STREAM,
    MF_SOURCE_READER_MEDIASOURCE, MF_SOURCE_READERF_ENDOFSTREAM, MF_SOURCE_READERF_STREAMTICK,
    MF_VERSION, MFAudioFormat_Float, MFCreateMediaType, MFCreateSourceReaderFromURL,
    MFMediaType_Audio, MFSTARTUP_FULL, MFStartup,
};
#[cfg(windows)]
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};

/// Why the audio could not be opened or read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DecodeError {
    /// The path names nothing readable.
    Missing,
    /// The file is not a format this program reads.
    Unreadable(String),
    /// The file has no audio track.
    NoAudioTrack,
    /// The audio track decodes to no samples.
    Empty {
        /// Whether the decoder lost audio on the way.
        damaged: bool,
    },
}

impl fmt::Display for DecodeError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Missing => formatter.write_str("ファイルが見つかりません"),
            Self::Unreadable(reason) => write!(formatter, "{reason}"),
            Self::NoAudioTrack => formatter.write_str("音声トラックがありません"),
            Self::Empty { .. } => formatter.write_str("音声が空です"),
        }
    }
}

impl std::error::Error for DecodeError {}

/// A readable stream of mono samples at 16 kHz, whatever the file's rate.
pub struct AudioSource {
    reader: Reader,
    timeline: Timeline,
    to_16k: Option<To16k>,
    frames: Vec<f32>,
    native: Vec<f32>,
    flushed: bool,
    duration: Option<SamplePos>,
    pending: Vec<f32>,
}

enum Reader {
    Symphonia(SymphoniaReader),
    #[cfg(windows)]
    MediaFoundation(MediaFoundationReader),
}

impl AudioSource {
    /// Opens `path` and reads until it gives its first sample.
    ///
    /// # Errors
    ///
    /// Returns [`DecodeError::Missing`] when the path is not a file,
    /// [`DecodeError::Unreadable`] when no reader understands it,
    /// [`DecodeError::NoAudioTrack`] when it holds no audio, and
    /// [`DecodeError::Empty`] when its audio track decodes to nothing.
    pub fn open(path: &Path) -> Result<Self, DecodeError> {
        if !path.exists() {
            return Err(DecodeError::Missing);
        }
        if !path.is_file() {
            return Err(DecodeError::Unreadable(String::from(
                "パスがファイルではありません",
            )));
        }
        let (reader, timeline, duration) = match SymphoniaReader::open(path) {
            Ok(opened) => opened,
            Err(failure) => fallback(path, failure)?,
        };
        let mut source = Self {
            reader,
            timeline,
            to_16k: None,
            frames: Vec::new(),
            native: Vec::new(),
            flushed: false,
            duration,
            pending: Vec::new(),
        };
        let mut pending = Vec::new();
        if !source.read(&mut pending)? {
            return Err(DecodeError::Empty {
                damaged: source.damage().is_some(),
            });
        }
        source.pending = pending;
        Ok(source)
    }

    /// The file's length on the 16 kHz timeline, when its header says.
    #[must_use]
    pub fn duration(&self) -> Option<SamplePos> {
        self.duration
    }

    /// What the decoder had to skip so far.
    #[must_use]
    pub fn damage(&self) -> Option<Damage> {
        self.timeline.damage()
    }

    /// Appends the next 16 kHz mono samples to `out`.
    ///
    /// Returns `false` at the end of the stream, after appending everything it
    /// owed. A packet that fails to decode is skipped and counted; a truncated
    /// tail ends the stream.
    ///
    /// # Errors
    ///
    /// Returns an error when the stream is damaged before it gave any audio.
    pub fn read(&mut self, out: &mut Vec<f32>) -> Result<bool, DecodeError> {
        if !self.pending.is_empty() {
            out.append(&mut self.pending);
            return Ok(true);
        }
        let before = out.len();
        loop {
            self.native.clear();
            if self.timeline.drain(&mut self.native) {
                let stage = stage(&mut self.to_16k, self.timeline.rate())?;
                stage
                    .push(&self.native, out)
                    .map_err(DecodeError::Unreadable)?;
                if out.len() > before {
                    return Ok(true);
                }
                continue;
            }
            if self.timeline.ended() {
                if !self.flushed {
                    self.flushed = true;
                    if let Some(stage) = &mut self.to_16k {
                        stage.finish(out).map_err(DecodeError::Unreadable)?;
                    }
                }
                return Ok(out.len() > before);
            }
            self.frames.clear();
            let step = self.reader.next(&mut self.frames);
            self.timeline
                .take(step, &self.frames)
                .map_err(DecodeError::Unreadable)?;
        }
    }
}

fn stage(to_16k: &mut Option<To16k>, rate: Option<u32>) -> Result<&mut To16k, DecodeError> {
    if let Some(stage) = to_16k {
        return Ok(stage);
    }
    let rate = rate
        .ok_or_else(|| DecodeError::Unreadable(String::from("音声の標本化周波数が分かりません")))?;
    Ok(to_16k.insert(To16k::new(rate).map_err(DecodeError::Unreadable)?))
}

type Opened = (Reader, Timeline, Option<SamplePos>);

#[cfg(windows)]
fn fallback(path: &Path, symphonia: Failure) -> Result<Opened, DecodeError> {
    MediaFoundationReader::open(path).map_err(|failure| classify(Some(symphonia), Some(failure)))
}

#[cfg(not(windows))]
fn fallback(_path: &Path, symphonia: Failure) -> Result<Opened, DecodeError> {
    Err(classify(Some(symphonia), None))
}

#[derive(Clone, Debug)]
enum Failure {
    NoAudioTrack,
    Other(String),
}

fn classify(symphonia: Option<Failure>, media_foundation: Option<Failure>) -> DecodeError {
    let mut reasons: Vec<String> = Vec::new();
    let mut no_audio = false;
    for failure in [symphonia, media_foundation].into_iter().flatten() {
        match failure {
            Failure::NoAudioTrack => no_audio = true,
            Failure::Other(reason) => reasons.push(reason),
        }
    }
    if no_audio {
        return DecodeError::NoAudioTrack;
    }
    if reasons.is_empty() {
        return DecodeError::Unreadable(String::from("音声を読む方法が見つかりません"));
    }
    DecodeError::Unreadable(reasons.join(" / "))
}

impl Reader {
    fn next(&mut self, frames: &mut Vec<f32>) -> Step {
        match self {
            Self::Symphonia(reader) => reader.next(frames),
            #[cfg(windows)]
            Self::MediaFoundation(reader) => reader.next(frames),
        }
    }
}

/// Milliseconds a Symphonia stream may fall short of its exact declared length
/// before it counts as cut, which covers encoder padding.
const SYMPHONIA_SLACK_MS: u32 = 20;

/// Milliseconds a Media Foundation stream may fall short of the length its
/// source declares before it counts as cut. Its decoders keep back the last
/// block, as an intact WMA ends 45 ms early, and the slack covers a block of
/// 4096 frames at 44.1 kHz.
#[cfg(windows)]
const MEDIA_FOUNDATION_SLACK_MS: u32 = 100;

/// Whether a container's declared frame count is exact.
///
/// An MPEG audio stream has an exact count only when its first frame carries a
/// Xing/Info or VBRI tag with one. Without a tag its reader estimates the
/// count from the file's size, which an intact file can fall short of.
fn declares_exactly(short_name: &str, declared: u64, tagged: Option<u64>) -> bool {
    !is_mpeg_audio(short_name) || tagged == Some(declared)
}

fn is_mpeg_audio(short_name: &str) -> bool {
    matches!(short_name, "mp1" | "mp2" | "mp3")
}

/// The frame count an MPEG audio file states in its first frame's Xing/Info or
/// VBRI tag, and `None` for any other file or when there is no tag.
///
/// The MPEG audio reader falls back to estimating the count from the file's
/// size, and estimates only from a source that can seek. Told the source
/// cannot, it reports a count only when a tag carried one.
fn tagged_frames(short_name: &str, path: &Path) -> Option<u64> {
    if !is_mpeg_audio(short_name) {
        return None;
    }
    let file = File::open(path).ok()?;
    let stream = MediaSourceStream::new(Box::new(Unseekable(file)), Default::default());
    let format = symphonia::default::get_probe()
        .probe(
            &Hint::new(),
            stream,
            FormatOptions::default(),
            MetadataOptions::default(),
        )
        .ok()?;
    format.default_track(TrackType::Audio)?.num_frames
}

/// A file that says it cannot seek, so a reader that would guess a length from
/// the file's size gives none instead.
struct Unseekable(File);

impl Read for Unseekable {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        self.0.read(buffer)
    }
}

impl Seek for Unseekable {
    fn seek(&mut self, position: SeekFrom) -> std::io::Result<u64> {
        self.0.seek(position)
    }
}

impl MediaSource for Unseekable {
    fn is_seekable(&self) -> bool {
        false
    }

    fn byte_len(&self) -> Option<u64> {
        self.0.metadata().ok().map(|metadata| metadata.len())
    }
}

struct SymphoniaReader {
    format: Box<dyn FormatReader>,
    decoder: Box<dyn symphonia::core::codecs::audio::AudioDecoder>,
    track_id: u32,
    interleaved: Vec<f32>,
    time_base: Option<TimeBase>,
    /// The rate the track's codec parameters give, which a packet that fails
    /// to decode only has as a stated length.
    rate: Option<u32>,
    priming: Priming,
}

impl SymphoniaReader {
    fn open(path: &Path) -> Result<Opened, Failure> {
        let mut codecs = CodecRegistry::new();
        symphonia::default::register_enabled_codecs(&mut codecs);
        codecs.register_audio_decoder_at_tier::<symphonia_opus::OpusDecoder>(Tier::Fallback);

        let file = File::open(path).map_err(|error| Failure::Other(format!("{error}")))?;
        let stream = MediaSourceStream::new(Box::new(file), Default::default());
        let format = symphonia::default::get_probe()
            .probe(
                &Hint::new(),
                stream,
                FormatOptions::default(),
                MetadataOptions::default(),
            )
            .map_err(|error| Failure::Other(format!("{error}")))?;

        let track = format
            .default_track(TrackType::Audio)
            .ok_or(Failure::NoAudioTrack)?;
        let track_id = track.id;
        let num_frames = track.num_frames;
        let time_base = track.time_base;
        let start_ts = track.start_ts.get();
        let delay = track.delay;
        let codec_params = track
            .codec_params
            .clone()
            .ok_or_else(|| Failure::Other(String::from("音声の形式情報がありません")))?;
        let audio = codec_params.audio().ok_or(Failure::NoAudioTrack)?.clone();
        let rate = audio.sample_rate.filter(|rate| *rate > 0);
        let short_name = format.format_info().short_name;
        let edits = edit_list(short_name, path, track_id, rate.unwrap_or(0));
        let priming = priming(&audio, short_name, delay, edits);
        // Where the audio's first sample sits: the track's start plus the
        // priming that plays before it. A packet that fails to decode before
        // any audio plays is paid back from here.
        let origin = Origin {
            at: origin_at(start_ts, priming.left(), time_base, rate),
            silence: edits.silence,
        };
        // A count that includes the priming, as an MP4 track's or an Ogg Opus
        // stream's does, is longer than the audio that plays.
        let num_frames = num_frames.map(|frames| frames.saturating_sub(priming.left()));
        let duration = num_frames
            .and_then(|frames| rate.map(|rate| output_length(frames, edits.silence, rate)));
        let tagged = tagged_frames(short_name, path);
        let declared = num_frames.map(|frames| Declared {
            frames,
            exact: if declares_exactly(short_name, frames, tagged) {
                Exactness::Exact {
                    slack_ms: SYMPHONIA_SLACK_MS,
                }
            } else {
                Exactness::Estimated
            },
        });
        let decoder = codecs
            .make_audio_decoder(&audio, &AudioDecoderOptions::default())
            .map_err(|error| Failure::Other(format!("{error}")))?;

        let reader = Self {
            format,
            decoder,
            track_id,
            interleaved: Vec::new(),
            time_base,
            rate,
            priming,
        };
        let timeline = Timeline::new(time_base, rate, declared, origin);
        Ok((Reader::Symphonia(reader), timeline, duration))
    }

    fn next(&mut self, frames: &mut Vec<f32>) -> Step {
        let packet = match self.format.next_packet() {
            Ok(Some(packet)) => packet,
            Ok(None) => return Step::End,
            Err(error) => return failed_step(error),
        };
        if packet.track_id != self.track_id {
            return Step::Skip;
        }
        let buffer = match self.decoder.decode(&packet) {
            Ok(buffer) => buffer,
            Err(error) => {
                // The priming that packet would have dropped went with it, so
                // the packet after it must not drop those samples again.
                self.priming
                    .loses(packet.dur.get(), self.time_base, self.rate);
                return failed_step(error);
            }
        };
        let channels = buffer.spec().channels().count();
        if channels == 0 {
            return Step::Skip;
        }
        let Some(rate) = NonZeroU32::new(buffer.spec().rate()) else {
            return Step::Lost;
        };
        self.interleaved.clear();
        buffer.copy_to_vec_interleaved(&mut self.interleaved);
        let divisor = channels as f32;
        frames.extend(
            self.interleaved
                .chunks_exact(channels)
                .map(|frame| frame.iter().sum::<f32>() / divisor),
        );
        let trimmed = self.priming.apply(
            frames,
            packet.pts.get(),
            NonZeroU64::new(packet.dur.get()),
            self.time_base,
            rate,
        );
        Step::Audio {
            pts: trimmed.start,
            dur: trimmed.length,
            rate: rate.get(),
        }
    }
}

/// The length the output runs to, from the frames of the file that hold
/// audio: those frames and the silence an edit list plays in front of them,
/// which the output holds and the file's own count does not.
///
/// The priming is already off the count the caller passes.
fn output_length(frames: u64, silence: u64, rate: u32) -> SamplePos {
    SamplePos::from_frames(frames.saturating_add(silence), rate)
}

/// Where the audio's first sample sits: the track's start plus the priming
/// that plays before it, and never before the start of the file.
///
/// The priming is not audio, so a track that starts at zero still starts its
/// audio after the priming. A track whose first packet is timed before zero by
/// the priming itself starts at zero, which is why the two are added on their
/// own signs and only the sum is floored.
fn origin_at(start_ts: i64, priming: u64, time_base: Option<TimeBase>, rate: Option<u32>) -> i64 {
    let ticks = match (time_base, rate.and_then(NonZeroU32::new)) {
        (Some(time_base), Some(rate)) => frames_to_ticks(priming, time_base, rate),
        _ => 0,
    };
    start_ts.saturating_add(ticks).max(0)
}

fn priming(
    audio: &AudioCodecParameters,
    short_name: &str,
    delay: Option<u32>,
    edits: Edits,
) -> Priming {
    let codec = audio.codec;
    if [CODEC_ID_MP1, CODEC_ID_MP2, CODEC_ID_MP3, CODEC_ID_VORBIS].contains(&codec) {
        return Priming::ByDecoder;
    }
    let rate = audio.sample_rate.unwrap_or(0);
    let left = if codec == CODEC_ID_OPUS {
        let header = audio.extra_data.as_deref();
        let pre_skip = delay.map(u64::from).or_else(|| {
            header.and_then(|header| match short_name {
                "isomp4" => dops_pre_skip(header),
                _ => opus_pre_skip(header),
            })
        });
        pre_skip.map_or(edits.priming, |frames| frames * u64::from(rate) / 48_000)
    } else {
        edits.priming
    };
    Priming::Here { left }
}

/// The edit list of the track named here, which only an MP4 has.
fn edit_list(short_name: &str, path: &Path, track_id: u32, rate: u32) -> Edits {
    if short_name != "isomp4" {
        return Edits::default();
    }
    moov(path)
        .and_then(|moov| mp4_edits(&moov, track_id, rate))
        .unwrap_or_default()
}

fn moov(path: &Path) -> Option<Vec<u8>> {
    const LARGEST: u64 = 64 << 20;
    let mut file = File::open(path).ok()?;
    let length = file.metadata().ok()?.len();
    let mut at = 0_u64;
    while at + 8 <= length {
        file.seek(SeekFrom::Start(at)).ok()?;
        let mut header = [0_u8; 16];
        file.read_exact(&mut header[..8]).ok()?;
        let mut size = u64::from(u32::from_be_bytes([
            header[0], header[1], header[2], header[3],
        ]));
        let mut skip = 8_u64;
        if size == 1 {
            file.read_exact(&mut header[8..]).ok()?;
            size = u64::from_be_bytes(header[8..].try_into().ok()?);
            skip = 16;
        } else if size == 0 {
            size = length - at;
        }
        if size < skip {
            return None;
        }
        if &header[4..8] == b"moov" {
            let body = size - skip;
            if body > LARGEST {
                return None;
            }
            let mut bytes = vec![0_u8; usize::try_from(body).ok()?];
            file.read_exact(&mut bytes).ok()?;
            return Some(bytes);
        }
        at = at.checked_add(size)?;
    }
    None
}

fn failed_step(error: SymphoniaError) -> Step {
    match error {
        SymphoniaError::DecodeError(_) => Step::Lost,
        SymphoniaError::IoError(error) if error.kind() == ErrorKind::UnexpectedEof => {
            Step::Truncated
        }
        error => Step::Failed(format!("{error}")),
    }
}

#[cfg(windows)]
struct MediaFoundationReader {
    reader: IMFSourceReader,
    channels: usize,
    rate: u32,
    ended: bool,
    // Releases the reader before COM goes down.
    _com: ComGuard,
}

#[cfg(windows)]
impl MediaFoundationReader {
    fn open(path: &Path) -> Result<Opened, Failure> {
        let com = ComGuard::new()?;
        startup()?;
        let url = windows::core::HSTRING::from(path);
        // SAFETY: `url` is a live wide string for the call, and Media
        // Foundation has started on this thread.
        let reader = unsafe { MFCreateSourceReaderFromURL(&url, None) }
            .map_err(|error| Failure::Other(format!("Media Foundation: {error}")))?;

        let mut audio_tracks = 0_u32;
        let mut streams = 0_u32;
        while streams < 256 {
            // SAFETY: `reader` is a live source reader and index 0 asks for
            // the stream's first native media type.
            let Ok(media_type) = (unsafe { reader.GetNativeMediaType(streams, 0) }) else {
                break;
            };
            if is_audio(&media_type) {
                audio_tracks += 1;
            }
            streams += 1;
        }
        if audio_tracks == 0 {
            return Err(Failure::NoAudioTrack);
        }

        let first_audio = MF_SOURCE_READER_FIRST_AUDIO_STREAM.0 as u32;
        // SAFETY: `reader` is a live source reader and each call gets the
        // stream index the API documents for it.
        unsafe {
            reader
                .SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false)
                .map_err(mf)?;
            reader.SetStreamSelection(first_audio, true).map_err(mf)?;
        }
        // SAFETY: Media Foundation is started and makes one owned, empty
        // media type.
        let wanted = unsafe { MFCreateMediaType() }.map_err(mf)?;
        // SAFETY: the media type is a live empty object this code owns.
        unsafe {
            wanted
                .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)
                .map_err(mf)?;
            wanted
                .SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_Float)
                .map_err(mf)?;
            reader
                .SetCurrentMediaType(first_audio, None, &wanted)
                .map_err(mf)?;
        }
        // SAFETY: `reader` is live and `first_audio` names its selected stream.
        let current = unsafe { reader.GetCurrentMediaType(first_audio) }.map_err(mf)?;
        // SAFETY: `current` is the live media type of that stream.
        let rate = unsafe { current.GetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND) }.map_err(mf)?;
        // SAFETY: as above, the channel count of the same media type.
        let channels = unsafe { current.GetUINT32(&MF_MT_AUDIO_NUM_CHANNELS) }.map_err(mf)?;
        if rate == 0 || channels == 0 {
            return Err(Failure::Other(String::from(
                "Media Foundation: 音声の形式が不正です",
            )));
        }
        // Media Foundation stamps audio in hundred-nanosecond units.
        let time_base = TimeBase::try_new(1, 10_000_000).ok_or_else(|| {
            Failure::Other(String::from("Media Foundation: 時間の単位を作れません"))
        })?;
        let reader = Self {
            reader,
            channels: channels as usize,
            rate,
            ended: false,
            _com: com,
        };
        let declared =
            declared_frames(&reader.reader, rate, streams, audio_tracks).map(|frames| Declared {
                frames,
                exact: Exactness::Exact {
                    slack_ms: MEDIA_FOUNDATION_SLACK_MS,
                },
            });
        let duration = declared.map(|declared| SamplePos::from_frames(declared.frames, rate));
        let timeline = Timeline::new(Some(time_base), Some(rate), declared, Origin::default());
        Ok((Reader::MediaFoundation(reader), timeline, duration))
    }

    fn seek(&mut self, seconds: f64) -> Result<(), Failure> {
        use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
        use windows::Win32::System::Variant::VT_I8;
        let ticks = seconds.max(0.0) * 10_000_000.0;
        let units = if ticks.is_finite() { ticks as i64 } else { 0 };
        let mut value = PROPVARIANT::default();
        // SAFETY: `value` is a live PROPVARIANT whose VT_I8 payload is set
        // before the call and cleared on drop.
        unsafe {
            let inner = &mut *value.Anonymous.Anonymous;
            inner.vt = VT_I8;
            inner.Anonymous.hVal = units;
            let format = windows::core::GUID::default();
            self.reader
                .SetCurrentPosition(&format, &value)
                .map_err(mf)?;
        }
        self.ended = false;
        Ok(())
    }

    fn next(&mut self, frames: &mut Vec<f32>) -> Step {
        if self.ended {
            return Step::End;
        }
        let mut flags = 0_u32;
        let mut timestamp = 0_i64;
        let mut sample: Option<IMFSample> = None;
        // SAFETY: `reader` is a live source reader, and the out-parameters
        // point at locals that outlive the call.
        let read = unsafe {
            self.reader.ReadSample(
                MF_SOURCE_READER_FIRST_AUDIO_STREAM.0 as u32,
                0,
                None,
                Some(&mut flags),
                Some(&mut timestamp),
                Some(&mut sample),
            )
        };
        if let Err(error) = read {
            return Step::Failed(format!("Media Foundation: {error}"));
        }
        if (flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32) != 0 {
            self.ended = true;
        }
        let Some(sample) = sample else {
            if (flags & MF_SOURCE_READERF_STREAMTICK.0 as u32) != 0 {
                // Media Foundation marks a gap in the stream this way, and
                // gives the time it resumes at, so the clock walks to it.
                return Step::Resume { pts: timestamp };
            }
            return if self.ended { Step::End } else { Step::Skip };
        };
        let Some(bytes) = sample_bytes(&sample) else {
            return Step::Lost;
        };
        let divisor = self.channels as f32;
        let mut sum = 0.0_f32;
        let mut in_frame = 0_usize;
        for word in bytes.chunks_exact(4) {
            sum += f32::from_le_bytes([word[0], word[1], word[2], word[3]]);
            in_frame += 1;
            if in_frame == self.channels {
                frames.push(sum / divisor);
                sum = 0.0;
                in_frame = 0;
            }
        }
        if frames.is_empty() {
            return Step::Skip;
        }
        Step::Audio {
            pts: timestamp,
            dur: None,
            rate: self.rate,
        }
    }
}

/// The audio's length in frames, from the presentation's length when that
/// length is the audio's own.
///
/// `MF_PD_DURATION` is how long the whole presentation runs, video included.
/// It measures the audio only when the file holds one stream and that stream
/// is the audio; any other file's length says nothing about where its audio
/// ends, so the length stays unknown rather than reporting a cut tail.
#[cfg_attr(
    all(not(windows), not(test)),
    expect(
        dead_code,
        reason = "only Media Foundation states a presentation length"
    )
)]
fn audio_frames(
    streams: u32,
    audio_streams: u32,
    presentation: Option<u64>,
    rate: u32,
) -> Option<u64> {
    if streams != 1 || audio_streams != 1 {
        return None;
    }
    let units = presentation?;
    let frames = (u128::from(units) * u128::from(rate) + 5_000_000) / 10_000_000;
    u64::try_from(frames).ok().filter(|frames| *frames > 0)
}

#[cfg(windows)]
fn declared_frames(
    reader: &IMFSourceReader,
    rate: u32,
    streams: u32,
    audio_streams: u32,
) -> Option<u64> {
    // SAFETY: `reader` is a live source reader, and the attribute is read
    // from its media source into a value this code owns.
    let value = unsafe {
        reader.GetPresentationAttribute(MF_SOURCE_READER_MEDIASOURCE.0 as u32, &MF_PD_DURATION)
    }
    .ok();
    let units = value.and_then(|value| u64::try_from(&value).ok());
    audio_frames(streams, audio_streams, units, rate)
}

#[cfg(windows)]
fn sample_bytes(sample: &IMFSample) -> Option<Vec<u8>> {
    // SAFETY: `sample` is a live sample, and the buffer it gives is owned here.
    let buffer: IMFMediaBuffer = unsafe { sample.ConvertToContiguousBuffer() }.ok()?;
    let mut data: *mut u8 = std::ptr::null_mut();
    let mut length = 0_u32;
    // SAFETY: `buffer` is a live media buffer; the call owns the lock it
    // takes and writes one pointer and one length the caller must unlock.
    let locked = unsafe { buffer.Lock(&mut data, None, Some(&mut length)) };
    if locked.is_err() || data.is_null() || length == 0 {
        if locked.is_ok() {
            // SAFETY: this unlocks the successful Lock above, exactly once.
            unsafe { buffer.Unlock() }.ok()?;
        }
        return None;
    }
    // SAFETY: `data` points at `length` bytes of the buffer that stay valid
    // until Unlock, and they are copied before either goes away.
    let bytes = unsafe { std::slice::from_raw_parts(data, length as usize) }.to_vec();
    // SAFETY: matches the successful Lock above, after the copy.
    unsafe { buffer.Unlock() }.ok()?;
    Some(bytes)
}

#[cfg(windows)]
fn is_audio(media_type: &IMFMediaType) -> bool {
    // SAFETY: `media_type` is a live media type.
    unsafe { media_type.GetMajorType() }.is_ok_and(|major| major == MFMediaType_Audio)
}

#[cfg(windows)]
fn mf(error: windows::core::Error) -> Failure {
    Failure::Other(format!("Media Foundation: {error}"))
}

#[cfg(windows)]
fn startup() -> Result<(), Failure> {
    static READY: std::sync::OnceLock<Result<(), String>> = std::sync::OnceLock::new();
    let started = READY.get_or_init(|| {
        // SAFETY: COM is initialized on this thread by `ComGuard` before this
        // call, which is the order Media Foundation requires.
        unsafe { MFStartup(MF_VERSION, MFSTARTUP_FULL) }
            .map_err(|error| format!("Media Foundation: {error}"))
    });
    started.clone().map_err(Failure::Other)
}

#[cfg(windows)]
struct ComGuard {
    owner: bool,
}

#[cfg(windows)]
impl ComGuard {
    fn new() -> Result<Self, Failure> {
        // SAFETY: COM is initialized once per thread here and uninitialized in
        // `Drop`; a second call on the same thread is allowed.
        let result = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        if result == RPC_E_CHANGED_MODE {
            // COM is already up on this thread in the other apartment, which
            // Media Foundation accepts; that initialization is not ours to undo.
            return Ok(Self { owner: false });
        }
        result
            .ok()
            .map_err(|error| Failure::Other(format!("COM: {error}")))?;
        Ok(Self { owner: true })
    }
}

#[cfg(windows)]
impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.owner {
            // SAFETY: balances the successful CoInitializeEx in `new`.
            unsafe { CoUninitialize() };
        }
    }
}

#[cfg(windows)]
const OFFSET_READ_SAMPLES: usize = 26_400;

#[cfg(windows)]
const OFFSET_SEEK_SAMPLES: [usize; 6] = [78_400, 12_800, 41_600, 320_000, 960_000, 2_880_000];

#[cfg(windows)]
pub fn playback_clock_offset(path: &Path) -> Result<i64, DecodeError> {
    if SymphoniaReader::open(path).is_err() {
        return Ok(0);
    }
    let Ok(mut source) = AudioSource::open(path) else {
        return Ok(0);
    };
    let mut reference = Vec::new();
    let mut ended = false;
    for &at_samples in &OFFSET_SEEK_SAMPLES {
        let end = at_samples + OFFSET_READ_SAMPLES;
        while !ended && reference.len() < end {
            match source.read(&mut reference) {
                Ok(more) => ended = !more,
                Err(_) => return Ok(0),
            }
        }
        let Some(reference_after) = reference.get(at_samples..end) else {
            continue;
        };
        let at_sec = at_samples as f64 / f64::from(RATE);
        let Some(media) = media_after_seek(path, at_sec) else {
            continue;
        };
        if let Some(offset) = correlate_offset(reference_after, &media) {
            return Ok(offset);
        }
    }
    Ok(0)
}

#[cfg(not(windows))]
pub fn playback_clock_offset(_path: &Path) -> Result<i64, DecodeError> {
    Ok(0)
}

#[cfg(windows)]
fn media_after_seek(path: &Path, at_sec: f64) -> Option<Vec<f32>> {
    let (reader, _timeline, _duration) = MediaFoundationReader::open(path).ok()?;
    let Reader::MediaFoundation(mut reader) = reader else {
        return None;
    };
    let rate = reader.rate.max(1);
    reader.seek(at_sec).ok()?;
    let target_sec = at_sec + OFFSET_READ_SAMPLES as f64 / f64::from(RATE) + 0.1;
    let mut native = Vec::new();
    let mut frames = Vec::new();
    let mut cursor = at_sec;
    while cursor < target_sec {
        frames.clear();
        match reader.next(&mut frames) {
            Step::Audio {
                pts,
                rate: chunk_rate,
                ..
            } => {
                if frames.is_empty() {
                    continue;
                }
                let chunk_rate = chunk_rate.max(1);
                let pts_sec = pts as f64 / 10_000_000.0;
                let frames_len = frames.len();
                let chunk_sec = frames_len as f64 / f64::from(chunk_rate);
                if pts_sec + chunk_sec <= at_sec {
                    continue;
                }
                if (pts_sec - cursor).abs() > 0.5 {
                    return None;
                }
                if pts_sec > cursor {
                    let gap = ((pts_sec - cursor) * f64::from(chunk_rate))
                        .round()
                        .max(0.0) as usize;
                    native.resize(native.len() + gap, 0.0);
                    cursor = pts_sec;
                }
                let skip = if pts_sec < cursor {
                    ((cursor - pts_sec) * f64::from(chunk_rate))
                        .round()
                        .max(0.0) as usize
                } else {
                    0
                };
                if skip >= frames_len {
                    continue;
                }
                native.extend_from_slice(&frames[skip..]);
                cursor = cursor.max(pts_sec) + (frames_len - skip) as f64 / f64::from(chunk_rate);
            }
            Step::End | Step::Truncated | Step::Failed(_) => break,
            Step::Resume { .. } => return None,
            Step::Lost | Step::Skip => {}
        }
    }
    if native.is_empty() {
        return None;
    }
    let mut stage = To16k::new(rate).ok()?;
    let mut resampled = Vec::new();
    stage.push(&native, &mut resampled).ok()?;
    stage.finish(&mut resampled).ok()?;
    Some(resampled)
}

#[cfg(windows)]
fn average_down(samples: &[f32], factor: usize) -> Vec<f32> {
    samples
        .chunks_exact(factor)
        .map(|chunk| chunk.iter().sum::<f32>() / factor as f32)
        .collect()
}

#[cfg(windows)]
fn mean_square(samples: &[f32]) -> f64 {
    if samples.is_empty() {
        return 0.0;
    }
    let sum: f64 = samples.iter().map(|&s| f64::from(s) * f64::from(s)).sum();
    sum / samples.len() as f64
}

#[cfg(windows)]
fn normalized_correlation(reference: &[f32], media: &[f32]) -> f64 {
    let mut dot = 0.0f64;
    let mut er = 0.0f64;
    let mut em = 0.0f64;
    for (&a, &b) in reference.iter().zip(media) {
        let a = f64::from(a);
        let b = f64::from(b);
        dot += a * b;
        er += a * a;
        em += b * b;
    }
    dot / (er * em).sqrt().max(1e-12)
}

#[cfg(windows)]
fn correlate_offset(reference: &[f32], media: &[f32]) -> Option<i64> {
    const FACTOR: usize = 4;
    const MIN_CORRELATION: f64 = 0.5;
    const PEAK_HALF_WIDTH: usize = 8;
    const RIVAL_RATIO: f64 = 0.95;
    let rate4 = RATE as usize / FACTOR;
    let max_lag = (rate4 / 4) as isize;
    let window = rate4;
    let reference4 = average_down(reference, FACTOR);
    let media4 = average_down(media, FACTOR);
    let coverage = reference4.len().min(media4.len());
    if coverage < window + 2 * max_lag as usize {
        return None;
    }
    let max_start = coverage - window - max_lag as usize;
    let mut best_start = max_lag as usize;
    let mut best_energy = 0.0f64;
    let mut start = max_lag as usize;
    while start <= max_start {
        let energy = mean_square(&reference4[start..start + window]);
        if energy > best_energy {
            best_energy = energy;
            best_start = start;
        }
        let step = (window / 2).max(1);
        start += step;
    }
    if best_energy < 1e-8 {
        return None;
    }
    let reference_window = &reference4[best_start..best_start + window];
    let mut best = (0isize, -2.0f64);
    let mut scores = Vec::new();
    for lag in -max_lag..=max_lag {
        let base = best_start as isize - lag;
        if base < 0 || base as usize + window > media4.len() {
            continue;
        }
        let corr = normalized_correlation(
            reference_window,
            &media4[base as usize..base as usize + window],
        );
        scores.push((lag, corr));
        if corr > best.1 {
            best = (lag, corr);
        }
    }
    if best.1 < MIN_CORRELATION {
        return None;
    }
    let rivalled = scores
        .iter()
        .any(|&(lag, corr)| lag.abs_diff(best.0) > PEAK_HALF_WIDTH && corr >= best.1 * RIVAL_RATIO);
    if rivalled {
        return None;
    }
    let coarse = best.0 * FACTOR as isize;
    let rstart = best_start * FACTOR;
    let win = window * FACTOR;
    if rstart + win > reference.len() {
        return None;
    }
    let reference_window = &reference[rstart..rstart + win];
    let mut refined = (coarse, -2.0f64);
    for lag in coarse - FACTOR as isize..=coarse + FACTOR as isize {
        let base = rstart as isize - lag;
        if base < 0 || base as usize + win > media.len() {
            continue;
        }
        let corr =
            normalized_correlation(reference_window, &media[base as usize..base as usize + win]);
        if corr > refined.1 {
            refined = (lag, corr);
        }
    }
    (refined.1 >= MIN_CORRELATION).then_some(refined.0 as i64)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The time base a reader gives for the track it reads.
    fn base(numer: u32, denom: u32) -> Option<TimeBase> {
        TimeBase::try_new(numer, denom)
    }

    #[test]
    fn a_track_that_starts_at_its_priming_starts_its_audio_at_zero() {
        // An Opus stream whose first packet is timed before zero by its own
        // pre-skip. The audio starts at zero, not at the priming again.
        assert_eq!(origin_at(-312, 312, base(1, 48_000), Some(48_000)), 0);
        // A track that starts at zero starts its audio after the priming,
        // which an MP4 edit list or an Ogg Opus header states.
        assert_eq!(origin_at(0, 312, base(1, 48_000), Some(48_000)), 312);
        // A first packet timed further before zero than the priming is still
        // no earlier than the file.
        assert_eq!(origin_at(-5_000, 312, base(1, 48_000), Some(48_000)), 0);
        // A stream that gives no time base has no priming to place.
        assert_eq!(origin_at(0, 312, None, Some(48_000)), 0);
        assert_eq!(origin_at(0, 312, base(1, 48_000), None), 0);
    }

    #[test]
    fn the_output_length_includes_the_silence_before_the_audio() {
        // A two-second track at 16 kHz that an edit list starts after a second
        // of silence: the output runs for three seconds.
        assert_eq!(
            output_length(32_000, 16_000, 16_000),
            SamplePos::new(48_000)
        );
        // The priming is already off the frames the caller passes, and it must
        // come off once: the length carries the frames and the silence only.
        assert_eq!(
            output_length(30_400, 16_000, 16_000),
            SamplePos::new(46_400)
        );
    }

    #[test]
    fn a_presentation_length_is_the_audio_length_only_when_audio_is_all_there_is() {
        // A tenth of a second, in the hundred-nanosecond units Media
        // Foundation counts in, is 4410 frames at 44.1 kHz.
        assert_eq!(audio_frames(1, 1, Some(1_000_000), 44_100), Some(4_410));
        // Audio beside a video stream: the presentation runs longer than the
        // audio does, so its length is not the audio's.
        assert_eq!(audio_frames(2, 1, Some(10_000_000), 44_100), None);
        assert_eq!(audio_frames(3, 2, Some(10_000_000), 44_100), None);
        assert_eq!(audio_frames(1, 1, None, 44_100), None);
        assert_eq!(audio_frames(1, 1, Some(0), 44_100), None);
    }

    #[cfg(windows)]
    fn noise_samples(len: usize) -> Vec<f32> {
        noise_samples_from(len, 0x1234_5678)
    }

    #[cfg(windows)]
    fn noise_samples_from(len: usize, seed: u32) -> Vec<f32> {
        let mut state = seed;
        (0..len)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                (state as f32 / u32::MAX as f32 - 0.5) * 0.6
            })
            .collect()
    }

    #[cfg(windows)]
    fn shifted_media(reference: &[f32], shift: i64) -> Vec<f32> {
        let mut media = vec![0.0_f32; reference.len()];
        if shift >= 0 {
            let shift = shift as usize;
            media[..reference.len() - shift].copy_from_slice(&reference[shift..]);
        } else {
            let shift = (-shift) as usize;
            media[shift..].copy_from_slice(&reference[..reference.len() - shift]);
        }
        media
    }

    #[cfg(windows)]
    #[test]
    #[cfg_attr(miri, ignore = "a correlation per lag is too slow under Miri")]
    fn a_known_shift_comes_back_from_the_transcript_side() {
        let reference = noise_samples(RATE as usize * 3);
        for shift in [0_i64, 500, -700, 1_234] {
            let media = shifted_media(&reference, shift);
            assert_eq!(
                correlate_offset(&reference, &media),
                Some(shift),
                "shift {shift}"
            );
        }
    }

    #[cfg(windows)]
    #[test]
    #[cfg_attr(miri, ignore = "a correlation per lag is too slow under Miri")]
    fn silence_and_unrelated_sound_cannot_tell_the_offset() {
        let silence = vec![0.0_f32; RATE as usize * 3];
        assert_eq!(correlate_offset(&silence, &silence), None);
        let reference = noise_samples(RATE as usize * 3);
        let other = noise_samples_from(RATE as usize * 3, 0x8765_4321);
        assert_eq!(correlate_offset(&reference, &other), None);
    }

    #[cfg(windows)]
    #[test]
    #[cfg_attr(miri, ignore = "a correlation per lag is too slow under Miri")]
    fn a_steady_or_repeating_sound_cannot_tell_the_offset() {
        let steady = vec![0.3_f32; RATE as usize * 3];
        assert_eq!(correlate_offset(&steady, &steady), None);
        let tone: Vec<f32> = (0..RATE as usize * 3)
            .map(|index| (index as f32 * std::f32::consts::TAU * 100.0 / RATE as f32).sin() * 0.3)
            .collect();
        assert_eq!(correlate_offset(&tone, &tone), None);
    }

    /// What each step of the measurement saw, for a machine that disagrees.
    #[cfg(all(windows, not(miri)))]
    fn offset_report(path: &Path) -> String {
        let packets = |at_sec: Option<f64>| {
            let (reader, ..) = MediaFoundationReader::open(path)?;
            let Reader::MediaFoundation(mut reader) = reader else {
                return Err(Failure::NoAudioTrack);
            };
            if let Some(at_sec) = at_sec {
                reader.seek(at_sec)?;
            }
            let mut frames = Vec::new();
            let steps: Vec<_> = (0..4)
                .map(|_| {
                    frames.clear();
                    (reader.next(&mut frames), frames.len())
                })
                .collect();
            Ok(steps)
        };
        let mut reference = Vec::new();
        let read = AudioSource::open(path).and_then(|mut source| {
            while source.read(&mut reference)? {}
            Ok(())
        });
        let mut report = format!(
            "transcript side: {read:?}, {} samples\nfrom the start: {:?}\n",
            reference.len(),
            packets(None)
        );
        for at in OFFSET_SEEK_SAMPLES {
            let Some(after) = reference.get(at..at + OFFSET_READ_SAMPLES) else {
                continue;
            };
            let at_sec = at as f64 / f64::from(RATE);
            let media = media_after_seek(path, at_sec);
            report += &format!(
                "after a seek to {at}: {:?}, {:?} samples, offset {:?}\n",
                packets(Some(at_sec)),
                media.as_ref().map(Vec::len),
                media.and_then(|media| correlate_offset(after, &media))
            );
        }
        report
    }

    #[cfg(all(windows, not(miri)))]
    #[test]
    fn a_file_whose_edit_list_skips_1024_samples_measures_that_shift() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests")
            .join("fixtures")
            .join("known_shift.m4a");
        assert_eq!(
            playback_clock_offset(&path),
            Ok(-372),
            "{}",
            offset_report(&path)
        );
    }

    #[cfg(all(windows, not(miri)))]
    #[test]
    fn a_recording_that_starts_in_silence_is_measured_where_the_sound_begins() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests")
            .join("fixtures")
            .join("silent_start.m4a");
        assert_eq!(
            playback_clock_offset(&path),
            Ok(-372),
            "{}",
            offset_report(&path)
        );
    }

    #[cfg(not(miri))]
    #[test]
    fn missing_and_unreadable_files_return_zero() {
        let missing = std::env::temp_dir().join(format!(
            "umayado-playback-offset-missing-{}.m4a",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&missing);
        assert_eq!(playback_clock_offset(&missing), Ok(0));
        let path = std::env::temp_dir().join(format!(
            "umayado-playback-offset-bad-{}.m4a",
            std::process::id()
        ));
        let written = std::fs::write(&path, b"not audio");
        assert!(written.is_ok());
        assert_eq!(playback_clock_offset(&path), Ok(0));
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn only_a_tagged_mp3_length_is_exact() {
        assert!(declares_exactly("mp3", 2_880_000, Some(2_880_000)));
        assert!(!declares_exactly("mp3", 2_881_152, None));
        assert!(!declares_exactly("mp3", 2_880_000, Some(2_879_000)));
        assert!(declares_exactly("flac", 2_880_000, None));
        assert!(declares_exactly("ogg", 2_880_000, None));
        assert!(declares_exactly("isomp4", 2_880_000, None));
    }
}
