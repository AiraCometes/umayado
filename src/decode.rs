//! Audio input, as one stream of mono samples at the file's own rate.
//!
//! Symphonia reads the common formats first. On Windows, Media Foundation
//! takes whatever it leaves, which includes WMA. Every path downmixes to mono
//! by averaging the channels and uses the file's default audio track.

use std::fmt;
use std::fs::File;
use std::io::{ErrorKind, Read, Seek, SeekFrom};
use std::path::Path;

use symphonia::core::codecs::audio::AudioDecoderOptions;
use symphonia::core::codecs::registry::CodecRegistry;
use symphonia::core::common::Tier;
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::{FormatOptions, FormatReader, TrackType};
use symphonia::core::io::{MediaSource, MediaSourceStream};
use symphonia::core::meta::MetadataOptions;
use symphonia::core::units::TimeBase;
#[cfg(windows)]
use windows::Win32::Foundation::RPC_E_CHANGED_MODE;
#[cfg(windows)]
use windows::Win32::Media::MediaFoundation::{
    IMFMediaBuffer, IMFMediaType, IMFSourceReader, MF_MT_AUDIO_NUM_CHANNELS,
    MF_MT_AUDIO_SAMPLES_PER_SECOND, MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE, MF_SOURCE_READER_ALL_STREAMS,
    MF_SOURCE_READER_FIRST_AUDIO_STREAM, MF_SOURCE_READERF_ENDOFSTREAM,
    MF_SOURCE_READERF_STREAMTICK, MF_VERSION, MFAudioFormat_Float, MFCreateMediaType,
    MFCreateSourceReaderFromURL, MFMediaType_Audio, MFSTARTUP_FULL, MFStartup,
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

/// Decoded audio the decoder could not use.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Damage {
    /// How many separate stretches of audio were lost.
    pub count: u64,
    /// Seconds of good audio before the first one.
    pub first_at: f64,
}

impl Damage {
    fn new(first_at: f64) -> Self {
        Self { count: 1, first_at }
    }

    fn record(&mut self) {
        self.count += 1;
    }
}

/// A readable stream of mono samples at `rate`.
pub struct AudioSource {
    source: Source,
    rate: u32,
    duration: Option<f64>,
    pending: Vec<f32>,
}

enum Source {
    Symphonia(SymphoniaSource),
    #[cfg(windows)]
    MediaFoundation(MediaFoundationSource),
}

impl AudioSource {
    /// Opens `path` and reads far enough to know its rate.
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
        let mut source = match SymphoniaSource::new(path) {
            Ok(source) => Source::Symphonia(source),
            Err(failure) => fallback(path, failure)?,
        };
        let mut pending = Vec::new();
        let produced = source.read(&mut pending)?;
        let damaged = source.damage().is_some();
        let rate = source.rate().filter(|rate| *rate > 0).ok_or({
            if produced {
                DecodeError::Unreadable(String::from("音声の標本化周波数が分かりません"))
            } else {
                DecodeError::Empty { damaged }
            }
        })?;
        let duration = source.duration();
        Ok(Self {
            source,
            rate,
            duration,
            pending,
        })
    }

    /// The file's sample rate in Hz.
    #[must_use]
    pub fn rate(&self) -> u32 {
        self.rate
    }

    /// The file's length in seconds, when its header says.
    #[must_use]
    pub fn duration(&self) -> Option<f64> {
        self.duration
    }

    /// What the decoder had to skip so far.
    #[must_use]
    pub fn damage(&self) -> Option<Damage> {
        self.source.damage()
    }

    /// Appends the next mono samples to `out` at [`Self::rate`].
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
        self.source.read(out)
    }
}

#[cfg(windows)]
fn fallback(path: &Path, symphonia: Failure) -> Result<Source, DecodeError> {
    MediaFoundationSource::new(path)
        .map(Source::MediaFoundation)
        .map_err(|failure| classify(Some(symphonia), Some(failure)))
}

#[cfg(not(windows))]
fn fallback(_path: &Path, symphonia: Failure) -> Result<Source, DecodeError> {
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

impl Source {
    fn read(&mut self, out: &mut Vec<f32>) -> Result<bool, DecodeError> {
        match self {
            Self::Symphonia(source) => source.read(out),
            #[cfg(windows)]
            Self::MediaFoundation(source) => source.read(out),
        }
    }

    fn rate(&self) -> Option<u32> {
        match self {
            Self::Symphonia(source) => source.rate,
            #[cfg(windows)]
            Self::MediaFoundation(source) => Some(source.rate),
        }
    }

    fn duration(&self) -> Option<f64> {
        match self {
            Self::Symphonia(source) => source.duration,
            #[cfg(windows)]
            Self::MediaFoundation(_) => None,
        }
    }

    fn damage(&self) -> Option<Damage> {
        match self {
            Self::Symphonia(source) => source.damage,
            #[cfg(windows)]
            Self::MediaFoundation(source) => source.damage,
        }
    }
}

struct SymphoniaSource {
    format: Box<dyn FormatReader>,
    decoder: Box<dyn symphonia::core::codecs::audio::AudioDecoder>,
    track_id: u32,
    interleaved: Vec<f32>,
    rate: Option<u32>,
    duration: Option<f64>,
    damage: Option<Damage>,
    produced: u64,
    ended: bool,
    time_base: Option<TimeBase>,
    clock: Clock,
    /// Whether the container states the stream's exact length.
    exact: bool,
    silence_owed: u64,
    held: Vec<f32>,
}

/// Where a stream's clock stands, in its track's time base.
///
/// One rule keeps a reader on the file's own clock: a packet is expected at
/// `next`, the gap before a packet that starts later is owed back as silence,
/// and only audio that actually decoded moves `next` on. A lost stretch is
/// counted once, and the next good packet's gap covers all of it.
#[derive(Clone, Copy, Debug, Default)]
struct Clock {
    /// Where the next good packet should start, or `None` before the first.
    next: Option<i64>,
    /// A lost stretch is under way and has already been counted.
    lost: bool,
}

impl Clock {
    /// The samples of silence the gap before `pts` owes at `rate`, capped at
    /// `cap` samples, or 0 when there is no gap.
    fn gap(&self, pts: i64, time_base: TimeBase, rate: u32, cap: Option<u64>) -> u64 {
        match self.next {
            Some(expected) => gap_samples(expected, pts, time_base, rate, cap),
            None => 0,
        }
    }

    /// Marks a lost stretch that starts or continues here, and says whether it
    /// still needs counting. One stretch counts once, however many packets it
    /// swallows.
    fn mark_lost(&mut self) -> bool {
        let first = !self.lost;
        self.lost = true;
        first
    }

    /// Moves the clock past audio that starts at `pts`.
    fn decoded(
        &mut self,
        pts: i64,
        duration: u64,
        frames: u64,
        time_base: Option<TimeBase>,
        rate: Option<u32>,
    ) {
        self.next = Some(next_start(pts, duration, frames, time_base, rate));
        self.lost = false;
    }
}

/// Where the next packet starts after one that begins at `pts`, lasts
/// `duration` ticks when the container gives a length, and otherwise decoded
/// to `frames` frames.
///
/// Frames are converted with the track's `time_base` and `rate`. A container
/// that gives neither leaves no way to advance the clock, so it stays at
/// `pts`.
fn next_start(
    pts: i64,
    duration: u64,
    frames: u64,
    time_base: Option<TimeBase>,
    rate: Option<u32>,
) -> i64 {
    let length = match i64::try_from(duration) {
        Ok(duration) if duration > 0 => duration,
        _ => match (time_base, rate) {
            (Some(time_base), Some(rate)) => frames_to_ticks(frames, time_base, rate),
            _ => 0,
        },
    };
    pts.saturating_add(length)
}

/// The time base ticks of `frames` frames at the nonzero `rate`, rounded to
/// the nearest tick.
fn frames_to_ticks(frames: u64, time_base: TimeBase, rate: u32) -> i64 {
    let per_frame = u128::from(time_base.numer.get()) * u128::from(rate);
    let ticks =
        (u128::from(frames) * u128::from(time_base.denom.get()) + per_frame / 2) / per_frame;
    i64::try_from(ticks).unwrap_or(i64::MAX)
}

/// Seconds a stream may fall short of its declared length before it counts as
/// cut, which covers encoder padding and priming.
const SHORTFALL_SECONDS: f64 = 0.02;

/// The samples of audio missing between where a packet should start and where
/// it does, at `rate`, or 0 for a gap under 10 ms, which is container rounding.
/// `cap` limits it to what the file declares is left, so a corrupt timestamp
/// cannot demand hours of silence.
fn ticks_to_samples(ticks: i64, time_base: TimeBase, rate: u32) -> u64 {
    let seconds =
        ticks as f64 * f64::from(time_base.numer.get()) / f64::from(time_base.denom.get());
    (seconds * f64::from(rate)).round() as u64
}

fn gap_samples(expected: i64, pts: i64, time_base: TimeBase, rate: u32, cap: Option<u64>) -> u64 {
    let ahead = pts.saturating_sub(expected);
    if ahead <= 0 {
        return 0;
    }
    let samples = ticks_to_samples(ahead, time_base, rate);
    if samples.saturating_mul(100) < u64::from(rate) {
        return 0;
    }
    cap.map_or(samples, |cap| samples.min(cap))
}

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

impl SymphoniaSource {
    fn new(path: &Path) -> Result<Self, Failure> {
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
        let codec_params = track
            .codec_params
            .clone()
            .ok_or_else(|| Failure::Other(String::from("音声の形式情報がありません")))?;
        let audio = codec_params.audio().ok_or(Failure::NoAudioTrack)?.clone();
        let rate = audio.sample_rate.filter(|rate| *rate > 0);
        let duration =
            num_frames.and_then(|frames| rate.map(|rate| frames as f64 / f64::from(rate)));
        let short_name = format.format_info().short_name;
        let exact = num_frames.is_some_and(|declared| {
            declares_exactly(short_name, declared, tagged_frames(short_name, path))
        });
        let decoder = codecs
            .make_audio_decoder(&audio, &AudioDecoderOptions::default())
            .map_err(|error| Failure::Other(format!("{error}")))?;

        Ok(Self {
            format,
            decoder,
            track_id,
            interleaved: Vec::new(),
            rate,
            duration,
            damage: None,
            produced: 0,
            ended: false,
            time_base,
            clock: Clock::default(),
            exact,
            silence_owed: 0,
            held: Vec::new(),
        })
    }

    fn note_damage(&mut self) {
        let at = self.produced as f64 / f64::from(self.rate.unwrap_or(1));
        match &mut self.damage {
            Some(damage) => damage.record(),
            None => self.damage = Some(Damage::new(at)),
        }
    }

    /// Counts the lost stretch that starts or continues here, once.
    fn note_lost(&mut self) {
        if self.clock.mark_lost() {
            self.note_damage();
        }
    }

    fn drain(&mut self, out: &mut Vec<f32>) -> bool {
        if self.silence_owed > 0 {
            let piece = self.silence_owed.min(u64::from(self.rate.unwrap_or(1)));
            out.resize(out.len() + usize::try_from(piece).unwrap_or(0), 0.0);
            self.silence_owed -= piece;
            self.produced += piece;
            return true;
        }
        if self.held.is_empty() {
            return false;
        }
        self.produced += self.held.len() as u64;
        out.append(&mut self.held);
        true
    }

    fn left(&self, rate: u32) -> Option<u64> {
        let owed = self.produced + self.silence_owed;
        self.duration
            .map(|seconds| ((seconds * f64::from(rate)).round() as u64).saturating_sub(owed))
    }

    /// The silence the gap before `pts` owes, capped by what the file says is
    /// left.
    fn gap(&self, pts: i64) -> u64 {
        match (self.time_base, self.rate) {
            (Some(time_base), Some(rate)) => self.clock.gap(pts, time_base, rate, self.left(rate)),
            _ => 0,
        }
    }

    /// Whether the stream ended well before the length the container states.
    ///
    /// Only an exact count can answer that: a reader that guesses the count
    /// from the file's size falls short on an intact file too.
    fn cut_short(&self) -> bool {
        if !self.exact {
            return false;
        }
        match (self.duration, self.rate) {
            (Some(declared), Some(rate)) => {
                (self.produced as f64 / f64::from(rate)) < declared - SHORTFALL_SECONDS
            }
            _ => false,
        }
    }

    fn read(&mut self, out: &mut Vec<f32>) -> Result<bool, DecodeError> {
        if self.drain(out) {
            return Ok(true);
        }
        if self.ended {
            return Ok(false);
        }
        loop {
            let packet = match self.format.next_packet() {
                Ok(Some(packet)) => packet,
                Ok(None) => {
                    self.ended = true;
                    if self.cut_short() {
                        self.note_lost();
                    }
                    return Ok(self.drain(out));
                }
                Err(SymphoniaError::IoError(error)) if error.kind() == ErrorKind::UnexpectedEof => {
                    self.ended = true;
                    self.note_lost();
                    return Ok(self.drain(out));
                }
                Err(SymphoniaError::DecodeError(_)) => {
                    self.note_lost();
                    continue;
                }
                Err(error) => return self.cut(out, error),
            };
            if packet.track_id != self.track_id {
                continue;
            }
            let pts = packet.pts.get();
            let gap = self.gap(pts);
            match self.decoder.decode(&packet) {
                Ok(buffer) => {
                    let rate = buffer.spec().rate();
                    if rate > 0 {
                        self.rate = Some(rate);
                    }
                    let channels = buffer.spec().channels().count();
                    if channels == 0 {
                        continue;
                    }
                    self.interleaved.clear();
                    buffer.copy_to_vec_interleaved(&mut self.interleaved);
                    let divisor = channels as f32;
                    let before = out.len();
                    out.extend(
                        self.interleaved
                            .chunks_exact(channels)
                            .map(|frame| frame.iter().sum::<f32>() / divisor),
                    );
                    let frames = (out.len() - before) as u64;
                    if gap > 0 {
                        self.note_lost();
                        self.silence_owed += gap;
                    }
                    self.clock
                        .decoded(pts, packet.dur.get(), frames, self.time_base, self.rate);
                    if self.silence_owed > 0 {
                        self.held = out.split_off(before);
                        return Ok(self.drain(out));
                    }
                    self.produced += frames;
                    return Ok(true);
                }
                Err(SymphoniaError::DecodeError(_)) => {
                    self.note_lost();
                    continue;
                }
                Err(SymphoniaError::IoError(error)) if error.kind() == ErrorKind::UnexpectedEof => {
                    self.ended = true;
                    self.note_lost();
                    return Ok(self.drain(out));
                }
                Err(error) => return self.cut(out, error),
            }
        }
    }

    /// Ends the stream on a fatal error, giving back the silence already owed.
    fn cut(&mut self, out: &mut Vec<f32>, error: SymphoniaError) -> Result<bool, DecodeError> {
        self.ended = true;
        self.note_lost();
        if self.produced == 0 {
            return Err(DecodeError::Unreadable(format!("{error}")));
        }
        Ok(self.drain(out))
    }
}

#[cfg(windows)]
struct MediaFoundationSource {
    reader: IMFSourceReader,
    channels: usize,
    rate: u32,
    damage: Option<Damage>,
    produced: u64,
    ended: bool,
    clock: Clock,
    /// The hundred-nanosecond units its timestamps are in.
    time_base: TimeBase,
    silence_owed: u64,
    held: Vec<f32>,
    // Releases the reader before COM goes down.
    _com: ComGuard,
}

#[cfg(windows)]
impl MediaFoundationSource {
    fn new(path: &Path) -> Result<Self, Failure> {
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
        Ok(Self {
            reader,
            channels: channels as usize,
            rate,
            damage: None,
            produced: 0,
            ended: false,
            clock: Clock::default(),
            time_base,
            silence_owed: 0,
            held: Vec::new(),
            _com: com,
        })
    }

    fn note_damage(&mut self) {
        let at = self.produced as f64 / f64::from(self.rate);
        match &mut self.damage {
            Some(damage) => damage.record(),
            None => self.damage = Some(Damage::new(at)),
        }
    }

    /// Counts the lost stretch that starts or continues here, once.
    fn note_lost(&mut self) {
        if self.clock.mark_lost() {
            self.note_damage();
        }
    }

    fn drain(&mut self, out: &mut Vec<f32>) -> bool {
        if self.silence_owed > 0 {
            let piece = self.silence_owed.min(u64::from(self.rate));
            out.resize(out.len() + usize::try_from(piece).unwrap_or(0), 0.0);
            self.silence_owed -= piece;
            self.produced += piece;
            return true;
        }
        if self.held.is_empty() {
            return false;
        }
        self.produced += self.held.len() as u64;
        out.append(&mut self.held);
        true
    }

    /// Walks the clock to a sample that starts at `start`, in hundred-nanosecond
    /// units, or to the time a stream tick resumes at, and owes the silence the
    /// gap before it needs.
    fn arrive(&mut self, start: i64, frames: u64) {
        let gap = self.clock.gap(start, self.time_base, self.rate, None);
        if gap > 0 {
            self.note_lost();
            self.silence_owed += gap;
        }
        self.clock
            .decoded(start, 0, frames, Some(self.time_base), Some(self.rate));
    }

    fn read(&mut self, out: &mut Vec<f32>) -> Result<bool, DecodeError> {
        if self.drain(out) {
            return Ok(true);
        }
        if self.ended {
            return Ok(false);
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
            if self.produced == 0 {
                return Err(DecodeError::Unreadable(format!(
                    "Media Foundation: {error}"
                )));
            }
            self.ended = true;
            self.note_lost();
            return Ok(self.drain(out));
        }
        if (flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32) != 0 {
            self.ended = true;
        }
        if (flags & MF_SOURCE_READERF_STREAMTICK.0 as u32) != 0 {
            // Media Foundation marks a gap in the stream this way, and gives
            // the time it resumes at, so the clock walks to it with no sample.
            self.arrive(timestamp, 0);
        }
        let Some(sample) = sample else {
            if self.drain(out) {
                return Ok(true);
            }
            return Ok(!self.ended);
        };
        let Some(bytes) = sample_bytes(&sample) else {
            self.note_lost();
            if self.drain(out) {
                return Ok(true);
            }
            return Ok(!self.ended);
        };
        let divisor = self.channels as f32;
        let before = out.len();
        let mut sum = 0.0_f32;
        let mut in_frame = 0_usize;
        for word in bytes.chunks_exact(4) {
            sum += f32::from_le_bytes([word[0], word[1], word[2], word[3]]);
            in_frame += 1;
            if in_frame == self.channels {
                out.push(sum / divisor);
                sum = 0.0;
                in_frame = 0;
            }
        }
        let frames = (out.len() - before) as u64;
        if frames > 0 {
            self.arrive(timestamp, frames);
        }
        if self.silence_owed > 0 {
            self.held = out.split_off(before);
            return Ok(self.drain(out));
        }
        self.produced += frames;
        Ok(true)
    }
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
    use proptest::prelude::*;
    use proptest::test_runner::Config;

    fn samples_of(rate: u32) -> TimeBase {
        TimeBase::try_new(1, rate).unwrap_or_else(|| unreachable!())
    }

    /// Miri's isolation refuses proptest's on-disk failure file.
    fn config() -> Config {
        Config {
            cases: if cfg!(miri) { 4 } else { 256 },
            failure_persistence: None,
            ..Config::default()
        }
    }

    #[test]
    fn a_packet_with_a_length_advances_the_clock_by_that_length() {
        let base = samples_of(48_000);
        let mut clock = Clock::default();
        clock.decoded(0, 480, 999, Some(base), Some(48_000));
        // 480 ticks is 10 ms at 48 kHz, so the next packet owes no silence.
        assert_eq!(clock.gap(480, base, 48_000, None), 0);
        // The clock moved by the length the container gave, not by the 999
        // frames, so the silence is measured from 480.
        assert_eq!(clock.gap(960, base, 48_000, None), 480);
    }

    #[test]
    fn a_packet_without_a_length_advances_the_clock_by_its_frames() {
        let base = samples_of(48_000);
        let mut clock = Clock::default();
        clock.decoded(0, 0, 480, Some(base), Some(48_000));
        assert_eq!(clock.gap(480, base, 48_000, None), 0);
        assert_eq!(clock.gap(960, base, 48_000, None), 480);
    }

    #[test]
    fn one_lost_stretch_is_counted_once() {
        let base = samples_of(48_000);
        let mut clock = Clock::default();
        clock.decoded(0, 960, 960, Some(base), Some(48_000));
        assert!(clock.mark_lost());
        assert!(!clock.mark_lost());
        clock.decoded(3 * 960, 960, 960, Some(base), Some(48_000));
        assert!(clock.mark_lost());
    }

    #[test]
    fn a_lost_packet_leaves_its_time_to_the_next_good_one() {
        let base = samples_of(48_000);
        let mut clock = Clock::default();
        clock.decoded(0, 960, 960, Some(base), Some(48_000));
        // Two packets in a row fail, so the clock does not move for either.
        assert!(clock.mark_lost());
        assert!(!clock.mark_lost());
        // The next good packet is three packet lengths on, so the gap before
        // it covers both of them.
        assert_eq!(clock.gap(3 * 960, base, 48_000, None), 1_920);
        clock.decoded(3 * 960, 960, 960, Some(base), Some(48_000));
        assert_eq!(clock.gap(4 * 960, base, 48_000, None), 0);
    }

    #[test]
    fn a_clock_caps_a_gap_at_what_is_left() {
        let base = samples_of(48_000);
        let mut clock = Clock::default();
        clock.decoded(0, 480, 480, Some(base), Some(48_000));
        assert_eq!(clock.gap(30 * 48_000, base, 48_000, Some(120)), 120);
    }

    #[cfg(windows)]
    #[test]
    fn a_media_foundation_gap_is_measured_in_hundred_nanoseconds() {
        let base = TimeBase::try_new(1, 10_000_000).unwrap_or_else(|| unreachable!());
        // 441 frames at 44.1 kHz is ten milliseconds, which is 100 000 units.
        assert_eq!(frames_to_ticks(441, base, 44_100), 100_000);
        // One frame is 226.757 units, which rounds to the nearest tick.
        assert_eq!(frames_to_ticks(1, base, 44_100), 227);
        let mut clock = Clock::default();
        clock.decoded(0, 0, 480, Some(base), Some(48_000));
        // The next sample at exactly ten milliseconds is contiguous.
        assert_eq!(clock.gap(100_000, base, 48_000, None), 0);
        // One ten milliseconds later owes that ten milliseconds back.
        assert_eq!(clock.gap(200_000, base, 48_000, None), 480);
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

    proptest! {
        #![proptest_config(config())]

        #[test]
        fn the_clock_never_moves_backwards(
            pts in -1_000_000_i64..1_000_000,
            duration in 0_u64..100_000,
            frames in 0_u64..100_000,
            rate in 1_u32..=192_000,
        ) {
            let base = samples_of(rate);
            let end = next_start(pts, duration, frames, Some(base), Some(rate));
            prop_assert!(end >= pts);
        }

        #[test]
        fn a_packet_length_wins_over_its_frames(
            pts in -1_000_000_i64..1_000_000,
            duration in 1_u64..100_000,
            frames in 0_u64..100_000,
            rate in 1_u32..=192_000,
        ) {
            let base = samples_of(rate);
            let length = i64::try_from(duration).unwrap_or(i64::MAX);
            prop_assert_eq!(
                next_start(pts, duration, frames, Some(base), Some(rate)),
                pts + length
            );
        }

        #[test]
        fn frames_in_a_sample_time_base_are_ticks(
            pts in -1_000_000_i64..1_000_000,
            frames in 0_u64..1_000_000,
            rate in 1_u32..=192_000,
        ) {
            let base = samples_of(rate);
            let length = i64::try_from(frames).unwrap_or(i64::MAX);
            prop_assert_eq!(
                next_start(pts, 0, frames, Some(base), Some(rate)),
                pts + length
            );
        }

        #[test]
        fn a_clock_without_a_time_base_advances_by_nothing(
            pts in -1_000_000_i64..1_000_000,
            frames in 0_u64..1_000_000,
        ) {
            prop_assert_eq!(next_start(pts, 0, frames, None, None), pts);
        }
    }

    #[test]
    fn a_contiguous_packet_has_no_gap() {
        assert_eq!(gap_samples(960, 960, samples_of(48_000), 48_000, None), 0);
    }

    #[test]
    fn a_packet_that_starts_early_has_no_gap() {
        assert_eq!(gap_samples(960, 0, samples_of(48_000), 48_000, None), 0);
    }

    #[test]
    fn container_rounding_under_ten_ms_is_not_a_gap() {
        assert_eq!(gap_samples(0, 128, samples_of(48_000), 48_000, None), 0);
        let millis = TimeBase::try_new(1, 1000).unwrap_or_else(|| unreachable!());
        assert_eq!(gap_samples(20, 21, millis, 48_000, None), 0);
    }

    #[test]
    fn a_lost_stretch_becomes_its_length_in_samples_at_the_output_rate() {
        assert_eq!(
            gap_samples(1_000, 289_920 + 1_000, samples_of(48_000), 48_000, None),
            289_920
        );
        let millis = TimeBase::try_new(1, 1000).unwrap_or_else(|| unreachable!());
        assert_eq!(gap_samples(0, 6_040, millis, 16_000, None), 96_640);
    }

    #[test]
    fn exactly_ten_ms_is_a_gap() {
        assert_eq!(gap_samples(0, 480, samples_of(48_000), 48_000, None), 480);
    }

    #[test]
    fn a_time_base_with_a_numerator_scales_the_gap() {
        let pairs = TimeBase::try_new(2, 96_000).unwrap_or_else(|| unreachable!());
        assert_eq!(gap_samples(0, 24_000, pairs, 48_000, None), 24_000);
    }

    #[test]
    fn a_gap_never_exceeds_what_the_file_declares_is_left() {
        assert_eq!(
            gap_samples(0, i64::MAX, samples_of(48_000), 48_000, Some(4_800)),
            4_800
        );
    }
}
