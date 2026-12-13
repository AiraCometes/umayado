//! Audio input, as one stream of 16 kHz mono samples on the file's own clock.
//!
//! Symphonia reads the common formats first. On Windows, Media Foundation
//! takes whatever it leaves, which includes WMA. Every path downmixes to mono
//! by averaging the channels and uses the file's default audio track.

use std::fmt;
use std::fs::File;
use std::io::{ErrorKind, Read, Seek, SeekFrom};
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

use crate::core::SamplePos;
use crate::priming::{Priming, dops_pre_skip, mp4_edit_start, opus_pre_skip};
use crate::resample::To16k;
pub use crate::timeline::Damage;
use crate::timeline::{Declared, Exactness, Step, Timeline};
#[cfg(windows)]
use windows::Win32::Foundation::RPC_E_CHANGED_MODE;
#[cfg(windows)]
use windows::Win32::Media::MediaFoundation::{
    IMFMediaBuffer, IMFMediaType, IMFSourceReader, MF_MT_AUDIO_NUM_CHANNELS,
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
    /// What the reader decoded last, at the file's rate.
    frames: Vec<f32>,
    /// What the timeline gave out last, at the file's rate.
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

/// The 16 kHz stage, made at the file's `rate` once the first audio gave it.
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
    /// Reads the next step, leaving any mono frames it decoded in `frames`.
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
    match short_name {
        "mp1" | "mp2" | "mp3" => tagged == Some(declared),
        _ => true,
    }
}

/// The frame count an MPEG audio file states in its first frame's Xing/Info or
/// VBRI tag, and `None` for any other file or when there is no tag.
///
/// The MPEG audio reader falls back to estimating the count from the file's
/// size, and estimates only from a source that can seek. Told the source
/// cannot, it reports a count only when a tag carried one.
fn tagged_frames(short_name: &str, path: &Path) -> Option<u64> {
    if !matches!(short_name, "mp1" | "mp2" | "mp3") {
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
        let delay = track.delay;
        let codec_params = track
            .codec_params
            .clone()
            .ok_or_else(|| Failure::Other(String::from("音声の形式情報がありません")))?;
        let audio = codec_params.audio().ok_or(Failure::NoAudioTrack)?.clone();
        let rate = audio.sample_rate.filter(|rate| *rate > 0);
        let short_name = format.format_info().short_name;
        let priming = priming(&audio, short_name, path, track_id, delay);
        // A count that includes the priming, as an MP4 track's or an Ogg Opus
        // stream's does, is longer than the audio that plays.
        let num_frames = num_frames.map(|frames| frames.saturating_sub(priming.left()));
        let duration =
            num_frames.and_then(|frames| rate.map(|rate| SamplePos::from_frames(frames, rate)));
        let declared = num_frames.map(|frames| Declared {
            frames,
            exact: if declares_exactly(short_name, frames, tagged_frames(short_name, path)) {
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
            priming,
        };
        let timeline = Timeline::new(time_base, rate, declared);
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
            Err(error) => return failed_step(error),
        };
        let rate = buffer.spec().rate();
        let channels = buffer.spec().channels().count();
        if channels == 0 {
            return Step::Skip;
        }
        self.interleaved.clear();
        buffer.copy_to_vec_interleaved(&mut self.interleaved);
        let divisor = channels as f32;
        frames.extend(
            self.interleaved
                .chunks_exact(channels)
                .map(|frame| frame.iter().sum::<f32>() / divisor),
        );
        let (pts, dur) = self.priming.apply(
            frames,
            packet.pts.get(),
            packet.dur.get(),
            self.time_base,
            rate,
        );
        Step::Audio { pts, dur, rate }
    }
}

/// Where a track's priming is told, for a decoder that does not drop it.
fn priming(
    audio: &AudioCodecParameters,
    short_name: &str,
    path: &Path,
    track_id: u32,
    delay: Option<u32>,
) -> Priming {
    let codec = audio.codec;
    if [CODEC_ID_MP1, CODEC_ID_MP2, CODEC_ID_MP3, CODEC_ID_VORBIS].contains(&codec) {
        return Priming::ByDecoder;
    }
    let rate = audio.sample_rate.unwrap_or(0);
    let left = if codec == CODEC_ID_OPUS {
        // An identification header states the pre-skip little-endian and an
        // MP4 track's copy of one big-endian, so the container says which box
        // the extra data came from. Either way it counts 48 kHz frames,
        // whatever rate the decoder gives.
        let header = audio.extra_data.as_deref();
        let pre_skip = delay.map(u64::from).or_else(|| {
            header.and_then(|header| match short_name {
                "isomp4" => dops_pre_skip(header),
                _ => opus_pre_skip(header),
            })
        });
        pre_skip.map_or_else(
            || edit_start(short_name, path, track_id, rate),
            |frames| frames * u64::from(rate) / 48_000,
        )
    } else {
        edit_start(short_name, path, track_id, rate)
    };
    Priming::Here { left }
}

/// The frames at `rate` an MP4 file's edit list skips before it plays, and 0
/// for a file of any other format.
fn edit_start(short_name: &str, path: &Path, track_id: u32, rate: u32) -> u64 {
    if short_name != "isomp4" {
        return 0;
    }
    moov(path).map_or(0, |moov| mp4_edit_start(&moov, track_id, rate).unwrap_or(0))
}

/// The body of an MP4 file's `moov` box, which holds its edit lists.
fn moov(path: &Path) -> Option<Vec<u8>> {
    /// A `moov` larger than this is not a header worth reading for an edit.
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

/// The step a Symphonia error means: a packet lost, a tail cut, or a stream
/// that cannot go on.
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
        let mut stream = 0_u32;
        while stream < 256 {
            // SAFETY: `reader` is a live source reader and index 0 asks for
            // the stream's first native media type.
            let Ok(media_type) = (unsafe { reader.GetNativeMediaType(stream, 0) }) else {
                break;
            };
            if is_audio(&media_type) {
                audio_tracks += 1;
            }
            stream += 1;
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
        let declared = declared_frames(&reader.reader, rate).map(|frames| Declared {
            frames,
            exact: Exactness::Exact {
                slack_ms: MEDIA_FOUNDATION_SLACK_MS,
            },
        });
        let duration = declared.map(|declared| SamplePos::from_frames(declared.frames, rate));
        let timeline = Timeline::new(Some(time_base), Some(rate), declared);
        Ok((Reader::MediaFoundation(reader), timeline, duration))
    }

    fn next(&mut self, frames: &mut Vec<f32>) -> Step {
        if self.ended {
            return Step::End;
        }
        let mut flags = 0_u32;
        let mut timestamp = 0_i64;
        let mut sample: Option<windows::Win32::Media::MediaFoundation::IMFSample> = None;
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
            dur: 0,
            rate: self.rate,
        }
    }
}

/// The frames at `rate` the media source says it plays, from its duration in
/// hundred-nanosecond units, when it says.
#[cfg(windows)]
fn declared_frames(reader: &IMFSourceReader, rate: u32) -> Option<u64> {
    // SAFETY: `reader` is a live source reader, and the attribute is read
    // from its media source into a value this code owns.
    let value = unsafe {
        reader.GetPresentationAttribute(MF_SOURCE_READER_MEDIASOURCE.0 as u32, &MF_PD_DURATION)
    }
    .ok()?;
    let units = u64::try_from(&value).ok()?;
    let frames = (u128::from(units) * u128::from(rate) + 5_000_000) / 10_000_000;
    u64::try_from(frames).ok().filter(|frames| *frames > 0)
}

#[cfg(windows)]
fn sample_bytes(sample: &windows::Win32::Media::MediaFoundation::IMFSample) -> Option<Vec<u8>> {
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

#[cfg(test)]
mod tests {
    use super::*;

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
