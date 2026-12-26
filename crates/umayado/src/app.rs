use std::cell::{Cell, RefCell};
use std::fs;
use std::io;
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};

use umayado_ui_model::eta::Progress;
use umayado_ui_model::projection::{HeardRegion, SettledTurns};
use umayado_ui_model::protocol::{
    JournalPlace, ModelChoice, ModelSelection, SkippedAudio, Summary as WireSummary, WorkerEvent,
};
use umayado_ui_model::shelf::LocalTime;

use crate::core::{SamplePos, Span};
use crate::decode::{AudioSource, Damage};
use crate::engine::{CancelFlag, Diarization, Engine, Model, Task};
use crate::models::{Catalog, ModelSource, PinnedModel, Selector};
use crate::pipeline::{self, PipelineError, Region};
use crate::refuse::Refusal;
use crate::resume::{
    self, Ending, Journal, Key, Resume, ResumeSpeakers, Retention, SettleOutcome, StateError,
    StreamObserver,
};
use crate::speakers::{Recognition, Turn};

/// The models a job uses.
#[derive(Clone, Debug)]
pub struct Models {
    pub asr: ModelSource,
    pub vad: ModelSource,
    /// Names the speaker of every line when given.
    pub diarization: Option<ModelSource>,
}

/// What a finished run wrote.
#[derive(Debug)]
pub struct Summary {
    /// How many lines the transcript holds. A line is an utterance, or the part
    /// of one that a speaker said.
    pub count: usize,
    /// Where the audio read ended on the 16 kHz timeline, which is its length.
    pub length: SamplePos,
    pub output: PathBuf,
    /// What the decoder had to skip.
    pub damage: Option<Damage>,
    pub max_window_samples: u64,
    /// How many regions, including blank ones, reused their text from an
    /// earlier run of the same command instead of the ASR.
    pub recalled: usize,
}

/// Transcribes `input` into `output`.
///
/// Only the selected files are loaded. On Windows, selecting a model by ID
/// or path fails if another process has that file open for writing.
/// Windows prevents writes, moves, and deletions while the job holds the file.
///
/// # Errors
///
/// Returns a [`Refusal`] when transcription or publication fails. Saved
/// recognition can be reused on the next run with the same input and settings.
pub fn transcribe(
    input: &Path,
    asr_model: impl Into<ModelSource>,
    vad_model: impl Into<ModelSource>,
    output: &Path,
    dll: &Path,
    progress: &mut dyn FnMut(SamplePos, Option<SamplePos>),
) -> Result<Summary, Refusal> {
    let models = Models {
        asr: asr_model.into(),
        vad: vad_model.into(),
        diarization: None,
    };
    transcribe_with(input, models, output, dll, progress)
}

/// Transcribes `input` into `output` like [`transcribe`], and names the speaker
/// of every line when `models` has a diarization model.
///
/// # Errors
///
/// Returns a [`Refusal`] for the same reasons as [`transcribe`].
pub fn transcribe_with(
    input: &Path,
    models: Models,
    output: &Path,
    dll: &Path,
    progress: &mut dyn FnMut(SamplePos, Option<SamplePos>),
) -> Result<Summary, Refusal> {
    match run_job(
        JobRun {
            input,
            models,
            output,
            place: &JournalPlace::BesideOutput,
            dll,
            control: None,
            observer: None,
            threads: Engine::worker_threads(),
        },
        progress,
    )? {
        StreamOutcome::Finished(summary) => Ok(summary),
        StreamOutcome::Paused | StreamOutcome::Cancelled => Err(Refusal::Internal {
            detail: String::from("中断要求のない処理が中断されました"),
        }),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StopKind {
    /// Stop and keep the `.rsm` journal so the job can resume later.
    Pause,
    /// Stop and discard the `.rsm` journal.
    Cancel,
}

/// The flag another thread raises to stop a streaming job.
///
/// Clones share one control. [`Self::pause`] keeps the journal; [`Self::cancel`]
/// discards it and wins over a pause. Both cancel the active ASR request
/// immediately, so a region being recognized stops at the library's next
/// checkpoint.
#[derive(Clone, Debug, Default)]
pub struct JobControl {
    inner: Arc<JobControlInner>,
}

const RUNNING: u8 = 0;
const PAUSING: u8 = 1;
const CANCELLING: u8 = 2;

#[derive(Debug, Default)]
struct JobControlInner {
    stop: AtomicU8,
    cancel: CancelFlag,
}

impl JobControl {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn pause(&self) {
        let _ =
            self.inner
                .stop
                .compare_exchange(RUNNING, PAUSING, Ordering::SeqCst, Ordering::SeqCst);
        self.inner.cancel.cancel();
    }

    pub fn cancel(&self) {
        self.inner.stop.store(CANCELLING, Ordering::SeqCst);
        self.inner.cancel.cancel();
    }

    #[must_use]
    pub fn requested(&self) -> Option<StopKind> {
        match self.inner.stop.load(Ordering::SeqCst) {
            PAUSING => Some(StopKind::Pause),
            CANCELLING => Some(StopKind::Cancel),
            _ => None,
        }
    }

    fn cancel_flag(&self) -> &CancelFlag {
        &self.inner.cancel
    }
}

#[derive(Debug)]
pub enum StreamOutcome {
    Finished(Summary),
    Paused,
    Cancelled,
}

/// Transcribes like [`transcribe_with`] and reports intermediate results as
/// [`WorkerEvent`]s.
///
/// `Ready` is emitted after the models load and the journal is opened;
/// `Progress`, `RegionHeard` and `TurnsSettled` follow during the run. Terminal
/// results are returned in [`StreamOutcome`] or [`Refusal`], not emitted.
///
/// # Errors
///
/// Returns a [`Refusal`] for the same reasons as [`transcribe_with`].
/// Cancelling through `control` is not an error.
pub fn transcribe_streaming(
    input: &Path,
    models: Models,
    output: &Path,
    journal: &JournalPlace,
    dll: &Path,
    control: &JobControl,
    events: &mut dyn FnMut(WorkerEvent),
) -> Result<StreamOutcome, Refusal> {
    transcribe_streaming_job(
        StreamingJob {
            input,
            models,
            output,
            journal,
            threads: Engine::worker_threads(),
        },
        dll,
        control,
        events,
    )
}

pub(crate) struct StreamingJob<'a> {
    pub input: &'a Path,
    pub models: Models,
    pub output: &'a Path,
    pub journal: &'a JournalPlace,
    pub threads: i32,
}

pub(crate) fn transcribe_streaming_job(
    job: StreamingJob<'_>,
    dll: &Path,
    control: &JobControl,
    events: &mut dyn FnMut(WorkerEvent),
) -> Result<StreamOutcome, Refusal> {
    let StreamingJob {
        input,
        models,
        output,
        journal,
        threads,
    } = job;
    let reporter = Reporter {
        events: RefCell::new(events),
        replayed: Cell::new(false),
        control: Some(control),
    };
    let mut progress = |decoded: SamplePos, total: Option<SamplePos>| {
        reporter.emit(WorkerEvent::Progress(Progress {
            decoded,
            total,
            replayed: reporter.replayed.get(),
        }));
    };
    run_job(
        JobRun {
            input,
            models,
            output,
            place: journal,
            dll,
            control: Some(control),
            observer: Some(&reporter),
            threads,
        },
        &mut progress,
    )
}

struct Reporter<'a> {
    events: RefCell<&'a mut dyn FnMut(WorkerEvent)>,
    replayed: Cell<bool>,
    control: Option<&'a JobControl>,
}

impl Reporter<'_> {
    fn emit(&self, event: WorkerEvent) {
        (self.events.borrow_mut())(event);
    }
}

impl StreamObserver for Reporter<'_> {
    fn ready(&self) {
        self.emit(WorkerEvent::Ready);
    }

    fn progress(&self, decoded: SamplePos, total: Option<SamplePos>) {
        self.emit(WorkerEvent::Progress(Progress {
            decoded,
            total,
            replayed: self.replayed.get(),
        }));
    }

    fn region_heard(&self, span: Span, heard: Recognition) {
        self.emit(WorkerEvent::RegionHeard(HeardRegion { span, heard }));
    }

    fn turns_settled(&self, turns: Vec<Turn>, watermark: SamplePos) {
        self.emit(WorkerEvent::TurnsSettled(SettledTurns { turns, watermark }));
    }

    fn set_replaying(&self, replayed: bool) {
        self.replayed.set(replayed);
    }

    fn stopped(&self) -> bool {
        self.control
            .is_some_and(|control| control.requested().is_some())
    }
}

#[must_use]
pub fn worker_threads() -> NonZeroU32 {
    u32::try_from(Engine::worker_threads())
        .ok()
        .and_then(NonZeroU32::new)
        .unwrap_or(NonZeroU32::MIN)
}

#[must_use]
pub fn wire_summary(summary: &Summary) -> WireSummary {
    WireSummary {
        lines: u64::try_from(summary.count).unwrap_or(u64::MAX),
        length: summary.length,
        skipped: summary.damage.map(|damage| SkippedAudio {
            count: damage.count,
            first_at: damage.first_at,
        }),
    }
}

/// `ms` milliseconds since 1970-01-01T00:00:00Z, read in the local time zone.
///
/// On Windows this asks the system for the civil time at that instant, so
/// daylight saving and the year boundary follow its time zone rules. Other
/// targets use UTC.
#[must_use]
pub fn local_time(ms: u64) -> LocalTime {
    #[cfg(windows)]
    {
        use windows::Win32::Foundation::{FILETIME, SYSTEMTIME};
        use windows::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};

        const EPOCH_AS_FILETIME: u64 = 116_444_736_000_000_000;
        let ticks = ms.saturating_mul(10_000).saturating_add(EPOCH_AS_FILETIME);
        let filetime = FILETIME {
            dwLowDateTime: ticks as u32,
            dwHighDateTime: (ticks >> 32) as u32,
        };
        let mut utc = SYSTEMTIME::default();
        let mut local = SYSTEMTIME::default();
        // SAFETY: both calls only read a live FILETIME and write into live,
        // correctly sized SYSTEMTIME out-pointers for the duration of the call.
        let converted = unsafe {
            FileTimeToSystemTime(&filetime, &mut utc)
                .and_then(|()| SystemTimeToTzSpecificLocalTime(None, &utc, &mut local))
        };
        if converted.is_ok() {
            return from_systemtime(local);
        }
    }
    utc_local_time(ms)
}

#[cfg(windows)]
fn from_systemtime(time: windows::Win32::Foundation::SYSTEMTIME) -> LocalTime {
    LocalTime::new(
        i32::from(time.wYear),
        u8::try_from(time.wMonth).unwrap_or(0),
        u8::try_from(time.wDay).unwrap_or(0),
        u8::try_from(time.wHour).unwrap_or(0),
        u8::try_from(time.wMinute).unwrap_or(0),
        u8::try_from(time.wSecond).unwrap_or(0),
    )
}

fn utc_local_time(ms: u64) -> LocalTime {
    let total_seconds = ms / 1_000;
    let days = total_seconds / 86_400;
    let seconds_of_day = total_seconds % 86_400;
    let (year, month, day) = civil_from_days(days as i64);
    LocalTime::new(
        year,
        month,
        day,
        (seconds_of_day / 3_600) as u8,
        ((seconds_of_day / 60) % 60) as u8,
        (seconds_of_day % 60) as u8,
    )
}

fn civil_from_days(days: i64) -> (i32, u8, u8) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if month <= 2 { year + 1 } else { year };
    (year as i32, month as u8, day as u8)
}

fn stop_outcome(control: Option<&JobControl>) -> Option<StreamOutcome> {
    match control?.requested()? {
        StopKind::Pause => Some(StreamOutcome::Paused),
        StopKind::Cancel => Some(StreamOutcome::Cancelled),
    }
}

fn stop_before_ready(
    control: Option<&JobControl>,
    place: &JournalPlace,
    checkpoint: &Path,
    key: Key,
) -> Result<Option<StreamOutcome>, Refusal> {
    match stop_outcome(control) {
        Some(StreamOutcome::Cancelled) => match resume::discard_matching(checkpoint, key) {
            Ok(()) | Err(StateError::Busy) | Err(StateError::Unusable(_)) => {
                Ok(Some(StreamOutcome::Cancelled))
            }
            Err(StateError::Io(error)) => Err(Refusal::journal(place, checkpoint, error)),
        },
        outcome => Ok(outcome),
    }
}

fn stopped_outcome(
    control: Option<&JobControl>,
    place: &JournalPlace,
    journal: Journal,
) -> Result<StreamOutcome, Refusal> {
    match control.and_then(JobControl::requested) {
        Some(StopKind::Cancel) => {
            let path = journal.path().to_path_buf();
            journal
                .discard()
                .map_err(|error| Refusal::journal(place, &path, error))?;
            Ok(StreamOutcome::Cancelled)
        }
        Some(StopKind::Pause) | None => Ok(StreamOutcome::Paused),
    }
}

fn checkpoint_path(output: &Path, place: &JournalPlace) -> PathBuf {
    match place {
        JournalPlace::BesideOutput => resume::journal_path(output),
        JournalPlace::Kept(path) | JournalPlace::KeptUnpublished(path) => {
            path.as_path().to_path_buf()
        }
    }
}

fn retention(place: &JournalPlace) -> Retention {
    match place {
        JournalPlace::BesideOutput => Retention::Remove,
        JournalPlace::Kept(_) | JournalPlace::KeptUnpublished(_) => Retention::Keep,
    }
}

struct JobRun<'a> {
    input: &'a Path,
    models: Models,
    output: &'a Path,
    place: &'a JournalPlace,
    dll: &'a Path,
    control: Option<&'a JobControl>,
    observer: Option<&'a dyn StreamObserver>,
    threads: i32,
}

fn run_job(
    job: JobRun<'_>,
    progress: &mut dyn FnMut(SamplePos, Option<SamplePos>),
) -> Result<StreamOutcome, Refusal> {
    let JobRun {
        input,
        models,
        output,
        place,
        dll,
        control,
        observer,
        threads,
    } = job;
    let checkpoint = checkpoint_path(output, place);
    let retention = retention(place);
    let unpublished = matches!(place, JournalPlace::KeptUnpublished(_));
    let output_taken = path_taken(output).map_err(|error| Refusal::output(output, error))?;
    let has_state = path_taken(&checkpoint).map_err(|error| Refusal::output(output, error))?;
    if output_taken && !has_state {
        return Err(Refusal::OutputExists {
            path: output.to_path_buf(),
        });
    }

    let mut source = AudioSource::open(input).map_err(|error| Refusal::decode(input, error))?;
    let legacy = sidecar(output, ".part");
    if path_taken(&legacy).map_err(|error| Refusal::output(output, error))? {
        return Err(Refusal::PartExists { path: legacy });
    }

    let executable = std::env::current_exe().map_err(|error| Refusal::output(output, error))?;
    let pinned = pin_models(models)?;
    let key = compute_key(input, &pinned, output, dll, &executable, threads)?;
    let Pinned {
        asr: asr_model,
        vad: vad_model,
        diarization: diarization_model,
    } = pinned;

    if output_taken && !unpublished {
        return settle(
            place,
            &checkpoint,
            key,
            output,
            retention,
            control,
            observer,
        );
    }
    if unpublished
        && has_state
        && let Some(outcome) = settle_unpublished(
            place,
            &checkpoint,
            key,
            output,
            retention,
            control,
            observer,
        )?
    {
        return Ok(outcome);
    }
    if let Some(outcome) = stop_before_ready(control, place, &checkpoint, key)? {
        return Ok(outcome);
    }

    let engine = Engine::load_from(dll).map_err(Refusal::engine)?;
    let load = |model: &PinnedModel, task| {
        let loaded = Model::load(&engine, model.path(), task, threads).map_err(Refusal::engine)?;
        model.check().map_err(|error| asset(model.path(), error))?;
        Ok(loaded)
    };
    let asr = load(&asr_model, Task::Recognition)?;
    let vad = load(&vad_model, Task::Detection)?;
    let diarization = diarization_model
        .as_ref()
        .map(|model| load(model, Task::Diarization))
        .transpose()?;
    if let Some(outcome) = stop_before_ready(control, place, &checkpoint, key)? {
        return Ok(outcome);
    }

    let mut journal = Journal::open(checkpoint.clone(), key)
        .map_err(|error| Refusal::state(place, &checkpoint, error))?;
    if !(unpublished && has_state) {
        check_output(output)?;
    }
    if let Some(observer) = observer {
        observer.set_replaying(journal.is_replaying());
    }
    if let Some(outcome) = stop_outcome(control) {
        if matches!(outcome, StreamOutcome::Cancelled) {
            journal
                .discard()
                .map_err(|error| Refusal::journal(place, &checkpoint, error))?;
        }
        return Ok(outcome);
    }
    if let Some(observer) = observer {
        observer.ready();
    }

    let cancel = control.map(JobControl::cancel_flag);
    let run = match &diarization {
        None => {
            let mut target = Resume {
                journal: &mut journal,
                recognise: |samples: &[f32]| pipeline::recognise_cancellable(&asr, samples, cancel),
                observer,
                cancel,
            };
            pipeline::run_with(&mut source, &vad, &mut target, progress)
        }
        Some(model) => {
            let mut target = ResumeSpeakers::with_observer(
                &mut journal,
                Diarization::start(model).map_err(Refusal::engine)?,
                |region: &Region<'_>| pipeline::recognise_timed_cancellable(&asr, region, cancel),
                observer,
                cancel,
            );
            pipeline::run_with(&mut source, &vad, &mut target, progress)
        }
    };
    let run = match run {
        Ok(run) => run,
        Err(PipelineError::Cancelled) => return stopped_outcome(control, place, journal),
        Err(error) => return Err(pipeline_refusal(journal, input, output, place, error)),
    };
    let count = if diarization.is_some() {
        journal
            .final_line_count()
            .map_err(|error| Refusal::journal(place, &checkpoint, error))?
    } else {
        run.count
    };
    finish_stream(
        journal,
        place,
        &checkpoint,
        output,
        retention,
        FinishedStream {
            count,
            length: run.length,
            max_window_samples: run.max_window_samples,
            damage: run.damage,
        },
    )
}

struct FinishedStream {
    count: usize,
    length: SamplePos,
    max_window_samples: u64,
    damage: Option<Damage>,
}

fn finish_stream(
    mut journal: Journal,
    place: &JournalPlace,
    checkpoint: &Path,
    output: &Path,
    retention: Retention,
    stream: FinishedStream,
) -> Result<StreamOutcome, Refusal> {
    let ending = Ending {
        count: u64::try_from(stream.count).unwrap_or(u64::MAX),
        length: stream.length,
        max_window_samples: stream.max_window_samples,
        damage: stream.damage,
    };
    journal
        .end(ending)
        .map_err(|error| Refusal::journal(place, checkpoint, error))?;
    let recalled = journal.replayed();
    if !matches!(place, JournalPlace::KeptUnpublished(_)) {
        let published = journal.publish(output, retention);
        published.map_err(|error| {
            if error.kind() == io::ErrorKind::AlreadyExists {
                Refusal::OutputExists {
                    path: output.to_path_buf(),
                }
            } else {
                Refusal::journal(place, checkpoint, error)
            }
        })?;
    }
    Ok(StreamOutcome::Finished(Summary {
        count: stream.count,
        length: stream.length,
        output: output.to_path_buf(),
        damage: stream.damage,
        max_window_samples: stream.max_window_samples,
        recalled,
    }))
}

struct Pinned {
    asr: PinnedModel,
    vad: PinnedModel,
    diarization: Option<PinnedModel>,
}

fn compute_key(
    input: &Path,
    pinned: &Pinned,
    output: &Path,
    dll: &Path,
    executable: &Path,
    threads: i32,
) -> Result<Key, Refusal> {
    let input_hash = resume::file_hash(input).map_err(|error| Refusal::Unreadable {
        path: input.to_path_buf(),
        detail: error.to_string(),
    })?;
    let identity = resume::identity(
        output,
        [
            input_hash,
            pinned.asr.content().bytes(),
            pinned.vad.content().bytes(),
            resume::file_hash(dll).map_err(|error| asset(dll, error))?,
            resume::file_hash(executable).map_err(|error| Refusal::output(output, error))?,
        ],
        threads,
    )
    .map_err(|error| Refusal::output(output, error))?;
    let key = match &pinned.diarization {
        Some(model) => Key::with_speakers(identity, model.content().bytes()),
        None => Key::from(identity),
    };
    Ok(key)
}

pub(crate) fn models_from_spec(selection: ModelSelection) -> Result<Models, String> {
    Ok(Models {
        asr: model_source(selection.asr)?,
        vad: model_source(selection.vad)?,
        diarization: selection.diarization.map(model_source).transpose()?,
    })
}

fn model_source(choice: ModelChoice) -> Result<ModelSource, String> {
    Ok(match choice {
        ModelChoice::File(path) => ModelSource::File(path.as_path().to_path_buf()),
        ModelChoice::Managed { folder, selector } => ModelSource::Managed {
            folder: folder.as_path().to_path_buf(),
            selector: Selector::parse(&selector)
                .ok_or_else(|| format!("モデル ID が不正です: {selector}"))?,
        },
    })
}

fn pin_models(models: Models) -> Result<Pinned, Refusal> {
    let mut catalog = None;
    let mut pin = |source: ModelSource, task| match source {
        ModelSource::File(path) => PinnedModel::open(&path).map_err(|error| asset(&path, error)),
        ModelSource::Managed { folder, selector } => {
            let current = match catalog.take() {
                Some((root, entries)) if root == folder => entries,
                _ => Catalog::scan(&folder).map_err(Refusal::Model)?,
            };
            let pinned = current.pin(&selector, task).map_err(Refusal::Model)?;
            catalog = Some((folder, current));
            Ok(pinned)
        }
    };
    Ok(Pinned {
        asr: pin(models.asr, Task::Recognition)?,
        vad: pin(models.vad, Task::Detection)?,
        diarization: models
            .diarization
            .map(|source| pin(source, Task::Diarization))
            .transpose()?,
    })
}

fn asset(path: &Path, error: io::Error) -> Refusal {
    Refusal::Engine {
        detail: format!("{}: {error}", path.display()),
    }
}

#[cfg(all(test, not(miri)))]
pub(crate) fn finish_pipeline(
    journal: Journal,
    input: &Path,
    output: &Path,
    place: &JournalPlace,
    run: Result<pipeline::Transcript, PipelineError>,
) -> Result<(pipeline::Transcript, Journal), Refusal> {
    match run {
        Ok(run) => Ok((run, journal)),
        Err(error) => Err(pipeline_refusal(journal, input, output, place, error)),
    }
}

fn pipeline_refusal(
    journal: Journal,
    input: &Path,
    output: &Path,
    place: &JournalPlace,
    error: PipelineError,
) -> Refusal {
    if matches!(
        error,
        PipelineError::EmptyAudio { .. } | PipelineError::NoSpeech { .. }
    ) {
        let _ = journal.discard();
    }
    Refusal::pipeline(input, output, place, error)
}

fn settle(
    place: &JournalPlace,
    checkpoint: &Path,
    key: impl Into<Key>,
    output: &Path,
    retention: Retention,
    control: Option<&JobControl>,
    observer: Option<&dyn StreamObserver>,
) -> Result<StreamOutcome, Refusal> {
    let outcome = resume::settle(checkpoint, key, output, retention, observer);
    settle_outcome(place, checkpoint, output, outcome, control)?.ok_or_else(|| {
        Refusal::OutputExists {
            path: output.to_path_buf(),
        }
    })
}

fn settle_unpublished(
    place: &JournalPlace,
    checkpoint: &Path,
    key: impl Into<Key>,
    output: &Path,
    retention: Retention,
    control: Option<&JobControl>,
    observer: Option<&dyn StreamObserver>,
) -> Result<Option<StreamOutcome>, Refusal> {
    let outcome = resume::settle_unpublished(checkpoint, key, retention, observer);
    settle_outcome(place, checkpoint, output, outcome, control)
}

fn settle_outcome(
    place: &JournalPlace,
    checkpoint: &Path,
    output: &Path,
    outcome: Result<SettleOutcome, StateError>,
    control: Option<&JobControl>,
) -> Result<Option<StreamOutcome>, Refusal> {
    match outcome {
        Ok(SettleOutcome::Settled(ending, count)) => Ok(Some(StreamOutcome::Finished(Summary {
            count,
            length: ending.length,
            output: output.to_path_buf(),
            damage: ending.damage,
            max_window_samples: ending.max_window_samples,
            recalled: 0,
        }))),
        Ok(SettleOutcome::NotReady) => Ok(None),
        Err(StateError::Unusable(reason)) => match place {
            JournalPlace::BesideOutput => Err(Refusal::OutputExists {
                path: output.to_path_buf(),
            }),
            JournalPlace::Kept(_) | JournalPlace::KeptUnpublished(_) => {
                Err(Refusal::unusable(place, checkpoint, reason))
            }
        },
        Ok(SettleOutcome::Stopped(journal)) => {
            if control.and_then(JobControl::requested) == Some(StopKind::Cancel) {
                journal
                    .discard()
                    .map_err(|error| Refusal::journal(place, checkpoint, error))?;
                return Ok(Some(StreamOutcome::Cancelled));
            }
            Ok(Some(StreamOutcome::Paused))
        }
        Err(StateError::Busy) => Err(Refusal::busy(place, checkpoint)),
        Err(StateError::Io(error)) => Err(Refusal::output(output, error)),
    }
}

fn path_taken(path: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

fn check_output(output: &Path) -> Result<(), Refusal> {
    if path_taken(output).map_err(|error| Refusal::output(output, error))? {
        return Err(Refusal::OutputExists {
            path: output.to_path_buf(),
        });
    }
    Ok(())
}

fn sidecar(output: &Path, suffix: &str) -> PathBuf {
    let mut name = output.as_os_str().to_os_string();
    name.push(suffix);
    PathBuf::from(name)
}

/// Where a run keeps its resumable state: `output` with `.rsm` appended.
#[must_use]
pub fn state_path(output: &Path) -> PathBuf {
    resume::journal_path(output)
}

#[cfg(windows)]
pub(crate) fn move_without_replacing(from: &Path, to: &Path) -> io::Result<()> {
    use windows::Win32::Storage::FileSystem::{MOVEFILE_WRITE_THROUGH, MoveFileExW};
    use windows::core::PCWSTR;
    let from = verbatim(from)?;
    let to = verbatim(to)?;
    // SAFETY: both are live wide strings for the call; without
    // MOVEFILE_REPLACE_EXISTING the move fails when `to` exists.
    unsafe {
        MoveFileExW(
            PCWSTR(from.as_ptr()),
            PCWSTR(to.as_ptr()),
            MOVEFILE_WRITE_THROUGH,
        )
    }
    .map_err(win32_error)
}

/// The wide, absolute form of `path` that the Windows file API reads past the
/// legacy 260 character limit: `\\?\C:\...` or `\\?\UNC\server\share\...`.
#[cfg(windows)]
fn verbatim(path: &Path) -> io::Result<Vec<u16>> {
    use std::os::windows::ffi::OsStrExt;
    let absolute = std::path::absolute(path)?;
    let given: Vec<u16> = absolute.as_os_str().encode_wide().collect();
    if given.contains(&0) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "パスに NUL 文字があります",
        ));
    }
    let slash = u16::from(b'\\');
    let prefix = [slash, slash, u16::from(b'?'), slash];
    let mut wide = Vec::with_capacity(given.len() + 8);
    if given.starts_with(&prefix) {
        wide.extend_from_slice(&given);
    } else {
        wide.extend_from_slice(&prefix);
        if given.starts_with(&[slash, slash]) {
            wide.extend(b"UNC\\".iter().map(|byte| u16::from(*byte)));
            wide.extend_from_slice(&given[2..]);
        } else {
            wide.extend_from_slice(&given);
        }
    }
    wide.push(0);
    Ok(wide)
}

/// The `io::Error` for a failed Win32 call, which keeps the system error code
/// so that a path already taken reads as [`io::ErrorKind::AlreadyExists`].
#[cfg(windows)]
fn win32_error(error: windows::core::Error) -> io::Error {
    let code = error.code().0 as u32;
    // Win32 codes are carried as `HRESULT_FROM_WIN32`, whose top half is 0x8007.
    if code >> 16 == 0x8007 {
        io::Error::from_raw_os_error((code & 0xffff) as i32)
    } else {
        io::Error::from(error)
    }
}

#[cfg(not(windows))]
pub(crate) fn move_without_replacing(from: &Path, to: &Path) -> io::Result<()> {
    fs::hard_link(from, to)?;
    fs::remove_file(from).ok();
    Ok(())
}

// Miri's isolation refuses the Windows path API these tests call.
#[cfg(all(test, windows, not(miri)))]
mod tests {
    use super::*;
    use windows::core::HRESULT;

    fn text_of(path: &str) -> String {
        let wide = verbatim(Path::new(path)).unwrap_or_else(|_| unreachable!());
        let last = wide.len().checked_sub(1).unwrap_or_else(|| unreachable!());
        assert_eq!(wide[last], 0, "{path}");
        String::from_utf16(&wide[..last]).unwrap_or_else(|_| unreachable!())
    }

    #[test]
    fn a_drive_path_becomes_verbatim() {
        assert_eq!(text_of(r"C:\音声\録音.txt"), r"\\?\C:\音声\録音.txt");
    }

    #[test]
    fn a_share_path_becomes_a_verbatim_unc_path() {
        assert_eq!(
            text_of(r"\\server\share\音声\録音.txt"),
            r"\\?\UNC\server\share\音声\録音.txt"
        );
    }

    #[test]
    fn a_relative_path_becomes_absolute() {
        let text = text_of("録音.txt");
        assert!(text.starts_with(r"\\?\"), "{text}");
        assert!(text.ends_with(r"\録音.txt"), "{text}");
    }

    fn failure(code: u32) -> io::Error {
        win32_error(windows::core::Error::from_hresult(HRESULT::from_win32(
            code,
        )))
    }

    #[test]
    fn a_taken_path_reads_as_already_exists() {
        // ERROR_FILE_EXISTS and ERROR_ALREADY_EXISTS, which a move reports
        // when the target is there.
        for code in [80_u32, 183] {
            let error = failure(code);
            assert_eq!(error.kind(), io::ErrorKind::AlreadyExists, "{code}");
            assert_eq!(error.raw_os_error(), Some(code as i32), "{code}");
        }
    }

    #[test]
    fn another_failure_keeps_its_system_code() {
        assert_eq!(failure(5).kind(), io::ErrorKind::PermissionDenied);
    }
}

#[cfg(all(test, not(miri)))]
mod state_tests {
    use umayado_ui_model::protocol::JobPath;

    use super::*;

    const ID: [u8; 32] = [7; 32];

    fn finished(dir: &tempfile::TempDir) -> Result<(PathBuf, PathBuf), resume::StateError> {
        let output = dir.path().join("audio.txt");
        let state = state_path(&output);
        let mut journal = Journal::open(state.clone(), ID)?;
        journal.end(Ending {
            count: 0,
            length: SamplePos::ZERO,
            max_window_samples: 9,
            damage: None,
        })?;
        Ok((state, output))
    }

    #[test]
    fn a_finished_publication_settles_to_its_own_summary() {
        let dir = tempfile::tempdir().unwrap();
        let (state, output) = finished(&dir).unwrap();
        fs::write(&output, b"").unwrap();

        let outcome = settle(
            &JournalPlace::BesideOutput,
            &state,
            ID,
            &output,
            Retention::Remove,
            None,
            None,
        )
        .unwrap();
        assert!(matches!(outcome, StreamOutcome::Finished(_)));
        let StreamOutcome::Finished(summary) = outcome else {
            return;
        };
        assert_eq!(summary.count, 0);
        assert_eq!(summary.max_window_samples, 9);
        assert_eq!(summary.output, output);
        assert_eq!(summary.recalled, 0);
        assert!(!state.exists());
    }

    #[test]
    fn a_transcript_that_differs_is_not_settled_or_removed() {
        let dir = tempfile::tempdir().unwrap();
        let (state, output) = finished(&dir).unwrap();
        fs::write(&output, b"edited\n").unwrap();

        let refusal = settle(
            &JournalPlace::BesideOutput,
            &state,
            ID,
            &output,
            Retention::Remove,
            None,
            None,
        )
        .expect_err("mismatched output settled");
        assert!(
            matches!(refusal, Refusal::OutputExists { .. }),
            "{refusal:?}"
        );
        assert_eq!(refusal.exit_code(), 2);
        assert_eq!(fs::read(&output).unwrap(), b"edited\n");
        assert!(state.exists());
    }

    fn kept_place(dir: &Path) -> Option<(JournalPlace, PathBuf)> {
        let kept = dir.join("sessions/1/recognition.rsm");
        fs::create_dir_all(kept.parent()?).ok()?;
        let place = JournalPlace::Kept(JobPath::try_from(kept.clone()).ok()?);
        Some((place, kept))
    }

    fn unpublished_place(dir: &Path) -> Option<(JournalPlace, PathBuf)> {
        let kept = dir.join("sessions/1/recognition.rsm");
        fs::create_dir_all(kept.parent()?).ok()?;
        let place = JournalPlace::KeptUnpublished(JobPath::try_from(kept.clone()).ok()?);
        Some((place, kept))
    }

    fn settle_ready_unpublished(
        dir: &Path,
    ) -> Result<(PathBuf, PathBuf, PathBuf, Models, JournalPlace, PathBuf), String> {
        let (input, output, dll, models) = prepare_job(dir);
        let (place, kept) = unpublished_place(dir).ok_or_else(|| String::from("place"))?;
        let exe = std::env::current_exe().map_err(|error| error.to_string())?;
        let key = job_key(&input, &models, &output, &dll, &exe);
        {
            let mut journal =
                Journal::open(kept.clone(), key).map_err(|error| format!("{error:?}"))?;
            for (index, text) in ["前", "後"].into_iter().enumerate() {
                let start = SamplePos::new(index as u64 * 16_000 + 1);
                let end = SamplePos::new(index as u64 * 16_000 + 3);
                let span = Span::new(start, end).ok_or_else(|| String::from("invalid span"))?;
                let region = Region {
                    index,
                    ordinal: index,
                    span,
                    pushed: SamplePos::new((index as u64 + 1) * 16_000),
                    at_end: false,
                    samples: &[],
                };
                if !journal
                    .text(region, |_| Ok(text.to_owned()))
                    .map_err(|error| format!("{error:?}"))?
                {
                    return Err(String::from("blank region"));
                }
            }
            journal
                .end(Ending {
                    count: 2,
                    length: SamplePos::new(32_000),
                    max_window_samples: 0,
                    damage: None,
                })
                .map_err(|error| error.to_string())?;
        }
        Ok((input, output, dll, models, place, kept))
    }

    #[test]
    fn an_unpublished_job_keeps_its_ended_journal_without_writing_output() {
        let dir = tempfile::tempdir().unwrap();
        let (input, output, dll, models) = prepare_job(dir.path());
        let (place, kept) = unpublished_place(dir.path()).unwrap();
        let exe = std::env::current_exe().unwrap();
        let key = job_key(&input, &models, &output, &dll, &exe);
        let journal = Journal::open(kept.clone(), key).unwrap();
        let outcome = finish_stream(
            journal,
            &place,
            &kept,
            &output,
            retention(&place),
            FinishedStream {
                count: 0,
                length: SamplePos::ZERO,
                max_window_samples: 9,
                damage: None,
            },
        )
        .unwrap();
        let StreamOutcome::Finished(summary) = outcome else {
            return;
        };
        assert_eq!(summary.output, output);
        assert_eq!(summary.max_window_samples, 9);
        assert!(!output.exists(), "unpublished job wrote its output");
        assert!(kept.exists());
        let recognised = crate::read_recognition(&kept).unwrap();
        let ending = recognised.ending.expect("ended journal");
        assert_eq!(ending.lines, 0);
        assert_eq!(ending.length, SamplePos::ZERO);
    }

    #[test]
    fn an_unpublished_job_with_output_but_no_journal_still_refuses() {
        let dir = tempfile::tempdir().unwrap();
        let (input, output, dll, models) = prepare_job(dir.path());
        let (place, kept) = unpublished_place(dir.path()).unwrap();
        fs::write(&output, b"existing").unwrap();
        let refusal = transcribe_streaming(
            &input,
            models,
            &output,
            &place,
            &dll,
            &JobControl::new(),
            &mut |_| {},
        )
        .expect_err("existing output without a journal was accepted");
        assert!(
            matches!(refusal, Refusal::OutputExists { .. }),
            "{refusal:?}"
        );
        assert_eq!(fs::read(&output).unwrap(), b"existing");
        assert!(!kept.exists());
    }

    #[test]
    fn an_unpublished_job_resumes_over_a_manual_export_without_refusing() {
        let dir = tempfile::tempdir().unwrap();
        let (input, output, dll, models, place, kept) =
            settle_ready_unpublished(dir.path()).unwrap();
        fs::write(&output, "手書き\n").unwrap();
        let journal_before = fs::read(&kept).unwrap();
        let outcome = transcribe_streaming(
            &input,
            models,
            &output,
            &place,
            &dll,
            &JobControl::new(),
            &mut |_| {},
        )
        .expect("a finished unpublished journal with an existing export refused");
        assert!(matches!(outcome, StreamOutcome::Finished(_)), "{outcome:?}");
        assert_eq!(fs::read(&output).unwrap(), "手書き\n".as_bytes());
        assert_eq!(fs::read(&kept).unwrap(), journal_before);
    }

    #[test]
    fn a_finished_unpublished_journal_replays_idempotently_without_output() {
        let dir = tempfile::tempdir().unwrap();
        let (input, output, dll, models, place, kept) =
            settle_ready_unpublished(dir.path()).unwrap();
        let journal_before = fs::read(&kept).unwrap();
        for _ in 0..2 {
            let mut events = Vec::new();
            let outcome = transcribe_streaming(
                &input,
                models.clone(),
                &output,
                &place,
                &dll,
                &JobControl::new(),
                &mut |event| events.push(event),
            )
            .expect("a finished unpublished journal replays");
            let StreamOutcome::Finished(summary) = outcome else {
                return;
            };
            assert_eq!(summary.count, 2);
            assert_eq!(summary.length, SamplePos::new(32_000));
            assert!(!output.exists(), "replay wrote the output");
            assert_eq!(fs::read(&kept).unwrap(), journal_before);
            assert!(
                events
                    .iter()
                    .any(|event| matches!(event, WorkerEvent::Ready))
            );
            assert_eq!(
                events
                    .iter()
                    .filter(|event| matches!(event, WorkerEvent::RegionHeard(_)))
                    .count(),
                2
            );
        }
        let recognised = crate::read_recognition(&kept).unwrap();
        let ending = recognised.ending.expect("ended journal");
        assert_eq!(ending.lines, 2);
        assert_eq!(ending.length, SamplePos::new(32_000));
    }

    fn refused_kept_job(
        input: &Path,
        models: Models,
        output: &Path,
        place: &JournalPlace,
        dll: &Path,
    ) -> Result<StreamOutcome, Refusal> {
        transcribe_streaming(
            input,
            models,
            output,
            place,
            dll,
            &JobControl::new(),
            &mut |_| {},
        )
    }

    #[test]
    fn a_kept_session_with_changed_conditions_says_what_changed_and_keeps_the_text() {
        let dir = tempfile::tempdir().unwrap();
        let (input, output, dll, models) = prepare_job(dir.path());
        let (place, kept) = kept_place(dir.path()).unwrap();
        drop(Journal::open(kept.clone(), Key::from([9; 32])).unwrap());
        fs::write(&output, "前\n").unwrap();

        let refusal = refused_kept_job(&input, models, &output, &place, &dll)
            .expect_err("a kept journal was accepted");
        let text = refusal.to_string();
        assert_eq!(
            text,
            "続きから再開できません。アプリ、録音、モデルのどれかが変わっています。"
        );
        assert_eq!(refusal.exit_code(), 2);
        let kept_name = kept.to_string_lossy();
        assert!(!text.contains(kept_name.as_ref()), "{text}");
        assert!(!text.contains("移動"), "{text}");
        assert!(kept.exists());
        assert_eq!(fs::read_to_string(&output).unwrap(), "前\n");
    }

    #[test]
    fn a_kept_session_with_damaged_progress_says_so_and_keeps_the_text() {
        let dir = tempfile::tempdir().unwrap();
        let (input, output, dll, models) = prepare_job(dir.path());
        let (place, kept) = kept_place(dir.path()).unwrap();
        fs::write(&kept, b"not a journal").unwrap();
        fs::write(&output, "前\n").unwrap();

        let refusal = refused_kept_job(&input, models, &output, &place, &dll)
            .expect_err("a kept journal was accepted");
        let text = refusal.to_string();
        assert_eq!(text, "続きから再開できません。保存された進捗を使えません。");
        assert_eq!(refusal.exit_code(), 2);
        let kept_name = kept.to_string_lossy();
        assert!(!text.contains(kept_name.as_ref()), "{text}");
        assert!(!text.contains("移動"), "{text}");
        assert_eq!(fs::read(&kept).unwrap(), b"not a journal");
        assert_eq!(fs::read_to_string(&output).unwrap(), "前\n");
    }

    #[test]
    fn a_kept_session_whose_replay_differs_says_so_and_keeps_the_text() {
        let dir = tempfile::tempdir().unwrap();
        let (input, output, dll, models) = prepare_job(dir.path());
        let (place, kept) = kept_place(dir.path()).unwrap();
        let exe = std::env::current_exe().unwrap();
        let key = job_key(&input, &models, &output, &dll, &exe);
        drop(Journal::open(kept.clone(), key).unwrap());
        let mut bytes = fs::read(&kept).unwrap();
        bytes.extend_from_slice(&[1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1]);
        fs::write(&kept, bytes).unwrap();
        fs::write(&output, "前\n").unwrap();

        let refusal = refused_kept_job(&input, models, &output, &place, &dll)
            .expect_err("a kept journal was accepted");
        let text = refusal.to_string();
        assert_eq!(text, "続きから再開できません。保存された進捗を使えません。");
        assert_eq!(refusal.exit_code(), 2);
        let kept_name = kept.to_string_lossy();
        assert!(!text.contains(kept_name.as_ref()), "{text}");
        assert!(!text.contains("移動"), "{text}");
        assert!(kept.exists());
    }

    #[test]
    fn a_kept_session_held_by_another_run_says_to_try_again_later() {
        let dir = tempfile::tempdir().unwrap();
        let (input, output, dll, models) = prepare_job(dir.path());
        let (place, kept) = kept_place(dir.path()).unwrap();
        let exe = std::env::current_exe().unwrap();
        let key = job_key(&input, &models, &output, &dll, &exe);
        let _held = Journal::open(kept.clone(), key).unwrap();
        fs::write(&output, "前\n").unwrap();

        let refusal = refused_kept_job(&input, models, &output, &place, &dll)
            .expect_err("a kept journal was accepted");
        let text = refusal.to_string();
        assert_eq!(
            text,
            "別の umayado がこのセッションを処理中です。終わってから再開してください。"
        );
        assert_eq!(refusal.exit_code(), 2);
        let kept_name = kept.to_string_lossy();
        assert!(!text.contains(kept_name.as_ref()), "{text}");
        assert!(!text.contains("移動"), "{text}");
        assert!(kept.exists());
    }

    fn write_wav(path: &Path) -> io::Result<()> {
        let mut bytes = b"RIFF\x24\x7d\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0".to_vec();
        bytes.extend(16_000_u32.to_le_bytes());
        bytes.extend(32_000_u32.to_le_bytes());
        bytes.extend(b"\x02\0\x10\0data\0\x7d\0\0");
        bytes.resize(44 + 32_000, 0);
        fs::write(path, bytes)
    }

    #[allow(clippy::unwrap_used)]
    fn job_key(input: &Path, models: &Models, output: &Path, dll: &Path, worker_exe: &Path) -> Key {
        let pinned = pin_models(models.clone()).unwrap();
        compute_key(
            input,
            &pinned,
            output,
            dll,
            worker_exe,
            Engine::worker_threads(),
        )
        .unwrap()
    }

    #[allow(clippy::unwrap_used)]
    fn prepare_job(dir: &Path) -> (PathBuf, PathBuf, PathBuf, Models) {
        let input = dir.join("audio.wav");
        write_wav(&input).unwrap();
        let output = dir.join("audio.txt");
        let model = dir.join("model.gguf");
        fs::write(&model, b"model").unwrap();
        let dll = dir.join("speech.dll");
        fs::write(&dll, b"engine").unwrap();
        let models = Models {
            asr: ModelSource::File(model.clone()),
            vad: ModelSource::File(model),
            diarization: None,
        };
        (input, output, dll, models)
    }

    #[test]
    fn a_journal_made_with_one_thread_count_is_refused_with_another() {
        let dir = tempfile::tempdir().unwrap();
        let (input, output, dll, models) = prepare_job(dir.path());
        let pinned = pin_models(models).unwrap();
        let exe = std::env::current_exe().unwrap();
        let two = compute_key(&input, &pinned, &output, &dll, &exe, 2).unwrap();
        let four = compute_key(&input, &pinned, &output, &dll, &exe, 4).unwrap();
        assert_ne!(two, four);
        let state = state_path(&output);
        drop(Journal::open(state.clone(), two).unwrap());
        assert!(matches!(
            Journal::open(state, four),
            Err(StateError::Unusable(_))
        ));
    }

    #[test]
    fn cancelling_before_the_journal_opens_discards_only_a_matching_unlocked_state_file() {
        let dir = tempfile::tempdir().unwrap();
        let (input, output, dll, models) = prepare_job(dir.path());
        let state = state_path(&output);
        let key = job_key(
            &input,
            &models,
            &output,
            &dll,
            &std::env::current_exe().unwrap(),
        );

        drop(Journal::open(state.clone(), key).unwrap());
        assert!(state.exists());
        let control = JobControl::new();
        control.cancel();
        let outcome = transcribe_streaming(
            &input,
            models.clone(),
            &output,
            &JournalPlace::BesideOutput,
            &dll,
            &control,
            &mut |_| {},
        )
        .expect("cancellation is not an error");
        assert!(matches!(outcome, StreamOutcome::Cancelled), "{outcome:?}");
        assert!(!state.exists(), "matching unlocked state survived cancel");

        let locked = Journal::open(state.clone(), key).unwrap();
        let control = JobControl::new();
        control.cancel();
        let outcome = transcribe_streaming(
            &input,
            models.clone(),
            &output,
            &JournalPlace::BesideOutput,
            &dll,
            &control,
            &mut |_| {},
        )
        .expect("cancellation is not an error");
        assert!(matches!(outcome, StreamOutcome::Cancelled), "{outcome:?}");
        assert!(state.exists(), "locked state was removed");
        drop(locked);

        fs::remove_file(&state).unwrap();
        let other = Journal::open(state.clone(), Key::from([0; 32])).unwrap();
        drop(other);
        let before = fs::read(&state).unwrap();
        let control = JobControl::new();
        control.cancel();
        let outcome = transcribe_streaming(
            &input,
            models,
            &output,
            &JournalPlace::BesideOutput,
            &dll,
            &control,
            &mut |_| {},
        )
        .expect("cancellation is not an error");
        assert!(matches!(outcome, StreamOutcome::Cancelled), "{outcome:?}");
        assert_eq!(
            fs::read(&state).unwrap(),
            before,
            "mismatched state changed"
        );
        fs::remove_file(&state).unwrap();
    }

    fn settle_ready_job(
        dir: &Path,
    ) -> Result<(PathBuf, PathBuf, PathBuf, Models, PathBuf), String> {
        settle_ready_job_at(dir, &JournalPlace::BesideOutput)
    }

    fn settle_ready_job_at(
        dir: &Path,
        place: &JournalPlace,
    ) -> Result<(PathBuf, PathBuf, PathBuf, Models, PathBuf), String> {
        let (input, output, dll, models) = prepare_job(dir);
        let state = checkpoint_path(&output, place);
        if let Some(parent) = state.parent() {
            fs::create_dir_all(parent).map_err(|error| error.to_string())?;
        }
        let exe = std::env::current_exe().map_err(|error| error.to_string())?;
        let key = job_key(&input, &models, &output, &dll, &exe);
        {
            let mut journal =
                Journal::open(state.clone(), key).map_err(|error| format!("{error:?}"))?;
            for (index, text) in ["前", "後"].into_iter().enumerate() {
                let start = SamplePos::new(index as u64 * 16_000 + 1);
                let end = SamplePos::new(index as u64 * 16_000 + 3);
                let span = Span::new(start, end).ok_or_else(|| String::from("invalid span"))?;
                let region = Region {
                    index,
                    ordinal: index,
                    span,
                    pushed: SamplePos::new((index as u64 + 1) * 16_000),
                    at_end: false,
                    samples: &[],
                };
                if !journal
                    .text(region, |_| Ok(text.to_owned()))
                    .map_err(|error| format!("{error:?}"))?
                {
                    return Err(String::from("blank region"));
                }
            }
            journal
                .end(Ending {
                    count: 2,
                    length: SamplePos::new(32_000),
                    max_window_samples: 0,
                    damage: None,
                })
                .map_err(|error| error.to_string())?;
        }
        fs::write(&output, "前\n後\n").map_err(|error| error.to_string())?;
        Ok((input, output, dll, models, state))
    }

    #[test]
    fn a_cancelled_settle_replay_discards_the_journal_and_reports_cancelled() {
        let dir = tempfile::tempdir().unwrap();
        let (input, output, dll, models, state) = settle_ready_job(dir.path()).unwrap();

        let control = JobControl::new();
        let cancel = control.clone();
        let mut events = Vec::new();
        let outcome = transcribe_streaming(
            &input,
            models,
            &output,
            &JournalPlace::BesideOutput,
            &dll,
            &control,
            &mut |event| {
                if matches!(event, WorkerEvent::RegionHeard(_)) {
                    cancel.cancel();
                }
                events.push(event);
            },
        )
        .expect("cancelling during settle replay is not an error");
        assert!(matches!(outcome, StreamOutcome::Cancelled), "{outcome:?}");
        assert!(!state.exists(), "cancelled settle replay kept the journal");
        let replay_progress = events.iter().position(|event| {
            matches!(
                event,
                WorkerEvent::Progress(progress)
                    if progress.replayed
                        && progress.decoded == SamplePos::ZERO
                        && progress.total == Some(SamplePos::new(32_000))
            )
        });
        let first_region = events
            .iter()
            .position(|event| matches!(event, WorkerEvent::RegionHeard(_)));
        assert!(
            replay_progress.is_some(),
            "settle replay did not announce replaying: {events:?}"
        );
        assert!(
            replay_progress < first_region,
            "settle replay progress came after its first region: {events:?}"
        );
        assert_eq!(
            events
                .iter()
                .filter(|event| matches!(event, WorkerEvent::RegionHeard(_)))
                .count(),
            1,
            "cancelled replay kept going: {events:?}"
        );
    }

    #[test]
    fn a_paused_settle_replay_keeps_the_journal_for_a_clean_retry() {
        let dir = tempfile::tempdir().unwrap();
        let (input, output, dll, models, state) = settle_ready_job(dir.path()).unwrap();

        let control = JobControl::new();
        let pause = control.clone();
        let mut heard = 0_usize;
        let outcome = transcribe_streaming(
            &input,
            models.clone(),
            &output,
            &JournalPlace::BesideOutput,
            &dll,
            &control,
            &mut |event| {
                if matches!(event, WorkerEvent::RegionHeard(_)) {
                    heard += 1;
                    if heard == 1 {
                        pause.pause();
                    }
                }
            },
        )
        .expect("pausing during settle replay is not an error");
        assert!(matches!(outcome, StreamOutcome::Paused), "{outcome:?}");
        assert_eq!(heard, 1);
        assert!(state.exists(), "paused settle replay removed the journal");

        let healthy = JobControl::new();
        let mut events = Vec::new();
        let outcome = transcribe_streaming(
            &input,
            models,
            &output,
            &JournalPlace::BesideOutput,
            &dll,
            &healthy,
            &mut |event| events.push(event),
        )
        .expect("the healthy retry settles");
        assert!(matches!(outcome, StreamOutcome::Finished(_)), "{outcome:?}");
        assert_eq!(
            events
                .iter()
                .filter(|event| matches!(event, WorkerEvent::RegionHeard(_)))
                .count(),
            2
        );
        assert!(
            events
                .iter()
                .any(|event| matches!(event, WorkerEvent::Ready))
        );
        assert!(!state.exists(), "settled journal was not removed");
        assert_eq!(fs::read(&output).unwrap(), "前\n後\n".as_bytes());
    }

    #[test]
    fn a_kept_journal_settles_twice_and_cancel_still_discards_it() {
        use umayado_ui_model::protocol::JobPath;

        let dir = tempfile::tempdir().unwrap();
        let kept = dir.path().join("sessions/1/recognition.rsm");
        let place = JournalPlace::Kept(JobPath::try_from(kept.clone()).unwrap());
        let (input, output, dll, models, state) = settle_ready_job_at(dir.path(), &place).unwrap();
        assert_eq!(state, kept);
        let journal_bytes = fs::read(&state).unwrap();
        let output_bytes = fs::read(&output).unwrap();
        for _ in 0..2 {
            let mut events = Vec::new();
            let outcome = transcribe_streaming(
                &input,
                models.clone(),
                &output,
                &place,
                &dll,
                &JobControl::new(),
                &mut |event| events.push(event),
            )
            .expect("a published kept job settles");
            assert!(matches!(outcome, StreamOutcome::Finished(_)), "{outcome:?}");
            assert!(
                events
                    .iter()
                    .any(|event| matches!(event, WorkerEvent::Ready)),
                "settle replay did not announce readiness: {events:?}"
            );
            assert_eq!(fs::read(&state).unwrap(), journal_bytes);
            assert_eq!(fs::read(&output).unwrap(), output_bytes);
        }

        let control = JobControl::new();
        let cancel = control.clone();
        let mut events = Vec::new();
        let outcome = transcribe_streaming(
            &input,
            models,
            &output,
            &place,
            &dll,
            &control,
            &mut |event| {
                if matches!(event, WorkerEvent::RegionHeard(_)) {
                    cancel.cancel();
                }
                events.push(event);
            },
        )
        .expect("cancelling a settle replay is not an error");
        assert!(matches!(outcome, StreamOutcome::Cancelled), "{outcome:?}");
        assert!(!state.exists(), "cancelled kept settle left the journal");
        assert_eq!(fs::read(&output).unwrap(), output_bytes);
    }

    #[test]
    fn cancelling_before_opening_discards_a_kept_journal_and_keeps_the_output_rule() {
        use umayado_ui_model::protocol::JobPath;

        let dir = tempfile::tempdir().unwrap();
        let (input, output, dll, models) = prepare_job(dir.path());
        let kept = dir.path().join("sessions/1/recognition.rsm");
        fs::create_dir_all(kept.parent().unwrap()).unwrap();
        let place = JournalPlace::Kept(JobPath::try_from(kept.clone()).unwrap());
        let key = job_key(
            &input,
            &models,
            &output,
            &dll,
            &std::env::current_exe().unwrap(),
        );
        drop(Journal::open(kept.clone(), key).unwrap());
        assert!(kept.exists());
        let control = JobControl::new();
        control.cancel();
        let outcome = transcribe_streaming(
            &input,
            models.clone(),
            &output,
            &place,
            &dll,
            &control,
            &mut |_| {},
        )
        .expect("cancellation is not an error");
        assert!(matches!(outcome, StreamOutcome::Cancelled), "{outcome:?}");
        assert!(!kept.exists(), "matching kept state survived cancel");
        assert!(!state_path(&output).exists());

        fs::write(&output, b"existing").unwrap();
        let refusal = transcribe_streaming(
            &input,
            models,
            &output,
            &place,
            &dll,
            &JobControl::new(),
            &mut |_| {},
        )
        .expect_err("an existing output without a kept journal was accepted");
        assert!(
            matches!(refusal, Refusal::OutputExists { .. }),
            "{refusal:?}"
        );
        assert_eq!(fs::read(&output).unwrap(), b"existing");
    }

    #[test]
    fn moving_the_recording_keeps_the_resume_key_and_a_different_file_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let (input, output, dll, models) = prepare_job(dir.path());
        let exe = std::env::current_exe().unwrap();
        let key = job_key(&input, &models, &output, &dll, &exe);
        let journal_path = dir.path().join("sessions/1/recognition.rsm");
        fs::create_dir_all(journal_path.parent().unwrap()).unwrap();
        drop(Journal::open(journal_path.clone(), key).unwrap());
        let moved = dir.path().join("renamed.wav");
        fs::rename(&input, &moved).unwrap();
        let moved_key = job_key(&moved, &models, &output, &dll, &exe);
        assert_eq!(moved_key, key, "moving the recording changed the key");
        drop(
            Journal::open(journal_path.clone(), moved_key).expect("moved recording did not resume"),
        );
        fs::write(&moved, b"different audio").unwrap();
        let changed_key = job_key(&moved, &models, &output, &dll, &exe);
        assert_ne!(changed_key, key);
        let reason = match Journal::open(journal_path, changed_key) {
            Err(StateError::Unusable(reason)) => reason,
            _ => resume::UnusableReason::Unusable(String::new()),
        };
        assert!(
            matches!(reason, resume::UnusableReason::OtherConditions),
            "a different recording was not refused as changed conditions: {reason:?}"
        );
        assert!(
            reason.to_string().contains("前回の実行と入力ファイル")
                && reason.to_string().contains("違います"),
            "a different recording was not refused clearly: {reason:?}"
        );
    }
}

#[cfg(all(test, not(miri)))]
mod local_time_tests {
    use super::*;

    const DAY: u64 = 86_400_000;
    const HOUR: u64 = 3_600_000;
    const MINUTE: u64 = 60_000;

    fn at(year: i32, month: u8, day: u8, hour: u8, minute: u8) -> LocalTime {
        LocalTime::new(year, month, day, hour, minute, 0)
    }

    #[test]
    fn utc_calendar_handles_leap_years_and_the_year_boundary() {
        assert_eq!(utc_local_time(0), at(1970, 1, 1, 0, 0));
        assert_eq!(utc_local_time(999), at(1970, 1, 1, 0, 0));
        assert_eq!(utc_local_time(999 + DAY), at(1970, 1, 2, 0, 0));
        assert_eq!(
            utc_local_time(1_735_689_599_000),
            LocalTime::new(2024, 12, 31, 23, 59, 59)
        );
        assert_eq!(utc_local_time(1_735_689_600_000), at(2025, 1, 1, 0, 0));
        assert_eq!(
            utc_local_time(1_709_210_096_000),
            LocalTime::new(2024, 2, 29, 12, 34, 56)
        );
        assert_eq!(utc_local_time(951_782_400_000), at(2000, 2, 29, 0, 0));
        assert_eq!(utc_local_time(949_363_200_000), at(2000, 2, 1, 0, 0));
        assert_eq!(utc_local_time(949_363_200_000 - DAY), at(2000, 1, 31, 0, 0));
        assert_eq!(
            utc_local_time(1_735_603_200_000 + 14 * HOUR + 7 * MINUTE),
            LocalTime::new(2024, 12, 31, 14, 7, 0)
        );
    }

    #[cfg(windows)]
    mod windows_time {
        use windows::Win32::Foundation::{FILETIME, SYSTEMTIME};
        use windows::Win32::System::Time::{
            FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime, TzSpecificLocalTimeToSystemTime,
        };

        use super::*;

        fn utc_systemtime(ms: u64) -> SYSTEMTIME {
            let ticks = ms
                .saturating_mul(10_000)
                .saturating_add(116_444_736_000_000_000);
            let filetime = FILETIME {
                dwLowDateTime: ticks as u32,
                dwHighDateTime: (ticks >> 32) as u32,
            };
            let mut utc = SYSTEMTIME::default();
            // SAFETY: live filetime and a live SYSTEMTIME out-pointer.
            let converted = unsafe { FileTimeToSystemTime(&filetime, &mut utc) };
            assert!(converted.is_ok());
            utc
        }

        fn systemtime(local: LocalTime) -> SYSTEMTIME {
            SYSTEMTIME {
                wYear: u16::try_from(local.year).unwrap_or(0),
                wMonth: u16::from(local.month),
                wDay: u16::from(local.day),
                wHour: u16::from(local.hour),
                wMinute: u16::from(local.minute),
                wSecond: u16::from(local.second),
                ..SYSTEMTIME::default()
            }
        }

        fn instant_offset_minutes(ms: u64, local: LocalTime) -> i64 {
            let days = days_from_civil(local.year, local.month, local.day);
            let pseudo_ms = days * DAY as i64
                + i64::from(local.hour) * 3_600_000
                + i64::from(local.minute) * 60_000
                + i64::from(local.second) * 1_000;
            (pseudo_ms - ms as i64) / 60_000
        }

        fn days_from_civil(year: i32, month: u8, day: u8) -> i64 {
            let y = i64::from(year) - i64::from(month <= 2);
            let era = y.div_euclid(400);
            let yoe = y - era * 400;
            let mp = if month > 2 {
                i64::from(month) - 3
            } else {
                i64::from(month) + 9
            };
            let doy = (153 * mp + 2) / 5 + i64::from(day) - 1;
            let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
            era * 146_097 + doe - 719_468
        }

        #[test]
        fn local_time_round_trips_at_the_year_boundary_and_around_dst() {
            let instants = [
                0_u64,
                1_735_687_800_000,
                1_735_689_599_000,
                1_735_689_600_000,
                1_735_691_400_000,
                1_735_776_000_000,
                1_710_050_400_000,
                1_710_054_000_000,
                1_710_057_600_000,
                1_730_590_200_000,
                1_730_602_800_000,
                1_730_620_800_000,
            ];
            for ms in instants {
                let utc = utc_systemtime(ms);
                let local = local_time(ms);
                assert_eq!(
                    local_time(ms),
                    local,
                    "the same instant gave two local readings"
                );
                let mut back = SYSTEMTIME::default();
                let local_sys = systemtime(local);
                // SAFETY: live local SYSTEMTIME and a live out-pointer.
                let result =
                    unsafe { TzSpecificLocalTimeToSystemTime(None, &local_sys, &mut back) };
                assert!(result.is_ok(), "reverse conversion failed for {ms}");
                assert_eq!(back.wYear, utc.wYear, "{ms}");
                assert_eq!(back.wMonth, utc.wMonth, "{ms}");
                assert_eq!(back.wDay, utc.wDay, "{ms}");
                assert_eq!(back.wHour, utc.wHour, "{ms}");
                assert_eq!(back.wMinute, utc.wMinute, "{ms}");
                assert_eq!(back.wSecond, utc.wSecond, "{ms}");
            }
        }

        #[test]
        fn local_time_follows_the_system_offset_in_summer_and_winter() {
            let winter = 1_736_942_400_000;
            let summer = 1_752_580_800_000;
            let winter_local = local_time(winter);
            let summer_local = local_time(summer);
            let winter_offset = instant_offset_minutes(winter, winter_local);
            let summer_offset = instant_offset_minutes(summer, summer_local);
            assert!((-14 * 60..=14 * 60).contains(&winter_offset));
            assert!((-14 * 60..=14 * 60).contains(&summer_offset));
            if winter_offset != summer_offset {
                assert_eq!((summer_offset - winter_offset) % 15, 0);
                assert_ne!(summer_offset, winter_offset);
            }
            let utc = utc_systemtime(summer);
            let mut expected = SYSTEMTIME::default();
            // SAFETY: live utc SYSTEMTIME and a live out-pointer.
            let ok = unsafe { SystemTimeToTzSpecificLocalTime(None, &utc, &mut expected).is_ok() };
            assert!(ok);
            assert_eq!(summer_local, from_systemtime(expected));
        }
    }
}
