use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};
use std::thread;
use std::time::{Duration, Instant};

use umayado::supervisor::WorkerSupervisor;
use umayado_core::SamplePos;
use umayado_ui_model::eta::Progress;
use umayado_ui_model::projection::SettledTurns;
use umayado_ui_model::protocol::{HostCommand, JobSpec, Summary, WorkerEvent};
use umayado_ui_model::session::{JobId, UiAction};

use crate::app::has_regular_state_file;
use crate::demo_data;

pub(crate) type ActionSink = Arc<dyn Fn(UiAction) + Send + Sync>;

pub(crate) trait WorkerHost {
    fn spawn(&mut self, job_id: JobId, output: PathBuf, actions: ActionSink);
    fn send(&mut self, command: HostCommand);
    fn force_kill(&mut self);
    fn discard_journal(&mut self, spec: JobSpec);
}

const CANCEL_TIMEOUT: Duration = Duration::from_secs(5);

pub(crate) struct ProcessWorkerHost {
    program: PathBuf,
    actions: Option<ActionSink>,
    supervisor: Option<WorkerSupervisor>,
    output: Arc<Mutex<Option<PathBuf>>>,
    exited: Arc<AtomicBool>,
    job_id: JobId,
}

impl ProcessWorkerHost {
    pub(crate) fn new(program: impl Into<PathBuf>) -> Self {
        Self {
            program: program.into(),
            actions: None,
            supervisor: None,
            output: Arc::new(Mutex::new(None)),
            exited: Arc::new(AtomicBool::new(false)),
            job_id: JobId(0),
        }
    }

    fn arm_cancel_timeout(&self) {
        let Some(actions) = self.actions.as_ref().map(Arc::clone) else {
            return;
        };
        let fallback = Arc::clone(&actions);
        let exited = Arc::clone(&self.exited);
        let job_id = self.job_id;
        let spawned = thread::Builder::new()
            .name("umayado-cancel-deadline".to_owned())
            .spawn(move || {
                thread::sleep(CANCEL_TIMEOUT);
                if !exited.load(Ordering::Acquire) {
                    actions(UiAction::CancelTimedOut(job_id));
                }
            });
        if spawned.is_err() && !self.exited.load(Ordering::Acquire) {
            fallback(UiAction::CancelTimedOut(job_id));
        }
    }
}

fn speech_dll(worker_exe: &Path) -> PathBuf {
    worker_exe
        .parent()
        .map(|folder| folder.join("speech.dll"))
        .unwrap_or_else(|| PathBuf::from("speech.dll"))
}

fn journal_exists(output: &Mutex<Option<PathBuf>>) -> bool {
    output
        .lock()
        .ok()
        .and_then(|path| path.clone())
        .is_some_and(|path| has_regular_state_file(&path))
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
    fn spawn(&mut self, job_id: JobId, output: PathBuf, actions: ActionSink) {
        self.supervisor = None;
        self.actions = Some(Arc::clone(&actions));
        self.job_id = job_id;

        let output = Arc::new(Mutex::new(Some(output)));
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

    fn discard_journal(&mut self, spec: JobSpec) {
        let Some(actions) = self.actions.as_ref().map(Arc::clone) else {
            return;
        };
        let program = self.program.clone();
        let fallback = Arc::clone(&actions);
        let spawned = thread::Builder::new()
            .name("umayado-discard-journal".to_owned())
            .spawn(move || {
                let dll = speech_dll(&program);
                let result = umayado::app::discard_job_checkpoint(&spec, &program, &dll)
                    .map_err(|error| error.to_string());
                actions(UiAction::JournalDiscarded(result));
            });
        if spawned.is_err() {
            fallback(UiAction::JournalDiscarded(Err(String::from(
                "再開用ファイルを破棄するスレッドを起動できませんでした。",
            ))));
        }
    }
}

const DEMO_TICKS: u64 = 44;
const CAPTURE_TICKS: u64 = 72;
pub(crate) const CAPTURE_INITIAL_REGION_LIMIT: usize = 14;

pub(crate) struct CaptureGate {
    limit: AtomicUsize,
}

impl CaptureGate {
    pub(crate) fn new(limit: usize) -> Self {
        Self {
            limit: AtomicUsize::new(limit),
        }
    }

    pub(crate) fn limit(&self) -> usize {
        self.limit.load(Ordering::Acquire)
    }

    pub(crate) fn raise_to(&self, limit: usize) {
        self.limit.fetch_max(limit, Ordering::AcqRel);
    }
}

pub(crate) struct DemoWorkerHost {
    actions: Option<ActionSink>,
    sender: Option<Sender<HostCommand>>,
    kill: Arc<AtomicBool>,
    ticks: u64,
    gate: Option<Arc<CaptureGate>>,
}

impl DemoWorkerHost {
    pub(crate) fn new() -> Self {
        Self::with_ticks(DEMO_TICKS, None)
    }

    pub(crate) fn for_capture(gate: Arc<CaptureGate>) -> Self {
        Self::with_ticks(CAPTURE_TICKS, Some(gate))
    }

    fn with_ticks(ticks: u64, gate: Option<Arc<CaptureGate>>) -> Self {
        Self {
            actions: None,
            sender: None,
            kill: Arc::new(AtomicBool::new(false)),
            ticks,
            gate,
        }
    }
}

impl WorkerHost for DemoWorkerHost {
    fn spawn(&mut self, _job_id: JobId, _output: PathBuf, actions: ActionSink) {
        self.kill = Arc::new(AtomicBool::new(false));
        self.actions = Some(actions);
        self.sender = None;
    }

    fn send(&mut self, command: HostCommand) {
        if self.sender.is_none() {
            let Some(actions) = self.actions.as_ref().cloned() else {
                return;
            };
            let (sender, receiver) = channel();
            self.sender = Some(sender);
            let kill = Arc::clone(&self.kill);
            let fallback = Arc::clone(&actions);
            let ticks = self.ticks;
            let gate = self.gate.clone();
            let spawned = thread::Builder::new()
                .name("umayado-demo-worker".to_owned())
                .spawn(move || run_demo_worker(command, receiver, kill, actions, ticks, gate));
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

    fn discard_journal(&mut self, _spec: JobSpec) {
        if let Some(actions) = &self.actions {
            actions(UiAction::JournalDiscarded(Ok(())));
        }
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

fn wait_for_gate(
    receiver: &Receiver<HostCommand>,
    kill: &AtomicBool,
    gate: &CaptureGate,
    next_region: usize,
) -> WaitOutcome {
    loop {
        if next_region < gate.limit() {
            return WaitOutcome::Elapsed;
        }
        match wait_for_command(receiver, kill, Duration::from_millis(20)) {
            WaitOutcome::Elapsed => {}
            WaitOutcome::Killed => return WaitOutcome::Killed,
            WaitOutcome::Command(HostCommand::Start(_)) => {}
            WaitOutcome::Command(command) => return WaitOutcome::Command(command),
        }
    }
}

fn run_demo_worker(
    start: HostCommand,
    receiver: Receiver<HostCommand>,
    kill: Arc<AtomicBool>,
    sink: ActionSink,
    ticks: u64,
    gate: Option<Arc<CaptureGate>>,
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
    let handle_wait = |outcome: WaitOutcome| -> bool {
        match outcome {
            WaitOutcome::Elapsed => false,
            WaitOutcome::Killed => {
                exit(None, false);
                true
            }
            WaitOutcome::Command(HostCommand::Pause) => {
                emit(WorkerEvent::Paused);
                exit(Some(0), true);
                true
            }
            WaitOutcome::Command(HostCommand::Cancel) => {
                emit(WorkerEvent::Cancelled);
                exit(Some(0), true);
                true
            }
            WaitOutcome::Command(HostCommand::Start(_)) => false,
        }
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
    let mut next_region = 0usize;
    let mut next_settled = 0usize;
    let mut tick = 0u64;

    while tick < ticks {
        if let Some(gate) = gate.as_deref() {
            let outcome = wait_for_gate(&receiver, &kill, gate, next_region);
            if handle_wait(outcome) {
                return;
            }
        }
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

        tick += 1;
        let decoded = SamplePos::new(total.index().saturating_mul(tick) / ticks);
        emit(WorkerEvent::Progress(Progress {
            decoded,
            total: Some(total),
            replayed: false,
        }));
        let limit = gate
            .as_deref()
            .map_or(script.len(), |gate| gate.limit().min(script.len()));
        while next_region < script.len()
            && next_region < limit
            && script[next_region].span.end() <= decoded
        {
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
        if let Some(gate) = gate.as_deref() {
            let outcome = wait_for_gate(&receiver, &kill, gate, next_region);
            if handle_wait(outcome) {
                return;
            }
        }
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
    if let Some(gate) = gate.as_deref()
        && next_region >= gate.limit()
    {
        let outcome = wait_for_gate(&receiver, &kill, gate, next_region);
        if handle_wait(outcome) {
            return;
        }
    }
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

    use umayado_ui_model::protocol::{JobPath, JournalPlace, ModelChoice, ModelSelection};
    use umayado_ui_model::session::{Failure, Session, SessionEffect, SessionState};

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
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let output = dir.join("audio.txt");
        let state = umayado::app::state_path(&output);
        let _ = std::fs::remove_file(&state);
        let slot = Mutex::new(Some(output));
        assert!(!journal_exists(&slot));
        std::fs::create_dir(&state).unwrap();
        assert!(!journal_exists(&slot));
        std::fs::remove_dir(&state).unwrap();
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
        host.spawn(JobId(1), PathBuf::from("output.txt"), sink);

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
            JobPath, JobSpec, JournalPlace, MAX_FRAME_BYTES, ModelChoice, ModelSelection,
        };

        let (sender, receiver) = mpsc::channel();
        let sink: ActionSink = Arc::new(move |action| {
            let _ = sender.send(action);
        });
        let mut host = ProcessWorkerHost::new(std::env::current_exe().unwrap());
        host.spawn(JobId(1), PathBuf::from("output.txt"), sink);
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
            journal: JournalPlace::Kept(JobPath::from("output.txt.rsm".to_owned())),
        };
        host.send(HostCommand::Start(Box::new(spec)));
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

    #[test]
    fn spawning_stores_the_session_job_id() {
        let (sender, receiver) = mpsc::channel();
        let sink: ActionSink = Arc::new(move |action| {
            let _ = sender.send(action);
        });
        let mut host = ProcessWorkerHost::new(missing_program());
        host.spawn(JobId(7), PathBuf::from("output.txt"), sink);
        assert_eq!(host.job_id, JobId(7));
        let _ = receiver.recv_timeout(Duration::from_secs(5));
        let _ = receiver.recv_timeout(Duration::from_secs(5));
    }

    #[test]
    fn a_spawn_failure_checks_the_output_known_at_spawn() {
        let dir =
            std::env::temp_dir().join(format!("umayado-gui-spawn-output-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let output = dir.join("audio.txt");
        let state = umayado::app::state_path(&output);
        std::fs::write(&state, b"state").unwrap();
        let (sender, receiver) = mpsc::channel();
        let sink: ActionSink = Arc::new(move |action| {
            let _ = sender.send(action);
        });
        let mut host = ProcessWorkerHost::new(missing_program());
        host.spawn(JobId(1), output, sink);
        let _ = receiver.recv_timeout(Duration::from_secs(5));
        let exit = receiver.recv_timeout(Duration::from_secs(5)).ok();
        assert_eq!(
            exit,
            Some(UiAction::WorkerExited {
                code: None,
                journal_exists: true,
            })
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn discard_journal_reports_its_result_through_the_action_sink() {
        let (sender, receiver) = mpsc::channel();
        let sink: ActionSink = Arc::new(move |action| {
            let _ = sender.send(action);
        });
        let mut host = ProcessWorkerHost::new(missing_program());
        host.spawn(JobId(1), PathBuf::from("output.txt"), sink);
        while receiver.try_recv().is_ok() {}
        let model = ModelChoice::File(JobPath::from("missing-model.gguf".to_owned()));
        let spec = JobSpec {
            input: JobPath::from("missing-input.wav".to_owned()),
            output: JobPath::from("missing-output.txt".to_owned()),
            models: ModelSelection {
                asr: model.clone(),
                vad: model,
                diarization: None,
            },
            journal: JournalPlace::Kept(JobPath::from("missing-output.txt.rsm".to_owned())),
        };
        host.discard_journal(spec);
        let action = receiver.recv_timeout(Duration::from_secs(5)).ok();
        assert!(
            matches!(action, Some(UiAction::JournalDiscarded(Err(_)))),
            "expected a discard error, got {action:?}"
        );
    }

    struct ScriptedHost {
        actions: Option<ActionSink>,
        discard_result: Result<(), String>,
        discarded: Vec<JobSpec>,
    }

    impl ScriptedHost {
        fn new(discard_result: Result<(), String>) -> Self {
            Self {
                actions: None,
                discard_result,
                discarded: Vec::new(),
            }
        }
    }

    impl WorkerHost for ScriptedHost {
        fn spawn(&mut self, _job_id: JobId, _output: PathBuf, actions: ActionSink) {
            self.actions = Some(actions);
        }

        fn send(&mut self, _command: HostCommand) {}
        fn force_kill(&mut self) {}

        fn discard_journal(&mut self, spec: JobSpec) {
            self.discarded.push(spec);
            if let Some(actions) = &self.actions {
                actions(UiAction::JournalDiscarded(self.discard_result.clone()));
            }
        }
    }

    fn drain_queue(
        session: &mut Session,
        host: &mut ScriptedHost,
        sink: &ActionSink,
        queue: &Arc<Mutex<Vec<UiAction>>>,
    ) {
        loop {
            let actions = {
                let mut queued = queue.lock().expect("action queue");
                std::mem::take(&mut *queued)
            };
            if actions.is_empty() {
                return;
            }
            for action in actions {
                let effects = session.handle(action);
                apply_effects(session, host, sink, queue, effects);
            }
        }
    }

    fn apply_effects(
        session: &mut Session,
        host: &mut ScriptedHost,
        sink: &ActionSink,
        queue: &Arc<Mutex<Vec<UiAction>>>,
        effects: Vec<SessionEffect>,
    ) {
        for effect in effects {
            match effect {
                SessionEffect::SpawnWorker(job_id) => {
                    let output = session
                        .state()
                        .active_job()
                        .map(|job| job.spec.output.as_path().to_path_buf())
                        .unwrap_or_else(|| PathBuf::from("output.txt"));
                    host.spawn(job_id, output, Arc::clone(sink));
                }
                SessionEffect::SendCommand(command) => host.send(command),
                SessionEffect::ForceKillWorker => host.force_kill(),
                SessionEffect::DiscardJournal(spec) => host.discard_journal(spec),
                SessionEffect::SetSleepInhibit(_) => {}
            }
            drain_queue(session, host, sink, queue);
        }
    }

    fn apply_action(
        session: &mut Session,
        host: &mut ScriptedHost,
        sink: &ActionSink,
        queue: &Arc<Mutex<Vec<UiAction>>>,
        action: UiAction,
    ) {
        let effects = session.handle(action);
        apply_effects(session, host, sink, queue, effects);
    }

    fn started_session(
        host: &mut ScriptedHost,
    ) -> (Session, ActionSink, Arc<Mutex<Vec<UiAction>>>) {
        let queue = Arc::new(Mutex::new(Vec::new()));
        let sink: ActionSink = {
            let queue = Arc::clone(&queue);
            Arc::new(move |action| {
                if let Ok(mut queued) = queue.lock() {
                    queued.push(action);
                }
            })
        };
        let mut session = Session::new();
        let path = |name: &str| JobPath::from(name.to_owned());
        let model = ModelChoice::File(path("model.gguf"));
        apply_action(
            &mut session,
            host,
            &sink,
            &queue,
            UiAction::PickFile(PathBuf::from("会議.wav")),
        );
        apply_action(
            &mut session,
            host,
            &sink,
            &queue,
            UiAction::SelectModels(ModelSelection {
                asr: model.clone(),
                vad: model,
                diarization: None,
            }),
        );
        apply_action(
            &mut session,
            host,
            &sink,
            &queue,
            UiAction::Start(JournalPlace::Kept(path("会議.txt.rsm"))),
        );
        (session, sink, queue)
    }

    #[test]
    fn gui_cancelling_a_paused_job_discards_its_journal_before_idle() {
        let mut host = ScriptedHost::new(Ok(()));
        let (mut session, sink, queue) = started_session(&mut host);
        apply_action(
            &mut session,
            &mut host,
            &sink,
            &queue,
            UiAction::WorkerEvent(WorkerEvent::Paused),
        );
        apply_action(
            &mut session,
            &mut host,
            &sink,
            &queue,
            UiAction::WorkerExited {
                code: Some(0),
                journal_exists: true,
            },
        );
        assert!(matches!(session.state(), SessionState::Paused(_)));
        apply_action(&mut session, &mut host, &sink, &queue, UiAction::Cancel);
        assert_eq!(session.state(), &SessionState::Idle);
        assert_eq!(host.discarded.len(), 1);
    }

    #[test]
    fn gui_pause_raced_with_cancel_discards_the_journal() {
        let mut host = ScriptedHost::new(Ok(()));
        let (mut session, sink, queue) = started_session(&mut host);
        apply_action(&mut session, &mut host, &sink, &queue, UiAction::Pause);
        apply_action(&mut session, &mut host, &sink, &queue, UiAction::Cancel);
        apply_action(
            &mut session,
            &mut host,
            &sink,
            &queue,
            UiAction::WorkerEvent(WorkerEvent::Paused),
        );
        apply_action(
            &mut session,
            &mut host,
            &sink,
            &queue,
            UiAction::WorkerExited {
                code: Some(0),
                journal_exists: true,
            },
        );
        assert_eq!(session.state(), &SessionState::Idle);
        assert_eq!(host.discarded.len(), 1);
    }

    #[test]
    fn gui_force_kill_with_a_journal_discards_it() {
        let mut host = ScriptedHost::new(Ok(()));
        let (mut session, sink, queue) = started_session(&mut host);
        let id = session.state().active_job().map(|job| job.id()).unwrap();
        apply_action(&mut session, &mut host, &sink, &queue, UiAction::Cancel);
        apply_action(
            &mut session,
            &mut host,
            &sink,
            &queue,
            UiAction::CancelTimedOut(id),
        );
        apply_action(
            &mut session,
            &mut host,
            &sink,
            &queue,
            UiAction::WorkerExited {
                code: Some(0xDEAD),
                journal_exists: true,
            },
        );
        assert_eq!(session.state(), &SessionState::Idle);
        assert_eq!(host.discarded.len(), 1);
    }

    #[test]
    fn gui_discard_failure_lets_the_job_be_set_up_again() {
        let mut host = ScriptedHost::new(Err("消せません".to_owned()));
        let (mut session, sink, queue) = started_session(&mut host);
        apply_action(&mut session, &mut host, &sink, &queue, UiAction::Pause);
        apply_action(&mut session, &mut host, &sink, &queue, UiAction::Cancel);
        apply_action(
            &mut session,
            &mut host,
            &sink,
            &queue,
            UiAction::WorkerEvent(WorkerEvent::Paused),
        );
        apply_action(
            &mut session,
            &mut host,
            &sink,
            &queue,
            UiAction::WorkerExited {
                code: Some(0),
                journal_exists: true,
            },
        );
        assert_eq!(
            session.state(),
            &SessionState::Failed {
                spec: JobSpec {
                    input: JobPath::from("会議.wav".to_owned()),
                    output: JobPath::from("会議.txt".to_owned()),
                    models: ModelSelection {
                        asr: ModelChoice::File(JobPath::from("model.gguf".to_owned())),
                        vad: ModelChoice::File(JobPath::from("model.gguf".to_owned())),
                        diarization: None,
                    },
                    journal: JournalPlace::Kept(JobPath::from("会議.txt.rsm".to_owned())),
                },
                failure: Failure::Refused("消せません".to_owned()),
                resumable: true,
            }
        );
        assert!(session.setup_input().is_some());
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
        host.spawn(JobId(1), PathBuf::from("output.txt"), sink);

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
