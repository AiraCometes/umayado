use std::cell::RefCell;
use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use rune::{Ime, Key, KeyEvent, Mods, PhysicalKeyCode, Runtime, SaveFileChoice};
use sha2::{Digest, Sha256};
use umayado_core::speakers::Turn;
use umayado_ui_model::edit::{InsertAnchor, InsertedRowId};
use umayado_ui_model::protocol::WorkerEvent;
use umayado_ui_model::shortcuts::{EditShortcut, ShortcutKey};

use super::*;

struct TestHost;

impl WorkerHost for TestHost {
    fn spawn(&mut self, _job_id: JobId, _spec: JobSpec, _sink: WorkerSink) {}
    fn send(&mut self, _job: JobId, _stop: Stop) {}
    fn kill(&mut self, _job: JobId) {}
    fn forget(&mut self, _job: JobId) {}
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

fn write_audio(dir: &Path, name: &str) -> PathBuf {
    let path = dir.join(name);
    fs::write(&path, b"audio").unwrap();
    path
}

fn models(diarized: bool) -> (ModelSelection, RunModels) {
    let path = |name: &str| JobPath::from(name.to_owned());
    let diarization = diarized.then(|| ModelChoice::File(path("diar.gguf")));
    (
        ModelSelection {
            asr: ModelChoice::File(path("asr.gguf")),
            vad: ModelChoice::File(path("vad.gguf")),
            diarization,
        },
        RunModels {
            asr: "asr".to_owned(),
            vad: "vad".to_owned(),
            diarization: diarized.then(|| "diar".to_owned()),
        },
    )
}

fn diarized_fixture(root: &Path, dir: &Path, name: &str, edited: u64) -> SessionId {
    let library = umayado_sessions::Library::open(root).unwrap();
    let recording = write_audio(dir, &format!("{name}.wav"));
    let output = dir.join(format!("{name}.txt"));
    let (selection, model_ids) = models(true);
    let mut session = Session::new(
        recording.to_string_lossy().into_owned(),
        output.to_string_lossy().into_owned(),
        selection,
        model_ids,
        LabelId::new(1),
        edited,
    );
    session.edited = edited;
    session.length = Some(SamplePos::new(48_000));
    session.status = SessionStatus::Done {
        lines: 3,
        length: SamplePos::new(48_000),
        skipped: None,
    };
    let id = library.create(session).unwrap();
    let mut fixture = JournalFixture::new();
    fixture.region(0, 0, 16_000, "最初の発言");
    fixture.region(1, 16_000, 32_000, "次の発言");
    fixture.region(2, 32_000, 48_000, "重なった発言");
    fixture.turns(&[
        (0, 16_000, 1),
        (16_000, 32_000, 2),
        (32_000, 48_000, 1),
        (32_000, 48_000, 2),
    ]);
    fixture.ending(3, 48_000);
    fixture.write(&library.journal_path(&id));
    id
}

fn plain_fixture(root: &Path, dir: &Path, name: &str, edited: u64) -> SessionId {
    let library = umayado_sessions::Library::open(root).unwrap();
    let recording = write_audio(dir, &format!("{name}.wav"));
    let output = dir.join(format!("{name}.txt"));
    let (selection, model_ids) = models(false);
    let mut session = Session::new(
        recording.to_string_lossy().into_owned(),
        output.to_string_lossy().into_owned(),
        selection,
        model_ids,
        LabelId::new(1),
        edited,
    );
    session.edited = edited;
    session.length = Some(SamplePos::new(48_000));
    session.status = SessionStatus::Done {
        lines: 3,
        length: SamplePos::new(48_000),
        skipped: None,
    };
    let id = library.create(session).unwrap();
    let mut fixture = JournalFixture::new();
    fixture.region(0, 0, 16_000, "最初の発言");
    fixture.region(1, 16_000, 32_000, "次の発言");
    fixture.region(2, 32_000, 48_000, "重なった発言");
    fixture.ending(3, 48_000);
    fixture.write(&library.journal_path(&id));
    id
}

fn custom_fixture(
    root: &Path,
    dir: &Path,
    name: &str,
    diarized: bool,
    regions: &[(u64, u64, &str)],
    length: u64,
) -> SessionId {
    let library = umayado_sessions::Library::open(root).unwrap();
    let recording = write_audio(dir, &format!("{name}.wav"));
    let output = dir.join(format!("{name}.txt"));
    let (selection, model_ids) = models(diarized);
    let mut session = Session::new(
        recording.to_string_lossy().into_owned(),
        output.to_string_lossy().into_owned(),
        selection,
        model_ids,
        LabelId::new(1),
        10,
    );
    session.edited = 10;
    session.length = Some(SamplePos::new(length));
    session.status = SessionStatus::Done {
        lines: u64::try_from(regions.len()).unwrap(),
        length: SamplePos::new(length),
        skipped: None,
    };
    let id = library.create(session).unwrap();
    let mut fixture = JournalFixture::new();
    for (index, &(start, end, text)) in regions.iter().enumerate() {
        fixture.region(u64::try_from(index).unwrap(), start, end, text);
    }
    if diarized && !regions.is_empty() {
        let turns: Vec<(u64, u64, u32)> = regions
            .iter()
            .enumerate()
            .map(|(index, &(start, end, _))| (start, end, if index % 2 == 0 { 1 } else { 2 }))
            .collect();
        fixture.turns(&turns);
    }
    fixture.ending(u64::try_from(regions.len()).unwrap(), length);
    fixture.write(&library.journal_path(&id));
    id
}

fn make_state(root: &Path) -> UiState {
    make_state_with_settings(root, None)
}

fn make_state_with_settings(root: &Path, settings_path: Option<PathBuf>) -> UiState {
    let spec = rune::AppSpec::without_init("test", (1000.0, 700.0), view);
    let handle = rune::App::new(spec).handle();
    UiState::with_sessions(
        handle,
        Box::new(TestHost),
        None,
        false,
        settings_path,
        SessionsOrigin::At(root.to_path_buf()),
    )
}

fn settle(runtime: &mut Runtime<UiState>, frames: usize) {
    for _ in 0..frames {
        runtime.frame(1.0 / 60.0);
    }
}

fn open_runtime(root: &Path, id: &SessionId) -> (Runtime<UiState>, Rc<RefCell<FakeAudioState>>) {
    open_runtime_with_settings(root, id, None)
}

fn open_runtime_with_settings(
    root: &Path,
    id: &SessionId,
    settings_path: Option<PathBuf>,
) -> (Runtime<UiState>, Rc<RefCell<FakeAudioState>>) {
    let mut state = make_state_with_settings(root, settings_path);
    let fake = state.enable_fake_audio();
    state.open_session(id);
    let mut runtime = Runtime::new(state, view, (1000.0, 700.0), rune::Env::new(true, 1.0));
    runtime.poll = Some(poll);
    runtime.on_key = Some(on_key);
    settle(&mut runtime, 4);
    runtime.update(|_, tx| tx.blur());
    settle(&mut runtime, 2);
    (runtime, fake)
}

fn element(runtime: &Runtime<UiState>, key: &str) -> Option<rune::ElementInfo> {
    runtime
        .elements()
        .into_iter()
        .find(|element| element.key.as_deref() == Some(key) && !element.exiting)
}

fn focused_key(runtime: &Runtime<UiState>) -> Option<String> {
    runtime
        .elements()
        .into_iter()
        .find(|element| element.focused)
        .and_then(|element| element.key)
}

fn press(runtime: &mut Runtime<UiState>, key: Key, mods: Mods) {
    runtime.key(KeyEvent { key, mods });
    settle(runtime, 4);
}

fn press_plain(runtime: &mut Runtime<UiState>, key: Key) {
    press(runtime, key, Mods::default());
}

fn press_with_physical(
    runtime: &mut Runtime<UiState>,
    key: Key,
    mods: Mods,
    physical: PhysicalKeyCode,
) {
    runtime.key_with(KeyEvent { key, mods }, physical, None);
    settle(runtime, 4);
}

fn open_controls_settings(runtime: &mut Runtime<UiState>) {
    runtime.update(|state, _| state.set_screen(ActiveScreen::Settings(SettingsSection::Controls)));
    settle(runtime, 4);
    assert!(element(runtime, "controls-settings").is_some());
}

fn button_text(runtime: &Runtime<UiState>, key: &str) -> Option<String> {
    element(runtime, key).and_then(|element| element.label)
}

fn click(runtime: &mut Runtime<UiState>, key: &str) {
    runtime.click(key);
    settle(runtime, 4);
}

fn secondary_click(runtime: &mut Runtime<UiState>, key: &str) {
    let rect = element(runtime, key).expect("element to right click").rect;
    let x = rect[0] + rect[2] * 0.5;
    let y = rect[1] + rect[3] * 0.5;
    runtime.pointer_move(x, y);
    runtime.secondary_down(x, y);
    runtime.secondary_up(x, y);
    settle(runtime, 4);
}

fn row_key(region: usize) -> RowId {
    RowId::Recognised(RowKey { region, line: 0 })
}

fn edit_row_text(runtime: &mut Runtime<UiState>, text: &str) {
    runtime.update(|state, _| {
        if let Some(edit) = state.row_edit.as_mut() {
            edit.edit.replace_text(text);
        }
    });
}

fn row_texts(runtime: &Runtime<UiState>) -> Vec<String> {
    runtime
        .state
        .edited
        .rows()
        .iter()
        .map(|row| row.text.clone())
        .collect()
}

fn send_event(runtime: &mut Runtime<UiState>, job: JobId, event: WorkerEvent) {
    runtime.update(move |state, _| state.worker_event(job, event));
    settle(runtime, 3);
}

fn region_event(start: u64, end: u64, text: &str) -> WorkerEvent {
    WorkerEvent::RegionHeard(umayado_ui_model::projection::HeardRegion {
        span: span(start, end),
        heard: umayado_core::speakers::Recognition::from(text.to_owned()),
    })
}

fn turns_event(turns: &[(u64, u64, u32)], watermark: u64) -> WorkerEvent {
    WorkerEvent::TurnsSettled(umayado_ui_model::projection::SettledTurns {
        turns: turns
            .iter()
            .map(|&(start, end, speaker)| Turn {
                span: span(start, end),
                speaker,
            })
            .collect(),
        watermark: SamplePos::new(watermark),
    })
}

fn running_state(
    root: &Path,
    dir: &Path,
) -> (
    Runtime<UiState>,
    JobId,
    Rc<RefCell<FakeAudioState>>,
    SessionId,
) {
    let audio = write_audio(dir, "録音.wav");
    let mut state = make_state(root);
    let fake = state.enable_fake_audio();
    state.install_demo_models(demo_data::demo_catalog());
    let (_selection, model_ids) = state.ready_selection().expect("demo models");
    state.remember_models(&model_ids);
    state.pick_file(audio);
    state.start_job();
    let id = state
        .open_session_id()
        .cloned()
        .expect("open running session");
    let job = state
        .jobs
        .running()
        .iter()
        .find(|job| job.session == id)
        .map(|job| job.id)
        .expect("running job");
    let mut runtime = Runtime::new(state, view, (1000.0, 700.0), rune::Env::new(true, 1.0));
    runtime.poll = Some(poll);
    runtime.on_key = Some(on_key);
    settle(&mut runtime, 4);
    (runtime, job, fake, id)
}

#[test]
fn session_rename_via_header_guards_ime_rejects_empty_and_persists() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let id = diarized_fixture(&root, temp.path(), "会議", 10);
    let (mut runtime, _fake) = open_runtime(&root, &id);

    click(&mut runtime, "header-title-button");
    assert!(element(&runtime, "session-name-input").is_some());
    assert_eq!(focused_key(&runtime).as_deref(), Some("session-name-input"));
    runtime.update(|state, _| {
        if let Some(rename) = state.header_rename.as_mut() {
            rename.edit.replace_text("入力中の名前");
        }
    });
    runtime.ime(Ime::Preedit(
        "へんかん".to_owned(),
        Some((0, 12)),
        Vec::new(),
    ));
    settle(&mut runtime, 2);
    assert!(
        runtime
            .state
            .header_rename
            .as_ref()
            .is_some_and(|rename| rename.edit.is_composing())
    );
    press_plain(&mut runtime, Key::Enter);
    assert_eq!(
        runtime
            .state
            .saved_session(&id)
            .map(|session| session.name.as_str()),
        Some("会議"),
        "IME confirm committed the header rename"
    );
    assert!(element(&runtime, "session-name-input").is_some());
    runtime.ime(Ime::Preedit(String::new(), None, Vec::new()));
    settle(&mut runtime, 2);

    runtime.update(|state, _| {
        if let Some(rename) = state.header_rename.as_mut() {
            rename.edit.replace_text("");
        }
    });
    press_plain(&mut runtime, Key::Enter);
    assert!(element(&runtime, "session-name-error").is_some());
    assert!(element(&runtime, "session-name-input").is_some());
    assert_eq!(
        runtime
            .state
            .saved_session(&id)
            .map(|session| session.name.as_str()),
        Some("会議")
    );

    runtime.update(|state, _| {
        if let Some(rename) = state.header_rename.as_mut() {
            rename.edit.replace_text("月曜の打ち合わせ");
        }
    });
    press_plain(&mut runtime, Key::Enter);
    assert!(element(&runtime, "session-name-input").is_none());
    assert_eq!(
        runtime
            .state
            .saved_session(&id)
            .map(|session| session.name.as_str()),
        Some("月曜の打ち合わせ")
    );
    let saved = umayado_sessions::Library::open(&root)
        .unwrap()
        .load(&id)
        .unwrap();
    assert_eq!(saved.name, "月曜の打ち合わせ");

    let mut reopened = open_runtime(&root, &id).0;
    assert_eq!(
        element(&reopened, "file-name").and_then(|element| element.text),
        Some("月曜の打ち合わせ".to_owned())
    );
    assert_eq!(reopened.state.edited.rows().len(), 3);

    secondary_click(&mut reopened, &sidebar::session_widget_key(&id));
    assert!(element(&reopened, "row-menu").is_some());
    click(&mut reopened, "row-menu-rename");
    assert!(element(&reopened, "rename-session-dialog").is_some());
    assert_eq!(
        focused_key(&reopened).as_deref(),
        Some("rename-session-input")
    );
    reopened.update(|state, _| state.rename_session_edit.replace_text("一覧から変更"));
    press_plain(&mut reopened, Key::Enter);
    assert!(element(&reopened, "rename-session-dialog").is_none());
    assert_eq!(
        reopened
            .state
            .saved_session(&id)
            .map(|session| session.name.as_str()),
        Some("一覧から変更")
    );
    let saved = umayado_sessions::Library::open(&root)
        .unwrap()
        .load(&id)
        .unwrap();
    assert_eq!(saved.name, "一覧から変更");
}

#[test]
fn sidebar_row_f2_and_empty_dialog_rename() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let id = diarized_fixture(&root, temp.path(), "会議", 10);
    let (mut runtime, _fake) = open_runtime(&root, &id);
    let row_key = sidebar::session_widget_key(&id);
    runtime.update(|_, tx| tx.focus(row_key.clone(), true));
    settle(&mut runtime, 3);
    press_plain(&mut runtime, Key::Function(2));
    assert!(element(&runtime, "rename-session-dialog").is_some());
    assert_eq!(
        focused_key(&runtime).as_deref(),
        Some("rename-session-input")
    );
    runtime.update(|state, _| state.rename_session_edit.replace_text(""));
    press_plain(&mut runtime, Key::Enter);
    assert!(element(&runtime, "rename-session-error").is_some());
    assert!(element(&runtime, "rename-session-dialog").is_some());
    assert_eq!(
        runtime
            .state
            .saved_session(&id)
            .map(|session| session.name.as_str()),
        Some("会議")
    );
    runtime.update(|state, _| state.rename_session_edit.replace_text("F2で変更"));
    press_plain(&mut runtime, Key::Enter);
    assert!(element(&runtime, "rename-session-dialog").is_none());
    assert_eq!(
        runtime
            .state
            .saved_session(&id)
            .map(|session| session.name.as_str()),
        Some("F2で変更")
    );
}

#[test]
fn row_body_edit_while_running_survives_ime_and_live_rows() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let (mut runtime, job, _fake, id) = running_state(&root, temp.path());
    send_event(&mut runtime, job, region_event(0, 16_000, "最初の行"));
    assert!(running_job_visible(&runtime));
    let rows = runtime.state.edited.rows();
    assert!(!rows.is_empty());
    assert!(rows.iter().any(|row| row.provisional));
    let before = rows.len();

    runtime.update(|state, _| state.selected = Some(row_key(0)));
    press_plain(&mut runtime, Key::Function(2));
    assert!(runtime.state.row_edit.is_some());
    assert!(element(&runtime, "row-body-edit").is_some());
    assert_eq!(focused_key(&runtime).as_deref(), Some("row-body-edit"));

    runtime.ime(Ime::Preedit(
        "にほんごにゅうりょく".to_owned(),
        Some((0, 42)),
        Vec::new(),
    ));
    settle(&mut runtime, 2);
    assert!(
        runtime
            .state
            .row_edit
            .as_ref()
            .is_some_and(|edit| edit.edit.is_composing())
    );
    press_plain(&mut runtime, Key::Enter);
    press_plain(&mut runtime, Key::Escape);
    assert!(runtime.state.row_edit.is_some());
    assert_eq!(focused_key(&runtime).as_deref(), Some("row-body-edit"));
    assert_eq!(row_texts(&runtime)[0], "最初の行");
    runtime.ime(Ime::Commit("確定".to_owned()));
    settle(&mut runtime, 2);

    edit_row_text(&mut runtime, "直した本文");
    send_event(&mut runtime, job, region_event(16_000, 32_000, "次の行"));
    send_event(
        &mut runtime,
        job,
        turns_event(&[(0, 16_000, 1), (16_000, 32_000, 2)], 32_000),
    );
    assert_eq!(runtime.state.edited.rows().len(), before + 1);
    assert!(runtime.state.row_edit.is_some());
    assert_eq!(
        runtime
            .state
            .row_edit
            .as_ref()
            .map(|edit| edit.edit.text.clone()),
        Some("直した本文".to_owned())
    );
    assert_eq!(focused_key(&runtime).as_deref(), Some("row-body-edit"));

    press_plain(&mut runtime, Key::Enter);
    assert!(runtime.state.row_edit.is_none());
    assert_eq!(row_texts(&runtime)[0], "直した本文");
    let loaded = umayado_sessions::Library::open(&root)
        .unwrap()
        .load_edits(&id)
        .unwrap();
    assert_eq!(loaded.history.active_ops().len(), 1);
    assert!(matches!(
        loaded.history.active_ops()[0],
        EditOp::SetRowText { .. }
    ));
    runtime.update(|state, _| {
        state.worker_exited(job, Some(1));
    });
    settle(&mut runtime, 2);
}

fn running_job_visible(runtime: &Runtime<UiState>) -> bool {
    runtime
        .state
        .jobs
        .running()
        .iter()
        .any(|job| job.session == *runtime.state.open_session_id().unwrap())
}

#[test]
fn row_body_edit_cancel_and_blur_commit() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let id = diarized_fixture(&root, temp.path(), "会議", 10);
    let (mut runtime, _fake) = open_runtime(&root, &id);

    secondary_click(&mut runtime, "row-0-0");
    assert!(element(&runtime, "transcript-row-menu").is_some());
    click(&mut runtime, "transcript-menu-edit");
    assert!(runtime.state.row_edit.is_some());
    assert_eq!(focused_key(&runtime).as_deref(), Some("row-body-edit"));
    edit_row_text(&mut runtime, "破棄する本文");
    press_plain(&mut runtime, Key::Escape);
    assert!(runtime.state.row_edit.is_none());
    assert_eq!(row_texts(&runtime)[0], "最初の発言");
    assert!(runtime.state.edits.is_empty());

    runtime.update(|state, _| state.selected = Some(row_key(0)));
    press_plain(&mut runtime, Key::Text("e".to_owned()));
    assert!(runtime.state.row_edit.is_some());
    edit_row_text(&mut runtime, "フォーカスで確定");
    runtime.update(|_, tx| tx.focus("export-txt", true));
    settle(&mut runtime, 4);
    assert!(runtime.state.row_edit.is_none());
    assert_eq!(row_texts(&runtime)[0], "フォーカスで確定");
    assert_eq!(runtime.state.edits.active_ops().len(), 1);
}

#[test]
fn ordinary_keys_type_only_and_alt_keys_play_while_editing_and_composing() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let id = diarized_fixture(&root, temp.path(), "会議", 10);
    let (mut runtime, fake) = open_runtime(&root, &id);

    runtime.update(|state, _| state.selected = Some(row_key(1)));
    press_plain(&mut runtime, Key::Function(2));
    assert!(runtime.state.row_edit.is_some());
    let preset_before = runtime.state.settings.view.preset;
    let selected_before = runtime.state.selected;
    let rows_before = runtime.state.edited.rows().len();
    let text_before = runtime
        .state
        .row_edit
        .as_ref()
        .map(|edit| edit.edit.text.clone())
        .unwrap();
    for key in [
        Key::Text("p".to_owned()),
        Key::Text("j".to_owned()),
        Key::Text("k".to_owned()),
        Key::Text(" ".to_owned()),
        Key::Text("1".to_owned()),
        Key::Text("2".to_owned()),
        Key::Text("3".to_owned()),
        Key::Text("f".to_owned()),
        Key::Delete,
    ] {
        press_plain(&mut runtime, key);
    }
    assert!(!runtime.state.listening.is_playing());
    assert_eq!(runtime.state.settings.view.preset, preset_before);
    assert_eq!(runtime.state.selected, selected_before);
    assert_eq!(runtime.state.edited.rows().len(), rows_before);
    assert!(runtime.state.row_edit.is_some());
    assert_eq!(focused_key(&runtime).as_deref(), Some("row-body-edit"));
    assert_ne!(
        runtime
            .state
            .row_edit
            .as_ref()
            .map(|edit| edit.edit.text.clone()),
        Some(text_before)
    );

    runtime.ime(Ime::Preedit("かな".to_owned(), Some((0, 6)), Vec::new()));
    settle(&mut runtime, 2);
    assert!(
        runtime
            .state
            .row_edit
            .as_ref()
            .is_some_and(|edit| edit.edit.is_composing())
    );
    fake.borrow_mut().commands.clear();
    press(&mut runtime, Key::Text("p".to_owned()), Mods::ALT);
    assert!(runtime.state.listening.is_playing());
    assert!(
        runtime
            .state
            .row_edit
            .as_ref()
            .is_some_and(|edit| edit.edit.is_composing())
    );
    assert_eq!(focused_key(&runtime).as_deref(), Some("row-body-edit"));
    press(&mut runtime, Key::Text("p".to_owned()), Mods::ALT);
    assert!(!runtime.state.listening.is_playing());
    assert!(
        runtime
            .state
            .row_edit
            .as_ref()
            .is_some_and(|edit| edit.edit.is_composing())
    );

    fake.borrow_mut().commands.clear();
    press(&mut runtime, Key::Up, Mods::ALT);
    assert!(runtime.state.listening.is_playing());
    let commands = fake.borrow().commands.clone();
    assert!(
        commands
            .iter()
            .any(|command| matches!(command, AudioCommand::Play))
    );
    assert!(
        commands
            .iter()
            .any(|command| matches!(command, AudioCommand::Seek(_)))
    );
    assert_eq!(
        runtime.state.selected,
        Some(row_key(1)),
        "Alt+Up did not play from the edited row"
    );
    assert!(
        runtime
            .state
            .row_edit
            .as_ref()
            .is_some_and(|edit| edit.edit.is_composing())
    );

    fake.borrow_mut().clock = seek_time(SamplePos::new(10 * u64::from(RATE)), 0, ClockOffset(0));
    fake.borrow_mut().seeking = false;
    settle(&mut runtime, 2);
    fake.borrow_mut().commands.clear();
    press(&mut runtime, Key::Right, Mods::ALT);
    let after_right = fake.borrow().commands.clone();
    assert!(after_right.iter().any(|command| match command {
        AudioCommand::Seek(time) => {
            time.0 == seek_time(SamplePos::new(15 * u64::from(RATE)), 0, ClockOffset(0)).0
        }
        _ => false,
    }));
    assert!(
        runtime
            .state
            .row_edit
            .as_ref()
            .is_some_and(|edit| edit.edit.is_composing())
    );
    assert_eq!(focused_key(&runtime).as_deref(), Some("row-body-edit"));
    fake.borrow_mut().commands.clear();
    press(&mut runtime, Key::Left, Mods::ALT);
    let after_left = fake.borrow().commands.clone();
    assert!(after_left.iter().any(|command| match command {
        AudioCommand::Seek(time) => {
            time.0 == seek_time(SamplePos::new(10 * u64::from(RATE)), 0, ClockOffset(0)).0
        }
        _ => false,
    }));
    assert!(
        runtime
            .state
            .row_edit
            .as_ref()
            .is_some_and(|edit| edit.edit.is_composing())
    );
    assert_eq!(focused_key(&runtime).as_deref(), Some("row-body-edit"));
}

#[test]
fn speaker_rename_updates_all_rows_filter_and_txt() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let id = diarized_fixture(&root, temp.path(), "会議", 10);
    let (mut runtime, _fake) = open_runtime(&root, &id);
    assert_eq!(
        runtime
            .state
            .edited
            .format_speaker(&RowSpeaker::Overlap(vec![1, 2])),
        "重複: 話者1, 話者2"
    );

    click(&mut runtime, "filter-trigger");
    assert!(element(&runtime, "filter-list").is_some());
    click(&mut runtime, "filter-edit-speakers");
    assert!(element(&runtime, "speaker-dialog").is_some());
    assert_eq!(focused_key(&runtime).as_deref(), Some("speaker-input-1"));
    runtime.update(|state, _| {
        state
            .speaker_edit_mut(SpeakerId::new(1).unwrap())
            .unwrap()
            .replace_text("");
    });
    press_plain(&mut runtime, Key::Enter);
    assert!(element(&runtime, "speaker-error-1").is_some());
    assert_eq!(
        runtime
            .state
            .edited
            .speaker_name(SpeakerId::new(1).unwrap()),
        "話者1"
    );

    runtime.update(|state, _| {
        state
            .speaker_edit_mut(SpeakerId::new(1).unwrap())
            .unwrap()
            .replace_text("田中");
    });
    press_plain(&mut runtime, Key::Enter);
    assert!(element(&runtime, "speaker-error-1").is_none());
    assert_eq!(
        runtime
            .state
            .edited
            .speaker_name(SpeakerId::new(1).unwrap()),
        "田中"
    );
    assert_eq!(
        element(&runtime, "row-speaker-row-0-0").and_then(|element| element.text),
        Some("田中".to_owned())
    );
    assert_eq!(
        element(&runtime, "row-speaker-row-2-0").and_then(|element| element.text),
        Some("重複: 田中, 話者2".to_owned())
    );
    click(&mut runtime, "speaker-dialog-close");
    assert!(element(&runtime, "speaker-dialog").is_none());

    click(&mut runtime, "filter-trigger");
    assert_eq!(
        element(&runtime, "filter-option-speaker-1").and_then(|element| element.label),
        Some("田中".to_owned())
    );
    runtime_press_escape(&mut runtime);

    click(&mut runtime, "export-txt");
    let session = umayado_sessions::Library::open(&root)
        .unwrap()
        .load(&id)
        .unwrap();
    let txt = fs::read_to_string(session.output).unwrap();
    assert!(txt.contains("[田中] 最初の発言"));
    assert!(txt.contains("[重複: 田中, 話者2] 重なった発言"));
    assert!(!txt.contains("話者1"));
}

fn runtime_press_escape(runtime: &mut Runtime<UiState>) {
    press_plain(runtime, Key::Escape);
}

#[test]
fn per_row_speaker_change_new_speaker_and_row_delete_update_view_and_txt() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let id = diarized_fixture(&root, temp.path(), "会議", 10);
    let (mut runtime, _fake) = open_runtime(&root, &id);

    click(&mut runtime, "row-speaker-row-0-0");
    assert!(element(&runtime, "row-speaker-menu").is_some());
    assert_eq!(
        element(&runtime, "row-speaker-option-1").and_then(|element| element.label),
        Some("話者1".to_owned())
    );
    click(&mut runtime, "row-speaker-option-2");
    assert!(element(&runtime, "row-speaker-menu").is_none());
    assert_eq!(
        element(&runtime, "row-speaker-row-0-0").and_then(|element| element.text),
        Some("話者2".to_owned())
    );

    click(&mut runtime, "row-speaker-row-1-0");
    click(&mut runtime, "row-speaker-option-unknown");
    assert_eq!(
        element(&runtime, "row-speaker-row-1-0").and_then(|element| element.text),
        Some("不明".to_owned())
    );

    click(&mut runtime, "row-speaker-row-0-0");
    click(&mut runtime, "row-speaker-option-new");
    assert!(element(&runtime, "new-speaker-dialog").is_some());
    assert_eq!(focused_key(&runtime).as_deref(), Some("new-speaker-input"));
    runtime.update(|state, _| state.new_speaker_edit.replace_text("佐藤"));
    click(&mut runtime, "new-speaker-confirm");
    assert!(element(&runtime, "new-speaker-dialog").is_none());
    assert_eq!(
        element(&runtime, "row-speaker-row-0-0").and_then(|element| element.text),
        Some("佐藤".to_owned())
    );
    assert!(
        runtime
            .state
            .edited
            .known_speakers()
            .iter()
            .any(|info| info.name == "佐藤" && info.id.value() == 3)
    );

    secondary_click(&mut runtime, "row-2-0");
    assert!(element(&runtime, "transcript-row-menu").is_some());
    click(&mut runtime, "transcript-menu-delete");
    assert!(element(&runtime, "row-2-0").is_none());
    assert_eq!(runtime.state.edited.rows().len(), 2);

    click(&mut runtime, "export-txt");
    let session = umayado_sessions::Library::open(&root)
        .unwrap()
        .load(&id)
        .unwrap();
    let txt = fs::read_to_string(session.output).unwrap();
    assert!(txt.contains("[佐藤] 最初の発言"));
    assert!(txt.contains("[不明] 次の発言"));
    assert!(!txt.contains("重なった発言"));
}

#[test]
fn row_delete_key_deletes_selected_row_and_plain_mode_offers_no_speaker() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let id = plain_fixture(&root, temp.path(), "会議", 10);
    let (mut runtime, _fake) = open_runtime(&root, &id);
    runtime.update(|state, _| state.selected = Some(row_key(0)));
    press_plain(&mut runtime, Key::Delete);
    assert!(runtime.state.edited.row(row_key(0)).is_none());
    assert_eq!(runtime.state.edited.rows().len(), 2);

    secondary_click(&mut runtime, "row-1-0");
    click(&mut runtime, "transcript-menu-speaker");
    assert!(element(&runtime, "row-speaker-menu").is_some());
    assert!(element(&runtime, "row-speaker-option-plain").is_some());
    assert!(element(&runtime, "row-speaker-option-unknown").is_some());
}

#[test]
fn undo_redo_cover_all_ops_and_survive_crash_without_window_close() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let id = diarized_fixture(&root, temp.path(), "会議", 10);
    let (mut runtime, _fake) = open_runtime(&root, &id);

    runtime.update(|state, _| state.selected = Some(row_key(0)));
    press_plain(&mut runtime, Key::Function(2));
    edit_row_text(&mut runtime, "本文を直した");
    press_plain(&mut runtime, Key::Enter);
    assert_eq!(row_texts(&runtime)[0], "本文を直した");

    runtime.update(|state, tx| {
        state.set_row_speaker_choice(row_key(1), SpeakerChoice::Unknown, tx);
    });
    settle(&mut runtime, 2);
    assert_eq!(
        runtime
            .state
            .edited
            .row(row_key(1))
            .map(|row| row.speaker.clone()),
        Some(RowSpeaker::Unknown)
    );

    runtime.update(|state, _| {
        state.apply_edit_op(EditOp::RenameSpeaker {
            speaker: SpeakerId::new(1).unwrap(),
            name: Some("話し手".to_owned()),
        });
    });
    runtime.update(|state, _| {
        state.apply_edit_op(EditOp::CreateSpeakerForRow {
            row: row_key(2),
            speaker: SpeakerId::new(3).unwrap(),
            name: "新人".to_owned(),
        });
    });
    runtime.update(|state, _| {
        state.apply_edit_op(EditOp::InsertRow {
            id: InsertedRowId::new(1),
            after: InsertAnchor::AfterRow(row_key(0)),
            span: span(1000, 2000),
            speaker: SpeakerChoice::Single(SpeakerId::new(1).unwrap()),
            text: "挿入した行".to_owned(),
        });
    });
    runtime.update(|state, _| {
        state.apply_edit_op(EditOp::DeleteRow { row: row_key(0) });
    });
    settle(&mut runtime, 2);
    assert_eq!(runtime.state.edited.rows().len(), 3);
    assert!(runtime.state.edited.row(row_key(0)).is_none());
    assert_eq!(
        runtime
            .state
            .edited
            .row(RowId::Inserted(InsertedRowId::new(1)))
            .map(|row| row.text.clone()),
        Some("挿入した行".to_owned())
    );
    let stored = umayado_sessions::Library::open(&root)
        .unwrap()
        .load_edits(&id)
        .unwrap();
    assert_eq!(stored.history.active_ops().len(), 6);

    press(&mut runtime, Key::Command('z'), Mods::CMD | Mods::CTRL);
    assert!(runtime.state.edited.row(row_key(0)).is_some());
    assert_eq!(
        umayado_sessions::Library::open(&root)
            .unwrap()
            .load_edits(&id)
            .unwrap()
            .history
            .cursor(),
        5
    );
    click(&mut runtime, "edit-undo");
    assert!(
        runtime
            .state
            .edited
            .row(RowId::Inserted(InsertedRowId::new(1)))
            .is_none()
    );
    click(&mut runtime, "edit-redo");
    assert!(
        runtime
            .state
            .edited
            .row(RowId::Inserted(InsertedRowId::new(1)))
            .is_some()
    );
    press(&mut runtime, Key::Command('y'), Mods::CMD | Mods::CTRL);
    assert!(runtime.state.edited.row(row_key(0)).is_none());
    click(&mut runtime, "edit-undo");
    assert!(runtime.state.edited.row(row_key(0)).is_some());
    press(
        &mut runtime,
        Key::Command('z'),
        Mods::CMD | Mods::CTRL | Mods::SHIFT,
    );
    assert!(runtime.state.edited.row(row_key(0)).is_none());
    assert_eq!(
        umayado_sessions::Library::open(&root)
            .unwrap()
            .load_edits(&id)
            .unwrap()
            .history
            .cursor(),
        6
    );

    let cursor_before_crash = runtime.state.edits.cursor();
    let ops_before_crash = runtime.state.edits.ops().to_vec();
    drop(runtime);
    let (reopened, _fake) = open_runtime(&root, &id);
    assert_eq!(reopened.state.edits.cursor(), cursor_before_crash);
    assert_eq!(reopened.state.edits.ops(), ops_before_crash.as_slice());
    assert!(reopened.state.edited.row(row_key(0)).is_none());
    assert_eq!(
        row_texts(&reopened),
        ["挿入した行", "次の発言", "重なった発言"]
    );
    assert_eq!(
        reopened
            .state
            .edited
            .row(row_key(1))
            .map(|row| row.speaker.clone()),
        Some(RowSpeaker::Unknown)
    );
    assert_eq!(
        reopened.state.edited.format_speaker(&RowSpeaker::Single(3)),
        "新人"
    );
}

#[test]
fn damaged_edits_notice_recovers_readable_ops_and_quarantines_on_next_save() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let id = diarized_fixture(&root, temp.path(), "会議", 10);
    let library = umayado_sessions::Library::open(&root).unwrap();
    let mut history = EditHistory::new();
    history.push(EditOp::SetRowText {
        row: row_key(0),
        text: "読める修正".to_owned(),
    });
    let damaged = format!("{}op|set_text|r:9:9|壊れた行|crc=0000\n", history.encode());
    fs::write(library.edits_path(&id), damaged.as_bytes()).unwrap();

    let (mut runtime, _fake) = open_runtime(&root, &id);
    assert!(element(&runtime, "strip-notice").is_some());
    assert_eq!(row_texts(&runtime)[0], "読める修正");
    assert!(runtime.state.edits_damaged_notice.is_some());
    assert!(runtime.state.edits_quarantine_pending);

    click(&mut runtime, "edit-undo");
    click(&mut runtime, "edit-redo");
    runtime.update(|state, _| {
        state.apply_edit_op(EditOp::DeleteRow { row: row_key(2) });
    });
    settle(&mut runtime, 2);
    assert!(!runtime.state.edits_quarantine_pending);
    let damaged_path = library.edits_path(&id).with_file_name("edits.damaged-1");
    assert!(damaged_path.exists(), "damaged edits were not quarantined");
    assert_eq!(fs::read(&damaged_path).unwrap(), damaged.as_bytes());
    let loaded = library.load_edits(&id).unwrap();
    assert_eq!(loaded.status, EditsStatus::Clean);
    assert_eq!(loaded.history.active_ops().len(), 2);
    assert!(element(&runtime, "strip-notice").is_some());
    click(&mut runtime, "notice-dismiss");
    assert!(element(&runtime, "strip-notice").is_none());
}

#[test]
fn txt_export_clears_stale_and_conflicts_never_overwrite_silently() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let id = diarized_fixture(&root, temp.path(), "会議", 10);
    let (mut runtime, _fake) = open_runtime(&root, &id);
    let output = PathBuf::from(
        runtime
            .state
            .saved_session(&id)
            .expect("session")
            .output
            .clone(),
    );

    runtime.update(|state, _| {
        state.apply_edit_op(EditOp::SetRowText {
            row: row_key(0),
            text: "編集後の本文".to_owned(),
        });
    });
    settle(&mut runtime, 2);
    assert!(element(&runtime, "txt-stale").is_some());
    assert!(
        runtime
            .state
            .saved_session(&id)
            .is_some_and(|session| session.txt_stale)
    );

    click(&mut runtime, "export-txt");
    let expected = runtime.state.edited.render_txt();
    assert_eq!(fs::read_to_string(&output).unwrap(), expected);
    assert!(!runtime.state.saved_session(&id).unwrap().txt_stale);
    assert!(
        runtime
            .state
            .saved_session(&id)
            .unwrap()
            .txt_sha256
            .is_some()
    );
    assert!(element(&runtime, "txt-stale").is_none());

    fs::write(&output, "外で直した内容\n").unwrap();
    runtime.update(|state, _| {
        state.apply_edit_op(EditOp::SetRowText {
            row: row_key(0),
            text: "二度目の編集".to_owned(),
        });
    });
    settle(&mut runtime, 2);
    click(&mut runtime, "export-txt");
    assert!(element(&runtime, "export-conflict-dialog").is_some());
    assert!(element(&runtime, "export-conflict-cancel").is_some());
    assert_eq!(fs::read_to_string(&output).unwrap(), "外で直した内容\n");
    click(&mut runtime, "export-conflict-cancel");
    assert!(element(&runtime, "export-conflict-dialog").is_none());
    assert_eq!(fs::read_to_string(&output).unwrap(), "外で直した内容\n");

    click(&mut runtime, "export-txt");
    assert!(element(&runtime, "export-conflict-dialog").is_some());
    let expected_after = runtime.state.edited.render_txt();
    click(&mut runtime, "export-conflict-save-as");
    let (kind, options) = runtime.file_dialog().expect("save dialog");
    assert_eq!(kind, rune::FileDialogKind::Save);
    assert_eq!(options.directory.as_deref(), output.parent());
    let suggested = options.file_name.clone().expect("suggested name");
    assert!(suggested.ends_with(".txt"));
    assert_ne!(suggested, "会議.txt");
    let alternate = temp.path().join(&suggested);
    runtime
        .resolve_save_file_dialog(Some(SaveFileChoice {
            path: alternate.clone(),
            filter_index: None,
        }))
        .unwrap();
    settle(&mut runtime, 4);
    assert!(element(&runtime, "export-conflict-dialog").is_none());
    assert_eq!(fs::read_to_string(&alternate).unwrap(), expected_after);
    assert_eq!(
        runtime
            .state
            .saved_session(&id)
            .map(|session| session.output.clone()),
        Some(alternate.to_string_lossy().into_owned())
    );
    assert!(!runtime.state.saved_session(&id).unwrap().txt_stale);

    fs::write(&alternate, "別名も外で変更\n").unwrap();
    runtime.update(|state, _| {
        state.apply_edit_op(EditOp::SetRowText {
            row: row_key(1),
            text: "三度目の編集".to_owned(),
        });
    });
    settle(&mut runtime, 2);
    click(&mut runtime, "export-txt");
    assert!(element(&runtime, "export-conflict-dialog").is_some());
    click(&mut runtime, "export-conflict-overwrite");
    assert!(element(&runtime, "export-conflict-dialog").is_none());
    let final_txt = fs::read_to_string(&alternate).unwrap();
    assert!(final_txt.contains("三度目の編集"));
    assert!(!runtime.state.saved_session(&id).unwrap().txt_stale);
}

#[test]
fn mid_transcription_manual_export_then_finish_writes_final_edited_txt() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let (mut runtime, job, _fake, id) = running_state(&root, temp.path());
    send_event(&mut runtime, job, region_event(0, 16_000, "途中の行"));
    send_event(&mut runtime, job, region_event(16_000, 32_000, "続きの行"));
    send_event(
        &mut runtime,
        job,
        turns_event(&[(0, 16_000, 1), (16_000, 32_000, 1)], 32_000),
    );
    runtime.update(|state, _| {
        state.apply_edit_op(EditOp::SetRowText {
            row: row_key(0),
            text: "途中で直した行".to_owned(),
        });
    });
    settle(&mut runtime, 2);
    click(&mut runtime, "export-txt");
    let output = PathBuf::from(
        runtime
            .state
            .saved_session(&id)
            .expect("session")
            .output
            .clone(),
    );
    let partial = fs::read_to_string(&output).unwrap();
    assert!(partial.contains("途中で直した行"));
    assert!(!runtime.state.saved_session(&id).unwrap().txt_stale);

    runtime.update(move |state, _| {
        state.worker_event(
            job,
            WorkerEvent::Finished(umayado_ui_model::protocol::Summary {
                lines: 2,
                length: SamplePos::new(32_000),
                skipped: None,
            }),
        );
    });
    settle(&mut runtime, 2);
    runtime.update(move |state, _| state.worker_exited(job, Some(0)));
    settle(&mut runtime, 4);
    let session = umayado_sessions::Library::open(&root)
        .unwrap()
        .load(&id)
        .unwrap();
    assert!(matches!(session.status, SessionStatus::Done { .. }));
    assert!(!session.txt_stale);
    assert_eq!(runtime.state.transient_error, None);
    let txt = fs::read_to_string(&output).unwrap();
    assert!(txt.contains("途中で直した行"));
    assert!(txt.contains("続きの行"));
}

#[test]
fn background_completion_with_damaged_edits_keeps_txt_stale_without_writing_raw_txt() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let (mut runtime, job, _fake, bg_id) = running_state(&root, temp.path());
    send_event(&mut runtime, job, region_event(0, 16_000, "背景の行"));
    send_event(&mut runtime, job, turns_event(&[(0, 16_000, 1)], 16_000));

    let other_recording = temp.path().join("other.wav");
    fs::write(&other_recording, b"audio").unwrap();
    let other_output = temp.path().join("other.txt");
    let mut other_id = None;
    runtime.update(|state, _| {
        let (selection, model_ids) = state.ready_selection().expect("models");
        let other = Session::new(
            other_recording.to_string_lossy().into_owned(),
            other_output.to_string_lossy().into_owned(),
            selection,
            model_ids,
            state.sessions.default_label(),
            now_ms(),
        );
        let id = state.sessions.create(other).expect("other session");
        state.open_session(&id);
        other_id = Some(id);
    });
    let other_id = other_id.expect("other session id");
    settle(&mut runtime, 4);
    assert_eq!(runtime.state.open_session_id(), Some(&other_id));

    let bg_output = PathBuf::from(
        runtime
            .state
            .saved_session(&bg_id)
            .expect("bg session")
            .output
            .clone(),
    );
    let bg_edits = root.join("records").join(bg_id.as_str()).join("edits");
    fs::write(&bg_edits, b"not a valid edits file\n").unwrap();

    runtime.update(move |state, _| {
        state.worker_event(
            job,
            WorkerEvent::Finished(umayado_ui_model::protocol::Summary {
                lines: 1,
                length: SamplePos::new(16_000),
                skipped: None,
            }),
        );
    });
    settle(&mut runtime, 2);
    runtime.update(move |state, _| state.worker_exited(job, Some(0)));
    settle(&mut runtime, 4);

    assert!(
        !bg_output.exists(),
        "raw TXT must not be written when edits are damaged"
    );
    let saved = umayado_sessions::Library::open(&root)
        .unwrap()
        .load(&bg_id)
        .unwrap();
    assert!(matches!(saved.status, SessionStatus::Done { .. }));
    assert!(saved.txt_stale);

    runtime.update(|state, _| state.open_session(&bg_id));
    settle(&mut runtime, 4);
    assert!(
        runtime
            .state
            .notice()
            .is_some_and(|(notice, _)| notice == Notice::EditsDamaged)
    );
}

#[test]
fn insert_row_from_header_uses_reaction_lag_during_playback() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let id = custom_fixture(
        &root,
        temp.path(),
        "反応",
        true,
        &[(0, 96_000, "通して話した")],
        96_000,
    );
    let (mut runtime, fake) = open_runtime(&root, &id);
    click(&mut runtime, "play-button");
    fake.borrow_mut().clock = seek_time(SamplePos::new(80_000), 0, ClockOffset(0));
    fake.borrow_mut().seeking = false;
    settle(&mut runtime, 3);
    assert_eq!(
        runtime.state.current_playback_pos(),
        Some(SamplePos::new(80_000))
    );

    click(&mut runtime, "insert-row");
    assert!(element(&runtime, "insert-row-dialog").is_some());
    assert_eq!(focused_key(&runtime).as_deref(), Some("insert-body-input"));
    let draft = runtime.state.insert_draft.as_ref().unwrap();
    assert_eq!(draft.after, InsertAnchor::AfterRow(row_key(0)));
    assert_eq!(draft.estimated_span.start(), SamplePos::new(48_000));
    assert_eq!(draft.time_edit.text, "00:03");
    assert_eq!(
        draft.speaker,
        InsertSpeakerChoice::Existing(SpeakerChoice::Single(SpeakerId::new(1).unwrap()))
    );
    runtime.update(|state, _| {
        if let Some(draft) = state.insert_draft.as_mut() {
            draft.body_edit.replace_text("遅れて気づいた発言");
        }
    });
    click(&mut runtime, "insert-row-confirm");
    assert!(element(&runtime, "insert-row-dialog").is_none());
    let rows = runtime.state.edited.rows();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].id, row_key(0));
    assert!(matches!(rows[1].id, RowId::Inserted(_)));
    assert_eq!(rows[1].text, "遅れて気づいた発言");
    assert_eq!(rows[1].span.start(), SamplePos::new(48_000));
    assert_eq!(runtime.state.selected, Some(rows[1].id));
}

#[test]
fn insert_row_from_row_menu_inserts_above_and_below() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let id = diarized_fixture(&root, temp.path(), "文脈", 10);
    let (mut runtime, _fake) = open_runtime(&root, &id);

    secondary_click(&mut runtime, "row-1-0");
    click(&mut runtime, "transcript-menu-insert-above");
    assert!(element(&runtime, "insert-row-dialog").is_some());
    assert_eq!(
        runtime.state.insert_draft.as_ref().unwrap().after,
        InsertAnchor::AfterRow(row_key(0))
    );
    runtime.update(|state, _| {
        if let Some(draft) = state.insert_draft.as_mut() {
            draft.body_edit.replace_text("上に挿入");
        }
    });
    click(&mut runtime, "insert-row-confirm");
    let ids: Vec<RowId> = runtime
        .state
        .edited
        .rows()
        .iter()
        .map(|row| row.id)
        .collect();
    assert_eq!(ids[0], row_key(0));
    assert!(matches!(ids[1], RowId::Inserted(_)));
    assert_eq!(ids[2], row_key(1));
    assert_eq!(ids[3], row_key(2));

    secondary_click(&mut runtime, "row-1-0");
    click(&mut runtime, "transcript-menu-insert-below");
    assert_eq!(
        runtime.state.insert_draft.as_ref().unwrap().after,
        InsertAnchor::AfterRow(row_key(1))
    );
    runtime.update(|state, _| {
        if let Some(draft) = state.insert_draft.as_mut() {
            draft.body_edit.replace_text("下に挿入");
        }
    });
    click(&mut runtime, "insert-row-confirm");
    let rows = runtime.state.edited.rows();
    assert_eq!(rows.len(), 5);
    assert_eq!(rows[0].id, row_key(0));
    assert!(matches!(rows[1].id, RowId::Inserted(_)));
    assert_eq!(rows[2].id, row_key(1));
    assert!(matches!(rows[3].id, RowId::Inserted(_)));
    assert_eq!(rows[4].id, row_key(2));
    assert_eq!(rows[3].text, "下に挿入");
}

#[test]
fn insert_row_speaker_choices_new_speaker_and_plain_mode() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let id = diarized_fixture(&root, temp.path(), "話者", 10);
    let (mut runtime, _fake) = open_runtime(&root, &id);

    click(&mut runtime, "insert-row");
    assert_eq!(
        runtime.state.insert_draft.as_ref().unwrap().speaker,
        InsertSpeakerChoice::Existing(SpeakerChoice::Single(SpeakerId::new(1).unwrap()))
    );
    click(&mut runtime, "insert-speaker-option-2");
    assert_eq!(
        runtime.state.insert_draft.as_ref().unwrap().speaker,
        InsertSpeakerChoice::Existing(SpeakerChoice::Single(SpeakerId::new(2).unwrap()))
    );
    runtime.update(|state, _| {
        if let Some(draft) = state.insert_draft.as_mut() {
            draft.body_edit.replace_text("話者2を選んだ");
        }
    });
    click(&mut runtime, "insert-row-confirm");
    assert_eq!(
        runtime
            .state
            .edited
            .rows()
            .iter()
            .find(|row| row.text == "話者2を選んだ")
            .map(|row| row.speaker.clone()),
        Some(RowSpeaker::Single(2))
    );

    click(&mut runtime, "insert-row");
    click(&mut runtime, "insert-speaker-new-toggle");
    assert!(element(&runtime, "insert-speaker-new-input").is_some());
    assert_eq!(
        focused_key(&runtime).as_deref(),
        Some("insert-speaker-new-input")
    );
    click(&mut runtime, "insert-speaker-new-add");
    assert!(element(&runtime, "insert-row-error").is_some());
    runtime.update(|state, _| {
        if let Some(draft) = state.insert_draft.as_mut() {
            draft.new_speaker_edit.replace_text("佐藤");
        }
    });
    click(&mut runtime, "insert-speaker-new-add");
    assert!(element(&runtime, "insert-speaker-new-input").is_none());
    assert_eq!(focused_key(&runtime).as_deref(), Some("insert-body-input"));
    assert_eq!(
        runtime.state.insert_draft.as_ref().unwrap().speaker,
        InsertSpeakerChoice::New("佐藤".to_owned())
    );
    assert!(element(&runtime, "insert-speaker-option-pending").is_some());
    assert!(
        !runtime
            .state
            .edited
            .known_speakers()
            .iter()
            .any(|info| info.name == "佐藤")
    );
    runtime.update(|state, _| {
        if let Some(draft) = state.insert_draft.as_mut() {
            draft.body_edit.replace_text("新しい話者の行");
        }
    });
    click(&mut runtime, "insert-row-confirm");
    let inserted = runtime
        .state
        .edited
        .rows()
        .iter()
        .find(|row| row.text == "新しい話者の行")
        .unwrap();
    assert_eq!(inserted.speaker, RowSpeaker::Single(3));
    assert!(
        runtime
            .state
            .edited
            .known_speakers()
            .iter()
            .any(|info| info.id.value() == 3 && info.name == "佐藤")
    );
    let inserted_key = format!("row-speaker-{}", row_widget_key(inserted.id));
    assert_eq!(
        element(&runtime, &inserted_key).and_then(|element| element.text),
        Some("佐藤".to_owned())
    );

    let plain_id = plain_fixture(&root, temp.path(), "無話者", 10);
    let (mut plain, _fake) = open_runtime(&root, &plain_id);
    click(&mut plain, "insert-row");
    assert_eq!(
        plain.state.insert_draft.as_ref().unwrap().speaker,
        InsertSpeakerChoice::Existing(SpeakerChoice::Plain)
    );
    assert!(element(&plain, "insert-speaker-option-plain").is_some());
    plain.update(|state, _| {
        if let Some(draft) = state.insert_draft.as_mut() {
            draft.body_edit.replace_text("話者なしの行");
        }
    });
    click(&mut plain, "insert-row-confirm");
    let row = plain
        .state
        .edited
        .rows()
        .iter()
        .find(|row| row.text == "話者なしの行")
        .unwrap();
    assert_eq!(row.speaker, RowSpeaker::Plain);
    let txt = plain.state.edited.render_txt();
    assert!(txt.contains("話者なしの行\n"));
    assert!(!txt.contains("[不明] 話者なしの行"));
}

#[test]
fn insert_row_dialog_guards_ime_and_alt_playback_while_composing() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let id = diarized_fixture(&root, temp.path(), "入力", 10);
    let (mut runtime, fake) = open_runtime(&root, &id);
    click(&mut runtime, "insert-row");
    runtime.update(|state, _| {
        if let Some(draft) = state.insert_draft.as_mut() {
            draft.body_edit.replace_text("入力中の本文");
            draft.time_edit.replace_text("00:01");
        }
    });
    runtime.ime(Ime::Preedit(
        "へんかん".to_owned(),
        Some((0, 12)),
        Vec::new(),
    ));
    settle(&mut runtime, 2);
    assert!(
        runtime
            .state
            .insert_draft
            .as_ref()
            .is_some_and(|draft| draft.body_edit.is_composing())
    );
    press_plain(&mut runtime, Key::Enter);
    press_plain(&mut runtime, Key::Escape);
    assert!(element(&runtime, "insert-row-dialog").is_some());
    assert_eq!(runtime.state.edited.rows().len(), 3);

    press(&mut runtime, Key::Text("p".to_owned()), Mods::ALT);
    assert!(runtime.state.listening.is_playing());
    assert!(element(&runtime, "insert-row-dialog").is_some());
    press(&mut runtime, Key::Text("p".to_owned()), Mods::ALT);
    assert!(!runtime.state.listening.is_playing());

    fake.borrow_mut().commands.clear();
    press(&mut runtime, Key::Up, Mods::ALT);
    assert!(runtime.state.listening.is_playing());
    assert_eq!(
        runtime.state.current_playback_pos(),
        Some(SamplePos::new(16_000))
    );
    assert!(
        runtime
            .state
            .insert_draft
            .as_ref()
            .is_some_and(|draft| draft.body_edit.is_composing())
    );
    assert!(element(&runtime, "insert-row-dialog").is_some());

    fake.borrow_mut().clock = seek_time(SamplePos::new(16_000), 0, ClockOffset(0));
    fake.borrow_mut().seeking = false;
    settle(&mut runtime, 2);
    fake.borrow_mut().commands.clear();
    press(&mut runtime, Key::Right, Mods::ALT);
    assert!(
        fake.borrow()
            .commands
            .iter()
            .any(|command| matches!(command, AudioCommand::Seek(_)))
    );
    fake.borrow_mut().commands.clear();
    press(&mut runtime, Key::Left, Mods::ALT);
    assert!(
        fake.borrow()
            .commands
            .iter()
            .any(|command| matches!(command, AudioCommand::Seek(_)))
    );
    assert!(element(&runtime, "insert-row-dialog").is_some());
    assert!(
        runtime
            .state
            .insert_draft
            .as_ref()
            .is_some_and(|draft| draft.body_edit.is_composing())
    );

    runtime.ime(Ime::Preedit(String::new(), None, Vec::new()));
    settle(&mut runtime, 2);
    assert!(
        !runtime
            .state
            .insert_draft
            .as_ref()
            .is_some_and(|draft| draft.body_edit.is_composing())
    );
    press_plain(&mut runtime, Key::Enter);
    assert!(element(&runtime, "insert-row-dialog").is_none());
    assert!(
        runtime
            .state
            .edited
            .rows()
            .iter()
            .any(|row| row.text == "入力中の本文")
    );
}

#[test]
fn adjust_time_dialog_guards_ime_and_alt_playback_while_composing() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let id = diarized_fixture(&root, temp.path(), "調整", 10);
    let (mut runtime, fake) = open_runtime(&root, &id);
    click(&mut runtime, "row-time-row-2-0");
    assert!(element(&runtime, "adjust-time-dialog").is_some());
    assert_eq!(focused_key(&runtime).as_deref(), Some("adjust-time-input"));
    runtime.update(|state, _| {
        if let Some(draft) = state.adjust_time_draft.as_mut() {
            draft.time_edit.replace_text("00:01");
        }
    });
    runtime.ime(Ime::Preedit(
        "へんかん".to_owned(),
        Some((0, 12)),
        Vec::new(),
    ));
    settle(&mut runtime, 2);
    assert!(
        runtime
            .state
            .adjust_time_draft
            .as_ref()
            .is_some_and(|draft| draft.time_edit.is_composing())
    );
    press_plain(&mut runtime, Key::Enter);
    press_plain(&mut runtime, Key::Escape);
    assert!(element(&runtime, "adjust-time-dialog").is_some());
    assert_eq!(
        runtime
            .state
            .edited
            .row(row_key(2))
            .map(|row| row.span.start()),
        Some(SamplePos::new(35_200))
    );

    press(&mut runtime, Key::Text("p".to_owned()), Mods::ALT);
    assert!(runtime.state.listening.is_playing());
    press(&mut runtime, Key::Text("p".to_owned()), Mods::ALT);
    assert!(!runtime.state.listening.is_playing());

    fake.borrow_mut().commands.clear();
    press(&mut runtime, Key::Up, Mods::ALT);
    assert!(runtime.state.listening.is_playing());
    assert_eq!(
        runtime.state.current_playback_pos(),
        Some(SamplePos::new(16_000))
    );
    assert!(element(&runtime, "adjust-time-dialog").is_some());
    assert!(
        runtime
            .state
            .adjust_time_draft
            .as_ref()
            .is_some_and(|draft| draft.time_edit.is_composing())
    );

    fake.borrow_mut().clock = seek_time(SamplePos::new(16_000), 0, ClockOffset(0));
    fake.borrow_mut().seeking = false;
    settle(&mut runtime, 2);
    fake.borrow_mut().commands.clear();
    press(&mut runtime, Key::Right, Mods::ALT);
    assert!(
        fake.borrow()
            .commands
            .iter()
            .any(|command| matches!(command, AudioCommand::Seek(_)))
    );
    fake.borrow_mut().commands.clear();
    press(&mut runtime, Key::Left, Mods::ALT);
    assert!(
        fake.borrow()
            .commands
            .iter()
            .any(|command| matches!(command, AudioCommand::Seek(_)))
    );
    assert!(element(&runtime, "adjust-time-dialog").is_some());
    assert!(
        runtime
            .state
            .adjust_time_draft
            .as_ref()
            .is_some_and(|draft| draft.time_edit.is_composing())
    );

    runtime.ime(Ime::Preedit(String::new(), None, Vec::new()));
    settle(&mut runtime, 2);
    press_plain(&mut runtime, Key::Enter);
    assert!(element(&runtime, "adjust-time-dialog").is_none());
    assert_eq!(
        runtime
            .state
            .edited
            .row(row_key(2))
            .map(|row| row.span.start()),
        Some(SamplePos::new(16_000))
    );
}

#[test]
fn adjust_time_controls_keep_row_order_and_playback_uses_new_time() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let id = diarized_fixture(&root, temp.path(), "時刻", 10);
    let (mut runtime, fake) = open_runtime(&root, &id);

    click(&mut runtime, "row-time-row-0-0");
    assert!(element(&runtime, "adjust-time-dialog").is_some());
    assert_eq!(focused_key(&runtime).as_deref(), Some("adjust-time-input"));
    assert_eq!(
        runtime
            .state
            .adjust_time_draft
            .as_ref()
            .unwrap()
            .time_edit
            .text,
        "00:00"
    );
    click(&mut runtime, "adjust-time-p1");
    assert_eq!(
        runtime
            .state
            .adjust_time_draft
            .as_ref()
            .unwrap()
            .time_edit
            .text,
        "00:01"
    );
    click(&mut runtime, "adjust-time-p5");
    assert_eq!(
        runtime
            .state
            .adjust_time_draft
            .as_ref()
            .unwrap()
            .time_edit
            .text,
        "00:03"
    );
    click(&mut runtime, "adjust-time-m1");
    assert_eq!(
        runtime
            .state
            .adjust_time_draft
            .as_ref()
            .unwrap()
            .time_edit
            .text,
        "00:02"
    );
    click(&mut runtime, "adjust-time-m5");
    click(&mut runtime, "adjust-time-m1");
    assert_eq!(
        runtime
            .state
            .adjust_time_draft
            .as_ref()
            .unwrap()
            .time_edit
            .text,
        "00:00"
    );
    runtime.update(|state, _| {
        if let Some(draft) = state.adjust_time_draft.as_mut() {
            draft.time_edit.replace_text("０：０２");
        }
    });
    click(&mut runtime, "adjust-time-confirm");
    assert!(element(&runtime, "adjust-time-dialog").is_none());
    let row0 = runtime.state.edited.row(row_key(0)).unwrap();
    assert_eq!(row0.span.start(), SamplePos::new(32_000));
    assert_eq!(row0.span.end(), SamplePos::new(41_600));
    assert_eq!(
        row_texts(&runtime),
        ["最初の発言", "次の発言", "重なった発言"]
    );

    secondary_click(&mut runtime, "row-2-0");
    click(&mut runtime, "transcript-menu-adjust-time");
    assert!(element(&runtime, "adjust-time-dialog").is_some());
    runtime.update(|state, _| {
        if let Some(draft) = state.adjust_time_draft.as_mut() {
            draft.time_edit.replace_text("00:00");
        }
    });
    click(&mut runtime, "adjust-time-confirm");
    let row2 = runtime.state.edited.row(row_key(2)).unwrap();
    assert_eq!(row2.span.start(), SamplePos::ZERO);
    assert_eq!(row2.span.end(), SamplePos::new(9_600));
    let ids: Vec<RowId> = runtime
        .state
        .edited
        .rows()
        .iter()
        .map(|row| row.id)
        .collect();
    assert_eq!(ids, [row_key(0), row_key(1), row_key(2)]);
    assert_eq!(
        row_texts(&runtime),
        ["最初の発言", "次の発言", "重なった発言"]
    );
    assert_eq!(
        element(&runtime, "row-time-row-2-0").and_then(|element| element.text),
        Some("00:00:00".to_owned())
    );

    click(&mut runtime, "play-button");
    fake.borrow_mut().clock = seek_time(SamplePos::new(32_000), 0, ClockOffset(0));
    fake.borrow_mut().seeking = false;
    settle(&mut runtime, 3);
    fake.borrow_mut().commands.clear();
    click(&mut runtime, "row-2-0");
    assert_eq!(runtime.state.selected, Some(row_key(2)));
    assert!(
        fake.borrow()
            .commands
            .iter()
            .any(|command| matches!(command, AudioCommand::Seek(time) if time.0 == 0))
    );
    fake.borrow_mut().clock = seek_time(SamplePos::ZERO, 0, ClockOffset(0));
    fake.borrow_mut().seeking = false;
    settle(&mut runtime, 3);
    assert_eq!(runtime.state.heard.map(|heard| heard.row), Some(row_key(2)));

    secondary_click(&mut runtime, "row-1-0");
    click(&mut runtime, "transcript-menu-adjust-time");
    fake.borrow_mut().clock = seek_time(SamplePos::new(32_000), 0, ClockOffset(0));
    fake.borrow_mut().seeking = false;
    settle(&mut runtime, 3);
    click(&mut runtime, "adjust-time-use-playback");
    assert_eq!(
        runtime
            .state
            .adjust_time_draft
            .as_ref()
            .unwrap()
            .time_edit
            .text,
        "00:02"
    );
    click(&mut runtime, "adjust-time-confirm");
    let row1 = runtime.state.edited.row(row_key(1)).unwrap();
    assert_eq!(row1.span.start(), SamplePos::new(32_000));
    assert_eq!(
        runtime
            .state
            .edited
            .rows()
            .iter()
            .map(|row| row.id)
            .collect::<Vec<_>>(),
        [row_key(0), row_key(1), row_key(2)]
    );
}

#[test]
fn insert_and_adjust_undo_redo_reopen_and_export_in_insertion_order() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let id = diarized_fixture(&root, temp.path(), "履歴", 10);
    let (mut runtime, _fake) = open_runtime(&root, &id);

    secondary_click(&mut runtime, "row-0-0");
    click(&mut runtime, "transcript-menu-insert-below");
    runtime.update(|state, _| {
        if let Some(draft) = state.insert_draft.as_mut() {
            draft.body_edit.replace_text("追加した行");
        }
    });
    click(&mut runtime, "insert-row-confirm");
    assert_eq!(
        row_texts(&runtime),
        ["最初の発言", "追加した行", "次の発言", "重なった発言"]
    );
    let inserted = RowId::Inserted(InsertedRowId::new(1));
    assert_eq!(
        runtime
            .state
            .edited
            .row(inserted)
            .map(|row| row.span.start()),
        Some(SamplePos::new(12_800))
    );

    click(&mut runtime, "row-time-row-ins-1");
    assert!(element(&runtime, "adjust-time-dialog").is_some());
    runtime.update(|state, _| {
        if let Some(draft) = state.adjust_time_draft.as_mut() {
            draft.time_edit.replace_text("00:01");
        }
    });
    click(&mut runtime, "adjust-time-confirm");
    let adjusted = runtime.state.edited.row(inserted).unwrap();
    assert_eq!(adjusted.span.start(), SamplePos::new(16_000));
    assert_eq!(adjusted.span.end(), SamplePos::new(22_400));

    click(&mut runtime, "edit-undo");
    assert_eq!(
        runtime
            .state
            .edited
            .row(inserted)
            .map(|row| row.span.start()),
        Some(SamplePos::new(12_800))
    );
    click(&mut runtime, "edit-undo");
    assert!(runtime.state.edited.row(inserted).is_none());
    assert_eq!(
        row_texts(&runtime),
        ["最初の発言", "次の発言", "重なった発言"]
    );
    click(&mut runtime, "edit-redo");
    assert_eq!(
        row_texts(&runtime),
        ["最初の発言", "追加した行", "次の発言", "重なった発言"]
    );
    assert_eq!(
        runtime
            .state
            .edited
            .row(inserted)
            .map(|row| row.span.start()),
        Some(SamplePos::new(12_800))
    );
    click(&mut runtime, "edit-redo");
    assert_eq!(
        runtime
            .state
            .edited
            .row(inserted)
            .map(|row| row.span.start()),
        Some(SamplePos::new(16_000))
    );

    drop(runtime);
    let (mut reopened, _fake) = open_runtime(&root, &id);
    assert_eq!(
        row_texts(&reopened),
        ["最初の発言", "追加した行", "次の発言", "重なった発言"]
    );
    assert_eq!(
        reopened
            .state
            .edited
            .row(inserted)
            .map(|row| row.span.start()),
        Some(SamplePos::new(16_000))
    );
    click(&mut reopened, "export-txt");
    let session = umayado_sessions::Library::open(&root)
        .unwrap()
        .load(&id)
        .unwrap();
    let txt = fs::read_to_string(session.output).unwrap();
    let first = txt.find("最初の発言").unwrap();
    let inserted_at = txt.find("追加した行").unwrap();
    let next = txt.find("次の発言").unwrap();
    assert!(first < inserted_at && inserted_at < next);
}

#[test]
fn insert_row_works_in_running_and_empty_sessions() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let (mut runtime, job, _fake, _id) = running_state(&root, temp.path());
    send_event(&mut runtime, job, region_event(0, 16_000, "最初の行"));
    click(&mut runtime, "insert-row");
    assert!(element(&runtime, "insert-row-dialog").is_some());
    runtime.update(|state, _| {
        if let Some(draft) = state.insert_draft.as_mut() {
            draft.body_edit.replace_text("実行中の追記");
        }
    });
    click(&mut runtime, "insert-row-confirm");
    let inserted = runtime
        .state
        .edited
        .rows()
        .iter()
        .find(|row| row.text == "実行中の追記")
        .unwrap();
    assert!(matches!(inserted.id, RowId::Inserted(_)));
    assert_eq!(inserted.span.start(), SamplePos::new(16_000));
    assert_eq!(runtime.state.edits.active_ops().len(), 1);
    assert!(matches!(
        runtime.state.edits.active_ops()[0],
        EditOp::InsertRow { .. }
    ));
    runtime.update(move |state, _| state.worker_exited(job, Some(1)));
    settle(&mut runtime, 2);

    let empty_id = custom_fixture(&root, temp.path(), "空", false, &[], 48_000);
    let (mut empty, _fake) = open_runtime(&root, &empty_id);
    assert!(empty.state.edited.rows().is_empty());
    assert!(element(&empty, "insert-row").is_some());
    click(&mut empty, "insert-row");
    assert!(element(&empty, "insert-row-dialog").is_some());
    assert_eq!(
        empty.state.insert_draft.as_ref().unwrap().after,
        InsertAnchor::Start
    );
    empty.update(|state, _| {
        if let Some(draft) = state.insert_draft.as_mut() {
            draft.body_edit.replace_text("最初に足した行");
        }
    });
    click(&mut empty, "insert-row-confirm");
    let rows = empty.state.edited.rows();
    assert_eq!(rows.len(), 1);
    assert!(matches!(rows[0].id, RowId::Inserted(_)));
    assert_eq!(rows[0].text, "最初に足した行");
    assert_eq!(rows[0].span.start(), SamplePos::ZERO);
    assert_eq!(empty.state.selected, Some(rows[0].id));
}

#[test]
fn insert_and_adjust_time_validation_errors_keep_dialog_open() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let id = diarized_fixture(&root, temp.path(), "検証", 10);
    let (mut runtime, _fake) = open_runtime(&root, &id);

    click(&mut runtime, "insert-row");
    click(&mut runtime, "insert-row-confirm");
    assert_eq!(
        element(&runtime, "insert-row-error").and_then(|element| element.text),
        Some("本文を入力してください。".to_owned())
    );
    assert!(element(&runtime, "insert-row-dialog").is_some());
    assert_eq!(runtime.state.edited.rows().len(), 3);

    runtime.update(|state, _| {
        if let Some(draft) = state.insert_draft.as_mut() {
            draft.body_edit.replace_text("本文");
            draft.time_edit.replace_text("abc");
        }
    });
    click(&mut runtime, "insert-row-confirm");
    assert!(
        element(&runtime, "insert-row-error")
            .and_then(|element| element.text)
            .is_some_and(|text| text.contains("時刻は"))
    );
    assert!(element(&runtime, "insert-row-dialog").is_some());

    runtime.update(|state, _| {
        if let Some(draft) = state.insert_draft.as_mut() {
            draft.time_edit.replace_text("00:05");
        }
    });
    click(&mut runtime, "insert-row-confirm");
    assert_eq!(
        element(&runtime, "insert-row-error").and_then(|element| element.text),
        Some("音声の長さを超えています。".to_owned())
    );
    assert!(element(&runtime, "insert-row-dialog").is_some());

    runtime.update(|state, _| {
        if let Some(draft) = state.insert_draft.as_mut() {
            draft.time_edit.replace_text("00:01");
        }
    });
    click(&mut runtime, "insert-row-confirm");
    assert!(element(&runtime, "insert-row-dialog").is_none());
    assert_eq!(runtime.state.edited.rows().len(), 4);

    click(&mut runtime, "row-time-row-0-0");
    runtime.update(|state, _| {
        if let Some(draft) = state.adjust_time_draft.as_mut() {
            draft.time_edit.replace_text("1:60");
        }
    });
    click(&mut runtime, "adjust-time-confirm");
    assert!(
        element(&runtime, "adjust-time-error")
            .and_then(|element| element.text)
            .is_some_and(|text| text.contains("時刻は"))
    );
    assert!(element(&runtime, "adjust-time-dialog").is_some());
    runtime.update(|state, _| {
        if let Some(draft) = state.adjust_time_draft.as_mut() {
            draft.time_edit.replace_text("00:04");
        }
    });
    click(&mut runtime, "adjust-time-confirm");
    assert_eq!(
        element(&runtime, "adjust-time-error").and_then(|element| element.text),
        Some("音声の長さを超えています。".to_owned())
    );
    assert_eq!(
        runtime
            .state
            .edited
            .row(row_key(0))
            .map(|row| row.span.start()),
        Some(SamplePos::new(3_200))
    );
    runtime.update(|state, _| {
        if let Some(draft) = state.adjust_time_draft.as_mut() {
            draft.time_edit.replace_text("00:02");
        }
    });
    click(&mut runtime, "adjust-time-confirm");
    assert!(element(&runtime, "adjust-time-dialog").is_none());
    assert_eq!(
        runtime
            .state
            .edited
            .row(row_key(0))
            .map(|row| row.span.start()),
        Some(SamplePos::new(32_000))
    );
}

#[test]
fn insert_row_from_header_follows_playback_not_selected_row() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let regions: Vec<(u64, u64, &str)> = (0..8_u64)
        .map(|index| {
            let start = index * 160_000;
            let text = match index {
                0 => "行0",
                1 => "行1",
                2 => "行2",
                3 => "行3",
                4 => "行4",
                5 => "行5",
                6 => "行6",
                _ => "行7",
            };
            (start, start + 160_000, text)
        })
        .collect();
    let id = custom_fixture(&root, temp.path(), "再生位置", true, &regions, 1_280_000);
    let (mut runtime, fake) = open_runtime(&root, &id);
    click(&mut runtime, "row-0-0");
    let rows = runtime.state.edited.rows();
    assert_eq!(rows.len(), 8);
    let target_row = rows[5].id;
    let at = rows[5].span.start().after(80_000);
    if !runtime.state.listening.is_playing() {
        click(&mut runtime, "play-button");
    }
    fake.borrow_mut().clock = seek_time(at, 0, ClockOffset(0));
    fake.borrow_mut().seeking = false;
    settle(&mut runtime, 3);
    assert_eq!(runtime.state.current_playback_pos(), Some(at));
    assert_eq!(runtime.state.selected, Some(row_key(0)));

    click(&mut runtime, "insert-row");
    let draft = runtime.state.insert_draft.as_ref().unwrap();
    assert_eq!(draft.after, InsertAnchor::AfterRow(target_row));
    assert_ne!(draft.after, InsertAnchor::AfterRow(row_key(0)));
    let expected = SamplePos::new(at.index().saturating_sub(2 * u64::from(RATE)));
    assert_eq!(draft.estimated_span.start(), expected);
    runtime.update(|state, _| {
        if let Some(draft) = state.insert_draft.as_mut() {
            draft.body_edit.replace_text("再生中に気づいた");
        }
    });
    click(&mut runtime, "insert-row-confirm");
    let ids: Vec<RowId> = runtime
        .state
        .edited
        .rows()
        .iter()
        .map(|row| row.id)
        .collect();
    assert_eq!(ids[5], target_row);
    assert!(matches!(ids[6], RowId::Inserted(_)));
    assert_eq!(ids[7], row_key(6));
    assert_eq!(
        runtime.state.selected,
        runtime.state.edited.row(ids[6]).map(|row| row.id)
    );
}

#[test]
fn insert_below_provisional_row_stays_after_settled_split_lines() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let (mut runtime, job, _fake, _id) = running_state(&root, temp.path());
    let pieces = [
        (span(0, 50_000), "前半です。".to_owned()),
        (span(60_000, 110_000), "後半です。".to_owned()),
    ];
    send_event(
        &mut runtime,
        job,
        WorkerEvent::RegionHeard(umayado_ui_model::projection::HeardRegion {
            span: span(0, 120_000),
            heard: umayado_core::speakers::Recognition::from_pieces(
                "前半です。後半です。".to_owned(),
                &pieces,
            ),
        }),
    );
    assert_eq!(runtime.state.edited.rows().len(), 1);
    assert!(runtime.state.edited.rows()[0].provisional);

    secondary_click(&mut runtime, "row-0-0");
    click(&mut runtime, "transcript-menu-insert-below");
    assert_eq!(
        runtime.state.insert_draft.as_ref().unwrap().after,
        InsertAnchor::AfterRegion(0)
    );
    runtime.update(|state, _| {
        if let Some(draft) = state.insert_draft.as_mut() {
            draft.body_edit.replace_text("割り込まない行");
        }
    });
    click(&mut runtime, "insert-row-confirm");
    assert_eq!(runtime.state.edited.rows().len(), 2);

    send_event(
        &mut runtime,
        job,
        turns_event(&[(0, 55_000, 0), (55_000, 120_000, 1)], 120_000),
    );
    let ids: Vec<RowId> = runtime
        .state
        .edited
        .rows()
        .iter()
        .map(|row| row.id)
        .collect();
    assert_eq!(
        ids,
        [
            row_key(0),
            RowId::Recognised(RowKey { region: 0, line: 1 }),
            RowId::Inserted(InsertedRowId::new(1))
        ]
    );
    assert_eq!(runtime.state.edited.rows()[2].text, "割り込まない行");
    runtime.update(move |state, _| state.worker_exited(job, Some(1)));
    settle(&mut runtime, 2);
}

#[test]
fn unchanged_time_preserves_subsecond_span_and_does_not_mark_txt_stale() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let id = custom_fixture(
        &root,
        temp.path(),
        "小数秒",
        true,
        &[(12_000, 60_000, "小数秒の発言")],
        96_000,
    );
    let (mut runtime, _fake) = open_runtime(&root, &id);
    let base = runtime.state.edited.rows()[0].clone();
    assert_eq!(base.span.start(), SamplePos::new(15_200));

    click(&mut runtime, "row-time-row-0-0");
    assert!(element(&runtime, "adjust-time-dialog").is_some());
    click(&mut runtime, "adjust-time-confirm");
    assert!(element(&runtime, "adjust-time-dialog").is_none());
    let unchanged = runtime.state.edited.rows()[0].clone();
    assert_eq!(unchanged.span, base.span);
    assert_eq!(unchanged.tokens, base.tokens);
    assert!(runtime.state.edits.is_empty());
    assert!(!runtime.state.saved_session(&id).unwrap().txt_stale);

    secondary_click(&mut runtime, "row-0-0");
    click(&mut runtime, "transcript-menu-insert-below");
    let expected_start = runtime
        .state
        .insert_draft
        .as_ref()
        .unwrap()
        .estimated_span
        .start();
    assert!(!expected_start.index().is_multiple_of(u64::from(RATE)));
    runtime.update(|state, _| {
        if let Some(draft) = state.insert_draft.as_mut() {
            draft.body_edit.replace_text("小数秒のまま挿入");
        }
    });
    click(&mut runtime, "insert-row-confirm");
    let inserted = runtime
        .state
        .edited
        .rows()
        .iter()
        .find(|row| row.text == "小数秒のまま挿入")
        .unwrap();
    assert_eq!(inserted.span.start(), expected_start);
    assert!(
        !inserted
            .span
            .start()
            .index()
            .is_multiple_of(u64::from(RATE))
    );
}

#[test]
fn insert_new_speaker_is_draft_only_until_confirm_and_one_undo_removes_both() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let id = diarized_fixture(&root, temp.path(), "新規話者", 10);
    let (mut runtime, _fake) = open_runtime(&root, &id);

    click(&mut runtime, "insert-row");
    click(&mut runtime, "insert-speaker-new-toggle");
    runtime.update(|state, _| {
        if let Some(draft) = state.insert_draft.as_mut() {
            draft.new_speaker_edit.replace_text("佐藤");
        }
    });
    click(&mut runtime, "insert-speaker-new-add");
    assert!(element(&runtime, "insert-speaker-option-pending").is_some());
    click(&mut runtime, "insert-row-cancel");
    assert!(element(&runtime, "insert-row-dialog").is_none());
    assert!(
        !runtime
            .state
            .edited
            .known_speakers()
            .iter()
            .any(|info| info.name == "佐藤")
    );
    assert!(runtime.state.edits.is_empty());
    assert!(!runtime.state.saved_session(&id).unwrap().txt_stale);

    click(&mut runtime, "insert-row");
    click(&mut runtime, "insert-speaker-new-toggle");
    runtime.update(|state, _| {
        if let Some(draft) = state.insert_draft.as_mut() {
            draft.new_speaker_edit.replace_text("鈴木");
            draft.body_edit.replace_text("新しい話者の発言");
        }
    });
    click(&mut runtime, "insert-row-confirm");
    let inserted = runtime
        .state
        .edited
        .rows()
        .iter()
        .find(|row| row.text == "新しい話者の発言")
        .unwrap();
    assert_eq!(inserted.speaker, RowSpeaker::Single(3));
    assert!(
        runtime
            .state
            .edited
            .known_speakers()
            .iter()
            .any(|info| info.id.value() == 3 && info.name == "鈴木")
    );
    let inserted_id = inserted.id;
    assert_eq!(runtime.state.edits.active_ops().len(), 1);
    assert!(matches!(
        runtime.state.edits.active_ops()[0],
        EditOp::InsertRowWithSpeaker { .. }
    ));

    click(&mut runtime, "edit-undo");
    assert!(runtime.state.edited.row(inserted_id).is_none());
    assert!(
        !runtime
            .state
            .edited
            .known_speakers()
            .iter()
            .any(|info| info.name == "鈴木")
    );
    assert!(runtime.state.edits.active_ops().is_empty());
}

#[test]
fn insert_row_dialog_wraps_many_speaker_chips_inside_card() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let id = plain_fixture(&root, temp.path(), "多くの話者", 10);
    let (mut runtime, _fake) = open_runtime(&root, &id);
    runtime.update(|state, _| {
        for number in 1..=9_usize {
            state.apply_edit_op(EditOp::RenameSpeaker {
                speaker: SpeakerId::new(number).unwrap(),
                name: Some(format!("長い名前の話者{number}")),
            });
        }
    });
    settle(&mut runtime, 3);
    assert_eq!(runtime.state.edited.known_speakers().len(), 9);
    click(&mut runtime, "insert-row");
    assert!(element(&runtime, "insert-row-dialog").is_some());
    let card = element(&runtime, "insert-row-dialog").unwrap().rect;
    let mut keys: Vec<String> = (1..=9)
        .map(|id| format!("insert-speaker-option-{id}"))
        .collect();
    keys.push("insert-speaker-option-unknown".to_owned());
    keys.push("insert-speaker-option-plain".to_owned());
    keys.push("insert-speaker-new-toggle".to_owned());
    let mut row_tops = Vec::new();
    for key in keys {
        assert!(element(&runtime, &key).is_some(), "missing {key}");
        let rect = element(&runtime, &key).unwrap().rect;
        assert!(
            rect[0] >= card[0] - 0.5
                && rect[1] >= card[1] - 0.5
                && rect[0] + rect[2] <= card[0] + card[2] + 0.5
                && rect[1] + rect[3] <= card[1] + card[3] + 0.5,
            "{key} {rect:?} escapes card {card:?}"
        );
        row_tops.push(rect[1]);
    }
    row_tops.sort_by(|a, b| a.total_cmp(b));
    row_tops.dedup_by(|a, b| (*a - *b).abs() < 1.0);
    assert!(row_tops.len() > 1, "chips did not wrap");
}

#[test]
fn insert_row_with_filtered_out_speaker_updates_filter_and_shows_row() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let id = diarized_fixture(&root, temp.path(), "絞り込み", 10);
    let (mut runtime, _fake) = open_runtime(&root, &id);
    runtime.update(|state, _| state.toggle_speaker(1));
    settle(&mut runtime, 3);
    assert_eq!(
        runtime.state.speaker_filter.selected().collect::<Vec<_>>(),
        [1]
    );

    click(&mut runtime, "insert-row");
    click(&mut runtime, "insert-speaker-option-2");
    runtime.update(|state, _| {
        if let Some(draft) = state.insert_draft.as_mut() {
            draft.body_edit.replace_text("話者2の挿入行");
        }
    });
    click(&mut runtime, "insert-row-confirm");
    let inserted = runtime
        .state
        .edited
        .rows()
        .iter()
        .find(|row| row.text == "話者2の挿入行")
        .unwrap();
    assert_eq!(inserted.speaker, RowSpeaker::Single(2));
    assert_eq!(
        runtime.state.speaker_filter.selected().collect::<Vec<_>>(),
        [1, 2]
    );
    let index = runtime
        .state
        .edited
        .rows()
        .iter()
        .position(|row| row.id == inserted.id)
        .unwrap();
    assert!(runtime.state.shown.contains(&index));
    assert_eq!(runtime.state.selected, Some(inserted.id));
    assert!(element(&runtime, &row_widget_key(inserted.id)).is_some());
}

#[test]
fn running_session_timestamp_validation_uses_live_reached_length() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let (mut runtime, job, _fake, id) = running_state(&root, temp.path());
    send_event(
        &mut runtime,
        job,
        WorkerEvent::Progress(umayado_ui_model::eta::Progress {
            decoded: SamplePos::new(4 * u64::from(RATE)),
            total: None,
            replayed: false,
        }),
    );
    send_event(&mut runtime, job, region_event(0, 4_000, "実行中の行"));
    send_event(&mut runtime, job, turns_event(&[(0, 4_000, 1)], 4_000));
    assert_eq!(
        runtime.state.open_audio_length(),
        Some(SamplePos::new(4 * u64::from(RATE)))
    );
    assert_eq!(
        runtime
            .state
            .saved_session(&id)
            .and_then(|session| session.length),
        None
    );
    assert!(!runtime.state.edited.rows()[0].provisional);

    click(&mut runtime, "insert-row");
    runtime.update(|state, _| {
        if let Some(draft) = state.insert_draft.as_mut() {
            draft.body_edit.replace_text("本文");
            draft.time_edit.replace_text("99:00:00");
        }
    });
    click(&mut runtime, "insert-row-confirm");
    assert_eq!(
        element(&runtime, "insert-row-error").and_then(|element| element.text),
        Some("音声の長さを超えています。".to_owned())
    );
    assert!(element(&runtime, "insert-row-dialog").is_some());
    click(&mut runtime, "insert-row-cancel");

    click(&mut runtime, "row-time-row-0-0");
    runtime.update(|state, _| {
        if let Some(draft) = state.adjust_time_draft.as_mut() {
            draft.time_edit.replace_text("99:00:00");
        }
    });
    click(&mut runtime, "adjust-time-confirm");
    assert_eq!(
        element(&runtime, "adjust-time-error").and_then(|element| element.text),
        Some("音声の長さを超えています。".to_owned())
    );
    assert!(element(&runtime, "adjust-time-dialog").is_some());
    runtime.update(move |state, _| state.worker_exited(job, Some(1)));
    settle(&mut runtime, 2);
}

#[test]
fn alt_playback_works_from_dialog_button_focus() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let id = diarized_fixture(&root, temp.path(), "ボタン焦点", 10);
    let (mut runtime, _fake) = open_runtime(&root, &id);
    click(&mut runtime, "row-time-row-0-0");
    assert!(element(&runtime, "adjust-time-dialog").is_some());
    click(&mut runtime, "adjust-time-m1");
    assert_eq!(focused_key(&runtime).as_deref(), Some("adjust-time-m1"));
    assert!(!runtime.state.listening.is_playing());
    press(&mut runtime, Key::Text("p".to_owned()), Mods::ALT);
    assert!(runtime.state.listening.is_playing());
    press(&mut runtime, Key::Text("p".to_owned()), Mods::ALT);
    assert!(!runtime.state.listening.is_playing());
    assert!(element(&runtime, "adjust-time-dialog").is_some());
}

#[test]
fn closing_adjust_time_dialog_does_not_focus_session_list() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let id = diarized_fixture(&root, temp.path(), "焦点", 10);
    let (mut runtime, _fake) = open_runtime(&root, &id);
    runtime.update(|state, _| {
        state.focus_session = Some(id.clone());
        state.list_focus_active = false;
    });
    click(&mut runtime, "row-time-row-0-0");
    assert!(element(&runtime, "adjust-time-dialog").is_some());
    click(&mut runtime, "adjust-time-cancel");
    assert!(element(&runtime, "adjust-time-dialog").is_none());
    assert!(!runtime.state.list_focus_active);
    assert_ne!(
        focused_key(&runtime).as_deref(),
        Some(sidebar::session_widget_key(&id).as_str())
    );
}

#[test]
fn edit_playback_keys_defaults_and_disabled_reset_render_in_controls() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let id = diarized_fixture(&root, temp.path(), "既定", 10);
    let (mut runtime, _fake) = open_runtime(&root, &id);
    open_controls_settings(&mut runtime);
    assert!(element(&runtime, "jk-row").is_some());
    assert!(element(&runtime, "edit-key-row-toggle").is_some());
    assert!(element(&runtime, "edit-key-row-play-row-start").is_some());
    assert!(element(&runtime, "edit-key-row-skip-back").is_some());
    assert!(element(&runtime, "edit-key-row-skip-forward").is_some());
    assert_eq!(
        button_text(&runtime, "edit-key-toggle").as_deref(),
        Some("Alt + P")
    );
    assert_eq!(
        button_text(&runtime, "edit-key-play-row-start").as_deref(),
        Some("Alt + ↑")
    );
    assert_eq!(
        button_text(&runtime, "edit-key-skip-back").as_deref(),
        Some("Alt + ←")
    );
    assert_eq!(
        button_text(&runtime, "edit-key-skip-forward").as_deref(),
        Some("Alt + →")
    );
    assert!(element(&runtime, "edit-key-error").is_none());
    let reset = element(&runtime, "edit-keys-reset").expect("reset button");
    assert!(reset.disabled);
    assert_eq!(reset.label.as_deref(), Some("初期設定に戻す"));
}

#[test]
fn custom_edit_playback_keys_capture_persist_and_drive_editing_and_dialogs() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let id = diarized_fixture(&root, temp.path(), "変更", 10);
    let settings_path = temp.path().join("settings.txt");
    let (mut runtime, fake) = open_runtime_with_settings(&root, &id, Some(settings_path.clone()));
    open_controls_settings(&mut runtime);

    click(&mut runtime, "edit-key-toggle");
    assert_eq!(
        runtime.state.capturing_edit_key,
        Some(EditPlaybackAction::Toggle)
    );
    assert_eq!(focused_key(&runtime).as_deref(), Some("edit-key-toggle"));
    assert_eq!(
        button_text(&runtime, "edit-key-toggle").as_deref(),
        Some("キーを押してください…")
    );
    press(&mut runtime, Key::Command('p'), Mods::CMD | Mods::CTRL);
    assert_eq!(runtime.state.capturing_edit_key, None);
    assert_eq!(
        runtime.state.settings.edit_keys.toggle().display_label(),
        "Ctrl + P"
    );
    assert_eq!(
        button_text(&runtime, "edit-key-toggle").as_deref(),
        Some("Ctrl + P")
    );
    assert!(element(&runtime, "edit-key-error").is_none());

    click(&mut runtime, "edit-key-play-row-start");
    press(&mut runtime, Key::Enter, Mods::SHIFT);
    assert_eq!(runtime.state.capturing_edit_key, None);
    assert_eq!(
        runtime
            .state
            .settings
            .edit_keys
            .play_row_start()
            .display_label(),
        "Shift + Enter"
    );
    assert_eq!(
        button_text(&runtime, "edit-key-play-row-start").as_deref(),
        Some("Shift + Enter")
    );
    let saved = crate::settings_file::load(&settings_path).unwrap();
    assert_eq!(saved.edit_keys.toggle().display_label(), "Ctrl + P");
    assert_eq!(
        saved.edit_keys.play_row_start().display_label(),
        "Shift + Enter"
    );
    let raw = fs::read_to_string(&settings_path).unwrap();
    assert!(raw.contains("edit_key_toggle=ctrl+p"));
    assert!(raw.contains("edit_key_play_row_start=shift+enter"));

    click(&mut runtime, "settings-back");
    assert_eq!(runtime.state.screen, ActiveScreen::Workspace);
    runtime.update(|state, _| state.selected = Some(row_key(1)));
    press_plain(&mut runtime, Key::Function(2));
    assert!(runtime.state.row_edit.is_some());
    runtime.ime(Ime::Preedit("かな".to_owned(), Some((0, 6)), Vec::new()));
    settle(&mut runtime, 2);
    assert!(
        runtime
            .state
            .row_edit
            .as_ref()
            .is_some_and(|edit| edit.edit.is_composing())
    );
    let text_before = runtime
        .state
        .row_edit
        .as_ref()
        .map(|edit| edit.edit.text.clone());
    fake.borrow_mut().commands.clear();
    press(&mut runtime, Key::Command('p'), Mods::CMD | Mods::CTRL);
    assert!(runtime.state.listening.is_playing());
    assert!(
        runtime
            .state
            .row_edit
            .as_ref()
            .is_some_and(|edit| edit.edit.is_composing())
    );
    assert_eq!(
        runtime
            .state
            .row_edit
            .as_ref()
            .map(|edit| edit.edit.text.clone()),
        text_before
    );
    assert_eq!(focused_key(&runtime).as_deref(), Some("row-body-edit"));
    assert_eq!(row_texts(&runtime)[1], "次の発言");
    press(&mut runtime, Key::Command('p'), Mods::CMD | Mods::CTRL);
    assert!(!runtime.state.listening.is_playing());

    fake.borrow_mut().commands.clear();
    press_with_physical(
        &mut runtime,
        Key::Enter,
        Mods::SHIFT,
        PhysicalKeyCode::Enter,
    );
    assert!(runtime.state.listening.is_playing());
    assert!(runtime.state.row_edit.is_some());
    assert_eq!(row_texts(&runtime)[1], "次の発言");
    assert_eq!(
        runtime
            .state
            .row_edit
            .as_ref()
            .map(|edit| edit.edit.text.clone()),
        text_before
    );
    assert!(
        runtime
            .state
            .row_edit
            .as_ref()
            .is_some_and(|edit| edit.edit.is_composing())
    );
    assert_eq!(focused_key(&runtime).as_deref(), Some("row-body-edit"));
    let commands = fake.borrow().commands.clone();
    assert!(
        commands
            .iter()
            .any(|command| matches!(command, AudioCommand::Play))
    );
    assert!(
        commands
            .iter()
            .any(|command| matches!(command, AudioCommand::Seek(_)))
    );
    press(&mut runtime, Key::Command('p'), Mods::CMD | Mods::CTRL);
    assert!(!runtime.state.listening.is_playing());

    runtime.ime(Ime::Commit("確定".to_owned()));
    settle(&mut runtime, 2);
    press_plain(&mut runtime, Key::Escape);
    assert!(runtime.state.row_edit.is_none());

    click(&mut runtime, "insert-row");
    assert!(element(&runtime, "insert-row-dialog").is_some());
    assert_eq!(focused_key(&runtime).as_deref(), Some("insert-body-input"));
    runtime.ime(Ime::Preedit(
        "にゅうりょく".to_owned(),
        Some((0, 12)),
        Vec::new(),
    ));
    settle(&mut runtime, 2);
    let body_before = runtime
        .state
        .insert_draft
        .as_ref()
        .map(|draft| draft.body_edit.text.clone());
    fake.borrow_mut().commands.clear();
    press(&mut runtime, Key::Command('p'), Mods::CMD | Mods::CTRL);
    assert!(runtime.state.listening.is_playing());
    assert_eq!(
        runtime
            .state
            .insert_draft
            .as_ref()
            .map(|draft| draft.body_edit.text.clone()),
        body_before
    );
    assert!(element(&runtime, "insert-row-dialog").is_some());
    press(&mut runtime, Key::Command('p'), Mods::CMD | Mods::CTRL);
    assert!(!runtime.state.listening.is_playing());
    press_with_physical(
        &mut runtime,
        Key::Enter,
        Mods::SHIFT,
        PhysicalKeyCode::Enter,
    );
    assert!(runtime.state.listening.is_playing());
    assert_eq!(
        runtime
            .state
            .insert_draft
            .as_ref()
            .map(|draft| draft.body_edit.text.clone()),
        body_before
    );
    assert!(element(&runtime, "insert-row-dialog").is_some());
    press(&mut runtime, Key::Command('p'), Mods::CMD | Mods::CTRL);
    assert!(!runtime.state.listening.is_playing());
    runtime.ime(Ime::Commit("確定".to_owned()));
    settle(&mut runtime, 2);

    click(&mut runtime, "insert-time-input");
    assert_eq!(focused_key(&runtime).as_deref(), Some("insert-time-input"));
    fake.borrow_mut().commands.clear();
    press(&mut runtime, Key::Enter, Mods::SHIFT);
    assert!(runtime.state.listening.is_playing());
    assert!(element(&runtime, "insert-row-dialog").is_some());

    click(&mut runtime, "insert-speaker-new-toggle");
    assert_eq!(
        focused_key(&runtime).as_deref(),
        Some("insert-speaker-new-input")
    );
    fake.borrow_mut().commands.clear();
    press(&mut runtime, Key::Command('p'), Mods::CMD | Mods::CTRL);
    assert!(!runtime.state.listening.is_playing());
    assert!(element(&runtime, "insert-row-dialog").is_some());

    click(&mut runtime, "insert-time-m1");
    assert_eq!(focused_key(&runtime).as_deref(), Some("insert-time-m1"));
    let time_before = runtime
        .state
        .insert_draft
        .as_ref()
        .map(|draft| draft.time_edit.text.clone());
    fake.borrow_mut().commands.clear();
    press(&mut runtime, Key::Enter, Mods::SHIFT);
    assert!(runtime.state.listening.is_playing());
    assert!(element(&runtime, "insert-row-dialog").is_some());
    assert_eq!(
        runtime
            .state
            .insert_draft
            .as_ref()
            .map(|draft| draft.time_edit.text.clone()),
        time_before
    );
    let commands = fake.borrow().commands.clone();
    assert!(
        commands
            .iter()
            .any(|command| matches!(command, AudioCommand::Play))
    );
    press(&mut runtime, Key::Command('p'), Mods::CMD | Mods::CTRL);
    assert!(!runtime.state.listening.is_playing());
    click(&mut runtime, "insert-row-cancel");
    assert!(element(&runtime, "insert-row-dialog").is_none());

    click(&mut runtime, "row-time-row-0-0");
    assert!(element(&runtime, "adjust-time-dialog").is_some());
    assert_eq!(focused_key(&runtime).as_deref(), Some("adjust-time-input"));
    fake.borrow_mut().commands.clear();
    press(&mut runtime, Key::Command('p'), Mods::CMD | Mods::CTRL);
    assert!(runtime.state.listening.is_playing());
    assert!(element(&runtime, "adjust-time-dialog").is_some());
    press(&mut runtime, Key::Command('p'), Mods::CMD | Mods::CTRL);
    assert!(!runtime.state.listening.is_playing());
    runtime.ime(Ime::Preedit("じかん".to_owned(), Some((0, 6)), Vec::new()));
    settle(&mut runtime, 2);
    press_with_physical(
        &mut runtime,
        Key::Enter,
        Mods::SHIFT,
        PhysicalKeyCode::Enter,
    );
    assert!(runtime.state.listening.is_playing());
    assert!(element(&runtime, "adjust-time-dialog").is_some());
    press(&mut runtime, Key::Command('p'), Mods::CMD | Mods::CTRL);
    assert!(!runtime.state.listening.is_playing());
    assert!(element(&runtime, "adjust-time-dialog").is_some());
    runtime.ime(Ime::Commit("確定".to_owned()));
    settle(&mut runtime, 2);
    click(&mut runtime, "adjust-time-m1");
    assert_eq!(focused_key(&runtime).as_deref(), Some("adjust-time-m1"));
    let time_before = runtime
        .state
        .adjust_time_draft
        .as_ref()
        .map(|draft| draft.time_edit.text.clone());
    fake.borrow_mut().commands.clear();
    press(&mut runtime, Key::Enter, Mods::SHIFT);
    assert!(runtime.state.listening.is_playing());
    assert!(element(&runtime, "adjust-time-dialog").is_some());
    assert_eq!(
        runtime
            .state
            .adjust_time_draft
            .as_ref()
            .map(|draft| draft.time_edit.text.clone()),
        time_before
    );
    let commands = fake.borrow().commands.clone();
    assert!(
        commands
            .iter()
            .any(|command| matches!(command, AudioCommand::Play))
    );
    press(&mut runtime, Key::Command('p'), Mods::CMD | Mods::CTRL);
    assert!(!runtime.state.listening.is_playing());
    click(&mut runtime, "adjust-time-cancel");
    assert!(element(&runtime, "adjust-time-dialog").is_none());

    let (mut reopened, _fake) = open_runtime_with_settings(&root, &id, Some(settings_path.clone()));
    assert_eq!(
        reopened.state.settings.edit_keys.toggle().display_label(),
        "Ctrl + P"
    );
    assert_eq!(
        reopened
            .state
            .settings
            .edit_keys
            .play_row_start()
            .display_label(),
        "Shift + Enter"
    );
    open_controls_settings(&mut reopened);
    assert_eq!(
        button_text(&reopened, "edit-key-toggle").as_deref(),
        Some("Ctrl + P")
    );
    assert_eq!(
        button_text(&reopened, "edit-key-play-row-start").as_deref(),
        Some("Shift + Enter")
    );
}

#[test]
fn edit_key_capture_rejects_conflicts_and_duplicates() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let id = diarized_fixture(&root, temp.path(), "競合", 10);
    let settings_path = temp.path().join("settings.txt");
    let (mut runtime, _fake) = open_runtime_with_settings(&root, &id, Some(settings_path.clone()));
    open_controls_settings(&mut runtime);
    click(&mut runtime, "edit-key-toggle");
    press(&mut runtime, Key::Command('p'), Mods::CMD | Mods::CTRL);
    let baseline = runtime.state.settings.edit_keys;
    let baseline_raw = fs::read_to_string(&settings_path).unwrap();

    let cases = [
        (
            "ctrl+c",
            Key::Command('c'),
            Mods::CMD | Mods::CTRL,
            "コピー",
        ),
        ("ctrl+k", Key::Command('k'), Mods::CMD | Mods::CTRL, "検索"),
        (
            "ctrl+i",
            Key::Command('i'),
            Mods::CMD | Mods::CTRL,
            "行を挿入",
        ),
        (
            "ctrl+o",
            Key::Command('o'),
            Mods::CMD | Mods::CTRL,
            "音声ファイルを開く",
        ),
        ("alt+f4", Key::Function(4), Mods::ALT, "Windows の操作"),
        (
            "plain a",
            Key::Text("a".to_owned()),
            Mods::default(),
            "文字入力やカーソル移動",
        ),
        (
            "space",
            Key::Text(" ".to_owned()),
            Mods::default(),
            "文字入力やカーソル移動",
        ),
        ("tab", Key::Tab, Mods::default(), "文字入力やカーソル移動"),
        (
            "win+p",
            Key::Text("p".to_owned()),
            Mods::LOGO,
            "Windows キーを含む組み合わせは設定できません。",
        ),
        (
            "f13",
            Key::Function(13),
            Mods::default(),
            "このキーは設定できません。",
        ),
    ];
    for (name, key, mods, expected) in cases {
        click(&mut runtime, "edit-key-toggle");
        assert_eq!(
            runtime.state.capturing_edit_key,
            Some(EditPlaybackAction::Toggle),
            "{name}"
        );
        press(&mut runtime, key, mods);
        let error = element(&runtime, "edit-key-error")
            .and_then(|element| element.text)
            .unwrap_or_default();
        assert!(error.contains(expected), "{name}: {error}");
        assert_eq!(runtime.state.capturing_edit_key, None, "{name}");
        assert_eq!(
            runtime.state.edit_key_error.as_deref(),
            Some(error.as_str())
        );
        assert_eq!(runtime.state.settings.edit_keys, baseline, "{name}");
        assert_eq!(
            button_text(&runtime, "edit-key-toggle").as_deref(),
            Some("Ctrl + P"),
            "{name}"
        );
        assert_eq!(
            fs::read_to_string(&settings_path).unwrap(),
            baseline_raw,
            "{name}"
        );
    }

    click(&mut runtime, "edit-key-skip-forward");
    press(&mut runtime, Key::Command('p'), Mods::CMD | Mods::CTRL);
    let error = element(&runtime, "edit-key-error")
        .and_then(|element| element.text)
        .unwrap_or_default();
    assert!(error.contains("再生と停止"), "{error}");
    assert_eq!(runtime.state.settings.edit_keys, baseline);
    assert_eq!(
        button_text(&runtime, "edit-key-skip-forward").as_deref(),
        Some("Alt + →")
    );
    assert_eq!(fs::read_to_string(&settings_path).unwrap(), baseline_raw);

    click(&mut runtime, "edit-key-skip-back");
    press(&mut runtime, Key::Up, Mods::ALT);
    let error = element(&runtime, "edit-key-error")
        .and_then(|element| element.text)
        .unwrap_or_default();
    assert!(error.contains("行の先頭から再生"), "{error}");
    assert_eq!(runtime.state.settings.edit_keys, baseline);
    assert_eq!(
        button_text(&runtime, "edit-key-skip-back").as_deref(),
        Some("Alt + ←")
    );
    assert_eq!(fs::read_to_string(&settings_path).unwrap(), baseline_raw);
}

#[test]
fn edit_key_capture_handles_modifiers_escape_tab_switch_and_back() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let id = diarized_fixture(&root, temp.path(), "操作", 10);
    let (mut runtime, _fake) = open_runtime(&root, &id);
    open_controls_settings(&mut runtime);
    runtime.set_modifier_keys(true);

    click(&mut runtime, "edit-key-toggle");
    assert_eq!(
        runtime.state.capturing_edit_key,
        Some(EditPlaybackAction::Toggle)
    );
    runtime.key(KeyEvent {
        key: Key::Modifier {
            modifier: rune::Modifier::ControlLeft,
            pressed: true,
        },
        mods: Mods::CTRL,
    });
    settle(&mut runtime, 4);
    assert_eq!(
        runtime.state.capturing_edit_key,
        Some(EditPlaybackAction::Toggle)
    );
    assert_eq!(runtime.state.edit_key_error, None);
    assert!(element(&runtime, "edit-key-error").is_none());

    press_plain(&mut runtime, Key::Escape);
    assert_eq!(runtime.state.capturing_edit_key, None);
    assert_eq!(runtime.state.edit_key_error, None);
    assert_eq!(
        runtime.state.screen,
        ActiveScreen::Settings(SettingsSection::Controls)
    );
    assert!(element(&runtime, "controls-settings").is_some());

    click(&mut runtime, "edit-key-toggle");
    assert_eq!(
        runtime.state.capturing_edit_key,
        Some(EditPlaybackAction::Toggle)
    );
    click(&mut runtime, "edit-key-toggle");
    assert_eq!(runtime.state.capturing_edit_key, None);

    click(&mut runtime, "edit-key-toggle");
    press_plain(&mut runtime, Key::Text("a".to_owned()));
    assert!(runtime.state.edit_key_error.is_some());
    assert_eq!(runtime.state.capturing_edit_key, None);
    click(&mut runtime, "settings-nav-transcript");
    assert_eq!(
        runtime.state.screen,
        ActiveScreen::Settings(SettingsSection::Transcript)
    );
    assert_eq!(runtime.state.capturing_edit_key, None);
    assert_eq!(runtime.state.edit_key_error, None);

    click(&mut runtime, "settings-nav-controls");
    assert!(element(&runtime, "controls-settings").is_some());
    click(&mut runtime, "edit-key-toggle");
    press_plain(&mut runtime, Key::Function(2));
    assert!(runtime.state.edit_key_error.is_some());
    click(&mut runtime, "settings-back");
    assert_eq!(runtime.state.screen, ActiveScreen::Workspace);
    assert_eq!(runtime.state.capturing_edit_key, None);
    assert_eq!(runtime.state.edit_key_error, None);

    open_controls_settings(&mut runtime);
    click(&mut runtime, "edit-key-toggle");
    assert_eq!(
        runtime.state.capturing_edit_key,
        Some(EditPlaybackAction::Toggle)
    );
    click(&mut runtime, "jk-down-up");
    assert_eq!(runtime.state.capturing_edit_key, None);
    assert_eq!(runtime.state.settings.jk_direction, JkDirection::JDownKUp);

    click(&mut runtime, "edit-key-toggle");
    press_plain(&mut runtime, Key::Text("b".to_owned()));
    assert!(runtime.state.edit_key_error.is_some());
    click(&mut runtime, "settings-back");
    assert_eq!(runtime.state.screen, ActiveScreen::Workspace);
    assert_eq!(runtime.state.capturing_edit_key, None);
    assert_eq!(runtime.state.edit_key_error, None);
}

#[test]
fn edit_key_capture_uses_physical_fallback_for_shifted_and_kana_text() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let id = diarized_fixture(&root, temp.path(), "物理", 10);
    let (mut runtime, _fake) = open_runtime(&root, &id);
    open_controls_settings(&mut runtime);
    click(&mut runtime, "edit-key-skip-forward");
    press_with_physical(
        &mut runtime,
        Key::Text("!".to_owned()),
        Mods::CTRL | Mods::SHIFT,
        PhysicalKeyCode::Digit1,
    );
    assert_eq!(
        runtime
            .state
            .settings
            .edit_keys
            .skip_forward()
            .display_label(),
        "Ctrl + Shift + 1"
    );
    click(&mut runtime, "edit-key-skip-back");
    press_with_physical(
        &mut runtime,
        Key::Text("１".to_owned()),
        Mods::CTRL,
        PhysicalKeyCode::Digit1,
    );
    assert_eq!(
        runtime.state.settings.edit_keys.skip_back().display_label(),
        "Ctrl + 1"
    );
}

#[test]
fn reset_edit_playback_keys_restores_defaults_and_persists() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let id = diarized_fixture(&root, temp.path(), "初期化", 10);
    let settings_path = temp.path().join("settings.txt");
    let (mut runtime, _fake) = open_runtime_with_settings(&root, &id, Some(settings_path.clone()));
    open_controls_settings(&mut runtime);
    assert!(
        element(&runtime, "edit-keys-reset")
            .expect("reset button")
            .disabled
    );
    click(&mut runtime, "edit-key-toggle");
    press(&mut runtime, Key::Command('p'), Mods::CMD | Mods::CTRL);
    click(&mut runtime, "edit-key-play-row-start");
    press(&mut runtime, Key::Enter, Mods::SHIFT);
    click(&mut runtime, "edit-key-skip-back");
    press(&mut runtime, Key::Command('c'), Mods::CMD | Mods::CTRL);
    assert!(!runtime.state.settings.edit_keys.is_default());
    assert!(runtime.state.edit_key_error.is_some());
    assert!(element(&runtime, "edit-key-error").is_some());
    assert!(
        !element(&runtime, "edit-keys-reset")
            .expect("reset button")
            .disabled
    );

    click(&mut runtime, "edit-keys-reset");
    assert_eq!(
        runtime.state.settings.edit_keys,
        EditPlaybackKeys::default()
    );
    assert_eq!(runtime.state.capturing_edit_key, None);
    assert_eq!(runtime.state.edit_key_error, None);
    assert!(element(&runtime, "edit-key-error").is_none());
    assert_eq!(
        button_text(&runtime, "edit-key-toggle").as_deref(),
        Some("Alt + P")
    );
    assert_eq!(
        button_text(&runtime, "edit-key-play-row-start").as_deref(),
        Some("Alt + ↑")
    );
    assert_eq!(
        button_text(&runtime, "edit-key-skip-back").as_deref(),
        Some("Alt + ←")
    );
    assert_eq!(
        button_text(&runtime, "edit-key-skip-forward").as_deref(),
        Some("Alt + →")
    );
    assert!(
        element(&runtime, "edit-keys-reset")
            .expect("reset button")
            .disabled
    );
    let saved = crate::settings_file::load(&settings_path).unwrap();
    assert_eq!(saved.edit_keys, EditPlaybackKeys::default());
}

#[test]
fn ime_function_keys_ctrl_arrows_and_key_repeat_are_handled_safely() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let id = diarized_fixture(&root, temp.path(), "変換と連打", 12);
    let settings_path = temp.path().join("settings.txt");
    let (mut runtime, _fake) = open_runtime_with_settings(&root, &id, Some(settings_path.clone()));
    open_controls_settings(&mut runtime);

    for key in [
        Key::Function(6),
        Key::Function(7),
        Key::Function(8),
        Key::Function(9),
    ] {
        click(&mut runtime, "edit-key-toggle");
        press_plain(&mut runtime, key);
        assert!(
            runtime
                .state
                .edit_key_error
                .as_deref()
                .is_some_and(|message| message.contains("日本語入力の変換"))
        );
        assert_eq!(
            runtime.state.settings.edit_keys.toggle(),
            EditShortcut::alt(ShortcutKey::Letter('P'))
        );
    }

    click(&mut runtime, "edit-key-toggle");
    press(&mut runtime, Key::Up, Mods::CMD | Mods::CTRL);
    assert!(
        runtime
            .state
            .edit_key_error
            .as_deref()
            .is_some_and(|message| message.contains("文字の選択・移動"))
    );
    assert_eq!(
        runtime.state.settings.edit_keys.toggle(),
        EditShortcut::alt(ShortcutKey::Letter('P'))
    );

    click(&mut runtime, "edit-key-toggle");
    runtime.repeat_key(KeyEvent {
        key: Key::Text(" ".to_owned()),
        mods: Mods::default(),
    });
    settle(&mut runtime, 4);
    assert_eq!(
        runtime.state.capturing_edit_key,
        Some(EditPlaybackAction::Toggle)
    );
    assert_eq!(runtime.state.edit_key_error, None);

    press(&mut runtime, Key::Command('p'), Mods::CMD | Mods::CTRL);
    assert_eq!(
        runtime.state.settings.edit_keys.toggle(),
        EditShortcut::ctrl(ShortcutKey::Letter('P'))
    );

    click(&mut runtime, "settings-back");
    let first = runtime.state.edited.rows()[0].id;
    runtime.update(|state, tx| state.start_row_edit(first, tx));
    settle(&mut runtime, 4);
    assert!(!runtime.state.listening.is_playing());

    runtime.physical_input(PhysicalInput::Key {
        key: PhysicalKeyCode::KeyP,
        mods: Mods::CMD | Mods::CTRL,
        pressed: true,
        repeat: false,
        text: None,
        consumed_mods: Mods::default(),
    });
    settle(&mut runtime, 4);
    assert!(runtime.state.listening.is_playing());

    runtime.physical_input(PhysicalInput::Key {
        key: PhysicalKeyCode::KeyP,
        mods: Mods::CMD | Mods::CTRL,
        pressed: true,
        repeat: true,
        text: None,
        consumed_mods: Mods::default(),
    });
    settle(&mut runtime, 4);
    assert!(runtime.state.listening.is_playing());
    assert_eq!(
        runtime
            .state
            .row_edit
            .as_ref()
            .map(|edit| edit.edit.text.as_str()),
        Some("最初の発言")
    );
}
