use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::core::SamplePos;
use crate::decode::{AudioSource, Damage};
use crate::engine::{Engine, Model, Task};
use crate::pipeline;
use crate::refuse::Refusal;
use crate::resume::{self, Journal, Resume};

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
/// Returns a [`Refusal`] when transcription or publication fails. Saved
/// recognition can be reused on the next run with the same input and settings.
pub fn transcribe(
    input: &Path,
    asr_model: &Path,
    vad_model: &Path,
    output: &Path,
    dll: &Path,
    progress: &mut dyn FnMut(SamplePos, Option<SamplePos>),
) -> Result<Summary, Refusal> {
    check_output(output)?;

    let mut source = AudioSource::open(input).map_err(|error| Refusal::decode(input, error))?;
    let legacy = sidecar(output, ".part");
    if path_taken(&legacy).map_err(|error| Refusal::output(output, error))? {
        return Err(Refusal::PartExists { path: legacy });
    }

    let threads = Engine::worker_threads();
    let executable = std::env::current_exe().map_err(|error| Refusal::output(output, error))?;
    let hash_asset = |path: &Path| {
        resume::file_hash(path).map_err(|error| Refusal::Engine {
            detail: format!("{}: {error}", path.display()),
        })
    };
    let identity = resume::identity(
        output,
        [
            resume::file_hash(input).map_err(|error| Refusal::Unreadable {
                path: input.to_path_buf(),
                detail: error.to_string(),
            })?,
            hash_asset(asr_model)?,
            hash_asset(vad_model)?,
            hash_asset(dll)?,
            resume::file_hash(&executable).map_err(|error| Refusal::output(output, error))?,
        ],
        threads,
    )
    .map_err(|error| Refusal::output(output, error))?;
    let engine = Engine::load_from(dll).map_err(Refusal::engine)?;
    let asr =
        Model::load(&engine, asr_model, Task::Recognition, threads).map_err(Refusal::engine)?;
    let vad = Model::load(&engine, vad_model, Task::Detection, threads).map_err(Refusal::engine)?;

    let checkpoint = sidecar(output, ".rsm");
    let mut journal = Journal::open(checkpoint.clone(), identity).map_err(|error| {
        if error.raw_os_error() == fs2::lock_contended_error().raw_os_error()
            && error.raw_os_error().is_some()
        {
            Refusal::PartExists { path: checkpoint }
        } else {
            Refusal::output(output, error)
        }
    })?;
    check_output(output)?;

    let mut target = Resume {
        journal: &mut journal,
        recognise: |samples: &[f32]| pipeline::recognise(&asr, samples),
    };
    let run = pipeline::run_with(&mut source, &vad, &mut target, progress)
        .map_err(|error| Refusal::pipeline(input, output, error))?;
    journal
        .publish(output)
        .map_err(|error| match error.kind() {
            io::ErrorKind::AlreadyExists => Refusal::OutputExists {
                path: output.to_path_buf(),
            },
            _ => Refusal::output(output, error),
        })?;
    Ok(Summary {
        count: run.count,
        length: run.length,
        output: output.to_path_buf(),
        damage: run.damage,
        max_window_samples: run.max_window_samples,
    })
}

fn path_taken(path: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

fn check_output(output: &Path) -> Result<(), Refusal> {
    if path_taken(output).map_err(|error| Refusal::output(output, error))? {
        return Err(Refusal::OutputExists {
            path: output.to_path_buf(),
        });
    }
    Ok(())
}

fn sidecar(output: &Path, suffix: &str) -> PathBuf {
    let mut name = output.as_os_str().to_os_string();
    name.push(suffix);
    PathBuf::from(name)
}

#[cfg(windows)]
pub(crate) fn move_without_replacing(from: &Path, to: &Path) -> io::Result<()> {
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
    let prefix = [slash, slash, u16::from(b'?'), slash];
    let mut wide = Vec::with_capacity(given.len() + 8);
    if given.starts_with(&prefix) {
        wide.extend_from_slice(&given);
    } else {
        wide.extend_from_slice(&prefix);
        if given.starts_with(&[slash, slash]) {
            wide.extend(b"UNC\\".iter().map(|byte| u16::from(*byte)));
            wide.extend_from_slice(&given[2..]);
        } else {
            wide.extend_from_slice(&given);
        }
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

#[cfg(not(windows))]
pub(crate) fn move_without_replacing(from: &Path, to: &Path) -> io::Result<()> {
    fs::hard_link(from, to)?;
    fs::remove_file(from).ok();
    Ok(())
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
