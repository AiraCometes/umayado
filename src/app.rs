//! The transcript goes to `<output>.part` while it is being made, is renamed
//! onto `<output>` only after the whole run succeeded, and is deleted from
//! `<output>.part` on every failure, so a refused or damaged run never leaves
//! a half transcript behind.

use std::fs::{self, File, OpenOptions};
use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};

use crate::core::{SamplePos, Utterance};
use crate::decode::{AudioSource, Damage};
use crate::engine::{Engine, Model, Task};
use crate::pipeline::{self, Sink};
use crate::refuse::Refusal;

/// What a finished run wrote.
#[derive(Debug)]
pub struct Summary {
    /// How many utterances the transcript holds.
    pub count: usize,
    /// Where the audio read ended on the 16 kHz timeline, which is its length.
    pub length: SamplePos,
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
    progress: &mut dyn FnMut(SamplePos, Option<SamplePos>),
) -> Result<Summary, Refusal> {
    if output.exists() {
        return Err(Refusal::OutputExists {
            path: output.to_path_buf(),
        });
    }

    // Opening reads up to the first sample, so audio that is missing,
    // unreadable or empty is refused before the models take their time.
    let mut source = AudioSource::open(input).map_err(|error| Refusal::decode(input, error))?;
    let engine = Engine::load_from(dll).map_err(Refusal::engine)?;
    let threads = Engine::worker_threads();
    let asr =
        Model::load(&engine, asr_model, Task::Recognition, threads).map_err(Refusal::engine)?;
    let vad = Model::load(&engine, vad_model, Task::Detection, threads).map_err(Refusal::engine)?;

    let mut pending = PendingOutput::create(output)?;
    let outcome = {
        let mut writer = LineSink { out: &mut pending };
        pipeline::run(&mut source, &asr, &vad, &mut writer, progress)
    };
    let run = outcome.map_err(|error| Refusal::pipeline(input, output, error))?;
    pending.commit(output)?;

    Ok(Summary {
        count: run.count,
        length: run.length,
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
    use windows::core::PCWSTR;
    let from = verbatim(from)?;
    let to = verbatim(to)?;
    // SAFETY: both are live wide strings for the call; without
    // MOVEFILE_REPLACE_EXISTING the move fails when `to` exists.
    unsafe {
        MoveFileExW(
            PCWSTR(from.as_ptr()),
            PCWSTR(to.as_ptr()),
            MOVEFILE_WRITE_THROUGH,
        )
    }
    .map_err(win32_error)
}

/// The wide, absolute form of `path` that the Windows file API reads past the
/// legacy 260 character limit: `\\?\C:\...` or `\\?\UNC\server\share\...`.
#[cfg(windows)]
fn verbatim(path: &Path) -> io::Result<Vec<u16>> {
    use std::os::windows::ffi::OsStrExt;
    let absolute = std::path::absolute(path)?;
    let given: Vec<u16> = absolute.as_os_str().encode_wide().collect();
    if given.contains(&0) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "パスに NUL 文字があります",
        ));
    }
    let slash = u16::from(b'\\');
    let mut wide = Vec::with_capacity(given.len() + 8);
    if given.starts_with(&[slash, slash, u16::from(b'?'), slash]) {
        // Already verbatim, so the call can take it as it is.
        wide.extend_from_slice(&given);
    } else if given.starts_with(&[slash, slash]) {
        // A share path spells its verbatim form through `UNC`.
        for character in [slash, slash, u16::from(b'?'), slash] {
            wide.push(character);
        }
        for character in b"UNC\\" {
            wide.push(u16::from(*character));
        }
        wide.extend_from_slice(&given[2..]);
    } else {
        for character in [slash, slash, u16::from(b'?'), slash] {
            wide.push(character);
        }
        wide.extend_from_slice(&given);
    }
    wide.push(0);
    Ok(wide)
}

/// The `io::Error` for a failed Win32 call, which keeps the system error code
/// so that a path already taken reads as [`io::ErrorKind::AlreadyExists`].
#[cfg(windows)]
fn win32_error(error: windows::core::Error) -> io::Error {
    let code = error.code().0 as u32;
    // Win32 codes are carried as `HRESULT_FROM_WIN32`, whose top half is 0x8007.
    if code >> 16 == 0x8007 {
        io::Error::from_raw_os_error((code & 0xffff) as i32)
    } else {
        io::Error::from(error)
    }
}

/// Moves `from` onto `to`, failing rather than replacing a file at `to`.
#[cfg(not(windows))]
fn place(from: &Path, to: &Path) -> io::Result<()> {
    fs::hard_link(from, to)?;
    // The transcript is complete once the link exists, so a work file that
    // will not go away leaves the run a success.
    fs::remove_file(from).ok();
    Ok(())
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

// Miri's isolation refuses the Windows path API these tests call.
#[cfg(all(test, windows, not(miri)))]
mod tests {
    use super::*;
    use windows::core::HRESULT;

    fn text_of(path: &str) -> String {
        let wide = verbatim(Path::new(path)).unwrap_or_else(|_| unreachable!());
        let last = wide.len().checked_sub(1).unwrap_or_else(|| unreachable!());
        assert_eq!(wide[last], 0, "{path}");
        String::from_utf16(&wide[..last]).unwrap_or_else(|_| unreachable!())
    }

    #[test]
    fn a_drive_path_becomes_verbatim() {
        assert_eq!(text_of(r"C:\音声\録音.txt"), r"\\?\C:\音声\録音.txt");
    }

    #[test]
    fn a_share_path_becomes_a_verbatim_unc_path() {
        assert_eq!(
            text_of(r"\\server\share\音声\録音.txt"),
            r"\\?\UNC\server\share\音声\録音.txt"
        );
    }

    #[test]
    fn a_relative_path_becomes_absolute() {
        let text = text_of("録音.txt");
        assert!(text.starts_with(r"\\?\"), "{text}");
        assert!(text.ends_with(r"\録音.txt"), "{text}");
    }

    fn failure(code: u32) -> io::Error {
        win32_error(windows::core::Error::from_hresult(HRESULT::from_win32(
            code,
        )))
    }

    #[test]
    fn a_taken_path_reads_as_already_exists() {
        // ERROR_FILE_EXISTS and ERROR_ALREADY_EXISTS, which a move reports
        // when the target is there.
        for code in [80_u32, 183] {
            let error = failure(code);
            assert_eq!(error.kind(), io::ErrorKind::AlreadyExists, "{code}");
            assert_eq!(error.raw_os_error(), Some(code as i32), "{code}");
        }
    }

    #[test]
    fn another_failure_keeps_its_system_code() {
        assert_eq!(failure(5).kind(), io::ErrorKind::PermissionDenied);
    }
}
