use std::cell::RefCell;
use std::time::Instant;

use umayado_ui_model::projection::{
    Fact, HeardRegion, Mode, RowSpeaker, SettledTurns, TranscriptProjection,
};

use umayado_ui_model::protocol::JobPath;

use super::*;
use crate::engine::EngineError;
use crate::pipeline::{Diarizer, PipelineError, Region, Regions};
use umayado_journal::{
    Boundary, Damaged, EndingSummary, Frame, HEADER_LEN, Kind, RECORD_FIELDS, ReadError, Settled,
    encode_timed, mismatch, read_recognition,
};

const PLAIN: Hash = [42; 32];
const MODEL: Hash = [7; 32];
const SPEECH: [f32; 1] = [1.0];
const SILENT: [f32; 1] = [0.0];
const SPEAKERS_TRANSCRIPT: &str = "\
[重複: 話者1, 話者2] 一番です。
[不明] 誰ですか。
[話者2] どうぞ。
[話者1] せーの
";

struct Live {
    projection: RefCell<TranscriptProjection>,
}

impl Live {
    fn new(mode: Mode) -> Self {
        Self {
            projection: RefCell::new(TranscriptProjection::new(mode)),
        }
    }
}

impl StreamObserver for Live {
    fn region_heard(&self, span: Span, heard: Recognition) {
        self.projection
            .borrow_mut()
            .apply(Fact::RegionHeard(HeardRegion { span, heard }));
    }

    fn turns_settled(&self, turns: Vec<Turn>, watermark: SamplePos) {
        self.projection
            .borrow_mut()
            .apply(Fact::TurnsSettled(SettledTurns { turns, watermark }));
    }

    fn set_replaying(&self, _replayed: bool) {}
}

struct FixedTurns {
    turns: Vec<Turn>,
    settled: Option<SamplePos>,
    earliest: Option<SamplePos>,
}

impl Diarizer for FixedTurns {
    fn push(&mut self, _samples: &[f32]) -> Result<(), EngineError> {
        Ok(())
    }

    fn end(&mut self) -> Result<(), EngineError> {
        Ok(())
    }

    fn settled_turn_count(&self) -> Result<usize, EngineError> {
        Ok(self.turns.len())
    }

    fn turn(&self, index: usize) -> Result<Turn, EngineError> {
        Ok(self.turns[index])
    }

    fn settled(&self) -> Option<SamplePos> {
        self.settled
    }

    fn earliest_speaking(&self) -> Option<SamplePos> {
        self.earliest
    }
}

fn span(start: u64, end: u64) -> Result<Span, String> {
    Span::new(SamplePos::new(start), SamplePos::new(end))
        .ok_or_else(|| format!("invalid span {start}..{end}"))
}

fn region(
    index: usize,
    ordinal: usize,
    start: u64,
    end: u64,
    pushed: u64,
    samples: &'static [f32],
) -> Result<Region<'static>, String> {
    Ok(Region {
        index,
        ordinal,
        span: span(start, end)?,
        pushed: SamplePos::new(pushed),
        at_end: false,
        samples,
    })
}

fn speaker_key() -> Key {
    Key::with_speakers(PLAIN, MODEL)
}

fn speaker_finished(dir: &Path) -> Result<(PathBuf, PathBuf), String> {
    let path = dir.join("recognition.rsm");
    let output = dir.join("audio.txt");
    let mut journal =
        Journal::open(path.clone(), speaker_key()).map_err(|error| format!("{error:?}"))?;
    let live = Live::new(Mode::Diarized);
    let turns = vec![
        Turn {
            span: span(0, 100)?,
            speaker: 6,
        },
        Turn {
            span: span(30, 70)?,
            speaker: 3,
        },
        Turn {
            span: span(120, 300)?,
            speaker: 3,
        },
        Turn {
            span: span(310, 390)?,
            speaker: 6,
        },
    ];
    let diarizer = FixedTurns {
        turns,
        settled: Some(SamplePos::new(400)),
        earliest: None,
    };
    let recognise = |region: &Region<'_>| {
        let timed = |pieces: &[(u64, u64, &str)]| -> Result<Recognition, PipelineError> {
            let text = pieces.iter().map(|(_, _, piece)| *piece).collect();
            let mut placed = Vec::new();
            for (start, end, piece) in pieces {
                let at = span(*start, *end)
                    .map_err(|reason| PipelineError::Output(std::io::Error::other(reason)))?;
                placed.push((at, (*piece).to_owned()));
            }
            Ok(Recognition::from_pieces(text, &placed))
        };
        let heard = match region.ordinal {
            0 => timed(&[(10, 40, "一番"), (40, 90, "です。")])?,
            1 => timed(&[(100, 105, "誰"), (105, 110, "ですか。")])?,
            2 => timed(&[(130, 200, "どうぞ"), (200, 210, "。")])?,
            3 => Recognition::from("\u{3000}".to_owned()),
            _ => timed(&[(320, 360, "せー"), (360, 380, "の")])?,
        };
        Ok(heard)
    };
    {
        let mut target =
            ResumeSpeakers::with_observer(&mut journal, diarizer, recognise, Some(&live), None);
        target
            .pushed(&vec![0.0_f32; 400])
            .map_err(|error| format!("{error:?}"))?;
        let regions = [
            region(0, 0, 10, 90, 400, &SPEECH)?,
            region(1, 1, 100, 110, 400, &SPEECH)?,
            region(2, 2, 130, 290, 400, &SPEECH)?,
            region(3, 3, 200, 210, 400, &SILENT)?,
            region(4, 4, 320, 380, 400, &SPEECH)?,
        ];
        for item in regions {
            target.region(item).map_err(|error| format!("{error:?}"))?;
        }
        target.ended().map_err(|error| format!("{error:?}"))?;
        target.finish().map_err(|error| format!("{error:?}"))?;
    }
    let count = journal
        .final_line_count()
        .map_err(|error| format!("{error:?}"))?;
    assert_eq!(count, 4);
    journal
        .end(Ending {
            count: count as u64,
            length: SamplePos::new(400),
            max_window_samples: 96,
            damage: None,
        })
        .map_err(|error| format!("{error:?}"))?;
    journal
        .publish(&output, Retention::Keep)
        .map_err(|error| format!("{error:?}"))?;
    live.projection.borrow_mut().apply(Fact::Finished);
    assert_eq!(
        live.projection.borrow().render_final_txt().as_deref(),
        Some(SPEAKERS_TRANSCRIPT)
    );
    Ok((path, output))
}

#[test]
fn a_finished_plain_journal_rebuilds_the_live_rows_and_transcript() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("recognition.rsm");
    let output = dir.path().join("audio.txt");
    let mut journal = Journal::open(path.clone(), Key::from(PLAIN)).unwrap();
    let live = Live::new(Mode::Plain);
    let mut target = Resume {
        journal: &mut journal,
        recognise: |region: &Region<'_>| {
            if region.samples.first().copied().unwrap_or(0.0) < 0.5 {
                Ok(Recognition::from("\u{3000}".to_owned()))
            } else {
                Ok(Recognition::from("同じ\r\n発話".to_owned()))
            }
        },
        observer: Some(&live),
        cancel: None,
    };
    target.pushed(&[0.0; 100]).unwrap();
    assert!(
        target
            .region(region(0, 0, 10, 20, 100, &SPEECH).unwrap())
            .unwrap()
    );
    assert!(
        !target
            .region(region(1, 1, 30, 40, 100, &SILENT).unwrap())
            .unwrap()
    );
    assert!(
        target
            .region(region(2, 2, 50, 60, 100, &SPEECH).unwrap())
            .unwrap()
    );
    target.finish().unwrap();
    let count = journal.final_line_count().unwrap();
    assert_eq!(count, 2);
    journal
        .end(Ending {
            count: count as u64,
            length: SamplePos::new(100),
            max_window_samples: 77,
            damage: Some(SkippedAudio {
                count: 2,
                first_at: SamplePos::new(7),
            }),
        })
        .unwrap();
    journal.publish(&output, Retention::Keep).unwrap();
    live.projection.borrow_mut().apply(Fact::Finished);
    let live_rows = live.projection.borrow().rows().to_vec();
    let live_txt = live.projection.borrow().render_final_txt().unwrap();
    assert_eq!(fs::read_to_string(&output).unwrap(), live_txt);

    let before = fs::read(&path).unwrap();
    let read = read_recognition(&path).unwrap();
    assert_eq!(fs::read(&path).unwrap(), before);
    assert_eq!(
        read.ending,
        Some(EndingSummary {
            length: SamplePos::new(100),
            lines: 2,
            skipped: Some(SkippedAudio {
                count: 2,
                first_at: SamplePos::new(7),
            }),
        })
    );
    assert!(read.facts.iter().any(|fact| matches!(
        fact,
        Fact::RegionHeard(HeardRegion { heard, .. }) if heard.is_blank()
    )));
    let mut rebuilt = TranscriptProjection::new(Mode::Plain);
    rebuilt.ingest(read.facts.iter().cloned());
    assert_eq!(rebuilt.rows(), live_rows.as_slice());
    assert_eq!(rebuilt.render_final_txt(), Some(live_txt));
    assert_eq!(read_recognition(&path).unwrap(), read);
}

#[test]
fn a_finished_plain_journal_with_mixed_timed_text_and_blank_records_rebuilds_identically() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("recognition.rsm");
    let output = dir.path().join("audio.txt");
    let mut journal = Journal::open(path.clone(), Key::from(PLAIN)).unwrap();
    let live = Live::new(Mode::Plain);
    let mut target = Resume {
        journal: &mut journal,
        recognise: |region: &Region<'_>| {
            Ok(match region.ordinal {
                0 => Recognition::from_pieces(
                    "最初です。".to_owned(),
                    &[
                        (span(10, 40).unwrap(), "最初".to_owned()),
                        (span(40, 90).unwrap(), "です。".to_owned()),
                    ],
                ),
                1 => Recognition::from("\u{3000}".to_owned()),
                2 => Recognition::from("時刻なし".to_owned()),
                _ => Recognition::from_pieces(
                    "最後です。".to_owned(),
                    &[
                        (span(320, 360).unwrap(), "最後".to_owned()),
                        (span(360, 390).unwrap(), "です。".to_owned()),
                    ],
                ),
            })
        },
        observer: Some(&live),
        cancel: None,
    };
    target.pushed(&vec![0.0_f32; 400]).unwrap();
    for (index, ordinal, start, end) in [
        (0, 0, 10, 90),
        (1, 1, 110, 150),
        (2, 2, 210, 260),
        (3, 3, 310, 390),
    ] {
        let heard = target
            .region(region(index, ordinal, start, end, 400, &SPEECH).unwrap())
            .unwrap();
        assert_eq!(heard, ordinal != 1);
    }
    target.finish().unwrap();
    let count = journal.final_line_count().unwrap();
    assert_eq!(count, 3);
    journal
        .end(Ending {
            count: count as u64,
            length: SamplePos::new(400),
            max_window_samples: 0,
            damage: None,
        })
        .unwrap();
    journal.publish(&output, Retention::Keep).unwrap();
    live.projection.borrow_mut().apply(Fact::Finished);
    let live_rows = live.projection.borrow().rows().to_vec();
    let live_txt = live.projection.borrow().render_final_txt().unwrap();
    assert_eq!(live_txt, "最初です。\n時刻なし\n最後です。\n");
    assert_eq!(fs::read_to_string(&output).unwrap(), live_txt);
    assert_eq!(
        record_kinds(&path),
        [
            Kind::Timed.tag(),
            Kind::Text.tag(),
            Kind::Text.tag(),
            Kind::Timed.tag()
        ]
    );
    let read = read_recognition(&path).unwrap();
    let heard: Vec<_> = read
        .facts
        .iter()
        .filter_map(|fact| match fact {
            Fact::RegionHeard(region) => Some(&region.heard),
            _ => None,
        })
        .collect();
    assert_eq!(heard.len(), 4);
    assert_eq!(heard[0].tokens().len(), 2);
    assert!(heard[1].is_blank());
    assert!(heard[2].tokens().is_empty());
    assert_eq!(heard[3].tokens().len(), 2);
    let mut rebuilt = TranscriptProjection::new(Mode::Plain);
    rebuilt.ingest(read.facts.iter().cloned());
    assert_eq!(rebuilt.rows(), live_rows.as_slice());
    assert_eq!(rebuilt.render_final_txt(), Some(live_txt));
    assert_eq!(read_recognition(&path).unwrap(), read);
}

#[test]
fn a_tokenless_plain_recognition_writes_text_and_keeps_the_exact_text() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("recognition.rsm");
    let output = dir.path().join("audio.txt");
    let mut journal = Journal::open(path.clone(), Key::from(PLAIN)).unwrap();
    let live = Live::new(Mode::Plain);
    let text = "フォールバック本文";
    let mut target = Resume {
        journal: &mut journal,
        recognise: |region: &Region<'_>| {
            Ok(Recognition::from_pieces(
                text.to_owned(),
                &[(region.span, "食い違う".to_owned())],
            ))
        },
        observer: Some(&live),
        cancel: None,
    };
    target.pushed(&[0.0; 100]).unwrap();
    assert!(
        target
            .region(region(0, 0, 10, 90, 100, &SPEECH).unwrap())
            .unwrap()
    );
    target.finish().unwrap();
    let count = journal.final_line_count().unwrap();
    assert_eq!(count, 1);
    journal
        .end(Ending {
            count: 1,
            length: SamplePos::new(100),
            max_window_samples: 0,
            damage: None,
        })
        .unwrap();
    journal.publish(&output, Retention::Keep).unwrap();
    live.projection.borrow_mut().apply(Fact::Finished);
    let live_rows = live.projection.borrow().rows().to_vec();
    let live_txt = live.projection.borrow().render_final_txt().unwrap();
    assert_eq!(live_txt, "フォールバック本文\n");
    assert_eq!(fs::read_to_string(&output).unwrap(), live_txt);
    assert_eq!(record_kinds(&path), [Kind::Text.tag()]);
    let read = read_recognition(&path).unwrap();
    let heard: Vec<_> = read
        .facts
        .iter()
        .filter_map(|fact| match fact {
            Fact::RegionHeard(region) => Some(&region.heard),
            _ => None,
        })
        .collect();
    assert_eq!(heard.len(), 1);
    assert!(heard[0].tokens().is_empty());
    assert_eq!(heard[0].text(), text);
    let mut rebuilt = TranscriptProjection::new(Mode::Plain);
    rebuilt.ingest(read.facts.iter().cloned());
    assert_eq!(rebuilt.rows(), live_rows.as_slice());
    assert_eq!(rebuilt.render_final_txt(), Some(live_txt));
}

#[test]
fn a_finished_speaker_journal_rebuilds_the_live_rows_and_transcript() {
    let dir = tempfile::tempdir().unwrap();
    let (path, output) = speaker_finished(dir.path()).unwrap();
    let read = read_recognition(&path).unwrap();
    assert_eq!(
        read.ending,
        Some(EndingSummary {
            length: SamplePos::new(400),
            lines: 4,
            skipped: None,
        })
    );
    let mut rebuilt = TranscriptProjection::new(Mode::Diarized);
    rebuilt.ingest(read.facts.iter().cloned());
    assert_eq!(
        rebuilt.render_final_txt().as_deref(),
        Some(SPEAKERS_TRANSCRIPT)
    );
    assert_eq!(
        fs::read_to_string(&output).unwrap(),
        rebuilt.render_final_txt().unwrap()
    );
    assert!(
        rebuilt
            .rows()
            .iter()
            .any(|row| row.speaker == RowSpeaker::Overlap(vec![1, 2]))
    );
    assert!(
        rebuilt
            .rows()
            .iter()
            .any(|row| row.speaker == RowSpeaker::Unknown)
    );
    assert!(
        read.facts
            .iter()
            .any(|fact| matches!(fact, Fact::TurnsSettled(_)))
    );
    assert!(
        read.facts
            .iter()
            .any(|fact| matches!(fact, Fact::RegionHeard(_)))
    );
}

#[test]
fn a_paused_plain_journal_keeps_every_settled_row() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("recognition.rsm");
    let mut journal = Journal::open(path.clone(), Key::from(PLAIN)).unwrap();
    let live = Live::new(Mode::Plain);
    {
        let mut target = Resume {
            journal: &mut journal,
            recognise: |_: &Region<'_>| Ok(Recognition::from("途中".to_owned())),
            observer: Some(&live),
            cancel: None,
        };
        target.pushed(&[0.0; 50]).unwrap();
        target
            .region(region(0, 0, 5, 20, 50, &SPEECH).unwrap())
            .unwrap();
        target
            .region(region(1, 1, 25, 40, 50, &SPEECH).unwrap())
            .unwrap();
        target.finish().unwrap();
    }
    drop(journal);

    let read = read_recognition(&path).unwrap();
    assert_eq!(read.ending, None);
    assert!(!read.facts.iter().any(|fact| matches!(fact, Fact::Finished)));
    let mut rebuilt = TranscriptProjection::new(Mode::Plain);
    rebuilt.ingest(read.facts.iter().cloned());
    assert_eq!(rebuilt.rows(), live.projection.borrow().rows());
    assert_eq!(rebuilt.render_final_txt(), None);
}

#[test]
fn a_paused_speaker_journal_never_settles_what_the_live_run_left_pending() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("recognition.rsm");
    let mut journal = Journal::open(path.clone(), speaker_key()).unwrap();
    let live = Live::new(Mode::Diarized);
    let turns = vec![
        Turn {
            span: span(0, 120).unwrap(),
            speaker: 6,
        },
        Turn {
            span: span(120, 200).unwrap(),
            speaker: 3,
        },
    ];
    let diarizer = FixedTurns {
        turns,
        settled: Some(SamplePos::new(120)),
        earliest: Some(SamplePos::new(120)),
    };
    let mut target = ResumeSpeakers::with_observer(
        &mut journal,
        diarizer,
        |region: &Region<'_>| Ok(Recognition::from(format!("地区{}", region.ordinal))),
        Some(&live),
        None,
    );
    target.pushed(&vec![0.0_f32; 200]).unwrap();
    target
        .region(region(0, 0, 10, 100, 200, &SPEECH).unwrap())
        .unwrap();
    target
        .region(region(1, 1, 130, 180, 200, &SPEECH).unwrap())
        .unwrap();
    target.finish().unwrap();
    drop(target);
    drop(journal);

    let live_rows = live.projection.borrow().rows().to_vec();
    assert_eq!(live_rows.len(), 2);
    assert!(!live_rows[0].provisional);
    assert_eq!(live_rows[0].speaker, RowSpeaker::Single(1));
    assert!(live_rows[1].provisional);
    assert_eq!(live_rows[1].speaker, RowSpeaker::Pending);

    let read = read_recognition(&path).unwrap();
    assert_eq!(read.ending, None);
    assert!(read.facts.iter().all(|fact| match fact {
        Fact::TurnsSettled(settled) => settled.watermark == SamplePos::ZERO,
        _ => true,
    }));
    let mut rebuilt = TranscriptProjection::new(Mode::Diarized);
    rebuilt.ingest(read.facts.iter().cloned());
    let rows = rebuilt.rows();
    assert_eq!(rows.len(), live_rows.len());
    assert!(rows[1].provisional);
    assert_eq!(rows[1].speaker, RowSpeaker::Pending);
    assert_eq!(rows[1].text, live_rows[1].text);
    for row in rows {
        if !row.provisional {
            let live_row = live_rows.iter().find(|other| other.id == row.id).unwrap();
            assert!(!live_row.provisional);
            assert_eq!(row, live_row);
        }
    }
}

#[test]
fn a_paused_speaker_journal_with_timed_regions_stays_pending_without_turns() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("recognition.rsm");
    let mut journal = Journal::open(path.clone(), speaker_key()).unwrap();
    let live = Live::new(Mode::Diarized);
    let diarizer = FixedTurns {
        turns: Vec::new(),
        settled: Some(SamplePos::ZERO),
        earliest: None,
    };
    {
        let mut target = ResumeSpeakers::with_observer(
            &mut journal,
            diarizer,
            |region: &Region<'_>| {
                Ok(Recognition::from_pieces(
                    "前".to_owned(),
                    &[(region.span, "前".to_owned())],
                ))
            },
            Some(&live),
            None,
        );
        target.pushed(&[0.0; 100]).unwrap();
        target
            .region(region(0, 0, 10, 50, 100, &SPEECH).unwrap())
            .unwrap();
        target.finish().unwrap();
    }
    drop(journal);

    let live_rows = live.projection.borrow().rows().to_vec();
    assert_eq!(live_rows.len(), 1);
    assert!(live_rows[0].provisional);
    let read = read_recognition(&path).unwrap();
    assert_eq!(read.ending, None);
    let mut rebuilt = TranscriptProjection::new(Mode::Diarized);
    rebuilt.ingest(read.facts.iter().cloned());
    assert_eq!(rebuilt.rows().len(), 1);
    assert!(rebuilt.rows()[0].provisional);
    assert_eq!(rebuilt.rows()[0].speaker, RowSpeaker::Pending);
}

#[test]
fn a_paused_diarized_journal_without_turns_or_timed_regions_reads_back_as_diarized() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("recognition.rsm");
    let mut journal = Journal::open(path.clone(), speaker_key()).unwrap();
    let live = Live::new(Mode::Diarized);
    let diarizer = FixedTurns {
        turns: Vec::new(),
        settled: Some(SamplePos::ZERO),
        earliest: None,
    };
    {
        let mut target = ResumeSpeakers::with_observer(
            &mut journal,
            diarizer,
            |region: &Region<'_>| Ok(Recognition::from(format!("地区{}", region.ordinal))),
            Some(&live),
            None,
        );
        target.pushed(&[0.0; 100]).unwrap();
        target
            .region(region(0, 0, 10, 50, 100, &SPEECH).unwrap())
            .unwrap();
        target.finish().unwrap();
    }
    drop(journal);

    let live_rows = live.projection.borrow().rows().to_vec();
    assert_eq!(live_rows.len(), 1);
    assert!(live_rows[0].provisional);
    assert_eq!(live_rows[0].speaker, RowSpeaker::Pending);

    let read = read_recognition(&path).unwrap();
    assert_eq!(read.ending, None);
    assert!(
        read.facts
            .iter()
            .all(|fact| matches!(fact, Fact::RegionHeard(_)))
    );
    let mut rebuilt = TranscriptProjection::new(Mode::Diarized);
    rebuilt.ingest(read.facts.iter().cloned());
    assert_eq!(rebuilt.rows(), live_rows.as_slice());
    assert_eq!(rebuilt.rows()[0].speaker, RowSpeaker::Pending);
    assert!(rebuilt.rows()[0].provisional);
}

fn record_kinds(path: &Path) -> Vec<u32> {
    let Ok(bytes) = fs::read(path) else {
        return Vec::new();
    };
    let mut at = HEADER_LEN as usize;
    let mut kinds = Vec::new();
    while let Some(header) = bytes.get(at..at + 8) {
        if header == [0xff; 8] {
            break;
        }
        let len = u32::from_le_bytes([header[0], header[1], header[2], header[3]]);
        let check = u32::from_le_bytes([header[4], header[5], header[6], header[7]]);
        let Some(kind) = Kind::read(check ^ !len) else {
            break;
        };
        kinds.push(kind.tag());
        let body = match kind {
            Kind::Text | Kind::Timed => RECORD_FIELDS + len as usize,
            Kind::Turns => len as usize,
        };
        at += 8 + body + 32;
    }
    kinds
}

fn frame_offsets(path: &Path, key: Key) -> Result<Vec<usize>, String> {
    let mut journal =
        Journal::open(path.to_path_buf(), key).map_err(|error| format!("{error:?}"))?;
    let mut offsets = vec![HEADER_LEN as usize];
    loop {
        let frame = journal.read_frame().map_err(|error| format!("{error:?}"))?;
        let end = journal
            .file
            .stream_position()
            .map_err(|error| error.to_string())? as usize;
        if matches!(frame, Frame::Eof) {
            break;
        }
        assert!(!matches!(frame, Frame::Torn), "complete journal is torn");
        offsets.push(end);
    }
    Ok(offsets)
}

#[test]
fn a_torn_tail_at_every_byte_of_the_last_frame_ends_the_reading() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("finished.rsm");
    {
        let mut journal = Journal::open(path.clone(), Key::from(PLAIN)).unwrap();
        for (index, text) in ["前", "後"].into_iter().enumerate() {
            let item = region(
                index,
                index,
                index as u64 * 10 + 1,
                index as u64 * 10 + 3,
                100,
                &SPEECH,
            )
            .unwrap();
            journal.text(item, |_| Ok(text.to_owned())).unwrap();
        }
        journal
            .end(Ending {
                count: 2,
                length: SamplePos::new(100),
                max_window_samples: 0,
                damage: None,
            })
            .unwrap();
    }
    let complete = fs::read(&path).unwrap();
    let full = read_recognition(&path).unwrap();
    assert!(full.ending.is_some());
    let expected = full.facts[..full.facts.len() - 1].to_vec();
    let offsets = frame_offsets(&path, Key::from(PLAIN)).unwrap();
    let last_start = offsets[offsets.len() - 2];
    assert_eq!(offsets[offsets.len() - 1], complete.len());
    for cut in last_start..complete.len() {
        fs::write(&path, &complete[..cut]).unwrap();
        let read = read_recognition(&path).unwrap();
        assert_eq!(read.ending, None, "cut {cut}");
        assert_eq!(read.facts, expected, "cut {cut}");
    }

    let paused = dir.path().join("paused.rsm");
    {
        let mut journal = Journal::open(paused.clone(), Key::from(PLAIN)).unwrap();
        for (index, text) in ["一", "二"].into_iter().enumerate() {
            let item = region(
                index,
                index,
                index as u64 * 10 + 1,
                index as u64 * 10 + 3,
                100,
                &SPEECH,
            )
            .unwrap();
            journal.text(item, |_| Ok(text.to_owned())).unwrap();
        }
    }
    let complete = fs::read(&paused).unwrap();
    let full = read_recognition(&paused).unwrap();
    let expected = full.facts[..full.facts.len() - 1].to_vec();
    let offsets = frame_offsets(&paused, Key::from(PLAIN)).unwrap();
    let last_start = offsets[offsets.len() - 2];
    for cut in last_start..complete.len() {
        fs::write(&paused, &complete[..cut]).unwrap();
        let read = read_recognition(&paused).unwrap();
        assert_eq!(read.ending, None, "cut {cut}");
        assert_eq!(read.facts, expected, "cut {cut}");
    }
}

#[test]
fn a_flipped_byte_in_every_frame_is_damaged_and_carries_the_prefix() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("speakers.rsm");
    {
        let mut journal = Journal::open(path.clone(), speaker_key()).unwrap();
        let turns = [
            Settled {
                ordinal: 0,
                turn: Turn {
                    span: span(0, 10).unwrap(),
                    speaker: 6,
                },
            },
            Settled {
                ordinal: 1,
                turn: Turn {
                    span: span(20, 30).unwrap(),
                    speaker: 3,
                },
            },
        ];
        journal.replay_or_append_turns(&turns).unwrap();
        for (index, text) in ["前", "後"].into_iter().enumerate() {
            let item = region(
                index,
                index,
                index as u64 * 10 + 1,
                index as u64 * 10 + 3,
                100,
                &SPEECH,
            )
            .unwrap();
            journal
                .heard(&item, |_| Ok(Recognition::from(text.to_owned())))
                .unwrap();
        }
        journal
            .end(Ending {
                count: 2,
                length: SamplePos::new(100),
                max_window_samples: 0,
                damage: None,
            })
            .unwrap();
    }
    let complete = fs::read(&path).unwrap();
    let offsets = frame_offsets(&path, speaker_key()).unwrap();
    for pair in offsets.windows(2) {
        let (start, end) = (pair[0], pair[1]);
        fs::write(&path, &complete[..start]).unwrap();
        let expected = read_recognition(&path).unwrap();
        for at in start..end {
            let mut damaged_bytes = complete.clone();
            corrupt_byte_nonzero(&mut damaged_bytes[at]);
            fs::write(&path, &damaged_bytes).unwrap();
            let result = read_recognition(&path);
            assert!(
                matches!(result, Err(ReadError::Damaged(_))),
                "byte {at} gave {result:?}"
            );
            if let Err(ReadError::Damaged(Damaged { reason, read })) = result {
                assert!(!reason.is_empty(), "byte {at}");
                assert_eq!(read, expected, "byte {at}");
            }
            assert_eq!(fs::read(&path).unwrap(), damaged_bytes, "byte {at}");
        }
    }
    fs::write(&path, &complete).unwrap();
    assert_eq!(fs::read(&path).unwrap(), complete);
    assert_eq!(
        read_recognition(&path)
            .unwrap()
            .ending
            .map(|ending| ending.lines),
        Some(2)
    );
}

#[test]
fn a_kept_journal_survives_publishing_and_settling_twice() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("sessions/id/recognition.rsm");
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let output = dir.path().join("out/audio.txt");
    fs::create_dir_all(output.parent().unwrap()).unwrap();
    let mut journal = Journal::open(path.clone(), Key::from(PLAIN)).unwrap();
    for (index, text) in ["前", "後"].into_iter().enumerate() {
        let item = region(
            index,
            index,
            index as u64 * 10 + 1,
            index as u64 * 10 + 3,
            100,
            &SPEECH,
        )
        .unwrap();
        journal.text(item, |_| Ok(text.to_owned())).unwrap();
    }
    journal
        .end(Ending {
            count: 2,
            length: SamplePos::new(100),
            max_window_samples: 0,
            damage: None,
        })
        .unwrap();
    journal.publish(&output, Retention::Keep).unwrap();

    let journal_bytes = fs::read(&path).unwrap();
    let output_bytes = fs::read(&output).unwrap();
    assert_eq!(output_bytes, "前\n後\n".as_bytes());
    let read = read_recognition(&path).unwrap();
    let mut projection = TranscriptProjection::new(Mode::Plain);
    projection.ingest(read.facts);
    assert_eq!(projection.render_final_txt().as_deref(), Some("前\n後\n"));
    assert_eq!(read.ending.map(|ending| ending.lines), Some(2));

    for _ in 0..2 {
        let outcome = settle(&path, PLAIN, &output, Retention::Keep, None).unwrap();
        assert!(matches!(outcome, SettleOutcome::Settled(..)));
        if let SettleOutcome::Settled(ending, count) = outcome {
            assert_eq!((ending.count, count), (2, 2));
            assert_eq!(fs::read(&path).unwrap(), journal_bytes);
            assert_eq!(fs::read(&output).unwrap(), output_bytes);
            assert_eq!(
                fs::read_dir(output.parent().unwrap()).unwrap().count(),
                1,
                "a staging file stayed behind"
            );
        }
    }
}

#[test]
fn reading_a_locked_journal_reports_busy_or_reads_it() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("locked.rsm");
    let mut journal = Journal::open(path.clone(), Key::from(PLAIN)).unwrap();
    let item = region(0, 0, 1, 3, 100, &SPEECH).unwrap();
    journal.text(item, |_| Ok("前".to_owned())).unwrap();
    journal
        .end(Ending {
            count: 1,
            length: SamplePos::new(100),
            max_window_samples: 0,
            damage: None,
        })
        .unwrap();
    #[cfg(windows)]
    {
        assert!(
            matches!(read_recognition(&path), Err(ReadError::Busy)),
            "a locked journal was not reported busy"
        );
    }
    #[cfg(not(windows))]
    {
        let read = read_recognition(&path).unwrap();
        assert_eq!(read.ending.map(|ending| ending.lines), Some(1));
    }
    drop(journal);
    let read = read_recognition(&path).unwrap();
    assert_eq!(read.ending.map(|ending| ending.lines), Some(1));
    let bytes = fs::read(&path).unwrap();
    let again = read_recognition(&path).unwrap();
    assert_eq!(again, read);
    assert_eq!(fs::read(&path).unwrap(), bytes);
}

#[test]
fn a_kept_journal_is_discarded_on_no_speech_and_mismatch_stays_private() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("sessions/id/recognition.rsm");
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let place =
        umayado_ui_model::protocol::JournalPlace::Kept(JobPath::try_from(path.clone()).unwrap());
    let output = dir.path().join("out/audio.txt");
    let mut journal = Journal::open(path.clone(), Key::from(PLAIN)).unwrap();
    let item = region(0, 0, 1, 3, 100, &SPEECH).unwrap();
    journal.text(item, |_| Ok("\u{3000}".to_owned())).unwrap();
    let refused = crate::app::finish_pipeline(
        journal,
        Path::new("in.wav"),
        &output,
        &place,
        Err(PipelineError::NoSpeech { damaged: false }),
    );
    assert!(matches!(
        refused,
        Err(crate::refuse::Refusal::NoSpeech { .. })
    ));
    assert!(!path.exists());
    assert!(!output.exists());

    let mut journal = Journal::open(path.clone(), Key::from(PLAIN)).unwrap();
    let item = region(0, 0, 1, 3, 100, &SPEECH).unwrap();
    journal.text(item, |_| Ok("前".to_owned())).unwrap();
    let refused = crate::app::finish_pipeline(
        journal,
        Path::new("in.wav"),
        &output,
        &place,
        Err(PipelineError::Output(mismatch("bad record"))),
    );
    assert!(
        matches!(refused, Err(crate::refuse::Refusal::SessionUnusable { .. })),
        "{refused:?}"
    );
    if let Err(crate::refuse::Refusal::SessionUnusable { reason }) = refused {
        assert!(reason.contains("bad record"), "{reason}");
    }
    assert!(path.exists());
}

#[test]
fn measure_reading_four_thousand_speaker_regions() {
    if std::env::var_os("UMAYADO_MEASURE_READING").is_none() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("sessions/id/recognition.rsm");
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let output = dir.path().join("out/audio.txt");
    fs::create_dir_all(output.parent().unwrap()).unwrap();
    let mut journal = Journal::open(path.clone(), speaker_key()).unwrap();
    let regions = 4000_u64;
    for index in 0..regions {
        let start = index * 100 + 5;
        let end = start + 30;
        let text = "今日は良い天気ですね";
        let pieces = [
            (span(start, start + 10).unwrap(), "今日は".to_owned()),
            (span(start + 10, start + 20).unwrap(), "良い".to_owned()),
            (span(start + 20, end).unwrap(), "天気ですね".to_owned()),
        ];
        let heard = Recognition::from_pieces(text.to_owned(), &pieces);
        let boundary = Boundary {
            ordinal: index,
            span: span(start, end).unwrap(),
            pushed: SamplePos::new((index + 1) * 100),
            audio: [9; 32],
        };
        let mut body = Vec::new();
        boundary.encode(&mut body);
        encode_timed(&heard, &mut body);
        journal.write_frame(Kind::Timed, &body).unwrap();
        if index % 10 == 9 {
            let base = index - 9;
            let turns: Vec<Settled> = (0..10)
                .map(|offset| {
                    let i = base + offset;
                    Settled {
                        ordinal: i,
                        turn: Turn {
                            span: span(i * 100 + 5, i * 100 + 35).unwrap(),
                            speaker: (i % 3) as u32,
                        },
                    }
                })
                .collect();
            let mut body = Vec::new();
            for settled in &turns {
                body.extend_from_slice(&settled.encode());
            }
            journal.write_frame(Kind::Turns, &body).unwrap();
        }
    }
    journal
        .end(Ending {
            count: regions,
            length: SamplePos::new(regions * 100),
            max_window_samples: 16_000,
            damage: None,
        })
        .unwrap();
    journal.publish(&output, Retention::Keep).unwrap();
    let size = fs::metadata(&path).unwrap().len();
    let mut reads = Vec::new();
    for _ in 0..5 {
        let started = Instant::now();
        let read = read_recognition(&path).unwrap();
        let elapsed = started.elapsed();
        assert_eq!(read.ending.map(|ending| ending.lines), Some(regions));
        assert_eq!(
            read.facts
                .iter()
                .filter(|fact| matches!(fact, Fact::RegionHeard(_)))
                .count() as u64,
            regions
        );
        assert!(
            read.facts
                .iter()
                .any(|fact| matches!(fact, Fact::TurnsSettled(_)))
        );
        reads.push(elapsed);
    }
    eprintln!("journal_bytes={size} reads={reads:?}");
}
