#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::cell::Cell;
use std::process::Command;
use std::time::{Duration, Instant};

use proptest::prelude::*;
use proptest::test_runner::Config;

use super::*;
use crate::decode::AudioSource;
use crate::engine::EngineError;
use crate::pipeline::{Detector, Transcript, run_detected};
use crate::refuse::Refusal;
use umayado_journal::{
    Boundary, Frame, HEADER_LEN, Kind, RECORD_FIELDS, Record, Settled, TURN_FIELDS,
};

const ID: Hash = [42; 32];

fn wav(path: &Path, seconds: u32) {
    wav_with(path, seconds, &[8000, 0, 8000, -4000]);
}

fn wav_with(path: &Path, seconds: u32, levels_per_second: &[i16]) {
    let rate = 44_100_u32;
    let len = (seconds * rate + rate / 4) * 2;
    let mut out = BufWriter::new(File::create(path).unwrap());
    out.write_all(b"RIFF").unwrap();
    out.write_all(&(36 + len).to_le_bytes()).unwrap();
    out.write_all(b"WAVEfmt \x10\0\0\0\x01\0\x01\0").unwrap();
    out.write_all(&rate.to_le_bytes()).unwrap();
    out.write_all(&(rate * 2).to_le_bytes()).unwrap();
    out.write_all(b"\x02\0\x10\0data").unwrap();
    out.write_all(&len.to_le_bytes()).unwrap();
    for i in 0..=seconds as usize {
        let frames = if i == seconds as usize {
            rate / 4
        } else {
            rate
        };
        out.write_all(
            &levels_per_second[i % levels_per_second.len()]
                .to_le_bytes()
                .repeat(frames as usize),
        )
        .unwrap();
    }
    out.flush().unwrap();
}

fn wav_answers(path: &Path, answers: [&str; REGIONS]) {
    wav_with(
        path,
        2,
        &answers.map(|answer| if answer == WHITESPACE_TEXT { 0 } else { 8000 }),
    );
}

const SECOND: u64 = 16_000;
const REGIONS: usize = 3;

const SPEECH_TEXT: &str = "同じ\r\n発話";
const OTHER_TEXT: &str = "別の発話";
const WHITESPACE_TEXT: &str = "\u{3000}\u{00a0}\u{000b}\n";

#[derive(Default)]
struct Periodic {
    pushed: u64,
    ended: bool,
}

impl Detector for Periodic {
    fn push(&mut self, samples: &[f32]) -> Result<(), EngineError> {
        self.pushed += samples.len() as u64;
        Ok(())
    }

    fn end(&mut self) -> Result<(), EngineError> {
        self.ended = true;
        Ok(())
    }

    fn region_count(&self) -> usize {
        (self.pushed / SECOND) as usize + usize::from(self.ended)
    }

    fn region(&self, index: usize) -> Result<Span, EngineError> {
        let offset = index as u64 * SECOND;
        Ok(Span::new(SamplePos::new(offset + 1000), SamplePos::new(offset + 3000)).unwrap())
    }

    fn speaking_start(&self) -> Option<SamplePos> {
        None
    }
}

struct Spans {
    pushed: u64,
    ended: bool,
    spans: Vec<Span>,
}

impl Spans {
    fn new(spans: Vec<Span>) -> Self {
        Self {
            pushed: 0,
            ended: false,
            spans,
        }
    }
}

impl Detector for Spans {
    fn push(&mut self, samples: &[f32]) -> Result<(), EngineError> {
        self.pushed += samples.len() as u64;
        Ok(())
    }

    fn end(&mut self) -> Result<(), EngineError> {
        self.ended = true;
        Ok(())
    }

    fn region_count(&self) -> usize {
        ((self.pushed / SECOND) as usize + usize::from(self.ended)).min(self.spans.len())
    }

    fn region(&self, index: usize) -> Result<Span, EngineError> {
        Ok(self.spans[index])
    }

    fn speaking_start(&self) -> Option<SamplePos> {
        None
    }
}

fn drive(
    input: &Path,
    journal: &mut Journal,
    calls: &Cell<usize>,
    progress: &mut dyn FnMut(SamplePos, Option<SamplePos>),
) -> Result<Transcript, PipelineError> {
    drive_with(input, journal, calls, Periodic::default(), progress)
}

fn drive_with(
    input: &Path,
    journal: &mut Journal,
    calls: &Cell<usize>,
    detector: impl Detector,
    progress: &mut dyn FnMut(SamplePos, Option<SamplePos>),
) -> Result<Transcript, PipelineError> {
    let mut source = AudioSource::open(input).unwrap();
    let mut resume = Resume {
        journal,
        observer: None,
        cancel: None,
        recognise: |region: &Region<'_>| {
            calls.set(calls.get() + 1);
            let sample = region
                .samples
                .get(region.samples.len() / 2)
                .copied()
                .unwrap_or(0.0);
            let text = if sample.abs() < 0.01 {
                WHITESPACE_TEXT
            } else if sample > 0.0 {
                SPEECH_TEXT
            } else {
                OTHER_TEXT
            };
            Ok(Recognition::from(text.to_owned()))
        },
    };
    run_detected(&mut source, detector, &mut resume, progress)
}

fn ending_of(run: &Transcript) -> Ending {
    Ending {
        count: run.count as u64,
        length: run.length,
        max_window_samples: run.max_window_samples,
        damage: run.damage.map(skipped_audio),
    }
}

fn records(journal: &mut Journal) -> Vec<Record> {
    journal.file.seek(SeekFrom::Start(HEADER_LEN)).unwrap();
    let mut records = Vec::new();
    loop {
        match journal.read_frame().unwrap() {
            Frame::Record(record) => records.push(record),
            Frame::Turns(_) => {}
            Frame::Ending(_) | Frame::Eof => break,
            Frame::Torn => panic!("復旧ファイルの末尾が途中です"),
        }
    }
    records
}

#[test]
fn worker_for_process_kill() {
    let Some(dir) = std::env::var_os("UMAYADO_RECOVERY_TEST_DIR") else {
        return;
    };
    let dir = PathBuf::from(dir);
    let at = std::env::var("UMAYADO_RECOVERY_TEST_AT").unwrap();
    let stop = at.parse::<u64>().ok();
    let calls = Cell::new(0);
    let mut journal = Journal::open(dir.join("interrupted.rsm"), ID).unwrap();
    let ready = || {
        fs::write(dir.join("ready"), calls.get().to_string()).unwrap();
        loop {
            std::thread::park();
        }
    };
    drive(
        &dir.join("audio.wav"),
        &mut journal,
        &calls,
        &mut |pushed, _| {
            if stop.is_some_and(|stop| pushed.index() >= stop * SECOND) {
                ready();
            }
        },
    )
    .unwrap();
    assert_eq!(at, "stage", "worker reached EOF before the requested stop");
    journal.render_stage(&dir.join("interrupted.txt")).unwrap();
    ready();
}

fn kill_at(dir: &Path, at: &str, calls: usize) {
    let ready = dir.join("ready");
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "resume::tests::worker_for_process_kill"])
        .env("UMAYADO_RECOVERY_TEST_DIR", dir)
        .env("UMAYADO_RECOVERY_TEST_AT", at)
        .spawn()
        .unwrap();
    let until = Instant::now() + Duration::from_secs(15);
    let observed = loop {
        if let Some(text) = fs::read_to_string(&ready)
            .ok()
            .filter(|text| !text.is_empty())
        {
            break Some(text);
        }
        assert!(child.try_wait().unwrap().is_none(), "worker exited");
        if Instant::now() > until {
            break None;
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    let competing = Journal::open(dir.join("interrupted.rsm"), ID);
    child.kill().unwrap();
    assert!(!child.wait().unwrap().success());
    assert!(competing.is_err(), "a second writer acquired the journal");
    // Windows can signal process exit before releasing byte-range locks.
    let until = Instant::now() + Duration::from_secs(5);
    loop {
        match Journal::open(dir.join("interrupted.rsm"), ID) {
            Ok(_) => break,
            Err(StateError::Busy) if Instant::now() < until => {
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(error) => panic!("journal stayed unavailable after process exit: {error:?}"),
        }
    }
    assert_eq!(observed.as_deref(), Some(calls.to_string().as_str()));
    fs::remove_file(ready).unwrap();
}

#[test]
fn kill_and_kill_during_replay_preserve_spans_results_and_final_bytes() {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("audio.wav");
    wav(&input, 6);
    let output = dir.path().join("interrupted.txt");
    let state = dir.path().join("interrupted.rsm");
    let mut control = Journal::open(dir.path().join("control.rsm"), ID).unwrap();
    let calls = Cell::new(0);
    let baseline = drive(&input, &mut control, &calls, &mut |_, _| {}).unwrap();
    let expected = records(&mut control);
    assert_eq!(calls.get(), 7);
    assert_eq!(expected[0].text(), expected[2].text());
    assert_eq!(expected[1].text(), WHITESPACE_TEXT);
    assert_eq!(expected[6].boundary.span.start().index(), 97_000);
    let control_output = dir.path().join("control.txt");
    control.publish(&control_output, Retention::Remove).unwrap();

    kill_at(dir.path(), "3", 3);
    let prefix = fs::read(&state).unwrap();
    kill_at(dir.path(), "2", 0);
    assert_eq!(fs::read(&state).unwrap(), prefix);
    kill_at(dir.path(), "5", 2);
    kill_at(dir.path(), "stage", 2);
    assert!(!output.exists());

    let mut journal = Journal::open(state.clone(), ID).unwrap();
    calls.set(0);
    let resumed = drive(&input, &mut journal, &calls, &mut |_, _| {}).unwrap();
    assert_eq!(calls.get(), 0);
    assert_eq!(
        (resumed.count, resumed.length),
        (baseline.count, baseline.length)
    );
    assert_eq!(records(&mut journal), expected);
    journal.publish(&output, Retention::Remove).unwrap();
    assert_eq!(
        fs::read(&output).unwrap(),
        fs::read(control_output).unwrap()
    );
    assert_eq!(
        fs::read_to_string(&output).unwrap(),
        "同じ  発話\n同じ  発話\n別の発話\n同じ  発話\n同じ  発話\n"
    );
    assert!(!state.exists());
}

#[derive(Clone, Copy)]
enum Interruption {
    None,
    Unsynced,
    Torn,
    DuringReplay,
}

struct RecoveryTrace {
    name: &'static str,
    answers: [&'static str; REGIONS],
    saved: usize,
    interruption: Interruption,
    asr: usize,
    replayed: usize,
}

#[test]
fn quint_journal_recovery_traces() {
    let traces = [
        RecoveryTrace {
            name: "aTornRecordIsRewrittenTest",
            answers: [SPEECH_TEXT, WHITESPACE_TEXT, SPEECH_TEXT],
            saved: 2,
            interruption: Interruption::Torn,
            asr: 1,
            replayed: 2,
        },
        RecoveryTrace {
            name: "aCompleteUnsyncedRecordIsReusedTest",
            answers: [SPEECH_TEXT, WHITESPACE_TEXT, SPEECH_TEXT],
            saved: 1,
            interruption: Interruption::Unsynced,
            asr: 2,
            replayed: 1,
        },
        RecoveryTrace {
            name: "aBlankRecordSurvivesACrashTest",
            answers: [WHITESPACE_TEXT, SPEECH_TEXT, SPEECH_TEXT],
            saved: 2,
            interruption: Interruption::None,
            asr: 1,
            replayed: 2,
        },
        RecoveryTrace {
            name: "aCrashDuringReplayRecoversTest",
            answers: [SPEECH_TEXT, WHITESPACE_TEXT, SPEECH_TEXT],
            saved: 2,
            interruption: Interruption::DuringReplay,
            asr: 1,
            replayed: 2,
        },
    ];
    for trace in traces {
        let dir = tempfile::tempdir().unwrap();
        let input = dir.path().join("audio.wav");
        wav_answers(&input, trace.answers);
        let state = dir.path().join("audio.rsm");
        let calls = Cell::new(0);

        let mut control = Journal::open(dir.path().join("control.rsm"), ID).unwrap();
        drive(&input, &mut control, &calls, &mut |_, _| {}).unwrap();
        let expected = records(&mut control);
        assert_eq!(
            expected
                .iter()
                .map(|record| record.text())
                .collect::<Vec<_>>(),
            trace.answers,
            "{}",
            trace.name
        );
        drop(control);

        let mut journal = Journal::open(state.clone(), ID).unwrap();
        let synced = match trace.interruption {
            Interruption::Unsynced => trace.saved - 1,
            _ => trace.saved,
        };
        for record in &expected[..synced] {
            journal
                .append(&record.boundary, record.text(), File::sync_all)
                .unwrap();
        }
        match trace.interruption {
            Interruption::Unsynced => {
                let record = &expected[synced];
                let error = journal
                    .append(&record.boundary, record.text(), |_| {
                        Err(io::Error::other("sync failed"))
                    })
                    .unwrap_err();
                assert_eq!(error.to_string(), "sync failed", "{}", trace.name);
            }
            Interruption::Torn => {
                let record = &expected[trace.saved];
                journal
                    .append(&record.boundary, record.text(), File::sync_all)
                    .unwrap();
                let end = journal.file.stream_position().unwrap();
                journal.file.set_len(end - 1).unwrap();
            }
            Interruption::None | Interruption::DuringReplay => {}
        }
        drop(journal);
        let mut journal = Journal::open(state.clone(), ID).unwrap();
        if matches!(trace.interruption, Interruption::DuringReplay) {
            calls.set(0);
            let result = drive_with(
                &input,
                &mut journal,
                &calls,
                Spans::new(vec![expected[0].boundary.span]),
                &mut |_, _| {},
            );
            assert!(result.is_err(), "{}", trace.name);
            assert_eq!(journal.replayed(), 1, "{}", trace.name);
            assert_eq!(calls.get(), 0, "{}", trace.name);
            drop(journal);
            journal = Journal::open(state.clone(), ID).unwrap();
        }

        calls.set(0);
        let run = drive(&input, &mut journal, &calls, &mut |_, _| {}).unwrap();
        assert_eq!(calls.get(), trace.asr, "{}", trace.name);
        assert_eq!(journal.replayed(), trace.replayed, "{}", trace.name);
        assert_eq!(records(&mut journal), expected, "{}", trace.name);
        let ending = ending_of(&run);
        assert_eq!(ending.count, 2, "{}", trace.name);
        journal.end(ending).unwrap();
        let output = dir.path().join("audio.txt");
        journal.publish(&output, Retention::Remove).unwrap();
        assert_eq!(
            fs::read_to_string(&output).unwrap(),
            "同じ  発話\n同じ  発話\n",
            "{}",
            trace.name
        );
        assert!(!state.exists(), "{}", trace.name);
    }
}

#[test]
fn a_paused_plain_journal_replays_timed_regions_without_running_the_asr_again() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("audio.rsm");
    let output = dir.path().join("audio.txt");
    let mut journal = Journal::open(path.clone(), ID).unwrap();
    let calls = Cell::new(0);
    {
        let mut resume = Resume {
            journal: &mut journal,
            observer: None,
            cancel: None,
            recognise: |region: &Region<'_>| {
                calls.set(calls.get() + 1);
                let text = format!("発話{}", region.ordinal);
                Ok(Recognition::from_pieces(
                    text.clone(),
                    &[(region.span, text)],
                ))
            },
        };
        resume.pushed(&[0.0; 100]).unwrap();
        assert!(resume.region(region_at(0)).unwrap());
        assert!(resume.region(region_at(1)).unwrap());
        assert_eq!(calls.get(), 2);
        resume.finish().unwrap();
    }
    let saved = records(&mut journal);
    assert_eq!(saved.len(), 2);
    assert!(saved.iter().all(|record| !record.heard.tokens().is_empty()));
    drop(journal);

    let mut journal = Journal::open(path.clone(), ID).unwrap();
    {
        let mut resume = Resume {
            journal: &mut journal,
            observer: None,
            cancel: None,
            recognise: |_: &Region<'_>| panic!("a saved timed region ran the ASR again"),
        };
        resume.pushed(&[0.0; 100]).unwrap();
        assert!(resume.region(region_at(0)).unwrap());
        assert!(resume.region(region_at(1)).unwrap());
        resume.finish().unwrap();
        assert_eq!(journal.replayed(), 2);
        assert_eq!(records(&mut journal), saved);
        journal
            .end(Ending {
                count: 2,
                length: SamplePos::new(100),
                max_window_samples: 0,
                damage: None,
            })
            .unwrap();
        journal.publish(&output, Retention::Remove).unwrap();
    }
    assert_eq!(fs::read_to_string(&output).unwrap(), "発話0\n発話1\n");
    assert!(!path.exists());
}

#[test]
fn an_all_blank_run_is_no_speech_and_leaves_nothing_to_resume() {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("audio.wav");
    wav_answers(&input, [WHITESPACE_TEXT; REGIONS]);
    let state = dir.path().join("audio.rsm");
    let output = dir.path().join("audio.txt");
    let mut journal = Journal::open(state.clone(), ID).unwrap();
    let calls = Cell::new(0);
    let run = drive(&input, &mut journal, &calls, &mut |_, _| {});
    assert_eq!(calls.get(), REGIONS);
    let stored: Vec<String> = records(&mut journal)
        .into_iter()
        .map(|record| record.text().to_owned())
        .collect();
    assert_eq!(stored, [WHITESPACE_TEXT; REGIONS]);
    let Err(refusal) = crate::app::finish_pipeline(
        journal,
        &input,
        &output,
        &umayado_ui_model::protocol::JournalPlace::BesideOutput,
        run,
    ) else {
        panic!("an all-blank run published a transcript");
    };
    assert!(
        matches!(refusal, Refusal::NoSpeech { damaged: false, .. }),
        "{refusal:?}"
    );
    assert_eq!(refusal.exit_code(), 2);
    assert!(!state.exists());
    assert!(!output.exists());
}

#[test]
fn a_processing_error_after_a_saved_utterance_keeps_the_journal_reusable() {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("audio.wav");
    wav_answers(&input, [SPEECH_TEXT, WHITESPACE_TEXT, SPEECH_TEXT]);
    let state = dir.path().join("audio.rsm");
    let output = dir.path().join("audio.txt");
    let mut journal = Journal::open(state.clone(), ID).unwrap();
    let calls = Cell::new(0);
    let first = drive(&input, &mut journal, &calls, &mut |_, _| {}).unwrap();
    let stored = records(&mut journal);
    assert_eq!(stored.len(), REGIONS);
    journal.file.seek(SeekFrom::Start(0)).unwrap();
    let mut bytes = Vec::new();
    journal.file.read_to_end(&mut bytes).unwrap();

    let Err(refusal) = crate::app::finish_pipeline(
        journal,
        &input,
        &output,
        &umayado_ui_model::protocol::JournalPlace::BesideOutput,
        Err(PipelineError::RegionUnfinished { limit: 960_000 }),
    ) else {
        panic!("a processing error published a transcript");
    };
    assert!(
        matches!(refusal, Refusal::RegionUnfinished { seconds: 60 }),
        "{refusal:?}"
    );
    assert_eq!(refusal.exit_code(), 1);
    assert_eq!(fs::read(&state).unwrap(), bytes);
    assert!(!output.exists());

    let mut journal = Journal::open(state.clone(), ID).unwrap();
    calls.set(0);
    let reused = drive(&input, &mut journal, &calls, &mut |_, _| {}).unwrap();
    assert_eq!(calls.get(), 0, "a retained journal ran the ASR again");
    assert_eq!(records(&mut journal), stored);
    assert_eq!(reused.count, first.count);
    assert_eq!(reused.length, first.length);
    journal.end(ending_of(&reused)).unwrap();
    journal.publish(&output, Retention::Remove).unwrap();
    assert_eq!(
        fs::read_to_string(&output).unwrap(),
        "同じ  発話\n同じ  発話\n"
    );
    assert!(!state.exists());
}

#[test]
fn zero_length_spans_are_skipped_without_asr_or_records_and_no_speech() {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("audio.wav");
    wav_answers(&input, [SPEECH_TEXT; REGIONS]);
    let state = dir.path().join("audio.rsm");
    let mut journal = Journal::open(state, ID).unwrap();
    let calls = Cell::new(0);
    let spans = [1_000_u64, 17_000, 33_000]
        .map(|at| Span::new(SamplePos::new(at), SamplePos::new(at)).unwrap())
        .to_vec();
    let result = drive_with(
        &input,
        &mut journal,
        &calls,
        Spans::new(spans),
        &mut |_, _| {},
    );
    let error = result.expect_err("zero-length spans published a transcript");
    assert!(
        matches!(error, PipelineError::NoSpeech { damaged: false }),
        "{error:?}"
    );
    assert_eq!(calls.get(), 0);
    assert!(records(&mut journal).is_empty());
}

#[test]
fn zero_length_spans_mixed_with_a_blank_region_give_no_speech() {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("audio.wav");
    wav_answers(&input, [SPEECH_TEXT, WHITESPACE_TEXT, SPEECH_TEXT]);
    let state = dir.path().join("audio.rsm");
    let mut journal = Journal::open(state, ID).unwrap();
    let calls = Cell::new(0);
    let spans = vec![
        Span::new(SamplePos::new(1_000), SamplePos::new(1_000)).unwrap(),
        Span::new(SamplePos::new(17_000), SamplePos::new(19_000)).unwrap(),
        Span::new(SamplePos::new(33_000), SamplePos::new(33_000)).unwrap(),
    ];
    let result = drive_with(
        &input,
        &mut journal,
        &calls,
        Spans::new(spans),
        &mut |_, _| {},
    );
    let error = result.expect_err("zero-length and blank regions published a transcript");
    assert!(
        matches!(error, PipelineError::NoSpeech { damaged: false }),
        "{error:?}"
    );
    assert_eq!(calls.get(), 1);
    let stored = records(&mut journal);
    assert_eq!(stored.len(), 1);
    assert_eq!(stored[0].text(), WHITESPACE_TEXT);
    assert_eq!(stored[0].boundary.ordinal, 1);
    assert_eq!(stored[0].boundary.span.start().index(), 17_000);
    assert_eq!(stored[0].boundary.span.end().index(), 19_000);
}

#[test]
fn a_whitespace_only_result_adds_no_line_but_text_beside_it_does() {
    let dir = tempfile::tempdir().unwrap();
    let output = dir.path().join("audio.txt");
    let mut journal = Journal::open(dir.path().join("audio.rsm"), ID).unwrap();
    assert!(
        !journal
            .text(region_at(0), |_| Ok(WHITESPACE_TEXT.into()))
            .unwrap()
    );
    assert!(
        journal
            .text(region_at(1), |_| Ok("\u{3000}発話\u{00a0}".into()))
            .unwrap()
    );
    assert!(
        journal
            .text(region_at(2), |_| Ok("\u{200B}".into()))
            .unwrap()
    );
    journal
        .end(Ending {
            count: 2,
            length: SamplePos::new(100),
            max_window_samples: 0,
            damage: None,
        })
        .unwrap();
    journal.publish(&output, Retention::Remove).unwrap();
    assert_eq!(
        fs::read_to_string(&output).unwrap(),
        "\u{3000}発話\u{00a0}\n\u{200B}\n"
    );
}

fn boundary() -> Boundary {
    Boundary {
        ordinal: 0,
        span: Span::new(SamplePos::ZERO, SamplePos::new(1)).unwrap(),
        pushed: SamplePos::new(1),
        audio: Sha256::digest([0]).into(),
    }
}

fn first_region() -> Region<'static> {
    Region {
        index: 0,
        ordinal: 0,
        span: boundary().span,
        pushed: SamplePos::new(1),
        at_end: false,
        samples: &[0.0],
    }
}

fn region_at(ordinal: u64) -> Region<'static> {
    let start = ordinal * 10 + 1;
    Region {
        index: ordinal as usize,
        ordinal: ordinal as usize,
        span: Span::new(SamplePos::new(start), SamplePos::new(start + 2)).unwrap(),
        pushed: SamplePos::new(ordinal * 10 + 100),
        at_end: false,
        samples: &[0.0],
    }
}

#[test]
fn every_incomplete_frame_can_be_replaced_but_corruption_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("audio.rsm");
    let mut journal = Journal::open(path.clone(), ID).unwrap();
    assert!(journal.text(first_region(), |_| Ok("前".into())).unwrap());
    drop(journal);
    let complete = fs::read(&path).unwrap();

    for end in HEADER_LEN as usize..complete.len() {
        fs::write(&path, &complete[..end]).unwrap();
        let mut journal = Journal::open(path.clone(), ID).unwrap();
        assert!(journal.text(first_region(), |_| Ok("前".into())).unwrap());
        drop(journal);
        assert_eq!(fs::read(&path).unwrap(), complete, "cut at {end}");
    }
    let mut corrupt = complete;
    corrupt_byte_nonzero(corrupt.last_mut().unwrap());
    fs::write(&path, &corrupt).unwrap();
    let mut journal = Journal::open(path.clone(), ID).unwrap();
    assert!(
        journal
            .text(first_region(), |_| panic!("damaged state ran ASR"))
            .is_err()
    );
    drop(journal);
    assert_eq!(fs::read(&path).unwrap(), corrupt);
}

#[test]
fn a_valid_checksum_can_end_in_zero() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("audio.rsm");
    let mut journal = Journal::open(path.clone(), ID).unwrap();
    let text = text_with_zero_checksum(&journal);
    journal.text(first_region(), |_| Ok(text)).unwrap();
    drop(journal);
    assert_eq!(fs::read(&path).unwrap().last(), Some(&0));
    let mut journal = Journal::open(path, ID).unwrap();
    journal
        .text(first_region(), |_| panic!("committed ASR was repeated"))
        .unwrap();
    assert_eq!(journal.replayed(), 1);
}

fn text_with_zero_checksum(journal: &Journal) -> String {
    let mut body = Vec::new();
    boundary().encode(&mut body);
    (0..100_000)
        .map(|i| i.to_string())
        .find(|text| {
            body.truncate(RECORD_FIELDS);
            body.extend_from_slice(text.as_bytes());
            journal.frames.plain_checksum(&body).last() == Some(&0)
        })
        .unwrap()
}

fn turn_with_zero_checksum(journal: &Journal) -> Settled {
    (0..100_000)
        .map(|ordinal| Settled {
            ordinal,
            turn: Turn {
                span: Span::new(SamplePos::new(1), SamplePos::new(2)).unwrap(),
                speaker: 0,
            },
        })
        .find(|settled| {
            journal
                .frames
                .tagged_checksum(Kind::Turns, &settled.encode())
                .last()
                == Some(&0)
        })
        .unwrap()
}

fn ending_with_zero_checksum(journal: &Journal) -> Ending {
    (0..100_000)
        .map(|max_window_samples| Ending {
            count: 1,
            length: SamplePos::new(2),
            max_window_samples,
            damage: None,
        })
        .find(|ending| journal.frames.plain_checksum(&ending.encode()).last() == Some(&0))
        .unwrap()
}

#[test]
fn a_corrupted_record_whose_checksum_ends_in_zero_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("audio.rsm");
    let mut journal = Journal::open(path.clone(), ID).unwrap();
    let text = text_with_zero_checksum(&journal);
    journal.text(first_region(), |_| Ok(text.clone())).unwrap();
    drop(journal);
    let complete = fs::read(&path).unwrap();
    assert_eq!(complete.last(), Some(&0));
    for at in [HEADER_LEN as usize + 8, complete.len() - 32] {
        let mut damaged = complete.clone();
        corrupt_byte_nonzero(&mut damaged[at]);
        fs::write(&path, &damaged).unwrap();
        let mut journal = Journal::open(path.clone(), ID).unwrap();
        let calls = Cell::new(0);
        let result = journal.text(first_region(), |_| {
            calls.set(calls.get() + 1);
            Ok(String::new())
        });
        assert!(result.is_err(), "byte {at} was accepted");
        assert_eq!(calls.get(), 0, "byte {at} ran the ASR");
        drop(journal);
        assert_eq!(fs::read(&path).unwrap(), damaged, "byte {at}");
    }
}

#[test]
fn a_corrupted_turns_frame_whose_checksum_ends_in_zero_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("audio.rsm");
    let mut journal = Journal::open(path.clone(), ID).unwrap();
    let turns = [turn_with_zero_checksum(&journal)];
    journal.replay_or_append_turns(&turns).unwrap();
    drop(journal);
    let complete = fs::read(&path).unwrap();
    assert_eq!(complete.last(), Some(&0));
    for at in [HEADER_LEN as usize + 8, complete.len() - 32] {
        let mut damaged = complete.clone();
        corrupt_byte_nonzero(&mut damaged[at]);
        fs::write(&path, &damaged).unwrap();
        let mut journal = Journal::open(path.clone(), ID).unwrap();
        let result = journal.replay_or_append_turns(&turns);
        assert!(result.is_err(), "byte {at} was accepted");
        drop(journal);
        assert_eq!(fs::read(&path).unwrap(), damaged, "byte {at}");
    }
}

#[test]
fn a_corrupted_ending_frame_whose_checksum_ends_in_zero_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("audio.rsm");
    let mut journal = Journal::open(path.clone(), ID).unwrap();
    let ending = ending_with_zero_checksum(&journal);
    journal.end(ending).unwrap();
    drop(journal);
    let complete = fs::read(&path).unwrap();
    assert_eq!(complete.last(), Some(&0));
    for at in [HEADER_LEN as usize + 8, complete.len() - 32] {
        let mut damaged = complete.clone();
        corrupt_byte_nonzero(&mut damaged[at]);
        fs::write(&path, &damaged).unwrap();
        let mut journal = Journal::open(path.clone(), ID).unwrap();
        let result = journal.finish();
        assert!(result.is_err(), "byte {at} was accepted");
        drop(journal);
        assert_eq!(fs::read(&path).unwrap(), damaged, "byte {at}");
    }
}

#[test]
fn a_zeroed_tail_is_cut_while_interior_zeros_are_refused() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("audio.rsm");
    let mut journal = Journal::open(path.clone(), ID).unwrap();
    let mut offsets = Vec::new();
    for ordinal in 0..3 {
        offsets.push(journal.file.stream_position().unwrap());
        assert!(
            journal
                .text(region_at(ordinal), |_| Ok("同じ結果".into()))
                .unwrap()
        );
    }
    drop(journal);
    let complete = fs::read(&path).unwrap();
    let replay = |journal: &mut Journal| {
        for ordinal in 0..3 {
            assert!(
                journal
                    .text(region_at(ordinal), |_| Ok("同じ結果".into()))
                    .unwrap()
            );
        }
    };

    let mut zeroed = complete.clone();
    zeroed[offsets[2] as usize..].fill(0);
    fs::write(&path, &zeroed).unwrap();
    let mut journal = Journal::open(path.clone(), ID).unwrap();
    replay(&mut journal);
    journal.finish().unwrap();
    drop(journal);
    assert_eq!(fs::read(&path).unwrap(), complete);

    let mut zeroed_body = complete.clone();
    zeroed_body[offsets[2] as usize + 8..].fill(0);
    fs::write(&path, &zeroed_body).unwrap();
    let mut journal = Journal::open(path.clone(), ID).unwrap();
    replay(&mut journal);
    journal.finish().unwrap();
    drop(journal);
    assert_eq!(fs::read(&path).unwrap(), complete);

    let mut partial = complete.clone();
    let cut = complete.len() - 20;
    partial[cut..].fill(0);
    fs::write(&path, &partial).unwrap();
    let mut journal = Journal::open(path.clone(), ID).unwrap();
    replay(&mut journal);
    journal.finish().unwrap();
    drop(journal);
    assert_eq!(fs::read(&path).unwrap(), complete);

    let mut interior = complete.clone();
    interior[offsets[1] as usize..offsets[2] as usize].fill(0);
    fs::write(&path, &interior).unwrap();
    let mut journal = Journal::open(path.clone(), ID).unwrap();
    assert!(
        journal
            .text(region_at(0), |_| Ok("同じ結果".into()))
            .unwrap()
    );
    assert!(
        journal
            .text(region_at(1), |_| panic!("zeroed interior ran ASR"))
            .is_err()
    );
    drop(journal);
    assert_eq!(fs::read(&path).unwrap(), interior);
}

#[test]
fn a_terminal_frame_is_reused_without_running_the_asr_again() {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("audio.wav");
    wav(&input, 2);
    let state = dir.path().join("audio.rsm");
    let mut journal = Journal::open(state.clone(), ID).unwrap();
    let calls = Cell::new(0);
    let first = drive(&input, &mut journal, &calls, &mut |_, _| {}).unwrap();
    let stored = records(&mut journal).len();
    journal.file.seek(SeekFrom::End(0)).unwrap();
    let ending = ending_of(&first);
    journal.end(ending).unwrap();
    drop(journal);
    let complete = fs::read(&state).unwrap();

    let mut journal = Journal::open(state.clone(), ID).unwrap();
    calls.set(0);
    let again = drive(&input, &mut journal, &calls, &mut |_, _| {}).unwrap();
    assert_eq!(calls.get(), 0, "a finished run ran the ASR again");
    assert_eq!(
        (again.count, again.length),
        (first.count, first.length),
        "the finished run gave another transcript"
    );
    assert_eq!(journal.replayed(), stored);
    journal.end(ending).unwrap();
    assert_eq!(
        journal.file.metadata().unwrap().len() as usize,
        complete.len(),
        "end() wrote a second terminal frame"
    );
    let output = dir.path().join("audio.txt");
    journal.publish(&output, Retention::Remove).unwrap();
    assert!(output.is_file());
    assert!(!state.exists());
}

#[cfg(windows)]
#[test]
fn a_new_journal_has_no_temporary_attribute() {
    use std::os::windows::fs::MetadataExt;
    use windows::Win32::Storage::FileSystem::FILE_ATTRIBUTE_TEMPORARY;

    let dir = tempfile::tempdir().unwrap();
    let journal = Journal::open(dir.path().join("audio.rsm"), ID).unwrap();
    let attributes = journal.file.metadata().unwrap().file_attributes();
    assert_eq!(attributes & FILE_ATTRIBUTE_TEMPORARY.0, 0);
}

#[test]
fn a_zeroed_terminal_frame_is_written_again() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("audio.rsm");
    let mut journal = Journal::open(path.clone(), ID).unwrap();
    assert!(journal.text(first_region(), |_| Ok("結果".into())).unwrap());
    let ending = Ending {
        count: 1,
        length: SamplePos::new(1),
        max_window_samples: 3,
        damage: None,
    };
    let ending_at = usize::try_from(journal.file.stream_position().unwrap()).unwrap();
    journal.end(ending).unwrap();
    drop(journal);
    let complete = fs::read(&path).unwrap();
    assert!(ending_at < complete.len());

    let check_recovery = |damaged: &[u8]| {
        fs::write(&path, damaged).unwrap();
        let mut journal = Journal::open(path.clone(), ID).unwrap();
        assert!(
            journal
                .text(first_region(), |_| panic!("unexpected ASR"))
                .unwrap()
        );
        journal.finish().unwrap();
        journal.end(ending).unwrap();
        drop(journal);
        assert_eq!(fs::read(&path).unwrap(), complete);
    };
    let mut zeroed = complete.clone();
    zeroed[ending_at..].fill(0);
    check_recovery(&zeroed);
    for cut in ending_at..complete.len() {
        check_recovery(&complete[..cut]);
    }
}

#[test]
fn a_finished_journal_settles_a_crash_after_publish() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("audio.rsm");
    let output = dir.path().join("audio.txt");
    let mut journal = Journal::open(path.clone(), ID).unwrap();
    assert!(journal.text(first_region(), |_| Ok("復旧".into())).unwrap());
    let ending = Ending {
        count: 1,
        length: SamplePos::new(40),
        max_window_samples: 12,
        damage: Some(SkippedAudio {
            count: 2,
            first_at: SamplePos::new(8),
        }),
    };
    journal.end(ending).unwrap();
    let stage = journal.render_stage(&output).unwrap();
    fs::copy(&stage, &output).unwrap();
    drop(journal);
    let journal_bytes = fs::read(&path).unwrap();
    let output_bytes = fs::read(&output).unwrap();
    assert!(matches!(
        settle(&path, [0; 32], &output, Retention::Remove, None),
        Err(StateError::Unusable(_))
    ));
    assert_eq!(fs::read(&path).unwrap(), journal_bytes);
    assert_eq!(fs::read(&output).unwrap(), output_bytes);

    let SettleOutcome::Settled(stored, count) =
        settle(&path, ID, &output, Retention::Remove, None).unwrap()
    else {
        panic!("the finished journal did not settle");
    };
    assert_eq!(stored, ending);
    assert_eq!(count, 1);
    assert!(!path.exists());
    assert!(!stage.exists(), "staging file stayed behind");
    assert_eq!(fs::read_to_string(&output).unwrap(), "復旧\n");
}

#[test]
fn settling_leaves_a_transcript_that_does_not_match() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("audio.rsm");
    let output = dir.path().join("audio.txt");
    let mut journal = Journal::open(path.clone(), ID).unwrap();
    assert!(
        journal
            .text(first_region(), |_| Ok("元の文".into()))
            .unwrap()
    );
    journal
        .end(Ending {
            count: 1,
            length: SamplePos::new(1),
            max_window_samples: 0,
            damage: None,
        })
        .unwrap();
    let stage = journal.render_stage(&output).unwrap();
    fs::copy(&stage, &output).unwrap();
    drop(journal);
    fs::write(&output, b"user edited\n").unwrap();

    assert!(matches!(
        settle(&path, ID, &output, Retention::Remove, None).unwrap(),
        SettleOutcome::NotReady
    ));
    assert!(path.exists(), "a mismatched journal was removed");
    assert_eq!(fs::read(&output).unwrap(), b"user edited\n");

    let incomplete = dir.path().join("incomplete.rsm");
    let mut journal = Journal::open(incomplete.clone(), ID).unwrap();
    assert!(
        journal
            .text(first_region(), |_| Ok("元の文".into()))
            .unwrap()
    );
    let stage = journal.render_stage(&output).unwrap();
    fs::copy(&stage, &output).unwrap();
    drop(journal);
    assert!(matches!(
        settle(&incomplete, ID, &output, Retention::Remove, None).unwrap(),
        SettleOutcome::NotReady
    ));
    assert!(incomplete.exists());
}

#[test]
fn a_terminal_frame_that_contradicts_the_run_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("audio.rsm");
    let mut journal = Journal::open(path.clone(), ID).unwrap();
    assert!(journal.text(first_region(), |_| Ok("結果".into())).unwrap());
    let ending = Ending {
        count: 1,
        length: SamplePos::new(1),
        max_window_samples: 0,
        damage: None,
    };
    journal.end(ending).unwrap();
    drop(journal);
    let before = fs::read(&path).unwrap();

    let mut journal = Journal::open(path.clone(), ID).unwrap();
    assert!(journal.text(first_region(), |_| Ok("結果".into())).unwrap());
    journal.finish().unwrap();
    let mut other = ending;
    other.count = 2;
    assert!(journal.end(other).is_err());
    drop(journal);
    assert_eq!(fs::read(&path).unwrap(), before);
}

#[test]
fn mismatched_or_missing_replay_is_refused_without_touching_state() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("audio.rsm");
    fs::write(&path, b"foreign").unwrap();
    assert!(Journal::open(path.clone(), ID).is_err());
    assert_eq!(fs::read(&path).unwrap(), b"foreign");
    fs::remove_file(&path).unwrap();
    let mut journal = Journal::open(path.clone(), ID).unwrap();
    journal.text(first_region(), |_| Ok(String::new())).unwrap();
    drop(journal);
    let expected = fs::read(&path).unwrap();

    assert!(Journal::open(path.clone(), [0; 32]).is_err());
    let mut journal = Journal::open(path.clone(), ID).unwrap();
    assert!(journal.finish().is_err(), "missing region was accepted");
    drop(journal);
    for mutation in 0..3 {
        let mut journal = Journal::open(path.clone(), ID).unwrap();
        let mut region = first_region();
        match mutation {
            0 => region.span = Span::new(SamplePos::new(1), SamplePos::new(2)).unwrap(),
            1 => region.pushed = SamplePos::new(2),
            _ => journal.pushed(&[0.1]),
        }
        assert!(
            journal
                .text(region, |_| panic!("mismatch ran ASR"))
                .is_err()
        );
    }
    assert_eq!(fs::read(path).unwrap(), expected);
}

#[test]
fn an_occupied_output_survives_and_retry_rebuilds_staging() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("audio.rsm");
    let output = dir.path().join("audio.txt");
    let mut journal = Journal::open(path.clone(), ID).unwrap();
    journal.text(first_region(), |_| Ok("復旧".into())).unwrap();
    fs::write(&output, b"existing").unwrap();
    assert_eq!(
        journal
            .publish(&output, Retention::Remove)
            .unwrap_err()
            .kind(),
        io::ErrorKind::AlreadyExists
    );
    assert_eq!(fs::read(&output).unwrap(), b"existing");
    fs::remove_file(&output).unwrap();

    let mut journal = Journal::open(path.clone(), ID).unwrap();
    assert!(
        journal
            .text(first_region(), |_| panic!("publish retry ran ASR"))
            .unwrap()
    );
    journal.finish().unwrap();
    journal.publish(&output, Retention::Remove).unwrap();
    assert_eq!(fs::read_to_string(output).unwrap(), "復旧\n");
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
}

#[test]
fn a_complete_frame_left_by_failed_sync_is_synced_on_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("audio.rsm");
    let mut journal = Journal::open(path.clone(), ID).unwrap();
    let error = journal
        .append(&boundary(), "残った結果", |_| {
            Err(io::Error::other("flush failed"))
        })
        .unwrap_err();
    assert_eq!(error.to_string(), "flush failed");
    drop(journal);

    let mut journal = Journal::open(path, ID).unwrap();
    assert!(
        journal
            .text(first_region(), |_| panic!("complete frame ran ASR"))
            .unwrap()
    );
    journal.finish().unwrap();
    let output = dir.path().join("audio.txt");
    journal.publish(&output, Retention::Remove).unwrap();
    assert_eq!(fs::read_to_string(output).unwrap(), "残った結果\n");
}

#[test]
fn discarding_state_removes_only_the_journal() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("audio.rsm");
    let beside = dir.path().join("audio.txt.part");
    fs::write(&beside, b"kept").unwrap();
    let journal = Journal::open(path.clone(), ID).unwrap();
    journal.discard().unwrap();
    assert!(!path.exists());
    assert_eq!(fs::read(&beside).unwrap(), b"kept");

    let journal = Journal::open(path.clone(), ID).unwrap();
    drop(journal);
    assert!(path.exists());
}

#[cfg(all(windows, not(miri)))]
#[test]
fn discarding_deletes_the_verified_handle_not_a_replacement_at_the_same_path() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("audio.rsm");
    let moved = dir.path().join("moved.rsm");
    let journal = Journal::open(path.clone(), ID).unwrap();
    fs::rename(&path, &moved).unwrap();
    let mut replacement = Journal::open(path.clone(), ID).unwrap();
    assert!(
        replacement
            .text(region_at(0), |_| Ok("新しい".into()))
            .unwrap()
    );
    let read_locked = |journal: &mut Journal| {
        journal.file.seek(SeekFrom::Start(0)).unwrap();
        let mut bytes = Vec::new();
        journal.file.read_to_end(&mut bytes).unwrap();
        bytes
    };
    let replacement_bytes = read_locked(&mut replacement);

    journal.discard().unwrap();
    assert!(
        !moved.exists(),
        "the verified handle's file was not removed"
    );
    assert!(
        path.exists(),
        "a newer file at the journal path was removed"
    );
    assert_eq!(read_locked(&mut replacement), replacement_bytes);
    drop(replacement);
}

#[test]
fn a_directory_at_the_journal_path_is_unusable_and_missing_is_absent() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("audio.rsm");
    let output = dir.path().join("audio.txt");
    fs::create_dir(&path).unwrap();
    assert!(matches!(
        discard_matching(&path, Key::from(ID)),
        Err(StateError::Unusable(_))
    ));
    assert!(matches!(
        settle(&path, ID, &output, Retention::Remove, None),
        Err(StateError::Unusable(_))
    ));
    let missing = dir.path().join("missing.rsm");
    assert!(discard_matching(&missing, Key::from(ID)).is_ok());
    assert!(matches!(
        settle(&missing, ID, &output, Retention::Remove, None),
        Ok(SettleOutcome::NotReady)
    ));
}

#[test]
fn a_stopped_settle_replay_keeps_the_journal_and_stage_until_retry() {
    struct RecordingObserver {
        stop_at_ready: bool,
        stop_on_region: Option<usize>,
        stopped: Cell<bool>,
        ready: Cell<bool>,
        regions: Cell<usize>,
        turns: Cell<usize>,
        replaying: Cell<bool>,
    }

    impl RecordingObserver {
        fn new(stop_at_ready: bool, stop_on_region: Option<usize>) -> Self {
            Self {
                stop_at_ready,
                stop_on_region,
                stopped: Cell::new(false),
                ready: Cell::new(false),
                regions: Cell::new(0),
                turns: Cell::new(0),
                replaying: Cell::new(false),
            }
        }
    }

    impl StreamObserver for RecordingObserver {
        fn ready(&self) {
            self.ready.set(true);
            if self.stop_at_ready {
                self.stopped.set(true);
            }
        }

        fn region_heard(&self, _span: Span, _heard: Recognition) {
            let count = self.regions.get() + 1;
            self.regions.set(count);
            if self.stop_on_region == Some(count) {
                self.stopped.set(true);
            }
        }

        fn turns_settled(&self, _turns: Vec<Turn>, _watermark: SamplePos) {
            self.turns.set(self.turns.get() + 1);
        }

        fn set_replaying(&self, replayed: bool) {
            self.replaying.set(replayed);
        }

        fn stopped(&self) -> bool {
            self.stopped.get()
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("audio.rsm");
    let output = dir.path().join("audio.txt");
    fs::write(&path, completed_journal()).unwrap();
    fs::write(&output, expected_transcript()).unwrap();
    let stage = {
        let journal = Journal::open(path.clone(), ID).unwrap();
        journal.stage_path(&output)
    };
    fs::write(&stage, b"staged").unwrap();

    let at_ready = RecordingObserver::new(true, None);
    assert!(matches!(
        settle(&path, ID, &output, Retention::Remove, Some(&at_ready)).unwrap(),
        SettleOutcome::Stopped(_)
    ));
    assert!(at_ready.ready.get());
    assert_eq!(at_ready.regions.get(), 0);
    assert!(path.exists(), "a stopped settle removed the journal");
    assert_eq!(fs::read(&stage).unwrap(), b"staged");

    let on_region = RecordingObserver::new(false, Some(1));
    assert!(matches!(
        settle(&path, ID, &output, Retention::Remove, Some(&on_region)).unwrap(),
        SettleOutcome::Stopped(_)
    ));
    assert_eq!(on_region.regions.get(), 1);
    assert_eq!(on_region.turns.get(), 0);
    assert!(!on_region.replaying.get());
    assert!(path.exists(), "a stopped settle removed the journal");
    assert_eq!(fs::read(&stage).unwrap(), b"staged");
    assert_eq!(fs::read(&output).unwrap(), expected_transcript());

    let healthy = RecordingObserver::new(false, None);
    let SettleOutcome::Settled(ending, count) =
        settle(&path, ID, &output, Retention::Remove, Some(&healthy)).unwrap()
    else {
        panic!("the healthy retry did not settle");
    };
    assert_eq!((ending.count, count), (2, 2));
    assert!(healthy.ready.get());
    assert_eq!(healthy.regions.get(), 2);
    assert_eq!(healthy.turns.get(), 1);
    assert!(!healthy.replaying.get());
    assert!(!path.exists(), "the settled journal stayed behind");
    assert!(!stage.exists(), "the staging file stayed behind");
    assert_eq!(fs::read(&output).unwrap(), expected_transcript());
}

#[test]
#[ignore = "measures local storage and decoder replay"]
fn measure_recovery_and_sync() {
    for (seconds, saved) in [(12, 3), (12, 9), (90, 30), (90, 75)] {
        let dir = tempfile::tempdir().unwrap();
        let input = dir.path().join("audio.wav");
        wav(&input, seconds);
        let state = dir.path().join("audio.rsm");
        let mut journal = Journal::open(state.clone(), ID).unwrap();
        let calls = Cell::new(0);
        let full_started = Instant::now();
        let full = drive(&input, &mut journal, &calls, &mut |_, _| {}).unwrap();
        let full_elapsed = full_started.elapsed();
        assert_eq!(calls.get(), seconds as usize + 1);
        let expected = records(&mut journal);

        journal.file.seek(SeekFrom::Start(HEADER_LEN)).unwrap();
        for _ in 0..saved {
            assert!(matches!(journal.read_frame().unwrap(), Frame::Record(_)));
        }
        let saved_bytes = journal.file.stream_position().unwrap();
        journal.file.set_len(saved_bytes).unwrap();
        drop(journal);

        let start = Instant::now();
        let mut journal = Journal::open(state, ID).unwrap();
        let mut replay = None;
        calls.set(0);
        let recovered = drive(&input, &mut journal, &calls, &mut |pushed, _| {
            if pushed.index() >= saved * SECOND && replay.is_none() {
                replay = Some(start.elapsed());
                assert_eq!(calls.get(), 0);
            }
        })
        .unwrap();
        let elapsed = start.elapsed();
        assert_eq!(calls.get(), seconds as usize + 1 - saved as usize);
        assert_eq!(records(&mut journal), expected);
        assert_eq!(full.count, recovered.count);
        eprintln!(
            "audio={seconds}s saved={saved} bytes={saved_bytes} replay={:?} full={full_elapsed:?} recovered={elapsed:?} rerun_ASR={}",
            replay.unwrap(),
            calls.get()
        );
    }

    for count in [10, 100, 500] {
        let dir = tempfile::tempdir().unwrap();
        let mut journal = Journal::open(dir.path().join("sync.rsm"), ID).unwrap();
        let mut sync_time = Duration::ZERO;
        let started = Instant::now();
        for ordinal in 0..count {
            let mut record = boundary();
            record.ordinal = ordinal;
            journal
                .append(&record, "同期の測定", |file| {
                    let time = Instant::now();
                    let result = file.sync_all();
                    sync_time += time.elapsed();
                    result
                })
                .unwrap();
        }
        let elapsed = started.elapsed();
        assert_eq!(records(&mut journal).len(), count as usize);
        eprintln!(
            "records={count} bytes={} sync={sync_time:?} append={elapsed:?}",
            journal.file.metadata().unwrap().len()
        );
    }
}

#[test]
#[ignore = "uses UMAYADO_DLL, UMAYADO_ASR, UMAYADO_VAD and UMAYADO_MEDIA"]
fn real_opus_recovery_reuses_recognition_and_preserves_bytes() {
    use crate::engine::{Engine, Model, Task};
    use crate::pipeline::{recognise_timed_cancellable, run_with};

    let asset = |name| PathBuf::from(std::env::var_os(name).expect(name));
    let engine = Engine::load_from(&asset("UMAYADO_DLL")).unwrap();
    let threads = Engine::worker_threads();
    let asr = Model::load(&engine, &asset("UMAYADO_ASR"), Task::Recognition, threads).unwrap();
    let vad = Model::load(&engine, &asset("UMAYADO_VAD"), Task::Detection, threads).unwrap();
    let media = asset("UMAYADO_MEDIA").join("a.opus");
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path().join("audio.rsm");
    let calls = Cell::new(0);
    let pass = |journal: &mut Journal| {
        let mut source = AudioSource::open(&media).unwrap();
        let mut resume = Resume {
            journal,
            observer: None,
            cancel: None,
            recognise: |region: &Region<'_>| {
                calls.set(calls.get() + 1);
                recognise_timed_cancellable(&asr, region, None)
            },
        };
        run_with(&mut source, &vad, &mut resume, &mut |_, _| {}).unwrap()
    };

    let mut journal = Journal::open(state.clone(), ID).unwrap();
    let baseline = pass(&mut journal);
    let expected = records(&mut journal);
    assert!(expected.len() > 1);
    assert_eq!(calls.get(), expected.len());
    let baseline_output = dir.path().join("control.txt");
    journal
        .publish(&baseline_output, Retention::Remove)
        .unwrap();

    let mut journal = Journal::open(state.clone(), ID).unwrap();
    journal
        .append(&expected[0].boundary, expected[0].text(), File::sync_all)
        .unwrap();
    drop(journal);
    calls.set(0);
    let mut journal = Journal::open(state, ID).unwrap();
    let recovered = pass(&mut journal);
    assert_eq!(calls.get(), expected.len() - 1);
    assert_eq!(records(&mut journal), expected);
    assert_eq!(recovered.count, baseline.count);
    assert_eq!(recovered.length, baseline.length);
    assert_eq!(recovered.damage, baseline.damage);
    let output = dir.path().join("audio.txt");
    journal.publish(&output, Retention::Remove).unwrap();
    assert_eq!(
        fs::read(output).unwrap(),
        fs::read(baseline_output).unwrap()
    );
}

#[test]
fn dropping_a_journal_releases_its_lock_even_while_a_cloned_handle_exists() {
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path().join("cloned.rsm");
    let journal = Journal::open(state.clone(), ID).unwrap();
    let duplicated = journal.file.try_clone().unwrap();
    assert!(matches!(
        Journal::open(state.clone(), ID),
        Err(StateError::Busy)
    ));
    drop(journal);
    let reopened = Journal::open(state, ID);
    drop(duplicated);
    reopened.expect("dropping a journal must release its file lock immediately");
}

fn model_text(bytes: &mut Vec<u8>, text: &str) {
    bytes.extend((text.len() as u64).to_le_bytes());
    bytes.extend(text.as_bytes());
}

fn put_model(folder: &Path, file: &str, name: &str, task: &str, file_type: u32) {
    let mut bytes = b"GGUF\x03\0\0\0".to_vec();
    bytes.extend(0_u64.to_le_bytes());
    bytes.extend(5_u64.to_le_bytes());
    for (key, value) in [
        ("general.organization", "org"),
        ("general.name", name),
        ("general.version", "v1"),
        ("speech.task", task),
    ] {
        model_text(&mut bytes, key);
        bytes.extend(8_u32.to_le_bytes());
        model_text(&mut bytes, value);
    }
    model_text(&mut bytes, "general.file_type");
    bytes.extend(4_u32.to_le_bytes());
    bytes.extend(file_type.to_le_bytes());
    fs::write(folder.join(file), bytes).unwrap();
}

#[test]
fn an_unfinished_job_resumes_only_with_the_same_contents() {
    use crate::engine::Task;
    use crate::models::{Catalog, Selector};

    let models = tempfile::tempdir().unwrap();
    put_model(models.path(), "a.gguf", "asr", "recognition", 7);
    put_model(models.path(), "b.gguf", "asr2", "recognition", 7);
    put_model(models.path(), "v.gguf", "vad", "detection", 0);
    put_model(models.path(), "v2.gguf", "vad2", "detection", 0);
    let job = tempfile::tempdir().unwrap();
    let output = job.path().join("out.txt");
    let state = job.path().join("out.txt.rsm");
    let open = |asr: &str, vad: &str| {
        let content = |name: &str, task| {
            Catalog::scan(models.path())
                .unwrap()
                .pin(&Selector::parse(name).unwrap(), task)
                .unwrap()
                .content()
        };
        let asr = content(asr, Task::Recognition);
        let vad = content(vad, Task::Detection);
        let files = [[0; 32], asr.bytes(), vad.bytes(), [0; 32], [0; 32]];
        Journal::open(
            state.clone(),
            crate::resume::identity(&output, files, 1).unwrap(),
        )
        .map(drop)
    };

    open("asr", "vad").unwrap();
    let saved = fs::read(&state).unwrap();
    for (asr, vad) in [("asr2", "vad"), ("asr", "vad2")] {
        assert!(matches!(open(asr, vad), Err(StateError::Unusable(_))));
        assert_eq!(fs::read(&state).unwrap(), saved);
    }
    fs::create_dir(models.path().join("moved")).unwrap();
    fs::rename(
        models.path().join("a.gguf"),
        models.path().join("moved/renamed.gguf"),
    )
    .unwrap();
    open("asr", "vad").unwrap();
    assert_eq!(fs::read(&state).unwrap(), saved);
}

fn proptest_config() -> Config {
    Config {
        cases: 128,
        failure_persistence: None,
        ..Config::default()
    }
}

fn completed_journal() -> &'static [u8] {
    static BYTES: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();
    BYTES.get_or_init(|| {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("audio.rsm");
        let mut journal = Journal::open(path.clone(), ID).unwrap();
        assert!(journal.text(first_region(), |_| Ok("前".into())).unwrap());
        assert!(journal.text(region_at(1), |_| Ok("後".into())).unwrap());
        let turns = [Settled {
            ordinal: 0,
            turn: Turn {
                span: Span::new(SamplePos::new(1), SamplePos::new(2)).unwrap(),
                speaker: 0,
            },
        }];
        journal.replay_or_append_turns(&turns).unwrap();
        journal
            .end(Ending {
                count: 2,
                length: SamplePos::new(100),
                max_window_samples: 0,
                damage: None,
            })
            .unwrap();
        drop(journal);
        fs::read(&path).unwrap()
    })
}

fn expected_transcript() -> &'static [u8] {
    "前\n後\n".as_bytes()
}

#[test]
fn the_fuzz_base_journal_settles_when_untouched() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("audio.rsm");
    let output = dir.path().join("audio.txt");
    fs::write(&path, completed_journal()).unwrap();
    fs::write(&output, expected_transcript()).unwrap();
    let settled = settle(&path, ID, &output, Retention::Remove, None).unwrap();
    assert!(matches!(settled, SettleOutcome::Settled(..)));
    assert!(!path.exists());
    assert_eq!(fs::read(&output).unwrap(), expected_transcript());
}

proptest! {
    #![proptest_config(proptest_config())]

    #[test]
    fn arbitrary_boundary_fields_decode_exactly_when_the_span_is_valid(
        bytes in proptest::collection::vec(any::<u8>(), RECORD_FIELDS..=RECORD_FIELDS),
    ) {
        let bytes: [u8; RECORD_FIELDS] = bytes.try_into().unwrap();
        let field = |offset: usize| {
            u64::from_le_bytes(std::array::from_fn(|i| bytes[offset + i]))
        };
        let (start, end, pushed) = (field(8), field(16), field(24));
        let decoded = Boundary::decode(bytes);
        prop_assert_eq!(decoded.is_some(), start < end && end <= pushed);
        if let Some(boundary) = decoded {
            prop_assert_eq!(boundary.ordinal, field(0));
            prop_assert_eq!(boundary.span.start().index(), start);
            prop_assert_eq!(boundary.span.end().index(), end);
            prop_assert_eq!(boundary.pushed.index(), pushed);
            prop_assert_eq!(boundary.audio, std::array::from_fn(|i| bytes[32 + i]));
        }
    }

    #[test]
    fn arbitrary_turn_fields_decode_exactly_when_the_span_is_nonempty(
        bytes in proptest::collection::vec(any::<u8>(), TURN_FIELDS..=TURN_FIELDS),
    ) {
        let bytes: [u8; TURN_FIELDS] = bytes.try_into().unwrap();
        let field = |offset: usize| {
            u64::from_le_bytes(std::array::from_fn(|i| bytes[offset + i]))
        };
        let (ordinal, start, end) = (field(0), field(8), field(16));
        let speaker = u32::from_le_bytes(std::array::from_fn(|i| bytes[24 + i]));
        let decoded = Settled::decode(bytes);
        prop_assert_eq!(decoded.is_some(), start < end);
        if let Some(settled) = decoded {
            prop_assert_eq!(settled.ordinal, ordinal);
            prop_assert_eq!(settled.turn.span.start().index(), start);
            prop_assert_eq!(settled.turn.span.end().index(), end);
            prop_assert_eq!(settled.turn.speaker, speaker);
        }
    }

    #[test]
    fn frame_kind_tags_match_the_wire_format_and_unknown_tags_have_no_kind(tag in any::<u32>()) {
        const WIRE: [(Kind, u32); 3] = [
            (Kind::Text, 0x0000_0000),
            (Kind::Timed, 0x5A5A_5A5A),
            (Kind::Turns, 0xA5A5_A5A5),
        ];
        for (index, (kind, literal)) in WIRE.iter().enumerate() {
            prop_assert!(Kind::read(*literal) == Some(*kind));
            prop_assert_eq!((*kind).tag(), *literal);
            for (other_kind, other_literal) in WIRE[index + 1..].iter() {
                prop_assert!(kind != other_kind);
                prop_assert!(literal != other_literal);
            }
        }
        let known = WIRE.iter().any(|(_, literal)| *literal == tag);
        let kind = Kind::read(tag);
        prop_assert_eq!(kind.is_some(), known);
        if let Some(kind) = kind {
            let expected = WIRE.iter().find(|(_, literal)| *literal == tag);
            prop_assert!(expected.is_some_and(|(expected, _)| *expected == kind));
        }
    }

    #[test]
    fn a_corrupted_journal_body_is_never_settled(
        mutations in proptest::collection::vec((0_usize..4096, 1_u8..=255), 1..5),
    ) {
        let base = completed_journal();
        let body_len = base.len() - HEADER_LEN as usize;
        let mut corrupted = base.to_vec();
        for (position, xor) in mutations {
            let index = HEADER_LEN as usize + position % body_len;
            corrupted[index] ^= xor;
        }
        if corrupted.as_slice() == base {
            corrupted[HEADER_LEN as usize] ^= 1;
        }
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("audio.rsm");
        let output = dir.path().join("audio.txt");
        fs::write(&path, &corrupted).unwrap();
        fs::write(&output, expected_transcript()).unwrap();

        let mut journal = Journal::open(path.clone(), ID).unwrap();
        let ending = journal.scan_ending();
        prop_assert!(
            !matches!(ending, Ok(Some(_))),
            "corrupted journal was accepted as finished: {ending:?}"
        );
        drop(journal);

        let mut journal = Journal::open(path.clone(), ID).unwrap();
        let lines = journal.final_line_count();
        prop_assert!(lines.is_err(), "corrupted journal rendered {lines:?} lines");
        drop(journal);

        let settled = settle(&path, ID, &output, Retention::Remove, None);
        prop_assert!(
            !matches!(settled, Ok(SettleOutcome::Settled(..))),
            "corrupted journal settled: {settled:?}"
        );

        let mut journal = Journal::open(path.clone(), ID).unwrap();
        let _ = journal.saved_turns();
        drop(journal);

        let mut journal = Journal::open(path.clone(), ID).unwrap();
        let _ = journal.finish();
        drop(journal);
    }

    #[test]
    fn a_truncated_journal_is_never_settled(cut in 0_usize..4096) {
        let base = completed_journal();
        let length = cut % base.len();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("audio.rsm");
        let output = dir.path().join("audio.txt");
        fs::write(&path, &base[..length]).unwrap();
        fs::write(&output, expected_transcript()).unwrap();
        if length < HEADER_LEN as usize {
            prop_assert!(matches!(
                Journal::open(path.clone(), ID),
                Err(StateError::Unusable(_))
            ));
        } else {
            let mut journal = Journal::open(path.clone(), ID).unwrap();
            let ending = journal.scan_ending();
            prop_assert!(
                matches!(ending, Ok(None)),
                "truncated journal cut at {length} gave {ending:?}"
            );
            drop(journal);
        }
        let settled = settle(&path, ID, &output, Retention::Remove, None);
        if length < HEADER_LEN as usize {
            prop_assert!(
                matches!(settled, Err(StateError::Unusable(_))),
                "truncated header cut at {length}: {settled:?}"
            );
        } else {
            prop_assert!(
                matches!(settled, Ok(SettleOutcome::NotReady)),
                "truncated journal cut at {length}: {settled:?}"
            );
        }
    }

    #[test]
    fn arbitrary_journal_body_bytes_are_never_settled(
        body in proptest::collection::vec(any::<u8>(), 0..256),
    ) {
        let base = completed_journal();
        let mut bytes = base[..HEADER_LEN as usize].to_vec();
        bytes.extend_from_slice(&body);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("audio.rsm");
        let output = dir.path().join("audio.txt");
        fs::write(&path, &bytes).unwrap();
        fs::write(&output, expected_transcript()).unwrap();

        let mut journal = Journal::open(path.clone(), ID).unwrap();
        let ending = journal.scan_ending();
        prop_assert!(
            !matches!(ending, Ok(Some(_))),
            "arbitrary journal body was accepted as finished: {ending:?}"
        );
        drop(journal);

        let mut journal = Journal::open(path.clone(), ID).unwrap();
        let _ = journal.final_line_count();
        drop(journal);

        let settled = settle(&path, ID, &output, Retention::Remove, None);
        prop_assert!(
            !matches!(settled, Ok(SettleOutcome::Settled(..))),
            "arbitrary journal body settled: {settled:?}"
        );

        let mut journal = Journal::open(path.clone(), ID).unwrap();
        let _ = journal.finish();
        drop(journal);
    }
}

#[test]
fn identity_mixes_only_nonempty_canonical_vocabulary() {
    use umayado_ui_model::vocabulary::Vocabulary;

    let dir = tempfile::tempdir().unwrap();
    let output = dir.path().join("audio.txt");
    let files = [[1_u8; 32]; 5];
    let plain = crate::resume::identity(&output, files, 1).unwrap();
    assert_eq!(
        crate::resume::identity_with_vocabulary(&output, files, 1, Some(&Vocabulary::new()),)
            .unwrap(),
        plain
    );
    let one = Vocabulary::decode("Wi-Fi\n光の玉=ヒカリノタマ,ヒカリ").unwrap();
    let reordered = Vocabulary::decode("光の玉=ヒカリ,ヒカリノタマ\nWi-Fi").unwrap();
    let with_one = crate::resume::identity_with_vocabulary(&output, files, 1, Some(&one)).unwrap();
    let with_reordered =
        crate::resume::identity_with_vocabulary(&output, files, 1, Some(&reordered)).unwrap();
    assert_ne!(with_one, plain);
    assert_ne!(with_one, with_reordered);
    let changed = Vocabulary::decode("Wi-Fi\n光の玉=ヒカリノタマ").unwrap();
    assert_ne!(
        with_one,
        crate::resume::identity_with_vocabulary(&output, files, 1, Some(&changed)).unwrap()
    );
    let lower = Vocabulary::decode("wi-fi\n光の玉=ヒカリノタマ,ヒカリ").unwrap();
    assert_ne!(
        with_one,
        crate::resume::identity_with_vocabulary(&output, files, 1, Some(&lower)).unwrap()
    );
}
