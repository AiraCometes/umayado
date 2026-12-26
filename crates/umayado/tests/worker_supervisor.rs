#![cfg(windows)]

use std::path::Path;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use umayado::supervisor::WorkerSupervisor;
use umayado_ui_model::protocol::{
    HostCommand, JobPath, JobSpec, JournalPlace, ModelChoice, ModelSelection, WorkerEvent,
};

const WAIT: Duration = Duration::from_secs(30);
const STOP: Duration = Duration::from_secs(5);

fn missing_job(directory: &Path) -> JobSpec {
    let path = |name: &str| JobPath::from(directory.join(name).to_string_lossy().into_owned());
    let model = ModelChoice::File(path("missing-model.gguf"));
    JobSpec {
        input: path("missing-recording.wav"),
        output: path("missing-output.txt"),
        models: ModelSelection {
            asr: model.clone(),
            vad: model,
            diarization: None,
        },
        threads: u32::try_from(umayado::engine::Engine::worker_threads())
            .ok()
            .and_then(std::num::NonZeroU32::new)
            .unwrap_or(std::num::NonZeroU32::MIN),
        journal: JournalPlace::BesideOutput,
    }
}

#[test]
fn a_refused_start_is_reported_and_the_worker_exits_cleanly()
-> Result<(), Box<dyn std::error::Error>> {
    let directory = tempfile::tempdir()?;
    let (event_tx, event_rx) = mpsc::channel();
    let (exit_tx, exit_rx) = mpsc::channel();
    let supervisor = WorkerSupervisor::spawn(
        Path::new(env!("CARGO_BIN_EXE_umayado")),
        move |event| {
            let _ = event_tx.send(event);
        },
        move |code| {
            let _ = exit_tx.send(code);
        },
    )?;

    supervisor.send(&HostCommand::Start(Box::new(missing_job(directory.path()))))?;
    let event = event_rx.recv_timeout(WAIT)?;
    assert!(
        matches!(&event, WorkerEvent::Refused(_)),
        "expected Refused, got {event:?}"
    );
    if let WorkerEvent::Refused(reason) = &event {
        assert!(reason.contains("入力ファイルが見つかりません"), "{reason}");
    }
    let code = exit_rx.recv_timeout(WAIT)?;
    assert_eq!(code, Some(0));
    Ok(())
}

#[test]
fn force_kill_terminates_the_worker_and_reports_exit() -> Result<(), Box<dyn std::error::Error>> {
    let (exit_tx, exit_rx) = mpsc::channel();
    let supervisor = WorkerSupervisor::spawn(
        Path::new(env!("CARGO_BIN_EXE_umayado")),
        |_| {},
        move |code| {
            let _ = exit_tx.send(code);
        },
    )?;

    let started = Instant::now();
    supervisor.force_kill()?;
    let code = exit_rx.recv_timeout(STOP)?;
    assert!(
        started.elapsed() < STOP,
        "worker took {:?} to stop",
        started.elapsed()
    );
    assert_eq!(code, Some(0xDEAD));
    Ok(())
}

#[test]
fn dropping_the_supervisor_kills_the_worker_without_commands()
-> Result<(), Box<dyn std::error::Error>> {
    let (exit_tx, exit_rx) = mpsc::channel();
    let supervisor = WorkerSupervisor::spawn(
        Path::new(env!("CARGO_BIN_EXE_umayado")),
        |_| {},
        move |code| {
            let _ = exit_tx.send(code);
        },
    )?;

    let dropped = Instant::now();
    drop(supervisor);
    let code = exit_rx.recv_timeout(STOP)?;
    assert!(
        dropped.elapsed() < STOP,
        "worker took {:?} to stop",
        dropped.elapsed()
    );
    assert!(code.is_some(), "worker exit code was unavailable");
    Ok(())
}
