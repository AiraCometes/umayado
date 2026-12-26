use std::collections::BTreeSet;

use proptest::prelude::*;
use umayado_core::SamplePos;

use super::*;
use crate::jobs::Failure;
use crate::protocol::{JobPath, ModelChoice, ModelSelection};
use crate::session::{LabelId, Labels, Session, SessionId, SessionStatus};
use crate::settings::RunModels;
use crate::test_config;

fn path(text: &str) -> JobPath {
    JobPath::from(text.to_owned())
}

fn models() -> ModelSelection {
    ModelSelection {
        asr: ModelChoice::File(path("asr.gguf")),
        vad: ModelChoice::File(path("vad.gguf")),
        diarization: None,
    }
}

fn run_models() -> RunModels {
    RunModels {
        asr: "asr".to_owned(),
        vad: "vad".to_owned(),
        diarization: None,
    }
}

fn id(value: u32) -> SessionId {
    SessionId::parse(&format!("{value:032x}")).expect("session id")
}

fn local(year: i32, month: u8, day: u8, hour: u8, minute: u8) -> LocalTime {
    LocalTime::new(year, month, day, hour, minute, 0)
}

fn interrupted() -> SessionStatus {
    SessionStatus::Interrupted {
        reached: SamplePos::ZERO,
        settled: SamplePos::ZERO,
    }
}

fn failed() -> SessionStatus {
    SessionStatus::Failed {
        failure: Failure::Refused("理由".to_owned()),
        reached: SamplePos::ZERO,
        settled: SamplePos::ZERO,
    }
}

fn done() -> SessionStatus {
    SessionStatus::Done {
        lines: 3,
        length: SamplePos::new(16_000),
        skipped: None,
    }
}

fn make_session(
    name: &str,
    label: LabelId,
    edited: u64,
    length: Option<SamplePos>,
    status: SessionStatus,
    archived: bool,
) -> Session {
    let mut session = Session::new(
        format!("/audio/{name}.wav"),
        format!("/out/{name}.txt"),
        models(),
        run_models(),
        label,
        0,
    );
    session.name = name.to_owned();
    session.edited = edited;
    session.length = length;
    session.status = status;
    session.archived = archived;
    session
}

type Stored = (SessionId, Session, LocalTime, bool);

fn stored(
    value: u32,
    name: &str,
    label: LabelId,
    edited: u64,
    length: Option<SamplePos>,
    status: SessionStatus,
    archived: bool,
) -> Stored {
    (
        id(value),
        make_session(name, label, edited, length, status, archived),
        local(2026, 12, 24, 14, 52),
        false,
    )
}

fn entries(sessions: &[Stored]) -> Vec<ShelfSession<'_>> {
    sessions
        .iter()
        .map(|(id, session, edited_local, missing)| ShelfSession {
            id,
            session,
            edited_local: *edited_local,
            recording_missing: *missing,
            unseen: false,
        })
        .collect()
}

fn ids(rows: &[Row]) -> Vec<SessionId> {
    rows.iter().map(|row| row.id.clone()).collect()
}

fn folded_text(text: &str) -> String {
    fold_with_sources(text).0.into_iter().collect()
}

#[test]
fn width_and_case_folding_matches_the_mock() {
    let filter = |search: &str| Filter {
        search: search.to_owned(),
        ..Filter::default()
    };
    assert!(filter("２０２６").matches_name("2026-12-19_読書会"));
    assert!(filter("2026").matches_name("２０２６年"));
    assert!(filter("ｱｲｳ").matches_name("アイウ"));
    assert!(filter("アイウ").matches_name("ｱｲｳ"));
    assert!(filter("ｶﾞｯｺｳ").matches_name("ガッコウ"));
    assert!(filter("ガッコウ").matches_name("ｶﾞｯｺｳ"));
    assert!(filter("ﾊﾟﾝ").matches_name("パン"));
    assert!(filter("ABC").matches_name("abc"));
    assert!(filter("ａｂｃ").matches_name("ABC"));
    assert!(filter("会議　録音").matches_name("会議の録音"));
    assert!(filter("会議 録音").matches_name("会議の録音"));
    assert!(!filter("会議 電話").matches_name("会議の録音"));
    assert_eq!(folded_text("ＡＢＣ！～０９ａｚ"), "abc!~09az".to_owned());
    assert_eq!(folded_text("　"), " ");
    assert_eq!(folded_text("￥￠￡￢￣￤￦"), "¥¢£¬¯¦₩");

    let half: String = ('\u{FF61}'..='\u{FF9F}').collect();
    assert_eq!(
        folded_text(&half),
        "。「」、・ヲァィゥェォャュョッーアイウエオカキクケコサシスセソタチツテトナニヌネノハヒフヘホマミムメモヤユヨラリルレロワン\u{3099}\u{309A}"
    );

    let mut voiced_input = String::new();
    let mut voiced_expected = String::new();
    for &(base, voiced) in VOICED {
        voiced_input.push(base);
        voiced_input.push('\u{3099}');
        voiced_expected.push(voiced);
    }
    assert_eq!(folded_text(&voiced_input), voiced_expected);

    let mut semi_input = String::new();
    let mut semi_expected = String::new();
    for &(base, semi) in SEMI_VOICED {
        semi_input.push(base);
        semi_input.push('\u{309A}');
        semi_expected.push(semi);
    }
    assert_eq!(folded_text(&semi_input), semi_expected);

    for (index, &full_base) in HALF_WIDTH_TO_FULL.iter().enumerate() {
        let half_char = char::from_u32(0xFF61 + index as u32).expect("half width");
        if let Some(&(_, voiced)) = VOICED.iter().find(|(base, _)| *base == full_base) {
            assert_eq!(
                folded_text(&format!("{half_char}\u{FF9E}")),
                voiced.to_string()
            );
        }
        if let Some(&(_, semi)) = SEMI_VOICED.iter().find(|(base, _)| *base == full_base) {
            assert_eq!(
                folded_text(&format!("{half_char}\u{FF9F}")),
                semi.to_string()
            );
        }
    }
    assert_eq!(folded_text("ｳﾞ"), "ヴ");
    assert_eq!(folded_text("ﾜﾞ"), "ヷ");
    assert_eq!(folded_text("ヰﾞ"), "ヸ");
    assert_eq!(folded_text("ヱﾞ"), "ヹ");
    assert_eq!(folded_text("ｦﾞ"), "ヺ");
    assert_eq!(folded_text("か\u{3099}"), "が");
    assert_eq!(folded_text("\u{3099}"), "\u{3099}");
}

#[test]
fn time_text_reads_today_yesterday_this_year_and_another_year() {
    let now = local(2026, 12, 24, 15, 10);
    assert_eq!(time_text(now, local(2026, 12, 24, 14, 52)), "14:52");
    assert_eq!(time_text(now, local(2026, 12, 24, 5, 3)), "5:03");
    assert_eq!(time_text(now, local(2026, 12, 23, 18, 5)), "昨日");
    assert_eq!(time_text(now, local(2026, 12, 20, 12, 0)), "12月20日");
    assert_eq!(time_text(now, local(2025, 12, 20, 12, 0)), "2025年12月20日");
    assert_eq!(
        time_text(local(2025, 1, 1, 0, 0), local(2024, 12, 31, 23, 59)),
        "昨日"
    );
    assert_eq!(
        time_text(local(2024, 3, 1, 0, 0), local(2024, 2, 29, 12, 0)),
        "昨日"
    );
    assert_eq!(
        time_text(local(2025, 3, 1, 0, 0), local(2025, 2, 28, 12, 0)),
        "昨日"
    );
    assert_eq!(
        time_text(local(2024, 3, 1, 0, 0), local(2024, 2, 28, 12, 0)),
        "2月28日"
    );
    for (month, previous) in [(5, 4), (7, 6), (10, 9), (12, 11)] {
        assert_eq!(
            time_text(
                local(2026, month, 1, 0, 0),
                local(2026, previous, 30, 12, 0)
            ),
            "昨日"
        );
    }
    assert_eq!(
        time_text(local(2026, 8, 1, 0, 0), local(2026, 7, 31, 12, 0)),
        "昨日"
    );
    assert_eq!(
        time_text(local(2026, 2, 1, 0, 0), local(2026, 1, 31, 12, 0)),
        "昨日"
    );
    assert_eq!(time_text(now, local(2026, 12, 24, 18, 0)), "18:00");
    assert_eq!(time_text(now, local(2026, 12, 25, 0, 0)), "12月25日");
    assert_eq!(time_text(now, local(2027, 1, 1, 0, 0)), "2027年1月1日");
    assert!(!time_text(now, local(2027, 1, 1, 0, 0)).contains('-'));
    assert!(is_leap_year(2000));
    assert!(!is_leap_year(1900));
    assert!(!is_leap_year(2026));
    assert_eq!(days_in_month(2024, 2), 29);
    assert_eq!(days_in_month(2026, 2), 28);
}

#[test]
fn duration_text_pads_minutes_and_seconds() {
    assert_eq!(duration_text(SamplePos::ZERO), "0:00:00");
    assert_eq!(duration_text(SamplePos::new(16_000)), "0:00:01");
    assert_eq!(
        duration_text(SamplePos::new((3600 + 32 * 60 + 18) * 16_000)),
        "1:32:18"
    );
    assert_eq!(
        duration_text(SamplePos::new((24 * 60 + 39) * 16_000)),
        "0:24:39"
    );
}

#[test]
fn rows_are_newest_edited_first_and_the_running_one_has_its_section() {
    let labels = Labels::default();
    let mut sessions = vec![
        stored(
            1,
            "古い",
            LabelId::new(1),
            10,
            Some(SamplePos::new(3_600 * 16_000)),
            done(),
            false,
        ),
        stored(
            2,
            "新しい",
            LabelId::new(2),
            30,
            Some(SamplePos::new(7_200 * 16_000)),
            done(),
            false,
        ),
        stored(3, "同時A", LabelId::new(1), 30, None, done(), false),
        stored(4, "同時B", LabelId::new(1), 30, None, done(), false),
        stored(5, "走る", LabelId::new(1), 40, None, interrupted(), false),
        stored(6, "止まる", LabelId::new(2), 20, None, failed(), false),
        stored(8, "アーカイブ", LabelId::new(3), 50, None, done(), true),
    ];
    sessions[0].3 = true;
    let entries = entries(&sessions);
    let work = [Work::Running {
        id: id(5),
        percent: 41,
    }];
    let open = id(2);
    let data = ShelfData {
        sessions: &entries,
        labels: &labels,
        open: Some(&open),
        work: &work,
        now: local(2026, 12, 24, 15, 10),
    };
    let mut shelf = Shelf::new();
    let view = shelf.view(&data);
    assert_eq!(ids(&view.main), vec![id(2), id(3), id(4), id(6), id(1)]);
    assert_eq!(ids(&view.work), vec![id(5)]);
    assert_eq!(view.archive_count, 1);
    assert!(view.archive.is_empty());
    assert!(!view.narrowed);
    assert_eq!(view.empty, EmptyList::None);
    assert_eq!(view.shown, vec![id(2), id(3), id(4), id(6), id(1), id(5)]);

    let first = &view.main[0];
    assert!(first.open);
    assert_eq!(first.label, "修正中");
    assert_eq!(first.length.as_deref(), Some("2:00:00"));
    assert_eq!(first.end, RowEnd::Time("14:52".to_owned()));
    assert_eq!(first.state, SessionState::Done);
    assert!(!first.recording_missing);
    assert!(view.main[1].length.is_none());

    let old = &view.main[4];
    assert!(!old.open);
    assert_eq!(old.label, "未着手");
    assert_eq!(old.length.as_deref(), Some("1:00:00"));
    assert!(old.recording_missing);

    let paused = &view.main[3];
    assert_eq!(paused.state, SessionState::Failed);
    assert_eq!(paused.end, RowEnd::Failed);
    assert_eq!(paused.end.japanese(), "失敗");

    let work = &view.work[0];
    assert_eq!(work.state, SessionState::Running);
    assert_eq!(work.end, RowEnd::Running { percent: 41 });
    assert_eq!(work.end.japanese(), "文字起こし中 41%");

    shelf.archive_open = true;
    let opened = shelf.view(&data);
    assert_eq!(ids(&opened.archive), vec![id(8)]);
    assert!(opened.archive_open);
    assert_eq!(opened.shown.last(), Some(&id(8)));

    let data_without_run = ShelfData {
        sessions: &entries,
        labels: &labels,
        open: Some(&open),
        work: &[],
        now: local(2026, 12, 24, 15, 10),
    };
    let idle = shelf.view(&data_without_run);
    assert!(idle.work.is_empty());
    assert_eq!(
        ids(&idle.main),
        vec![id(5), id(2), id(3), id(4), id(6), id(1)]
    );
    assert_eq!(idle.main[0].state, SessionState::Paused);
    assert_eq!(idle.main[0].end, RowEnd::Paused);
    assert_eq!(idle.main[0].end.japanese(), "一時停止");
}

#[test]
fn waiting_rows_keep_their_place_in_the_whole_queue() {
    let labels = Labels::default();
    let sessions = vec![
        stored(1, "走る", LabelId::new(1), 50, None, interrupted(), false),
        stored(2, "待つ一", LabelId::new(1), 40, None, failed(), false),
        stored(3, "待つ二", LabelId::new(2), 30, None, done(), true),
        stored(4, "待つ三", LabelId::new(2), 20, None, interrupted(), false),
        stored(5, "終わった", LabelId::new(1), 10, None, done(), false),
    ];
    let entries = entries(&sessions);
    let work = [
        Work::Running {
            id: id(1),
            percent: 130,
        },
        Work::Waiting { id: id(2) },
        Work::Waiting { id: id(3) },
        Work::Waiting { id: id(4) },
    ];
    let data = ShelfData {
        sessions: &entries,
        labels: &labels,
        open: None,
        work: &work,
        now: local(2026, 12, 24, 15, 10),
    };
    let shelf = Shelf::new();
    let view = shelf.view(&data);
    assert_eq!(ids(&view.main), vec![id(5)]);
    assert_eq!(ids(&view.work), vec![id(1), id(2), id(3), id(4)]);
    assert_eq!(view.work[0].state, SessionState::Running);
    assert_eq!(view.work[0].end, RowEnd::Running { percent: 100 });
    assert_eq!(view.work[1].state, SessionState::Waiting);
    assert_eq!(view.work[1].end, RowEnd::Waiting { place: 1 });
    assert_eq!(view.work[1].end.japanese(), "キュー 1");
    assert_eq!(view.work[2].end, RowEnd::Waiting { place: 2 });
    assert_eq!(view.work[3].end, RowEnd::Waiting { place: 3 });
    assert_eq!(view.archive_count, 0);
    assert_eq!(view.shown, vec![id(5), id(1), id(2), id(3), id(4)]);

    let filtered = Shelf {
        filter: Filter {
            labels: [LabelId::new(2)].into_iter().collect(),
            ..Filter::default()
        },
        archive_open: false,
    };
    let filtered_view = filtered.view(&data);
    assert_eq!(ids(&filtered_view.main), vec![id(3), id(4)]);
    assert!(filtered_view.work.is_empty());
    assert_eq!(filtered_view.main[0].end, RowEnd::Waiting { place: 2 });
    assert_eq!(filtered_view.main[1].end, RowEnd::Waiting { place: 3 });
    assert_eq!(filtered_view.shown, vec![id(3), id(4)]);

    let searched = Shelf {
        filter: Filter {
            search: "待つ".to_owned(),
            ..Filter::default()
        },
        archive_open: false,
    };
    let searched_view = searched.view(&data);
    assert_eq!(ids(&searched_view.main), vec![id(2), id(3), id(4)]);
    assert!(searched_view.work.is_empty());
    assert_eq!(searched_view.main[1].end, RowEnd::Waiting { place: 2 });
}

#[test]
fn finished_sessions_show_done_until_opened() {
    let labels = Labels::default();
    let sessions = vec![
        stored(1, "未読", LabelId::new(1), 30, None, done(), false),
        stored(2, "開いた", LabelId::new(1), 20, None, done(), false),
        stored(3, "閲覧済み", LabelId::new(1), 10, None, done(), false),
    ];
    let mut entries = entries(&sessions);
    entries[0].unseen = true;
    entries[1].unseen = true;
    let open = id(2);
    let data = ShelfData {
        sessions: &entries,
        labels: &labels,
        open: Some(&open),
        work: &[],
        now: local(2026, 12, 24, 15, 10),
    };
    let view = Shelf::new().view(&data);
    assert_eq!(view.main[0].end, RowEnd::Done);
    assert_eq!(view.main[0].end.japanese(), "文字起こし済み");
    assert_eq!(view.main[1].end, RowEnd::Time("14:52".to_owned()));
    assert_eq!(view.main[2].end, RowEnd::Time("14:52".to_owned()));

    let open = id(1);
    let data = ShelfData {
        sessions: &entries,
        labels: &labels,
        open: Some(&open),
        work: &[],
        now: local(2026, 12, 24, 15, 10),
    };
    let view = Shelf::new().view(&data);
    assert_eq!(view.main[0].end, RowEnd::Time("14:52".to_owned()));
    assert_eq!(view.main[1].end, RowEnd::Done);
}

#[test]
fn work_line_recaps_running_and_waiting() {
    assert_eq!(work_line(&[]), None);
    assert_eq!(
        work_line(&[Work::Waiting { id: id(1) }]),
        Some("キュー 1".to_owned())
    );
    assert_eq!(
        work_line(&[Work::Waiting { id: id(1) }, Work::Waiting { id: id(2) }]),
        Some("キュー 2".to_owned())
    );
    assert_eq!(
        work_line(&[Work::Running {
            id: id(1),
            percent: 42
        }]),
        Some("文字起こし中 42%".to_owned())
    );
    assert_eq!(
        work_line(&[Work::Running {
            id: id(1),
            percent: 142
        }]),
        Some("文字起こし中 100%".to_owned())
    );
    assert_eq!(
        work_line(&[
            Work::Running {
                id: id(1),
                percent: 42
            },
            Work::Waiting { id: id(2) },
            Work::Waiting { id: id(3) }
        ]),
        Some("文字起こし中 42%\u{3000}キュー 2".to_owned())
    );
    assert_eq!(
        work_line(&[
            Work::Running {
                id: id(1),
                percent: 42
            },
            Work::Running {
                id: id(2),
                percent: 10
            },
            Work::Waiting { id: id(3) },
            Work::Waiting { id: id(4) }
        ]),
        Some("文字起こし中 2 件\u{3000}キュー 2".to_owned())
    );
    assert_eq!(
        work_line(&[
            Work::Running {
                id: id(1),
                percent: 42
            },
            Work::Running {
                id: id(2),
                percent: 10
            }
        ]),
        Some("文字起こし中 2 件".to_owned())
    );
}

#[test]
fn ctrl_tab_order_covers_every_shown_row_once() {
    let labels = Labels::default();
    let sessions = vec![
        stored(1, "main", LabelId::new(1), 30, None, done(), false),
        stored(
            2,
            "waiting",
            LabelId::new(1),
            20,
            None,
            interrupted(),
            false,
        ),
        stored(
            3,
            "running",
            LabelId::new(1),
            10,
            None,
            interrupted(),
            false,
        ),
        stored(4, "archived", LabelId::new(1), 5, None, done(), true),
    ];
    let entries = entries(&sessions);
    let work = [
        Work::Running {
            id: id(3),
            percent: 50,
        },
        Work::Waiting { id: id(2) },
    ];
    let data = ShelfData {
        sessions: &entries,
        labels: &labels,
        open: None,
        work: &work,
        now: local(2026, 12, 24, 15, 10),
    };
    let shelf = Shelf {
        filter: Filter::default(),
        archive_open: true,
    };
    let view = shelf.view(&data);
    assert_eq!(view.shown, vec![id(1), id(3), id(2), id(4)]);
    let mut seen = BTreeSet::new();
    for id in &view.shown {
        assert!(seen.insert(id.clone()));
    }
    assert_eq!(view.next_session(Some(&id(1))), Some(&id(3)));
    assert_eq!(view.next_session(Some(&id(3))), Some(&id(2)));
    assert_eq!(view.next_session(Some(&id(2))), Some(&id(4)));
    assert_eq!(view.next_session(Some(&id(4))), Some(&id(1)));
    assert_eq!(view.previous_session(Some(&id(3))), Some(&id(1)));

    let filtered = Shelf {
        filter: Filter {
            labels: [LabelId::new(1)].into_iter().collect(),
            ..Filter::default()
        },
        archive_open: true,
    };
    let filtered_view = filtered.view(&data);
    assert_eq!(filtered_view.shown, vec![id(1), id(2), id(3), id(4)]);
    let mut seen = BTreeSet::new();
    for id in &filtered_view.shown {
        assert!(seen.insert(id.clone()));
    }
}

#[test]
fn search_and_filter_rules_match_the_mock() {
    let labels = Labels::default();
    let sessions = vec![
        stored(
            1,
            "2026-12-08_座談会_街の本屋",
            LabelId::new(2),
            9,
            None,
            done(),
            false,
        ),
        stored(
            2,
            "2026-12-23_編集会議",
            LabelId::new(1),
            8,
            None,
            done(),
            false,
        ),
        stored(
            3,
            "2026-12-18_電話取材_佐藤さん",
            LabelId::new(2),
            7,
            None,
            failed(),
            false,
        ),
        stored(
            4,
            "2026-12-15_対談_装丁の話",
            LabelId::new(3),
            6,
            None,
            done(),
            false,
        ),
        stored(
            5,
            "2026-12-17_定例打ち合わせ",
            LabelId::new(1),
            5,
            None,
            failed(),
            false,
        ),
        stored(
            6,
            "2026-11-28_座談会_古書市",
            LabelId::new(3),
            4,
            None,
            done(),
            true,
        ),
        stored(
            7,
            "2026-11-20_電話取材_印刷所",
            LabelId::new(3),
            3,
            None,
            done(),
            true,
        ),
    ];
    let entries = entries(&sessions);
    let work = [
        Work::Running {
            id: id(2),
            percent: 41,
        },
        Work::Waiting { id: id(5) },
    ];
    let data = ShelfData {
        sessions: &entries,
        labels: &labels,
        open: None,
        work: &work,
        now: local(2026, 12, 24, 15, 10),
    };
    let mut shelf = Shelf::new();
    let view = shelf.view(&data);
    assert_eq!(ids(&view.main), vec![id(1), id(3), id(4)]);
    assert_eq!(ids(&view.work), vec![id(2), id(5)]);
    assert_eq!(view.archive_count, 2);

    shelf.filter.toggle_label(LabelId::new(1));
    let one_label = shelf.view(&data);
    assert!(one_label.narrowed);
    assert_eq!(ids(&one_label.main), vec![id(2), id(5)]);
    assert!(one_label.work.is_empty());
    assert_eq!(one_label.archive_count, 0);
    assert!(one_label.archive.is_empty());

    shelf.filter.toggle_label(LabelId::new(2));
    let two_labels = shelf.view(&data);
    assert_eq!(ids(&two_labels.main), vec![id(1), id(2), id(3), id(5)]);
    assert_eq!(two_labels.archive_count, 0);

    shelf.filter.toggle_state(SessionState::Failed);
    let label_and_state = shelf.view(&data);
    assert_eq!(ids(&label_and_state.main), vec![id(3)]);
    assert_eq!(label_and_state.archive_count, 0);

    shelf.filter = Filter {
        labels: [LabelId::new(3)].into_iter().collect(),
        states: BTreeSet::new(),
        search: String::new(),
    };
    let archive_filtered = shelf.view(&data);
    assert_eq!(ids(&archive_filtered.main), vec![id(4)]);
    assert_eq!(archive_filtered.archive_count, 2);
    assert!(archive_filtered.archive.is_empty());
    assert!(!archive_filtered.archive_open);
    assert_eq!(archive_filtered.empty, EmptyList::None);
    shelf.archive_open = true;
    let archive_opened = shelf.view(&data);
    assert_eq!(ids(&archive_opened.archive), vec![id(6), id(7)]);
    assert!(archive_opened.archive_open);

    shelf.filter = Filter {
        labels: BTreeSet::new(),
        states: BTreeSet::new(),
        search: "電話".to_owned(),
    };
    shelf.archive_open = false;
    let searched_archive = shelf.view(&data);
    assert!(searched_archive.narrowed);
    assert!(searched_archive.search_active);
    assert_eq!(ids(&searched_archive.main), vec![id(3)]);
    assert!(searched_archive.work.is_empty());
    assert_eq!(searched_archive.archive_count, 1);
    assert_eq!(ids(&searched_archive.archive), vec![id(7)]);
    assert!(searched_archive.archive_open);
    assert_eq!(searched_archive.main[0].marks, vec![11..17]);

    shelf.filter.search = "会議".to_owned();
    let searched_running = shelf.view(&data);
    assert_eq!(ids(&searched_running.main), vec![id(2)]);
    assert!(searched_running.work.is_empty());
    assert_eq!(searched_running.archive_count, 0);
    assert!(!searched_running.archive_open);

    shelf.filter.search = "2026 座談会".to_owned();
    let two_terms = shelf.view(&data);
    assert_eq!(ids(&two_terms.main), vec![id(1)]);
    assert_eq!(ids(&two_terms.archive), vec![id(6)]);

    shelf.filter.search = "２０２６-12-19".to_owned();
    assert_eq!(shelf.view(&data).empty, EmptyList::NoMatches);

    shelf.filter.search = "未着手".to_owned();
    assert_eq!(shelf.view(&data).empty, EmptyList::NoMatches);

    shelf.filter.search = "　 ".to_owned();
    let blank_search = shelf.view(&data);
    assert!(!blank_search.narrowed);
    assert!(!blank_search.search_active);

    shelf.filter.search = "ｄ2026-99".to_owned();
    let nothing = shelf.view(&data);
    assert_eq!(nothing.empty, EmptyList::NoMatches);
    assert!(nothing.main.is_empty());
    assert!(nothing.archive.is_empty());
}

#[test]
fn filter_counts_ignore_their_own_group_and_archived_sessions() {
    let labels = Labels::default();
    let sessions = vec![
        stored(1, "a done", LabelId::new(2), 9, None, done(), false),
        stored(2, "b running", LabelId::new(1), 8, None, done(), false),
        stored(3, "c failed", LabelId::new(2), 7, None, failed(), false),
        stored(4, "d failed", LabelId::new(1), 6, None, failed(), false),
        stored(
            5,
            "e paused",
            LabelId::new(3),
            5,
            None,
            interrupted(),
            false,
        ),
        stored(
            6,
            "f archived failed",
            LabelId::new(1),
            4,
            None,
            failed(),
            true,
        ),
    ];
    let entries = entries(&sessions);
    let work = [
        Work::Running {
            id: id(2),
            percent: 41,
        },
        Work::Waiting { id: id(5) },
    ];
    let data = ShelfData {
        sessions: &entries,
        labels: &labels,
        open: None,
        work: &work,
        now: local(2026, 12, 24, 15, 10),
    };
    let shelf = Shelf {
        filter: Filter {
            labels: [LabelId::new(1), LabelId::new(2)].into_iter().collect(),
            states: [SessionState::Failed].into_iter().collect(),
            search: String::new(),
        },
        archive_open: false,
    };
    let counts = shelf.counts(&data);
    assert_eq!(counts.label(&LabelId::new(1)), 1);
    assert_eq!(counts.label(&LabelId::new(2)), 1);
    assert_eq!(counts.label(&LabelId::new(3)), 0);
    assert_eq!(counts.state(SessionState::Running), 1);
    assert_eq!(counts.state(SessionState::Waiting), 0);
    assert_eq!(counts.state(SessionState::Paused), 0);
    assert_eq!(counts.state(SessionState::Failed), 2);
    assert_eq!(counts.state(SessionState::Done), 1);

    let searched = Shelf {
        filter: Filter {
            labels: [LabelId::new(1), LabelId::new(2)].into_iter().collect(),
            states: [SessionState::Failed].into_iter().collect(),
            search: "failed".to_owned(),
        },
        archive_open: false,
    };
    let searched_counts = searched.counts(&data);
    assert_eq!(searched_counts.label(&LabelId::new(1)), 1);
    assert_eq!(searched_counts.label(&LabelId::new(2)), 1);
    assert_eq!(searched_counts.state(SessionState::Failed), 2);
    assert_eq!(searched_counts.state(SessionState::Running), 0);
    assert_eq!(searched_counts.state(SessionState::Waiting), 0);

    let all = Shelf::new();
    let all_counts = all.counts(&data);
    assert_eq!(all_counts.label(&LabelId::new(1)), 2);
    assert_eq!(all_counts.label(&LabelId::new(2)), 2);
    assert_eq!(all_counts.label(&LabelId::new(3)), 1);
    assert_eq!(all_counts.state(SessionState::Running), 1);
    assert_eq!(all_counts.state(SessionState::Waiting), 1);
    assert_eq!(all_counts.state(SessionState::Paused), 0);
    assert_eq!(all_counts.state(SessionState::Failed), 2);
    assert_eq!(all_counts.state(SessionState::Done), 1);
}

#[test]
fn filter_toggles_and_clears_by_groups() {
    let mut filter = Filter::new();
    assert!(!filter.is_filtered());
    assert!(!filter.is_narrowed());
    filter.toggle_label(LabelId::new(1));
    filter.toggle_label(LabelId::new(2));
    assert_eq!(
        filter.labels,
        [LabelId::new(1), LabelId::new(2)].into_iter().collect()
    );
    filter.toggle_label(LabelId::new(1));
    assert_eq!(filter.labels, [LabelId::new(2)].into_iter().collect());
    filter.toggle_state(SessionState::Paused);
    filter.toggle_state(SessionState::Done);
    filter.toggle_state(SessionState::Paused);
    assert_eq!(filter.states, [SessionState::Done].into_iter().collect());
    assert!(filter.is_filtered());
    assert!(filter.is_narrowed());
    let names: Vec<&str> = SessionState::ALL
        .iter()
        .map(|state| state.japanese())
        .collect();
    assert_eq!(
        names,
        [
            "文字起こし中",
            "キュー",
            "一時停止",
            "失敗",
            "文字起こし済み"
        ]
    );
    assert_eq!(RowEnd::Running { percent: 7 }.japanese(), "文字起こし中 7%");
    assert_eq!(RowEnd::Waiting { place: 2 }.japanese(), "キュー 2");
    assert_eq!(RowEnd::Paused.japanese(), "一時停止");
    assert_eq!(RowEnd::Failed.japanese(), "失敗");
    assert_eq!(RowEnd::Done.japanese(), "文字起こし済み");
    assert_eq!(RowEnd::Time("昨日".to_owned()).japanese(), "昨日");
}

#[test]
fn marks_are_byte_ranges_on_character_borders_covering_found_words() {
    assert_eq!(highlight_ranges("会議の会議", "会議"), vec![0..6, 9..15]);
    assert_eq!(
        highlight_ranges("2026-12-19_読書会", "2026 読書会"),
        vec![0..4, 11..20]
    );
    assert_eq!(highlight_ranges("２０２６年", "2026"), vec![0..12]);
    assert_eq!(highlight_ranges("ｶﾞｯｺｳ", "ガッコウ"), vec![0..15]);
    assert_eq!(highlight_ranges("xｱｲｳy", "アイウ"), vec![1..10]);
    assert_eq!(highlight_ranges("会議録音", "会議 録音"), vec![0..12]);
    assert_eq!(highlight_ranges("aaaa", "aa"), vec![0..4]);
    assert_eq!(highlight_ranges("ABC", "abc"), vec![0..3]);
    assert_eq!(highlight_ranges("会議", ""), Vec::<Range<usize>>::new());
    assert_eq!(highlight_ranges("会議", "　 "), Vec::<Range<usize>>::new());
    assert_eq!(highlight_ranges("会議", "電話"), Vec::<Range<usize>>::new());
    for (name, search) in [
        ("会議の会議", "会議"),
        ("2026-12-19_読書会", "2026 読書会"),
        ("ｶﾞｯｺｳx", "ガッコウ"),
    ] {
        for found in highlight_ranges(name, search) {
            assert!(name.is_char_boundary(found.start));
            assert!(name.is_char_boundary(found.end));
            assert!(found.start < found.end);
        }
    }
}

#[test]
fn next_and_previous_wrap_in_the_shown_order() {
    let labels = Labels::default();
    let sessions = vec![
        stored(1, "one", LabelId::new(1), 3, None, done(), false),
        stored(2, "two", LabelId::new(1), 2, None, done(), false),
        stored(3, "three", LabelId::new(1), 1, None, done(), false),
        stored(4, "archived", LabelId::new(1), 4, None, done(), true),
    ];
    let entries = entries(&sessions);
    let data = ShelfData {
        sessions: &entries,
        labels: &labels,
        open: None,
        work: &[],
        now: local(2026, 12, 24, 15, 10),
    };
    let mut shelf = Shelf::new();
    let view = shelf.view(&data);
    assert_eq!(view.shown, vec![id(1), id(2), id(3)]);
    assert_eq!(view.next_session(Some(&id(1))), Some(&id(2)));
    assert_eq!(view.next_session(Some(&id(3))), Some(&id(1)));
    assert_eq!(view.previous_session(Some(&id(1))), Some(&id(3)));
    assert_eq!(view.previous_session(Some(&id(2))), Some(&id(1)));
    assert_eq!(view.next_session(None), Some(&id(1)));
    assert_eq!(view.previous_session(None), Some(&id(3)));
    assert_eq!(view.next_session(Some(&id(99))), Some(&id(1)));
    assert_eq!(view.previous_session(Some(&id(99))), Some(&id(3)));

    shelf.archive_open = true;
    let opened = shelf.view(&data);
    assert_eq!(opened.shown, vec![id(1), id(2), id(3), id(4)]);
    assert_eq!(opened.next_session(Some(&id(3))), Some(&id(4)));

    let empty_data = ShelfData {
        sessions: &[],
        labels: &labels,
        open: None,
        work: &[],
        now: local(2026, 12, 24, 15, 10),
    };
    let empty = shelf.view(&empty_data);
    assert_eq!(empty.next_session(None), None);
    assert_eq!(empty.previous_session(None), None);
}

#[test]
fn focus_moves_to_the_neighbour_when_the_focused_row_disappears() {
    let before = vec![id(1), id(2), id(3)];
    assert_eq!(
        focus_after_leaving(&before, &id(2), &[id(1), id(3)]),
        Some(id(3))
    );
    assert_eq!(
        focus_after_leaving(&before, &id(3), &[id(1), id(2)]),
        Some(id(2))
    );
    assert_eq!(
        focus_after_leaving(&before, &id(1), &[id(2), id(3)]),
        Some(id(2))
    );
    assert_eq!(
        focus_after_leaving(&before, &id(99), &[id(2), id(3)]),
        Some(id(2))
    );
    assert_eq!(focus_after_leaving(&before, &id(2), &before.clone()), None);
    assert_eq!(focus_after_leaving(&before, &id(2), &[]), None);
    assert_eq!(focus_after_leaving(&[], &id(2), &[id(3)]), Some(id(3)));

    let labels = Labels::default();
    let all = vec![
        stored(1, "one", LabelId::new(1), 3, None, done(), false),
        stored(2, "two", LabelId::new(1), 2, None, done(), false),
        stored(3, "three", LabelId::new(1), 1, None, done(), false),
    ];
    let remaining = vec![all[0].clone(), all[2].clone()];
    let all_entries = entries(&all);
    let remaining_entries = entries(&remaining);
    let before_view = Shelf::new().view(&ShelfData {
        sessions: &all_entries,
        labels: &labels,
        open: None,
        work: &[],
        now: local(2026, 12, 24, 15, 10),
    });
    let after_view = Shelf::new().view(&ShelfData {
        sessions: &remaining_entries,
        labels: &labels,
        open: None,
        work: &[],
        now: local(2026, 12, 24, 15, 10),
    });
    assert_eq!(
        before_view.focus_after_leaving(&id(2), &after_view),
        Some(id(3))
    );
}

#[test]
fn empty_lists_say_which_kind_of_empty_they_are() {
    let labels = Labels::default();
    let empty_entries: Vec<ShelfSession<'_>> = Vec::new();
    let data = ShelfData {
        sessions: &empty_entries,
        labels: &labels,
        open: None,
        work: &[],
        now: local(2026, 12, 24, 15, 10),
    };
    let shelf = Shelf::new();
    let view = shelf.view(&data);
    assert_eq!(view.empty, EmptyList::NoSessions);
    assert!(view.main.is_empty());
    assert_eq!(view.archive_count, 0);

    let sessions = vec![stored(
        1,
        "archived",
        LabelId::new(1),
        1,
        None,
        done(),
        true,
    )];
    let archive_entries = entries(&sessions);
    let data = ShelfData {
        sessions: &archive_entries,
        labels: &labels,
        open: None,
        work: &[],
        now: local(2026, 12, 24, 15, 10),
    };
    let only_archive = shelf.view(&data);
    assert_eq!(only_archive.empty, EmptyList::NoSessions);
    assert_eq!(only_archive.archive_count, 1);

    let filtered = Shelf {
        filter: Filter {
            labels: [LabelId::new(2)].into_iter().collect(),
            ..Filter::default()
        },
        archive_open: false,
    };
    assert_eq!(filtered.view(&data).empty, EmptyList::NoMatches);

    let running_only = vec![stored(
        2,
        "running",
        LabelId::new(1),
        2,
        None,
        interrupted(),
        false,
    )];
    let running_entries = entries(&running_only);
    let work = [Work::Running {
        id: id(2),
        percent: 20,
    }];
    let data = ShelfData {
        sessions: &running_entries,
        labels: &labels,
        open: None,
        work: &work,
        now: local(2026, 12, 24, 15, 10),
    };
    let running_view = shelf.view(&data);
    assert!(running_view.main.is_empty());
    assert_eq!(ids(&running_view.work), vec![id(2)]);
    assert_eq!(running_view.empty, EmptyList::None);
}

fn reference_marks(name: &str, search: &str) -> Vec<Range<usize>> {
    let (chars, sources) = fold_with_sources(name);
    let terms = term_list(search);
    let mut hit = vec![false; chars.len()];
    for start in 0..chars.len() {
        for end in start + 1..=chars.len() {
            if terms.iter().any(|term| chars[start..end] == term[..]) {
                for marked in &mut hit[start..end] {
                    *marked = true;
                }
            }
        }
    }
    let mut ranges: Vec<Range<usize>> = Vec::new();
    for (index, marked) in hit.iter().enumerate() {
        if !marked {
            continue;
        }
        let (start, end) = sources[index];
        match ranges.last_mut() {
            Some(last) if start <= last.end => last.end = last.end.max(end),
            _ => ranges.push(start..end),
        }
    }
    ranges
}

#[derive(Clone, Debug)]
struct Case {
    id: SessionId,
    name: String,
    label: LabelId,
    edited: u64,
    length: Option<SamplePos>,
    status: SessionStatus,
    archived: bool,
    missing: bool,
    unseen: bool,
    edited_local: LocalTime,
}

fn name_text() -> impl Strategy<Value = String> {
    let pieces = prop_oneof![
        Just("会議".to_owned()),
        Just("録音".to_owned()),
        Just("2026".to_owned()),
        Just("２０２６".to_owned()),
        Just("ｱｲｳ".to_owned()),
        Just("アイウ".to_owned()),
        Just("ｶﾞ".to_owned()),
        Just("ガ".to_owned()),
        Just("電話".to_owned()),
        Just("ABC".to_owned()),
        Just("abc".to_owned()),
        Just("_".to_owned()),
        Just("-".to_owned()),
        Just(" ".to_owned()),
        Just("　".to_owned()),
    ];
    prop_oneof![
        proptest::collection::vec(pieces, 0..if cfg!(miri) { 3 } else { 7 })
            .prop_map(|parts| parts.concat()),
        proptest::collection::vec(any::<char>(), 0..if cfg!(miri) { 3 } else { 12 })
            .prop_map(|chars| chars.into_iter().collect()),
    ]
}

fn label_pick() -> impl Strategy<Value = LabelId> {
    prop_oneof![
        Just(LabelId::new(1)),
        Just(LabelId::new(2)),
        Just(LabelId::new(3)),
        Just(LabelId::new(9)),
    ]
}

fn status_pick() -> impl Strategy<Value = SessionStatus> {
    prop_oneof![Just(interrupted()), Just(failed()), Just(done()),]
}

fn local_pick() -> impl Strategy<Value = LocalTime> {
    (2024_i32..=2027, 1_u8..=12, 1_u8..=28, 0_u8..24, 0_u8..60).prop_map(
        |(year, month, day, hour, minute)| LocalTime::new(year, month, day, hour, minute, 0),
    )
}

fn case_strategy() -> impl Strategy<Value = Vec<Case>> {
    proptest::collection::vec(
        (
            name_text(),
            label_pick(),
            any::<u64>(),
            prop::option::of(0_u64..10_000),
            status_pick(),
            any::<bool>(),
            any::<bool>(),
            any::<bool>(),
            local_pick(),
        ),
        0..=if cfg!(miri) { 2 } else { 7 },
    )
    .prop_map(|items| {
        items
            .into_iter()
            .enumerate()
            .map(
                |(
                    index,
                    (name, label, edited, length, status, archived, missing, unseen, local),
                )| Case {
                    id: id(index as u32 + 1),
                    name,
                    label,
                    edited,
                    length: length.map(SamplePos::new),
                    status,
                    archived,
                    missing,
                    unseen,
                    edited_local: local,
                },
            )
            .collect()
    })
}

type WorkSpec = (usize, bool, u8);

fn build_work(cases: &[Case], spec: &[WorkSpec]) -> Vec<Work> {
    let mut seen = BTreeSet::new();
    let mut running = Vec::new();
    let mut waiting = Vec::new();
    for &(index, is_waiting, percent) in spec {
        let Some(case) = cases.get(index) else {
            continue;
        };
        if !seen.insert(case.id.clone()) {
            continue;
        }
        if is_waiting {
            waiting.push(Work::Waiting {
                id: case.id.clone(),
            });
        } else {
            running.push(Work::Running {
                id: case.id.clone(),
                percent,
            });
        }
    }
    running.into_iter().chain(waiting).collect()
}

fn filter_strategy() -> impl Strategy<Value = Filter> {
    (
        proptest::collection::vec(any::<bool>(), 3),
        proptest::collection::vec(any::<bool>(), SessionState::ALL.len()),
        name_text(),
    )
        .prop_map(|(labels, states, search)| Filter {
            labels: labels
                .into_iter()
                .enumerate()
                .filter(|(_, chosen)| *chosen)
                .map(|(index, _)| LabelId::new(index as u64 + 1))
                .collect(),
            states: states
                .into_iter()
                .enumerate()
                .filter(|(_, chosen)| *chosen)
                .map(|(index, _)| SessionState::ALL[index])
                .collect(),
            search,
        })
}

proptest! {
    #![proptest_config(test_config())]

    #[test]
    fn view_and_counts_match_a_plain_reference(
        cases in case_strategy(),
        filter in filter_strategy(),
        archive_open in any::<bool>(),
        open_index in prop::option::of(0_usize..10),
        work_spec in proptest::collection::vec(
            (0_usize..10, any::<bool>(), 0_u8..=120),
            0..=if cfg!(miri) { 2 } else { 5 },
        ),
    ) {
        let labels = Labels::default();
        let sessions: Vec<Stored> = cases
            .iter()
            .map(|case| {
                (
                    case.id.clone(),
                    make_session(
                        &case.name,
                        case.label,
                        case.edited,
                        case.length,
                        case.status.clone(),
                        case.archived,
                    ),
                    case.edited_local,
                    case.missing,
                )
            })
            .collect();
        let mut entries = entries(&sessions);
        for (entry, case) in entries.iter_mut().zip(&cases) {
            entry.recording_missing = case.missing;
            entry.unseen = case.unseen;
        }
        let work = build_work(&cases, &work_spec);
        let open = open_index.and_then(|index| cases.get(index)).map(|case| &case.id);
        let now = local(2026, 12, 24, 15, 10);
        let data = ShelfData {
            sessions: &entries,
            labels: &labels,
            open,
            work: &work,
            now,
        };
        let shelf = Shelf { filter: filter.clone(), archive_open };
        let view = shelf.view(&data);
        let counts = shelf.counts(&data);

        let terms = term_list(&filter.search);
        let search_active = !terms.is_empty();
        let filtered = !filter.labels.is_empty() || !filter.states.is_empty();
        let narrowed = filtered || search_active;
        let resolve = |label: &LabelId| labels.resolve(label);
        let work_item = |case: &Case| work.iter().find(|item| item.id() == &case.id);
        let waited_place = |case: &Case| {
            let mut place = 0;
            for item in &work {
                if let Work::Waiting { id } = item {
                    place += 1;
                    if id == &case.id {
                        return place;
                    }
                }
            }
            0
        };
        let ref_state = |case: &Case| match work_item(case) {
            Some(Work::Running { .. }) => SessionState::Running,
            Some(Work::Waiting { .. }) => SessionState::Waiting,
            None => match case.status {
                SessionStatus::Interrupted { .. } => SessionState::Paused,
                SessionStatus::Failed { .. } => SessionState::Failed,
                SessionStatus::Done { .. } => SessionState::Done,
            },
        };
        let effective_archived = |case: &Case| case.archived && work_item(case).is_none();
        let folded = |case: &Case| fold_with_sources(&case.name).0;
        let matches_filter = |case: &Case| {
            let label = resolve(&case.label);
            (filter.labels.is_empty() || filter.labels.contains(&label))
                && (filter.states.is_empty() || filter.states.contains(&ref_state(case)))
                && matches_terms(&folded(case), &terms)
        };
        let mut live: Vec<&Case> = cases.iter().filter(|case| !effective_archived(case)).collect();
        let mut archived: Vec<&Case> = cases.iter().filter(|case| effective_archived(case)).collect();
        let recent = |left: &Case, right: &Case| {
            right.edited.cmp(&left.edited).then_with(|| left.id.cmp(&right.id))
        };
        live.sort_by(|left, right| recent(left, right));
        archived.sort_by(|left, right| recent(left, right));

        let expected_main: Vec<&Case>;
        let expected_work: Vec<&Case>;
        let expected_archive: Vec<&Case>;
        let expected_archive_count: usize;
        let expected_archive_open: bool;
        let expected_empty: EmptyList;
        if narrowed {
            expected_main = live.iter().copied().filter(|case| matches_filter(case)).collect();
            let matching: Vec<&Case> = archived.iter().copied().filter(|case| matches_filter(case)).collect();
            expected_archive_count = matching.len();
            expected_archive_open = if search_active {
                !matching.is_empty()
            } else {
                archive_open
            };
            expected_archive = if expected_archive_open { matching } else { Vec::new() };
            expected_work = Vec::new();
            expected_empty = if expected_main.is_empty() && expected_archive_count == 0 {
                EmptyList::NoMatches
            } else {
                EmptyList::None
            };
        } else {
            expected_main = live
                .iter()
                .copied()
                .filter(|case| work_item(case).is_none())
                .collect();
            expected_work = work
                .iter()
                .filter_map(|item| cases.iter().find(|case| &case.id == item.id()))
                .collect();
            expected_archive_count = archived.len();
            expected_archive_open = archive_open;
            expected_archive = if archive_open { archived } else { Vec::new() };
            expected_empty = if expected_main.is_empty() && expected_work.is_empty() {
                EmptyList::NoSessions
            } else {
                EmptyList::None
            };
        }
        let id_list = |cases: &[&Case]| -> Vec<SessionId> {
            cases.iter().map(|case| case.id.clone()).collect()
        };
        prop_assert_eq!(ids(&view.main), id_list(&expected_main));
        prop_assert_eq!(ids(&view.work), id_list(&expected_work));
        prop_assert_eq!(ids(&view.archive), id_list(&expected_archive));
        prop_assert_eq!(view.archive_count, expected_archive_count);
        prop_assert_eq!(view.archive_open, expected_archive_open);
        prop_assert_eq!(view.narrowed, narrowed);
        prop_assert_eq!(view.search_active, search_active);
        prop_assert_eq!(view.empty, expected_empty);

        let mut seen = BTreeSet::new();
        for row in view.main.iter().chain(&view.work).chain(&view.archive) {
            prop_assert!(seen.insert(row.id.clone()), "a session appeared twice");
            let case = cases.iter().find(|case| case.id == row.id).expect("known row");
            prop_assert_eq!(&row.name, &case.name);
            prop_assert_eq!(row.marks.clone(), reference_marks(&case.name, &filter.search));
            for range in &row.marks {
                prop_assert!(case.name.is_char_boundary(range.start));
                prop_assert!(case.name.is_char_boundary(range.end));
            }
            let is_open = open.is_some_and(|id| *id == case.id);
            prop_assert_eq!(row.open, is_open);
            prop_assert_eq!(row.label_id, resolve(&case.label));
            prop_assert_eq!(&row.label, labels.name_of(&row.label_id));
            prop_assert_eq!(row.length.clone(), case.length.map(duration_text));
            prop_assert_eq!(row.recording_missing, case.missing);
            prop_assert_eq!(row.state, ref_state(case));
            let end = match ref_state(case) {
                SessionState::Running => RowEnd::Running {
                    percent: match work_item(case) {
                        Some(Work::Running { percent, .. }) => (*percent).min(100),
                        _ => 0,
                    },
                },
                SessionState::Waiting => RowEnd::Waiting {
                    place: waited_place(case),
                },
                SessionState::Paused => RowEnd::Paused,
                SessionState::Failed => RowEnd::Failed,
                SessionState::Done if case.unseen && !is_open => RowEnd::Done,
                SessionState::Done => RowEnd::Time(time_text(now, case.edited_local)),
            };
            prop_assert_eq!(row.end.clone(), end);
        }
        for row in view.main.iter().chain(&view.work).chain(&view.archive) {
            prop_assert!(view.shown.contains(&row.id));
        }
        let mut expected_shown = id_list(&expected_main);
        expected_shown.extend(id_list(&expected_work));
        expected_shown.extend(id_list(&expected_archive));
        prop_assert_eq!(view.shown, expected_shown);

        for label in labels.entries() {
            let expected = cases
                .iter()
                .filter(|case| {
                    !effective_archived(case)
                        && resolve(&case.label) == label.id
                        && (filter.states.is_empty() || filter.states.contains(&ref_state(case)))
                        && matches_terms(&folded(case), &terms)
                })
                .count();
            prop_assert_eq!(counts.label(&label.id), expected);
        }
        for state in SessionState::ALL {
            let expected = cases
                .iter()
                .filter(|case| {
                    !effective_archived(case)
                        && ref_state(case) == state
                        && (filter.labels.is_empty() || filter.labels.contains(&resolve(&case.label)))
                        && matches_terms(&folded(case), &terms)
                })
                .count();
            prop_assert_eq!(counts.state(state), expected);
        }
    }

    #[test]
    fn marks_always_lie_on_character_borders_and_cover_every_found_word(
        name in name_text(),
        search in name_text(),
    ) {
        let found = highlight_ranges(&name, &search);
        let terms = term_list(&search);
        let (chars, sources) = fold_with_sources(&name);
        let mut marked = vec![false; name.len()];
        for range in &found {
            prop_assert!(name.is_char_boundary(range.start));
            prop_assert!(name.is_char_boundary(range.end));
            prop_assert!(range.start < range.end);
            for marked_byte in marked.iter_mut().take(range.end).skip(range.start) {
                *marked_byte = true;
            }
        }
        for start in 0..chars.len() {
            for term in &terms {
                let end = start + term.len();
                if end <= chars.len() && chars[start..end] == term[..] {
                    for &(byte_start, byte_end) in sources.iter().take(end).skip(start) {
                        for marked_byte in marked.iter_mut().take(byte_end).skip(byte_start) {
                            prop_assert!(*marked_byte, "found word was not marked");
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn every_session_is_in_exactly_one_place(
        cases in case_strategy(),
        filter in filter_strategy(),
        archive_open in any::<bool>(),
        work_spec in proptest::collection::vec((0_usize..10, any::<bool>(), 0_u8..=100), 0..=5),
    ) {
        let labels = Labels::default();
        let sessions: Vec<Stored> = cases
            .iter()
            .map(|case| {
                (
                    case.id.clone(),
                    make_session(
                        &case.name,
                        case.label,
                        case.edited,
                        case.length,
                        case.status.clone(),
                        case.archived,
                    ),
                    case.edited_local,
                    case.missing,
                )
            })
            .collect();
        let mut entries = entries(&sessions);
        for (entry, case) in entries.iter_mut().zip(&cases) {
            entry.unseen = case.unseen;
        }
        let work = build_work(&cases, &work_spec);
        let data = ShelfData {
            sessions: &entries,
            labels: &labels,
            open: None,
            work: &work,
            now: local(2026, 12, 24, 15, 10),
        };
        let shelf = Shelf { filter, archive_open };
        let view = shelf.view(&data);
        let mut seen = BTreeSet::new();
        for row in view.main.iter().chain(&view.work).chain(&view.archive) {
            prop_assert!(seen.insert(row.id.clone()), "the same session appeared twice");
            prop_assert!(cases.iter().any(|case| case.id == row.id));
        }
        for case in &cases {
            let rows = view
                .main
                .iter()
                .chain(&view.work)
                .chain(&view.archive)
                .filter(|row| row.id == case.id)
                .count();
            prop_assert!(rows <= 1);
        }
        if !view.narrowed {
            let mut shown_live = BTreeSet::new();
            for row in view.main.iter().chain(&view.work) {
                let case = cases.iter().find(|case| case.id == row.id).expect("known");
                let in_work = work.iter().any(|item| item.id() == &case.id);
                prop_assert!(!case.archived || in_work);
                prop_assert!(shown_live.insert(row.id.clone()));
            }
            for case in cases.iter().filter(|case| !case.archived || work.iter().any(|item| item.id() == &case.id)) {
                prop_assert!(shown_live.contains(&case.id));
            }
            let expected_work_ids: Vec<SessionId> = work
                .iter()
                .filter_map(|item| cases.iter().find(|case| &case.id == item.id()))
                .map(|case| case.id.clone())
                .collect();
            prop_assert_eq!(ids(&view.work), expected_work_ids);
            let mut queue_place = 0;
            for item in &work {
                if let Work::Waiting { id } = item {
                    queue_place += 1;
                    if let Some(row) = view.work.iter().find(|row| &row.id == id) {
                        prop_assert_eq!(&row.end, &RowEnd::Waiting { place: queue_place });
                    }
                }
            }
        }
    }
}

#[test]
fn deleting_labels_plans_the_move_and_keeps_the_last_label() {
    let labels = Labels::default();
    let first = LabelId::new(1);
    let second = LabelId::new(2);
    assert_eq!(
        plan_label_delete(&labels, second, false),
        LabelDeletePlan::DeleteNow(first)
    );
    assert_eq!(
        plan_label_delete(&labels, second, true),
        LabelDeletePlan::Ask {
            from: second,
            to: first
        }
    );
    let mut one = labels.clone();
    one.remove(&second, &first).unwrap();
    one.remove(&LabelId::new(3), &first).unwrap();
    assert_eq!(
        plan_label_delete(&one, first, false),
        LabelDeletePlan::Unavailable
    );
}

#[test]
fn label_dialog_remembers_a_move_target_only_while_it_exists() {
    let labels = Labels::default();
    let first = LabelId::new(1);
    let second = LabelId::new(2);
    let mut state = LabelDialogState::new();
    state.request_delete(second, first);
    assert_eq!(state.move_target(&labels, second), first);
    state.choose_move_target(LabelId::new(3));
    assert!(!state.move_menu_open);
    assert_eq!(state.move_target(&labels, second), LabelId::new(3));
    assert!(state.toggle_move_menu());
    assert!(state.close_move_menu());
    assert!(!state.close_move_menu());
    assert_eq!(state.cancel_delete(), Some(second));
    assert_eq!(state.ask_delete, None);
    assert_eq!(state.move_to, None);
    assert_eq!(state.move_target(&labels, second), first);
}

#[test]
fn undo_actions_name_the_session_and_previous_label_they_touch() {
    let session = id(7);
    let archive = UndoAction::Archive {
        id: session.clone(),
        archived: false,
    };
    assert!(archive.touches_session(&session));
    assert!(!archive.touches_session(&id(8)));
    assert_eq!(archive.previous_label(), None);
    assert!(!archive.uses_label(LabelId::new(2)));
    let labels = Labels::default();
    assert!(archive.applicable(&labels));
    let label = UndoAction::Label {
        id: session.clone(),
        previous: LabelId::new(2),
    };
    assert!(label.touches_session(&session));
    assert!(label.uses_label(LabelId::new(2)));
    assert!(!label.uses_label(LabelId::new(1)));
    assert!(label.applicable(&labels));
    let mut without = labels.clone();
    without.remove(&LabelId::new(2), &LabelId::new(1)).unwrap();
    assert!(!label.applicable(&without));
    let take_out = UndoAction::TakeOut {
        id: session.clone(),
    };
    assert!(take_out.touches_session(&session));
    assert!(!take_out.touches_session(&id(8)));
    assert_eq!(take_out.previous_label(), None);
    assert!(!take_out.uses_label(LabelId::new(2)));
    assert!(take_out.applicable(&without));
}

#[test]
fn row_menu_disables_what_the_running_and_waiting_sessions_cannot_do() {
    let idle = RowMenu::new(SessionState::Done, false, false, false, false);
    assert!(!idle.archive_disabled());
    assert!(!idle.delete_disabled());
    assert_eq!(idle.archive_label(), "アーカイブ");
    assert!(idle.pause_disabled());
    assert!(idle.resume_disabled());
    assert!(idle.cancel_disabled());
    assert!(idle.move_up_disabled());
    assert!(idle.move_down_disabled());
    assert!(idle.take_out_disabled());

    let running = RowMenu::new(SessionState::Running, false, false, false, false);
    assert!(running.archive_disabled());
    assert!(running.delete_disabled());
    assert!(!running.pause_disabled());
    assert!(!running.cancel_disabled());
    assert!(running.resume_disabled());
    assert!(running.move_up_disabled());
    assert!(running.move_down_disabled());
    assert!(running.take_out_disabled());

    let waiting_first = RowMenu::new(SessionState::Waiting, false, true, false, false);
    assert!(waiting_first.archive_disabled());
    assert!(!waiting_first.delete_disabled());
    assert!(waiting_first.pause_disabled());
    assert!(waiting_first.resume_disabled());
    assert!(waiting_first.cancel_disabled());
    assert!(waiting_first.move_up_disabled());
    assert!(!waiting_first.move_down_disabled());
    assert!(!waiting_first.take_out_disabled());
    assert_eq!(waiting_first.move_up_label(), "順番を前へ");
    assert_eq!(waiting_first.move_down_label(), "順番を後へ");
    assert_eq!(waiting_first.take_out_label(), "キューから外す");

    let waiting_last = RowMenu::new(SessionState::Waiting, false, false, true, false);
    assert!(!waiting_last.move_up_disabled());
    assert!(waiting_last.move_down_disabled());

    let waiting_only = RowMenu::new(SessionState::Waiting, false, true, true, false);
    assert!(waiting_only.move_up_disabled());
    assert!(waiting_only.move_down_disabled());

    let archived = RowMenu::new(SessionState::Done, true, false, false, false);
    assert!(!archived.archive_disabled());
    assert_eq!(archived.archive_label(), "アーカイブから戻す");
    let archived_running = RowMenu::new(SessionState::Running, true, false, false, false);
    assert!(!archived_running.archive_disabled());
    assert!(archived_running.delete_disabled());

    let paused_missing = RowMenu::new(SessionState::Paused, false, false, false, true);
    assert!(paused_missing.resume_disabled());
    assert!(!paused_missing.archive_disabled());
    assert!(!paused_missing.delete_disabled());
    let paused = RowMenu::new(SessionState::Paused, false, false, false, false);
    assert!(!paused.resume_disabled());
    let failed_missing = RowMenu::new(SessionState::Failed, false, false, false, true);
    assert!(failed_missing.resume_disabled());
    let failed = RowMenu::new(SessionState::Failed, false, false, false, false);
    assert!(!failed.resume_disabled());
}

#[test]
fn rows_report_whether_the_txt_is_stale() {
    let labels = Labels::default();
    let mut stale = stored(1, "古い", LabelId::new(1), 10, None, done(), false);
    stale.1.txt_stale = true;
    let fresh = stored(2, "新しい", LabelId::new(1), 20, None, done(), false);
    let sessions = [stale, fresh];
    let entries = entries(&sessions);
    let data = ShelfData {
        sessions: &entries,
        labels: &labels,
        open: None,
        work: &[],
        now: local(2026, 12, 24, 15, 0),
    };
    let view = Shelf::new().view(&data);
    let flags: Vec<(SessionId, bool)> = view
        .main
        .iter()
        .map(|row| (row.id.clone(), row.txt_stale))
        .collect();
    assert_eq!(flags, [(id(2), false), (id(1), true)]);
}

#[test]
fn space_pauses_only_a_running_session_and_asks_for_a_resumable_one() {
    assert_eq!(
        space_action(SessionState::Running, false),
        Some(SpaceAction::Pause)
    );
    assert_eq!(
        space_action(SessionState::Running, true),
        Some(SpaceAction::Pause)
    );
    assert_eq!(
        space_action(SessionState::Paused, false),
        Some(SpaceAction::Ask)
    );
    assert_eq!(space_action(SessionState::Paused, true), None);
    assert_eq!(
        space_action(SessionState::Failed, false),
        Some(SpaceAction::Ask)
    );
    assert_eq!(space_action(SessionState::Failed, true), None);
    assert_eq!(space_action(SessionState::Waiting, false), None);
    assert_eq!(space_action(SessionState::Waiting, true), None);
    assert_eq!(space_action(SessionState::Done, false), None);
    assert_eq!(space_action(SessionState::Done, true), None);
}
