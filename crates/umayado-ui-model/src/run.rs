//! What the user and the worker can do to a job, and what must follow.
//!
//! A job is active from the moment its worker is started until the worker has
//! exited. What the worker says last decides where the job goes then, so no
//! second worker can start while the first still holds the journal.

use std::mem;
use std::num::NonZeroU32;
use std::path::PathBuf;

use crate::protocol::{HostCommand, JobPath, JobSpec, Summary, WorkerEvent};
use crate::session::{Session, SessionStatus};
use crate::setup::job_spec;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct JobId(pub u64);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UiAction {
    DropFiles(Vec<PathBuf>),
    PickFile(PathBuf),
    SetOutput(PathBuf),
    Start(Box<JobSpec>),
    /// Opens a saved job without starting a worker.
    OpenSession {
        session: Box<Session>,
        journal: JobPath,
        journal_exists: bool,
    },
    /// Leaves a failed job on the transcript screen for the setup screen,
    /// keeping its recording and settings as the starting point.
    SetupAgain,
    /// Closes the open job and returns to idle without touching any file.
    Close,
    Pause,
    Resume,
    /// A second one, while the worker is still stopping, kills it.
    Cancel,
    /// The host's deadline for a cooperative cancel passed. Kills the worker
    /// if it is still the job that was stopping.
    CancelTimedOut(JobId),
    WorkerEvent {
        job: JobId,
        event: WorkerEvent,
    },
    /// The worker is gone, or could not be started. The supervisor sends this
    /// after the last event it could read from the pipe.
    WorkerExited {
        job: JobId,
        code: Option<i32>,
        journal_exists: bool,
    },
    JournalDiscarded(Result<(), String>),
    DismissBanner,
}

/// What the shell must do, in order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RunEffect {
    SpawnWorker(JobId),
    SendCommand(HostCommand),
    ForceKillWorker,
    DiscardJournal {
        job: Option<JobId>,
        spec: Box<JobSpec>,
    },
    SetSleepInhibit(bool),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Banner {
    Busy,
    OpenBusy,
}

impl Banner {
    #[must_use]
    pub const fn japanese(self) -> &'static str {
        match self {
            Self::Busy => {
                "処理中のためファイルを読み込めません。実行中の文字起こし処理は継続しています。"
            }
            Self::OpenBusy => "文字起こしが終わるか一時停止すると、別のセッションを開けます。",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Ending {
    Paused,
    Cancelled,
    Finished(Summary),
    Refused(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    LoadingModels,
    Transcribing,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cancellation {
    Waiting,
    Killing,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActiveJob {
    id: JobId,
    pub spec: JobSpec,
    pub stage: Stage,
    pub ending: Option<Ending>,
}

impl ActiveJob {
    #[must_use]
    pub fn id(&self) -> JobId {
        self.id
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Failure {
    /// The worker gave this reason.
    Refused(String),
    /// The worker exited without saying how the job ended, whatever its exit
    /// code: a worker killed with its job object exits with 0.
    Crashed { code: Option<i32> },
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum RunState {
    #[default]
    Idle,
    Running(ActiveJob),
    Pausing(ActiveJob),
    Paused(JobSpec),
    Discarding(JobSpec),
    Cancelling {
        job: ActiveJob,
        cancellation: Cancellation,
    },
    Completed {
        spec: JobSpec,
        summary: Summary,
    },
    Failed {
        spec: JobSpec,
        failure: Failure,
        resumable: bool,
    },
}

impl RunState {
    #[must_use]
    pub fn active_job(&self) -> Option<&ActiveJob> {
        match self {
            Self::Running(job) | Self::Pausing(job) | Self::Cancelling { job, .. } => Some(job),
            Self::Idle
            | Self::Paused(_)
            | Self::Discarding(_)
            | Self::Completed { .. }
            | Self::Failed { .. } => None,
        }
    }

    fn active_job_mut(&mut self) -> Option<&mut ActiveJob> {
        match self {
            Self::Running(job) | Self::Pausing(job) | Self::Cancelling { job, .. } => Some(job),
            Self::Idle
            | Self::Paused(_)
            | Self::Discarding(_)
            | Self::Completed { .. }
            | Self::Failed { .. } => None,
        }
    }

    /// The job that can go on with the settings it had. A failed job can go on
    /// whenever its journal is still there, whatever made it fail.
    #[must_use]
    pub fn resumable_job(&self) -> Option<&JobSpec> {
        match self {
            Self::Paused(spec)
            | Self::Failed {
                spec,
                resumable: true,
                ..
            } => Some(spec),
            _ => None,
        }
    }

    fn after_exit(self, code: Option<i32>, journal_exists: bool) -> (Self, Vec<RunEffect>) {
        let (job, cancelled) = match self {
            Self::Running(job) | Self::Pausing(job) => (job, false),
            Self::Cancelling { job, .. } => (job, true),
            other => return (other, Vec::new()),
        };
        let ActiveJob {
            id, spec, ending, ..
        } = job;
        if cancelled {
            return match ending {
                Some(Ending::Finished(summary)) => (Self::Completed { spec, summary }, Vec::new()),
                Some(Ending::Refused(reason)) => (
                    Self::Failed {
                        spec,
                        failure: Failure::Refused(reason),
                        resumable: journal_exists,
                    },
                    Vec::new(),
                ),
                _ => {
                    let discard = RunEffect::DiscardJournal {
                        job: Some(id),
                        spec: Box::new(spec.clone()),
                    };
                    (Self::Discarding(spec), vec![discard])
                }
            };
        }
        match ending {
            Some(Ending::Finished(summary)) => (Self::Completed { spec, summary }, Vec::new()),
            Some(Ending::Cancelled) if !journal_exists => (Self::Idle, Vec::new()),
            Some(Ending::Cancelled) => {
                let discard = RunEffect::DiscardJournal {
                    job: Some(id),
                    spec: Box::new(spec.clone()),
                };
                (Self::Discarding(spec), vec![discard])
            }
            Some(Ending::Paused) => (Self::Paused(spec), Vec::new()),
            Some(Ending::Refused(reason)) => (
                Self::Failed {
                    spec,
                    failure: Failure::Refused(reason),
                    resumable: journal_exists,
                },
                Vec::new(),
            ),
            None => (
                Self::Failed {
                    spec,
                    failure: Failure::Crashed { code },
                    resumable: journal_exists,
                },
                Vec::new(),
            ),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Run {
    state: RunState,
    next_job_id: u64,
    banner: Option<Banner>,
    threads: NonZeroU32,
}

impl Default for Run {
    fn default() -> Self {
        Self {
            state: RunState::default(),
            next_job_id: 0,
            banner: None,
            threads: NonZeroU32::MIN,
        }
    }
}

impl Run {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn with_threads(mut self, threads: NonZeroU32) -> Self {
        self.threads = threads;
        self
    }

    #[must_use]
    pub fn threads(&self) -> NonZeroU32 {
        self.threads
    }

    #[must_use]
    pub fn state(&self) -> &RunState {
        &self.state
    }

    #[must_use]
    pub fn banner(&self) -> Option<Banner> {
        self.banner
    }

    pub fn refuse_busy(&mut self) {
        self.banner = Some(Banner::Busy);
    }

    /// Takes one action and returns what the shell must do for it. An action
    /// that makes no sense in the current state changes nothing.
    pub fn handle(&mut self, action: UiAction) -> Vec<RunEffect> {
        self.handle_with_acceptance(action).0
    }

    /// Like [`Self::handle`], and also says whether a `PickFile`, `DropFiles`
    /// or `OpenSession` action replaced the chosen recording. Other actions
    /// report `false`.
    pub fn handle_with_acceptance(&mut self, action: UiAction) -> (Vec<RunEffect>, bool) {
        let was_active = self.state.active_job().is_some();
        let (mut effects, accepted) = self.step(action);
        let is_active = self.state.active_job().is_some();
        if was_active != is_active {
            effects.insert(0, RunEffect::SetSleepInhibit(is_active));
        }
        (effects, accepted)
    }

    fn step(&mut self, action: UiAction) -> (Vec<RunEffect>, bool) {
        match action {
            UiAction::DropFiles(_) | UiAction::PickFile(_) | UiAction::SetOutput(_) => {
                (Vec::new(), false)
            }
            UiAction::Start(spec) => {
                if self.is_busy() {
                    return (Vec::new(), false);
                }
                (self.run(*spec), false)
            }
            UiAction::OpenSession {
                session,
                journal,
                journal_exists,
            } => self.open_session(session, journal, journal_exists),
            UiAction::SetupAgain => (self.setup_again(), false),
            UiAction::Close => (self.close(), false),
            UiAction::Resume => match self.state.resumable_job().cloned() {
                Some(spec) => (self.run(spec), false),
                None => (Vec::new(), false),
            },
            UiAction::Pause => match mem::take(&mut self.state) {
                RunState::Running(job) => {
                    self.state = RunState::Pausing(job);
                    (vec![RunEffect::SendCommand(HostCommand::Pause)], false)
                }
                other => (self.stay(other), false),
            },
            UiAction::Cancel => (self.cancel(), false),
            UiAction::CancelTimedOut(id) => (self.cancel_timed_out(id), false),
            UiAction::WorkerEvent { job, event } => {
                if let Some(active) = self.state.active_job_mut()
                    && active.id == job
                {
                    hear(active, event);
                }
                (Vec::new(), false)
            }
            UiAction::WorkerExited {
                job,
                code,
                journal_exists,
            } => {
                if self.state.active_job().map(|active| active.id) != Some(job) {
                    return (Vec::new(), false);
                }
                let was_active = self.state.active_job().is_some();
                let (state, effects) = mem::take(&mut self.state).after_exit(code, journal_exists);
                self.state = state;
                if was_active && matches!(self.banner, Some(Banner::Busy | Banner::OpenBusy)) {
                    self.banner = None;
                }
                (effects, false)
            }
            UiAction::JournalDiscarded(result) => match mem::take(&mut self.state) {
                RunState::Discarding(spec) => {
                    if matches!(self.banner, Some(Banner::Busy | Banner::OpenBusy)) {
                        self.banner = None;
                    }
                    match result {
                        Ok(()) => {
                            self.state = RunState::Idle;
                        }
                        Err(reason) => {
                            self.state = RunState::Failed {
                                spec,
                                failure: Failure::Refused(reason),
                                resumable: true,
                            };
                        }
                    }
                    (Vec::new(), false)
                }
                other => (self.stay(other), false),
            },
            UiAction::DismissBanner => {
                self.banner = None;
                (Vec::new(), false)
            }
        }
    }

    fn refuse(&mut self, banner: Banner) -> Vec<RunEffect> {
        self.banner = Some(banner);
        Vec::new()
    }

    fn stay(&mut self, state: RunState) -> Vec<RunEffect> {
        self.state = state;
        Vec::new()
    }

    /// Whether a job still holds the run, so a new file would be refused.
    #[must_use]
    pub fn is_busy(&self) -> bool {
        self.state.active_job().is_some() || matches!(self.state, RunState::Discarding(_))
    }

    fn open_session(
        &mut self,
        session: Box<Session>,
        journal: JobPath,
        journal_exists: bool,
    ) -> (Vec<RunEffect>, bool) {
        if self.is_busy() {
            return (self.refuse(Banner::OpenBusy), false);
        }
        let spec = job_spec(&session, journal, self.threads);
        let status = session.status.clone();
        self.banner = None;
        self.state = match status {
            SessionStatus::Interrupted { .. } => RunState::Paused(spec),
            SessionStatus::Failed { failure, .. } => RunState::Failed {
                spec,
                failure,
                resumable: journal_exists,
            },
            SessionStatus::Done {
                lines,
                length,
                skipped,
            } => RunState::Completed {
                spec,
                summary: Summary {
                    lines,
                    length,
                    skipped,
                },
            },
        };
        (Vec::new(), true)
    }

    fn setup_again(&mut self) -> Vec<RunEffect> {
        match mem::take(&mut self.state) {
            RunState::Failed {
                resumable: true, ..
            } => {
                self.banner = None;
                self.state = RunState::Idle;
                Vec::new()
            }
            other => self.stay(other),
        }
    }

    fn close(&mut self) -> Vec<RunEffect> {
        if matches!(
            &self.state,
            RunState::Paused(_) | RunState::Completed { .. } | RunState::Failed { .. }
        ) {
            self.state = RunState::Idle;
            self.banner = None;
        }
        Vec::new()
    }

    fn run(&mut self, spec: JobSpec) -> Vec<RunEffect> {
        self.banner = None;
        self.next_job_id = self.next_job_id.saturating_add(1);
        let id = JobId(self.next_job_id);
        self.state = RunState::Running(ActiveJob {
            id,
            spec,
            stage: Stage::LoadingModels,
            ending: None,
        });
        vec![RunEffect::SpawnWorker(id)]
    }

    fn cancel(&mut self) -> Vec<RunEffect> {
        match mem::take(&mut self.state) {
            RunState::Running(job) | RunState::Pausing(job) => {
                self.state = RunState::Cancelling {
                    job,
                    cancellation: Cancellation::Waiting,
                };
                vec![RunEffect::SendCommand(HostCommand::Cancel)]
            }
            RunState::Cancelling { job, cancellation } => self.kill(job, cancellation),
            RunState::Paused(spec) => {
                self.state = RunState::Discarding(spec.clone());
                vec![RunEffect::DiscardJournal {
                    job: None,
                    spec: Box::new(spec),
                }]
            }
            other => self.stay(other),
        }
    }

    fn cancel_timed_out(&mut self, id: JobId) -> Vec<RunEffect> {
        match mem::take(&mut self.state) {
            RunState::Cancelling { job, cancellation } if job.id == id => {
                self.kill(job, cancellation)
            }
            other => self.stay(other),
        }
    }

    fn kill(&mut self, job: ActiveJob, cancellation: Cancellation) -> Vec<RunEffect> {
        match cancellation {
            Cancellation::Waiting => {
                self.state = RunState::Cancelling {
                    job,
                    cancellation: Cancellation::Killing,
                };
                vec![RunEffect::ForceKillWorker]
            }
            Cancellation::Killing => self.stay(RunState::Cancelling { job, cancellation }),
        }
    }
}

fn hear(job: &mut ActiveJob, event: WorkerEvent) {
    let ending = match event {
        WorkerEvent::Ready => {
            if job.stage == Stage::LoadingModels {
                job.stage = Stage::Transcribing;
            }
            return;
        }
        WorkerEvent::Progress(_) | WorkerEvent::RegionHeard(_) | WorkerEvent::TurnsSettled(_) => {
            return;
        }
        WorkerEvent::Paused => Ending::Paused,
        WorkerEvent::Cancelled => Ending::Cancelled,
        WorkerEvent::Finished(summary) => Ending::Finished(summary),
        WorkerEvent::Refused(reason) => Ending::Refused(reason),
    };
    job.ending.get_or_insert(ending);
}

#[cfg(test)]
#[path = "run_tests.rs"]
mod tests;
