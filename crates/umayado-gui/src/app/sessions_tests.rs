use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use crate::bridge::FromWorker;
use proptest::prelude::*;
use sha2::{Digest, Sha256};
use umayado_core::SamplePos;
use umayado_ui_model::eta::Progress;
use umayado_ui_model::jobs::{Failure, JobId, Phase, threads_beside};
use umayado_ui_model::projection::{HeardRegion, SettledTurns};
use umayado_ui_model::protocol::{
    JobPath, ModelChoice, ModelSelection, SkippedAudio, Summary, WorkerEvent,
};
use umayado_ui_model::session::{LabelId, Session, SessionId, SessionStatus};
use umayado_ui_model::settings::Limit;
use umayado_ui_model::shelf::{EmptyList, SessionState};

use super::vocabulary_tests::vocabulary_lines;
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

fn state_with(host: impl WorkerHost + 'static, root: &Path) -> UiState {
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

pub(super) fn state_at(root: &Path) -> UiState {
    state_with(ScriptedHost::new().0, root)
}

pub(super) fn write_audio(dir: &Path, name: &str) -> PathBuf {
    let path = dir.join(name);
    fs::write(&path, b"audio").unwrap();
    path
}

fn start_demo_job(state: &mut UiState, audio: &Path) {
    state.install_demo_models(demo_data::demo_catalog());
    let (_selection, models) = state.ready_selection().expect("demo models");
    state.remember_models(&models);
    state.pick_file(audio.to_path_buf());
    state.start_job();
}

pub(super) fn open_library(root: &Path) -> umayado_sessions::Library {
    umayado_sessions::Library::open(root).unwrap()
}

fn job_of_session(state: &UiState, id: &SessionId) -> Option<JobId> {
    state
        .jobs
        .running()
        .iter()
        .find(|job| &job.session == id)
        .map(|job| job.id)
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

pub(super) fn stored_session(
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

pub(super) struct JournalFixture {
    nonce: [u8; 16],
    bytes: Vec<u8>,
}

impl JournalFixture {
    pub(super) fn new() -> Self {
        let nonce = [0x5a_u8; 16];
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"UMAYADO1");
        bytes.extend_from_slice(&[0x33_u8; 32]);
        bytes.extend_from_slice(&nonce);
        let checksum = Sha256::digest(&bytes);
        bytes.extend_from_slice(&checksum);
        Self { nonce, bytes }
    }

    pub(super) fn region(&mut self, ordinal: u64, start: u64, end: u64, text: &str) {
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

    pub(super) fn turns(&mut self, turns: &[(u64, u64, u32)]) {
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

    pub(super) fn ending(&mut self, lines: u64, length: u64) {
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

    pub(super) fn write(&self, path: &Path) {
        fs::write(path, &self.bytes).unwrap();
    }
}

fn span(start: u64, end: u64) -> Span {
    Span::new(SamplePos::new(start), SamplePos::new(end)).unwrap()
}

fn progress(decoded: u64, total: Option<u64>) -> WorkerEvent {
    WorkerEvent::Progress(Progress {
        decoded: SamplePos::new(decoded),
        total: total.map(SamplePos::new),
        replayed: false,
    })
}

fn region_heard(start: u64, end: u64, text: &str) -> WorkerEvent {
    WorkerEvent::RegionHeard(HeardRegion {
        span: span(start, end),
        heard: umayado_core::speakers::Recognition::from(text.to_owned()),
    })
}

fn turns_settled(turns: &[(u64, u64, u32)], watermark: u64) -> WorkerEvent {
    WorkerEvent::TurnsSettled(SettledTurns {
        turns: turns
            .iter()
            .map(|&(start, end, speaker)| umayado_core::speakers::Turn {
                span: span(start, end),
                speaker,
            })
            .collect(),
        watermark: SamplePos::new(watermark),
    })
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
    state.worker_event(JobId(1), progress(32_000, Some(48_000)));
    state.worker_event(
        JobId(1),
        WorkerEvent::Finished(Summary {
            lines: 2,
            length: SamplePos::new(48_000),
            skipped: None,
        }),
    );
    state.worker_exited(JobId(1), Some(0));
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
    state.worker_event(JobId(1), progress(16_000, Some(32_000)));
    state.worker_event(JobId(1), region_heard(0, 16_000, "はい"));
    state.worker_event(JobId(1), turns_settled(&[(0, 16_000, 0)], 16_000));
    state.worker_event(JobId(1), WorkerEvent::Paused);
    state.worker_exited(JobId(1), Some(0));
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
    state.worker_event(JobId(1), progress(8_000, Some(16_000)));
    state.worker_event(JobId(1), region_heard(0, 8_000, "途中"));
    state.worker_event(
        JobId(1),
        WorkerEvent::Refused("音声を開けません".to_owned()),
    );
    state.worker_exited(JobId(1), Some(0));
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
    state.worker_event(JobId(1), progress(12_000, None));
    state.worker_exited(JobId(1), Some(7));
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

    state.worker_event(JobId(1), progress(16_000, Some(32_000)));
    state.flush_sessions();
    let fresh = load_session(&root, &id);
    assert_eq!(fresh.length, None, "progress was saved before ten seconds");
    assert_eq!(fresh.status, created.status);

    state.clock = Instant::now() - Duration::from_secs(11);
    state.worker_event(JobId(1), progress(32_000, Some(32_000)));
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
    state.worker_event(JobId(1), progress(40_000, Some(64_000)));
    state.pause_view();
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
    state.pick_file(audio.clone());
    state.start_job();
    let id = state.open_session_id().cloned().expect("session id");
    let dir = root.join("records").join(id.as_str());
    assert!(dir.exists());
    let journal = state.sessions.journal_path(&id).expect("journal path");
    fs::write(&journal, b"journal").unwrap();
    fs::remove_file(&asr).unwrap();
    fs::remove_file(&vad).unwrap();
    fs::remove_file(&audio).unwrap();

    state.cancel_view();
    state.worker_exited(JobId(1), Some(0));
    assert!(state.jobs.running().is_empty());
    assert!(state.open_session_id().is_none());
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

    state.worker_event(JobId(1), progress(32_000, Some(48_000)));
    state.worker_event(JobId(1), region_heard(0, 16_000, "はい"));
    state.worker_event(JobId(1), region_heard(16_000, 32_000, "次"));
    state.worker_event(JobId(1), turns_settled(&[(0, 16_000, 0)], 16_000));
    state.worker_event(JobId(1), WorkerEvent::Paused);
    state.worker_exited(JobId(1), Some(0));
    state.flush_sessions();
    let live_rows = state.transcript().rows().to_vec();
    let last_row = RowKey { region: 0, line: 0 };
    let before = load_session(&root, &id);
    state.selected = Some(rid(last_row));
    state.on_window_close();
    let closed = load_session(&root, &id);
    assert_eq!(closed.last_viewed_row, Some(last_row));
    assert_eq!(closed.edited, before.edited);
    let edited = closed.edited;
    drop(state);

    let mut reopened = state_at(&root);
    reopened.open_session(&id);
    assert!(reopened.view_job().is_none());
    assert!(matches!(
        load_session(&root, &id).status,
        SessionStatus::Interrupted { .. }
    ));
    assert_eq!(reopened.transcript().rows(), live_rows.as_slice());
    assert_eq!(reopened.selected, Some(rid(last_row)));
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
    assert!(state.view_job().is_none());
    assert_eq!(
        load_session(&root, &id).status,
        SessionStatus::Done {
            lines: 2,
            length: SamplePos::new(32_000),
            skipped: Some(SkippedAudio {
                count: 1,
                first_at: SamplePos::new(400),
            }),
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
    assert!(runtime.state.view_job().is_none());
    assert!(matches!(
        runtime.state.view_failure(),
        Some(Failure::Refused(reason)) if reason == "理由"
    ));
    assert_eq!(runtime.state.transcript().rows().len(), 1);
    assert!(matches!(
        runtime.state.notice(),
        Some((Notice::Failure, ref message)) if message.contains("理由")
    ));
    assert!(element(&runtime, "failure-resume").is_some());
    assert!(element(&runtime, "failure-setup-again").is_some());

    runtime.update(|state, _| state.resume_view());
    assert_eq!(shared.lock().unwrap().specs.len(), 1);
    runtime.update(|state, _| {
        state.worker_event(JobId(1), WorkerEvent::Refused("また理由".to_owned()));
        state.worker_exited(JobId(1), Some(0));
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

    runtime.update(|state, _| state.setup_again());
    settle(&mut runtime, 4);
    assert!(runtime.state.jobs.running().is_empty());
    assert!(runtime.state.shows_workbench());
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
    let (host, shared) = ScriptedHost::new();
    let mut state = state_with(host, &root);
    state.install_demo_models(demo_data::demo_catalog());
    state.open_session(&id);
    assert!(state.view_job().is_none());
    assert!(state.shows_workbench());
    assert_eq!(
        state.setup_input().map(|path| path.as_path().to_path_buf()),
        Some(old_audio)
    );
    state.pick_file(new_audio.clone());
    state.start_job();
    assert_eq!(state.open_session_id(), Some(&id));
    assert_eq!(
        shared
            .lock()
            .unwrap()
            .specs
            .last()
            .map(|spec| spec.input.as_path().to_path_buf()),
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
        Some((Notice::Session, ref message)) if message.contains("破損")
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
        Some("音声ファイルが見つかりません（移動または削除された可能性があります）")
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
    assert!(state.view_job().is_none());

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
    state.resume_view();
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
    state.worker_event(JobId(1), progress(16_000, Some(32_000)));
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
    state.worker_event(JobId(1), progress(16_000, Some(32_000)));
    state.worker_event(JobId(1), region_heard(0, 16_000, "はい"));
    state.worker_event(JobId(1), WorkerEvent::Paused);
    state.worker_exited(JobId(1), Some(0));
    state.flush_sessions();
    let before = load_session(&root, &id);
    let row = RowKey { region: 0, line: 0 };
    state.selected = Some(rid(row));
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

fn transcript_scroll(runtime: &rune::Runtime<UiState>) -> (f64, f64) {
    let index = runtime
        .tree
        .nodes
        .iter()
        .position(|node| node.named("transcript"))
        .unwrap();
    let id = runtime.tree.nodes[index].id;
    let scroll = runtime.scroll.scrolls.get(&id).unwrap();
    (scroll.offset, scroll.max)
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
    state.pick_file(audio);
    assert!(!state.start_ready());
    state.start_job();
    assert!(state.jobs.running().is_empty());
    assert!(state.open_session_id().is_none());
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
        Some("音声ファイルが見つかりません（移動または削除された可能性があります）")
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
    state.worker_event(JobId(1), progress(16_000, Some(32_000)));
    let job = job_of_session(&state, &id).expect("job");
    state.cancel_view();
    assert!(matches!(
        state.jobs.job(job).map(|job| job.phase),
        Some(Phase::Cancelling { .. })
    ));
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
    state.cancel_view();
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
    state.cancel_view();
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
    state.worker_event(JobId(1), WorkerEvent::Finished(summary));
    let job = job_of_session(&state, &id).expect("job");
    state.cancel_view();
    assert!(matches!(
        state.jobs.job(job).map(|job| job.phase),
        Some(Phase::Cancelling { .. })
    ));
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
    state.resume_view();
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
    assert!(fresh.view_job().is_some());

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
    state.cancel_view();
    state.worker_event(JobId(1), WorkerEvent::Finished(summary));
    state.worker_exited(JobId(1), Some(0));
    assert!(state.view_job().is_none());
    state.flush_sessions();
    assert!(matches!(
        load_session(&root, &id).status,
        SessionStatus::Done { .. }
    ));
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

pub(super) fn with_speakers(mut session: Session) -> Session {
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

pub(super) fn edited_texts(state: &UiState) -> Vec<String> {
    state
        .edited
        .rows()
        .iter()
        .map(|row| row.text.clone())
        .collect()
}

fn finish_worker(state: &mut UiState, event: WorkerEvent) {
    state.worker_event(JobId(1), event);
    state.worker_exited(JobId(1), Some(0));
}

#[test]
fn refused_resume_keeps_rows_selection_and_saved_place() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let (id, _, _) = store_interrupted_with_two_rows(temp.path(), &root);
    let mut state = state_at(&root);
    state.open_session(&id);
    assert_eq!(texts(&state), ["前", "後"]);
    state.resume_view();
    finish_worker(
        &mut state,
        WorkerEvent::Refused("前回の実行とプログラムが違います".to_owned()),
    );
    assert_eq!(texts(&state), ["前", "後"]);
    assert!(state.view_job().is_none());
    assert!(matches!(
        state.view_failure(),
        Some(Failure::Refused(reason)) if reason.contains("プログラム")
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
    state.resume_view();
    state.pause_view();
    finish_worker(&mut state, WorkerEvent::Paused);
    assert!(state.view_job().is_none());
    assert_eq!(texts(&state), ["前", "後"]);
    assert_eq!(state.selected, Some(rid(RowKey { region: 0, line: 0 })));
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
    state.resume_view();
    state.worker_event(JobId(1), region_heard(0, 16_000, "前"));
    state.worker_event(JobId(1), region_heard(16_000, 32_000, "後"));
    assert_eq!(texts(&state), ["前", "後"]);
    finish_worker(&mut state, WorkerEvent::Paused);
    assert_eq!(texts(&state), ["前", "後"]);
    assert_eq!(state.transcript().rows().len(), 2);
    assert_eq!(state.selected, Some(rid(RowKey { region: 0, line: 0 })));
}

fn edit_first_row(state: &mut UiState) {
    let first = rid(RowKey { region: 0, line: 0 });
    state.start_row_edit(first, &mut Tx::default());
    state
        .row_edit_text_mut(first)
        .expect("row edit")
        .replace_text("手で直した。ワイファイ");
    state.commit_row_edit_no_tx();
}

fn resume_and_replay_two_rows(state: &mut UiState, id: &SessionId) -> JobId {
    state.resume_view();
    let job = job_of_session(state, id).expect("resume job");
    state.worker_event(
        job,
        WorkerEvent::Progress(Progress {
            decoded: SamplePos::new(32_000),
            total: Some(SamplePos::new(64_000)),
            replayed: true,
        }),
    );
    state.worker_event(job, region_heard(0, 16_000, "前"));
    state.worker_event(job, region_heard(16_000, 32_000, "後"));
    job
}

#[test]
fn hand_edit_while_paused_survives_resume_replay_and_new_rows() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let (id, _, _) = store_interrupted_with_two_rows(temp.path(), &root);
    let mut state = state_at(&root);
    state.open_session(&id);
    assert_eq!(texts(&state), ["前", "後"]);
    edit_first_row(&mut state);
    assert_eq!(edited_texts(&state), ["手で直した。ワイファイ", "後"]);
    let job = resume_and_replay_two_rows(&mut state, &id);
    assert_eq!(edited_texts(&state), ["手で直した。ワイファイ", "後"]);
    state.worker_event(job, progress(32_000, Some(64_000)));
    assert_eq!(edited_texts(&state), ["手で直した。ワイファイ", "後"]);
    state.worker_event(job, region_heard(32_000, 48_000, "新規"));
    assert_eq!(
        edited_texts(&state),
        ["手で直した。ワイファイ", "後", "新規"]
    );
    state.worker_event(job, WorkerEvent::Paused);
    state.worker_exited(job, Some(0));
    assert_eq!(
        edited_texts(&state),
        ["手で直した。ワイファイ", "後", "新規"]
    );
}

#[test]
fn a_background_job_exports_hand_edited_and_later_rows_to_txt() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let (id, _, library) = store_interrupted_with_two_rows(temp.path(), &root);
    library
        .update(&id, |session| {
            session.vocabulary = Vocabulary::decode("Wi-Fi=ワイファイ").unwrap();
        })
        .unwrap();
    let other_audio = write_audio(temp.path(), "別会議.wav");
    let other_dir = temp.path().join("other");
    fs::create_dir(&other_dir).unwrap();
    let other = library
        .create(stored_session(
            SessionStatus::Done {
                lines: 1,
                length: SamplePos::new(16_000),
                skipped: None,
            },
            &other_audio,
            &other_dir,
            1_700_000_001_000,
        ))
        .unwrap();
    let mut fixture = JournalFixture::new();
    fixture.region(0, 0, 16_000, "別の行");
    fixture.write(&library.journal_path(&other));
    let mut state = state_at(&root);
    state.open_session(&id);
    edit_first_row(&mut state);
    let job = resume_and_replay_two_rows(&mut state, &id);
    state.open_session(&other);
    assert_eq!(state.open_session_id(), Some(&other));
    state.worker_event(job, progress(32_000, Some(64_000)));
    state.worker_event(job, region_heard(32_000, 48_000, "新規"));
    state.worker_event(
        job,
        WorkerEvent::Finished(Summary {
            lines: 3,
            length: SamplePos::new(48_000),
            skipped: None,
        }),
    );
    state.worker_exited(job, Some(0));
    assert_eq!(
        fs::read_to_string(temp.path().join("out.txt")).unwrap(),
        "手で直した。ワイファイ\n後\n新規\n"
    );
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
    assert!(runtime.state.view_failure().is_some());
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
    assert!(state.view_job().is_none());
    assert!(matches!(
        load_session(&root, &id).status,
        SessionStatus::Done { .. }
    ));
    assert_eq!(texts(&state), ["前", "後"]);
    assert!(state.transcript().is_finished());
    assert_eq!(state.notice(), None);
}

#[test]
fn ending_frame_without_a_matching_txt_recovers_finished_and_marks_the_txt_stale() {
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
            SessionStatus::Done { .. }
        ));
        assert!(listing.sessions[0].session.txt_stale);
        let mut state = state_at(&root);
        let view = state.shelf_view_cached();
        assert_eq!(
            view.main[0].state,
            umayado_ui_model::shelf::SessionState::Done
        );
        drop(view);
        state.open_session(&id);
        assert!(state.view_job().is_none());
        assert!(state.view_failure().is_none());
        let loaded = load_session(&root, &id);
        assert!(matches!(loaded.status, SessionStatus::Done { .. }));
        assert!(loaded.txt_stale);
        assert_eq!(texts(&state), ["保存"]);
        assert!(state.transcript().is_finished());
        assert_eq!(state.notice(), None);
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
    assert!(state.view_job().is_none());
    assert!(matches!(
        load_session(&root, &id).status,
        SessionStatus::Done { .. }
    ));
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
    state.dismiss_banner();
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
    assert_eq!(state.selected, Some(rid(RowKey { region: 0, line: 0 })));
    state.resume_view();
    state.worker_event(JobId(1), region_heard(0, 16_000, "前"));
    state.worker_event(JobId(1), region_heard(16_000, 32_000, "後"));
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
        state.worker_event(JobId(1), event);
    }
    state.worker_exited(JobId(1), code);
}

#[test]
fn a_row_chosen_while_the_job_runs_stays_chosen_when_it_ends() {
    for (label, event, code) in replayed_endings() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("data");
        let (mut state, _) = resumed_and_replayed(temp.path(), &root);
        state.selected = Some(rid(RowKey { region: 1, line: 0 }));
        finish_replayed_worker(&mut state, event, code);
        assert_eq!(
            state.selected,
            Some(rid(RowKey { region: 1, line: 0 })),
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
    state.resume_view();
    state.pending_scroll = None;
    finish_worker(&mut state, WorkerEvent::Paused);
    assert_eq!(state.selected, Some(rid(RowKey { region: 0, line: 0 })));
    assert_eq!(
        state.pending_scroll,
        Some(PendingScroll::Top(rid(RowKey { region: 1, line: 0 })))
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
    state.worker_event(JobId(1), region_heard(0, 16_000, "Aの行1"));
    assert_eq!(texts(&state), ["Aの行1"]);

    let loaded = state.load_transcript(&id_b, &session_b);
    state.view = InView::Session(id_b.clone());
    state.read = loaded.projection;
    state.refresh_shown();
    assert_eq!(texts(&state), ["Bの行"]);

    state.worker_event(JobId(1), region_heard(16_000, 32_000, "Aの行2"));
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

    state.worker_event(
        JobId(1),
        WorkerEvent::Finished(Summary {
            lines: 2,
            length: SamplePos::new(32_000),
            skipped: None,
        }),
    );
    state.worker_exited(JobId(1), Some(0));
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
    state.worker_event(JobId(1), region_heard(0, 16_000, "引き継ぐ行"));
    state.worker_event(
        JobId(1),
        WorkerEvent::Finished(Summary {
            lines: 1,
            length: SamplePos::new(16_000),
            skipped: None,
        }),
    );
    state.worker_exited(JobId(1), Some(0));
    assert!(state.live.is_empty());
    assert_eq!(texts(&state), ["引き継ぐ行"]);
    assert_eq!(state.read.rows().len(), 1);
    assert_eq!(state.transcript().rows()[0].text, "引き継ぐ行");
}

#[test]
fn dropping_files_while_a_job_runs_opens_setup_and_the_job_goes_on() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let audio = write_audio(temp.path(), "会議.wav");
    let other = write_audio(temp.path(), "別の.wav");
    let mut state = state_at(&root);
    start_demo_job(&mut state, &audio);
    let id = state.open_session_id().cloned().expect("session id");
    let job = job_of_session(&state, &id).expect("job");
    state.worker_event(JobId(1), region_heard(0, 16_000, "残る"));
    state.drop_files(vec![other.clone()]);
    assert!(state.shows_workbench());
    assert!(
        state
            .setup_input()
            .is_some_and(|input| input.as_path().ends_with("別の.wav"))
    );
    assert!(state.jobs.job(job).is_some());
    assert!(state.live.contains_key(&id));
    state.leave_setup();
    assert_eq!(state.open_session_id(), Some(&id));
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
    let job_a = job_of_session(&state, &id_a).expect("active job");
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

    state.worker_event(
        job_a,
        WorkerEvent::Progress(Progress {
            decoded: SamplePos::new(16_000),
            total: Some(SamplePos::new(32_000)),
            replayed: false,
        }),
    );
    state.pause_session(&id_a);
    state.flush_sessions();
    assert_eq!(
        load_session(&root, &id_a).length,
        Some(SamplePos::new(32_000))
    );
    assert_eq!(load_session(&root, &id_b), before_b);

    state.cancel_session(&id_a);
    assert!(matches!(
        state.jobs.job(job_a).map(|job| job.phase),
        Some(Phase::Cancelling { .. })
    ));
    assert!(dir_a.join("cancel").exists());
    assert!(!dir_b.join("cancel").exists());
    state.worker_exited(job_a, Some(0));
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
        .open_session_id()
        .and_then(|id| job_of_session(&state, id))
        .expect("job A");
    state.worker_event(
        job_a,
        WorkerEvent::Finished(Summary {
            lines: 0,
            length: SamplePos::new(16_000),
            skipped: None,
        }),
    );
    state.worker_exited(job_a, Some(0));

    state.pick_file(audio_b);
    state.start_job();
    let job_b = state.view_job().map(|job| job.id).expect("job B");
    assert_ne!(job_a, job_b);
    assert!(state.view_job().is_some());

    state.worker_event(
        job_a,
        WorkerEvent::RegionHeard(HeardRegion {
            span: span(0, 16_000),
            heard: umayado_core::speakers::Recognition::from("古い行".to_owned()),
        }),
    );
    state.worker_event(
        job_a,
        WorkerEvent::Progress(Progress {
            decoded: SamplePos::new(8_000),
            total: Some(SamplePos::new(32_000)),
            replayed: false,
        }),
    );
    state.cancel_timed_out(job_a);
    state.worker_exited(job_a, Some(1));
    assert!(state.view_job().is_some());
    assert_eq!(state.view_job().map(|job| job.id), Some(job_b));
    assert_eq!(texts(&state), Vec::<String>::new());

    state.worker_event(
        job_b,
        WorkerEvent::RegionHeard(HeardRegion {
            span: span(0, 16_000),
            heard: umayado_core::speakers::Recognition::from("Bの行".to_owned()),
        }),
    );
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
    state.drop_files(vec![PathBuf::from("一.wav"), PathBuf::from("二.wav")]);
    assert!(!state.shows_workbench());
    assert_eq!(texts(&state), ["途中"]);
    assert!(state.view_failure().is_none());
    assert!(matches!(
        load_session(&root, &id).status,
        SessionStatus::Interrupted { .. }
    ));
    assert!(matches!(
        state.notice(),
        Some((_, ref message)) if message.contains("1 つずつ")
    ));
    state.drop_files(Vec::new());
    assert!(!state.shows_workbench());
}

#[test]
fn new_sessions_save_threads_beside_others_and_a_journal_keeps_its_count() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let audio_a = write_audio(temp.path(), "A.wav");
    let audio_b = write_audio(temp.path(), "B.wav");
    let (host, shared) = ScriptedHost::new();
    let mut state = state_with(host, &root);
    let workers = umayado_core::worker_threads();
    start_demo_job(&mut state, &audio_a);
    let id_a = state.open_session_id().cloned().unwrap();
    state.flush_sessions();
    assert_eq!(shared.lock().unwrap().specs[0].threads, workers);
    assert_eq!(load_session(&root, &id_a).threads, Some(workers));

    let effects = state.jobs.set_limit(Limit::new(2).unwrap());
    state.apply_effects(effects);
    start_demo_job(&mut state, &audio_b);
    let id_b = state.open_session_id().cloned().unwrap();
    let beside = threads_beside(workers, 2);
    state.flush_sessions();
    assert_eq!(shared.lock().unwrap().specs.len(), 2);
    assert_eq!(shared.lock().unwrap().specs[1].threads, beside);
    assert_eq!(load_session(&root, &id_b).threads, Some(beside));
    assert_eq!(load_session(&root, &id_a).threads, Some(workers));
}

#[test]
fn a_journal_keeps_its_threads_and_a_missing_journal_recomputes_them() {
    let workers = umayado_core::worker_threads();
    let saved_threads = if workers.get() == 1 {
        std::num::NonZeroU32::new(2).unwrap()
    } else {
        std::num::NonZeroU32::new(workers.get() - 1).unwrap()
    };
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
    session.threads = Some(saved_threads);
    session.length = Some(SamplePos::new(32_000));
    let id = library.create(session).unwrap();
    let mut fixture = JournalFixture::new();
    fixture.region(0, 0, 16_000, "前");
    fixture.write(&library.journal_path(&id));
    let (host, shared) = ScriptedHost::new();
    let mut state = state_with(host, &root);
    state.open_session(&id);
    state.resume_view();
    assert_eq!(shared.lock().unwrap().specs.len(), 1);
    assert_eq!(shared.lock().unwrap().specs[0].threads, saved_threads);

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let audio = write_audio(temp.path(), "会議.wav");
    let library = open_library(&root);
    let mut session = stored_session(
        SessionStatus::Interrupted {
            reached: SamplePos::ZERO,
            settled: SamplePos::ZERO,
        },
        &audio,
        temp.path(),
        1_700_000_000_000,
    );
    session.threads = Some(saved_threads);
    let id = library.create(session).unwrap();
    let (host, shared) = ScriptedHost::new();
    let mut state = state_with(host, &root);
    state.open_session(&id);
    state.resume_view();
    assert_eq!(shared.lock().unwrap().specs[0].threads, workers);
    state.flush_sessions();
    assert_eq!(load_session(&root, &id).threads, Some(workers));
}

#[test]
fn reopened_queue_waits_in_saved_order_and_starts_only_when_released() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let audio = write_audio(temp.path(), "会議.wav");
    let library = open_library(&root);
    let mut ids = Vec::new();
    for edited in [10_u64, 20] {
        let session = stored_session(
            SessionStatus::Interrupted {
                reached: SamplePos::ZERO,
                settled: SamplePos::ZERO,
            },
            &audio,
            temp.path(),
            edited,
        );
        ids.push(library.create(session).unwrap());
    }
    let mut done = stored_session(
        SessionStatus::Done {
            lines: 1,
            length: SamplePos::new(16_000),
            skipped: None,
        },
        &audio,
        temp.path(),
        30,
    );
    done.archived = true;
    let skipped = library.create(done).unwrap();
    let mut archived = stored_session(
        SessionStatus::Interrupted {
            reached: SamplePos::ZERO,
            settled: SamplePos::ZERO,
        },
        &audio,
        temp.path(),
        40,
    );
    archived.archived = true;
    let archived = library.create(archived).unwrap();
    library
        .save_queue(&[ids[1].clone(), skipped, archived, ids[0].clone()])
        .unwrap();
    let (host, shared) = ScriptedHost::new();
    let state = state_with(host, &root);
    assert_eq!(state.jobs.waiting(), &[ids[1].clone(), ids[0].clone()]);
    assert!(state.jobs.is_held());
    assert!(state.jobs.running().is_empty());
    assert!(shared.lock().unwrap().specs.is_empty());
    let view = state.shelf_view_cached();
    assert_eq!(view.work.len(), 2);
    assert_eq!(view.work[0].id, ids[1]);
    assert_eq!(
        view.work[0].end,
        umayado_ui_model::shelf::RowEnd::Waiting { place: 1 }
    );
    assert_eq!(
        view.work[1].end,
        umayado_ui_model::shelf::RowEnd::Waiting { place: 2 }
    );
    drop(view);
    let mut state = state;
    state.release_queue();
    assert_eq!(shared.lock().unwrap().specs.len(), 1);
    assert_eq!(state.jobs.running()[0].session, ids[1]);
    assert_eq!(state.jobs.waiting(), &[ids[0].clone()]);
    assert!(!state.jobs.is_held());
}

#[test]
fn a_damaged_queue_is_reported_kept_aside_and_starts_nothing() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let audio = write_audio(temp.path(), "会議.wav");
    let library = open_library(&root);
    let session = stored_session(
        SessionStatus::Interrupted {
            reached: SamplePos::ZERO,
            settled: SamplePos::ZERO,
        },
        &audio,
        temp.path(),
        10,
    );
    library.create(session).unwrap();
    fs::write(root.join("queue"), b"not a queue").unwrap();
    let (host, shared) = ScriptedHost::new();
    let state = state_with(host, &root);
    assert!(state.sessions.queue_damaged());
    assert!(matches!(
        state.notice(),
        Some((Notice::QueueDamaged, ref message))
            if message == "キューを読み込めませんでした。待機中だったセッションは一時停止になっています。"
    ));
    assert!(root.join("queue.damaged-1").exists());
    assert!(!root.join("queue").exists());
    assert!(state.jobs.waiting().is_empty());
    assert!(state.jobs.running().is_empty());
    assert!(shared.lock().unwrap().specs.is_empty());
}

#[test]
fn a_failed_save_stops_the_queue_keeps_the_ended_rows_and_a_retry_starts_it() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let audio_a = write_audio(temp.path(), "A.wav");
    let audio_b = write_audio(temp.path(), "B.wav");
    let (host, shared) = ScriptedHost::new();
    let mut state = state_with(host, &root);
    start_demo_job(&mut state, &audio_a);
    let id_a = state.open_session_id().cloned().unwrap();
    let job_a = job_of_session(&state, &id_a).unwrap();
    start_demo_job(&mut state, &audio_b);
    let id_b = state.open_session_id().cloned().unwrap();
    assert!(state.jobs.waiting().contains(&id_b));
    assert_eq!(shared.lock().unwrap().specs.len(), 1);
    state.flush_sessions();

    state.open_session(&id_a);
    state.worker_event(
        job_a,
        WorkerEvent::RegionHeard(HeardRegion {
            span: span(0, 16_000),
            heard: umayado_core::speakers::Recognition::from("残る".to_owned()),
        }),
    );
    let record_a = session_file_path(&root, &id_a);
    let backup = record_a.with_extension("bak");
    fs::rename(&record_a, &backup).unwrap();
    state.worker_event(
        job_a,
        WorkerEvent::Finished(Summary {
            lines: 1,
            length: SamplePos::new(16_000),
            skipped: None,
        }),
    );
    state.worker_exited(job_a, Some(0));
    assert_eq!(shared.lock().unwrap().specs.len(), 1);
    assert!(state.jobs.waiting().contains(&id_b));
    assert!(state.jobs.is_held());
    assert!(matches!(
        state.notice(),
        Some((Notice::QueueStopped, ref message))
            if message == "保存に失敗したため、キューの処理を停止しました。"
    ));
    assert!(state.jobs.running().is_empty());
    assert_eq!(state.open_session_id(), Some(&id_a));
    assert_eq!(texts(&state), ["残る"]);

    fs::rename(&backup, &record_a).unwrap();
    state.release_queue();
    assert_eq!(shared.lock().unwrap().specs.len(), 2);
    assert_eq!(state.jobs.running()[0].session, id_b);
    assert!(!state.jobs.is_held());
    assert!(!state.queue_stopped_notice);
    state.flush_sessions();
    assert_eq!(
        load_session(&root, &id_a).status,
        SessionStatus::Done {
            lines: 1,
            length: SamplePos::new(16_000),
            skipped: None,
        }
    );
}

#[test]
fn taking_a_waiting_session_out_and_back_keeps_its_place_and_guards_follow_it() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let audio_a = write_audio(temp.path(), "A.wav");
    let audio_b = write_audio(temp.path(), "B.wav");
    let audio_c = write_audio(temp.path(), "C.wav");
    let state_with_host = state_at(&root);
    let mut state = state_with_host;
    start_demo_job(&mut state, &audio_a);
    let id_a = state.open_session_id().cloned().unwrap();
    start_demo_job(&mut state, &audio_b);
    let id_b = state.open_session_id().cloned().unwrap();
    start_demo_job(&mut state, &audio_c);
    let id_c = state.open_session_id().cloned().unwrap();
    assert_eq!(state.jobs.waiting(), &[id_b.clone(), id_c.clone()]);

    assert!(state.take_out_waiting(&id_b));
    assert_eq!(state.jobs.waiting(), std::slice::from_ref(&id_c));
    {
        let note = state.undo_note.as_ref().expect("take-out undo note");
        assert_eq!(note.message, "キューから外しました");
        let remaining = note.deadline.saturating_duration_since(Instant::now());
        assert!(remaining > Duration::from_secs(7));
        assert!(remaining <= Duration::from_secs(8));
    }
    let mut tx = Tx::default();
    state.apply_undo(&mut tx);
    assert_eq!(state.jobs.waiting(), &[id_b.clone(), id_c.clone()]);
    assert!(state.undo_note.is_none());

    state.delete_session(&id_b);
    assert_eq!(state.jobs.waiting(), std::slice::from_ref(&id_c));
    assert!(!root.join("records").join(id_b.as_str()).exists());

    state.archive_session(&id_c);
    assert!(!load_session(&root, &id_c).archived);
    assert!(state.jobs.waiting().contains(&id_c));

    let new_audio = write_audio(temp.path(), "C-new.wav");
    state.relink_session(&id_c, new_audio.clone());
    state.flush_sessions();
    assert_eq!(
        load_session(&root, &id_c).recording,
        new_audio.to_string_lossy()
    );

    state.delete_session(&id_a);
    assert!(root.join("records").join(id_a.as_str()).exists());
    assert!(state.session_running(&id_a));
    assert!(
        state
            .transient_error
            .as_deref()
            .is_some_and(|message| message.contains("処理中"))
    );
}

#[test]
fn another_session_stays_readable_with_playback_while_a_finishes_and_keeps_unseen() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let audio_a = write_audio(temp.path(), "A.wav");
    let audio_b = write_audio(temp.path(), "B.wav");
    let library = open_library(&root);
    let session_b = with_speakers(stored_session(
        SessionStatus::Interrupted {
            reached: SamplePos::new(16_000),
            settled: SamplePos::new(16_000),
        },
        &audio_b,
        temp.path(),
        1_700_000_000_000,
    ));
    let id_b = library.create(session_b).unwrap();
    let mut fixture = JournalFixture::new();
    fixture.region(0, 0, 16_000, "Bの行");
    fixture.turns(&[(0, 16_000, 1)]);
    fixture.write(&library.journal_path(&id_b));

    let mut state = state_at(&root);
    let _fake = state.enable_fake_audio();
    start_demo_job(&mut state, &audio_a);
    let id_a = state.open_session_id().cloned().unwrap();
    let job_a = job_of_session(&state, &id_a).unwrap();
    let mut fixture_a = JournalFixture::new();
    fixture_a.region(0, 0, 16_000, "Aの行");
    fixture_a.write(&state.sessions.journal_path(&id_a).unwrap());

    state.open_session(&id_b);
    assert_eq!(texts(&state), ["Bの行"]);
    assert_eq!(state.open_session_id(), Some(&id_b));
    let row = state.transcript().rows()[0].clone();
    state.selected = Some(rid(row.id));
    state.toggle_speaker(1);
    assert_eq!(state.shown, vec![0]);
    let shown_b = state.shown.clone();
    state.play_from_row(rid(row.id), row.span.start());
    assert!(state.listening.is_playing());
    let selected_b = state.selected;

    state.worker_event(
        job_a,
        WorkerEvent::RegionHeard(HeardRegion {
            span: span(0, 16_000),
            heard: umayado_core::speakers::Recognition::from("Aの行".to_owned()),
        }),
    );
    assert_eq!(texts(&state), ["Bの行"]);
    assert_eq!(state.selected, selected_b);
    assert_eq!(state.shown, shown_b);
    assert!(!state.speaker_filter.is_all());
    assert!(state.listening.is_playing());
    assert_eq!(
        state
            .live
            .get(&id_a)
            .expect("live A")
            .transcript()
            .rows()
            .len(),
        1
    );

    state.worker_event(
        job_a,
        WorkerEvent::Finished(Summary {
            lines: 1,
            length: SamplePos::new(16_000),
            skipped: None,
        }),
    );
    state.worker_exited(job_a, Some(0));
    state.flush_sessions();
    assert_eq!(state.open_session_id(), Some(&id_b));
    assert_eq!(texts(&state), ["Bの行"]);
    assert!(state.listening.is_playing());
    assert!(state.live.is_empty());
    let saved_a = load_session(&root, &id_a);
    assert_eq!(
        saved_a.status,
        SessionStatus::Done {
            lines: 1,
            length: SamplePos::new(16_000),
            skipped: None,
        }
    );
    assert!(saved_a.unseen);
    {
        let view = state.shelf_view_cached();
        let row = view.main.iter().find(|row| row.id == id_a).expect("A row");
        assert_eq!(row.end, umayado_ui_model::shelf::RowEnd::Done);
    }
    drop(state);

    let mut reopened = state_at(&root);
    {
        let view = reopened.shelf_view_cached();
        let row = view.main.iter().find(|row| row.id == id_a).expect("A row");
        assert_eq!(row.end, umayado_ui_model::shelf::RowEnd::Done);
    }
    reopened.open_session(&id_a);
    assert_eq!(texts(&reopened), ["Aの行"]);
    reopened.flush_sessions();
    assert!(!load_session(&root, &id_a).unseen);
    drop(reopened);
    let reopened = state_at(&root);
    let view = reopened.shelf_view_cached();
    let row = view.main.iter().find(|row| row.id == id_a).expect("A row");
    assert_ne!(row.end, umayado_ui_model::shelf::RowEnd::Done);
}

type Snapshot = Vec<(JobId, Vec<(SessionId, SessionStatus)>)>;

struct SnapshotHost {
    root: PathBuf,
    specs: Arc<Mutex<Vec<JobSpec>>>,
    snapshots: Arc<Mutex<Snapshot>>,
}

impl WorkerHost for SnapshotHost {
    fn spawn(&mut self, job: JobId, spec: JobSpec, _sink: WorkerSink) {
        let statuses = umayado_sessions::Library::open(&self.root)
            .and_then(|library| library.list())
            .map(|listing| {
                listing
                    .sessions
                    .into_iter()
                    .map(|stored| (stored.id, stored.session.status))
                    .collect()
            })
            .unwrap_or_default();
        if let Ok(mut snapshots) = self.snapshots.lock() {
            snapshots.push((job, statuses));
        }
        if let Ok(mut specs) = self.specs.lock() {
            specs.push(spec);
        }
    }

    fn send(&mut self, _job: JobId, _stop: Stop) {}

    fn kill(&mut self, _job: JobId) {}

    fn forget(&mut self, _job: JobId) {}
}

#[test]
fn two_jobs_ending_in_one_batch_save_both_before_the_next_two_starts() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let audio_a = write_audio(temp.path(), "A.wav");
    let audio_b = write_audio(temp.path(), "B.wav");
    let audio_c = write_audio(temp.path(), "C.wav");
    let audio_d = write_audio(temp.path(), "D.wav");
    let specs = Arc::new(Mutex::new(Vec::new()));
    let snapshots = Arc::new(Mutex::new(Vec::new()));
    let host = SnapshotHost {
        root: root.clone(),
        specs: Arc::clone(&specs),
        snapshots: Arc::clone(&snapshots),
    };
    let mut state = state_with(host, &root);
    start_demo_job(&mut state, &audio_a);
    let id_a = state.open_session_id().cloned().unwrap();
    let job_a = job_of_session(&state, &id_a).unwrap();
    let effects = state.jobs.set_limit(Limit::new(2).unwrap());
    state.apply_effects(effects);
    start_demo_job(&mut state, &audio_b);
    let id_b = state.open_session_id().cloned().unwrap();
    let job_b = job_of_session(&state, &id_b).unwrap();
    start_demo_job(&mut state, &audio_c);
    let id_c = state.open_session_id().cloned().unwrap();
    start_demo_job(&mut state, &audio_d);
    let id_d = state.open_session_id().cloned().unwrap();
    assert_eq!(state.jobs.waiting(), &[id_c.clone(), id_d.clone()]);
    assert_eq!(specs.lock().unwrap().len(), 2);

    {
        let mut queued = state.worker_messages.lock().unwrap();
        for job in [job_a, job_b] {
            queued.push((
                job,
                FromWorker::Event(WorkerEvent::Finished(Summary {
                    lines: 1,
                    length: SamplePos::new(16_000),
                    skipped: None,
                })),
            ));
        }
        for job in [job_a, job_b] {
            queued.push((job, FromWorker::Exited { code: Some(0) }));
        }
    }
    state.drain_worker_messages();
    assert_eq!(specs.lock().unwrap().len(), 4);
    assert_eq!(state.jobs.running().len(), 2);
    assert_eq!(state.jobs.running()[0].session, id_c);
    assert_eq!(state.jobs.running()[1].session, id_d);
    assert!(state.jobs.waiting().is_empty());
    state.flush_sessions();
    assert!(matches!(
        load_session(&root, &id_a).status,
        SessionStatus::Done { .. }
    ));
    assert!(matches!(
        load_session(&root, &id_b).status,
        SessionStatus::Done { .. }
    ));
    assert!(matches!(
        load_session(&root, &id_c).status,
        SessionStatus::Interrupted { .. }
    ));
    assert!(matches!(
        load_session(&root, &id_d).status,
        SessionStatus::Interrupted { .. }
    ));
    let snapshots = snapshots.lock().unwrap();
    let status_in = |snapshot: &[(SessionId, SessionStatus)], id: &SessionId| {
        snapshot
            .iter()
            .find(|(other, _)| other == id)
            .map(|(_, status)| status.clone())
    };
    let first_new = &snapshots[2].1;
    assert!(matches!(
        status_in(first_new, &id_a),
        Some(SessionStatus::Done { .. })
    ));
    let second_new = &snapshots[3].1;
    assert!(matches!(
        status_in(second_new, &id_a),
        Some(SessionStatus::Done { .. })
    ));
    assert!(matches!(
        status_in(second_new, &id_b),
        Some(SessionStatus::Done { .. })
    ));
}

#[test]
fn asking_a_paused_session_while_held_ends_the_hold_and_puts_it_first() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let audio = write_audio(temp.path(), "会議.wav");
    let library = open_library(&root);
    let mut ids = Vec::new();
    for edited in [10_u64, 20] {
        let session = stored_session(
            SessionStatus::Interrupted {
                reached: SamplePos::ZERO,
                settled: SamplePos::ZERO,
            },
            &audio,
            temp.path(),
            edited,
        );
        ids.push(library.create(session).unwrap());
    }
    library.save_queue(&ids).unwrap();
    let (host, shared) = ScriptedHost::new();
    let mut state = state_with(host, &root);
    assert_eq!(state.jobs.waiting(), &ids[..]);
    assert!(state.jobs.is_held());
    assert!(state.take_out_waiting(&ids[0]));
    assert_eq!(state.jobs.waiting(), &[ids[1].clone()]);
    assert!(state.jobs.is_held());
    state.resume_session(&ids[0]);
    assert_eq!(shared.lock().unwrap().specs.len(), 1);
    assert_eq!(state.jobs.running()[0].session, ids[0]);
    assert_eq!(state.jobs.waiting(), &[ids[1].clone()]);
    assert!(!state.jobs.is_held());
}

#[test]
fn reopening_a_running_session_shows_live_rows_at_the_saved_place_without_reading_its_journal() {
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
    let id_b = library.create(session_b).unwrap();
    let mut fixture = JournalFixture::new();
    fixture.region(0, 0, 16_000, "Bの行");
    fixture.write(&library.journal_path(&id_b));
    let mut state = state_at(&root);
    start_demo_job(&mut state, &audio_a);
    let id_a = state.open_session_id().cloned().unwrap();
    let job_a = job_of_session(&state, &id_a).unwrap();
    let journal_a = state.sessions.journal_path(&id_a).unwrap();
    fs::write(&journal_a, b"not a journal").unwrap();
    state.worker_event(
        job_a,
        WorkerEvent::RegionHeard(HeardRegion {
            span: span(0, 16_000),
            heard: umayado_core::speakers::Recognition::from("一行目".to_owned()),
        }),
    );
    state.worker_event(
        job_a,
        WorkerEvent::RegionHeard(HeardRegion {
            span: span(16_000, 32_000),
            heard: umayado_core::speakers::Recognition::from("二行目".to_owned()),
        }),
    );
    let rows = state.transcript().rows();
    assert_eq!(texts(&state), ["一行目", "二行目"]);
    let second = rows[1].id;
    let first = rows[0].id;
    state.selected = Some(rid(second));
    state.pending_scroll = Some(PendingScroll::Top(rid(first)));
    state.open_session(&id_b);
    assert_eq!(texts(&state), ["Bの行"]);
    state.open_session(&id_a);
    assert_eq!(state.open_session_id(), Some(&id_a));
    assert_eq!(texts(&state), ["一行目", "二行目"]);
    assert_eq!(state.selected, Some(rid(second)));
    assert_eq!(state.pending_scroll, Some(PendingScroll::Top(rid(first))));
    assert!(state.session_notice.is_none());
}

#[test]
fn two_running_rows_keep_their_own_percent_and_time_left_without_rebuilding_the_list() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let audio_a = write_audio(temp.path(), "A.wav");
    let audio_b = write_audio(temp.path(), "B.wav");
    let (host, shared) = ScriptedHost::new();
    let mut state = state_with(host, &root);
    start_demo_job(&mut state, &audio_a);
    let id_a = state.open_session_id().cloned().unwrap();
    let effects = state.jobs.set_limit(Limit::new(2).unwrap());
    state.apply_effects(effects);
    start_demo_job(&mut state, &audio_b);
    let id_b = state.open_session_id().cloned().unwrap();
    assert_eq!(shared.lock().unwrap().specs.len(), 2);
    let job_a = job_of_session(&state, &id_a).unwrap();
    let job_b = job_of_session(&state, &id_b).unwrap();
    let total = SamplePos::new(1_000_000);
    state.clock = Instant::now();
    state.worker_event(
        job_a,
        WorkerEvent::Progress(Progress {
            decoded: SamplePos::new(100_000),
            total: Some(total),
            replayed: false,
        }),
    );
    state.worker_event(
        job_b,
        WorkerEvent::Progress(Progress {
            decoded: SamplePos::new(100_000),
            total: Some(total),
            replayed: false,
        }),
    );
    let _ = state.shelf_view_cached();
    let version = state.shelf_version;
    state.clock = Instant::now() - Duration::from_secs(2);
    state.worker_event(
        job_a,
        WorkerEvent::Progress(Progress {
            decoded: SamplePos::new(260_000),
            total: Some(total),
            replayed: false,
        }),
    );
    state.worker_event(
        job_b,
        WorkerEvent::Progress(Progress {
            decoded: SamplePos::new(420_000),
            total: Some(total),
            replayed: false,
        }),
    );
    assert_eq!(state.shelf_version, version);
    let eta_a = state.progress_for(&id_a).eta_seconds.expect("eta A");
    let eta_b = state.progress_for(&id_b).eta_seconds.expect("eta B");
    assert_ne!(eta_a, eta_b);
    let view = state.shelf_view_cached();
    let row_a = view.work.iter().find(|row| row.id == id_a).unwrap();
    let row_b = view.work.iter().find(|row| row.id == id_b).unwrap();
    assert_eq!(
        row_a.end,
        umayado_ui_model::shelf::RowEnd::Running { percent: 26 }
    );
    assert_eq!(
        row_b.end,
        umayado_ui_model::shelf::RowEnd::Running { percent: 42 }
    );
}

#[test]
fn an_unasked_cancelled_worker_is_a_failure_and_keeps_its_folder() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let audio = write_audio(temp.path(), "A.wav");
    let mut state = state_at(&root);
    start_demo_job(&mut state, &audio);
    let id = state.open_session_id().cloned().unwrap();
    let job = job_of_session(&state, &id).unwrap();
    let journal = state.sessions.journal_path(&id).unwrap();
    let mut fixture = JournalFixture::new();
    fixture.region(0, 0, 16_000, "行");
    fixture.write(&journal);
    let dir = root.join("records").join(id.as_str());
    state.worker_event(
        job,
        WorkerEvent::RegionHeard(HeardRegion {
            span: span(0, 16_000),
            heard: umayado_core::speakers::Recognition::from("行".to_owned()),
        }),
    );
    state.worker_event(job, WorkerEvent::Cancelled);
    state.worker_exited(job, Some(0));
    state.flush_sessions();
    assert!(dir.exists(), "an unasked Cancelled deleted the folder");
    assert!(matches!(
        load_session(&root, &id).status,
        SessionStatus::Failed {
            failure: Failure::Crashed { code: Some(0) },
            ..
        }
    ));
    assert_eq!(texts(&state), ["行"]);
}

#[test]
fn a_worker_event_does_not_clear_a_notice_from_a_user_action() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let audio = write_audio(temp.path(), "A.wav");
    let mut state = state_at(&root);
    start_demo_job(&mut state, &audio);
    let job = state.view_job().map(|job| job.id).unwrap();
    state.transient_error = Some("残るお知らせ".to_owned());
    state.worker_event(JobId(1), progress(100_000, Some(200_000)));
    assert_eq!(state.transient_error.as_deref(), Some("残るお知らせ"));
    state.worker_event(job, WorkerEvent::Ready);
    assert_eq!(state.transient_error.as_deref(), Some("残るお知らせ"));
}

#[test]
fn a_session_that_cannot_be_saved_does_not_stop_the_saves_of_the_others() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let library = open_library(&root);
    let make = |name: &str| {
        let audio = write_audio(temp.path(), name);
        library
            .create(stored_session(
                SessionStatus::Interrupted {
                    reached: SamplePos::ZERO,
                    settled: SamplePos::ZERO,
                },
                &audio,
                temp.path(),
                1_700_000_000_000,
            ))
            .unwrap()
    };
    let gone = make("消えた.wav");
    let other = make("別.wav");
    let mut state = state_at(&root);
    fs::remove_dir_all(root.join("records").join(gone.as_str())).unwrap();
    state.save_last_viewed_row(Some(&gone));
    state.sessions.enqueue(
        other.clone(),
        SessionEdit::Progress {
            reached: SamplePos::new(16_000),
            settled: SamplePos::ZERO,
            length: None,
        },
    );
    let flushed = state.sessions.flush();
    assert_eq!(
        load_session(&root, &other).status,
        SessionStatus::Interrupted {
            reached: SamplePos::new(16_000),
            settled: SamplePos::ZERO,
        }
    );
    assert!(
        flushed.is_ok(),
        "a deleted folder stops the queue for good: {flushed:?}"
    );
}

#[test]
fn cancelling_the_only_session_returns_to_the_start_screen() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let audio = write_audio(temp.path(), "会議.wav");
    let mut state = state_at(&root);
    start_demo_job(&mut state, &audio);
    let id = state.open_session_id().cloned().unwrap();
    let job = job_of_session(&state, &id).unwrap();
    state.cancel_view();
    state.worker_exited(job, Some(0));
    assert!(state.sessions.sessions().is_empty());
    assert!(state.shows_workbench());
}

#[test]
fn leaving_and_reopening_a_session_while_it_replays_keeps_the_reading_place() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let library = open_library(&root);
    let make = |name: &str| {
        let audio = write_audio(temp.path(), name);
        let id = library
            .create(stored_session(
                SessionStatus::Interrupted {
                    reached: SamplePos::new(32_000),
                    settled: SamplePos::ZERO,
                },
                &audio,
                temp.path(),
                1_700_000_000_000,
            ))
            .unwrap();
        let mut fixture = JournalFixture::new();
        fixture.region(0, 0, 16_000, "前");
        fixture.region(1, 16_000, 32_000, "後");
        fixture.write(&library.journal_path(&id));
        id
    };
    let a = make("A.wav");
    let b = make("B.wav");
    let mut state = state_at(&root);
    state.open_session(&a);
    let second = state.transcript().rows()[1].id;
    state.selected = Some(rid(second));
    state.resume_session(&a);
    let job = job_of_session(&state, &a).unwrap();
    state.open_session(&b);
    state.open_session(&a);
    for (start, end, text) in [(0, 16_000, "前"), (16_000, 32_000, "後")] {
        state.worker_event(
            job,
            WorkerEvent::RegionHeard(HeardRegion {
                span: span(start, end),
                heard: umayado_core::speakers::Recognition::from(text.to_owned()),
            }),
        );
    }
    state.worker_event(job, WorkerEvent::Paused);
    state.worker_exited(job, Some(0));
    assert_eq!(texts(&state), ["前", "後"]);
    assert_eq!(state.selected, Some(rid(second)));
}

#[test]
fn a_background_session_opened_during_replay_keeps_its_saved_reading_place() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let library = open_library(&root);
    let audio_a = write_audio(temp.path(), "A.wav");
    let audio_b = write_audio(temp.path(), "B.wav");
    let a = library
        .create(stored_session(
            SessionStatus::Interrupted {
                reached: SamplePos::new(32_000),
                settled: SamplePos::ZERO,
            },
            &audio_a,
            temp.path(),
            1_700_000_000_000,
        ))
        .unwrap();
    let mut fixture = JournalFixture::new();
    fixture.region(0, 0, 16_000, "前");
    fixture.region(1, 16_000, 32_000, "後");
    fixture.write(&library.journal_path(&a));
    let b = library
        .create(stored_session(
            SessionStatus::Interrupted {
                reached: SamplePos::ZERO,
                settled: SamplePos::ZERO,
            },
            &audio_b,
            temp.path(),
            1_700_000_001_000,
        ))
        .unwrap();
    let mut state = state_at(&root);
    state.open_session(&a);
    let second = state.transcript().rows()[1].id;
    state.selected = Some(rid(second));
    state.pending_scroll = Some(PendingScroll::Top(rid(second)));
    state.open_session(&b);
    state.resume_session(&a);
    let job = job_of_session(&state, &a).unwrap();
    state.open_session(&a);
    for (start, end, text) in [(0, 16_000, "前"), (16_000, 32_000, "後")] {
        state.worker_event(
            job,
            WorkerEvent::RegionHeard(HeardRegion {
                span: span(start, end),
                heard: umayado_core::speakers::Recognition::from(text.to_owned()),
            }),
        );
    }
    assert_eq!(state.selected, Some(rid(second)));
    assert_eq!(state.pending_scroll, Some(PendingScroll::Top(rid(second))));
    state.worker_event(job, WorkerEvent::Paused);
    state.worker_exited(job, Some(0));
    assert_eq!(texts(&state), ["前", "後"]);
    assert_eq!(state.selected, Some(rid(second)));
}

#[test]
fn a_failed_bookkeeping_save_elsewhere_does_not_hold_the_queue_or_clear_its_notice() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let library = open_library(&root);
    let audio_b = write_audio(temp.path(), "B.wav");
    let audio_c = write_audio(temp.path(), "C.wav");
    let c = library
        .create(stored_session(
            SessionStatus::Interrupted {
                reached: SamplePos::ZERO,
                settled: SamplePos::ZERO,
            },
            &audio_c,
            temp.path(),
            10,
        ))
        .unwrap();
    let b = library
        .create(stored_session(
            SessionStatus::Interrupted {
                reached: SamplePos::ZERO,
                settled: SamplePos::ZERO,
            },
            &audio_b,
            temp.path(),
            20,
        ))
        .unwrap();
    library.save_queue(std::slice::from_ref(&b)).unwrap();
    let (host, shared) = ScriptedHost::new();
    let mut state = state_with(host, &root);
    assert_eq!(state.jobs.waiting(), std::slice::from_ref(&b));
    assert!(state.jobs.is_held());
    state.open_session(&c);
    let record_c = session_file_path(&root, &c);
    let backup = record_c.with_extension("bak");
    fs::rename(&record_c, &backup).unwrap();
    state.open_session(&b);
    state.release_queue();
    assert_eq!(shared.lock().unwrap().specs.len(), 1);
    assert_eq!(state.jobs.running()[0].session, b);
    assert!(!state.jobs.is_held());
    assert!(state.sessions.error().is_some());
    assert!(matches!(state.notice(), Some((Notice::Library, _))));

    fs::rename(&backup, &record_c).unwrap();
    state.flush_sessions();
    assert!(state.sessions.error().is_none());
}

fn setup_output_name(state: &UiState) -> String {
    state
        .setup_output()
        .and_then(|output| output.as_path().file_name())
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default()
}

#[test]
fn setup_numbers_a_taken_txt_name_and_waits_for_waiting_sessions() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let audio = write_audio(temp.path(), "会議.wav");
    fs::write(temp.path().join("会議.txt"), "既存").unwrap();
    let mut state = state_at(&root);
    state.install_demo_models(demo_data::demo_catalog());
    state.pick_file(audio.clone());
    assert_eq!(state.output_name_edit.text, "会議 (2).txt");
    assert_eq!(setup_output_name(&state), "会議 (2).txt");

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let audio = write_audio(temp.path(), "meeting.wav");
    let library = open_library(&root);
    let mut waiting = stored_session(
        SessionStatus::Interrupted {
            reached: SamplePos::ZERO,
            settled: SamplePos::ZERO,
        },
        &audio,
        temp.path(),
        10,
    );
    waiting.output = temp
        .path()
        .join("MEETING.TXT")
        .to_string_lossy()
        .into_owned();
    let waiting = library.create(waiting).unwrap();
    library.save_queue(std::slice::from_ref(&waiting)).unwrap();
    let mut state = state_at(&root);
    state.install_demo_models(demo_data::demo_catalog());
    state.pick_file(audio);
    assert_eq!(state.output_name_edit.text, "meeting (2).txt");

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let audio = write_audio(temp.path(), "会議.wav");
    let library = open_library(&root);
    let mut done = stored_session(
        SessionStatus::Done {
            lines: 1,
            length: SamplePos::new(16_000),
            skipped: None,
        },
        &audio,
        temp.path(),
        10,
    );
    done.output = temp.path().join("会議.txt").to_string_lossy().into_owned();
    library.create(done).unwrap();
    let mut state = state_at(&root);
    state.install_demo_models(demo_data::demo_catalog());
    state.pick_file(audio);
    assert_eq!(state.output_name_edit.text, "会議.txt");
}

#[test]
fn starting_the_same_recording_three_times_numbers_each_output() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let audio = write_audio(temp.path(), "会議.wav");
    let (host, shared) = ScriptedHost::new();
    let mut state = state_with(host, &root);
    state.install_demo_models(demo_data::demo_catalog());
    let (_selection, models) = state.ready_selection().unwrap();
    state.remember_models(&models);
    for expected in ["会議.txt", "会議 (2).txt", "会議 (3).txt"] {
        state.pick_file(audio.clone());
        assert_eq!(state.output_name_edit.text, expected);
        state.start_job();
    }
    assert_eq!(shared.lock().unwrap().specs.len(), 1);
    assert_eq!(state.jobs.running().len(), 1);
    assert_eq!(state.jobs.waiting().len(), 2);
    let mut outputs: Vec<String> = open_library(&root)
        .list()
        .unwrap()
        .sessions
        .iter()
        .map(|stored| {
            Path::new(&stored.session.output)
                .file_name()
                .unwrap()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    outputs.sort();
    assert_eq!(outputs, ["会議 (2).txt", "会議 (3).txt", "会議.txt"]);
}

#[test]
fn start_checks_again_for_a_name_taken_after_choosing() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let audio = write_audio(temp.path(), "会議.wav");
    let (host, shared) = ScriptedHost::new();
    let mut state = state_with(host, &root);
    state.install_demo_models(demo_data::demo_catalog());
    let (_selection, models) = state.ready_selection().unwrap();
    state.remember_models(&models);
    state.pick_file(audio);
    assert_eq!(state.output_name_edit.text, "会議.txt");
    fs::write(temp.path().join("会議.txt"), "後から").unwrap();
    let mut tx = Tx::default();
    state.start_from_panel(&mut tx);
    let id = state.open_session_id().cloned().unwrap();
    state.flush_sessions();
    let saved = load_session(&root, &id);
    assert_eq!(
        Path::new(&saved.output)
            .file_name()
            .unwrap()
            .to_string_lossy(),
        "会議 (2).txt"
    );
    assert_eq!(
        Path::new(&shared.lock().unwrap().specs[0].output.as_path())
            .file_name()
            .unwrap()
            .to_string_lossy(),
        "会議 (2).txt"
    );
    assert_eq!(
        fs::read_to_string(temp.path().join("会議.txt")).unwrap(),
        "後から"
    );
}

#[test]
fn typing_a_taken_name_does_not_renumber_under_the_cursor() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let audio = write_audio(temp.path(), "会議.wav");
    fs::write(temp.path().join("会議.txt"), "既存").unwrap();
    let mut state = state_at(&root);
    state.install_demo_models(demo_data::demo_catalog());
    state.pick_file(audio);
    assert_eq!(state.output_name_edit.text, "会議 (2).txt");
    state.output_name_edit.replace_text("会議.txt");
    assert!(state.poll(Instant::now(), &mut Tx::default()));
    assert_eq!(state.output_name_edit.text, "会議.txt");
    assert_eq!(setup_output_name(&state), "会議.txt");
}

#[test]
fn setting_again_numbers_a_new_session_and_redo_keeps_its_own_name() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let audio = write_audio(temp.path(), "会議.wav");
    let library = open_library(&root);
    let mut failed = stored_session(
        SessionStatus::Failed {
            failure: Failure::Refused("理由".to_owned()),
            reached: SamplePos::new(16_000),
            settled: SamplePos::ZERO,
        },
        &audio,
        temp.path(),
        10,
    );
    failed.output = temp.path().join("会議.txt").to_string_lossy().into_owned();
    let id = library.create(failed).unwrap();
    let mut fixture = JournalFixture::new();
    fixture.region(0, 0, 16_000, "途中");
    fixture.write(&library.journal_path(&id));
    let mut state = state_at(&root);
    state.install_demo_models(demo_data::demo_catalog());
    state.open_session(&id);
    assert!(!state.shows_workbench());
    state.setup_again();
    assert!(state.shows_workbench());
    assert_eq!(setup_output_name(&state), "会議 (2).txt");

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let audio = write_audio(temp.path(), "会議.wav");
    let library = open_library(&root);
    let mut failed = stored_session(
        SessionStatus::Failed {
            failure: Failure::Refused("理由".to_owned()),
            reached: SamplePos::ZERO,
            settled: SamplePos::ZERO,
        },
        &audio,
        temp.path(),
        10,
    );
    failed.output = temp.path().join("会議.txt").to_string_lossy().into_owned();
    let id = library.create(failed).unwrap();
    let mut state = state_at(&root);
    state.install_demo_models(demo_data::demo_catalog());
    state.open_session(&id);
    assert!(state.shows_workbench());
    assert_eq!(setup_output_name(&state), "会議.txt");
    let mut tx = Tx::default();
    state.start_from_panel(&mut tx);
    assert_eq!(state.open_session_id(), Some(&id));
    state.flush_sessions();
    assert_eq!(
        Path::new(&load_session(&root, &id).output)
            .file_name()
            .unwrap()
            .to_string_lossy(),
        "会議.txt"
    );
    assert_eq!(open_library(&root).list().unwrap().sessions.len(), 1);
}

#[test]
fn resuming_a_session_keeps_its_output_name() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let audio = write_audio(temp.path(), "会議.wav");
    fs::write(temp.path().join("会議.txt"), "既存").unwrap();
    let library = open_library(&root);
    let mut session = stored_session(
        SessionStatus::Interrupted {
            reached: SamplePos::new(16_000),
            settled: SamplePos::ZERO,
        },
        &audio,
        temp.path(),
        10,
    );
    session.output = temp.path().join("会議.txt").to_string_lossy().into_owned();
    let id = library.create(session).unwrap();
    let mut fixture = JournalFixture::new();
    fixture.region(0, 0, 16_000, "途中");
    fixture.write(&library.journal_path(&id));
    let (host, shared) = ScriptedHost::new();
    let mut state = state_with(host, &root);
    state.install_demo_models(demo_data::demo_catalog());
    state.open_session(&id);
    state.resume_view();
    assert_eq!(shared.lock().unwrap().specs.len(), 1);
    assert_eq!(
        Path::new(shared.lock().unwrap().specs[0].output.as_path())
            .file_name()
            .unwrap()
            .to_string_lossy(),
        "会議.txt"
    );
}

#[test]
fn at_once_control_raises_spawns_lowers_without_stopping_and_saves() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let audio_a = write_audio(temp.path(), "A.wav");
    let audio_b = write_audio(temp.path(), "B.wav");
    let settings_path = temp.path().join("settings.txt");
    let (host, shared) = ScriptedHost::new();
    let mut state = state_with(host, &root);
    state.settings_path = Some(settings_path.clone());
    state.install_demo_models(demo_data::demo_catalog());
    let (_selection, models) = state.ready_selection().unwrap();
    state.remember_models(&models);
    state.pick_file(audio_a);
    state.start_job();
    state.pick_file(audio_b);
    state.start_job();
    assert_eq!(shared.lock().unwrap().specs.len(), 1);
    assert_eq!(state.jobs.waiting().len(), 1);
    state.set_screen(ActiveScreen::Settings(SettingsSection::Transcript));
    let mut runtime = rune::Runtime::new(state, view, (1000.0, 700.0), rune::Env::new(true, 1.0));
    settle(&mut runtime, 4);
    assert!(element(&runtime, "transcript-settings").is_some());
    assert_eq!(
        element(&runtime, "at-once-value")
            .and_then(|e| e.text)
            .as_deref(),
        Some("1 件")
    );
    assert!(element(&runtime, "at-once-dec").unwrap().disabled);
    assert!(!element(&runtime, "at-once-inc").unwrap().disabled);
    assert!(runtime.elements().iter().any(|element| {
        element.text.as_deref()
            == Some(
                "増やすと 1 件あたりの処理が遅くなり、メモリ使用量も増えます。減らしても実行中の文字起こしは中断されません。",
            )
    }));

    runtime.click("at-once-inc");
    settle(&mut runtime, 4);
    assert_eq!(runtime.state.settings.job.at_once.get(), 2);
    assert_eq!(shared.lock().unwrap().specs.len(), 2);
    assert!(runtime.state.jobs.waiting().is_empty());
    assert_eq!(runtime.state.jobs.running().len(), 2);
    assert_eq!(
        settings_file::load(&settings_path)
            .unwrap()
            .job
            .at_once
            .get(),
        2
    );
    assert_eq!(
        element(&runtime, "at-once-value")
            .and_then(|e| e.text)
            .as_deref(),
        Some("2 件")
    );

    runtime.click("at-once-dec");
    settle(&mut runtime, 4);
    assert_eq!(runtime.state.settings.job.at_once.get(), 1);
    assert_eq!(shared.lock().unwrap().specs.len(), 2);
    assert_eq!(runtime.state.jobs.running().len(), 2);
    assert_eq!(
        settings_file::load(&settings_path)
            .unwrap()
            .job
            .at_once
            .get(),
        1
    );

    for _ in 0..7 {
        runtime.click("at-once-inc");
        settle(&mut runtime, 2);
    }
    assert_eq!(runtime.state.settings.job.at_once.get(), 8);
    assert_eq!(
        element(&runtime, "at-once-value")
            .and_then(|e| e.text)
            .as_deref(),
        Some("8 件")
    );
    assert!(element(&runtime, "at-once-inc").unwrap().disabled);
    assert!(!element(&runtime, "at-once-dec").unwrap().disabled);
    assert_eq!(
        settings_file::load(&settings_path)
            .unwrap()
            .job
            .at_once
            .get(),
        8
    );
}

#[test]
fn at_once_control_starts_nothing_on_a_held_queue() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let audio = write_audio(temp.path(), "会議.wav");
    let settings_path = temp.path().join("settings.txt");
    let library = open_library(&root);
    let waiting = library
        .create(stored_session(
            SessionStatus::Interrupted {
                reached: SamplePos::ZERO,
                settled: SamplePos::ZERO,
            },
            &audio,
            temp.path(),
            10,
        ))
        .unwrap();
    library.save_queue(std::slice::from_ref(&waiting)).unwrap();
    let (host, shared) = ScriptedHost::new();
    let mut state = state_with(host, &root);
    state.settings_path = Some(settings_path.clone());
    state.install_demo_models(demo_data::demo_catalog());
    state.set_screen(ActiveScreen::Settings(SettingsSection::Transcript));
    let mut runtime = rune::Runtime::new(state, view, (1000.0, 700.0), rune::Env::new(true, 1.0));
    settle(&mut runtime, 4);
    assert!(runtime.state.jobs.is_held());
    runtime.click("at-once-inc");
    settle(&mut runtime, 4);
    assert_eq!(runtime.state.settings.job.at_once.get(), 2);
    assert!(shared.lock().unwrap().specs.is_empty());
    assert!(runtime.state.jobs.is_held());
    assert_eq!(runtime.state.jobs.waiting(), std::slice::from_ref(&waiting));
    assert_eq!(
        settings_file::load(&settings_path)
            .unwrap()
            .job
            .at_once
            .get(),
        2
    );
}

#[test]
fn at_once_applies_when_saving_settings_fails_and_shows_the_settings_notice() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let audio_a = write_audio(temp.path(), "A.wav");
    let audio_b = write_audio(temp.path(), "B.wav");
    let blocker = temp.path().join("blocker");
    fs::write(&blocker, b"not a folder").unwrap();
    let (host, shared) = ScriptedHost::new();
    let mut state = state_with(host, &root);
    state.settings_path = Some(blocker.join("settings.txt"));
    state.install_demo_models(demo_data::demo_catalog());
    let (_selection, models) = state.ready_selection().unwrap();
    state.remember_models(&models);
    state.pick_file(audio_a);
    state.start_job();
    state.pick_file(audio_b);
    state.start_job();
    assert_eq!(shared.lock().unwrap().specs.len(), 1);
    state.set_screen(ActiveScreen::Settings(SettingsSection::Transcript));
    let mut runtime = rune::Runtime::new(state, view, (1000.0, 700.0), rune::Env::new(true, 1.0));
    settle(&mut runtime, 4);
    runtime.click("at-once-inc");
    settle(&mut runtime, 4);
    assert_eq!(runtime.state.settings.job.at_once.get(), 2);
    assert_eq!(shared.lock().unwrap().specs.len(), 2);
    assert!(matches!(
        runtime.state.notice(),
        Some((Notice::Settings, ref message))
            if message.contains("設定を保存できませんでした")
    ));
}

#[test]
fn pausing_changing_the_number_and_resuming_keeps_the_saved_threads() {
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
        10,
    );
    session.threads = Some(std::num::NonZeroU32::new(2).unwrap());
    let id = library.create(session).unwrap();
    let mut fixture = JournalFixture::new();
    fixture.region(0, 0, 16_000, "前");
    fixture.write(&library.journal_path(&id));
    let (host, shared) = ScriptedHost::new();
    let mut state = state_with(host, &root);
    state.install_demo_models(demo_data::demo_catalog());
    state.open_session(&id);
    state.resume_view();
    let first_threads = shared.lock().unwrap().specs[0].threads;
    let job = job_of_session(&state, &id).unwrap();
    state.pause_view();
    state.worker_event(job, WorkerEvent::Paused);
    state.worker_exited(job, Some(0));
    assert!(state.jobs.running().is_empty());
    state.set_at_once(Limit::new(2).unwrap());
    state.resume_view();
    let specs = shared.lock().unwrap();
    assert_eq!(specs.specs.len(), 2);
    assert_eq!(specs.specs[1].threads, first_threads);
    assert_eq!(
        specs.specs[1].threads,
        std::num::NonZeroU32::new(2).unwrap()
    );
}

#[test]
fn new_rows_of_a_resumed_session_do_not_pull_the_reader_back() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let audio = write_audio(temp.path(), "会議.wav");
    let library = open_library(&root);
    let id = library
        .create(stored_session(
            SessionStatus::Interrupted {
                reached: SamplePos::new(32_000),
                settled: SamplePos::ZERO,
            },
            &audio,
            temp.path(),
            1_700_000_000_000,
        ))
        .unwrap();
    let mut fixture = JournalFixture::new();
    fixture.region(0, 0, 16_000, "前");
    fixture.region(1, 16_000, 32_000, "後");
    fixture.write(&library.journal_path(&id));
    let mut state = state_at(&root);
    state.open_session(&id);
    let first = state.transcript().rows()[0].id;
    state.selected = Some(rid(first));
    state.pending_scroll = Some(PendingScroll::Top(rid(first)));
    state.resume_session(&id);
    let job = job_of_session(&state, &id).unwrap();
    let hear = |state: &mut UiState, start: u64, text: &str| {
        state.worker_event(
            job,
            WorkerEvent::RegionHeard(HeardRegion {
                span: span(start, start + 16_000),
                heard: umayado_core::speakers::Recognition::from(text.to_owned()),
            }),
        );
    };
    hear(&mut state, 0, "前");
    hear(&mut state, 16_000, "後");
    state.pending_scroll = None;
    state.selected = None;
    hear(&mut state, 32_000, "新しい行");
    assert_eq!(state.pending_scroll, None, "the view is pulled back");
    assert_eq!(state.selected, None, "the old row is chosen again");
}

fn paused_with_two_rows(root: &Path, dir: &Path, name: &str, edited: u64) -> SessionId {
    let library = open_library(root);
    let audio = write_audio(dir, &format!("{name}.wav"));
    let mut session = stored_session(
        SessionStatus::Interrupted {
            reached: SamplePos::new(32_000),
            settled: SamplePos::ZERO,
        },
        &audio,
        dir,
        edited,
    );
    session.length = Some(SamplePos::new(64_000));
    session.output = dir
        .join(format!("{name}.txt"))
        .to_string_lossy()
        .into_owned();
    let id = library.create(session).unwrap();
    let mut fixture = JournalFixture::new();
    fixture.region(0, 0, 16_000, "前");
    fixture.region(1, 16_000, 32_000, "後");
    fixture.write(&library.journal_path(&id));
    id
}

const SECOND_ROW: RowKey = RowKey { region: 1, line: 0 };

fn paused_with_many_rows(
    root: &Path,
    dir: &Path,
    name: &str,
    edited: u64,
    count: u64,
) -> SessionId {
    let library = open_library(root);
    let audio = write_audio(dir, &format!("{name}.wav"));
    let mut session = stored_session(
        SessionStatus::Interrupted {
            reached: SamplePos::new(count * 16_000),
            settled: SamplePos::ZERO,
        },
        &audio,
        dir,
        edited,
    );
    session.length = Some(SamplePos::new((count + 10) * 16_000));
    session.output = dir
        .join(format!("{name}.txt"))
        .to_string_lossy()
        .into_owned();
    let id = library.create(session).unwrap();
    let mut fixture = JournalFixture::new();
    for index in 0..count {
        let start = index * 16_000;
        fixture.region(index, start, start + 16_000, &format!("行{}", index + 1));
    }
    fixture.write(&library.journal_path(&id));
    id
}

#[test]
fn starting_a_new_recording_keeps_the_place_of_the_session_left() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let a = paused_with_two_rows(&root, temp.path(), "A", 10);
    let new_audio = write_audio(temp.path(), "新.wav");
    let mut state = state_at(&root);
    state.install_demo_models(demo_data::demo_catalog());
    state.open_session(&a);
    state.selected = Some(rid(SECOND_ROW));
    state.drop_files(vec![new_audio]);
    state.flush_sessions();
    assert_eq!(load_session(&root, &a).last_viewed_row, Some(SECOND_ROW));
    state.start_from_panel(&mut Tx::default());
    state.flush_sessions();
    assert_eq!(load_session(&root, &a).last_viewed_row, Some(SECOND_ROW));
}

fn replay_two_rows(state: &mut UiState, job: JobId) {
    for (start, end, text) in [(0, 16_000, "前"), (16_000, 32_000, "後")] {
        state.worker_event(job, region_heard(start, end, text));
    }
}

#[test]
fn a_waiting_session_in_view_shows_its_journal_rows_and_keeps_its_saved_place() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let a = paused_with_two_rows(&root, temp.path(), "A", 10);
    let b = paused_with_two_rows(&root, temp.path(), "B", 20);
    let mut state = state_at(&root);
    state.resume_session(&a);
    state.open_session(&b);
    assert_eq!(texts(&state), ["前", "後"]);
    state.selected = Some(rid(SECOND_ROW));
    state.open_session(&a);
    state.flush_sessions();
    assert_eq!(load_session(&root, &b).last_viewed_row, Some(SECOND_ROW));
    state.resume_session(&b);
    assert_eq!(state.jobs.waiting(), std::slice::from_ref(&b));

    state.open_session(&b);
    assert_eq!(texts(&state), ["前", "後"]);
    state.open_session(&a);
    state.flush_sessions();
    assert_eq!(load_session(&root, &b).last_viewed_row, Some(SECOND_ROW));
}

#[test]
fn taking_the_session_in_view_out_of_the_queue_keeps_its_rows_and_chosen_row() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let a = paused_with_two_rows(&root, temp.path(), "A", 10);
    let b = paused_with_two_rows(&root, temp.path(), "B", 20);
    let mut state = state_at(&root);
    state.resume_session(&a);
    state.open_session(&b);
    assert_eq!(texts(&state), ["前", "後"]);
    state.selected = Some(rid(SECOND_ROW));
    state.resume_view();
    assert_eq!(state.view_waiting_place(), Some(1));
    assert_eq!(texts(&state), ["前", "後"]);
    assert_eq!(state.selected, Some(rid(SECOND_ROW)));

    assert!(state.take_out_waiting(&b));
    assert_eq!(state.session_state(&b), SessionState::Paused);
    assert_eq!(texts(&state), ["前", "後"]);
    assert_eq!(state.selected, Some(rid(SECOND_ROW)));
    state.open_session(&a);
    state.flush_sessions();
    assert_eq!(load_session(&root, &b).last_viewed_row, Some(SECOND_ROW));
}

#[test]
fn taking_a_waiting_session_in_view_out_shows_its_rows_again() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let a = paused_with_two_rows(&root, temp.path(), "A", 10);
    let b = paused_with_two_rows(&root, temp.path(), "B", 20);
    let mut state = state_at(&root);
    state.resume_session(&a);
    state.resume_session(&b);
    state.open_session(&b);
    assert_eq!(texts(&state), ["前", "後"]);
    assert!(state.take_out_waiting(&b));
    assert_eq!(state.session_state(&b), SessionState::Paused);
    assert_eq!(texts(&state), ["前", "後"]);
}

#[test]
fn a_waiting_session_in_view_keeps_its_chosen_row_when_its_turn_comes() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let a = paused_with_two_rows(&root, temp.path(), "A", 10);
    let b = paused_with_two_rows(&root, temp.path(), "B", 20);
    let mut state = state_at(&root);
    state.resume_session(&a);
    state.open_session(&b);
    state.selected = Some(rid(SECOND_ROW));
    state.open_session(&a);
    state.resume_session(&b);
    state.open_session(&b);
    let job_a = job_of_session(&state, &a).unwrap();
    state.worker_event(job_a, WorkerEvent::Paused);
    state.worker_exited(job_a, Some(0));
    let job_b = job_of_session(&state, &b).expect("B starts");
    replay_two_rows(&mut state, job_b);
    assert_eq!(texts(&state), ["前", "後"]);
    assert_eq!(state.selected, Some(rid(SECOND_ROW)));
}

#[test]
fn a_failed_session_with_a_journal_still_holds_its_txt_name_for_a_new_session() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let audio = write_audio(temp.path(), "会議.wav");
    let library = open_library(&root);
    let mut failed = stored_session(
        SessionStatus::Failed {
            failure: Failure::Refused("理由".to_owned()),
            reached: SamplePos::new(16_000),
            settled: SamplePos::ZERO,
        },
        &audio,
        temp.path(),
        10,
    );
    failed.output = temp.path().join("会議.txt").to_string_lossy().into_owned();
    let id = library.create(failed).unwrap();
    let mut fixture = JournalFixture::new();
    fixture.region(0, 0, 16_000, "途中");
    fixture.write(&library.journal_path(&id));

    let (host, shared) = ScriptedHost::new();
    let mut state = state_with(host, &root);
    state.install_demo_models(demo_data::demo_catalog());
    state.open_session(&id);
    state.setup_again();
    assert_eq!(state.output_name_edit.text, "会議 (2).txt");
    assert_eq!(setup_output_name(&state), "会議 (2).txt");
    state.start_job();
    let new = state.open_session_id().cloned().unwrap();
    assert_ne!(new, id);

    state.set_at_once(Limit::new(2).unwrap());
    state.resume_session(&id);
    assert_eq!(state.jobs.running().len(), 2);
    let outputs: Vec<String> = shared
        .lock()
        .unwrap()
        .specs
        .iter()
        .map(|spec| display_file_name(spec.output.as_path()))
        .collect();
    assert_eq!(outputs, ["会議 (2).txt", "会議.txt"]);
}

#[test]
fn setting_again_and_starting_another_session_stop_previous_playback() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let audio = write_audio(temp.path(), "会議.wav");
    let library = open_library(&root);
    let failed = stored_session(
        SessionStatus::Failed {
            failure: Failure::Refused("理由".to_owned()),
            reached: SamplePos::new(16_000),
            settled: SamplePos::ZERO,
        },
        &audio,
        temp.path(),
        10,
    );
    let id_a = library.create(failed).unwrap();
    let mut fixture = JournalFixture::new();
    fixture.region(0, 0, 16_000, "途中");
    fixture.write(&library.journal_path(&id_a));

    let mut state = state_at(&root);
    state.install_demo_models(demo_data::demo_catalog());
    state.open_session(&id_a);
    state.request_playback(Intent::Toggle);
    assert!(state.listening.is_playing());

    state.setup_again();
    assert!(!state.listening.is_playing());
    state.start_job();
    let id_b = state.open_session_id().unwrap().clone();
    assert_ne!(id_b, id_a);
    assert!(!state.listening.is_playing());
    assert_eq!(state.listen_path, Some(audio));
}

#[test]
fn a_row_chosen_during_replay_is_not_scrolled_away() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let a = paused_with_two_rows(&root, temp.path(), "A", 10);
    let b = paused_with_two_rows(&root, temp.path(), "B", 20);
    let mut state = state_at(&root);
    state.open_session(&a);
    state.pending_scroll = Some(PendingScroll::Top(rid(SECOND_ROW)));
    state.open_session(&b);
    state.resume_session(&a);
    let job = job_of_session(&state, &a).unwrap();
    state.open_session(&a);
    state.worker_event(job, region_heard(0, 16_000, "前"));
    let first = state.transcript().rows()[0].clone();
    state.play_from_row(rid(first.id), first.span.start());
    state.pending_scroll = None;
    state.worker_event(job, region_heard(16_000, 32_000, "後"));
    assert_eq!(state.pending_scroll, None);
}

#[test]
fn a_session_taken_out_before_its_first_run_opens_without_an_error() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let audio_a = write_audio(temp.path(), "A.wav");
    let audio_b = write_audio(temp.path(), "B.wav");
    let mut state = state_at(&root);
    start_demo_job(&mut state, &audio_a);
    let a = state.open_session_id().cloned().unwrap();
    start_demo_job(&mut state, &audio_b);
    let b = state.open_session_id().cloned().unwrap();
    assert!(state.take_out_waiting(&b));
    state.open_session(&a);
    assert!(state.notice().is_none());
    state.open_session(&b);
    assert_eq!(state.notice().map(|(_, message)| message), None);
    assert!(state.transcript().rows().is_empty());
}

#[test]
fn a_session_that_cannot_be_saved_does_not_stop_an_unrelated_start() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let a = paused_with_two_rows(&root, temp.path(), "A", 10);
    let c = paused_with_two_rows(&root, temp.path(), "C", 20);
    let (host, shared) = ScriptedHost::new();
    let mut state = state_with(host, &root);
    state.set_at_once(Limit::new(2).unwrap());
    state.resume_session(&a);
    assert_eq!(shared.lock().unwrap().specs.len(), 1);
    fs::write(session_file_path(&root, &a), b"damaged").unwrap();
    let job = job_of_session(&state, &a).unwrap();
    state.worker_event(job, WorkerEvent::Ready);
    state.resume_session(&c);
    state.release_queue();
    state.release_queue();
    assert!(state.session_running(&c));
}

#[test]
fn a_failed_end_holds_the_queue_once_and_release_starts_the_next_without_clearing_its_failure() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let audio_a = write_audio(temp.path(), "A.wav");
    let audio_b = write_audio(temp.path(), "B.wav");
    let (host, shared) = ScriptedHost::new();
    let mut state = state_with(host, &root);
    start_demo_job(&mut state, &audio_a);
    let id_a = state.open_session_id().cloned().unwrap();
    let job_a = job_of_session(&state, &id_a).unwrap();
    start_demo_job(&mut state, &audio_b);
    let id_b = state.open_session_id().cloned().unwrap();
    state.flush_sessions();
    state.open_session(&id_a);
    state.worker_event(job_a, region_heard(0, 16_000, "残る"));
    let record_a = session_file_path(&root, &id_a);
    let backup = record_a.with_extension("bak");
    fs::rename(&record_a, &backup).unwrap();
    state.worker_event(
        job_a,
        WorkerEvent::Finished(Summary {
            lines: 1,
            length: SamplePos::new(16_000),
            skipped: None,
        }),
    );
    state.worker_exited(job_a, Some(0));
    assert_eq!(shared.lock().unwrap().specs.len(), 1);
    assert!(state.jobs.is_held());
    assert!(matches!(state.notice(), Some((Notice::QueueStopped, _))));

    state.release_queue();
    assert_eq!(shared.lock().unwrap().specs.len(), 2);
    assert_eq!(state.jobs.running()[0].session, id_b);
    assert!(!state.jobs.is_held());
    assert!(state.sessions.error().is_some());
    assert!(state.notice().is_some());
    assert_eq!(texts(&state), ["残る"]);

    fs::rename(&backup, &record_a).unwrap();
    state.flush_sessions();
    assert!(state.sessions.error().is_none());
    assert!(matches!(
        load_session(&root, &id_a).status,
        SessionStatus::Done { .. }
    ));
}

#[test]
fn a_refusal_during_cancel_is_kept_as_failed_when_the_app_closes_before_exit() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let audio = write_audio(temp.path(), "refused.wav");

    let mut state = state_at(&root);
    start_demo_job(&mut state, &audio);
    let id = state.open_session_id().unwrap().clone();
    let job = job_of_session(&state, &id).unwrap();
    state.cancel_session(&id);
    state.worker_event(
        job,
        WorkerEvent::Refused("出力ファイルが既にあります。".to_owned()),
    );
    state.on_window_close();

    let reopened = open_library(&root);
    let kept = reopened.load(&id).expect("refused session was deleted");
    assert!(matches!(
        kept.status,
        SessionStatus::Failed {
            failure: Failure::Refused(ref reason),
            ..
        } if reason == "出力ファイルが既にあります。"
    ));
}

#[test]
fn a_running_row_in_the_narrowed_list_shows_its_current_percent() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let audio = write_audio(temp.path(), "会議.wav");

    let mut state = state_at(&root);
    start_demo_job(&mut state, &audio);
    let id = state.open_session_id().unwrap().clone();
    let job = job_of_session(&state, &id).unwrap();

    state.shelf.filter.search = "会議".to_owned();
    let _ = state.shelf_view_cached();
    let version = state.shelf_version;
    state.worker_event(
        job,
        WorkerEvent::Progress(Progress {
            decoded: SamplePos::new(80_000),
            total: Some(SamplePos::new(160_000)),
            replayed: false,
        }),
    );
    let view = state.shelf_view_cached();
    assert_eq!(
        view.main[0].end,
        umayado_ui_model::shelf::RowEnd::Running { percent: 50 }
    );
    drop(view);
    assert_eq!(state.shelf_version, version);
}

#[test]
fn a_new_session_whose_name_is_taken_gets_a_number() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let audio = write_audio(temp.path(), "会議.wav");
    let mut state = state_at(&root);
    let mut ids = Vec::new();
    for _ in 0..3 {
        start_demo_job(&mut state, &audio);
        ids.push(state.open_session_id().cloned().unwrap());
    }
    state.flush_sessions();
    let names: Vec<String> = ids.iter().map(|id| load_session(&root, id).name).collect();
    assert_eq!(names, ["会議", "会議 (2)", "会議 (3)"]);

    assert!(state.take_out_waiting(&ids[1]));
    state.archive_session(&ids[1]);
    start_demo_job(&mut state, &audio);
    let fourth = state.open_session_id().cloned().unwrap();
    state.flush_sessions();
    assert!(load_session(&root, &ids[1]).archived);
    assert_eq!(load_session(&root, &fourth).name, "会議 (4)");
}

const MANY_ROWS: u64 = 90;
const ROW_CHUNK: u64 = 15;

fn replay_row_chunk(runtime: &mut rune::Runtime<UiState>, job: JobId, first: u64, skew_ms: u64) {
    runtime.update(move |state, _| {
        for index in first..first + ROW_CHUNK {
            let start = index * 16_000;
            state.worker_event(
                job,
                region_heard(start, start + 16_000, &format!("行{}", index + 1)),
            );
        }
    });
    runtime.update(move |state, _| {
        state.clock = Instant::now() - Duration::from_millis(skew_ms);
        state.flush_replay_if_due(Instant::now());
    });
    settle(runtime, 2);
}

fn append_replay_rows(runtime: &mut rune::Runtime<UiState>, job: JobId, first: u64, count: u64) {
    runtime.update(move |state, _| {
        for index in first..first + count {
            let start = index * 16_000;
            state.worker_event(
                job,
                region_heard(start, start + 16_000, &format!("行{}", index + 1)),
            );
        }
    });
    settle(runtime, 3);
}

fn replay_all_rows_in_chunks(runtime: &mut rune::Runtime<UiState>, job: JobId) {
    runtime.update(move |state, _| {
        state.worker_event(
            job,
            WorkerEvent::Progress(Progress {
                decoded: SamplePos::ZERO,
                total: Some(SamplePos::new((MANY_ROWS + 10) * 16_000)),
                replayed: true,
            }),
        );
    });
    for (chunk, first) in (0..MANY_ROWS).step_by(ROW_CHUNK as usize).enumerate() {
        replay_row_chunk(runtime, job, first, 200 * (chunk as u64 + 1));
    }
}

fn finish_replay(runtime: &mut rune::Runtime<UiState>, job: JobId) {
    runtime.update(move |state, _| {
        state.worker_event(
            job,
            WorkerEvent::Progress(Progress {
                decoded: SamplePos::new(MANY_ROWS * 16_000),
                total: Some(SamplePos::new((MANY_ROWS + 10) * 16_000)),
                replayed: false,
            }),
        );
    });
    settle(runtime, 3);
}

fn scroll_transcript(
    runtime: &mut rune::Runtime<UiState>,
    top: bool,
    label: &str,
) -> std::ops::Range<usize> {
    let (_, max) = transcript_scroll(runtime);
    assert!(
        max > 100.0,
        "{label}: the fixture must overflow, max={max} rows={} shown={} visible={:?}",
        runtime.state.transcript().rows().len(),
        runtime.state.shown.len(),
        runtime.state.visible
    );
    if top {
        runtime.update(|_, tx| tx.scroll_to_y("transcript", 0.0));
    } else {
        let middle = RowKey {
            region: 35,
            line: 0,
        };
        runtime.update(move |_, tx| tx.scroll_key_to(row_widget_key(rid(middle)), 0.0));
    }
    settle(runtime, 6);
    let visible = runtime.state.visible.clone();
    assert!(!visible.is_empty(), "no rows are visible");
    if top {
        assert_eq!(visible.start, 0);
    } else {
        assert!(visible.start > 0, "the view is not scrolled: {visible:?}");
    }
    assert!(
        visible.end < MANY_ROWS as usize,
        "the view is not above the end: {visible:?}"
    );
    visible
}

#[test]
fn replaying_in_view_keeps_the_visible_rows_still_by_resume_and_by_turn() {
    for by_turn in [false, true] {
        for top in [true, false] {
            let temp = tempfile::tempdir().unwrap();
            let root = temp.path().join("data");
            let id_b = paused_with_many_rows(&root, temp.path(), "B", 20, MANY_ROWS);
            let id_a = if by_turn {
                Some(paused_with_two_rows(&root, temp.path(), "A", 10))
            } else {
                None
            };
            let mut state = state_at(&root);
            if let Some(id_a) = &id_a {
                state.open_session(&id_b);
                state.resume_session(id_a);
                state.resume_session(&id_b);
            } else {
                state.open_session(&id_b);
            }
            let mut runtime =
                rune::Runtime::new(state, view, (1000.0, 700.0), rune::Env::new(true, 1.0));
            runtime.poll = Some(poll);
            settle(&mut runtime, 6);
            let label = format!("by_turn={by_turn} top={top}");
            let before = scroll_transcript(&mut runtime, top, &label);
            if let Some(id_a) = id_a {
                let job_a = job_of_session(&runtime.state, &id_a).unwrap();
                runtime.update(move |state, _| {
                    state.worker_event(job_a, WorkerEvent::Paused);
                    state.worker_exited(job_a, Some(0));
                });
                settle(&mut runtime, 3);
            } else {
                runtime.update(|state, _| state.resume_session(&id_b));
                settle(&mut runtime, 3);
            }
            let job_b = job_of_session(&runtime.state, &id_b).expect("B starts");
            assert_eq!(runtime.state.visible, before, "{label} after start");
            replay_all_rows_in_chunks(&mut runtime, job_b);
            assert_eq!(runtime.state.visible, before, "{label} during replay");
            finish_replay(&mut runtime, job_b);
            assert_eq!(runtime.state.visible, before, "{label} after replay");
            append_replay_rows(&mut runtime, job_b, MANY_ROWS, 4);
            assert_eq!(runtime.state.visible, before, "{label} after new rows");
        }
    }
}

#[test]
fn a_bottom_view_follows_new_rows_after_replay() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let id_b = paused_with_many_rows(&root, temp.path(), "B", 20, MANY_ROWS);
    let mut state = state_at(&root);
    state.open_session(&id_b);
    let mut runtime = rune::Runtime::new(state, view, (1000.0, 700.0), rune::Env::new(true, 1.0));
    runtime.poll = Some(poll);
    settle(&mut runtime, 6);
    runtime.update(|_, tx| tx.scroll_to_bottom_instant("transcript"));
    settle(&mut runtime, 6);
    assert_eq!(runtime.scroll_pinned("transcript"), Some(true));
    let before = runtime.state.visible.clone();
    runtime.update(|state, _| state.resume_session(&id_b));
    settle(&mut runtime, 3);
    let job_b = job_of_session(&runtime.state, &id_b).unwrap();
    replay_all_rows_in_chunks(&mut runtime, job_b);
    finish_replay(&mut runtime, job_b);
    assert_eq!(runtime.scroll_pinned("transcript"), Some(true));
    append_replay_rows(&mut runtime, job_b, MANY_ROWS, 4);
    assert_eq!(runtime.scroll_pinned("transcript"), Some(true));
    assert!(
        runtime.state.visible.end > before.end,
        "following stopped: before={before:?} after={:?}",
        runtime.state.visible
    );
    let (offset, max) = transcript_scroll(&runtime);
    assert!(
        (offset - max).abs() <= 1.0,
        "not at the tail: {offset}/{max}"
    );
}

#[test]
fn leaving_and_returning_during_replay_keeps_the_visible_rows_still() {
    for by_turn in [false, true] {
        for top in [true, false] {
            let temp = tempfile::tempdir().unwrap();
            let root = temp.path().join("data");
            let id_b = paused_with_many_rows(&root, temp.path(), "B", 20, MANY_ROWS);
            let id_c = paused_with_two_rows(&root, temp.path(), "C", 30);
            let id_a = if by_turn {
                Some(paused_with_two_rows(&root, temp.path(), "A", 10))
            } else {
                None
            };
            let mut state = state_at(&root);
            if let Some(id_a) = &id_a {
                state.open_session(&id_b);
                state.resume_session(id_a);
                state.resume_session(&id_b);
            } else {
                state.open_session(&id_b);
            }
            let mut runtime =
                rune::Runtime::new(state, view, (1000.0, 700.0), rune::Env::new(true, 1.0));
            runtime.poll = Some(poll);
            settle(&mut runtime, 6);
            let label = format!("by_turn={by_turn} top={top}");
            let before = scroll_transcript(&mut runtime, top, &label);
            if let Some(id_a) = id_a {
                let job_a = job_of_session(&runtime.state, &id_a).unwrap();
                runtime.update(move |state, _| {
                    state.worker_event(job_a, WorkerEvent::Paused);
                    state.worker_exited(job_a, Some(0));
                });
                settle(&mut runtime, 3);
            } else {
                runtime.update(|state, _| state.resume_session(&id_b));
                settle(&mut runtime, 3);
            }
            let job_b = job_of_session(&runtime.state, &id_b).expect("B starts");
            replay_all_rows_in_chunks(&mut runtime, job_b);
            assert_eq!(runtime.state.visible, before, "{label} before leaving");
            assert_eq!(
                runtime
                    .state
                    .live
                    .get(&id_b)
                    .unwrap()
                    .transcript()
                    .rows()
                    .len(),
                MANY_ROWS as usize
            );
            runtime.update(|state, _| state.open_session(&id_c));
            settle(&mut runtime, 4);
            runtime.update(|state, _| state.open_session(&id_b));
            settle(&mut runtime, 8);
            assert_eq!(
                runtime.state.visible,
                before,
                "{label} after returning pinned={:?} pending={:?} scroll={:?} selected={:?}",
                runtime.scroll_pinned("transcript"),
                runtime.state.pending_scroll,
                transcript_scroll(&runtime),
                runtime.state.selected
            );
            assert_eq!(runtime.state.transcript().rows().len(), MANY_ROWS as usize);
            finish_replay(&mut runtime, job_b);
            assert_eq!(runtime.state.visible, before, "{label} after replay");
            append_replay_rows(&mut runtime, job_b, MANY_ROWS, 4);
            assert_eq!(runtime.state.visible, before, "{label} after new rows");
        }
    }
}

#[test]
fn opening_a_session_partway_through_its_replay_shows_every_saved_row_in_place() {
    let mut failures = Vec::new();
    for started_in_view in [true, false] {
        for top in [true, false] {
            let label = format!("started_in_view={started_in_view} top={top}");
            let temp = tempfile::tempdir().unwrap();
            let root = temp.path().join("data");
            let id_b = paused_with_many_rows(&root, temp.path(), "B", 20, MANY_ROWS);
            let id_c = paused_with_two_rows(&root, temp.path(), "C", 30);
            let mut state = state_at(&root);
            state.open_session(&id_b);
            let mut runtime =
                rune::Runtime::new(state, view, (1000.0, 700.0), rune::Env::new(true, 1.0));
            runtime.poll = Some(poll);
            settle(&mut runtime, 6);
            let before = scroll_transcript(&mut runtime, top, &label);
            let leave = |runtime: &mut rune::Runtime<UiState>| {
                runtime.update(|state, _| state.open_session(&id_c));
                settle(runtime, 4);
            };
            if !started_in_view {
                leave(&mut runtime);
            }
            runtime.update(|state, _| state.resume_session(&id_b));
            settle(&mut runtime, 3);
            let job_b = job_of_session(&runtime.state, &id_b).expect("B starts");
            runtime.update(move |state, _| {
                state.worker_event(
                    job_b,
                    WorkerEvent::Progress(Progress {
                        decoded: SamplePos::ZERO,
                        total: Some(SamplePos::new((MANY_ROWS + 10) * 16_000)),
                        replayed: true,
                    }),
                );
            });
            replay_row_chunk(&mut runtime, job_b, 0, 200);
            if started_in_view {
                leave(&mut runtime);
            }
            runtime.update(|state, _| state.open_session(&id_b));
            settle(&mut runtime, 8);
            let mut check = |runtime: &rune::Runtime<UiState>, when: &str, rows: u64| {
                let shown = (
                    runtime.state.transcript().rows().len() as u64,
                    runtime.state.visible.clone(),
                );
                if shown != (rows, before.clone()) {
                    failures.push(format!(
                        "{label} {when}: {shown:?}, expected {:?}",
                        (rows, &before)
                    ));
                }
            };
            check(&runtime, "after opening", MANY_ROWS);
            for (chunk, first) in (ROW_CHUNK..MANY_ROWS)
                .step_by(ROW_CHUNK as usize)
                .enumerate()
            {
                replay_row_chunk(&mut runtime, job_b, first, 200 * (chunk as u64 + 2));
                check(
                    &runtime,
                    &format!("after replaying from {first}"),
                    MANY_ROWS,
                );
            }
            finish_replay(&mut runtime, job_b);
            check(&runtime, "after replay", MANY_ROWS);
            append_replay_rows(&mut runtime, job_b, MANY_ROWS, 4);
            check(&runtime, "after new rows", MANY_ROWS + 4);
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn setup_again_reserves_the_same_txt_through_an_aliased_folder() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let id = paused_with_two_rows(&root, temp.path(), "会議", 10);
    open_library(&root)
        .update(&id, |session| {
            session.status = SessionStatus::Failed {
                failure: Failure::Refused("理由".to_owned()),
                reached: SamplePos::new(32_000),
                settled: SamplePos::ZERO,
            };
        })
        .unwrap();
    let nested = temp.path().join("nested");
    fs::create_dir(&nested).unwrap();
    let alias = nested.join("..");
    assert_eq!(
        fs::canonicalize(&alias).unwrap(),
        fs::canonicalize(temp.path()).unwrap()
    );
    let (host, shared) = ScriptedHost::new();
    let mut state = state_with(host, &root);
    state.install_demo_models(demo_data::demo_catalog());
    state.set_at_once(Limit::new(2).unwrap());
    state.open_session(&id);
    state.setup_again();
    assert_eq!(setup_output_name(&state), "会議 (2).txt");
    state.change_output_folder(alias);
    state.output_name_edit.replace_text("会議.txt".to_owned());
    state.start_from_panel(&mut Tx::default());
    assert_ne!(state.open_session_id(), Some(&id));
    state.resume_session(&id);

    let paths: Vec<PathBuf> = shared
        .lock()
        .unwrap()
        .specs
        .iter()
        .map(|spec| {
            let path = spec.output.as_path();
            fs::canonicalize(path.parent().unwrap())
                .unwrap()
                .join(path.file_name().unwrap())
        })
        .collect();
    assert_eq!(paths.len(), 2);
    let names: Vec<String> = paths.iter().map(|path| display_file_name(path)).collect();
    assert_eq!(names, ["会議 (2).txt", "会議.txt"]);
    assert_ne!(paths[0], paths[1]);
}

#[test]
fn playing_a_row_cancels_a_scheduled_scroll_restore() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let a = paused_with_two_rows(&root, temp.path(), "A", 10);
    let b = paused_with_two_rows(&root, temp.path(), "B", 20);
    let mut state = state_at(&root);
    state.enable_fake_audio();
    state.open_session(&a);
    state.pending_scroll = Some(PendingScroll::Top(rid(SECOND_ROW)));
    state.open_session(&b);
    state.resume_session(&a);
    let job = job_of_session(&state, &a).unwrap();
    state.open_session(&a);
    replay_two_rows(&mut state, job);
    assert_eq!(
        state.pending_scroll,
        Some(PendingScroll::Top(rid(SECOND_ROW)))
    );
    let first = state.transcript().rows()[0].clone();
    state.play_from_row(rid(first.id), first.span.start());
    assert_eq!(state.selected, Some(rid(first.id)));
    assert_eq!(state.pending_scroll, None);
}

#[test]
fn choosing_a_row_cancels_a_scheduled_scroll_restore_and_still_scrolls_to_it() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let id = paused_with_many_rows(&root, temp.path(), "B", 20, MANY_ROWS);
    let mut state = state_at(&root);
    state.open_session(&id);
    let mut runtime = rune::Runtime::new(state, view, (1000.0, 700.0), rune::Env::new(true, 1.0));
    runtime.poll = Some(poll);
    settle(&mut runtime, 6);
    runtime.update(|_, tx| tx.scroll_to_y("transcript", 0.0));
    settle(&mut runtime, 6);
    let visible = runtime.state.visible.clone();
    let from = visible.end - 2;
    runtime.update(move |state, _| {
        state.selected = Some(rid(RowKey {
            region: from,
            line: 0,
        }));
        state.pending_scroll = Some(PendingScroll::Top(rid(RowKey { region: 0, line: 0 })));
    });
    runtime.update(|state, tx| state.move_selection(1, tx));
    settle(&mut runtime, 6);
    assert_eq!(runtime.state.pending_scroll, None);
    let selected = runtime.state.selected.unwrap();
    let rows = runtime.state.transcript().rows();
    let shown_index = runtime
        .state
        .shown
        .iter()
        .position(|&row_index| rid(rows[row_index].id) == selected)
        .unwrap();
    assert!(
        runtime.state.visible.contains(&shown_index),
        "the chosen row was not scrolled into view: selected={selected:?} shown={shown_index} visible={:?}",
        runtime.state.visible
    );
}

#[test]
fn text_stays_on_screen_while_a_session_starts_again() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let a = paused_with_two_rows(&root, temp.path(), "A", 10);
    let b = paused_with_two_rows(&root, temp.path(), "B", 20);
    let mut state = state_at(&root);
    state.enable_fake_audio();
    state.resume_session(&a);
    state.resume_session(&b);
    state.open_session(&b);
    state.selected = Some(rid(SECOND_ROW));
    state.request_playback(Intent::Toggle);
    let before = (texts(&state), state.selected, state.listening.is_playing());
    assert_eq!(
        before,
        (
            vec!["前".to_owned(), "後".to_owned()],
            Some(rid(SECOND_ROW)),
            true
        )
    );
    let job_a = job_of_session(&state, &a).unwrap();
    state.worker_event(job_a, WorkerEvent::Paused);
    state.worker_exited(job_a, Some(0));
    assert!(job_of_session(&state, &b).is_some());
    let after = (texts(&state), state.selected, state.listening.is_playing());
    assert_eq!(after, before);
}

#[test]
fn every_ending_during_replay_keeps_the_rows_chosen_row_scroll_filter_and_playback() {
    let endings: [(&str, Option<WorkerEvent>, Option<i32>); 3] = [
        ("pause", Some(WorkerEvent::Paused), Some(0)),
        (
            "refusal",
            Some(WorkerEvent::Refused("理由".to_owned())),
            Some(0),
        ),
        ("crash", None, Some(7)),
    ];
    for (label, event, code) in endings {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("data");
        let id = paused_with_two_rows(&root, temp.path(), "A", 10);
        let mut state = state_at(&root);
        state.enable_fake_audio();
        state.open_session(&id);
        state.selected = Some(rid(SECOND_ROW));
        state.toggle_speaker(0);
        state.request_playback(Intent::Toggle);
        assert!(state.listening.is_playing(), "{label}");
        state.pending_scroll = Some(PendingScroll::Top(rid(RowKey { region: 0, line: 0 })));
        state.resume_session(&id);
        let job = job_of_session(&state, &id).unwrap();
        assert_eq!(texts(&state), ["前", "後"], "{label}");
        assert_eq!(state.selected, Some(rid(SECOND_ROW)), "{label}");
        assert_eq!(
            state.pending_scroll,
            Some(PendingScroll::Top(rid(RowKey { region: 0, line: 0 }))),
            "{label}"
        );
        assert!(!state.speaker_filter.is_all(), "{label}");
        assert!(state.listening.is_playing(), "{label}");
        if let Some(event) = event {
            state.worker_event(job, event);
        }
        state.worker_exited(job, code);
        assert_eq!(texts(&state), ["前", "後"], "{label}");
        assert_eq!(state.selected, Some(rid(SECOND_ROW)), "{label}");
        assert!(!state.speaker_filter.is_all(), "{label}");
        assert!(state.listening.is_playing(), "{label}");
    }
}

#[test]
fn cancelling_during_replay_keeps_the_rows_until_the_folder_is_deleted() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let a = paused_with_two_rows(&root, temp.path(), "A", 10);
    let _b = paused_with_two_rows(&root, temp.path(), "B", 20);
    let mut state = state_at(&root);
    state.enable_fake_audio();
    state.open_session(&a);
    state.selected = Some(rid(SECOND_ROW));
    state.request_playback(Intent::Toggle);
    state.resume_session(&a);
    let job = job_of_session(&state, &a).unwrap();
    state.cancel_session(&a);
    assert_eq!(texts(&state), ["前", "後"]);
    assert_eq!(state.selected, Some(rid(SECOND_ROW)));
    assert!(state.listening.is_playing());
    state.worker_event(job, WorkerEvent::Cancelled);
    state.worker_exited(job, Some(0));
    assert!(!root.join("records").join(a.as_str()).exists());
}

#[test]
fn leaving_and_coming_back_during_replay_shows_every_saved_row_once() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let a = paused_with_two_rows(&root, temp.path(), "A", 10);
    let b = paused_with_two_rows(&root, temp.path(), "B", 20);
    let mut state = state_at(&root);
    state.open_session(&a);
    state.selected = Some(rid(SECOND_ROW));
    state.pending_scroll = Some(PendingScroll::Top(rid(SECOND_ROW)));
    state.resume_session(&a);
    let job = job_of_session(&state, &a).unwrap();
    state.worker_event(job, region_heard(0, 16_000, "前"));
    let journal = state.sessions.journal_path(&a).unwrap();
    fs::write(&journal, b"not a journal").unwrap();
    state.open_session(&b);
    state.open_session(&a);
    assert_eq!(texts(&state), ["前", "後"]);
    state.worker_event(job, region_heard(16_000, 32_000, "後"));
    assert_eq!(texts(&state), ["前", "後"]);
    assert_eq!(state.transcript().rows().len(), 2);
    assert_eq!(state.selected, Some(rid(SECOND_ROW)));
    assert_eq!(
        state.pending_scroll,
        Some(PendingScroll::Top(rid(SECOND_ROW)))
    );
}

#[test]
fn finishing_straight_after_replay_keeps_the_rows_once() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let id = paused_with_two_rows(&root, temp.path(), "A", 10);
    let mut state = state_at(&root);
    state.open_session(&id);
    state.selected = Some(rid(SECOND_ROW));
    state.resume_session(&id);
    let job = job_of_session(&state, &id).unwrap();
    state.worker_event(
        job,
        WorkerEvent::Progress(Progress {
            decoded: SamplePos::new(32_000),
            total: Some(SamplePos::new(64_000)),
            replayed: true,
        }),
    );
    state.worker_event(job, region_heard(0, 16_000, "前"));
    state.worker_event(job, region_heard(16_000, 32_000, "後"));
    assert_eq!(texts(&state), ["前", "後"]);
    assert_eq!(state.selected, Some(rid(SECOND_ROW)));
    state.worker_event(
        job,
        WorkerEvent::Progress(Progress {
            decoded: SamplePos::new(32_000),
            total: Some(SamplePos::new(64_000)),
            replayed: false,
        }),
    );
    assert_eq!(texts(&state), ["前", "後"]);
    assert_eq!(state.selected, Some(rid(SECOND_ROW)));
    state.worker_event(
        job,
        WorkerEvent::Finished(Summary {
            lines: 2,
            length: SamplePos::new(32_000),
            skipped: None,
        }),
    );
    state.worker_exited(job, Some(0));
    assert_eq!(texts(&state), ["前", "後"]);
    assert_eq!(state.transcript().rows().len(), 2);
    assert_eq!(state.selected, Some(rid(SECOND_ROW)));
}

#[test]
fn a_session_with_no_rows_yet_shows_live_rows_at_once() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let audio = write_audio(temp.path(), "空.wav");
    let library = open_library(&root);
    let id = library
        .create(stored_session(
            SessionStatus::Interrupted {
                reached: SamplePos::ZERO,
                settled: SamplePos::ZERO,
            },
            &audio,
            temp.path(),
            10,
        ))
        .unwrap();
    let mut state = state_at(&root);
    state.open_session(&id);
    assert!(state.transcript().rows().is_empty());
    state.resume_session(&id);
    let job = job_of_session(&state, &id).unwrap();
    state.worker_event(job, progress(8_000, Some(16_000)));
    state.worker_event(job, region_heard(0, 8_000, "新"));
    assert_eq!(texts(&state), ["新"]);
}

#[test]
fn closing_hears_a_refusal_that_is_still_queued() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let audio = write_audio(temp.path(), "A.wav");
    let mut state = state_at(&root);
    start_demo_job(&mut state, &audio);
    let id = state.open_session_id().cloned().unwrap();
    let job = job_of_session(&state, &id).unwrap();
    state.cancel_session(&id);
    state.worker_sink()(
        job,
        FromWorker::Event(WorkerEvent::Refused("出力先が使えません。".to_owned())),
    );
    assert_eq!(state.worker_messages.lock().unwrap().len(), 1);
    state.on_window_close();
    let kept = open_library(&root)
        .load(&id)
        .ok()
        .map(|session| session.status);
    assert!(matches!(
        kept,
        Some(SessionStatus::Failed {
            failure: Failure::Refused(ref reason),
            ..
        }) if reason == "出力先が使えません。"
    ));
}

#[test]
fn closing_hears_a_finished_job_that_is_still_queued() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let audio = write_audio(temp.path(), "A.wav");
    let mut state = state_at(&root);
    start_demo_job(&mut state, &audio);
    let id = state.open_session_id().cloned().unwrap();
    let job = job_of_session(&state, &id).unwrap();
    state.cancel_session(&id);
    state.worker_sink()(
        job,
        FromWorker::Event(WorkerEvent::Finished(Summary {
            lines: 1,
            length: SamplePos::new(16_000),
            skipped: None,
        })),
    );
    assert_eq!(state.worker_messages.lock().unwrap().len(), 1);
    state.on_window_close();
    let kept = open_library(&root).load(&id).unwrap();
    assert_eq!(
        kept.status,
        SessionStatus::Done {
            lines: 1,
            length: SamplePos::new(16_000),
            skipped: None,
        }
    );
}

#[test]
fn closing_applies_queued_rows_and_pause_before_saving() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let audio = write_audio(temp.path(), "A.wav");
    let mut state = state_at(&root);
    start_demo_job(&mut state, &audio);
    let id = state.open_session_id().cloned().unwrap();
    let job = job_of_session(&state, &id).unwrap();
    let sink = state.worker_sink();
    sink(
        job,
        FromWorker::Event(WorkerEvent::Progress(Progress {
            decoded: SamplePos::new(24_000),
            total: Some(SamplePos::new(64_000)),
            replayed: false,
        })),
    );
    sink(job, FromWorker::Event(region_heard(0, 16_000, "前")));
    sink(job, FromWorker::Event(WorkerEvent::Paused));
    assert_eq!(state.worker_messages.lock().unwrap().len(), 3);
    state.on_window_close();
    let kept = open_library(&root).load(&id).unwrap();
    assert_eq!(
        kept.status,
        SessionStatus::Interrupted {
            reached: SamplePos::new(24_000),
            settled: SamplePos::ZERO,
        }
    );
    assert_eq!(kept.length, Some(SamplePos::new(64_000)));
}

#[test]
fn closing_a_queued_exit_does_not_start_the_next_session_or_change_the_queue() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let audio_a = write_audio(temp.path(), "A.wav");
    let audio_b = write_audio(temp.path(), "B.wav");
    let (host, shared) = ScriptedHost::new();
    let mut state = state_with(host, &root);
    start_demo_job(&mut state, &audio_a);
    let id_a = state.open_session_id().cloned().unwrap();
    start_demo_job(&mut state, &audio_b);
    let id_b = state.open_session_id().cloned().unwrap();
    assert_eq!(state.jobs.waiting(), std::slice::from_ref(&id_b));
    assert_eq!(shared.lock().unwrap().specs.len(), 1);
    let job_a = job_of_session(&state, &id_a).unwrap();
    state.worker_sink()(job_a, FromWorker::Exited { code: Some(0) });
    assert_eq!(state.worker_messages.lock().unwrap().len(), 1);
    state.on_window_close();
    assert_eq!(
        shared.lock().unwrap().specs.len(),
        1,
        "a queued exit started the next session"
    );
    assert_eq!(state.jobs.waiting(), std::slice::from_ref(&id_b));
    let library = open_library(&root);
    assert_eq!(
        library.queue(),
        umayado_sessions::QueueRead::Order(vec![id_b.clone()])
    );
    assert!(matches!(
        library.load(&id_a).unwrap().status,
        SessionStatus::Failed {
            failure: Failure::Crashed { code: Some(0) },
            ..
        }
    ));
}

#[test]
fn redoing_a_session_does_not_number_it_against_itself() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let audio = write_audio(temp.path(), "会議.wav");
    let mut state = state_at(&root);
    start_demo_job(&mut state, &audio);
    let id = state.open_session_id().cloned().unwrap();
    let job = job_of_session(&state, &id).unwrap();
    state.worker_event(job, WorkerEvent::Refused("理由".to_owned()));
    state.worker_exited(job, Some(0));
    state.setup_again();
    state.start_job();
    assert_eq!(state.open_session_id(), Some(&id));
    state.flush_sessions();
    assert_eq!(load_session(&root, &id).name, "会議");
}

#[derive(Clone, Debug)]
enum GuiAction {
    Open(usize),
    Resume(usize),
    ReplayStart(usize),
    HearRow(usize, u64),
    EndReplay(usize),
    Pause(usize),
    Cancel(usize),
    Finish(usize),
    Play,
    StartNew,
}

fn any_gui_actions() -> impl Strategy<Value = (u8, Vec<GuiAction>)> {
    let action = prop_oneof![
        4 => (0..5_usize).prop_map(GuiAction::Open),
        3 => (0..5_usize).prop_map(GuiAction::Resume),
        2 => (0..5_usize).prop_map(GuiAction::ReplayStart),
        4 => ((0..5_usize), (0..2_u64)).prop_map(|(slot, row)| GuiAction::HearRow(slot, row)),
        2 => (0..5_usize).prop_map(GuiAction::EndReplay),
        3 => (0..5_usize).prop_map(GuiAction::Pause),
        2 => (0..5_usize).prop_map(GuiAction::Cancel),
        3 => (0..5_usize).prop_map(GuiAction::Finish),
        2 => Just(GuiAction::Play),
        2 => Just(GuiAction::StartNew),
    ];
    (1..=2_u8, prop::collection::vec(action, 0..=16))
}

struct ProptestSlot {
    id: SessionId,
    rows: Vec<(u64, u64, String)>,
    job: Option<JobId>,
    replay_started: bool,
    replay_ended: bool,
    heard_rows: Vec<u64>,
}

fn seed_proptest_sessions(root: &Path, dir: &Path) -> Vec<Option<ProptestSlot>> {
    let library = open_library(root);
    let seeds: [(&str, SessionStatus, [&str; 2], u64); 3] = [
        (
            "A",
            SessionStatus::Interrupted {
                reached: SamplePos::new(32_000),
                settled: SamplePos::ZERO,
            },
            ["A前", "A後"],
            10,
        ),
        (
            "B",
            SessionStatus::Interrupted {
                reached: SamplePos::new(32_000),
                settled: SamplePos::ZERO,
            },
            ["B前", "B後"],
            20,
        ),
        (
            "C",
            SessionStatus::Done {
                lines: 2,
                length: SamplePos::new(32_000),
                skipped: None,
            },
            ["C前", "C後"],
            30,
        ),
    ];
    let mut slots = Vec::new();
    for (name, status, texts, edited) in seeds {
        let audio = write_audio(dir, &format!("{name}.wav"));
        let mut session = stored_session(status, &audio, dir, edited);
        session.output = dir
            .join(format!("{name}.txt"))
            .to_string_lossy()
            .into_owned();
        session.length = Some(SamplePos::new(64_000));
        let id = library.create(session).unwrap();
        let mut fixture = JournalFixture::new();
        fixture.region(0, 0, 16_000, texts[0]);
        fixture.region(1, 16_000, 32_000, texts[1]);
        fixture.ending(2, 32_000);
        fixture.write(&library.journal_path(&id));
        let rows = texts
            .iter()
            .enumerate()
            .map(|(index, text)| {
                let start = index as u64 * 16_000;
                (start, start + 16_000, (*text).to_owned())
            })
            .collect();
        slots.push(Some(ProptestSlot {
            id,
            rows,
            job: None,
            replay_started: false,
            replay_ended: false,
            heard_rows: Vec::new(),
        }));
    }
    slots.push(None);
    slots.push(None);
    slots
}

fn sync_slot_job(slot: &mut ProptestSlot, state: &UiState) {
    let job = job_of_session(state, &slot.id);
    if slot.job != job {
        slot.job = job;
        slot.replay_started = false;
        slot.replay_ended = false;
        slot.heard_rows.clear();
    }
}

fn check_queue_invariants(state: &UiState, at_once: u8) {
    let running: Vec<SessionId> = state
        .jobs
        .running()
        .iter()
        .map(|job| job.session.clone())
        .collect();
    let waiting = state.jobs.waiting().to_vec();
    let mut seen: Vec<SessionId> = Vec::new();
    for id in running.iter().chain(waiting.iter()) {
        assert!(!seen.contains(id), "session appears twice: {id:?}");
        seen.push(id.clone());
    }
    assert!(
        running.len() <= usize::from(at_once),
        "running {} exceeds at_once {at_once}",
        running.len()
    );
    assert!(running.len() <= state.settings.job.at_once.get());
}

fn check_open_rows(state: &UiState, slots: &[Option<ProptestSlot>]) {
    let Some(open) = state.open_session_id() else {
        return;
    };
    let Some(slot) = slots.iter().flatten().find(|slot| &slot.id == open) else {
        return;
    };
    assert!(
        state.transcript().rows().len() >= slot.rows.len(),
        "open session shows {} rows, saved {}",
        state.transcript().rows().len(),
        slot.rows.len()
    );
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 32,
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    #[test]
    fn gui_action_sequences_preserve_rows_playback_and_queue_rules(
        (at_once, actions) in any_gui_actions()
    ) {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("data");
        let mut state = state_at(&root);
        let _fake = state.enable_fake_audio();
        state.install_demo_models(demo_data::demo_catalog());
        state.set_at_once(Limit::new(at_once).unwrap());
        let mut slots = seed_proptest_sessions(&root, temp.path());
        let new_audios: Vec<PathBuf> = (0..4)
            .map(|index| write_audio(temp.path(), &format!("new{index}.wav")))
            .collect();
        let mut next_new_audio = 0_usize;

        for action in actions {
            let before_open = state.open_session_id().cloned();
            let before_running: Vec<SessionId> = state
                .jobs
                .running()
                .iter()
                .map(|job| job.session.clone())
                .collect();
            let before_waiting = state.jobs.waiting().to_vec();
            match action {
                GuiAction::Open(index) => {
                    if let Some(slot) = slots.get(index).and_then(|slot| slot.as_ref()) {
                        let id = slot.id.clone();
                        let switching = before_open.as_ref() != Some(&id);
                        state.open_session(&id);
                        assert_eq!(state.open_session_id(), Some(&id));
                        if switching {
                            assert!(
                                !state.listening.is_playing(),
                                "switching away from a session kept playback running"
                            );
                        }
                    }
                }
                GuiAction::Resume(index) => {
                    if let Some(slot) = slots.get_mut(index).and_then(|slot| slot.as_mut()) {
                        state.resume_session(&slot.id);
                        sync_slot_job(slot, &state);
                    }
                }
                GuiAction::ReplayStart(index) => {
                    if let Some(slot) = slots.get_mut(index).and_then(|slot| slot.as_mut()) {
                        sync_slot_job(slot, &state);
                        if let Some(job) = slot.job {
                            state.worker_event(
                                job,
                                WorkerEvent::Progress(Progress {
                                    decoded: SamplePos::ZERO,
                                    total: Some(SamplePos::new(64_000)),
                                    replayed: true,
                                }),
                            );
                            slot.replay_started = true;
                        }
                    }
                }
                GuiAction::HearRow(index, row) => {
                    if let Some(slot) = slots.get_mut(index).and_then(|slot| slot.as_mut()) {
                        sync_slot_job(slot, &state);
                        let row_index = usize::try_from(row).unwrap_or(usize::MAX);
                        if let Some(job) = slot.job
                            && row_index < slot.rows.len()
                            && !slot.heard_rows.contains(&row)
                        {
                            let (start, end, text) = slot.rows[row_index].clone();
                            state.worker_event(job, region_heard(start, end, &text));
                            slot.heard_rows.push(row);
                        }
                    }
                }
                GuiAction::EndReplay(index) => {
                    if let Some(slot) = slots.get_mut(index).and_then(|slot| slot.as_mut()) {
                        sync_slot_job(slot, &state);
                        if let Some(job) = slot.job
                            && slot.heard_rows.len() == slot.rows.len()
                        {
                            state.worker_event(
                                job,
                                WorkerEvent::Progress(Progress {
                                    decoded: SamplePos::new(32_000),
                                    total: Some(SamplePos::new(64_000)),
                                    replayed: false,
                                }),
                            );
                            slot.replay_ended = true;
                        }
                    }
                }
                GuiAction::Pause(index) => {
                    let next_waiting = before_waiting.first().cloned();
                    let was_running = slots
                        .get(index)
                        .and_then(|slot| slot.as_ref())
                        .is_some_and(|slot| before_running.contains(&slot.id));
                    if let Some(slot) = slots.get_mut(index).and_then(|slot| slot.as_mut()) {
                        sync_slot_job(slot, &state);
                        if let Some(job) = slot.job {
                            let id = slot.id.clone();
                            state.pause_session(&id);
                            state.worker_event(job, WorkerEvent::Paused);
                            state.worker_exited(job, Some(0));
                            slot.job = None;
                            slot.heard_rows.clear();
                            slot.replay_started = false;
                            slot.replay_ended = false;
                            if was_running {
                                assert!(
                                    !state.jobs.running().iter().any(|job| job.session == id),
                                    "a paused session stayed running"
                                );
                                assert!(
                                    !state.jobs.waiting().contains(&id),
                                    "a paused session stayed queued"
                                );
                                if let Some(next) = next_waiting {
                                    assert!(
                                        state.jobs.running().iter().any(|job| job.session == next),
                                        "the next waiting session did not start after pause"
                                    );
                                    assert!(!state.jobs.waiting().contains(&next));
                                }
                            }
                        }
                    }
                }
                GuiAction::Cancel(index) => {
                    let next_waiting = before_waiting.first().cloned();
                    let running_before = slots
                        .get(index)
                        .and_then(|slot| slot.as_ref())
                        .is_some_and(|slot| before_running.contains(&slot.id));
                    if let Some(slot) = slots.get_mut(index).and_then(|slot| slot.as_mut()) {
                        sync_slot_job(slot, &state);
                        if let Some(job) = slot.job {
                            let id = slot.id.clone();
                            state.cancel_session(&id);
                            state.worker_event(job, WorkerEvent::Cancelled);
                            state.worker_exited(job, Some(0));
                            slots[index] = None;
                            if running_before && let Some(next) = next_waiting {
                                assert!(
                                    state.jobs.running().iter().any(|job| job.session == next),
                                    "the next waiting session did not start after cancel"
                                );
                            }
                        }
                    }
                }
                GuiAction::Finish(index) => {
                    let next_waiting = before_waiting.first().cloned();
                    let was_running = slots
                        .get(index)
                        .and_then(|slot| slot.as_ref())
                        .is_some_and(|slot| before_running.contains(&slot.id));
                    if let Some(slot) = slots.get_mut(index).and_then(|slot| slot.as_mut()) {
                        sync_slot_job(slot, &state);
                        if let Some(job) = slot.job
                            && (slot.rows.is_empty()
                                || slot.heard_rows.len() == slot.rows.len())
                        {
                            let lines = slot.rows.len() as u64;
                            state.worker_event(
                                job,
                                WorkerEvent::Finished(Summary {
                                    lines,
                                    length: SamplePos::new(lines * 16_000),
                                    skipped: None,
                                }),
                            );
                            state.worker_exited(job, Some(0));
                            slot.job = None;
                            slot.heard_rows.clear();
                            slot.replay_started = false;
                            slot.replay_ended = false;
                            if was_running && let Some(next) = next_waiting {
                                assert!(
                                    state.jobs.running().iter().any(|job| job.session == next),
                                    "the next waiting session did not start after finish"
                                );
                            }
                        }
                    }
                }
                GuiAction::Play => {
                    if let Some(row) = state.transcript().rows().first().cloned() {
                        state.play_from_row(rid(row.id), row.span.start());
                        assert!(state.listening.is_playing(), "playing an open row did not start");
                    }
                }
                GuiAction::StartNew => {
                    if let Some(index) = slots.iter().position(Option::is_none) {
                        let audio = new_audios[next_new_audio % new_audios.len()].clone();
                        next_new_audio += 1;
                        start_demo_job(&mut state, &audio);
                        assert!(!state.listening.is_playing());
                        let id = state.open_session_id().cloned().unwrap();
                        slots[index] = Some(ProptestSlot {
                            id,
                            rows: Vec::new(),
                            job: None,
                            replay_started: false,
                            replay_ended: false,
                            heard_rows: Vec::new(),
                        });
                    }
                }
            }
            check_queue_invariants(&state, at_once);
            check_open_rows(&state, &slots);
        }
    }
}

#[test]
fn a_spawn_failure_returns_the_job_to_the_queue_and_holds_it() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let mut state = state_at(&root);
    let unknown = SessionId::parse("00000000000000000000000000000000").unwrap();
    let ask = state.jobs.ask(unknown.clone());
    let spawn = ask
        .into_iter()
        .find_map(|effect| match effect {
            umayado_ui_model::jobs::Effect::Spawn {
                job,
                session,
                together,
            } => Some(umayado_ui_model::jobs::Effect::Spawn {
                job,
                session,
                together,
            }),
            _ => None,
        })
        .expect("asking starts a job");
    assert_eq!(state.jobs.running().len(), 1);
    state.apply_effects(vec![spawn]);
    assert!(
        state.jobs.running().is_empty(),
        "a failed spawn stayed running"
    );
    assert_eq!(state.jobs.waiting(), std::slice::from_ref(&unknown));
    assert!(state.jobs.is_held());
    assert!(state.queue_stopped_notice);
    assert!(state.transient_error.is_some());
    state.release_queue();
    assert!(
        state.jobs.running().is_empty(),
        "an unknown session started again"
    );
}

#[test]
fn a_finish_or_failure_elsewhere_keeps_the_open_sessions_hidden_failure() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let a = paused_with_two_rows(&root, temp.path(), "A", 10);
    let b = paused_with_two_rows(&root, temp.path(), "B", 20);
    let mut state = state_at(&root);
    state.open_session(&a);
    state.resume_session(&a);
    state.failure_hidden = true;
    let job = job_of_session(&state, &a).unwrap();
    state.worker_event(
        job,
        WorkerEvent::Finished(Summary {
            lines: 2,
            length: SamplePos::new(32_000),
            skipped: None,
        }),
    );
    state.worker_exited(job, Some(0));
    assert!(
        state.failure_hidden,
        "finishing the open session reset its hidden failure"
    );

    state.open_session(&b);
    state.resume_session(&a);
    state.failure_hidden = true;
    let job = job_of_session(&state, &a).unwrap();
    state.worker_event(job, WorkerEvent::Refused("理由".to_owned()));
    state.worker_exited(job, Some(0));
    assert!(
        state.failure_hidden,
        "a background failure reset the open session's hidden failure"
    );
}

#[test]
fn a_finished_job_saves_the_summary_length_without_a_progress_total() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let audio = write_audio(temp.path(), "会議.wav");
    let mut state = state_at(&root);
    start_demo_job(&mut state, &audio);
    let id = state.open_session_id().cloned().unwrap();
    let job = job_of_session(&state, &id).unwrap();
    state.worker_event(job, region_heard(0, 16_000, "行"));
    state.worker_event(
        job,
        WorkerEvent::Finished(Summary {
            lines: 1,
            length: SamplePos::new(16_000),
            skipped: None,
        }),
    );
    state.worker_exited(job, Some(0));
    state.flush_sessions();
    let saved = load_session(&root, &id);
    assert_eq!(saved.length, Some(SamplePos::new(16_000)));
    assert_eq!(
        saved.status,
        SessionStatus::Done {
            lines: 1,
            length: SamplePos::new(16_000),
            skipped: None,
        }
    );
}

#[test]
fn stopping_during_replay_does_not_select_a_missing_saved_row() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let audio = write_audio(temp.path(), "A.wav");
    let library = open_library(&root);
    let mut session = stored_session(
        SessionStatus::Interrupted {
            reached: SamplePos::new(32_000),
            settled: SamplePos::ZERO,
        },
        &audio,
        temp.path(),
        10,
    );
    session.output = temp.path().join("A.txt").to_string_lossy().into_owned();
    session.last_viewed_row = Some(RowKey { region: 9, line: 0 });
    let id = library.create(session).unwrap();
    let mut fixture = JournalFixture::new();
    fixture.region(0, 0, 16_000, "前");
    fixture.region(1, 16_000, 32_000, "後");
    fixture.write(&library.journal_path(&id));
    let mut state = state_at(&root);
    state.open_session(&id);
    assert_eq!(state.selected, None);
    state.resume_session(&id);
    let job = job_of_session(&state, &id).unwrap();
    state.pause_session(&id);
    state.worker_event(job, WorkerEvent::Paused);
    state.worker_exited(job, Some(0));
    assert_eq!(state.selected, None);
    assert_eq!(state.pending_scroll, None);
    assert_eq!(texts(&state), ["前", "後"]);
}

#[test]
fn exiting_during_replay_flushes_buffered_rows_without_selecting_the_saved_row() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let audio = write_audio(temp.path(), "A.wav");
    let library = open_library(&root);
    let mut session = stored_session(
        SessionStatus::Interrupted {
            reached: SamplePos::new(16_000),
            settled: SamplePos::ZERO,
        },
        &audio,
        temp.path(),
        10,
    );
    session.output = temp.path().join("A.txt").to_string_lossy().into_owned();
    session.last_viewed_row = Some(RowKey { region: 0, line: 0 });
    let id = library.create(session).unwrap();
    let mut state = state_at(&root);
    state.open_session(&id);
    assert!(texts(&state).is_empty());
    state.resume_session(&id);
    let job = job_of_session(&state, &id).unwrap();
    state.worker_event(
        job,
        WorkerEvent::Progress(Progress {
            decoded: SamplePos::ZERO,
            total: Some(SamplePos::new(16_000)),
            replayed: true,
        }),
    );
    state.worker_event(job, region_heard(0, 16_000, "新"));
    state.worker_exited(job, None);
    assert_eq!(texts(&state), ["新"]);
    assert_eq!(state.selected, None);
}

#[test]
fn resuming_a_missing_recording_from_another_session_is_silent() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let missing_audio = temp.path().join("消えた.wav");
    let library = open_library(&root);
    let mut session = stored_session(
        SessionStatus::Interrupted {
            reached: SamplePos::new(16_000),
            settled: SamplePos::ZERO,
        },
        &missing_audio,
        temp.path(),
        10,
    );
    session.output = temp.path().join("A.txt").to_string_lossy().into_owned();
    let missing = library.create(session).unwrap();
    let mut fixture = JournalFixture::new();
    fixture.region(0, 0, 16_000, "残る");
    fixture.write(&library.journal_path(&missing));
    let present = paused_with_two_rows(&root, temp.path(), "B", 20);
    let mut state = state_at(&root);
    state.open_session(&missing);
    state.wait_for_presence();
    assert!(state.recording_missing);
    state.open_session(&present);
    assert!(!state.recording_missing);
    state.transient_error = None;
    state.resume_session(&missing);
    assert!(
        !state
            .jobs
            .running()
            .iter()
            .any(|job| job.session == missing)
    );
    assert!(!state.jobs.waiting().contains(&missing));
    assert!(
        state.transient_error.is_none(),
        "a hidden missing recording showed its error on another session"
    );
}

#[test]
fn live_changes_refresh_shown_rows_only_for_the_open_session() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let b = paused_with_two_rows(&root, temp.path(), "B", 20);
    let audio = write_audio(temp.path(), "A.wav");
    let mut state = state_at(&root);
    start_demo_job(&mut state, &audio);
    let a = state.open_session_id().cloned().unwrap();
    let job_a = job_of_session(&state, &a).unwrap();
    state.worker_event(job_a, region_heard(0, 16_000, "行"));
    assert_eq!(
        state.shown,
        vec![0],
        "live rows were not added to shown rows"
    );
    state.open_session(&b);
    let version = state.rows_version;
    state.worker_event(job_a, turns_settled(&[], 0));
    assert_eq!(state.rows_version, version);
    assert_eq!(state.open_session_id(), Some(&b));
}

#[test]
fn opening_a_session_ignores_a_saved_scroll_row_that_is_gone() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let audio = write_audio(temp.path(), "A.wav");
    let library = open_library(&root);
    let mut session = stored_session(
        SessionStatus::Interrupted {
            reached: SamplePos::new(32_000),
            settled: SamplePos::ZERO,
        },
        &audio,
        temp.path(),
        10,
    );
    session.output = temp.path().join("A.txt").to_string_lossy().into_owned();
    session.last_viewed_row = Some(RowKey { region: 9, line: 0 });
    session.last_top_row = Some(RowKey {
        region: 10,
        line: 0,
    });
    let id = library.create(session).unwrap();
    let mut fixture = JournalFixture::new();
    fixture.region(0, 0, 16_000, "前");
    fixture.region(1, 16_000, 32_000, "後");
    fixture.write(&library.journal_path(&id));
    let mut state = state_at(&root);
    state.open_session(&id);
    assert_eq!(texts(&state), ["前", "後"]);
    assert_eq!(state.selected, None);
    assert_eq!(state.pending_scroll, None);
}

#[test]
fn new_session_freezes_vocabulary_and_later_changes_do_not_alter_it() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let audio = write_audio(temp.path(), "freeze.wav");
    let (host, scripted) = ScriptedHost::new();
    let mut state = state_with(host, &root);
    let vocabulary = Vocabulary::decode("Wi-Fi\n光の玉=ヒカリノタマ").unwrap();
    state
        .sessions
        .save_vocabulary(vocabulary.clone())
        .expect("save vocabulary");
    start_demo_job(&mut state, &audio);
    let id = state.open_session_id().cloned().unwrap();
    let specs = scripted.lock().unwrap().specs.clone();
    assert_eq!(specs.len(), 1);
    assert_eq!(specs[0].vocabulary, vocabulary);
    assert_eq!(load_session(&root, &id).vocabulary, vocabulary);

    let changed = Vocabulary::decode("API").unwrap();
    state
        .sessions
        .save_vocabulary(changed.clone())
        .expect("change vocabulary");
    assert_eq!(state.sessions.vocabulary(), &changed);
    assert_eq!(load_session(&root, &id).vocabulary, vocabulary);
}

#[test]
fn fresh_retry_without_a_journal_uses_the_current_vocabulary() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let audio = write_audio(temp.path(), "retry.wav");
    let old = Vocabulary::decode("古い=フルイ").unwrap();
    let new = Vocabulary::decode("新しい=アタラシイ").unwrap();
    let library = open_library(&root);
    let mut failed = stored_session(
        SessionStatus::Failed {
            failure: Failure::Refused("理由".to_owned()),
            reached: SamplePos::ZERO,
            settled: SamplePos::ZERO,
        },
        &audio,
        temp.path(),
        10,
    );
    failed.vocabulary = old;
    let id = library.create(failed).unwrap();
    let (host, shared) = ScriptedHost::new();
    let mut state = state_with(host, &root);
    state.install_demo_models(demo_data::demo_catalog());
    state
        .sessions
        .save_vocabulary(new.clone())
        .expect("save vocabulary");
    state.open_session(&id);
    assert!(state.shows_workbench());
    state.pick_file(audio);
    state.start_job();
    assert_eq!(state.open_session_id(), Some(&id));
    let specs = shared.lock().unwrap().specs.clone();
    assert_eq!(specs.len(), 1);
    assert_eq!(specs[0].vocabulary, new);
    state.flush_sessions();
    assert_eq!(load_session(&root, &id).vocabulary, new);
}

#[test]
fn resume_uses_the_sessions_own_vocabulary_even_when_the_current_list_differs() {
    let cases: [(&str, &str, &[&str]); 2] = [
        (
            "Wi-Fi=ワイファイ\n光の玉=ヒカリノタマ,ヒカリ",
            "",
            &["Wi-Fi=ワイファイ", "光の玉=ヒカリノタマ,ヒカリ"],
        ),
        ("", "API=エーピーアイ", &[]),
    ];
    for (session_vocabulary, current_vocabulary, expected) in cases {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("data");
        let (id, _, library) = store_interrupted_with_two_rows(temp.path(), &root);
        library
            .update(&id, |session| {
                session.vocabulary =
                    Vocabulary::decode(session_vocabulary).expect("session vocabulary");
            })
            .unwrap();
        library
            .save_vocabulary(&Vocabulary::decode(current_vocabulary).expect("current vocabulary"))
            .expect("save current vocabulary");
        let (host, shared) = ScriptedHost::new();
        let mut state = state_with(host, &root);
        state.open_session(&id);
        state.resume_view();
        let specs = shared.lock().unwrap().specs.clone();
        assert_eq!(specs.len(), 1);
        assert_eq!(vocabulary_lines(&specs[0].vocabulary), expected);
        state.flush_sessions();
        assert_eq!(
            vocabulary_lines(&load_session(&root, &id).vocabulary),
            expected
        );
    }
}

#[test]
fn genuine_resume_keeps_the_frozen_vocabulary_snapshot() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let audio = write_audio(temp.path(), "resume.wav");
    let old = Vocabulary::decode("古い=フルイ").unwrap();
    let new = Vocabulary::decode("新しい=アタラシイ").unwrap();
    let library = open_library(&root);
    let mut failed = stored_session(
        SessionStatus::Failed {
            failure: Failure::Refused("理由".to_owned()),
            reached: SamplePos::new(16_000),
            settled: SamplePos::ZERO,
        },
        &audio,
        temp.path(),
        10,
    );
    failed.vocabulary = old.clone();
    let id = library.create(failed).unwrap();
    let mut fixture = JournalFixture::new();
    fixture.region(0, 0, 16_000, "途中");
    fixture.write(&library.journal_path(&id));
    let (host, shared) = ScriptedHost::new();
    let mut state = state_with(host, &root);
    state.install_demo_models(demo_data::demo_catalog());
    state
        .sessions
        .save_vocabulary(new)
        .expect("save vocabulary");
    state.open_session(&id);
    state.resume_view();
    let specs = shared.lock().unwrap().specs.clone();
    assert_eq!(specs.len(), 1);
    assert_eq!(specs[0].vocabulary, old);
    state.flush_sessions();
    assert_eq!(load_session(&root, &id).vocabulary, old);
}
