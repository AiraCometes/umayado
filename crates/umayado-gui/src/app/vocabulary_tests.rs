use std::path::Path;

use rune::{Ime, Key, KeyEvent, Mods, Runtime};
use umayado_sessions::Library;
use umayado_ui_model::vocabulary::Vocabulary;

use super::*;

fn settle(runtime: &mut Runtime<UiState>, frames: usize) {
    for _ in 0..frames {
        runtime.frame(1.0 / 60.0);
    }
}

fn open_vocabulary(root: &Path) -> Runtime<UiState> {
    let spec = rune::AppSpec::without_init("test", (1000.0, 700.0), view);
    let handle = rune::App::new(spec).handle();
    let state = UiState::with_sessions(
        handle,
        host_for(true),
        None,
        false,
        None,
        SessionsOrigin::At(root.to_path_buf()),
    );
    let mut runtime = Runtime::new(state, view, (1000.0, 700.0), rune::Env::new(true, 1.0));
    runtime.poll = Some(poll);
    runtime.on_key = Some(on_key);
    runtime.update(|state, _| {
        state.set_screen(ActiveScreen::Settings(SettingsSection::Vocabulary));
    });
    settle(&mut runtime, 4);
    runtime
}

fn element(runtime: &Runtime<UiState>, key: &str) -> Option<rune::ElementInfo> {
    runtime
        .elements()
        .into_iter()
        .find(|element| element.key.as_deref() == Some(key) && !element.exiting)
}

fn click(runtime: &mut Runtime<UiState>, key: &str) {
    runtime.click(key);
    settle(runtime, 4);
}

fn press_plain(runtime: &mut Runtime<UiState>, key: Key) {
    runtime.key(KeyEvent {
        key,
        mods: Mods::default(),
    });
    settle(runtime, 4);
}

fn row_id(runtime: &Runtime<UiState>, index: usize) -> u64 {
    runtime
        .state
        .vocabulary_rows
        .get(index)
        .expect("vocabulary row")
        .id
}

fn row_index_by_text(runtime: &Runtime<UiState>, text: &str) -> usize {
    runtime
        .state
        .vocabulary_edits
        .iter()
        .position(|edit| edit.text == text)
        .expect("vocabulary edit")
}

fn click_row_term(runtime: &mut Runtime<UiState>, index: usize) {
    let key = format!("vocabulary-term-{}", row_id(runtime, index));
    click(runtime, &key);
}

fn click_row_remove(runtime: &mut Runtime<UiState>, index: usize) {
    let key = format!("vocabulary-remove-{}", row_id(runtime, index));
    click(runtime, &key);
}

pub(super) fn vocabulary_lines(vocabulary: &Vocabulary) -> Vec<String> {
    vocabulary
        .terms()
        .iter()
        .map(|term| term.encode_line())
        .collect()
}

#[test]
fn vocabulary_save_failure_keeps_add_draft_and_retries_after_recovery() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let library = Library::open(&root).unwrap();
    library
        .save_vocabulary(&Vocabulary::decode("既存=キゾン").unwrap())
        .unwrap();
    let path = library.vocabulary_path();
    let before = std::fs::read(&path).unwrap();
    std::fs::create_dir(root.join("vocabulary.tmp")).unwrap();
    let mut runtime = open_vocabulary(&root);
    click(&mut runtime, "vocabulary-add-input");
    runtime.update(|state, _| {
        state.vocabulary_add_edit.replace_text("追加=ツイカ");
    });
    press_plain(&mut runtime, Key::Enter);
    assert!(element(&runtime, "vocabulary-error").is_some());
    assert!(
        runtime
            .state
            .vocabulary_error
            .as_deref()
            .is_some_and(|error| error.starts_with("用語を保存できませんでした"))
    );
    assert_eq!(runtime.state.vocabulary_add_edit.text, "追加=ツイカ");
    assert_eq!(
        vocabulary_lines(runtime.state.sessions.vocabulary()),
        ["既存=キゾン"]
    );
    assert_eq!(std::fs::read(&path).unwrap(), before);
    std::fs::remove_dir(root.join("vocabulary.tmp")).unwrap();
    press_plain(&mut runtime, Key::Enter);
    assert!(element(&runtime, "vocabulary-error").is_none());
    assert_eq!(runtime.state.vocabulary_add_edit.text, "");
    assert_eq!(
        vocabulary_lines(runtime.state.sessions.vocabulary()),
        ["既存=キゾン", "追加=ツイカ"]
    );
    let reopened = Library::open(&root).unwrap();
    assert_eq!(
        vocabulary_lines(&reopened.load_vocabulary().unwrap().vocabulary),
        ["既存=キゾン", "追加=ツイカ"]
    );
}

#[test]
fn vocabulary_save_failure_keeps_edited_row_and_retries_after_recovery() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let library = Library::open(&root).unwrap();
    library
        .save_vocabulary(&Vocabulary::decode("用語=ヨウゴ").unwrap())
        .unwrap();
    let path = library.vocabulary_path();
    let before = std::fs::read(&path).unwrap();
    std::fs::create_dir(root.join("vocabulary.tmp")).unwrap();
    let mut runtime = open_vocabulary(&root);
    click_row_term(&mut runtime, 0);
    runtime.update(|state, _| {
        state.vocabulary_edits[0].replace_text("用語=ヨウゴ2");
    });
    press_plain(&mut runtime, Key::Enter);
    assert!(element(&runtime, "vocabulary-error").is_some());
    assert_eq!(runtime.state.vocabulary_edits[0].text, "用語=ヨウゴ2");
    assert_eq!(
        vocabulary_lines(runtime.state.sessions.vocabulary()),
        ["用語=ヨウゴ"]
    );
    assert_eq!(std::fs::read(&path).unwrap(), before);
    std::fs::remove_dir(root.join("vocabulary.tmp")).unwrap();
    press_plain(&mut runtime, Key::Enter);
    assert!(element(&runtime, "vocabulary-error").is_none());
    assert_eq!(runtime.state.vocabulary_edits[0].text, "用語=ヨウゴ2");
    assert_eq!(
        vocabulary_lines(runtime.state.sessions.vocabulary()),
        ["用語=ヨウゴ2"]
    );
    let reopened = Library::open(&root).unwrap();
    assert_eq!(
        vocabulary_lines(&reopened.load_vocabulary().unwrap().vocabulary),
        ["用語=ヨウゴ2"]
    );
}

#[test]
fn vocabulary_settings_adds_edits_removes_and_clears_errors() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let mut runtime = open_vocabulary(&root);
    assert!(element(&runtime, "settings-nav-vocabulary").is_some());
    assert!(element(&runtime, "vocabulary-help").is_some());
    assert!(element(&runtime, "vocabulary-add-input").is_some());
    assert!(element(&runtime, "vocabulary-empty").is_some());

    click(&mut runtime, "vocabulary-add-input");
    runtime.update(|state, _| {
        state
            .vocabulary_add_edit
            .replace_text("光の玉=ヒカリノタマ,ヒカリ");
    });
    click(&mut runtime, "vocabulary-add-button");
    let expected = Vocabulary::decode("光の玉=ヒカリノタマ,ヒカリ").unwrap();
    assert_eq!(runtime.state.sessions.vocabulary(), &expected);
    assert_eq!(
        Library::open(&root)
            .unwrap()
            .load_vocabulary()
            .unwrap()
            .vocabulary,
        expected
    );
    let term_key = format!("vocabulary-term-{}", row_id(&runtime, 0));
    assert!(element(&runtime, &term_key).is_some());

    click(&mut runtime, &term_key);
    runtime.update(|state, _| {
        state.vocabulary_edits[0].replace_text("光の玉=ヒカリノタマ");
    });
    press_plain(&mut runtime, Key::Enter);
    let edited = Vocabulary::decode("光の玉=ヒカリノタマ").unwrap();
    assert_eq!(runtime.state.sessions.vocabulary(), &edited);
    assert_eq!(
        Library::open(&root)
            .unwrap()
            .load_vocabulary()
            .unwrap()
            .vocabulary,
        edited
    );

    click(&mut runtime, "vocabulary-add-input");
    runtime.update(|state, _| {
        state.vocabulary_add_edit.replace_text("A=");
    });
    press_plain(&mut runtime, Key::Enter);
    assert!(element(&runtime, "vocabulary-error").is_some());
    assert_eq!(runtime.state.sessions.vocabulary(), &edited);
    click(&mut runtime, "vocabulary-clear-error");
    assert!(element(&runtime, "vocabulary-error").is_none());
    assert_eq!(runtime.state.vocabulary_error, None);

    click_row_remove(&mut runtime, 0);
    assert!(runtime.state.sessions.vocabulary().is_empty());
    assert!(
        Library::open(&root)
            .unwrap()
            .load_vocabulary()
            .unwrap()
            .vocabulary
            .is_empty()
    );
    assert!(element(&runtime, "vocabulary-empty").is_some());
}

#[test]
fn vocabulary_input_guards_ime_and_persists_japanese() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let mut runtime = open_vocabulary(&root);
    click(&mut runtime, "vocabulary-add-input");
    runtime.update(|state, _| {
        state.vocabulary_add_edit.replace_text("入力中");
    });
    runtime.ime(Ime::Preedit(
        "へんかん".to_owned(),
        Some((0, 12)),
        Vec::new(),
    ));
    settle(&mut runtime, 2);
    assert!(runtime.state.vocabulary_add_edit.is_composing());
    press_plain(&mut runtime, Key::Enter);
    assert!(
        runtime.state.sessions.vocabulary().is_empty(),
        "IME confirm committed the vocabulary input"
    );
    runtime.ime(Ime::Preedit(String::new(), None, Vec::new()));
    settle(&mut runtime, 2);
    runtime.update(|state, _| {
        state.vocabulary_add_edit.replace_text("Wi-Fi=ワイファイ");
    });
    press_plain(&mut runtime, Key::Enter);
    let expected = Vocabulary::decode("Wi-Fi=ワイファイ").unwrap();
    assert_eq!(runtime.state.sessions.vocabulary(), &expected);
    assert_eq!(
        Library::open(&root)
            .unwrap()
            .load_vocabulary()
            .unwrap()
            .vocabulary,
        expected
    );

    click_row_term(&mut runtime, 0);
    runtime.update(|state, _| {
        state.vocabulary_edits[0].replace_text("Wi-Fi=ワイファイ,ワイフィ");
    });
    press_plain(&mut runtime, Key::Enter);
    let edited = Vocabulary::decode("Wi-Fi=ワイファイ,ワイフィ").unwrap();
    assert_eq!(runtime.state.sessions.vocabulary(), &edited);
}

#[test]
fn vocabulary_recovers_after_a_transient_startup_read_failure() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let library = Library::open(&root).unwrap();
    let good = Vocabulary::decode("既存=キゾン").unwrap();
    library.save_vocabulary(&good).unwrap();
    let path = library.vocabulary_path();
    let backup = temp.path().join("vocabulary.backup");
    std::fs::rename(&path, &backup).unwrap();
    std::fs::create_dir(&path).unwrap();
    let mut runtime = open_vocabulary(&root);
    assert!(runtime.state.sessions.vocabulary().is_empty());
    std::fs::remove_dir(&path).unwrap();
    std::fs::rename(&backup, &path).unwrap();

    click(&mut runtime, "vocabulary-add-input");
    runtime.update(|state, _| {
        state.vocabulary_add_edit.replace_text("新規=シンキ");
    });
    click(&mut runtime, "vocabulary-add-button");
    let expected = Vocabulary::decode("既存=キゾン\n新規=シンキ").unwrap();
    assert_eq!(runtime.state.sessions.vocabulary(), &expected);
    assert_eq!(
        Library::open(&root)
            .unwrap()
            .load_vocabulary()
            .unwrap()
            .vocabulary,
        expected
    );
    assert!(
        element(
            &runtime,
            &format!("vocabulary-term-{}", row_id(&runtime, 0))
        )
        .is_some()
    );
    assert!(
        element(
            &runtime,
            &format!("vocabulary-term-{}", row_id(&runtime, 1))
        )
        .is_some()
    );
}

#[test]
fn vocabulary_concurrent_sessions_merge_and_conflicts_keep_pending_edits() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let mut a = open_vocabulary(&root);
    let mut b = open_vocabulary(&root);
    click(&mut a, "vocabulary-add-input");
    a.update(|state, _| {
        state.vocabulary_add_edit.replace_text("A=エー");
    });
    click(&mut a, "vocabulary-add-button");
    click(&mut b, "vocabulary-add-input");
    b.update(|state, _| {
        state.vocabulary_add_edit.replace_text("B=ビー");
    });
    click(&mut b, "vocabulary-add-button");
    let both = Vocabulary::decode("A=エー\nB=ビー").unwrap();
    assert_eq!(b.state.sessions.vocabulary(), &both);
    assert_eq!(
        Library::open(&root)
            .unwrap()
            .load_vocabulary()
            .unwrap()
            .vocabulary,
        both
    );
    click(&mut a, "vocabulary-add-input");
    a.update(|state, _| {
        state.vocabulary_add_edit.replace_text("C=シー");
    });
    click(&mut a, "vocabulary-add-button");
    let all = Vocabulary::decode("A=エー\nB=ビー\nC=シー").unwrap();
    assert_eq!(a.state.sessions.vocabulary(), &all);
    assert_eq!(
        Library::open(&root)
            .unwrap()
            .load_vocabulary()
            .unwrap()
            .vocabulary,
        all
    );

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let library = Library::open(&root).unwrap();
    library
        .save_vocabulary(&Vocabulary::decode("用語").unwrap())
        .unwrap();
    let mut a = open_vocabulary(&root);
    let mut b = open_vocabulary(&root);
    click_row_term(&mut a, 0);
    a.update(|state, _| {
        state.vocabulary_edits[0].replace_text("用語=ヨウゴ");
    });
    press_plain(&mut a, Key::Enter);
    let edited_a = Vocabulary::decode("用語=ヨウゴ").unwrap();
    assert_eq!(a.state.sessions.vocabulary(), &edited_a);

    click_row_term(&mut b, 0);
    b.update(|state, _| {
        state.vocabulary_edits[0].replace_text("用語=ヨウゴ2");
    });
    press_plain(&mut b, Key::Enter);
    assert!(element(&b, "vocabulary-error").is_some());
    assert_eq!(b.state.sessions.vocabulary(), &edited_a);
    assert_eq!(b.state.vocabulary_edits[0].text, "用語=ヨウゴ2");
    assert_eq!(
        Library::open(&root)
            .unwrap()
            .load_vocabulary()
            .unwrap()
            .vocabulary,
        edited_a
    );
    press_plain(&mut b, Key::Enter);
    let edited_b = Vocabulary::decode("用語=ヨウゴ2").unwrap();
    assert_eq!(b.state.sessions.vocabulary(), &edited_b);
    assert_eq!(b.state.vocabulary_edits[0].text, "用語=ヨウゴ2");
    assert!(element(&b, "vocabulary-error").is_none());
    assert_eq!(
        Library::open(&root)
            .unwrap()
            .load_vocabulary()
            .unwrap()
            .vocabulary,
        edited_b
    );
}

#[test]
fn vocabulary_add_and_remove_preserve_invalid_pending_edits_and_error() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let mut runtime = open_vocabulary(&root);
    for text in ["A", "B"] {
        click(&mut runtime, "vocabulary-add-input");
        runtime.update(|state, _| {
            state.vocabulary_add_edit.replace_text(text);
        });
        click(&mut runtime, "vocabulary-add-button");
    }
    click_row_term(&mut runtime, 0);
    runtime.update(|state, _| {
        state.vocabulary_edits[0].replace_text("A=");
    });
    press_plain(&mut runtime, Key::Enter);
    assert!(element(&runtime, "vocabulary-error").is_some());

    click(&mut runtime, "vocabulary-add-input");
    runtime.update(|state, _| {
        state.vocabulary_add_edit.replace_text("C");
    });
    click(&mut runtime, "vocabulary-add-button");
    assert_eq!(
        runtime.state.sessions.vocabulary(),
        &Vocabulary::decode("A\nB\nC").unwrap()
    );
    assert_eq!(runtime.state.vocabulary_edits[0].text, "A=");
    assert!(runtime.state.vocabulary_error.is_some());
    assert!(element(&runtime, "vocabulary-error").is_some());

    click_row_remove(&mut runtime, 1);
    assert_eq!(
        runtime.state.sessions.vocabulary(),
        &Vocabulary::decode("A\nC").unwrap()
    );
    assert_eq!(runtime.state.vocabulary_edits.len(), 2);
    assert_eq!(runtime.state.vocabulary_edits[0].text, "A=");
    assert_eq!(runtime.state.vocabulary_edits[1].text, "C");
    assert!(runtime.state.vocabulary_error.is_some());
    assert!(element(&runtime, "vocabulary-error").is_some());
}

#[test]
fn vocabulary_rename_blur_then_delete_keeps_order_and_deletes_clicked_row() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let library = Library::open(&root).unwrap();
    library
        .save_vocabulary(&Vocabulary::decode("A\nC\nD").unwrap())
        .unwrap();
    let mut runtime = open_vocabulary(&root);
    click_row_term(&mut runtime, 0);
    runtime.update(|state, _| {
        state.vocabulary_edits[0].replace_text("B");
    });
    click_row_remove(&mut runtime, 1);
    let expected = Vocabulary::decode("B\nD").unwrap();
    assert_eq!(runtime.state.sessions.vocabulary(), &expected);
    assert_eq!(
        Library::open(&root)
            .unwrap()
            .load_vocabulary()
            .unwrap()
            .vocabulary,
        expected
    );
}

#[test]
fn vocabulary_conflict_blocks_implicit_blur_and_dismiss_save() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let library = Library::open(&root).unwrap();
    library
        .save_vocabulary(&Vocabulary::decode("用語").unwrap())
        .unwrap();
    let mut a = open_vocabulary(&root);
    let mut b = open_vocabulary(&root);
    click_row_term(&mut a, 0);
    a.update(|state, _| {
        state.vocabulary_edits[0].replace_text("用語=ヨウゴ");
    });
    press_plain(&mut a, Key::Enter);
    let edited_a = Vocabulary::decode("用語=ヨウゴ").unwrap();
    click_row_term(&mut b, 0);
    b.update(|state, _| {
        state.vocabulary_edits[0].replace_text("用語=ヨウゴ2");
    });
    press_plain(&mut b, Key::Enter);
    assert_eq!(b.state.sessions.vocabulary(), &edited_a);
    assert_eq!(b.state.vocabulary_edits[0].text, "用語=ヨウゴ2");
    let error = b.state.vocabulary_error.clone().expect("conflict error");
    assert!(error.contains("用語=ヨウゴ"), "{error}");
    assert_eq!(
        Library::open(&root)
            .unwrap()
            .load_vocabulary()
            .unwrap()
            .vocabulary,
        edited_a
    );

    click(&mut b, "vocabulary-add-input");
    assert_eq!(
        Library::open(&root)
            .unwrap()
            .load_vocabulary()
            .unwrap()
            .vocabulary,
        edited_a
    );
    assert_eq!(b.state.vocabulary_edits[0].text, "用語=ヨウゴ2");
    assert!(element(&b, "vocabulary-error").is_some());

    click_row_term(&mut b, 0);
    click(&mut b, "vocabulary-clear-error");
    assert_eq!(
        Library::open(&root)
            .unwrap()
            .load_vocabulary()
            .unwrap()
            .vocabulary,
        edited_a
    );
    assert_eq!(b.state.vocabulary_edits[0].text, "用語=ヨウゴ2");
    click_row_term(&mut b, 0);
    click(&mut b, "vocabulary-add-input");
    assert_eq!(
        Library::open(&root)
            .unwrap()
            .load_vocabulary()
            .unwrap()
            .vocabulary,
        edited_a
    );
    assert_eq!(b.state.vocabulary_edits[0].text, "用語=ヨウゴ2");
    assert!(element(&b, "vocabulary-error").is_some());

    click_row_term(&mut b, 0);
    press_plain(&mut b, Key::Enter);
    let edited_b = Vocabulary::decode("用語=ヨウゴ2").unwrap();
    assert_eq!(b.state.sessions.vocabulary(), &edited_b);
    assert_eq!(
        Library::open(&root)
            .unwrap()
            .load_vocabulary()
            .unwrap()
            .vocabulary,
        edited_b
    );
}

#[test]
fn vocabulary_remote_remove_preserves_pending_valid_and_invalid_drafts() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let library = Library::open(&root).unwrap();
    library
        .save_vocabulary(&Vocabulary::decode("A\nB").unwrap())
        .unwrap();
    let mut local = open_vocabulary(&root);
    click_row_term(&mut local, 0);
    local.update(|state, _| {
        state.vocabulary_edits[0].replace_text("A=エー");
        state.vocabulary_edits[1].replace_text("B=");
    });
    let remote = Library::open(&root).unwrap();
    remote.load_vocabulary().unwrap();
    remote
        .save_vocabulary(&Vocabulary::decode("B").unwrap())
        .unwrap();

    click(&mut local, "vocabulary-add-input");
    local.update(|state, _| {
        state.vocabulary_add_edit.replace_text("C");
    });
    click(&mut local, "vocabulary-add-button");
    assert_eq!(
        local.state.sessions.vocabulary(),
        &Vocabulary::decode("B\nC").unwrap()
    );
    let drafts: Vec<&str> = local
        .state
        .vocabulary_edits
        .iter()
        .map(|edit| edit.text.as_str())
        .collect();
    assert!(drafts.contains(&"A=エー"), "{drafts:?}");
    assert!(drafts.contains(&"B="), "{drafts:?}");
    assert!(element(&local, "vocabulary-error").is_some());
    let _ = &library;
}

#[test]
fn vocabulary_escape_resets_only_active_row() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let library = Library::open(&root).unwrap();
    library
        .save_vocabulary(&Vocabulary::decode("A\nB").unwrap())
        .unwrap();
    let mut runtime = open_vocabulary(&root);
    click_row_term(&mut runtime, 0);
    runtime.update(|state, _| {
        state.vocabulary_edits[0].replace_text("A=エー");
        state.vocabulary_edits[1].replace_text("B=ビー");
    });
    press_plain(&mut runtime, Key::Escape);
    assert_eq!(runtime.state.vocabulary_edits[0].text, "A");
    assert_eq!(runtime.state.vocabulary_edits[1].text, "B=ビー");
}

#[test]
fn vocabulary_pointer_blur_delete_targets_the_pressed_row() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let library = Library::open(&root).unwrap();
    library
        .save_vocabulary(&Vocabulary::decode("A\nB").unwrap())
        .unwrap();
    let mut local = open_vocabulary(&root);
    click_row_term(&mut local, 0);
    local.update(|state, _| {
        state.vocabulary_edits[0].replace_text("A=エー");
    });
    let remote = Library::open(&root).unwrap();
    remote.load_vocabulary().unwrap();
    remote
        .save_vocabulary(&Vocabulary::decode("B").unwrap())
        .unwrap();
    let remove_key = format!("vocabulary-remove-{}", row_id(&local, 1));
    let (x, y) = local.find(&remove_key).unwrap();
    local.pointer_down(x, y);
    settle(&mut local, 2);
    local.pointer_up(x, y);
    settle(&mut local, 4);
    assert_eq!(local.state.sessions.vocabulary(), &Vocabulary::new());
    assert!(
        Library::open(&root)
            .unwrap()
            .load_vocabulary()
            .unwrap()
            .vocabulary
            .is_empty()
    );
    let drafts: Vec<&str> = local
        .state
        .vocabulary_edits
        .iter()
        .map(|edit| edit.text.as_str())
        .collect();
    assert!(drafts.contains(&"A=エー"), "{drafts:?}");
}

#[test]
fn vocabulary_orphan_draft_is_recoverable_with_explicit_enter() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let library = Library::open(&root).unwrap();
    library
        .save_vocabulary(&Vocabulary::decode("A\nB").unwrap())
        .unwrap();
    let mut local = open_vocabulary(&root);
    click_row_term(&mut local, 0);
    local.update(|state, _| {
        state.vocabulary_edits[0].replace_text("A=エー");
    });
    let remote = Library::open(&root).unwrap();
    remote.load_vocabulary().unwrap();
    remote
        .save_vocabulary(&Vocabulary::decode("B").unwrap())
        .unwrap();
    click(&mut local, "vocabulary-add-input");
    local.update(|state, _| {
        state.vocabulary_add_edit.replace_text("C");
    });
    click(&mut local, "vocabulary-add-button");
    let orphan_index = local
        .state
        .vocabulary_edits
        .iter()
        .position(|edit| edit.text == "A=エー")
        .unwrap();
    let orphan_id = row_id(&local, orphan_index);
    click(&mut local, &format!("vocabulary-term-{orphan_id}"));
    press_plain(&mut local, Key::Enter);
    let expected = Vocabulary::decode("B\nC\nA=エー").unwrap();
    assert_eq!(local.state.sessions.vocabulary(), &expected);
    assert_eq!(
        Library::open(&root)
            .unwrap()
            .load_vocabulary()
            .unwrap()
            .vocabulary,
        expected
    );
}

#[test]
fn vocabulary_remote_rename_preserves_valid_and_invalid_drafts() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let library = Library::open(&root).unwrap();
    library
        .save_vocabulary(&Vocabulary::decode("A").unwrap())
        .unwrap();
    let mut local = open_vocabulary(&root);
    click_row_term(&mut local, 0);
    local.update(|state, _| {
        state.vocabulary_edits[0].replace_text("A=エー");
    });
    let remote = Library::open(&root).unwrap();
    remote.load_vocabulary().unwrap();
    remote
        .save_vocabulary(&Vocabulary::decode("B").unwrap())
        .unwrap();
    click(&mut local, "vocabulary-add-input");
    local.update(|state, _| {
        state.vocabulary_add_edit.replace_text("C");
    });
    click(&mut local, "vocabulary-add-button");
    assert_eq!(
        local.state.sessions.vocabulary(),
        &Vocabulary::decode("B\nC").unwrap()
    );
    let drafts: Vec<&str> = local
        .state
        .vocabulary_edits
        .iter()
        .map(|edit| edit.text.as_str())
        .collect();
    assert!(drafts.contains(&"A=エー"), "{drafts:?}");
    assert!(element(&local, "vocabulary-error").is_some());

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let library = Library::open(&root).unwrap();
    library
        .save_vocabulary(&Vocabulary::decode("A").unwrap())
        .unwrap();
    let mut local = open_vocabulary(&root);
    click_row_term(&mut local, 0);
    local.update(|state, _| {
        state.vocabulary_edits[0].replace_text("A=");
    });
    let remote = Library::open(&root).unwrap();
    remote.load_vocabulary().unwrap();
    remote
        .save_vocabulary(&Vocabulary::decode("B").unwrap())
        .unwrap();
    click(&mut local, "vocabulary-add-input");
    local.update(|state, _| {
        state.vocabulary_add_edit.replace_text("C");
    });
    click(&mut local, "vocabulary-add-button");
    assert_eq!(
        local.state.sessions.vocabulary(),
        &Vocabulary::decode("B\nC").unwrap()
    );
    let draft_index = local
        .state
        .vocabulary_edits
        .iter()
        .position(|edit| edit.text == "A=")
        .unwrap();
    assert!(element(&local, "vocabulary-error").is_some());
    let draft_id = row_id(&local, draft_index);
    assert!(element(&local, &format!("vocabulary-term-{draft_id}")).is_some());
    local.update(|state, _| {
        state.vocabulary_edits[draft_index].replace_text("A=エー");
    });
    click(&mut local, &format!("vocabulary-term-{draft_id}"));
    press_plain(&mut local, Key::Enter);
    let expected = Vocabulary::decode("B\nC\nA=エー").unwrap();
    assert_eq!(local.state.sessions.vocabulary(), &expected);
    assert_eq!(
        Library::open(&root)
            .unwrap()
            .load_vocabulary()
            .unwrap()
            .vocabulary,
        expected
    );
}

#[test]
fn vocabulary_pointer_blur_keeps_focus_on_the_pressed_row() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let library = Library::open(&root).unwrap();
    library
        .save_vocabulary(&Vocabulary::decode("A\nB").unwrap())
        .unwrap();
    let mut local = open_vocabulary(&root);
    click_row_term(&mut local, 0);
    local.update(|state, _| {
        state.vocabulary_edits[0].replace_text("A=エー");
    });
    let remote = Library::open(&root).unwrap();
    remote.load_vocabulary().unwrap();
    remote
        .save_vocabulary(&Vocabulary::decode("B").unwrap())
        .unwrap();
    let term_key = format!("vocabulary-term-{}", row_id(&local, 1));
    let (x, y) = local.find(&term_key).unwrap();
    local.pointer_down(x, y);
    settle(&mut local, 2);
    local.pointer_up(x, y);
    settle(&mut local, 4);
    let focused = local
        .elements()
        .into_iter()
        .find(|item| item.focused)
        .and_then(|item| item.key);
    assert_eq!(focused.as_deref(), Some(term_key.as_str()));
}

#[test]
fn vocabulary_orphan_draft_rename_blocks_overwrite_and_shows_latest() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let library = Library::open(&root).unwrap();
    library
        .save_vocabulary(&Vocabulary::decode("A\nB=ビー").unwrap())
        .unwrap();
    let mut local = open_vocabulary(&root);
    click_row_term(&mut local, 0);
    local.update(|state, _| {
        state.vocabulary_edits[0].replace_text("A=エー");
    });
    let remote = Library::open(&root).unwrap();
    remote.load_vocabulary().unwrap();
    remote
        .save_vocabulary(&Vocabulary::decode("B=ビー").unwrap())
        .unwrap();
    click(&mut local, "vocabulary-add-input");
    local.update(|state, _| {
        state.vocabulary_add_edit.replace_text("C");
    });
    click(&mut local, "vocabulary-add-button");
    let orphan_index = row_index_by_text(&local, "A=エー");
    let orphan_id = row_id(&local, orphan_index);
    local.update(|state, _| {
        state.vocabulary_edits[orphan_index].replace_text("B");
    });
    click(&mut local, &format!("vocabulary-term-{orphan_id}"));
    press_plain(&mut local, Key::Enter);
    let expected = Vocabulary::decode("B=ビー\nC").unwrap();
    assert_eq!(local.state.sessions.vocabulary(), &expected);
    assert_eq!(
        Library::open(&root)
            .unwrap()
            .load_vocabulary()
            .unwrap()
            .vocabulary,
        expected
    );
    assert_eq!(local.state.vocabulary_edits[orphan_index].text, "B");
    let error = local
        .state
        .vocabulary_error
        .clone()
        .expect("conflict error");
    assert!(error.contains("B=ビー"), "{error}");
    assert!(element(&local, &format!("vocabulary-current-{orphan_id}")).is_some());
}

#[test]
fn vocabulary_stale_row_press_after_remove_does_not_delete_next_row() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let library = Library::open(&root).unwrap();
    library
        .save_vocabulary(&Vocabulary::decode("A\nB\nC").unwrap())
        .unwrap();
    let mut local = open_vocabulary(&root);
    let id_a = row_id(&local, 0);
    let id_b = row_id(&local, 1);
    let id_c = row_id(&local, 2);
    let (x, y) = local.find(&format!("vocabulary-remove-{id_b}")).unwrap();
    local.update(|state, _| state.remove_vocabulary_row(id_a));
    assert_eq!(row_id(&local, 0), id_b);
    assert_eq!(row_id(&local, 1), id_c);
    local.pointer_down(x, y);
    local.pointer_up(x, y);
    settle(&mut local, 4);
    let expected = Vocabulary::decode("C").unwrap();
    assert_eq!(local.state.sessions.vocabulary(), &expected);
    assert_eq!(
        Library::open(&root)
            .unwrap()
            .load_vocabulary()
            .unwrap()
            .vocabulary,
        expected
    );
    assert_eq!(row_id(&local, 0), id_c);
}

#[test]
fn vocabulary_unresolved_conflict_blocks_delete() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let library = Library::open(&root).unwrap();
    library
        .save_vocabulary(&Vocabulary::decode("A\nB").unwrap())
        .unwrap();
    let mut local = open_vocabulary(&root);
    click_row_term(&mut local, 0);
    local.update(|state, _| {
        state.vocabulary_edits[0].replace_text("A=エー");
    });
    let remote = Library::open(&root).unwrap();
    remote.load_vocabulary().unwrap();
    remote
        .save_vocabulary(&Vocabulary::decode("A=最新\nB").unwrap())
        .unwrap();
    let remove_key = format!("vocabulary-remove-{}", row_id(&local, 0));
    let (x, y) = local.find(&remove_key).unwrap();
    local.pointer_down(x, y);
    settle(&mut local, 2);
    local.pointer_up(x, y);
    settle(&mut local, 4);
    let latest = Vocabulary::decode("A=最新\nB").unwrap();
    assert_eq!(local.state.sessions.vocabulary(), &latest);
    assert_eq!(
        Library::open(&root)
            .unwrap()
            .load_vocabulary()
            .unwrap()
            .vocabulary,
        latest
    );
    assert_eq!(local.state.vocabulary_edits[0].text, "A=エー");
    let error = local
        .state
        .vocabulary_error
        .clone()
        .expect("conflict error");
    assert!(error.contains("A=最新"), "{error}");
    assert!(element(&local, &format!("vocabulary-current-{}", row_id(&local, 0))).is_some());
}

#[test]
fn vocabulary_orphan_escape_does_not_reuse_id_for_following_blur() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let library = Library::open(&root).unwrap();
    library
        .save_vocabulary(&Vocabulary::decode("A\nB").unwrap())
        .unwrap();
    let mut local = open_vocabulary(&root);
    click_row_term(&mut local, 0);
    local.update(|state, _| {
        state.vocabulary_edits[0].replace_text("A=エー");
    });
    let remote = Library::open(&root).unwrap();
    remote.load_vocabulary().unwrap();
    remote
        .save_vocabulary(&Vocabulary::decode("B").unwrap())
        .unwrap();
    click(&mut local, "vocabulary-add-input");
    local.update(|state, _| {
        state.vocabulary_add_edit.replace_text("C");
    });
    click(&mut local, "vocabulary-add-button");
    let orphan_index = row_index_by_text(&local, "A=エー");
    let orphan_id = row_id(&local, orphan_index);
    let b_index = row_index_by_text(&local, "B");
    let b_id = row_id(&local, b_index);
    local.update(|state, _| {
        state.vocabulary_edits[b_index].replace_text("B=ビー");
    });
    click(&mut local, &format!("vocabulary-term-{orphan_id}"));
    press_plain(&mut local, Key::Escape);
    let b_index = row_index_by_text(&local, "B=ビー");
    assert_eq!(row_id(&local, b_index), b_id);
    let b_key = format!("vocabulary-term-{b_id}");
    let focused = local
        .elements()
        .into_iter()
        .find(|item| item.focused)
        .and_then(|item| item.key);
    assert_ne!(focused.as_deref(), Some(b_key.as_str()));
    click(&mut local, "vocabulary-add-input");
    let expected = Vocabulary::decode("B\nC").unwrap();
    assert_eq!(local.state.sessions.vocabulary(), &expected);
    assert_eq!(
        local.state.vocabulary_edits[row_index_by_text(&local, "B=ビー")].text,
        "B=ビー"
    );
}

#[test]
fn vocabulary_rename_target_conflict_guides_registered_key_and_original_restore() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let library = Library::open(&root).unwrap();
    library
        .save_vocabulary(&Vocabulary::decode("A").unwrap())
        .unwrap();
    let mut local = open_vocabulary(&root);
    let mut remote = open_vocabulary(&root);
    click_row_term(&mut local, 0);
    local.update(|state, _| {
        state.vocabulary_edits[0].replace_text("B=ビイ");
    });
    click(&mut remote, "vocabulary-add-input");
    remote.update(|state, _| {
        state.vocabulary_add_edit.replace_text("B=ビー");
    });
    click(&mut remote, "vocabulary-add-button");
    press_plain(&mut local, Key::Enter);
    let both = Vocabulary::decode("A\nB=ビー").unwrap();
    assert_eq!(local.state.sessions.vocabulary(), &both);
    let id = row_id(&local, 0);
    let note = element(&local, &format!("vocabulary-current-{id}"))
        .and_then(|element| element.text)
        .expect("conflict note");
    assert!(note.contains("登録済み: B=ビー"), "{note}");
    assert!(note.contains("Esc で元の内容に戻します"), "{note}");
    assert!(!note.contains("上書き"), "{note}");
    press_plain(&mut local, Key::Enter);
    assert_eq!(local.state.sessions.vocabulary(), &both);
    assert_eq!(local.state.vocabulary_edits[0].text, "B=ビイ");
    press_plain(&mut local, Key::Escape);
    assert_eq!(local.state.vocabulary_edits[0].text, "A");
    assert_eq!(local.state.sessions.vocabulary(), &both);
}

#[test]
fn vocabulary_confirmed_latest_conflict_allows_delete_on_second_press() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let library = Library::open(&root).unwrap();
    library
        .save_vocabulary(&Vocabulary::decode("A").unwrap())
        .unwrap();
    let mut local = open_vocabulary(&root);
    let remote = Library::open(&root).unwrap();
    remote.load_vocabulary().unwrap();
    let latest = Vocabulary::decode("A=最新").unwrap();
    remote.save_vocabulary(&latest).unwrap();

    click_row_remove(&mut local, 0);
    assert_eq!(local.state.sessions.vocabulary(), &latest);
    assert_eq!(local.state.vocabulary_edits[0].text, "A=最新");
    let error = local
        .state
        .vocabulary_error
        .clone()
        .expect("conflict error");
    assert!(error.contains("A=最新"), "{error}");
    assert_eq!(
        Library::open(&root)
            .unwrap()
            .load_vocabulary()
            .unwrap()
            .vocabulary,
        latest
    );
    assert!(element(&local, &format!("vocabulary-current-{}", row_id(&local, 0))).is_some());

    click_row_remove(&mut local, 0);
    assert!(local.state.sessions.vocabulary().is_empty());
    assert!(local.state.vocabulary_rows.is_empty());
    assert_eq!(local.state.vocabulary_error, None);
    assert!(
        Library::open(&root)
            .unwrap()
            .load_vocabulary()
            .unwrap()
            .vocabulary
            .is_empty()
    );
}
