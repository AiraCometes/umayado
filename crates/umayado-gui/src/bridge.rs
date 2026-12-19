//! The worker-process boundary. The GUI drives a [`WorkerHost`] from
//! `SessionEffect`s and hears back through the action sink.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};
use std::thread;
use std::time::{Duration, Instant};

use umayado_core::SamplePos;
use umayado_ui_model::eta::Progress;
use umayado_ui_model::projection::SettledTurns;
use umayado_ui_model::protocol::{HostCommand, Summary, WorkerEvent};
use umayado_ui_model::session::UiAction;

use crate::demo_data;

/// Sends one action to the UI thread. Cheap to clone and safe from any worker
/// thread.
pub(crate) type ActionSink = Arc<dyn Fn(UiAction) + Send + Sync>;

/// The process (or demo thread) a job runs in.
///
/// Mirrors [`umayado_ui_model::session::SessionEffect`]: spawn, send a
/// command, or kill. A host reports progress and exit via the sink passed to
/// [`Self::spawn`].
pub(crate) trait WorkerHost {
    fn spawn(&mut self, actions: ActionSink);
    fn send(&mut self, command: HostCommand);
    fn force_kill(&mut self);
}

/// Placeholder for the real process supervisor. Once the engine supervisor
/// lands, replace the body of [`Self::spawn`] with `WorkerSupervisor::spawn`
/// and forward `send` / `force_kill`; the trait and the UI side need no
/// changes.
pub(crate) struct ProcessWorkerHost {
    program: PathBuf,
}

impl ProcessWorkerHost {
    pub(crate) fn new(program: impl Into<PathBuf>) -> Self {
        Self {
            program: program.into(),
        }
    }
}

impl WorkerHost for ProcessWorkerHost {
    fn spawn(&mut self, actions: ActionSink) {
        actions(UiAction::WorkerEvent(WorkerEvent::Refused(format!(
            "ワーカー（{}）はまだ画面に接続されていません。--demo で動作を確認できます。",
            self.program.display()
        ))));
        actions(UiAction::WorkerExited {
            code: Some(0),
            journal_exists: false,
        });
    }

    fn send(&mut self, _command: HostCommand) {}

    fn force_kill(&mut self) {}
}

/// In-process worker that plays the roundtable script at streaming pace.
/// Used by `--demo` and by the automated capture suite.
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
