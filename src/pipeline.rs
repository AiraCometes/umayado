use std::io;

use crate::core::{SamplePos, Span, Utterance, Window, WindowError, trim_target};
use crate::decode::{AudioSource, Damage, DecodeError};
use crate::engine::{Detection, EngineError, Model, VadOptions};

/// How long silence must last to end a region.
pub const MIN_SILENCE_MS: i32 = 600;
/// Padding added before and after each region.
pub const SPEECH_PAD_MS: i32 = 200;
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
    /// The last span emitted.
    pub last_span: Option<Span>,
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
    let options = VadOptions {
        min_silence_ms: MIN_SILENCE_MS,
        pad_ms: SPEECH_PAD_MS,
        max_speech_s: MAX_SPEECH_S,
    };
    let mut pass = Pass {
        detection: Detection::start(vad, options)?,
        window: Window::new(),
        asr,
        pushed: SamplePos::ZERO,
        next_region: 0,
        transcript: Transcript::default(),
    };
    let mut chunk = Vec::new();

    let mut more = true;
    while more {
        chunk.clear();
        while more && chunk.len() < PUSH_SAMPLES {
            more = source.read(&mut chunk)?;
        }
        if chunk.is_empty() {
            continue;
        }
        pass.push(&chunk)?;
        pass.emit(sink)?;
        pass.trim();
        progress(pass.pushed, source.duration());
    }

    if pass.pushed == SamplePos::ZERO {
        return Err(PipelineError::EmptyAudio {
            damaged: source.damage().is_some(),
        });
    }
    pass.detection.end()?;
    // The end releases the last region, whose audio is still in the window.
    pass.emit(sink)?;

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

struct Pass<'a> {
    detection: Detection<'a>,
    window: Window,
    asr: &'a Model,
    pushed: SamplePos,
    next_region: usize,
    transcript: Transcript,
}

impl Pass<'_> {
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

    fn emit(&mut self, sink: &mut dyn Sink) -> Result<(), PipelineError> {
        while self.next_region < self.detection.region_count() {
            let span = self
                .detection
                .region(self.next_region)?
                .clamped(self.pushed);
            self.next_region += 1;
            if span.is_empty() {
                continue;
            }
            let samples = self.window.slice(span)?;
            let text = recognise(self.asr, samples)?;
            if text.trim().is_empty() {
                continue;
            }
            let utterance = Utterance {
                index: self.transcript.count,
                span,
                text,
            };
            sink.utterance(&utterance)?;
            self.transcript.count += 1;
            self.transcript.last_span = Some(span);
        }
        Ok(())
    }
}

fn recognise(asr: &Model, samples: &[f32]) -> Result<String, PipelineError> {
    let request = asr.request()?;
    request.set_audio(samples)?;
    Ok(request.transcribe()?)
}
