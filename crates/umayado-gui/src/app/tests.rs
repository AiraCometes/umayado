use std::collections::BTreeMap;

use umayado_core::Span;
use umayado_ui_model::listen::{PlayerTime, heard_pos, seek_time};
use umayado_ui_model::projection::DisplayRow;
use umayado_ui_model::projection::HeardRegion;
use umayado_ui_model::protocol::WorkerEvent;
use umayado_ui_model::shown::speakers_present;
use umayado_ui_model::theme::{
    NON_TEXT_CONTRAST, TEXT_CONTRAST, ThemeMode, ThemeSelection, contrast_ratio,
};

use super::*;

fn themes() -> impl Iterator<Item = ResolvedTheme> {
    PaletteId::ALL.into_iter().flat_map(|palette| {
        [ThemeMode::Light, ThemeMode::Dark]
            .into_iter()
            .map(move |mode| ThemeSelection { mode, palette }.resolve(false))
    })
}

#[test]
fn escape_closes_only_the_notice_on_screen() {
    let spec = rune::AppSpec::without_init("test", (100.0, 100.0), view);
    let handle = rune::App::new(spec).handle();
    let mut state = UiState::new(handle, host_for(true), None, false, None);
    state.load_failed_fixture();
    state.persistent_settings_error = Some("保存できません".to_owned());
    state.transient_error = Some("開けません".to_owned());
    let mut seen = Vec::new();
    let escape = KeyEvent {
        key: Key::Escape,
        mods: rune::Mods::default(),
    };
    let mut tx = Tx::default();
    while let Some((notice, _)) = state.notice() {
        seen.push(notice);
        assert!(on_key(&mut state, &escape, &mut tx));
    }
    assert!(on_key(&mut state, &escape, &mut tx));
    assert!(!on_key(&mut state, &escape, &mut tx));
    assert_eq!(seen, [Notice::Failure, Notice::Settings, Notice::Local]);
}

#[test]
fn models_download_screen_lists_required_and_optional_models() {
    let spec = rune::AppSpec::without_init("test", (1000.0, 700.0), view);
    let handle = rune::App::new(spec).handle();
    let empty = tempfile::tempdir().unwrap();
    let mut state = UiState::new(
        handle,
        host_for(true),
        Some(empty.path().to_path_buf()),
        false,
        None,
    );
    state.set_screen(ActiveScreen::Settings(SettingsSection::Models));
    let mut runtime = rune::Runtime::new(state, view, (1000.0, 700.0), rune::Env::new(true, 1.0));
    settle_frames(&mut runtime, 4);
    assert!(element(&runtime, "models-downloader").is_some());
    assert!(element(&runtime, "models-download-required-all").is_some());
    for model in umayado_net::PINNED_MODELS {
        assert!(
            element(&runtime, &format!("models-download-row-{}", model.slug)).is_some(),
            "missing row for {}",
            model.slug
        );
        let status = element(&runtime, &format!("models-download-status-{}", model.slug))
            .and_then(|element| element.text)
            .unwrap_or_default();
        assert_eq!(status, "未取得");
        let meta = element(&runtime, &format!("models-download-meta-{}", model.slug))
            .and_then(|element| element.text)
            .unwrap_or_default();
        assert!(meta.contains(model.license), "missing license in {meta}");
    }
    let meta = element(&runtime, "models-download-meta-silero-vad-v6.2")
        .and_then(|element| element.text)
        .unwrap_or_default();
    assert!(meta.contains("1.2 MB"));
    assert!(meta.contains("MIT"));
    let optional = element(&runtime, "models-download-optional");
    assert!(optional.is_some());
}

#[test]
fn missing_models_offer_a_download_button_on_the_start_screen() {
    let spec = rune::AppSpec::without_init("test", (1000.0, 700.0), view);
    let handle = rune::App::new(spec).handle();
    let mut state = UiState::new(handle, host_for(true), None, false, None);
    state.load_missing_model_fixture();
    let mut runtime = rune::Runtime::new(state, view, (1000.0, 700.0), rune::Env::new(true, 1.0));
    settle_frames(&mut runtime, 4);
    let download = element(&runtime, "asr-download-models").expect("download button");
    assert_eq!(download.role, "button");
}

fn sample_available_update() -> umayado_net::AvailableUpdate {
    umayado_net::AvailableUpdate {
        manifest: umayado_net::ReleaseManifest {
            version: String::from("0.2.0"),
            tag: String::from("v0.2.0"),
            published_at: String::from("2026-01-01T00:00:00Z"),
            release_url: String::from("https://github.com/AiraCometes/umayado/releases/tag/v0.2.0"),
            asset_name: String::from("umayado-windows-x64.zip"),
            notes: String::from("変更点\n- 更新確認を追加"),
        },
        zip_sha256: "a".repeat(64),
    }
}

#[test]
fn update_settings_show_toggle_manual_check_and_status() {
    let spec = rune::AppSpec::without_init("test", (1000.0, 700.0), view);
    let handle = rune::App::new(spec).handle();
    let mut state = UiState::new(handle, host_for(true), None, false, None);
    state.set_screen(ActiveScreen::Settings(SettingsSection::Update));
    let mut runtime = rune::Runtime::new(state, view, (1000.0, 700.0), rune::Env::new(true, 1.0));
    settle_frames(&mut runtime, 4);
    assert!(element(&runtime, "update-settings").is_some());
    assert!(element(&runtime, "update-auto-toggle").is_some());
    assert!(element(&runtime, "update-check-now").is_some());
    let status = element(&runtime, "update-check-status")
        .and_then(|element| element.text)
        .unwrap_or_default();
    assert_eq!(status, "未確認");

    runtime.update(|state, _| state.set_check_updates_on_startup(false));
    assert!(!runtime.state.settings.check_updates_on_startup);
    runtime.update(|state, _| state.start_update_check(true));
    settle_frames(&mut runtime, 4);
    let status = element(&runtime, "update-check-status")
        .and_then(|element| element.text)
        .unwrap_or_default();
    assert_eq!(status, "確認できませんでした");

    runtime.update(|state, _| {
        state.set_update_phase_for_test(update::UpdatePhase::Available(sample_available_update()));
    });
    settle_frames(&mut runtime, 4);
    let status = element(&runtime, "update-check-status")
        .and_then(|element| element.text)
        .unwrap_or_default();
    assert_eq!(status, "更新あり v0.2.0");
    assert!(element(&runtime, "update-open-details").is_some());
}

#[test]
fn available_update_badge_opens_dialog_with_release_notes() {
    let spec = rune::AppSpec::without_init("test", (1000.0, 700.0), view);
    let handle = rune::App::new(spec).handle();
    let mut state = UiState::new(handle, host_for(true), None, false, None);
    state.load_setup_fixture();
    state.set_update_phase_for_test(update::UpdatePhase::Available(sample_available_update()));
    let mut runtime = rune::Runtime::new(state, view, (1000.0, 700.0), rune::Env::new(true, 1.0));
    settle_frames(&mut runtime, 4);
    let badge = element(&runtime, "update-badge").expect("update badge");
    assert_eq!(badge.role, "button");
    let label = badge.label.unwrap_or_default();
    assert!(label.contains("更新あり v0.2.0"), "{label}");

    runtime.update(|state, tx| {
        state.open_update_dialog(Some("update-badge".to_owned()), tx);
    });
    settle_frames(&mut runtime, 4);
    assert!(element(&runtime, "update-dialog").is_some());
    let notes = element(&runtime, "update-notes-text")
        .and_then(|element| element.text)
        .unwrap_or_default();
    assert!(notes.contains("変更点"), "{notes}");
    assert!(notes.contains("更新確認を追加"), "{notes}");
    assert!(element(&runtime, "update-release-link").is_some());
    assert!(element(&runtime, "update-now").is_some());
    assert!(element(&runtime, "update-close").is_some());
}

#[test]
fn manual_zip_update_does_not_stop_worker_or_exit_when_installer_is_missing() {
    use std::cell::Cell;
    use std::rc::Rc;

    struct CountingHost {
        kills: Rc<Cell<usize>>,
        forgets: Rc<Cell<usize>>,
    }

    impl WorkerHost for CountingHost {
        fn spawn(&mut self, _job_id: JobId, _spec: JobSpec, _sink: WorkerSink) {}

        fn send(&mut self, _job: JobId, _stop: Stop) {}

        fn kill(&mut self, _job: JobId) {
            self.kills.set(self.kills.get() + 1);
        }

        fn forget(&mut self, _job: JobId) {
            self.forgets.set(self.forgets.get() + 1);
        }
    }

    let spec = rune::AppSpec::without_init("test", (1000.0, 700.0), view);
    let handle = rune::App::new(spec).handle();
    let mut state = UiState::new(handle, host_for(true), None, false, None);
    state.load_completed_fixture();
    start_fixture_running(&mut state);
    state.set_update_phase_for_test(update::UpdatePhase::Available(sample_available_update()));

    let kills = Rc::new(Cell::new(0));
    let forgets = Rc::new(Cell::new(0));
    state.host = Box::new(CountingHost {
        kills: Rc::clone(&kills),
        forgets: Rc::clone(&forgets),
    });
    let running_before = state.jobs.running().len();
    assert!(running_before > 0);

    let update = state.available_update().expect("available update");
    let temp = tempfile::tempdir().unwrap();
    let installer = temp.path().join("install.ps1");
    assert!(!installer.is_file());
    let mut opened = None;
    let outcome = state.launch_update(&update, Ok(installer), |url| {
        opened = Some(url.to_owned());
        Ok(())
    });

    assert_eq!(outcome, update::UpdateLaunch::Stayed);
    assert_eq!(kills.get(), 0);
    assert_eq!(forgets.get(), 0);
    assert_eq!(state.jobs.running().len(), running_before);
    assert!(!state.closed);
    assert_eq!(
        opened.as_deref(),
        Some(update.manifest.release_url.as_str())
    );
    assert!(
        state
            .transient_error
            .as_deref()
            .is_some_and(|message| message.contains("GitHub のリリースページ"))
    );
}

#[test]
fn escape_leaves_settings_only_after_the_notice_on_screen() {
    let spec = rune::AppSpec::without_init("test", (1000.0, 700.0), view);
    let handle = rune::App::new(spec).handle();
    let mut state = UiState::new(handle, host_for(true), None, false, None);
    state.load_completed_fixture();
    state.set_screen(ActiveScreen::Settings(SettingsSection::Models));
    state.transient_error = Some("開けません".to_owned());
    let mut runtime = rune::Runtime::new(state, view, (1000.0, 700.0), rune::Env::new(true, 1.0));
    runtime.on_key = Some(on_key);
    settle_frames(&mut runtime, 4);

    runtime_press(&mut runtime, Key::Escape);
    assert_eq!(runtime.state.notice().map(|(notice, _)| notice), None);
    assert_eq!(
        runtime.state.screen,
        ActiveScreen::Settings(SettingsSection::Models)
    );
    runtime_press(&mut runtime, Key::Escape);
    assert_eq!(runtime.state.screen, ActiveScreen::Workspace);
    assert!(runtime.state.view_job().is_none());
    assert!(!runtime.state.transcript().rows().is_empty());
}

#[test]
fn editing_the_output_name_validates_and_updates_the_session() {
    let spec = rune::AppSpec::without_init("test", (100.0, 100.0), view);
    let handle = rune::App::new(spec).handle();
    let mut state = UiState::new(handle, host_for(true), None, false, None);
    state.load_setup_fixture();
    assert!(state.setup_output().is_some());
    let mut tx = Tx::default();

    state.output_name_edit.replace_text("別名.txt");
    assert!(state.poll(Instant::now(), &mut tx));
    assert_eq!(state.output_name_error, None);
    assert_eq!(
        state
            .setup_output()
            .map(|output| display_file_name(output.as_path())),
        Some("別名.txt".to_owned())
    );

    let before = state.setup_output().cloned();
    state.output_name_edit.replace_text("bad/name.txt");
    assert!(state.poll(Instant::now(), &mut tx));
    assert!(state.output_name_error.is_some());
    assert_eq!(state.setup_output(), before.as_ref());

    state.output_name_edit.replace_text("  整った.txt");
    assert!(state.poll(Instant::now(), &mut tx));
    assert_eq!(state.output_name_error, None);
    assert_eq!(
        state
            .setup_output()
            .map(|output| display_file_name(output.as_path())),
        Some("整った.txt".to_owned())
    );

    state.change_output_folder(PathBuf::from("別フォルダー"));
    assert_eq!(
        state
            .setup_output()
            .map(|output| output.as_path().to_path_buf()),
        Some(PathBuf::from("別フォルダー").join("整った.txt"))
    );
}

#[test]
fn refused_drop_keeps_edited_output_name_and_disabled_start() {
    let spec = rune::AppSpec::without_init("test", (100.0, 100.0), view);
    let handle = rune::App::new(spec).handle();
    let mut state = UiState::new(handle, host_for(true), None, false, None);
    state.load_setup_fixture();
    assert!(state.start_ready());
    state.output_name_edit.replace_text("会議/不良.txt");
    assert!(state.poll(Instant::now(), &mut Tx::default()));
    assert!(state.output_name_error.is_some());
    assert!(!state.start_ready());

    state.drop_files(vec![PathBuf::from("one.wav"), PathBuf::from("two.wav")]);
    assert_eq!(state.setup_problem(), Some(Problem::ManyFiles));
    assert_eq!(state.output_name_edit.text, "会議/不良.txt");
    assert!(state.output_name_error.is_some());
    assert!(!state.start_ready());

    state.pick_file(demo_data::demo_input_path());
    assert_eq!(state.setup_problem(), None);
    assert_eq!(
        state.output_name_edit.text,
        "2026-12-08_座談会_街の本屋.txt"
    );
    assert_eq!(state.output_name_error, None);
    assert!(state.start_ready());
}

#[test]
fn accepted_drop_resets_invalid_output_name_and_starts_ready() {
    let spec = rune::AppSpec::without_init("test", (100.0, 100.0), view);
    let handle = rune::App::new(spec).handle();
    let mut state = UiState::new(handle, host_for(true), None, false, None);
    state.load_setup_fixture();
    state.output_name_edit.replace_text("会議/不良.txt");
    assert!(state.poll(Instant::now(), &mut Tx::default()));
    assert!(state.output_name_error.is_some());

    state.drop_files(vec![PathBuf::from("次の録音.wav")]);
    assert_eq!(state.setup_problem(), None);
    assert_eq!(state.output_name_edit.text, "次の録音.txt");
    assert_eq!(state.output_name_error, None);
    assert!(state.start_ready());
}

#[test]
fn leading_whitespace_default_output_name_is_normalized_before_it_can_overflow() {
    let spec = rune::AppSpec::without_init("test", (100.0, 100.0), view);
    let handle = rune::App::new(spec).handle();
    let mut state = UiState::new(handle, host_for(true), None, false, None);
    state.load_setup_fixture();

    let input = format!("{}{}.wav", "\u{3000}".repeat(3), "a".repeat(246));
    assert_eq!(input.encode_utf16().count(), 253);
    state.pick_file(PathBuf::from(input));
    let output = state.setup_output().unwrap();
    let name = display_file_name(output.as_path());
    assert_eq!(state.output_name_error, None);
    assert_eq!(name.encode_utf16().count(), 250);
    assert!(name.starts_with('a'));
    assert_eq!(state.output_name_edit.text, name);
    assert!(format!("{name}.rsm").encode_utf16().count() <= 254);
    assert!(state.start_ready());

    let over = format!("{}{}.wav", "\u{3000}".repeat(3), "a".repeat(247));
    assert_eq!(over.encode_utf16().count(), 254);
    state.pick_file(PathBuf::from(over));
    assert_eq!(
        state.output_name_error,
        Some(umayado_ui_model::setup::OutputNameError::TooLong.japanese())
    );
    assert!(!state.start_ready());
}

#[test]
fn long_default_output_name_is_rejected_until_shortened() {
    let spec = rune::AppSpec::without_init("test", (100.0, 100.0), view);
    let handle = rune::App::new(spec).handle();
    let mut state = UiState::new(handle, host_for(true), None, false, None);
    state.load_setup_fixture();

    let input = format!("{}.wav", "a".repeat(248));
    assert_eq!(input.encode_utf16().count(), 252);
    state.pick_file(PathBuf::from(input));
    let output_name = state
        .setup_output()
        .map(|output| display_file_name(output.as_path()))
        .unwrap();
    assert_eq!(output_name.encode_utf16().count(), 252);
    assert_eq!(
        state.output_name_error,
        Some(umayado_ui_model::setup::OutputNameError::TooLong.japanese())
    );
    assert!(!state.start_ready());

    state.output_name_edit.replace_text("短い.txt");
    assert!(state.poll(Instant::now(), &mut Tx::default()));
    assert_eq!(state.output_name_error, None);
    assert!(state.start_ready());
}

fn transcript_index(runtime: &rune::Runtime<UiState>) -> Option<usize> {
    runtime
        .tree
        .nodes
        .iter()
        .position(|node| node.named("transcript"))
}

fn named_scroll(runtime: &rune::Runtime<UiState>, name: &str) -> (f64, f64) {
    let index = runtime
        .tree
        .nodes
        .iter()
        .position(|node| node.named(name))
        .unwrap();
    let id = runtime.tree.nodes[index].id;
    let scroll = runtime.scroll.scrolls.get(&id).unwrap();
    (scroll.offset, scroll.max)
}

fn transcript_scroll(runtime: &rune::Runtime<UiState>) -> (f64, f64) {
    named_scroll(runtime, "transcript")
}

fn settle_frames(runtime: &mut rune::Runtime<UiState>, count: usize) {
    for _ in 0..count {
        runtime.frame(1.0 / 60.0);
    }
}

fn open_settings(runtime: &mut rune::Runtime<UiState>, section: SettingsSection) {
    runtime.update(|state, _| state.set_screen(ActiveScreen::Settings(section)));
    settle_frames(runtime, 4);
    assert!(
        transcript_index(runtime).is_some(),
        "settings unmounted the transcript"
    );
}

fn close_settings(runtime: &mut rune::Runtime<UiState>) {
    runtime.update(|state, tx| state.leave_settings(tx));
    settle_frames(runtime, 4);
}

fn append_fixture_rows(state: &mut UiState, count: usize) {
    use umayado_core::speakers::Recognition;
    use umayado_ui_model::projection::HeardRegion;

    let base = demo_data::fixture_script()
        .last()
        .unwrap()
        .span
        .end()
        .index();
    for index in 0..count {
        let start = base + (index as u64 + 1) * 32_000;
        let span = Span::new(SamplePos::new(start), SamplePos::new(start + 16_000)).unwrap();
        state.read.apply(Fact::RegionHeard(HeardRegion {
            span,
            heard: Recognition::from(format!("追加の発話{}", index + 1)),
        }));
    }
    state.refresh_shown();
    state.rows_version = state.rows_version.wrapping_add(1);
}

fn bump_rows(runtime: &mut rune::Runtime<UiState>, count: usize) {
    runtime.update(|state, _| append_fixture_rows(state, count));
    settle_frames(runtime, 4);
}

fn append_speaker_turns(state: &mut UiState, speakers: &[usize]) {
    state.add_speaker_turns_for_capture(speakers);
}

fn scroll_fixture() -> rune::Runtime<UiState> {
    let spec = rune::AppSpec::without_init("test", (1000.0, 700.0), view);
    let handle = rune::App::new(spec).handle();
    let mut state = UiState::new(handle, host_for(true), None, false, None);
    state.load_completed_fixture();
    let mut runtime = rune::Runtime::new(state, view, (1000.0, 700.0), rune::Env::new(true, 1.0));
    settle_frames(&mut runtime, 4);
    runtime
}

fn shown_ids(runtime: &rune::Runtime<UiState>) -> Vec<RowId> {
    let rows = runtime.state.transcript().rows();
    runtime
        .state
        .shown
        .iter()
        .map(|&index| RowId::Recognised(rows[index].id))
        .collect()
}

fn drawn_rows(runtime: &rune::Runtime<UiState>) -> Vec<(String, f32, f32, rune::Color)> {
    let mut rows: Vec<_> = runtime
        .elements()
        .into_iter()
        .filter(|element| {
            !element.exiting
                && element.role == "listitem"
                && element
                    .key
                    .as_deref()
                    .is_some_and(|key| key.starts_with("row-"))
        })
        .map(|element| {
            (
                element.key.unwrap_or_default(),
                element.rect[1],
                element.rect[3],
                element.fill,
            )
        })
        .collect();
    rows.sort_by(|a, b| a.1.total_cmp(&b.1));
    rows
}

fn press(runtime: &mut rune::Runtime<UiState>, key: Key) -> bool {
    let mut handled = false;
    runtime.update(|state, tx| {
        handled = on_key(
            state,
            &KeyEvent {
                key,
                mods: rune::Mods::default(),
            },
            tx,
        );
    });
    settle_frames(runtime, 2);
    handled
}

fn runtime_press(runtime: &mut rune::Runtime<UiState>, key: Key) {
    runtime_press_mods(runtime, key, rune::Mods::default());
}

fn runtime_press_mods(runtime: &mut rune::Runtime<UiState>, key: Key, mods: rune::Mods) {
    runtime.key(KeyEvent { key, mods });
    settle_frames(runtime, 2);
}

fn running_dropdown_fixture() -> rune::Runtime<UiState> {
    let mut runtime = scroll_fixture();
    runtime.update(|state, _| {
        start_fixture_running(state);
    });
    settle_frames(&mut runtime, 4);
    runtime
}

fn open_filter_dropdown(runtime: &mut rune::Runtime<UiState>) {
    runtime.update(|_, tx| tx.focus("filter-trigger", true));
    settle_frames(runtime, 4);
    runtime_press(runtime, Key::Enter);
    assert!(element(runtime, "filter-list").is_some());
    assert_eq!(focused_key(runtime).as_deref(), Some("filter-option-all"));
}

fn element(runtime: &rune::Runtime<UiState>, key: &str) -> Option<rune::ElementInfo> {
    runtime
        .elements()
        .into_iter()
        .find(|element| element.key.as_deref() == Some(key) && !element.exiting)
}

fn focused_key(runtime: &rune::Runtime<UiState>) -> Option<String> {
    runtime
        .elements()
        .into_iter()
        .find(|element| element.focused)
        .and_then(|element| element.key)
}

fn rest_on(runtime: &mut rune::Runtime<UiState>, key: &str) -> Option<(String, [f32; 4])> {
    let rect = element(runtime, key)?.rect;
    runtime.pointer_move(rect[0] + rect[2] * 0.5, rect[1] + rect[3] * 0.5);
    runtime.frame(1.0 / 60.0);
    runtime.frame(runtime.help_delay + 0.1);
    runtime
        .help_tooltip()
        .map(|(text, rect)| (text.to_owned(), rect))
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

fn filter_label_text(runtime: &rune::Runtime<UiState>) -> String {
    element(runtime, "filter-label")
        .and_then(|element| element.text)
        .unwrap_or_default()
}

fn option_has_check(runtime: &rune::Runtime<UiState>, key: &str) -> bool {
    let elements = runtime.elements();
    let Some(index) = elements
        .iter()
        .position(|element| element.key.as_deref() == Some(key) && !element.exiting)
    else {
        return false;
    };
    elements
        .iter()
        .any(|element| element.parent == Some(index) && element.text.as_deref() == Some("✓"))
}

fn option_ring_inside(runtime: &rune::Runtime<UiState>, key: &str) -> bool {
    let elements = runtime.elements();
    let Some(option) = elements
        .iter()
        .find(|element| element.key.as_deref() == Some(key) && !element.exiting)
    else {
        return false;
    };
    let [x, y, w, h] = option.rect;
    runtime.instances.iter().any(|instance| {
        instance.fill == [0.0; 4]
            && instance.border[3] > 0.0
            && instance.params[0] > 0.0
            && (instance.rect[0] - x).abs() < 0.75
            && (instance.rect[1] - y).abs() < 0.75
            && (instance.rect[2] - w).abs() < 0.75
            && (instance.rect[3] - h).abs() < 0.75
    })
}

fn start_fixture_running(state: &mut UiState) -> SessionId {
    state.install_demo_models(demo_data::demo_catalog());
    let projection = state.read.clone();
    let (selection, model_ids) = state.ready_selection().expect("demo models");
    let output = state
        .sessions
        .root()
        .map_or_else(
            || std::env::temp_dir().join("umayado-fixture-out.txt"),
            |root| root.join("out.txt"),
        )
        .to_string_lossy()
        .into_owned();
    let session = Session::new(
        demo_data::demo_input_path().to_string_lossy().into_owned(),
        output,
        selection,
        model_ids,
        state.sessions.default_label(),
        now_ms(),
    );
    let id = state.sessions.create(session).expect("fixture session");
    let original = std::mem::replace(&mut state.host, Box::new(SilentHost));
    state.view = InView::Nothing;
    let effects = state.jobs.ask(id.clone());
    state.apply_effects(effects);
    if let Some(job_id) = state
        .jobs
        .running()
        .iter()
        .find(|job| job.session == id)
        .map(|job| job.id)
    {
        state.jobs.hear(job_id, &WorkerEvent::Ready);
    }
    state.host = original;
    state.view = InView::Session(id.clone());
    state.live.remove(&id);
    state.read = projection;
    state.refresh_shown();
    state.rows_version = state.rows_version.wrapping_add(1);
    state.bump_shelf();
    state.sync_shelf_focus();
    id
}

fn running_job_id(state: &UiState) -> Option<JobId> {
    state.view_job().map(|job| job.id)
}

struct SilentHost;

impl WorkerHost for SilentHost {
    fn spawn(&mut self, _job_id: JobId, _spec: JobSpec, _sink: WorkerSink) {}

    fn send(&mut self, _job: JobId, _stop: Stop) {}

    fn kill(&mut self, _job: JobId) {}

    fn forget(&mut self, _job: JobId) {}
}

fn pause_fixture_recording(state: &mut UiState) {
    if state.jobs.running().is_empty() {
        start_fixture_running(state);
    }
    let Some(job) = running_job_id(state) else {
        return;
    };
    state.pause_view();
    state.worker_event(job, WorkerEvent::Paused);
    state.worker_exited(job, Some(0));
}

#[test]
fn speaker_filter_hides_other_lines_and_keeps_overlaps() {
    let mut runtime = scroll_fixture();
    let total = runtime.state.transcript().rows().len();
    assert_eq!(runtime.state.shown.len(), total);
    runtime.update(|state, _| state.toggle_speaker(2));
    settle_frames(&mut runtime, 4);
    let rows = runtime.state.transcript().rows();
    let expected: Vec<usize> = rows
        .iter()
        .enumerate()
        .filter(|(_, row)| match &row.speaker {
            RowSpeaker::Single(speaker) => *speaker == 2,
            RowSpeaker::Overlap(speakers) => speakers.contains(&2),
            _ => false,
        })
        .map(|(index, _)| index)
        .collect();
    assert_eq!(runtime.state.shown, expected);
    assert!(expected.len() < total);
    assert!(expected.iter().any(|&index| {
        matches!(&rows[index].speaker, RowSpeaker::Overlap(speakers) if speakers.contains(&2))
    }));
    let hidden = rows
        .iter()
        .position(|row| row.speaker == RowSpeaker::Single(1))
        .unwrap();
    assert!(!runtime.state.shown.contains(&hidden));
    assert!(
        runtime
            .state
            .shown
            .iter()
            .all(|&index| rows[index].speaker != RowSpeaker::Unknown)
    );
    runtime.update(|state, _| state.clear_speaker_filter());
    settle_frames(&mut runtime, 4);
    assert_eq!(runtime.state.shown, (0..total).collect::<Vec<_>>());
}

#[test]
fn arrow_keys_move_the_selection_only_through_shown_lines() {
    let mut runtime = scroll_fixture();
    runtime.update(|state, _| state.toggle_speaker(2));
    runtime.update(|_, tx| tx.scroll_to_y("transcript", 0.0));
    settle_frames(&mut runtime, 4);
    let ids = shown_ids(&runtime);
    assert!(ids.len() > 2);
    assert!(
        runtime
            .state
            .shown
            .windows(2)
            .any(|pair| pair[1] > pair[0] + 1)
    );
    runtime.update(|state, _| state.selected = None);
    assert!(press(&mut runtime, Key::Down));
    assert_eq!(runtime.state.selected, Some(ids[0]));
    for expected in &ids[1..] {
        assert!(press(&mut runtime, Key::Down));
        assert_eq!(runtime.state.selected, Some(*expected));
    }
    assert!(press(&mut runtime, Key::Down));
    assert_eq!(runtime.state.selected, Some(*ids.last().unwrap()));
    assert!(press(&mut runtime, Key::Up));
    assert_eq!(runtime.state.selected, Some(ids[ids.len() - 2]));
    assert!(press(&mut runtime, Key::Text("j".to_owned())));
    assert_eq!(runtime.state.selected, Some(ids[ids.len() - 3]));
    assert!(press(&mut runtime, Key::Text("k".to_owned())));
    assert_eq!(runtime.state.selected, Some(ids[ids.len() - 2]));
}

#[test]
fn settings_jk_direction_applies_at_once_and_is_saved() {
    let dir = std::env::temp_dir().join(format!("umayado-gui-jk-direction-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let settings_path = dir.join("settings.txt");
    let spec = rune::AppSpec::without_init("test", (1000.0, 700.0), view);
    let handle = rune::App::new(spec).handle();
    let mut state = UiState::new(
        handle,
        host_for(true),
        None,
        false,
        Some(settings_path.clone()),
    );
    state.load_completed_fixture();
    let mut runtime = rune::Runtime::new(state, view, (1000.0, 700.0), rune::Env::new(true, 1.0));
    settle_frames(&mut runtime, 4);
    let ids = shown_ids(&runtime);
    runtime.update(|state, _| state.selected = Some(ids[1]));
    settle_frames(&mut runtime, 4);
    assert!(press(&mut runtime, Key::Text("j".into())));
    assert_eq!(runtime.state.selected, Some(ids[0]));
    assert!(press(&mut runtime, Key::Text("k".into())));
    assert_eq!(runtime.state.selected, Some(ids[1]));

    open_settings(&mut runtime, SettingsSection::Controls);
    assert!(element(&runtime, "controls-settings").is_some());
    assert_eq!(
        element(&runtime, "jk-up-down").unwrap().label.as_deref(),
        Some("j で上、k で下")
    );
    assert_eq!(
        element(&runtime, "jk-down-up").unwrap().label.as_deref(),
        Some("j で下、k で上")
    );
    runtime.click("jk-down-up");
    settle_frames(&mut runtime, 4);
    assert_eq!(runtime.state.settings.jk_direction, JkDirection::JDownKUp);
    let saved = settings_file::load(&settings_path).unwrap();
    assert_eq!(saved.jk_direction, JkDirection::JDownKUp);
    assert!(saved.encode().contains("jk_direction=j-down\n"));
    close_settings(&mut runtime);
    assert!(press(&mut runtime, Key::Text("j".into())));
    assert_eq!(runtime.state.selected, Some(ids[2]));
    assert!(press(&mut runtime, Key::Text("k".into())));
    assert_eq!(runtime.state.selected, Some(ids[1]));

    let restarted = UiState::new(
        rune::App::new(rune::AppSpec::without_init("test", (1000.0, 700.0), view)).handle(),
        host_for(true),
        None,
        false,
        Some(settings_path.clone()),
    );
    assert_eq!(restarted.settings.jk_direction, JkDirection::JDownKUp);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_hidden_selection_moves_to_the_nearest_shown_line_before_it() {
    let mut runtime = scroll_fixture();
    let rows = runtime.state.transcript().rows();
    let hidden_index = rows
        .iter()
        .position(|row| row.speaker == RowSpeaker::Single(3))
        .unwrap();
    let hidden_id = RowId::Recognised(rows[hidden_index].id);
    let expected = rows[..hidden_index]
        .iter()
        .enumerate()
        .rev()
        .find(|(_, row)| match &row.speaker {
            RowSpeaker::Single(speaker) => *speaker == 2,
            RowSpeaker::Overlap(speakers) => speakers.contains(&2),
            _ => false,
        })
        .map(|(index, _)| RowId::Recognised(rows[index].id));
    assert!(expected.is_some());
    assert!(matches!(rows[0].speaker, RowSpeaker::Single(1)));
    let first_hidden = RowId::Recognised(rows[0].id);
    runtime.update(|state, _| state.selected = Some(hidden_id));
    runtime.update(|state, _| state.toggle_speaker(2));
    settle_frames(&mut runtime, 4);
    assert_eq!(runtime.state.selected, expected);

    runtime.update(|state, _| {
        state.clear_speaker_filter();
        state.selected = Some(first_hidden);
    });
    runtime.update(|state, _| state.toggle_speaker(2));
    settle_frames(&mut runtime, 4);
    assert_eq!(runtime.state.selected, None);
}

#[test]
fn rows_rebuilt_by_new_turns_keep_the_filter() {
    let mut runtime = scroll_fixture();
    runtime.update(|state, _| state.toggle_speaker(2));
    settle_frames(&mut runtime, 4);
    let version_before = runtime.state.rows_version;
    let last_end = runtime
        .state
        .transcript()
        .rows()
        .last()
        .map(|row| row.span.end())
        .unwrap();
    let start = last_end.after(u64::from(RATE));
    let end = start.after(u64::from(RATE));
    let span = Span::new(start, end).unwrap();
    let settled = umayado_ui_model::projection::SettledTurns {
        turns: vec![umayado_core::speakers::Turn { span, speaker: 2 }],
        watermark: end,
    };
    runtime.update(|state, _| {
        state.read.ingest([Fact::TurnsSettled(settled)]);
        state.refresh_shown();
        state.rows_version = state.rows_version.wrapping_add(1);
    });
    settle_frames(&mut runtime, 4);
    assert!(!runtime.state.speaker_filter.is_all());
    assert_ne!(runtime.state.rows_version, version_before);
    let rows = runtime.state.transcript().rows();
    let expected: Vec<usize> = rows
        .iter()
        .enumerate()
        .filter(|(_, row)| match &row.speaker {
            RowSpeaker::Single(speaker) => *speaker == 2,
            RowSpeaker::Overlap(speakers) => speakers.contains(&2),
            _ => false,
        })
        .map(|(index, _)| index)
        .collect();
    assert_eq!(runtime.state.shown, expected);
    assert!(!expected.is_empty());
    assert!(expected.len() < rows.len());
}

#[test]
fn appended_rows_while_filtered_respect_the_filter() {
    let mut runtime = scroll_fixture();
    runtime.update(|state, _| state.toggle_speaker(2));
    settle_frames(&mut runtime, 4);
    let rows_before = runtime.state.transcript().rows().len();
    let shown_before = runtime.state.shown.clone();
    bump_rows(&mut runtime, 3);
    let rows = runtime.state.transcript().rows();
    assert_eq!(rows.len(), rows_before + 3);
    assert_eq!(runtime.state.shown, shown_before);
    assert!(
        rows[rows_before..]
            .iter()
            .all(|row| !runtime.state.speaker_filter.admits(&row.speaker))
    );
    let total = rows.len();
    runtime.update(|state, _| state.clear_speaker_filter());
    settle_frames(&mut runtime, 4);
    assert_eq!(runtime.state.shown, (0..total).collect::<Vec<_>>());
}

#[test]
fn a_filtered_single_line_split_by_new_turns_updates_drawn_rows_and_selection() {
    fn piece(start: u64, end: u64) -> Span {
        Span::new(SamplePos::new(start), SamplePos::new(end)).unwrap()
    }

    let first = "最初の短い文。";
    let second = "これは二つ目の長い文で、折り返しの行数が変わることを確かめるために十分な長さにしておきます。";
    let heard = umayado_core::speakers::Recognition::from_pieces(
        format!("{first}{second}"),
        &[
            (piece(0, 16_000), first.to_owned()),
            (piece(16_000, 32_000), second.to_owned()),
        ],
    );
    let spec = rune::AppSpec::without_init("test", (1000.0, 700.0), view);
    let handle = rune::App::new(spec).handle();
    let mut state = UiState::new(handle, host_for(true), None, false, None);
    state.load_completed_fixture();
    state.reset_transcript(Mode::Diarized);
    state.toggle_speaker(1);
    state.read.apply(Fact::RegionHeard(
        umayado_ui_model::projection::HeardRegion {
            span: piece(0, 32_000),
            heard,
        },
    ));
    state.read.apply(Fact::TurnsSettled(
        umayado_ui_model::projection::SettledTurns {
            turns: vec![umayado_core::speakers::Turn {
                span: piece(0, 32_000),
                speaker: 0,
            }],
            watermark: SamplePos::new(32_000),
        },
    ));
    state.refresh_shown();
    state.rows_version = state.rows_version.wrapping_add(1);
    state.selected = Some(rid(RowKey { region: 0, line: 0 }));
    let mut runtime = rune::Runtime::new(state, view, (1000.0, 700.0), rune::Env::new(true, 1.0));
    settle_frames(&mut runtime, 4);
    assert_eq!(runtime.state.shown.len(), 1);
    assert_eq!(runtime.state.speakers, vec![1]);
    let before = drawn_rows(&runtime);
    assert_eq!(before.len(), 1);
    assert_eq!(before[0].0, "row-0-0");
    let selected_fill = before[0].3;
    let original_height = before[0].2;

    runtime.update(|state, _| {
        state.read.ingest([Fact::TurnsSettled(
            umayado_ui_model::projection::SettledTurns {
                turns: vec![
                    umayado_core::speakers::Turn {
                        span: piece(0, 32_000),
                        speaker: 0,
                    },
                    umayado_core::speakers::Turn {
                        span: piece(16_000, 32_000),
                        speaker: 1,
                    },
                ],
                watermark: SamplePos::new(32_000),
            },
        )]);
        state.refresh_shown();
        state.rows_version = state.rows_version.wrapping_add(1);
    });
    settle_frames(&mut runtime, 20);
    assert_eq!(runtime.state.shown.len(), 2);
    assert_eq!(runtime.state.speakers, vec![1, 2]);
    let after = drawn_rows(&runtime);
    let keys: Vec<&str> = after.iter().map(|(key, _, _, _)| key.as_str()).collect();
    assert_eq!(keys, vec!["row-0-0", "row-0-1"]);
    assert!(after[0].1 < after[1].1, "drawn rows out of order");
    assert!(
        after[0].2 < original_height,
        "first line did not shrink: {original_height} -> {}",
        after[0].2
    );
    assert!(
        after[1].2 > after[0].2,
        "second line should wrap taller: {} vs {}",
        after[1].2,
        after[0].2
    );
    assert_eq!(
        after[0].3, selected_fill,
        "selection moved off the first drawn line"
    );
    assert_ne!(after[1].3, selected_fill, "second line drawn as selected");
    assert_eq!(
        runtime.state.selected,
        Some(rid(RowKey { region: 0, line: 0 }))
    );
}

#[test]
fn the_saved_txt_is_unchanged_by_the_filter() {
    let mut runtime = scroll_fixture();
    let before_txt = runtime.state.transcript().render_final_txt();
    assert!(before_txt.is_some());
    let before_rows = runtime.state.transcript().rows().to_vec();
    runtime.update(|state, _| state.toggle_speaker(2));
    runtime.update(|state, _| state.toggle_speaker(3));
    settle_frames(&mut runtime, 4);
    runtime.update(|state, _| state.clear_speaker_filter());
    settle_frames(&mut runtime, 4);
    assert_eq!(runtime.state.transcript().render_final_txt(), before_txt);
    assert_eq!(runtime.state.transcript().rows(), before_rows.as_slice());
}

#[test]
fn speaker_filter_dropdown_toggles_speakers_and_stays_open() {
    let mut runtime = scroll_fixture();
    let trigger = runtime
        .find_by_role("combobox", "話者で絞り込み")
        .expect("filter trigger");
    assert_eq!(trigger.expanded, Some(false));
    assert_eq!(filter_label_text(&runtime), "全員");
    assert!(trigger.rect[2] <= 130.0);

    runtime.click("filter-trigger");
    settle_frames(&mut runtime, 4);
    assert_eq!(
        element(&runtime, "filter-trigger").unwrap().expanded,
        Some(true)
    );
    let tree = runtime.accessibility_json();
    let list = a11y_find(&tree, "filter-list").expect("listbox");
    assert_eq!(list["role"], "list-box");
    assert_eq!(list["name"], "話者で絞り込み");
    assert!(a11y_state(
        a11y_find(&tree, "filter-option-all").unwrap(),
        "selected"
    ));
    assert!(!a11y_state(
        a11y_find(&tree, "filter-option-speaker-1").unwrap(),
        "selected"
    ));

    runtime.click("filter-option-speaker-1");
    settle_frames(&mut runtime, 4);
    runtime.click("filter-option-speaker-2");
    settle_frames(&mut runtime, 4);
    assert!(
        element(&runtime, "filter-list").is_some(),
        "list closed after picking"
    );
    assert_eq!(filter_label_text(&runtime), "話者1, 話者2");
    assert!(element(&runtime, "filter-trigger").unwrap().rect[2] <= 130.0);
    let tree = runtime.accessibility_json();
    let trigger = a11y_find(&tree, "filter-trigger").unwrap();
    assert_eq!(trigger["name"], "話者で絞り込み");
    assert_eq!(trigger["value"], "話者1, 話者2");
    assert!(a11y_state(trigger, "expanded"));
    assert_eq!(trigger["hasPopup"], "listbox");
    assert!(a11y_state(
        a11y_find(&tree, "filter-option-speaker-1").unwrap(),
        "selected"
    ));
    assert!(a11y_state(
        a11y_find(&tree, "filter-option-speaker-2").unwrap(),
        "selected"
    ));
    assert!(!a11y_state(
        a11y_find(&tree, "filter-option-speaker-3").unwrap(),
        "selected"
    ));
    assert!(!a11y_state(
        a11y_find(&tree, "filter-option-all").unwrap(),
        "selected"
    ));

    runtime.click("filter-option-speaker-3");
    settle_frames(&mut runtime, 4);
    assert_eq!(filter_label_text(&runtime), "話者1, 話者2, 他");
    runtime.click("filter-option-all");
    settle_frames(&mut runtime, 4);
    assert!(
        element(&runtime, "filter-list").is_some(),
        "all closed the list"
    );
    assert_eq!(filter_label_text(&runtime), "全員");
    assert!(a11y_state(
        a11y_find(&runtime.accessibility_json(), "filter-option-all").unwrap(),
        "selected"
    ));
    runtime.click("filter-option-speaker-2");
    settle_frames(&mut runtime, 4);
    assert_eq!(filter_label_text(&runtime), "話者2");
}

#[test]
fn speaker_filter_focus_ring_follows_keyboard_not_pointer() {
    let mut runtime = scroll_fixture();
    runtime.click("filter-trigger");
    settle_frames(&mut runtime, 4);
    let option = element(&runtime, "filter-option-all").expect("first option");
    assert!(option.focused);
    assert!(!option.focus_visible, "mouse open showed a focus ring");
    runtime.pointer_down(500.0, 400.0);
    runtime.pointer_up(500.0, 400.0);
    settle_frames(&mut runtime, 4);
    let trigger = element(&runtime, "filter-trigger").expect("trigger");
    assert!(trigger.focused);
    assert!(!trigger.focus_visible, "mouse close showed a focus ring");
    runtime_press(&mut runtime, Key::Enter);
    let option = element(&runtime, "filter-option-all").expect("first option");
    assert!(option.focused);
    assert!(
        option.focus_visible,
        "Enter after a mouse close hid the focus ring"
    );

    let mut runtime = scroll_fixture();
    runtime.update(|_, tx| tx.focus("filter-trigger", true));
    settle_frames(&mut runtime, 4);
    runtime_press(&mut runtime, Key::Enter);
    let option = element(&runtime, "filter-option-all").expect("first option");
    assert!(option.focused);
    assert!(option.focus_visible, "keyboard open hid the focus ring");
    runtime_press(&mut runtime, Key::Escape);
    let trigger = element(&runtime, "filter-trigger").expect("trigger");
    assert!(trigger.focused);
    assert!(trigger.focus_visible, "keyboard close hid the focus ring");

    let mut runtime = scroll_fixture();
    runtime.update(|_, tx| tx.focus("filter-trigger", true));
    settle_frames(&mut runtime, 4);
    runtime.click("filter-trigger");
    settle_frames(&mut runtime, 4);
    let option = element(&runtime, "filter-option-all").expect("first option");
    assert!(
        !option.focus_visible,
        "pointer open kept keyboard focus visible"
    );

    let mut runtime = scroll_fixture();
    runtime.click("filter-trigger");
    settle_frames(&mut runtime, 4);
    runtime_press(&mut runtime, Key::Escape);
    let trigger = element(&runtime, "filter-trigger").expect("trigger");
    assert!(trigger.focused);
    assert!(
        trigger.focus_visible,
        "Escape after a mouse open hid the focus ring"
    );
}

#[test]
fn speaker_filter_selected_option_uses_accent_fill_and_check_mark() {
    let mut runtime = scroll_fixture();
    runtime.update(|state, _| {
        state.toggle_speaker(1);
        state.toggle_speaker(2);
    });
    settle_frames(&mut runtime, 4);
    let resolved = runtime.state.settings.view.theme.resolve(true);
    let t = resolved.tokens;
    runtime.click("filter-trigger");
    settle_frames(&mut runtime, 4);
    let one = element(&runtime, "filter-option-speaker-1").unwrap();
    let two = element(&runtime, "filter-option-speaker-2").unwrap();
    let three = element(&runtime, "filter-option-speaker-3").unwrap();
    let all = element(&runtime, "filter-option-all").unwrap();
    assert_eq!(one.effective_fill, Some(color(t.accent_surface)));
    assert_eq!(two.effective_fill, Some(color(t.accent_surface)));
    assert_eq!(three.effective_fill, Some(color(t.bg_elevated)));
    assert_eq!(all.effective_fill, Some(color(t.bg_elevated)));
    assert!(!option_has_check(&runtime, "filter-option-all"));
    assert!(option_has_check(&runtime, "filter-option-speaker-1"));
    assert!(option_has_check(&runtime, "filter-option-speaker-2"));
    assert!(!option_has_check(&runtime, "filter-option-speaker-3"));

    let one_rect = one.rect;
    runtime.pointer_move(
        one_rect[0] + one_rect[2] * 0.5,
        one_rect[1] + one_rect[3] * 0.5,
    );
    settle_frames(&mut runtime, 4);
    assert_eq!(
        element(&runtime, "filter-option-speaker-1")
            .unwrap()
            .effective_fill,
        Some(color(t.accent_surface)),
        "selected hover changed its fill"
    );
    let three_rect = three.rect;
    runtime.pointer_move(
        three_rect[0] + three_rect[2] * 0.5,
        three_rect[1] + three_rect[3] * 0.5,
    );
    settle_frames(&mut runtime, 4);
    assert_eq!(
        element(&runtime, "filter-option-speaker-3")
            .unwrap()
            .effective_fill,
        Some(color(resolved.flat(t.bg_elevated, Interaction::Hover).fill)),
        "unselected hover did not use the flat hover fill"
    );
}

#[test]
fn speaker_filter_focus_ring_is_inside_every_focused_option() {
    let mut runtime = scroll_fixture();
    let mut last_end = runtime
        .state
        .transcript()
        .rows()
        .last()
        .map(|row| row.span.end())
        .unwrap();
    let mut facts = Vec::new();
    let mut turns = Vec::new();
    for index in 0..10u64 {
        let start = last_end.index() + (index + 1) * 32_000;
        let span = Span::new(SamplePos::new(start), SamplePos::new(start + 16_000)).unwrap();
        facts.push(Fact::RegionHeard(
            umayado_ui_model::projection::HeardRegion {
                span,
                heard: umayado_core::speakers::Recognition::from(format!(
                    "追加の発話{}",
                    index + 1
                )),
            },
        ));
        turns.push(umayado_core::speakers::Turn {
            span,
            speaker: u32::try_from(index).unwrap() + 4,
        });
    }
    last_end = turns.last().unwrap().span.end();
    facts.push(Fact::TurnsSettled(
        umayado_ui_model::projection::SettledTurns {
            turns,
            watermark: last_end,
        },
    ));
    runtime.update(|state, _| {
        state.read.ingest(facts);
        state.refresh_shown();
        state.rows_version = state.rows_version.wrapping_add(1);
    });
    settle_frames(&mut runtime, 4);
    runtime.update(|_, tx| tx.focus("filter-trigger", true));
    settle_frames(&mut runtime, 4);
    runtime_press(&mut runtime, Key::Enter);
    let focused = focused_key(&runtime).expect("focused option");
    assert!(
        option_ring_inside(&runtime, &focused),
        "first option ring clipped"
    );
    runtime_press(&mut runtime, Key::Down);
    let focused = focused_key(&runtime).expect("focused option");
    assert!(
        option_ring_inside(&runtime, &focused),
        "middle option ring clipped"
    );
    runtime_press(&mut runtime, Key::End);
    let focused = focused_key(&runtime).expect("focused option");
    assert!(
        option_ring_inside(&runtime, &focused),
        "last option ring clipped"
    );
}

#[test]
fn speaker_filter_short_label_fits_two_digit_speakers_at_640_while_running() {
    let mut runtime = running_dropdown_fixture();
    runtime.update(|state, _| {
        append_speaker_turns(state, &(4..=15).collect::<Vec<_>>());
        state.toggle_speaker(10);
        state.toggle_speaker(11);
        state.toggle_speaker(12);
    });
    settle_frames(&mut runtime, 4);
    assert_eq!(filter_label_text(&runtime), "話者10, 話者11, 他");
    runtime.set_viewport((640.0, 700.0), 1.0);
    settle_frames(&mut runtime, 4);
    assert!(runtime.state.view_job().is_some());
    let trigger = element(&runtime, "filter-trigger").expect("trigger");
    assert!(trigger.rect[2] <= 160.0);
    assert!(trigger.rect[0] + trigger.rect[2] <= 640.0);
    let label = element(&runtime, "filter-label").expect("label");
    assert_eq!(label.text.as_deref(), Some("話者10, 話者11, 他"));
    assert!(!label.text_cut, "two-digit speaker label was cut off");

    runtime.update(|state, _| {
        state.clear_speaker_filter();
        state.toggle_speaker(1);
        state.toggle_speaker(2);
        state.toggle_speaker(10);
    });
    settle_frames(&mut runtime, 4);
    assert_eq!(filter_label_text(&runtime), "話者1, 話者2, 他");
    runtime.update(|state, _| {
        state.clear_speaker_filter();
        state.toggle_speaker(11);
        state.toggle_speaker(10);
    });
    settle_frames(&mut runtime, 4);
    assert_eq!(filter_label_text(&runtime), "話者10, 話者11");
}

#[test]
fn speaker_filter_help_lists_all_selected_speakers_and_hides_while_open() {
    let mut runtime = scroll_fixture();
    assert!(rest_on(&mut runtime, "filter-trigger").is_none());
    assert!(element(&runtime, "filter-trigger").unwrap().help.is_none());

    runtime.update(|state, _| state.toggle_speaker(2));
    settle_frames(&mut runtime, 4);
    assert_eq!(
        element(&runtime, "filter-trigger").unwrap().help.as_deref(),
        Some("話者2")
    );
    let (text, _) = rest_on(&mut runtime, "filter-trigger").expect("one speaker tooltip");
    assert_eq!(text, "話者2");

    runtime.update(|state, _| {
        state.toggle_speaker(1);
        state.toggle_speaker(3);
    });
    settle_frames(&mut runtime, 4);
    let (text, _) = rest_on(&mut runtime, "filter-trigger").expect("many speaker tooltip");
    assert_eq!(text, "話者1, 話者2, 話者3");

    runtime.click("filter-trigger");
    settle_frames(&mut runtime, 4);
    assert!(element(&runtime, "filter-list").is_some());
    assert!(element(&runtime, "filter-trigger").unwrap().help.is_none());
    assert!(rest_on(&mut runtime, "filter-trigger").is_none());
}

#[test]
fn speaker_filter_help_wraps_many_speakers_inside_the_window() {
    let mut runtime = running_dropdown_fixture();
    runtime.update(|state, _| {
        append_speaker_turns(state, &(4..=40).collect::<Vec<_>>());
        for speaker in 1..=40 {
            state.toggle_speaker(speaker);
        }
    });
    settle_frames(&mut runtime, 4);
    runtime.set_viewport((640.0, 700.0), 1.0);
    settle_frames(&mut runtime, 4);
    let (text, rect) = rest_on(&mut runtime, "filter-trigger").expect("tooltip");
    assert!(text.starts_with("話者1, 話者2,"), "{text}");
    assert!(text.ends_with("話者40"), "{text}");
    assert!(rect[0] >= 0.0 && rect[1] >= 0.0, "{rect:?}");
    assert!(rect[0] + rect[2] <= 640.0, "{rect:?}");
    assert!(rect[1] + rect[3] <= 700.0, "{rect:?}");
    assert!(rect[3] > 30.0, "many speakers did not wrap: {rect:?}");
}

#[test]
fn speaker_filter_a11y_value_is_the_full_list_without_a_duplicate_description() {
    let mut runtime = scroll_fixture();
    runtime.update(|state, _| {
        state.toggle_speaker(1);
        state.toggle_speaker(2);
        state.toggle_speaker(3);
    });
    settle_frames(&mut runtime, 4);
    let tree = runtime.accessibility_json();
    let trigger = a11y_find(&tree, "filter-trigger").expect("trigger");
    assert_eq!(trigger["name"], "話者で絞り込み");
    assert_eq!(trigger["value"], "話者1, 話者2, 話者3");
    assert!(
        trigger["description"]
            .as_str()
            .is_none_or(|description| description.is_empty()),
        "{trigger:?}"
    );

    runtime.click("filter-trigger");
    settle_frames(&mut runtime, 4);
    let tree = runtime.accessibility_json();
    let trigger = a11y_find(&tree, "filter-trigger").expect("trigger");
    assert_eq!(trigger["value"], "話者1, 話者2, 話者3");
    assert!(
        trigger["description"]
            .as_str()
            .is_none_or(|description| description.is_empty()),
        "{trigger:?}"
    );
}

#[test]
fn speaker_filter_help_look_uses_the_app_theme_tokens() {
    let mut runtime = scroll_fixture();
    let theme = ThemeSelection {
        mode: ThemeMode::Light,
        palette: PaletteId::Standard,
    };
    runtime.update(|state, _| state.settings.view.theme = theme);
    settle_frames(&mut runtime, 4);
    let resolved = theme.resolve(true);
    let t = resolved.tokens;
    let look = runtime.core().help_look();
    assert_eq!(look.fill, color(t.bg_elevated));
    assert_eq!(look.ink, color(t.ink_primary));
    assert_eq!(look.font, TextStyle::new(12.0, 500.0).lh(16.0));
}

#[test]
fn speaker_filter_dropdown_keyboard_dismissal_and_focus_return() {
    let mut runtime = scroll_fixture();
    runtime.update(|_, tx| tx.focus("filter-trigger", true));
    settle_frames(&mut runtime, 4);
    assert_eq!(focused_key(&runtime).as_deref(), Some("filter-trigger"));

    runtime_press(&mut runtime, Key::Enter);
    assert!(
        element(&runtime, "filter-list").is_some(),
        "Enter did not open"
    );
    assert_eq!(focused_key(&runtime).as_deref(), Some("filter-option-all"));
    runtime_press(&mut runtime, Key::Down);
    assert_eq!(
        focused_key(&runtime).as_deref(),
        Some("filter-option-speaker-1")
    );
    runtime_press(&mut runtime, Key::Text(" ".into()));
    assert!(
        element(&runtime, "filter-list").is_some(),
        "Space closed the list"
    );
    assert_eq!(filter_label_text(&runtime), "話者1");
    runtime_press(&mut runtime, Key::Down);
    assert_eq!(
        focused_key(&runtime).as_deref(),
        Some("filter-option-speaker-2")
    );
    runtime_press(&mut runtime, Key::Enter);
    assert_eq!(filter_label_text(&runtime), "話者1, 話者2");
    assert!(
        element(&runtime, "filter-list").is_some(),
        "Enter closed the list"
    );
    runtime_press(&mut runtime, Key::Up);
    assert_eq!(
        focused_key(&runtime).as_deref(),
        Some("filter-option-speaker-1")
    );

    runtime_press(&mut runtime, Key::Escape);
    assert!(
        element(&runtime, "filter-list").is_none(),
        "Escape did not close"
    );
    assert_eq!(
        element(&runtime, "filter-trigger").unwrap().expanded,
        Some(false)
    );
    assert_eq!(focused_key(&runtime).as_deref(), Some("filter-trigger"));

    runtime_press(&mut runtime, Key::Text(" ".into()));
    assert!(
        element(&runtime, "filter-list").is_some(),
        "Space did not open"
    );
    runtime.pointer_down(500.0, 400.0);
    runtime.pointer_up(500.0, 400.0);
    settle_frames(&mut runtime, 4);
    assert!(
        element(&runtime, "filter-list").is_none(),
        "outside click did not close"
    );
    assert_eq!(
        element(&runtime, "filter-trigger").unwrap().expanded,
        Some(false)
    );
}

#[test]
fn speaker_filter_tab_and_shift_tab_close_list_and_return_focus() {
    for mods in [rune::Mods::default(), rune::Mods::SHIFT] {
        let mut runtime = running_dropdown_fixture();
        open_filter_dropdown(&mut runtime);
        runtime_press_mods(&mut runtime, Key::Tab, mods);
        assert!(
            element(&runtime, "filter-list").is_none(),
            "Tab ({mods:?}) left the filter list open"
        );
        assert_eq!(
            focused_key(&runtime).as_deref(),
            Some("filter-trigger"),
            "Tab ({mods:?}) did not focus the filter control"
        );
    }
}

#[test]
fn speaker_filter_tab_three_times_and_space_keep_job_running() {
    let mut runtime = running_dropdown_fixture();
    open_filter_dropdown(&mut runtime);
    for _ in 0..3 {
        runtime_press(&mut runtime, Key::Tab);
    }
    assert!(element(&runtime, "filter-list").is_none());
    assert!(runtime.state.view_job().is_some());
    assert_eq!(focused_key(&runtime).as_deref(), Some("cancel-button"));
}

#[test]
fn speaker_filter_shift_tab_three_times_and_space_do_not_cancel_job() {
    let mut runtime = running_dropdown_fixture();
    open_filter_dropdown(&mut runtime);
    for _ in 0..3 {
        runtime_press_mods(&mut runtime, Key::Tab, rune::Mods::SHIFT);
    }
    runtime_press(&mut runtime, Key::Text(" ".into()));
    assert!(
        element(&runtime, "filter-list").is_none(),
        "filter list stayed open after Shift+Tab x3 and Space"
    );
    assert!(
        matches!(
            runtime.state.view_job().map(|job| job.phase),
            Some(Phase::Running)
        ),
        "Shift+Tab x3 and Space paused or cancelled the running job"
    );
}

#[test]
fn speaker_filter_closes_when_focus_leaves_the_list() {
    let mut runtime = running_dropdown_fixture();
    open_filter_dropdown(&mut runtime);
    runtime.update(|_, tx| tx.focus("settings-trigger", true));
    settle_frames(&mut runtime, 4);
    assert!(
        element(&runtime, "filter-list").is_none(),
        "filter list stayed open with focus outside"
    );
    assert_eq!(focused_key(&runtime).as_deref(), Some("settings-trigger"));

    let mut runtime = running_dropdown_fixture();
    runtime.update(|_, tx| tx.focus("filter-trigger", true));
    settle_frames(&mut runtime, 4);
    runtime.update(|state, _| state.set_filter_menu_open(true));
    settle_frames(&mut runtime, 4);
    assert!(element(&runtime, "filter-list").is_some());
    assert_eq!(focused_key(&runtime).as_deref(), Some("filter-trigger"));
    runtime.update(|_, tx| tx.focus("settings-trigger", true));
    settle_frames(&mut runtime, 4);
    assert!(
        element(&runtime, "filter-list").is_none(),
        "filter list stayed open after its control lost focus"
    );
    assert_eq!(focused_key(&runtime).as_deref(), Some("settings-trigger"));
}

#[test]
fn speaker_filter_dropdown_blocks_transcript_shortcuts() {
    let mut runtime = scroll_fixture();
    runtime.update(|state, _| {
        start_fixture_running(state);
    });
    let ids = shown_ids(&runtime);
    assert!(ids.len() >= 3);
    runtime.update(|state, _| state.selected = Some(ids[0]));
    settle_frames(&mut runtime, 4);
    let preset = runtime.state.settings.view.preset;

    assert!(press(&mut runtime, Key::Text("k".into())));
    assert_eq!(runtime.state.selected, Some(ids[1]));
    assert!(press(&mut runtime, Key::Text("j".into())));
    assert_eq!(runtime.state.selected, Some(ids[0]));

    runtime.update(|_, tx| tx.focus("filter-trigger", true));
    settle_frames(&mut runtime, 4);
    runtime_press(&mut runtime, Key::Enter);
    assert!(element(&runtime, "filter-list").is_some());

    for key in [
        Key::Text("j".into()),
        Key::Text("k".into()),
        Key::Up,
        Key::Down,
        Key::Text("1".into()),
        Key::Text("2".into()),
        Key::Text("3".into()),
        Key::Text(" ".into()),
    ] {
        assert!(
            press(&mut runtime, key.clone()),
            "{key:?} was not consumed while the filter list was open"
        );
    }
    assert!(
        matches!(
            runtime.state.view_job().map(|job| job.phase),
            Some(Phase::Running)
        ),
        "Space paused the transcript while the filter list was open"
    );
    assert_eq!(runtime.state.selected, Some(ids[0]));
    assert_eq!(runtime.state.settings.view.preset, preset);
    assert!(element(&runtime, "filter-list").is_some());

    assert!(press(&mut runtime, Key::Escape));
    assert!(element(&runtime, "filter-list").is_none());
    assert_eq!(
        element(&runtime, "filter-trigger").unwrap().expanded,
        Some(false)
    );
    assert!(press(&mut runtime, Key::Text("k".into())));
    assert_eq!(runtime.state.selected, Some(ids[1]));
}

#[test]
fn speaker_filter_dropdown_limits_height_and_scrolls_many_speakers() {
    let mut runtime = scroll_fixture();
    let last_end = runtime
        .state
        .transcript()
        .rows()
        .last()
        .map(|row| row.span.end())
        .unwrap();
    let base = last_end.index();
    let mut facts = Vec::new();
    let mut turns = Vec::new();
    for index in 0..12u64 {
        let start = base + (index + 1) * 32_000;
        let span = Span::new(SamplePos::new(start), SamplePos::new(start + 16_000)).unwrap();
        facts.push(Fact::RegionHeard(
            umayado_ui_model::projection::HeardRegion {
                span,
                heard: umayado_core::speakers::Recognition::from(format!(
                    "追加の発話{}",
                    index + 1
                )),
            },
        ));
        turns.push(umayado_core::speakers::Turn {
            span,
            speaker: u32::try_from(index).unwrap() + 4,
        });
    }
    let watermark = turns.last().unwrap().span.end();
    facts.push(Fact::TurnsSettled(
        umayado_ui_model::projection::SettledTurns { turns, watermark },
    ));
    runtime.update(|state, _| {
        state.read.ingest(facts);
        state.refresh_shown();
        state.rows_version = state.rows_version.wrapping_add(1);
    });
    settle_frames(&mut runtime, 4);
    assert!(speakers_present(runtime.state.transcript().rows()).len() > 8);
    runtime.update(|_, tx| tx.focus("filter-trigger", true));
    settle_frames(&mut runtime, 4);
    runtime_press(&mut runtime, Key::Enter);
    let list = element(&runtime, "filter-list").expect("listbox");
    assert!(
        list.rect[3] <= FILTER_LIST_MAX_HEIGHT + 16.0,
        "list height {} exceeds max",
        list.rect[3]
    );
    let index = runtime
        .tree
        .nodes
        .iter()
        .position(|node| node.named("filter-options"))
        .unwrap();
    let id = runtime.tree.nodes[index].id;
    let scroll = runtime.scroll.scrolls.get(&id).expect("filter scroll");
    assert!(
        scroll.max > 0.0,
        "many speakers did not scroll: max={}",
        scroll.max
    );
    runtime_press(&mut runtime, Key::End);
    assert_eq!(
        focused_key(&runtime).as_deref(),
        Some("filter-edit-speakers")
    );
}

#[test]
fn choosing_another_recording_clears_the_speaker_filter() {
    let mut runtime = scroll_fixture();
    runtime.state.host = Box::new(SilentHost);
    runtime.update(|state, _| state.toggle_speaker(2));
    settle_frames(&mut runtime, 4);
    assert_eq!(filter_label_text(&runtime), "話者2");

    runtime.update(|state, _| {
        state.pick_file(PathBuf::from("demo/別の録音.m4a"));
    });
    settle_frames(&mut runtime, 4);
    assert!(
        runtime.state.speaker_filter.is_all(),
        "filter survived choosing another recording"
    );
    assert!(element(&runtime, "filter-trigger").is_none());

    runtime.update(|state, _| {
        state.start_job();
        let job = state.view_job().map(|job| job.id).unwrap_or(JobId(1));
        let span = Span::new(SamplePos::ZERO, SamplePos::new(16_000)).unwrap();
        state.worker_event(
            job,
            WorkerEvent::RegionHeard(umayado_ui_model::projection::HeardRegion {
                span,
                heard: umayado_core::speakers::Recognition::from("未判定".to_owned()),
            }),
        );
    });
    settle_frames(&mut runtime, 4);
    assert_eq!(runtime.state.shown, vec![0]);
    assert!(element(&runtime, "filter-trigger").is_none());
}

#[test]
fn dropping_an_audio_file_while_the_list_is_open_takes_it_and_closes_the_list() {
    let mut runtime = scroll_fixture();
    runtime.state.host = Box::new(SilentHost);
    runtime.update(|state, _| state.toggle_speaker(2));
    runtime.update(|_, tx| tx.focus("filter-trigger", true));
    settle_frames(&mut runtime, 4);
    runtime_press(&mut runtime, Key::Enter);
    assert!(element(&runtime, "filter-list").is_some());

    runtime.drop_files(
        vec![PathBuf::from("demo/別の録音.m4a")],
        Some((500.0, 400.0)),
    );
    settle_frames(&mut runtime, 4);
    assert!(
        runtime
            .state
            .setup_input()
            .is_some_and(|input| input.as_path().ends_with("別の録音.m4a")),
        "drop was swallowed while the filter list was open"
    );
    assert!(
        runtime.state.speaker_filter.is_all(),
        "filter survived choosing the dropped recording"
    );
    assert!(
        element(&runtime, "filter-list").is_none(),
        "list stayed open after the drop"
    );

    let mut rejected = scroll_fixture();
    rejected.update(|_, tx| tx.focus("filter-trigger", true));
    settle_frames(&mut rejected, 4);
    runtime_press(&mut rejected, Key::Enter);
    assert!(element(&rejected, "filter-list").is_some());
    rejected.drop_files(
        vec![PathBuf::from("one.wav"), PathBuf::from("two.wav")],
        Some((500.0, 400.0)),
    );
    settle_frames(&mut rejected, 4);
    assert!(!rejected.state.shows_workbench());
    assert!(matches!(
        rejected.state.notice(),
        Some((_, ref message)) if message == Problem::ManyFiles.japanese()
    ));
    assert!(
        element(&rejected, "filter-list").is_none(),
        "list stayed open after a rejected drop"
    );
}

#[test]
fn resuming_the_same_recording_keeps_the_speaker_filter() {
    let mut runtime = scroll_fixture();
    runtime.state.host = Box::new(SilentHost);
    runtime.update(|state, _| {
        pause_fixture_recording(state);
        state.toggle_speaker(2);
    });
    settle_frames(&mut runtime, 4);
    assert_eq!(filter_label_text(&runtime), "話者2");

    runtime.update(|state, _| state.resume_view());
    settle_frames(&mut runtime, 4);
    assert!(runtime.state.view_job().is_some());
    assert!(
        !runtime.state.speaker_filter.is_all(),
        "resuming the same recording dropped the filter"
    );
    assert_eq!(filter_label_text(&runtime), "話者2");
    assert!(element(&runtime, "filter-trigger").is_some());
    let shown_before = runtime.state.shown.clone();
    let rows_before = runtime.state.transcript().rows().len();

    let job = running_job_id(&runtime.state).expect("resumed job");
    runtime.update(move |state, _| {
        for event in demo_data::fixture_events() {
            state.worker_event(job, event);
        }
        let span = Span::new(SamplePos::ZERO, SamplePos::new(16_000)).unwrap();
        state.worker_event(
            job,
            WorkerEvent::RegionHeard(HeardRegion {
                span,
                heard: umayado_core::speakers::Recognition::from("再開".to_owned()),
            }),
        );
    });
    settle_frames(&mut runtime, 4);
    assert_eq!(runtime.state.transcript().rows().len(), rows_before + 1);
    assert_eq!(runtime.state.shown, shown_before);
}

#[test]
fn discarding_the_transcript_clears_the_speaker_filter() {
    let mut runtime = scroll_fixture();
    runtime.state.host = Box::new(SilentHost);
    runtime.update(|state, _| {
        pause_fixture_recording(state);
        state.toggle_speaker(2);
    });
    settle_frames(&mut runtime, 4);
    runtime.update(|state, _| {
        if let Some(id) = state.open_session_id().cloned() {
            state.delete_session(&id);
        }
    });
    settle_frames(&mut runtime, 4);
    assert!(runtime.state.jobs.running().is_empty());
    assert!(runtime.state.open_session_id().is_none());
    assert!(
        runtime.state.speaker_filter.is_all(),
        "filter survived discarding the transcript"
    );
    assert!(runtime.state.transcript().rows().is_empty());
    assert!(element(&runtime, "filter-trigger").is_none());
}

#[test]
fn discarding_before_the_first_line_drops_the_filter_for_the_same_recording() {
    let mut runtime = scroll_fixture();
    runtime.state.host = Box::new(SilentHost);
    runtime.update(|state, _| {
        pause_fixture_recording(state);
        state.toggle_speaker(2);
    });
    let rows_before = runtime.state.transcript().rows().len();
    runtime.update(|state, _| state.resume_view());
    assert!(runtime.state.view_job().is_some());
    assert_eq!(runtime.state.transcript().rows().len(), rows_before);
    assert!(!runtime.state.speaker_filter.is_all());

    runtime.update(|state, _| state.cancel_view());
    runtime.update(|state, _| {
        let job = state.view_job().map(|job| job.id);
        if let Some(job) = job {
            state.worker_exited(job, Some(0));
        }
    });
    assert!(runtime.state.jobs.running().is_empty());
    assert!(runtime.state.open_session_id().is_none());
    settle_frames(&mut runtime, 4);
    assert!(
        runtime.state.speaker_filter.is_all(),
        "filter survived discarding an empty resumed transcript"
    );

    runtime.update(|state, _| {
        state.pick_file(demo_data::demo_input_path());
        state.start_job();
    });
    settle_frames(&mut runtime, 4);
    assert!(runtime.state.view_job().is_some());
    assert!(
        runtime.state.speaker_filter.is_all(),
        "new run of the same recording kept the old filter"
    );
}

#[test]
fn choosing_everyone_with_no_decided_speakers_closes_the_list_and_restores_shortcuts() {
    let mut runtime = scroll_fixture();
    runtime.state.host = Box::new(SilentHost);
    runtime.update(|state, _| {
        pause_fixture_recording(state);
        state.toggle_speaker(2);
        state.read = TranscriptProjection::new(Mode::Diarized);
        state.rows_version = state.rows_version.wrapping_add(1);
        state.refresh_shown();
    });
    runtime.update(|state, _| state.resume_view());
    assert!(runtime.state.view_job().is_some());
    runtime.update(|state, _| {
        let job = running_job_id(state).unwrap_or(JobId(1));
        let span = Span::new(SamplePos::ZERO, SamplePos::new(16_000)).unwrap();
        state.worker_event(
            job,
            WorkerEvent::RegionHeard(HeardRegion {
                span,
                heard: umayado_core::speakers::Recognition::from("未判定".to_owned()),
            }),
        );
    });
    settle_frames(&mut runtime, 4);
    assert!(runtime.state.shown.is_empty());
    assert!(!runtime.state.speaker_filter.is_all());

    runtime.update(|_, tx| tx.focus("filter-trigger", true));
    settle_frames(&mut runtime, 4);
    runtime_press(&mut runtime, Key::Enter);
    assert!(element(&runtime, "filter-list").is_some());
    runtime.click("filter-option-all");
    settle_frames(&mut runtime, 4);
    assert!(runtime.state.speaker_filter.is_all());
    assert!(
        element(&runtime, "filter-trigger").is_none(),
        "control stayed with no speakers and no filter"
    );
    assert!(
        element(&runtime, "filter-list").is_none(),
        "list stayed on screen with no control"
    );
    assert_eq!(runtime.state.shown.len(), 1);
    assert!(
        press(&mut runtime, Key::Text("j".into())),
        "j was not handled after the list vanished"
    );
    assert!(
        runtime.state.selected.is_some(),
        "j stayed dead after the list vanished"
    );
    assert!(press(&mut runtime, Key::Text("k".into())));
    assert!(press(&mut runtime, Key::Text(" ".into())));
    assert!(
        matches!(
            runtime.state.view_job().map(|job| job.phase),
            Some(Phase::Pausing)
        ),
        "Space stayed dead after the list vanished"
    );
}

#[test]
fn worker_failure_without_a_journal_keeps_the_view_and_offers_resume_and_setup() {
    let mut runtime = scroll_fixture();
    runtime.state.host = Box::new(SilentHost);
    runtime.update(|state, _| {
        pause_fixture_recording(state);
        state.toggle_speaker(2);
    });
    settle_frames(&mut runtime, 4);
    runtime.update(|state, _| state.resume_view());
    settle_frames(&mut runtime, 4);
    assert!(runtime.state.view_job().is_some());
    runtime.update(|_, tx| tx.focus("filter-trigger", true));
    settle_frames(&mut runtime, 4);
    runtime_press(&mut runtime, Key::Enter);
    assert!(element(&runtime, "filter-list").is_some());

    runtime.update(|state, _| {
        if let Some(job) = running_job_id(state) {
            state.worker_exited(job, Some(1));
        }
    });
    settle_frames(&mut runtime, 4);
    assert!(!runtime.state.shows_workbench());
    assert!(element(&runtime, "workbench-screen").is_none());
    assert!(matches!(
        runtime.state.notice(),
        Some((Notice::Failure, ref message)) if message.contains("終了コード 1")
    ));
    assert!(element(&runtime, "failure-resume").is_some());
    assert!(element(&runtime, "failure-setup-again").is_some());
    assert!(
        element(&runtime, "filter-list").is_none(),
        "filter list stayed over the failed view"
    );
}

#[test]
fn speaker_filter_control_appears_with_speakers_or_a_filter() {
    let runtime = scroll_fixture();
    assert!(element(&runtime, "filter-trigger").is_some());
    let spec = rune::AppSpec::without_init("test", (1000.0, 700.0), view);
    let handle = rune::App::new(spec).handle();
    let mut state = UiState::new(handle, host_for(true), None, false, None);
    state.load_completed_fixture();
    state.reset_transcript(Mode::Diarized);
    let mut empty = rune::Runtime::new(state, view, (1000.0, 700.0), rune::Env::new(true, 1.0));
    settle_frames(&mut empty, 4);
    assert!(element(&empty, "filter-trigger").is_none());

    empty.update(|state, _| state.toggle_speaker(2));
    settle_frames(&mut empty, 4);
    assert!(element(&empty, "filter-trigger").is_some());
    assert_eq!(filter_label_text(&empty), "話者2");
}

#[test]
fn toolbar_shows_one_separator_without_primary_or_cancel() {
    let runtime = scroll_fixture();
    assert!(runtime.state.view_job().is_none());
    let separators = runtime
        .elements()
        .into_iter()
        .filter(|element| {
            (element.rect[2] - 1.0).abs() < 0.05
                && (element.rect[3] - 18.0).abs() < 0.05
                && element.rect[1] < sidebar::RECORD_HEADER_HEIGHT
        })
        .count();
    assert_eq!(separators, 0, "the session header has no separator");
}

#[test]
fn filtered_transcript_strip_shows_shown_of_total_lines() {
    let mut runtime = scroll_fixture();
    let total = runtime.state.transcript().rows().len();
    let expected_all = format!("{total} 行");
    assert_eq!(
        element(&runtime, "row-count").unwrap().text.as_deref(),
        Some(expected_all.as_str())
    );
    runtime.update(|state, _| state.toggle_speaker(2));
    settle_frames(&mut runtime, 4);
    let shown = runtime.state.shown.len();
    assert!(shown < total);
    let expected_filtered = format!("{shown} / {total} 行");
    assert_eq!(
        element(&runtime, "row-count").unwrap().text.as_deref(),
        Some(expected_filtered.as_str())
    );
}

#[test]
fn filtered_empty_transcript_shows_one_plain_line() {
    let spec = rune::AppSpec::without_init("test", (1000.0, 700.0), view);
    let handle = rune::App::new(spec).handle();
    let mut state = UiState::new(handle, host_for(true), None, false, None);
    state.load_completed_fixture();
    state.reset_transcript(Mode::Diarized);
    state.toggle_speaker(2);
    let mut runtime = rune::Runtime::new(state, view, (1000.0, 700.0), rune::Env::new(true, 1.0));
    settle_frames(&mut runtime, 4);
    assert!(runtime.state.shown.is_empty());
    assert_eq!(
        element(&runtime, "filter-empty").unwrap().text.as_deref(),
        Some("選んだ話者の行はまだありません")
    );
    assert!(element(&runtime, "filter-trigger").is_some());
    runtime.update(|state, _| state.clear_speaker_filter());
    settle_frames(&mut runtime, 4);
    assert!(element(&runtime, "filter-empty").is_none());
}

#[test]
fn same_height_settings_round_trip_keeps_transcript_detached_without_shift() {
    let mut runtime = scroll_fixture();
    let (_, max) = transcript_scroll(&runtime);
    assert!(max > 160.0, "fixture must overflow: max={max}");

    runtime.wheel(500.0, 400.0, 0.25);
    settle_frames(&mut runtime, 4);
    let (saved, max_before) = transcript_scroll(&runtime);
    assert!(
        saved < max_before - 0.1,
        "expected near-bottom detached offset below {max_before}, got {saved}"
    );
    assert_eq!(runtime.scroll_pinned("transcript"), Some(false));

    open_settings(&mut runtime, SettingsSection::Appearance);
    let (during, _) = transcript_scroll(&runtime);
    assert!(
        (during - saved).abs() <= 0.05,
        "settings shifted detached offset: saved={saved} during={during}"
    );
    assert_eq!(runtime.scroll_pinned("transcript"), Some(false));

    close_settings(&mut runtime);
    let (restored, restored_max) = transcript_scroll(&runtime);
    assert_eq!(runtime.scroll_pinned("transcript"), Some(false));
    assert!(
        (restored - saved).abs() <= 0.05,
        "same-height round-trip shifted offset: saved={saved} restored={restored}"
    );
    assert!((restored_max - max_before).abs() <= 0.05);
}

#[test]
fn resized_settings_round_trips_keep_detached_offset_and_never_repin() {
    let mut runtime = scroll_fixture();
    let (_, max_700) = transcript_scroll(&runtime);
    runtime.wheel(500.0, 400.0, 0.25);
    settle_frames(&mut runtime, 4);
    assert_eq!(runtime.scroll_pinned("transcript"), Some(false));

    open_settings(&mut runtime, SettingsSection::Appearance);
    runtime.set_viewport((1000.0, 800.0), 1.0);
    settle_frames(&mut runtime, 4);
    close_settings(&mut runtime);
    let (after_first, max_800) = transcript_scroll(&runtime);
    assert_eq!(runtime.scroll_pinned("transcript"), Some(false));
    assert!(
        max_800 < max_700 - 50.0,
        "taller viewport should shrink max scroll: {max_700} -> {max_800}"
    );
    assert!(
        (after_first - max_800).abs() <= 0.05,
        "resize should clamp detached offset to {max_800}, got {after_first}"
    );

    open_settings(&mut runtime, SettingsSection::Appearance);
    runtime.set_viewport((1000.0, 700.0), 1.0);
    settle_frames(&mut runtime, 4);
    close_settings(&mut runtime);
    let (after_second, max_back) = transcript_scroll(&runtime);
    assert_eq!(runtime.scroll_pinned("transcript"), Some(false));
    assert!(
        (max_back - max_700).abs() <= 0.05,
        "returning to 700 should restore max {max_700}, got {max_back}"
    );
    assert!(
        (after_second - after_first).abs() <= 0.05,
        "second round-trip jumped offset: {after_first} -> {after_second}"
    );
    assert!(
        after_second < max_back - 50.0,
        "detached offset jumped back to bottom: {after_second}/{max_back}"
    );

    bump_rows(&mut runtime, 5);
    let (after_append, max_append) = transcript_scroll(&runtime);
    assert_eq!(runtime.scroll_pinned("transcript"), Some(false));
    assert!(
        (after_append - after_first).abs() <= 0.05,
        "append moved detached offset: {after_first} -> {after_append}"
    );
    assert!(
        max_append > max_back + 5.0,
        "appended rows did not grow max: {max_back} -> {max_append}"
    );
}

#[test]
fn sub_epsilon_detach_survives_settings_and_append() {
    let mut runtime = scroll_fixture();
    let (_, max_before) = transcript_scroll(&runtime);
    runtime.wheel(500.0, 400.0, 0.005);
    settle_frames(&mut runtime, 4);
    let (saved, _) = transcript_scroll(&runtime);
    assert!(
        (saved - max_before).abs() < 0.05,
        "sub-epsilon wheel should stay near {max_before}, got {saved}"
    );
    assert_eq!(runtime.scroll_pinned("transcript"), Some(false));

    open_settings(&mut runtime, SettingsSection::Appearance);
    close_settings(&mut runtime);
    let (restored, max_restored) = transcript_scroll(&runtime);
    assert_eq!(runtime.scroll_pinned("transcript"), Some(false));
    assert!(
        (restored - saved).abs() <= 0.05,
        "sub-epsilon offset jumped: saved={saved} restored={restored}"
    );

    bump_rows(&mut runtime, 5);
    let (after_append, max_append) = transcript_scroll(&runtime);
    assert_eq!(runtime.scroll_pinned("transcript"), Some(false));
    assert!(
        (after_append - saved).abs() <= 0.05,
        "sub-epsilon offset moved on append: saved={saved} after={after_append}"
    );
    assert!(
        max_append > max_restored + 5.0,
        "appended rows did not grow max: {max_restored} -> {max_append}"
    );
    assert!(
        after_append < max_append - 20.0,
        "sub-epsilon viewport jumped to tail: {after_append}/{max_append}"
    );
}

#[test]
fn tail_follow_survives_settings_resize_and_appended_rows() {
    let mut runtime = scroll_fixture();
    runtime.update(|_, tx| tx.scroll_to_bottom_instant("transcript"));
    settle_frames(&mut runtime, 4);
    let (tail, tail_max) = transcript_scroll(&runtime);
    assert_eq!(runtime.scroll_pinned("transcript"), Some(true));
    assert!((tail - tail_max).abs() <= 0.05);

    open_settings(&mut runtime, SettingsSection::Appearance);
    runtime.set_viewport((1000.0, 800.0), 1.0);
    settle_frames(&mut runtime, 4);
    assert_eq!(runtime.scroll_pinned("transcript"), Some(true));
    runtime.set_viewport((1000.0, 700.0), 1.0);
    settle_frames(&mut runtime, 4);
    close_settings(&mut runtime);
    assert_eq!(runtime.scroll_pinned("transcript"), Some(true));

    let (_, max_back) = transcript_scroll(&runtime);
    bump_rows(&mut runtime, 5);
    let (follow, follow_max) = transcript_scroll(&runtime);
    assert_eq!(runtime.scroll_pinned("transcript"), Some(true));
    assert!((follow - follow_max).abs() <= 0.05);
    assert!(
        follow_max > max_back + 5.0,
        "appended rows did not grow max: {max_back} -> {follow_max}"
    );
}

fn assert_tail_repin_survives_resize(
    mut runtime: rune::Runtime<UiState>,
    operation: impl FnOnce(&mut rune::Runtime<UiState>),
) {
    let (_, max_700) = transcript_scroll(&runtime);
    assert!(max_700 > 160.0, "fixture must overflow: max={max_700}");
    assert_eq!(runtime.scroll_pinned("transcript"), Some(true));
    runtime.wheel(500.0, 400.0, 0.25);
    settle_frames(&mut runtime, 4);
    assert_eq!(runtime.scroll_pinned("transcript"), Some(false));

    runtime.set_viewport((1000.0, 800.0), 1.0);
    settle_frames(&mut runtime, 4);
    let (clamped, max_800) = transcript_scroll(&runtime);
    assert_eq!(runtime.scroll_pinned("transcript"), Some(false));
    assert!(
        (clamped - max_800).abs() <= 0.05,
        "resize should clamp detached offset to {max_800}, got {clamped}"
    );

    operation(&mut runtime);
    settle_frames(&mut runtime, 4);
    let (repinned, repinned_max) = transcript_scroll(&runtime);
    assert_eq!(runtime.scroll_pinned("transcript"), Some(true));
    assert!(
        (repinned - repinned_max).abs() <= 0.05,
        "re-pinned offset did not reach tail: {repinned}/{repinned_max}"
    );

    runtime.set_viewport((1000.0, 810.0), 1.0);
    settle_frames(&mut runtime, 4);
    let (_, max_810) = transcript_scroll(&runtime);
    assert_eq!(runtime.scroll_pinned("transcript"), Some(true));
    bump_rows(&mut runtime, 5);
    let (follow, follow_max) = transcript_scroll(&runtime);
    assert_eq!(runtime.scroll_pinned("transcript"), Some(true));
    assert!(
        (follow - follow_max).abs() <= 0.05,
        "tail follow stopped after resize: {follow}/{follow_max}"
    );
    assert!(
        follow_max > max_810 + 5.0,
        "appended rows did not grow max: {max_810} -> {follow_max}"
    );
}

#[test]
fn reengaging_tail_follow_at_bottom_survives_resize_for_every_input() {
    assert_tail_repin_survives_resize(scroll_fixture(), |runtime| {
        runtime.wheel(500.0, 400.0, -1.0);
    });
    assert_tail_repin_survives_resize(scroll_fixture(), |runtime| {
        runtime.key(KeyEvent {
            key: Key::End,
            mods: rune::Mods::default(),
        });
    });
    assert_tail_repin_survives_resize(scroll_fixture(), |runtime| {
        runtime.key(KeyEvent {
            key: Key::PageDown,
            mods: rune::Mods::default(),
        });
    });
    assert_tail_repin_survives_resize(scroll_fixture(), |runtime| {
        runtime.update(|_, tx| tx.scroll_to_bottom_instant("transcript"));
    });
}

#[test]
fn detached_reading_offset_stays_put_while_rows_append() {
    let mut runtime = scroll_fixture();
    runtime.update(|_, tx| tx.scroll_to_y("transcript", 24.0));
    settle_frames(&mut runtime, 4);
    let (offset_before, max_before) = transcript_scroll(&runtime);
    assert!(max_before > offset_before + 80.0);
    assert_eq!(runtime.scroll_pinned("transcript"), Some(false));

    bump_rows(&mut runtime, 2);
    let (offset_after, max_after) = transcript_scroll(&runtime);
    assert_eq!(runtime.scroll_pinned("transcript"), Some(false));
    assert!(
        (offset_after - offset_before).abs() <= 2.0,
        "reading position jumped while rows appended: {offset_before} -> {offset_after}"
    );
    assert!(max_after > max_before);
    assert!(offset_after < max_after - 0.5);
}

#[test]
fn workspace_shortcuts_do_not_touch_the_hidden_transcript_while_settings_is_open() {
    let mut runtime = scroll_fixture();
    runtime.update(|_, tx| tx.scroll_to_y("transcript", 240.0));
    settle_frames(&mut runtime, 4);
    let (saved, saved_max) = transcript_scroll(&runtime);
    assert!(saved < saved_max - 40.0);
    assert_eq!(runtime.scroll_pinned("transcript"), Some(false));
    let preset_before = runtime.state.settings.view.preset;

    open_settings(&mut runtime, SettingsSection::Appearance);
    let keys = [
        KeyEvent {
            key: Key::Text("j".to_owned()),
            mods: rune::Mods::default(),
        },
        KeyEvent {
            key: Key::Down,
            mods: rune::Mods::default(),
        },
        KeyEvent {
            key: Key::Text(" ".to_owned()),
            mods: rune::Mods::default(),
        },
        KeyEvent {
            key: Key::Text("1".to_owned()),
            mods: rune::Mods::default(),
        },
    ];
    for event in keys {
        for _ in 0..22 {
            let mut handled = true;
            runtime.update(|state, tx| handled = on_key(state, &event, tx));
            assert!(!handled, "settings leaked shortcut {:?}", event.key);
            settle_frames(&mut runtime, 1);
        }
    }
    close_settings(&mut runtime);

    let (after, _) = transcript_scroll(&runtime);
    assert!(
        (after - saved).abs() <= 0.05,
        "settings shortcuts scrolled hidden transcript: saved={saved} after={after}"
    );
    assert_eq!(runtime.state.selected, None);
    assert_eq!(runtime.state.settings.view.preset, preset_before);
}

#[test]
fn wheel_over_settings_does_not_scroll_transcript() {
    let mut runtime = scroll_fixture();
    runtime.update(|_, tx| tx.scroll_to_y("transcript", 240.0));
    settle_frames(&mut runtime, 4);
    let (saved, max_before) = transcript_scroll(&runtime);
    assert!(
        saved < max_before - 40.0,
        "expected detached transcript: {saved}/{max_before}"
    );
    assert_eq!(runtime.scroll_pinned("transcript"), Some(false));

    open_settings(&mut runtime, SettingsSection::Appearance);
    runtime.wheel(500.0, 400.0, -200.0);
    settle_frames(&mut runtime, 4);
    let (during, _) = transcript_scroll(&runtime);
    assert!(
        (during - saved).abs() <= 0.05,
        "wheel over settings scrolled transcript: saved={saved} during={during}"
    );
    assert_eq!(runtime.scroll_pinned("transcript"), Some(false));

    close_settings(&mut runtime);
    let (after, _) = transcript_scroll(&runtime);
    assert!((after - saved).abs() <= 0.05);
}

#[test]
fn default_models_folder_prefers_local_app_data_under_umayado_models() {
    let base = std::ffi::OsStr::new(r"C:\Users\検証太郎\AppData\Local");
    assert_eq!(
        default_models_folder_from(Some(base)),
        std::path::PathBuf::from(base)
            .join("umayado")
            .join("models")
    );
    assert_eq!(
        default_models_folder_from(None),
        std::path::PathBuf::from("models")
    );
    assert_eq!(
        default_models_folder_from(Some(std::ffi::OsStr::new(""))),
        std::path::PathBuf::from("models")
    );
}

#[test]
fn models_folder_precedence_is_shared_by_startup_change_restart_and_reset() {
    let dir = std::env::temp_dir().join(format!(
        "umayado-gui-models-precedence-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    let settings_dir = dir.join("settings");
    let env_models = dir.join("env-models");
    let settings_models = dir.join("settings-models");
    let changed = dir.join("changed-models");
    for path in [&settings_dir, &env_models, &settings_models, &changed] {
        std::fs::create_dir_all(path).unwrap();
    }
    let default_dir = default_models_folder();
    let saved = settings_models.to_string_lossy().into_owned();
    let env_os = env_models.as_os_str();
    assert_eq!(
        resolve_models_folder(Some(&saved), Some(env_os), &default_dir),
        (settings_models.clone(), true)
    );
    assert_eq!(
        resolve_models_folder(Some(""), Some(env_os), &default_dir),
        (env_models.clone(), false)
    );
    assert_eq!(
        resolve_models_folder(Some(&saved), None, &default_dir),
        (settings_models.clone(), true)
    );
    assert_eq!(
        resolve_models_folder(None, Some(env_os), &default_dir),
        (env_models.clone(), false)
    );
    assert_eq!(
        resolve_models_folder(None, None, &default_dir),
        (default_dir.clone(), false)
    );
    assert_eq!(
        resolve_models_folder(Some(""), Some(std::ffi::OsStr::new("")), &default_dir),
        (default_dir.clone(), false)
    );

    let settings_path = settings_dir.join("settings.txt");
    let settings = Settings {
        models_folder: Some(saved),
        ..Settings::default()
    };
    settings_file::save(&settings_path, &settings).unwrap();

    let spec = rune::AppSpec::without_init("test", (100.0, 100.0), view);
    let handle = rune::App::new(spec).handle();
    let mut state = UiState::new(
        handle,
        host_for(true),
        Some(env_models.clone()),
        false,
        Some(settings_path.clone()),
    );
    assert_eq!(state.models_folder, settings_models);
    assert!(state.models_folder_is_custom);

    state.set_models_folder(changed.clone());
    assert_eq!(state.models_folder, changed);
    assert!(state.models_folder_is_custom);
    let persisted = settings_file::load(&settings_path).unwrap();
    assert_eq!(
        persisted.models_folder,
        Some(changed.to_string_lossy().into_owned())
    );
    let restarted_settings = Settings::decode(&persisted.encode());
    assert_eq!(
        restarted_settings.models_folder,
        Some(changed.to_string_lossy().into_owned())
    );

    let spec = rune::AppSpec::without_init("test", (100.0, 100.0), view);
    let handle = rune::App::new(spec).handle();
    let mut restarted = UiState::new(
        handle,
        host_for(true),
        Some(env_models.clone()),
        false,
        Some(settings_path.clone()),
    );
    assert_eq!(restarted.models_folder, changed);
    assert!(restarted.models_folder_is_custom);

    restarted.reset_models_folder();
    assert_eq!(restarted.models_folder, env_models);
    assert!(!restarted.models_folder_is_custom);
    assert_eq!(restarted.settings.models_folder, None);
    assert_eq!(
        settings_file::load(&settings_path).unwrap().models_folder,
        None
    );

    let spec = rune::AppSpec::without_init("test", (100.0, 100.0), view);
    let handle = rune::App::new(spec).handle();
    let after_reset = UiState::new(
        handle,
        host_for(true),
        Some(env_models.clone()),
        false,
        Some(settings_path.clone()),
    );
    assert_eq!(after_reset.models_folder, env_models);
    assert!(!after_reset.models_folder_is_custom);

    let spec = rune::AppSpec::without_init("test", (100.0, 100.0), view);
    let handle = rune::App::new(spec).handle();
    let mut no_env = UiState::new(
        handle,
        host_for(true),
        None,
        false,
        Some(settings_path.clone()),
    );
    assert_eq!(no_env.models_folder, default_dir);
    no_env.set_models_folder(changed);
    no_env.reset_models_folder();
    assert_eq!(no_env.models_folder, default_dir);
    assert!(!no_env.models_folder_is_custom);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn used_token_pairs_keep_text_readable() {
    for theme in themes() {
        let t = theme.tokens;
        let hover_base = theme.flat(t.bg_base, Interaction::Hover).fill;
        let active_base = theme.flat(t.bg_base, Interaction::Active).fill;
        let hover_surface = theme.flat(t.bg_surface, Interaction::Hover).fill;
        let hover_chrome = theme.flat(t.bg_chrome, Interaction::Hover).fill;
        let active_chrome = theme.flat(t.bg_chrome, Interaction::Active).fill;
        let hover_elevated = theme.flat(t.bg_elevated, Interaction::Hover).fill;
        let active_elevated = theme.flat(t.bg_elevated, Interaction::Active).fill;
        let mut pairs = vec![
            ("timestamp rest", t.ink_muted, t.bg_base),
            ("timestamp base hover", t.ink_muted, hover_base),
            ("timestamp base active", t.ink_muted, active_base),
            ("timestamp surface", t.ink_muted, t.bg_surface),
            ("timestamp surface hover", t.ink_muted, hover_surface),
            ("timestamp selected", t.ink_muted, t.accent_surface),
            ("muted rest", t.ink_secondary, t.bg_base),
            ("muted base hover", t.ink_secondary, hover_base),
            ("muted base active", t.ink_secondary, active_base),
            ("muted surface", t.ink_secondary, t.bg_surface),
            ("muted chrome", t.ink_secondary, t.bg_chrome),
            ("muted elevated", t.ink_secondary, t.bg_elevated),
            ("primary selected", t.ink_primary, t.accent_surface),
            ("filter check", t.ink_primary, t.accent_surface),
            ("pending on selected", t.ink_secondary, t.accent_surface),
            ("radio dot", t.accent_primary, t.bg_base),
            ("danger base", t.danger, t.bg_base),
            ("warning base", t.warning, t.bg_base),
            ("danger on surface", t.danger, t.danger_surface),
            (
                "danger hover",
                t.danger,
                t.danger_surface.mix(t.bg_base, 45),
            ),
            (
                "danger press",
                t.danger,
                t.danger_surface.mix(t.bg_base, 75),
            ),
            ("warning on surface", t.warning, t.bg_surface),
            ("success on surface", t.success, t.bg_surface),
            ("primary chrome", t.ink_primary, t.bg_chrome),
            ("primary chrome hover", t.ink_primary, hover_chrome),
            ("primary chrome active", t.ink_primary, active_chrome),
            ("danger chrome", t.danger, t.bg_chrome),
            ("primary elevated hover", t.ink_primary, hover_elevated),
            ("primary elevated active", t.ink_primary, active_elevated),
        ];
        for state in [Interaction::Rest, Interaction::Hover, Interaction::Active] {
            let control = theme.filled(t.accent_primary, t.accent_on_primary, state);
            pairs.push(("accent button", control.ink, control.fill));
        }
        for (name, ink, background) in pairs {
            let ratio = contrast_ratio(ink, background);
            assert!(
                ratio >= TEXT_CONTRAST,
                "{:?} {:?} {name}: {ratio:.2}",
                theme.palette,
                theme.polarity
            );
        }
        for background in [t.bg_surface, t.accent_surface] {
            let ratio = contrast_ratio(t.accent_primary, background);
            assert!(
                ratio >= NON_TEXT_CONTRAST,
                "{:?} {:?} nav indicator: {ratio:.2}",
                theme.palette,
                theme.polarity
            );
        }
    }
}

#[test]
fn height_cache_invalidates_when_font_metrics_change() {
    let small = LayoutMetrics::new(ViewPreset::Taku, &FontConfig::new(None, 15, 160));
    let large = LayoutMetrics::new(
        ViewPreset::Taku,
        &FontConfig::new(Some("Yu Mincho".to_owned()), 22, 190),
    );
    let talk = LayoutMetrics::new(ViewPreset::Taidan, &FontConfig::new(None, 15, 160));
    let Some(span) = Span::new(SamplePos::ZERO, SamplePos::new(16_000)) else {
        return;
    };
    let rows = vec![EditedRow {
        id: rid(RowKey { region: 0, line: 0 }),
        ordinal_index: 0,
        span,
        speaker: RowSpeaker::Single(1),
        text: "長い本文を何度か繰り返して折り返しの行数を作ります。".repeat(8),
        tokens: Vec::new(),
        provisional: false,
    }];

    let shown = [0usize];
    let mut cache = HeightCache::default();
    fn height_layout<'a>(
        preset: ViewPreset,
        metrics: &'a LayoutMetrics,
        body_width: u32,
        stack: bool,
    ) -> HeightLayout<'a> {
        HeightLayout {
            preset,
            metrics,
            body_width,
            stack,
            editing: None,
            review: None,
        }
    }
    cache.prepare(
        &rows,
        &shown,
        height_layout(ViewPreset::Taku, &small, 600, false),
    );
    let small_height = cache.height(0);
    assert_eq!(cache.key.as_ref(), Some(&small.key));
    cache.prepare(
        &rows,
        &shown,
        height_layout(ViewPreset::Taku, &small, 600, false),
    );
    assert_eq!(cache.height(0), small_height);

    cache.prepare(
        &rows,
        &shown,
        height_layout(ViewPreset::Taku, &large, 600, false),
    );
    assert_eq!(cache.key.as_ref(), Some(&large.key));
    let large_height = cache.height(0);
    assert!(large_height > small_height);

    cache.prepare(
        &rows,
        &shown,
        height_layout(ViewPreset::Taku, &large, 300, false),
    );
    assert!(cache.height(0) > large_height);

    cache.prepare(
        &rows,
        &shown,
        height_layout(ViewPreset::Taidan, &talk, 600, false),
    );
    assert_eq!(cache.key.as_ref(), Some(&talk.key));
    assert!(cache.height(0) > small_height);
}

fn playback_fixture() -> (rune::Runtime<UiState>, Rc<RefCell<FakeAudioState>>) {
    let spec = rune::AppSpec::without_init("test", (1000.0, 700.0), view);
    let handle = rune::App::new(spec).handle();
    let mut state = UiState::new(handle, host_for(true), None, false, None);
    let fake = state.enable_fake_audio();
    state.load_completed_fixture();
    let mut runtime = rune::Runtime::new(state, view, (1000.0, 700.0), rune::Env::new(true, 1.0));
    runtime.poll = Some(poll);
    runtime.on_key = Some(on_key);
    settle_frames(&mut runtime, 4);
    runtime.update(|_, tx| tx.scroll_to_y("transcript", 0.0));
    settle_frames(&mut runtime, 4);
    (runtime, fake)
}

fn long_gap_fixture() -> (rune::Runtime<UiState>, Rc<RefCell<FakeAudioState>>) {
    use umayado_core::speakers::Recognition;

    let (mut runtime, fake) = playback_fixture();
    runtime.update(|state, _| {
        state.reset_transcript(Mode::Plain);
        let mut facts = Vec::new();
        for index in 0..40usize {
            let start = index as u64 * 96_000;
            let span = Span::new(SamplePos::new(start), SamplePos::new(start + 16_000)).unwrap();
            facts.push(Fact::RegionHeard(HeardRegion {
                span,
                heard: Recognition::from(format!("発話{index}")),
            }));
        }
        facts.push(Fact::Finished);
        state.read.ingest(facts);
        state.refresh_shown();
        state.rows_version = state.rows_version.wrapping_add(1);
    });
    settle_frames(&mut runtime, 4);
    (runtime, fake)
}

fn running_playback_fixture() -> (rune::Runtime<UiState>, Rc<RefCell<FakeAudioState>>) {
    let (mut runtime, fake) = playback_fixture();
    runtime.update(|state, _| {
        start_fixture_running(state);
    });
    settle_frames(&mut runtime, 4);
    (runtime, fake)
}

fn take_commands(fake: &Rc<RefCell<FakeAudioState>>) -> Vec<AudioCommand> {
    std::mem::take(&mut fake.borrow_mut().commands)
}

fn visible_row(runtime: &rune::Runtime<UiState>, nth: usize) -> DisplayRow {
    let mut rows: Vec<(String, f32)> = runtime
        .elements()
        .into_iter()
        .filter(|element| {
            !element.exiting
                && element.role == "listitem"
                && element
                    .key
                    .as_deref()
                    .is_some_and(|key| key.starts_with("row-"))
        })
        .filter_map(|element| {
            let rect = element.rect;
            let key = element.key?;
            (rect[1] >= 73.0 && rect[1] + rect[3] <= 700.0).then_some((key, rect[1]))
        })
        .collect();
    rows.sort_by(|a, b| a.1.total_cmp(&b.1));
    assert!(
        rows.len() > nth,
        "not enough visible rows: {:?}",
        rows.iter().map(|(key, _)| key).collect::<Vec<_>>()
    );
    let key = &rows[nth].0;
    runtime
        .state
        .transcript()
        .rows()
        .iter()
        .find(|row| row_widget_key(rid(row.id)) == *key)
        .expect("visible row")
        .clone()
}

fn click_row(runtime: &mut rune::Runtime<UiState>, row: &DisplayRow) {
    let key = row_widget_key(rid(row.id));
    let rect = runtime
        .elements()
        .into_iter()
        .find(|element| element.key.as_deref() == Some(key.as_str()) && !element.exiting)
        .expect("row element")
        .rect;
    let x = rect[0] + rect[2] * 0.5;
    let y = rect[1] + rect[3] * 0.5;
    runtime.pointer_move(x, y);
    runtime.pointer_down(x, y);
    runtime.pointer_up(x, y);
    settle_frames(runtime, 4);
}

fn start_row_playback(
    runtime: &mut rune::Runtime<UiState>,
    fake: &Rc<RefCell<FakeAudioState>>,
    nth: usize,
) -> SamplePos {
    let row = visible_row(runtime, nth);
    take_commands(fake);
    click_row(runtime, &row);
    let commands = take_commands(fake);
    assert!(commands.contains(&AudioCommand::Play));
    row.span.start()
}

type BodyRuns = BTreeMap<String, Vec<(Range<usize>, rune::Color, rune::TextStyle)>>;

fn row_in_region(runtime: &rune::Runtime<UiState>, region: usize) -> DisplayRow {
    runtime
        .state
        .transcript()
        .rows()
        .iter()
        .find(|row| row.id.region == region)
        .cloned()
        .expect("row for region")
}

fn click_element(runtime: &mut rune::Runtime<UiState>, key: &str) {
    let rect = element(runtime, key).expect("element").rect;
    let x = rect[0] + rect[2] * 0.5;
    let y = rect[1] + rect[3] * 0.5;
    runtime.pointer_move(x, y);
    runtime.pointer_down(x, y);
    runtime.pointer_up(x, y);
    settle_frames(runtime, 4);
}

fn click_row_in_region(
    runtime: &mut rune::Runtime<UiState>,
    fake: &Rc<RefCell<FakeAudioState>>,
    region: usize,
) -> DisplayRow {
    let row = row_in_region(runtime, region);
    take_commands(fake);
    click_row(runtime, &row);
    let commands = take_commands(fake);
    assert!(
        commands.contains(&AudioCommand::Play),
        "no Play for {region}"
    );
    row
}

fn set_fake_clock(fake: &Rc<RefCell<FakeAudioState>>, at: SamplePos) {
    let clock = seek_time(at, 0, ClockOffset(0));
    let mut state = fake.borrow_mut();
    state.clock = clock;
    state.seeking = false;
}

fn move_clock(
    runtime: &mut rune::Runtime<UiState>,
    fake: &Rc<RefCell<FakeAudioState>>,
    at: SamplePos,
) {
    set_fake_clock(fake, at);
    settle_frames(runtime, 30);
}

fn theme_tokens(runtime: &rune::Runtime<UiState>) -> SemanticTokens {
    runtime.state.settings.view.theme.resolve(true).tokens
}

fn body_runs(runtime: &mut rune::Runtime<UiState>) -> BodyRuns {
    let frame = runtime.frame_snapshot(0.0);
    let elements = runtime.elements();
    let mut rows: BodyRuns = BTreeMap::new();
    for command in frame.snapshot.commands {
        let rune::PaintCommand::Text(run) = command else {
            continue;
        };
        let Some(index) = run.element_index else {
            continue;
        };
        let Some(body) = elements.get(index) else {
            continue;
        };
        if body.exiting || body.key.as_deref() != Some("row-body") {
            continue;
        }
        let mut element = body;
        loop {
            if let Some(key) = &element.key
                && key.starts_with("row-")
                && key != "row-body"
            {
                rows.entry(key.clone()).or_default().push((
                    run.bytes.clone(),
                    run.color,
                    run.style,
                ));
                break;
            }
            let Some(parent) = element.parent else {
                break;
            };
            element = &elements[parent];
        }
    }
    rows
}

fn color_at(runs: &BodyRuns, row: &str, byte: usize) -> rune::Color {
    runs.get(row)
        .and_then(|row_runs| {
            row_runs
                .iter()
                .find(|(bytes, _, _)| bytes.contains(&byte))
                .map(|(_, color, _)| *color)
        })
        .expect("body color")
}

fn single_style(runs: &BodyRuns, row: &str) -> rune::TextStyle {
    let row_runs = runs.get(row).expect("body runs");
    assert!(!row_runs.is_empty(), "no body runs for {row}");
    let style = row_runs[0].2;
    for (_, _, other) in row_runs {
        assert_eq!(*other, style, "style changed inside {row}");
    }
    style
}

fn assert_centered(runtime: &rune::Runtime<UiState>, id: RowKey) {
    let key = row_widget_key(rid(id));
    let scroller = element(runtime, "transcript")
        .expect("transcript scroller")
        .rect;
    let row = element(runtime, &key).expect("row mounted").rect;
    let row_center = row[1] + row[3] * 0.5;
    let view_center = scroller[1] + scroller[3] * 0.5;
    let (offset, max) = transcript_scroll(runtime);
    assert!(
        (row_center - view_center).abs() <= 2.0,
        "{key} not centered: row={row:?} scroller={scroller:?} offset={offset:.2} max={max:.2}"
    );
}

fn bottom_visible_row(runtime: &rune::Runtime<UiState>) -> DisplayRow {
    let mut keys: Vec<(String, f32)> = runtime
        .elements()
        .into_iter()
        .filter(|element| {
            !element.exiting
                && element.role == "listitem"
                && element
                    .key
                    .as_deref()
                    .is_some_and(|key| key.starts_with("row-"))
        })
        .filter_map(|element| {
            let rect = element.rect;
            let key = element.key?;
            (rect[1] >= 73.0 && rect[1] + rect[3] <= 700.0).then_some((key, rect[1]))
        })
        .collect();
    keys.sort_by(|a, b| a.1.total_cmp(&b.1));
    let key = keys
        .last()
        .map(|(key, _)| key.clone())
        .expect("visible row");
    runtime
        .state
        .transcript()
        .rows()
        .iter()
        .find(|row| row_widget_key(rid(row.id)) == key)
        .expect("visible row")
        .clone()
}

#[test]
fn clicking_a_row_selects_it_and_plays_from_its_start_with_the_lead() {
    let (mut runtime, fake) = playback_fixture();
    take_commands(&fake);
    let row = visible_row(&runtime, 1);
    click_row(&mut runtime, &row);
    assert_eq!(runtime.state.selected, Some(rid(row.id)));
    let commands = take_commands(&fake);
    assert_eq!(commands.first(), Some(&AudioCommand::Open));
    let seek_index = commands
        .iter()
        .position(|command| matches!(command, AudioCommand::Seek(_)))
        .expect("seek");
    let play_index = commands
        .iter()
        .position(|command| *command == AudioCommand::Play)
        .expect("play");
    assert!(seek_index < play_index);
    assert_eq!(
        commands[seek_index],
        AudioCommand::Seek(seek_time(
            row.span.start(),
            Lead::MEASURED.from_stopped,
            ClockOffset(0)
        ))
    );
}

#[test]
fn arrows_and_jk_move_selection_silently_and_enter_plays_the_selection() {
    let (mut runtime, fake) = playback_fixture();
    take_commands(&fake);
    runtime_press(&mut runtime, Key::Down);
    runtime_press(&mut runtime, Key::Down);
    runtime_press(&mut runtime, Key::Text("j".into()));
    runtime_press(&mut runtime, Key::Text("k".into()));
    runtime_press(&mut runtime, Key::Up);
    assert!(take_commands(&fake).is_empty());
    let selected = runtime.state.selected.expect("selection");
    let row = runtime
        .state
        .transcript()
        .rows()
        .iter()
        .find(|row| rid(row.id) == selected)
        .expect("selected row")
        .clone();
    runtime_press(&mut runtime, Key::Enter);
    let commands = take_commands(&fake);
    assert!(commands.contains(&AudioCommand::Play));
    assert!(commands.iter().any(|command| {
        *command
            == AudioCommand::Seek(seek_time(
                row.span.start(),
                Lead::MEASURED.from_stopped,
                ClockOffset(0),
            ))
    }));
}

#[test]
fn enter_on_a_focused_button_or_speaker_list_does_not_play() {
    let (mut runtime, fake) = playback_fixture();
    runtime_press(&mut runtime, Key::Down);
    take_commands(&fake);
    runtime.update(|_, tx| tx.focus("settings-trigger", true));
    settle_frames(&mut runtime, 4);
    runtime_press(&mut runtime, Key::Enter);
    settle_frames(&mut runtime, 4);
    assert_eq!(runtime.state.screen, ActiveScreen::Workspace);
    assert!(take_commands(&fake).is_empty());

    let (mut runtime, fake) = playback_fixture();
    runtime_press(&mut runtime, Key::Down);
    take_commands(&fake);
    runtime.update(|_, tx| tx.focus("filter-trigger", true));
    settle_frames(&mut runtime, 4);
    runtime_press(&mut runtime, Key::Enter);
    assert!(element(&runtime, "filter-list").is_some());
    runtime_press(&mut runtime, Key::Down);
    runtime_press(&mut runtime, Key::Enter);
    settle_frames(&mut runtime, 4);
    assert_eq_filter_changed(&runtime);
    assert!(take_commands(&fake).is_empty());
}

fn assert_eq_filter_changed(runtime: &rune::Runtime<UiState>) {
    assert!(!runtime.state.speaker_filter.is_all());
}

#[test]
fn p_and_the_toolbar_button_play_and_pause() {
    let (mut runtime, fake) = playback_fixture();
    take_commands(&fake);
    runtime_press(&mut runtime, Key::Text("p".into()));
    assert!(runtime.state.listening.is_playing());
    assert_eq!(
        element(&runtime, "play-button").unwrap().label.as_deref(),
        Some("⏸ 停止")
    );
    let commands = take_commands(&fake);
    assert_eq!(commands.first(), Some(&AudioCommand::Open));
    assert!(commands.contains(&AudioCommand::Play));

    runtime_press(&mut runtime, Key::Text("p".into()));
    assert!(!runtime.state.listening.is_playing());
    assert_eq!(
        element(&runtime, "play-button").unwrap().label.as_deref(),
        Some("▶ 再生")
    );
    assert_eq!(take_commands(&fake), vec![AudioCommand::Pause]);

    runtime.click("play-button");
    settle_frames(&mut runtime, 4);
    assert!(runtime.state.listening.is_playing());
    let commands = take_commands(&fake);
    assert_eq!(commands.len(), 2);
    assert!(matches!(commands[0], AudioCommand::Seek(_)));
    assert_eq!(commands[1], AudioCommand::Play);

    runtime.click("play-button");
    settle_frames(&mut runtime, 4);
    assert!(!runtime.state.listening.is_playing());
    assert_eq!(take_commands(&fake), vec![AudioCommand::Pause]);
}

#[test]
fn space_pauses_the_transcription_not_the_playback() {
    let (mut runtime, fake) = running_playback_fixture();
    runtime_press(&mut runtime, Key::Text("p".into()));
    settle_frames(&mut runtime, 4);
    assert!(runtime.state.listening.is_playing());
    take_commands(&fake);
    runtime_press(&mut runtime, Key::Text(" ".into()));
    assert!(matches!(
        runtime.state.view_job().map(|job| job.phase),
        Some(Phase::Pausing)
    ));
    assert!(runtime.state.listening.is_playing());
    assert!(take_commands(&fake).is_empty());
}

#[test]
fn p_in_a_text_field_settings_filter_list_or_dialog_does_not_touch_playback() {
    let (mut runtime, fake) = playback_fixture();
    runtime_press(&mut runtime, Key::Text("p".into()));
    settle_frames(&mut runtime, 4);
    assert!(runtime.state.listening.is_playing());
    take_commands(&fake);

    runtime.click("settings-trigger");
    settle_frames(&mut runtime, 4);
    runtime_press(&mut runtime, Key::Text("p".into()));
    assert!(take_commands(&fake).is_empty());
    assert!(runtime.state.listening.is_playing());
    runtime.update(|state, tx| state.leave_settings(tx));
    settle_frames(&mut runtime, 4);

    runtime.click("filter-trigger");
    settle_frames(&mut runtime, 4);
    assert!(element(&runtime, "filter-list").is_some());
    runtime_press(&mut runtime, Key::Text("p".into()));
    assert!(take_commands(&fake).is_empty());
    assert!(runtime.state.listening.is_playing());
    runtime_press(&mut runtime, Key::Escape);
    settle_frames(&mut runtime, 4);

    runtime.update(|state, _| state.file_dialog_open = true);
    runtime_press(&mut runtime, Key::Text("p".into()));
    assert!(take_commands(&fake).is_empty());
    assert!(runtime.state.listening.is_playing());
    runtime.update(|state, _| state.file_dialog_open = false);

    let spec = rune::AppSpec::without_init("test", (1000.0, 700.0), view);
    let handle = rune::App::new(spec).handle();
    let mut state = UiState::new(handle, host_for(true), None, false, None);
    let fake = state.enable_fake_audio();
    state.load_setup_ready_fixture();
    state.request_playback(Intent::Toggle);
    assert!(state.listening.is_playing());
    let mut runtime = rune::Runtime::new(state, view, (1000.0, 700.0), rune::Env::new(true, 1.0));
    runtime.poll = Some(poll);
    runtime.on_key = Some(on_key);
    settle_frames(&mut runtime, 4);
    take_commands(&fake);
    runtime.update(|_, tx| tx.focus("output-name-input", true));
    settle_frames(&mut runtime, 4);
    runtime_press(&mut runtime, Key::Text("p".into()));
    assert!(take_commands(&fake).is_empty());
    assert!(runtime.state.listening.is_playing());
    assert!(runtime.state.output_name_edit.text.contains('p'));
}

#[test]
fn pausing_and_resuming_after_the_lead_in_continues_from_the_stopped_position() {
    let (mut runtime, fake) = playback_fixture();
    let start = start_row_playback(&mut runtime, &fake, 0);
    let seek = seek_time(start, Lead::MEASURED.from_stopped, ClockOffset(0));
    let clock = PlayerTime(seek.0 + 1_500_000);
    fake.borrow_mut().clock = clock;
    fake.borrow_mut().seeking = false;
    settle_frames(&mut runtime, 4);
    runtime_press(&mut runtime, Key::Text("p".into()));
    assert_eq!(take_commands(&fake), vec![AudioCommand::Pause]);
    let expected = heard_pos(clock, ClockOffset(0));
    assert_eq!(
        runtime.state.listening.transport(),
        &Transport::Paused {
            at: expected,
            anchor: None,
        }
    );
    runtime_press(&mut runtime, Key::Text("p".into()));
    assert_eq!(
        take_commands(&fake),
        vec![
            AudioCommand::Seek(seek_time(expected, 0, ClockOffset(0))),
            AudioCommand::Play,
        ]
    );
}

#[test]
fn pausing_in_the_lead_in_resumes_from_the_real_position_and_keeps_the_anchor() {
    let (mut runtime, fake) = playback_fixture();
    let start = start_row_playback(&mut runtime, &fake, 0);
    let seek = seek_time(start, Lead::MEASURED.from_stopped, ClockOffset(0));
    let clock = PlayerTime(seek.0 + 200_000);
    fake.borrow_mut().clock = clock;
    fake.borrow_mut().seeking = false;
    settle_frames(&mut runtime, 4);
    runtime_press(&mut runtime, Key::Text("p".into()));
    assert_eq!(take_commands(&fake), vec![AudioCommand::Pause]);
    let expected = heard_pos(clock, ClockOffset(0));
    assert!(expected < start);
    assert_eq!(
        runtime.state.listening.transport(),
        &Transport::Paused {
            at: expected,
            anchor: Some(start),
        }
    );
    runtime_press(&mut runtime, Key::Text("p".into()));
    assert_eq!(
        take_commands(&fake),
        vec![
            AudioCommand::Seek(seek_time(expected, 0, ClockOffset(0))),
            AudioCommand::Play,
        ]
    );
}

#[test]
fn a_backward_seek_follows_the_clock_once_the_player_lands() {
    let (mut runtime, fake) = playback_fixture();
    let later = start_row_playback(&mut runtime, &fake, 2);
    let first_seek = seek_time(later, Lead::MEASURED.from_stopped, ClockOffset(0));
    let old_clock = PlayerTime(first_seek.0 + 3_000_000);
    fake.borrow_mut().clock = old_clock;
    fake.borrow_mut().seeking = false;
    settle_frames(&mut runtime, 4);
    let earlier = visible_row(&runtime, 0);
    click_row(&mut runtime, &earlier);
    let late = PlayerTime(old_clock.0 + 5_000_000);
    fake.borrow_mut().clock = late;
    fake.borrow_mut().seeking = false;
    settle_frames(&mut runtime, 4);
    assert_eq!(
        runtime.state.listening.heard_at(late),
        Some(heard_pos(late, ClockOffset(0)))
    );
}

#[test]
fn pausing_right_after_choosing_a_row_uses_the_new_row_not_the_stale_clock() {
    let (mut runtime, fake) = playback_fixture();
    let first = start_row_playback(&mut runtime, &fake, 2);
    let first_seek = seek_time(first, Lead::MEASURED.from_stopped, ClockOffset(0));
    let old_clock = PlayerTime(first_seek.0 + 3_000_000);
    fake.borrow_mut().clock = old_clock;
    fake.borrow_mut().seeking = false;
    settle_frames(&mut runtime, 4);
    let earlier = visible_row(&runtime, 0);
    let earlier_start = earlier.span.start();
    take_commands(&fake);
    click_row(&mut runtime, &earlier);
    runtime_press(&mut runtime, Key::Text("p".into()));
    let commands = take_commands(&fake);
    assert!(commands.contains(&AudioCommand::Pause));
    let expected = earlier_start.before(Lead::MEASURED.while_playing);
    assert_eq!(
        runtime.state.listening.transport(),
        &Transport::Paused {
            at: expected,
            anchor: Some(earlier_start),
        }
    );
    runtime_press(&mut runtime, Key::Text("p".into()));
    assert_eq!(
        take_commands(&fake),
        vec![
            AudioCommand::Seek(seek_time(expected, 0, ClockOffset(0))),
            AudioCommand::Play,
        ]
    );
}

#[test]
fn a_second_row_while_opening_wins_and_a_pause_while_opening_stays_silent() {
    let (mut runtime, fake) = playback_fixture();
    fake.borrow_mut().auto_open = false;
    take_commands(&fake);
    let first = visible_row(&runtime, 0);
    let second = visible_row(&runtime, 1);
    let second_start = second.span.start();
    runtime.pointer_move(500.0, 300.0);
    let first_rect = runtime
        .elements()
        .into_iter()
        .find(|element| {
            element.key.as_deref() == Some(row_widget_key(rid(first.id)).as_str())
                && !element.exiting
        })
        .expect("first row")
        .rect;
    runtime.pointer_down(
        first_rect[0] + first_rect[2] * 0.5,
        first_rect[1] + first_rect[3] * 0.5,
    );
    runtime.pointer_up(
        first_rect[0] + first_rect[2] * 0.5,
        first_rect[1] + first_rect[3] * 0.5,
    );
    settle_frames(&mut runtime, 2);
    let second_rect = runtime
        .elements()
        .into_iter()
        .find(|element| {
            element.key.as_deref() == Some(row_widget_key(rid(second.id)).as_str())
                && !element.exiting
        })
        .expect("second row")
        .rect;
    runtime.pointer_down(
        second_rect[0] + second_rect[2] * 0.5,
        second_rect[1] + second_rect[3] * 0.5,
    );
    runtime.pointer_up(
        second_rect[0] + second_rect[2] * 0.5,
        second_rect[1] + second_rect[3] * 0.5,
    );
    settle_frames(&mut runtime, 2);
    assert_eq!(take_commands(&fake), vec![AudioCommand::Open]);
    fake.borrow_mut().state = Some(Observed::Opened);
    settle_frames(&mut runtime, 4);
    let commands = take_commands(&fake);
    assert_eq!(
        commands,
        vec![
            AudioCommand::Seek(seek_time(
                second_start,
                Lead::MEASURED.from_stopped,
                ClockOffset(0)
            )),
            AudioCommand::Play,
        ]
    );

    let (mut runtime, fake) = playback_fixture();
    fake.borrow_mut().auto_open = false;
    take_commands(&fake);
    let row = visible_row(&runtime, 0);
    click_row(&mut runtime, &row);
    take_commands(&fake);
    runtime_press(&mut runtime, Key::Text("p".into()));
    assert_eq!(take_commands(&fake), vec![AudioCommand::Pause]);
    assert!(!runtime.state.listening.is_playing());
    fake.borrow_mut().state = Some(Observed::Opened);
    settle_frames(&mut runtime, 4);
    assert!(take_commands(&fake).is_empty());
    assert!(!runtime.state.listening.is_playing());
}

#[test]
fn after_the_end_a_row_plays_and_p_starts_from_the_beginning() {
    let (mut runtime, fake) = playback_fixture();
    let start = start_row_playback(&mut runtime, &fake, 0);
    fake.borrow_mut().state = Some(Observed::Ended);
    settle_frames(&mut runtime, 4);
    assert_eq!(runtime.state.listening.transport(), &Transport::Stopped);
    assert!(!runtime.state.listening.is_playing());
    take_commands(&fake);
    let row = visible_row(&runtime, 0);
    click_row(&mut runtime, &row);
    let commands = take_commands(&fake);
    assert!(commands.contains(&AudioCommand::Play));
    assert!(commands.iter().any(|command| {
        *command
            == AudioCommand::Seek(seek_time(
                start,
                Lead::MEASURED.from_stopped,
                ClockOffset(0),
            ))
    }));
    fake.borrow_mut().state = Some(Observed::Ended);
    settle_frames(&mut runtime, 4);
    assert_eq!(runtime.state.listening.transport(), &Transport::Stopped);
    take_commands(&fake);
    runtime_press(&mut runtime, Key::Text("p".into()));
    assert_eq!(
        take_commands(&fake),
        vec![
            AudioCommand::Seek(seek_time(
                SamplePos::ZERO,
                Lead::MEASURED.from_stopped,
                ClockOffset(0)
            )),
            AudioCommand::Play,
        ]
    );
}

#[test]
fn changing_the_recording_stops_sound_and_ignores_late_offset_and_state() {
    let (mut runtime, fake) = playback_fixture();
    runtime.state.host = Box::new(SilentHost);
    start_row_playback(&mut runtime, &fake, 0);
    let old_id = runtime.state.listen_id;
    take_commands(&fake);
    let next_audio =
        std::env::temp_dir().join(format!("umayado-next-recording-{}.wav", std::process::id()));
    std::fs::write(&next_audio, b"audio").unwrap();
    runtime.update(|state, _| {
        state.pick_file(next_audio.clone());
        state.start_job();
    });
    settle_frames(&mut runtime, 4);
    let commands = take_commands(&fake);
    assert!(commands.contains(&AudioCommand::Pause));
    assert_ne!(runtime.state.listen_id, old_id);
    assert_eq!(runtime.state.listening.transport(), &Transport::Closed);
    assert!(!runtime.state.listening.is_playing());

    runtime.update(|state, _| {
        let job = state.view_job().map(|job| job.id).unwrap_or(JobId(1));
        let span = Span::new(SamplePos::new(16_000), SamplePos::new(32_000)).unwrap();
        state.worker_event(
            job,
            WorkerEvent::RegionHeard(HeardRegion {
                span,
                heard: umayado_core::speakers::Recognition::from("新しい行".to_owned()),
            }),
        );
    });
    settle_frames(&mut runtime, 4);
    runtime.update(|state, _| state.receive_offset(old_id, ClockOffset(5_000)));
    fake.borrow_mut().state = Some(Observed::Unplayable(Unplayable::Failed(
        "old recording".to_owned(),
    )));
    settle_frames(&mut runtime, 4);
    assert_eq!(runtime.state.listening.transport(), &Transport::Closed);
    assert!(playback_notice(&runtime.state).is_none());
    take_commands(&fake);
    let row = visible_row(&runtime, 0);
    click_row(&mut runtime, &row);
    let commands = take_commands(&fake);
    let expected = AudioCommand::Seek(seek_time(
        SamplePos::new(16_000),
        Lead::MEASURED.from_stopped,
        ClockOffset(0),
    ));
    let with_old_offset = AudioCommand::Seek(seek_time(
        SamplePos::new(16_000),
        Lead::MEASURED.from_stopped,
        ClockOffset(5_000),
    ));
    assert_ne!(expected, with_old_offset);
    assert!(commands.contains(&expected));
    assert!(!commands.contains(&with_old_offset));
}

#[test]
fn clearing_the_transcript_stops_sound_and_resets_playback() {
    let (mut runtime, fake) = playback_fixture();
    runtime.state.host = Box::new(SilentHost);
    runtime.update(|state, _| pause_fixture_recording(state));
    settle_frames(&mut runtime, 4);
    runtime_press(&mut runtime, Key::Text("p".into()));
    settle_frames(&mut runtime, 4);
    assert!(runtime.state.listening.is_playing());
    let old_id = runtime.state.listen_id;
    take_commands(&fake);
    runtime.update(|state, _| {
        if let Some(id) = state.open_session_id().cloned() {
            state.delete_session(&id);
        }
    });
    settle_frames(&mut runtime, 4);
    let commands = take_commands(&fake);
    assert!(commands.contains(&AudioCommand::Pause));
    assert_ne!(runtime.state.listen_id, old_id);
    assert_eq!(runtime.state.listening.transport(), &Transport::Closed);
    assert!(!runtime.state.listening.is_playing());
}

#[test]
fn unplayable_recordings_show_a_japanese_reason_beside_the_button() {
    let (mut runtime, fake) = playback_fixture();
    fake.borrow_mut().precheck = true;
    let missing = std::env::temp_dir().join(format!(
        "umayado-playback-missing-{}.m4a",
        std::process::id()
    ));
    let _ = std::fs::remove_file(&missing);
    runtime.update(|state, _| state.set_listening_path(Some(missing.clone())));
    settle_frames(&mut runtime, 4);
    take_commands(&fake);
    let row = visible_row(&runtime, 0);
    click_row(&mut runtime, &row);
    assert_eq!(take_commands(&fake), vec![AudioCommand::Open]);
    assert_eq!(
        runtime.state.listening.transport(),
        &Transport::Unplayable(Unplayable::Missing)
    );
    assert_eq!(
        element(&runtime, "playback-notice")
            .unwrap()
            .text
            .as_deref(),
        Some("音声ファイルが見つかりません（移動または削除された可能性があります）")
    );
    runtime.update(|state, _| {
        state.transient_error = Some("消えるエラー".to_owned());
        state.worker_event(JobId(1), WorkerEvent::Ready);
    });
    settle_frames(&mut runtime, 4);
    assert!(element(&runtime, "playback-notice").is_some());

    let created = std::fs::write(&missing, b"audio");
    assert!(created.is_ok());
    take_commands(&fake);
    click_row(&mut runtime, &row);
    let commands = take_commands(&fake);
    assert_eq!(commands.first(), Some(&AudioCommand::Open));
    assert!(commands.contains(&AudioCommand::Play));
    assert!(element(&runtime, "playback-notice").is_none());
    let _ = std::fs::remove_file(&missing);

    let ogg = std::env::temp_dir().join(format!(
        "umayado-playback-format-{}.OgG",
        std::process::id()
    ));
    let written = std::fs::write(&ogg, b"ogg");
    assert!(written.is_ok());
    runtime.update(|state, _| state.set_listening_path(Some(ogg.clone())));
    settle_frames(&mut runtime, 4);
    take_commands(&fake);
    let row = visible_row(&runtime, 0);
    click_row(&mut runtime, &row);
    assert_eq!(take_commands(&fake), vec![AudioCommand::Open]);
    assert_eq!(
        runtime.state.listening.transport(),
        &Transport::Unplayable(Unplayable::Format)
    );
    assert_eq!(
        element(&runtime, "playback-notice")
            .unwrap()
            .text
            .as_deref(),
        Some("この形式（Ogg/Opus）は再生できません。文字起こしはできます")
    );
    let _ = std::fs::remove_file(&ogg);

    let (mut runtime, fake) = playback_fixture();
    start_row_playback(&mut runtime, &fake, 0);
    fake.borrow_mut().state = Some(Observed::Unplayable(Unplayable::Failed("boom".to_owned())));
    settle_frames(&mut runtime, 4);
    assert!(matches!(
        runtime.state.listening.transport(),
        Transport::Unplayable(Unplayable::Failed(_))
    ));
    assert_eq!(
        element(&runtime, "playback-notice")
            .unwrap()
            .text
            .as_deref(),
        Some("音声を再生できませんでした")
    );
    assert!(!runtime.state.listening.is_playing());
    take_commands(&fake);
    runtime_press(&mut runtime, Key::Text("p".into()));
    let row = visible_row(&runtime, 0);
    click_row(&mut runtime, &row);
    assert!(take_commands(&fake).is_empty());
}

#[test]
fn playing_asks_for_the_next_poll_and_idle_asks_for_none() {
    let (mut runtime, fake) = playback_fixture();
    settle_frames(&mut runtime, 4);
    let idle = runtime.wake_deadline();
    runtime_press(&mut runtime, Key::Text("p".into()));
    settle_frames(&mut runtime, 4);
    assert!(runtime.state.listening.is_playing());
    assert!(runtime.wake_deadline().is_some());
    runtime_press(&mut runtime, Key::Text("p".into()));
    settle_frames(&mut runtime, 4);
    assert!(!runtime.state.listening.is_playing());
    assert_eq!(runtime.wake_deadline(), idle);
    let _ = take_commands(&fake);
}

#[test]
fn rows_shown_while_transcribing_play_and_the_filter_does_not_stop_playback() {
    let (mut runtime, fake) = running_playback_fixture();
    take_commands(&fake);
    let row = visible_row(&runtime, 0);
    click_row(&mut runtime, &row);
    let commands = take_commands(&fake);
    assert!(commands.contains(&AudioCommand::Play));
    assert!(runtime.state.listening.is_playing());
    let seek = seek_time(
        row.span.start(),
        Lead::MEASURED.from_stopped,
        ClockOffset(0),
    );
    fake.borrow_mut().clock = PlayerTime(seek.0 + 60_000_000);
    fake.borrow_mut().seeking = false;
    settle_frames(&mut runtime, 4);
    assert!(runtime.state.listening.is_playing());
    runtime.update(|state, _| state.toggle_speaker(2));
    settle_frames(&mut runtime, 4);
    assert!(runtime.state.listening.is_playing());
    assert!(take_commands(&fake).is_empty());
}

#[test]
fn an_ogg_recording_can_still_be_transcribed() {
    let spec = rune::AppSpec::without_init("test", (1000.0, 700.0), view);
    let handle = rune::App::new(spec).handle();
    let mut state = UiState::new(handle, Box::new(SilentHost), None, false, None);
    state.load_setup_fixture();
    let (_selection, _) = state.ready_selection().expect("demo models");
    state.pick_file(PathBuf::from("demo/録音.OGG"));
    state.start_job();
    assert!(state.view_job().is_some());
}

#[test]
fn playback_button_has_its_own_names_and_fits_at_640_while_transcribing() {
    let (mut runtime, fake) = running_playback_fixture();
    runtime.set_viewport((640.0, 700.0), 1.0);
    settle_frames(&mut runtime, 4);
    let idle = element(&runtime, "play-button").expect("play button");
    assert_eq!(idle.rect[2], sidebar::PLAY_BUTTON_WIDTH_SMALL);
    assert_eq!(idle.label.as_deref(), Some("▶ 再生"));
    let idle_label = element(&runtime, "play-button-label").expect("play label");
    assert_eq!(idle_label.text.as_deref(), Some("▶ 再生"));
    assert!(!idle_label.text_cut);

    runtime_press(&mut runtime, Key::Text("p".into()));
    settle_frames(&mut runtime, 4);
    assert!(runtime.state.listening.is_playing());
    assert!(runtime.state.view_job().is_some());

    let play = element(&runtime, "play-button").expect("play button");
    let primary = element(&runtime, "primary-action").expect("primary action");
    assert_eq!(play.rect[2], sidebar::PLAY_BUTTON_WIDTH_SMALL);
    assert_eq!(play.label.as_deref(), Some("⏸ 停止"));
    assert_eq!(primary.label.as_deref(), Some("一時停止"));
    assert_ne!(play.label, primary.label);
    let label = element(&runtime, "play-button-label").expect("play label");
    assert_eq!(label.text.as_deref(), Some("⏸ 停止"));
    assert!(!label.text_cut, "playback button label was cut off");
    assert!(
        label.rect[0] >= play.rect[0]
            && label.rect[0] + label.rect[2] <= play.rect[0] + play.rect[2],
        "playback label {:?} outside button {:?}",
        label.rect,
        play.rect
    );

    let keys = [
        "flow-view-header-title",
        "play-button",
        "filter-trigger",
        "primary-action",
        "cancel-button",
    ];
    let mut rects: Vec<(&str, [f32; 4])> = keys
        .iter()
        .filter_map(|key| element(&runtime, key).map(|element| (*key, element.rect)))
        .collect();
    for (key, rect) in &rects {
        assert!(
            rect[0] >= 0.0 && rect[0] + rect[2] <= 640.0,
            "{key} outside the window: {rect:?}"
        );
        assert!(
            rect[1] >= 0.0 && rect[1] + rect[3] <= sidebar::RECORD_HEADER_HEIGHT,
            "{key} outside the header: {rect:?}"
        );
    }
    rects.sort_by(|a, b| a.1[0].total_cmp(&b.1[0]));
    for pair in rects.windows(2) {
        let (first_key, first) = pair[0];
        let (second_key, second) = pair[1];
        assert!(
            first[0] + first[2] <= second[0] + 0.01,
            "{first_key} overlaps {second_key}: {first:?} {second:?}"
        );
    }
    let filter_label = element(&runtime, "filter-label").expect("filter-label");
    assert!(!filter_label.text_cut, "filter-label was cut off");
    if let Some(model) = element(&runtime, "job-model") {
        assert!(!model.text_cut, "job-model was cut off");
    }
    let _ = take_commands(&fake);
}

#[test]
fn the_toolbar_keeps_its_layout_when_playback_toggles() {
    let (mut runtime, _fake) = playback_fixture();
    runtime_press(&mut runtime, Key::Text("p".into()));
    settle_frames(&mut runtime, 4);
    let keys = ["play-button", "filter-trigger"];
    let before: Vec<[f32; 4]> = keys
        .iter()
        .map(|key| element(&runtime, key).expect("toolbar element").rect)
        .collect();
    let play = element(&runtime, "play-button").expect("play button");
    assert_eq!(play.rect[2], PLAY_BUTTON_WIDTH);
    runtime_press(&mut runtime, Key::Text("p".into()));
    settle_frames(&mut runtime, 4);
    let after: Vec<[f32; 4]> = keys
        .iter()
        .map(|key| element(&runtime, key).expect("toolbar element").rect)
        .collect();
    assert_eq!(before, after);
}

#[test]
fn while_playing_the_heard_row_splits_at_said_and_other_rows_are_muted() {
    use umayado_core::speakers::Recognition;

    let (mut runtime, fake) = playback_fixture();
    let row = click_row_in_region(&mut runtime, &fake, 3);
    let t = theme_tokens(&runtime);
    let at = row.span.start().after(row.span.samples() * 3 / 5);
    move_clock(&mut runtime, &fake, at);
    let runs = body_runs(&mut runtime);
    assert_eq!(color_at(&runs, "row-3-0", 0), color(t.ink_primary));
    assert_eq!(color_at(&runs, "row-3-0", 20), color(t.ink_primary));
    assert_eq!(color_at(&runs, "row-3-0", 21), color(t.ink_secondary));
    assert_eq!(color_at(&runs, "row-3-0", 29), color(t.ink_secondary));
    assert_eq!(color_at(&runs, "row-0-0", 0), color(t.ink_muted));
    assert_eq!(color_at(&runs, "row-1-0", 0), color(t.ink_muted));

    let spec = rune::AppSpec::without_init("test", (1000.0, 700.0), view);
    let handle = rune::App::new(spec).handle();
    let mut state = UiState::new(handle, host_for(true), None, false, None);
    let fake = state.enable_fake_audio();
    state.load_completed_fixture();
    state.reset_transcript(Mode::Diarized);
    let span = Span::new(SamplePos::ZERO, SamplePos::new(48_000)).unwrap();
    let heard = Recognition::from_pieces(
        "わざとじゃないです。".to_owned(),
        &[
            (
                Span::new(SamplePos::new(0), SamplePos::new(14_400)).unwrap(),
                "わざと".to_owned(),
            ),
            (
                Span::new(SamplePos::new(14_400), SamplePos::new(24_000)).unwrap(),
                "じゃ".to_owned(),
            ),
            (
                Span::new(SamplePos::new(24_000), SamplePos::new(33_600)).unwrap(),
                "ない".to_owned(),
            ),
            (
                Span::new(SamplePos::new(33_600), SamplePos::new(48_000)).unwrap(),
                "です。".to_owned(),
            ),
        ],
    );
    state
        .read
        .apply(Fact::RegionHeard(HeardRegion { span, heard }));
    state.refresh_shown();
    state.rows_version = state.rows_version.wrapping_add(1);
    let mut runtime = rune::Runtime::new(state, view, (1000.0, 700.0), rune::Env::new(true, 1.0));
    runtime.poll = Some(poll);
    runtime.on_key = Some(on_key);
    settle_frames(&mut runtime, 4);
    let pending = row_in_region(&runtime, 0);
    assert!(pending.provisional);
    click_row(&mut runtime, &pending);
    let _ = take_commands(&fake);
    move_clock(&mut runtime, &fake, SamplePos::new(28_800));
    let t = theme_tokens(&runtime);
    let runs = body_runs(&mut runtime);
    assert_eq!(color_at(&runs, "row-0-0", 0), color(t.ink_primary));
    assert_eq!(color_at(&runs, "row-0-0", 20), color(t.ink_primary));
    assert_eq!(color_at(&runs, "row-0-0", 21), color(t.ink_secondary));
    assert_eq!(color_at(&runs, "row-0-0", 29), color(t.ink_secondary));
    runtime_press(&mut runtime, Key::Text("p".into()));
    settle_frames(&mut runtime, 30);
    let runs = body_runs(&mut runtime);
    assert_eq!(color_at(&runs, "row-0-0", 0), color(t.ink_secondary));
    assert_eq!(color_at(&runs, "row-0-0", 29), color(t.ink_secondary));
}

#[test]
fn a_long_silence_puts_out_the_light_until_the_next_row_speaks() {
    let (mut runtime, fake) = long_gap_fixture();
    let list = element(&runtime, "transcript").expect("transcript").rect;
    runtime.update(|_, tx| tx.scroll_to_y("transcript", 200.0));
    settle_frames(&mut runtime, 4);
    let list_bottom = list[1] + list[3];
    let mut visible: Vec<(String, f32, f32)> = runtime
        .elements()
        .into_iter()
        .filter(|element| {
            !element.exiting
                && element.role == "listitem"
                && element
                    .key
                    .as_deref()
                    .is_some_and(|key| key.starts_with("row-"))
        })
        .filter_map(|element| {
            let rect = element.rect;
            (rect[1] >= list[1] - 0.5 && rect[1] + rect[3] <= list_bottom + 0.5).then_some((
                element.key?,
                rect[1],
                rect[3],
            ))
        })
        .collect();
    visible.sort_by(|a, b| a.1.total_cmp(&b.1));
    let played_key = visible.last().expect("visible row").0.clone();
    let played = runtime
        .state
        .transcript()
        .rows()
        .iter()
        .find(|row| row_widget_key(rid(row.id)) == played_key)
        .cloned()
        .expect("played row");
    let next = runtime
        .state
        .transcript()
        .rows()
        .iter()
        .find(|row| row.id.region == played.id.region + 1)
        .cloned()
        .expect("next row");
    let next_key = row_widget_key(rid(next.id));
    let played_rect = element(&runtime, &played_key).expect("played element").rect;
    let (offset, _) = transcript_scroll(&runtime);
    let target = offset + f64::from(played_rect[1] + played_rect[3] - list_bottom);
    runtime.update(|_, tx| tx.scroll_to_y("transcript", target as f32));
    settle_frames(&mut runtime, 4);
    let next_offscreen =
        element(&runtime, &next_key).is_none_or(|element| element.rect[1] >= list_bottom - 0.5);
    assert!(
        next_offscreen,
        "next row already visible: {:?}",
        element(&runtime, &next_key).map(|element| element.rect)
    );

    take_commands(&fake);
    click_row(&mut runtime, &played);
    assert!(take_commands(&fake).contains(&AudioCommand::Play));
    let (offset_clicked, _) = transcript_scroll(&runtime);
    assert!(
        (offset_clicked - target).abs() <= 1.0,
        "clicking the row scrolled it: {target:.2} -> {offset_clicked:.2}"
    );
    let t = theme_tokens(&runtime);
    let hold = 3 * u64::from(RATE);
    move_clock(&mut runtime, &fake, played.span.end().after(hold - 100));
    let runs = body_runs(&mut runtime);
    assert_eq!(color_at(&runs, &played_key, 0), color(t.ink_primary));
    for (key, row_runs) in &runs {
        if key == &played_key {
            continue;
        }
        for (bytes, ink, _) in row_runs {
            assert_eq!(*ink, color(t.ink_muted), "{key} {bytes:?} is lit");
        }
    }
    let (offset_lit, _) = transcript_scroll(&runtime);
    assert!(runtime.state.following.is_on());

    move_clock(&mut runtime, &fake, played.span.end().after(hold + 100));
    let runs = body_runs(&mut runtime);
    assert!(!runs.is_empty(), "no rows drawn");
    for (key, row_runs) in &runs {
        for (bytes, ink, _) in row_runs {
            assert_eq!(*ink, color(t.ink_muted), "{key} {bytes:?} is lit");
        }
    }
    let (offset_gone, _) = transcript_scroll(&runtime);
    assert!(
        (offset_gone - offset_lit).abs() <= 1.0,
        "the list moved when the light went out: {offset_lit:.2} -> {offset_gone:.2}"
    );
    assert!(runtime.state.following.is_on());

    set_fake_clock(&fake, next.span.start().after(1_000));
    settle_frames(&mut runtime, 120);
    let runs = body_runs(&mut runtime);
    assert_eq!(color_at(&runs, &next_key, 0), color(t.ink_primary));
    let (offset_next, _) = transcript_scroll(&runtime);
    assert!(
        offset_next > offset_gone + 10.0,
        "the list did not follow the next row: {offset_gone:.2} -> {offset_next:.2}"
    );
    assert_centered(&runtime, next.id);
    assert!(runtime.state.following.is_on());
}

#[test]
fn highlighting_changes_only_colors_not_layout() {
    let (mut runtime, fake) = playback_fixture();
    let row = click_row_in_region(&mut runtime, &fake, 3);
    let t = theme_tokens(&runtime);
    move_clock(
        &mut runtime,
        &fake,
        row.span.start().after(row.span.samples() / 5),
    );
    let before_runs = body_runs(&mut runtime);
    let before_style = single_style(&before_runs, "row-3-0");
    let before_rows = drawn_rows(&runtime);
    assert_eq!(color_at(&before_runs, "row-3-0", 0), color(t.ink_primary));
    assert_eq!(
        color_at(&before_runs, "row-3-0", 15),
        color(t.ink_secondary)
    );

    move_clock(
        &mut runtime,
        &fake,
        row.span.start().after(row.span.samples() * 4 / 5),
    );
    let after_runs = body_runs(&mut runtime);
    let after_style = single_style(&after_runs, "row-3-0");
    let after_rows = drawn_rows(&runtime);
    assert_eq!(before_style, after_style);
    assert_eq!(before_rows, after_rows);
    assert_eq!(color_at(&after_runs, "row-3-0", 15), color(t.ink_primary));
}

#[test]
fn paused_stopped_and_unplayable_rows_return_to_normal_colors() {
    let (mut runtime, fake) = playback_fixture();
    let row = click_row_in_region(&mut runtime, &fake, 3);
    let t = theme_tokens(&runtime);
    move_clock(
        &mut runtime,
        &fake,
        row.span.start().after(row.span.samples() * 3 / 5),
    );
    let runs = body_runs(&mut runtime);
    assert_eq!(color_at(&runs, "row-3-0", 21), color(t.ink_secondary));
    assert_eq!(color_at(&runs, "row-0-0", 0), color(t.ink_muted));

    runtime_press(&mut runtime, Key::Text("p".into()));
    settle_frames(&mut runtime, 30);
    let runs = body_runs(&mut runtime);
    assert_eq!(color_at(&runs, "row-3-0", 0), color(t.ink_primary));
    assert_eq!(color_at(&runs, "row-3-0", 21), color(t.ink_primary));
    assert_eq!(color_at(&runs, "row-0-0", 0), color(t.ink_primary));

    runtime_press(&mut runtime, Key::Text("p".into()));
    settle_frames(&mut runtime, 30);
    fake.borrow_mut().state = Some(Observed::Ended);
    settle_frames(&mut runtime, 30);
    assert_eq!(runtime.state.listening.transport(), &Transport::Stopped);
    let runs = body_runs(&mut runtime);
    assert_eq!(color_at(&runs, "row-3-0", 0), color(t.ink_primary));
    assert_eq!(color_at(&runs, "row-0-0", 0), color(t.ink_primary));

    click_row_in_region(&mut runtime, &fake, 3);
    fake.borrow_mut().state = Some(Observed::Unplayable(Unplayable::Failed("boom".to_owned())));
    settle_frames(&mut runtime, 30);
    let runs = body_runs(&mut runtime);
    assert_eq!(color_at(&runs, "row-3-0", 0), color(t.ink_primary));
    assert_eq!(color_at(&runs, "row-0-0", 0), color(t.ink_primary));
}

#[test]
fn selection_keeps_its_background_while_playback_moves_the_heard_row() {
    let (mut runtime, fake) = playback_fixture();
    click_row_in_region(&mut runtime, &fake, 0);
    runtime.pointer_move(5.0, 5.0);
    runtime_press(&mut runtime, Key::Down);
    settle_frames(&mut runtime, 30);
    let selected = runtime.state.selected.expect("selected row");
    let selected_key = row_widget_key(selected);
    let t = theme_tokens(&runtime);
    assert_eq!(
        element(&runtime, &selected_key)
            .expect("selected row")
            .effective_fill,
        Some(color(t.accent_surface))
    );
    assert_eq!(
        element(&runtime, "row-0-0")
            .expect("heard row")
            .effective_fill,
        Some(color(t.bg_base))
    );

    let row2 = row_in_region(&runtime, 2);
    move_clock(&mut runtime, &fake, row2.span.start().after(1_000));
    assert_eq!(runtime.state.selected, Some(selected));
    assert_eq!(
        element(&runtime, &selected_key)
            .expect("selected row")
            .effective_fill,
        Some(color(t.accent_surface))
    );
    let runs = body_runs(&mut runtime);
    assert_eq!(color_at(&runs, &selected_key, 0), color(t.ink_muted));
    assert_eq!(color_at(&runs, "row-2-0", 0), color(t.ink_primary));
}

#[test]
fn filtering_out_the_heard_row_mutes_everything_and_following_returns_when_visible() {
    let (mut runtime, fake) = running_playback_fixture();
    click_row_in_region(&mut runtime, &fake, 0);
    let first = row_in_region(&runtime, 0);
    move_clock(&mut runtime, &fake, first.span.start().after(1_000));
    runtime.update(|state, _| state.toggle_speaker(2));
    settle_frames(&mut runtime, 30);
    let t = theme_tokens(&runtime);
    let runs = body_runs(&mut runtime);
    for (row, row_runs) in &runs {
        for (bytes, ink, _) in row_runs {
            assert_eq!(*ink, color(t.ink_muted), "{row} {bytes:?} is lit");
        }
    }
    let (offset_before, _) = transcript_scroll(&runtime);
    let hidden = row_in_region(&runtime, 5);
    assert!(matches!(hidden.speaker, RowSpeaker::Single(1)));
    move_clock(&mut runtime, &fake, hidden.span.start().after(1_000));
    settle_frames(&mut runtime, 30);
    let (offset_hidden, _) = transcript_scroll(&runtime);
    assert!((offset_hidden - offset_before).abs() <= 2.0);
    let runs = body_runs(&mut runtime);
    for row_runs in runs.values() {
        for (_, ink, _) in row_runs {
            assert_eq!(*ink, color(t.ink_muted));
        }
    }

    let visible = row_in_region(&runtime, 34);
    assert!(matches!(visible.speaker, RowSpeaker::Single(2)));
    move_clock(&mut runtime, &fake, visible.span.start().after(1_000));
    settle_frames(&mut runtime, 90);
    let (offset_visible, _) = transcript_scroll(&runtime);
    assert!(offset_visible > offset_hidden + 10.0);
    let runs = body_runs(&mut runtime);
    assert_eq!(
        color_at(&runs, &row_widget_key(rid(visible.id)), 0),
        color(t.ink_primary)
    );
}

#[test]
fn pressing_a_row_during_the_lead_in_keeps_that_row_heard() {
    let (mut runtime, fake) = playback_fixture();
    let row2 = click_row_in_region(&mut runtime, &fake, 2);
    move_clock(&mut runtime, &fake, row2.span.start().after(1_000));
    let t = theme_tokens(&runtime);
    let runs = body_runs(&mut runtime);
    assert_eq!(color_at(&runs, "row-2-0", 0), color(t.ink_primary));
    let row3 = row_in_region(&runtime, 3);
    click_row(&mut runtime, &row3);
    let _ = take_commands(&fake);
    settle_frames(&mut runtime, 30);
    let runs = body_runs(&mut runtime);
    assert_eq!(color_at(&runs, "row-3-0", 0), color(t.ink_primary));
    assert_eq!(color_at(&runs, "row-3-0", 15), color(t.ink_secondary));
    for (bytes, ink, _) in &runs["row-2-0"] {
        assert_eq!(*ink, color(t.ink_muted), "row2 {bytes:?} still lit");
    }
}

#[test]
fn row_press_and_p_start_following_and_visible_rows_do_not_scroll() {
    let (mut runtime, fake) = playback_fixture();
    let row3 = click_row_in_region(&mut runtime, &fake, 3);
    let (offset_start, _) = transcript_scroll(&runtime);
    move_clock(
        &mut runtime,
        &fake,
        row3.span.start().after(row3.span.samples() / 2),
    );
    settle_frames(&mut runtime, 30);
    let (offset_same, _) = transcript_scroll(&runtime);
    assert!((offset_same - offset_start).abs() <= 1.0);
    let row4 = row_in_region(&runtime, 4);
    move_clock(&mut runtime, &fake, row4.span.start().after(1_000));
    settle_frames(&mut runtime, 30);
    let (offset_visible, _) = transcript_scroll(&runtime);
    assert!((offset_visible - offset_start).abs() <= 1.0);
    let far = row_in_region(&runtime, 25);
    move_clock(&mut runtime, &fake, far.span.start().after(1_000));
    settle_frames(&mut runtime, 90);
    let (offset_far, _) = transcript_scroll(&runtime);
    assert!(offset_far > offset_start + 10.0);
    assert_centered(&runtime, far.id);

    let (mut runtime, fake) = playback_fixture();
    runtime_press(&mut runtime, Key::Text("p".into()));
    settle_frames(&mut runtime, 4);
    let far = row_in_region(&runtime, 25);
    move_clock(&mut runtime, &fake, far.span.start().after(1_000));
    settle_frames(&mut runtime, 90);
    assert_centered(&runtime, far.id);
}

#[test]
fn button_enter_and_resume_start_following() {
    let (mut runtime, fake) = playback_fixture();
    click_element(&mut runtime, "play-button");
    let far = row_in_region(&runtime, 25);
    move_clock(&mut runtime, &fake, far.span.start().after(1_000));
    settle_frames(&mut runtime, 90);
    assert_centered(&runtime, far.id);

    click_element(&mut runtime, "play-button");
    settle_frames(&mut runtime, 30);
    runtime.update(|_, tx| tx.scroll_to_y("transcript", 0.0));
    settle_frames(&mut runtime, 4);
    click_element(&mut runtime, "play-button");
    settle_frames(&mut runtime, 90);
    assert_centered(&runtime, far.id);

    let (mut runtime, _fake) = playback_fixture();
    let far = row_in_region(&runtime, 25);
    runtime.update(|state, _| state.selected = Some(rid(far.id)));
    runtime_press(&mut runtime, Key::Enter);
    settle_frames(&mut runtime, 90);
    assert_centered(&runtime, far.id);
}

#[test]
fn a_tall_heard_row_scrolls_once_without_repeating() {
    use umayado_core::speakers::Recognition;

    let spec = rune::AppSpec::without_init("test", (1000.0, 700.0), view);
    let handle = rune::App::new(spec).handle();
    let mut state = UiState::new(handle, host_for(true), None, false, None);
    let fake = state.enable_fake_audio();
    state.load_completed_fixture();
    state.reset_transcript(Mode::Plain);
    let text = "画面より高い行を作るために同じ文章を何度も繰り返します。".repeat(90);
    let half = text
        .char_indices()
        .nth(text.chars().count() / 2)
        .map_or(text.len(), |(index, _)| index);
    let span = Span::new(SamplePos::ZERO, SamplePos::new(32_000)).unwrap();
    let heard = Recognition::from_pieces(
        text.clone(),
        &[
            (
                Span::new(SamplePos::new(0), SamplePos::new(16_000)).unwrap(),
                text[..half].to_owned(),
            ),
            (
                Span::new(SamplePos::new(16_000), SamplePos::new(32_000)).unwrap(),
                text[half..].to_owned(),
            ),
        ],
    );
    state
        .read
        .apply(Fact::RegionHeard(HeardRegion { span, heard }));
    state.refresh_shown();
    state.rows_version = state.rows_version.wrapping_add(1);
    let mut runtime = rune::Runtime::new(state, view, (1000.0, 700.0), rune::Env::new(true, 1.0));
    runtime.poll = Some(poll);
    runtime.on_key = Some(on_key);
    settle_frames(&mut runtime, 4);
    let row = row_in_region(&runtime, 0);
    assert!(
        element(&runtime, &row_widget_key(rid(row.id)))
            .expect("tall row")
            .rect[3]
            > 650.0,
        "row was not taller than the viewport"
    );
    runtime_press(&mut runtime, Key::Text("p".into()));
    settle_frames(&mut runtime, 90);
    let (offset_after_center, _) = transcript_scroll(&runtime);
    assert!(offset_after_center > 0.0);
    move_clock(&mut runtime, &fake, SamplePos::new(20_000));
    settle_frames(&mut runtime, 60);
    let (offset_later, _) = transcript_scroll(&runtime);
    assert!((offset_later - offset_after_center).abs() <= 1.0);
    let runs = body_runs(&mut runtime);
    let t = theme_tokens(&runtime);
    let row_runs = runs
        .get(&row_widget_key(rid(row.id)))
        .expect("tall row was not drawn");
    assert!(!row_runs.is_empty());
    for (_, ink, _) in row_runs {
        assert_eq!(*ink, color(t.ink_primary));
    }
}

#[test]
fn hand_scroll_stops_following_but_programmatic_resize_and_new_rows_do_not() {
    let (mut runtime, fake) = playback_fixture();
    click_row_in_region(&mut runtime, &fake, 0);
    let row25 = row_in_region(&runtime, 25);
    move_clock(&mut runtime, &fake, row25.span.start().after(1_000));
    settle_frames(&mut runtime, 90);
    assert_centered(&runtime, row25.id);

    runtime.update(|_, tx| tx.scroll_to_y("transcript", 0.0));
    settle_frames(&mut runtime, 4);
    let row26 = row_in_region(&runtime, 26);
    move_clock(&mut runtime, &fake, row26.span.start().after(1_000));
    settle_frames(&mut runtime, 90);
    assert_centered(&runtime, row26.id);

    bump_rows(&mut runtime, 40);
    let row40 = row_in_region(&runtime, 40);
    move_clock(&mut runtime, &fake, row40.span.start().after(1_000));
    settle_frames(&mut runtime, 90);
    assert_centered(&runtime, row40.id);

    runtime.set_viewport((1000.0, 800.0), 1.0);
    settle_frames(&mut runtime, 4);
    let row55 = row_in_region(&runtime, 55);
    move_clock(&mut runtime, &fake, row55.span.start().after(1_000));
    settle_frames(&mut runtime, 90);
    assert_centered(&runtime, row55.id);

    let (before_wheel, _) = transcript_scroll(&runtime);
    runtime.wheel(500.0, 400.0, 0.05);
    settle_frames(&mut runtime, 20);
    let (after_wheel, _) = transcript_scroll(&runtime);
    assert!((after_wheel - before_wheel).abs() > 0.01);
    let row56 = row_in_region(&runtime, 56);
    move_clock(&mut runtime, &fake, row56.span.start().after(1_000));
    settle_frames(&mut runtime, 60);
    let (after_advance, _) = transcript_scroll(&runtime);
    assert!((after_advance - after_wheel).abs() <= 2.0);
    let t = theme_tokens(&runtime);
    let runs = body_runs(&mut runtime);
    assert_eq!(
        color_at(&runs, &row_widget_key(rid(row56.id)), 0),
        color(t.ink_primary)
    );
    let row70 = row_in_region(&runtime, 70);
    move_clock(&mut runtime, &fake, row70.span.start().after(1_000));
    settle_frames(&mut runtime, 90);
    let (after_far, _) = transcript_scroll(&runtime);
    assert!((after_far - after_wheel).abs() <= 2.0);

    runtime.update(|state, _| state.selected = Some(rid(row25.id)));
    runtime_press(&mut runtime, Key::Enter);
    settle_frames(&mut runtime, 90);
    assert_centered(&runtime, row25.id);
}

#[test]
fn momentum_scroll_stops_following() {
    let (mut runtime, fake) = playback_fixture();
    click_row_in_region(&mut runtime, &fake, 0);
    let row25 = row_in_region(&runtime, 25);
    move_clock(&mut runtime, &fake, row25.span.start().after(1_000));
    settle_frames(&mut runtime, 90);
    assert_centered(&runtime, row25.id);
    let (before_fling, _) = transcript_scroll(&runtime);
    runtime.update(|_, tx| tx.fling("transcript", [0.0, 900.0]));
    settle_frames(&mut runtime, 240);
    let (after_fling, _) = transcript_scroll(&runtime);
    assert!((after_fling - before_fling).abs() > 0.01);
    let row35 = row_in_region(&runtime, 35);
    move_clock(&mut runtime, &fake, row35.span.start().after(1_000));
    settle_frames(&mut runtime, 90);
    let (after_advance, _) = transcript_scroll(&runtime);
    assert!((after_advance - after_fling).abs() <= 2.0);
}

#[test]
fn selection_keys_stop_following_and_enter_follows_again() {
    let (mut runtime, fake) = playback_fixture();
    click_row_in_region(&mut runtime, &fake, 0);
    let row3 = row_in_region(&runtime, 3);
    move_clock(&mut runtime, &fake, row3.span.start().after(1_000));
    settle_frames(&mut runtime, 30);
    let (offset_before, _) = transcript_scroll(&runtime);
    runtime_press(&mut runtime, Key::Down);
    settle_frames(&mut runtime, 30);
    let (offset_selected, _) = transcript_scroll(&runtime);
    assert!((offset_selected - offset_before).abs() <= 2.0);
    let row4 = row_in_region(&runtime, 4);
    move_clock(&mut runtime, &fake, row4.span.start().after(1_000));
    settle_frames(&mut runtime, 30);
    let (offset_later, _) = transcript_scroll(&runtime);
    assert!((offset_later - offset_selected).abs() <= 2.0);
    let t = theme_tokens(&runtime);
    let runs = body_runs(&mut runtime);
    assert_eq!(color_at(&runs, "row-4-0", 0), color(t.ink_primary));
    assert_eq!(color_at(&runs, "row-3-0", 0), color(t.ink_muted));

    runtime_press(&mut runtime, Key::Enter);
    settle_frames(&mut runtime, 30);
    let far = row_in_region(&runtime, 20);
    move_clock(&mut runtime, &fake, far.span.start().after(1_000));
    settle_frames(&mut runtime, 90);
    assert_centered(&runtime, far.id);

    runtime_press(&mut runtime, Key::Text("j".into()));
    settle_frames(&mut runtime, 30);
    let (offset_after_j, _) = transcript_scroll(&runtime);
    let row25 = row_in_region(&runtime, 25);
    move_clock(&mut runtime, &fake, row25.span.start().after(1_000));
    settle_frames(&mut runtime, 60);
    let (after_j, _) = transcript_scroll(&runtime);
    assert!((after_j - offset_after_j).abs() <= 2.0);
}

#[test]
fn new_rows_do_not_pull_while_following_but_stick_to_bottom_when_not() {
    let (mut runtime, fake) = running_playback_fixture();
    runtime.update(|_, tx| tx.scroll_to_bottom_instant("transcript"));
    settle_frames(&mut runtime, 4);
    assert_eq!(runtime.scroll_pinned("transcript"), Some(true));
    let bottom = bottom_visible_row(&runtime);
    click_row(&mut runtime, &bottom);
    let _ = take_commands(&fake);
    settle_frames(&mut runtime, 30);
    let (offset_before, max_before) = transcript_scroll(&runtime);
    bump_rows(&mut runtime, 3);
    settle_frames(&mut runtime, 30);
    let (offset_after, max_after) = transcript_scroll(&runtime);
    assert!(max_after > max_before + 5.0);
    assert!((offset_after - offset_before).abs() <= 1.0);

    runtime_press(&mut runtime, Key::Up);
    settle_frames(&mut runtime, 30);
    assert_eq!(runtime.scroll_pinned("transcript"), Some(false));
    let (offset_stopped, _) = transcript_scroll(&runtime);
    assert!((offset_stopped - offset_after).abs() <= 1.0);

    let (mut runtime, _fake) = running_playback_fixture();
    runtime.update(|_, tx| tx.scroll_to_bottom_instant("transcript"));
    settle_frames(&mut runtime, 4);
    assert_eq!(runtime.scroll_pinned("transcript"), Some(true));
    let (tail, tail_max) = transcript_scroll(&runtime);
    bump_rows(&mut runtime, 2);
    settle_frames(&mut runtime, 30);
    let (follow, follow_max) = transcript_scroll(&runtime);
    assert!(follow_max > tail_max);
    assert!((follow - follow_max).abs() <= 1.0);
    assert!((tail - tail_max).abs() <= 1.0);
}

#[test]
fn a_pending_row_split_moves_the_highlight_to_the_right_new_row() {
    use umayado_core::speakers::{Recognition, Turn};

    let first = "最初の短い文。";
    let second = "これは二つ目の長い文で、折り返しの行数が変わることを確かめるために十分な長さにしておきます。";
    let heard = Recognition::from_pieces(
        format!("{first}{second}"),
        &[
            (
                Span::new(SamplePos::new(0), SamplePos::new(16_000)).unwrap(),
                first.to_owned(),
            ),
            (
                Span::new(SamplePos::new(16_000), SamplePos::new(32_000)).unwrap(),
                second.to_owned(),
            ),
        ],
    );
    let spec = rune::AppSpec::without_init("test", (1000.0, 700.0), view);
    let handle = rune::App::new(spec).handle();
    let mut state = UiState::new(handle, host_for(true), None, false, None);
    let fake = state.enable_fake_audio();
    state.load_completed_fixture();
    state.reset_transcript(Mode::Diarized);
    let span = Span::new(SamplePos::ZERO, SamplePos::new(32_000)).unwrap();
    state
        .read
        .apply(Fact::RegionHeard(HeardRegion { span, heard }));
    state.refresh_shown();
    state.rows_version = state.rows_version.wrapping_add(1);
    let mut runtime = rune::Runtime::new(state, view, (1000.0, 700.0), rune::Env::new(true, 1.0));
    runtime.poll = Some(poll);
    runtime.on_key = Some(on_key);
    settle_frames(&mut runtime, 4);
    let pending = row_in_region(&runtime, 0);
    click_row(&mut runtime, &pending);
    let _ = take_commands(&fake);
    move_clock(&mut runtime, &fake, SamplePos::new(20_000));
    let t = theme_tokens(&runtime);
    let runs = body_runs(&mut runtime);
    assert_eq!(color_at(&runs, "row-0-0", 0), color(t.ink_primary));

    runtime.update(|state, _| {
        state.read.ingest([Fact::TurnsSettled(
            umayado_ui_model::projection::SettledTurns {
                turns: vec![
                    Turn {
                        span: Span::new(SamplePos::new(0), SamplePos::new(16_000)).unwrap(),
                        speaker: 0,
                    },
                    Turn {
                        span: Span::new(SamplePos::new(16_000), SamplePos::new(32_000)).unwrap(),
                        speaker: 1,
                    },
                ],
                watermark: SamplePos::new(32_000),
            },
        )]);
        state.refresh_shown();
        state.rows_version = state.rows_version.wrapping_add(1);
    });
    settle_frames(&mut runtime, 30);
    let runs = body_runs(&mut runtime);
    for (bytes, ink, _) in &runs["row-0-0"] {
        assert_eq!(*ink, color(t.ink_muted), "row-0-0 {bytes:?} still lit");
    }
    assert_eq!(color_at(&runs, "row-0-1", 0), color(t.ink_primary));
}

#[test]
fn a_late_clock_offset_moves_the_highlight() {
    let (mut runtime, fake) = playback_fixture();
    let row0 = click_row_in_region(&mut runtime, &fake, 0);
    move_clock(&mut runtime, &fake, row0.span.start().after(1_000));
    let t = theme_tokens(&runtime);
    let runs = body_runs(&mut runtime);
    assert_eq!(color_at(&runs, "row-0-0", 0), color(t.ink_primary));
    let row2 = row_in_region(&runtime, 2);
    let offset = i64::try_from(row2.span.start().since(row0.span.start())).unwrap();
    let id = runtime.state.listen_id;
    runtime.update(|state, _| state.receive_offset(id, ClockOffset(offset)));
    settle_frames(&mut runtime, 30);
    let runs = body_runs(&mut runtime);
    assert_eq!(color_at(&runs, "row-2-0", 0), color(t.ink_primary));
    for (bytes, ink, _) in &runs["row-0-0"] {
        assert_eq!(*ink, color(t.ink_muted), "row-0-0 {bytes:?} still lit");
    }
}

#[test]
fn changing_the_recording_clears_highlight_and_following() {
    let (mut runtime, fake) = playback_fixture();
    runtime.state.host = Box::new(SilentHost);
    let row = click_row_in_region(&mut runtime, &fake, 3);
    move_clock(
        &mut runtime,
        &fake,
        row.span.start().after(row.span.samples() * 3 / 5),
    );
    let t = theme_tokens(&runtime);
    let runs = body_runs(&mut runtime);
    assert_eq!(color_at(&runs, "row-3-0", 0), color(t.ink_primary));
    assert_eq!(color_at(&runs, "row-3-0", 21), color(t.ink_secondary));
    take_commands(&fake);
    runtime.update(|state, _| {
        state.pick_file(PathBuf::from("demo/別の録音.m4a"));
        state.start_job();
    });
    settle_frames(&mut runtime, 4);
    runtime.update(|state, _| {
        let job = state.view_job().map(|job| job.id).unwrap_or(JobId(1));
        let span = Span::new(SamplePos::new(16_000), SamplePos::new(32_000)).unwrap();
        state.worker_event(
            job,
            WorkerEvent::RegionHeard(HeardRegion {
                span,
                heard: umayado_core::speakers::Recognition::from("新しい行".to_owned()),
            }),
        );
        state.worker_event(
            job,
            WorkerEvent::Finished(umayado_ui_model::protocol::Summary {
                lines: 1,
                length: SamplePos::new(32_000),
                skipped: None,
            }),
        );
    });
    settle_frames(&mut runtime, 30);
    let runs = body_runs(&mut runtime);
    assert_eq!(color_at(&runs, "row-0-0", 0), color(t.ink_primary));
    assert_eq!(runtime.state.heard, None);
    assert_eq!(runtime.state.following, Following::Off);
    let commands = take_commands(&fake);
    assert!(commands.contains(&AudioCommand::Pause));
}

fn same_start_fixture() -> (rune::Runtime<UiState>, Rc<RefCell<FakeAudioState>>) {
    use umayado_core::speakers::Recognition;

    let spec = rune::AppSpec::without_init("test", (1000.0, 700.0), view);
    let handle = rune::App::new(spec).handle();
    let mut state = UiState::new(handle, host_for(true), None, false, None);
    let fake = state.enable_fake_audio();
    state.load_completed_fixture();
    state.reset_transcript(Mode::Plain);
    for (start, end, text) in [(32_000, 64_000, "A"), (32_000, 48_000, "B")] {
        let span = Span::new(SamplePos::new(start), SamplePos::new(end)).unwrap();
        state.read.apply(Fact::RegionHeard(HeardRegion {
            span,
            heard: Recognition::from(text.to_owned()),
        }));
    }
    state.refresh_shown();
    state.rows_version = state.rows_version.wrapping_add(1);
    let mut runtime = rune::Runtime::new(state, view, (1000.0, 700.0), rune::Env::new(true, 1.0));
    runtime.poll = Some(poll);
    runtime.on_key = Some(on_key);
    settle_frames(&mut runtime, 4);
    (runtime, fake)
}

#[test]
fn pressed_row_wins_a_start_tie_for_click_and_enter() {
    let (mut runtime, fake) = same_start_fixture();
    let t = theme_tokens(&runtime);
    click_row_in_region(&mut runtime, &fake, 1);
    settle_frames(&mut runtime, 30);
    let runs = body_runs(&mut runtime);
    assert_eq!(color_at(&runs, "row-1-0", 0), color(t.ink_primary));
    assert_eq!(color_at(&runs, "row-0-0", 0), color(t.ink_muted));
    assert_eq!(
        runtime.state.selected,
        Some(rid(RowKey { region: 1, line: 0 }))
    );

    let (mut runtime, _fake) = same_start_fixture();
    runtime_press(&mut runtime, Key::Down);
    runtime_press(&mut runtime, Key::Down);
    assert_eq!(
        runtime.state.selected,
        Some(rid(RowKey { region: 1, line: 0 }))
    );
    runtime_press(&mut runtime, Key::Enter);
    settle_frames(&mut runtime, 30);
    let runs = body_runs(&mut runtime);
    assert_eq!(color_at(&runs, "row-1-0", 0), color(t.ink_primary));
    assert_eq!(color_at(&runs, "row-0-0", 0), color(t.ink_muted));
}

#[test]
fn hiding_the_followed_row_stops_the_following_glide() {
    let (mut runtime, fake) = playback_fixture();
    runtime.set_viewport((1000.0, 400.0), 1.0);
    runtime.update(|state, _| state.toggle_speaker(2));
    settle_frames(&mut runtime, 4);
    click_row_in_region(&mut runtime, &fake, 1);
    let visible = row_in_region(&runtime, 25);
    assert!(matches!(visible.speaker, RowSpeaker::Single(2)));
    let (_, max) = transcript_scroll(&runtime);
    assert!(max > 100.0, "filtered list must overflow: max={max}");
    set_fake_clock(&fake, visible.span.start().after(1_000));
    settle_frames(&mut runtime, 2);
    let (offset_mid, _) = transcript_scroll(&runtime);
    assert!(offset_mid > 0.0, "following glide did not start");

    let hidden = row_in_region(&runtime, 26);
    assert!(matches!(hidden.speaker, RowSpeaker::Single(1)));
    set_fake_clock(&fake, hidden.span.start().after(1_000));
    settle_frames(&mut runtime, 2);
    let (offset_gone, _) = transcript_scroll(&runtime);
    settle_frames(&mut runtime, 30);
    let t = theme_tokens(&runtime);
    let runs = body_runs(&mut runtime);
    for row_runs in runs.values() {
        for (_, ink, _) in row_runs {
            assert_eq!(*ink, color(t.ink_muted));
        }
    }
    settle_frames(&mut runtime, 60);
    let (offset_later, _) = transcript_scroll(&runtime);
    assert!(
        (offset_later - offset_gone).abs() <= 2.0,
        "glide kept going after the row went away: {offset_gone:.2} -> {offset_later:.2}"
    );
}

#[test]
fn starting_playback_during_momentum_ends_the_coast_and_keeps_following() {
    let (mut runtime, fake) = playback_fixture();
    let row3 = row_in_region(&runtime, 3);
    runtime.update(|state, _| state.selected = Some(rid(row3.id)));
    let (before_fling, _) = transcript_scroll(&runtime);
    runtime.fling(500.0, 400.0, -1_500.0);
    settle_frames(&mut runtime, 1);
    let (coasting, _) = transcript_scroll(&runtime);
    assert!(coasting > before_fling + 0.5, "fling did not coast");
    runtime_press(&mut runtime, Key::Enter);
    assert!(runtime.state.listening.is_playing());
    settle_frames(&mut runtime, 2);
    let (stopped, _) = transcript_scroll(&runtime);
    settle_frames(&mut runtime, 30);
    let (later, _) = transcript_scroll(&runtime);
    assert!(
        (later - stopped).abs() <= 2.0,
        "coast kept going after playback started: {stopped:.2} -> {later:.2}"
    );
    let far = row_in_region(&runtime, 25);
    move_clock(&mut runtime, &fake, far.span.start().after(1_000));
    settle_frames(&mut runtime, 90);
    assert_centered(&runtime, far.id);
}

#[test]
fn pausing_following_at_the_bottom_resticks_for_new_rows() {
    let (mut runtime, fake) = running_playback_fixture();
    runtime.update(|_, tx| tx.scroll_to_bottom_instant("transcript"));
    settle_frames(&mut runtime, 4);
    assert_eq!(runtime.scroll_pinned("transcript"), Some(true));
    let bottom = bottom_visible_row(&runtime);
    click_row(&mut runtime, &bottom);
    let _ = take_commands(&fake);
    settle_frames(&mut runtime, 30);
    runtime_press(&mut runtime, Key::Text("p".into()));
    settle_frames(&mut runtime, 30);
    assert!(!runtime.state.listening.is_playing());
    assert_eq!(runtime.scroll_pinned("transcript"), Some(true));
    let (_, max_before) = transcript_scroll(&runtime);
    bump_rows(&mut runtime, 3);
    settle_frames(&mut runtime, 30);
    let (offset, max_after) = transcript_scroll(&runtime);
    assert!(max_after > max_before + 5.0);
    assert!(
        (offset - max_after).abs() <= 1.0,
        "new rows did not stay in view after pausing: {offset:.2}/{max_after:.2}"
    );
}

#[test]
fn hand_scrolling_does_not_rebuild_the_view() {
    let mut runtime = scroll_fixture();
    settle_frames(&mut runtime, 4);
    let (offset_before, _) = transcript_scroll(&runtime);
    let before = runtime.frame_damage().commit;
    runtime.wheel(500.0, 400.0, 0.25);
    settle_frames(&mut runtime, 4);
    let (offset_after, max_after) = transcript_scroll(&runtime);
    assert!(
        (offset_after - offset_before).abs() > 0.05,
        "wheel did not move: {offset_before:.2} -> {offset_after:.2} max={max_after:.2}"
    );
    let damage = runtime.frame_damage();
    assert_eq!(
        damage.commit, before,
        "scrolling rebuilt the view: {:?}",
        damage.rebuilt
    );
}

#[test]
fn following_ending_at_the_bottom_with_arrows_or_end_resticks() {
    let (mut runtime, fake) = running_playback_fixture();
    runtime.update(|_, tx| tx.scroll_to_bottom_instant("transcript"));
    settle_frames(&mut runtime, 4);
    let bottom = bottom_visible_row(&runtime);
    click_row(&mut runtime, &bottom);
    let _ = take_commands(&fake);
    settle_frames(&mut runtime, 30);
    runtime_press(&mut runtime, Key::Up);
    settle_frames(&mut runtime, 30);
    assert_eq!(runtime.scroll_pinned("transcript"), Some(true));
    let (_, max_before) = transcript_scroll(&runtime);
    bump_rows(&mut runtime, 2);
    settle_frames(&mut runtime, 30);
    let (offset, max_after) = transcript_scroll(&runtime);
    assert!(max_after > max_before + 5.0);
    assert!((offset - max_after).abs() <= 1.0);

    for observed in [
        Observed::Ended,
        Observed::Unplayable(Unplayable::Failed("boom".to_owned())),
    ] {
        let (mut runtime, fake) = running_playback_fixture();
        runtime.update(|_, tx| tx.scroll_to_bottom_instant("transcript"));
        settle_frames(&mut runtime, 4);
        let bottom = bottom_visible_row(&runtime);
        click_row(&mut runtime, &bottom);
        let _ = take_commands(&fake);
        settle_frames(&mut runtime, 30);
        fake.borrow_mut().state = Some(observed);
        settle_frames(&mut runtime, 30);
        assert!(!runtime.state.listening.is_playing());
        assert_eq!(runtime.scroll_pinned("transcript"), Some(true));
        let (_, max_before) = transcript_scroll(&runtime);
        bump_rows(&mut runtime, 2);
        settle_frames(&mut runtime, 30);
        let (offset, max_after) = transcript_scroll(&runtime);
        assert!(max_after > max_before + 5.0);
        assert!((offset - max_after).abs() <= 1.0);
    }
}

#[test]
fn starting_playback_during_wheel_ease_ends_it_and_keeps_following() {
    let (mut runtime, fake) = playback_fixture();
    let row3 = row_in_region(&runtime, 3);
    runtime.update(|state, _| state.selected = Some(rid(row3.id)));
    let (before_wheel, _) = transcript_scroll(&runtime);
    runtime.wheel_event(
        rune::WheelEvent::new(0.0, -100.0)
            .at(500.0, 400.0)
            .notch(true),
    );
    settle_frames(&mut runtime, 1);
    let (easing, _) = transcript_scroll(&runtime);
    assert!(easing > before_wheel + 0.5, "wheel did not ease");
    runtime_press(&mut runtime, Key::Enter);
    assert!(runtime.state.listening.is_playing());
    settle_frames(&mut runtime, 2);
    let (stopped, _) = transcript_scroll(&runtime);
    settle_frames(&mut runtime, 30);
    let (later, _) = transcript_scroll(&runtime);
    assert!(
        (later - stopped).abs() <= 2.0,
        "wheel ease kept going after playback started: {stopped:.2} -> {later:.2}"
    );
    let far = row_in_region(&runtime, 25);
    move_clock(&mut runtime, &fake, far.span.start().after(1_000));
    settle_frames(&mut runtime, 90);
    assert_centered(&runtime, far.id);
}

fn following_at_the_end() -> (rune::Runtime<UiState>, Rc<RefCell<FakeAudioState>>) {
    let (mut runtime, fake) = running_playback_fixture();
    let near = row_in_region(&runtime, 3);
    click_row(&mut runtime, &near);
    let last = runtime
        .state
        .transcript()
        .rows()
        .iter()
        .max_by_key(|row| row.span.start())
        .cloned()
        .expect("last row");
    move_clock(&mut runtime, &fake, last.span.start().after(1_000));
    settle_frames(&mut runtime, 120);
    let (offset, max) = transcript_scroll(&runtime);
    assert!((offset - max).abs() <= 0.5, "not at the end");
    assert_eq!(runtime.scroll_pinned("transcript"), Some(false));
    (runtime, fake)
}

#[test]
fn a_wheel_notch_up_from_the_end_moves_the_list_while_following() {
    let (mut runtime, _fake) = following_at_the_end();
    let (before, _) = transcript_scroll(&runtime);
    let notch = |lines| {
        rune::WheelEvent::new(0.0, lines)
            .at(500.0, 400.0)
            .notch(true)
    };
    runtime.wheel_event(notch(100.0));
    for _ in 0..240 {
        runtime.frame(1.0 / 240.0);
    }
    let (after, _) = transcript_scroll(&runtime);
    assert!(before - after > 50.0, "notch lost: {before} -> {after}");

    runtime.wheel_event(notch(-300.0));
    settle_frames(&mut runtime, 60);
    assert_eq!(runtime.scroll_pinned("transcript"), Some(true));
}

#[test]
fn an_arrow_at_the_end_brings_a_far_selection_into_view_while_following() {
    let (mut runtime, _fake) = following_at_the_end();
    runtime_press(&mut runtime, Key::Down);
    settle_frames(&mut runtime, 120);
    let selected = runtime.state.selected.expect("selected row");
    let selected_key = row_key_of(selected).expect("recognised row");
    assert_eq!(selected_key.region, 4);
    let row = element(&runtime, &row_widget_key(selected))
        .expect("selected row mounted")
        .rect;
    let list = element(&runtime, "transcript").expect("transcript").rect;
    assert!(row[1] >= list[1] - 1.0 && row[1] + row[3] <= list[1] + list[3] + 1.0);
}

#[test]
fn a_wheel_notch_wins_over_a_row_change_in_the_same_frame() {
    let (mut runtime, fake) = playback_fixture();
    click_row_in_region(&mut runtime, &fake, 0);
    let row25 = row_in_region(&runtime, 25);
    move_clock(&mut runtime, &fake, row25.span.start().after(1_000));
    settle_frames(&mut runtime, 90);
    assert_centered(&runtime, row25.id);
    let (before, _) = transcript_scroll(&runtime);

    let far = row_in_region(&runtime, 35);
    runtime.wheel_event(
        rune::WheelEvent::new(0.0, 100.0)
            .at(500.0, 400.0)
            .notch(true),
    );
    set_fake_clock(&fake, far.span.start().after(1_000));
    settle_frames(&mut runtime, 90);
    let (after, _) = transcript_scroll(&runtime);
    assert!(before - after > 50.0, "notch lost: {before} -> {after}");
}

#[test]
fn scrolling_up_as_the_recording_ends_keeps_the_new_place() {
    for (notch, points) in [(false, 20.0), (true, 100.0)] {
        let (mut runtime, fake) = following_at_the_end();
        let (before, _) = transcript_scroll(&runtime);
        runtime.wheel_event(
            rune::WheelEvent::new(0.0, points)
                .at(500.0, 400.0)
                .notch(notch),
        );
        fake.borrow_mut().state = Some(Observed::Ended);
        settle_frames(&mut runtime, 60);
        assert!(!runtime.state.listening.is_playing());
        let (after, _) = transcript_scroll(&runtime);
        assert!(before - after > 15.0, "notch={notch}: {before} -> {after}");
    }
}

#[test]
fn resuming_on_a_hidden_row_at_the_end_is_not_pulled_by_new_rows() {
    let (mut runtime, fake) = running_playback_fixture();
    let hidden = click_row_in_region(&mut runtime, &fake, 0);
    assert!(matches!(hidden.speaker, RowSpeaker::Single(1)));
    runtime_press(&mut runtime, Key::Text("p".into()));
    runtime.update(|state, _| state.toggle_speaker(2));
    settle_frames(&mut runtime, 4);
    runtime.update(|_, tx| tx.scroll_to_bottom_instant("transcript"));
    settle_frames(&mut runtime, 4);
    assert_eq!(runtime.scroll_pinned("transcript"), Some(true));
    runtime_press(&mut runtime, Key::Text("p".into()));
    settle_frames(&mut runtime, 30);
    assert!(runtime.state.listening.is_playing());
    assert_eq!(runtime.state.heard, None);

    let (before, max_before) = transcript_scroll(&runtime);
    runtime.update(|state, _| append_speaker_turns(state, &[2, 2, 2]));
    settle_frames(&mut runtime, 30);
    let (after, max_after) = transcript_scroll(&runtime);
    assert!(max_after > max_before + 5.0, "no new rows shown");
    assert!((after - before).abs() <= 1.0, "pulled: {before} -> {after}");
}

#[test]
fn playing_from_the_beginning_forgets_the_pressed_row_but_resuming_keeps_it() {
    let (mut runtime, fake) = same_start_fixture();
    let t = theme_tokens(&runtime);
    let at = SamplePos::new(33_000);
    click_row_in_region(&mut runtime, &fake, 1);
    move_clock(&mut runtime, &fake, at);
    runtime_press(&mut runtime, Key::Text("p".into()));
    settle_frames(&mut runtime, 4);
    runtime_press(&mut runtime, Key::Text("p".into()));
    move_clock(&mut runtime, &fake, at);
    let runs = body_runs(&mut runtime);
    assert_eq!(color_at(&runs, "row-1-0", 0), color(t.ink_primary));

    fake.borrow_mut().state = Some(Observed::Ended);
    settle_frames(&mut runtime, 4);
    assert_eq!(runtime.state.listening.transport(), &Transport::Stopped);
    fake.borrow_mut().state = None;
    runtime_press(&mut runtime, Key::Text("p".into()));
    move_clock(&mut runtime, &fake, at);
    assert!(runtime.state.listening.is_playing());
    let runs = body_runs(&mut runtime);
    assert_eq!(color_at(&runs, "row-0-0", 0), color(t.ink_primary));
    assert_eq!(color_at(&runs, "row-1-0", 0), color(t.ink_muted));
}

#[test]
fn page_up_wins_over_a_row_change_in_the_same_frame() {
    let (mut runtime, fake) = playback_fixture();
    click_row_in_region(&mut runtime, &fake, 0);
    let row25 = row_in_region(&runtime, 25);
    move_clock(&mut runtime, &fake, row25.span.start().after(1_000));
    settle_frames(&mut runtime, 90);
    let (before, _) = transcript_scroll(&runtime);

    let next = row_in_region(&runtime, 26);
    runtime.key(KeyEvent {
        key: Key::PageUp,
        mods: rune::Mods::default(),
    });
    set_fake_clock(&fake, next.span.start().after(1_000));
    settle_frames(&mut runtime, 90);
    let (after, _) = transcript_scroll(&runtime);
    assert!(before - after > 200.0, "page lost: {before} -> {after}");
}

#[test]
fn a_rebuilt_list_does_not_pull_while_the_heard_row_is_hidden() {
    thread_local! {
        static REPLAYED: std::cell::Cell<Option<TranscriptProjection>> =
            const { std::cell::Cell::new(None) };
    }
    let (mut runtime, fake) = running_playback_fixture();
    click_row_in_region(&mut runtime, &fake, 0);
    runtime.update(|state, _| state.toggle_speaker(2));
    settle_frames(&mut runtime, 30);
    assert_eq!(runtime.state.heard, None);

    let rows = runtime.state.read.clone();
    runtime.update(|state, _| state.restart_transcript(Mode::Diarized));
    settle_frames(&mut runtime, 60);
    assert!(
        element(&runtime, "filter-empty").is_some(),
        "list still shown"
    );
    assert!(
        element(&runtime, "transcript").is_none(),
        "list still mounted"
    );
    // Replayed rows arrive inside the poll, before the list is laid out again.
    REPLAYED.set(Some(rows));
    runtime.poll = Some(|state, clock, tx| {
        let replayed = REPLAYED.take();
        let changed = replayed.is_some();
        if let Some(rows) = replayed {
            state.read = rows;
            state.refresh_shown();
            state.rows_version = state.rows_version.wrapping_add(1);
        }
        poll(state, clock, tx) || changed
    });
    settle_frames(&mut runtime, 30);
    assert!(runtime.state.listening.is_playing());
    assert_eq!(runtime.state.heard, None);

    let (before, max_before) = transcript_scroll(&runtime);
    runtime.update(|state, _| append_speaker_turns(state, &[2, 2, 2]));
    settle_frames(&mut runtime, 30);
    let (after, max_after) = transcript_scroll(&runtime);
    assert!(max_after > max_before + 5.0, "no new rows shown");
    assert!((after - before).abs() <= 1.0, "pulled: {before} -> {after}");
}

#[test]
fn a_sideways_wheel_turn_keeps_following() {
    let (mut runtime, fake) = playback_fixture();
    click_row_in_region(&mut runtime, &fake, 0);
    let mut turn = rune::WheelEvent::new(0.0, 100.0)
        .at(500.0, 400.0)
        .notch(true);
    turn.mods.shift = true;
    runtime.wheel_event(turn);
    settle_frames(&mut runtime, 30);
    let far = row_in_region(&runtime, 25);
    move_clock(&mut runtime, &fake, far.span.start().after(1_000));
    settle_frames(&mut runtime, 90);
    assert_centered(&runtime, far.id);
}

#[test]
fn a_diagonal_shift_wheel_turn_scrolls_and_ends_following() {
    let (mut runtime, fake) = playback_fixture();
    click_row_in_region(&mut runtime, &fake, 0);
    let row25 = row_in_region(&runtime, 25);
    move_clock(&mut runtime, &fake, row25.span.start().after(1_000));
    settle_frames(&mut runtime, 90);
    assert_centered(&runtime, row25.id);
    let (before, _) = transcript_scroll(&runtime);

    let mut turn = rune::WheelEvent::new(1.0, 100.0)
        .at(500.0, 400.0)
        .notch(true);
    turn.mods.shift = true;
    runtime.wheel_event(turn);
    let next = row_in_region(&runtime, 26);
    set_fake_clock(&fake, next.span.start().after(1_000));
    settle_frames(&mut runtime, 90);
    assert!(runtime.state.listening.is_playing());
    let (after, _) = transcript_scroll(&runtime);
    assert!(before - after > 50.0, "notch lost: {before} -> {after}");
    assert_eq!(runtime.state.following, Following::Off);
}

#[test]
fn a_second_wheel_notch_over_the_toolbar_within_100_ms_does_not_move_the_list() {
    let notch = |dy| rune::WheelEvent::new(0.0, dy).at(500.0, 400.0).notch(true);
    let (mut single, _) = playback_fixture();
    single.wheel_event(notch(-100.0));
    settle_frames(&mut single, 60);
    let (one_notch, _) = transcript_scroll(&single);
    assert!(one_notch > 50.0, "first notch did not move: {one_notch}");

    let (mut runtime, _) = playback_fixture();
    let toolbar = element(&runtime, "toolbar").expect("toolbar").rect;
    let x = toolbar[0] + toolbar[2] * 0.5;
    let y = toolbar[1] + toolbar[3] * 0.5;
    runtime.wheel_event(notch(-100.0));
    runtime.frame(1.0 / 60.0);
    runtime.pointer_move(x, y);
    runtime.frame(1.0 / 60.0);
    runtime.wheel_event(rune::WheelEvent::new(0.0, -100.0).at(x, y).notch(true));
    settle_frames(&mut runtime, 60);
    let (after, _) = transcript_scroll(&runtime);
    assert!(
        (after - one_notch).abs() <= 2.0,
        "second notch over the toolbar moved the list: one={one_notch:.2} after={after:.2}"
    );
}

#[test]
fn a_second_wheel_notch_over_the_speaker_list_within_100_ms_scrolls_the_list() {
    let add_speakers = |runtime: &mut rune::Runtime<UiState>| {
        runtime.update(|state, _| {
            append_speaker_turns(state, &[4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15]);
        });
        settle_frames(runtime, 4);
        assert!(speakers_present(runtime.state.transcript().rows()).len() > 8);
    };
    let notch = |dy| rune::WheelEvent::new(0.0, dy).at(500.0, 400.0).notch(true);
    let (mut single, _) = playback_fixture();
    add_speakers(&mut single);
    single.wheel_event(notch(-100.0));
    settle_frames(&mut single, 60);
    let (one_notch, _) = transcript_scroll(&single);
    assert!(one_notch > 50.0, "first notch did not move: {one_notch}");

    let (mut runtime, _) = playback_fixture();
    add_speakers(&mut runtime);
    runtime.wheel_event(notch(-100.0));
    runtime.frame(1.0 / 60.0);
    let trigger = element(&runtime, "filter-trigger")
        .expect("filter trigger")
        .rect;
    let tx = trigger[0] + trigger[2] * 0.5;
    let ty = trigger[1] + trigger[3] * 0.5;
    runtime.pointer_move(tx, ty);
    runtime.pointer_down(tx, ty);
    runtime.pointer_up(tx, ty);
    runtime.frame(1.0 / 60.0);
    runtime.frame(1.0 / 60.0);
    let list = element(&runtime, "filter-list").expect("filter list").rect;
    let x = list[0] + list[2] * 0.5;
    let y = list[1] + list[3] * 0.5;
    runtime.pointer_move(x, y);
    runtime.frame(1.0 / 60.0);
    runtime.wheel_event(rune::WheelEvent::new(0.0, -100.0).at(x, y).notch(true));
    settle_frames(&mut runtime, 60);
    let (filter_offset, filter_max) = named_scroll(&runtime, "filter-options");
    assert!(
        filter_max > 0.0,
        "speaker list cannot scroll: max={filter_max}"
    );
    assert!(
        filter_offset > 50.0,
        "second notch over the speaker list did not scroll it: offset={filter_offset:.2}"
    );
    let (after, _) = transcript_scroll(&runtime);
    assert!(
        (after - one_notch).abs() <= 2.0,
        "second notch over the speaker list moved the transcript: one={one_notch:.2} after={after:.2}"
    );
}

#[test]
fn idle_after_playing_requests_no_wake() {
    let (mut runtime, fake) = playback_fixture();
    settle_frames(&mut runtime, 4);
    let idle = runtime.wake_deadline();
    assert_eq!(idle, None);
    click_row_in_region(&mut runtime, &fake, 0);
    settle_frames(&mut runtime, 4);
    assert!(runtime.wake_deadline().is_some());
    fake.borrow_mut().state = Some(Observed::Ended);
    settle_frames(&mut runtime, 4);
    assert_eq!(runtime.state.listening.transport(), &Transport::Stopped);
    assert_eq!(runtime.wake_deadline(), idle);
}
