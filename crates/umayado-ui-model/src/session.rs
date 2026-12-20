//! What the user and the worker can do to a job, and what must follow.
//!
//! A job is active from the moment its worker is started until the worker has
//! exited. What the worker says last decides where the job goes then, so no
//! second worker can start while the first still holds the journal.

use std::mem;
use std::path::PathBuf;

use crate::protocol::{HostCommand, JobPath, JobSpec, ModelSelection, Summary, WorkerEvent};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct JobId(pub u64);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UiAction {
    DropFiles(Vec<PathBuf>),
    PickFile(PathBuf),
    SelectModels(ModelSelection),
    Start,
    Pause,
    Resume,
    /// A second one, while the worker is still stopping, kills it.
    Cancel,
    /// The host's deadline for a cooperative cancel passed. Kills the worker
    /// if it is still the job that was stopping.
    CancelTimedOut(JobId),
    WorkerEvent(WorkerEvent),
    /// The worker is gone, or could not be started. The supervisor sends this
    /// after the last event it could read from the pipe.
    WorkerExited {
        code: Option<i32>,
        journal_exists: bool,
    },
    JournalDiscarded(Result<(), String>),
    DismissBanner,
}

/// What the shell must do, in order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SessionEffect {
    SpawnWorker(JobId),
    SendCommand(HostCommand),
    ForceKillWorker,
    DiscardJournal(JobSpec),
    SetSleepInhibit(bool),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Banner {
    Busy,
    ManyFiles,
    PathNotUnicode,
    NoInput,
    NoModels,
}

impl Banner {
    #[must_use]
    pub const fn japanese(self) -> &'static str {
        match self {
            Self::Busy => {
                "処理中のため、ファイルを受け付けませんでした。今の文字起こしは続いています。"
            }
            Self::ManyFiles => "ファイルは 1 つずつ指定してください。",
            Self::PathNotUnicode => {
                "ファイル名に扱えない文字があります。名前を変えてからもう一度指定してください。"
            }
            Self::NoInput => "音声ファイルを指定してください。",
            Self::NoModels => "モデルを選んでください。",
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
pub enum SessionState {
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

impl SessionState {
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

    fn after_exit(self, code: Option<i32>, journal_exists: bool) -> (Self, Vec<SessionEffect>) {
        let (job, cancelled) = match self {
            Self::Running(job) | Self::Pausing(job) => (job, false),
            Self::Cancelling { job, .. } => (job, true),
            other => return (other, Vec::new()),
        };
        let ActiveJob { spec, ending, .. } = job;
        if cancelled {
            return match ending {
                Some(Ending::Finished(summary)) => (Self::Completed { spec, summary }, Vec::new()),
                _ if !journal_exists => (Self::Idle, Vec::new()),
                Some(Ending::Refused(reason)) => (
                    Self::Failed {
                        spec,
                        failure: Failure::Refused(reason),
                        resumable: true,
                    },
                    Vec::new(),
                ),
                _ => {
                    let discard = SessionEffect::DiscardJournal(spec.clone());
                    (Self::Discarding(spec), vec![discard])
                }
            };
        }
        match ending {
            Some(Ending::Finished(summary)) => (Self::Completed { spec, summary }, Vec::new()),
            Some(Ending::Cancelled) if !journal_exists => (Self::Idle, Vec::new()),
            Some(Ending::Cancelled) => {
                let discard = SessionEffect::DiscardJournal(spec.clone());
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

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Session {
    state: SessionState,
    next_job_id: u64,
    input: Option<JobPath>,
    models: Option<ModelSelection>,
    banner: Option<Banner>,
}

impl Session {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn state(&self) -> &SessionState {
        &self.state
    }

    #[must_use]
    pub fn input(&self) -> Option<&JobPath> {
        self.input.as_ref()
    }

    /// The chosen recording when a job can be set up: the session is idle, or
    /// the last job failed and setting it up again can help. A refused job
    /// needs its settings back even with a journal, since a journal made with
    /// other models is one reason to refuse.
    #[must_use]
    pub fn setup_input(&self) -> Option<&JobPath> {
        match &self.state {
            SessionState::Idle
            | SessionState::Failed {
                resumable: false, ..
            }
            | SessionState::Failed {
                failure: Failure::Refused(_),
                ..
            } => self.input.as_ref(),
            SessionState::Running(_)
            | SessionState::Pausing(_)
            | SessionState::Paused(_)
            | SessionState::Discarding(_)
            | SessionState::Cancelling { .. }
            | SessionState::Completed { .. }
            | SessionState::Failed {
                failure: Failure::Crashed { .. },
                resumable: true,
                ..
            } => None,
        }
    }

    #[must_use]
    pub fn models(&self) -> Option<&ModelSelection> {
        self.models.as_ref()
    }

    #[must_use]
    pub fn banner(&self) -> Option<Banner> {
        self.banner
    }

    /// Takes one action and returns what the shell must do for it. An action
    /// that makes no sense in the current state changes nothing.
    pub fn handle(&mut self, action: UiAction) -> Vec<SessionEffect> {
        let was_active = self.state.active_job().is_some();
        let mut effects = self.step(action);
        let is_active = self.state.active_job().is_some();
        if was_active != is_active {
            effects.insert(0, SessionEffect::SetSleepInhibit(is_active));
        }
        effects
    }

    fn step(&mut self, action: UiAction) -> Vec<SessionEffect> {
        match action {
            UiAction::DropFiles(mut paths) => match (paths.pop(), paths.is_empty()) {
                (None, _) => Vec::new(),
                (Some(path), true) => self.choose(path),
                (Some(_), false) if self.is_busy() => self.refuse(Banner::Busy),
                (Some(_), false) => self.refuse(Banner::ManyFiles),
            },
            UiAction::PickFile(path) => self.choose(path),
            UiAction::SelectModels(models) => {
                self.models = Some(models);
                self.banner = self.banner.filter(|banner| *banner != Banner::NoModels);
                Vec::new()
            }
            UiAction::Start => self.start(),
            UiAction::Resume => match self.state.resumable_job().cloned() {
                Some(spec) => self.run(spec),
                None => Vec::new(),
            },
            UiAction::Pause => match mem::take(&mut self.state) {
                SessionState::Running(job) => {
                    self.state = SessionState::Pausing(job);
                    vec![SessionEffect::SendCommand(HostCommand::Pause)]
                }
                other => self.stay(other),
            },
            UiAction::Cancel => self.cancel(),
            UiAction::CancelTimedOut(id) => self.cancel_timed_out(id),
            UiAction::WorkerEvent(event) => {
                if let Some(job) = self.state.active_job_mut() {
                    hear(job, event);
                }
                Vec::new()
            }
            UiAction::WorkerExited {
                code,
                journal_exists,
            } => {
                let was_active = self.state.active_job().is_some();
                let (state, effects) = mem::take(&mut self.state).after_exit(code, journal_exists);
                self.state = state;
                if was_active && self.banner == Some(Banner::Busy) {
                    self.banner = None;
                }
                effects
            }
            UiAction::JournalDiscarded(result) => match mem::take(&mut self.state) {
                SessionState::Discarding(spec) => {
                    if self.banner == Some(Banner::Busy) {
                        self.banner = None;
                    }
                    match result {
                        Ok(()) => {
                            self.state = SessionState::Idle;
                        }
                        Err(reason) => {
                            self.state = SessionState::Failed {
                                spec,
                                failure: Failure::Refused(reason),
                                resumable: true,
                            };
                        }
                    }
                    Vec::new()
                }
                other => self.stay(other),
            },
            UiAction::DismissBanner => {
                self.banner = None;
                Vec::new()
            }
        }
    }

    fn refuse(&mut self, banner: Banner) -> Vec<SessionEffect> {
        self.banner = Some(banner);
        Vec::new()
    }

    fn stay(&mut self, state: SessionState) -> Vec<SessionEffect> {
        self.state = state;
        Vec::new()
    }

    /// Whether a job still holds the session, so a new file would be refused.
    #[must_use]
    pub fn is_busy(&self) -> bool {
        self.state.active_job().is_some() || matches!(self.state, SessionState::Discarding(_))
    }

    fn choose(&mut self, path: PathBuf) -> Vec<SessionEffect> {
        if self.is_busy() {
            return self.refuse(Banner::Busy);
        }
        match JobPath::try_from(path) {
            Err(_) => self.refuse(Banner::PathNotUnicode),
            Ok(input) => {
                self.input = Some(input);
                self.banner = None;
                self.stay(SessionState::Idle)
            }
        }
    }

    fn start(&mut self) -> Vec<SessionEffect> {
        if self.is_busy() {
            return Vec::new();
        }
        let Some(input) = self.input.clone() else {
            return self.refuse(Banner::NoInput);
        };
        let Some(models) = self.models.clone() else {
            return self.refuse(Banner::NoModels);
        };
        self.run(JobSpec {
            output: input.default_output(),
            input,
            models,
        })
    }

    fn run(&mut self, spec: JobSpec) -> Vec<SessionEffect> {
        self.banner = None;
        self.next_job_id = self.next_job_id.saturating_add(1);
        let id = JobId(self.next_job_id);
        self.state = SessionState::Running(ActiveJob {
            id,
            spec: spec.clone(),
            stage: Stage::LoadingModels,
            ending: None,
        });
        vec![
            SessionEffect::SpawnWorker(id),
            SessionEffect::SendCommand(HostCommand::Start(spec)),
        ]
    }

    fn cancel(&mut self) -> Vec<SessionEffect> {
        match mem::take(&mut self.state) {
            SessionState::Running(job) | SessionState::Pausing(job) => {
                self.state = SessionState::Cancelling {
                    job,
                    cancellation: Cancellation::Waiting,
                };
                vec![SessionEffect::SendCommand(HostCommand::Cancel)]
            }
            SessionState::Cancelling { job, cancellation } => self.kill(job, cancellation),
            SessionState::Paused(spec) => {
                self.state = SessionState::Discarding(spec.clone());
                vec![SessionEffect::DiscardJournal(spec)]
            }
            other => self.stay(other),
        }
    }

    fn cancel_timed_out(&mut self, id: JobId) -> Vec<SessionEffect> {
        match mem::take(&mut self.state) {
            SessionState::Cancelling { job, cancellation } if job.id == id => {
                self.kill(job, cancellation)
            }
            other => self.stay(other),
        }
    }

    fn kill(&mut self, job: ActiveJob, cancellation: Cancellation) -> Vec<SessionEffect> {
        match cancellation {
            Cancellation::Waiting => {
                self.state = SessionState::Cancelling {
                    job,
                    cancellation: Cancellation::Killing,
                };
                vec![SessionEffect::ForceKillWorker]
            }
            Cancellation::Killing => self.stay(SessionState::Cancelling { job, cancellation }),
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
#[path = "session_tests.rs"]
mod tests;
