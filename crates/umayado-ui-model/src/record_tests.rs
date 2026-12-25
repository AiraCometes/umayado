use proptest::prelude::*;
use umayado_core::SamplePos;

use super::{
    Label, LabelError, LabelId, Labels, ModelChoice, ModelSelection, Record, RecordError, RecordId,
    RecordStatus, RowKey, RunModels, SkippedAudio, escape, name_from_recording, unescape,
};
use crate::protocol::JobPath;
use crate::session::Failure;
use crate::test_config;

fn path(text: &str) -> JobPath {
    JobPath::from(text.to_owned())
}

fn text() -> impl Strategy<Value = String> {
    let arbitrary = proptest::collection::vec(any::<char>(), 0..if cfg!(miri) { 4 } else { 32 })
        .prop_map(|chars| chars.into_iter().collect::<String>());
    prop_oneof![
        Just(String::new()),
        Just("line\nbreak".to_owned()),
        Just("carriage\rreturn".to_owned()),
        Just("back\\slash".to_owned()),
        Just("quote\"'=`".to_owned()),
        Just("emoji😀と日本語".to_owned()),
        Just("percent%25%0A".to_owned()),
        Just("controls\u{0000}\u{0001}\u{007f}\u{0085}".to_owned()),
        arbitrary,
    ]
}

fn choice() -> impl Strategy<Value = ModelChoice> {
    prop_oneof![
        text().prop_map(|path| ModelChoice::File(path.into())),
        (text(), text()).prop_map(|(folder, selector)| ModelChoice::Managed {
            folder: folder.into(),
            selector,
        }),
    ]
}

fn selection() -> impl Strategy<Value = ModelSelection> {
    (choice(), choice(), prop::option::of(choice())).prop_map(|(asr, vad, diarization)| {
        ModelSelection {
            asr,
            vad,
            diarization,
        }
    })
}

fn run_models() -> impl Strategy<Value = RunModels> {
    (text(), text(), prop::option::of(text())).prop_map(|(asr, vad, diarization)| RunModels {
        asr,
        vad,
        diarization,
    })
}

fn failure() -> impl Strategy<Value = Failure> {
    prop_oneof![
        text().prop_map(Failure::Refused),
        prop::option::of(any::<i32>()).prop_map(|code| Failure::Crashed { code }),
    ]
}

fn status() -> impl Strategy<Value = RecordStatus> {
    prop_oneof![
        (any::<u64>(), any::<u64>()).prop_map(|(reached, settled)| {
            RecordStatus::Interrupted {
                reached: SamplePos::new(reached),
                settled: SamplePos::new(settled),
            }
        }),
        (failure(), any::<u64>(), any::<u64>()).prop_map(|(failure, reached, settled)| {
            RecordStatus::Failed {
                failure,
                reached: SamplePos::new(reached),
                settled: SamplePos::new(settled),
            }
        }),
        (
            any::<u64>(),
            any::<u64>(),
            prop::option::of((any::<u64>(), any::<u64>())),
        )
            .prop_map(|(lines, length, skipped)| RecordStatus::Done {
                lines,
                length: SamplePos::new(length),
                skipped: skipped.map(|(count, first_at)| SkippedAudio {
                    count,
                    first_at: SamplePos::new(first_at),
                }),
            }),
    ]
}

fn record() -> impl Strategy<Value = Record> {
    (
        text(),
        text(),
        text(),
        selection(),
        run_models(),
        any::<u64>(),
        any::<u64>(),
        prop::option::of(any::<u64>()),
        any::<u64>(),
        any::<bool>(),
        (
            prop::option::of((any::<usize>(), any::<usize>())),
            prop::option::of((any::<usize>(), any::<usize>())),
        ),
        status(),
    )
        .prop_map(
            |(
                name,
                recording,
                output,
                models,
                model_ids,
                created,
                edited,
                length,
                label,
                archived,
                (row, top),
                status,
            )| Record {
                name,
                recording,
                output,
                models,
                model_ids,
                created,
                edited,
                length: length.map(SamplePos::new),
                label: LabelId::new(label),
                archived,
                last_viewed_row: row.map(|(region, line)| RowKey { region, line }),
                last_top_row: top.map(|(region, line)| RowKey { region, line }),
                status,
            },
        )
}

fn labels() -> impl Strategy<Value = Labels> {
    (any::<u64>(), prop::collection::vec(text(), 1..8)).prop_map(|(base, values)| {
        let entries: Vec<Label> = values
            .into_iter()
            .enumerate()
            .map(|(index, value)| {
                let trimmed = value.trim();
                let name = if trimmed.is_empty() {
                    format!("label-{index}")
                } else {
                    format!("{index}-{trimmed}")
                };
                Label {
                    id: LabelId::new(base.wrapping_add(index as u64)),
                    name,
                }
            })
            .collect();
        let max_id = entries
            .iter()
            .map(|label| label.id.value())
            .max()
            .unwrap_or(0);
        Labels {
            entries,
            next_id: max_id.saturating_add(1),
        }
    })
}

fn record_config() -> proptest::test_runner::Config {
    let mut config = test_config();
    if cfg!(miri) {
        config.cases = 1;
    }
    config
}

fn decode_bytes(bytes: &[u8]) -> Result<Record, ()> {
    let text = std::str::from_utf8(bytes).map_err(|_| ())?;
    Record::decode(text).map_err(|_| ())
}

#[test]
fn record_round_trips_through_text() {
    let record = Record {
        name: "名前\nline\\\"😀%".to_owned(),
        recording: "C:\\録音\\a\nb.flac".to_owned(),
        output: "/out/結果 1.txt".to_owned(),
        models: ModelSelection {
            asr: ModelChoice::Managed {
                folder: path("C:\\models\\a=b"),
                selector: "asr\nid".to_owned(),
            },
            vad: ModelChoice::File(path("v ad\\path")),
            diarization: Some(ModelChoice::File(path("d\rd"))),
        },
        model_ids: RunModels {
            asr: "asr😀".to_owned(),
            vad: "vad\\".to_owned(),
            diarization: Some(String::new()),
        },
        created: 1_700_000_000_000,
        edited: 1_700_000_000_001,
        length: Some(SamplePos::new(48_000)),
        label: LabelId::new(2),
        archived: true,
        last_viewed_row: Some(RowKey { region: 7, line: 3 }),
        last_top_row: Some(RowKey { region: 2, line: 1 }),
        status: RecordStatus::Done {
            lines: 12,
            length: SamplePos::new(48_000),
            skipped: Some(SkippedAudio {
                count: 3,
                first_at: SamplePos::new(1_000),
            }),
        },
    };
    assert_eq!(Record::decode(&record.encode()), Ok(record));
}

proptest! {
    #![proptest_config(record_config())]

    #[test]
    fn any_record_round_trips(record in record()) {
        let encoded = record.encode();
        prop_assert_eq!(Record::decode(&encoded), Ok(record));
    }

    #[test]
    fn any_labels_round_trip(labels in labels()) {
        let encoded = labels.encode();
        prop_assert_eq!(Labels::decode(&encoded), Ok(labels));
    }

    #[test]
    fn any_string_escapes_and_unescapes(value in text()) {
        prop_assert_eq!(unescape(&escape(&value)), Ok(value));
    }
}

#[test]
fn labels_start_with_three_japanese_defaults() {
    let labels = Labels::default();
    let names: Vec<&str> = labels
        .entries()
        .iter()
        .map(|label| label.name.as_str())
        .collect();
    assert_eq!(names, ["未着手", "修正中", "仕上げ済み"]);
    assert_eq!(labels.first().id, LabelId::new(1));
    assert_eq!(labels.len(), 3);
    assert!(!labels.is_empty());
}

#[test]
fn labels_operations_validate_names_ids_and_order() {
    let mut labels = Labels::default();
    let added = labels.add("  確認中 \n").expect("valid name");
    assert_eq!(added, LabelId::new(4));
    assert_eq!(
        labels.get(&added).map(|label| label.name.as_str()),
        Some("確認中")
    );
    assert_eq!(labels.add("   "), Err(LabelError::EmptyName));
    assert_eq!(labels.add(""), Err(LabelError::EmptyName));
    assert_eq!(labels.add("未着手"), Err(LabelError::DuplicateName));
    assert_eq!(
        labels.rename(&LabelId::new(99), "x"),
        Err(LabelError::UnknownLabel)
    );
    assert_eq!(
        labels.rename(&added, "未着手"),
        Err(LabelError::DuplicateName)
    );
    assert_eq!(labels.rename(&added, "  "), Err(LabelError::EmptyName));
    labels
        .rename(&added, "  確認中 ")
        .expect("same trimmed name");
    labels.rename(&added, " 校正中 ").expect("rename");
    assert_eq!(labels.name_of(&added), "校正中");
    assert_eq!(labels.name_of(&LabelId::new(99)), "未着手");
    assert_eq!(labels.resolve(&LabelId::new(99)), LabelId::new(1));
    assert_eq!(labels.resolve(&added), added);

    labels.move_to(&added, 0).expect("move to front");
    let order: Vec<u64> = labels
        .entries()
        .iter()
        .map(|label| label.id.value())
        .collect();
    assert_eq!(order, [4, 1, 2, 3]);
    labels.move_to(&added, 0).expect("same place");
    labels.move_to(&added, 3).expect("move to back");
    let order: Vec<u64> = labels
        .entries()
        .iter()
        .map(|label| label.id.value())
        .collect();
    assert_eq!(order, [1, 2, 3, 4]);
    assert_eq!(labels.move_to(&added, 4), Err(LabelError::OutOfRange));
    assert_eq!(
        labels.move_to(&LabelId::new(99), 0),
        Err(LabelError::UnknownLabel)
    );

    assert_eq!(
        labels.remove(&LabelId::new(99), &LabelId::new(1)),
        Err(LabelError::UnknownLabel)
    );
    assert_eq!(
        labels.remove(&LabelId::new(2), &LabelId::new(2)),
        Err(LabelError::SameLabel)
    );
    assert_eq!(
        labels.remove(&LabelId::new(2), &LabelId::new(99)),
        Err(LabelError::UnknownLabel)
    );
    let order: Vec<u64> = labels
        .entries()
        .iter()
        .map(|label| label.id.value())
        .collect();
    assert_eq!(order, [1, 2, 3, 4]);
    assert_eq!(labels.remove(&LabelId::new(2), &LabelId::new(1)), Ok(()));
    let order: Vec<u64> = labels
        .entries()
        .iter()
        .map(|label| label.id.value())
        .collect();
    assert_eq!(order, [1, 3, 4]);

    let mut single = Labels {
        entries: vec![Label {
            id: LabelId::new(5),
            name: "only".to_owned(),
        }],
        next_id: 6,
    };
    assert_eq!(
        single.remove(&LabelId::new(5), &LabelId::new(5)),
        Err(LabelError::LastLabel)
    );
    assert_eq!(single.len(), 1);

    let mut full = Labels {
        entries: vec![Label {
            id: LabelId::new(u64::MAX),
            name: "last".to_owned(),
        }],
        next_id: u64::MAX,
    };
    assert_eq!(full.add("another"), Err(LabelError::TooMany));
}

#[test]
fn label_errors_explain_themselves_in_japanese() {
    for (error, expected) in [
        (LabelError::EmptyName, "ラベル名を入力してください。"),
        (LabelError::DuplicateName, "同じ名前のラベルがあります。"),
        (
            LabelError::SameLabel,
            "引き継ぎ先に同じラベルは選べません。",
        ),
        (LabelError::UnknownLabel, "ラベルが見つかりません。"),
        (LabelError::LastLabel, "最後のラベルは削除できません。"),
        (LabelError::OutOfRange, "ラベルの位置が正しくありません。"),
        (LabelError::TooMany, "ラベルが多すぎます。"),
        (
            LabelError::Damaged,
            "ラベルファイルの内容を読み取れません。",
        ),
    ] {
        assert_eq!(error.japanese(), expected);
        assert_eq!(error.to_string(), expected);
    }
    assert_eq!(LabelId::new(7).to_string(), "7");
    assert_eq!(
        super::RecordIdError::Invalid.to_string(),
        "記録 ID の形式が正しくありません。"
    );
    assert_eq!(
        super::RecordIdError::Random.japanese(),
        "記録 ID を作れませんでした。"
    );
    assert_eq!(
        RecordError::Damaged.japanese(),
        "記録ファイルの内容を読み取れません。"
    );
    assert_eq!(
        RecordError::UnsupportedVersion.to_string(),
        "記録ファイルの形式に対応していません。"
    );
    assert_eq!(
        RecordError::Damaged.to_string(),
        "記録ファイルの内容を読み取れません。"
    );
}

#[test]
fn record_ids_reject_unsafe_folder_names() {
    assert!(RecordId::parse("0123456789abcdef0123456789abcdef").is_ok());
    for bad in [
        "",
        "0123456789abcdef0123456789abcde",
        "0123456789abcdef0123456789abcdef0",
        "0123456789ABCDEF0123456789abcdef",
        "../0123456789abcdef0123456789ab",
        "CON",
        "0123456789abcdef0123456789abcde/",
        "0123456789abcdef0123456789abcde.",
        "0123456789abcdef0123456789abcdeg",
    ] {
        assert_eq!(RecordId::parse(bad), Err(super::RecordIdError::Invalid));
    }
    let id: RecordId = "0123456789abcdef0123456789abcdef".parse().expect("parse");
    assert_eq!(id.as_str(), "0123456789abcdef0123456789abcdef");
    assert_eq!(id.to_string(), "0123456789abcdef0123456789abcdef");
}

#[cfg(not(miri))]
#[test]
fn generated_record_ids_are_unique_and_parse() {
    let mut seen = std::collections::BTreeSet::new();
    for _ in 0..128 {
        let id = RecordId::generate().expect("random id");
        assert_eq!(RecordId::parse(id.as_str()), Ok(id.clone()));
        assert!(seen.insert(id), "generated id repeated");
    }
}

#[test]
fn names_come_from_the_recording_file_name() {
    assert_eq!(name_from_recording("C:\\dir\\recording.flac"), "recording");
    assert_eq!(name_from_recording("/dir/a.tar.gz"), "a.tar");
    assert_eq!(name_from_recording("noext"), "noext");
    assert_eq!(name_from_recording("/dir/.hidden"), ".hidden");
    assert_eq!(name_from_recording("/dir/name."), "name");
    assert_eq!(name_from_recording("/dir/録音😀.mp3"), "録音😀");
    assert_eq!(name_from_recording(""), "");
}

#[test]
fn new_record_derives_its_name_and_defaults() {
    let record = Record::new(
        "/audio/会議 2026.wav",
        "/out/会議 2026.txt",
        ModelSelection {
            asr: ModelChoice::File(path("/m/asr.gguf")),
            vad: ModelChoice::File(path("/m/vad.gguf")),
            diarization: None,
        },
        RunModels {
            asr: "asr".to_owned(),
            vad: "vad".to_owned(),
            diarization: None,
        },
        LabelId::new(1),
        123,
    );
    assert_eq!(record.name, "会議 2026");
    assert_eq!(record.created, 123);
    assert_eq!(record.edited, 123);
    assert_eq!(
        record.status,
        RecordStatus::Interrupted {
            reached: SamplePos::new(0),
            settled: SamplePos::new(0),
        }
    );
    assert_eq!(record.length, None);
    assert!(!record.archived);
    assert_eq!(record.last_viewed_row, None);
    assert_eq!(record.last_top_row, None);
    assert_eq!(Record::decode(&record.encode()), Ok(record));
}

fn record_for_interrupted() -> Record {
    let mut record = Record::new(
        "/a/interrupted.wav",
        "/a/interrupted.txt",
        ModelSelection {
            asr: ModelChoice::File(path("/m/asr")),
            vad: ModelChoice::File(path("/m/vad")),
            diarization: None,
        },
        RunModels {
            asr: "asr".to_owned(),
            vad: "vad".to_owned(),
            diarization: None,
        },
        LabelId::new(1),
        10,
    );
    record.status = RecordStatus::Interrupted {
        reached: SamplePos::new(48_000),
        settled: SamplePos::new(32_000),
    };
    record
}

#[test]
fn interrupted_status_keeps_reached_and_settled() {
    let record = record_for_interrupted();
    let decoded = Record::decode(&record.encode()).expect("decode interrupted");
    assert_eq!(decoded, record);
    assert_eq!(
        decoded.status,
        RecordStatus::Interrupted {
            reached: SamplePos::new(48_000),
            settled: SamplePos::new(32_000),
        }
    );
}

#[test]
fn failed_status_keeps_how_it_failed_and_how_far_it_got() {
    let mut record = record_for_interrupted();
    for failure in [
        Failure::Refused("理由\n".to_owned()),
        Failure::Crashed { code: Some(3) },
        Failure::Crashed { code: Some(-1) },
        Failure::Crashed { code: None },
    ] {
        record.status = RecordStatus::Failed {
            failure: failure.clone(),
            reached: SamplePos::new(48_000),
            settled: SamplePos::new(32_000),
        };
        let decoded = Record::decode(&record.encode()).expect("decode failed");
        assert_eq!(decoded, record);
        assert_eq!(
            decoded.status,
            RecordStatus::Failed {
                failure,
                reached: SamplePos::new(48_000),
                settled: SamplePos::new(32_000),
            }
        );
    }
    let mut crashed = record_for_interrupted();
    crashed.status = RecordStatus::Failed {
        failure: Failure::Crashed { code: Some(7) },
        reached: SamplePos::new(1),
        settled: SamplePos::new(2),
    };
    let encoded = crashed.encode();
    let (body, _) = super::split_signed(&encoded).expect("signed");
    for (from, to) in [
        ("failed.kind=crashed", "failed.kind=other"),
        ("failed.code.present=true", "failed.code.present=false"),
        ("failed.code=7", "failed.code=x"),
        ("failed.code=7", "failed.code=999999999999"),
        ("failed.reached=1", "failed.reached=x"),
        ("failed.settled=2\n", ""),
    ] {
        let changed = body.replace(from, to);
        assert_ne!(changed, body, "{from}");
        assert!(
            Record::decode(&super::sign(changed)).is_err(),
            "{from} -> {to} decoded"
        );
    }
    let changed = body.replace("failed.kind=crashed", "failed.kind=refused");
    assert!(Record::decode(&super::sign(changed)).is_err());
    assert_eq!(super::parse_i32(""), None);
    assert_eq!(super::parse_i32("-"), None);
    assert_eq!(super::parse_i32("+1"), None);
    assert_eq!(super::parse_i32("1a"), None);
    assert_eq!(super::parse_i32("2147483648"), None);
    assert_eq!(super::parse_i32("12"), Some(12));
    assert_eq!(super::parse_i32("-12"), Some(-12));
    assert_eq!(super::parse_i32("-2147483648"), Some(i32::MIN));
}

#[test]
fn rebuilt_labels_keep_defaults_record_ids_and_next_id() {
    let labels = Labels::rebuilt([
        LabelId::new(7),
        LabelId::new(4),
        LabelId::new(0),
        LabelId::new(1),
    ]);
    let entries: Vec<(u64, &str)> = labels
        .entries()
        .iter()
        .map(|label| (label.id.value(), label.name.as_str()))
        .collect();
    assert_eq!(
        entries,
        [
            (0, "ラベル 0"),
            (1, "未着手"),
            (2, "修正中"),
            (3, "仕上げ済み"),
            (4, "ラベル 4"),
            (7, "ラベル 7"),
        ]
    );
    assert_eq!(labels.next_id, 8);
    let mut next = labels;
    assert_eq!(next.add("追加").expect("add"), LabelId::new(8));
    assert_eq!(
        Labels::rebuilt(std::iter::empty::<LabelId>()),
        Labels::default()
    );
    let highest = Labels {
        entries: vec![Label {
            id: LabelId::new(u64::MAX),
            name: "last".to_owned(),
        }],
        next_id: u64::MAX,
    };
    assert_eq!(Labels::decode(&highest.encode()), Ok(highest));
    let invalid_high = Labels {
        entries: vec![Label {
            id: LabelId::new(u64::MAX),
            name: "last".to_owned(),
        }],
        next_id: u64::MAX - 1,
    };
    assert_eq!(
        Labels::decode(&invalid_high.encode()),
        Err(LabelError::Damaged)
    );
    assert_eq!(Labels::rebuilt([LabelId::new(u64::MAX)]).next_id, u64::MAX);

    let mut near_max = Labels {
        entries: vec![Label {
            id: LabelId::new(u64::MAX - 1),
            name: "near".to_owned(),
        }],
        next_id: u64::MAX,
    };
    assert_eq!(Labels::decode(&near_max.encode()), Ok(near_max.clone()));
    assert_eq!(
        near_max.add("last").expect("last id"),
        LabelId::new(u64::MAX)
    );
    assert_eq!(near_max.add("none"), Err(LabelError::TooMany));
}

#[test]
fn removed_label_ids_are_never_reused() {
    let mut labels = Labels::default();
    labels
        .remove(&LabelId::new(3), &LabelId::new(1))
        .expect("remove highest default");
    assert_eq!(labels.add("新しい").expect("add"), LabelId::new(4));
    let mut decoded = Labels::decode(&labels.encode()).expect("decode");
    decoded
        .remove(&LabelId::new(4), &LabelId::new(1))
        .expect("remove added");
    assert_eq!(decoded.add("次").expect("add next"), LabelId::new(5));
    let mut reopened = Labels::decode(&decoded.encode()).expect("decode again");
    reopened
        .remove(&LabelId::new(5), &LabelId::new(1))
        .expect("remove second added");
    assert_eq!(reopened.add("その次").expect("add third"), LabelId::new(6));
}

#[test]
fn unknown_keys_are_ignored_after_the_checksum_is_kept_valid() {
    let record = Record::new(
        "/a/b.wav",
        "/a/b.txt",
        ModelSelection {
            asr: ModelChoice::File(path("/m/a")),
            vad: ModelChoice::File(path("/m/v")),
            diarization: None,
        },
        RunModels {
            asr: "a".to_owned(),
            vad: "v".to_owned(),
            diarization: None,
        },
        LabelId::new(1),
        1,
    );
    let encoded = record.encode();
    let (body, _) = super::split_signed(&encoded).expect("signed record");
    let extended = format!("{body}future.key=anything\n");
    let signed = super::sign(extended);
    assert_eq!(Record::decode(&signed), Ok(record));

    let labels = Labels::default();
    let encoded = labels.encode();
    let (body, _) = super::split_signed(&encoded).expect("signed labels");
    let extended = format!("{body}future.key=\n");
    let signed = super::sign(extended);
    assert_eq!(Labels::decode(&signed), Ok(labels));
}

#[test]
fn a_damaged_value_is_an_error_for_a_record() {
    let record = Record::new(
        "/a/b.wav",
        "/a/b.txt",
        ModelSelection {
            asr: ModelChoice::File(path("/m/a")),
            vad: ModelChoice::File(path("/m/v")),
            diarization: None,
        },
        RunModels {
            asr: "a".to_owned(),
            vad: "v".to_owned(),
            diarization: None,
        },
        LabelId::new(1),
        1,
    );
    let encoded = record.encode();
    let (body, _) = super::split_signed(&encoded).expect("signed");
    for (from, to) in [
        ("version=1", "version=2"),
        ("created=1", "created=x"),
        ("archived=false", "archived=maybe"),
        ("status=interrupted", "status=unknown"),
        ("length.present=false", "length.present=true"),
        (
            "model.diarization.present=false",
            "model.diarization.present=maybe",
        ),
        ("name=", "name=%"),
        ("name=", "name=%ZZ"),
        ("interrupted.reached=0", "interrupted.reached=x"),
        ("interrupted.settled=0", "interrupted.settled=x"),
        ("interrupted.settled=0\n", ""),
        (
            "last_row.region=\nlast_row.line=",
            "last_row.region=1\nlast_row.line=",
        ),
        (
            "last_row.region=\nlast_row.line=",
            "last_row.region=\nlast_row.line=2",
        ),
        (
            "last_top.region=\nlast_top.line=",
            "last_top.region=1\nlast_top.line=",
        ),
        (
            "last_top.region=\nlast_top.line=",
            "last_top.region=\nlast_top.line=2",
        ),
        ("models.diarization.kind=none", "models.asr.kind=none"),
        (
            "models.asr.kind=file",
            "models.asr.kind=file\nmodels.asr.kind=file",
        ),
        ("version=1\n", ""),
        ("archived=false\n", "archived=false\narchived=true\n"),
        ("archived=false\n", "archived=false\nbroken\n"),
    ] {
        let changed = body.replace(from, to);
        assert_ne!(changed, body, "{from}");
        assert!(
            Record::decode(&super::sign(changed.clone())).is_err() || from == "version=1",
            "{from} -> {to} decoded"
        );
        if from == "version=1" && to == "version=2" {
            assert_eq!(
                Record::decode(&super::sign(changed)),
                Err(RecordError::UnsupportedVersion)
            );
        }
    }
    assert!(!RecordError::Damaged.japanese().is_empty());
    assert!(!RecordError::UnsupportedVersion.japanese().is_empty());
    assert_eq!(super::parse_u64(""), None);
    assert_eq!(super::parse_u64("+1"), None);
    assert_eq!(super::parse_u64("12"), Some(12));
    assert_eq!(super::parse_u64("1a"), None);
}

#[test]
fn labels_reject_damaged_text() {
    let encoded = Labels::default().encode();
    let (body, _) = super::split_signed(&encoded).expect("signed");
    for changed in [
        body.replace("version=1", "version=2"),
        body.replace("count=3", "count=0"),
        body.replace("count=3", "count=x"),
        body.replace("count=3", "count=1000000"),
        body.replace("next_id=4", "next_id=3"),
        body.replace("next_id=4", "next_id=0"),
        body.replace("next_id=4", "next_id=x"),
        body.replace("next_id=4\n", ""),
        body.replace("label.0.id=1", "label.0.id=2"),
        body.replace("label.0.name=", "label.0.name=%"),
        body.replace("label.0.name=未着手", "label.0.name= 未着手"),
        body.replace("label.0.name=未着手", "label.0.name=修正中"),
        body.replace("label.2.id=3\n", ""),
    ] {
        assert_ne!(changed, body);
        assert_eq!(
            Labels::decode(&super::sign(changed)),
            Err(LabelError::Damaged)
        );
    }
}

#[test]
fn escaped_text_reports_bad_percent_sequences() {
    assert_eq!(unescape("%"), Err(()));
    assert_eq!(unescape("%2"), Err(()));
    assert_eq!(unescape("%ZZ"), Err(()));
    assert_eq!(unescape("%FF"), Err(()));
    assert_eq!(unescape("%c3%a9"), Ok("é".to_owned()));
    assert_eq!(unescape("%C2%85"), Ok("\u{0085}".to_owned()));
    assert_eq!(unescape("%4A%6b"), Ok("Jk".to_owned()));
    assert_eq!(
        escape("a\nb\\c\"d'e%f😀\u{0085}"),
        "a%0ab\\c\"d'e%25f😀%c2%85"
    );
    assert_eq!(super::checksum_hex(""), "cbf29ce48422232584222325cbf29ce4");
    assert_eq!(
        super::checksum_hex("version=1\n"),
        "c8a50055bca881f5bb44ef7b7fa56b2c"
    );
    assert_eq!(
        super::checksum_hex("a\n"),
        "089bdc07b544e7b23396d4cb029c9fb2"
    );
    assert_eq!(
        super::checksum_hex("version=1\nname=x\n"),
        "40d4c83a2cac6e13937625b847ef82bc"
    );
}

#[test]
fn cut_or_altered_record_bytes_never_give_a_wrong_record() {
    let record = Record {
        name: "名前\nline\\\"😀%".to_owned(),
        recording: "C:\\録音\\a\nb.flac".to_owned(),
        output: "/out/結果 1.txt".to_owned(),
        models: ModelSelection {
            asr: ModelChoice::Managed {
                folder: path("C:\\models\\a=b"),
                selector: "asr\nid".to_owned(),
            },
            vad: ModelChoice::File(path("v ad\\path")),
            diarization: Some(ModelChoice::File(path("d\rd"))),
        },
        model_ids: RunModels {
            asr: "asr😀".to_owned(),
            vad: "vad\\".to_owned(),
            diarization: Some("di".to_owned()),
        },
        created: 1,
        edited: 2,
        length: Some(SamplePos::new(3)),
        label: LabelId::new(2),
        archived: true,
        last_viewed_row: Some(RowKey { region: 7, line: 3 }),
        last_top_row: Some(RowKey { region: 4, line: 2 }),
        status: RecordStatus::Done {
            lines: 12,
            length: SamplePos::new(48_000),
            skipped: Some(SkippedAudio {
                count: 3,
                first_at: SamplePos::new(1_000),
            }),
        },
    };
    let text = record.encode();
    let bytes = text.as_bytes();
    let indices: Vec<usize> = if cfg!(miri) {
        vec![0, bytes.len() / 2, bytes.len() - 1]
    } else {
        (0..bytes.len()).collect()
    };
    for &cut in &indices {
        if let Ok(decoded) = decode_bytes(&bytes[..cut]) {
            assert_eq!(decoded, record, "cut at {cut} gave a different record");
        }
    }
    assert_eq!(decode_bytes(bytes), Ok(record.clone()));
    for &index in &indices {
        let mut altered = bytes.to_vec();
        altered[index] ^= 0xff;
        assert!(
            decode_bytes(&altered).is_err(),
            "altering byte {index} still decoded"
        );
    }
}

#[test]
fn cut_or_altered_record_text_never_gives_a_wrong_record() {
    let record = Record {
        name: "n\n\\\"😀%".to_owned(),
        recording: "/a/録音.flac".to_owned(),
        output: "/a/out.txt".to_owned(),
        models: ModelSelection {
            asr: ModelChoice::Managed {
                folder: path("/m"),
                selector: "s".to_owned(),
            },
            vad: ModelChoice::File(path("/m/v")),
            diarization: None,
        },
        model_ids: RunModels {
            asr: "a".to_owned(),
            vad: "v".to_owned(),
            diarization: Some(String::new()),
        },
        created: 1,
        edited: 2,
        length: None,
        label: LabelId::new(1),
        archived: false,
        last_viewed_row: None,
        last_top_row: None,
        status: RecordStatus::Failed {
            failure: Failure::Refused("理由\n".to_owned()),
            reached: SamplePos::new(9),
            settled: SamplePos::new(5),
        },
    };
    let text = record.encode();
    let bytes = text.as_bytes();
    let indices: Vec<usize> = if cfg!(miri) {
        vec![0, bytes.len() / 2, bytes.len() - 1]
    } else {
        (0..bytes.len()).collect()
    };
    for &cut in &indices {
        if let Ok(decoded) = decode_bytes(&bytes[..cut]) {
            assert_eq!(decoded, record, "cut at {cut} gave a different record");
        }
    }
    for &index in &indices {
        let mut altered = bytes.to_vec();
        altered[index] ^= 0x55;
        assert!(
            decode_bytes(&altered).is_err(),
            "altering byte {index} still decoded"
        );
    }
}
