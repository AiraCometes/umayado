//! What the user and the worker can do to a job, and what must follow.
//!
//! A job is active from the moment its worker is started until the worker has
//! exited. What the worker says last decides where the job goes then, so no
//! second worker can start while the first still holds the journal.

use std::mem;
use std::path::PathBuf;

use crate::protocol::{HostCommand, JobPath, JobSpec, ModelSelection, Summary, WorkerEvent};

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
    /// if it is still stopping.
    CancelTimedOut,
    WorkerEvent(WorkerEvent),
    /// The worker is gone, or could not be started. The supervisor sends this
    /// after the last event it could read from the pipe.
    WorkerExited {
        code: Option<i32>,
        /// Whether the job's journal is beside its output.
        journal_exists: bool,
    },
    DismissBanner,
}

/// What the shell must do, in order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SessionEffect {
    SpawnWorker,
    SendCommand(HostCommand),
    ForceKillWorker,
    SetSleepInhibit(bool),
}

/// Why nothing happened. Shown in place of the timeline strip.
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

/// How the worker said the job ended.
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

/// Where cancelling the job is in stopping its worker.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cancellation {
    /// The worker has been asked to stop and may still say how it ended.
    Waiting,
    /// The worker is being killed.
    Killing,
}

/// A job whose worker has not exited.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActiveJob {
    pub spec: JobSpec,
    pub stage: Stage,
    /// Set once the worker has nothing left to do but exit.
    pub ending: Option<Ending>,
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
    /// The job whose worker is alive, if any.
    #[must_use]
    pub fn active_job(&self) -> Option<&ActiveJob> {
        match self {
            Self::Running(job) | Self::Pausing(job) | Self::Cancelling { job, .. } => Some(job),
            Self::Idle | Self::Paused(_) | Self::Completed { .. } | Self::Failed { .. } => None,
        }
    }

    fn active_job_mut(&mut self) -> Option<&mut ActiveJob> {
        match self {
            Self::Running(job) | Self::Pausing(job) | Self::Cancelling { job, .. } => Some(job),
            Self::Idle | Self::Paused(_) | Self::Completed { .. } | Self::Failed { .. } => None,
        }
    }

    /// The job that [`UiAction::Resume`] would go on with, if any.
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

    /// Where the job goes when its worker exits.
    fn after_exit(self, code: Option<i32>, resumable: bool) -> Self {
        let (job, cancellation) = match self {
            Self::Running(job) | Self::Pausing(job) => (job, None),
            Self::Cancelling { job, cancellation } => (job, Some(cancellation)),
            other => return other,
        };
        let ActiveJob { spec, ending, .. } = job;
        let failure = match ending {
            // The transcript is in place even when a cancel came too late.
            Some(Ending::Finished(summary)) => return Self::Completed { spec, summary },
            Some(Ending::Cancelled) => return Self::Idle,
            Some(_) if cancellation.is_some() => return Self::Idle,
            None if cancellation == Some(Cancellation::Killing) => return Self::Idle,
            Some(Ending::Paused) => return Self::Paused(spec),
            Some(Ending::Refused(reason)) => Failure::Refused(reason),
            None => Failure::Crashed { code },
        };
        Self::Failed {
            spec,
            failure,
            resumable,
        }
    }
}

/// The one window's job, the choices for the next one, and the banner.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Session {
    state: SessionState,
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

    /// The recording that [`UiAction::Start`] would take.
    #[must_use]
    pub fn input(&self) -> Option<&JobPath> {
        self.input.as_ref()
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
                (Some(_), false) if self.state.active_job().is_some() => self.refuse(Banner::Busy),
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
            UiAction::CancelTimedOut => self.cancel_timed_out(),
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
                self.state = mem::take(&mut self.state).after_exit(code, journal_exists);
                if was_active && self.banner == Some(Banner::Busy) {
                    self.banner = None;
                }
                Vec::new()
            }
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

    /// Takes `path` for the next job. A paused job it replaces keeps its
    /// journal, so choosing that recording again goes on from there.
    fn choose(&mut self, path: PathBuf) -> Vec<SessionEffect> {
        if self.state.active_job().is_some() {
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
        if self.state.active_job().is_some() {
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

    /// The command goes into the pipe at once, so a pause or cancel that comes
    /// before the worker is up is still read after it.
    fn run(&mut self, spec: JobSpec) -> Vec<SessionEffect> {
        self.banner = None;
        self.state = SessionState::Running(ActiveJob {
            spec: spec.clone(),
            stage: Stage::LoadingModels,
            ending: None,
        });
        vec![
            SessionEffect::SpawnWorker,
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
            SessionState::Paused(_) => self.stay(SessionState::Idle),
            other => self.stay(other),
        }
    }

    fn cancel_timed_out(&mut self) -> Vec<SessionEffect> {
        match mem::take(&mut self.state) {
            SessionState::Cancelling { job, cancellation } => self.kill(job, cancellation),
            other => self.stay(other),
        }
    }

    /// Force-kills the worker once, whether a second cancel or the host's
    /// timeout asked for it.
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
