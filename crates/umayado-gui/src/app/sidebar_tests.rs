use std::fs;
use std::path::PathBuf;

use rune::{Key, KeyEvent, Mods, Runtime};
use umayado_ui_model::eta::Progress;
use umayado_ui_model::jobs::Phase;
use umayado_ui_model::protocol::WorkerEvent;
use umayado_ui_model::session::LabelError;

use super::*;

fn settle(runtime: &mut Runtime<UiState>, frames: usize) {
    for _ in 0..frames {
        runtime.frame(1.0 / 60.0);
    }
}

fn sessions_state() -> Runtime<UiState> {
    let spec = rune::AppSpec::without_init("test", (1000.0, 700.0), view);
    let handle = rune::App::new(spec).handle();
    let mut state = UiState::new(handle, host_for(true), None, false, None);
    state.capture_load_sessions();
    let mut runtime = Runtime::new(state, view, (1000.0, 700.0), rune::Env::new(true, 1.0));
    runtime.poll = Some(poll);
    runtime.on_key = Some(on_key);
    settle(&mut runtime, 4);
    runtime.update(|_, tx| tx.blur());
    settle(&mut runtime, 2);
    runtime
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

fn transcript_scroll(runtime: &Runtime<UiState>) -> (f64, f64) {
    let node = runtime
        .tree
        .nodes
        .iter()
        .find(|node| node.named("transcript"))
        .expect("transcript node");
    let scroll = runtime
        .scroll
        .scrolls
        .get(&node.id)
        .expect("transcript scroll");
    (scroll.offset, scroll.max)
}

fn runtime_press(runtime: &mut Runtime<UiState>, key: Key, mods: Mods) {
    runtime.key(KeyEvent { key, mods });
    settle(runtime, 3);
}

fn press_command(runtime: &mut Runtime<UiState>, letter: char) {
    runtime.key(command_event(letter));
    settle(runtime, 3);
}

fn press_control_tab(runtime: &mut Runtime<UiState>, shift: bool) {
    runtime.key(control_tab_event(shift));
    settle(runtime, 3);
}

fn close_open(runtime: &mut Runtime<UiState>) {
    runtime.update(|state, _| state.capture_close_open());
    settle(runtime, 4);
}

fn id_named(runtime: &Runtime<UiState>, name: &str) -> SessionId {
    runtime
        .state
        .capture_session_id(name)
        .expect("fixture session")
}

#[test]
fn clicking_a_row_opens_it_and_marks_it_selected_in_the_listbox() {
    let mut runtime = sessions_state();
    close_open(&mut runtime);
    assert!(runtime.state.open_session_id().is_none());
    assert!(element(&runtime, "no-session-open").is_some());
    assert!(element(&runtime, "session-list").is_some());

    let id = id_named(&runtime, "2026-12-19_読書会_第14回");
    let key = sidebar::session_widget_key(&id);
    runtime.click(&key);
    settle(&mut runtime, 4);
    assert_eq!(runtime.state.open_session_id(), Some(&id));
    assert_eq!(
        runtime
            .state
            .transcript()
            .rows()
            .first()
            .map(|row| row.text.as_str()),
        Some("今日は後半の三章を読みます。気になったところから話してください。")
    );
    let tree = runtime.accessibility_json();
    let list = a11y_find(&tree, "session-list").expect("listbox");
    assert_eq!(list["role"], "list-box");
    let row = a11y_find(&tree, &key).expect("row");
    assert!(a11y_state(row, "selected"));
    assert_eq!(
        element(&runtime, "file-name").and_then(|element| element.text),
        Some("2026-12-19_読書会_第14回".to_owned())
    );
}

#[test]
fn enter_opens_the_focused_row_and_arrows_move_focus_inside_the_list() {
    let mut runtime = sessions_state();
    close_open(&mut runtime);
    let first = id_named(&runtime, "2026-12-08_座談会_街の本屋");
    let second = id_named(&runtime, "2026-12-23_編集会議");
    let first_key = sidebar::session_widget_key(&first);
    runtime.update(|_, tx| tx.focus(first_key.clone(), true));
    settle(&mut runtime, 4);
    assert_eq!(focused_key(&runtime).as_deref(), Some(first_key.as_str()));

    runtime_press(&mut runtime, Key::Down, Mods::default());
    let second_key = sidebar::session_widget_key(&second);
    assert_eq!(focused_key(&runtime).as_deref(), Some(second_key.as_str()));
    assert!(
        runtime.state.open_session_id().is_none(),
        "moving focus opened a session"
    );

    runtime_press(&mut runtime, Key::Up, Mods::default());
    assert_eq!(focused_key(&runtime).as_deref(), Some(first_key.as_str()));
    runtime_press(&mut runtime, Key::Enter, Mods::default());
    assert_eq!(runtime.state.open_session_id(), Some(&first));
}

#[test]
fn control_tab_walks_the_shown_order_and_wraps() {
    let mut runtime = sessions_state();
    let first = id_named(&runtime, "2026-12-08_座談会_街の本屋");
    assert_eq!(runtime.state.open_session_id(), Some(&first));
    let expected = runtime
        .state
        .shelf_view_cached()
        .next_session(Some(&first))
        .cloned()
        .expect("next session");
    press_control_tab(&mut runtime, false);
    assert_eq!(runtime.state.open_session_id(), Some(&expected));
    press_control_tab(&mut runtime, true);
    assert_eq!(runtime.state.open_session_id(), Some(&first));
}

#[test]
fn new_recording_opens_a_full_setup_screen_with_back_and_drops_do_not_start_it() {
    let mut runtime = sessions_state();
    let opened = runtime
        .state
        .open_session_id()
        .cloned()
        .expect("open session");
    press_command(&mut runtime, 'n');
    assert!(runtime.state.shows_workbench());
    assert!(element(&runtime, "sidebar").is_none());
    assert!(element(&runtime, "workbench-screen").is_some());
    assert!(element(&runtime, "workbench-back").is_some());
    assert!(runtime.state.jobs.running().is_empty());

    runtime.drop_files(
        vec![PathBuf::from("demo/dropped.wav")],
        Some((500.0, 400.0)),
    );
    settle(&mut runtime, 4);
    assert!(runtime.state.shows_workbench());
    assert!(runtime.state.jobs.running().is_empty());
    assert!(
        runtime
            .state
            .setup_input()
            .is_some_and(|input| input.as_path().ends_with("dropped.wav"))
    );

    runtime.click("workbench-back");
    settle(&mut runtime, 6);
    assert!(!runtime.state.shows_workbench());
    assert!(element(&runtime, "sidebar").is_some());
    assert_eq!(runtime.state.open_session_id(), Some(&opened));
}

#[test]
fn running_section_has_named_pause_and_stop_controls_and_collapses() {
    let mut runtime = sessions_state();
    runtime.update(|state, _| {
        state.capture_running_named("2026-12-23_編集会議", 41, 3_092, 540);
    });
    settle(&mut runtime, 4);
    let id = id_named(&runtime, "2026-12-23_編集会議");
    let tree = runtime.accessibility_json();
    let pause = a11y_find(&tree, &sidebar::work_pause_key(&id)).expect("work pause");
    assert_eq!(pause["name"], "一時停止");
    let stop = a11y_find(&tree, &sidebar::work_stop_key(&id)).expect("work stop");
    assert_eq!(stop["name"], "中止");
    let toggle = a11y_find(&tree, "work-toggle").expect("work toggle");
    assert!(a11y_state(toggle, "expanded"));

    runtime.click("work-toggle");
    settle(&mut runtime, 4);
    assert!(!runtime.state.work_open);
    assert_eq!(
        element(&runtime, "work-collapsed-label").and_then(|element| element.text),
        Some("文字起こし中 41%".to_owned())
    );
}

#[test]
fn new_recording_opens_setup_while_a_job_runs() {
    let mut runtime = sessions_state();
    runtime.update(|state, _| {
        state.capture_running_named("2026-12-23_編集会議", 41, 3_092, 540);
    });
    settle(&mut runtime, 4);
    let running = id_named(&runtime, "2026-12-23_編集会議");
    let job = runtime
        .state
        .view_job()
        .map(|job| job.id)
        .expect("running job");
    press_command(&mut runtime, 'n');
    assert!(runtime.state.shows_workbench());
    assert!(element(&runtime, "workbench-screen").is_some());
    assert!(element(&runtime, "sidebar").is_none());
    assert!(runtime.state.jobs.job(job).is_some());
    assert!(
        runtime
            .state
            .jobs
            .running()
            .iter()
            .any(|job| job.session == running)
    );
}

#[test]
fn fold_hides_the_list_keeps_a_button_in_the_header_and_sizes_by_window() {
    let mut runtime = sessions_state();
    runtime.set_viewport((640.0, 700.0), 1.0);
    settle(&mut runtime, 4);
    assert_eq!(
        element(&runtime, "sidebar").expect("sidebar").rect[2],
        268.0
    );
    runtime.set_viewport((1000.0, 700.0), 1.0);
    settle(&mut runtime, 4);
    assert_eq!(
        element(&runtime, "sidebar").expect("sidebar").rect[2],
        288.0
    );
    runtime.set_viewport((1280.0, 800.0), 1.0);
    settle(&mut runtime, 4);
    assert_eq!(
        element(&runtime, "sidebar").expect("sidebar").rect[2],
        320.0
    );
    runtime.set_viewport((1000.0, 700.0), 1.0);
    settle(&mut runtime, 4);

    press_command(&mut runtime, 'b');
    assert!(runtime.state.folded);
    assert!(element(&runtime, "sidebar").is_none());
    let fold = element(&runtime, "fold-sidebar").expect("fold button in header");
    assert_eq!(fold.label.as_deref(), Some("サイドバーを開く"));
    runtime.click("fold-sidebar");
    settle(&mut runtime, 4);
    assert!(!runtime.state.folded);
    assert!(element(&runtime, "sidebar").is_some());
    runtime.click("fold-sidebar");
    settle(&mut runtime, 4);
    assert!(runtime.state.folded);
}

#[test]
fn opening_another_session_while_running_opens_it_and_the_job_goes_on() {
    let mut runtime = sessions_state();
    runtime.update(|state, _| {
        state.capture_running_named("2026-12-23_編集会議", 41, 3_092, 540);
    });
    settle(&mut runtime, 4);
    let running = id_named(&runtime, "2026-12-23_編集会議");
    assert_eq!(runtime.state.open_session_id(), Some(&running));
    let job = runtime
        .state
        .view_job()
        .map(|job| job.id)
        .expect("running job");

    let other = id_named(&runtime, "2026-12-19_読書会_第14回");
    let key = sidebar::session_widget_key(&other);
    runtime.click(&key);
    settle(&mut runtime, 4);
    assert_eq!(runtime.state.open_session_id(), Some(&other));
    assert!(runtime.state.jobs.job(job).is_some());
    assert!(
        runtime
            .state
            .jobs
            .running()
            .iter()
            .any(|job| job.session == running)
    );
    assert!(runtime.state.notice().is_none());
}

#[test]
fn progress_does_not_invalidate_the_shelf_cache() {
    let temp = tempfile::tempdir().expect("temp");
    let audio = temp.path().join("会議.wav");
    fs::write(&audio, b"audio").expect("audio");
    let spec = rune::AppSpec::without_init("test", (1000.0, 700.0), view);
    let handle = rune::App::new(spec).handle();
    let mut state = UiState::new(handle, host_for(true), None, false, None);
    state.install_demo_models(demo_data::demo_catalog());
    let (_selection, _) = state.ready_selection().expect("models");
    state.pick_file(audio);
    state.start_job();
    let _ = state.shelf_view_cached();
    let version = state.shelf_version;
    state.worker_event(
        JobId(1),
        WorkerEvent::Progress(Progress {
            decoded: SamplePos::new(16_000),
            total: Some(SamplePos::new(32_000)),
            replayed: false,
        }),
    );
    assert_eq!(state.shelf_version, version);
    let view = state.shelf_view_cached();
    assert_eq!(view.work.len(), 1);
    assert_eq!(
        view.work[0].end,
        umayado_ui_model::shelf::RowEnd::Running { percent: 50 }
    );
}

#[test]
fn five_hundred_sessions_redraw_the_list_from_cache() {
    let temp = tempfile::tempdir().expect("temp");
    let _root = temp.path().join("data");
    let library = umayado_sessions::Library::open(&_root).expect("library");
    let models = ModelSelection {
        asr: ModelChoice::File(JobPath::from("models/asr.gguf".to_owned())),
        vad: ModelChoice::File(JobPath::from("models/vad.gguf".to_owned())),
        diarization: None,
    };
    let model_ids = RunModels {
        asr: "asr".to_owned(),
        vad: "vad".to_owned(),
        diarization: None,
    };
    for index in 0..500_u64 {
        let mut session = Session::new(
            format!("/audio/{index}.wav"),
            format!("/out/{index}.txt"),
            models.clone(),
            model_ids.clone(),
            LabelId::new(1),
            index,
        );
        session.name = format!("2026-12-{:02}_セッション_{index:03}", (index % 28) + 1);
        session.edited = index;
        session.length = Some(SamplePos::new(16_000 * 60));
        session.status = SessionStatus::Done {
            lines: 3,
            length: SamplePos::new(16_000 * 60),
            skipped: None,
        };
        library.create(session).expect("create");
    }
    let spec = rune::AppSpec::without_init("test", (1000.0, 700.0), view);
    let handle = rune::App::new(spec).handle();
    let mut state = UiState::with_sessions(
        handle,
        host_for(true),
        None,
        false,
        None,
        SessionsOrigin::At(_root),
    );
    state.shelf_now_override = Some(LocalTime::new(2026, 12, 24, 15, 10, 0));
    let resolved = ThemeSelection {
        mode: ThemeMode::Light,
        palette: PaletteId::Standard,
    }
    .resolve(false);
    let _ = state.shelf_view_cached();
    let mut times = Vec::new();
    for _ in 0..60 {
        let started = Instant::now();
        let el = sidebar::sidebar_el(&state, &resolved, 1000.0);
        std::hint::black_box(el);
        times.push(started.elapsed());
    }
    times.sort();
    let median = times[times.len() / 2];
    let mut rebuild = Vec::new();
    for _ in 0..20 {
        state.bump_shelf();
        let started = Instant::now();
        let view = state.shelf_view_cached();
        std::hint::black_box(view.shown.len());
        rebuild.push(started.elapsed());
    }
    rebuild.sort();
    let rebuild_median = rebuild[rebuild.len() / 2];
    eprintln!("sidebar redraw with 500 sessions: cached={median:?} rebuilt={rebuild_median:?}");
    if !cfg!(debug_assertions) {
        assert!(
            median < std::time::Duration::from_millis(4),
            "sidebar redraw took {median:?}"
        );
        assert!(
            rebuild_median < std::time::Duration::from_millis(4),
            "sidebar rebuild took {rebuild_median:?}"
        );
    }
}

#[test]
fn focus_moves_to_the_next_row_when_the_focused_row_leaves_the_list() {
    let mut runtime = sessions_state();
    close_open(&mut runtime);
    let leaving = id_named(&runtime, "2026-12-19_読書会_第14回");
    let key = sidebar::session_widget_key(&leaving);
    let before: Vec<SessionId> = runtime.state.shelf_view_cached().shown.clone();
    let index = before.iter().position(|id| id == &leaving).expect("row");
    let expected = before.get(index + 1).cloned().expect("next row");

    runtime.update(|_, tx| tx.focus(key.clone(), true));
    settle(&mut runtime, 4);
    assert_eq!(focused_key(&runtime).as_deref(), Some(key.as_str()));
    assert_eq!(runtime.state.focus_session.as_ref(), Some(&leaving));
    assert_ne!(expected, before[0]);

    runtime.update(|state, _| state.archive_session(&leaving));
    settle(&mut runtime, 4);
    assert_eq!(runtime.state.focus_session.as_ref(), Some(&expected));
    assert_eq!(runtime.state.open_session_id(), None);
    assert_eq!(
        focused_key(&runtime).as_deref(),
        Some(sidebar::session_widget_key(&expected).as_str())
    );
}

#[test]
fn closing_saves_the_top_row_when_away_from_selection_and_reopening_restores_both() {
    let mut runtime = sessions_state();
    let id = id_named(&runtime, "2026-12-08_座談会_街の本屋");
    runtime.update(|_, tx| tx.scroll_to_y("transcript", 900.0));
    settle(&mut runtime, 6);
    let rows = runtime.state.transcript().rows().to_vec();
    let shown = runtime.state.shown.clone();
    let top_index = runtime.state.visible.start;
    assert!(top_index > 0, "transcript did not scroll");
    let top_row = rows[shown[top_index]].id;
    let selected_row = rows[shown[0]].id;

    runtime.update(|state, _| {
        state.selected = Some(rid(selected_row));
        state.flush_sessions();
    });
    runtime.update(|state, tx| state.new_recording(tx));
    settle(&mut runtime, 4);
    runtime.update(|state, _| state.flush_sessions());
    let saved = runtime.state.sessions.load(&id).expect("saved session");
    assert_eq!(saved.last_viewed_row, Some(selected_row));
    assert_eq!(saved.last_top_row, Some(top_row));

    let short = id_named(&runtime, "2026-12-19_読書会_第14回");
    runtime.update(|state, _| state.open_session(&short));
    settle(&mut runtime, 6);
    let (short_offset, short_max) = transcript_scroll(&runtime);
    assert_eq!(short_max, 0.0, "short session scrolled: {short_offset}");

    runtime.update(|state, _| state.open_session(&id));
    settle(&mut runtime, 10);
    assert_eq!(runtime.state.selected, Some(rid(selected_row)));
    let (offset, _) = transcript_scroll(&runtime);
    assert!(offset > 20.0, "scroll place was not restored: {offset}");
    let rows = runtime.state.transcript().rows();
    let visible = runtime.state.visible.clone();
    assert_eq!(
        visible.start, top_index,
        "the saved top row must sit at the top of the transcript, visible={visible:?}"
    );
    assert!(
        runtime
            .state
            .shown
            .get(visible.start)
            .and_then(|&row_index| rows.get(row_index))
            .is_some_and(|row| row.id == top_row),
        "the saved top row is not the top row in {visible:?}"
    );
}

#[test]
fn rows_keep_an_eight_point_margin_and_line_up_with_section_labels() {
    let mut runtime = sessions_state();
    close_open(&mut runtime);
    let sidebar = element(&runtime, "sidebar").expect("sidebar");
    assert_eq!(sidebar.rect[0], 0.0);
    let id = id_named(&runtime, "2026-12-08_座談会_街の本屋");
    let row = element(&runtime, &sidebar::session_widget_key(&id)).expect("row");
    assert_eq!(row.rect[0], 8.0, "row left margin");
    assert!(
        row.rect[0] + row.rect[2] <= sidebar.rect[2] - 8.0 + 0.01,
        "row paints over the sidebar border: {row:?} inside {sidebar:?}"
    );
    let name = runtime
        .elements()
        .into_iter()
        .find(|element| element.text.as_deref() == Some("2026-12-08_座談会_街の本屋"))
        .expect("row name");
    assert_eq!(
        name.rect[0], 18.0,
        "row name starts 18px from the window edge"
    );
    runtime.update(|state, _| state.capture_running_named("2026-12-23_編集会議", 41, 3_092, 540));
    settle(&mut runtime, 4);
    for label in ["文字起こし", "アーカイブ", "詳細設定"] {
        let text = runtime
            .elements()
            .into_iter()
            .find(|element| element.text.as_deref() == Some(label))
            .expect("section label text");
        assert_eq!(text.rect[0], 18.0, "{label} starts at the same 18px edge");
    }
}

#[test]
fn folded_running_shows_the_percentage_once_in_the_strip() {
    let mut runtime = sessions_state();
    runtime.update(|state, _| {
        state.capture_running_named("2026-12-23_編集会議", 41, 3_092, 540);
        state.capture_set_folded(true);
    });
    settle(&mut runtime, 4);
    assert!(element(&runtime, "header-running").is_none());
    assert!(element(&runtime, "sidebar").is_none());
    let strip = element(&runtime, "strip-state").expect("strip state");
    assert_eq!(strip.text.as_deref(), Some("文字起こし中"));
}

#[test]
fn strip_names_loading_pausing_cancelling_and_discarding_and_keeps_primary_action() {
    let mut runtime = sessions_state();
    runtime.update(|state, _| {
        state.capture_paused_named("2026-12-23_編集会議");
        state.resume_view();
    });
    settle(&mut runtime, 4);
    assert_eq!(
        element(&runtime, "strip-state").and_then(|e| e.text),
        Some("モデルを読み込み中".to_owned())
    );
    runtime.update(|state, _| {
        state.worker_event(JobId(1), WorkerEvent::Ready);
    });
    settle(&mut runtime, 3);
    assert_eq!(
        element(&runtime, "strip-state").and_then(|e| e.text),
        Some("文字起こし中".to_owned())
    );

    runtime.update(|_, tx| tx.focus("primary-action", true));
    settle(&mut runtime, 2);
    runtime.update(|state, _| state.pause_view());
    settle(&mut runtime, 3);
    assert_eq!(
        element(&runtime, "strip-state").and_then(|e| e.text),
        Some("一時停止中…".to_owned())
    );
    let primary = element(&runtime, "primary-action").expect("primary action stays");
    assert_eq!(primary.label.as_deref(), Some("一時停止中…"));
    assert!(primary.disabled);
    assert_eq!(focused_key(&runtime).as_deref(), Some("primary-action"));

    runtime.update(|state, _| state.cancel_view());
    settle(&mut runtime, 3);
    assert_eq!(
        element(&runtime, "strip-state").and_then(|e| e.text),
        Some("中止中…".to_owned())
    );
    let primary = element(&runtime, "primary-action").expect("primary action stays");
    assert_eq!(primary.label.as_deref(), Some("中止中…"));
    assert!(primary.disabled);
    assert_eq!(focused_key(&runtime).as_deref(), Some("primary-action"));
    runtime_press(&mut runtime, Key::Text(" ".into()), Mods::default());
    assert!(matches!(
        runtime.state.view_job().map(|job| job.phase),
        Some(Phase::Cancelling { killed: false })
    ));

    runtime.update(|state, _| {
        state.worker_event(JobId(1), WorkerEvent::Cancelled);
        state.worker_exited(JobId(1), Some(0));
    });
    settle(&mut runtime, 3);
    assert!(runtime.state.open_session_id().is_none());
    assert!(element(&runtime, "strip-state").is_none());
    assert!(element(&runtime, "no-session-open").is_some());
}

#[test]
fn ctrl_o_does_not_open_the_file_dialog_over_settings() {
    let mut runtime = sessions_state();
    runtime.update(|state, _| {
        state.set_screen(ActiveScreen::Settings(SettingsSection::Appearance));
    });
    settle(&mut runtime, 4);
    press_command(&mut runtime, 'o');
    assert!(!runtime.state.file_dialog_open);
    runtime.update(|state, _| state.set_screen(ActiveScreen::Workspace));
    settle(&mut runtime, 4);
    press_command(&mut runtime, 'o');
    assert!(
        runtime.state.file_dialog_open,
        "Ctrl+O opens the dialog on the workspace"
    );
}

#[test]
fn opening_a_failed_session_shows_its_reason_and_then_the_failed_strip() {
    let mut runtime = sessions_state();
    runtime.update(|state, _| state.capture_failed_named("2026-12-17_定例打ち合わせ"));
    settle(&mut runtime, 4);
    let notice = element(&runtime, "strip-notice").expect("failure notice");
    assert!(!notice.exiting);
    let dismiss = element(&runtime, "notice-dismiss").expect("close notice");
    assert_eq!(dismiss.label.as_deref(), Some("閉じる"));
    assert!(element(&runtime, "failure-resume").is_some());
    assert!(element(&runtime, "failure-setup-again").is_some());
    assert!(runtime.elements().into_iter().any(|element| {
        element
            .text
            .as_deref()
            .is_some_and(|text| text.contains("音声ファイルを開けませんでした"))
    }));
    runtime.click("notice-dismiss");
    settle(&mut runtime, 4);
    assert!(element(&runtime, "strip-notice").is_none());
    assert_eq!(
        element(&runtime, "strip-state").and_then(|e| e.text),
        Some("失敗".to_owned())
    );
    let times = element(&runtime, "strip-times").expect("failed progress");
    assert!(
        times
            .text
            .as_deref()
            .is_some_and(|t| t.contains("0:12:33") && t.contains("0:46:10"))
    );
}

#[test]
fn focus_follows_a_focused_row_moved_to_the_open_archive() {
    let mut runtime = sessions_state();
    close_open(&mut runtime);
    runtime.update(|state, _| state.capture_set_archive_open(true));
    settle(&mut runtime, 4);
    let moving = id_named(&runtime, "2026-12-19_読書会_第14回");
    let key = sidebar::session_widget_key(&moving);
    runtime.update(|_, tx| tx.focus(key.clone(), true));
    settle(&mut runtime, 4);
    assert_eq!(focused_key(&runtime).as_deref(), Some(key.as_str()));

    runtime.update(|state, _| state.archive_session(&moving));
    settle(&mut runtime, 6);
    assert_eq!(runtime.state.focus_session.as_ref(), Some(&moving));
    assert_eq!(focused_key(&runtime).as_deref(), Some(key.as_str()));
    assert!(
        runtime
            .state
            .shelf_view_cached()
            .archive
            .iter()
            .any(|row| row.id == moving)
    );
    assert!(
        runtime
            .state
            .shelf_view_cached()
            .main
            .iter()
            .all(|row| row.id != moving)
    );
}

#[test]
fn closing_saves_the_selected_row_alone_when_it_is_on_screen() {
    let mut runtime = sessions_state();
    let id = id_named(&runtime, "2026-12-08_座談会_街の本屋");
    runtime.update(|_, tx| tx.scroll_to_y("transcript", 0.0));
    settle(&mut runtime, 6);
    let row = runtime.state.transcript().rows()[0].id;
    runtime.update(|state, _| state.selected = Some(rid(row)));
    runtime.update(|state, tx| state.new_recording(tx));
    settle(&mut runtime, 4);
    runtime.update(|state, _| state.flush_sessions());
    let saved = runtime.state.sessions.load(&id).expect("saved session");
    assert_eq!(saved.last_viewed_row, Some(row));
    assert_eq!(saved.last_top_row, None);

    runtime.update(|state, _| state.open_session(&id));
    settle(&mut runtime, 8);
    assert_eq!(runtime.state.selected, Some(rid(row)));
}

#[test]
fn drawing_never_checks_the_disk_and_window_check_finds_a_moved_recording() {
    let mut runtime = sessions_state();
    let id = id_named(&runtime, "2026-12-19_読書会_第14回");
    let path: PathBuf = runtime
        .state
        .sessions
        .sessions()
        .iter()
        .find(|stored| stored.id == id)
        .map(|stored| PathBuf::from(&stored.session.recording))
        .expect("recording path");
    assert!(path.is_file());
    fs::remove_file(&path).expect("remove recording");

    runtime.update(|state, _| {
        state.shelf.archive_open = true;
        state.bump_shelf();
    });
    settle(&mut runtime, 6);
    let missing = runtime
        .state
        .shelf_view_cached()
        .main
        .iter()
        .find(|row| row.id == id)
        .map(|row| row.recording_missing);
    assert_eq!(
        missing,
        Some(false),
        "drawing found the deleted file without a background check"
    );

    runtime.update(|state, _| {
        state.request_presence_all();
        state.wait_for_presence();
    });
    settle(&mut runtime, 3);
    let missing = runtime
        .state
        .shelf_view_cached()
        .main
        .iter()
        .find(|row| row.id == id)
        .map(|row| row.recording_missing);
    assert_eq!(missing, Some(true));
}

#[test]
fn unreadable_session_folders_are_reported_with_their_count() {
    let temp = tempfile::tempdir().expect("temp");
    let root = temp.path().join("data");
    let library = umayado_sessions::Library::open(&root).expect("open library");
    fs::create_dir_all(root.join("records").join("not-a-session-id")).expect("bad folder");
    let mut session = Session::new(
        "/audio/ok.wav",
        "/out/ok.txt",
        ModelSelection {
            asr: ModelChoice::File(JobPath::from("models/asr.gguf".to_owned())),
            vad: ModelChoice::File(JobPath::from("models/vad.gguf".to_owned())),
            diarization: None,
        },
        RunModels {
            asr: "asr".to_owned(),
            vad: "vad".to_owned(),
            diarization: None,
        },
        library.labels().expect("labels").first().id,
        1_700_000_000_000,
    );
    session.status = SessionStatus::Done {
        lines: 1,
        length: SamplePos::new(u16::MAX as u64),
        skipped: None,
    };
    library.create(session).expect("create");
    let spec = rune::AppSpec::without_init("test", (1000.0, 700.0), view);
    let handle = rune::App::new(spec).handle();
    let state = UiState::with_sessions(
        handle,
        host_for(true),
        None,
        false,
        None,
        SessionsOrigin::At(root),
    );
    let mut runtime = Runtime::new(state, view, (1000.0, 700.0), rune::Env::new(true, 1.0));
    settle(&mut runtime, 4);
    assert!(matches!(
        runtime.state.notice(),
        Some((Notice::Unreadable, ref message)) if message.contains('1')
    ));
    assert!(element(&runtime, "strip-notice").is_some());
}

fn sidebar_width(runtime: &Runtime<UiState>) -> f32 {
    element(runtime, "sidebar").expect("sidebar").rect[2]
}

fn drag_grip(runtime: &mut Runtime<UiState>, from: (f32, f32), to: (f32, f32)) {
    runtime.pointer_move(from.0, from.1);
    runtime.frame(1.0 / 60.0);
    runtime.pointer_down(from.0, from.1);
    runtime.frame(1.0 / 60.0);
    runtime.pointer_move(to.0, to.1);
    runtime.frame(1.0 / 60.0);
    runtime.pointer_up(to.0, to.1);
    settle(runtime, 4);
}

#[test]
fn dragging_the_edge_sets_the_width_clamps_it_and_folds_past_fifty_points() {
    let mut runtime = sessions_state();
    assert_eq!(sidebar_width(&runtime), 288.0);
    let grip = element(&runtime, "sidebar-grip").expect("grip");
    let start = (grip.rect[0] + grip.rect[2] * 0.5, grip.rect[1] + 100.0);
    drag_grip(&mut runtime, start, (start.0 + 52.0, start.1));
    assert_eq!(sidebar_width(&runtime), 340.0);

    let grip = element(&runtime, "sidebar-grip").expect("grip");
    let start = (grip.rect[0] + grip.rect[2] * 0.5, grip.rect[1] + 100.0);
    drag_grip(&mut runtime, start, (start.0 + 500.0, start.1));
    assert_eq!(sidebar_width(&runtime), 460.0);

    let grip = element(&runtime, "sidebar-grip").expect("grip");
    let start = (grip.rect[0] + grip.rect[2] * 0.5, grip.rect[1] + 100.0);
    drag_grip(&mut runtime, start, (start.0 - 240.0, start.1));
    assert_eq!(sidebar_width(&runtime), 220.0);
    assert!(!runtime.state.folded);

    let grip = element(&runtime, "sidebar-grip").expect("grip");
    let start = (grip.rect[0] + grip.rect[2] * 0.5, grip.rect[1] + 100.0);
    drag_grip(&mut runtime, start, (start.0 - 100.0, start.1));
    assert!(runtime.state.folded);
    assert_eq!(runtime.state.settings.sidebar.width, Some(220));
    assert!(element(&runtime, "sidebar").is_none());
    let grip = element(&runtime, "sidebar-grip").expect("folded grip");
    assert_eq!(grip.rect[0], -3.0);

    drag_grip(&mut runtime, (1.0, 100.0), (301.0, 100.0));
    assert!(!runtime.state.folded);
    assert_eq!(sidebar_width(&runtime), 301.0);
}

#[test]
fn arrow_keys_move_the_focused_edge_and_fold_at_the_minimum() {
    let mut runtime = sessions_state();
    runtime.update(|_, tx| tx.focus("sidebar-grip", true));
    settle(&mut runtime, 3);
    for expected in [272.0, 256.0, 240.0, 224.0] {
        runtime_press(&mut runtime, Key::Left, Mods::default());
        assert_eq!(sidebar_width(&runtime), expected);
    }
    runtime_press(&mut runtime, Key::Left, Mods::default());
    assert_eq!(sidebar_width(&runtime), 220.0);
    runtime_press(&mut runtime, Key::Left, Mods::default());
    assert!(runtime.state.folded);
    runtime_press(&mut runtime, Key::Right, Mods::default());
    assert!(!runtime.state.folded);
    assert_eq!(sidebar_width(&runtime), 220.0);
    for expected in [236.0, 252.0] {
        runtime_press(&mut runtime, Key::Right, Mods::default());
        assert_eq!(sidebar_width(&runtime), expected);
    }
}

#[test]
fn fold_keeps_the_width_from_before_and_saves_width_and_fold_in_the_settings_file() {
    let temp = tempfile::tempdir().expect("temp");
    let settings_path = temp.path().join("settings.txt");
    let mut runtime = sessions_state();
    runtime.state.settings_path = Some(settings_path.clone());
    let grip = element(&runtime, "sidebar-grip").expect("grip");
    let start = (grip.rect[0] + grip.rect[2] * 0.5, grip.rect[1] + 100.0);
    drag_grip(&mut runtime, start, (start.0 + 52.0, start.1));
    assert_eq!(sidebar_width(&runtime), 340.0);
    press_command(&mut runtime, 'b');
    assert!(runtime.state.folded);
    let saved = settings_file::load(&settings_path).expect("saved settings");
    assert_eq!(saved.sidebar.width, Some(340));
    assert!(saved.sidebar.folded);
    press_command(&mut runtime, 'b');
    assert!(!runtime.state.folded);
    assert_eq!(sidebar_width(&runtime), 340.0);

    let spec = rune::AppSpec::without_init("test", (1000.0, 700.0), view);
    let handle = rune::App::new(spec).handle();
    let reloaded = UiState::new(handle, host_for(true), None, false, Some(settings_path));
    assert_eq!(reloaded.settings.sidebar.width, Some(340));
    assert!(!reloaded.folded);
}

#[test]
fn at_six_hundred_forty_a_wide_drag_stops_at_the_window_minus_340() {
    let mut runtime = sessions_state();
    runtime.set_viewport((640.0, 700.0), 1.0);
    settle(&mut runtime, 4);
    assert_eq!(sidebar_width(&runtime), 268.0);
    let grip = element(&runtime, "sidebar-grip").expect("grip");
    let start = (grip.rect[0] + grip.rect[2] * 0.5, grip.rect[1] + 100.0);
    drag_grip(&mut runtime, start, (start.0 + 200.0, start.1));
    assert_eq!(sidebar_width(&runtime), 300.0);
}

fn commit_search(runtime: &mut Runtime<UiState>, text: &str) {
    runtime.ime(rune::Ime::Commit(text.to_owned()));
    settle(runtime, 4);
}

fn focus_search(runtime: &mut Runtime<UiState>) {
    press_command(runtime, 'k');
    settle(runtime, 4);
}

#[test]
fn ctrl_k_unfolds_focuses_search_and_typing_narrows_the_list() {
    let mut runtime = sessions_state();
    runtime.update(|state, _| state.capture_set_folded(true));
    settle(&mut runtime, 4);
    assert!(element(&runtime, "sidebar").is_none());
    focus_search(&mut runtime);
    assert!(!runtime.state.folded);
    assert_eq!(focused_key(&runtime).as_deref(), Some("search-input"));
    assert!(element(&runtime, "sidebar").is_some());

    commit_search(&mut runtime, "対談");
    assert_eq!(runtime.state.search_edit.text, "対談");
    assert_eq!(runtime.state.shelf.filter.search, "対談");
    let view = runtime.state.shelf_view_cached();
    assert_eq!(view.main.len(), 1);
    assert_eq!(
        view.main[0].name,
        "2026-12-15_対談_装丁の話_ロングバージョン_録り直し分を含む"
    );
    assert!(!view.main[0].marks.is_empty());
    drop(view);
    assert!(element(&runtime, "search-clear").is_some());

    runtime_press(&mut runtime, Key::Text("f".into()), Mods::default());
    assert_eq!(runtime.state.search_edit.text, "対談f");
    assert!(element(&runtime, "session-filter-menu").is_none());
    assert_eq!(focused_key(&runtime).as_deref(), Some("search-input"));
}

#[test]
fn ctrl_k_selects_existing_search_text_and_shortcuts_work_while_search_has_focus() {
    let mut runtime = sessions_state();
    focus_search(&mut runtime);
    commit_search(&mut runtime, "対談");
    focus_search(&mut runtime);
    assert_eq!(focused_key(&runtime).as_deref(), Some("search-input"));
    assert_eq!(runtime.state.search_edit.selected(), "対談");
    commit_search(&mut runtime, "読書会");
    assert_eq!(runtime.state.search_edit.text, "読書会");

    press_command(&mut runtime, 'b');
    assert!(runtime.state.folded);
    assert!(!runtime.state.search_focused);
    press_command(&mut runtime, 'b');
    assert!(!runtime.state.folded);
    assert_ne!(focused_key(&runtime).as_deref(), Some("search-input"));
    assert!(
        focused_key(&runtime)
            .as_deref()
            .is_some_and(|key| key.starts_with("session-")),
        "unfolding did not focus a row: {:?}",
        focused_key(&runtime)
    );

    let first = runtime
        .state
        .open_session_id()
        .cloned()
        .expect("open session");
    let expected = runtime
        .state
        .shelf_view_cached()
        .next_session(Some(&first))
        .cloned()
        .expect("next session");
    focus_search(&mut runtime);
    press_control_tab(&mut runtime, false);
    assert_eq!(runtime.state.open_session_id(), Some(&expected));
    assert_eq!(focused_key(&runtime).as_deref(), Some("search-input"));

    press_command(&mut runtime, 'o');
    assert!(runtime.state.file_dialog_open);

    let mut setup = sessions_state();
    focus_search(&mut setup);
    commit_search(&mut setup, "対談");
    press_command(&mut setup, 'n');
    assert!(setup.state.shows_workbench());
    assert!(!setup.state.search_focused);
    assert!(element(&setup, "workbench-screen").is_some());
}

#[test]
fn search_escape_clears_then_leaves_the_field_and_enter_and_down_move_to_the_list() {
    let mut runtime = sessions_state();
    focus_search(&mut runtime);
    commit_search(&mut runtime, "読書会");
    assert_eq!(runtime.state.shelf_view_cached().main.len(), 1);
    let reading = id_named(&runtime, "2026-12-19_読書会_第14回");
    runtime_press(&mut runtime, Key::Enter, Mods::default());
    settle(&mut runtime, 4);
    assert_eq!(runtime.state.open_session_id(), Some(&reading));
    assert_eq!(focused_key(&runtime).as_deref(), Some("search-input"));

    runtime_press(&mut runtime, Key::Down, Mods::default());
    assert_eq!(
        focused_key(&runtime).as_deref(),
        Some(sidebar::session_widget_key(&reading).as_str())
    );

    focus_search(&mut runtime);
    commit_search(&mut runtime, "対談");
    runtime_press(&mut runtime, Key::Escape, Mods::default());
    assert_eq!(runtime.state.search_edit.text, "");
    assert_eq!(runtime.state.shelf.filter.search, "");
    assert_eq!(focused_key(&runtime).as_deref(), Some("search-input"));
    let clear = element(&runtime, "search-clear").expect("clear hidden");
    assert_eq!(clear.rect[2], 0.0);
    runtime_press(&mut runtime, Key::Escape, Mods::default());
    assert_ne!(focused_key(&runtime).as_deref(), Some("search-input"));
    assert!(!runtime.state.search_focused);

    focus_search(&mut runtime);
    commit_search(&mut runtime, "対談");
    runtime.click("search-clear");
    settle(&mut runtime, 4);
    assert_eq!(runtime.state.search_edit.text, "");
    assert_eq!(focused_key(&runtime).as_deref(), Some("search-input"));
}

#[test]
fn composition_keys_never_clear_open_or_leave_search() {
    let mut runtime = sessions_state();
    let before = runtime.state.open_session_id().cloned();
    focus_search(&mut runtime);
    commit_search(&mut runtime, "対談");
    runtime.ime(rune::Ime::Preedit(
        "ろくりなおし".to_owned(),
        Some((0, 18)),
        Vec::new(),
    ));
    settle(&mut runtime, 2);
    assert!(runtime.state.search_edit.is_composing());
    runtime_press(&mut runtime, Key::Escape, Mods::default());
    runtime_press(&mut runtime, Key::Enter, Mods::default());
    runtime_press(&mut runtime, Key::Down, Mods::default());
    runtime_press(&mut runtime, Key::Text(" ".into()), Mods::default());
    assert_eq!(runtime.state.search_edit.text, "対談");
    assert_eq!(runtime.state.open_session_id().cloned(), before);
    assert_eq!(focused_key(&runtime).as_deref(), Some("search-input"));
    runtime.ime(rune::Ime::Commit("録り直し".into()));
    settle(&mut runtime, 4);
    assert_eq!(runtime.state.search_edit.text, "対談録り直し");
}

#[test]
fn filter_menu_toggles_labels_and_states_stays_open_and_clears_from_the_line() {
    let mut runtime = sessions_state();
    let row_before = {
        let id = id_named(&runtime, "2026-12-08_座談会_街の本屋");
        element(&runtime, &sidebar::session_widget_key(&id))
            .expect("row")
            .rect
    };
    runtime.click("session-filter-trigger");
    settle(&mut runtime, 4);
    assert!(element(&runtime, "session-filter-menu").is_some());
    assert_eq!(
        focused_key(&runtime).as_deref(),
        Some("session-filter-label-1")
    );
    let row_after = {
        let id = id_named(&runtime, "2026-12-08_座談会_街の本屋");
        element(&runtime, &sidebar::session_widget_key(&id))
            .expect("row")
            .rect
    };
    assert_eq!(row_before, row_after, "opening the menu pushed the rows");

    runtime.click("session-filter-label-1");
    settle(&mut runtime, 4);
    assert!(
        element(&runtime, "session-filter-menu").is_some(),
        "menu closed after choosing"
    );
    assert!(
        runtime
            .state
            .shelf
            .filter
            .labels
            .contains(&umayado_ui_model::session::LabelId::new(1))
    );
    let line = element(&runtime, "session-filter-line").expect("filter line");
    assert!(line.rect[1] >= sidebar::RECORD_HEADER_HEIGHT - 0.01);
    let names = element(&runtime, "session-filter-names").expect("filter names");
    assert_eq!(names.text.as_deref(), Some("未着手"));
    let count = element(&runtime, "session-filter-count").expect("filter count");
    let expected = runtime.state.shelf_view_cached().main.len().to_string();
    assert_eq!(
        count.text.as_deref(),
        Some(format!("{expected} 件").as_str())
    );

    runtime_press(&mut runtime, Key::Down, Mods::default());
    let second_focus = focused_key(&runtime).expect("moved in menu");
    assert_ne!(second_focus, "session-filter-label-1");

    runtime.click("session-filter-state-failed");
    settle(&mut runtime, 4);
    assert!(
        runtime
            .state
            .shelf
            .filter
            .states
            .contains(&umayado_ui_model::shelf::SessionState::Failed)
    );
    assert!(element(&runtime, "session-filter-menu").is_some());
    let names = element(&runtime, "session-filter-names").expect("filter names");
    assert_eq!(names.text.as_deref(), Some("未着手、失敗"));
    assert_eq!(
        runtime.state.shelf_view_cached().main.len(),
        1,
        "未着手 and 失敗 leaves only the failed session"
    );

    runtime_press(&mut runtime, Key::Escape, Mods::default());
    assert!(element(&runtime, "session-filter-menu").is_none());
    assert_eq!(
        focused_key(&runtime).as_deref(),
        Some("session-filter-trigger")
    );
    assert!(element(&runtime, "session-filter-line").is_some());
    runtime.click("session-filter-clear");
    settle(&mut runtime, 4);
    assert!(!runtime.state.shelf.filter.is_filtered());
    assert!(element(&runtime, "session-filter-line").is_none());
    assert_eq!(
        focused_key(&runtime).as_deref(),
        Some("session-filter-trigger")
    );

    runtime_press(&mut runtime, Key::Text("f".into()), Mods::default());
    settle(&mut runtime, 4);
    assert!(element(&runtime, "session-filter-menu").is_some());
}

#[test]
fn nothing_matches_names_the_filter_with_its_way_out() {
    let mut runtime = sessions_state();
    runtime.update(|state, _| {
        state.toggle_session_label_filter(umayado_ui_model::session::LabelId::new(3));
        state.toggle_session_state_filter(umayado_ui_model::shelf::SessionState::Paused);
    });
    settle(&mut runtime, 4);
    assert!(runtime.state.shelf_view_cached().main.is_empty());
    assert_eq!(
        element(&runtime, "session-filter-names")
            .and_then(|e| e.text)
            .as_deref(),
        Some("仕上げ済み、一時停止")
    );
    assert_eq!(
        element(&runtime, "session-filter-count")
            .and_then(|e| e.text)
            .as_deref(),
        Some("0 件")
    );
    assert!(element(&runtime, "session-filter-reset").is_none());
    assert!(
        runtime
            .elements()
            .into_iter()
            .any(|element| element.text.as_deref() == Some("一致するセッションはありません"))
    );
    runtime.click("session-filter-clear");
    settle(&mut runtime, 4);
    assert!(!runtime.state.shelf_view_cached().main.is_empty());

    focus_search(&mut runtime);
    commit_search(&mut runtime, "ないはず");
    runtime.update(|state, _| {
        state.toggle_session_state_filter(umayado_ui_model::shelf::SessionState::Done);
    });
    settle(&mut runtime, 4);
    assert!(runtime.state.shelf_view_cached().main.is_empty());
    let reset = element(&runtime, "session-filter-reset").expect("reset button");
    assert_eq!(reset.label.as_deref(), Some("検索と絞り込みを解除"));
    runtime.click("session-filter-reset");
    settle(&mut runtime, 4);
    assert_eq!(runtime.state.search_edit.text, "");
    assert!(!runtime.state.shelf.filter.is_narrowed());
    assert!(!runtime.state.shelf_view_cached().main.is_empty());
    assert_eq!(focused_key(&runtime).as_deref(), Some("search-input"));
}

#[test]
fn search_lists_archive_hits_under_their_heading_and_shrinks_running_to_one_line() {
    let mut runtime = sessions_state();
    runtime.update(|state, _| {
        state.capture_running_named("2026-12-23_編集会議", 41, 3_092, 540);
    });
    settle(&mut runtime, 4);
    focus_search(&mut runtime);
    commit_search(&mut runtime, "古書市");
    let view = runtime.state.shelf_view_cached();
    assert_eq!(view.main.len(), 0);
    assert_eq!(view.archive_count, 1);
    assert!(view.archive_open);
    assert_eq!(view.archive[0].name, "2026-11-28_座談会_古書市");
    drop(view);
    assert!(element(&runtime, "search-archive-heading").is_some());
    assert!(element(&runtime, "work-toggle").is_none());
    assert!(element(&runtime, "work-collapsed").is_some());
    assert_eq!(
        element(&runtime, "work-collapsed-label")
            .and_then(|e| e.text)
            .as_deref(),
        Some("文字起こし中 41%")
    );
    let id = id_named(&runtime, "2026-11-28_座談会_古書市");
    assert!(element(&runtime, &sidebar::session_widget_key(&id)).is_some());
}

#[test]
fn hovering_a_long_name_waits_moves_fades_both_edges_and_returns_on_leave() {
    let mut runtime = sessions_state();
    let id = id_named(
        &runtime,
        "2026-12-15_対談_装丁の話_ロングバージョン_録り直し分を含む",
    );
    let key = sidebar::session_widget_key(&id);
    let row = element(&runtime, &key).expect("row");
    let base = Instant::now();
    runtime.update(|state, _| state.flow_now_override = Some(base));
    runtime.pointer_move(row.rect[0] + 60.0, row.rect[1] + 20.0);
    settle(&mut runtime, 3);
    let hovered = element(&runtime, &key).expect("hovered row");
    assert!(hovered.hover > 0.0, "row was not hovered: {hovered:?}");
    let hidden = runtime.state.flow.offset_for(&key);
    assert_eq!(hidden, 0.0);
    assert_eq!(runtime.state.flow.fades_for(&key), (0.0, 36.0));
    assert!(
        runtime.wake_deadline().is_some(),
        "waiting should ask for a wake"
    );

    runtime.update(|state, _| {
        state.flow_now_override = Some(base + Duration::from_millis(500 + 250));
    });
    settle(&mut runtime, 2);
    let offset = runtime.state.flow.offset_for(&key);
    assert!((offset - 15.0).abs() < 2.0, "moving offset {offset}");
    let (left, right) = runtime.state.flow.fades_for(&key);
    assert!((left - 15.0).abs() < 2.0, "left fade {left}");
    assert!((right - 36.0).abs() < 1.0, "right fade {right}");

    runtime.update(|state, _| {
        state.flow_now_override = Some(base + Duration::from_millis(500 + 2100));
    });
    settle(&mut runtime, 2);
    let offset = runtime.state.flow.offset_for(&key);
    assert!(offset > 100.0, "at the end {offset}");
    let (left, right) = runtime.state.flow.fades_for(&key);
    assert_eq!((left, right), (36.0, 0.0));

    runtime.pointer_move(900.0, 650.0);
    settle(&mut runtime, 3);
    assert_eq!(runtime.state.flow.offset_for(&key), 0.0);
    assert_eq!(runtime.state.flow.fades_for(&key), (0.0, 36.0));
}

#[test]
fn names_that_fit_never_move_and_reduced_motion_shows_the_full_tooltip() {
    let mut runtime = sessions_state();
    let fitting = id_named(&runtime, "2026-12-05_トークイベント");
    let fitting_key = sidebar::session_widget_key(&fitting);
    let base = Instant::now();
    runtime.update(|state, _| state.flow_now_override = Some(base));
    let row = element(&runtime, &fitting_key).expect("row");
    runtime.pointer_move(row.rect[0] + 60.0, row.rect[1] + 20.0);
    runtime.update(|state, _| {
        state.flow_now_override = Some(base + Duration::from_millis(800));
    });
    settle(&mut runtime, 2);
    assert_eq!(runtime.state.flow.offset_for(&fitting_key), 0.0);
    assert_eq!(runtime.state.flow.fades_for(&fitting_key), (0.0, 0.0));

    runtime.pointer_move(900.0, 650.0);
    settle(&mut runtime, 2);
    runtime.set_system_reduced_motion(true);
    settle(&mut runtime, 4);
    assert!(runtime.state.flow.reduced_motion());
    let long = id_named(
        &runtime,
        "2026-12-15_対談_装丁の話_ロングバージョン_録り直し分を含む",
    );
    let long_key = sidebar::session_widget_key(&long);
    let row = element(&runtime, &long_key).expect("row");
    let help = element(&runtime, &long_key)
        .and_then(|element| element.help)
        .expect("full name tooltip");
    assert_eq!(
        help,
        "2026-12-15_対談_装丁の話_ロングバージョン_録り直し分を含む"
    );
    runtime.pointer_move(row.rect[0] + 60.0, row.rect[1] + 20.0);
    runtime.update(|state, _| {
        state.flow_now_override = Some(base + Duration::from_millis(1500));
    });
    settle(&mut runtime, 2);
    assert_eq!(runtime.state.flow.offset_for(&long_key), 0.0);
    assert_eq!(runtime.state.flow.fades_for(&long_key), (0.0, 36.0));
}

#[test]
fn header_name_flows_when_it_does_not_fit_and_stays_still_when_it_does() {
    let mut runtime = sessions_state();
    let id = id_named(&runtime, "2026-12-23_編集会議");
    runtime.update(|state, _| state.open_session(&id));
    settle(&mut runtime, 4);
    let base = Instant::now();
    runtime.update(|state, _| state.flow_now_override = Some(base));
    let view = element(&runtime, "flow-view-header-title").expect("header title view");
    assert!(runtime.state.flow.fades_for("header-title").0 == 0.0);
    assert!(runtime.state.flow.fades_for("header-title").1 == 0.0);
    runtime.pointer_move(view.rect[0] + 40.0, view.rect[1] + 9.0);
    runtime.update(|state, _| {
        state.flow_now_override = Some(base + Duration::from_millis(500 + 1500));
    });
    settle(&mut runtime, 3);
    assert_eq!(
        runtime.state.flow.offset_for("header-title"),
        0.0,
        "a fitting header name never moves"
    );
    runtime.set_viewport((640.0, 700.0), 1.0);
    settle(&mut runtime, 6);
    let long = id_named(
        &runtime,
        "2026-12-15_対談_装丁の話_ロングバージョン_録り直し分を含む",
    );
    runtime.update(|state, _| state.open_session(&long));
    settle(&mut runtime, 6);
    let view = element(&runtime, "flow-view-header-title").expect("header title view");
    let content = element(&runtime, "file-name").expect("header title content");
    assert!(
        content.rect[2] > view.rect[2],
        "header name should overflow at 640: {:?} {:?}",
        content.rect,
        view.rect
    );
    runtime.pointer_move(900.0, 650.0);
    settle(&mut runtime, 2);
    runtime.update(|state, _| {
        state.flow_now_override = Some(base + Duration::from_millis(2000));
    });
    runtime.pointer_move(view.rect[0] + 25.0, view.rect[1] + 9.0);
    settle(&mut runtime, 2);
    runtime.update(|state, _| {
        state.flow_now_override = Some(base + Duration::from_millis(2000 + 500 + 250));
    });
    settle(&mut runtime, 2);
    let offset = runtime.state.flow.offset_for("header-title");
    assert!(offset > 5.0, "header name did not start moving: {offset}");
}

#[test]
fn a_search_hit_in_the_hidden_part_is_shifted_into_view_at_rest() {
    let mut runtime = sessions_state();
    focus_search(&mut runtime);
    commit_search(&mut runtime, "録り直し");
    settle(&mut runtime, 8);
    let id = id_named(
        &runtime,
        "2026-12-15_対談_装丁の話_ロングバージョン_録り直し分を含む",
    );
    let key = sidebar::session_widget_key(&id);
    let hidden = runtime.state.flow.offset_for(&key);
    assert!(hidden > 20.0, "hidden hit was not shifted: {hidden}");
    let (left, right) = runtime.state.flow.fades_for(&key);
    assert!(left > 0.0, "hidden left text should fade");
    assert!(right <= 36.0);
}

#[test]
fn keyboard_focus_starts_the_long_name_flow_and_blur_stops_it() {
    let mut runtime = sessions_state();
    let id = id_named(
        &runtime,
        "2026-12-15_対談_装丁の話_ロングバージョン_録り直し分を含む",
    );
    let key = sidebar::session_widget_key(&id);
    let base = Instant::now();
    runtime.update(|state, _| state.flow_now_override = Some(base));
    runtime.update(|_, tx| tx.focus(key.clone(), true));
    settle(&mut runtime, 3);
    runtime.update(|state, _| {
        state.flow_now_override = Some(base + Duration::from_millis(500 + 250));
    });
    settle(&mut runtime, 2);
    let offset = runtime.state.flow.offset_for(&key);
    assert!((offset - 15.0).abs() < 2.0, "focus flow offset {offset}");
    runtime.update(|_, tx| tx.blur());
    settle(&mut runtime, 3);
    assert_eq!(runtime.state.flow.offset_for(&key), 0.0);
    assert_eq!(runtime.state.flow.fades_for(&key), (0.0, 36.0));
}

#[test]
fn filter_menu_options_toggle_with_enter_and_space_and_keep_focus() {
    let mut runtime = sessions_state();
    runtime.click("session-filter-trigger");
    settle(&mut runtime, 4);
    assert_eq!(
        focused_key(&runtime).as_deref(),
        Some("session-filter-label-1")
    );
    runtime_press(&mut runtime, Key::Enter, Mods::default());
    assert!(
        runtime
            .state
            .shelf
            .filter
            .labels
            .contains(&umayado_ui_model::session::LabelId::new(1))
    );
    assert!(element(&runtime, "session-filter-menu").is_some());
    assert_eq!(
        focused_key(&runtime).as_deref(),
        Some("session-filter-label-1")
    );
    runtime_press(&mut runtime, Key::Text(" ".into()), Mods::default());
    assert!(
        !runtime
            .state
            .shelf
            .filter
            .labels
            .contains(&umayado_ui_model::session::LabelId::new(1))
    );
    assert!(element(&runtime, "session-filter-menu").is_some());
    runtime_press(&mut runtime, Key::Escape, Mods::default());
    assert!(element(&runtime, "session-filter-menu").is_none());
    assert_eq!(
        focused_key(&runtime).as_deref(),
        Some("session-filter-trigger")
    );
}

#[test]
fn a_running_session_at_640_keeps_room_for_the_header_name() {
    let mut runtime = sessions_state();
    runtime.update(|state, _| {
        state.capture_running_named("2026-12-23_編集会議", 41, 3_092, 540);
    });
    runtime.set_viewport((640.0, 700.0), 1.0);
    settle(&mut runtime, 40);
    let name = element(&runtime, "flow-view-header-title").expect("header name view");
    assert!(
        name.rect[2] >= 105.0,
        "header name got only {} px at 640: {:?}",
        name.rect[2],
        name.rect
    );
    let play = element(&runtime, "play-button").expect("play");
    let filter = element(&runtime, "filter-trigger").expect("filter");
    let primary = element(&runtime, "primary-action").expect("primary");
    let cancel = element(&runtime, "cancel-button").expect("cancel");
    assert!(
        name.rect[0] + name.rect[2] <= play.rect[0] + 0.01,
        "name={:?} play={:?} filter={:?} primary={:?} cancel={:?}",
        name.rect,
        play.rect,
        filter.rect,
        primary.rect,
        cancel.rect
    );
    assert!(play.rect[0] + play.rect[2] <= filter.rect[0] + 0.01);
    assert!(
        filter.rect[0] + filter.rect[2] <= primary.rect[0] + 0.01,
        "name={:?} play={:?} filter={:?} primary={:?} cancel={:?}",
        name.rect,
        play.rect,
        filter.rect,
        primary.rect,
        cancel.rect
    );
    assert!(primary.rect[0] + primary.rect[2] <= cancel.rect[0] + 0.01);
}

#[test]
fn folding_happens_fifty_points_below_the_minimum() {
    let mut runtime = sessions_state();
    runtime.update(|state, _| state.capture_set_sidebar_width(Some(220)));
    settle(&mut runtime, 4);
    let grip = element(&runtime, "sidebar-grip").expect("grip");
    let start = (grip.rect[0] + grip.rect[2] * 0.5, grip.rect[1] + 100.0);
    drag_grip(&mut runtime, start, (start.0 - 49.0, start.1));
    assert!(!runtime.state.folded, "49 below the minimum must not fold");
    let grip = element(&runtime, "sidebar-grip").expect("grip");
    let start = (grip.rect[0] + grip.rect[2] * 0.5, grip.rect[1] + 100.0);
    drag_grip(&mut runtime, start, (start.0 - 51.0, start.1));
    assert!(runtime.state.folded, "51 below the minimum must fold");
}

#[test]
fn narrow_width_hides_the_length_so_the_label_and_recording_missing_remain_whole() {
    let mut runtime = sessions_state();
    let length = runtime
        .elements()
        .into_iter()
        .find(|element| element.text.as_deref() == Some("0:24:39"));
    assert!(length.is_some(), "length missing at the normal width");
    runtime.update(|state, _| state.capture_set_sidebar_width(Some(220)));
    settle(&mut runtime, 6);
    assert!(
        sidebar_width(&runtime) < 264.0,
        "sidebar was not narrow: {}",
        sidebar_width(&runtime)
    );
    assert!(
        runtime
            .elements()
            .into_iter()
            .filter(|element| !element.exiting)
            .all(|element| element.text.as_deref() != Some("0:24:39")),
        "length still shown at 220 px"
    );
    let label = runtime
        .elements()
        .into_iter()
        .find(|element| !element.exiting && element.text.as_deref() == Some("修正中"))
        .expect("row label");
    assert!(!label.text_cut, "label was cut at 220 px: {label:?}");
    let missing = runtime
        .elements()
        .into_iter()
        .find(|element| !element.exiting && element.text.as_deref() == Some("音声なし"))
        .expect("recording missing sign");
    assert!(!missing.text_cut, "音声なし was cut: {missing:?}");
}

fn start_flow(runtime: &mut Runtime<UiState>, key: &str) {
    let row = element(runtime, key).expect("flow row");
    let base = Instant::now();
    runtime.update(|state, _| state.flow_now_override = Some(base));
    runtime.pointer_move(row.rect[0] + 60.0, row.rect[1] + 20.0);
    settle(runtime, 3);
    runtime.update(|state, _| {
        state.flow_now_override = Some(base + Duration::from_millis(800));
    });
    settle(runtime, 2);
    assert!(runtime.state.flow.offset_if_present(key).unwrap_or(0.0) > 1.0);
    assert!(runtime.wake_deadline().is_some());
}

fn assert_flow_stopped(runtime: &mut Runtime<UiState>, key: &str) {
    settle(runtime, 6);
    assert!(
        !runtime.state.flow.tracks(key),
        "flow kept state for a row that left the screen"
    );
    assert_eq!(runtime.state.flow.offset_if_present(key), None);
    assert_eq!(
        runtime.state.flow.last_wake(),
        None,
        "flow still asks for frames for a row that left the screen"
    );
}

#[test]
fn flow_stops_and_forgets_when_the_hovered_row_is_filtered_out() {
    let mut runtime = sessions_state();
    let id = id_named(
        &runtime,
        "2026-12-15_対談_装丁の話_ロングバージョン_録り直し分を含む",
    );
    let key = sidebar::session_widget_key(&id);
    start_flow(&mut runtime, &key);
    runtime.update(|state, _| state.capture_set_search("ないはず"));
    assert_flow_stopped(&mut runtime, &key);
}

#[test]
fn flow_stops_and_forgets_when_the_hovered_row_is_folded_or_deleted_or_setup_opens() {
    for action in 0..3 {
        let mut runtime = sessions_state();
        let id = id_named(
            &runtime,
            "2026-12-15_対談_装丁の話_ロングバージョン_録り直し分を含む",
        );
        let key = sidebar::session_widget_key(&id);
        start_flow(&mut runtime, &key);
        match action {
            0 => runtime.update(|state, _| state.capture_set_folded(true)),
            1 => runtime.update(|state, _| state.delete_session(&id)),
            _ => runtime.update(|state, tx| state.new_recording(tx)),
        }
        assert_flow_stopped(&mut runtime, &key);
    }
}

#[test]
fn flow_forgets_rows_that_scroll_away_and_does_not_grow_as_rows_come_and_go() {
    let mut runtime = sessions_state();
    runtime.update(|state, _| {
        let first = state.sessions.sessions()[0].session.clone();
        for index in 0..30_u64 {
            let mut session = Session::new(
                format!("/audio/extra-{index}.wav"),
                format!("/out/extra-{index}.txt"),
                first.models.clone(),
                first.model_ids.clone(),
                first.label,
                1 + index,
            );
            session.edited = 1 + index;
            session.status = SessionStatus::Done {
                lines: 1,
                length: SamplePos::new(16_000),
                skipped: None,
            };
            let _ = state.sessions.create(session);
        }
        state.bump_shelf();
        state.sync_shelf_focus();
    });
    settle(&mut runtime, 4);
    let id = id_named(
        &runtime,
        "2026-12-15_対談_装丁の話_ロングバージョン_録り直し分を含む",
    );
    let key = sidebar::session_widget_key(&id);
    let row = element(&runtime, &key).expect("long row");
    let base = Instant::now();
    runtime.update(|state, _| state.flow_now_override = Some(base));
    runtime.pointer_move(row.rect[0] + 60.0, row.rect[1] + 20.0);
    settle(&mut runtime, 3);
    runtime.update(|state, _| {
        state.flow_now_override = Some(base + Duration::from_millis(800));
    });
    settle(&mut runtime, 2);
    assert!(runtime.state.flow.offset_if_present(&key).unwrap_or(0.0) > 1.0);
    runtime.update(|_, tx| tx.scroll_to_y("session-list-scroll", 100_000.0));
    settle(&mut runtime, 6);
    assert!(
        element(&runtime, &key).is_none(),
        "the row did not scroll out of the virtual list"
    );
    assert_flow_stopped(&mut runtime, &key);

    let mut steady = sessions_state();
    let before = steady.state.flow.tracked_count();
    for _ in 0..4 {
        steady.update(|state, _| state.capture_set_search("ないはず"));
        settle(&mut steady, 4);
        steady.update(|state, _| state.capture_set_search(""));
        settle(&mut steady, 4);
    }
    let after = steady.state.flow.tracked_count();
    assert!(
        after <= before + 1,
        "flow grew from {before} to {after} as rows came and went"
    );
}

#[test]
fn fade_background_matches_the_real_rest_hover_press_and_open_fill() {
    let spec = rune::AppSpec::without_init("test", (1000.0, 700.0), view);
    let handle = rune::App::new(spec).handle();
    let mut state = UiState::new(handle, host_for(true), None, false, None);
    state.capture_load_sessions();
    let theme = state.settings.view.theme.resolve(false);
    let t = theme.tokens;
    let key = "session-test";
    let (fill, hover, press) = sidebar::row_surface(false, &t);
    assert_eq!(sidebar::row_background(&state, key, false, &t), fill);
    state.flow.hover_changed(key, true);
    assert_eq!(sidebar::row_background(&state, key, false, &t), hover);
    state.flow.set_pressed(Some(key));
    assert_eq!(sidebar::row_background(&state, key, false, &t), press);
    state.flow.set_pressed(None);
    state.flow.hover_changed(key, false);
    let (open_fill, open_hover, open_press) = sidebar::row_surface(true, &t);
    assert_eq!(sidebar::row_background(&state, key, true, &t), open_fill);
    state.flow.hover_changed(key, true);
    assert_eq!(sidebar::row_background(&state, key, true, &t), open_hover);
    state.flow.set_pressed(Some(key));
    assert_eq!(sidebar::row_background(&state, key, true, &t), open_press);
}

#[test]
fn flowing_frames_do_not_rebuild_the_view() {
    let mut runtime = sessions_state();
    let id = id_named(
        &runtime,
        "2026-12-15_対談_装丁の話_ロングバージョン_録り直し分を含む",
    );
    let key = sidebar::session_widget_key(&id);
    let base = Instant::now();
    runtime.update(|state, _| state.flow_now_override = Some(base));
    let row = element(&runtime, &key).expect("row");
    runtime.pointer_move(row.rect[0] + 60.0, row.rect[1] + 20.0);
    runtime.update_if(|state, _| {
        state.flow_now_override = Some(base + Duration::from_millis(500));
        false
    });
    settle(&mut runtime, 2);
    let commits = runtime.present_view_commits();
    let mut times = Vec::new();
    for frame in 0..60_u64 {
        runtime.update_if(|state, _| {
            state.flow_now_override = Some(base + Duration::from_millis(500 + 16 * (frame + 1)));
            false
        });
        let started = Instant::now();
        runtime.frame(1.0 / 60.0);
        times.push(started.elapsed());
    }
    assert_eq!(
        runtime.present_view_commits(),
        commits,
        "flowing must not re-run the view"
    );
    times.sort();
    let median = times[times.len() / 2];
    eprintln!(
        "flow frame median={median:?} max={:?}",
        times.last().expect("max")
    );
    if !cfg!(debug_assertions) {
        assert!(
            median < Duration::from_millis(8),
            "flow frame median took {median:?}"
        );
    }
}

fn label_id_named(runtime: &Runtime<UiState>, name: &str) -> LabelId {
    runtime
        .state
        .sessions
        .labels()
        .entries()
        .iter()
        .find(|label| label.name == name)
        .map(|label| label.id)
        .expect("label by name")
}

fn row_center(runtime: &Runtime<UiState>, key: &str) -> (f32, f32) {
    let row = element(runtime, key).expect("row");
    (
        row.rect[0] + row.rect[2] * 0.5,
        row.rect[1] + row.rect[3] * 0.5,
    )
}

fn assert_named_controls_show_text(runtime: &Runtime<UiState>, place: &str) {
    let elements = runtime.elements();
    let inside = |child: &rune::ElementInfo, parent: &rune::ElementInfo| {
        child.rect[0] >= parent.rect[0] - 1.0
            && child.rect[1] >= parent.rect[1] - 1.0
            && child.rect[0] + child.rect[2] <= parent.rect[0] + parent.rect[2] + 1.0
            && child.rect[1] + child.rect[3] <= parent.rect[1] + parent.rect[3] + 1.0
    };
    for control in &elements {
        if control.exiting || control.inert || control.opacity < 0.05 {
            continue;
        }
        if !matches!(
            control.role,
            "button" | "menuitem" | "menuitemradio" | "menuitemcheckbox"
        ) {
            continue;
        }
        let Some(name) = control
            .accessible_name
            .as_deref()
            .filter(|name| !name.trim().is_empty())
        else {
            continue;
        };
        let is_menu_item = matches!(
            control.role,
            "menuitem" | "menuitemradio" | "menuitemcheckbox"
        );
        let shows_something = elements.iter().any(|child| {
            let visible_text = child.role == "text"
                && child
                    .text
                    .as_deref()
                    .is_some_and(|text| !text.trim().is_empty());
            !child.exiting
                && child.opacity >= 0.05
                && inside(child, control)
                && (visible_text
                    || (!is_menu_item
                        && (child.role == "image"
                            || child.border_color.is_some()
                            || child.effective_fill.is_some())))
        });
        assert!(
            shows_something,
            "{place}: named {} '{}' (#{}) shows no text",
            control.role,
            name,
            control.key.as_deref().unwrap_or("")
        );
    }
}

#[test]
fn named_menu_items_and_dialog_buttons_show_their_text() {
    let mut runtime = sessions_state();
    close_open(&mut runtime);
    let reading = id_named(&runtime, "2026-12-19_読書会_第14回");
    let checking = label_id_named(&runtime, "確認待ち");
    let done = label_id_named(&runtime, "仕上げ済み");

    runtime.click("session-filter-trigger");
    settle(&mut runtime, 4);
    assert_named_controls_show_text(&runtime, "filter menu");
    runtime.click("session-filter-edit-labels");
    settle(&mut runtime, 4);
    assert_named_controls_show_text(&runtime, "label dialog");
    runtime.click("label-dialog-close");
    settle(&mut runtime, 4);

    runtime.click(&sidebar::row_more_key(&reading));
    settle(&mut runtime, 4);
    assert_named_controls_show_text(&runtime, "row menu");
    runtime.click("row-menu-delete");
    settle(&mut runtime, 4);
    assert_named_controls_show_text(&runtime, "delete dialog");
    runtime.click("delete-cancel");
    settle(&mut runtime, 4);

    runtime.click(&sidebar::row_label_key(&reading));
    settle(&mut runtime, 4);
    assert_named_controls_show_text(&runtime, "label menu");
    runtime.click("label-menu-edit");
    settle(&mut runtime, 4);
    runtime.click(&format!("label-delete-{}", checking.value()));
    settle(&mut runtime, 4);
    assert_named_controls_show_text(&runtime, "label move panel");
    runtime.click("label-move-target");
    settle(&mut runtime, 4);
    assert_named_controls_show_text(&runtime, "label move menu");
    runtime.click(&format!("label-move-choice-{}", done.value()));
    settle(&mut runtime, 4);
    runtime.click("label-dialog-close");
    settle(&mut runtime, 4);
    assert_named_controls_show_text(&runtime, "list");
}

#[test]
fn undo_note_leaves_when_its_session_is_deleted() {
    let mut runtime = sessions_state();
    close_open(&mut runtime);
    let reading = id_named(&runtime, "2026-12-19_読書会_第14回");
    runtime.click(&sidebar::row_more_key(&reading));
    settle(&mut runtime, 4);
    runtime.click("row-menu-archive");
    settle(&mut runtime, 4);
    assert!(element(&runtime, "undo-note").is_some());
    runtime.update(|state, _| state.capture_set_archive_open(true));
    settle(&mut runtime, 4);
    runtime.click(&sidebar::row_more_key(&reading));
    settle(&mut runtime, 4);
    runtime.click("row-menu-delete");
    settle(&mut runtime, 4);
    runtime.click("delete-confirm");
    settle(&mut runtime, 6);
    assert!(
        runtime
            .state
            .sessions
            .sessions()
            .iter()
            .all(|item| item.id != reading)
    );
    assert!(
        element(&runtime, "undo-note").is_none(),
        "the undo notice outlived its deleted session"
    );
    assert!(runtime.state.undo_note.is_none());
}

#[test]
fn undo_note_leaves_when_its_previous_label_is_deleted() {
    let mut runtime = sessions_state();
    let reading = id_named(&runtime, "2026-12-19_読書会_第14回");
    let checking = label_id_named(&runtime, "確認待ち");
    let done = label_id_named(&runtime, "仕上げ済み");
    runtime.update(|state, _| state.toggle_session_label_filter(checking));
    settle(&mut runtime, 4);
    runtime.click(&sidebar::row_label_key(&reading));
    settle(&mut runtime, 4);
    runtime.click(&format!("label-menu-{}", done.value()));
    settle(&mut runtime, 4);
    assert!(element(&runtime, "undo-note").is_some());
    runtime.click("session-filter-trigger");
    settle(&mut runtime, 4);
    runtime.click("session-filter-edit-labels");
    settle(&mut runtime, 4);
    runtime.click(&format!("label-delete-{}", checking.value()));
    settle(&mut runtime, 6);
    assert!(runtime.state.sessions.labels().get(&checking).is_none());
    assert!(
        element(&runtime, "undo-note").is_none(),
        "the undo notice outlived its deleted label"
    );
    assert!(runtime.state.undo_note.is_none());
}

#[test]
fn row_menu_opens_from_more_button_right_click_and_keyboard_and_returns_focus_on_escape() {
    let mut runtime = sessions_state();
    close_open(&mut runtime);
    let reading = id_named(&runtime, "2026-12-19_読書会_第14回");
    let row_key = sidebar::session_widget_key(&reading);
    runtime.click(&sidebar::row_more_key(&reading));
    settle(&mut runtime, 4);
    assert!(element(&runtime, "row-menu").is_some());
    assert_eq!(focused_key(&runtime).as_deref(), Some("row-menu-open"));
    assert!(element(&runtime, "row-menu-label").is_some());
    let archive = element(&runtime, "row-menu-archive").expect("archive item");
    assert_eq!(archive.label.as_deref(), Some("アーカイブ"));
    assert!(!archive.disabled);
    assert!(element(&runtime, "row-menu-delete").is_some());
    runtime_press(&mut runtime, Key::Down, Mods::default());
    assert_eq!(focused_key(&runtime).as_deref(), Some("row-menu-rename"));
    runtime_press(&mut runtime, Key::Escape, Mods::default());
    settle(&mut runtime, 4);
    assert!(element(&runtime, "row-menu").is_none());
    assert_eq!(focused_key(&runtime).as_deref(), Some(row_key.as_str()));

    runtime.update(|_, tx| tx.focus(row_key.clone(), true));
    settle(&mut runtime, 4);
    runtime_press(&mut runtime, Key::Function(10), Mods::SHIFT);
    settle(&mut runtime, 4);
    assert!(element(&runtime, "row-menu").is_some());
    runtime_press(&mut runtime, Key::Escape, Mods::default());
    assert_eq!(focused_key(&runtime).as_deref(), Some(row_key.as_str()));

    runtime_press(&mut runtime, Key::ContextMenu, Mods::default());
    settle(&mut runtime, 4);
    assert!(element(&runtime, "row-menu").is_some());
    runtime_press(&mut runtime, Key::Escape, Mods::default());

    let (x, y) = row_center(&runtime, &row_key);
    runtime.pointer_move(x, y);
    runtime.secondary_down(x, y);
    runtime.secondary_up(x, y);
    settle(&mut runtime, 4);
    assert!(element(&runtime, "row-menu").is_some());
    runtime_press(&mut runtime, Key::Escape, Mods::default());
    settle(&mut runtime, 4);
    assert_eq!(focused_key(&runtime).as_deref(), Some(row_key.as_str()));
}

#[test]
fn running_row_menu_disables_archive_and_delete() {
    let mut runtime = sessions_state();
    runtime.update(|state, _| {
        state.capture_running_named("2026-12-23_編集会議", 41, 3_092, 540);
    });
    settle(&mut runtime, 4);
    let running = id_named(&runtime, "2026-12-23_編集会議");
    runtime.click(&sidebar::row_more_key(&running));
    settle(&mut runtime, 4);
    assert!(element(&runtime, "row-menu").is_some());
    assert!(
        !element(&runtime, "row-menu-open")
            .expect("open item")
            .disabled
    );
    assert!(
        !element(&runtime, "row-menu-label")
            .expect("label item")
            .disabled
    );
    assert!(
        element(&runtime, "row-menu-archive")
            .expect("archive item")
            .disabled,
        "running session archive item should be disabled"
    );
    assert!(
        element(&runtime, "row-menu-delete")
            .expect("delete item")
            .disabled,
        "running session delete item should be disabled"
    );
}

#[test]
fn row_label_menu_changes_label_and_undo_restores_a_filtered_row() {
    let mut runtime = sessions_state();
    let reading = id_named(&runtime, "2026-12-19_読書会_第14回");
    let checking = label_id_named(&runtime, "確認待ち");
    let done = label_id_named(&runtime, "仕上げ済み");
    runtime.update(|state, _| state.toggle_session_label_filter(checking));
    settle(&mut runtime, 4);
    assert_eq!(runtime.state.shelf_view_cached().main.len(), 1);
    runtime.click(&sidebar::row_label_key(&reading));
    settle(&mut runtime, 4);
    assert!(element(&runtime, "label-menu").is_some());
    assert_eq!(
        focused_key(&runtime).as_deref(),
        Some(format!("label-menu-{}", checking.value()).as_str())
    );
    runtime.click(&format!("label-menu-{}", done.value()));
    settle(&mut runtime, 4);
    assert!(runtime.state.shelf_view_cached().main.is_empty());
    assert!(element(&runtime, "undo-note").is_some());
    assert!(
        runtime
            .elements()
            .into_iter()
            .any(|element| element.text.as_deref() == Some("ラベルを「仕上げ済み」にしました"))
    );
    let session = runtime.state.sessions.load(&reading).expect("session");
    assert_eq!(session.label, done);
    runtime.click("undo-action");
    settle(&mut runtime, 4);
    assert!(element(&runtime, "undo-note").is_none());
    assert_eq!(
        runtime
            .state
            .sessions
            .load(&reading)
            .expect("session")
            .label,
        checking
    );
    assert_eq!(runtime.state.shelf_view_cached().main.len(), 1);
}

#[test]
fn strip_label_opens_the_label_menu_and_label_dialog_when_the_row_is_not_visible() {
    let mut runtime = sessions_state();
    let opened = runtime
        .state
        .open_session_id()
        .cloned()
        .expect("open session");
    let done = label_id_named(&runtime, "仕上げ済み");
    runtime.update(|state, _| state.toggle_session_label_filter(done));
    settle(&mut runtime, 4);
    assert!(!runtime.state.shelf_view_cached().shown.contains(&opened));
    assert!(element(&runtime, "strip-label-button").is_some());
    runtime.click("strip-label-button");
    settle(&mut runtime, 4);
    assert!(element(&runtime, "label-menu").is_some());
    runtime.click("label-menu-edit");
    settle(&mut runtime, 4);
    assert!(element(&runtime, "label-dialog").is_some());
    assert!(element(&runtime, "label-menu").is_none());
    runtime.click("label-dialog-close");
    settle(&mut runtime, 4);
    assert!(element(&runtime, "label-dialog").is_none());
    assert_eq!(focused_key(&runtime).as_deref(), Some("strip-label-button"));
}

#[test]
fn focused_row_l_a_and_delete_work_only_on_rows() {
    let mut runtime = sessions_state();
    close_open(&mut runtime);
    let reading = id_named(&runtime, "2026-12-19_読書会_第14回");
    let row_key = sidebar::session_widget_key(&reading);
    runtime.update(|_, tx| tx.focus(row_key.clone(), true));
    settle(&mut runtime, 4);
    runtime_press(&mut runtime, Key::Text("l".into()), Mods::default());
    settle(&mut runtime, 4);
    assert!(element(&runtime, "label-menu").is_some());
    runtime_press(&mut runtime, Key::Escape, Mods::default());
    assert_eq!(focused_key(&runtime).as_deref(), Some(row_key.as_str()));

    runtime_press(&mut runtime, Key::Text("a".into()), Mods::default());
    settle(&mut runtime, 4);
    assert!(runtime.state.session_archived(&reading));
    assert!(element(&runtime, "undo-note").is_some());
    runtime.click("undo-action");
    settle(&mut runtime, 4);
    assert!(!runtime.state.session_archived(&reading));

    runtime.update(|_, tx| tx.focus(row_key.clone(), true));
    settle(&mut runtime, 4);
    runtime_press(&mut runtime, Key::Delete, Mods::default());
    settle(&mut runtime, 4);
    assert!(element(&runtime, "delete-dialog").is_some());
    runtime_press(&mut runtime, Key::Escape, Mods::default());
    settle(&mut runtime, 4);
    assert!(element(&runtime, "delete-dialog").is_none());
    assert_eq!(focused_key(&runtime).as_deref(), Some(row_key.as_str()));

    runtime.update(|_, tx| tx.focus("fold-sidebar", true));
    settle(&mut runtime, 4);
    runtime_press(&mut runtime, Key::Text("l".into()), Mods::default());
    settle(&mut runtime, 4);
    assert!(element(&runtime, "label-menu").is_none());
    runtime_press(&mut runtime, Key::Delete, Mods::default());
    settle(&mut runtime, 4);
    assert!(element(&runtime, "delete-dialog").is_none());
}

#[test]
fn archive_bring_back_and_undo_last_eight_seconds() {
    let mut runtime = sessions_state();
    close_open(&mut runtime);
    let reading = id_named(&runtime, "2026-12-19_読書会_第14回");
    let row_key = sidebar::session_widget_key(&reading);
    runtime.click(&sidebar::row_more_key(&reading));
    settle(&mut runtime, 4);
    runtime.click("row-menu-archive");
    settle(&mut runtime, 4);
    assert!(runtime.state.session_archived(&reading));
    assert!(
        runtime
            .state
            .shelf_view_cached()
            .main
            .iter()
            .all(|row| row.id != reading)
    );
    assert!(element(&runtime, "undo-note").is_some());
    runtime.click("undo-action");
    settle(&mut runtime, 4);
    assert!(!runtime.state.session_archived(&reading));
    assert!(
        runtime
            .state
            .shelf_view_cached()
            .main
            .iter()
            .any(|row| row.id == reading)
    );

    runtime.click(&sidebar::row_more_key(&reading));
    settle(&mut runtime, 4);
    runtime.click("row-menu-archive");
    settle(&mut runtime, 4);
    runtime.update(|state, _| state.capture_set_archive_open(true));
    settle(&mut runtime, 4);
    assert!(element(&runtime, &row_key).is_some());
    runtime.click(&sidebar::row_more_key(&reading));
    settle(&mut runtime, 4);
    let label = element(&runtime, "row-menu-archive")
        .expect("archive item")
        .label;
    assert_eq!(label.as_deref(), Some("アーカイブから戻す"));
    runtime.click("row-menu-archive");
    settle(&mut runtime, 4);
    assert!(!runtime.state.session_archived(&reading));
    assert!(element(&runtime, "undo-note").is_some());
    assert!(
        runtime
            .elements()
            .into_iter()
            .any(|element| element.text.as_deref() == Some("アーカイブから戻しました"))
    );
    runtime.update(|state, _| {
        if let Some(note) = state.undo_note.as_mut() {
            note.deadline = Instant::now() - Duration::from_secs(1);
        }
    });
    settle(&mut runtime, 4);
    assert!(element(&runtime, "undo-note").is_none());
}

#[test]
fn delete_dialog_focuses_safe_button_deletes_a_paused_open_session_and_leaves_files() {
    let mut runtime = sessions_state();
    runtime.update(|state, _| state.capture_paused_named("2026-12-23_編集会議"));
    settle(&mut runtime, 4);
    let paused = id_named(&runtime, "2026-12-23_編集会議");
    let stored = runtime
        .state
        .sessions
        .sessions()
        .iter()
        .find(|item| item.id == paused)
        .expect("paused session")
        .session
        .clone();
    let recording = PathBuf::from(&stored.recording);
    let output = PathBuf::from(&stored.output);
    fs::write(&output, b"the text stays").expect("write txt");
    let session_dir = runtime
        .state
        .sessions
        .journal_path(&paused)
        .and_then(|path| path.parent().map(Path::to_path_buf))
        .expect("session dir");
    assert!(session_dir.is_dir());
    let audio_bytes = fs::read(&recording).expect("audio bytes");
    let txt_bytes = fs::read(&output).expect("txt bytes");
    let audio_mtime = fs::metadata(&recording)
        .expect("audio metadata")
        .modified()
        .expect("audio mtime");
    let txt_mtime = fs::metadata(&output)
        .expect("txt metadata")
        .modified()
        .expect("txt mtime");

    runtime.click(&sidebar::row_more_key(&paused));
    settle(&mut runtime, 4);
    runtime.click("row-menu-delete");
    settle(&mut runtime, 4);
    assert!(element(&runtime, "delete-dialog").is_some());
    assert_eq!(focused_key(&runtime).as_deref(), Some("delete-cancel"));
    assert!(runtime.elements().into_iter().any(|element| {
        element.text.as_deref()
            == Some("元の音声ファイルと出力済み TXT は残ります。このアプリ上のセッションデータのみ削除されます。")
    }));
    assert!(
        runtime
            .elements()
            .into_iter()
            .any(|element| element.text.as_deref() == Some("2026-12-23_編集会議"))
    );
    runtime_press(&mut runtime, Key::Escape, Mods::default());
    settle(&mut runtime, 4);
    assert!(element(&runtime, "delete-dialog").is_none());
    assert!(
        runtime
            .state
            .sessions
            .sessions()
            .iter()
            .any(|item| item.id == paused)
    );

    runtime.click(&sidebar::row_more_key(&paused));
    settle(&mut runtime, 4);
    runtime.click("row-menu-delete");
    settle(&mut runtime, 4);
    runtime.click("delete-confirm");
    settle(&mut runtime, 6);
    assert!(element(&runtime, "delete-dialog").is_none());
    assert!(runtime.state.open_session_id().is_none());
    assert!(element(&runtime, "no-session-open").is_some());
    assert!(
        runtime
            .elements()
            .into_iter()
            .any(|element| element.text.as_deref() == Some("開いているセッションはありません"))
    );
    assert!(!session_dir.exists(), "the session folder should be gone");
    assert_eq!(
        fs::read(&recording).expect("audio bytes after"),
        audio_bytes
    );
    assert_eq!(fs::read(&output).expect("txt bytes after"), txt_bytes);
    assert_eq!(
        fs::metadata(&recording)
            .expect("audio metadata after")
            .modified()
            .expect("audio mtime after"),
        audio_mtime
    );
    assert_eq!(
        fs::metadata(&output)
            .expect("txt metadata after")
            .modified()
            .expect("txt mtime after"),
        txt_mtime
    );
}

#[test]
fn label_dialog_renames_adds_moves_deletes_and_keeps_errors() {
    let mut runtime = sessions_state();
    let reading = id_named(&runtime, "2026-12-19_読書会_第14回");
    let checking = label_id_named(&runtime, "確認待ち");
    let fixing = label_id_named(&runtime, "修正中");
    let done = label_id_named(&runtime, "仕上げ済み");
    let first = LabelId::new(1);

    runtime.click("session-filter-trigger");
    settle(&mut runtime, 4);
    assert!(element(&runtime, "session-filter-edit-labels").is_some());
    runtime.click("session-filter-edit-labels");
    settle(&mut runtime, 4);
    assert!(element(&runtime, "label-dialog").is_some());
    assert!(element(&runtime, "session-filter-menu").is_none());
    assert_eq!(focused_key(&runtime).as_deref(), Some("label-input-1"));
    assert!(
        runtime
            .state
            .label_edit(first)
            .is_some_and(|edit| edit.text == "未着手")
    );

    runtime.update(|state, _| {
        state.label_edit_mut(first).replace_text("新規");
    });
    settle(&mut runtime, 2);
    runtime_press(&mut runtime, Key::Enter, Mods::default());
    settle(&mut runtime, 3);
    assert_eq!(runtime.state.sessions.labels().name_of(&first), "新規");
    assert!(
        runtime
            .state
            .label_edit(first)
            .is_some_and(|edit| edit.text == "新規")
    );

    runtime.update(|state, _| {
        state.label_edit_mut(first).replace_text("   ");
    });
    settle(&mut runtime, 2);
    runtime_press(&mut runtime, Key::Enter, Mods::default());
    settle(&mut runtime, 3);
    assert_eq!(runtime.state.sessions.labels().name_of(&first), "新規");
    assert_eq!(
        element(&runtime, "label-error-1").and_then(|element| element.text),
        Some(LabelError::EmptyName.japanese().to_owned())
    );
    assert!(
        runtime
            .state
            .label_edit(first)
            .is_some_and(|edit| edit.text == "   ")
    );

    runtime.update(|state, _| {
        state.label_edit_mut(first).replace_text("修正中");
    });
    settle(&mut runtime, 2);
    runtime_press(&mut runtime, Key::Enter, Mods::default());
    settle(&mut runtime, 3);
    assert_eq!(runtime.state.sessions.labels().name_of(&first), "新規");
    assert_eq!(
        element(&runtime, "label-error-1").and_then(|element| element.text),
        Some(LabelError::DuplicateName.japanese().to_owned())
    );
    assert!(
        runtime
            .state
            .label_edit(first)
            .is_some_and(|edit| edit.text == "修正中")
    );

    runtime.update(|state, _| {
        state.label_edit_mut(first).replace_text("新規");
    });
    settle(&mut runtime, 2);
    runtime_press(&mut runtime, Key::Enter, Mods::default());
    settle(&mut runtime, 3);
    assert!(element(&runtime, "label-error-1").is_none());

    assert!(
        element(&runtime, &format!("label-up-{}", first.value()))
            .unwrap()
            .disabled
    );
    runtime.click(&format!("label-down-{}", first.value()));
    settle(&mut runtime, 4);
    assert_eq!(runtime.state.sessions.labels().entries()[0].id, fixing);
    assert_eq!(runtime.state.sessions.labels().entries()[1].id, first);
    runtime.click(&format!("label-up-{}", first.value()));
    settle(&mut runtime, 4);
    assert_eq!(runtime.state.sessions.labels().entries()[0].id, first);

    runtime.update(|_, tx| tx.focus("label-add", true));
    settle(&mut runtime, 2);
    runtime.ime(rune::Ime::Commit("追加ラベル".to_owned()));
    settle(&mut runtime, 3);
    runtime.click("label-add-button");
    settle(&mut runtime, 4);
    let added = label_id_named(&runtime, "追加ラベル");
    assert_eq!(runtime.state.sessions.labels().len(), 5);
    assert_eq!(runtime.state.label_add_edit.text, "");
    assert_eq!(focused_key(&runtime).as_deref(), Some("label-add"));
    assert!(
        runtime
            .state
            .label_edit(added)
            .is_some_and(|edit| edit.text == "追加ラベル")
    );

    runtime.update(|_, tx| tx.focus("label-add", true));
    settle(&mut runtime, 2);
    runtime.ime(rune::Ime::Commit("修正中".to_owned()));
    settle(&mut runtime, 3);
    runtime.click("label-add-button");
    settle(&mut runtime, 4);
    assert_eq!(runtime.state.sessions.labels().len(), 5);
    assert_eq!(
        element(&runtime, "label-add-error").and_then(|element| element.text),
        Some(LabelError::DuplicateName.japanese().to_owned())
    );
    assert_eq!(runtime.state.label_add_edit.text, "修正中");

    runtime.click(&format!("label-delete-{}", added.value()));
    settle(&mut runtime, 4);
    assert!(runtime.state.sessions.labels().get(&added).is_none());
    assert!(element(&runtime, "label-move-panel").is_none());

    runtime.update(|state, _| state.toggle_session_label_filter(fixing));
    runtime.update(|_, tx| tx.focus("label-input-2", true));
    settle(&mut runtime, 2);
    runtime.click(&format!("label-delete-{}", fixing.value()));
    settle(&mut runtime, 4);
    assert!(element(&runtime, "label-move-panel").is_some());
    assert!(
        runtime
            .elements()
            .into_iter()
            .any(|element| element.text.as_deref() == Some("この 3 件の移動先ラベル"))
    );
    assert_eq!(focused_key(&runtime).as_deref(), Some("label-move-target"));
    runtime.click("label-move-target");
    settle(&mut runtime, 4);
    assert!(element(&runtime, "label-move-menu").is_some());
    runtime.click(&format!("label-move-choice-{}", done.value()));
    settle(&mut runtime, 4);
    assert!(element(&runtime, "label-move-menu").is_none());
    assert_eq!(focused_key(&runtime).as_deref(), Some("label-move-target"));
    runtime.click("label-move-confirm");
    settle(&mut runtime, 6);
    assert!(runtime.state.sessions.labels().get(&fixing).is_none());
    assert!(!runtime.state.shelf.filter.labels.contains(&fixing));
    assert_eq!(
        runtime
            .state
            .sessions
            .load(&reading)
            .expect("reading")
            .label,
        checking
    );
    let moved = runtime
        .state
        .sessions
        .sessions()
        .iter()
        .filter(|stored| stored.id != reading)
        .filter(|stored| stored.session.name.contains("座談会_街の本屋"))
        .map(|stored| stored.session.label)
        .next()
        .expect("street book session");
    assert_eq!(moved, done);
    assert!(element(&runtime, "label-dialog").is_some());
}

#[test]
fn label_dialog_last_label_cannot_be_deleted() {
    let mut runtime = sessions_state();
    runtime.update(|state, tx| state.open_label_dialog(None, tx));
    settle(&mut runtime, 4);
    assert!(element(&runtime, "label-delete-1").is_some());
    for id in [4_u64, 3, 2] {
        if id == 4 {
            runtime.click(&format!("label-delete-{id}"));
            settle(&mut runtime, 4);
            runtime.click("label-move-confirm");
            settle(&mut runtime, 4);
        } else {
            runtime.click(&format!("label-delete-{id}"));
            settle(&mut runtime, 4);
            if element(&runtime, "label-move-confirm").is_some() {
                runtime.click("label-move-confirm");
                settle(&mut runtime, 4);
            }
        }
    }
    assert_eq!(runtime.state.sessions.labels().len(), 1);
    let last = runtime.state.sessions.labels().entries()[0].id;
    let button = element(&runtime, &format!("label-delete-{}", last.value())).expect("last delete");
    assert!(button.disabled, "the last label can still be deleted");
    runtime.click(&format!("label-delete-{}", last.value()));
    settle(&mut runtime, 2);
    assert_eq!(runtime.state.sessions.labels().len(), 1);
}

#[test]
fn label_rename_does_not_save_the_enter_that_ends_ime_conversion() {
    let mut runtime = sessions_state();
    runtime.update(|state, tx| state.open_label_dialog(None, tx));
    settle(&mut runtime, 4);
    let first = LabelId::new(1);
    runtime.update(|state, _| {
        state.label_edit_mut(first).replace_text("変更");
    });
    settle(&mut runtime, 2);
    runtime.ime(rune::Ime::Preedit(
        "へんこう".to_owned(),
        Some((0, 12)),
        Vec::new(),
    ));
    settle(&mut runtime, 2);
    assert!(
        runtime
            .state
            .label_edit(first)
            .is_some_and(|edit| edit.is_composing())
    );
    runtime_press(&mut runtime, Key::Enter, Mods::default());
    settle(&mut runtime, 3);
    assert_eq!(runtime.state.sessions.labels().name_of(&first), "未着手");
    assert!(element(&runtime, "label-error-1").is_none());
    runtime.ime(rune::Ime::Commit("変更".to_owned()));
    settle(&mut runtime, 3);
    let final_text = runtime.state.label_edit(first).expect("edit").text.clone();
    assert!(final_text.contains("変更"));
    runtime_press(&mut runtime, Key::Enter, Mods::default());
    settle(&mut runtime, 3);
    assert_eq!(runtime.state.sessions.labels().name_of(&first), final_text);
}

#[test]
fn rebuilt_labels_show_in_the_notice_strip_until_dismissed() {
    let temp = tempfile::tempdir().expect("temp");
    let root = temp.path().join("data");
    let library = umayado_sessions::Library::open(&root).expect("library");
    let path = |name: &str| JobPath::from(name.to_owned());
    let mut session = Session::new(
        "/audio/one.wav",
        "/out/one.txt",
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
        LabelId::new(9),
        1,
    );
    session.status = SessionStatus::Done {
        lines: 1,
        length: SamplePos::new(16_000),
        skipped: None,
    };
    library.create(session).expect("session");
    fs::write(root.join("labels"), b"broken labels").expect("damaged labels");
    let spec = rune::AppSpec::without_init("test", (1000.0, 700.0), view);
    let handle = rune::App::new(spec).handle();
    let state = UiState::with_sessions(
        handle,
        host_for(true),
        None,
        false,
        None,
        SessionsOrigin::At(root),
    );
    let mut runtime = Runtime::new(state, view, (1000.0, 700.0), rune::Env::new(true, 1.0));
    settle(&mut runtime, 4);
    assert!(matches!(
        runtime.state.notice(),
        Some((Notice::LabelsRebuilt, ref message)) if message.contains("再作成")
    ));
    assert!(element(&runtime, "strip-notice").is_some());
    runtime.click("notice-dismiss");
    settle(&mut runtime, 4);
    assert!(runtime.state.notice().is_none());
    assert!(element(&runtime, "strip-notice").is_none());
}

#[test]
fn more_button_shows_on_hover_and_keyboard_focus_and_stays_while_the_menu_is_open() {
    let mut runtime = sessions_state();
    close_open(&mut runtime);
    let reading = id_named(&runtime, "2026-12-19_読書会_第14回");
    let row_key = sidebar::session_widget_key(&reading);
    let more = sidebar::row_more_key(&reading);
    assert!(
        element(&runtime, &more).expect("more").opacity < 0.05,
        "more button visible without hover or focus"
    );
    let (x, y) = row_center(&runtime, &row_key);
    runtime.pointer_move(x, y);
    settle(&mut runtime, 4);
    assert!(
        element(&runtime, &more).expect("more").opacity > 0.95,
        "more button hidden on hover"
    );
    runtime.pointer_move(900.0, 650.0);
    settle(&mut runtime, 15);
    assert!(
        element(&runtime, &more).expect("more").opacity < 0.05,
        "more button stayed after hover left: {}",
        element(&runtime, &more).expect("more").opacity
    );
    runtime.update(|_, tx| tx.focus(row_key.clone(), true));
    settle(&mut runtime, 4);
    assert!(
        element(&runtime, &more).expect("more").opacity > 0.95,
        "more button hidden on keyboard focus"
    );
    runtime_press(&mut runtime, Key::ContextMenu, Mods::default());
    settle(&mut runtime, 4);
    runtime.update(|_, tx| tx.focus("row-menu-open", true));
    settle(&mut runtime, 2);
    runtime.pointer_move(900.0, 650.0);
    settle(&mut runtime, 4);
    assert!(element(&runtime, "row-menu").is_some());
    assert!(
        element(&runtime, &more).expect("held more").opacity > 0.95,
        "held row hid its more button"
    );
}

#[test]
fn archiving_the_open_session_keeps_it_open_and_running_cannot_archive() {
    let mut runtime = sessions_state();
    let opened = runtime
        .state
        .open_session_id()
        .cloned()
        .expect("open session");
    runtime.click(&sidebar::row_more_key(&opened));
    settle(&mut runtime, 4);
    runtime.click("row-menu-archive");
    settle(&mut runtime, 4);
    assert_eq!(runtime.state.open_session_id(), Some(&opened));
    assert!(runtime.state.session_archived(&opened));
    assert!(element(&runtime, "strip-label-button").is_some());
    assert!(
        runtime
            .state
            .transcript()
            .rows()
            .first()
            .is_some_and(|row| !row.text.is_empty())
    );
    runtime.click("undo-action");
    settle(&mut runtime, 4);
    assert_eq!(runtime.state.open_session_id(), Some(&opened));
    assert!(!runtime.state.session_archived(&opened));

    runtime.update(|state, _| {
        state.capture_running_named("2026-12-23_編集会議", 41, 3_092, 540);
    });
    settle(&mut runtime, 4);
    let running = id_named(&runtime, "2026-12-23_編集会議");
    let before = runtime.state.session_archived(&running);
    runtime.update(|state, _| state.archive_session(&running));
    settle(&mut runtime, 2);
    assert_eq!(runtime.state.session_archived(&running), before);
}

#[test]
fn strip_label_menu_chooses_a_label_without_a_row_on_screen() {
    let mut runtime = sessions_state();
    let opened = runtime
        .state
        .open_session_id()
        .cloned()
        .expect("open session");
    let done = label_id_named(&runtime, "仕上げ済み");
    let fixing = label_id_named(&runtime, "修正中");
    runtime.update(|state, _| state.toggle_session_label_filter(done));
    settle(&mut runtime, 4);
    assert_eq!(
        runtime.state.sessions.load(&opened).expect("session").label,
        fixing
    );
    runtime.click("strip-label-button");
    settle(&mut runtime, 4);
    runtime.click(&format!("label-menu-{}", fixing.value()));
    settle(&mut runtime, 4);
    assert!(element(&runtime, "label-menu").is_none());
    assert_eq!(
        runtime.state.sessions.load(&opened).expect("session").label,
        fixing
    );
    assert!(element(&runtime, "undo-note").is_none());
}

#[test]
fn pressing_a_row_sets_the_press_fill_behind_the_faded_name() {
    let mut runtime = sessions_state();
    close_open(&mut runtime);
    let long = id_named(
        &runtime,
        "2026-12-15_対談_装丁の話_ロングバージョン_録り直し分を含む",
    );
    let key = sidebar::session_widget_key(&long);
    let (x, y) = row_center(&runtime, &key);
    runtime.pointer_move(x, y);
    settle(&mut runtime, 3);
    assert!(runtime.state.flow.hovered(&key));
    runtime.pointer_down(x, y);
    settle(&mut runtime, 15);
    assert!(
        runtime.state.flow.pressed(&key),
        "real press was not tracked"
    );
    let theme = runtime.state.settings.view.theme.resolve(true);
    let t = theme.tokens;
    let (fill, hover, press) = sidebar::row_surface(false, &t);
    let row = element(&runtime, &key).expect("pressed row");
    assert_eq!(
        row.effective_fill,
        Some(color(press)),
        "row did not paint its press fill: fill={fill:?} hover={hover:?} press={press:?} bg={:?}",
        sidebar::row_background(&runtime.state, &key, false, &t)
    );
    assert_eq!(
        sidebar::row_background(&runtime.state, &key, false, &t),
        press,
        "fade background did not match the pressed row"
    );
    runtime.pointer_move(900.0, 650.0);
    runtime.pointer_up(900.0, 650.0);
    settle(&mut runtime, 4);
    assert!(!runtime.state.flow.pressed(&key));
    assert!(
        runtime.state.open_session_id().is_none(),
        "cancelled press opened the row"
    );
}

#[test]
fn row_label_and_more_buttons_are_named_buttons_in_the_accessibility_tree() {
    let mut runtime = sessions_state();
    close_open(&mut runtime);
    let reading = id_named(&runtime, "2026-12-19_読書会_第14回");
    let tree = runtime.accessibility_json();
    let label = a11y_find(&tree, &sidebar::row_label_key(&reading)).expect("label button");
    assert_eq!(label["role"], "button");
    assert_eq!(label["name"], "ラベル 確認待ち");
    let more = a11y_find(&tree, &sidebar::row_more_key(&reading)).expect("more button");
    assert_eq!(more["role"], "button");
    assert_eq!(more["name"], "このセッションの操作");
}

#[test]
fn undo_note_leaves_when_its_archive_target_starts_running() {
    let mut runtime = sessions_state();
    let paused = id_named(&runtime, "2026-12-23_編集会議");
    runtime.update(|state, _| {
        state.archive_session(&paused);
        state.unarchive_session(&paused);
        state.capture_running_named("2026-12-23_編集会議", 41, 3_092, 540);
    });
    settle(&mut runtime, 4);
    assert!(runtime.state.session_running(&paused));
    assert!(!runtime.state.session_archived(&paused));
    assert!(element(&runtime, "undo-action").is_none());
    assert!(runtime.state.undo_note.is_none());
}

#[test]
fn undo_never_archives_a_running_session() {
    let mut runtime = sessions_state();
    let paused = id_named(&runtime, "2026-12-23_編集会議");
    runtime.update(|state, _| {
        state.archive_session(&paused);
        state.unarchive_session(&paused);
        state.capture_running_named("2026-12-23_編集会議", 41, 3_092, 540);
    });
    settle(&mut runtime, 4);
    runtime.update(|state, tx| state.apply_undo(tx));
    settle(&mut runtime, 4);
    assert!(!runtime.state.session_archived(&paused));
    let stored = runtime.state.sessions.load(&paused).expect("load session");
    assert!(!stored.archived);
}

#[test]
fn undo_note_leaves_when_cancel_throws_its_session_away() {
    let mut runtime = sessions_state();
    runtime.update(|state, _| {
        state.capture_running_named("2026-12-23_編集会議", 41, 3_092, 540);
    });
    settle(&mut runtime, 4);
    let running = id_named(&runtime, "2026-12-23_編集会議");
    let current_label = runtime
        .state
        .sessions
        .sessions()
        .iter()
        .find(|stored| stored.id == running)
        .expect("running session")
        .session
        .label;
    let other_label = runtime
        .state
        .sessions
        .labels()
        .entries()
        .iter()
        .find(|label| label.id != current_label)
        .expect("another label")
        .id;
    runtime.update(|state, _| state.toggle_session_label_filter(current_label));
    settle(&mut runtime, 4);
    runtime.update(|state, _| state.set_session_label(&running, other_label));
    settle(&mut runtime, 4);
    assert!(
        element(&runtime, "undo-note").is_some(),
        "expected undo-note after label change hid the filtered row"
    );
    runtime.update(|state, _| {
        state.cancel_view();
        state.worker_event(JobId(1), WorkerEvent::Cancelled);
        state.worker_exited(JobId(1), Some(0));
    });
    settle(&mut runtime, 4);
    assert!(
        runtime
            .state
            .sessions
            .sessions()
            .iter()
            .all(|stored| stored.id != running)
    );
    assert!(
        element(&runtime, "undo-note").is_none(),
        "undo-note stayed visible after 中止 threw the session away"
    );
}

#[test]
fn waiting_rows_show_queue_controls_and_the_menu_can_take_out_and_undo() {
    let mut runtime = sessions_state();
    runtime.update(|state, _| state.capture_queue_one_running_two_waiting(false));
    settle(&mut runtime, 6);
    let running = id_named(&runtime, "2026-12-23_編集会議");
    let front = id_named(&runtime, "2026-12-22_著者インタビュー_前編");
    let back = id_named(&runtime, "2026-12-22_著者インタビュー_後編");
    assert_eq!(
        element(&runtime, &sidebar::work_state_key(&running))
            .and_then(|e| e.text)
            .as_deref(),
        Some("文字起こし中 41%")
    );
    assert_eq!(
        element(&runtime, &sidebar::work_state_key(&front))
            .and_then(|e| e.text)
            .as_deref(),
        Some("キュー 1")
    );
    assert_eq!(
        element(&runtime, &sidebar::work_state_key(&back))
            .and_then(|e| e.text)
            .as_deref(),
        Some("キュー 2")
    );
    let tree = runtime.accessibility_json();
    let up = a11y_find(&tree, &sidebar::work_up_key(&front)).expect("up");
    assert!(a11y_state(up, "disabled"));
    let down = a11y_find(&tree, &sidebar::work_down_key(&front)).expect("down");
    assert!(!a11y_state(down, "disabled"));
    assert_eq!(down["name"], "順番を後へ");
    let take = a11y_find(&tree, &sidebar::work_take_out_key(&front)).expect("take out");
    assert_eq!(take["name"], "キューから外す");
    let up_back = a11y_find(&tree, &sidebar::work_up_key(&back)).expect("up back");
    assert!(!a11y_state(up_back, "disabled"));
    let down_back = a11y_find(&tree, &sidebar::work_down_key(&back)).expect("down back");
    assert!(a11y_state(down_back, "disabled"));

    runtime.update(|state, tx| {
        state.move_waiting(&front, umayado_ui_model::jobs::Shift::Down, tx);
    });
    settle(&mut runtime, 4);
    assert_eq!(runtime.state.jobs.waiting(), &[back.clone(), front.clone()]);
    assert_eq!(
        focused_key(&runtime).as_deref(),
        Some(sidebar::work_up_key(&front).as_str())
    );
    runtime.update(|state, tx| {
        state.move_waiting(&front, umayado_ui_model::jobs::Shift::Up, tx);
    });
    settle(&mut runtime, 4);
    assert_eq!(runtime.state.jobs.waiting(), &[front.clone(), back.clone()]);
    assert_eq!(
        focused_key(&runtime).as_deref(),
        Some(sidebar::work_down_key(&front).as_str())
    );

    runtime.click(&sidebar::row_more_key(&front));
    settle(&mut runtime, 4);
    let tree = runtime.accessibility_json();
    assert!(a11y_find(&tree, "row-menu-up").is_some());
    assert!(a11y_find(&tree, "row-menu-down").is_some());
    assert!(a11y_find(&tree, "row-menu-take-out").is_some());
    assert!(a11y_state(
        a11y_find(&tree, "row-menu-archive").expect("archive"),
        "disabled"
    ));
    runtime.click("row-menu-take-out");
    settle(&mut runtime, 4);
    assert_eq!(runtime.state.jobs.waiting(), std::slice::from_ref(&back));
    assert!(element(&runtime, "undo-note").is_some());
    assert!(
        runtime
            .elements()
            .into_iter()
            .any(|element| element.text.as_deref() == Some("キューから外しました"))
    );
    runtime.click("undo-action");
    settle(&mut runtime, 4);
    assert_eq!(runtime.state.jobs.waiting(), &[front, back]);
    assert!(element(&runtime, "undo-action").is_none());
}

#[test]
fn held_queue_shows_start_button_and_starts_only_when_pressed() {
    let mut runtime = sessions_state();
    runtime.update(|state, _| state.capture_queue_held());
    settle(&mut runtime, 6);
    let front = id_named(&runtime, "2026-12-22_著者インタビュー_前編");
    let back = id_named(&runtime, "2026-12-22_著者インタビュー_後編");
    assert_eq!(runtime.state.jobs.waiting(), &[front.clone(), back.clone()]);
    assert!(runtime.state.jobs.is_held());
    assert!(runtime.state.jobs.running().is_empty());
    let start = element(&runtime, "queue-start").expect("queue start");
    assert_eq!(start.label.as_deref(), Some("キューを開始"));
    assert!(
        runtime
            .elements()
            .into_iter()
            .any(|element| element.text.as_deref() == Some("キューを開始"))
    );
    runtime.click("queue-start");
    settle(&mut runtime, 6);
    assert_eq!(runtime.state.jobs.running().len(), 1);
    assert_eq!(runtime.state.jobs.running()[0].session, front);
    assert_eq!(runtime.state.jobs.waiting(), &[back]);
    assert!(!runtime.state.jobs.is_held());
    assert!(element(&runtime, "queue-start").is_none());
}

#[test]
fn folded_header_shows_the_work_line_and_opens_the_list() {
    let mut runtime = sessions_state();
    runtime.update(|state, _| state.capture_queue_folded());
    settle(&mut runtime, 6);
    assert!(runtime.state.folded);
    assert!(element(&runtime, "sidebar").is_none());
    assert_eq!(
        element(&runtime, "work-show-label")
            .and_then(|e| e.text)
            .as_deref(),
        Some("文字起こし中 41%")
    );
    assert_eq!(
        element(&runtime, "work-show-queue")
            .and_then(|e| e.text)
            .as_deref(),
        Some("キュー 2")
    );
    runtime.click("work-show");
    settle(&mut runtime, 6);
    assert!(!runtime.state.folded);
    assert!(element(&runtime, "sidebar").is_some());
    assert!(runtime.state.work_open);
    assert!(element(&runtime, "work-list").is_some());
    assert_eq!(
        element(&runtime, "work-collapsed-label").and_then(|e| e.text),
        None
    );
}

#[test]
fn waiting_session_in_view_shows_queue_strip_and_take_out_header() {
    let mut runtime = sessions_state();
    runtime.update(|state, _| state.capture_queue_waiting_open());
    settle(&mut runtime, 6);
    let front = id_named(&runtime, "2026-12-22_著者インタビュー_前編");
    assert_eq!(runtime.state.open_session_id(), Some(&front));
    assert_eq!(
        element(&runtime, "strip-state").and_then(|e| e.text),
        Some("キュー 1".to_owned())
    );
    let primary = element(&runtime, "primary-action").expect("primary action");
    assert_eq!(primary.label.as_deref(), Some("キューから外す"));
    assert!(!runtime.state.transcript().rows().is_empty());
    runtime.click("primary-action");
    settle(&mut runtime, 6);
    assert_eq!(runtime.state.jobs.waiting().len(), 1);
    assert_eq!(
        element(&runtime, "strip-state").and_then(|e| e.text),
        Some("一時停止".to_owned())
    );
    assert!(
        runtime
            .elements()
            .into_iter()
            .any(|element| element.text.as_deref() == Some("キューから外しました"))
    );
    runtime.click("undo-action");
    settle(&mut runtime, 6);
    assert_eq!(runtime.state.jobs.waiting().len(), 2);
    assert_eq!(runtime.state.open_session_id(), Some(&front));
    assert_eq!(
        element(&runtime, "strip-state").and_then(|e| e.text),
        Some("キュー 1".to_owned())
    );
}

#[test]
fn work_section_header_count_collapsed_line_and_searching_line() {
    let mut runtime = sessions_state();
    runtime.update(|state, _| state.capture_queue_one_running_two_waiting(false));
    settle(&mut runtime, 6);
    let tree = runtime.accessibility_json();
    let toggle = a11y_find(&tree, "work-toggle").expect("work toggle");
    assert_eq!(toggle["name"], "文字起こし 3 件");
    runtime.click("work-toggle");
    settle(&mut runtime, 4);
    assert_eq!(
        element(&runtime, "work-collapsed-label")
            .and_then(|e| e.text)
            .as_deref(),
        Some("文字起こし中 41%")
    );
    assert_eq!(
        element(&runtime, "work-collapsed-queue")
            .and_then(|e| e.text)
            .as_deref(),
        Some("キュー 2")
    );
    runtime.update(|state, _| state.capture_set_search("古書市"));
    settle(&mut runtime, 6);
    assert!(element(&runtime, "work-toggle").is_none());
    assert!(element(&runtime, "work-collapsed").is_some());
    assert_eq!(
        element(&runtime, "work-collapsed-label")
            .and_then(|e| e.text)
            .as_deref(),
        Some("文字起こし中 41%")
    );
    assert_eq!(
        element(&runtime, "work-collapsed-queue")
            .and_then(|e| e.text)
            .as_deref(),
        Some("キュー 2")
    );
}

#[test]
fn space_on_a_focused_button_or_row_does_not_pause_the_session_in_view() {
    let mut runtime = sessions_state();
    runtime.update(|state, _| state.capture_queue_one_running_two_waiting(false));
    settle(&mut runtime, 6);
    let running = id_named(&runtime, "2026-12-23_編集会議");
    let other = id_named(&runtime, "2026-12-19_読書会_第14回");
    runtime.update(|_, tx| tx.focus("work-toggle", true));
    settle(&mut runtime, 4);
    runtime_press(&mut runtime, Key::Text(" ".into()), Mods::default());
    assert!(!runtime.state.work_open);
    assert!(matches!(
        runtime
            .state
            .jobs
            .running()
            .iter()
            .find(|job| job.session == running)
            .map(|job| job.phase),
        Some(Phase::Running)
    ));
    runtime.update(|_, tx| tx.focus(sidebar::session_widget_key(&other), true));
    settle(&mut runtime, 4);
    runtime_press(&mut runtime, Key::Text(" ".into()), Mods::default());
    assert_eq!(runtime.state.open_session_id(), Some(&other));
    assert!(matches!(
        runtime
            .state
            .jobs
            .running()
            .iter()
            .find(|job| job.session == running)
            .map(|job| job.phase),
        Some(Phase::Running)
    ));
}

fn end_first_job(runtime: &mut Runtime<UiState>) {
    runtime.update(|state, _| {
        let job = state.jobs.running()[0].id;
        state.worker_event(
            job,
            WorkerEvent::Finished(umayado_ui_model::protocol::Summary {
                lines: 0,
                length: umayado_core::SamplePos::new(16_000),
                skipped: None,
            }),
        );
        state.worker_exited(job, Some(0));
    });
    settle(runtime, 6);
}

#[test]
fn a_job_that_ends_leaves_focus_in_search_after_a_move() {
    let mut runtime = sessions_state();
    runtime.update(|state, _| state.capture_queue_one_running_two_waiting(false));
    settle(&mut runtime, 6);
    let front = id_named(&runtime, "2026-12-22_著者インタビュー_前編");
    runtime.click(&sidebar::work_down_key(&front));
    settle(&mut runtime, 6);
    runtime.click("search-input");
    settle(&mut runtime, 6);
    assert_eq!(focused_key(&runtime).as_deref(), Some("search-input"));
    end_first_job(&mut runtime);
    commit_search(&mut runtime, "著者");
    settle(&mut runtime, 3);
    assert_eq!(focused_key(&runtime).as_deref(), Some("search-input"));
    assert_eq!(runtime.state.search_edit.text, "著者");
}

#[test]
fn a_job_that_ends_leaves_focus_in_search_after_a_menu() {
    let mut runtime = sessions_state();
    runtime.update(|state, _| state.capture_queue_one_running_two_waiting(false));
    settle(&mut runtime, 6);
    let other = id_named(&runtime, "2026-12-19_読書会_第14回");
    runtime.click(&sidebar::row_more_key(&other));
    settle(&mut runtime, 6);
    runtime.click("row-menu-open");
    settle(&mut runtime, 6);
    runtime.click("search-input");
    settle(&mut runtime, 6);
    assert_eq!(focused_key(&runtime).as_deref(), Some("search-input"));
    end_first_job(&mut runtime);
    assert_eq!(focused_key(&runtime).as_deref(), Some("search-input"));
}

#[test]
fn a_job_that_ends_leaves_focus_on_another_control() {
    let mut runtime = sessions_state();
    runtime.update(|state, _| state.capture_queue_one_running_two_waiting(false));
    settle(&mut runtime, 6);
    let front = id_named(&runtime, "2026-12-22_著者インタビュー_前編");
    runtime.click(&sidebar::work_down_key(&front));
    settle(&mut runtime, 6);
    runtime.click("work-toggle");
    settle(&mut runtime, 6);
    assert_eq!(focused_key(&runtime).as_deref(), Some("work-toggle"));
    end_first_job(&mut runtime);
    assert_eq!(focused_key(&runtime).as_deref(), Some("work-toggle"));
}

#[test]
fn a_waiting_session_with_rows_can_be_played_from_its_header() {
    let mut runtime = sessions_state();
    runtime.update(|state, _| state.capture_queue_waiting_open());
    settle(&mut runtime, 6);
    assert!(!runtime.state.transcript().rows().is_empty());
    assert_eq!(
        element(&runtime, "play-button-label").and_then(|e| e.text),
        Some("▶ 再生".to_owned())
    );
    assert_eq!(
        element(&runtime, "primary-action").and_then(|e| e.label),
        Some("キューから外す".to_owned())
    );
}
