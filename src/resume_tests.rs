#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::cell::Cell;
use std::process::Command;
use std::time::{Duration, Instant};

use super::*;
use crate::decode::AudioSource;
use crate::engine::EngineError;
use crate::pipeline::{Detector, Transcript, run_detected};

const ID: Hash = [42; 32];

fn wav(path: &Path, seconds: u32) {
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
    let levels = [8000_i16, 0, 8000, -4000];
    for i in 0..=seconds as usize {
        let frames = if i == seconds as usize {
            rate / 4
        } else {
            rate
        };
        out.write_all(
            &levels[i % levels.len()]
                .to_le_bytes()
                .repeat(frames as usize),
        )
        .unwrap();
    }
    out.flush().unwrap();
}

const SECOND: u64 = 16_000;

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

fn drive(
    input: &Path,
    journal: &mut Journal,
    calls: &Cell<usize>,
    progress: &mut dyn FnMut(SamplePos, Option<SamplePos>),
) -> Result<Transcript, PipelineError> {
    let mut source = AudioSource::open(input).unwrap();
    let mut resume = Resume {
        journal,
        recognise: |samples: &[f32]| {
            calls.set(calls.get() + 1);
            let sample = samples[samples.len() / 2];
            let text = if sample.abs() < 0.01 {
                " \n"
            } else if sample > 0.0 {
                "同じ\r\n発話"
            } else {
                "別の発話"
            };
            Ok(text.to_owned())
        },
    };
    run_detected(&mut source, Periodic::default(), &mut resume, progress)
}

fn records(journal: &mut Journal) -> Vec<Record> {
    journal.file.seek(SeekFrom::Start(HEADER_LEN)).unwrap();
    let mut records = Vec::new();
    while let Frame::Record(record) = journal.read_frame().unwrap() {
        records.push(record);
    }
    assert_eq!(
        journal.file.stream_position().unwrap(),
        journal.file.metadata().unwrap().len()
    );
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
    let mut journal = Journal::open(dir.join("interrupted.resume"), ID).unwrap();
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
    let competing = Journal::open(dir.join("interrupted.resume"), ID);
    child.kill().unwrap();
    assert!(!child.wait().unwrap().success());
    assert!(competing.is_err(), "a second writer acquired the journal");
    // Windows can signal process exit before releasing byte-range locks.
    let until = Instant::now() + Duration::from_secs(5);
    loop {
        match Journal::open(dir.join("interrupted.resume"), ID) {
            Ok(_) => break,
            Err(error)
                if error.raw_os_error() == fs2::lock_contended_error().raw_os_error()
                    && Instant::now() < until =>
            {
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(error) => panic!("journal stayed unavailable after process exit: {error}"),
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
    let state = dir.path().join("interrupted.resume");
    let mut control = Journal::open(dir.path().join("control.resume"), ID).unwrap();
    let calls = Cell::new(0);
    let baseline = drive(&input, &mut control, &calls, &mut |_, _| {}).unwrap();
    let expected = records(&mut control);
    assert_eq!(calls.get(), 7);
    assert_eq!(expected[0].text, expected[2].text);
    assert_eq!(expected[1].text, " \n");
    assert_eq!(expected[6].boundary.span.start().index(), 97_000);
    let control_output = dir.path().join("control.txt");
    control.publish(&control_output).unwrap();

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
    journal.publish(&output).unwrap();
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

#[test]
fn every_incomplete_frame_can_be_replaced_but_corruption_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("audio.resume");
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
    *corrupt.last_mut().unwrap() ^= 1;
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
fn mismatched_or_missing_replay_is_refused_without_touching_state() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("audio.resume");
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
    let path = dir.path().join("audio.resume");
    let output = dir.path().join("audio.txt");
    let mut journal = Journal::open(path.clone(), ID).unwrap();
    journal.text(first_region(), |_| Ok("復旧".into())).unwrap();
    fs::write(&output, b"existing").unwrap();
    assert_eq!(
        journal.publish(&output).unwrap_err().kind(),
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
    journal.publish(&output).unwrap();
    assert_eq!(fs::read_to_string(output).unwrap(), "復旧\n");
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
}

#[test]
fn a_complete_frame_left_by_failed_sync_is_synced_on_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("audio.resume");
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
    journal.publish(&output).unwrap();
    assert_eq!(fs::read_to_string(output).unwrap(), "残った結果\n");
}

#[test]
#[ignore = "measures local storage and decoder replay"]
fn measure_recovery_and_sync() {
    for (seconds, saved) in [(12, 3), (12, 9), (90, 30), (90, 75)] {
        let dir = tempfile::tempdir().unwrap();
        let input = dir.path().join("audio.wav");
        wav(&input, seconds);
        let state = dir.path().join("audio.resume");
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
        let mut journal = Journal::open(dir.path().join("sync.resume"), ID).unwrap();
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
    use crate::pipeline::{recognise, run_with};

    let asset = |name| PathBuf::from(std::env::var_os(name).expect(name));
    let engine = Engine::load_from(&asset("UMAYADO_DLL")).unwrap();
    let threads = Engine::worker_threads();
    let asr = Model::load(&engine, &asset("UMAYADO_ASR"), Task::Recognition, threads).unwrap();
    let vad = Model::load(&engine, &asset("UMAYADO_VAD"), Task::Detection, threads).unwrap();
    let media = asset("UMAYADO_MEDIA").join("a.opus");
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path().join("audio.resume");
    let calls = Cell::new(0);
    let pass = |journal: &mut Journal| {
        let mut source = AudioSource::open(&media).unwrap();
        let mut resume = Resume {
            journal,
            recognise: |samples: &[f32]| {
                calls.set(calls.get() + 1);
                recognise(&asr, samples)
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
    journal.publish(&baseline_output).unwrap();

    // Recreate the exact prefix that would remain after the first sync.
    let mut journal = Journal::open(state.clone(), ID).unwrap();
    journal
        .append(&expected[0].boundary, &expected[0].text, File::sync_all)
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
    journal.publish(&output).unwrap();
    assert_eq!(
        fs::read(output).unwrap(),
        fs::read(baseline_output).unwrap()
    );
}
