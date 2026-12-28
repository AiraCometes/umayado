use std::collections::HashMap;
use std::io;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};
use std::thread;
use std::time::{Duration, Instant};

use umayado_core::SamplePos;
use umayado_supervisor::WorkerSupervisor;
use umayado_ui_model::eta::Progress;
use umayado_ui_model::jobs::JobId;
pub(crate) use umayado_ui_model::jobs::Stop;
use umayado_ui_model::projection::SettledTurns;
use umayado_ui_model::protocol::{HostCommand, JobSpec, Summary, WorkerEvent};

use crate::demo_data;

#[derive(Clone, Debug)]
pub(crate) enum FromWorker {
    Event(WorkerEvent),
    Exited { code: Option<i32> },
    CancelTimedOut,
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

fn report_spawn_failure(sink: &WorkerSink, job: JobId, error: &io::Error) {
    sink(
        job,
        FromWorker::Event(WorkerEvent::Refused(error.to_string())),
    );
    sink(job, FromWorker::Exited { code: None });
}

impl WorkerHost for ProcessWorkerHost {
    fn spawn(&mut self, job: JobId, spec: JobSpec, sink: WorkerSink) {
        let exited = Arc::new(AtomicBool::new(false));

        let event_sink = Arc::clone(&sink);
        let exit_sink = Arc::clone(&sink);
        let exit_exited = Arc::clone(&exited);
        let on_event = move |event| event_sink(job, FromWorker::Event(event));
        let on_exit = move |code| {
            if exit_exited.swap(true, Ordering::AcqRel) {
                return;
            }
            exit_sink(job, FromWorker::Exited { code });
        };
        match WorkerSupervisor::spawn(&self.program, on_event, on_exit) {
            Ok(supervisor) => {
                self.workers.insert(
                    job,
                    ProcessWorker {
                        supervisor: Some(supervisor),
                        exited,
                        sink: Arc::clone(&sink),
                    },
                );
                self.send_command(job, HostCommand::Start(Box::new(spec)));
            }
            Err(error) => {
                exited.store(true, Ordering::Release);
                report_spawn_failure(&sink, job, &error);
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
            fallback(job, FromWorker::Exited { code: None });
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
    let exit = |code: Option<i32>| {
        sink(job, FromWorker::Exited { code });
    };
    let handle_wait = |outcome: WaitOutcome| -> bool {
        match outcome {
            WaitOutcome::Elapsed => false,
            WaitOutcome::Killed => {
                exit(None);
                true
            }
            WaitOutcome::Command(HostCommand::Pause) => {
                emit(WorkerEvent::Paused);
                exit(Some(0));
                true
            }
            WaitOutcome::Command(HostCommand::Cancel) => {
                emit(WorkerEvent::Cancelled);
                exit(Some(0));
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
        exit(Some(0));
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
                exit(None);
                return;
            }
            WaitOutcome::Command(command) => match command {
                HostCommand::Pause => {
                    emit(WorkerEvent::Paused);
                    exit(Some(0));
                    return;
                }
                HostCommand::Cancel => {
                    emit(WorkerEvent::Cancelled);
                    exit(Some(0));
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
    exit(Some(0));
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;

    use umayado_ui_model::jobs::JobId;
    use umayado_ui_model::protocol::{JobPath, JournalPlace, ModelChoice, ModelSelection};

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
            vocabulary: umayado_ui_model::vocabulary::Vocabulary::new(),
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
    fn a_spawn_failure_reports_the_refusal_then_one_exit() {
        let (sink, receiver) = sink_channel();
        report_spawn_failure(&sink, JobId(1), &io::Error::other("no worker"));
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
            Some((JobId(1), FromWorker::Exited { code: None }))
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
            Some((JobId(1), FromWorker::Exited { code: None }))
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
            vocabulary: umayado_ui_model::vocabulary::Vocabulary::new(),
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
