use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::core::SamplePos;
use crate::decode::{AudioSource, Damage};
use crate::engine::{Diarization, Engine, Model, Task};
use crate::models::{Catalog, ModelSource, PinnedModel};
use crate::pipeline::{self, PipelineError, Region};
use crate::refuse::Refusal;
use crate::resume::{self, Ending, Journal, Key, Resume, ResumeSpeakers, StateError};

/// The models a job uses.
#[derive(Clone, Debug)]
pub struct Models {
    pub asr: ModelSource,
    pub vad: ModelSource,
    /// Names the speaker of every line when given.
    pub diarization: Option<ModelSource>,
}

/// What a finished run wrote.
#[derive(Debug)]
pub struct Summary {
    /// How many lines the transcript holds. A line is an utterance, or the part
    /// of one that a speaker said.
    pub count: usize,
    /// Where the audio read ended on the 16 kHz timeline, which is its length.
    pub length: SamplePos,
    pub output: PathBuf,
    /// What the decoder had to skip.
    pub damage: Option<Damage>,
    pub max_window_samples: u64,
    /// How many regions, including blank ones, reused their text from an
    /// earlier run of the same command instead of the ASR.
    pub recalled: usize,
}

/// Transcribes `input` into `output`.
///
/// Only the selected files are loaded. On Windows, selecting a model by ID
/// or path fails if another process has that file open for writing.
/// Windows prevents writes, moves, and deletions while the job holds the file.
///
/// # Errors
///
/// Returns a [`Refusal`] when transcription or publication fails. Saved
/// recognition can be reused on the next run with the same input and settings.
pub fn transcribe(
    input: &Path,
    asr_model: impl Into<ModelSource>,
    vad_model: impl Into<ModelSource>,
    output: &Path,
    dll: &Path,
    progress: &mut dyn FnMut(SamplePos, Option<SamplePos>),
) -> Result<Summary, Refusal> {
    let models = Models {
        asr: asr_model.into(),
        vad: vad_model.into(),
        diarization: None,
    };
    transcribe_with(input, models, output, dll, progress)
}

/// Transcribes `input` into `output` like [`transcribe`], and names the speaker
/// of every line when `models` has a diarization model.
///
/// # Errors
///
/// Returns a [`Refusal`] for the same reasons as [`transcribe`].
pub fn transcribe_with(
    input: &Path,
    models: Models,
    output: &Path,
    dll: &Path,
    progress: &mut dyn FnMut(SamplePos, Option<SamplePos>),
) -> Result<Summary, Refusal> {
    let checkpoint = resume::journal_path(output);
    let output_taken = path_taken(output).map_err(|error| Refusal::output(output, error))?;
    let has_state = path_taken(&checkpoint).map_err(|error| Refusal::output(output, error))?;
    if output_taken && !has_state {
        return Err(Refusal::OutputExists {
            path: output.to_path_buf(),
        });
    }

    let mut source = AudioSource::open(input).map_err(|error| Refusal::decode(input, error))?;
    let legacy = sidecar(output, ".part");
    if path_taken(&legacy).map_err(|error| Refusal::output(output, error))? {
        return Err(Refusal::PartExists { path: legacy });
    }

    let threads = Engine::worker_threads();
    let executable = std::env::current_exe().map_err(|error| Refusal::output(output, error))?;
    let input_hash = resume::file_hash(input).map_err(|error| Refusal::Unreadable {
        path: input.to_path_buf(),
        detail: error.to_string(),
    })?;
    let Pinned {
        asr: asr_model,
        vad: vad_model,
        diarization: diarization_model,
    } = pin_models(models)?;
    let identity = resume::identity(
        output,
        [
            input_hash,
            asr_model.content().bytes(),
            vad_model.content().bytes(),
            resume::file_hash(dll).map_err(|error| asset(dll, error))?,
            resume::file_hash(&executable).map_err(|error| Refusal::output(output, error))?,
        ],
        threads,
    )
    .map_err(|error| Refusal::output(output, error))?;
    let key = match &diarization_model {
        Some(model) => Key::with_speakers(identity, model.content().bytes()),
        None => Key::from(identity),
    };

    if output_taken {
        return settle(&checkpoint, key, output);
    }

    let engine = Engine::load_from(dll).map_err(Refusal::engine)?;
    let load = |model: &PinnedModel, task| {
        let loaded = Model::load(&engine, model.path(), task, threads).map_err(Refusal::engine)?;
        model.check().map_err(|error| asset(model.path(), error))?;
        Ok(loaded)
    };
    let asr = load(&asr_model, Task::Recognition)?;
    let vad = load(&vad_model, Task::Detection)?;
    let diarization = diarization_model
        .as_ref()
        .map(|model| load(model, Task::Diarization))
        .transpose()?;

    let mut journal = Journal::open(checkpoint.clone(), key)
        .map_err(|error| Refusal::state(&checkpoint, error))?;
    check_output(output)?;

    let run = match &diarization {
        None => {
            let mut target = Resume {
                journal: &mut journal,
                recognise: |samples: &[f32]| pipeline::recognise(&asr, samples),
            };
            pipeline::run_with(&mut source, &vad, &mut target, progress)
        }
        Some(model) => {
            let mut target = ResumeSpeakers::new(
                &mut journal,
                Diarization::start(model).map_err(Refusal::engine)?,
                |region: &Region<'_>| pipeline::recognise_timed(&asr, region),
            );
            pipeline::run_with(&mut source, &vad, &mut target, progress)
        }
    };
    let (run, mut journal) = finish_pipeline(journal, input, output, run)?;
    let count = if diarization.is_some() {
        journal
            .final_line_count()
            .map_err(|error| Refusal::journal(&checkpoint, error))?
    } else {
        run.count
    };
    let ending = Ending {
        count: u64::try_from(count).unwrap_or(u64::MAX),
        length: run.length,
        max_window_samples: run.max_window_samples,
        damage: run.damage,
    };
    journal
        .end(ending)
        .map_err(|error| Refusal::journal(&checkpoint, error))?;
    let recalled = journal.replayed();
    journal.publish(output).map_err(|error| {
        if error.kind() == io::ErrorKind::AlreadyExists {
            Refusal::OutputExists {
                path: output.to_path_buf(),
            }
        } else {
            Refusal::journal(&checkpoint, error)
        }
    })?;
    Ok(Summary {
        count,
        length: run.length,
        output: output.to_path_buf(),
        damage: run.damage,
        max_window_samples: run.max_window_samples,
        recalled,
    })
}

struct Pinned {
    asr: PinnedModel,
    vad: PinnedModel,
    diarization: Option<PinnedModel>,
}

fn pin_models(models: Models) -> Result<Pinned, Refusal> {
    let mut catalog = None;
    let mut pin = |source: ModelSource, task| match source {
        ModelSource::File(path) => PinnedModel::open(&path).map_err(|error| asset(&path, error)),
        ModelSource::Managed { folder, selector } => {
            let current = match catalog.take() {
                Some((root, entries)) if root == folder => entries,
                _ => Catalog::scan(&folder).map_err(Refusal::Model)?,
            };
            let pinned = current.pin(&selector, task).map_err(Refusal::Model)?;
            catalog = Some((folder, current));
            Ok(pinned)
        }
    };
    Ok(Pinned {
        asr: pin(models.asr, Task::Recognition)?,
        vad: pin(models.vad, Task::Detection)?,
        diarization: models
            .diarization
            .map(|source| pin(source, Task::Diarization))
            .transpose()?,
    })
}

fn asset(path: &Path, error: io::Error) -> Refusal {
    Refusal::Engine {
        detail: format!("{}: {error}", path.display()),
    }
}

pub(crate) fn finish_pipeline(
    journal: Journal,
    input: &Path,
    output: &Path,
    run: Result<pipeline::Transcript, PipelineError>,
) -> Result<(pipeline::Transcript, Journal), Refusal> {
    match run {
        Ok(run) => Ok((run, journal)),
        Err(error) => {
            if matches!(
                error,
                PipelineError::EmptyAudio { .. } | PipelineError::NoSpeech { .. }
            ) {
                journal.discard();
            }
            Err(Refusal::pipeline(input, output, error))
        }
    }
}

fn settle(checkpoint: &Path, key: impl Into<Key>, output: &Path) -> Result<Summary, Refusal> {
    match resume::settle(checkpoint, key, output) {
        Ok(Some((ending, count))) => Ok(Summary {
            count,
            length: ending.length,
            output: output.to_path_buf(),
            damage: ending.damage,
            max_window_samples: ending.max_window_samples,
            recalled: 0,
        }),
        Ok(None) | Err(StateError::Unusable(_)) => Err(Refusal::OutputExists {
            path: output.to_path_buf(),
        }),
        Err(StateError::Busy) => Err(Refusal::StateBusy {
            path: checkpoint.to_path_buf(),
        }),
        Err(StateError::Io(error)) => Err(Refusal::output(output, error)),
    }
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

/// Where a run keeps its resumable state: `output` with `.rsm` appended.
#[must_use]
pub fn state_path(output: &Path) -> PathBuf {
    resume::journal_path(output)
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

#[cfg(all(test, not(miri)))]
mod state_tests {
    use super::*;

    const ID: [u8; 32] = [7; 32];

    fn finished(dir: &tempfile::TempDir) -> Result<(PathBuf, PathBuf), resume::StateError> {
        let output = dir.path().join("audio.txt");
        let state = state_path(&output);
        let mut journal = Journal::open(state.clone(), ID)?;
        journal.end(Ending {
            count: 0,
            length: SamplePos::ZERO,
            max_window_samples: 9,
            damage: None,
        })?;
        Ok((state, output))
    }

    #[test]
    fn a_finished_publication_settles_to_its_own_summary() {
        let dir = tempfile::tempdir().unwrap();
        let (state, output) = finished(&dir).unwrap();
        fs::write(&output, b"").unwrap();

        let summary = settle(&state, ID, &output).unwrap();
        assert_eq!(summary.count, 0);
        assert_eq!(summary.max_window_samples, 9);
        assert_eq!(summary.output, output);
        assert_eq!(summary.recalled, 0);
        assert!(!state.exists());
    }

    #[test]
    fn a_transcript_that_differs_is_not_settled_or_removed() {
        let dir = tempfile::tempdir().unwrap();
        let (state, output) = finished(&dir).unwrap();
        fs::write(&output, b"edited\n").unwrap();

        let refusal = settle(&state, ID, &output).expect_err("mismatched output settled");
        assert!(
            matches!(refusal, Refusal::OutputExists { .. }),
            "{refusal:?}"
        );
        assert_eq!(refusal.exit_code(), 2);
        assert_eq!(fs::read(&output).unwrap(), b"edited\n");
        assert!(state.exists());
    }
}
