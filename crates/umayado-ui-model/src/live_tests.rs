use proptest::prelude::*;
use umayado_core::RATE;
use umayado_core::SamplePos;
use umayado_core::speakers::Recognition;

use super::*;
use crate::eta::Progress as EtaProgress;
use crate::jobs::Failure;
use crate::projection::{HeardRegion, SettledTurns};
use crate::protocol::{JobPath, ModelChoice, ModelSelection, Summary};
use crate::session::{LabelId, Session, SessionStatus};
use crate::settings::RunModels;

fn path(name: &str) -> JobPath {
    JobPath::from(name.to_owned())
}

fn models() -> ModelSelection {
    ModelSelection {
        asr: ModelChoice::File(path("asr.gguf")),
        vad: ModelChoice::File(path("vad.gguf")),
        diarization: None,
    }
}

fn session(status: SessionStatus) -> Session {
    let mut session = Session::new(
        "会議.wav",
        "会議.txt",
        models(),
        RunModels {
            asr: "asr".to_owned(),
            vad: "vad".to_owned(),
            diarization: None,
        },
        LabelId::new(1),
        0,
    );
    session.status = status;
    session
}

fn span(start: u64, end: u64) -> umayado_core::Span {
    umayado_core::Span::new(SamplePos::new(start), SamplePos::new(end)).unwrap()
}

fn heard(index: u64) -> WorkerEvent {
    let start = index * 16_000;
    WorkerEvent::RegionHeard(HeardRegion {
        span: span(start, start + 8_000),
        heard: Recognition::from(format!("発話{index}")),
    })
}

fn progress(replayed: bool) -> WorkerEvent {
    WorkerEvent::Progress(EtaProgress {
        decoded: SamplePos::ZERO,
        total: None,
        replayed,
    })
}

fn progress_at(decoded: SamplePos, total: SamplePos, replayed: bool) -> WorkerEvent {
    WorkerEvent::Progress(EtaProgress {
        decoded,
        total: Some(total),
        replayed,
    })
}

#[test]
fn progress_of_reports_the_saved_place_for_every_status() {
    let mut interrupted = session(SessionStatus::Interrupted {
        reached: SamplePos::new(16_000),
        settled: SamplePos::ZERO,
    });
    interrupted.length = Some(SamplePos::new(32_000));
    let progress = progress_of(&interrupted);
    assert_eq!(progress.decoded, SamplePos::new(16_000));
    assert_eq!(progress.total, Some(SamplePos::new(32_000)));
    assert_eq!(progress.fraction_permille, Some(500));

    let failed = session(SessionStatus::Failed {
        failure: Failure::Crashed { code: Some(1) },
        reached: SamplePos::new(8_000),
        settled: SamplePos::ZERO,
    });
    let progress = progress_of(&failed);
    assert_eq!(progress.decoded, SamplePos::new(8_000));
    assert_eq!(progress.total, None);

    let done = session(SessionStatus::Done {
        lines: 1,
        length: SamplePos::new(32_000),
        skipped: None,
    });
    let progress = progress_of(&done);
    assert_eq!(progress.decoded, SamplePos::new(32_000));
    assert_eq!(progress.total, Some(SamplePos::new(32_000)));
    assert_eq!(progress.fraction_permille, Some(1_000));
}

#[test]
fn drain_and_finish_hand_out_buffered_replay_rows_and_relayout() {
    let saved = session(SessionStatus::Interrupted {
        reached: SamplePos::ZERO,
        settled: SamplePos::ZERO,
    });
    let mut live = Live::start(&saved, TranscriptProjection::new(Mode::Plain), 0);
    live.hear(vec![progress(true), heard(0)], 0);
    let change = live.drain();
    assert_eq!(
        change,
        Change {
            rows: true,
            relayout: false,
            save: false,
        }
    );
    assert_eq!(live.transcript().rows().len(), 1);
    assert!(!live.drain().rows);

    let mut live = Live::start(&saved, TranscriptProjection::new(Mode::Plain), 0);
    live.hear(vec![progress(true), heard(1)], 0);
    live.hear(
        vec![WorkerEvent::TurnsSettled(SettledTurns {
            turns: Vec::new(),
            watermark: SamplePos::ZERO,
        })],
        0,
    );
    let change = live.finish();
    assert_eq!(
        change,
        Change {
            rows: true,
            relayout: true,
            save: false,
        }
    );
    assert_eq!(live.transcript().rows().len(), 1);
    assert!(!live.finish().rows);
}

#[test]
fn pause_stops_the_eta_clock_until_the_live_resumes() {
    let total = SamplePos::new(100 * u64::from(RATE));
    let mut saved = session(SessionStatus::Interrupted {
        reached: SamplePos::ZERO,
        settled: SamplePos::ZERO,
    });
    saved.length = Some(total);
    let mut live = Live::start(&saved, TranscriptProjection::new(Mode::Plain), 0);
    live.hear(
        vec![progress_at(
            SamplePos::new(10 * u64::from(RATE)),
            total,
            false,
        )],
        0,
    );
    live.hear(
        vec![progress_at(
            SamplePos::new(20 * u64::from(RATE)),
            total,
            false,
        )],
        10_000,
    );
    assert_eq!(live.progress().eta_seconds, Some(40));
    live.pause(10_000);
    live.hear(
        vec![progress_at(
            SamplePos::new(30 * u64::from(RATE)),
            total,
            false,
        )],
        12_000,
    );
    assert_eq!(live.progress().eta_seconds, Some(35));
}

#[test]
fn replay_delay_counts_down_to_the_buffered_batch_deadline() {
    let saved = session(SessionStatus::Interrupted {
        reached: SamplePos::ZERO,
        settled: SamplePos::ZERO,
    });
    let mut live = Live::start(&saved, TranscriptProjection::new(Mode::Plain), 0);
    live.hear(vec![progress(true), heard(0)], 1_000);
    assert_eq!(live.replay_delay(1_000), Some(REPLAY_BATCH_DELAY_MS));
    assert_eq!(live.replay_delay(1_049), Some(1));
    assert!(live.flush_if_due(1_050).rows);
    assert_eq!(live.replay_delay(1_050), None);
}

#[test]
fn live_change_flags_report_rows_and_relayout() {
    let saved = session(SessionStatus::Interrupted {
        reached: SamplePos::ZERO,
        settled: SamplePos::ZERO,
    });
    let mut live = Live::start(&saved, TranscriptProjection::new(Mode::Plain), 0);
    let change = live.hear(vec![heard(0)], 0);
    assert_eq!(
        change,
        Change {
            rows: true,
            relayout: false,
            save: false,
        }
    );
    let change = live.hear(
        vec![WorkerEvent::TurnsSettled(SettledTurns {
            turns: Vec::new(),
            watermark: SamplePos::ZERO,
        })],
        0,
    );
    assert_eq!(
        change,
        Change {
            rows: true,
            relayout: true,
            save: false,
        }
    );
    let change = live.hear(vec![progress(false)], 0);
    assert_eq!(
        change,
        Change {
            rows: false,
            relayout: false,
            save: false,
        }
    );

    let mut saved_rows = TranscriptProjection::new(Mode::Plain);
    saved_rows.ingest([heard(0).into_fact().expect("heard event is a fact")]);
    let mut live = Live::start(&saved, saved_rows, 0);
    let change = live.hear(vec![progress(false)], 0);
    assert_eq!(
        change,
        Change {
            rows: true,
            relayout: true,
            save: false,
        }
    );
}

#[test]
fn replay_batches_flush_on_cap_deadline_end_and_finished() {
    let start = 0_u64;
    let mut batch = ReplayBatch::default();
    let ready = batch.accept(progress(true), start);
    assert_eq!(ready.len(), 1);
    for index in 0..REPLAY_BATCH_LIMIT as u64 - 1 {
        assert!(batch.accept(heard(index), start).is_empty());
    }
    let flushed = batch.accept(heard(REPLAY_BATCH_LIMIT as u64 - 1), start);
    assert_eq!(flushed.len(), REPLAY_BATCH_LIMIT);
    assert!(
        flushed
            .iter()
            .all(|event| matches!(event, WorkerEvent::RegionHeard(_)))
    );

    assert!(batch.accept(heard(20), start).is_empty());
    let flushed = batch.accept(progress(false), start);
    assert_eq!(flushed.len(), 2);
    assert!(matches!(flushed.first(), Some(WorkerEvent::RegionHeard(_))));
    assert!(matches!(flushed.last(), Some(WorkerEvent::Progress(_))));

    batch.accept(progress(true), start);
    let mut projection = TranscriptProjection::new(Mode::Plain);
    assert!(batch.accept(heard(40), start).is_empty());
    assert!(batch.accept(heard(41), start).is_empty());
    let flushed = batch.accept(
        WorkerEvent::Finished(Summary {
            lines: 2,
            length: SamplePos::new(32_000),
            skipped: None,
        }),
        start,
    );
    assert_eq!(flushed.len(), 3);
    let facts: Vec<Fact> = flushed
        .into_iter()
        .filter_map(WorkerEvent::into_fact)
        .collect();
    assert!(matches!(facts.first(), Some(Fact::RegionHeard(_))));
    assert!(matches!(facts.last(), Some(Fact::Finished)));
    projection.ingest(facts);
    assert_eq!(projection.rows().len(), 2);
    assert!(projection.is_finished());

    let mut batch = ReplayBatch::default();
    batch.accept(progress(true), start);
    assert!(batch.accept(heard(60), start).is_empty());
    let flushed = batch.accept(heard(61), start + REPLAY_BATCH_DELAY_MS);
    assert_eq!(flushed.len(), 2);
}

#[test]
fn buffered_replay_events_flush_after_deadline_without_new_events() {
    let start = 0_u64;
    let mut batch = ReplayBatch::default();
    let progress = WorkerEvent::Progress(EtaProgress {
        decoded: SamplePos::ZERO,
        total: Some(SamplePos::new(16_000)),
        replayed: true,
    });
    assert_eq!(batch.accept(progress, start).len(), 1);
    assert!(batch.accept(heard(0), start).is_empty());
    assert_eq!(batch.delay_until_due(start), Some(REPLAY_BATCH_DELAY_MS));
    assert!(
        batch
            .flush_if_due(start + REPLAY_BATCH_DELAY_MS - 1)
            .is_empty()
    );
    assert_eq!(
        batch.delay_until_due(start + REPLAY_BATCH_DELAY_MS - 1),
        Some(1)
    );
    let flushed = batch.flush_if_due(start + REPLAY_BATCH_DELAY_MS);
    assert_eq!(flushed.len(), 1);
    assert!(matches!(flushed.first(), Some(WorkerEvent::RegionHeard(_))));
    assert!(!batch.expired(start + REPLAY_BATCH_DELAY_MS));
    assert_eq!(batch.delay_until_due(start + REPLAY_BATCH_DELAY_MS), None);
}

#[test]
fn a_live_starts_from_the_saved_positions_and_hands_its_rows_out() {
    let mut saved = session(SessionStatus::Interrupted {
        reached: SamplePos::new(16_000),
        settled: SamplePos::new(8_000),
    });
    saved.length = Some(SamplePos::new(32_000));
    let mut live = Live::start(&saved, TranscriptProjection::new(Mode::Plain), 1_000);
    assert_eq!(live.reached(), SamplePos::new(16_000));
    assert_eq!(live.settled(), SamplePos::new(8_000));
    assert_eq!(live.length(), Some(SamplePos::new(32_000)));
    assert_eq!(live.progress().fraction_permille, Some(500));

    live.hear(
        vec![
            WorkerEvent::Progress(EtaProgress {
                decoded: SamplePos::new(24_000),
                total: Some(SamplePos::new(32_000)),
                replayed: false,
            }),
            heard(0),
            WorkerEvent::TurnsSettled(SettledTurns {
                turns: Vec::new(),
                watermark: SamplePos::ZERO,
            }),
        ],
        1_100,
    );
    assert_eq!(live.reached(), SamplePos::new(24_000));
    assert_eq!(live.transcript().rows().len(), 1);
    let transcript = live.into_transcript().expect("a completed live hands rows");
    assert_eq!(transcript.rows()[0].text, "発話0");
}

#[test]
fn a_live_stopped_during_replay_has_no_transcript_to_hand_out() {
    let saved = session(SessionStatus::Interrupted {
        reached: SamplePos::new(16_000),
        settled: SamplePos::ZERO,
    });
    let saved_rows = || {
        let mut projection = TranscriptProjection::new(Mode::Plain);
        projection.ingest(heard(0).into_fact());
        projection
    };
    let mut live = Live::start(&saved, saved_rows(), 0);
    live.hear(vec![WorkerEvent::Paused], 1);
    assert!(live.into_transcript().is_none());

    let mut live = Live::start(&saved, saved_rows(), 0);
    live.hear(
        vec![
            progress(true),
            heard(0),
            WorkerEvent::Progress(EtaProgress {
                decoded: SamplePos::new(16_000),
                total: None,
                replayed: false,
            }),
        ],
        1,
    );
    assert!(live.into_transcript().is_some());
}

#[test]
fn progress_saves_when_ten_seconds_have_passed_since_the_last_mark() {
    let saved = session(SessionStatus::Interrupted {
        reached: SamplePos::ZERO,
        settled: SamplePos::ZERO,
    });
    let mut live = Live::start(&saved, TranscriptProjection::new(Mode::Plain), 0);
    assert!(!live.flush_if_due(9_999).save);
    assert!(live.flush_if_due(10_000).save);
    live.mark_saved(10_000);
    assert!(!live.flush_if_due(19_999).save);
    assert!(live.flush_if_due(20_000).save);
}

#[test]
fn status_after_maps_every_outcome() {
    let saved = session(SessionStatus::Interrupted {
        reached: SamplePos::new(16_000),
        settled: SamplePos::new(8_000),
    });
    let live = Live::start(&saved, TranscriptProjection::new(Mode::Plain), 0);
    let summary = Summary {
        lines: 2,
        length: SamplePos::new(32_000),
        skipped: None,
    };
    assert_eq!(
        live.status_after(&Outcome::Done(summary)),
        Some(SessionStatus::Done {
            lines: 2,
            length: SamplePos::new(32_000),
            skipped: None,
        })
    );
    assert_eq!(
        live.status_after(&Outcome::Paused),
        Some(SessionStatus::Interrupted {
            reached: SamplePos::new(16_000),
            settled: SamplePos::new(8_000),
        })
    );
    assert_eq!(
        live.status_after(&Outcome::Failed(Failure::Crashed { code: Some(2) })),
        Some(SessionStatus::Failed {
            failure: Failure::Crashed { code: Some(2) },
            reached: SamplePos::new(16_000),
            settled: SamplePos::new(8_000),
        })
    );
    assert_eq!(live.status_after(&Outcome::Discarded), None);
}

fn event(index: u64) -> WorkerEvent {
    if index % 5 == 4 {
        WorkerEvent::TurnsSettled(SettledTurns {
            turns: Vec::new(),
            watermark: span(0, 0).end(),
        })
    } else if index % 5 == 3 {
        WorkerEvent::Progress(EtaProgress {
            decoded: SamplePos::new(index * 1_000),
            total: Some(SamplePos::new(100_000)),
            replayed: false,
        })
    } else {
        heard(index)
    }
}

#[test]
fn any_split_of_the_same_events_gives_the_same_rows() {
    let count = if cfg!(miri) { 8 } else { 40 };
    let events: Vec<WorkerEvent> = (0..count).map(event).collect();
    let saved = session(SessionStatus::Interrupted {
        reached: SamplePos::ZERO,
        settled: SamplePos::ZERO,
    });
    let mut one = Live::start(&saved, TranscriptProjection::new(Mode::Plain), 0);
    one.hear(events.clone(), 1);
    let expected: Vec<String> = one
        .transcript()
        .rows()
        .iter()
        .map(|row| row.text.clone())
        .collect();
    for split in 1..events.len() {
        let mut live = Live::start(&saved, TranscriptProjection::new(Mode::Plain), 0);
        live.hear(events[..split].to_vec(), 1);
        live.hear(events[split..].to_vec(), 1);
        let rows: Vec<String> = live
            .transcript()
            .rows()
            .iter()
            .map(|row| row.text.clone())
            .collect();
        assert_eq!(rows, expected, "split at {split}");
    }
}

#[derive(Clone, Debug)]
enum ReplayOp {
    ReplayProgress,
    Heard(usize),
    TurnsSettled,
    Paused,
    Cancelled,
    Refused,
}

fn replay_op(total: usize) -> impl Strategy<Value = ReplayOp> {
    prop_oneof![
        4 => (0..total).prop_map(ReplayOp::Heard),
        1 => Just(ReplayOp::ReplayProgress),
        1 => Just(ReplayOp::TurnsSettled),
        1 => Just(ReplayOp::Paused),
        1 => Just(ReplayOp::Cancelled),
        1 => Just(ReplayOp::Refused),
    ]
}

fn replay_tail_op(total: usize) -> impl Strategy<Value = ReplayOp> {
    prop_oneof![
        4 => (0..total).prop_map(ReplayOp::Heard),
        1 => Just(ReplayOp::TurnsSettled),
    ]
}

fn any_replay_script() -> impl Strategy<Value = (usize, usize, Vec<ReplayOp>, u8, Vec<ReplayOp>)> {
    let max_saved: usize = if cfg!(miri) { 2 } else { 4 };
    let max_new: usize = if cfg!(miri) { 2 } else { 3 };
    let max_pre: usize = if cfg!(miri) { 4 } else { 10 };
    let max_after: usize = if cfg!(miri) { 2 } else { 5 };
    (1..=max_saved, 0..=max_new).prop_flat_map(move |(saved_count, new_count)| {
        let total = saved_count + new_count;
        (
            prop::collection::vec(replay_op(total), 0..=max_pre),
            0..6_u8,
            prop::collection::vec(replay_tail_op(total), 0..=max_after),
        )
            .prop_map(move |(pre, ending, after)| (saved_count, new_count, pre, ending, after))
    })
}

fn replay_event(op: &ReplayOp) -> WorkerEvent {
    match op {
        ReplayOp::ReplayProgress => progress(true),
        ReplayOp::Heard(index) => heard(u64::try_from(*index).expect("small row index")),
        ReplayOp::TurnsSettled => WorkerEvent::TurnsSettled(SettledTurns {
            turns: Vec::new(),
            watermark: SamplePos::ZERO,
        }),
        ReplayOp::Paused => WorkerEvent::Paused,
        ReplayOp::Cancelled => WorkerEvent::Cancelled,
        ReplayOp::Refused => WorkerEvent::Refused("理由".to_owned()),
    }
}

fn expected_heard_rows(heard: &[usize]) -> Vec<String> {
    heard.iter().map(|index| format!("発話{index}")).collect()
}

fn row_texts(projection: &TranscriptProjection) -> Vec<String> {
    projection
        .rows()
        .iter()
        .map(|row| row.text.clone())
        .collect()
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: if cfg!(miri) { 2 } else { 64 },
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    #[test]
    fn replay_scripts_keep_saved_rows_and_never_duplicate_heard_rows(
        script in any_replay_script()
    ) {
        let (saved_count, _new_count, raw_pre, ending, raw_after) = script;
        let saved = session(SessionStatus::Interrupted {
            reached: SamplePos::ZERO,
            settled: SamplePos::ZERO,
        });
        let mut saved_projection = TranscriptProjection::new(Mode::Plain);
        saved_projection.ingest(
            (0..saved_count)
                .map(|index| {
                    heard(u64::try_from(index).expect("small row index"))
                        .into_fact()
                        .expect("heard event is a fact")
                })
                .collect::<Vec<Fact>>(),
        );
        let saved_rows = saved_projection.rows().to_vec();
        let mut live = Live::start(&saved, saved_projection, 0);
        let mut heard_indices: Vec<usize> = Vec::new();
        let mut seen = Vec::new();
        let mut now = 0_u64;
        let mut pre = Vec::new();
        for op in raw_pre {
            if let ReplayOp::Heard(index) = op {
                if seen.contains(&index) {
                    continue;
                }
                seen.push(index);
            }
            pre.push(op);
        }
        for index in 0..saved_count {
            if !seen.contains(&index) {
                seen.push(index);
                pre.push(ReplayOp::Heard(index));
            }
        }
        for op in pre {
            if let ReplayOp::Heard(index) = op {
                heard_indices.push(index);
            }
            live.hear(vec![replay_event(&op)], now);
            now += 10;
            prop_assert_eq!(live.transcript().rows(), saved_rows.as_slice());
        }
        match ending {
            0 => {
                live.hear(vec![progress(false)], now);
                prop_assert_eq!(row_texts(live.transcript()), expected_heard_rows(&heard_indices));
                for op in raw_after {
                    if let ReplayOp::Heard(index) = op {
                        if seen.contains(&index) {
                            continue;
                        }
                        seen.push(index);
                        heard_indices.push(index);
                    }
                    live.hear(vec![replay_event(&op)], now);
                    now += 10;
                    prop_assert_eq!(
                        row_texts(live.transcript()),
                        expected_heard_rows(&heard_indices)
                    );
                }
                let transcript = live
                    .into_transcript()
                    .expect("a finished replay hands its rows out");
                prop_assert_eq!(row_texts(&transcript), expected_heard_rows(&heard_indices));
            }
            1 => {
                live.hear(
                    vec![WorkerEvent::Finished(Summary {
                        lines: u64::try_from(heard_indices.len()).expect("small count"),
                        length: SamplePos::new(32_000),
                        skipped: None,
                    })],
                    now,
                );
                prop_assert_eq!(row_texts(live.transcript()), expected_heard_rows(&heard_indices));
                let transcript = live
                    .into_transcript()
                    .expect("a finished replay hands its rows out");
                prop_assert_eq!(row_texts(&transcript), expected_heard_rows(&heard_indices));
            }
            2..=4 => {
                let stop = match ending {
                    2 => WorkerEvent::Paused,
                    3 => WorkerEvent::Cancelled,
                    _ => WorkerEvent::Refused("理由".to_owned()),
                };
                live.hear(vec![stop], now);
                prop_assert_eq!(live.transcript().rows(), saved_rows.as_slice());
                prop_assert!(live.into_transcript().is_none());
            }
            _ => {
                prop_assert_eq!(live.transcript().rows(), saved_rows.as_slice());
                prop_assert!(live.into_transcript().is_none());
            }
        }
    }
}

proptest! {
    #![proptest_config(crate::test_config())]

    #[test]
    fn any_split_of_random_heard_events_gives_the_same_rows(count in 0..12_usize, cut in 0..12_usize) {
        let events: Vec<WorkerEvent> = (0..count as u64).map(heard).collect();
        let saved = session(SessionStatus::Interrupted {
            reached: SamplePos::ZERO,
            settled: SamplePos::ZERO,
        });
        let mut one = Live::start(&saved, TranscriptProjection::new(Mode::Plain), 0);
        one.hear(events.clone(), 1);
        let expected: Vec<String> = one
            .transcript()
            .rows()
            .iter()
            .map(|row| row.text.clone())
            .collect();
        let cut = cut.min(events.len());
        let mut split = Live::start(&saved, TranscriptProjection::new(Mode::Plain), 0);
        split.hear(events[..cut].to_vec(), 1);
        split.hear(events[cut..].to_vec(), 1);
        let rows: Vec<String> = split
            .transcript()
            .rows()
            .iter()
            .map(|row| row.text.clone())
            .collect();
        prop_assert_eq!(rows, expected);
    }
}
