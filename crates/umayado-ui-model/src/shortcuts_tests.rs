use proptest::prelude::*;

use super::*;

fn all_keys() -> Vec<ShortcutKey> {
    let mut keys: Vec<ShortcutKey> = ('A'..='Z').map(ShortcutKey::Letter).collect();
    keys.extend((0..=9).map(ShortcutKey::Digit));
    keys.extend((1..=12).map(ShortcutKey::Function));
    keys.extend([
        ShortcutKey::Enter,
        ShortcutKey::Space,
        ShortcutKey::Up,
        ShortcutKey::Down,
        ShortcutKey::Left,
        ShortcutKey::Right,
        ShortcutKey::Home,
        ShortcutKey::End,
        ShortcutKey::PageUp,
        ShortcutKey::PageDown,
        ShortcutKey::Tab,
        ShortcutKey::Backspace,
        ShortcutKey::Delete,
        ShortcutKey::Insert,
        ShortcutKey::Escape,
    ]);
    keys
}

fn all_valid_shortcuts() -> Vec<EditShortcut> {
    let mut shortcuts = Vec::new();
    for key in all_keys() {
        for bits in 0..8_u8 {
            let shortcut = EditShortcut::new(bits & 1 != 0, bits & 2 != 0, bits & 4 != 0, key);
            if validate_edit_shortcut(shortcut).is_ok() {
                shortcuts.push(shortcut);
            }
        }
    }
    shortcuts
}

fn valid_and_distinct(keys: EditPlaybackKeys) -> bool {
    let all = EditPlaybackAction::ALL.map(|action| keys.get(action));
    let valid = all
        .iter()
        .all(|shortcut| validate_edit_shortcut(*shortcut).is_ok());
    let distinct =
        (0..all.len()).all(|index| (index + 1..all.len()).all(|other| all[index] != all[other]));
    valid && distinct
}

fn assert_valid_and_distinct(keys: EditPlaybackKeys) {
    let all = EditPlaybackAction::ALL.map(|action| keys.get(action));
    for shortcut in all {
        assert!(validate_edit_shortcut(shortcut).is_ok(), "{shortcut:?}");
    }
    for index in 0..all.len() {
        for other in index + 1..all.len() {
            assert_ne!(all[index], all[other]);
        }
    }
}

#[test]
fn keys_have_the_japanese_action_names() {
    assert_eq!(EditPlaybackAction::Toggle.japanese(), "再生と停止");
    assert_eq!(
        EditPlaybackAction::PlayRowStart.japanese(),
        "行の先頭から再生"
    );
    assert_eq!(EditPlaybackAction::SkipBack.japanese(), "数秒戻る");
    assert_eq!(EditPlaybackAction::SkipForward.japanese(), "数秒進む");
    assert_eq!(
        EditPlaybackAction::ALL,
        [
            EditPlaybackAction::Toggle,
            EditPlaybackAction::PlayRowStart,
            EditPlaybackAction::SkipBack,
            EditPlaybackAction::SkipForward,
        ]
    );
}

#[test]
fn shortcut_keys_build_only_valid_values_and_show_and_encode_them() {
    assert_eq!(ShortcutKey::letter('a'), Some(ShortcutKey::Letter('A')));
    assert_eq!(ShortcutKey::letter('Z'), Some(ShortcutKey::Letter('Z')));
    assert_eq!(ShortcutKey::letter('1'), None);
    assert_eq!(ShortcutKey::digit(0), Some(ShortcutKey::Digit(0)));
    assert_eq!(ShortcutKey::digit(9), Some(ShortcutKey::Digit(9)));
    assert_eq!(ShortcutKey::digit(10), None);
    assert_eq!(ShortcutKey::function(1), Some(ShortcutKey::Function(1)));
    assert_eq!(ShortcutKey::function(12), Some(ShortcutKey::Function(12)));
    assert_eq!(ShortcutKey::function(0), None);
    assert_eq!(ShortcutKey::function(13), None);

    let labels = [
        (ShortcutKey::Letter('A'), "A"),
        (ShortcutKey::Digit(0), "0"),
        (ShortcutKey::Function(1), "F1"),
        (ShortcutKey::Function(12), "F12"),
        (ShortcutKey::Enter, "Enter"),
        (ShortcutKey::Space, "Space"),
        (ShortcutKey::Up, "↑"),
        (ShortcutKey::Down, "↓"),
        (ShortcutKey::Left, "←"),
        (ShortcutKey::Right, "→"),
        (ShortcutKey::Home, "Home"),
        (ShortcutKey::End, "End"),
        (ShortcutKey::PageUp, "PageUp"),
        (ShortcutKey::PageDown, "PageDown"),
        (ShortcutKey::Tab, "Tab"),
        (ShortcutKey::Backspace, "Backspace"),
        (ShortcutKey::Delete, "Delete"),
        (ShortcutKey::Insert, "Insert"),
        (ShortcutKey::Escape, "Esc"),
    ];
    for (key, label) in labels {
        assert_eq!(key.display_label(), label);
        assert_eq!(ShortcutKey::parse_token(&key.encode_token()), Some(key));
    }
    for key in all_keys() {
        assert_eq!(
            ShortcutKey::parse_token(&key.encode_token()),
            Some(key),
            "{key:?}"
        );
    }
}

#[test]
fn shortcut_token_parsing_is_exact_and_lowercase() {
    for token in [
        "", "A", "F1", "ESC", "escape ", " f1", "f0", "f13", "f01", "f1x", "fa", "ctrl", "enter\n",
        "up1", "1a",
    ] {
        assert_eq!(ShortcutKey::parse_token(token), None, "{token:?}");
    }
    assert_eq!(
        ShortcutKey::parse_token("p"),
        Some(ShortcutKey::Letter('P'))
    );
    assert_eq!(
        ShortcutKey::parse_token("f12"),
        Some(ShortcutKey::Function(12))
    );
    assert_eq!(ShortcutKey::parse_token("space"), Some(ShortcutKey::Space));
}

#[test]
fn shortcuts_display_and_encode_in_modifier_order() {
    assert_eq!(
        EditShortcut::ctrl(ShortcutKey::Letter('P')).display_label(),
        "Ctrl + P"
    );
    assert_eq!(
        EditShortcut::shift(ShortcutKey::Enter).display_label(),
        "Shift + Enter"
    );
    assert_eq!(
        EditShortcut::alt(ShortcutKey::Up).display_label(),
        "Alt + ↑"
    );
    assert_eq!(
        EditShortcut::new(false, false, false, ShortcutKey::Function(5)).display_label(),
        "F5"
    );
    let all = EditShortcut::new(true, true, true, ShortcutKey::Letter('P'));
    assert_eq!(all.display_label(), "Ctrl + Alt + Shift + P");
    assert_eq!(all.to_string(), "Ctrl + Alt + Shift + P");
    assert_eq!(all.encode(), "ctrl+alt+shift+p");
    assert_eq!(
        EditShortcut::ctrl(ShortcutKey::Letter('P')).encode(),
        "ctrl+p"
    );
    assert_eq!(
        EditShortcut::shift(ShortcutKey::Enter).encode(),
        "shift+enter"
    );
    assert_eq!(EditShortcut::alt(ShortcutKey::Up).encode(), "alt+up");
    assert_eq!(
        EditShortcut::new(false, false, false, ShortcutKey::Function(5)).encode(),
        "f5"
    );
}

#[test]
fn shortcut_parse_reads_canonical_text_and_rejects_malformed_text() {
    let cases = [
        ("ctrl+p", EditShortcut::ctrl(ShortcutKey::Letter('P'))),
        ("shift+enter", EditShortcut::shift(ShortcutKey::Enter)),
        ("alt+up", EditShortcut::alt(ShortcutKey::Up)),
        (
            "f5",
            EditShortcut::new(false, false, false, ShortcutKey::Function(5)),
        ),
        (
            "ctrl+alt+shift+p",
            EditShortcut::new(true, true, true, ShortcutKey::Letter('P')),
        ),
    ];
    for (text, shortcut) in cases {
        assert_eq!(EditShortcut::parse(text), Some(shortcut), "{text:?}");
        assert_eq!(shortcut.encode(), text);
    }
    for text in [
        "",
        "+",
        "ctrl+",
        "+p",
        "ctrl++p",
        "ctrl+p+q",
        "ctrl+p+alt",
        "p+ctrl",
        "ctrl+ctrl+p",
        "alt+ctrl+p",
        "shift+ctrl+p",
        "shift+alt+p",
        "ctrl+alt+alt+p",
        "CTRL+P",
        "ctrl+P",
        "ctrl+f13",
        "ctrl+f01",
        "ctrl+unknown",
        "ctrl",
        "alt+shift",
        "ctrl+p+",
    ] {
        assert_eq!(EditShortcut::parse(text), None, "{text:?}");
    }
}

#[test]
fn typing_and_navigation_keys_are_rejected_except_shift_enter_and_functions() {
    assert_eq!(
        validate_edit_shortcut(EditShortcut::shift(ShortcutKey::Enter)),
        Ok(())
    );
    assert_eq!(
        validate_edit_shortcut(EditShortcut::ctrl(ShortcutKey::Letter('P'))),
        Ok(())
    );
    for number in 1..=12 {
        let function = ShortcutKey::Function(number);
        let plain = EditShortcut::new(false, false, false, function);
        let shifted = EditShortcut::shift(function);
        match number {
            2 => {
                assert!(matches!(
                    validate_edit_shortcut(plain),
                    Err(ShortcutConflict::ReservedByApp(_))
                ));
                assert_eq!(validate_edit_shortcut(shifted), Ok(()));
            }
            6..=9 => {
                assert_eq!(
                    validate_edit_shortcut(plain),
                    Err(ShortcutConflict::ReservedForEditing("日本語入力の変換")),
                    "F{number}"
                );
                assert_eq!(validate_edit_shortcut(shifted), Ok(()), "Shift+F{number}");
            }
            10 => {
                assert!(matches!(
                    validate_edit_shortcut(plain),
                    Err(ShortcutConflict::ReservedBySystem(_))
                ));
                assert!(matches!(
                    validate_edit_shortcut(shifted),
                    Err(ShortcutConflict::ReservedByApp(_))
                ));
            }
            _ => {
                assert_eq!(validate_edit_shortcut(plain), Ok(()), "F{number}");
                assert_eq!(validate_edit_shortcut(shifted), Ok(()), "Shift+F{number}");
            }
        }
    }
    let rejected = [
        EditShortcut::new(false, false, false, ShortcutKey::Letter('P')),
        EditShortcut::shift(ShortcutKey::Letter('P')),
        EditShortcut::new(false, false, false, ShortcutKey::Digit(5)),
        EditShortcut::shift(ShortcutKey::Digit(5)),
        EditShortcut::new(false, false, false, ShortcutKey::Space),
        EditShortcut::shift(ShortcutKey::Space),
        EditShortcut::new(false, false, false, ShortcutKey::Enter),
        EditShortcut::new(false, false, false, ShortcutKey::Up),
        EditShortcut::shift(ShortcutKey::Down),
        EditShortcut::new(false, false, false, ShortcutKey::Left),
        EditShortcut::shift(ShortcutKey::Right),
        EditShortcut::new(false, false, false, ShortcutKey::Home),
        EditShortcut::shift(ShortcutKey::End),
        EditShortcut::new(false, false, false, ShortcutKey::PageUp),
        EditShortcut::shift(ShortcutKey::PageDown),
        EditShortcut::new(false, false, false, ShortcutKey::Tab),
        EditShortcut::shift(ShortcutKey::Tab),
        EditShortcut::new(false, false, false, ShortcutKey::Backspace),
        EditShortcut::shift(ShortcutKey::Backspace),
        EditShortcut::new(false, false, false, ShortcutKey::Delete),
        EditShortcut::new(false, false, false, ShortcutKey::Insert),
        EditShortcut::shift(ShortcutKey::Escape),
    ];
    for shortcut in rejected {
        assert_eq!(
            validate_edit_shortcut(shortcut),
            Err(ShortcutConflict::TypingOrNavigation),
            "{shortcut:?}"
        );
    }
}

#[test]
fn app_system_and_editing_shortcuts_are_rejected_with_their_category() {
    let system = [
        EditShortcut::alt(ShortcutKey::Function(4)),
        EditShortcut::alt(ShortcutKey::Tab),
        EditShortcut::new(false, true, true, ShortcutKey::Tab),
        EditShortcut::alt(ShortcutKey::Space),
        EditShortcut::alt(ShortcutKey::Escape),
        EditShortcut::ctrl(ShortcutKey::Escape),
        EditShortcut::new(true, true, false, ShortcutKey::Tab),
        EditShortcut::new(true, true, false, ShortcutKey::Delete),
        EditShortcut::new(false, false, false, ShortcutKey::Function(10)),
        EditShortcut::alt(ShortcutKey::Function(10)),
    ];
    for shortcut in system {
        assert!(
            matches!(
                validate_edit_shortcut(shortcut),
                Err(ShortcutConflict::ReservedBySystem(_))
            ),
            "{shortcut:?}"
        );
    }
    let app = [
        EditShortcut::new(false, false, false, ShortcutKey::Escape),
        EditShortcut::new(false, false, false, ShortcutKey::Function(2)),
        EditShortcut::shift(ShortcutKey::Function(10)),
        EditShortcut::ctrl(ShortcutKey::Letter('O')),
        EditShortcut::ctrl(ShortcutKey::Letter('I')),
        EditShortcut::ctrl(ShortcutKey::Letter('K')),
        EditShortcut::ctrl(ShortcutKey::Letter('B')),
        EditShortcut::ctrl(ShortcutKey::Letter('N')),
        EditShortcut::ctrl(ShortcutKey::Tab),
        EditShortcut::new(true, false, true, ShortcutKey::Tab),
    ];
    for shortcut in app {
        assert!(
            matches!(
                validate_edit_shortcut(shortcut),
                Err(ShortcutConflict::ReservedByApp(_))
            ),
            "{shortcut:?}"
        );
    }
    let editing = [
        EditShortcut::ctrl(ShortcutKey::Letter('A')),
        EditShortcut::ctrl(ShortcutKey::Letter('C')),
        EditShortcut::ctrl(ShortcutKey::Letter('V')),
        EditShortcut::ctrl(ShortcutKey::Letter('X')),
        EditShortcut::ctrl(ShortcutKey::Letter('Z')),
        EditShortcut::ctrl(ShortcutKey::Letter('Y')),
        EditShortcut::new(true, false, true, ShortcutKey::Letter('Z')),
        EditShortcut::ctrl(ShortcutKey::Insert),
        EditShortcut::shift(ShortcutKey::Insert),
        EditShortcut::ctrl(ShortcutKey::Up),
        EditShortcut::new(true, false, true, ShortcutKey::Down),
        EditShortcut::ctrl(ShortcutKey::Left),
        EditShortcut::new(true, false, true, ShortcutKey::Right),
        EditShortcut::ctrl(ShortcutKey::Home),
        EditShortcut::new(true, false, true, ShortcutKey::End),
        EditShortcut::ctrl(ShortcutKey::Backspace),
        EditShortcut::ctrl(ShortcutKey::Delete),
        EditShortcut::new(true, false, true, ShortcutKey::Backspace),
        EditShortcut::shift(ShortcutKey::Delete),
        EditShortcut::new(false, false, false, ShortcutKey::Function(6)),
        EditShortcut::new(false, false, false, ShortcutKey::Function(7)),
        EditShortcut::new(false, false, false, ShortcutKey::Function(8)),
        EditShortcut::new(false, false, false, ShortcutKey::Function(9)),
    ];
    for shortcut in editing {
        assert!(
            matches!(
                validate_edit_shortcut(shortcut),
                Err(ShortcutConflict::ReservedForEditing(_))
            ),
            "{shortcut:?}"
        );
    }
    assert_eq!(
        validate_edit_shortcut(EditShortcut::ctrl(ShortcutKey::Letter('A'))),
        Err(ShortcutConflict::ReservedForEditing("全選択"))
    );
    assert_eq!(
        validate_edit_shortcut(EditShortcut::ctrl(ShortcutKey::Letter('O'))),
        Err(ShortcutConflict::ReservedByApp("音声ファイルを開く"))
    );
    assert_eq!(
        validate_edit_shortcut(EditShortcut::alt(ShortcutKey::Function(4))),
        Err(ShortcutConflict::ReservedBySystem("Windows の操作"))
    );
    assert_eq!(
        validate_edit_shortcut(EditShortcut::new(
            false,
            false,
            false,
            ShortcutKey::Function(10)
        )),
        Err(ShortcutConflict::ReservedBySystem(
            "メニューバー・日本語入力の操作"
        ))
    );
    assert_eq!(
        validate_edit_shortcut(EditShortcut::new(
            true,
            true,
            false,
            ShortcutKey::Letter('A')
        )),
        Ok(())
    );
    assert_eq!(
        validate_edit_shortcut(EditShortcut::new(
            true,
            true,
            true,
            ShortcutKey::Letter('Z')
        )),
        Ok(())
    );
}

#[test]
fn conflicts_explain_what_the_key_collides_with() {
    let typing = EditShortcut::new(false, false, false, ShortcutKey::Letter('P'));
    assert_eq!(
        ShortcutConflict::TypingOrNavigation.japanese(typing),
        "P は文字入力やカーソル移動に使用するため設定できません。"
    );
    let select_all = EditShortcut::ctrl(ShortcutKey::Letter('A'));
    assert_eq!(
        ShortcutConflict::ReservedForEditing("全選択").japanese(select_all),
        "Ctrl + A は「全選択」と競合するため設定できません。"
    );
    let open = EditShortcut::ctrl(ShortcutKey::Letter('O'));
    assert_eq!(
        ShortcutConflict::ReservedByApp("音声ファイルを開く").japanese(open),
        "Ctrl + O は「音声ファイルを開く」と競合するため設定できません。"
    );
    let close = EditShortcut::alt(ShortcutKey::Function(4));
    assert_eq!(
        ShortcutConflict::ReservedBySystem("Windows の操作").japanese(close),
        "Alt + F4 は「Windows の操作」と競合するため設定できません。"
    );
    let attempted = EditShortcut::alt(ShortcutKey::Up);
    assert_eq!(
        ShortcutConflict::DuplicateEditAction(EditPlaybackAction::Toggle).japanese(attempted),
        "Alt + ↑ は「再生と停止」に割り当てられているため設定できません。"
    );
}

#[test]
fn default_keys_are_valid_distinct_and_map_back_to_their_actions() {
    let keys = EditPlaybackKeys::default();
    assert!(keys.is_default());
    assert_eq!(keys.toggle(), EditShortcut::alt(ShortcutKey::Letter('P')));
    assert_eq!(keys.play_row_start(), EditShortcut::alt(ShortcutKey::Up));
    assert_eq!(keys.skip_back(), EditShortcut::alt(ShortcutKey::Left));
    assert_eq!(keys.skip_forward(), EditShortcut::alt(ShortcutKey::Right));
    assert_valid_and_distinct(keys);
    for action in EditPlaybackAction::ALL {
        assert_eq!(keys.action_for(keys.get(action)), Some(action));
    }
    assert_eq!(
        keys.action_for(EditShortcut::ctrl(ShortcutKey::Letter('P'))),
        None
    );
}

#[test]
fn set_changes_one_key_and_rejects_invalid_or_duplicate_keys() {
    let keys = EditPlaybackKeys::default();
    let changed = keys
        .set(
            EditPlaybackAction::Toggle,
            EditShortcut::ctrl(ShortcutKey::Letter('P')),
        )
        .unwrap();
    assert!(!changed.is_default());
    assert_eq!(
        changed.toggle(),
        EditShortcut::ctrl(ShortcutKey::Letter('P'))
    );
    assert_eq!(changed.play_row_start(), keys.play_row_start());
    assert_eq!(changed.skip_back(), keys.skip_back());
    assert_eq!(changed.skip_forward(), keys.skip_forward());
    assert_eq!(
        changed.action_for(EditShortcut::ctrl(ShortcutKey::Letter('P'))),
        Some(EditPlaybackAction::Toggle)
    );
    assert_eq!(
        keys.action_for(keys.toggle()),
        Some(EditPlaybackAction::Toggle)
    );
    assert_valid_and_distinct(changed);

    assert_eq!(
        keys.set(
            EditPlaybackAction::Toggle,
            EditShortcut::ctrl(ShortcutKey::Letter('A'))
        ),
        Err(ShortcutConflict::ReservedForEditing("全選択"))
    );
    assert_eq!(
        keys.set(
            EditPlaybackAction::SkipForward,
            EditShortcut::new(false, false, false, ShortcutKey::Letter('P'))
        ),
        Err(ShortcutConflict::TypingOrNavigation)
    );
    assert_eq!(
        keys.set(
            EditPlaybackAction::Toggle,
            EditShortcut::alt(ShortcutKey::Up)
        ),
        Err(ShortcutConflict::DuplicateEditAction(
            EditPlaybackAction::PlayRowStart
        ))
    );
    assert_eq!(
        keys.set(
            EditPlaybackAction::PlayRowStart,
            EditShortcut::alt(ShortcutKey::Left)
        ),
        Err(ShortcutConflict::DuplicateEditAction(
            EditPlaybackAction::SkipBack
        ))
    );
    assert_eq!(
        keys.set(
            EditPlaybackAction::SkipBack,
            EditShortcut::alt(ShortcutKey::Right)
        ),
        Err(ShortcutConflict::DuplicateEditAction(
            EditPlaybackAction::SkipForward
        ))
    );
    assert_eq!(
        keys.set(
            EditPlaybackAction::SkipForward,
            EditShortcut::alt(ShortcutKey::Letter('P'))
        ),
        Err(ShortcutConflict::DuplicateEditAction(
            EditPlaybackAction::Toggle
        ))
    );
    assert_eq!(
        keys.set(EditPlaybackAction::Toggle, keys.toggle()),
        Ok(keys)
    );
    assert_eq!(
        keys.set(
            EditPlaybackAction::SkipBack,
            EditShortcut::alt(ShortcutKey::Left)
        ),
        Ok(keys)
    );
}

#[test]
fn decode_fields_keeps_valid_unique_values_and_fills_the_rest() {
    assert_eq!(
        EditPlaybackKeys::decode_fields([None, None, None, None]),
        EditPlaybackKeys::default()
    );
    let custom = EditPlaybackKeys::decode_fields([
        Some("ctrl+p"),
        Some("shift+enter"),
        Some("alt+left"),
        Some("alt+right"),
    ]);
    assert_eq!(
        custom.get(EditPlaybackAction::Toggle),
        EditShortcut::ctrl(ShortcutKey::Letter('P'))
    );
    assert_eq!(
        custom.get(EditPlaybackAction::PlayRowStart),
        EditShortcut::shift(ShortcutKey::Enter)
    );
    assert_eq!(
        custom.get(EditPlaybackAction::SkipBack),
        EditShortcut::alt(ShortcutKey::Left)
    );
    assert_eq!(
        custom.get(EditPlaybackAction::SkipForward),
        EditShortcut::alt(ShortcutKey::Right)
    );
    let invalid_falls_back = EditPlaybackKeys::decode_fields([
        Some("p"),
        Some("ctrl+a"),
        Some("unknown"),
        Some("alt+right"),
    ]);
    assert_eq!(
        invalid_falls_back,
        EditPlaybackKeys {
            skip_forward: EditShortcut::alt(ShortcutKey::Right),
            ..EditPlaybackKeys::default()
        }
    );
    let duplicate = EditPlaybackKeys::decode_fields([
        Some("ctrl+p"),
        Some("ctrl+p"),
        Some("shift+enter"),
        Some("alt+right"),
    ]);
    assert_eq!(
        duplicate.get(EditPlaybackAction::Toggle),
        EditShortcut::ctrl(ShortcutKey::Letter('P'))
    );
    assert_eq!(
        duplicate.get(EditPlaybackAction::PlayRowStart),
        EditShortcut::alt(ShortcutKey::Up)
    );
    assert_eq!(
        duplicate.get(EditPlaybackAction::SkipBack),
        EditShortcut::shift(ShortcutKey::Enter)
    );
    assert_eq!(
        duplicate.get(EditPlaybackAction::SkipForward),
        EditShortcut::alt(ShortcutKey::Right)
    );
    assert_valid_and_distinct(duplicate);
    let stolen_default =
        EditPlaybackKeys::decode_fields([None, Some("alt+p"), Some("alt+left"), Some("alt+right")]);
    assert_eq!(stolen_default, EditPlaybackKeys::default());
    let duplicate_default = EditPlaybackKeys::decode_fields([
        Some("alt+p"),
        Some("alt+p"),
        Some("alt+p"),
        Some("alt+p"),
    ]);
    assert_eq!(duplicate_default, EditPlaybackKeys::default());
}

proptest! {
    #![proptest_config(crate::test_config())]

    #[test]
    fn arbitrary_text_parses_only_to_canonical_shortcuts(text in any::<String>()) {
        if let Some(shortcut) = EditShortcut::parse(&text) {
            prop_assert_eq!(shortcut.encode(), text);
            prop_assert_eq!(EditShortcut::parse(&shortcut.encode()), Some(shortcut));
        }
    }

    #[test]
    fn any_valid_shortcut_round_trips_through_encode_and_parse(
        shortcut in proptest::sample::select(all_valid_shortcuts())
    ) {
        prop_assert_eq!(EditShortcut::parse(&shortcut.encode()), Some(shortcut));
        prop_assert_eq!(shortcut.to_string(), shortcut.display_label());
        prop_assert!(validate_edit_shortcut(shortcut).is_ok());
    }

    #[test]
    fn arbitrary_corrupted_fields_always_give_four_valid_distinct_keys(
        raw in proptest::array::uniform4(proptest::option::of(
            proptest::collection::vec(any::<char>(), 0..12)
                .prop_map(|chars| chars.into_iter().collect::<String>())
        ))
    ) {
        let keys = EditPlaybackKeys::decode_fields([
            raw[0].as_deref(),
            raw[1].as_deref(),
            raw[2].as_deref(),
            raw[3].as_deref(),
        ]);
        prop_assert!(valid_and_distinct(keys));
        let encoded = EditPlaybackAction::ALL.map(|action| keys.get(action).encode());
        let again = EditPlaybackKeys::decode_fields([
            Some(encoded[0].as_str()),
            Some(encoded[1].as_str()),
            Some(encoded[2].as_str()),
            Some(encoded[3].as_str()),
        ]);
        prop_assert_eq!(again, keys);
    }

    #[test]
    fn chosen_shortcut_tokens_always_decode_to_valid_distinct_keys(
        raw in proptest::array::uniform4(proptest::sample::select({
            let mut tokens: Vec<String> = all_valid_shortcuts()
                .into_iter()
                .map(|shortcut| shortcut.encode())
                .collect();
            tokens.extend(["p".to_owned(), "ctrl+a".to_owned(), "unknown".to_owned()]);
            tokens
        }))
    ) {
        let text = raw.map(Some);
        let keys = EditPlaybackKeys::decode_fields([
            text[0].as_deref(),
            text[1].as_deref(),
            text[2].as_deref(),
            text[3].as_deref(),
        ]);
        prop_assert!(valid_and_distinct(keys));
        let encoded = EditPlaybackAction::ALL.map(|action| keys.get(action).encode());
        let again = EditPlaybackKeys::decode_fields([
            Some(encoded[0].as_str()),
            Some(encoded[1].as_str()),
            Some(encoded[2].as_str()),
            Some(encoded[3].as_str()),
        ]);
        prop_assert_eq!(again, keys);
    }

    #[test]
    fn set_keeps_the_keys_valid_and_distinct_for_arbitrary_shortcuts(
        action in proptest::sample::select(EditPlaybackAction::ALL.to_vec()),
        shortcut in proptest::sample::select(
            all_keys()
                .into_iter()
                .flat_map(|key| {
                    (0..8_u8).map(move |bits| EditShortcut::new(
                        bits & 1 != 0,
                        bits & 2 != 0,
                        bits & 4 != 0,
                        key,
                    ))
                })
                .collect::<Vec<_>>()
        ),
        steps in proptest::collection::vec(any::<bool>(), 0..6),
    ) {
        let mut keys = EditPlaybackKeys::default();
        for change in steps {
            if change
                && let Ok(next) = keys.set(action, shortcut)
            {
                keys = next;
            }
            prop_assert!(valid_and_distinct(keys));
        }
    }
}
