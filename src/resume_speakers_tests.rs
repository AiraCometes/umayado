#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::cell::Cell;

use proptest::prelude::*;

use super::*;
use crate::decode::AudioSource;
use crate::engine::EngineError;
use crate::pipeline::{Detector, Regions, Transcript, run_detected};
use crate::refuse::Refusal;

const PLAIN: Hash = [42; 32];
const MODEL: Hash = [7; 32];
const SECOND: u64 = 16_000;
const SECONDS: u64 = 6;

/// Two people talk in the second region, and the third belongs to nobody.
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

/// Gives one region a second, and the last one only at the end of the audio.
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

/// Settles each turn a fixed delay after it ends, as the model does, so some
/// turns are saved before the region they belong to and some long after.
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
                // Only past the end of the audio, so it is never saved.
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

    fn turn_count(&self) -> Result<usize, EngineError> {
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

/// Settles a turn while its end lies just past the pushed audio, then one
/// more only at the end of the file.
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

    fn turn_count(&self) -> Result<usize, EngineError> {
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
        count: journal.line_count().unwrap() as u64,
        length: run.length,
        max_window_samples: run.max_window_samples,
        damage: run.damage,
    };
    journal.end(ending).unwrap();
    ending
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

    /// Runs to the ending without publishing, and returns the journal's bytes.
    fn complete(&self) -> Vec<u8> {
        let calls = Cell::new(0);
        let mut journal = self.open();
        let run = drive(&self.input, &mut journal, Delayed::new(), &calls).unwrap();
        assert_eq!(calls.get(), REGIONS.len());
        end(&mut journal, &run);
        drop(journal);
        fs::read(&self.state).unwrap()
    }

    /// Where each frame ends, and whether it is a region's.
    fn frames(&self) -> Vec<(usize, bool)> {
        let mut journal = self.open();
        let mut frames = vec![(HEADER_LEN as usize, false)];
        loop {
            let frame = journal.read_frame().unwrap();
            let end = journal.file.stream_position().unwrap() as usize;
            match frame {
                Frame::Eof => return frames,
                Frame::Torn => panic!("the journal is torn"),
                frame => frames.push((end, matches!(frame, Frame::Record(_)))),
            }
        }
    }
}

#[test]
fn a_run_cut_at_any_frame_resumes_to_the_same_bytes_without_repeating_the_asr() {
    let job = Job::new();
    let complete = job.complete();
    let frames = job.frames();
    let order: String = frames[1..]
        .iter()
        .map(|(_, region)| if *region { 'r' } else { 't' })
        .collect();
    assert_eq!(order, "rtrttrrttrt", "turns and regions did not interleave");

    for (index, (at, _)) in frames.iter().enumerate() {
        let saved = frames[..=index]
            .iter()
            .filter(|(_, region)| *region)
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
    journal.publish(&job.output).unwrap();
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
        journal.turns(&turns).unwrap();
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
    for pair in frames.windows(2) {
        let (start, end) = (pair[0].0, pair[1].0);
        // The length, the kind in the length's check, the body, the checksum.
        for at in [start, start + 4, start + 12, end - 1] {
            let mut damaged = complete.clone();
            damaged[at] ^= 1;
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
        let Err(refusal) = crate::app::finish_pipeline(journal, &job.input, &job.output, run)
        else {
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
    journal.turns(&[settled]).unwrap();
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
        count: journal.line_count().unwrap() as u64,
        length: SamplePos::new(total as u64),
        max_window_samples: 0,
        damage: None,
    };
    journal.end(ending).unwrap();
    journal.publish(&job.output).unwrap();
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
fn the_models_own_numbers_do_not_reach_the_transcript() {
    let bytes = |diarizer: Delayed| {
        let job = Job::new();
        let mut journal = job.open();
        let run = drive(&job.input, &mut journal, diarizer, &Cell::new(0)).unwrap();
        end(&mut journal, &run);
        journal.publish(&job.output).unwrap();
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
    assert!(settle(&job.state, key(), &job.output).unwrap().is_none());
    assert!(fs::read(&job.state).unwrap() == complete);

    fs::write(&job.output, TRANSCRIPT).unwrap();
    assert!(settle(&job.state, PLAIN, &job.output).is_err());
    let (ending, count) = settle(&job.state, key(), &job.output).unwrap().unwrap();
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
    let refused = crate::app::finish_pipeline(journal, &job.input, &job.output, run);
    assert!(matches!(refused, Err(Refusal::NoSpeech { .. })));
    assert_eq!(fs::read_dir(job.dir.path()).unwrap().count(), 1);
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
