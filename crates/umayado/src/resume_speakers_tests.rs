#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use proptest::prelude::*;
use umayado_ui_model::projection::{
    Fact, HeardRegion, Mode, RowSpeaker, SettledTurns, TranscriptProjection,
};

use super::*;
use crate::decode::AudioSource;
use crate::engine::EngineError;
use crate::pipeline::{Detector, Regions, Transcript, run_detected};
use crate::refuse::Refusal;
use umayado_journal::{
    Boundary, Frame, HEADER_LEN, Kind, Record, Settled, TOKEN_FIELDS, TURN_FIELDS, encode_timed,
};

const PLAIN: Hash = [42; 32];
const MODEL: Hash = [7; 32];
const SECOND: u64 = 16_000;
const SECONDS: u64 = 6;

const TRANSCRIPT: &str = "\
[話者1] 一番です。
[話者1] はい。
[話者2] どうぞ。
[不明] 誰ですか。
[重複: 話者1, 話者2] せーの
";

fn key() -> Key {
    Key::with_speakers(PLAIN, MODEL)
}

fn span(start: u64, end: u64) -> Span {
    Span::new(SamplePos::new(start), SamplePos::new(end)).unwrap()
}

fn wav(path: &Path) {
    let samples = (SECONDS * SECOND) as u32;
    let mut bytes = b"RIFF".to_vec();
    bytes.extend((36 + samples * 2).to_le_bytes());
    bytes.extend(b"WAVEfmt \x10\0\0\0\x01\0\x01\0");
    bytes.extend((SECOND as u32).to_le_bytes());
    bytes.extend((SECOND as u32 * 2).to_le_bytes());
    bytes.extend(b"\x02\0\x10\0data");
    bytes.extend((samples * 2).to_le_bytes());
    bytes.extend(1_000_i16.to_le_bytes().repeat(samples as usize));
    fs::write(path, bytes).unwrap();
}

#[derive(Default)]
struct Regular {
    pushed: u64,
    ended: bool,
}

const REGIONS: [(u64, u64); 5] = [
    (0, 12_000),
    (16_000, 28_000),
    (32_000, 44_000),
    (50_000, 54_000),
    (80_000, 96_000),
];

impl Detector for Regular {
    fn push(&mut self, samples: &[f32]) -> Result<(), EngineError> {
        self.pushed += samples.len() as u64;
        Ok(())
    }

    fn end(&mut self) -> Result<(), EngineError> {
        self.ended = true;
        Ok(())
    }

    fn region_count(&self) -> usize {
        REGIONS
            .iter()
            .filter(|(_, end)| self.ended || end + 8_000 <= self.pushed)
            .count()
    }

    fn region(&self, index: usize) -> Result<Span, EngineError> {
        Ok(span(REGIONS[index].0, REGIONS[index].1))
    }

    fn speaking_start(&self) -> Option<SamplePos> {
        None
    }
}

#[derive(Clone)]
struct Delayed {
    turns: Vec<(u64, u64, u32)>,
    delay: u64,
    pushed: u64,
    ended: bool,
}

impl Delayed {
    fn new() -> Self {
        Self {
            turns: vec![
                (0, 12_000, 6),
                (16_000, 21_000, 6),
                (22_000, 28_000, 3),
                (80_000, 96_160, 3),
                (80_000, 96_160, 6),
                (96_000, 96_160, 6),
            ],
            delay: 20_000,
            pushed: 0,
            ended: false,
        }
    }

    fn swapped() -> Self {
        let mut other = Self::new();
        for turn in &mut other.turns {
            turn.2 = 9 - turn.2;
        }
        other
    }
}

impl Diarizer for Delayed {
    fn push(&mut self, samples: &[f32]) -> Result<(), EngineError> {
        self.pushed += samples.len() as u64;
        Ok(())
    }

    fn end(&mut self) -> Result<(), EngineError> {
        self.ended = true;
        Ok(())
    }

    fn settled_turn_count(&self) -> Result<usize, EngineError> {
        Ok(self
            .turns
            .iter()
            .filter(|(_, end, _)| self.ended || end + self.delay <= self.pushed)
            .count())
    }

    fn turn(&self, index: usize) -> Result<Turn, EngineError> {
        let (start, end, speaker) = self.turns[index];
        Ok(Turn {
            span: span(start, end),
            speaker,
        })
    }
}

#[derive(Clone)]
struct Overhanging {
    pushed: u64,
    ended: bool,
}

impl Overhanging {
    fn new() -> Self {
        Self {
            pushed: 0,
            ended: false,
        }
    }
}

impl Diarizer for Overhanging {
    fn push(&mut self, samples: &[f32]) -> Result<(), EngineError> {
        self.pushed += samples.len() as u64;
        Ok(())
    }

    fn end(&mut self) -> Result<(), EngineError> {
        self.ended = true;
        Ok(())
    }

    fn settled_turn_count(&self) -> Result<usize, EngineError> {
        if self.ended {
            Ok(2)
        } else if self.pushed >= 8_000 {
            Ok(1)
        } else {
            Ok(0)
        }
    }

    fn turn(&self, index: usize) -> Result<Turn, EngineError> {
        let (start, end, speaker) = [(0, 8_160, 6), (80_000, 96_160, 3)][index];
        Ok(Turn {
            span: span(start, end),
            speaker,
        })
    }
}

fn recognise(region: &Region<'_>) -> Recognition {
    let timed = |pieces: &[(u64, u64, &str)]| {
        let text = pieces.iter().map(|(_, _, piece)| *piece).collect();
        let pieces: Vec<_> = pieces
            .iter()
            .map(|(start, end, piece)| {
                (span(*start, *end).within(region.span), (*piece).to_owned())
            })
            .collect();
        Recognition::from_pieces(text, &pieces)
    };
    match region.ordinal {
        0 => timed(&[(0, 9_000, "一番"), (9_000, 12_000, "です。")]),
        1 => timed(&[(0, 5_000, "はい。"), (6_000, 12_000, "どうぞ。")]),
        2 => timed(&[(0, 12_000, "誰ですか。")]),
        3 => Recognition::from("\u{3000}".to_owned()),
        _ => Recognition::from("せーの\n".to_owned()),
    }
}

fn drive(
    input: &Path,
    journal: &mut Journal,
    diarizer: Delayed,
    calls: &Cell<usize>,
) -> Result<Transcript, PipelineError> {
    let mut source = AudioSource::open(input).unwrap();
    let mut target = ResumeSpeakers::new(journal, diarizer, |region: &Region<'_>| {
        calls.set(calls.get() + 1);
        Ok(recognise(region))
    });
    run_detected(&mut source, Regular::default(), &mut target, &mut |_, _| {})
}

fn end(journal: &mut Journal, run: &Transcript) -> Ending {
    let ending = Ending {
        count: journal.final_line_count().unwrap() as u64,
        length: run.length,
        max_window_samples: run.max_window_samples,
        damage: run.damage.map(skipped_audio),
    };
    journal.end(ending).unwrap();
    ending
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FrameKind {
    Region,
    Turn,
}

struct Job {
    dir: tempfile::TempDir,
    input: PathBuf,
    state: PathBuf,
    output: PathBuf,
}

impl Job {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let input = dir.path().join("audio.wav");
        wav(&input);
        Self {
            input,
            state: dir.path().join("audio.txt.rsm"),
            output: dir.path().join("audio.txt"),
            dir,
        }
    }

    fn open(&self) -> Journal {
        Journal::open(self.state.clone(), key()).unwrap()
    }

    fn complete(&self) -> Vec<u8> {
        let calls = Cell::new(0);
        let mut journal = self.open();
        let run = drive(&self.input, &mut journal, Delayed::new(), &calls).unwrap();
        assert_eq!(calls.get(), REGIONS.len());
        end(&mut journal, &run);
        drop(journal);
        fs::read(&self.state).unwrap()
    }

    fn frames(&self) -> Vec<(usize, FrameKind)> {
        let mut journal = self.open();
        let mut frames = vec![(HEADER_LEN as usize, FrameKind::Turn)];
        loop {
            let frame = journal.read_frame().unwrap();
            let end = journal.file.stream_position().unwrap() as usize;
            match frame {
                Frame::Eof => return frames,
                Frame::Torn => panic!("the journal is torn"),
                Frame::Record(_) => frames.push((end, FrameKind::Region)),
                Frame::Turns(_) | Frame::Ending(_) => frames.push((end, FrameKind::Turn)),
            }
        }
    }
}

#[test]
fn a_finished_projection_matches_the_published_journal_bytes() {
    let job = Job::new();
    job.complete();
    let mut journal = job.open();
    let mut facts = Vec::new();
    loop {
        match journal.read_frame().unwrap() {
            Frame::Record(record) => facts.push(Fact::RegionHeard(HeardRegion {
                span: record.boundary.span,
                heard: record.heard,
            })),
            Frame::Turns(batch) => facts.push(Fact::TurnsSettled(SettledTurns {
                turns: batch.into_iter().map(|settled| settled.turn).collect(),
                watermark: SamplePos::ZERO,
            })),
            Frame::Ending(_) => break,
            Frame::Eof | Frame::Torn => panic!("journal lost its ending"),
        }
    }
    facts.push(Fact::Finished);
    let mut projection = TranscriptProjection::new(Mode::Diarized);
    projection.ingest(facts);
    journal.publish(&job.output, Retention::Remove).unwrap();
    let published = fs::read_to_string(&job.output).unwrap();
    assert_eq!(published, TRANSCRIPT);
    assert_eq!(projection.render_final_txt(), Some(published));
}

#[test]
fn a_run_cut_at_any_frame_resumes_to_the_same_bytes_without_repeating_the_asr() {
    let job = Job::new();
    let complete = job.complete();
    let frames = job.frames();
    let order: String = frames[1..]
        .iter()
        .map(|(_, kind)| match kind {
            FrameKind::Region => 'r',
            FrameKind::Turn => 't',
        })
        .collect();
    assert_eq!(order, "rtrtrrtrt", "turns and regions did not interleave");

    for (index, (at, _)) in frames.iter().enumerate() {
        let saved = frames[..=index]
            .iter()
            .filter(|(_, kind)| *kind == FrameKind::Region)
            .count();
        for cut in [*at, at + 1, at + 9] {
            if cut > complete.len() || (cut > *at && index + 1 == frames.len()) {
                continue;
            }
            fs::write(&job.state, &complete[..cut]).unwrap();
            let calls = Cell::new(0);
            let mut journal = job.open();
            let run = drive(&job.input, &mut journal, Delayed::new(), &calls).unwrap();
            assert_eq!(calls.get(), REGIONS.len() - saved, "cut at {cut}");
            assert_eq!(journal.replayed(), saved, "cut at {cut}");
            assert_eq!(end(&mut journal, &run).count, 5);
            drop(journal);
            assert_eq!(fs::read(&job.state).unwrap(), complete, "cut at {cut}");
        }
    }

    let calls = Cell::new(0);
    let mut journal = job.open();
    drive(&job.input, &mut journal, Delayed::new(), &calls).unwrap();
    assert_eq!(calls.get(), 0);
    journal.publish(&job.output, Retention::Remove).unwrap();
    assert_eq!(fs::read_to_string(&job.output).unwrap(), TRANSCRIPT);
    assert!(!job.state.exists());
}

#[test]
fn a_frame_torn_at_any_byte_or_zeroed_from_there_is_written_again() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("audio.rsm");
    let turns: Vec<Settled> = [(0, 4), (2, 9)]
        .into_iter()
        .zip(0..)
        .map(|((start, end), ordinal)| Settled {
            ordinal,
            turn: Turn {
                span: span(start, end),
                speaker: ordinal as u32,
            },
        })
        .collect();
    let write = |journal: &mut Journal| {
        journal.replay_or_append_turns(&turns).unwrap();
        let region = Region {
            index: 0,
            ordinal: 0,
            span: span(0, 12_000),
            pushed: SamplePos::new(12_000),
            at_end: false,
            samples: &[0.0],
        };
        assert!(
            journal
                .heard(&region, |region| Ok(recognise(region)))
                .unwrap()
        );
        journal.finish().unwrap();
    };
    let mut journal = Journal::open(path.clone(), key()).unwrap();
    write(&mut journal);
    drop(journal);
    let complete = fs::read(&path).unwrap();

    for at in HEADER_LEN as usize..complete.len() {
        let mut zeroed = complete.clone();
        zeroed[at..].fill(0);
        for damaged in [&complete[..at], &zeroed] {
            fs::write(&path, damaged).unwrap();
            let mut journal = Journal::open(path.clone(), key()).unwrap();
            write(&mut journal);
            drop(journal);
            assert!(fs::read(&path).unwrap() == complete, "torn at {at}");
        }
    }
}

#[test]
fn a_changed_byte_in_any_frame_is_refused_and_left_alone() {
    let job = Job::new();
    let complete = job.complete();
    let frames = job.frames();
    const FRAME_LENGTH_OFFSET: usize = 0;
    const FRAME_KIND_OFFSET: usize = 4;
    const BOUNDARY_START_OFFSET: usize = 8;
    const BOUNDARY_ORDINAL_OFFSET: usize = BOUNDARY_START_OFFSET + 4;
    const CHECKSUM_LAST_OFFSET: usize = 1;
    for pair in frames.windows(2) {
        let (start, end) = (pair[0].0, pair[1].0);
        for at in [
            start + FRAME_LENGTH_OFFSET,
            start + FRAME_KIND_OFFSET,
            start + BOUNDARY_ORDINAL_OFFSET,
            end - CHECKSUM_LAST_OFFSET,
        ] {
            let mut damaged = complete.clone();
            corrupt_byte_nonzero(&mut damaged[at]);
            fs::write(&job.state, &damaged).unwrap();
            let mut journal = job.open();
            let calls = Cell::new(0);
            let run = drive(&job.input, &mut journal, Delayed::new(), &calls);
            assert!(run.is_err(), "byte {at}");
            assert_eq!(calls.get(), 0, "byte {at} ran the ASR");
            drop(journal);
            assert!(fs::read(&job.state).unwrap() == damaged, "byte {at}");
        }
    }
}

fn batch_turns() -> Vec<Settled> {
    [(0, 4), (2, 9), (5, 11)]
        .into_iter()
        .enumerate()
        .map(|(ordinal, (start, end))| Settled {
            ordinal: ordinal as u64,
            turn: Turn {
                span: span(start, end),
                speaker: ordinal as u32,
            },
        })
        .collect()
}

fn test_region() -> Region<'static> {
    Region {
        index: 0,
        ordinal: 0,
        span: span(0, 12_000),
        pushed: SamplePos::new(12_000),
        at_end: false,
        samples: &[0.0],
    }
}

fn journal_with_committed_region_and_turns(path: &Path) -> (Vec<Settled>, usize) {
    let turns = batch_turns();
    let mut journal = Journal::open(path.to_path_buf(), key()).unwrap();
    assert!(
        journal
            .heard(&test_region(), |region| Ok(recognise(region)))
            .unwrap()
    );
    let batch_start = journal.file.stream_position().unwrap() as usize;
    journal.replay_or_append_turns(&turns).unwrap();
    journal.finish().unwrap();
    drop(journal);
    (turns, batch_start)
}

#[test]
fn a_single_bit_flip_in_a_committed_timed_frame_header_at_eof_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("audio.rsm");
    let mut journal = Journal::open(path.clone(), key()).unwrap();
    assert!(
        journal
            .heard(&test_region(), |region| Ok(recognise(region)))
            .unwrap()
    );
    drop(journal);
    let complete = fs::read(&path).unwrap();
    let len = u32::from_le_bytes(std::array::from_fn(|i| complete[HEADER_LEN as usize + i]));
    let check = u32::from_le_bytes(std::array::from_fn(|i| {
        complete[HEADER_LEN as usize + 4 + i]
    }));
    assert_eq!(check ^ !len, Kind::Timed.tag());
    for bit in 0..32_u32 {
        for offset in [0_usize, 4] {
            let mut damaged = complete.clone();
            let byte = offset + (bit / 8) as usize;
            damaged[HEADER_LEN as usize + byte] ^= 1 << (bit % 8);
            fs::write(&path, &damaged).unwrap();
            let mut journal = Journal::open(path.clone(), key()).unwrap();
            let error = journal
                .read_frame()
                .err()
                .expect("a flipped header bit was not refused");
            assert!(
                state_reason(&error).is_some(),
                "bit {bit} at {offset} gave {error:?}"
            );
            drop(journal);
            let mut journal = Journal::open(path.clone(), key()).unwrap();
            assert!(journal.finish().is_err(), "bit {bit} at {offset} finished");
            drop(journal);
            assert_eq!(fs::read(&path).unwrap(), damaged, "bit {bit} at {offset}");
        }
    }
}

#[test]
fn a_multi_turn_batch_truncated_at_every_byte_recovers_without_losing_committed_asr() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("audio.rsm");
    let (turns, batch_start) = journal_with_committed_region_and_turns(&path);
    let complete = fs::read(&path).unwrap();
    assert!(batch_start < complete.len());
    for cut in batch_start..=complete.len() {
        fs::write(&path, &complete[..cut]).unwrap();
        let mut journal = Journal::open(path.clone(), key()).unwrap();
        let calls = Cell::new(0);
        assert!(
            journal
                .heard(&test_region(), |region| {
                    calls.set(calls.get() + 1);
                    Ok(recognise(region))
                })
                .unwrap()
        );
        assert_eq!(calls.get(), 0, "cut at {cut} ran the ASR again");
        journal.replay_or_append_turns(&turns).unwrap();
        assert_eq!(journal.replayed(), 1, "cut at {cut}");
        journal.finish().unwrap();
        drop(journal);
        assert_eq!(fs::read(&path).unwrap(), complete, "cut at {cut}");
    }
}

#[test]
fn a_changed_byte_in_a_committed_turn_batch_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("audio.rsm");
    let (turns, batch_start) = journal_with_committed_region_and_turns(&path);
    let complete = fs::read(&path).unwrap();
    for at in batch_start..complete.len() {
        let mut damaged = complete.clone();
        corrupt_byte_nonzero(&mut damaged[at]);
        fs::write(&path, &damaged).unwrap();
        let mut journal = Journal::open(path.clone(), key()).unwrap();
        assert!(
            journal.replay_or_append_turns(&turns).is_err(),
            "byte {at} was accepted"
        );
        drop(journal);
        assert_eq!(fs::read(&path).unwrap(), damaged, "byte {at}");
    }
}

#[test]
fn saved_turns_are_verified_in_order_and_leftovers_refuse_a_record_or_finish() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("audio.rsm");
    let turns = batch_turns();
    let mut journal = Journal::open(path.clone(), key()).unwrap();
    journal.replay_or_append_turns(&turns).unwrap();
    assert!(
        journal
            .heard(&test_region(), |region| Ok(recognise(region)))
            .unwrap()
    );
    journal.finish().unwrap();
    drop(journal);
    let complete = fs::read(&path).unwrap();

    let mut journal = Journal::open(path.clone(), key()).unwrap();
    journal.replay_or_append_turns(&turns[..2]).unwrap();
    journal.replay_or_append_turns(&turns[2..]).unwrap();
    let calls = Cell::new(0);
    assert!(
        journal
            .heard(&test_region(), |region| {
                calls.set(calls.get() + 1);
                Ok(recognise(region))
            })
            .unwrap()
    );
    assert_eq!(calls.get(), 0);
    journal.finish().unwrap();
    drop(journal);
    assert_eq!(fs::read(&path).unwrap(), complete);

    let mut journal = Journal::open(path.clone(), key()).unwrap();
    journal.replay_or_append_turns(&turns[..1]).unwrap();
    let calls = Cell::new(0);
    assert!(
        journal
            .heard(&test_region(), |region| {
                calls.set(calls.get() + 1);
                Ok(recognise(region))
            })
            .is_err()
    );
    assert_eq!(calls.get(), 0);
    drop(journal);
    assert_eq!(fs::read(&path).unwrap(), complete);

    let mut journal = Journal::open(path.clone(), key()).unwrap();
    journal.replay_or_append_turns(&turns[..1]).unwrap();
    let error = journal.finish().unwrap_err();
    assert!(error.to_string().contains("話者の区間"), "{error}");
    drop(journal);
    assert_eq!(fs::read(&path).unwrap(), complete);
}

#[test]
fn another_answer_about_who_spoke_is_refused_instead_of_swapping_speakers() {
    let job = Job::new();
    let complete = job.complete();
    let at = job.frames()[4].0;
    let mut moved = Delayed::new();
    moved.turns[1].1 += 160;
    let mut fewer = Delayed::new();
    fewer.turns.truncate(1);
    let mut later = Delayed::new();
    later.delay += 16_000;
    for other in [Delayed::swapped(), moved, fewer, later] {
        fs::write(&job.state, &complete[..at]).unwrap();
        let mut journal = job.open();
        let calls = Cell::new(0);
        let run = drive(&job.input, &mut journal, other, &calls);
        let Err(refusal) = crate::app::finish_pipeline(
            journal,
            &job.input,
            &job.output,
            &umayado_ui_model::protocol::JournalPlace::BesideOutput,
            run,
        ) else {
            panic!("another diarization continued the journal");
        };
        assert!(
            matches!(refusal, Refusal::StateUnusable { .. }),
            "{refusal:?}"
        );
        assert_eq!(calls.get(), 0);
        assert!(fs::read(&job.state).unwrap() == complete[..at]);
        assert!(!job.output.exists());
    }
}

#[test]
fn turns_missing_at_the_end_of_a_replay_are_refused() {
    let job = Job::new();
    let mut journal = job.open();
    let settled = Settled {
        ordinal: 0,
        turn: Turn {
            span: span(0, 1),
            speaker: 0,
        },
    };
    journal.replay_or_append_turns(&[settled]).unwrap();
    drop(journal);
    let error = job.open().finish().unwrap_err();
    assert!(error.to_string().contains("話者の区間"), "{error}");
}

fn drive_in_chunks(chunk_size: usize) -> (Vec<Turn>, String) {
    let job = Job::new();
    let total = (SECONDS * SECOND) as usize;
    let samples = vec![0.0_f32; total];
    let mut journal = job.open();
    {
        let mut target =
            ResumeSpeakers::new(&mut journal, Overhanging::new(), |region: &Region<'_>| {
                let text = if region.ordinal == 0 {
                    "一言。"
                } else {
                    "二言。"
                };
                Ok(Recognition::from(text.to_owned()))
            });
        for chunk in samples.chunks(chunk_size) {
            target.pushed(chunk).unwrap();
        }
        target
            .region(Region {
                index: 0,
                ordinal: 0,
                span: span(0, 12_000),
                pushed: SamplePos::new(total as u64),
                at_end: false,
                samples: &[],
            })
            .unwrap();
        target.ended().unwrap();
        target
            .region(Region {
                index: 1,
                ordinal: 1,
                span: span(80_000, 96_000),
                pushed: SamplePos::new(total as u64),
                at_end: true,
                samples: &[],
            })
            .unwrap();
        target.finish().unwrap();
    }
    let turns = journal.saved_turns().unwrap();
    let ending = Ending {
        count: journal.final_line_count().unwrap() as u64,
        length: SamplePos::new(total as u64),
        max_window_samples: 0,
        damage: None,
    };
    journal.end(ending).unwrap();
    journal.publish(&job.output, Retention::Remove).unwrap();
    (turns, fs::read_to_string(&job.output).unwrap())
}

#[test]
fn a_turn_ending_past_the_pushed_audio_waits_for_later_chunks() {
    let expected = vec![
        Turn {
            span: span(0, 8_160),
            speaker: 6,
        },
        Turn {
            span: span(80_000, 96_000),
            speaker: 3,
        },
    ];
    let mut runs = Vec::new();
    for chunk_size in [8_000, 13_000] {
        let (turns, text) = drive_in_chunks(chunk_size);
        assert_eq!(turns, expected, "chunks of {chunk_size}");
        assert_eq!(
            text, "[話者1] 一言。\n[話者2] 二言。\n",
            "chunks of {chunk_size}"
        );
        runs.push((turns, text));
    }
    assert_eq!(
        runs[0], runs[1],
        "chunk size changed the saved turns or output"
    );
}

#[test]
fn a_region_before_unconsumed_turns_at_eof_is_refused_without_asr() {
    let first = Settled {
        ordinal: 0,
        turn: Turn {
            span: span(0, 8_000),
            speaker: 0,
        },
    };
    let second = Settled {
        ordinal: 1,
        turn: Turn {
            span: span(8_000, 16_000),
            speaker: 1,
        },
    };
    for trailing_torn in [false, true] {
        let job = Job::new();
        {
            let mut journal = job.open();
            journal.replay_or_append_turns(&[first, second]).unwrap();
        }
        if trailing_torn {
            let mut bytes = fs::read(&job.state).unwrap();
            bytes.extend_from_slice(&[1, 2, 3]);
            fs::write(&job.state, &bytes).unwrap();
        }
        let saved_bytes = fs::read(&job.state).unwrap();
        let calls = Cell::new(0);
        let mut journal = job.open();
        journal.replay_or_append_turns(&[first]).unwrap();
        let region = Region {
            index: 0,
            ordinal: 0,
            span: span(0, 8_000),
            pushed: SamplePos::new(16_000),
            at_end: false,
            samples: &[],
        };
        let error = journal
            .heard(&region, |_| {
                calls.set(calls.get() + 1);
                Ok(Recognition::from(String::from("発話。")))
            })
            .expect_err("region appended while saved batch turn remained unconsumed");
        assert!(matches!(error, PipelineError::Output(_)), "{error:?}");
        assert_eq!(calls.get(), 0, "trailing_torn={trailing_torn}");
        drop(journal);
        assert_eq!(
            fs::read(&job.state).unwrap(),
            saved_bytes,
            "trailing_torn={trailing_torn}"
        );
    }
}

#[test]
fn the_models_own_numbers_do_not_reach_the_transcript() {
    let bytes = |diarizer: Delayed| {
        let job = Job::new();
        let mut journal = job.open();
        let run = drive(&job.input, &mut journal, diarizer, &Cell::new(0)).unwrap();
        end(&mut journal, &run);
        journal.publish(&job.output, Retention::Remove).unwrap();
        fs::read(&job.output).unwrap()
    };
    assert_eq!(bytes(Delayed::new()), TRANSCRIPT.as_bytes());
    assert_eq!(bytes(Delayed::swapped()), TRANSCRIPT.as_bytes());
}

#[test]
fn a_journal_continues_only_with_the_same_choice_of_speakers() {
    let dir = tempfile::tempdir().unwrap();
    let keys = [
        Key::from(PLAIN),
        key(),
        Key::with_speakers(PLAIN, [8; 32]),
        Key::with_speakers([0; 32], MODEL),
    ];
    for (made, saved) in keys.iter().enumerate() {
        let path = dir.path().join(format!("{made}.rsm"));
        drop(Journal::open(path.clone(), *saved).unwrap());
        let before = fs::read(&path).unwrap();
        for (tried, other) in keys.iter().enumerate() {
            let opened = Journal::open(path.clone(), *other);
            assert_eq!(opened.is_ok(), made == tried, "{made} opened by {tried}");
            drop(opened);
            assert_eq!(fs::read(&path).unwrap(), before);
        }
    }
}

#[test]
fn a_crash_after_publishing_settles_from_the_journal_alone() {
    let job = Job::new();
    let complete = job.complete();
    let mut journal = job.open();
    let stage = journal.render_stage(&job.output).unwrap();
    fs::copy(&stage, &job.output).unwrap();
    drop(journal);

    fs::write(&job.output, TRANSCRIPT.replacen('1', "2", 1)).unwrap();
    assert!(matches!(
        settle(&job.state, key(), &job.output, Retention::Remove, None).unwrap(),
        SettleOutcome::NotReady
    ));
    assert!(fs::read(&job.state).unwrap() == complete);

    fs::write(&job.output, TRANSCRIPT).unwrap();
    assert!(settle(&job.state, PLAIN, &job.output, Retention::Remove, None).is_err());
    let SettleOutcome::Settled(ending, count) =
        settle(&job.state, key(), &job.output, Retention::Remove, None).unwrap()
    else {
        panic!("the finished journal did not settle");
    };
    assert_eq!((ending.count, count), (5, 5));
    assert!(!job.state.exists() && !stage.exists());
    assert_eq!(fs::read_to_string(&job.output).unwrap(), TRANSCRIPT);
}

#[test]
fn a_recording_of_turns_without_text_is_no_speech_and_leaves_no_journal() {
    let job = Job::new();
    let mut journal = job.open();
    let mut source = AudioSource::open(&job.input).unwrap();
    let mut target = ResumeSpeakers::new(&mut journal, Delayed::new(), |_: &Region<'_>| {
        Ok(Recognition::from(" ".to_owned()))
    });
    let run = run_detected(&mut source, Regular::default(), &mut target, &mut |_, _| {});
    let refused = crate::app::finish_pipeline(
        journal,
        &job.input,
        &job.output,
        &umayado_ui_model::protocol::JournalPlace::BesideOutput,
        run,
    );
    assert!(matches!(refused, Err(Refusal::NoSpeech { .. })));
    assert_eq!(fs::read_dir(job.dir.path()).unwrap().count(), 1);
}

struct ProjectionObserver {
    projection: RefCell<TranscriptProjection>,
    ready: Cell<bool>,
    saw_replaying: Cell<bool>,
    replaying: Cell<Option<bool>>,
}

impl ProjectionObserver {
    fn new() -> Self {
        Self {
            projection: RefCell::new(TranscriptProjection::new(Mode::Diarized)),
            ready: Cell::new(false),
            saw_replaying: Cell::new(false),
            replaying: Cell::new(None),
        }
    }
}

impl StreamObserver for ProjectionObserver {
    fn ready(&self) {
        self.ready.set(true);
    }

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

    fn set_replaying(&self, replayed: bool) {
        if replayed {
            self.saw_replaying.set(true);
        }
        self.replaying.set(Some(replayed));
    }
}

#[test]
fn settling_a_published_journal_replays_regions_and_turns_to_the_observer() {
    let job = Job::new();
    let mut journal = job.open();
    let calls = Cell::new(0);
    let run = drive(&job.input, &mut journal, Delayed::new(), &calls).unwrap();
    end(&mut journal, &run);
    let stage = journal.render_stage(&job.output).unwrap();
    fs::copy(&stage, &job.output).unwrap();
    drop(journal);

    let observer = ProjectionObserver::new();
    let SettleOutcome::Settled(_, count) = settle(
        &job.state,
        key(),
        &job.output,
        Retention::Remove,
        Some(&observer),
    )
    .unwrap() else {
        panic!("the finished journal did not settle");
    };
    assert_eq!(count, 5);
    assert!(observer.ready.get());
    assert!(observer.saw_replaying.get());
    assert_eq!(observer.replaying.get(), Some(false));
    observer.projection.borrow_mut().apply(Fact::Finished);
    assert_eq!(
        observer.projection.borrow().render_final_txt().as_deref(),
        Some(TRANSCRIPT)
    );
    assert_eq!(fs::read_to_string(&job.output).unwrap(), TRANSCRIPT);
    assert!(!job.state.exists());
}

struct OpenTurn {
    state: Rc<OpenTurnState>,
}

struct OpenTurnState {
    closed: Cell<bool>,
}

impl Diarizer for OpenTurn {
    fn push(&mut self, _samples: &[f32]) -> Result<(), EngineError> {
        Ok(())
    }

    fn end(&mut self) -> Result<(), EngineError> {
        self.state.closed.set(true);
        Ok(())
    }

    fn settled_turn_count(&self) -> Result<usize, EngineError> {
        Ok(usize::from(self.state.closed.get()))
    }

    fn turn(&self, index: usize) -> Result<Turn, EngineError> {
        let _ = index;
        Ok(Turn {
            span: span(25 * SECOND, 29 * SECOND),
            speaker: 0,
        })
    }

    fn settled(&self) -> Option<SamplePos> {
        Some(SamplePos::new(if self.state.closed.get() {
            30 * SECOND
        } else {
            27 * SECOND
        }))
    }

    fn earliest_speaking(&self) -> Option<SamplePos> {
        (!self.state.closed.get()).then_some(SamplePos::new(25 * SECOND))
    }
}

#[test]
fn an_open_speaker_turn_clamps_the_watermark_until_it_settles() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("audio.rsm");
    let mut journal = Journal::open(path, key()).unwrap();
    let state = Rc::new(OpenTurnState {
        closed: Cell::new(false),
    });
    let observer = ProjectionObserver::new();
    let mut target = ResumeSpeakers::with_observer(
        &mut journal,
        OpenTurn {
            state: Rc::clone(&state),
        },
        |_: &Region<'_>| Ok(Recognition::from("発言".to_owned())),
        Some(&observer),
        None,
    );
    target.pushed(&vec![0.0_f32; 27 * SECOND as usize]).unwrap();
    assert_eq!(
        observer.projection.borrow().diar_watermark(),
        SamplePos::new(25 * SECOND)
    );
    let region = Region {
        index: 0,
        ordinal: 0,
        span: span(25 * SECOND + SECOND / 2, 26 * SECOND + 4 * SECOND / 5),
        pushed: SamplePos::new(27 * SECOND),
        at_end: false,
        samples: &[0.1],
    };
    assert!(target.region(region).unwrap());
    {
        let projection = observer.projection.borrow();
        assert_eq!(projection.rows().len(), 1);
        assert!(projection.rows()[0].provisional);
        assert_eq!(projection.rows()[0].speaker, RowSpeaker::Pending);
    }
    state.closed.set(true);
    target.pushed(&vec![0.0_f32; 3 * SECOND as usize]).unwrap();
    {
        let projection = observer.projection.borrow();
        assert_eq!(projection.rows().len(), 1);
        assert!(!projection.rows()[0].provisional);
        assert_eq!(projection.rows()[0].speaker, RowSpeaker::Single(1));
    }
}

proptest! {
    #![proptest_config(proptest::test_runner::Config {
        failure_persistence: None,
        ..Default::default()
    })]

    #[test]
    fn saved_tokens_and_turns_come_back_as_they_were(
        parts in proptest::collection::vec((0_u64..50, "[あ-うa-c。]{1,3}"), 1..9),
        ordinal: u64,
        speaker: u32,
        start in 0..u64::MAX,
    ) {
        let mut at = 100;
        let mut pieces = Vec::new();
        for (length, piece) in parts {
            pieces.push((span(at, at + length), piece));
            at += length;
        }
        let text: String = pieces.iter().map(|(_, piece)| piece.as_str()).collect();
        let heard = Recognition::from_pieces(text, &pieces);
        prop_assert_eq!(heard.tokens().len(), pieces.len());
        let boundary = || Boundary {
            ordinal: 0,
            span: span(100, at + 1),
            pushed: SamplePos::new(at + 1),
            audio: [1; 32],
        };
        let mut bytes = Vec::new();
        encode_timed(&heard, &mut bytes);
        let record = Record::decode_timed(boundary(), &bytes).unwrap();
        prop_assert_eq!(record.heard, heard);
        for cut in 0..4 + pieces.len() * TOKEN_FIELDS {
            prop_assert!(Record::decode_timed(boundary(), &bytes[..cut]).is_none());
        }
        let shifted = Boundary { span: span(101, at + 1), ..boundary() };
        prop_assert!(Record::decode_timed(shifted, &bytes).is_none());

        let settled = Settled {
            ordinal,
            turn: Turn { span: span(start, u64::MAX), speaker },
        };
        let mut encoded: [u8; TURN_FIELDS] = settled.encode().try_into().unwrap();
        prop_assert_eq!(Settled::decode(encoded), Some(settled));
        encoded[8..16].copy_from_slice(&u64::MAX.to_le_bytes());
        prop_assert_eq!(Settled::decode(encoded), None);
    }
}

#[derive(Default)]
struct ThreeRegions {
    pushed: u64,
    ended: bool,
}

const THREE_SPANS: [(u64, u64); 3] = [(0, 12_000), (16_000, 28_000), (32_000, 44_000)];

impl Detector for ThreeRegions {
    fn push(&mut self, samples: &[f32]) -> Result<(), EngineError> {
        self.pushed += samples.len() as u64;
        Ok(())
    }

    fn end(&mut self) -> Result<(), EngineError> {
        self.ended = true;
        Ok(())
    }

    fn region_count(&self) -> usize {
        THREE_SPANS
            .iter()
            .filter(|(_, end)| self.ended || end + 8_000 <= self.pushed)
            .count()
    }

    fn region(&self, index: usize) -> Result<Span, EngineError> {
        Ok(span(THREE_SPANS[index].0, THREE_SPANS[index].1))
    }

    fn speaking_start(&self) -> Option<SamplePos> {
        None
    }
}

fn three_region_diarizer(people: [u32; 3], late: bool, swapped: bool) -> Delayed {
    let turns = THREE_SPANS
        .iter()
        .zip(people)
        .map(|(&(start, end), person)| {
            let speaker = if swapped { 1 - person } else { person };
            (start, end, speaker)
        })
        .collect();
    Delayed {
        turns,
        // Regular ThreeRegions emits at end + 8_000: delay 0 settles before region, 20_000 after.
        delay: if late { 20_000 } else { 0 },
        pushed: 0,
        ended: false,
    }
}

fn reference_speaker_transcript(people: [u32; 3]) -> String {
    let mut out = String::new();
    for (i, &person) in people.iter().enumerate() {
        let label = if person == people[0] {
            "話者1"
        } else {
            "話者2"
        };
        out.push_str(&format!("[{label}] 発話{i}。\n"));
    }
    out
}

fn drive_three(
    input: &Path,
    journal: &mut Journal,
    diarizer: Delayed,
    calls: &Cell<usize>,
) -> Result<Transcript, PipelineError> {
    let mut source = AudioSource::open(input).unwrap();
    let mut target = ResumeSpeakers::new(journal, diarizer, |region: &Region<'_>| {
        calls.set(calls.get() + 1);
        Ok(Recognition::from(format!("発話{}。", region.ordinal)))
    });
    run_detected(
        &mut source,
        ThreeRegions::default(),
        &mut target,
        &mut |_, _| {},
    )
}

#[test]
fn exhaustive_diarization_numbering_late_turns_swaps_and_crash_resume() {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("three.wav");
    wav(&input);

    for mask in 0..8_u32 {
        let people = [mask & 1, (mask >> 1) & 1, (mask >> 2) & 1];
        let expected = reference_speaker_transcript(people);

        for late in [false, true] {
            for swapped in [false, true] {
                let state = dir.path().join(format!("s-{mask}-{late}-{swapped}.rsm"));
                let out = dir.path().join(format!("s-{mask}-{late}-{swapped}.txt"));

                // 1. Complete run: numbering always follows appearance order regardless of late/swapped.
                let calls = Cell::new(0);
                let mut journal = Journal::open(state.clone(), key()).unwrap();
                let run = drive_three(
                    &input,
                    &mut journal,
                    three_region_diarizer(people, late, swapped),
                    &calls,
                )
                .unwrap();
                assert_eq!(calls.get(), 3);
                end(&mut journal, &run);
                journal.publish(&out, Retention::Keep).unwrap();
                let published = fs::read_to_string(&out).unwrap();
                assert_eq!(
                    published, expected,
                    "mask={mask} late={late} swapped={swapped}"
                );

                // Collect every frame boundary (excluding the final ending frame) for crash cuts.
                let full_bytes = fs::read(&state).unwrap();
                let mut cuts = Vec::new();
                {
                    let mut scan = Journal::open(state.clone(), key()).unwrap();
                    loop {
                        let frame = scan.read_frame().unwrap();
                        let pos = scan.file.stream_position().unwrap() as usize;
                        match frame {
                            Frame::Eof | Frame::Ending(_) => break,
                            Frame::Torn => panic!("unexpected torn frame"),
                            Frame::Record(_) => cuts.push((pos, FrameKind::Region)),
                            Frame::Turns(_) => cuts.push((pos, FrameKind::Turn)),
                        }
                    }
                }
                assert!(!cuts.is_empty());

                // 2. Cut at a mid-journal frame: swapped re-run is refused, matching re-run skips saved ASR.
                let mid = cuts[cuts.len() / 2].0;
                let saved_regions = cuts[..=cuts.len() / 2]
                    .iter()
                    .filter(|(_, k)| *k == FrameKind::Region)
                    .count();
                let saved_turns = cuts[..=cuts.len() / 2]
                    .iter()
                    .filter(|(_, k)| *k == FrameKind::Turn)
                    .count();

                // 2a. Opposite speaker numbering must be refused whenever at least one turn was saved.
                if saved_turns > 0 {
                    let _ = fs::remove_file(&out);
                    fs::write(&state, &full_bytes[..mid]).unwrap();
                    let swap_calls = Cell::new(0);
                    let mut journal = Journal::open(state.clone(), key()).unwrap();
                    let run = drive_three(
                        &input,
                        &mut journal,
                        three_region_diarizer(people, late, !swapped),
                        &swap_calls,
                    );
                    let refusal = crate::app::finish_pipeline(
                        journal,
                        &input,
                        &out,
                        &umayado_ui_model::protocol::JournalPlace::BesideOutput,
                        run,
                    )
                    .unwrap_err();
                    assert!(
                        matches!(refusal, Refusal::StateUnusable { .. }),
                        "swapped diarization must be refused: {refusal:?}"
                    );
                    assert!(!out.exists());
                }

                // 2b. Resuming with the same numbering never re-runs ASR on saved regions and matches expected.
                let _ = fs::remove_file(&out);
                fs::write(&state, &full_bytes[..mid]).unwrap();
                let resume_calls = Cell::new(0);
                let mut journal = Journal::open(state.clone(), key()).unwrap();
                let run = drive_three(
                    &input,
                    &mut journal,
                    three_region_diarizer(people, late, swapped),
                    &resume_calls,
                )
                .unwrap();
                assert_eq!(
                    resume_calls.get(),
                    3 - saved_regions,
                    "ASR must run only for unsaved regions (mask={mask} late={late} swapped={swapped})"
                );
                end(&mut journal, &run);
                journal.publish(&out, Retention::Remove).unwrap();
                assert_eq!(fs::read_to_string(&out).unwrap(), expected);
                let _ = fs::remove_file(&out);
            }
        }
    }
}
