use std::io;

pub use crate::core::SPEECH_PAD_MS;
use crate::core::speakers::{Recognition, Turn};
use crate::core::{SamplePos, Span, Utterance, Window, WindowError, trim_target};
use crate::decode::{AudioSource, Damage, DecodeError};
use crate::engine::{CancelFlag, Detection, Diarization, EngineError, Model, VadOptions};

/// How long silence must last to end a region.
pub const MIN_SILENCE_MS: i32 = 600;
/// The longest a region may be, which bounds the window.
pub const MAX_SPEECH_S: f64 = 25.0;
/// Samples gathered before each push to the VAD: half a second.
///
/// Every push makes libspeech run the model on its threads, so pushing each
/// decoded packet of a few hundred samples pays that handoff dozens of times
/// a second.
const PUSH_SAMPLES: usize = 8_000;

/// Where a finished utterance goes, in the order the VAD gave it.
pub trait Sink {
    /// Receives one recognized utterance.
    ///
    /// # Errors
    ///
    /// Returns an error when the destination cannot take it, which stops the
    /// run before more recognition is spent.
    fn utterance(&mut self, utterance: &Utterance) -> io::Result<()>;
}

impl Sink for Vec<Utterance> {
    fn utterance(&mut self, utterance: &Utterance) -> io::Result<()> {
        self.push(utterance.clone());
        Ok(())
    }
}

/// What a finished run produced, without the text.
#[derive(Debug, Default)]
pub struct Transcript {
    /// How many utterances were emitted.
    pub count: usize,
    /// Where the audio ended on the 16 kHz timeline, which is its length.
    pub length: SamplePos,
    /// What the decoder had to skip.
    pub damage: Option<Damage>,
    pub max_window_samples: u64,
}

/// Why the run stopped.
#[derive(Debug)]
pub enum PipelineError {
    /// The audio could not be read.
    Decode(DecodeError),
    /// The engine refused a request.
    Engine(EngineError),
    /// The audio track held no samples.
    EmptyAudio { damaged: bool },
    /// The audio held no speech.
    NoSpeech { damaged: bool },
    /// The window did not hold a span a region needed.
    Window(WindowError),
    /// The VAD kept a region open until the window reached its limit.
    RegionUnfinished {
        /// Samples the window held.
        limit: u64,
    },
    /// The destination could not take an utterance.
    Output(io::Error),
    /// Cancellation was requested while a request was running.
    Cancelled,
}

impl From<DecodeError> for PipelineError {
    fn from(error: DecodeError) -> Self {
        Self::Decode(error)
    }
}

impl From<io::Error> for PipelineError {
    fn from(error: io::Error) -> Self {
        Self::Output(error)
    }
}

impl From<EngineError> for PipelineError {
    fn from(error: EngineError) -> Self {
        Self::Engine(error)
    }
}

impl From<WindowError> for PipelineError {
    fn from(error: WindowError) -> Self {
        match error {
            WindowError::Full { limit } => Self::RegionUnfinished { limit },
            error => Self::Window(error),
        }
    }
}

/// Runs the whole pipeline for `source`.
///
/// Each decoded chunk goes to the window and to the VAD, every region the VAD
/// then gives is recognized from the window, and the window is trimmed to what
/// the next region can still need, so its length is bounded by
/// [`MAX_SPEECH_S`] plus the VAD's own margins rather than by the file. A VAD
/// that keeps a region open past the window's limit stops the run, since
/// dropping samples to stay under it would lose a later region's audio.
///
/// # Errors
///
/// Returns a [`PipelineError`] when the audio cannot be read, the engine fails,
/// the audio is empty, or no speech was found.
pub fn run(
    source: &mut AudioSource,
    asr: &Model,
    vad: &Model,
    sink: &mut dyn Sink,
    progress: &mut dyn FnMut(SamplePos, Option<SamplePos>),
) -> Result<Transcript, PipelineError> {
    run_with(source, vad, &mut Plain { asr, sink }, progress)
}

pub(crate) struct Region<'a> {
    pub index: usize,
    pub ordinal: usize,
    pub span: Span,
    pub pushed: SamplePos,
    pub at_end: bool,
    pub samples: &'a [f32],
}

pub(crate) trait Regions {
    fn pushed(&mut self, _samples: &[f32]) -> Result<(), PipelineError> {
        Ok(())
    }
    fn ended(&mut self) -> Result<(), PipelineError> {
        Ok(())
    }
    fn stopped(&self) -> bool {
        false
    }
    fn region(&mut self, region: Region<'_>) -> Result<bool, PipelineError>;
    fn finish(&mut self) -> io::Result<()> {
        Ok(())
    }
}

struct Plain<'a> {
    asr: &'a Model,
    sink: &'a mut dyn Sink,
}

impl Regions for Plain<'_> {
    fn region(&mut self, region: Region<'_>) -> Result<bool, PipelineError> {
        let text = recognise(self.asr, region.samples)?;
        if text.trim().is_empty() {
            return Ok(false);
        }
        self.sink.utterance(&Utterance {
            index: region.index,
            span: region.span,
            text,
        })?;
        Ok(true)
    }
}

pub(crate) fn run_with(
    source: &mut AudioSource,
    vad: &Model,
    regions: &mut dyn Regions,
    progress: &mut dyn FnMut(SamplePos, Option<SamplePos>),
) -> Result<Transcript, PipelineError> {
    let options = VadOptions {
        min_silence_ms: MIN_SILENCE_MS,
        pad_ms: SPEECH_PAD_MS,
        max_speech_s: MAX_SPEECH_S,
    };
    run_detected(source, Detection::start(vad, options)?, regions, progress)
}

pub(crate) trait Detector {
    fn push(&mut self, samples: &[f32]) -> Result<(), EngineError>;
    fn end(&mut self) -> Result<(), EngineError>;
    fn region_count(&self) -> usize;
    fn region(&self, index: usize) -> Result<Span, EngineError>;
    fn speaking_start(&self) -> Option<SamplePos>;
}

impl Detector for Detection<'_> {
    fn push(&mut self, samples: &[f32]) -> Result<(), EngineError> {
        Detection::push(self, samples)
    }

    fn end(&mut self) -> Result<(), EngineError> {
        Detection::end(self)
    }

    fn region_count(&self) -> usize {
        Detection::region_count(self)
    }

    fn region(&self, index: usize) -> Result<Span, EngineError> {
        Detection::region(self, index)
    }

    fn speaking_start(&self) -> Option<SamplePos> {
        Detection::speaking_start(self)
    }
}

pub(crate) trait Diarizer {
    fn push(&mut self, samples: &[f32]) -> Result<(), EngineError>;
    fn end(&mut self) -> Result<(), EngineError>;
    fn settled_turn_count(&self) -> Result<usize, EngineError>;
    fn turn(&self, index: usize) -> Result<Turn, EngineError>;
    fn settled(&self) -> Option<SamplePos> {
        None
    }
    fn earliest_speaking(&self) -> Option<SamplePos> {
        None
    }
}

impl Diarizer for Diarization<'_> {
    fn push(&mut self, samples: &[f32]) -> Result<(), EngineError> {
        Diarization::push(self, samples)
    }

    fn end(&mut self) -> Result<(), EngineError> {
        Diarization::end(self)
    }

    fn settled_turn_count(&self) -> Result<usize, EngineError> {
        self.segment_count()
    }

    fn turn(&self, index: usize) -> Result<Turn, EngineError> {
        self.segment(index)
            .map(|(span, speaker)| Turn { span, speaker })
    }

    fn settled(&self) -> Option<SamplePos> {
        Diarization::settled(self)
    }

    fn earliest_speaking(&self) -> Option<SamplePos> {
        Diarization::earliest_speaking(self)
    }
}

pub(crate) fn run_detected(
    source: &mut AudioSource,
    detection: impl Detector,
    regions: &mut dyn Regions,
    progress: &mut dyn FnMut(SamplePos, Option<SamplePos>),
) -> Result<Transcript, PipelineError> {
    let mut pass = Pass {
        detection,
        window: Window::new(),
        pushed: SamplePos::ZERO,
        next_region: 0,
        transcript: Transcript::default(),
    };
    let mut chunk = Vec::new();

    let mut more = true;
    while more {
        if regions.stopped() {
            return Err(PipelineError::Cancelled);
        }
        chunk.clear();
        while more && chunk.len() < PUSH_SAMPLES {
            more = source.read(&mut chunk)?;
        }
        if chunk.is_empty() {
            continue;
        }
        pass.push(&chunk)?;
        regions.pushed(&chunk)?;
        pass.emit(regions, false)?;
        pass.trim();
        progress(pass.pushed, source.duration());
    }

    if pass.pushed == SamplePos::ZERO {
        return Err(PipelineError::EmptyAudio {
            damaged: source.damage().is_some(),
        });
    }
    pass.detection.end()?;
    regions.ended()?;
    // The end releases the last region, whose audio is still in the window.
    pass.emit(regions, true)?;
    regions.finish()?;

    let mut transcript = pass.transcript;
    transcript.length = pass.pushed;
    transcript.damage = source.damage();
    if transcript.count == 0 {
        return Err(PipelineError::NoSpeech {
            damaged: transcript.damage.is_some(),
        });
    }
    Ok(transcript)
}

struct Pass<D> {
    detection: D,
    window: Window,
    pushed: SamplePos,
    next_region: usize,
    transcript: Transcript,
}

impl<D: Detector> Pass<D> {
    fn push(&mut self, chunk: &[f32]) -> Result<(), PipelineError> {
        self.window.push(chunk)?;
        self.transcript.max_window_samples = self
            .transcript
            .max_window_samples
            .max(self.window.len() as u64);
        self.detection.push(chunk)?;
        self.pushed = self.pushed.after(chunk.len() as u64);
        Ok(())
    }

    fn trim(&mut self) {
        let target = trim_target(self.detection.speaking_start(), self.pushed);
        self.window.trim_before(target);
    }

    fn emit(&mut self, regions: &mut dyn Regions, at_end: bool) -> Result<(), PipelineError> {
        while self.next_region < self.detection.region_count() {
            if regions.stopped() {
                return Err(PipelineError::Cancelled);
            }
            let span = self
                .detection
                .region(self.next_region)?
                .clamped(self.pushed);
            self.next_region += 1;
            if span.is_empty() {
                continue;
            }
            let samples = self.window.slice(span)?;
            if regions.region(Region {
                index: self.transcript.count,
                ordinal: self.next_region - 1,
                span,
                pushed: self.pushed,
                at_end,
                samples,
            })? {
                self.transcript.count += 1;
            }
        }
        Ok(())
    }
}

pub(crate) fn recognise(asr: &Model, samples: &[f32]) -> Result<String, PipelineError> {
    recognise_cancellable(asr, samples, None)
}

pub(crate) fn recognise_cancellable(
    asr: &Model,
    samples: &[f32],
    cancel: Option<&CancelFlag>,
) -> Result<String, PipelineError> {
    if cancel.is_some_and(CancelFlag::is_cancelled) {
        return Err(PipelineError::Cancelled);
    }
    let request = asr.request()?;
    request.set_audio(samples)?;
    match cancel {
        Some(cancel) => request
            .transcribe_cancellable(cancel)
            .map_err(cancelled_or_engine),
        None => Ok(request.transcribe()?),
    }
}

pub(crate) fn recognise_timed_cancellable(
    asr: &Model,
    region: &Region<'_>,
    cancel: Option<&CancelFlag>,
) -> Result<Recognition, PipelineError> {
    if cancel.is_some_and(CancelFlag::is_cancelled) {
        return Err(PipelineError::Cancelled);
    }
    let request = asr.request()?;
    request.set_audio(region.samples)?;
    let (text, mut pieces) = match cancel {
        Some(cancel) => request
            .transcribe_timed_cancellable(cancel)
            .map_err(cancelled_or_engine)?,
        None => request.transcribe_timed()?,
    };
    for (said, _) in &mut pieces {
        *said = said.within(region.span);
    }
    Ok(Recognition::from_pieces(text, &pieces))
}

fn cancelled_or_engine(error: EngineError) -> PipelineError {
    if error.is_cancelled() {
        PipelineError::Cancelled
    } else {
        PipelineError::Engine(error)
    }
}
