use std::io;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};
use std::thread;
use std::time::{Duration, Instant};

use umayado::supervisor::WorkerSupervisor;
use umayado_core::SamplePos;
use umayado_ui_model::eta::Progress;
use umayado_ui_model::projection::SettledTurns;
use umayado_ui_model::protocol::{HostCommand, Summary, WorkerEvent};
use umayado_ui_model::session::UiAction;

use crate::demo_data;

pub(crate) type ActionSink = Arc<dyn Fn(UiAction) + Send + Sync>;

pub(crate) trait WorkerHost {
    fn spawn(&mut self, actions: ActionSink);
    fn send(&mut self, command: HostCommand);
    fn force_kill(&mut self);
}

const CANCEL_TIMEOUT: Duration = Duration::from_secs(5);

pub(crate) struct ProcessWorkerHost {
    program: PathBuf,
    actions: Option<ActionSink>,
    supervisor: Option<WorkerSupervisor>,
    output: Arc<Mutex<Option<PathBuf>>>,
    exited: Arc<AtomicBool>,
}

impl ProcessWorkerHost {
    pub(crate) fn new(program: impl Into<PathBuf>) -> Self {
        Self {
            program: program.into(),
            actions: None,
            supervisor: None,
            output: Arc::new(Mutex::new(None)),
            exited: Arc::new(AtomicBool::new(false)),
        }
    }

    fn arm_cancel_timeout(&self) {
        let Some(actions) = self.actions.as_ref().map(Arc::clone) else {
            return;
        };
        let fallback = Arc::clone(&actions);
        let exited = Arc::clone(&self.exited);
        let spawned = thread::Builder::new()
            .name("umayado-cancel-deadline".to_owned())
            .spawn(move || {
                thread::sleep(CANCEL_TIMEOUT);
                if !exited.load(Ordering::Acquire) {
                    actions(UiAction::CancelTimedOut);
                }
            });
        if spawned.is_err() && !self.exited.load(Ordering::Acquire) {
            fallback(UiAction::CancelTimedOut);
        }
    }
}

fn journal_exists(output: &Mutex<Option<PathBuf>>) -> bool {
    output
        .lock()
        .ok()
        .and_then(|path| path.clone())
        .is_some_and(|path| umayado::app::state_path(&path).exists())
}

fn report_spawn_failure(actions: &ActionSink, error: &io::Error, journal_exists: bool) {
    actions(UiAction::WorkerEvent(WorkerEvent::Refused(
        error.to_string(),
    )));
    actions(UiAction::WorkerExited {
        code: None,
        journal_exists,
    });
}

impl WorkerHost for ProcessWorkerHost {
    fn spawn(&mut self, actions: ActionSink) {
        self.supervisor = None;
        self.actions = Some(Arc::clone(&actions));

        let output = Arc::new(Mutex::new(None));
        self.output = Arc::clone(&output);
        let exited = Arc::new(AtomicBool::new(false));
        self.exited = Arc::clone(&exited);

        let event_actions = Arc::clone(&actions);
        let exit_actions = Arc::clone(&actions);
        let on_event = move |event| event_actions(UiAction::WorkerEvent(event));
        let on_exit = move |code| {
            if exited.swap(true, Ordering::AcqRel) {
                return;
            }
            exit_actions(UiAction::WorkerExited {
                code,
                journal_exists: journal_exists(&output),
            });
        };
        match WorkerSupervisor::spawn(&self.program, on_event, on_exit) {
            Ok(supervisor) => self.supervisor = Some(supervisor),
            Err(error) => {
                self.exited.store(true, Ordering::Release);
                let journal_exists = journal_exists(&self.output);
                report_spawn_failure(&actions, &error, journal_exists);
            }
        }
    }

    fn send(&mut self, command: HostCommand) {
        if let HostCommand::Start(spec) = &command
            && let Ok(mut output) = self.output.lock()
        {
            *output = Some(spec.output.as_path().to_path_buf());
        }
        let sent = match self.supervisor.as_ref() {
            Some(supervisor) => supervisor.send(&command),
            None => return,
        };
        if sent.is_err() {
            if let Some(supervisor) = self.supervisor.take() {
                let _ = supervisor.force_kill();
            }
            return;
        }
        if matches!(&command, HostCommand::Cancel) {
            self.arm_cancel_timeout();
        }
    }

    fn force_kill(&mut self) {
        if let Some(supervisor) = self.supervisor.as_ref() {
            let _ = supervisor.force_kill();
        }
    }
}

pub(crate) struct DemoWorkerHost {
    pending_sink: Option<ActionSink>,
    sender: Option<Sender<HostCommand>>,
    kill: Arc<AtomicBool>,
}

impl DemoWorkerHost {
    pub(crate) fn new() -> Self {
        Self {
            pending_sink: None,
            sender: None,
            kill: Arc::new(AtomicBool::new(false)),
        }
    }
}

impl WorkerHost for DemoWorkerHost {
    fn spawn(&mut self, actions: ActionSink) {
        self.kill = Arc::new(AtomicBool::new(false));
        self.pending_sink = Some(actions);
        self.sender = None;
    }

    fn send(&mut self, command: HostCommand) {
        if self.sender.is_none() {
            let Some(actions) = self.pending_sink.take() else {
                return;
            };
            let (sender, receiver) = channel();
            self.sender = Some(sender);
            let kill = Arc::clone(&self.kill);
            let fallback = Arc::clone(&actions);
            let spawned = thread::Builder::new()
                .name("umayado-demo-worker".to_owned())
                .spawn(move || run_demo_worker(command, receiver, kill, actions));
            if spawned.is_err() {
                fallback(UiAction::WorkerEvent(WorkerEvent::Refused(
                    "デモ用ワーカーを起動できませんでした。".to_owned(),
                )));
                fallback(UiAction::WorkerExited {
                    code: None,
                    journal_exists: false,
                });
            }
            return;
        }
        if let Some(sender) = &self.sender {
            let _ = sender.send(command);
        }
    }

    fn force_kill(&mut self) {
        self.kill.store(true, Ordering::Release);
    }
}

enum WaitOutcome {
    Elapsed,
    Command(HostCommand),
    Killed,
}

fn wait_for_command(
    receiver: &Receiver<HostCommand>,
    kill: &AtomicBool,
    interval: Duration,
) -> WaitOutcome {
    let deadline = Instant::now() + interval;
    loop {
        if kill.load(Ordering::Acquire) {
            return WaitOutcome::Killed;
        }
        match receiver.try_recv() {
            Ok(command) => return WaitOutcome::Command(command),
            Err(TryRecvError::Disconnected) => return WaitOutcome::Killed,
            Err(TryRecvError::Empty) => {}
        }
        let now = Instant::now();
        if now >= deadline {
            return WaitOutcome::Elapsed;
        }
        let remaining = deadline.duration_since(now).min(Duration::from_millis(8));
        thread::sleep(remaining);
    }
}

fn run_demo_worker(
    start: HostCommand,
    receiver: Receiver<HostCommand>,
    kill: Arc<AtomicBool>,
    sink: ActionSink,
) {
    let HostCommand::Start(spec) = start else {
        return;
    };
    let emit = |event: WorkerEvent| sink(UiAction::WorkerEvent(event));
    let exit = |code: Option<i32>, journal_exists: bool| {
        sink(UiAction::WorkerExited {
            code,
            journal_exists,
        });
    };

    let lower = spec.input.as_path().to_string_lossy().to_lowercase();
    if lower.contains("refuse") {
        emit(WorkerEvent::Refused(
            "音声ファイルを開けませんでした（デモ）。".to_owned(),
        ));
        exit(Some(0), false);
        return;
    }

    thread::sleep(Duration::from_millis(70));
    emit(WorkerEvent::Ready);

    let script = demo_data::live_script();
    let total = demo_data::live_total(&script);
    let ticks: u64 = 44;
    let mut next_region = 0usize;
    let mut next_settled = 0usize;

    for tick in 1..=ticks {
        match wait_for_command(&receiver, &kill, Duration::from_millis(140)) {
            WaitOutcome::Elapsed => {}
            WaitOutcome::Killed => {
                exit(None, false);
                return;
            }
            WaitOutcome::Command(command) => match command {
                HostCommand::Pause => {
                    emit(WorkerEvent::Paused);
                    exit(Some(0), true);
                    return;
                }
                HostCommand::Cancel => {
                    emit(WorkerEvent::Cancelled);
                    exit(Some(0), true);
                    return;
                }
                HostCommand::Start(_) => continue,
            },
        }

        let decoded = SamplePos::new(total.index().saturating_mul(tick) / ticks);
        emit(WorkerEvent::Progress(Progress {
            decoded,
            total: Some(total),
            replayed: false,
        }));
        while next_region < script.len() && script[next_region].span.end() <= decoded {
            emit(WorkerEvent::RegionHeard(demo_data::heard_region(
                next_region,
                &script,
            )));
            next_region += 1;
        }
        let settle_target = next_region.saturating_sub(2);
        if settle_target > next_settled {
            let mut turns = Vec::new();
            let mut watermark = SamplePos::ZERO;
            while next_settled < settle_target {
                turns.extend(demo_data::region_turns(next_settled, &script));
                watermark = script[next_settled].span.end();
                next_settled += 1;
            }
            emit(WorkerEvent::TurnsSettled(SettledTurns { turns, watermark }));
        }
    }

    while next_region < script.len() {
        emit(WorkerEvent::RegionHeard(demo_data::heard_region(
            next_region,
            &script,
        )));
        next_region += 1;
    }
    let mut turns = Vec::new();
    while next_settled < script.len() {
        turns.extend(demo_data::region_turns(next_settled, &script));
        next_settled += 1;
    }
    emit(WorkerEvent::TurnsSettled(SettledTurns {
        turns,
        watermark: total,
    }));
    emit(WorkerEvent::Progress(Progress {
        decoded: total,
        total: Some(total),
        replayed: false,
    }));
    emit(WorkerEvent::Finished(Summary {
        lines: script.len() as u64,
        length: total,
        skipped: None,
    }));
    if let WaitOutcome::Command(HostCommand::Cancel) =
        wait_for_command(&receiver, &kill, Duration::from_millis(70))
    {
        emit(WorkerEvent::Cancelled);
    }
    exit(Some(0), true);
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;

    use super::*;

    fn missing_program() -> PathBuf {
        let mut path = std::env::temp_dir();
        path.push(format!(
            "umayado-gui-missing-worker-{}.exe",
            std::process::id()
        ));
        path
    }

    #[test]
    fn journal_exists_checks_the_state_file_beside_the_output() {
        let dir = std::env::temp_dir().join(format!("umayado-gui-journal-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let output = dir.join("audio.txt");
        let state = umayado::app::state_path(&output);
        let _ = std::fs::remove_file(&state);
        let slot = Mutex::new(Some(output));
        assert!(!journal_exists(&slot));
        std::fs::write(&state, b"state").unwrap();
        assert!(journal_exists(&slot));
        assert!(!journal_exists(&Mutex::new(None)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_spawn_failure_reports_the_refusal_then_one_exit_with_the_journal_flag() {
        let (sender, receiver) = mpsc::channel();
        let sink: ActionSink = Arc::new(move |action| {
            let _ = sender.send(action);
        });
        report_spawn_failure(&sink, &io::Error::other("no worker"), true);
        let refusal = receiver.recv_timeout(Duration::from_secs(5)).ok();
        assert!(
            matches!(
                refusal,
                Some(UiAction::WorkerEvent(WorkerEvent::Refused(ref reason)))
                    if reason.contains("no worker")
            ),
            "expected a refusal, got {refusal:?}"
        );
        let exit = receiver.recv_timeout(Duration::from_secs(5)).ok();
        assert_eq!(
            exit,
            Some(UiAction::WorkerExited {
                code: None,
                journal_exists: true,
            })
        );
        assert!(receiver.try_recv().is_err());
    }

    #[test]
    fn a_missing_worker_reports_a_refusal_and_its_exit_once() {
        let (sender, receiver) = mpsc::channel();
        let sink: ActionSink = Arc::new(move |action| {
            let _ = sender.send(action);
        });
        let mut host = ProcessWorkerHost::new(missing_program());
        host.spawn(sink);

        let refusal = receiver.recv_timeout(Duration::from_secs(5)).ok();
        assert!(
            matches!(
                refusal,
                Some(UiAction::WorkerEvent(WorkerEvent::Refused(ref reason))) if !reason.is_empty()
            ),
            "expected a nonempty worker refusal"
        );
        let exit = receiver.recv_timeout(Duration::from_secs(5)).ok();
        assert_eq!(
            exit,
            Some(UiAction::WorkerExited {
                code: None,
                journal_exists: false,
            })
        );

        host.send(HostCommand::Cancel);
        host.force_kill();
        assert!(receiver.try_recv().is_err());
    }

    #[cfg(windows)]
    #[test]
    fn a_send_failure_on_a_started_worker_does_not_emit_its_own_exit() {
        use umayado_ui_model::protocol::{
            JobPath, JobSpec, MAX_FRAME_BYTES, ModelChoice, ModelSelection,
        };

        let (sender, receiver) = mpsc::channel();
        let sink: ActionSink = Arc::new(move |action| {
            let _ = sender.send(action);
        });
        let mut host = ProcessWorkerHost::new(std::env::current_exe().unwrap());
        host.spawn(sink);
        let model = ModelChoice::File(JobPath::from("model.gguf".to_owned()));
        let spec = JobSpec {
            input: JobPath::from("input.wav".to_owned()),
            output: JobPath::from("output.txt".to_owned()),
            models: ModelSelection {
                asr: ModelChoice::Managed {
                    folder: JobPath::from("models".to_owned()),
                    selector: "a".repeat(MAX_FRAME_BYTES + 1),
                },
                vad: model.clone(),
                diarization: Some(model),
            },
        };
        host.send(HostCommand::Start(spec));
        assert!(
            host.supervisor.is_none(),
            "send failure left the supervisor active"
        );

        let mut exited = false;
        loop {
            let wait = if exited {
                Duration::from_millis(200)
            } else {
                Duration::from_secs(10)
            };
            match receiver.recv_timeout(wait) {
                Ok(UiAction::WorkerExited { .. }) => {
                    assert!(!exited, "a second exit was reported");
                    exited = true;
                }
                Ok(UiAction::WorkerEvent(WorkerEvent::Refused(reason))) => {
                    assert!(
                        !reason.contains("worker command exceeds a frame"),
                        "send failure emitted its own refusal: {reason}"
                    );
                }
                Ok(_) => {}
                Err(_) => break,
            }
        }
        assert!(exited, "the worker exit was never reported");
        assert!(receiver.try_recv().is_err());
    }

    #[cfg(windows)]
    #[test]
    fn an_exiting_process_reports_its_exit_once() {
        let (sender, receiver) = mpsc::channel();
        let sink: ActionSink = Arc::new(move |action| {
            let _ = sender.send(action);
        });
        let program = std::env::current_exe();
        assert!(
            program.is_ok(),
            "current test executable path is unavailable"
        );
        let Ok(program) = program else {
            return;
        };
        let mut host = ProcessWorkerHost::new(program);
        host.spawn(sink);

        let action = receiver.recv_timeout(Duration::from_secs(10)).ok();
        assert!(
            matches!(
                action,
                Some(UiAction::WorkerExited {
                    code: Some(_),
                    journal_exists: false,
                })
            ),
            "expected a process exit, got {action:?}"
        );
        assert!(receiver.recv_timeout(Duration::from_millis(100)).is_err());
    }
}
