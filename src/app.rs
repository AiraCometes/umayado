//! Opening the engine, the models and the audio, and writing the transcript.
//!
//! The transcript goes to `<output>.part` while it is being made, is renamed
//! onto `<output>` only after the whole run succeeded, and is deleted from
//! `<output>.part` on every failure, so a refused or damaged run never leaves
//! a half transcript behind.

use std::fs::{self, File};
use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};

use crate::core::Utterance;
use crate::decode::{AudioSource, Damage};
use crate::engine::{Engine, Model, Task};
use crate::pipeline::{self, Sink};
use crate::refuse::Refusal;

/// What a finished run wrote.
#[derive(Debug)]
pub struct Summary {
    /// How many utterances the transcript holds.
    pub count: usize,
    /// Seconds of audio read.
    pub seconds: f64,
    /// Where the transcript is.
    pub output: PathBuf,
    /// What the decoder had to skip.
    pub damage: Option<Damage>,
    /// The largest the sample window ever grew.
    pub max_window_samples: u64,
}

/// Transcribes `input` into `output`.
///
/// # Errors
///
/// Returns a [`Refusal`] for every reason the run can be refused, and leaves no
/// output file behind when it does.
pub fn transcribe(
    input: &Path,
    asr_model: &Path,
    vad_model: &Path,
    output: &Path,
    dll: &Path,
    progress: &mut dyn FnMut(f64, Option<f64>),
) -> Result<Summary, Refusal> {
    if output.exists() {
        return Err(Refusal::OutputExists {
            path: output.to_path_buf(),
        });
    }

    let engine = Engine::load_from(dll).map_err(Refusal::engine)?;
    let threads = Engine::worker_threads();
    let asr =
        Model::load(&engine, asr_model, Task::Recognition, threads).map_err(Refusal::engine)?;
    let vad = Model::load(&engine, vad_model, Task::Detection, threads).map_err(Refusal::engine)?;
    let mut source = AudioSource::open(input).map_err(|error| Refusal::decode(input, error))?;

    let mut pending = PendingOutput::create(output)?;
    let outcome = {
        let mut writer = LineSink { out: &mut pending };
        pipeline::run(&mut source, &asr, &vad, &mut writer, progress)
    };
    let run = outcome.map_err(|error| Refusal::pipeline(input, output, error))?;

    // The check at the top was a moment ago; a transcript is never overwritten.
    if output.exists() {
        return Err(Refusal::OutputExists {
            path: output.to_path_buf(),
        });
    }
    pending.commit(output)?;

    Ok(Summary {
        count: run.count,
        seconds: run.seconds,
        output: output.to_path_buf(),
        damage: run.damage,
        max_window_samples: run.max_window_samples,
    })
}

/// The file the transcript is written to until it is complete.
fn part_path(output: &Path) -> PathBuf {
    let mut text = output.as_os_str().to_os_string();
    text.push(".part");
    PathBuf::from(text)
}

/// Writes one utterance per line, LF, and deletes itself unless committed.
struct PendingOutput {
    path: PathBuf,
    writer: Option<BufWriter<File>>,
    committed: bool,
}

impl PendingOutput {
    fn create(output: &Path) -> Result<Self, Refusal> {
        let path = part_path(output);
        let file = File::create(&path).map_err(|error| Refusal::output(output, error))?;
        Ok(Self {
            path,
            writer: Some(BufWriter::new(file)),
            committed: false,
        })
    }

    fn write_line(&mut self, text: &str) -> io::Result<()> {
        let closed = || io::Error::other("出力ファイルは閉じています");
        let writer = self.writer.as_mut().ok_or_else(closed)?;
        // One utterance per line, so a line break inside the text becomes a
        // space. The text is otherwise written exactly as recognized.
        if text.contains(['\n', '\r']) {
            writer.write_all(text.replace(['\n', '\r'], " ").as_bytes())?;
        } else {
            writer.write_all(text.as_bytes())?;
        }
        writer.write_all(b"\n")
    }

    fn commit(mut self, output: &Path) -> Result<(), Refusal> {
        if let Some(mut writer) = self.writer.take() {
            writer
                .flush()
                .map_err(|error| Refusal::output(output, error))?;
            drop(writer);
        }
        fs::rename(&self.path, output).map_err(|error| Refusal::output(output, error))?;
        self.committed = true;
        Ok(())
    }
}

impl Drop for PendingOutput {
    fn drop(&mut self) {
        if !self.committed {
            self.writer.take();
            fs::remove_file(&self.path).ok();
        }
    }
}

/// Sends each utterance to the transcript file.
struct LineSink<'a> {
    out: &'a mut PendingOutput,
}

impl Sink for LineSink<'_> {
    fn utterance(&mut self, utterance: &Utterance) -> io::Result<()> {
        self.out.write_line(&utterance.text)
    }
}
