use std::fs;
use std::path::Path;

use umayado_ui_model::review::{QuickFix, ReviewItem};

use super::sessions_tests::{
    JournalFixture, open_library, state_at, stored_session, with_speakers, write_audio,
};
use super::*;

fn row(region: usize) -> RowId {
    RowId::Recognised(RowKey { region, line: 0 })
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
        Some("行が変わったため、この候補は使えません。")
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
    assert_eq!(state.review_last, Some(row(1)));
    assert_eq!(state.review.open(), 1);
    assert_eq!(state.review.checked(), 1);
    assert_eq!(state.selected, Some(row(2)));
    let text = fs::read_to_string(&review_path).unwrap_or_default();
    assert!(text.contains("mark|confirmed|speaker_unknown|"));

    state.review_decide(Decision::Dismissed, &mut tx);
    assert_eq!(state.review_last, Some(row(2)));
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
    assert_eq!(state.review_last, Some(row(1)));
    assert_eq!(state.selected, Some(row(2)));
    assert!(on_key(&mut state, &key_event("x"), &mut tx));
    assert_eq!(state.review.open(), 0);
    assert_eq!(state.review_last, Some(row(2)));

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
        Some((Notice::ReviewDamaged, ref message)) if message.contains("壊れ")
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
