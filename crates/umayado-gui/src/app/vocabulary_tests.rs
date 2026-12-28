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

#[test]
fn vocabulary_settings_adds_edits_removes_and_clears_errors() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let mut runtime = open_vocabulary(&root);
    assert!(element(&runtime, "settings-nav-vocabulary").is_some());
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
    assert!(element(&runtime, "vocabulary-term-0").is_some());

    click(&mut runtime, "vocabulary-term-0");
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

    click(&mut runtime, "vocabulary-remove-0");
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

    click(&mut runtime, "vocabulary-term-0");
    runtime.update(|state, _| {
        state.vocabulary_edits[0].replace_text("Wi-Fi=ワイファイ,ワイフィ");
    });
    press_plain(&mut runtime, Key::Enter);
    let edited = Vocabulary::decode("Wi-Fi=ワイファイ,ワイフィ").unwrap();
    assert_eq!(runtime.state.sessions.vocabulary(), &edited);
}
