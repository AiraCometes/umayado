use proptest::prelude::*;
use umayado_core::speakers::{Recognition, Token, Turn};
use umayado_core::{SamplePos, Span};

use super::*;
use crate::projection::{
    Fact, HeardRegion, Mode, RowKey, RowSpeaker, SettledTurns, TranscriptProjection,
};
use crate::shown::edited_heard_row;
use crate::test_config;

fn span(start: u64, end: u64) -> Span {
    Span::new(SamplePos::new(start), SamplePos::new(end)).expect("valid span")
}

fn key(region: usize, line: usize) -> RowKey {
    RowKey { region, line }
}

fn recognised(region: usize, line: usize) -> RowId {
    RowId::Recognised(key(region, line))
}

fn inserted(id: u64) -> InsertedRowId {
    InsertedRowId::new(id)
}

fn edited_row(id: RowId, span_value: Span) -> EditedRow {
    EditedRow {
        id,
        ordinal_index: 0,
        span: span_value,
        speaker: RowSpeaker::Plain,
        text: String::new(),
        tokens: Vec::new(),
        provisional: false,
    }
}

fn speaker(id: usize) -> SpeakerId {
    SpeakerId::new(id).expect("nonzero speaker")
}

fn region(start: u64, end: u64, text: &str) -> Fact {
    Fact::RegionHeard(HeardRegion {
        span: span(start, end),
        heard: Recognition::from(text.to_owned()),
    })
}

fn settled(turns: &[(u64, u64, u32)], watermark: u64) -> Fact {
    Fact::TurnsSettled(SettledTurns {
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

fn diarized_projection() -> TranscriptProjection {
    let mut projection = TranscriptProjection::new(Mode::Diarized);
    projection.ingest([
        region(0, 100, "二人"),
        region(200, 300, "一人"),
        settled(&[(0, 100, 0), (0, 100, 1), (200, 300, 0)], 300),
        Fact::Finished,
    ]);
    projection
}

fn plain_projection() -> TranscriptProjection {
    let mut projection = TranscriptProjection::new(Mode::Plain);
    projection.ingest([
        region(0, 100, "最初"),
        region(100, 200, "次"),
        Fact::Finished,
    ]);
    projection
}

#[test]
fn inserted_row_and_speaker_ids_have_stable_display_and_values() {
    let row = inserted(7);
    assert_eq!(row.value(), 7);
    assert_eq!(row.to_string(), "7");
    assert_eq!(SpeakerId::new(0), None);
    let three = speaker(3);
    assert_eq!(three.value(), 3);
    assert_eq!(three.default_name(), "話者3");
    assert_eq!(three.to_string(), "3");
    assert_eq!(RowSpeaker::from(SpeakerChoice::Plain), RowSpeaker::Plain);
    assert_eq!(
        RowSpeaker::from(SpeakerChoice::Single(speaker(2))),
        RowSpeaker::Single(2)
    );
    assert_eq!(
        RowSpeaker::from(SpeakerChoice::Unknown),
        RowSpeaker::Unknown
    );
}

#[test]
fn names_and_row_text_are_single_line_and_trimmed_where_needed() {
    assert_eq!(
        validate_speaker_name("  太郎\n次郎  "),
        Ok("太郎 次郎".to_owned())
    );
    for bad in ["", "   ", "\n\r"] {
        let error = validate_speaker_name(bad).expect_err("empty name");
        assert_eq!(error, SpeakerNameError::Empty);
        assert_eq!(error.japanese(), "話者名を入力してください。");
        assert_eq!(error.to_string(), "話者名を入力してください。");
    }
    assert_eq!(sanitize_row_text("一行目\n二行目\r三"), "一行目 二行目 三");
    assert!(!EditsDecodeError::UnsupportedVersion.japanese().is_empty());
    assert!(!EditsDecodeError::Damaged.japanese().is_empty());
    assert_eq!(
        EditsDecodeError::Damaged.to_string(),
        EditsDecodeError::Damaged.japanese()
    );
}

#[test]
fn history_push_undo_redo_truncates_and_tracks_future_ids() {
    let mut history = EditHistory::new();
    assert!(history.is_empty());
    assert_eq!(history.cursor(), 0);
    assert!(!history.can_undo());
    assert!(!history.can_redo());
    assert!(!history.undo());
    assert!(!history.redo());
    assert_eq!(history.next_inserted_row_id(), inserted(1));
    assert_eq!(history.max_speaker_id(), None);

    let first = EditOp::InsertRow {
        id: inserted(4),
        after: InsertAnchor::Start,
        span: span(0, 10),
        speaker: SpeakerChoice::Single(speaker(7)),
        text: "一".to_owned(),
    };
    let second = EditOp::DeleteRow {
        row: recognised(0, 0),
    };
    let third = EditOp::RenameSpeaker {
        speaker: speaker(2),
        name: Some("次".to_owned()),
    };
    history.push(first.clone());
    assert!(!history.is_empty());
    assert_eq!(history.cursor(), 1);
    assert!(history.can_undo());
    assert!(!history.can_redo());
    assert_eq!(history.next_inserted_row_id(), inserted(5));
    assert_eq!(history.max_speaker_id(), Some(speaker(7)));

    history.push(second);
    assert_eq!(history.cursor(), 2);
    assert!(history.undo());
    assert_eq!(history.cursor(), 1);
    assert!(history.can_redo());
    assert_eq!(history.active_ops(), std::slice::from_ref(&first));
    assert!(history.undo());
    assert_eq!(history.cursor(), 0);
    assert!(!history.can_undo());
    assert!(!history.undo());
    assert!(history.redo());
    assert_eq!(history.cursor(), 1);
    assert!(history.redo());
    assert_eq!(history.cursor(), 2);
    assert!(!history.redo());

    assert!(history.undo());
    history.push(third.clone());
    assert_eq!(history.ops(), &[first, third]);
    assert_eq!(history.cursor(), 2);
    assert_eq!(history.max_speaker_id(), Some(speaker(7)));

    let mut created = EditHistory::new();
    created.push(EditOp::CreateSpeakerForRow {
        row: recognised(1, 0),
        speaker: speaker(5),
        name: "五".to_owned(),
    });
    assert_eq!(created.max_speaker_id(), Some(speaker(5)));
    assert!(created.undo());
    assert_eq!(created.max_speaker_id(), Some(speaker(5)));
}

fn sample_history() -> EditHistory {
    let mut history = EditHistory::new();
    for op in [
        EditOp::SetRowText {
            row: recognised(3, 2),
            text: "一行目\n二行目|%|\u{0001}\u{0085}😀".to_owned(),
        },
        EditOp::SetRowSpeaker {
            row: recognised(0, 1),
            speaker: SpeakerChoice::Plain,
        },
        EditOp::SetRowSpeaker {
            row: recognised(1, 0),
            speaker: SpeakerChoice::Unknown,
        },
        EditOp::RenameSpeaker {
            speaker: speaker(9),
            name: Some("  名前\n太郎 ".to_owned()),
        },
        EditOp::RenameSpeaker {
            speaker: speaker(4),
            name: None,
        },
        EditOp::RenameSpeaker {
            speaker: speaker(5),
            name: Some(String::new()),
        },
        EditOp::DeleteRow {
            row: RowId::Inserted(inserted(8)),
        },
        EditOp::InsertRow {
            id: inserted(12),
            after: InsertAnchor::Start,
            span: span(10, 20),
            speaker: SpeakerChoice::Single(speaker(6)),
            text: "挿入 % | \r\n \u{007f}".to_owned(),
        },
        EditOp::SetRowSpan {
            row: RowId::Inserted(inserted(12)),
            span: span(30, 45),
        },
        EditOp::InsertRow {
            id: inserted(13),
            after: InsertAnchor::AfterRegion(2),
            span: span(0, 0),
            speaker: SpeakerChoice::Plain,
            text: String::new(),
        },
        EditOp::InsertRowWithSpeaker {
            id: inserted(14),
            after: InsertAnchor::AfterRow(recognised(2, 1)),
            span: span(55, 65),
            speaker: speaker(16),
            speaker_name: "新規\n太郎|% ".to_owned(),
            text: "話者ごと挿入".to_owned(),
        },
        EditOp::CreateSpeakerForRow {
            row: recognised(4, 4),
            speaker: speaker(15),
            name: "新規\n話者".to_owned(),
        },
    ] {
        history.push(op);
    }
    history
}

#[test]
fn every_op_round_trips_strictly_and_leniently() {
    let mut history = sample_history();
    let encoded = history.encode();
    assert!(encoded.starts_with("version=1\ncursor=12|crc="));
    assert_eq!(encoded.lines().count(), 2 + history.ops().len());
    assert!(
        encoded
            .lines()
            .skip(2)
            .all(|line| line.starts_with("op|") && line.contains("|crc="))
    );
    assert_eq!(EditHistory::decode_strict(&encoded), Ok(history.clone()));
    let lenient = EditHistory::decode_lenient(&encoded).expect("lenient decodes");
    assert_eq!(lenient.damaged_lines, 0);
    assert!(!lenient.cursor_damaged);
    assert_eq!(lenient.history, history);

    assert!(history.undo());
    let undecoded = history.encode();
    assert_eq!(EditHistory::decode_strict(&undecoded), Ok(history));
}

#[test]
fn empty_and_damaged_files_report_damage_without_losing_good_records() {
    let empty = EditHistory::decode_lenient("").expect("empty");
    assert_eq!(empty.history, EditHistory::new());
    assert_eq!(empty.damaged_lines, 0);
    assert!(!empty.cursor_damaged);
    assert_eq!(EditHistory::decode_strict(""), Ok(EditHistory::new()));
    assert_eq!(
        EditHistory::decode_lenient("\n\n"),
        Err(EditsDecodeError::Damaged)
    );
    assert_eq!(
        EditHistory::decode_lenient("version=2\n"),
        Err(EditsDecodeError::UnsupportedVersion)
    );
    assert_eq!(
        EditHistory::decode_lenient("garbage\n"),
        Err(EditsDecodeError::Damaged)
    );

    let op = EditOp::DeleteRow {
        row: recognised(0, 0),
    };
    let record = encode_record(&op);
    let missing_cursor = format!("version=1\n{record}\n");
    let decoded = EditHistory::decode_lenient(&missing_cursor).expect("recovers record");
    assert_eq!(decoded.history.ops(), std::slice::from_ref(&op));
    assert_eq!(decoded.history.cursor(), 1);
    assert_eq!(decoded.damaged_lines, 0);
    assert!(decoded.cursor_damaged);
    assert_eq!(
        EditHistory::decode_strict(&missing_cursor),
        Err(EditsDecodeError::Damaged)
    );

    let bad_cursor = format!("version=1\ncursor=0|crc={}\n{record}\n", "0".repeat(32));
    let decoded = EditHistory::decode_lenient(&bad_cursor).expect("recovers with bad cursor");
    assert_eq!(decoded.history.ops(), std::slice::from_ref(&op));
    assert_eq!(decoded.history.cursor(), 1);
    assert_eq!(decoded.damaged_lines, 0);
    assert!(decoded.cursor_damaged);

    let out_of_range = format!("version=1\n{}\n{record}\n", encode_cursor(5));
    let decoded = EditHistory::decode_lenient(&out_of_range).expect("clamps cursor");
    assert_eq!(decoded.history.cursor(), 1);
    assert!(decoded.cursor_damaged);
    assert_eq!(decoded.damaged_lines, 0);

    let mut history = EditHistory::new();
    for id in 0..3 {
        history.push(EditOp::DeleteRow {
            row: RowId::Inserted(inserted(id)),
        });
    }
    let encoded = history.encode();
    let mut lines: Vec<String> = encoded.lines().map(str::to_owned).collect();
    lines[3] = format!("op|delete_row|r:9:9|crc={}", "f".repeat(32));
    lines.push("op|broken".to_owned());
    let damaged = format!("{}\n", lines.join("\n"));
    let decoded = EditHistory::decode_lenient(&damaged).expect("recovers good records");
    assert_eq!(decoded.damaged_lines, 2);
    assert_eq!(decoded.history.ops().len(), 2);
    assert_eq!(decoded.history.cursor(), 2);
    assert!(!decoded.cursor_damaged);
    assert_eq!(
        EditHistory::decode_strict(&damaged),
        Err(EditsDecodeError::Damaged)
    );
}

#[test]
fn edited_transcript_projects_speakers_rows_and_txt() {
    let projection = diarized_projection();
    let history = EditHistory::new();
    let base = EditedTranscript::build(&projection, &history);
    assert_eq!(base.rows().len(), 2);
    assert_eq!(base.rows()[0].id, recognised(0, 0));
    assert_eq!(base.rows()[0].speaker, RowSpeaker::Overlap(vec![1, 2]));
    assert_eq!(base.rows()[1].id, recognised(1, 0));
    assert_eq!(base.rows()[1].speaker, RowSpeaker::Single(2));
    assert_eq!(
        base.known_speakers()
            .iter()
            .map(|info| (info.id, info.name.as_str(), info.row_count))
            .collect::<Vec<_>>(),
        [(speaker(1), "話者1", 1), (speaker(2), "話者2", 2),]
    );
    assert_eq!(base.next_speaker_id(), speaker(3));
    assert_eq!(
        base.render_txt(),
        projection.render_final_txt().expect("finished txt")
    );
    assert!(!base.has_active_edits(&history));
    assert_eq!(base.speaker_name(speaker(1)), "話者1");
    assert_eq!(
        base.row(recognised(0, 0)).map(|row| row.text.as_str()),
        Some("二人")
    );
    assert!(base.row(recognised(9, 9)).is_none());
    assert_eq!(base.format_speaker(&RowSpeaker::Plain), "");
    assert_eq!(base.format_speaker(&RowSpeaker::Pending), "判定中");
    assert_eq!(base.format_speaker(&RowSpeaker::Unknown), "不明");
    assert_eq!(base.format_speaker(&RowSpeaker::Single(1)), "話者1");
    assert_eq!(
        base.format_speaker(&RowSpeaker::Overlap(vec![2, 1])),
        "重複: 話者2, 話者1"
    );

    let mut edited = EditHistory::new();
    edited.push(EditOp::RenameSpeaker {
        speaker: speaker(1),
        name: Some(" 田中\nさん ".to_owned()),
    });
    edited.push(EditOp::SetRowText {
        row: recognised(0, 0),
        text: "変更\n済み".to_owned(),
    });
    edited.push(EditOp::SetRowSpeaker {
        row: recognised(1, 0),
        speaker: SpeakerChoice::Single(speaker(1)),
    });
    edited.push(EditOp::CreateSpeakerForRow {
        row: recognised(1, 0),
        speaker: speaker(3),
        name: " 佐藤 ".to_owned(),
    });
    let transcript = EditedTranscript::build(&projection, &edited);
    let names: Vec<(SpeakerId, String, usize)> = transcript
        .known_speakers()
        .iter()
        .map(|info| (info.id, info.name.clone(), info.row_count))
        .collect();
    assert_eq!(
        names,
        [
            (speaker(1), "田中 さん".to_owned(), 1),
            (speaker(2), "話者2".to_owned(), 1),
            (speaker(3), "佐藤".to_owned(), 1),
        ]
    );
    assert_eq!(transcript.speaker_name(speaker(1)), "田中 さん");
    assert_eq!(transcript.speaker_name(speaker(3)), "佐藤");
    assert_eq!(
        transcript.format_speaker(&RowSpeaker::Overlap(vec![1, 2])),
        "重複: 田中 さん, 話者2"
    );
    assert_eq!(transcript.rows()[0].text, "変更 済み");
    assert_eq!(transcript.rows()[1].speaker, RowSpeaker::Single(3));
    assert_eq!(transcript.next_speaker_id(), speaker(4));
    assert!(transcript.has_active_edits(&edited));
    assert_eq!(
        transcript.render_txt(),
        "[重複: 田中 さん, 話者2] 変更 済み\n[佐藤] 一人\n"
    );

    let mut removed = EditHistory::new();
    removed.push(EditOp::RenameSpeaker {
        speaker: speaker(2),
        name: Some("仮".to_owned()),
    });
    removed.push(EditOp::RenameSpeaker {
        speaker: speaker(2),
        name: None,
    });
    let transcript = EditedTranscript::build(&projection, &removed);
    assert_eq!(transcript.speaker_name(speaker(2)), "話者2");

    let mut far = EditHistory::new();
    far.push(EditOp::RenameSpeaker {
        speaker: speaker(9),
        name: None,
    });
    assert_eq!(
        EditedTranscript::build(&projection, &far).next_speaker_id(),
        speaker(10)
    );
}

#[test]
fn edited_transcript_inserts_deletes_and_replaces_cleanly() {
    let projection = plain_projection();
    let history = EditHistory::new();
    let base = EditedTranscript::build(&projection, &history);
    assert_eq!(base.render_txt(), "最初\n次\n");
    assert_eq!(
        base.render_txt(),
        projection.render_final_txt().expect("finished txt")
    );

    let mut history = EditHistory::new();
    history.push(EditOp::DeleteRow {
        row: recognised(0, 0),
    });
    history.push(EditOp::InsertRow {
        id: inserted(1),
        after: InsertAnchor::AfterRow(recognised(0, 0)),
        span: span(300, 400),
        speaker: SpeakerChoice::Single(speaker(2)),
        text: "削除の後".to_owned(),
    });
    history.push(EditOp::InsertRow {
        id: inserted(2),
        after: InsertAnchor::Start,
        span: span(400, 500),
        speaker: SpeakerChoice::Plain,
        text: "先頭\n行".to_owned(),
    });
    history.push(EditOp::InsertRow {
        id: inserted(2),
        after: InsertAnchor::AfterRow(recognised(1, 0)),
        span: span(500, 600),
        speaker: SpeakerChoice::Plain,
        text: "置換".to_owned(),
    });
    let transcript = EditedTranscript::build(&projection, &history);
    let rows: Vec<(RowId, usize, &str)> = transcript
        .rows()
        .iter()
        .map(|row| (row.id, row.ordinal_index, row.text.as_str()))
        .collect();
    assert_eq!(
        rows,
        [
            (RowId::Inserted(inserted(2)), 0, "置換"),
            (recognised(1, 0), 1, "次"),
            (RowId::Inserted(inserted(1)), 2, "削除の後"),
        ]
    );
    assert!(transcript.rows().iter().all(|row| !row.provisional));
    assert!(transcript.rows().iter().all(|row| row.tokens.is_empty()));
    assert_eq!(transcript.render_txt(), "置換\n次\n[話者2] 削除の後\n");
}

#[test]
fn text_edits_clear_tokens_and_said_until_follows_the_matching_rule() {
    let mut projection = TranscriptProjection::new(Mode::Plain);
    projection.ingest([
        Fact::RegionHeard(HeardRegion {
            span: span(0, 100),
            heard: Recognition::from_pieces(
                "はい 次".to_owned(),
                &[
                    (span(0, 40), "はい".to_owned()),
                    (span(40, 80), "次".to_owned()),
                ],
            ),
        }),
        Fact::Finished,
    ]);
    let base = EditedTranscript::build(&projection, &EditHistory::new());
    let row = &base.rows()[0];
    assert_eq!(row.tokens.len(), 2);
    assert_eq!(row.said_until(SamplePos::new(0)), 6);
    assert_eq!(row.said_until(SamplePos::new(39)), 6);
    assert_eq!(row.said_until(SamplePos::new(40)), row.text.len());
    assert_eq!(row.said_until(SamplePos::new(1_000)), row.text.len());

    let mut history = EditHistory::new();
    history.push(EditOp::SetRowText {
        row: recognised(0, 0),
        text: "違う文".to_owned(),
    });
    let edited = EditedTranscript::build(&projection, &history);
    let row = &edited.rows()[0];
    assert!(row.tokens.is_empty());
    assert_eq!(row.text, "違う文");
    assert_eq!(row.said_until(SamplePos::new(0)), row.text.len());

    let custom = EditedRow {
        id: recognised(0, 0),
        ordinal_index: 0,
        span: span(0, 100),
        speaker: RowSpeaker::Plain,
        text: "あい".to_owned(),
        tokens: vec![Token {
            span: span(10, 20),
            text_end: 4,
        }],
        provisional: false,
    };
    assert_eq!(custom.said_until(SamplePos::new(0)), 0);
    assert_eq!(custom.said_until(SamplePos::new(10)), 3);
}

#[test]
fn speaker_speaker_edits_can_make_a_provisional_row_final() {
    let mut projection = TranscriptProjection::new(Mode::Diarized);
    projection.ingest([region(0, 100, "はい")]);
    let before = EditedTranscript::build(&projection, &EditHistory::new());
    assert!(before.rows()[0].provisional);
    assert_eq!(before.rows()[0].speaker, RowSpeaker::Pending);
    assert_eq!(before.render_txt(), "[判定中] はい\n");

    let mut history = EditHistory::new();
    history.push(EditOp::SetRowSpeaker {
        row: recognised(0, 0),
        speaker: SpeakerChoice::Unknown,
    });
    let after = EditedTranscript::build(&projection, &history);
    assert!(!after.rows()[0].provisional);
    assert_eq!(after.rows()[0].speaker, RowSpeaker::Unknown);
    assert_eq!(after.render_txt(), "[不明] はい\n");
}

fn text_strategy() -> impl Strategy<Value = String> {
    let arbitrary = proptest::collection::vec(any::<char>(), 0..if cfg!(miri) { 3 } else { 20 })
        .prop_map(|chars| chars.into_iter().collect::<String>());
    prop_oneof![
        Just(String::new()),
        Just("line\nbreak".to_owned()),
        Just("carriage\rreturn".to_owned()),
        Just("pipe|percent%".to_owned()),
        Just("controls\u{0000}\u{0001}\u{007f}\u{0085}".to_owned()),
        Just("日本語😀".to_owned()),
        arbitrary,
    ]
}

fn row_id_strategy() -> impl Strategy<Value = RowId> {
    prop_oneof![
        (0_usize..100, 0_usize..100)
            .prop_map(|(region, line)| RowId::Recognised(key(region, line))),
        any::<u64>().prop_map(|id| RowId::Inserted(inserted(id))),
    ]
}

fn speaker_choice_strategy() -> impl Strategy<Value = SpeakerChoice> {
    prop_oneof![
        Just(SpeakerChoice::Plain),
        Just(SpeakerChoice::Unknown),
        (1_usize..100).prop_map(|id| SpeakerChoice::Single(speaker(id))),
    ]
}

fn insert_anchor_strategy() -> impl Strategy<Value = InsertAnchor> {
    prop_oneof![
        Just(InsertAnchor::Start),
        row_id_strategy().prop_map(InsertAnchor::AfterRow),
        (0_usize..100).prop_map(InsertAnchor::AfterRegion),
    ]
}

fn op_strategy() -> impl Strategy<Value = EditOp> {
    prop_oneof![
        (row_id_strategy(), text_strategy())
            .prop_map(|(row, text)| EditOp::SetRowText { row, text }),
        (row_id_strategy(), speaker_choice_strategy())
            .prop_map(|(row, speaker)| EditOp::SetRowSpeaker { row, speaker }),
        (row_id_strategy(), any::<u64>(), any::<u64>()).prop_map(|(row, start, length)| {
            EditOp::SetRowSpan {
                row,
                span: span(start, start.saturating_add(length)),
            }
        }),
        (1_usize..100, prop::option::of(text_strategy())).prop_map(|(id, name)| {
            EditOp::RenameSpeaker {
                speaker: speaker(id),
                name,
            }
        }),
        row_id_strategy().prop_map(|row| EditOp::DeleteRow { row }),
        (0_usize..100, text_strategy())
            .prop_map(|(region, text)| EditOp::SetRegionText { region, text }),
        (0_usize..100).prop_map(|region| EditOp::DeleteRegion { region }),
        (
            any::<u64>(),
            insert_anchor_strategy(),
            any::<u64>(),
            any::<u64>(),
            speaker_choice_strategy(),
            text_strategy(),
        )
            .prop_map(
                |(id, after, start, length, speaker, text)| EditOp::InsertRow {
                    id: inserted(id),
                    after,
                    span: span(start, start.saturating_add(length)),
                    speaker,
                    text,
                }
            ),
        (
            any::<u64>(),
            insert_anchor_strategy(),
            any::<u64>(),
            any::<u64>(),
            1_usize..100,
            text_strategy(),
            text_strategy(),
        )
            .prop_map(
                |(id, after, start, length, speaker_id, speaker_name, text)| {
                    EditOp::InsertRowWithSpeaker {
                        id: inserted(id),
                        after,
                        span: span(start, start.saturating_add(length)),
                        speaker: speaker(speaker_id),
                        speaker_name,
                        text,
                    }
                }
            ),
        (row_id_strategy(), 1_usize..100, text_strategy()).prop_map(|(row, id, name)| {
            EditOp::CreateSpeakerForRow {
                row,
                speaker: speaker(id),
                name,
            }
        }),
    ]
}

fn history_strategy() -> impl Strategy<Value = EditHistory> {
    (
        proptest::collection::vec(op_strategy(), 0..if cfg!(miri) { 2 } else { 8 }),
        any::<usize>(),
    )
        .prop_map(|(ops, choice)| {
            let cursor = choice % (ops.len() + 1);
            EditHistory { ops, cursor }
        })
}

fn span_strategy() -> impl Strategy<Value = Span> {
    (any::<u64>(), any::<u64>())
        .prop_map(|(start, length)| span(start, start.saturating_add(length)))
}

fn optional_span_strategy() -> impl Strategy<Value = Option<Span>> {
    prop::option::of(span_strategy())
}

fn optional_pos_strategy() -> impl Strategy<Value = Option<SamplePos>> {
    prop::option::of(any::<u64>().prop_map(SamplePos::new))
}

proptest! {
    #![proptest_config(test_config())]

    #[test]
    fn any_history_round_trips_and_reports_no_damage(history in history_strategy()) {
        let encoded = history.encode();
        prop_assert_eq!(EditHistory::decode_strict(&encoded), Ok(history.clone()));
        let lenient = EditHistory::decode_lenient(&encoded).expect("encoded decodes");
        prop_assert_eq!(lenient.damaged_lines, 0);
        prop_assert!(!lenient.cursor_damaged);
        prop_assert_eq!(lenient.history, history);
    }

    #[test]
    fn decoded_edits_render_one_line_per_row(history in history_strategy()) {
        let projection = diarized_projection();
        let transcript = EditedTranscript::build(&projection, &history);
        prop_assert!(transcript.rows().iter().enumerate().all(|(index, row)| row.ordinal_index == index));
        let txt = transcript.render_txt();
        prop_assert_eq!(txt.matches('\n').count(), transcript.rows().len());
        prop_assert!(transcript.rows().iter().all(|row| !row.text.contains(['\n', '\r'])));
        prop_assert!(transcript.known_speakers().windows(2).all(|pair| pair[0].id < pair[1].id));
    }

    #[test]
    fn timestamp_round_trip_preserves_whole_seconds(seconds in 0_u64..300_000) {
        let rate = u64::from(umayado_core::RATE);
        let pos = SamplePos::new(seconds * rate);
        let text = format_timestamp_input(pos);
        prop_assert_eq!(parse_timestamp_input(&text, None), Ok(pos));
        prop_assert_eq!(parse_timestamp_input(&text, Some(pos)), Ok(pos));
    }

    #[test]
    fn estimate_inserted_span_respects_bounds_and_neighbor_order(
        prev in optional_span_strategy(),
        next in optional_span_strategy(),
        playback in optional_pos_strategy(),
        audio_length in optional_pos_strategy(),
    ) {
        let result = estimate_inserted_span(prev, next, playback, audio_length);
        prop_assert!(result.start() <= result.end());
        if let Some(len) = audio_length {
            prop_assert!(result.start() <= len);
            prop_assert!(result.end() <= len);
        }
        if let Some(next) = next {
            if prev.is_none_or(|prev| prev.start() <= next.start()) {
                prop_assert!(result.start() <= next.start());
            }
            if next.start() > result.start() {
                prop_assert!(result.end() <= next.start());
            }
        }
        if let Some(prev) = prev {
            let ordered = next.is_none_or(|next| prev.start() <= next.start());
            let within_length = audio_length.is_none_or(|len| prev.start() <= len);
            if ordered && within_length {
                prop_assert!(result.start() >= prev.start());
            }
        }
    }

    #[test]
    fn shifted_row_span_respects_audio_length_and_duration(
        base in span_strategy(),
        new_start in any::<u64>().prop_map(SamplePos::new),
        audio_length in optional_pos_strategy(),
    ) {
        let default_dur = INSERT_DEFAULT_DURATION_SECONDS * u64::from(umayado_core::RATE);
        let shifted = shifted_row_span(base, new_start, audio_length);
        prop_assert!(shifted.start() <= shifted.end());
        if let Some(len) = audio_length {
            prop_assert!(shifted.start() <= len);
            prop_assert!(shifted.end() <= len);
        }
        let duration = if base.is_empty() { default_dur } else { base.samples() };
        let expected_start = audio_length.map_or(new_start, |len| new_start.min(len));
        let expected_end = SamplePos::new(expected_start.index().saturating_add(duration));
        let expected_end = audio_length
            .map_or(expected_end, |len| expected_end.min(len))
            .max(expected_start);
        prop_assert_eq!(shifted.start(), expected_start);
        prop_assert_eq!(shifted.end(), expected_end);
    }

    #[test]
    fn set_row_span_ops_never_reorder_rows(history in history_strategy()) {
        let projection = plain_projection();
        let with_spans = EditedTranscript::build(&projection, &history);
        let ops: Vec<EditOp> = history
            .active_ops()
            .iter()
            .filter(|op| !matches!(op, EditOp::SetRowSpan { .. }))
            .cloned()
            .collect();
        let cursor = ops.len();
        let without_spans = EditedTranscript::build(&projection, &EditHistory { ops, cursor });
        let with_ids: Vec<RowId> = with_spans.rows().iter().map(|row| row.id).collect();
        let without_ids: Vec<RowId> = without_spans.rows().iter().map(|row| row.id).collect();
        prop_assert_eq!(with_ids, without_ids);
    }
}

#[test]
fn strict_decode_rejects_damaged_lines_and_malformed_rename_none() {
    let mut history = EditHistory::new();
    history.push(EditOp::DeleteRow {
        row: RowId::Recognised(key(0, 0)),
    });
    let with_bad_line = format!(
        "{}op|delete_row|r:0:0|crc=00000000000000000000000000000000\n",
        history.encode()
    );
    assert_eq!(
        EditHistory::decode_strict(&with_bad_line),
        Err(EditsDecodeError::Damaged)
    );
    assert!(
        EditsDecodeError::Damaged
            .japanese()
            .contains("読み取れません")
    );
    assert!(
        EditsDecodeError::UnsupportedVersion
            .japanese()
            .contains("対応していません")
    );

    let body = "op|rename_speaker|1|none|unexpected";
    let bad_none = format!(
        "version=1\n{}\n{}|crc={}\n",
        encode_cursor(1),
        body,
        checksum_hex(body)
    );
    assert_eq!(
        EditHistory::decode_strict(&bad_none),
        Err(EditsDecodeError::Damaged)
    );
}

#[test]
fn insert_row_after_middle_row_places_new_row_immediately_after_anchor() {
    let mut projection = TranscriptProjection::new(Mode::Plain);
    projection.ingest([
        Fact::RegionHeard(HeardRegion {
            span: span(0, 10),
            heard: Recognition::from("行0".to_owned()),
        }),
        Fact::RegionHeard(HeardRegion {
            span: span(20, 30),
            heard: Recognition::from("行1".to_owned()),
        }),
        Fact::RegionHeard(HeardRegion {
            span: span(40, 50),
            heard: Recognition::from("行2".to_owned()),
        }),
        Fact::RegionHeard(HeardRegion {
            span: span(60, 70),
            heard: Recognition::from("行3".to_owned()),
        }),
        Fact::Finished,
    ]);
    assert_eq!(projection.rows().len(), 4);
    let anchor = RowId::Recognised(projection.rows()[2].id);
    let mut history = EditHistory::new();
    history.push(EditOp::InsertRow {
        id: inserted(7),
        after: InsertAnchor::AfterRow(anchor),
        span: span(50, 55),
        speaker: SpeakerChoice::Plain,
        text: "割り込み".to_owned(),
    });
    let transcript = EditedTranscript::build(&projection, &history);
    let ids: Vec<RowId> = transcript.rows().iter().map(|row| row.id).collect();
    assert_eq!(
        ids,
        vec![
            RowId::Recognised(projection.rows()[0].id),
            RowId::Recognised(projection.rows()[1].id),
            RowId::Recognised(projection.rows()[2].id),
            RowId::Inserted(inserted(7)),
            RowId::Recognised(projection.rows()[3].id),
        ]
    );
}

#[test]
fn insert_after_region_stays_after_split_provisional_lines() {
    let mut projection = TranscriptProjection::new(Mode::Diarized);
    let pieces = [
        (span(0, 50), "前半です。".to_owned()),
        (span(60, 110), "後半です。".to_owned()),
    ];
    projection.apply(Fact::RegionHeard(HeardRegion {
        span: span(0, 120),
        heard: Recognition::from_pieces("前半です。後半です。".to_owned(), &pieces),
    }));
    assert_eq!(projection.rows().len(), 1);
    assert!(projection.rows()[0].provisional);
    let mut history = EditHistory::new();
    history.push(EditOp::InsertRow {
        id: inserted(1),
        after: InsertAnchor::AfterRegion(0),
        span: span(115, 150),
        speaker: SpeakerChoice::Plain,
        text: "挿入".to_owned(),
    });
    let before = EditedTranscript::build(&projection, &history);
    assert_eq!(
        before.rows().iter().map(|row| row.id).collect::<Vec<_>>(),
        [recognised(0, 0), RowId::Inserted(inserted(1))]
    );

    projection.apply(Fact::TurnsSettled(SettledTurns {
        turns: vec![
            Turn {
                span: span(0, 55),
                speaker: 0,
            },
            Turn {
                span: span(55, 120),
                speaker: 1,
            },
        ],
        watermark: SamplePos::new(120),
    }));
    projection.apply(Fact::Finished);
    assert_eq!(projection.rows().len(), 2);
    let after = EditedTranscript::build(&projection, &history);
    assert_eq!(
        after.rows().iter().map(|row| row.id).collect::<Vec<_>>(),
        [
            recognised(0, 0),
            recognised(0, 1),
            RowId::Inserted(inserted(1))
        ]
    );
}

#[test]
fn insert_row_with_speaker_round_trips_and_undo_removes_both_row_and_speaker() {
    let projection = diarized_projection();
    let mut history = EditHistory::new();
    history.push(EditOp::InsertRowWithSpeaker {
        id: inserted(3),
        after: InsertAnchor::AfterRegion(0),
        span: span(110, 150),
        speaker: speaker(3),
        speaker_name: "  佐藤\nさん ".to_owned(),
        text: "新規 | 発言".to_owned(),
    });
    assert_eq!(history.next_inserted_row_id(), inserted(4));
    assert_eq!(history.max_speaker_id(), Some(speaker(3)));
    let encoded = history.encode();
    assert!(encoded.contains("op|insert_row_speaker|3|region:0|110|150|3|"));
    assert_eq!(EditHistory::decode_strict(&encoded), Ok(history.clone()));
    let transcript = EditedTranscript::build(&projection, &history);
    assert_eq!(
        transcript
            .rows()
            .iter()
            .map(|row| row.id)
            .collect::<Vec<_>>(),
        [
            recognised(0, 0),
            RowId::Inserted(inserted(3)),
            recognised(1, 0)
        ]
    );
    let row = transcript
        .row(RowId::Inserted(inserted(3)))
        .expect("inserted");
    assert_eq!(row.speaker, RowSpeaker::Single(3));
    assert_eq!(row.text, "新規 | 発言");
    assert!(
        transcript
            .known_speakers()
            .iter()
            .any(|info| info.id == speaker(3) && info.name == "佐藤 さん")
    );
    assert!(history.undo());
    let undone = EditedTranscript::build(&projection, &history);
    assert!(undone.row(RowId::Inserted(inserted(3))).is_none());
    assert!(
        !undone
            .known_speakers()
            .iter()
            .any(|info| info.id == speaker(3))
    );
}

#[test]
fn uppercase_percent_escapes_and_checksum_bits_are_exact() {
    assert_eq!(
        unescape_field("%0A%7C%25%E3%81%82").ok().as_deref(),
        Some("\n|%あ")
    );
    assert!(unescape_field("%AF%BE%CD%EF").is_err());
    assert_eq!(hex_value(b'A'), Some(10));
    assert_eq!(hex_value(b'F'), Some(15));
    let c0 = checksum_hex("cursor=0");
    let c1 = checksum_hex("cursor=1");
    assert_eq!(c0.len(), 32);
    assert_ne!(c0, c1);
    assert_eq!(c0, "69a6d5cb52d394d2514dddcf31f55f4a");
}

#[test]
fn damaged_line_before_cursor_does_not_resurrect_undone_ops() {
    let mut history = EditHistory::new();
    for step in 0..5_usize {
        history.push(EditOp::SetRowText {
            row: RowId::Recognised(key(0, 0)),
            text: format!("step-{step}"),
        });
    }
    assert!(history.undo());
    assert!(history.undo());
    assert_eq!(history.cursor(), 3);

    let encoded = history.encode();
    let mut lines: Vec<String> = encoded.lines().map(str::to_owned).collect();
    // Corrupt the first op line (index 2 after version and cursor).
    lines[2].push('x');
    let damaged = format!("{}\n", lines.join("\n"));

    let decoded = EditHistory::decode_lenient(&damaged).expect("lenient decode");
    assert_eq!(decoded.damaged_lines, 1);
    assert!(!decoded.cursor_damaged);
    assert_eq!(decoded.history.ops().len(), 4);
    assert_eq!(decoded.history.cursor(), 2);
    assert_eq!(
        decoded.history.active_ops(),
        &[
            EditOp::SetRowText {
                row: RowId::Recognised(key(0, 0)),
                text: "step-1".to_owned(),
            },
            EditOp::SetRowText {
                row: RowId::Recognised(key(0, 0)),
                text: "step-2".to_owned(),
            },
        ]
    );
}

#[test]
fn provisional_region_edit_and_delete_survive_speaker_split_without_duplication() {
    let mut projection = TranscriptProjection::new(Mode::Diarized);
    let pieces = [
        (span(0, 50), "前半です。".to_owned()),
        (span(60, 110), "後半です。".to_owned()),
    ];
    projection.apply(Fact::RegionHeard(HeardRegion {
        span: span(0, 120),
        heard: Recognition::from_pieces("前半です。後半です。".to_owned(), &pieces),
    }));
    assert_eq!(projection.rows().len(), 1);
    assert!(projection.rows()[0].provisional);

    let mut edited_history = EditHistory::new();
    edited_history.push(EditOp::SetRegionText {
        region: 0,
        text: "修正後の全文です。".to_owned(),
    });
    let mut deleted_history = EditHistory::new();
    deleted_history.push(EditOp::DeleteRegion { region: 0 });

    projection.apply(Fact::TurnsSettled(SettledTurns {
        turns: vec![
            Turn {
                span: span(0, 55),
                speaker: 0,
            },
            Turn {
                span: span(55, 120),
                speaker: 1,
            },
        ],
        watermark: SamplePos::new(120),
    }));
    projection.apply(Fact::Finished);
    assert_eq!(projection.rows().len(), 2);

    let after_edit = EditedTranscript::build(&projection, &edited_history);
    assert_eq!(after_edit.rows().len(), 1);
    assert_eq!(after_edit.rows()[0].id, RowId::Recognised(key(0, 0)));
    assert_eq!(after_edit.rows()[0].text, "修正後の全文です。");
    assert_eq!(after_edit.rows()[0].span, span(0, 110));

    edited_history.undo();
    let after_undo = EditedTranscript::build(&projection, &edited_history);
    assert_eq!(after_undo.rows().len(), 2);

    let after_delete = EditedTranscript::build(&projection, &deleted_history);
    assert!(after_delete.rows().is_empty());

    deleted_history.undo();
    let after_delete_undo = EditedTranscript::build(&projection, &deleted_history);
    assert_eq!(after_delete_undo.rows().len(), 2);
}

#[test]
fn set_row_span_round_trips_and_rejects_inverted_bounds() {
    let op = EditOp::SetRowSpan {
        row: recognised(1, 2),
        span: span(100, 200),
    };
    let record = encode_record(&op);
    assert!(record.starts_with("op|set_span|r:1:2|100|200|crc="));
    assert_eq!(record.len(), "op|set_span|r:1:2|100|200|crc=".len() + 32);
    let mut history = EditHistory::new();
    history.push(op);
    let encoded = history.encode();
    assert_eq!(EditHistory::decode_strict(&encoded), Ok(history.clone()));
    assert_eq!(
        EditHistory::decode_lenient(&encoded)
            .expect("lenient")
            .history,
        history
    );

    let body = "op|set_span|r:0:0|200|100";
    let inverted = format!(
        "version=1\n{}\n{body}|crc={}\n",
        encode_cursor(1),
        checksum_hex(body)
    );
    assert_eq!(
        EditHistory::decode_strict(&inverted),
        Err(EditsDecodeError::Damaged)
    );
    let lenient = EditHistory::decode_lenient(&inverted).expect("lenient drops damaged record");
    assert_eq!(lenient.damaged_lines, 1);
    assert!(lenient.history.ops().is_empty());
}

#[test]
fn set_row_span_clears_tokens_and_never_reorders_rows() {
    let mut projection = TranscriptProjection::new(Mode::Plain);
    projection.ingest([
        Fact::RegionHeard(HeardRegion {
            span: span(0, 100),
            heard: Recognition::from_pieces(
                "はい 次".to_owned(),
                &[
                    (span(0, 40), "はい".to_owned()),
                    (span(40, 80), "次".to_owned()),
                ],
            ),
        }),
        Fact::RegionHeard(HeardRegion {
            span: span(200, 300),
            heard: Recognition::from("二人目".to_owned()),
        }),
        Fact::Finished,
    ]);
    let base = EditedTranscript::build(&projection, &EditHistory::new());
    assert_eq!(base.rows()[0].tokens.len(), 2);

    let mut history = EditHistory::new();
    history.push(EditOp::InsertRow {
        id: inserted(1),
        after: InsertAnchor::AfterRow(recognised(0, 0)),
        span: span(10, 20),
        speaker: SpeakerChoice::Plain,
        text: "間".to_owned(),
    });
    history.push(EditOp::SetRowSpan {
        row: recognised(0, 0),
        span: span(500, 600),
    });
    history.push(EditOp::SetRowSpan {
        row: recognised(1, 0),
        span: span(50, 60),
    });
    history.push(EditOp::SetRowSpan {
        row: RowId::Inserted(inserted(1)),
        span: span(900, 1000),
    });
    let edited = EditedTranscript::build(&projection, &history);
    let ids: Vec<RowId> = edited.rows().iter().map(|row| row.id).collect();
    assert_eq!(
        ids,
        vec![
            recognised(0, 0),
            RowId::Inserted(inserted(1)),
            recognised(1, 0),
        ]
    );
    assert!(
        edited
            .rows()
            .iter()
            .enumerate()
            .all(|(index, row)| row.ordinal_index == index)
    );
    assert_eq!(
        edited
            .row(recognised(0, 0))
            .map(|row| (row.span, row.tokens.len())),
        Some((span(500, 600), 0))
    );
    assert_eq!(
        edited.row(recognised(1, 0)).map(|row| row.span),
        Some(span(50, 60))
    );
    assert_eq!(
        edited.row(RowId::Inserted(inserted(1))).map(|row| row.span),
        Some(span(900, 1000))
    );
    assert_eq!(edited.render_txt(), "はい 次\n間\n二人目\n");

    assert!(history.undo());
    let undone = EditedTranscript::build(&projection, &history);
    assert_eq!(
        undone.row(RowId::Inserted(inserted(1))).map(|row| row.span),
        Some(span(10, 20))
    );
    assert_eq!(
        undone.row(recognised(1, 0)).map(|row| row.span),
        Some(span(50, 60))
    );
    assert!(history.redo());
    let redone = EditedTranscript::build(&projection, &history);
    assert_eq!(redone, edited);

    history.push(EditOp::SetRowSpan {
        row: RowId::Inserted(inserted(99)),
        span: span(0, 1),
    });
    let after_missing = EditedTranscript::build(&projection, &history);
    assert_eq!(
        after_missing
            .rows()
            .iter()
            .map(|row| row.id)
            .collect::<Vec<_>>(),
        ids
    );
}

#[test]
fn timestamp_input_formats_and_parses_seconds_and_fullwidth_digits() {
    let rate = u64::from(umayado_core::RATE);
    assert_eq!(format_timestamp_input(SamplePos::ZERO), "00:00");
    assert_eq!(format_timestamp_input(SamplePos::new(59 * rate)), "00:59");
    assert_eq!(format_timestamp_input(SamplePos::new(60 * rate)), "01:00");
    assert_eq!(format_timestamp_input(SamplePos::new(3599 * rate)), "59:59");
    assert_eq!(
        format_timestamp_input(SamplePos::new(3600 * rate)),
        "1:00:00"
    );
    assert_eq!(
        format_timestamp_input(SamplePos::new(3661 * rate + 15)),
        "1:01:01"
    );
    assert_eq!(
        format_timestamp_input(SamplePos::new(6000 * rate)),
        "1:40:00"
    );
    for (text, secs) in [
        ("00:00", 0),
        (" 01:30 ", 90),
        ("90:05", 5405),
        ("1:02:03", 3723),
        ("０１：３０", 90),
        ("１：０２：０３", 3723),
    ] {
        assert_eq!(
            parse_timestamp_input(text, None),
            Ok(SamplePos::new(secs * rate)),
            "{text}"
        );
    }
    assert_eq!(
        parse_timestamp_input("01:30", Some(SamplePos::new(90 * rate))),
        Ok(SamplePos::new(90 * rate))
    );
    assert_eq!(
        parse_timestamp_input("01:30", Some(SamplePos::new(90 * rate - 1))),
        Err(TimestampError::OutOfRange)
    );
    for (text, expected) in [
        ("", TimestampError::Empty),
        ("   ", TimestampError::Empty),
        (":", TimestampError::InvalidFormat),
        ("1:", TimestampError::InvalidFormat),
        (":30", TimestampError::InvalidFormat),
        ("1:2:3:4", TimestampError::InvalidFormat),
        ("1::2", TimestampError::InvalidFormat),
        ("abc", TimestampError::InvalidFormat),
        ("1:2a", TimestampError::InvalidFormat),
        ("-1:00", TimestampError::InvalidFormat),
        ("1.5:00", TimestampError::InvalidFormat),
        ("00:60", TimestampError::InvalidFormat),
        ("1:60:00", TimestampError::InvalidFormat),
        ("1:00:60", TimestampError::InvalidFormat),
        ("18446744073709551615:00", TimestampError::InvalidFormat),
        ("99999999999999999999:00", TimestampError::InvalidFormat),
    ] {
        assert_eq!(parse_timestamp_input(text, None), Err(expected), "{text}");
    }
    let error = TimestampError::OutOfRange;
    assert_eq!(error.to_string(), error.japanese());
    assert!(!TimestampError::Empty.japanese().is_empty());
    assert!(!TimestampError::InvalidFormat.japanese().is_empty());
    let _: &dyn std::error::Error = &error;
}

#[test]
fn inserted_text_validation_trims_single_line_and_rejects_empty() {
    assert_eq!(
        validate_inserted_text("  一行目\n二行目\r三  "),
        Ok("一行目 二行目 三".to_owned())
    );
    assert_eq!(validate_inserted_text(" 本文 "), Ok("本文".to_owned()));
    for bad in ["", "   ", "\n\r"] {
        let error = validate_inserted_text(bad).expect_err("empty text");
        assert_eq!(error, RowTextError::Empty);
        assert_eq!(error.japanese(), "本文を入力してください。");
        assert_eq!(error.to_string(), "本文を入力してください。");
        let _: &dyn std::error::Error = &error;
    }
}

#[test]
fn estimate_inserted_span_handles_playback_neighbors_and_bounds() {
    let rate = u64::from(umayado_core::RATE);
    let lag = INSERT_REACTION_LAG_SECONDS * rate;
    let default_dur = INSERT_DEFAULT_DURATION_SECONDS * rate;
    let near_margin = INSERT_PLAYBACK_NEAR_MARGIN_SECONDS * rate;
    assert_eq!((lag, default_dur, near_margin), (32_000, 48_000, 160_000));
    assert_eq!(
        estimate_inserted_span(None, None, None, None),
        span(0, default_dur)
    );
    assert_eq!(
        estimate_inserted_span(Some(span(1000, 5000)), None, None, None),
        span(5000, 5000 + default_dur)
    );
    assert_eq!(
        estimate_inserted_span(None, Some(span(100_000, 120_000)), None, None),
        span(100_000 - default_dur, 100_000)
    );
    assert_eq!(
        estimate_inserted_span(
            Some(span(0, 40_000)),
            Some(span(100_000, 120_000)),
            None,
            None
        ),
        span(40_000, 40_000 + default_dur)
    );
    assert_eq!(
        estimate_inserted_span(
            Some(span(0, 40_000)),
            Some(span(41_000, 50_000)),
            None,
            None
        ),
        span(40_000, 41_000)
    );
    assert_eq!(
        estimate_inserted_span(
            Some(span(0, 200_000)),
            Some(span(300_000, 400_000)),
            Some(SamplePos::new(250_000)),
            None
        ),
        span(250_000 - lag, 250_000 - lag + default_dur)
    );
    assert_eq!(
        estimate_inserted_span(
            Some(span(100_000, 200_000)),
            None,
            Some(SamplePos::new(105_000)),
            None
        ),
        span(100_000, 100_000 + default_dur)
    );
    assert_eq!(
        estimate_inserted_span(
            None,
            Some(span(100_000, 200_000)),
            Some(SamplePos::new(50_000)),
            None
        ),
        span(50_000 - lag, 50_000 - lag + default_dur)
    );
    assert_eq!(
        estimate_inserted_span(
            Some(span(100_000, 200_000)),
            Some(span(150_000, 300_000)),
            Some(SamplePos::new(200_000)),
            None
        ),
        span(150_000, 150_000 + default_dur)
    );
    assert_eq!(
        estimate_inserted_span(
            Some(span(100_000, 200_000)),
            None,
            Some(SamplePos::new(100_000)),
            None
        ),
        span(100_000, 100_000 + default_dur)
    );
    assert_eq!(
        estimate_inserted_span(
            Some(span(100_000, 200_000)),
            None,
            Some(SamplePos::new(99_999)),
            None
        ),
        span(200_000, 200_000 + default_dur)
    );
    assert_eq!(
        estimate_inserted_span(
            None,
            Some(span(200_000, 300_000)),
            Some(SamplePos::new(300_000 + near_margin)),
            None
        ),
        span(200_000, 200_000 + default_dur)
    );
    assert_eq!(
        estimate_inserted_span(
            None,
            Some(span(200_000, 300_000)),
            Some(SamplePos::new(300_000 + near_margin + 1)),
            None
        ),
        span(200_000 - default_dur, 200_000)
    );
    assert_eq!(
        estimate_inserted_span(None, None, None, Some(SamplePos::new(10_000))),
        span(0, 10_000)
    );
    assert_eq!(
        estimate_inserted_span(
            Some(span(0, 40_000)),
            None,
            None,
            Some(SamplePos::new(30_000))
        ),
        span(30_000, 30_000)
    );
    assert_eq!(
        estimate_inserted_span(
            None,
            Some(span(100_000, 120_000)),
            None,
            Some(SamplePos::new(40_000))
        ),
        span(40_000, 40_000)
    );
}

#[test]
fn shifted_row_span_preserves_duration_and_clamps_to_audio_length() {
    let default_dur = INSERT_DEFAULT_DURATION_SECONDS * u64::from(umayado_core::RATE);
    assert_eq!(
        shifted_row_span(span(100, 200), SamplePos::new(300), None),
        span(300, 400)
    );
    assert_eq!(
        shifted_row_span(span(100, 100), SamplePos::new(300), None),
        span(300, 300 + default_dur)
    );
    assert_eq!(
        shifted_row_span(
            span(100, 200),
            SamplePos::new(5000),
            Some(SamplePos::new(4000))
        ),
        span(4000, 4000)
    );
    assert_eq!(
        shifted_row_span(
            span(100, 200),
            SamplePos::new(3500),
            Some(SamplePos::new(3550))
        ),
        span(3500, 3550)
    );
    assert_eq!(
        shifted_row_span(
            span(100, 100),
            SamplePos::new(1000),
            Some(SamplePos::new(2000))
        ),
        span(1000, 2000)
    );
    assert_eq!(
        shifted_row_span(span(100, 200), SamplePos::new(0), None),
        span(0, 100)
    );
    assert_eq!(
        shifted_row_span(span(100, 200), SamplePos::new(0), Some(SamplePos::new(50))),
        span(0, 50)
    );
}

#[test]
fn insert_anchor_prioritizes_playback_then_selection_only_when_not_playing() {
    let rate = u64::from(umayado_core::RATE);
    let rows: Vec<EditedRow> = (0..8)
        .map(|index| {
            let index = index as u64;
            let start = index * 10 * rate;
            edited_row(
                if index == 2 {
                    RowId::Inserted(inserted(1))
                } else {
                    recognised(0, index as usize)
                },
                span(start, start + 9 * rate),
            )
        })
        .collect();
    let row7 = recognised(0, 7);
    assert_eq!(
        insert_anchor_for_playback(
            &rows,
            Some(recognised(0, 0)),
            None,
            Some(SamplePos::new(75 * rate))
        ),
        Some(row7)
    );
    assert_eq!(
        insert_anchor_for_playback(
            &rows,
            Some(recognised(0, 0)),
            Some(recognised(0, 3)),
            Some(SamplePos::new(150_000))
        ),
        Some(recognised(0, 3))
    );
    assert_eq!(
        insert_anchor_for_playback(
            &rows,
            Some(recognised(0, 0)),
            Some(RowId::Inserted(inserted(99))),
            Some(SamplePos::new(21 * rate))
        ),
        Some(recognised(0, 1))
    );
    assert_eq!(
        insert_anchor_for_playback(
            &rows,
            Some(recognised(0, 0)),
            Some(RowId::Inserted(inserted(99))),
            Some(SamplePos::new(rate))
        ),
        Some(recognised(0, 0))
    );
    assert_eq!(
        insert_anchor_for_playback(&rows, Some(recognised(0, 0)), None, None),
        Some(recognised(0, 0))
    );
    assert_eq!(
        insert_anchor_for_playback(&rows, Some(recognised(9, 9)), None, None),
        Some(row7)
    );
    assert_eq!(
        insert_anchor_for_playback(&rows, None, Some(recognised(0, 4)), None),
        Some(row7)
    );
    assert_eq!(
        insert_anchor_for_playback(&[], None, None, Some(SamplePos::new(250_000))),
        None
    );
    assert_eq!(insert_anchor_for_playback(&[], None, None, None), None);
}

#[test]
fn edited_heard_row_tracks_out_of_order_inserted_timestamps() {
    let projection = plain_projection();
    let mut history = EditHistory::new();
    history.push(EditOp::InsertRow {
        id: inserted(1),
        after: InsertAnchor::AfterRow(recognised(0, 0)),
        span: span(600, 700),
        speaker: SpeakerChoice::Plain,
        text: "後ろ".to_owned(),
    });
    history.push(EditOp::InsertRow {
        id: inserted(2),
        after: InsertAnchor::AfterRow(recognised(0, 0)),
        span: span(250, 350),
        speaker: SpeakerChoice::Plain,
        text: "末尾時刻".to_owned(),
    });
    let transcript = EditedTranscript::build(&projection, &history);
    let ids: Vec<RowId> = transcript.rows().iter().map(|row| row.id).collect();
    assert_eq!(
        ids,
        vec![
            recognised(0, 0),
            RowId::Inserted(inserted(2)),
            RowId::Inserted(inserted(1)),
            recognised(1, 0),
        ]
    );
    assert_eq!(
        edited_heard_row(transcript.rows(), SamplePos::new(50), None),
        Some(0)
    );
    assert_eq!(
        edited_heard_row(transcript.rows(), SamplePos::new(300), None),
        Some(1)
    );
    assert_eq!(
        edited_heard_row(transcript.rows(), SamplePos::new(150), None),
        Some(3)
    );
    assert_eq!(
        edited_heard_row(transcript.rows(), SamplePos::new(650), None),
        Some(2)
    );

    history.push(EditOp::SetRowSpan {
        row: RowId::Inserted(inserted(2)),
        span: span(10, 50),
    });
    let moved = EditedTranscript::build(&projection, &history);
    assert_eq!(
        moved.rows().iter().map(|row| row.id).collect::<Vec<_>>(),
        ids
    );
    assert_eq!(
        edited_heard_row(moved.rows(), SamplePos::new(25), None),
        Some(1)
    );
}

#[test]
fn estimate_reversed_neighbors_and_timestamp_error_cases() {
    let rate = u64::from(umayado_core::RATE);
    let reversed = estimate_inserted_span(
        Some(span(10 * rate, 14 * rate)),
        Some(span(6 * rate, 12 * rate)),
        Some(SamplePos::new(13 * rate)),
        None,
    );
    assert_eq!(reversed.start(), SamplePos::new(11 * rate));

    assert_eq!(
        parse_timestamp_input("+1:00", None),
        Err(TimestampError::InvalidFormat)
    );
    assert_eq!(
        parse_timestamp_input("01:+05", None),
        Err(TimestampError::InvalidFormat)
    );
    assert!(TimestampError::Empty.japanese().contains("時刻"));
    assert!(TimestampError::InvalidFormat.japanese().contains("分:秒"));
    assert!(TimestampError::OutOfRange.japanese().contains("長さ"));
    assert_eq!(
        TimestampError::OutOfRange.to_string(),
        TimestampError::OutOfRange.japanese()
    );
}
