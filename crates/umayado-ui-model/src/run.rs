//! What the user and the worker can do to a job, and what must follow.
//!
//! A job is active from the moment its worker is started until the worker has
//! exited. What the worker says last decides where the job goes then, so no
//! second worker can start while the first still holds the journal.

use std::mem;
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};

use crate::protocol::{
    HostCommand, JobPath, JobSpec, JournalPlace, ModelSelection, Summary, WorkerEvent,
};
use crate::session::{Session, SessionStatus};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct JobId(pub u64);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OutputNameError {
    Empty,
    TooLong,
    ReservedName,
    ForbiddenChar,
    TrailingDot,
}

impl OutputNameError {
    #[must_use]
    pub const fn japanese(&self) -> &'static str {
        match self {
            Self::Empty => "出力ファイル名を入力してください。",
            Self::TooLong => "出力ファイル名が長すぎます。",
            Self::ReservedName => {
                "出力ファイル名に \".\"や \"..\" 、予約された名前は使用できません。"
            }
            Self::ForbiddenChar => "ファイル名に扱えない文字が含まれています。",
            Self::TrailingDot => "ファイル名の末尾に . や空白は置けません。",
        }
    }
}

/// Leaves 5 UTF-16 code units for the `.rsm` and `.part` sidecar suffixes
/// within Windows' 255-unit file name component limit.
const MAX_OUTPUT_NAME_UTF16: usize = 250;

/// Joins a user-typed file name onto `dir` after checking it is a plain file
/// name that Windows and the worker can both open.
pub fn compose_output_path(dir: &Path, file_name: &str) -> Result<PathBuf, OutputNameError> {
    if file_name.chars().any(|ch| ch <= '\u{001F}') {
        return Err(OutputNameError::ForbiddenChar);
    }
    let trimmed = file_name.trim();
    if trimmed.is_empty() {
        return Err(OutputNameError::Empty);
    }
    if trimmed.encode_utf16().count() > MAX_OUTPUT_NAME_UTF16 {
        return Err(OutputNameError::TooLong);
    }
    if trimmed == "." || trimmed == ".." {
        return Err(OutputNameError::ReservedName);
    }
    if file_name.trim_end().len() != file_name.len() || trimmed.ends_with('.') {
        return Err(OutputNameError::TrailingDot);
    }
    if trimmed
        .chars()
        .any(|ch| matches!(ch, '/' | '\\' | '<' | '>' | ':' | '"' | '|' | '?' | '*'))
    {
        return Err(OutputNameError::ForbiddenChar);
    }
    if is_reserved_device_name(trimmed) {
        return Err(OutputNameError::ReservedName);
    }
    Ok(dir.join(trimmed))
}

fn is_reserved_device_name(name: &str) -> bool {
    let (stem, _) = name.split_once('.').unwrap_or((name, ""));
    let stem = stem.trim_end().to_ascii_uppercase();
    if matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL") {
        return true;
    }
    let Some(rest) = stem
        .strip_prefix("COM")
        .or_else(|| stem.strip_prefix("LPT"))
    else {
        return false;
    };
    matches!(
        rest,
        "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "\u{00B9}" | "\u{00B2}" | "\u{00B3}"
    )
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UiAction {
    DropFiles(Vec<PathBuf>),
    PickFile(PathBuf),
    SetOutput(PathBuf),
    SelectModels(ModelSelection),
    Start(JournalPlace),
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
pub enum RunEffect {
    SpawnWorker(JobId),
    SendCommand(HostCommand),
    ForceKillWorker,
    DiscardJournal(Box<JobSpec>),
    SetSleepInhibit(bool),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Banner {
    Busy,
    OpenBusy,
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
                "処理中のためファイルを読み込めません。実行中の文字起こし処理は継続しています。"
            }
            Self::OpenBusy => "文字起こしが終わるか一時停止すると、別のセッションを開けます。",
            Self::ManyFiles => "ファイルは 1 つずつ指定してください。",
            Self::PathNotUnicode => {
                "ファイル名が扱えない文字を含んでいます。名前を変えてからもう一度指定してください。"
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
        let ActiveJob { spec, ending, .. } = job;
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
                    let discard = RunEffect::DiscardJournal(Box::new(spec.clone()));
                    (Self::Discarding(spec), vec![discard])
                }
            };
        }
        match ending {
            Some(Ending::Finished(summary)) => (Self::Completed { spec, summary }, Vec::new()),
            Some(Ending::Cancelled) if !journal_exists => (Self::Idle, Vec::new()),
            Some(Ending::Cancelled) => {
                let discard = RunEffect::DiscardJournal(Box::new(spec.clone()));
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
struct ChosenPaths {
    input: JobPath,
    output: JobPath,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Run {
    state: RunState,
    next_job_id: u64,
    chosen: Option<ChosenPaths>,
    models: Option<ModelSelection>,
    banner: Option<Banner>,
    threads: NonZeroU32,
}

impl Default for Run {
    fn default() -> Self {
        Self {
            state: RunState::default(),
            next_job_id: 0,
            chosen: None,
            models: None,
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
    pub fn state(&self) -> &RunState {
        &self.state
    }

    #[must_use]
    pub fn input(&self) -> Option<&JobPath> {
        self.chosen.as_ref().map(|chosen| &chosen.input)
    }

    #[must_use]
    pub fn output(&self) -> Option<&JobPath> {
        self.chosen.as_ref().map(|chosen| &chosen.output)
    }

    /// The chosen recording when a job can be set up: the run is idle, or
    /// the last job failed and cannot simply go on.
    #[must_use]
    pub fn setup_input(&self) -> Option<&JobPath> {
        match &self.state {
            RunState::Idle | RunState::Failed { .. } if self.state.resumable_job().is_none() => {
                self.input()
            }
            _ => None,
        }
    }

    #[must_use]
    pub fn setup_output(&self) -> Option<&JobPath> {
        self.setup_input()?;
        self.output()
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
            UiAction::DropFiles(mut paths) => match (paths.pop(), paths.is_empty()) {
                (None, _) => (Vec::new(), false),
                (Some(path), true) => self.choose(path),
                (Some(_), false) if self.is_busy() => (self.refuse(Banner::Busy), false),
                (Some(_), false) => (self.refuse(Banner::ManyFiles), false),
            },
            UiAction::PickFile(path) => self.choose(path),
            UiAction::SetOutput(path) => (self.set_output(path), false),
            UiAction::SelectModels(models) => {
                self.models = Some(models);
                self.banner = self.banner.filter(|banner| *banner != Banner::NoModels);
                (Vec::new(), false)
            }
            UiAction::Start(journal) => (self.start(journal), false),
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
            UiAction::WorkerEvent(event) => {
                if let Some(job) = self.state.active_job_mut() {
                    hear(job, event);
                }
                (Vec::new(), false)
            }
            UiAction::WorkerExited {
                code,
                journal_exists,
            } => {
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

    fn choose(&mut self, path: PathBuf) -> (Vec<RunEffect>, bool) {
        if self.is_busy() {
            return (self.refuse(Banner::Busy), false);
        }
        match JobPath::try_from(path) {
            Err(_) => (self.refuse(Banner::PathNotUnicode), false),
            Ok(input) => {
                let output = input.default_output();
                self.chosen = Some(ChosenPaths { input, output });
                self.banner = None;
                (self.stay(RunState::Idle), true)
            }
        }
    }

    fn set_output(&mut self, path: PathBuf) -> Vec<RunEffect> {
        if self.is_busy() {
            return self.refuse(Banner::Busy);
        }
        let Some(chosen) = self.chosen.as_mut() else {
            return Vec::new();
        };
        match JobPath::try_from(path) {
            Err(_) => self.refuse(Banner::PathNotUnicode),
            Ok(output) => {
                chosen.output = output;
                self.banner = self
                    .banner
                    .filter(|banner| !matches!(banner, Banner::PathNotUnicode | Banner::NoInput));
                Vec::new()
            }
        }
    }

    fn start(&mut self, journal: JournalPlace) -> Vec<RunEffect> {
        if self.is_busy() {
            return Vec::new();
        }
        let Some(chosen) = self.chosen.clone() else {
            return self.refuse(Banner::NoInput);
        };
        let Some(models) = self.models.clone() else {
            return self.refuse(Banner::NoModels);
        };
        self.run(JobSpec {
            input: chosen.input,
            output: chosen.output,
            models,
            threads: self.threads,
            journal,
        })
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
        let Session {
            recording,
            output,
            models,
            status,
            ..
        } = *session;
        let spec = JobSpec {
            input: JobPath::from(recording),
            output: JobPath::from(output),
            models: models.clone(),
            threads: self.threads,
            journal: JournalPlace::Kept(journal),
        };
        self.chosen = Some(ChosenPaths {
            input: spec.input.clone(),
            output: spec.output.clone(),
        });
        self.models = Some(models);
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
                spec,
                resumable: true,
                ..
            } => {
                self.chosen = Some(ChosenPaths {
                    input: spec.input,
                    output: spec.output,
                });
                self.models = Some(spec.models);
                self.banner = None;
                self.state = RunState::Idle;
                Vec::new()
            }
            other => self.stay(other),
        }
    }

    pub fn clear_setup(&mut self) {
        if matches!(self.state, RunState::Idle) {
            self.chosen = None;
            self.banner = None;
        }
    }

    fn close(&mut self) -> Vec<RunEffect> {
        if matches!(
            &self.state,
            RunState::Paused(_) | RunState::Completed { .. } | RunState::Failed { .. }
        ) {
            self.state = RunState::Idle;
            self.chosen = None;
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
            spec: spec.clone(),
            stage: Stage::LoadingModels,
            ending: None,
        });
        vec![
            RunEffect::SpawnWorker(id),
            RunEffect::SendCommand(HostCommand::Start(Box::new(spec))),
        ]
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
                vec![RunEffect::DiscardJournal(Box::new(spec))]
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
