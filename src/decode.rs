//! Audio input, as one stream of mono samples at the file's own rate.
//!
//! Symphonia reads the common formats first. On Windows, Media Foundation
//! takes whatever it leaves, which includes WMA. Every path downmixes to mono
//! by averaging the channels and uses the file's default audio track.

use std::fmt;
use std::fs::File;
use std::io::ErrorKind;
use std::path::Path;

use symphonia::core::codecs::audio::AudioDecoderOptions;
use symphonia::core::codecs::registry::CodecRegistry;
use symphonia::core::common::Tier;
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::{FormatOptions, FormatReader, TrackType};
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use symphonia::core::packet::Packet;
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
    Empty,
}

impl fmt::Display for DecodeError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Missing => formatter.write_str("ファイルが見つかりません"),
            Self::Unreadable(reason) => write!(formatter, "{reason}"),
            Self::NoAudioTrack => formatter.write_str("音声トラックがありません"),
            Self::Empty => formatter.write_str("音声が空です"),
        }
    }
}

impl std::error::Error for DecodeError {}

/// Decoded audio the decoder could not use.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Damage {
    /// How many packets or samples were skipped.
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
        let rate = source.rate().filter(|rate| *rate > 0).ok_or({
            if produced {
                DecodeError::Unreadable(String::from("音声の標本化周波数が分かりません"))
            } else {
                DecodeError::Empty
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
    /// Returns `false` at the end of the stream, after appending whatever was
    /// left. A packet that fails to decode is skipped and counted; a truncated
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
    /// Where the next packet should start, in the track's time base.
    next_ts: Option<i64>,
    silence_owed: u64,
    held: Vec<f32>,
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
        let rate = audio.sample_rate;
        let duration = num_frames.and_then(|frames| {
            rate.filter(|rate| *rate > 0)
                .map(|rate| frames as f64 / f64::from(rate))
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
            next_ts: None,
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

    /// Owes silence for audio missing before `packet` and moves the expected
    /// start past it. A demuxer that gives no packet duration leaves nothing to
    /// compare against, so such a stream is never filled.
    fn account(&mut self, packet: &Packet) {
        let expected = self.next_ts.take();
        let duration = i64::try_from(packet.dur.get()).unwrap_or(i64::MAX);
        if duration > 0 {
            self.next_ts = Some(packet.pts.get().saturating_add(duration));
        }
        let (Some(expected), Some(time_base), Some(rate)) = (expected, self.time_base, self.rate)
        else {
            return;
        };
        let gap = gap_samples(expected, packet.pts.get(), time_base, rate, self.left(rate));
        if gap > 0 {
            self.note_damage();
            self.silence_owed += gap;
        }
    }

    /// Owes silence for a packet that failed to decode, so later times keep
    /// the file's clock.
    fn lose(&mut self, packet: &Packet) {
        self.note_damage();
        let (Some(time_base), Some(rate)) = (self.time_base, self.rate) else {
            return;
        };
        let duration = i64::try_from(packet.dur.get()).unwrap_or(i64::MAX);
        let lost = ticks_to_samples(duration, time_base, rate);
        self.silence_owed += self.left(rate).map_or(lost, |left| lost.min(left));
    }

    fn cut_short(&self) -> bool {
        match (self.duration, self.rate) {
            (Some(declared), Some(rate)) if rate > 0 => {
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
                        self.note_damage();
                    }
                    return Ok(self.drain(out));
                }
                Err(SymphoniaError::IoError(error)) if error.kind() == ErrorKind::UnexpectedEof => {
                    self.ended = true;
                    self.note_damage();
                    return Ok(false);
                }
                Err(SymphoniaError::DecodeError(_)) => {
                    self.note_damage();
                    continue;
                }
                Err(error) => return self.cut(error),
            };
            if packet.track_id != self.track_id {
                continue;
            }
            self.account(&packet);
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
                    if self.silence_owed > 0 {
                        self.held = out.split_off(before);
                        return Ok(self.drain(out));
                    }
                    self.produced += (out.len() - before) as u64;
                    return Ok(true);
                }
                Err(SymphoniaError::DecodeError(_)) => {
                    self.lose(&packet);
                    continue;
                }
                Err(SymphoniaError::IoError(error)) if error.kind() == ErrorKind::UnexpectedEof => {
                    self.ended = true;
                    self.note_damage();
                    return Ok(self.drain(out));
                }
                Err(error) => return self.cut(error),
            }
        }
    }

    fn cut(&mut self, error: SymphoniaError) -> Result<bool, DecodeError> {
        self.ended = true;
        self.note_damage();
        if self.produced == 0 {
            return Err(DecodeError::Unreadable(format!("{error}")));
        }
        Ok(false)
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
        Ok(Self {
            reader,
            channels: channels as usize,
            rate,
            damage: None,
            produced: 0,
            ended: false,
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

    fn read(&mut self, out: &mut Vec<f32>) -> Result<bool, DecodeError> {
        if self.ended {
            return Ok(false);
        }
        let mut flags = 0_u32;
        let mut sample: Option<windows::Win32::Media::MediaFoundation::IMFSample> = None;
        // SAFETY: `reader` is a live source reader, and the out-parameters
        // point at locals that outlive the call.
        let read = unsafe {
            self.reader.ReadSample(
                MF_SOURCE_READER_FIRST_AUDIO_STREAM.0 as u32,
                0,
                None,
                Some(&mut flags),
                None,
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
            self.note_damage();
            return Ok(false);
        }
        if (flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32) != 0 {
            self.ended = true;
        }
        if (flags & MF_SOURCE_READERF_STREAMTICK.0 as u32) != 0 {
            // Media Foundation marks a gap in the stream this way.
            self.note_damage();
        }
        let Some(sample) = sample else {
            return Ok(!self.ended);
        };
        let Some(bytes) = sample_bytes(&sample) else {
            self.note_damage();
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
        self.produced += (out.len() - before) as u64;
        Ok(out.len() > before)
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

    fn samples_of(rate: u32) -> TimeBase {
        TimeBase::try_new(1, rate).unwrap_or_else(|| unreachable!())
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
