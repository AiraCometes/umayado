//! One streaming pass: decoded audio into the VAD, VAD regions into the ASR,
//! and the window that keeps only what a later region can still need.

use std::io;

use crate::core::{Span, Utterance, Window, WindowError, sample_range, trim_target};
use crate::decode::{AudioSource, Damage, DecodeError};
use crate::engine::{Detection, EngineError, Model, VadOptions};

/// How long silence must last to end a region.
pub const MIN_SILENCE_MS: i32 = 600;
/// Padding added before and after each region.
pub const SPEECH_PAD_MS: i32 = 200;
/// The longest a region may be, which bounds the window.
pub const MAX_SPEECH_S: f64 = 25.0;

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
    /// Seconds of audio in the file.
    pub seconds: f64,
    /// The last span emitted, in VAD seconds.
    pub last_span: Option<Span>,
    /// What the decoder had to skip.
    pub damage: Option<Damage>,
    /// The largest the sample window ever grew.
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
    EmptyAudio,
    /// The audio held no speech.
    NoSpeech,
    /// The window did not hold a range a region needed.
    Window(WindowError),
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
        Self::Window(error)
    }
}

/// Runs the whole pipeline for `source`.
///
/// Each decoded chunk goes to the window and to the VAD, every region the VAD
/// then gives is recognized from the window, and the window is trimmed to what
/// the next region can still need, so its length is bounded by
/// [`MAX_SPEECH_S`] plus the VAD's own margins rather than by the file.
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
    progress: &mut dyn FnMut(f64, Option<f64>),
) -> Result<Transcript, PipelineError> {
    let rate = source.rate();
    let options = VadOptions {
        min_silence_ms: MIN_SILENCE_MS,
        pad_ms: SPEECH_PAD_MS,
        max_speech_s: MAX_SPEECH_S,
    };
    let mut pass = Pass {
        detection: Detection::start(vad, rate, options)?,
        window: Window::new(),
        asr,
        rate,
        pushed: 0,
        next_region: 0,
        transcript: Transcript::default(),
    };
    let mut chunk = Vec::new();

    loop {
        chunk.clear();
        if !source.read(&mut chunk)? {
            break;
        }
        if chunk.is_empty() {
            continue;
        }
        pass.push(&chunk)?;
        pass.emit(sink)?;
        pass.trim();
        progress(pass.pushed as f64 / f64::from(rate), source.duration());
    }

    if pass.pushed == 0 {
        return Err(PipelineError::EmptyAudio);
    }
    pass.detection.end()?;
    // The end releases the last region, whose audio is still in the window.
    pass.emit(sink)?;

    let mut transcript = pass.transcript;
    transcript.seconds = pass.pushed as f64 / f64::from(rate);
    transcript.damage = source.damage();
    if transcript.count == 0 {
        return Err(PipelineError::NoSpeech);
    }
    Ok(transcript)
}

/// One run's live state: what has been heard, what is kept, what is written.
struct Pass<'a> {
    detection: Detection<'a>,
    window: Window,
    asr: &'a Model,
    rate: u32,
    pushed: u64,
    next_region: usize,
    transcript: Transcript,
}

impl Pass<'_> {
    fn push(&mut self, chunk: &[f32]) -> Result<(), PipelineError> {
        self.window.push(chunk);
        self.detection.push(chunk)?;
        self.pushed += chunk.len() as u64;
        Ok(())
    }

    /// Drops what no region can reach any more: the start of the region under
    /// way, or a margin behind the pushed end.
    fn trim(&mut self) {
        let target = trim_target(self.detection.speaking_start(), self.pushed, self.rate);
        self.window.trim_before(target);
        self.transcript.max_window_samples = self
            .transcript
            .max_window_samples
            .max(self.window.len() as u64);
    }

    /// Recognizes every region the VAD has given but the run has not emitted.
    fn emit(&mut self, sink: &mut dyn Sink) -> Result<(), PipelineError> {
        while self.next_region < self.detection.region_count() {
            let span = self.detection.region(self.next_region)?;
            self.next_region += 1;
            let range = sample_range(span, self.rate, self.pushed);
            if range.is_empty() {
                continue;
            }
            let samples = self.window.slice(range)?;
            let text = recognise(self.asr, samples, self.rate)?;
            if text.trim().is_empty() {
                // The VAD heard something the ASR wrote nothing for. An empty
                // line is not an utterance, and its span stays out of the data
                // model.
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

/// One ASR request on one slice, with no extra options.
fn recognise(asr: &Model, samples: &[f32], rate: u32) -> Result<String, PipelineError> {
    let request = asr.request()?;
    request.set_audio(samples, rate)?;
    Ok(request.transcribe()?)
}
