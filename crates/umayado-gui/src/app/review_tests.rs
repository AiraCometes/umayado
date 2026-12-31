use std::fs;
use std::path::Path;

use umayado_sessions::ReviewStatus;
use umayado_ui_model::review::{
    CUT_SAMPLES, CandidateSource, Diagnostic, Finding, QuickFix, ReviewItem, Suppression,
};

use super::sessions_tests::{
    JournalFixture, edited_texts, open_library, state_at, stored_session, with_speakers,
    write_audio,
};
use super::*;

fn row(region: usize) -> RowId {
    RowId::Recognised(RowKey { region, line: 0 })
}

fn copy_tree(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_tree(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), target).unwrap();
        }
    }
}

fn last_row(state: &UiState) -> Option<RowId> {
    state.review_last.as_ref().map(|last| last.row)
}

fn long_row_fixture(temp: &Path, root: &Path, known_speaker: bool) -> Option<(SessionId, PathBuf)> {
    let audio = write_audio(temp, "長い会議.wav");
    let library = open_library(root);
    let length = SamplePos::new(CUT_SAMPLES);
    let mut session = with_speakers(stored_session(
        SessionStatus::Done {
            lines: 1,
            length,
            skipped: None,
        },
        &audio,
        temp,
        1_700_000_000_000,
    ));
    session.length = Some(length);
    let Ok(id) = library.create(session) else {
        return None;
    };
    let mut fixture = JournalFixture::new();
    fixture.region(0, 0, CUT_SAMPLES, "長い発言");
    if known_speaker {
        fixture.turns(&[(0, CUT_SAMPLES, 1)]);
    }
    fixture.ending(1, CUT_SAMPLES);
    fixture.write(&library.journal_path(&id));
    Some((id, audio))
}

fn review_fixture(temp: &Path, root: &Path) -> Option<(SessionId, PathBuf)> {
    let audio = write_audio(temp, "会議.wav");
    let library = open_library(root);
    let mut session = with_speakers(stored_session(
        SessionStatus::Done {
            lines: 3,
            length: SamplePos::new(48_000),
            skipped: None,
        },
        &audio,
        temp,
        1_700_000_000_000,
    ));
    session.length = Some(SamplePos::new(48_000));
    let Ok(id) = library.create(session) else {
        return None;
    };
    let mut fixture = JournalFixture::new();
    fixture.region(0, 0, 16_000, "最初の発言");
    fixture.region(1, 16_000, 32_000, "不明な発言");
    fixture.region(2, 32_000, 48_000, "重なった発言");
    fixture.turns(&[(0, 16_000, 1), (32_000, 48_000, 1), (32_000, 48_000, 2)]);
    fixture.ending(3, 48_000);
    fixture.write(&library.journal_path(&id));
    Some((id, audio))
}

fn open_review_fixture() -> Option<(tempfile::TempDir, PathBuf, SessionId, UiState)> {
    let temp = tempfile::tempdir().ok()?;
    let root = temp.path().join("data");
    let (id, _audio) = review_fixture(temp.path(), &root)?;
    let mut state = state_at(&root);
    state.open_session(&id);
    Some((temp, root, id, state))
}

fn key_event(label: &str) -> KeyEvent {
    KeyEvent {
        key: Key::Text(label.to_owned()),
        mods: rune::Mods::default(),
    }
}

fn glossary_fixture(
    temp: &Path,
    root: &Path,
    name: &str,
    vocabulary: &str,
    rows: &[(u64, u64, u32, &str)],
) -> SessionId {
    let audio = write_audio(temp, &format!("{name}.wav"));
    let library = open_library(root);
    let length = SamplePos::new(rows.len() as u64 * 16_000);
    let mut session = with_speakers(stored_session(
        SessionStatus::Done {
            lines: rows.len() as u64,
            length,
            skipped: None,
        },
        &audio,
        temp,
        1_700_000_000_000,
    ));
    session.length = Some(length);
    session.vocabulary = Vocabulary::decode(vocabulary).expect("vocabulary");
    let id = library.create(session).expect("create session");
    let mut fixture = JournalFixture::new();
    for (index, &(start, end, _, text)) in rows.iter().enumerate() {
        fixture.region(index as u64, start, end, text);
    }
    let turns: Vec<(u64, u64, u32)> = rows
        .iter()
        .map(|&(start, end, speaker, _)| (start, end, speaker))
        .collect();
    fixture.turns(&turns);
    fixture.ending(rows.len() as u64, length.index());
    fixture.write(&library.journal_path(&id));
    id
}

#[test]
fn glossary_cache_refreshes_review_on_edit_undo_filter_and_session_switch() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let a = glossary_fixture(
        temp.path(),
        &root,
        "A",
        "Wi-Fi\n光の玉=ヒカリノタマ",
        &[
            (0, 16_000, 1, "彼はwi-fi。"),
            (16_000, 32_000, 2, "ヒカリノタマ。"),
        ],
    );
    let b = glossary_fixture(
        temp.path(),
        &root,
        "B",
        "API",
        &[(0, 16_000, 1, "彼はwi-fi。")],
    );
    let mut state = state_at(&root);
    state.open_session(&a);
    assert_eq!(state.review.open(), 2);
    let fixes = state
        .review
        .item(row(0))
        .expect("row 0 glossary item")
        .fixes(&state.edited);
    assert!(matches!(
        fixes.as_slice(),
        [QuickFix::ReplaceText { with, .. }] if with == "Wi-Fi"
    ));

    state.toggle_speaker(1);
    assert_eq!(state.review.open(), 2);
    assert_eq!(state.review.hidden_open(), 1);
    assert!(state.review.item(row(0)).is_some());
    assert!(state.review.item(row(1)).is_some());
    state.clear_speaker_filter();
    assert_eq!(state.review.hidden_open(), 0);

    state.apply_edit_op(EditOp::SetRowText {
        row: row(0),
        text: "直した".to_owned(),
    });
    assert!(state.review.item(row(0)).is_none());
    assert!(state.review.item(row(1)).is_some());
    let mut tx = Tx::default();
    state.undo_transcript_edit(&mut tx);
    assert!(state.review.item(row(0)).is_some());

    let moved = Span::new(SamplePos::new(1_000), SamplePos::new(12_000)).unwrap();
    state.apply_edit_op(EditOp::SetRowSpan {
        row: row(0),
        span: moved,
    });
    assert_eq!(
        state
            .review
            .item(row(0))
            .map(|item| item.findings[0].diagnostic.anchor),
        Some(moved)
    );

    state.open_session(&b);
    assert!(state.review.item(row(0)).is_none());
    state.open_session(&a);
    assert!(state.review.item(row(0)).is_some());
    assert!(state.review.item(row(1)).is_some());
}

#[test]
fn hand_edits_survive_vocabulary_changes_on_reopen() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../umayado-sessions/tests/fixtures/vocabulary-library");
    copy_tree(&fixture, &root);
    let id = SessionId::parse("c4ba2f0f35bf0e14613060f1b166fe0b").unwrap();
    let txt_path = temp.path().join("kaigi.txt");
    let library = open_library(&root);
    library
        .update(&id, |session| {
            session.output = txt_path.to_string_lossy().into_owned();
        })
        .unwrap();
    let expected_txt = "[話者1] 手で直した行です。ワイファイの確認です。\n[話者1] 今日の会議を始めます。\n[話者2] よろしくお願いします。\n[話者2] まず予算の話をしましょう。\n[話者1] 来月の予算は、300万円を予定しています。\n[話者2] わかりました。\n[話者2] 資料は金曜日までに送ります。\n[話者1] ありがとうございます。\n[話者1] それでは終わります。\n";
    fs::write(&txt_path, expected_txt).unwrap();
    let edits_path = root.join("records").join(id.as_str()).join("edits");
    let edits_before = fs::read(&edits_path).unwrap();
    let expected_rows = [
        "手で直した行です。ワイファイの確認です。",
        "今日の会議を始めます。",
        "よろしくお願いします。",
        "まず予算の話をしましょう。",
        "来月の予算は、300万円を予定しています。",
        "わかりました。",
        "資料は金曜日までに送ります。",
        "ありがとうございます。",
        "それでは終わります。",
    ];
    let mut state = state_at(&root);
    state.open_session(&id);
    assert_eq!(edited_texts(&state), expected_rows);
    assert_eq!(fs::read(&edits_path).unwrap(), edits_before);
    assert_eq!(fs::read_to_string(&txt_path).unwrap(), expected_txt);
    drop(state);

    library.load_vocabulary().unwrap();
    library
        .save_vocabulary(
            &Vocabulary::decode("光の玉=ヒカリノタマ,ヒカリ\nAPI=エーピーアイ\n確認中=確認")
                .unwrap(),
        )
        .unwrap();
    let mut state = state_at(&root);
    state.open_session(&id);
    assert_eq!(edited_texts(&state), expected_rows);
    assert_eq!(fs::read(&edits_path).unwrap(), edits_before);
    assert_eq!(fs::read_to_string(&txt_path).unwrap(), expected_txt);

    let mut reasons = Vec::new();
    let mut fixes = Vec::new();
    for item in state.review.items() {
        for finding in &item.findings {
            if let Finding::Candidate {
                source: CandidateSource::Glossary,
                reason,
                fixes: candidate_fixes,
            } = &finding.diagnostic.finding
            {
                reasons.push(reason.clone());
                fixes.extend(candidate_fixes.iter().cloned());
            }
        }
    }
    assert_eq!(reasons, ["登録用語 「Wi-Fi」 に置換"]);
    assert_eq!(
        fixes,
        [QuickFix::ReplaceText {
            row: row(0),
            before: "手で直した行です。ワイファイの確認です。".to_owned(),
            range: 27..42,
            with: "Wi-Fi".to_owned(),
        }]
    );
    state.review_apply(&fixes[0], &mut Tx::default());
    let mut expected_after = expected_rows;
    expected_after[0] = "手で直した行です。Wi-Fiの確認です。";
    assert_eq!(edited_texts(&state), expected_after);
}

#[test]
fn review_step_walks_open_rows_in_audio_order_and_wraps() {
    let Some((_temp, _root, _id, mut state)) = open_review_fixture() else {
        return;
    };
    assert_eq!(state.review.open(), 2);
    let mut tx = Tx::default();

    state.review_step(Step::Next, &mut tx);
    assert_eq!(state.selected, Some(row(1)));
    state.review_step(Step::Next, &mut tx);
    assert_eq!(state.selected, Some(row(2)));
    state.review_step(Step::Next, &mut tx);
    assert_eq!(state.selected, Some(row(1)));
    state.review_step(Step::Previous, &mut tx);
    assert_eq!(state.selected, Some(row(2)));
}

#[test]
fn review_apply_assign_speaker_and_undo_restores_speaker_and_diagnostic() {
    let Some((_temp, _root, _id, mut state)) = open_review_fixture() else {
        return;
    };
    let mut tx = Tx::default();
    state.review_step(Step::Next, &mut tx);
    assert_eq!(state.selected, Some(row(1)));
    let Some(fix) = state.review.item(row(1)).and_then(|item| {
        item.fixes(&state.edited).into_iter().find(|fix| {
            matches!(
                fix,
                QuickFix::AssignSpeaker { speaker, .. } if speaker.value() == 1
            )
        })
    }) else {
        return;
    };

    state.review_apply(&fix, &mut tx);
    assert_eq!(
        state.edited.row(row(1)).map(|entry| entry.speaker.clone()),
        Some(RowSpeaker::Single(1))
    );
    assert_eq!(state.review.open(), 1);
    assert_eq!(state.edits.active_ops().len(), 1);

    assert!(on_key(&mut state, &command_event('z'), &mut tx));
    assert_eq!(
        state.edited.row(row(1)).map(|entry| entry.speaker.clone()),
        Some(RowSpeaker::Unknown)
    );
    assert_eq!(state.review.open(), 2);
    assert!(state.edits.active_ops().is_empty());
    assert!(state.review.item(row(1)).is_some_and(ReviewItem::is_open));
}

#[test]
fn stale_review_fix_is_rejected_without_changing_the_row() {
    let Some((_temp, _root, _id, mut state)) = open_review_fixture() else {
        return;
    };
    let mut tx = Tx::default();
    let Some(fix) = state.review.item(row(1)).and_then(|item| {
        item.fixes(&state.edited).into_iter().find(|fix| {
            matches!(
                fix,
                QuickFix::AssignSpeaker { speaker, .. } if speaker.value() == 1
            )
        })
    }) else {
        return;
    };
    let Some(speaker) = SpeakerId::new(2) else {
        return;
    };
    let _ = state.push_edit_op(EditOp::SetRowSpeaker {
        row: row(1),
        speaker: SpeakerChoice::Single(speaker),
    });
    let ops = state.edits.active_ops().len();
    assert_eq!(state.review.open(), 1);

    state.review_apply(&fix, &mut tx);
    assert_eq!(
        state.edited.row(row(1)).map(|entry| entry.speaker.clone()),
        Some(RowSpeaker::Single(2))
    );
    assert_eq!(state.edits.active_ops().len(), ops);
    assert_eq!(state.review.open(), 1);
    assert_eq!(
        state.transient_error.as_deref(),
        Some("行の内容が変更されたため、この候補は適用できません。")
    );
}

#[test]
fn decisions_persist_reopen_last_and_survive_restart() {
    let Some((_temp, root, id, mut state)) = open_review_fixture() else {
        return;
    };
    let mut tx = Tx::default();
    let review_path = root.join("records").join(id.as_str()).join("review");

    state.review_step(Step::Next, &mut tx);
    state.review_decide(Decision::Confirmed, &mut tx);
    assert_eq!(last_row(&state), Some(row(1)));
    assert_eq!(state.review.open(), 1);
    assert_eq!(state.review.checked(), 1);
    assert_eq!(state.selected, Some(row(2)));
    let text = fs::read_to_string(&review_path).unwrap_or_default();
    assert!(text.contains("mark|confirmed|speaker_unknown|"));

    state.review_decide(Decision::Dismissed, &mut tx);
    assert_eq!(last_row(&state), Some(row(2)));
    assert_eq!(state.review.open(), 0);
    assert_eq!(state.review.checked(), 2);
    let text = fs::read_to_string(&review_path).unwrap_or_default();
    assert!(text.contains("mark|dismissed|speaker_overlap|"));

    state.review_reopen_last(&mut tx);
    assert_eq!(state.review_last, None);
    assert_eq!(state.review.open(), 1);
    assert_eq!(state.review.checked(), 1);
    assert_eq!(state.selected, Some(row(2)));
    let text = fs::read_to_string(&review_path).unwrap_or_default();
    assert!(text.contains("speaker_unknown"));
    assert!(!text.contains("speaker_overlap"));

    drop(state);
    let mut reopened = state_at(&root);
    reopened.open_session(&id);
    assert_eq!(reopened.review.open(), 1);
    assert_eq!(reopened.review.checked(), 1);
    assert_eq!(reopened.review_last, None);
    let Some(item) = reopened.review.item(row(1)) else {
        return;
    };
    assert!(!item.is_open());
    assert!(
        item.findings
            .iter()
            .any(|finding| finding.decision == Some(Decision::Confirmed))
    );
}

#[test]
fn failed_review_save_rolls_back_memory_and_reports_the_error() {
    let Some((temp, root, id, mut state)) = open_review_fixture() else {
        return;
    };
    let mut tx = Tx::default();
    state.flush_sessions();
    state.review_step(Step::Next, &mut tx);
    let selected = state.selected;
    let before_store = state.review_store.clone();
    let before_open = state.review.open();
    let folder = root.join("records").join(id.as_str());
    let backup = root.join("records").join("moved");
    fs::rename(&folder, &backup).ok();

    state.review_decide(Decision::Confirmed, &mut tx);
    assert_eq!(state.review_store, before_store);
    assert_eq!(state.review.open(), before_open);
    assert_eq!(state.selected, selected);
    assert_eq!(state.review_last, None);
    assert!(
        state
            .transient_error
            .as_deref()
            .is_some_and(|message| !message.is_empty())
    );
    drop(temp);
}

#[test]
fn hidden_open_count_jumps_to_first_hidden_and_clears_the_filter() {
    let Some((_temp, _root, _id, mut state)) = open_review_fixture() else {
        return;
    };
    let mut tx = Tx::default();
    state.toggle_speaker(1);
    assert_eq!(state.review.open(), 2);
    assert_eq!(state.review.hidden_open(), 1);

    state.review_reveal_hidden(&mut tx);
    assert!(state.speaker_filter.is_all());
    assert_eq!(state.selected, Some(row(1)));
    assert_eq!(state.review.hidden_open(), 0);
    assert_eq!(state.review.open(), 2);
}

#[test]
fn review_shortcuts_work_outside_text_edit_and_are_blocked_inside_it() {
    let Some((_temp, _root, _id, mut state)) = open_review_fixture() else {
        return;
    };
    let mut tx = Tx::default();
    assert!(on_key(&mut state, &key_event("]"), &mut tx));
    assert_eq!(state.selected, Some(row(1)));
    assert!(on_key(&mut state, &key_event("["), &mut tx));
    assert_eq!(state.selected, Some(row(2)));
    assert!(on_key(&mut state, &key_event("]"), &mut tx));
    assert_eq!(state.selected, Some(row(1)));
    assert!(!on_key(&mut state, &command_event('c'), &mut tx));

    assert!(on_key(&mut state, &key_event("c"), &mut tx));
    assert_eq!(state.review.open(), 1);
    assert_eq!(last_row(&state), Some(row(1)));
    assert_eq!(state.selected, Some(row(2)));
    assert!(on_key(&mut state, &key_event("x"), &mut tx));
    assert_eq!(state.review.open(), 0);
    assert_eq!(last_row(&state), Some(row(2)));

    let Some((_temp2, _root2, _id2, mut editing)) = open_review_fixture() else {
        return;
    };
    editing.selected = Some(row(1));
    editing.start_row_edit(row(1), &mut tx);
    assert!(editing.row_edit.is_some());
    let open = editing.review.open();
    let store = editing.review_store.clone();
    assert!(!on_key(&mut editing, &key_event("]"), &mut tx));
    assert!(!on_key(&mut editing, &key_event("["), &mut tx));
    assert!(!on_key(&mut editing, &key_event("c"), &mut tx));
    assert!(!on_key(&mut editing, &key_event("x"), &mut tx));
    assert_eq!(editing.selected, Some(row(1)));
    assert_eq!(editing.review.open(), open);
    assert_eq!(editing.review_store, store);
}

#[test]
fn damaged_review_file_shows_notice_without_blocking_edits_or_export() {
    let Ok(temp) = tempfile::tempdir() else {
        return;
    };
    let root = temp.path().join("data");
    let Some((id, _audio)) = review_fixture(temp.path(), &root) else {
        return;
    };
    let review_path = root.join("records").join(id.as_str()).join("review");
    fs::write(&review_path, "version=1\nmark|broken").ok();
    let mut state = state_at(&root);
    state.open_session(&id);
    assert!(matches!(
        state.notice(),
        Some((Notice::ReviewDamaged, ref message)) if message.contains("破損")
    ));
    assert_eq!(state.transcript().rows().len(), 3);

    let _ = state.push_edit_op(EditOp::SetRowText {
        row: row(0),
        text: "直した発言".to_owned(),
    });
    assert_eq!(
        state.edited.row(row(0)).map(|entry| entry.text.as_str()),
        Some("直した発言")
    );
    let mut tx = Tx::default();
    state.export_manual(&mut tx);
    let exported = fs::read_to_string(temp.path().join("out.txt")).unwrap_or_default();
    assert!(exported.contains("直した発言"));
    assert!(matches!(state.notice(), Some((Notice::ReviewDamaged, _))));
}

fn settle_frames(runtime: &mut rune::Runtime<UiState>, count: usize) {
    for _ in 0..count {
        runtime.frame(1.0 / 60.0);
    }
}

fn has_key(runtime: &rune::Runtime<UiState>, key: &str) -> bool {
    runtime
        .elements()
        .into_iter()
        .any(|element| !element.exiting && element.key.as_deref() == Some(key))
}

fn element(runtime: &rune::Runtime<UiState>, key: &str) -> Option<rune::ElementInfo> {
    runtime
        .elements()
        .into_iter()
        .find(|element| !element.exiting && element.key.as_deref() == Some(key))
}

#[test]
fn review_bar_renders_locked_controls_ruler_and_row_reasons() {
    let Some((_temp, _root, _id, state)) = open_review_fixture() else {
        return;
    };
    let mut runtime = rune::Runtime::new(state, view, (1000.0, 700.0), rune::Env::new(true, 1.0));
    runtime.poll = Some(poll);
    runtime.on_key = Some(on_key);
    settle_frames(&mut runtime, 4);
    for key in [
        "review-bar",
        "review-ruler",
        "review-prev",
        "review-next",
        "review-count",
        "review-coverage",
        "review-tick-row-1-0",
        "review-tick-row-2-0",
        "row-review-row-1-0",
        "row-review-row-2-0",
    ] {
        assert!(has_key(&runtime, key), "missing {key}");
    }

    runtime.update(|state, tx| state.review_go_to(row(1), tx));
    settle_frames(&mut runtime, 4);
    for key in [
        "review-reason",
        "review-confirm",
        "review-dismiss",
        "review-fix-speaker-1",
        "review-speaker-more",
    ] {
        assert!(has_key(&runtime, key), "missing {key}");
    }

    runtime.update(|state, _| state.toggle_speaker(1));
    settle_frames(&mut runtime, 4);
    assert!(has_key(&runtime, "review-hidden"));
    runtime.update(|state, tx| state.review_reveal_hidden(tx));
    settle_frames(&mut runtime, 4);
    assert!(!has_key(&runtime, "review-hidden"));
    assert_eq!(runtime.state.selected, Some(row(1)));

    runtime.update(|state, tx| state.review_decide(Decision::Confirmed, tx));
    settle_frames(&mut runtime, 4);
    assert!(has_key(&runtime, "review-reopen-last"));
    runtime.update(|state, tx| state.review_go_to(row(1), tx));
    settle_frames(&mut runtime, 4);
    assert!(has_key(&runtime, "review-clear"));
    assert!(!has_key(&runtime, "row-review-row-1-0"));
}

#[test]
fn transient_review_read_failure_does_not_erase_saved_marks() {
    let Some((_temp, root, id, mut state)) = open_review_fixture() else {
        return;
    };
    let mut tx = Tx::default();
    let review_path = root.join("records").join(id.as_str()).join("review");
    state.review_go_to(row(1), &mut tx);
    state.review_decide(Decision::Confirmed, &mut tx);
    let saved = fs::read(&review_path).unwrap_or_default();
    assert!(String::from_utf8_lossy(&saved).contains("mark|confirmed|speaker_unknown|"));
    drop(state);

    fs::remove_file(&review_path).unwrap();
    fs::create_dir(&review_path).unwrap();
    let mut state = state_at(&root);
    state.open_session(&id);
    assert_eq!(state.review_store, ReviewStore::default());
    assert!(state.transient_error.is_some());

    fs::remove_dir(&review_path).unwrap();
    fs::write(&review_path, &saved).unwrap();
    state.review_go_to(row(2), &mut tx);
    state.review_decide(Decision::Dismissed, &mut tx);

    let loaded = open_library(&root).load_review(&id).expect("review reload");
    let text = loaded.store.encode();
    assert!(text.contains("count=2|"), "{text}");
    assert!(text.contains("mark|confirmed|speaker_unknown|"), "{text}");
    assert!(text.contains("mark|dismissed|speaker_overlap|"), "{text}");
    assert_eq!(state.review_store, loaded.store);
    assert_eq!(state.review.open(), 0);
    assert_eq!(state.review.checked(), 2);
}

#[test]
fn two_windows_deciding_different_rows_both_persist() {
    let Some((_temp, root, id, mut first)) = open_review_fixture() else {
        return;
    };
    let mut second = state_at(&root);
    second.open_session(&id);
    let mut tx = Tx::default();

    first.review_go_to(row(1), &mut tx);
    first.review_decide(Decision::Confirmed, &mut tx);
    second.review_go_to(row(2), &mut tx);
    second.review_decide(Decision::Dismissed, &mut tx);

    let loaded = open_library(&root).load_review(&id).expect("review reload");
    let text = loaded.store.encode();
    assert!(text.contains("count=2|"), "{text}");
    assert!(text.contains("mark|confirmed|speaker_unknown|"), "{text}");
    assert!(text.contains("mark|dismissed|speaker_overlap|"), "{text}");
    assert_eq!(second.review_store, loaded.store);
    assert_eq!(second.review.open(), 0);
    assert_eq!(second.review.checked(), 2);

    let mut reopened = state_at(&root);
    reopened.open_session(&id);
    assert_eq!(reopened.review.open(), 0);
    assert_eq!(reopened.review.checked(), 2);
}

#[test]
fn starting_a_new_session_clears_previous_review_state() {
    let Ok(temp) = tempfile::tempdir() else {
        return;
    };
    let root = temp.path().join("data");
    let Some((id_a, _audio)) = review_fixture(temp.path(), &root) else {
        return;
    };
    let review_path = root.join("records").join(id_a.as_str()).join("review");
    fs::write(&review_path, "version=1\nmark|broken").ok();
    let mut state = state_at(&root);
    state.open_session(&id_a);
    assert!(matches!(state.notice(), Some((Notice::ReviewDamaged, _))));
    let mut tx = Tx::default();
    state.review_step(Step::Next, &mut tx);
    state.review_decide(Decision::Confirmed, &mut tx);
    assert_ne!(state.review_store, ReviewStore::default());
    assert!(state.review_damaged_notice.is_some());
    assert_eq!(last_row(&state), Some(row(1)));

    state.prepare_demo_and_start();
    let Some(id_b) = state.open_session_id().cloned() else {
        return;
    };
    assert_ne!(id_b, id_a);
    assert_eq!(state.review_store, ReviewStore::default());
    assert_eq!(state.review_damaged_notice, None);
    assert_eq!(state.review_last, None);
    assert!(!matches!(state.notice(), Some((Notice::ReviewDamaged, _))));
    let loaded = open_library(&root).load_review(&id_b).expect("new review");
    assert_eq!(loaded.store, ReviewStore::default());
    assert_eq!(loaded.status, ReviewStatus::Clean);
}

#[test]
fn retrying_a_failed_session_reloads_its_saved_review_store() {
    let Ok(temp) = tempfile::tempdir() else {
        return;
    };
    let root = temp.path().join("data");
    let audio = write_audio(temp.path(), "失敗.wav");
    let library = open_library(&root);
    let failed = with_speakers(stored_session(
        SessionStatus::Failed {
            failure: Failure::Refused("理由".to_owned()),
            reached: SamplePos::ZERO,
            settled: SamplePos::ZERO,
        },
        &audio,
        temp.path(),
        1_700_000_000_000,
    ));
    let Ok(id) = library.create(failed) else {
        return;
    };
    let Some(anchor) = Span::new(SamplePos::new(0), SamplePos::new(16_000)) else {
        return;
    };
    let row_key = RowKey { region: 0, line: 0 };
    let row = EditedRow {
        id: RowId::Recognised(row_key),
        ordinal_index: 0,
        span: anchor,
        speaker: RowSpeaker::Unknown,
        text: "本文".to_owned(),
        tokens: Vec::new(),
        provisional: false,
    };
    let key = Diagnostic::new(row_key, anchor, Finding::SpeakerUnknown, row.text.clone()).key(&row);
    let mut saved = ReviewStore::default();
    saved.decide(Suppression {
        key,
        decision: Decision::Confirmed,
    });
    library.save_review(&id, &saved).expect("save review");

    let mut state = state_at(&root);
    state.install_demo_models(demo_data::demo_catalog());
    state.open_session(&id);
    assert!(state.shows_workbench());
    state.leave_setup();
    assert_eq!(state.open_session_id(), Some(&id));
    assert_eq!(state.review_store, saved);
    state.setup_again();
    assert_eq!(state.review_store, ReviewStore::default());
    state.start_job();
    assert_eq!(state.open_session_id(), Some(&id));
    assert_eq!(state.review_store, saved);
    let loaded = open_library(&root)
        .load_review(&id)
        .expect("reloaded review");
    assert_eq!(loaded.store, saved);
}

#[test]
fn reopen_last_clears_only_the_latest_decision_on_a_multi_finding_row() {
    let Ok(temp) = tempfile::tempdir() else {
        return;
    };
    let root = temp.path().join("data");
    let Some((id, _audio)) = long_row_fixture(temp.path(), &root, false) else {
        return;
    };
    let mut state = state_at(&root);
    state.open_session(&id);
    let mut tx = Tx::default();
    let target = row(0);
    assert_eq!(state.review.open(), 1);
    let Some(speaker) = SpeakerId::new(1) else {
        return;
    };
    let _ = state.push_edit_op(EditOp::SetRowSpeaker {
        row: target,
        speaker: SpeakerChoice::Single(speaker),
    });
    let Some(item) = state.review.item(target) else {
        return;
    };
    assert_eq!(item.findings.len(), 1);
    state.review_go_to(target, &mut tx);
    state.review_decide(Decision::Confirmed, &mut tx);
    let cut_key = state
        .review
        .item(target)
        .and_then(|item| {
            item.findings
                .iter()
                .find(|finding| matches!(finding.diagnostic.finding, Finding::RegionCut))
        })
        .map(|finding| finding.key);
    let Some(cut_key) = cut_key else {
        return;
    };
    assert_eq!(
        state.review_store.decision(cut_key),
        Some(Decision::Confirmed)
    );

    let _ = state.push_edit_op(EditOp::SetRowSpeaker {
        row: target,
        speaker: SpeakerChoice::Unknown,
    });
    let Some(item) = state.review.item(target) else {
        return;
    };
    assert_eq!(item.findings.len(), 2);
    let Some(unknown_key) = item
        .findings
        .iter()
        .find(|finding| matches!(finding.diagnostic.finding, Finding::SpeakerUnknown))
        .map(|finding| finding.key)
    else {
        return;
    };
    state.review_decide(Decision::Dismissed, &mut tx);
    assert_eq!(
        state.review_last.as_ref().map(|last| last.keys.clone()),
        Some(vec![unknown_key])
    );
    assert_eq!(state.review.open(), 0);

    state.review_reopen_last(&mut tx);
    let Some(item) = state.review.item(target) else {
        return;
    };
    let cut = item
        .findings
        .iter()
        .find(|finding| matches!(finding.diagnostic.finding, Finding::RegionCut));
    let unknown = item
        .findings
        .iter()
        .find(|finding| matches!(finding.diagnostic.finding, Finding::SpeakerUnknown));
    assert_eq!(
        cut.map(|finding| finding.decision),
        Some(Some(Decision::Confirmed))
    );
    assert_eq!(unknown.map(|finding| finding.decision), Some(None));
    assert!(item.is_open());
    assert_eq!(
        state.review_store.decision(cut_key),
        Some(Decision::Confirmed)
    );
    assert_eq!(state.review_store.decision(unknown_key), None);
    let loaded = open_library(&root).load_review(&id).expect("disk review");
    assert_eq!(loaded.store, state.review_store);
    let text = loaded.store.encode();
    assert!(text.contains("mark|confirmed|region_cut|"), "{text}");
    assert!(!text.contains("speaker_unknown"), "{text}");
}

#[test]
fn reopen_last_clears_decision_when_speaker_fix_hid_the_finding_and_undo_reopens_the_row() {
    let Some((_temp, root, id, mut state)) = open_review_fixture() else {
        return;
    };
    let mut tx = Tx::default();
    state.review_go_to(row(1), &mut tx);
    state.review_decide(Decision::Confirmed, &mut tx);
    assert!(state.review_store.encode().contains("speaker_unknown"));
    let Some(speaker) = SpeakerId::new(1) else {
        return;
    };
    let _ = state.push_edit_op(EditOp::SetRowSpeaker {
        row: row(1),
        speaker: SpeakerChoice::Single(speaker),
    });
    assert!(state.review.item(row(1)).is_none());
    assert_eq!(last_row(&state), Some(row(1)));

    state.review_reopen_last(&mut tx);
    assert_eq!(state.review_last, None);
    let loaded = open_library(&root).load_review(&id).expect("disk review");
    assert!(!loaded.store.encode().contains("speaker_unknown"));
    assert_eq!(state.review_store, loaded.store);

    assert!(on_key(&mut state, &command_event('z'), &mut tx));
    let Some(item) = state.review.item(row(1)) else {
        return;
    };
    assert!(item.is_open());
    assert_eq!(
        item.findings
            .iter()
            .find(|finding| matches!(finding.diagnostic.finding, Finding::SpeakerUnknown))
            .map(|finding| finding.decision),
        Some(None)
    );
}

#[test]
fn review_clear_removes_marks_on_disk_and_clears_last() {
    let Some((_temp, root, id, mut state)) = open_review_fixture() else {
        return;
    };
    let mut tx = Tx::default();
    state.review_go_to(row(1), &mut tx);
    state.review_decide(Decision::Confirmed, &mut tx);
    assert_eq!(last_row(&state), Some(row(1)));
    assert!(state.review_store.encode().contains("speaker_unknown"));

    state.review_clear(row(1), &mut tx);
    assert_eq!(state.review_last, None);
    assert_eq!(state.review_store, ReviewStore::default());
    assert_eq!(state.review.open(), 2);
    assert_eq!(state.review.checked(), 0);
    let loaded = open_library(&root).load_review(&id).expect("disk review");
    assert_eq!(loaded.store, ReviewStore::default());
    assert!(!loaded.store.encode().contains("speaker_unknown"));
    assert!(state.review.item(row(1)).is_some_and(ReviewItem::is_open));
}

#[test]
fn review_reasons_render_on_bar_and_row() {
    let Some((_temp, _root, _id, state)) = open_review_fixture() else {
        return;
    };
    let mut runtime = rune::Runtime::new(state, view, (1000.0, 700.0), rune::Env::new(true, 1.0));
    runtime.poll = Some(poll);
    runtime.on_key = Some(on_key);
    settle_frames(&mut runtime, 4);
    let row_one = element(&runtime, "row-review-row-1-0")
        .and_then(|element| element.text)
        .unwrap_or_default();
    assert!(row_one.contains("話者不明"), "{row_one}");
    let row_two = element(&runtime, "row-review-row-2-0")
        .and_then(|element| element.text)
        .unwrap_or_default();
    assert!(row_two.contains("話者が重複"), "{row_two}");

    runtime.update(|state, tx| state.review_go_to(row(1), tx));
    settle_frames(&mut runtime, 4);
    let bar = element(&runtime, "review-reason")
        .and_then(|element| element.text)
        .unwrap_or_default();
    assert!(bar.contains("話者不明"), "{bar}");
}
