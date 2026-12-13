//! Audio input, as one stream of mono samples at the file's own rate.
//!
//! Symphonia reads the common formats first. On Windows, Media Foundation
//! takes whatever it leaves, which includes WMA. Every path downmixes to mono
//! by averaging the channels and uses the file's default audio track.

use std::fmt;
use std::fs::File;
use std::io::ErrorKind;
use std::path::Path;

#[cfg(windows)]
use symphonia::core::codecs::audio::AudioDecoderOptions;
use symphonia::core::codecs::registry::CodecRegistry;
use symphonia::core::common::Tier;
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::{FormatOptions, FormatReader, TrackType};
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
#[cfg(windows)]
use windows::Win32::Media::MediaFoundation::{
    IMFMediaBuffer, IMFMediaType, IMFSourceReader, MF_MT_AUDIO_NUM_CHANNELS,
    MF_MT_AUDIO_SAMPLES_PER_SECOND, MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE, MF_SOURCE_READER_ALL_STREAMS,
    MF_SOURCE_READER_FIRST_AUDIO_STREAM, MF_SOURCE_READERF_ENDOFSTREAM, MF_VERSION,
    MFAudioFormat_Float, MFCreateMediaType, MFCreateSourceReaderFromURL, MFMediaType_Audio,
    MFSTARTUP_FULL, MFStartup,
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
        // The first position is the one worth naming, so it never moves.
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
        let mut symphonia_error: Option<Failure> = None;
        let mut source = match SymphoniaSource::new(path) {
            Ok(source) => Some(Source::Symphonia(source)),
            Err(failure) => {
                symphonia_error = Some(failure);
                None
            }
        };

        #[cfg(windows)]
        if source.is_none() {
            match MediaFoundationSource::new(path) {
                Ok(fallback) => source = Some(Source::MediaFoundation(fallback)),
                Err(failure) => return Err(classify(symphonia_error, Some(failure))),
            }
        }
        #[cfg(not(windows))]
        if source.is_none() {
            return Err(classify(symphonia_error, None));
        }

        let Some(mut source) = source else {
            return Err(DecodeError::Unreadable(String::from(
                "音声を読む方法が見つかりません",
            )));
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

/// How a reader failed before another one got a turn.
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

/// Symphonia, with Opus registered below its own decoders.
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
        })
    }

    fn note_damage(&mut self) {
        let at = self.produced as f64 / f64::from(self.rate.unwrap_or(1));
        match &mut self.damage {
            Some(damage) => damage.record(),
            None => self.damage = Some(Damage::new(at)),
        }
    }

    fn read(&mut self, out: &mut Vec<f32>) -> Result<bool, DecodeError> {
        if self.ended {
            return Ok(false);
        }
        loop {
            let packet = match self.format.next_packet() {
                Ok(Some(packet)) => packet,
                Ok(None) => {
                    self.ended = true;
                    return Ok(false);
                }
                Err(SymphoniaError::IoError(error)) if error.kind() == ErrorKind::UnexpectedEof => {
                    // A truncated tail ends the stream, and the transcript says so.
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
                    self.produced += (out.len() - before) as u64;
                    return Ok(true);
                }
                Err(SymphoniaError::DecodeError(_)) => {
                    self.note_damage();
                    continue;
                }
                Err(SymphoniaError::IoError(error)) if error.kind() == ErrorKind::UnexpectedEof => {
                    self.ended = true;
                    self.note_damage();
                    return Ok(false);
                }
                Err(error) => return self.cut(error),
            }
        }
    }

    /// A stream that fails before it gave any audio is unreadable; one that
    /// fails later is cut there, with the damage counted.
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
        let Some(sample) = sample else {
            return Ok(false);
        };
        let Some(bytes) = sample_bytes(&sample) else {
            self.note_damage();
            return Ok(false);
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

/// Copies a sample's float bytes into a vector, or `None` when it holds none.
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

/// Starts Media Foundation once per process, after COM is up.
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

/// Initializes COM for the reading thread and balances it on drop.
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
        if result.is_err() {
            // S_FALSE and RPC_E_CHANGED_MODE leave COM usable for this thread.
            return Ok(Self { owner: false });
        }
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
