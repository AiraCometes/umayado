use std::collections::HashMap;
use std::io;
use std::path::PathBuf;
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
use umayado_ui_model::protocol::{HostCommand, JobSpec, JournalPlace, Summary, WorkerEvent};
use umayado_ui_model::run::JobId;

use crate::demo_data;

#[derive(Clone, Debug)]
pub(crate) enum FromWorker {
    Event(WorkerEvent),
    Exited {
        code: Option<i32>,
        journal_exists: bool,
    },
    CancelTimedOut,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Stop {
    Pause,
    Cancel,
}

pub(crate) type WorkerSink = Arc<dyn Fn(JobId, FromWorker) + Send + Sync>;

pub(crate) trait WorkerHost {
    fn spawn(&mut self, job: JobId, spec: JobSpec, sink: WorkerSink);
    fn send(&mut self, job: JobId, stop: Stop);
    fn kill(&mut self, job: JobId);
    fn forget(&mut self, job: JobId);
}

const CANCEL_TIMEOUT: Duration = Duration::from_secs(5);

struct ProcessWorker {
    supervisor: Option<WorkerSupervisor>,
    journal: Arc<Mutex<Option<PathBuf>>>,
    exited: Arc<AtomicBool>,
    sink: WorkerSink,
}

pub(crate) struct ProcessWorkerHost {
    program: PathBuf,
    workers: HashMap<JobId, ProcessWorker>,
}

impl ProcessWorkerHost {
    pub(crate) fn new(program: impl Into<PathBuf>) -> Self {
        Self {
            program: program.into(),
            workers: HashMap::new(),
        }
    }

    fn arm_cancel_timeout(&self, job: JobId) {
        let Some(worker) = self.workers.get(&job) else {
            return;
        };
        let actions = Arc::clone(&worker.sink);
        let fallback = Arc::clone(&actions);
        let exited = Arc::clone(&worker.exited);
        let wait_exited = Arc::clone(&exited);
        let spawned = thread::Builder::new()
            .name("umayado-cancel-deadline".to_owned())
            .spawn(move || {
                thread::sleep(CANCEL_TIMEOUT);
                if !wait_exited.load(Ordering::Acquire) {
                    actions(job, FromWorker::CancelTimedOut);
                }
            });
        if spawned.is_err() && !exited.load(Ordering::Acquire) {
            fallback(job, FromWorker::CancelTimedOut);
        }
    }

    fn send_command(&mut self, job: JobId, command: HostCommand) {
        let arm_cancel = matches!(&command, HostCommand::Cancel);
        let Some(worker) = self.workers.get_mut(&job) else {
            return;
        };
        if let HostCommand::Start(spec) = &command
            && let Ok(mut journal) = worker.journal.lock()
        {
            *journal = Some(journal_path(spec));
        }
        let sent = match worker.supervisor.as_ref() {
            Some(supervisor) => supervisor.send(&command),
            None => return,
        };
        if sent.is_err() {
            if let Some(supervisor) = worker.supervisor.take() {
                let _ = supervisor.force_kill();
            }
            return;
        }
        if arm_cancel {
            self.arm_cancel_timeout(job);
        }
    }
}

fn journal_path(spec: &JobSpec) -> PathBuf {
    match &spec.journal {
        JournalPlace::BesideOutput => umayado::app::state_path(spec.output.as_path()),
        JournalPlace::Kept(path) => path.as_path().to_path_buf(),
    }
}

fn journal_exists(journal: &Mutex<Option<PathBuf>>) -> bool {
    journal
        .lock()
        .ok()
        .and_then(|path| path.clone())
        .is_some_and(|path| crate::sessions::is_regular_file(&path))
}

fn report_spawn_failure(sink: &WorkerSink, job: JobId, error: &io::Error, journal_exists: bool) {
    sink(
        job,
        FromWorker::Event(WorkerEvent::Refused(error.to_string())),
    );
    sink(
        job,
        FromWorker::Exited {
            code: None,
            journal_exists,
        },
    );
}

impl WorkerHost for ProcessWorkerHost {
    fn spawn(&mut self, job: JobId, spec: JobSpec, sink: WorkerSink) {
        let journal = Arc::new(Mutex::new(Some(journal_path(&spec))));
        let exited = Arc::new(AtomicBool::new(false));

        let event_sink = Arc::clone(&sink);
        let exit_sink = Arc::clone(&sink);
        let exit_journal = Arc::clone(&journal);
        let exit_exited = Arc::clone(&exited);
        let on_event = move |event| event_sink(job, FromWorker::Event(event));
        let on_exit = move |code| {
            if exit_exited.swap(true, Ordering::AcqRel) {
                return;
            }
            exit_sink(
                job,
                FromWorker::Exited {
                    code,
                    journal_exists: journal_exists(&exit_journal),
                },
            );
        };
        match WorkerSupervisor::spawn(&self.program, on_event, on_exit) {
            Ok(supervisor) => {
                self.workers.insert(
                    job,
                    ProcessWorker {
                        supervisor: Some(supervisor),
                        journal,
                        exited,
                        sink: Arc::clone(&sink),
                    },
                );
                self.send_command(job, HostCommand::Start(Box::new(spec)));
            }
            Err(error) => {
                exited.store(true, Ordering::Release);
                let exists = journal_exists(&journal);
                report_spawn_failure(&sink, job, &error, exists);
            }
        }
    }

    fn send(&mut self, job: JobId, stop: Stop) {
        let command = match stop {
            Stop::Pause => HostCommand::Pause,
            Stop::Cancel => HostCommand::Cancel,
        };
        self.send_command(job, command);
    }

    fn kill(&mut self, job: JobId) {
        if let Some(worker) = self.workers.get(&job)
            && let Some(supervisor) = worker.supervisor.as_ref()
        {
            let _ = supervisor.force_kill();
        }
    }

    fn forget(&mut self, job: JobId) {
        self.workers.remove(&job);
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

struct DemoWorker {
    sender: Sender<HostCommand>,
    kill: Arc<AtomicBool>,
}

pub(crate) struct DemoWorkerHost {
    workers: HashMap<JobId, DemoWorker>,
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
            workers: HashMap::new(),
            ticks,
            gate,
        }
    }
}

impl WorkerHost for DemoWorkerHost {
    fn spawn(&mut self, job: JobId, spec: JobSpec, sink: WorkerSink) {
        let kill = Arc::new(AtomicBool::new(false));
        let (sender, receiver) = channel();
        let worker_kill = Arc::clone(&kill);
        let fallback = Arc::clone(&sink);
        let ticks = self.ticks;
        let gate = self.gate.clone();
        let spawned = thread::Builder::new()
            .name("umayado-demo-worker".to_owned())
            .spawn(move || {
                run_demo_worker(
                    job,
                    HostCommand::Start(Box::new(spec)),
                    receiver,
                    worker_kill,
                    sink,
                    ticks,
                    gate,
                );
            });
        if spawned.is_err() {
            fallback(
                job,
                FromWorker::Event(WorkerEvent::Refused(
                    "デモ用ワーカーを起動できませんでした。".to_owned(),
                )),
            );
            fallback(
                job,
                FromWorker::Exited {
                    code: None,
                    journal_exists: false,
                },
            );
            return;
        }
        self.workers.insert(job, DemoWorker { sender, kill });
    }

    fn send(&mut self, job: JobId, stop: Stop) {
        let command = match stop {
            Stop::Pause => HostCommand::Pause,
            Stop::Cancel => HostCommand::Cancel,
        };
        if let Some(worker) = self.workers.get(&job) {
            let _ = worker.sender.send(command);
        }
    }

    fn kill(&mut self, job: JobId) {
        if let Some(worker) = self.workers.get(&job) {
            worker.kill.store(true, Ordering::Release);
        }
    }

    fn forget(&mut self, job: JobId) {
        self.workers.remove(&job);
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
    job: JobId,
    start: HostCommand,
    receiver: Receiver<HostCommand>,
    kill: Arc<AtomicBool>,
    sink: WorkerSink,
    ticks: u64,
    gate: Option<Arc<CaptureGate>>,
) {
    let HostCommand::Start(spec) = start else {
        return;
    };
    let emit = |event: WorkerEvent| sink(job, FromWorker::Event(event));
    let exit = |code: Option<i32>, journal_exists: bool| {
        sink(
            job,
            FromWorker::Exited {
                code,
                journal_exists,
            },
        );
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
    use umayado_ui_model::run::{Failure, Run, RunEffect, RunState, UiAction};

    use super::*;

    fn missing_program() -> PathBuf {
        let mut path = std::env::temp_dir();
        path.push(format!(
            "umayado-gui-missing-worker-{}.exe",
            std::process::id()
        ));
        path
    }

    fn plain_spec(journal: JournalPlace) -> JobSpec {
        let path = |name: &str| JobPath::from(name.to_owned());
        let model = ModelChoice::File(path("model.gguf"));
        JobSpec {
            input: path("会議.wav"),
            output: path("会議.txt"),
            models: ModelSelection {
                asr: model.clone(),
                vad: model,
                diarization: None,
            },
            threads: std::num::NonZeroU32::MIN,
            journal,
        }
    }

    fn sink_channel() -> (WorkerSink, mpsc::Receiver<(JobId, FromWorker)>) {
        let (sender, receiver) = mpsc::channel();
        let sink: WorkerSink = Arc::new(move |job, message| {
            let _ = sender.send((job, message));
        });
        (sink, receiver)
    }

    #[test]
    fn journal_exists_checks_a_regular_file_at_the_journal_slot() {
        let dir = std::env::temp_dir().join(format!("umayado-gui-journal-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let journal = dir.join("recognition.rsm");
        let _ = std::fs::remove_file(&journal);
        let slot = Mutex::new(Some(journal.clone()));
        assert!(!journal_exists(&slot));
        std::fs::create_dir(&journal).unwrap();
        assert!(!journal_exists(&slot));
        std::fs::remove_dir(&journal).unwrap();
        std::fs::write(&journal, b"state").unwrap();
        assert!(journal_exists(&slot));
        assert!(!journal_exists(&Mutex::new(None)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_spawn_failure_reports_the_refusal_then_one_exit_with_the_journal_flag() {
        let (sink, receiver) = sink_channel();
        report_spawn_failure(&sink, JobId(1), &io::Error::other("no worker"), true);
        let refusal = receiver.recv_timeout(Duration::from_secs(5)).ok();
        assert!(
            matches!(
                refusal,
                Some((JobId(1), FromWorker::Event(WorkerEvent::Refused(ref reason))))
                    if reason.contains("no worker")
            ),
            "expected a refusal, got {refusal:?}"
        );
        let exit = receiver.recv_timeout(Duration::from_secs(5)).ok();
        assert!(matches!(
            exit,
            Some((
                JobId(1),
                FromWorker::Exited {
                    code: None,
                    journal_exists: true
                }
            ))
        ));
        assert!(receiver.try_recv().is_err());
    }

    #[test]
    fn a_missing_worker_reports_a_refusal_and_its_exit_once() {
        let (sink, receiver) = sink_channel();
        let mut host = ProcessWorkerHost::new(missing_program());
        let spec = plain_spec(JournalPlace::Kept(JobPath::from(
            "missing-journal-for-missing-worker.rsm".to_owned(),
        )));
        host.spawn(JobId(1), spec, sink);

        let refusal = receiver.recv_timeout(Duration::from_secs(5)).ok();
        assert!(
            matches!(
                refusal,
                Some((JobId(1), FromWorker::Event(WorkerEvent::Refused(ref reason))))
                    if !reason.is_empty()
            ),
            "expected a nonempty worker refusal"
        );
        let exit = receiver.recv_timeout(Duration::from_secs(5)).ok();
        assert!(matches!(
            exit,
            Some((
                JobId(1),
                FromWorker::Exited {
                    code: None,
                    journal_exists: false
                }
            ))
        ));

        host.send(JobId(1), Stop::Cancel);
        host.kill(JobId(1));
        assert!(receiver.try_recv().is_err());
    }

    #[cfg(windows)]
    #[test]
    fn a_send_failure_on_a_started_worker_does_not_emit_its_own_exit() {
        use umayado_ui_model::protocol::MAX_FRAME_BYTES;

        let (sink, receiver) = sink_channel();
        let mut host = ProcessWorkerHost::new(std::env::current_exe().unwrap());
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
            threads: std::num::NonZeroU32::MIN,
            journal: JournalPlace::Kept(JobPath::from("output.txt.rsm".to_owned())),
        };
        host.spawn(JobId(1), spec, sink);
        assert!(
            host.workers
                .get(&JobId(1))
                .is_some_and(|worker| worker.supervisor.is_none()),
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
                Ok((_, FromWorker::Exited { .. })) => {
                    assert!(!exited, "a second exit was reported");
                    exited = true;
                }
                Ok((_, FromWorker::Event(WorkerEvent::Refused(reason)))) => {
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
        let (sink, receiver) = sink_channel();
        let mut host = ProcessWorkerHost::new(std::env::current_exe().unwrap());
        host.spawn(JobId(7), plain_spec(JournalPlace::BesideOutput), sink);
        assert!(host.workers.contains_key(&JobId(7)));
        host.forget(JobId(7));
        assert!(!host.workers.contains_key(&JobId(7)));
        while receiver.recv_timeout(Duration::from_millis(100)).is_ok() {}
    }

    #[test]
    fn a_spawn_failure_checks_the_journal_known_at_spawn() {
        let dir =
            std::env::temp_dir().join(format!("umayado-gui-spawn-journal-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let journal = dir.join("recognition.rsm");
        std::fs::write(&journal, b"state").unwrap();
        let (sink, receiver) = sink_channel();
        let mut host = ProcessWorkerHost::new(missing_program());
        let spec = plain_spec(JournalPlace::Kept(JobPath::try_from(journal).unwrap()));
        host.spawn(JobId(1), spec, sink);
        let _ = receiver.recv_timeout(Duration::from_secs(5));
        let exit = receiver.recv_timeout(Duration::from_secs(5)).ok();
        assert!(matches!(
            exit,
            Some((
                JobId(1),
                FromWorker::Exited {
                    code: None,
                    journal_exists: true
                }
            ))
        ));
        let _ = std::fs::remove_dir_all(&dir);
    }

    struct ScriptedHost {
        discard_result: Result<(), String>,
        discarded: Vec<JobSpec>,
        spawned: Vec<(JobId, JobSpec)>,
        sent: Vec<(JobId, Stop)>,
        killed: Vec<JobId>,
        forgotten: Vec<JobId>,
    }

    impl ScriptedHost {
        fn new(discard_result: Result<(), String>) -> Self {
            Self {
                discard_result,
                discarded: Vec::new(),
                spawned: Vec::new(),
                sent: Vec::new(),
                killed: Vec::new(),
                forgotten: Vec::new(),
            }
        }
    }

    impl WorkerHost for ScriptedHost {
        fn spawn(&mut self, job: JobId, spec: JobSpec, _sink: WorkerSink) {
            self.spawned.push((job, spec));
        }

        fn send(&mut self, job: JobId, stop: Stop) {
            self.sent.push((job, stop));
        }

        fn kill(&mut self, job: JobId) {
            self.killed.push(job);
        }

        fn forget(&mut self, job: JobId) {
            self.forgotten.push(job);
        }
    }

    fn apply_effects(run: &mut Run, host: &mut ScriptedHost, effects: Vec<RunEffect>) {
        for effect in effects {
            match effect {
                RunEffect::SpawnWorker(job) => {
                    let spec = run
                        .state()
                        .active_job()
                        .map(|job| job.spec.clone())
                        .unwrap_or_else(|| plain_spec(JournalPlace::BesideOutput));
                    host.spawn(job, spec, Arc::new(|_, _| {}));
                }
                RunEffect::SendCommand(command) => {
                    let stop = match command {
                        HostCommand::Pause => Some(Stop::Pause),
                        HostCommand::Cancel => Some(Stop::Cancel),
                        HostCommand::Start(_) => None,
                    };
                    if let (Some(job), Some(stop)) =
                        (run.state().active_job().map(|job| job.id()), stop)
                    {
                        host.send(job, stop);
                    }
                }
                RunEffect::ForceKillWorker => {
                    if let Some(job) = run.state().active_job().map(|job| job.id()) {
                        host.kill(job);
                    }
                }
                RunEffect::DiscardJournal { spec, .. } => {
                    host.discarded.push(*spec);
                    let result = host.discard_result.clone();
                    let effects = run.handle(UiAction::JournalDiscarded(result));
                    apply_effects(run, host, effects);
                }
                RunEffect::SetSleepInhibit(_) => {}
            }
        }
    }

    fn apply_action(run: &mut Run, host: &mut ScriptedHost, action: UiAction) {
        let effects = run.handle(action);
        apply_effects(run, host, effects);
    }

    fn started_session(host: &mut ScriptedHost) -> Run {
        let mut run = Run::new();
        let action = UiAction::Start(Box::new(plain_spec(JournalPlace::Kept(JobPath::from(
            "会議.txt.rsm".to_owned(),
        )))));
        apply_action(&mut run, host, action);
        run
    }

    #[test]
    fn gui_cancelling_a_paused_job_discards_its_journal_before_idle() {
        let mut host = ScriptedHost::new(Ok(()));
        let mut run = started_session(&mut host);
        apply_action(
            &mut run,
            &mut host,
            UiAction::WorkerEvent {
                job: JobId(1),
                event: WorkerEvent::Paused,
            },
        );
        apply_action(
            &mut run,
            &mut host,
            UiAction::WorkerExited {
                job: JobId(1),
                code: Some(0),
                journal_exists: true,
            },
        );
        assert!(matches!(run.state(), RunState::Paused(_)));
        apply_action(&mut run, &mut host, UiAction::Cancel);
        assert_eq!(run.state(), &RunState::Idle);
        assert_eq!(host.discarded.len(), 1);
    }

    #[test]
    fn gui_pause_raced_with_cancel_discards_the_journal() {
        let mut host = ScriptedHost::new(Ok(()));
        let mut run = started_session(&mut host);
        apply_action(&mut run, &mut host, UiAction::Pause);
        apply_action(&mut run, &mut host, UiAction::Cancel);
        apply_action(
            &mut run,
            &mut host,
            UiAction::WorkerEvent {
                job: JobId(1),
                event: WorkerEvent::Paused,
            },
        );
        apply_action(
            &mut run,
            &mut host,
            UiAction::WorkerExited {
                job: JobId(1),
                code: Some(0),
                journal_exists: true,
            },
        );
        assert_eq!(run.state(), &RunState::Idle);
        assert_eq!(host.discarded.len(), 1);
    }

    #[test]
    fn gui_force_kill_with_a_journal_discards_it() {
        let mut host = ScriptedHost::new(Ok(()));
        let mut run = started_session(&mut host);
        let id = run.state().active_job().map(|job| job.id()).unwrap();
        apply_action(&mut run, &mut host, UiAction::Cancel);
        apply_action(&mut run, &mut host, UiAction::CancelTimedOut(id));
        assert_eq!(host.killed, [id]);
        apply_action(
            &mut run,
            &mut host,
            UiAction::WorkerExited {
                job: id,
                code: Some(0xDEAD),
                journal_exists: true,
            },
        );
        assert_eq!(run.state(), &RunState::Idle);
        assert_eq!(host.discarded.len(), 1);
    }

    #[test]
    fn gui_discard_failure_lets_the_job_be_set_up_again() {
        let mut host = ScriptedHost::new(Err("消せません".to_owned()));
        let mut run = started_session(&mut host);
        apply_action(&mut run, &mut host, UiAction::Pause);
        apply_action(&mut run, &mut host, UiAction::Cancel);
        apply_action(
            &mut run,
            &mut host,
            UiAction::WorkerEvent {
                job: JobId(1),
                event: WorkerEvent::Paused,
            },
        );
        apply_action(
            &mut run,
            &mut host,
            UiAction::WorkerExited {
                job: JobId(1),
                code: Some(0),
                journal_exists: true,
            },
        );
        assert_eq!(
            run.state(),
            &RunState::Failed {
                spec: plain_spec(JournalPlace::Kept(JobPath::from("会議.txt.rsm".to_owned()))),
                failure: Failure::Refused("消せません".to_owned()),
                resumable: true,
            }
        );
        assert!(
            matches!(run.state(), RunState::Failed { .. }),
            "discard failure kept a failed session"
        );
        apply_action(&mut run, &mut host, UiAction::SetupAgain);
        assert_eq!(run.state(), &RunState::Idle);
    }

    #[cfg(windows)]
    #[test]
    fn an_exiting_process_reports_its_exit_once() {
        let (sink, receiver) = sink_channel();
        let program = std::env::current_exe();
        assert!(
            program.is_ok(),
            "current test executable path is unavailable"
        );
        let Ok(program) = program else {
            return;
        };
        let mut host = ProcessWorkerHost::new(program);
        host.spawn(JobId(1), plain_spec(JournalPlace::BesideOutput), sink);

        let action = receiver.recv_timeout(Duration::from_secs(10)).ok();
        assert!(
            matches!(
                action,
                Some((JobId(1), FromWorker::Exited { code: Some(_), .. }))
            ),
            "expected a process exit, got {action:?}"
        );
        assert!(receiver.recv_timeout(Duration::from_millis(100)).is_err());
    }
}
