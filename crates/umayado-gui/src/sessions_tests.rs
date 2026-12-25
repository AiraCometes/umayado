use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use sha2::{Digest, Sha256};
use umayado_core::SamplePos;
use umayado_ui_model::eta::Progress;
use umayado_ui_model::projection::{HeardRegion, SettledTurns};
use umayado_ui_model::protocol::{
    JobPath, ModelChoice, ModelSelection, SkippedAudio, Summary, WorkerEvent,
};
use umayado_ui_model::run::{Failure, JobId, RunState};
use umayado_ui_model::session::{LabelId, Session, SessionId, SessionStatus};
use umayado_ui_model::shelf::EmptyList;

use super::*;

struct ScriptedState {
    specs: Vec<JobSpec>,
}

struct ScriptedHost {
    state: Arc<Mutex<ScriptedState>>,
}

impl ScriptedHost {
    fn new() -> (Self, Arc<Mutex<ScriptedState>>) {
        let state = Arc::new(Mutex::new(ScriptedState { specs: Vec::new() }));
        (
            Self {
                state: Arc::clone(&state),
            },
            state,
        )
    }
}

impl WorkerHost for ScriptedHost {
    fn spawn(&mut self, _job_id: JobId, spec: JobSpec, _sink: WorkerSink) {
        if let Ok(mut state) = self.state.lock() {
            state.specs.push(spec);
        }
    }

    fn send(&mut self, _job: JobId, _stop: Stop) {}

    fn kill(&mut self, _job: JobId) {}

    fn forget(&mut self, _job: JobId) {}
}

fn state_with(host: ScriptedHost, root: &Path) -> UiState {
    let spec = rune::AppSpec::without_init("test", (1000.0, 700.0), view);
    let handle = rune::App::new(spec).handle();
    UiState::with_sessions(
        handle,
        Box::new(host),
        None,
        false,
        None,
        SessionsOrigin::At(root.to_path_buf()),
    )
}

fn state_at(root: &Path) -> UiState {
    state_with(ScriptedHost::new().0, root)
}

fn write_audio(dir: &Path, name: &str) -> PathBuf {
    let path = dir.join(name);
    fs::write(&path, b"audio").unwrap();
    path
}

fn start_demo_job(state: &mut UiState, audio: &Path) {
    state.install_demo_models(demo_data::demo_catalog());
    let (_selection, models) = state.ready_selection().expect("demo models");
    state.remember_models(&models);
    state.dispatch(UiAction::PickFile(audio.to_path_buf()));
    state.start_job();
}

fn open_library(root: &Path) -> umayado_sessions::Library {
    umayado_sessions::Library::open(root).unwrap()
}

fn load_session(root: &Path, id: &SessionId) -> Session {
    open_library(root).load(id).unwrap()
}

fn session_file_path(root: &Path, id: &SessionId) -> PathBuf {
    root.join("records").join(id.as_str()).join("record")
}

fn plain_models() -> (ModelSelection, RunModels) {
    let path = |name: &str| JobPath::from(name.to_owned());
    (
        ModelSelection {
            asr: ModelChoice::File(path("asr.gguf")),
            vad: ModelChoice::File(path("vad.gguf")),
            diarization: None,
        },
        RunModels {
            asr: "asr".to_owned(),
            vad: "vad".to_owned(),
            diarization: None,
        },
    )
}

fn stored_session(
    status: SessionStatus,
    recording: &Path,
    directory: &Path,
    edited: u64,
) -> Session {
    let (models, model_ids) = plain_models();
    let mut session = Session::new(
        recording.to_string_lossy().into_owned(),
        directory.join("out.txt").to_string_lossy().into_owned(),
        models,
        model_ids,
        LabelId::new(1),
        edited,
    );
    session.edited = edited;
    session.status = status;
    session
}

struct JournalFixture {
    nonce: [u8; 16],
    bytes: Vec<u8>,
}

impl JournalFixture {
    fn new() -> Self {
        let nonce = [0x5a_u8; 16];
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"UMAYADO1");
        bytes.extend_from_slice(&[0x33_u8; 32]);
        bytes.extend_from_slice(&nonce);
        let checksum = Sha256::digest(&bytes);
        bytes.extend_from_slice(&checksum);
        Self { nonce, bytes }
    }

    fn region(&mut self, ordinal: u64, start: u64, end: u64, text: &str) {
        let mut body = Vec::new();
        for number in [ordinal, start, end, end] {
            body.extend_from_slice(&number.to_le_bytes());
        }
        body.extend_from_slice(&[0_u8; 32]);
        body.extend_from_slice(text.as_bytes());
        let len = u32::try_from(text.len()).unwrap();
        self.bytes.extend_from_slice(&len.to_le_bytes());
        self.bytes.extend_from_slice(&(!len).to_le_bytes());
        self.bytes.extend_from_slice(&body);
        let mut hash = Sha256::new();
        hash.update(self.nonce);
        hash.update(&body);
        self.bytes.extend_from_slice(&hash.finalize());
    }

    fn turns(&mut self, turns: &[(u64, u64, u32)]) {
        let mut body = Vec::new();
        for (index, &(start, end, speaker)) in turns.iter().enumerate() {
            let ordinal = u64::try_from(index).unwrap();
            body.extend_from_slice(&ordinal.to_le_bytes());
            body.extend_from_slice(&start.to_le_bytes());
            body.extend_from_slice(&end.to_le_bytes());
            body.extend_from_slice(&speaker.to_le_bytes());
        }
        let len = u32::try_from(body.len()).unwrap();
        let tag = 0xA5A5_A5A5_u32;
        self.bytes.extend_from_slice(&len.to_le_bytes());
        self.bytes.extend_from_slice(&((!len) ^ tag).to_le_bytes());
        self.bytes.extend_from_slice(&body);
        let mut hash = Sha256::new();
        hash.update(self.nonce);
        hash.update(tag.to_le_bytes());
        hash.update(&body);
        self.bytes.extend_from_slice(&hash.finalize());
    }

    fn ending(&mut self, lines: u64, length: u64) {
        let mut body = vec![0xff_u8; 8];
        for number in [lines, length, 0] {
            body.extend_from_slice(&number.to_le_bytes());
        }
        body.push(0);
        body.extend_from_slice(&0_u64.to_le_bytes());
        body.extend_from_slice(&0_u64.to_le_bytes());
        let mut hash = Sha256::new();
        hash.update(self.nonce);
        hash.update(&body);
        self.bytes.extend_from_slice(&body);
        self.bytes.extend_from_slice(&hash.finalize());
    }

    fn write(&self, path: &Path) {
        fs::write(path, &self.bytes).unwrap();
    }
}

fn span(start: u64, end: u64) -> Span {
    Span::new(SamplePos::new(start), SamplePos::new(end)).unwrap()
}

fn progress(decoded: u64, total: Option<u64>) -> UiAction {
    UiAction::WorkerEvent {
        job: JobId(1),
        event: WorkerEvent::Progress(Progress {
            decoded: SamplePos::new(decoded),
            total: total.map(SamplePos::new),
            replayed: false,
        }),
    }
}

fn region_heard(start: u64, end: u64, text: &str) -> UiAction {
    UiAction::WorkerEvent {
        job: JobId(1),
        event: WorkerEvent::RegionHeard(HeardRegion {
            span: span(start, end),
            heard: umayado_core::speakers::Recognition::from(text.to_owned()),
        }),
    }
}

fn turns_settled(turns: &[(u64, u64, u32)], watermark: u64) -> UiAction {
    UiAction::WorkerEvent {
        job: JobId(1),
        event: WorkerEvent::TurnsSettled(SettledTurns {
            turns: turns
                .iter()
                .map(|&(start, end, speaker)| umayado_core::speakers::Turn {
                    span: span(start, end),
                    speaker,
                })
                .collect(),
            watermark: SamplePos::new(watermark),
        }),
    }
}

#[test]
fn a_finished_job_saves_a_done_session_and_keeps_its_journal() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let audio = write_audio(temp.path(), "会議.wav");
    let (host, shared) = ScriptedHost::new();
    let mut state = state_with(host, &root);
    start_demo_job(&mut state, &audio);
    let id = state.open_session_id().cloned().expect("session id");
    let journal = state.sessions.journal_path(&id).expect("journal path");
    fs::write(&journal, b"journal").unwrap();
    let created = load_session(&root, &id).created;
    thread::sleep(Duration::from_millis(20));
    state.dispatch(progress(32_000, Some(48_000)));
    state.dispatch(UiAction::WorkerEvent {
        job: JobId(1),
        event: WorkerEvent::Finished(Summary {
            lines: 2,
            length: SamplePos::new(48_000),
            skipped: None,
        }),
    });
    state.dispatch(UiAction::WorkerExited {
        job: JobId(1),
        code: Some(0),
        journal_exists: true,
    });
    state.flush_sessions();
    let session = load_session(&root, &id);
    assert_eq!(
        session.status,
        SessionStatus::Done {
            lines: 2,
            length: SamplePos::new(48_000),
            skipped: None,
        }
    );
    assert_eq!(session.length, Some(SamplePos::new(48_000)));
    assert!(session.edited > created);
    assert!(journal.exists(), "finished session lost its journal");
    assert_eq!(shared.lock().unwrap().specs.len(), 1);
}

#[test]
fn a_paused_job_saves_interrupted_progress_and_edited_time() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let audio = write_audio(temp.path(), "会議.wav");
    let mut state = state_at(&root);
    start_demo_job(&mut state, &audio);
    let id = state.open_session_id().cloned().expect("session id");
    let created = load_session(&root, &id).created;
    thread::sleep(Duration::from_millis(20));
    state.dispatch(progress(16_000, Some(32_000)));
    state.dispatch(region_heard(0, 16_000, "はい"));
    state.dispatch(turns_settled(&[(0, 16_000, 0)], 16_000));
    state.dispatch(UiAction::WorkerEvent {
        job: JobId(1),
        event: WorkerEvent::Paused,
    });
    state.dispatch(UiAction::WorkerExited {
        job: JobId(1),
        code: Some(0),
        journal_exists: true,
    });
    state.flush_sessions();
    let session = load_session(&root, &id);
    assert_eq!(
        session.status,
        SessionStatus::Interrupted {
            reached: SamplePos::new(16_000),
            settled: SamplePos::new(16_000),
        }
    );
    assert_eq!(session.length, Some(SamplePos::new(32_000)));
    assert!(session.edited > created);
}

#[test]
fn a_refused_job_saves_the_reason_and_progress() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let audio = write_audio(temp.path(), "会議.wav");
    let mut state = state_at(&root);
    start_demo_job(&mut state, &audio);
    let id = state.open_session_id().cloned().expect("session id");
    let created = load_session(&root, &id).created;
    thread::sleep(Duration::from_millis(20));
    state.dispatch(progress(8_000, Some(16_000)));
    state.dispatch(region_heard(0, 8_000, "途中"));
    state.dispatch(UiAction::WorkerEvent {
        job: JobId(1),
        event: WorkerEvent::Refused("音声を開けません".to_owned()),
    });
    state.dispatch(UiAction::WorkerExited {
        job: JobId(1),
        code: Some(0),
        journal_exists: true,
    });
    state.flush_sessions();
    let session = load_session(&root, &id);
    assert_eq!(
        session.status,
        SessionStatus::Failed {
            failure: Failure::Refused("音声を開けません".to_owned()),
            reached: SamplePos::new(8_000),
            settled: SamplePos::ZERO,
        }
    );
    assert_eq!(session.length, Some(SamplePos::new(16_000)));
    assert!(session.edited > created);
}

#[test]
fn a_crashed_job_saves_the_exit_code_and_progress() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let audio = write_audio(temp.path(), "会議.wav");
    let mut state = state_at(&root);
    start_demo_job(&mut state, &audio);
    let id = state.open_session_id().cloned().expect("session id");
    let created = load_session(&root, &id).created;
    thread::sleep(Duration::from_millis(20));
    state.dispatch(progress(12_000, None));
    state.dispatch(UiAction::WorkerExited {
        job: JobId(1),
        code: Some(7),
        journal_exists: false,
    });
    state.flush_sessions();
    let session = load_session(&root, &id);
    assert_eq!(
        session.status,
        SessionStatus::Failed {
            failure: Failure::Crashed { code: Some(7) },
            reached: SamplePos::new(12_000),
            settled: SamplePos::ZERO,
        }
    );
    assert!(session.edited > created);
}

#[test]
fn progress_is_saved_at_most_every_ten_seconds_and_on_state_change() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let audio = write_audio(temp.path(), "会議.wav");
    let mut state = state_at(&root);
    start_demo_job(&mut state, &audio);
    let id = state.open_session_id().cloned().expect("session id");
    let created = load_session(&root, &id);

    state.dispatch(progress(16_000, Some(32_000)));
    state.flush_sessions();
    let fresh = load_session(&root, &id);
    assert_eq!(fresh.length, None, "progress was saved before ten seconds");
    assert_eq!(fresh.status, created.status);

    state.clock = Instant::now() - Duration::from_secs(11);
    state.dispatch(progress(32_000, Some(32_000)));
    state.flush_sessions();
    let saved = load_session(&root, &id);
    assert_eq!(saved.length, Some(SamplePos::new(32_000)));
    assert_eq!(
        saved.status,
        SessionStatus::Interrupted {
            reached: SamplePos::new(32_000),
            settled: SamplePos::ZERO,
        }
    );
    assert_eq!(saved.edited, created.edited);

    let now_ms = state.clock_ms();
    state.live.get_mut(&id).unwrap().mark_saved(now_ms);
    state.dispatch(progress(40_000, Some(64_000)));
    state.dispatch(UiAction::Pause);
    state.flush_sessions();
    let paused = load_session(&root, &id);
    assert_eq!(paused.length, Some(SamplePos::new(64_000)));
    assert_eq!(
        paused.status,
        SessionStatus::Interrupted {
            reached: SamplePos::new(40_000),
            settled: SamplePos::ZERO,
        }
    );
    assert_eq!(paused.edited, created.edited);
}

#[test]
fn cancel_deletes_the_session_folder_even_with_models_and_recording_gone() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let model_dir = temp.path().join("models");
    fs::create_dir_all(&model_dir).unwrap();
    let asr = model_dir.join("asr.gguf");
    let vad = model_dir.join("vad.gguf");
    fs::write(&asr, b"asr").unwrap();
    fs::write(&vad, b"vad").unwrap();
    let audio = write_audio(temp.path(), "会議.wav");
    let mut state = state_at(&root);
    let asr_path = JobPath::try_from(asr.clone()).unwrap();
    let vad_path = JobPath::try_from(vad.clone()).unwrap();
    state.settings.job = JobSettings {
        asr: Some("asr".to_owned()),
        vad: Some("vad".to_owned()),
        diarize: false,
        diarizer: None,
        at_once: umayado_ui_model::settings::Limit::default(),
    };
    state.models_scan = Ok(ModelOptions {
        asr: vec![ModelOption {
            id: "asr".to_owned(),
            choice: ModelChoice::File(asr_path),
        }],
        vad: vec![ModelOption {
            id: "vad".to_owned(),
            choice: ModelChoice::File(vad_path),
        }],
        diarization: Vec::new(),
    });
    state.demo_models = true;
    let (_selection, _) = state.ready_selection().expect("temp models");
    state.dispatch(UiAction::PickFile(audio.clone()));
    state.start_job();
    let id = state.open_session_id().cloned().expect("session id");
    let dir = root.join("records").join(id.as_str());
    assert!(dir.exists());
    let journal = state.sessions.journal_path(&id).expect("journal path");
    fs::write(&journal, b"journal").unwrap();
    fs::remove_file(&asr).unwrap();
    fs::remove_file(&vad).unwrap();
    fs::remove_file(&audio).unwrap();

    state.dispatch(UiAction::Cancel);
    state.dispatch(UiAction::WorkerExited {
        job: JobId(1),
        code: Some(0),
        journal_exists: false,
    });
    assert_eq!(state.run.state(), &RunState::Idle);
    assert!(!dir.exists(), "cancel kept the session folder");
    assert!(matches!(
        open_library(&root).load(&id),
        Err(umayado_sessions::LibraryError::NotFound(_))
    ));
    assert!(state.sessions.sessions().is_empty());
}

#[test]
fn kill_between_creating_the_session_and_starting_leaves_an_interrupted_session() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let audio = write_audio(temp.path(), "会議.wav");
    let mut state = state_at(&root);
    start_demo_job(&mut state, &audio);
    let id = state.open_session_id().cloned().expect("session id");
    let journal = state.sessions.journal_path(&id).expect("journal path");
    assert!(!journal.exists());
    drop(state);
    let session = load_session(&root, &id);
    assert_eq!(
        session.status,
        SessionStatus::Interrupted {
            reached: SamplePos::ZERO,
            settled: SamplePos::ZERO,
        }
    );
    assert_eq!(session.length, None);
    assert!(!journal.exists());
    let listing = open_library(&root).list().unwrap();
    assert_eq!(listing.sessions.len(), 1);
    assert_eq!(listing.sessions[0].id, id);
}

#[test]
fn open_paused_session_matches_live_rows_progress_and_last_row() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let audio = write_audio(temp.path(), "会議.wav");
    let mut state = state_at(&root);
    start_demo_job(&mut state, &audio);
    let id = state.open_session_id().cloned().expect("session id");
    let journal = state.sessions.journal_path(&id).expect("journal path");
    let mut fixture = JournalFixture::new();
    fixture.region(0, 0, 16_000, "はい");
    fixture.region(1, 16_000, 32_000, "次");
    fixture.turns(&[(0, 16_000, 0)]);
    fixture.write(&journal);

    state.dispatch(progress(32_000, Some(48_000)));
    state.dispatch(region_heard(0, 16_000, "はい"));
    state.dispatch(region_heard(16_000, 32_000, "次"));
    state.dispatch(turns_settled(&[(0, 16_000, 0)], 16_000));
    state.dispatch(UiAction::WorkerEvent {
        job: JobId(1),
        event: WorkerEvent::Paused,
    });
    state.dispatch(UiAction::WorkerExited {
        job: JobId(1),
        code: Some(0),
        journal_exists: true,
    });
    state.flush_sessions();
    let live_rows = state.transcript().rows().to_vec();
    let last_row = RowKey { region: 0, line: 0 };
    let before = load_session(&root, &id);
    state.selected = Some(last_row);
    state.on_window_close();
    let closed = load_session(&root, &id);
    assert_eq!(closed.last_viewed_row, Some(last_row));
    assert_eq!(closed.edited, before.edited);
    let edited = closed.edited;
    drop(state);

    let mut reopened = state_at(&root);
    reopened.open_session(&id);
    assert!(matches!(reopened.run.state(), RunState::Paused(_)));
    assert_eq!(reopened.transcript().rows(), live_rows.as_slice());
    assert_eq!(reopened.selected, Some(last_row));
    assert_eq!(reopened.view_progress().decoded, SamplePos::new(32_000));
    assert_eq!(reopened.view_progress().total, Some(SamplePos::new(48_000)));
    assert!(!reopened.recording_missing);
    assert_eq!(reopened.listen_path, Some(audio));
    assert_eq!(load_session(&root, &id).edited, edited);
}

#[test]
fn open_done_session_shows_finished_rows_and_progress() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let audio = write_audio(temp.path(), "会議.wav");
    let library = open_library(&root);
    let mut session = stored_session(
        SessionStatus::Done {
            lines: 2,
            length: SamplePos::new(32_000),
            skipped: Some(SkippedAudio {
                count: 1,
                first_at: SamplePos::new(400),
            }),
        },
        &audio,
        temp.path(),
        1_700_000_000_000,
    );
    session.length = Some(SamplePos::new(32_000));
    let id = library.create(session).unwrap();
    let mut fixture = JournalFixture::new();
    fixture.region(0, 0, 16_000, "前");
    fixture.region(1, 16_000, 32_000, "後");
    fixture.ending(2, 32_000);
    fixture.write(&library.journal_path(&id));

    let mut state = state_at(&root);
    state.open_session(&id);
    assert_eq!(
        state.run.state(),
        &RunState::Completed {
            spec: JobSpec {
                input: JobPath::try_from(audio.clone()).unwrap(),
                output: JobPath::try_from(temp.path().join("out.txt")).unwrap(),
                models: plain_models().0,
                threads: umayado::app::worker_threads(),
                journal: JournalPlace::Kept(JobPath::try_from(library.journal_path(&id)).unwrap()),
            },
            summary: Summary {
                lines: 2,
                length: SamplePos::new(32_000),
                skipped: Some(SkippedAudio {
                    count: 1,
                    first_at: SamplePos::new(400),
                }),
            },
        }
    );
    let rows: Vec<&str> = state
        .transcript()
        .rows()
        .iter()
        .map(|row| row.text.as_str())
        .collect();
    assert_eq!(rows, ["前", "後"]);
    assert!(state.transcript().is_finished());
    assert_eq!(state.view_progress().fraction_permille, Some(1_000));
    assert_eq!(state.listen_path, Some(audio));
    assert!(!state.recording_missing);
}

#[test]
fn opened_failed_session_keeps_rows_shows_reason_and_retries_or_sets_up_again() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let audio = write_audio(temp.path(), "会議.wav");
    let library = open_library(&root);
    let mut session = stored_session(
        SessionStatus::Failed {
            failure: Failure::Refused("理由".to_owned()),
            reached: SamplePos::new(16_000),
            settled: SamplePos::ZERO,
        },
        &audio,
        temp.path(),
        1_700_000_000_000,
    );
    session.length = Some(SamplePos::new(32_000));
    let id = library.create(session).unwrap();
    let mut fixture = JournalFixture::new();
    fixture.region(0, 0, 16_000, "途中");
    fixture.write(&library.journal_path(&id));

    let (host, shared) = ScriptedHost::new();
    let state = state_with(host, &root);
    let mut runtime = rune::Runtime::new(state, view, (1000.0, 700.0), rune::Env::new(true, 1.0));
    settle(&mut runtime, 4);
    runtime.update(|state, _| state.open_session(&id));
    settle(&mut runtime, 4);
    assert!(matches!(
        runtime.state.run.state(),
        RunState::Failed {
            resumable: true,
            ..
        }
    ));
    assert_eq!(runtime.state.transcript().rows().len(), 1);
    assert!(matches!(
        runtime.state.notice(),
        Some((Notice::Failure, ref message)) if message.contains("理由")
    ));
    assert!(element(&runtime, "failure-resume").is_some());
    assert!(element(&runtime, "failure-setup-again").is_some());

    runtime.update(|state, _| state.dispatch(UiAction::Resume));
    assert_eq!(shared.lock().unwrap().specs.len(), 1);
    runtime.update(|state, _| {
        state.dispatch(UiAction::WorkerEvent {
            job: JobId(1),
            event: WorkerEvent::Refused("また理由".to_owned()),
        });
        state.dispatch(UiAction::WorkerExited {
            job: JobId(1),
            code: Some(0),
            journal_exists: true,
        });
        state.flush_sessions();
    });
    settle(&mut runtime, 4);
    assert!(matches!(
        runtime.state.notice(),
        Some((Notice::Failure, ref message)) if message.contains("また理由")
    ));
    assert_eq!(
        load_session(&root, &id).status,
        SessionStatus::Failed {
            failure: Failure::Refused("また理由".to_owned()),
            reached: SamplePos::new(16_000),
            settled: SamplePos::ZERO,
        }
    );

    runtime.update(|state, _| state.dispatch(UiAction::SetupAgain));
    settle(&mut runtime, 4);
    assert_eq!(runtime.state.run.state(), &RunState::Idle);
    assert_eq!(
        runtime
            .state
            .setup_input()
            .map(|path| path.as_path().to_path_buf()),
        Some(audio)
    );
    assert!(element(&runtime, "workbench-screen").is_some());
}

#[test]
fn opened_failed_session_without_journal_opens_setup_and_reuses_the_session() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let old_audio = write_audio(temp.path(), "古い.wav");
    let new_audio = write_audio(temp.path(), "新しい.wav");
    let library = open_library(&root);
    let session = stored_session(
        SessionStatus::Failed {
            failure: Failure::Crashed { code: None },
            reached: SamplePos::ZERO,
            settled: SamplePos::ZERO,
        },
        &old_audio,
        temp.path(),
        1_700_000_000_000,
    );
    let id = library.create(session).unwrap();
    let mut state = state_at(&root);
    state.install_demo_models(demo_data::demo_catalog());
    state.open_session(&id);
    assert!(matches!(
        state.run.state(),
        RunState::Failed {
            resumable: false,
            ..
        }
    ));
    assert!(state.shows_workbench());
    assert_eq!(
        state.setup_input().map(|path| path.as_path().to_path_buf()),
        Some(old_audio)
    );
    state.dispatch(UiAction::PickFile(new_audio.clone()));
    state.start_job();
    assert_eq!(state.open_session_id(), Some(&id));
    assert_eq!(
        state
            .run
            .state()
            .active_job()
            .map(|job| job.spec.input.as_path().to_path_buf()),
        Some(new_audio.clone())
    );
    assert_eq!(open_library(&root).list().unwrap().sessions.len(), 1);
    state.flush_sessions();
    let updated = load_session(&root, &id);
    assert_eq!(updated.recording, new_audio.to_string_lossy());
    assert_eq!(
        updated.status,
        SessionStatus::Interrupted {
            reached: SamplePos::ZERO,
            settled: SamplePos::ZERO,
        }
    );
    assert_eq!(updated.length, None);
}

#[test]
fn damaged_journal_shows_what_was_read_and_says_so() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let audio = write_audio(temp.path(), "会議.wav");
    let library = open_library(&root);
    let session = stored_session(
        SessionStatus::Interrupted {
            reached: SamplePos::new(32_000),
            settled: SamplePos::ZERO,
        },
        &audio,
        temp.path(),
        1_700_000_000_000,
    );
    let id = library.create(session).unwrap();
    let mut fixture = JournalFixture::new();
    fixture.region(0, 0, 16_000, "前");
    let first_len = fixture.bytes.len();
    fixture.region(1, 16_000, 32_000, "壊れる");
    fixture.bytes[first_len + 8 + 64] ^= 0xff;
    fixture.write(&library.journal_path(&id));

    let mut state = state_at(&root);
    state.open_session(&id);
    let rows: Vec<&str> = state
        .transcript()
        .rows()
        .iter()
        .map(|row| row.text.as_str())
        .collect();
    assert_eq!(rows, ["前"]);
    assert!(matches!(
        state.notice(),
        Some((Notice::Session, ref message)) if message.contains("壊れ")
    ));
}

#[test]
fn missing_recording_keeps_rows_blocks_playback_and_resume_and_relinks_the_path() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let missing = temp.path().join("消えた.wav");
    let moved = write_audio(temp.path(), "移動後.wav");
    let library = open_library(&root);
    let mut session = stored_session(
        SessionStatus::Interrupted {
            reached: SamplePos::new(16_000),
            settled: SamplePos::ZERO,
        },
        &missing,
        temp.path(),
        1_700_000_000_000,
    );
    session.name = "名前".to_owned();
    let id = library.create(session).unwrap();
    let mut fixture = JournalFixture::new();
    fixture.region(0, 0, 16_000, "残る");
    fixture.write(&library.journal_path(&id));

    let (host, shared) = ScriptedHost::new();
    let mut state = state_with(host, &root);
    state.open_session(&id);
    state.wait_for_presence();
    assert_eq!(state.transcript().rows().len(), 1);
    assert!(state.recording_missing);
    assert_eq!(
        playback_notice(&state),
        Some("録音が見つかりません（移動か削除）")
    );
    state.request_playback(Intent::Toggle);
    assert!(!state.listening.is_playing());
    let mut tx = Tx::default();
    let pressed = on_key(
        &mut state,
        &KeyEvent {
            key: Key::Text(" ".to_owned()),
            mods: rune::Mods::default(),
        },
        &mut tx,
    );
    assert!(!pressed);
    assert!(matches!(state.run.state(), RunState::Paused(_)));

    let before = load_session(&root, &id);
    let mut expected = before.clone();
    expected.recording = moved.to_string_lossy().into_owned();
    state.relink_open_session(moved.clone());
    state.flush_sessions();
    let after = load_session(&root, &id);
    assert_eq!(after, expected);
    assert_eq!(after.edited, before.edited);
    assert_eq!(after.name, "名前");
    assert!(!state.recording_missing);
    assert_eq!(playback_notice(&state), None);
    state.dispatch(UiAction::Resume);
    assert_eq!(
        shared
            .lock()
            .unwrap()
            .specs
            .last()
            .map(|spec| spec.input.as_path().to_path_buf()),
        Some(moved)
    );
}

#[test]
fn closing_the_window_while_running_saves_the_progress_of_that_moment() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let audio = write_audio(temp.path(), "会議.wav");
    let mut state = state_at(&root);
    start_demo_job(&mut state, &audio);
    let id = state.open_session_id().cloned().expect("session id");
    state.dispatch(progress(16_000, Some(32_000)));
    state.on_window_close();
    let session = load_session(&root, &id);
    assert_eq!(
        session.status,
        SessionStatus::Interrupted {
            reached: SamplePos::new(16_000),
            settled: SamplePos::ZERO,
        }
    );
    assert_eq!(session.length, Some(SamplePos::new(32_000)));
}

#[test]
fn window_close_waits_for_the_last_viewed_row_without_changing_edited() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let audio = write_audio(temp.path(), "会議.wav");
    let mut state = state_at(&root);
    start_demo_job(&mut state, &audio);
    let id = state.open_session_id().cloned().expect("session id");
    state.dispatch(progress(16_000, Some(32_000)));
    state.dispatch(region_heard(0, 16_000, "はい"));
    state.dispatch(UiAction::WorkerEvent {
        job: JobId(1),
        event: WorkerEvent::Paused,
    });
    state.dispatch(UiAction::WorkerExited {
        job: JobId(1),
        code: Some(0),
        journal_exists: true,
    });
    state.flush_sessions();
    let before = load_session(&root, &id);
    let row = RowKey { region: 0, line: 0 };
    state.selected = Some(row);
    state.on_window_close();
    let after = load_session(&root, &id);
    assert_eq!(after.last_viewed_row, Some(row));
    assert_eq!(after.edited, before.edited);
}

#[test]
fn session_operations_refresh_the_shelf_data() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let audio = write_audio(temp.path(), "会議.wav");
    let library = open_library(&root);
    let first = library
        .create(stored_session(
            SessionStatus::Done {
                lines: 1,
                length: SamplePos::new(16_000),
                skipped: None,
            },
            &audio,
            temp.path(),
            20,
        ))
        .unwrap();
    let second = library
        .create(stored_session(
            SessionStatus::Interrupted {
                reached: SamplePos::ZERO,
                settled: SamplePos::ZERO,
            },
            &temp.path().join("missing.wav"),
            temp.path(),
            10,
        ))
        .unwrap();
    let mut state = state_at(&root);
    state.wait_for_presence();
    let view = state.shelf_view_cached();
    assert_eq!(view.main.len(), 2);
    assert!(
        view.main
            .iter()
            .any(|row| row.id == second && row.recording_missing)
    );
    assert_eq!(view.empty, EmptyList::None);
    drop(view);

    state.archive_session(&first);
    let view = state.shelf_view_cached();
    assert!(view.main.iter().all(|row| row.id != first));
    assert_eq!(view.archive_count, 1);
    drop(view);
    state.unarchive_session(&first);
    assert!(
        state
            .shelf_view_cached()
            .main
            .iter()
            .any(|row| row.id == first)
    );

    let mut runtime = rune::Runtime::new(
        state,
        super::view,
        (1000.0, 700.0),
        rune::Env::new(true, 1.0),
    );
    runtime.update(|state, tx| {
        state.open_label_dialog(None, tx);
        state.label_add_edit.replace_text("確認中");
        state.commit_label_add(tx);
    });
    let label = runtime
        .state
        .sessions
        .labels()
        .entries()
        .iter()
        .find(|label| label.name == "確認中")
        .expect("added label")
        .id;
    runtime.update(|state, _| {
        state.label_edit_mut(label).replace_text("校正中");
        state.commit_label_rename(label);
    });
    assert_eq!(runtime.state.sessions.labels().name_of(&label), "校正中");
    runtime.update(|state, tx| {
        for _ in 0..3 {
            state.move_label_in_dialog(label, -1, tx);
        }
    });
    assert_eq!(runtime.state.sessions.labels().entries()[0].id, label);
    runtime.update(|state, _| state.set_session_label(&first, label));
    assert_eq!(load_session(&root, &first).label, label);
    runtime.update(|state, tx| {
        state.label_delete_pressed(label, tx);
        state.label_delete_confirmed(tx);
    });
    let session = load_session(&root, &first);
    assert_eq!(session.label, LabelId::new(1));
    assert_eq!(
        runtime.state.sessions.labels().first().name.as_str(),
        "未着手"
    );

    runtime.state.delete_session(&second);
    assert_eq!(open_library(&root).list().unwrap().sessions.len(), 1);
    assert!(
        runtime
            .state
            .with_shelf_data(|data| data.sessions.iter().any(|entry| entry.id == &first))
    );
}

fn settle(runtime: &mut rune::Runtime<UiState>, frames: usize) {
    for _ in 0..frames {
        runtime.frame(1.0 / 60.0);
    }
}

fn element(runtime: &rune::Runtime<UiState>, key: &str) -> Option<rune::ElementInfo> {
    runtime
        .elements()
        .into_iter()
        .find(|element| element.key.as_deref() == Some(key) && !element.exiting)
}

fn a11y_find<'a>(
    value: &'a rune::rune_json::Value,
    key: &str,
) -> Option<&'a rune::rune_json::Value> {
    if value["key"] == key {
        return Some(value);
    }
    value["children"]
        .as_array()?
        .iter()
        .find_map(|child| a11y_find(child, key))
}

fn a11y_state(node: &rune::rune_json::Value, state: &str) -> bool {
    node["states"]
        .as_array()
        .is_some_and(|states| states.iter().any(|value| value == state))
}

#[test]
fn an_unopenable_library_is_shown_in_the_notice_strip_and_refuses_start() {
    let temp = tempfile::tempdir().unwrap();
    let blocker = temp.path().join("data");
    fs::write(&blocker, b"not a folder").unwrap();
    let audio = write_audio(temp.path(), "会議.wav");
    let (host, shared) = ScriptedHost::new();
    let mut state = state_with(host, &blocker);
    assert!(state.sessions.error().is_some());
    assert!(matches!(state.notice(), Some((Notice::Library, _))));
    state.install_demo_models(demo_data::demo_catalog());
    let (_selection, _) = state.ready_selection().expect("demo models");
    state.dispatch(UiAction::PickFile(audio));
    assert!(!state.start_ready());
    state.start_job();
    assert!(matches!(state.run.state(), RunState::Idle));
    assert!(state.open_session_id().is_none());
    assert!(shared.lock().unwrap().specs.is_empty());
    let mut runtime = rune::Runtime::new(state, view, (1000.0, 700.0), rune::Env::new(true, 1.0));
    settle(&mut runtime, 4);
    assert!(element(&runtime, "strip-notice").is_some());
    assert!(matches!(
        runtime.state.notice(),
        Some((Notice::Library, ref message)) if message.contains("保存先")
    ));
}

#[test]
fn missing_recording_disables_playback_and_resume_in_the_view() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let missing = temp.path().join("消えた.wav");
    let library = open_library(&root);
    let session = stored_session(
        SessionStatus::Interrupted {
            reached: SamplePos::new(16_000),
            settled: SamplePos::ZERO,
        },
        &missing,
        temp.path(),
        1_700_000_000_000,
    );
    let id = library.create(session).unwrap();
    let mut fixture = JournalFixture::new();
    fixture.region(0, 0, 16_000, "残る");
    fixture.write(&library.journal_path(&id));
    let state = state_at(&root);
    let mut runtime = rune::Runtime::new(state, view, (1000.0, 700.0), rune::Env::new(true, 1.0));
    runtime.update(|state, _| {
        state.open_session(&id);
        state.wait_for_presence();
    });
    settle(&mut runtime, 4);
    assert_eq!(
        element(&runtime, "playback-notice")
            .and_then(|element| element.text)
            .as_deref(),
        Some("録音が見つかりません（移動か削除）")
    );
    assert!(element(&runtime, "relink-recording").is_some());
    let tree = runtime.accessibility_json();
    assert!(a11y_state(
        a11y_find(&tree, "play-button").expect("play button"),
        "disabled"
    ));
    assert!(a11y_state(
        a11y_find(&tree, "primary-action").expect("primary action"),
        "disabled"
    ));
}

#[test]
fn closing_right_after_cancel_does_not_restore_the_session() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let audio = write_audio(temp.path(), "会議.wav");
    let mut state = state_at(&root);
    start_demo_job(&mut state, &audio);
    let id = state.open_session_id().cloned().unwrap();
    state.dispatch(progress(16_000, Some(32_000)));
    state.dispatch(UiAction::Cancel);
    assert!(matches!(state.run.state(), RunState::Cancelling { .. }));
    state.on_window_close();
    drop(state);
    let reopened = state_at(&root);
    assert!(
        reopened
            .sessions
            .sessions()
            .iter()
            .all(|stored| stored.id != id)
    );
    assert!(
        reopened
            .shelf_view_cached()
            .main
            .iter()
            .all(|row| row.id != id)
    );
    assert!(audio.exists());
}

#[test]
fn killing_the_app_right_after_cancel_does_not_restore_the_session() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let audio = write_audio(temp.path(), "会議.wav");
    let mut state = state_at(&root);
    start_demo_job(&mut state, &audio);
    let id = state.open_session_id().cloned().unwrap();
    let journal = state.sessions.journal_path(&id).unwrap();
    let mut fixture = JournalFixture::new();
    fixture.region(0, 0, 16_000, "saved row");
    fixture.write(&journal);
    state.dispatch(UiAction::Cancel);
    drop(state);
    let reopened = state_at(&root);
    assert!(
        reopened
            .sessions
            .sessions()
            .iter()
            .all(|stored| stored.id != id)
    );
    assert!(
        reopened
            .shelf_view_cached()
            .main
            .iter()
            .all(|row| row.id != id)
    );
    assert!(audio.exists());
}

#[test]
fn cancel_then_close_does_not_hang_while_the_worker_holds_the_journal() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let audio = write_audio(temp.path(), "会議.wav");
    let mut state = state_at(&root);
    start_demo_job(&mut state, &audio);
    let id = state.open_session_id().cloned().unwrap();
    let journal = state.sessions.journal_path(&id).unwrap();
    let mut fixture = JournalFixture::new();
    fixture.region(0, 0, 16_000, "saved row");
    fixture.write(&journal);
    let mut options = fs::OpenOptions::new();
    options.read(true).write(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.share_mode(0);
    }
    let held = options.open(&journal).unwrap();
    state.dispatch(UiAction::Cancel);
    let started = std::time::Instant::now();
    state.on_window_close();
    assert!(
        started.elapsed() < std::time::Duration::from_secs(5),
        "closing waited for the worker"
    );
    drop(state);
    let reopened = state_at(&root);
    assert!(
        reopened
            .sessions
            .sessions()
            .iter()
            .all(|stored| stored.id != id)
    );
    drop(held);
    let reopened_again = state_at(&root);
    assert!(
        reopened_again
            .sessions
            .sessions()
            .iter()
            .all(|stored| stored.id != id)
    );
    assert!(!root.join("records").join(id.as_str()).exists());
    assert!(audio.exists());
}

#[test]
fn a_job_finished_before_cancel_is_kept_as_finished() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let audio = write_audio(temp.path(), "会議.wav");
    let mut state = state_at(&root);
    start_demo_job(&mut state, &audio);
    let id = state.open_session_id().cloned().unwrap();
    let summary = Summary {
        lines: 1,
        length: SamplePos::new(16_000),
        skipped: None,
    };
    state.dispatch(UiAction::WorkerEvent {
        job: JobId(1),
        event: WorkerEvent::Finished(summary),
    });
    state.dispatch(UiAction::Cancel);
    assert!(matches!(state.run.state(), RunState::Cancelling { .. }));
    state.on_window_close();
    drop(state);
    let reopened = state_at(&root);
    let stored = reopened
        .sessions
        .sessions()
        .iter()
        .find(|stored| stored.id == id)
        .expect("finished session was thrown away");
    assert_eq!(
        stored.session.status,
        SessionStatus::Done {
            lines: 1,
            length: SamplePos::new(16_000),
            skipped: None,
        }
    );
}

#[test]
fn a_recording_behind_a_symbolic_link_is_not_missing() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let audio = write_audio(temp.path(), "会議.wav");
    let library = open_library(&root);
    let mut session = stored_session(
        SessionStatus::Interrupted {
            reached: SamplePos::new(32_000),
            settled: SamplePos::ZERO,
        },
        &audio,
        temp.path(),
        1_700_000_000_000,
    );
    session.length = Some(SamplePos::new(64_000));
    let id = library.create(session).unwrap();
    let mut fixture = JournalFixture::new();
    fixture.region(0, 0, 16_000, "前");
    fixture.region(1, 16_000, 32_000, "後");
    fixture.write(&library.journal_path(&id));
    let real = temp.path().join("本体.wav");
    fs::rename(&audio, &real).unwrap();
    #[cfg(windows)]
    std::os::windows::fs::symlink_file(&real, &audio)
        .expect("creating a symbolic link needs Developer Mode");
    #[cfg(unix)]
    std::os::unix::fs::symlink(&real, &audio).expect("symlink file");
    assert_eq!(fs::read(&audio).unwrap(), b"audio");
    let (host, shared) = ScriptedHost::new();
    let mut state = state_with(host, &root);
    state.open_session(&id);
    state.wait_for_presence();
    assert!(!state.recording_missing);
    state.dispatch(UiAction::Resume);
    assert_eq!(shared.lock().unwrap().specs.len(), 1);
}

#[test]
fn unreadable_labels_keep_sessions_visible_and_show_a_notice() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let audio = write_audio(temp.path(), "会議.wav");
    let library = open_library(&root);
    let session = stored_session(
        SessionStatus::Done {
            lines: 1,
            length: SamplePos::new(16_000),
            skipped: None,
        },
        &audio,
        temp.path(),
        1_700_000_000_000,
    );
    let existing = library.create(session).unwrap();
    let labels = root.join("labels");
    fs::create_dir(&labels).unwrap();

    let mut state = state_at(&root);
    assert_eq!(state.sessions.sessions().len(), 1);
    assert!(state.sessions.usable());
    assert!(matches!(
        state.notice(),
        Some((Notice::LabelsUnreadable, ref message)) if message.contains("ラベル")
    ));
    state.set_session_label(&existing, LabelId::new(2));
    assert_eq!(
        state
            .sessions
            .sessions()
            .iter()
            .find(|stored| stored.id == existing)
            .expect("existing session")
            .session
            .label,
        LabelId::new(1)
    );
    state.open_session(&existing);
    assert_eq!(state.open_session_id(), Some(&existing));

    let mut fresh = state_at(&root);
    let other_audio = write_audio(temp.path(), "新しい.wav");
    start_demo_job(&mut fresh, &other_audio);
    assert_eq!(fresh.sessions.sessions().len(), 2);
    assert!(matches!(fresh.run.state(), RunState::Running(_)));

    fs::remove_dir(&labels).unwrap();
    let restored = state_at(&root);
    assert!(!matches!(
        restored.notice(),
        Some((Notice::LabelsUnreadable, _))
    ));
    assert_eq!(restored.sessions.sessions().len(), 2);
    assert_eq!(
        restored
            .sessions
            .sessions()
            .iter()
            .find(|stored| stored.id == existing)
            .expect("existing session")
            .session
            .label,
        LabelId::new(1)
    );
}

#[test]
fn a_job_that_finishes_while_cancelling_is_kept_as_finished() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let audio = write_audio(temp.path(), "会議.wav");
    let mut state = state_at(&root);
    start_demo_job(&mut state, &audio);
    let id = state.open_session_id().cloned().unwrap();
    let summary = Summary {
        lines: 1,
        length: SamplePos::new(16_000),
        skipped: None,
    };
    state.dispatch(UiAction::Cancel);
    state.dispatch(UiAction::WorkerEvent {
        job: JobId(1),
        event: WorkerEvent::Finished(summary),
    });
    state.dispatch(UiAction::WorkerExited {
        job: JobId(1),
        code: Some(0),
        journal_exists: true,
    });
    assert!(matches!(state.run.state(), RunState::Completed { .. }));
    state.flush_sessions();
    drop(state);
    let stored = open_library(&root)
        .list()
        .unwrap()
        .sessions
        .into_iter()
        .find(|stored| stored.id == id)
        .expect("finished session was thrown away");
    assert_eq!(
        stored.session.status,
        SessionStatus::Done {
            lines: 1,
            length: SamplePos::new(16_000),
            skipped: None,
        }
    );
}
fn store_interrupted_with_two_rows(
    temp: &Path,
    root: &Path,
) -> (SessionId, PathBuf, umayado_sessions::Library) {
    let audio = write_audio(temp, "会議.wav");
    let library = open_library(root);
    let mut session = stored_session(
        SessionStatus::Interrupted {
            reached: SamplePos::new(32_000),
            settled: SamplePos::ZERO,
        },
        &audio,
        temp,
        1_700_000_000_000,
    );
    session.length = Some(SamplePos::new(64_000));
    session.last_viewed_row = Some(RowKey { region: 0, line: 0 });
    session.last_top_row = Some(RowKey { region: 1, line: 0 });
    let id = library.create(session).unwrap();
    let mut fixture = JournalFixture::new();
    fixture.region(0, 0, 16_000, "前");
    fixture.region(1, 16_000, 32_000, "後");
    fixture.write(&library.journal_path(&id));
    (id, audio, library)
}

fn with_speakers(mut session: Session) -> Session {
    let path = |name: &str| JobPath::from(name.to_owned());
    session.models.diarization = Some(ModelChoice::File(path("diar.gguf")));
    session.model_ids.diarization = Some("diar".to_owned());
    session
}

fn texts(state: &UiState) -> Vec<String> {
    state
        .transcript()
        .rows()
        .iter()
        .map(|row| row.text.clone())
        .collect()
}

fn finish_worker(state: &mut UiState, event: WorkerEvent, journal_exists: bool) {
    state.dispatch(UiAction::WorkerEvent {
        job: JobId(1),
        event,
    });
    state.dispatch(UiAction::WorkerExited {
        job: JobId(1),
        code: Some(0),
        journal_exists,
    });
}

#[test]
fn refused_resume_keeps_rows_selection_and_saved_place() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let (id, _, _) = store_interrupted_with_two_rows(temp.path(), &root);
    let mut state = state_at(&root);
    state.open_session(&id);
    assert_eq!(texts(&state), ["前", "後"]);
    state.dispatch(UiAction::Resume);
    finish_worker(
        &mut state,
        WorkerEvent::Refused("前回の実行とプログラムが違います".to_owned()),
        true,
    );
    assert_eq!(texts(&state), ["前", "後"]);
    assert!(matches!(
        state.run.state(),
        RunState::Failed {
            resumable: true,
            ..
        }
    ));
    state.on_window_close();
    let saved = load_session(&root, &id);
    assert_eq!(saved.last_viewed_row, Some(RowKey { region: 0, line: 0 }));
    assert_eq!(saved.last_top_row, Some(RowKey { region: 1, line: 0 }));
}

#[test]
fn paused_resume_before_replay_ends_keeps_rows_and_selection() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let (id, _, _) = store_interrupted_with_two_rows(temp.path(), &root);
    let mut state = state_at(&root);
    state.open_session(&id);
    state.dispatch(UiAction::Resume);
    state.dispatch(UiAction::Pause);
    finish_worker(&mut state, WorkerEvent::Paused, true);
    assert!(matches!(state.run.state(), RunState::Paused(_)));
    assert_eq!(texts(&state), ["前", "後"]);
    assert_eq!(state.selected, Some(RowKey { region: 0, line: 0 }));
    state.on_window_close();
    let saved = load_session(&root, &id);
    assert_eq!(saved.last_viewed_row, Some(RowKey { region: 0, line: 0 }));
    assert_eq!(saved.last_top_row, Some(RowKey { region: 1, line: 0 }));
}

#[test]
fn a_replayed_resume_does_not_show_rows_twice() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let (id, _, _) = store_interrupted_with_two_rows(temp.path(), &root);
    let mut state = state_at(&root);
    state.open_session(&id);
    state.dispatch(UiAction::Resume);
    state.dispatch(region_heard(0, 16_000, "前"));
    state.dispatch(region_heard(16_000, 32_000, "後"));
    assert_eq!(texts(&state), ["前", "後"]);
    finish_worker(&mut state, WorkerEvent::Paused, true);
    assert_eq!(texts(&state), ["前", "後"]);
    assert_eq!(state.transcript().rows().len(), 2);
    assert_eq!(state.selected, Some(RowKey { region: 0, line: 0 }));
}

#[test]
fn back_from_setup_again_restores_the_failed_session() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let audio = write_audio(temp.path(), "会議.wav");
    let library = open_library(&root);
    let id = library
        .create(stored_session(
            SessionStatus::Failed {
                failure: Failure::Refused("理由".to_owned()),
                reached: SamplePos::new(16_000),
                settled: SamplePos::ZERO,
            },
            &audio,
            temp.path(),
            1_700_000_000_000,
        ))
        .unwrap();
    let mut fixture = JournalFixture::new();
    fixture.region(0, 0, 16_000, "途中");
    fixture.write(&library.journal_path(&id));
    let mut runtime = rune::Runtime::new(
        state_at(&root),
        view,
        (1000.0, 700.0),
        rune::Env::new(true, 1.0),
    );
    settle(&mut runtime, 4);
    runtime.update(|state, _| state.open_session(&id));
    settle(&mut runtime, 4);
    assert_eq!(texts(&runtime.state), ["途中"]);
    runtime.click("failure-setup-again");
    settle(&mut runtime, 4);
    runtime.click("workbench-back");
    settle(&mut runtime, 6);
    assert_eq!(texts(&runtime.state), ["途中"]);
    assert!(runtime.state.run.state().resumable_job().is_some());
    assert!(matches!(
        runtime.state.notice(),
        Some((Notice::Failure, ref message)) if message.contains("理由")
    ));
    assert!(element(&runtime, "failure-resume").is_some());
    assert!(element(&runtime, "failure-setup-again").is_some());
}

#[test]
fn failed_session_without_journal_reports_only_the_failure_and_reopens_setup_from_its_row() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let audio = write_audio(temp.path(), "会議.wav");
    let library = open_library(&root);
    let id = library
        .create(stored_session(
            SessionStatus::Failed {
                failure: Failure::Refused("出力先に同じ名前のファイルがあります".to_owned()),
                reached: SamplePos::ZERO,
                settled: SamplePos::ZERO,
            },
            &audio,
            temp.path(),
            1_700_000_000_000,
        ))
        .unwrap();
    let mut runtime = rune::Runtime::new(
        state_at(&root),
        view,
        (1000.0, 700.0),
        rune::Env::new(true, 1.0),
    );
    settle(&mut runtime, 4);
    let key = sidebar::session_widget_key(&id);
    runtime.click(&key);
    settle(&mut runtime, 4);
    assert!(runtime.state.shows_workbench());
    assert!(matches!(
        runtime.state.notice(),
        Some((Notice::Failure, ref message))
            if message.contains("出力先に同じ名前のファイルがあります")
                && !message.contains("文字起こし")
    ));
    runtime.click("workbench-back");
    settle(&mut runtime, 6);
    assert!(!runtime.state.shows_workbench());
    assert!(element(&runtime, &key).is_some());
    runtime.click(&key);
    settle(&mut runtime, 6);
    assert!(runtime.state.shows_workbench());
}

#[test]
fn missing_journal_is_still_reported_for_paused_and_finished_sessions() {
    for status in [
        SessionStatus::Interrupted {
            reached: SamplePos::new(16_000),
            settled: SamplePos::ZERO,
        },
        SessionStatus::Done {
            lines: 1,
            length: SamplePos::new(16_000),
            skipped: None,
        },
    ] {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("data");
        let audio = write_audio(temp.path(), "会議.wav");
        let library = open_library(&root);
        let id = library
            .create(stored_session(
                status,
                &audio,
                temp.path(),
                1_700_000_000_000,
            ))
            .unwrap();
        let mut state = state_at(&root);
        state.open_session(&id);
        assert!(matches!(
            state.notice(),
            Some((Notice::Session, ref message)) if message.contains("文字起こし")
        ));
    }
}

#[test]
fn published_txt_with_its_journal_opens_and_stores_as_finished() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let audio = write_audio(temp.path(), "会議.wav");
    let library = open_library(&root);
    let mut session = stored_session(
        SessionStatus::Interrupted {
            reached: SamplePos::new(32_000),
            settled: SamplePos::ZERO,
        },
        &audio,
        temp.path(),
        1_700_000_000_000,
    );
    session.length = Some(SamplePos::new(32_000));
    let output = PathBuf::from(&session.output);
    let id = library.create(session).unwrap();
    let mut fixture = JournalFixture::new();
    fixture.region(0, 0, 16_000, "前");
    fixture.region(1, 16_000, 32_000, "後");
    fixture.ending(2, 32_000);
    fixture.write(&library.journal_path(&id));
    fs::write(&output, "前\n後\n").unwrap();

    let listing = open_library(&root).list().unwrap();
    assert_eq!(
        listing.sessions[0].session.status,
        SessionStatus::Done {
            lines: 2,
            length: SamplePos::new(32_000),
            skipped: None,
        }
    );
    let raw = fs::read_to_string(session_file_path(&root, &id)).unwrap();
    assert_eq!(
        Session::decode(&raw).unwrap().status,
        listing.sessions[0].session.status
    );
    assert_eq!(
        load_session(&root, &id).status,
        listing.sessions[0].session.status
    );
    let mut state = state_at(&root);
    let view = state.shelf_view_cached();
    assert_eq!(
        view.main[0].state,
        umayado_ui_model::shelf::SessionState::Done
    );
    drop(view);
    state.open_session(&id);
    assert!(matches!(state.run.state(), RunState::Completed { .. }));
    assert_eq!(texts(&state), ["前", "後"]);
    assert!(state.transcript().is_finished());
    assert_eq!(state.notice(), None);
}

#[test]
fn ending_frame_without_a_matching_txt_does_not_make_the_session_finished() {
    for foreign_output in [None, Some("別のファイル\n")] {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("data");
        let audio = write_audio(temp.path(), "会議.wav");
        let library = open_library(&root);
        let mut session = stored_session(
            SessionStatus::Interrupted {
                reached: SamplePos::new(16_000),
                settled: SamplePos::ZERO,
            },
            &audio,
            temp.path(),
            1_700_000_000_000,
        );
        session.length = Some(SamplePos::new(16_000));
        let output = PathBuf::from(&session.output);
        let id = library.create(session).unwrap();
        let mut fixture = JournalFixture::new();
        fixture.region(0, 0, 16_000, "保存");
        fixture.ending(1, 16_000);
        fixture.write(&library.journal_path(&id));
        if let Some(text) = foreign_output {
            fs::write(&output, text).unwrap();
        }
        let listing = open_library(&root).list().unwrap();
        assert!(matches!(
            listing.sessions[0].session.status,
            SessionStatus::Interrupted { .. }
        ));
        let mut state = state_at(&root);
        let view = state.shelf_view_cached();
        assert_eq!(
            view.main[0].state,
            umayado_ui_model::shelf::SessionState::Paused
        );
        drop(view);
        state.open_session(&id);
        assert!(matches!(state.run.state(), RunState::Paused(_)));
        assert!(state.run.state().resumable_job().is_some());
    }
}

#[test]
fn published_speaker_output_with_its_journal_opens_as_finished() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let audio = write_audio(temp.path(), "会議.wav");
    let library = open_library(&root);
    let mut session = with_speakers(stored_session(
        SessionStatus::Interrupted {
            reached: SamplePos::new(32_000),
            settled: SamplePos::ZERO,
        },
        &audio,
        temp.path(),
        1_700_000_000_000,
    ));
    session.length = Some(SamplePos::new(32_000));
    let output = PathBuf::from(&session.output);
    let id = library.create(session).unwrap();
    let mut fixture = JournalFixture::new();
    fixture.region(0, 0, 16_000, "前");
    fixture.region(1, 16_000, 32_000, "後");
    fixture.turns(&[(0, 16_000, 0), (16_000, 32_000, 1)]);
    fixture.ending(2, 32_000);
    fixture.write(&library.journal_path(&id));
    fs::write(&output, "[話者1] 前\n[話者2] 後\n").unwrap();
    let listing = open_library(&root).list().unwrap();
    assert!(matches!(
        listing.sessions[0].session.status,
        SessionStatus::Done { lines: 2, .. }
    ));
    let mut state = state_at(&root);
    state.open_session(&id);
    assert!(matches!(state.run.state(), RunState::Completed { .. }));
    assert_eq!(texts(&state), ["前", "後"]);
}

#[test]
fn cut_finished_journal_shows_remaining_rows_and_says_some_are_missing() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let audio = write_audio(temp.path(), "会議.wav");
    let library = open_library(&root);
    let id = library
        .create(stored_session(
            SessionStatus::Done {
                lines: 2,
                length: SamplePos::new(32_000),
                skipped: None,
            },
            &audio,
            temp.path(),
            1_700_000_000_000,
        ))
        .unwrap();
    let mut fixture = JournalFixture::new();
    fixture.region(0, 0, 16_000, "前");
    let keep = fixture.bytes.len() + 30;
    fixture.region(1, 16_000, 32_000, "後");
    fixture.ending(2, 32_000);
    fixture.bytes.truncate(keep);
    fixture.write(&library.journal_path(&id));
    let mut state = state_at(&root);
    state.open_session(&id);
    assert_eq!(texts(&state), ["前"]);
    assert!(state.transcript().is_finished());
    assert!(matches!(
        state.notice(),
        Some((Notice::Session, ref message)) if message.contains("欠け")
    ));
}

#[test]
fn finished_session_with_fewer_lines_than_recorded_says_some_are_missing() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let audio = write_audio(temp.path(), "会議.wav");
    let library = open_library(&root);
    let id = library
        .create(stored_session(
            SessionStatus::Done {
                lines: 2,
                length: SamplePos::new(16_000),
                skipped: None,
            },
            &audio,
            temp.path(),
            1_700_000_000_000,
        ))
        .unwrap();
    let mut fixture = JournalFixture::new();
    fixture.region(0, 0, 16_000, "前");
    fixture.ending(1, 16_000);
    fixture.write(&library.journal_path(&id));
    let mut state = state_at(&root);
    state.open_session(&id);
    assert_eq!(texts(&state), ["前"]);
    assert!(matches!(
        state.notice(),
        Some((Notice::Session, ref message)) if message.contains("欠け")
    ));
}

#[test]
fn intact_finished_sessions_show_no_missing_notice_plain_or_with_speakers() {
    for speakers in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("data");
        let audio = write_audio(temp.path(), "会議.wav");
        let library = open_library(&root);
        let mut session = stored_session(
            SessionStatus::Done {
                lines: 2,
                length: SamplePos::new(32_000),
                skipped: None,
            },
            &audio,
            temp.path(),
            1_700_000_000_000,
        );
        if speakers {
            session = with_speakers(session);
        }
        let id = library.create(session).unwrap();
        let mut fixture = JournalFixture::new();
        fixture.region(0, 0, 16_000, "前");
        fixture.region(1, 16_000, 32_000, "後");
        if speakers {
            fixture.turns(&[(0, 16_000, 0), (16_000, 32_000, 1)]);
        }
        fixture.ending(2, 32_000);
        fixture.write(&library.journal_path(&id));
        let mut state = state_at(&root);
        state.open_session(&id);
        assert_eq!(texts(&state), ["前", "後"]);
        assert_eq!(state.notice(), None, "speakers={speakers}");
    }
}

#[test]
fn setup_shows_the_output_name_the_worker_receives_and_keeps_a_typed_name() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let audio = write_audio(temp.path(), "会議.wav");
    let library = open_library(&root);
    let mut sessions = Vec::new();
    for output in ["一回目.txt", "二回目.txt"] {
        let mut session = stored_session(
            SessionStatus::Failed {
                failure: Failure::Refused("理由".to_owned()),
                reached: SamplePos::ZERO,
                settled: SamplePos::ZERO,
            },
            &audio,
            temp.path(),
            1_700_000_000_000,
        );
        session.output = temp.path().join(output).to_string_lossy().into_owned();
        sessions.push(library.create(session).unwrap());
    }
    let (host, shared) = ScriptedHost::new();
    let mut state = state_with(host, &root);
    state.install_demo_models(demo_data::demo_catalog());
    state.open_session(&sessions[0]);
    assert_eq!(state.output_name_edit.text, "一回目.txt");
    state.leave_setup();
    state.open_session(&sessions[1]);
    assert_eq!(state.output_name_edit.text, "二回目.txt");
    let shown = state.output_name_edit.text.clone();
    let mut tx = Tx::default();
    state.start_from_panel(&mut tx);
    let sent = shared.lock().unwrap().specs[0]
        .output
        .as_path()
        .file_name()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    assert_eq!(shown, sent);

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let audio = write_audio(temp.path(), "会議.wav");
    let library = open_library(&root);
    let session = stored_session(
        SessionStatus::Failed {
            failure: Failure::Refused("理由".to_owned()),
            reached: SamplePos::ZERO,
            settled: SamplePos::ZERO,
        },
        &audio,
        temp.path(),
        1_700_000_000_000,
    );
    let id = library.create(session).unwrap();
    let mut state = state_at(&root);
    state.install_demo_models(demo_data::demo_catalog());
    state.open_session(&id);
    let before = state.output_name_edit.text.clone();
    state.output_name_edit.replace_text("入力中.txt");
    state.dispatch(UiAction::DismissBanner);
    assert_eq!(state.output_name_edit.text, "入力中.txt");
    assert_ne!(state.output_name_edit.text, before);
    assert!(state.poll(Instant::now(), &mut tx));
    assert_eq!(
        state
            .setup_output()
            .and_then(|output| output.as_path().file_name())
            .map(|name| name.to_string_lossy().into_owned()),
        Some("入力中.txt".to_owned())
    );
}

#[test]
fn a_new_job_from_an_archived_failure_returns_the_session_to_the_main_list() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let old = write_audio(temp.path(), "古い.wav");
    let new = write_audio(temp.path(), "新しい.wav");
    let mut session = stored_session(
        SessionStatus::Failed {
            failure: Failure::Crashed { code: None },
            reached: SamplePos::ZERO,
            settled: SamplePos::ZERO,
        },
        &old,
        temp.path(),
        1_700_000_000_000,
    );
    session.archived = true;
    let id = open_library(&root).create(session).unwrap();
    let mut state = state_at(&root);
    state.open_session(&id);
    start_demo_job(&mut state, &new);
    finish_worker(
        &mut state,
        WorkerEvent::Finished(Summary {
            lines: 1,
            length: SamplePos::new(16_000),
            skipped: None,
        }),
        true,
    );
    state.flush_sessions();
    let view = state.shelf_view_cached();
    assert!(view.main.iter().any(|row| row.name == "新しい"));
    assert_eq!(view.archive_count, 0);
    drop(view);
    let saved = load_session(&root, &id);
    assert!(!saved.archived);
    assert_eq!(saved.name, "新しい");
}

fn resumed_and_replayed(temp: &Path, root: &Path) -> (UiState, SessionId) {
    let (id, _, _) = store_interrupted_with_two_rows(temp, root);
    let mut state = state_at(root);
    state.open_session(&id);
    assert_eq!(state.selected, Some(RowKey { region: 0, line: 0 }));
    state.dispatch(UiAction::Resume);
    state.dispatch(region_heard(0, 16_000, "前"));
    state.dispatch(region_heard(16_000, 32_000, "後"));
    (state, id)
}

fn replayed_endings() -> [(&'static str, Option<WorkerEvent>, Option<i32>); 3] {
    [
        ("paused", Some(WorkerEvent::Paused), Some(0)),
        (
            "finished",
            Some(WorkerEvent::Finished(Summary {
                lines: 2,
                length: SamplePos::new(32_000),
                skipped: None,
            })),
            Some(0),
        ),
        ("failed", None, Some(7)),
    ]
}

fn finish_replayed_worker(state: &mut UiState, event: Option<WorkerEvent>, code: Option<i32>) {
    if let Some(event) = event {
        state.dispatch(UiAction::WorkerEvent {
            job: JobId(1),
            event,
        });
    }
    state.dispatch(UiAction::WorkerExited {
        job: JobId(1),
        code,
        journal_exists: true,
    });
}

#[test]
fn a_row_chosen_while_the_job_runs_stays_chosen_when_it_ends() {
    for (label, event, code) in replayed_endings() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("data");
        let (mut state, _) = resumed_and_replayed(temp.path(), &root);
        state.selected = Some(RowKey { region: 1, line: 0 });
        finish_replayed_worker(&mut state, event, code);
        assert_eq!(
            state.selected,
            Some(RowKey { region: 1, line: 0 }),
            "{label}"
        );
    }
}

#[test]
fn a_replayed_job_does_not_scroll_when_it_ends() {
    for (label, event, code) in replayed_endings() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("data");
        let (mut state, _) = resumed_and_replayed(temp.path(), &root);
        state.pending_scroll = None;
        state.visible = 1..2;
        finish_replayed_worker(&mut state, event, code);
        assert!(state.pending_scroll.is_none(), "{label}");
    }
}

#[test]
fn missing_rows_at_exit_restore_the_saved_scroll_place() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let (id, _, _) = store_interrupted_with_two_rows(temp.path(), &root);
    let mut state = state_at(&root);
    state.open_session(&id);
    state.dispatch(UiAction::Resume);
    state.pending_scroll = None;
    finish_worker(&mut state, WorkerEvent::Paused, true);
    assert_eq!(state.selected, Some(RowKey { region: 0, line: 0 }));
    assert_eq!(
        state.pending_scroll,
        Some(PendingScroll::Top(RowKey { region: 1, line: 0 }))
    );
}

#[test]
fn pressing_the_row_of_the_open_session_keeps_the_speaker_filter() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let (id, _, _) = store_interrupted_with_two_rows(temp.path(), &root);
    let mut state = state_at(&root);
    state.open_session(&id);
    state.toggle_speaker(0);
    assert!(!state.speaker_filter.is_all());
    let selected = state.selected;
    let listen_id = state.listen_id;
    state.open_session(&id);
    assert!(!state.speaker_filter.is_all());
    assert_eq!(state.selected, selected);
    assert_eq!(state.listen_id, listen_id);
}

#[test]
fn cancelled_session_stays_out_of_the_list_even_when_its_txt_matches() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let audio = write_audio(temp.path(), "会議.wav");
    let library = open_library(&root);
    let mut session = stored_session(
        SessionStatus::Interrupted {
            reached: SamplePos::new(32_000),
            settled: SamplePos::ZERO,
        },
        &audio,
        temp.path(),
        1_700_000_000_000,
    );
    session.length = Some(SamplePos::new(32_000));
    let output = PathBuf::from(&session.output);
    let id = library.create(session).unwrap();
    let mut fixture = JournalFixture::new();
    fixture.region(0, 0, 16_000, "前");
    fixture.region(1, 16_000, 32_000, "後");
    fixture.ending(2, 32_000);
    fixture.write(&library.journal_path(&id));
    fs::write(&output, "前\n後\n").unwrap();
    library.mark_cancelled(&id).unwrap();
    let listing = library.list().unwrap();
    assert!(listing.sessions.iter().all(|stored| stored.id != id));
}

#[test]
fn repairing_a_published_session_keeps_its_stored_label_when_labels_are_unreadable() {
    for operation in ["update", "load"] {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("data");
        let audio = write_audio(temp.path(), "会議.wav");
        let library = open_library(&root);
        let mut session = stored_session(
            SessionStatus::Interrupted {
                reached: SamplePos::new(32_000),
                settled: SamplePos::ZERO,
            },
            &audio,
            temp.path(),
            1_700_000_000_000,
        );
        session.label = LabelId::new(9);
        session.length = Some(SamplePos::new(32_000));
        let output = PathBuf::from(&session.output);
        let id = library.create(session).unwrap();
        let mut fixture = JournalFixture::new();
        fixture.region(0, 0, 16_000, "前");
        fixture.region(1, 16_000, 32_000, "後");
        fixture.ending(2, 32_000);
        fixture.write(&library.journal_path(&id));
        fs::write(&output, "前\n後\n").unwrap();
        let labels = root.join("labels");
        fs::create_dir(&labels).unwrap();
        match operation {
            "update" => {
                let updated = library
                    .update(&id, |session| session.name = "changed".to_owned())
                    .unwrap();
                assert_eq!(updated.name, "changed");
            }
            _ => {
                let loaded = library.load(&id).unwrap();
                assert!(matches!(loaded.status, SessionStatus::Done { .. }));
            }
        }
        let raw =
            Session::decode(&fs::read_to_string(session_file_path(&root, &id)).unwrap()).unwrap();
        assert_eq!(raw.label, LabelId::new(9), "{operation}");
        assert!(
            matches!(
                raw.status,
                SessionStatus::Done {
                    lines: 2,
                    length,
                    ..
                } if length == SamplePos::new(32_000)
            ),
            "{operation}"
        );
    }
}

#[test]
fn rows_of_a_running_session_never_reach_another_session_in_view() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let audio_a = write_audio(temp.path(), "A.wav");
    let audio_b = write_audio(temp.path(), "B.wav");
    let library = open_library(&root);
    let session_b = stored_session(
        SessionStatus::Interrupted {
            reached: SamplePos::new(16_000),
            settled: SamplePos::ZERO,
        },
        &audio_b,
        temp.path(),
        1_700_000_000_000,
    );
    let id_b = library.create(session_b.clone()).unwrap();
    let mut fixture = JournalFixture::new();
    fixture.region(0, 0, 16_000, "Bの行");
    fixture.write(&library.journal_path(&id_b));

    let mut state = state_at(&root);
    start_demo_job(&mut state, &audio_a);
    let id_a = state.open_session_id().cloned().expect("session A");
    state.dispatch(region_heard(0, 16_000, "Aの行1"));
    assert_eq!(texts(&state), ["Aの行1"]);

    let loaded = state.load_transcript(&id_b, &session_b);
    state.view = InView::Session(id_b.clone());
    state.read = loaded.projection;
    state.refresh_shown();
    assert_eq!(texts(&state), ["Bの行"]);

    state.dispatch(region_heard(16_000, 32_000, "Aの行2"));
    assert_eq!(texts(&state), ["Bの行"]);
    assert_eq!(
        state
            .live
            .get(&id_a)
            .expect("live A")
            .transcript()
            .rows()
            .len(),
        2
    );

    state.dispatch(UiAction::WorkerEvent {
        job: JobId(1),
        event: WorkerEvent::Finished(Summary {
            lines: 2,
            length: SamplePos::new(32_000),
            skipped: None,
        }),
    });
    state.dispatch(UiAction::WorkerExited {
        job: JobId(1),
        code: Some(0),
        journal_exists: true,
    });
    assert_eq!(texts(&state), ["Bの行"]);
    assert!(state.live.is_empty());
    state.flush_sessions();
    assert_eq!(
        load_session(&root, &id_a).status,
        SessionStatus::Done {
            lines: 2,
            length: SamplePos::new(32_000),
            skipped: None,
        }
    );
}

#[test]
fn a_finished_job_hands_its_rows_to_the_view_of_its_own_session() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let audio = write_audio(temp.path(), "会議.wav");
    let mut state = state_at(&root);
    start_demo_job(&mut state, &audio);
    let id = state.open_session_id().cloned().expect("session id");
    let journal = state.sessions.journal_path(&id).expect("journal path");
    fs::write(&journal, b"journal").unwrap();
    state.dispatch(region_heard(0, 16_000, "引き継ぐ行"));
    state.dispatch(UiAction::WorkerEvent {
        job: JobId(1),
        event: WorkerEvent::Finished(Summary {
            lines: 1,
            length: SamplePos::new(16_000),
            skipped: None,
        }),
    });
    state.dispatch(UiAction::WorkerExited {
        job: JobId(1),
        code: Some(0),
        journal_exists: true,
    });
    assert!(state.live.is_empty());
    assert_eq!(texts(&state), ["引き継ぐ行"]);
    assert_eq!(state.read.rows().len(), 1);
    assert_eq!(state.transcript().rows()[0].text, "引き継ぐ行");
}

#[test]
fn dropping_files_while_a_job_runs_is_refused_and_changes_nothing() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let audio = write_audio(temp.path(), "会議.wav");
    let other = write_audio(temp.path(), "別の.wav");
    let mut state = state_at(&root);
    start_demo_job(&mut state, &audio);
    let id = state.open_session_id().cloned().expect("session id");
    state.dispatch(region_heard(0, 16_000, "残る"));
    state.dispatch(UiAction::DropFiles(vec![other]));
    assert_eq!(state.run.banner(), Some(Banner::Busy));
    assert_eq!(state.open_session_id(), Some(&id));
    assert_eq!(texts(&state), ["残る"]);
    assert_eq!(
        state.notice().map(|(notice, _)| notice),
        Some(Notice::Banner)
    );
    state.dispatch(UiAction::DismissBanner);
    assert_eq!(state.run.banner(), None);
    assert_eq!(texts(&state), ["残る"]);
}

#[test]
fn cancelling_a_job_deletes_only_its_own_folder_when_another_session_is_in_view() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let audio_a = write_audio(temp.path(), "A.wav");
    let audio_b = write_audio(temp.path(), "B.wav");
    let library = open_library(&root);
    let session_b = stored_session(
        SessionStatus::Interrupted {
            reached: SamplePos::new(16_000),
            settled: SamplePos::ZERO,
        },
        &audio_b,
        temp.path(),
        1_700_000_000_000,
    );
    let id_b = library.create(session_b.clone()).unwrap();
    let mut fixture = JournalFixture::new();
    fixture.region(0, 0, 16_000, "Bの行");
    fixture.write(&library.journal_path(&id_b));

    let mut state = state_at(&root);
    start_demo_job(&mut state, &audio_a);
    let id_a = state.open_session_id().cloned().expect("session A");
    let job_a = state
        .run
        .state()
        .active_job()
        .map(|job| job.id())
        .expect("active job");
    let journal_a = state.sessions.journal_path(&id_a).expect("journal A");
    fs::write(&journal_a, b"journal").unwrap();
    let dir_a = root.join("records").join(id_a.as_str());
    let dir_b = root.join("records").join(id_b.as_str());
    assert!(dir_a.exists());
    assert!(dir_b.exists());
    let before_b = load_session(&root, &id_b);

    let loaded = state.load_transcript(&id_b, &session_b);
    state.view = InView::Session(id_b.clone());
    state.read = loaded.projection;
    state.refresh_shown();
    assert_eq!(texts(&state), ["Bの行"]);

    state.dispatch(UiAction::WorkerEvent {
        job: job_a,
        event: WorkerEvent::Progress(Progress {
            decoded: SamplePos::new(16_000),
            total: Some(SamplePos::new(32_000)),
            replayed: false,
        }),
    });
    state.dispatch(UiAction::Pause);
    state.flush_sessions();
    assert_eq!(
        load_session(&root, &id_a).length,
        Some(SamplePos::new(32_000))
    );
    assert_eq!(load_session(&root, &id_b), before_b);

    state.dispatch(UiAction::Cancel);
    assert!(matches!(state.run.state(), RunState::Cancelling { .. }));
    assert!(dir_a.join("cancel").exists());
    assert!(!dir_b.join("cancel").exists());
    state.dispatch(UiAction::WorkerExited {
        job: job_a,
        code: Some(0),
        journal_exists: true,
    });
    state.flush_sessions();
    assert!(!dir_a.exists(), "the cancelled job's folder stayed");
    assert!(dir_b.exists(), "another session's folder was deleted");
    assert_eq!(load_session(&root, &id_b), before_b);
    assert_eq!(state.open_session_id(), Some(&id_b));
    assert_eq!(texts(&state), ["Bの行"]);
    assert!(state.live.is_empty());
    assert!(
        state
            .sessions
            .sessions()
            .iter()
            .all(|stored| stored.id != id_a)
    );
}

#[test]
fn late_messages_and_deadlines_of_an_old_job_change_nothing() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let audio_a = write_audio(temp.path(), "A.wav");
    let audio_b = write_audio(temp.path(), "B.wav");
    let mut state = state_at(&root);
    start_demo_job(&mut state, &audio_a);
    let job_a = state
        .run
        .state()
        .active_job()
        .map(|job| job.id())
        .expect("job A");
    state.dispatch(UiAction::WorkerEvent {
        job: job_a,
        event: WorkerEvent::Finished(Summary {
            lines: 0,
            length: SamplePos::new(16_000),
            skipped: None,
        }),
    });
    state.dispatch(UiAction::WorkerExited {
        job: job_a,
        code: Some(0),
        journal_exists: true,
    });

    state.dispatch(UiAction::PickFile(audio_b));
    state.start_job();
    let job_b = state
        .run
        .state()
        .active_job()
        .map(|job| job.id())
        .expect("job B");
    assert_ne!(job_a, job_b);
    assert!(matches!(state.run.state(), RunState::Running(_)));

    state.dispatch(UiAction::WorkerEvent {
        job: job_a,
        event: WorkerEvent::RegionHeard(HeardRegion {
            span: span(0, 16_000),
            heard: umayado_core::speakers::Recognition::from("古い行".to_owned()),
        }),
    });
    state.dispatch(UiAction::WorkerEvent {
        job: job_a,
        event: WorkerEvent::Progress(Progress {
            decoded: SamplePos::new(8_000),
            total: Some(SamplePos::new(32_000)),
            replayed: false,
        }),
    });
    state.dispatch(UiAction::CancelTimedOut(job_a));
    state.dispatch(UiAction::WorkerExited {
        job: job_a,
        code: Some(1),
        journal_exists: false,
    });
    assert!(matches!(state.run.state(), RunState::Running(_)));
    assert_eq!(
        state.run.state().active_job().map(|job| job.id()),
        Some(job_b)
    );
    assert_eq!(texts(&state), Vec::<String>::new());

    state.dispatch(UiAction::WorkerEvent {
        job: job_b,
        event: WorkerEvent::RegionHeard(HeardRegion {
            span: span(0, 16_000),
            heard: umayado_core::speakers::Recognition::from("Bの行".to_owned()),
        }),
    });
    assert_eq!(texts(&state), ["Bの行"]);
}

#[test]
fn a_refused_drop_leaves_the_open_session_on_screen() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let audio = write_audio(temp.path(), "会議.wav");
    let library = open_library(&root);
    let id = library
        .create(stored_session(
            SessionStatus::Interrupted {
                reached: SamplePos::new(16_000),
                settled: SamplePos::ZERO,
            },
            &audio,
            temp.path(),
            1_700_000_000_000,
        ))
        .unwrap();
    let mut fixture = JournalFixture::new();
    fixture.region(0, 0, 16_000, "途中");
    fixture.write(&library.journal_path(&id));
    let mut state = state_at(&root);
    state.open_session(&id);
    state.dispatch(UiAction::DropFiles(vec![
        PathBuf::from("一.wav"),
        PathBuf::from("二.wav"),
    ]));
    assert!(!state.shows_workbench());
    assert_eq!(texts(&state), ["途中"]);
    assert!(state.run.state().resumable_job().is_some());
    assert!(matches!(
        state.notice(),
        Some((_, ref message)) if message.contains("1 つずつ")
    ));
    state.dispatch(UiAction::DropFiles(Vec::new()));
    assert!(!state.shows_workbench());
}
