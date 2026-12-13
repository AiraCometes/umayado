//! The transcript goes to `<output>.part` while it is being made, is renamed
//! onto `<output>` only after the whole run succeeded, and is deleted from
//! `<output>.part` on every failure, so a refused or damaged run never leaves
//! a half transcript behind.

use std::fs::{self, File, OpenOptions};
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
    pub output: PathBuf,
    /// What the decoder had to skip.
    pub damage: Option<Damage>,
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
    pending.commit(output)?;

    Ok(Summary {
        count: run.count,
        seconds: run.seconds,
        output: output.to_path_buf(),
        damage: run.damage,
        max_window_samples: run.max_window_samples,
    })
}

fn part_path(output: &Path) -> PathBuf {
    let mut text = output.as_os_str().to_os_string();
    text.push(".part");
    PathBuf::from(text)
}

struct PendingOutput {
    path: PathBuf,
    writer: Option<BufWriter<File>>,
    committed: bool,
}

impl PendingOutput {
    fn create(output: &Path) -> Result<Self, Refusal> {
        let path = part_path(output);
        // Never truncate a file that is already there: it may be the input
        // itself, or the `.part` of another run writing the same transcript.
        let file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .map_err(|error| match error.kind() {
                io::ErrorKind::AlreadyExists => Refusal::PartExists { path: path.clone() },
                _ => Refusal::output(output, error),
            })?;
        Ok(Self {
            path,
            writer: Some(BufWriter::new(file)),
            committed: false,
        })
    }

    fn write_line(&mut self, text: &str) -> io::Result<()> {
        let closed = || io::Error::other("出力ファイルは閉じています");
        let writer = self.writer.as_mut().ok_or_else(closed)?;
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
        place(&self.path, output).map_err(|error| match error.kind() {
            io::ErrorKind::AlreadyExists => Refusal::OutputExists {
                path: output.to_path_buf(),
            },
            _ => Refusal::output(output, error),
        })?;
        self.committed = true;
        Ok(())
    }
}

/// Moves `from` onto `to`, failing rather than replacing a file at `to`.
#[cfg(windows)]
fn place(from: &Path, to: &Path) -> io::Result<()> {
    use windows::Win32::Storage::FileSystem::{MOVEFILE_WRITE_THROUGH, MoveFileExW};
    use windows::core::HSTRING;
    let (from, to) = (HSTRING::from(from), HSTRING::from(to));
    // SAFETY: both are live wide strings for the call; without
    // MOVEFILE_REPLACE_EXISTING the move fails when `to` exists.
    unsafe { MoveFileExW(&from, &to, MOVEFILE_WRITE_THROUGH) }.map_err(io::Error::from)
}

/// Moves `from` onto `to`, failing rather than replacing a file at `to`.
#[cfg(not(windows))]
fn place(from: &Path, to: &Path) -> io::Result<()> {
    fs::hard_link(from, to)?;
    fs::remove_file(from)
}

impl Drop for PendingOutput {
    fn drop(&mut self) {
        if !self.committed {
            self.writer.take();
            fs::remove_file(&self.path).ok();
        }
    }
}

struct LineSink<'a> {
    out: &'a mut PendingOutput,
}

impl Sink for LineSink<'_> {
    fn utterance(&mut self, utterance: &Utterance) -> io::Result<()> {
        self.out.write_line(&utterance.text)
    }
}
