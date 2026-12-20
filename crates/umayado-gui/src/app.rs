use std::borrow::Cow;
use std::cell::RefCell;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use rune::text::installed_families;
use rune::{
    Align, AppHandle, Color, Cursor, Cx, El, Family, FileDialogOptions, KeepAwakeGuard, Key,
    KeyEvent, ScrollSpec, Side, TextStyle, Tx, col, el, row, spacer, text,
};
use umayado_core::{RATE, SamplePos, Task};
use umayado_models::{Catalog, Entry};
use umayado_ui_model::eta::{EtaEstimator, ProgressSnapshot};
use umayado_ui_model::layout::{
    FontConfig, FontMetricsKey, LabelStyle, LayoutMetrics, RowLook, STRIP_HEIGHT_PX,
    TOOLBAR_HEIGHT_PX, ViewPreset,
};
use umayado_ui_model::projection::{
    DisplayRow, Fact, Mode, RowKey, RowSpeaker, TranscriptProjection,
};
use umayado_ui_model::protocol::{JobPath, ModelChoice, ModelSelection, WorkerEvent};
use umayado_ui_model::session::{Failure, Session, SessionEffect, SessionState, Stage, UiAction};
use umayado_ui_model::settings::{
    InstalledModels, JobSettings, ModelPlan, RunModels, Settings, Slot, ViewSettings,
};
use umayado_ui_model::theme::{
    Interaction, PaletteId, ResolvedTheme, Rgb, SemanticTokens, ThemeMode, ThemeSelection,
};

use crate::bridge::{ActionSink, DemoWorkerHost, ProcessWorkerHost, WorkerHost};
use crate::demo_data;
use crate::settings_file;

const MASTER_FONT: (f32, f32) = (13.0, 500.0);
const CONTROL_FONT: (f32, f32) = (12.0, 500.0);
const SMALL_FONT: (f32, f32) = (11.0, 500.0);

const TAKU_ROW_NUM_W: f32 = 44.0;
const TAKU_TIME_W: f32 = 70.0;
const TAKU_LANE_W: f32 = 48.0;
const TAKU_SPEAKER_W: f32 = 146.0;
const TAKU_GAP: f32 = 10.0;
const STANDARD_TIME_W: f32 = 72.0;
const STANDARD_SPEAKER_W: f32 = 152.0;
const STANDARD_GAP: f32 = 12.0;
const STANDARD_PAD_X: f32 = 18.0;
const TAIDAN_SPEAKER_W: f32 = 150.0;
const TAIDAN_GAP: f32 = 12.0;
const TAIDAN_PAD_X: f32 = 20.0;
const TAIDAN_FIXED_W: f32 = 208.0;
const MARKER_W: f32 = 34.0;

const REPLAY_BATCH_LIMIT: usize = 128;
const REPLAY_BATCH_DELAY: Duration = Duration::from_millis(50);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Popover {
    Settings,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Notice {
    Banner,
    Failure,
    Settings,
    Local,
}

#[derive(Clone)]
struct ModelOption {
    id: String,
    choice: ModelChoice,
}

#[derive(Clone, Default)]
struct ModelOptions {
    asr: Vec<ModelOption>,
    vad: Vec<ModelOption>,
    diarization: Vec<ModelOption>,
}

impl ModelOptions {
    fn installed(&self) -> InstalledModels {
        InstalledModels {
            asr: self.asr.iter().map(|option| option.id.clone()).collect(),
            vad: self.vad.iter().map(|option| option.id.clone()).collect(),
            diarizer: self
                .diarization
                .iter()
                .map(|option| option.id.clone())
                .collect(),
        }
    }
}

fn set_choice(target: &mut Option<String>, id: &str) -> bool {
    if target.as_deref() == Some(id) {
        false
    } else {
        *target = Some(id.to_owned());
        true
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct RowHeightSlot {
    id: RowKey,
    text_hash: u64,
    opens_turn: bool,
    height: f32,
}

#[derive(Default)]
struct HeightCache {
    key: Option<FontMetricsKey>,
    body_width: u32,
    slots: Vec<RowHeightSlot>,
}

impl HeightCache {
    fn prepare(
        &mut self,
        rows: &[DisplayRow],
        preset: ViewPreset,
        metrics: &LayoutMetrics,
        body_width: u32,
    ) {
        let invalid = self.key.as_ref() != Some(&metrics.key) || self.body_width != body_width;
        if invalid {
            self.key = Some(metrics.key.clone());
            self.body_width = body_width;
            self.slots.clear();
        }
        if self.slots.len() > rows.len() {
            self.slots.truncate(rows.len());
        }
        for (index, row) in rows.iter().enumerate() {
            let above = index
                .checked_sub(1)
                .and_then(|previous| rows.get(previous))
                .map(|previous| &previous.speaker);
            let look = RowLook::new(preset, above, &row.speaker);
            let text_hash = fnv1a(row.text.as_bytes());
            let reusable = self.slots.get(index).is_some_and(|slot| {
                slot.id == row.id
                    && slot.text_hash == text_hash
                    && slot.opens_turn == look.opens_turn
            });
            if reusable {
                continue;
            }
            let height = estimate_row_height(&row.text, look, metrics, body_width);
            let slot = RowHeightSlot {
                id: row.id,
                text_hash,
                opens_turn: look.opens_turn,
                height,
            };
            if let Some(existing) = self.slots.get_mut(index) {
                *existing = slot;
            } else {
                self.slots.push(slot);
            }
        }
    }

    fn height(&self, index: usize) -> f32 {
        self.slots.get(index).map_or(84.0, |slot| slot.height)
    }
}

fn fnv1a(bytes: &[u8]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

fn estimate_row_height(text: &str, look: RowLook, metrics: &LayoutMetrics, body_width: u32) -> f32 {
    let lines = estimate_lines(text, metrics.body_size_px as f32, body_width as f32);
    let gap = if look.opens_turn {
        metrics.turn_gap_px
    } else {
        0
    };
    let height = metrics.line_height_px as f32 * lines as f32
        + 2.0 * metrics.row_padding_px as f32
        + gap as f32
        + metrics.divider_px as f32;
    height.max(18.0)
}

fn char_width(ch: char) -> f32 {
    if ch.is_ascii() {
        match ch {
            ' ' => 0.32,
            '.' | ',' | ':' | ';' | '!' | '\'' | '|' | 'i' | 'l' | 'I' => 0.3,
            'm' | 'w' | 'M' | 'W' => 0.86,
            _ => 0.56,
        }
    } else {
        1.0
    }
}

fn estimate_lines(text: &str, size_px: f32, width_px: f32) -> usize {
    let width = width_px.max(size_px * 4.0);
    let mut lines = 1usize;
    let mut used = 0.0f32;
    for ch in text.chars() {
        if ch == '\n' {
            lines += 1;
            used = 0.0;
            continue;
        }
        let advance = char_width(ch) * size_px;
        if used > 0.0 && used + advance > width {
            lines += 1;
            used = advance;
        } else {
            used += advance;
        }
    }
    lines
}

fn body_width_px(preset: ViewPreset, metrics: &LayoutMetrics, window_width: f32) -> u32 {
    let width = window_width.max(320.0);
    let body = match preset {
        ViewPreset::Taku => width - 402.0,
        ViewPreset::Standard => {
            let max = metrics.body_max_width_px.map_or(width, |max| max as f32);
            (width - 330.0).min(max)
        }
        ViewPreset::Taidan => {
            let max = metrics.body_max_width_px.map_or(600.0, |max| max as f32);
            let inner = (TAIDAN_FIXED_W + max).min((width - 2.0 * TAIDAN_PAD_X).max(200.0));
            inner - TAIDAN_FIXED_W
        }
    };
    body.max(80.0).round() as u32
}

fn color(rgb: Rgb) -> Color {
    Color::srgb_u8(rgb.r, rgb.g, rgb.b)
}

#[derive(Clone)]
struct RowBuildCtx {
    preset: ViewPreset,
    metrics: LayoutMetrics,
    font: FontConfig,
    resolved: ResolvedTheme,
}

#[derive(Default)]
struct ReplayBatch {
    replaying: bool,
    pending: Vec<WorkerEvent>,
    since: Option<Instant>,
}

impl ReplayBatch {
    fn accept(&mut self, event: WorkerEvent, now: Instant) -> Vec<WorkerEvent> {
        let mut ready = Vec::new();
        match event {
            WorkerEvent::Progress(progress) => {
                if progress.replayed {
                    self.replaying = true;
                } else if self.replaying {
                    self.replaying = false;
                    self.take_into(&mut ready);
                }
                if self.expired(now) {
                    self.take_into(&mut ready);
                }
                ready.push(WorkerEvent::Progress(progress));
            }
            WorkerEvent::RegionHeard(_) | WorkerEvent::TurnsSettled(_) if self.replaying => {
                if self.since.is_none() {
                    self.since = Some(now);
                }
                self.pending.push(event);
                if self.pending.len() >= REPLAY_BATCH_LIMIT || self.expired(now) {
                    self.take_into(&mut ready);
                }
            }
            event => {
                self.replaying = false;
                self.take_into(&mut ready);
                ready.push(event);
            }
        }
        ready
    }

    fn drain(&mut self) -> Vec<WorkerEvent> {
        let mut ready = Vec::new();
        self.take_into(&mut ready);
        ready
    }

    fn flush_if_due(&mut self, now: Instant) -> Vec<WorkerEvent> {
        if self.expired(now) {
            self.drain()
        } else {
            Vec::new()
        }
    }

    fn delay_until_due(&self, now: Instant) -> Option<Duration> {
        self.since
            .map(|since| REPLAY_BATCH_DELAY.saturating_sub(now.duration_since(since)))
    }

    fn finish(&mut self) -> Vec<WorkerEvent> {
        self.replaying = false;
        self.drain()
    }

    fn take_into(&mut self, ready: &mut Vec<WorkerEvent>) {
        self.since = None;
        ready.append(&mut self.pending);
    }

    fn expired(&self, now: Instant) -> bool {
        self.since
            .is_some_and(|since| now.duration_since(since) >= REPLAY_BATCH_DELAY)
    }
}

pub(crate) struct UiState {
    handle: AppHandle<UiState>,
    host: Box<dyn WorkerHost>,
    session: Session,
    projection: TranscriptProjection,
    replay_batch: ReplayBatch,
    eta: EtaEstimator,
    progress: ProgressSnapshot,
    clock: Instant,
    rows_version: u64,
    heights: RefCell<HeightCache>,
    settings: Settings,
    popover: Option<Popover>,
    drag_hover: bool,
    selected: Option<RowKey>,
    visible: Range<usize>,
    models_folder: PathBuf,
    models_scan: Result<ModelOptions, String>,
    demo_models: bool,
    panel_input: Option<JobPath>,
    settings_path: Option<PathBuf>,
    settings_write_failed: bool,
    /// Stays until it is closed or a save works. `local_error` goes with the
    /// next action, which would hide that settings are not being kept.
    settings_error: Option<String>,
    sleep_guard: Option<KeepAwakeGuard>,
    failure_hidden: bool,
    local_error: Option<String>,
    queued_actions: Arc<Mutex<Vec<UiAction>>>,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Probe {
    pub(crate) rows: usize,
    pub(crate) provisional: usize,
    pub(crate) running: bool,
    pub(crate) paused: bool,
    pub(crate) banner: bool,
    pub(crate) eta: bool,
    pub(crate) selected: bool,
    pub(crate) inhibited: bool,
    pub(crate) idle: bool,
}

pub(crate) fn models_folder() -> PathBuf {
    std::env::var_os("UMAYADO_MODELS")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("models"))
}

fn scan_models(folder: &Path) -> Result<Catalog, String> {
    Catalog::scan(folder).map_err(|error| error.to_string())
}

fn model_options(catalog: &Catalog, folder: &Path) -> ModelOptions {
    let collect = |task: Task| {
        let mut seen: Vec<String> = Vec::new();
        let mut options = Vec::new();
        for entry in catalog
            .models
            .iter()
            .filter(|entry| entry.task() == Some(task))
        {
            let id = entry.id();
            if seen.contains(&id) {
                continue;
            }
            let Some(choice) = choice_for_entry(entry, folder) else {
                continue;
            };
            seen.push(id.clone());
            options.push(ModelOption { id, choice });
        }
        options
    };
    ModelOptions {
        asr: collect(Task::Recognition),
        vad: collect(Task::Detection),
        diarization: collect(Task::Diarization),
    }
}

fn demo_model_options(catalog: demo_data::DemoCatalog) -> ModelOptions {
    let convert = |models: Vec<demo_data::DemoModel>| {
        models
            .into_iter()
            .filter_map(|model| {
                let path = JobPath::try_from(PathBuf::from(model.file)).ok()?;
                Some(ModelOption {
                    id: model.id.to_owned(),
                    choice: ModelChoice::File(path),
                })
            })
            .collect()
    };
    ModelOptions {
        asr: convert(catalog.asr),
        vad: convert(catalog.vad),
        diarization: convert(catalog.diarization),
    }
}

fn demo_job(options: &ModelOptions) -> JobSettings {
    JobSettings {
        asr: options.asr.first().map(|option| option.id.clone()),
        vad: options.vad.first().map(|option| option.id.clone()),
        diarize: true,
        diarizer: options.diarization.first().map(|option| option.id.clone()),
    }
}

impl UiState {
    pub(crate) fn new(
        handle: AppHandle<UiState>,
        host: Box<dyn WorkerHost>,
        models_folder: PathBuf,
        prepare_demo: bool,
        settings_path: Option<PathBuf>,
    ) -> Self {
        let models_scan =
            scan_models(&models_folder).map(|catalog| model_options(&catalog, &models_folder));
        let (settings, load_error) = match &settings_path {
            Some(path) => match settings_file::load(path) {
                Ok(settings) => (settings, None),
                Err(error) => (
                    Settings::default(),
                    Some(format!("設定を読み込めませんでした: {error}")),
                ),
            },
            None => (Settings::default(), None),
        };
        let mut state = Self {
            handle,
            host,
            session: Session::new(),
            projection: TranscriptProjection::new(Mode::Diarized),
            replay_batch: ReplayBatch::default(),
            eta: EtaEstimator::new(),
            progress: ProgressSnapshot::default(),
            clock: Instant::now(),
            rows_version: 0,
            heights: RefCell::new(HeightCache::default()),
            settings,
            popover: None,
            drag_hover: false,
            selected: None,
            visible: 0..0,
            models_folder,
            models_scan,
            demo_models: false,
            panel_input: None,
            settings_path,
            settings_write_failed: false,
            settings_error: load_error,
            sleep_guard: None,
            failure_hidden: false,
            local_error: None,
            queued_actions: Arc::new(Mutex::new(Vec::new())),
        };
        if prepare_demo {
            state.prepare_demo_inputs();
        }
        state
    }

    fn prepare_demo_inputs(&mut self) {
        self.install_demo_models(demo_data::demo_catalog());
        let _ = self
            .session
            .handle(UiAction::PickFile(demo_data::demo_input_path()));
        self.sync_setup_panel();
    }

    fn install_demo_models(&mut self, catalog: demo_data::DemoCatalog) {
        let options = demo_model_options(catalog);
        self.settings.job = demo_job(&options);
        self.models_scan = Ok(options);
        self.demo_models = true;
    }

    fn sync_setup_panel(&mut self) {
        let shown = self.session.setup_input().cloned();
        if shown != self.panel_input {
            self.panel_input = shown;
            if self.panel_input.is_some() {
                self.rescan_models();
            }
        }
    }

    fn action_sink(&self) -> ActionSink {
        let handle = self.handle.clone();
        let queued = Arc::clone(&self.queued_actions);
        Arc::new(move |action| {
            if let Ok(mut actions) = queued.lock() {
                actions.push(action);
            }
            handle.update(move |state, tx| {
                state.drain_actions();
                state.arm_replay_wake(tx);
            });
        })
    }

    fn clock_ms(&self) -> u64 {
        u64::try_from(self.clock.elapsed().as_millis()).unwrap_or(u64::MAX)
    }

    pub(crate) fn dispatch(&mut self, action: UiAction) {
        match action {
            UiAction::WorkerEvent(event) => self.dispatch_worker_events(vec![event]),
            action => self.dispatch_other(action),
        }
    }

    pub(crate) fn drain_actions(&mut self) {
        let actions = {
            let mut queued = match self.queued_actions.lock() {
                Ok(queued) => queued,
                Err(poisoned) => poisoned.into_inner(),
            };
            std::mem::take(&mut *queued)
        };
        for group in group_actions(actions) {
            match group {
                ActionGroup::WorkerEvents(events) => self.dispatch_worker_events(events),
                ActionGroup::Other(action) => self.dispatch_other(action),
            }
        }
        self.flush_replay_if_due(Instant::now());
    }

    pub(crate) fn poll(&mut self, now: Instant, tx: &mut Tx) -> bool {
        let changed = self.flush_replay_if_due(now);
        self.arm_replay_wake_at(tx, now);
        changed
    }

    fn arm_replay_wake(&self, tx: &mut Tx) {
        self.arm_replay_wake_at(tx, Instant::now());
    }

    fn arm_replay_wake_at(&self, tx: &mut Tx, now: Instant) {
        if let Some(delay) = self.replay_batch.delay_until_due(now) {
            tx.wake_after(delay);
        }
    }

    fn flush_replay_if_due(&mut self, now: Instant) -> bool {
        let flushed = self.replay_batch.flush_if_due(now);
        if flushed.is_empty() {
            return false;
        }
        self.ingest_events(flushed);
        true
    }

    fn dispatch_worker_events(&mut self, events: Vec<WorkerEvent>) {
        if events.is_empty() {
            return;
        }
        self.local_error = None;
        let mut facts = Vec::with_capacity(events.len() + self.replay_batch.pending.len());
        let mut relayout = false;
        let now = Instant::now();
        for event in events {
            if let WorkerEvent::Progress(progress) = &event {
                let now_ms = self.clock_ms();
                self.progress = self.eta.update(now_ms, *progress);
            }
            for ready in self.replay_batch.accept(event.clone(), now) {
                if let Some(fact) = ready.into_fact() {
                    relayout |= !matches!(&fact, Fact::RegionHeard(_));
                    facts.push(fact);
                }
            }
            let effects = self.session.handle(UiAction::WorkerEvent(event));
            self.apply_effects(effects);
        }
        if !facts.is_empty() {
            self.projection.ingest(facts);
            if relayout {
                self.rows_version = self.rows_version.wrapping_add(1);
            }
        }
    }

    fn ingest_events(&mut self, events: Vec<WorkerEvent>) {
        let mut facts = Vec::new();
        let mut relayout = false;
        for event in events {
            if let Some(fact) = event.into_fact() {
                relayout |= !matches!(&fact, Fact::RegionHeard(_));
                facts.push(fact);
            }
        }
        if !facts.is_empty() {
            self.projection.ingest(facts);
            if relayout {
                self.rows_version = self.rows_version.wrapping_add(1);
            }
        }
    }

    fn dispatch_other(&mut self, action: UiAction) {
        let flushed = if matches!(&action, UiAction::WorkerExited { .. }) {
            self.replay_batch.finish()
        } else {
            self.replay_batch.drain()
        };
        self.ingest_events(flushed);
        if !matches!(&action, UiAction::DismissBanner) {
            self.local_error = None;
        }
        if matches!(
            &action,
            UiAction::PickFile(_)
                | UiAction::DropFiles(_)
                | UiAction::Start
                | UiAction::Resume
                | UiAction::SelectModels(_)
        ) {
            self.failure_hidden = false;
        }
        if matches!(&action, UiAction::PickFile(_) | UiAction::DropFiles(_)) {
            self.panel_input = None;
        }
        if let UiAction::Pause = &action
            && matches!(self.session.state(), SessionState::Running(_))
        {
            self.eta.on_paused(self.clock_ms());
        }
        let effects = self.session.handle(action);
        self.apply_effects(effects);
        if matches!(self.session.state(), SessionState::Idle) && !self.projection.rows().is_empty()
        {
            self.reset_transcript(Mode::Plain);
        }
        self.sync_setup_panel();
    }

    fn reset_transcript(&mut self, mode: Mode) {
        self.projection = TranscriptProjection::new(mode);
        self.eta = EtaEstimator::new();
        self.progress = ProgressSnapshot::default();
        self.rows_version = self.rows_version.wrapping_add(1);
        self.selected = None;
        self.visible = 0..0;
    }

    fn apply_effects(&mut self, effects: Vec<SessionEffect>) {
        for effect in effects {
            match effect {
                SessionEffect::SetSleepInhibit(on) => {
                    if on {
                        if self.sleep_guard.is_none() {
                            self.sleep_guard = KeepAwakeGuard::system("umayado 文字起こし中").ok();
                        }
                    } else {
                        self.sleep_guard = None;
                    }
                }
                SessionEffect::SpawnWorker(job_id) => {
                    let leftover = self.replay_batch.finish();
                    self.ingest_events(leftover);
                    let (mode, output) = match self.session.state().active_job() {
                        Some(job) => (
                            if job.spec.models.diarization.is_some() {
                                Mode::Diarized
                            } else {
                                Mode::Plain
                            },
                            job.spec.output.as_path().to_path_buf(),
                        ),
                        None => (Mode::Plain, PathBuf::new()),
                    };
                    self.reset_transcript(mode);
                    let sink = self.action_sink();
                    self.host.spawn(job_id, output, sink);
                }
                SessionEffect::SendCommand(command) => self.host.send(command),
                SessionEffect::ForceKillWorker => self.host.force_kill(),
                SessionEffect::DiscardJournal(spec) => self.host.discard_journal(spec),
            }
        }
    }

    fn rescan_models(&mut self) {
        if self.demo_models {
            return;
        }
        self.models_scan = scan_models(&self.models_folder)
            .map(|catalog| model_options(&catalog, &self.models_folder));
    }

    fn installed_models(&self) -> InstalledModels {
        self.models_scan
            .as_ref()
            .map_or_else(|_| InstalledModels::default(), ModelOptions::installed)
    }

    fn ready_selection(&self) -> Option<(ModelSelection, RunModels)> {
        let options = self.models_scan.as_ref().ok()?;
        let installed = options.installed();
        let ModelPlan::Ready(models) = self.settings.job.settle(&installed) else {
            return None;
        };
        let find = |list: &[ModelOption], id: &str| {
            list.iter()
                .find(|option| option.id == id)
                .map(|option| option.choice.clone())
        };
        let asr = find(&options.asr, &models.asr)?;
        let vad = find(&options.vad, &models.vad)?;
        let diarization = match &models.diarization {
            Some(id) => Some(find(&options.diarization, id)?),
            None => None,
        };
        Some((
            ModelSelection {
                asr,
                vad,
                diarization,
            },
            models,
        ))
    }

    fn remember_models(&mut self, models: &RunModels) {
        self.settings.job.asr = Some(models.asr.clone());
        self.settings.job.vad = Some(models.vad.clone());
        if self.settings.job.diarize
            && let Some(id) = &models.diarization
        {
            self.settings.job.diarizer = Some(id.clone());
        }
    }

    /// The one notice the strip shows. Others wait behind it until it is
    /// dismissed, so closing never drops one that was not on screen.
    fn notice(&self) -> Option<(Notice, String)> {
        if let Some(banner) = self.session.banner() {
            return Some((Notice::Banner, banner.japanese().to_owned()));
        }
        if let SessionState::Failed { failure, .. } = self.session.state()
            && !self.failure_hidden
        {
            let message = match failure {
                Failure::Refused(reason) => reason.clone(),
                Failure::Crashed { code: Some(code) } => {
                    format!("処理が中断されました（終了コード {code}）。")
                }
                Failure::Crashed { code: None } => "処理が中断されました。".to_owned(),
            };
            return Some((Notice::Failure, message));
        }
        let settings = self.settings_error.clone();
        let local = self.local_error.clone();
        settings
            .map(|error| (Notice::Settings, error))
            .or(local.map(|error| (Notice::Local, error)))
    }

    fn dismiss(&mut self, notice: Notice) {
        match notice {
            Notice::Banner => self.dispatch(UiAction::DismissBanner),
            Notice::Failure => self.failure_hidden = true,
            Notice::Settings => self.settings_error = None,
            Notice::Local => self.local_error = None,
        }
    }

    fn persist_settings(&mut self) {
        let Some(path) = self.settings_path.clone() else {
            return;
        };
        match settings_file::save(&path, &self.settings) {
            Ok(()) => {
                self.settings_write_failed = false;
                self.settings_error = None;
            }
            Err(error) => {
                if !self.settings_write_failed {
                    self.settings_write_failed = true;
                    self.settings_error = Some(format!("設定を保存できませんでした: {error}"));
                }
            }
        }
    }

    fn start_from_panel(&mut self, tx: &mut Tx) {
        let Some((selection, models)) = self.ready_selection() else {
            return;
        };
        self.remember_models(&models);
        self.dispatch(UiAction::SelectModels(selection));
        self.dispatch(UiAction::Start);
        self.persist_settings();
        if matches!(self.session.state(), SessionState::Running(_)) {
            tx.focus("primary-action", true);
        }
    }

    fn change_view(&mut self, change: impl FnOnce(&mut ViewSettings)) {
        let mut view = self.settings.view.clone();
        change(&mut view);
        if view != self.settings.view {
            self.settings.view = view;
            self.persist_settings();
        }
    }

    fn set_preset(&mut self, preset: ViewPreset) {
        self.change_view(|view| view.preset = preset);
    }

    fn set_theme_mode(&mut self, mode: ThemeMode) {
        self.change_view(|view| view.theme.mode = mode);
    }

    fn set_palette(&mut self, palette: PaletteId) {
        self.change_view(|view| view.theme.palette = palette);
    }

    fn choose_model(&mut self, slot: Slot, id: &str) {
        let changed = match slot {
            Slot::Asr => set_choice(&mut self.settings.job.asr, id),
            Slot::Vad => set_choice(&mut self.settings.job.vad, id),
            Slot::Diarizer => set_choice(&mut self.settings.job.diarizer, id),
        };
        if changed {
            self.persist_settings();
        }
    }

    fn set_diarize(&mut self, on: bool) {
        if self.settings.job.diarize != on {
            self.settings.job.diarize = on;
            self.persist_settings();
        }
    }

    fn adjust_font_size(&mut self, delta: i32) {
        let size = self.settings.view.font.size_px();
        let current = i32::from(size);
        let min = i32::from(FontConfig::MIN_SIZE_PX);
        let max = i32::from(FontConfig::MAX_SIZE_PX);
        let next = u16::try_from((current + delta).clamp(min, max)).unwrap_or(size);
        let family = self.settings.view.font.body_family().map(str::to_owned);
        let line_height = self.settings.view.font.line_height_percent();
        self.change_view(|view| {
            view.font = FontConfig::new(family, next, line_height);
        });
    }

    fn adjust_line_height(&mut self, delta: i32) {
        let percent = self.settings.view.font.line_height_percent();
        let current = i32::from(percent);
        let min = i32::from(FontConfig::MIN_LINE_HEIGHT_PERCENT);
        let max = i32::from(FontConfig::MAX_LINE_HEIGHT_PERCENT);
        let next = u16::try_from((current + delta).clamp(min, max)).unwrap_or(percent);
        let family = self.settings.view.font.body_family().map(str::to_owned);
        let size = self.settings.view.font.size_px();
        self.change_view(|view| {
            view.font = FontConfig::new(family, size, next);
        });
    }

    fn set_font_family(&mut self, family: Option<String>) {
        let size = self.settings.view.font.size_px();
        let line_height = self.settings.view.font.line_height_percent();
        self.change_view(|view| {
            view.font = FontConfig::new(family, size, line_height);
        });
    }

    fn move_selection(&mut self, delta: i32, tx: &mut Tx) {
        let rows = self.projection.rows();
        if rows.is_empty() {
            return;
        }
        let last = rows.len().saturating_sub(1);
        let next = match self
            .selected
            .and_then(|id| rows.iter().position(|row| row.id == id))
        {
            Some(index) => {
                let moved = index as i64 + i64::from(delta);
                usize::try_from(moved.clamp(0, last as i64)).unwrap_or(0)
            }
            None => self.visible.start.min(last),
        };
        let id = rows[next].id;
        self.selected = Some(id);
        tx.scroll_into_view(row_widget_key(id));
    }

    pub(crate) fn probe(&self) -> Probe {
        let rows = self.projection.rows();
        Probe {
            rows: rows.len(),
            provisional: rows.iter().filter(|row| row.provisional).count(),
            running: matches!(self.session.state(), SessionState::Running(_)),
            paused: matches!(self.session.state(), SessionState::Paused(_)),
            banner: self.session.banner().is_some(),
            eta: self.progress.eta_seconds.is_some(),
            selected: self.selected.is_some(),
            inhibited: self.sleep_guard.is_some(),
            idle: matches!(self.session.state(), SessionState::Idle),
        }
    }

    pub(crate) fn set_capture_view(
        &mut self,
        preset: ViewPreset,
        mode: ThemeMode,
        palette: PaletteId,
        font: FontConfig,
    ) {
        self.settings.view = ViewSettings {
            preset,
            theme: ThemeSelection { mode, palette },
            font,
        };
        self.popover = None;
        self.drag_hover = false;
    }

    pub(crate) fn set_popover(&mut self, popover: Option<Popover>) {
        self.popover = popover;
    }

    pub(crate) fn set_drag_hover(&mut self, hover: bool) {
        self.drag_hover = hover;
    }

    pub(crate) fn prepare_demo_and_start(&mut self) {
        self.prepare_demo_inputs();
        let Some((selection, models)) = self.ready_selection() else {
            return;
        };
        self.remember_models(&models);
        self.dispatch(UiAction::SelectModels(selection));
        self.dispatch(UiAction::Start);
    }

    pub(crate) fn load_completed_fixture(&mut self) {
        self.install_demo_models(demo_data::demo_catalog());
        let Some((selection, _)) = self.ready_selection() else {
            return;
        };
        let mut session = Session::new();
        let _ = session.handle(UiAction::SelectModels(selection));
        let _ = session.handle(UiAction::PickFile(demo_data::demo_input_path()));
        let _ = session.handle(UiAction::Start);
        let mut projection = TranscriptProjection::new(Mode::Diarized);
        let mut eta = EtaEstimator::new();
        let mut now_ms = 0u64;
        for event in demo_data::fixture_events() {
            if let WorkerEvent::Progress(progress) = &event {
                now_ms = now_ms.saturating_add(1_000);
                let _ = eta.update(now_ms, *progress);
            }
            if let Some(fact) = event.clone().into_fact() {
                projection.apply(fact);
            }
            let _ = session.handle(UiAction::WorkerEvent(event));
        }
        let _ = session.handle(UiAction::WorkerExited {
            code: Some(0),
            journal_exists: true,
        });
        self.session = session;
        self.replay_batch = ReplayBatch::default();
        self.projection = projection;
        self.progress = eta.snapshot();
        self.eta = eta;
        self.rows_version = self.rows_version.wrapping_add(1);
        self.selected = None;
        self.visible = 0..0;
        self.popover = None;
        self.drag_hover = false;
        self.failure_hidden = false;
        self.local_error = None;
        self.sync_setup_panel();
    }

    pub(crate) fn load_failed_fixture(&mut self) {
        self.install_demo_models(demo_data::demo_catalog());
        let Some((selection, _)) = self.ready_selection() else {
            return;
        };
        let mut session = Session::new();
        let _ = session.handle(UiAction::SelectModels(selection));
        let _ = session.handle(UiAction::PickFile(PathBuf::from("demo/refuse.m4a")));
        let _ = session.handle(UiAction::Start);
        let _ = session.handle(UiAction::WorkerEvent(WorkerEvent::Refused(
            "音声ファイルを開けませんでした（デモ）。".to_owned(),
        )));
        let _ = session.handle(UiAction::WorkerExited {
            code: Some(0),
            journal_exists: false,
        });
        self.session = session;
        self.replay_batch = ReplayBatch::default();
        self.projection = TranscriptProjection::new(Mode::Diarized);
        self.eta = EtaEstimator::new();
        self.progress = ProgressSnapshot::default();
        self.rows_version = self.rows_version.wrapping_add(1);
        self.selected = None;
        self.visible = 0..0;
        self.popover = None;
        self.drag_hover = false;
        self.failure_hidden = false;
        self.local_error = None;
        self.sync_setup_panel();
    }

    pub(crate) fn load_setup_fixture(&mut self) {
        self.load_setup(demo_data::demo_catalog());
    }

    pub(crate) fn load_missing_model_fixture(&mut self) {
        self.load_setup(demo_data::demo_catalog_missing_asr());
    }

    fn load_setup(&mut self, catalog: demo_data::DemoCatalog) {
        self.install_demo_models(catalog);
        let mut session = Session::new();
        let _ = session.handle(UiAction::PickFile(demo_data::demo_input_path()));
        self.session = session;
        self.replay_batch = ReplayBatch::default();
        self.projection = TranscriptProjection::new(Mode::Diarized);
        self.eta = EtaEstimator::new();
        self.progress = ProgressSnapshot::default();
        self.rows_version = self.rows_version.wrapping_add(1);
        self.selected = None;
        self.visible = 0..0;
        self.popover = None;
        self.drag_hover = false;
        self.failure_hidden = false;
        self.local_error = None;
        self.sync_setup_panel();
    }
}

enum ActionGroup {
    WorkerEvents(Vec<WorkerEvent>),
    Other(UiAction),
}

fn group_actions(actions: impl IntoIterator<Item = UiAction>) -> Vec<ActionGroup> {
    let mut groups = Vec::new();
    let mut events = Vec::new();
    for action in actions {
        if let UiAction::WorkerEvent(event) = action {
            events.push(event);
        } else {
            if !events.is_empty() {
                groups.push(ActionGroup::WorkerEvents(std::mem::take(&mut events)));
            }
            groups.push(ActionGroup::Other(action));
        }
    }
    if !events.is_empty() {
        groups.push(ActionGroup::WorkerEvents(events));
    }
    groups
}

fn row_widget_key(id: RowKey) -> String {
    format!("row-{}-{}", id.region, id.line)
}

fn body_family(font: &FontConfig) -> Family {
    font.body_family().map_or(Family::Sans, Family::intern)
}

fn body_text_style(metrics: &LayoutMetrics, font: &FontConfig) -> TextStyle {
    TextStyle::new(metrics.body_size_px as f32, 400.0)
        .lh(metrics.line_height_px as f32)
        .family(body_family(font))
}

fn fmt_timestamp(position: SamplePos) -> String {
    let seconds = position.index() / u64::from(RATE);
    let hours = seconds / 3_600;
    let minutes = (seconds / 60) % 60;
    let secs = seconds % 60;
    format!("{hours:02}:{minutes:02}:{secs:02}")
}

fn fmt_elapsed(seconds: u64) -> String {
    let hours = seconds / 3_600;
    let minutes = (seconds / 60) % 60;
    let secs = seconds % 60;
    format!("{hours}:{minutes:02}:{secs:02}")
}

fn fmt_eta(seconds: u64) -> String {
    if seconds >= 3_600 {
        format!("残り約 {} 時間 {} 分", seconds / 3_600, (seconds / 60) % 60)
    } else if seconds >= 60 {
        format!("残り約 {} 分", seconds / 60)
    } else {
        format!("残り約 {seconds} 秒")
    }
}

fn progress_times(snapshot: &ProgressSnapshot) -> String {
    let decoded = fmt_elapsed(snapshot.decoded.index() / u64::from(RATE));
    match snapshot.total {
        Some(total) => format!(
            "{decoded} / {}",
            fmt_elapsed(total.index() / u64::from(RATE))
        ),
        None if snapshot.decoded.index() == 0 => String::new(),
        None => decoded,
    }
}

fn text_style((size, weight): (f32, f32)) -> TextStyle {
    TextStyle::new(size, weight)
}

pub(crate) fn poll(s: &mut UiState, _clock: f64, tx: &mut Tx) -> bool {
    s.poll(Instant::now(), tx)
}

pub(crate) fn view(s: &UiState, cx: &mut Cx<UiState>) -> El {
    let system_dark = cx.system_dark();
    let resolved = s.settings.view.theme.resolve(system_dark);
    let t = resolved.tokens;
    let metrics = LayoutMetrics::new(s.settings.view.preset, &s.settings.view.font);
    let window_size = cx.window_size();
    let body_width = body_width_px(s.settings.view.preset, &metrics, window_size.0);
    s.heights.borrow_mut().prepare(
        s.projection.rows(),
        s.settings.view.preset,
        &metrics,
        body_width,
    );

    let toolbar = toolbar_el(s, &resolved);
    let strip = strip_el(s, &resolved);
    let central = if s.session.setup_input().is_some() {
        setup_panel_el(s, &resolved)
    } else if !s.projection.rows().is_empty() || s.session.is_busy() {
        transcript_el(s, &resolved, &metrics)
    } else {
        empty_el(s, &resolved)
    };

    let mut root = col()
        .key("root")
        .w_full()
        .h_full()
        .fill(color(t.bg_base))
        .child(toolbar)
        .child(strip)
        .child(central);

    if s.drag_hover {
        root = root.child(
            el().key("drop-line")
                .pin(Some(0.0), Some(0.0), Some(0.0), None)
                .h(2.0)
                .fill(color(t.accent_primary))
                .a11y_hidden(),
        );
    }

    if s.popover.is_some() {
        root = root.child(
            el().key("popover-backdrop")
                .absolute(0.0, 0.0)
                .size(window_size.0, window_size.1)
                .fill(color(t.bg_base).alpha(0.002))
                .on_press(|state: &mut UiState| state.popover = None),
        );
        let panel = settings_popover_el(s, &resolved);
        root = root.child(panel.anchored_fit("settings-trigger", Side::Bottom, Align::End, 4.0));
    }

    root.on_drop_files(|state: &mut UiState, files: &[PathBuf], _tx: &mut Tx| {
        state.dispatch(UiAction::DropFiles(files.to_vec()));
    })
    .on_drop_hover(|state: &mut UiState, over: bool, _tx: &mut Tx| {
        state.drag_hover = over;
    })
}

fn flat_button(
    key: &str,
    label: &str,
    base: Rgb,
    fg: Rgb,
    t: &SemanticTokens,
    resolved: &ResolvedTheme,
    font: TextStyle,
) -> El {
    el().key(key)
        .role("button")
        .label(label.to_owned())
        .focusable(true)
        .cursor(Cursor::Pointer)
        .px(10.0)
        .py(6.0)
        .radius(4.0)
        .fill(color(base))
        .hover_fill(color(resolved.flat(base, Interaction::Hover).fill))
        .press_fill(color(resolved.flat(base, Interaction::Active).fill))
        .focus_ring(2.0, 1.0, color(t.focus_ring))
        .child(text(label.to_owned()).font(font).color(color(fg)))
}

fn accent_button(
    key: &str,
    label: &str,
    t: &SemanticTokens,
    resolved: &ResolvedTheme,
    font: TextStyle,
) -> El {
    let rest = resolved.filled(t.accent_primary, t.accent_on_primary, Interaction::Rest);
    let hover = resolved.filled(t.accent_primary, t.accent_on_primary, Interaction::Hover);
    let active = resolved.filled(t.accent_primary, t.accent_on_primary, Interaction::Active);
    el().key(key)
        .role("button")
        .label(label.to_owned())
        .focusable(true)
        .cursor(Cursor::Pointer)
        .px(14.0)
        .py(6.0)
        .radius(5.0)
        .fill(color(rest.fill))
        .hover_fill(color(hover.fill))
        .press_fill(color(active.fill))
        .focus_ring(2.0, 1.0, color(t.focus_ring))
        .child(text(label.to_owned()).font(font).color(color(rest.ink)))
}

fn vertical_separator(t: &SemanticTokens) -> El {
    el().w(1.0)
        .h(18.0)
        .fill(color(t.border_subtle))
        .a11y_hidden()
}

fn open_dialog(tx: &mut Tx) {
    let options = FileDialogOptions {
        title: "音声ファイルを開く".to_owned(),
        ..Default::default()
    }
    .filter(
        "音声ファイル",
        &[
            "wav", "mp3", "m4a", "mp4", "flac", "ogg", "oga", "opus", "aac", "mkv", "webm",
        ],
    );
    tx.open_file(
        options,
        |state: &mut UiState, result, _tx: &mut Tx| match result {
            Ok(Some(path)) => state.dispatch(UiAction::PickFile(path)),
            Ok(None) => {}
            Err(error) => {
                state.local_error = Some(format!("ファイル選択を開けませんでした: {error}"));
            }
        },
    );
}

fn clip_chars(value: &str, max: usize) -> String {
    if value.chars().count() <= max {
        return value.to_owned();
    }
    let mut out: String = value.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

fn short_choice(choice: &ModelChoice) -> String {
    match choice {
        ModelChoice::File(path) => path.as_path().file_stem().map_or_else(
            || path.as_path().display().to_string(),
            |stem| stem.to_string_lossy().into_owned(),
        ),
        ModelChoice::Managed { selector, .. } => selector
            .rsplit('/')
            .next()
            .map_or_else(|| selector.clone(), str::to_owned)
            .split(['@', ':'])
            .next()
            .unwrap_or(selector)
            .to_owned(),
    }
}

fn display_file_name(path: &Path) -> String {
    path.file_name().map_or_else(
        || path.display().to_string(),
        |name| name.to_string_lossy().into_owned(),
    )
}

fn state_spec(state: &SessionState) -> Option<&umayado_ui_model::protocol::JobSpec> {
    match state {
        SessionState::Running(job)
        | SessionState::Pausing(job)
        | SessionState::Cancelling { job, .. } => Some(&job.spec),
        SessionState::Paused(spec)
        | SessionState::Discarding(spec)
        | SessionState::Completed { spec, .. }
        | SessionState::Failed { spec, .. } => Some(spec),
        SessionState::Idle => None,
    }
}

fn toolbar_el(s: &UiState, resolved: &ResolvedTheme) -> El {
    let t = resolved.tokens;
    let state = s.session.state();
    let primary = match state {
        SessionState::Running(_) => Some(("一時停止", Some(UiAction::Pause))),
        SessionState::Pausing(_) => Some(("一時停止中…", None)),
        SessionState::Paused(_) => Some(("再開", Some(UiAction::Resume))),
        SessionState::Discarding(_) => Some(("一時データを破棄中…", None)),
        SessionState::Cancelling { .. } => Some(("中止しています…", None)),
        SessionState::Failed { .. } if state.resumable_job().is_some() => {
            Some(("再開", Some(UiAction::Resume)))
        }
        SessionState::Idle | SessionState::Completed { .. } | SessionState::Failed { .. } => None,
    };
    let primary = primary.map(|(label, action)| match action {
        Some(action) => accent_button(
            "primary-action",
            label,
            &t,
            resolved,
            text_style(MASTER_FONT),
        )
        .on_press(move |state: &mut UiState| state.dispatch(action.clone())),
        // The same key keeps the focus here. Otherwise it moves on to 中止, and
        // the next press of Space throws the job away.
        None => el()
            .key("primary-action")
            .role("button")
            .label(label.to_owned())
            .focusable(true)
            .aria_disabled(true)
            .px(14.0)
            .py(6.0)
            .child(
                text(label.to_owned())
                    .font(text_style(MASTER_FONT))
                    .color(color(t.ink_secondary)),
            ),
    });

    let cancel_state = matches!(
        state,
        SessionState::Running(_)
            | SessionState::Pausing(_)
            | SessionState::Paused(_)
            | SessionState::Cancelling { .. }
    );
    let cancel_label = match state {
        SessionState::Cancelling { .. } => "強制終了",
        _ => "中止",
    };

    let file_name = s
        .session
        .input()
        .map(|path| display_file_name(path.as_path()));
    let (file_text, file_color, file_weight) = match file_name {
        Some(name) => (name, t.ink_primary, 600.0),
        None => ("ファイル未選択".to_owned(), t.ink_secondary, 400.0),
    };

    let shown_spec = state_spec(state).filter(|_| s.session.setup_input().is_none());
    let job_model = shown_spec.map(|spec| {
        text(clip_chars(&short_choice(&spec.models.asr), 24))
            .key("job-model")
            .font(text_style(CONTROL_FONT))
            .color(color(t.ink_secondary))
    });

    let open_button = flat_button(
        "open-button",
        "開く",
        t.bg_chrome,
        t.ink_primary,
        &t,
        resolved,
        text_style(MASTER_FONT),
    )
    .on_press(|_state: &mut UiState, tx: &mut Tx| open_dialog(tx));

    let mut bar = row()
        .key("toolbar")
        .w_full()
        .h(TOOLBAR_HEIGHT_PX as f32)
        .px(12.0)
        .gap(8.0)
        .items_center()
        .fill(color(t.bg_chrome))
        .border_sides([0.0, 0.0, 1.0, 0.0], color(t.border_subtle))
        .child(open_button)
        .child(vertical_separator(&t))
        .children(primary);

    if cancel_state {
        let cancel = flat_button(
            "cancel-button",
            cancel_label,
            t.bg_chrome,
            t.danger,
            &t,
            resolved,
            text_style(CONTROL_FONT),
        )
        .on_press(|state: &mut UiState| state.dispatch(UiAction::Cancel));
        bar = bar.child(cancel);
    }

    let settings_button = flat_button(
        "settings-trigger",
        "表示",
        t.bg_chrome,
        t.ink_primary,
        &t,
        resolved,
        text_style(CONTROL_FONT),
    )
    .on_press(|state: &mut UiState| {
        state.popover = if state.popover == Some(Popover::Settings) {
            None
        } else {
            Some(Popover::Settings)
        };
    });

    bar = bar
        .child(
            text(file_text)
                .key("file-name")
                .font(TextStyle::new(14.0, file_weight))
                .color(color(file_color))
                .grow(1.0)
                .min_w(0.0)
                .truncate(),
        )
        .children(job_model);
    bar.child(settings_button)
}

fn danger_strip_action(key: &str, label: &str, t: &SemanticTokens) -> El {
    el().key(key)
        .role("button")
        .label(label.to_owned())
        .focusable(true)
        .cursor(Cursor::Pointer)
        .px(8.0)
        .py(3.0)
        .radius(3.0)
        .fill(color(t.danger_surface))
        .hover_fill(color(t.danger_surface.mix(t.bg_base, 45)))
        .press_fill(color(t.danger_surface.mix(t.bg_base, 75)))
        .focus_ring(2.0, 1.0, color(t.focus_ring))
        .child(
            text(label.to_owned())
                .font(text_style(CONTROL_FONT))
                .color(color(t.danger)),
        )
}

fn danger_strip(key: &str, message: &str, t: &SemanticTokens, actions: Vec<El>) -> El {
    let message: Vec<&str> = message.lines().map(str::trim).collect();
    let mut strip = row()
        .key(key)
        .w_full()
        .min_h(STRIP_HEIGHT_PX as f32)
        .px(12.0)
        .py(4.0)
        .gap(10.0)
        .items_center()
        .fill(color(t.danger_surface))
        .border_sides([0.0, 0.0, 1.0, 0.0], color(t.border_subtle))
        .child(
            text(message.join("\n"))
                .font(text_style((12.0, 600.0)))
                .color(color(t.danger))
                .grow(1.0)
                .min_w(0.0)
                .wrap(),
        );
    for action in actions {
        strip = strip.child(action);
    }
    strip
}

fn strip_el(s: &UiState, resolved: &ResolvedTheme) -> El {
    let t = resolved.tokens;
    if let Some((notice, message)) = s.notice() {
        let mut actions = Vec::new();
        if notice == Notice::Failure && s.session.state().resumable_job().is_some() {
            let resume = danger_strip_action("failure-resume", "再開", &t)
                .on_press(|state: &mut UiState| state.dispatch(UiAction::Resume));
            actions.push(resume);
        }
        let close = danger_strip_action("notice-dismiss", "閉じる", &t)
            .on_press(move |state: &mut UiState| state.dismiss(notice));
        actions.push(close);
        return danger_strip("strip-notice", &message, &t, actions);
    }

    let rows = s.projection.rows().len();
    let row_count = format!("{rows} 行");
    let snapshot = &s.progress;
    let times = progress_times(snapshot);
    let eta = snapshot.eta_seconds.map(fmt_eta);
    let fraction = snapshot
        .fraction_permille
        .map_or(0.0, |permille| f32::from(permille) / 1_000.0)
        .clamp(0.0, 1.0);

    let (label, label_color, bar, time_text, eta_text) = match s.session.state() {
        SessionState::Idle => (
            "待機中",
            t.ink_secondary,
            None,
            String::new(),
            String::new(),
        ),
        SessionState::Running(job) => {
            let stage = match job.stage {
                Stage::LoadingModels => "モデルを読み込み中",
                Stage::Transcribing => "文字起こし中",
            };
            (
                stage,
                t.ink_primary,
                Some((fraction, t.accent_primary)),
                times,
                eta.unwrap_or_else(|| "残り計算中".to_owned()),
            )
        }
        SessionState::Pausing(_) => (
            "一時停止中…",
            t.warning,
            Some((fraction, t.ink_muted)),
            times,
            eta.unwrap_or_default(),
        ),
        SessionState::Paused(_) => (
            "一時停止中",
            t.warning,
            Some((fraction, t.ink_muted)),
            times,
            eta.unwrap_or_default(),
        ),
        SessionState::Discarding(_) => (
            "一時データを破棄中…",
            t.warning,
            Some((fraction, t.ink_muted)),
            times,
            String::new(),
        ),
        SessionState::Cancelling { .. } => (
            "中止しています…",
            t.warning,
            Some((fraction, t.ink_muted)),
            times,
            String::new(),
        ),
        SessionState::Completed { summary, .. } => {
            let total = fmt_elapsed(summary.length.index() / u64::from(RATE));
            (
                "完了",
                t.success,
                Some((1.0, t.success)),
                format!("{total} / {total}"),
                String::new(),
            )
        }
        SessionState::Failed { .. } => (
            "待機中",
            t.ink_secondary,
            None,
            String::new(),
            String::new(),
        ),
    };

    let mut strip = row()
        .key("strip")
        .w_full()
        .h(STRIP_HEIGHT_PX as f32)
        .px(12.0)
        .gap(12.0)
        .items_center()
        .fill(color(t.bg_surface))
        .border_sides([0.0, 0.0, 1.0, 0.0], color(t.border_subtle))
        .child(
            text(label.to_owned())
                .font(text_style((12.0, 600.0)))
                .color(color(label_color)),
        );
    if !time_text.is_empty() {
        strip = strip.child(
            text(time_text)
                .font(TextStyle::new(12.0, 500.0).mono())
                .color(color(t.ink_muted)),
        );
    }
    if let Some((fraction, fill)) = bar {
        strip = strip.child(
            el().grow(1.0)
                .min_w(60.0)
                .h(2.0)
                .fill(color(t.border_subtle))
                .child(el().w_frac(fraction).h(2.0).fill(color(fill))),
        );
    } else {
        strip = strip.child(spacer());
    }
    if !eta_text.is_empty() {
        strip = strip.child(
            text(eta_text)
                .font(text_style((12.0, 400.0)))
                .color(color(t.ink_secondary)),
        );
    }
    strip.child(
        text(row_count)
            .font(TextStyle::new(12.0, 500.0).mono())
            .color(color(t.ink_secondary)),
    )
}

fn empty_el(s: &UiState, resolved: &ResolvedTheme) -> El {
    let t = resolved.tokens;
    let (title, sub) = if s.drag_hover {
        (
            "離すとこの録音を開きます",
            "読み込みが終わるまでお待ちください",
        )
    } else {
        (
            "音声ファイルをここにドロップ",
            "または「開く」から選んでください",
        )
    };
    let open_button = el()
        .key("empty-open")
        .role("button")
        .label("音声ファイルを開く")
        .focusable(true)
        .cursor(Cursor::Pointer)
        .px(14.0)
        .py(7.0)
        .radius(4.0)
        .fill(color(t.bg_surface))
        .border(1.0, color(t.border_subtle))
        .hover_fill(color(resolved.flat(t.bg_surface, Interaction::Hover).fill))
        .press_fill(color(resolved.flat(t.bg_surface, Interaction::Active).fill))
        .focus_ring(2.0, 1.0, color(t.focus_ring))
        .child(
            text("ファイルを開く")
                .font(text_style(MASTER_FONT))
                .color(color(t.ink_primary)),
        )
        .on_press(|_state: &mut UiState, tx: &mut Tx| open_dialog(tx));

    col()
        .key("empty-state")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .items_center()
        .justify_center()
        .gap(10.0)
        .fill(color(t.bg_base))
        .child(
            text(title)
                .font(TextStyle::new(16.0, 600.0))
                .color(color(t.ink_primary)),
        )
        .child(
            text(sub)
                .font(TextStyle::new(13.0, 400.0))
                .color(color(t.ink_secondary)),
        )
        .child(open_button)
}

fn transcript_el(s: &UiState, resolved: &ResolvedTheme, metrics: &LayoutMetrics) -> El {
    let t = resolved.tokens;
    let rows = s.projection.rows();
    let ctx = RowBuildCtx {
        preset: s.settings.view.preset,
        metrics: metrics.clone(),
        font: s.settings.view.font.clone(),
        resolved: *resolved,
    };
    let ctx_for_rows = ctx.clone();
    let count = rows.len();
    let body_width = s.heights.borrow().body_width.max(80);
    let version = (metrics.key.clone(), body_width, s.rows_version, count);
    let estimated = s.heights.borrow().height(0).max(18.0);

    let list = col()
        .key("rows")
        .w_full()
        .growth(rune::GrowthSpec::default())
        .virtual_rows_version(s.rows_version)
        .virtual_rows_append_only()
        .virtual_rows(
            count,
            estimated,
            |state: &UiState, index| {
                state.projection.rows().get(index).map_or_else(
                    || Cow::Borrowed("row-missing"),
                    |row| Cow::Owned(row_widget_key(row.id)),
                )
            },
            move |state: &UiState, index| row_el(state, &ctx_for_rows, index),
        )
        .virtual_row_heights(|state: &UiState, index| state.heights.borrow().height(index))
        .virtual_row_heights_version(version)
        .on_visible_rows(|state: &mut UiState, range: Range<usize>| {
            state.visible = range;
            false
        });

    let scroller = col()
        .key("transcript")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec::stick_bottom())
        .scroll_anchor()
        .child(list);

    el().key("list-pane")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .fill(color(t.bg_base))
        .child(scroller)
}

fn row_el(s: &UiState, ctx: &RowBuildCtx, index: usize) -> El {
    let rows = s.projection.rows();
    let Some(row) = rows.get(index) else {
        return el();
    };
    let above = index
        .checked_sub(1)
        .and_then(|previous| rows.get(previous))
        .map(|previous| &previous.speaker);
    let look = RowLook::new(ctx.preset, above, &row.speaker);
    let selected = s.selected == Some(row.id);
    match ctx.preset {
        ViewPreset::Taku => taku_row_el(row, look, selected, ctx),
        ViewPreset::Standard => standard_row_el(row, look, selected, ctx),
        ViewPreset::Taidan => taidan_row_el(row, look, selected, ctx),
    }
}

fn row_surface(selected: bool, resolved: &ResolvedTheme) -> (Color, Color, Color) {
    let t = resolved.tokens;
    if selected {
        let fill = color(t.accent_surface);
        (fill, fill, fill)
    } else {
        (
            color(t.bg_base),
            color(resolved.flat(t.bg_base, Interaction::Hover).fill),
            color(resolved.flat(t.bg_base, Interaction::Active).fill),
        )
    }
}

fn row_pad_top(look: RowLook, metrics: &LayoutMetrics) -> f32 {
    let gap = if look.opens_turn {
        metrics.turn_gap_px
    } else {
        0
    };
    (metrics.row_padding_px + gap) as f32
}

fn apply_row_surface(
    mut element: El,
    selected: bool,
    metrics: &LayoutMetrics,
    resolved: &ResolvedTheme,
) -> El {
    let t = resolved.tokens;
    let (fill, hover, press) = row_surface(selected, resolved);
    element = element.fill(fill).hover_fill(hover).press_fill(press);
    if metrics.divider_px > 0 {
        element = element
            .border_sides(
                [0.0, 0.0, metrics.divider_px as f32, 0.0],
                color(t.border_subtle),
            )
            .border_layout();
    }
    element
}

fn timestamp_cell(
    position: SamplePos,
    width: f32,
    metrics: &LayoutMetrics,
    t: &SemanticTokens,
) -> El {
    let style = TextStyle::new(metrics.timestamp_size_px as f32, 500.0)
        .lh(metrics.line_height_px as f32)
        .mono();
    text(fmt_timestamp(position))
        .font(style)
        .color(color(t.ink_muted))
        .w(width)
}

fn marker_cell(row: &DisplayRow, ctx: &RowBuildCtx) -> El {
    let t = ctx.resolved.tokens;
    let style = TextStyle::new(ctx.metrics.timestamp_size_px as f32, 500.0)
        .lh(ctx.metrics.line_height_px as f32)
        .family(body_family(&ctx.font));
    let marker = if row.provisional { "仮" } else { "" };
    text(marker)
        .font(style)
        .color(color(t.ink_muted))
        .w(MARKER_W)
        .align(Align::End)
}

fn speaker_cell(
    row: &DisplayRow,
    look: RowLook,
    width: f32,
    strong_weight: f32,
    muted_weight: f32,
    ctx: &RowBuildCtx,
    speaker_family: Family,
) -> El {
    let t = ctx.resolved.tokens;
    if look.label == LabelStyle::Hidden {
        return el().w(width);
    }
    let (weight, ink) = match look.label {
        LabelStyle::Strong => (strong_weight, t.ink_primary),
        LabelStyle::Muted | LabelStyle::Hidden => (muted_weight, t.ink_secondary),
    };
    let label = if matches!(row.speaker, RowSpeaker::Pending) {
        "[判定中]".to_owned()
    } else {
        row.speaker.to_string()
    };
    let style = TextStyle::new(ctx.metrics.timestamp_size_px as f32, weight)
        .lh(ctx.metrics.line_height_px as f32)
        .family(speaker_family);
    text(label)
        .font(style)
        .color(color(ink))
        .w(width)
        .truncate()
}

fn body_cell(row: &DisplayRow, ctx: &RowBuildCtx, max_width: Option<f32>) -> El {
    let t = ctx.resolved.tokens;
    let style = body_text_style(&ctx.metrics, &ctx.font);
    let ink = if row.provisional {
        t.ink_secondary
    } else {
        t.ink_primary
    };
    let mut cell = text(row.text.as_str())
        .font(style)
        .color(color(ink))
        .wrap()
        .grow(1.0)
        .min_w(0.0);
    if let Some(max) = max_width {
        cell = cell.max_w(max);
    }
    cell
}

fn speaker_slots(speaker: &RowSpeaker) -> Vec<u8> {
    let mut slots: Vec<u8> = match speaker {
        RowSpeaker::Single(number) => {
            let slot = ((*number as u64).wrapping_sub(1) % 8) as u8;
            vec![slot]
        }
        RowSpeaker::Overlap(numbers) => numbers
            .iter()
            .take(2)
            .map(|&number| ((number as u64).wrapping_sub(1) % 8) as u8)
            .collect(),
        RowSpeaker::Plain | RowSpeaker::Unknown | RowSpeaker::Pending => Vec::new(),
    };
    slots.sort_unstable();
    slots.dedup();
    slots
}

fn lane_cell(speaker: &RowSpeaker, t: &SemanticTokens) -> El {
    let mut lane = row().w(TAKU_LANE_W);
    let slots = speaker_slots(speaker);
    let mut cursor = 0.0f32;
    for slot in slots {
        let x = f32::from(slot) * 6.0 + 2.0;
        let margin = (x - cursor).max(0.0);
        lane = lane.child(el().w(2.0).ml(margin).fill(color(t.speaker_lane)));
        cursor = x + 2.0;
    }
    lane
}

fn taku_row_el(line: &DisplayRow, look: RowLook, selected: bool, ctx: &RowBuildCtx) -> El {
    let t = ctx.resolved.tokens;
    let metrics = &ctx.metrics;
    let base_row = row()
        .key(row_widget_key(line.id))
        .role("listitem")
        .w_full()
        .gap(TAKU_GAP)
        .pr(10.0)
        .pt(row_pad_top(look, metrics))
        .pb(metrics.row_padding_px as f32);
    let styled = apply_row_surface(base_row, selected, metrics, &ctx.resolved);
    let number_style = TextStyle::new(metrics.timestamp_size_px as f32, 500.0)
        .lh(metrics.line_height_px as f32)
        .mono();
    styled
        .child(
            text(format!("{}", line.ordinal_index + 1))
                .font(number_style)
                .color(color(t.ink_muted))
                .w(TAKU_ROW_NUM_W)
                .align(Align::End),
        )
        .child(timestamp_cell(line.span.start(), TAKU_TIME_W, metrics, &t))
        .child(lane_cell(&line.speaker, &t))
        .child(speaker_cell(
            line,
            look,
            TAKU_SPEAKER_W,
            500.0,
            500.0,
            ctx,
            body_family(&ctx.font),
        ))
        .child(body_cell(line, ctx, None))
        .child(marker_cell(line, ctx))
}

fn standard_row_el(line: &DisplayRow, look: RowLook, selected: bool, ctx: &RowBuildCtx) -> El {
    let t = ctx.resolved.tokens;
    let metrics = &ctx.metrics;
    let body_max = metrics
        .body_max_width_px
        .map_or(50.0 * metrics.body_size_px as f32, |max| max as f32);
    let base_row = row()
        .key(row_widget_key(line.id))
        .role("listitem")
        .w_full()
        .px(STANDARD_PAD_X)
        .gap(STANDARD_GAP)
        .pt(row_pad_top(look, metrics))
        .pb(metrics.row_padding_px as f32);
    let styled = apply_row_surface(base_row, selected, metrics, &ctx.resolved);
    styled
        .child(timestamp_cell(
            line.span.start(),
            STANDARD_TIME_W,
            metrics,
            &t,
        ))
        .child(speaker_cell(
            line,
            look,
            STANDARD_SPEAKER_W,
            600.0,
            400.0,
            ctx,
            body_family(&ctx.font),
        ))
        .child(body_cell(line, ctx, Some(body_max)))
        .child(marker_cell(line, ctx))
}

fn taidan_row_el(line: &DisplayRow, look: RowLook, selected: bool, ctx: &RowBuildCtx) -> El {
    let metrics = &ctx.metrics;
    let body_max = metrics
        .body_max_width_px
        .map_or(40.0 * metrics.body_size_px as f32, |max| max as f32);
    let inner = row()
        .gap(TAIDAN_GAP)
        .w(TAIDAN_FIXED_W + body_max)
        .max_w_full()
        .shrink()
        .min_w(0.0)
        .child(speaker_cell(
            line,
            look,
            TAIDAN_SPEAKER_W,
            700.0,
            500.0,
            ctx,
            body_family(&ctx.font),
        ))
        .child(body_cell(line, ctx, Some(body_max)))
        .child(marker_cell(line, ctx));
    let base_row = row()
        .key(row_widget_key(line.id))
        .role("listitem")
        .w_full()
        .justify_center()
        .px(TAIDAN_PAD_X)
        .pt(row_pad_top(look, metrics))
        .pb(metrics.row_padding_px as f32);
    let styled = apply_row_surface(base_row, selected, metrics, &ctx.resolved);
    styled.child(inner)
}

fn segmented_option(
    key: &str,
    label: &str,
    selected: bool,
    t: &SemanticTokens,
    resolved: &ResolvedTheme,
) -> El {
    let base = if selected {
        t.accent_surface
    } else {
        t.bg_chrome
    };
    let hover = if selected {
        t.accent_surface
    } else {
        resolved.flat(t.bg_chrome, Interaction::Hover).fill
    };
    let press = if selected {
        t.accent_surface
    } else {
        resolved.flat(t.bg_chrome, Interaction::Active).fill
    };
    el().key(key)
        .role("radio")
        .label(label.to_owned())
        .checked(selected)
        .focusable(true)
        .cursor(Cursor::Pointer)
        .grow(1.0)
        .px(6.0)
        .py(5.0)
        .radius(3.0)
        .center()
        .fill(color(base))
        .hover_fill(color(hover))
        .press_fill(color(press))
        .focus_ring(2.0, 1.0, color(t.focus_ring))
        .child(
            text(label.to_owned())
                .font(text_style(if selected {
                    (12.0, 600.0)
                } else {
                    (12.0, 500.0)
                }))
                .color(color(t.ink_primary)),
        )
}

fn popover_surface(key: &str, t: &SemanticTokens) -> El {
    col()
        .key(key)
        .w(400.0)
        .padding(14.0)
        .gap(8.0)
        .fill(color(t.bg_elevated))
        .border(1.0, color(t.border_strong))
        .radius(6.0)
}

fn section_label(label: &str, t: &SemanticTokens) -> El {
    text(label.to_owned())
        .font(text_style(SMALL_FONT))
        .color(color(t.ink_secondary))
}

fn step_button(
    key: &str,
    label: &str,
    text_label: &str,
    t: &SemanticTokens,
    resolved: &ResolvedTheme,
) -> El {
    el().key(key)
        .role("button")
        .label(label.to_owned())
        .focusable(true)
        .cursor(Cursor::Pointer)
        .size(24.0, 24.0)
        .center()
        .radius(4.0)
        .fill(color(t.bg_chrome))
        .hover_fill(color(resolved.flat(t.bg_chrome, Interaction::Hover).fill))
        .press_fill(color(resolved.flat(t.bg_chrome, Interaction::Active).fill))
        .focus_ring(2.0, 1.0, color(t.focus_ring))
        .child(
            text(text_label.to_owned())
                .font(TextStyle::new(14.0, 500.0))
                .color(color(t.ink_primary)),
        )
}

fn menu_option(
    key: &str,
    label: &str,
    selected: bool,
    surface: Rgb,
    t: &SemanticTokens,
    resolved: &ResolvedTheme,
) -> El {
    let base = if selected { t.accent_surface } else { surface };
    let hover = if selected {
        t.accent_surface
    } else {
        resolved.flat(surface, Interaction::Hover).fill
    };
    let press = if selected {
        t.accent_surface
    } else {
        resolved.flat(surface, Interaction::Active).fill
    };
    el().key(key)
        .role("option")
        .label(label.to_owned())
        .checked(selected)
        .focusable(true)
        .cursor(Cursor::Pointer)
        .w_full()
        .px(8.0)
        .py(5.0)
        .radius(4.0)
        .fill(color(base))
        .hover_fill(color(hover))
        .press_fill(color(press))
        .focus_ring(2.0, 1.0, color(t.focus_ring))
        .child(
            text(label.to_owned())
                .font(text_style(if selected {
                    (12.0, 600.0)
                } else {
                    (12.0, 400.0)
                }))
                .color(color(t.ink_primary))
                .grow(1.0)
                .min_w(0.0)
                .truncate(),
        )
}

fn settings_popover_el(s: &UiState, resolved: &ResolvedTheme) -> El {
    let t = resolved.tokens;
    let view = &s.settings.view;

    let preset_label = section_label("表示形式", &t);
    let preset_options: Vec<El> = ViewPreset::ALL
        .into_iter()
        .map(|preset| {
            let key = match preset {
                ViewPreset::Taku => "preset-taku",
                ViewPreset::Standard => "preset-standard",
                ViewPreset::Taidan => "preset-taidan",
            };
            segmented_option(key, preset.japanese(), view.preset == preset, &t, resolved)
                .on_press(move |state: &mut UiState| state.set_preset(preset))
        })
        .collect();
    let preset_row = row()
        .w_full()
        .gap(2.0)
        .padding(2.0)
        .radius(4.0)
        .fill(color(t.bg_chrome))
        .children(preset_options);

    let theme_options: Vec<El> = [
        (ThemeMode::System, "システム", "mode-system"),
        (ThemeMode::Light, "ライト", "mode-light"),
        (ThemeMode::Dark, "ダーク", "mode-dark"),
    ]
    .into_iter()
    .map(|(mode, label, key)| {
        segmented_option(key, label, view.theme.mode == mode, &t, resolved)
            .on_press(move |state: &mut UiState| state.set_theme_mode(mode))
    })
    .collect();
    let theme_row = row()
        .w_full()
        .gap(2.0)
        .padding(2.0)
        .radius(4.0)
        .fill(color(t.bg_chrome))
        .children(theme_options);

    let palette_options: Vec<El> = PaletteId::ALL
        .into_iter()
        .map(|palette| {
            let key = match palette {
                PaletteId::Standard => "palette-standard",
                PaletteId::Catppuccin => "palette-catppuccin",
                PaletteId::RosePine => "palette-rosepine",
                PaletteId::Dracula => "palette-dracula",
            };
            segmented_option(
                key,
                palette.name(),
                view.theme.palette == palette,
                &t,
                resolved,
            )
            .on_press(move |state: &mut UiState| state.set_palette(palette))
        })
        .collect();
    let palette_row = row()
        .w_full()
        .gap(2.0)
        .padding(2.0)
        .radius(4.0)
        .fill(color(t.bg_chrome))
        .children(palette_options);

    let forced_dark_hint = view.theme.is_forced_dark().then(|| {
        text("Dracula はダークテーマのみです。")
            .key("dracula-hint")
            .font(text_style(SMALL_FONT))
            .color(color(t.ink_secondary))
    });

    let size_row = row()
        .w_full()
        .items_center()
        .gap(8.0)
        .child(
            text("文字サイズ")
                .font(text_style(CONTROL_FONT))
                .color(color(t.ink_primary))
                .grow(1.0),
        )
        .child(
            step_button("font-size-dec", "文字を小さく", "-", &t, resolved)
                .on_press(|state: &mut UiState| state.adjust_font_size(-1)),
        )
        .child(
            text(format!("{} px", view.font.size_px()))
                .font(TextStyle::new(12.0, 500.0).mono())
                .color(color(t.ink_primary))
                .w(56.0)
                .align(Align::Center),
        )
        .child(
            step_button("font-size-inc", "文字を大きく", "+", &t, resolved)
                .on_press(|state: &mut UiState| state.adjust_font_size(1)),
        );

    let line_row = row()
        .w_full()
        .items_center()
        .gap(8.0)
        .child(
            text("行間")
                .font(text_style(CONTROL_FONT))
                .color(color(t.ink_primary))
                .grow(1.0),
        )
        .child(
            step_button("font-lh-dec", "行間を狭く", "-", &t, resolved)
                .on_press(|state: &mut UiState| state.adjust_line_height(-5)),
        )
        .child(
            text(format!("{}%", view.font.line_height_percent()))
                .font(TextStyle::new(12.0, 500.0).mono())
                .color(color(t.ink_primary))
                .w(56.0)
                .align(Align::Center),
        )
        .child(
            step_button("font-lh-inc", "行間を広く", "+", &t, resolved)
                .on_press(|state: &mut UiState| state.adjust_line_height(5)),
        );

    let selected_family = view.font.body_family().map(str::to_owned);
    let default_item = menu_option(
        "font-family-default",
        "既定（システムの日本語フォント）",
        selected_family.is_none(),
        t.bg_elevated,
        &t,
        resolved,
    )
    .on_press(|state: &mut UiState| state.set_font_family(None));
    let family_items: Vec<El> = std::iter::once(default_item)
        .chain(
            installed_families()
                .iter()
                .enumerate()
                .map(|(index, family)| {
                    let name = family.name();
                    let selected = selected_family.as_deref() == Some(name);
                    let key = format!("font-family-{index}");
                    menu_option(&key, name, selected, t.bg_elevated, &t, resolved).on_press(
                        move |state: &mut UiState| state.set_font_family(Some(name.to_owned())),
                    )
                }),
        )
        .collect();
    let family_list = col()
        .key("font-family-list")
        .w_full()
        .h(132.0)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .child(col().w_full().children(family_items));

    let mut panel = popover_surface("settings-popover", &t)
        .child(
            text("表示とフォント")
                .font(text_style((13.0, 600.0)))
                .color(color(t.ink_primary)),
        )
        .child(preset_label)
        .child(preset_row)
        .child(section_label("テーマ", &t))
        .child(theme_row)
        .child(section_label("パレット", &t))
        .child(palette_row);
    if let Some(hint) = forced_dark_hint {
        panel = panel.child(hint);
    }
    panel
        .child(section_label("本文フォント", &t))
        .child(size_row)
        .child(line_row)
        .child(section_label("書体", &t))
        .child(family_list)
}

fn choice_for_entry(entry: &Entry, folder: &Path) -> Option<ModelChoice> {
    if let Ok(folder) = JobPath::try_from(folder.to_path_buf()) {
        Some(ModelChoice::Managed {
            folder,
            selector: entry.id(),
        })
    } else {
        JobPath::try_from(entry.path().to_path_buf())
            .ok()
            .map(ModelChoice::File)
    }
}

fn missing_model_message(slot: Slot) -> &'static str {
    match slot {
        Slot::Asr => "音声認識のモデルを選んでください",
        Slot::Vad => "音声区間検出のモデルを選んでください",
        Slot::Diarizer => "話者分離のモデルを選んでください",
    }
}

fn setup_section(label: &str, t: &SemanticTokens, children: Vec<El>) -> El {
    col()
        .w_full()
        .gap(6.0)
        .child(section_label(label, t))
        .children(children)
}

fn folder_line(folder: &Path, t: &SemanticTokens) -> El {
    text(format!("フォルダー: {}", folder.display()))
        .font(text_style(SMALL_FONT))
        .color(color(t.ink_secondary))
        .w_full()
        .wrap()
}

fn model_options_section(
    s: &UiState,
    slot: Slot,
    label: &str,
    options: &[ModelOption],
    installed: &InstalledModels,
    resolved: &ResolvedTheme,
) -> El {
    let t = resolved.tokens;
    let mut children = Vec::new();
    if options.is_empty() {
        children.push(
            text("モデルが見つかりません")
                .font(text_style(CONTROL_FONT))
                .color(color(t.ink_secondary)),
        );
        children.push(folder_line(&s.models_folder, &t));
    } else {
        let selected = s.settings.job.settled(slot, installed);
        for (index, option) in options.iter().enumerate() {
            let key = match slot {
                Slot::Asr => format!("asr-option-{index}"),
                Slot::Vad => format!("vad-option-{index}"),
                Slot::Diarizer => format!("diarization-option-{index}"),
            };
            let is_selected = selected == Some(option.id.as_str());
            let id = option.id.clone();
            children.push(
                menu_option(&key, &option.id, is_selected, t.bg_base, &t, resolved)
                    .on_press(move |state: &mut UiState| state.choose_model(slot, &id)),
            );
        }
    }
    setup_section(label, &t, children)
}

fn diarization_section(s: &UiState, resolved: &ResolvedTheme) -> El {
    let t = resolved.tokens;
    let options = match &s.models_scan {
        Ok(options) => &options.diarization[..],
        Err(_) => &[],
    };
    let installed = s.installed_models();
    let has_model = !options.is_empty();
    let shown_on = s.settings.job.diarize && has_model;
    let on = segmented_option("diarize-on", "あり", shown_on, &t, resolved);
    let on = if has_model {
        on.on_press(|state: &mut UiState| state.set_diarize(true))
    } else {
        on.aria_disabled(true)
            .focusable(false)
            .cursor(Cursor::Default)
    };
    let off = segmented_option("diarize-off", "なし", !shown_on, &t, resolved);
    let off = if has_model {
        off.on_press(|state: &mut UiState| state.set_diarize(false))
    } else {
        off
    };
    let segmented = row()
        .w(220.0)
        .gap(2.0)
        .padding(2.0)
        .radius(4.0)
        .fill(color(t.bg_chrome))
        .children(vec![on, off]);
    let mut children = vec![segmented];
    if !has_model {
        children.push(
            text("モデルが見つかりません")
                .font(text_style(CONTROL_FONT))
                .color(color(t.ink_secondary)),
        );
        children.push(folder_line(&s.models_folder, &t));
    } else if s.settings.job.diarize {
        let selected = s.settings.job.settled(Slot::Diarizer, &installed);
        for (index, option) in options.iter().enumerate() {
            let key = format!("diarization-option-{index}");
            let is_selected = selected == Some(option.id.as_str());
            let id = option.id.clone();
            children.push(
                menu_option(&key, &option.id, is_selected, t.bg_base, &t, resolved)
                    .on_press(move |state: &mut UiState| state.choose_model(Slot::Diarizer, &id)),
            );
        }
    }
    setup_section(Task::Diarization.japanese(), &t, children)
}

fn setup_panel_el(s: &UiState, resolved: &ResolvedTheme) -> El {
    let t = resolved.tokens;
    let Some(input) = s.session.setup_input() else {
        return el();
    };
    let input_path = input.as_path();
    let file_name = display_file_name(input_path);
    let folder = input_path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .map(Path::to_path_buf);
    let output = input.default_output();
    let output_name = display_file_name(output.as_path());

    let mut recording_children = vec![
        text(file_name)
            .font(TextStyle::new(15.0, 600.0))
            .color(color(t.ink_primary))
            .w_full()
            .min_w(0.0)
            .truncate(),
    ];
    if let Some(folder) = &folder {
        recording_children.push(
            text(folder.display().to_string())
                .font(text_style(SMALL_FONT))
                .color(color(t.ink_secondary))
                .w_full()
                .min_w(0.0)
                .truncate(),
        );
    }
    let recording = setup_section("録音", &t, recording_children);
    let output = setup_section(
        "保存先",
        &t,
        vec![
            text(output_name)
                .font(TextStyle::new(13.0, 500.0))
                .color(color(t.ink_primary))
                .w_full()
                .min_w(0.0)
                .truncate(),
        ],
    );

    let empty = ModelOptions::default();
    let options = match &s.models_scan {
        Ok(options) => options,
        Err(_) => &empty,
    };
    let installed = s.installed_models();

    let mut panel = col()
        .key("setup-panel")
        .w(560.0)
        .max_w_full()
        .gap(18.0)
        .child(recording)
        .child(output);
    if let Err(error) = &s.models_scan {
        panel = panel.child(
            text(format!("モデルを読み込めません: {error}"))
                .font(text_style(CONTROL_FONT))
                .color(color(t.ink_secondary))
                .w_full()
                .wrap(),
        );
    }
    panel = panel
        .child(model_options_section(
            s,
            Slot::Asr,
            Task::Recognition.japanese(),
            &options.asr,
            &installed,
            resolved,
        ))
        .child(model_options_section(
            s,
            Slot::Vad,
            Task::Detection.japanese(),
            &options.vad,
            &installed,
            resolved,
        ))
        .child(diarization_section(s, resolved));

    let plan = s.settings.job.settle(&installed);
    let start = if matches!(plan, ModelPlan::Ready(_)) {
        accent_button("setup-start", "開始", &t, resolved, text_style(MASTER_FONT))
            .on_press(|state: &mut UiState, tx: &mut Tx| state.start_from_panel(tx))
    } else {
        el().key("setup-start")
            .role("button")
            .label("開始")
            .focusable(true)
            .aria_disabled(true)
            .px(14.0)
            .py(6.0)
            .radius(5.0)
            .fill(color(t.bg_chrome))
            .child(
                text("開始")
                    .font(text_style(MASTER_FONT))
                    .color(color(t.ink_secondary)),
            )
    };
    let mut start_row = row().w_full().items_center().gap(12.0).child(start);
    if let ModelPlan::Missing(slot) = plan {
        start_row = start_row.child(
            text(missing_model_message(slot))
                .font(text_style(CONTROL_FONT))
                .color(color(t.ink_secondary))
                .grow(1.0)
                .min_w(0.0)
                .wrap(),
        );
    }
    panel = panel.child(start_row);

    let content = row().w_full().justify_center().padding(28.0).child(panel);
    col()
        .key("setup-scroll")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .fill(color(t.bg_base))
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .child(content)
}

pub(crate) fn on_key(s: &mut UiState, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if matches!(ev.key, Key::Escape) {
        if s.popover.is_some() {
            s.popover = None;
            return true;
        }
        if let Some((notice, _)) = s.notice() {
            s.dismiss(notice);
            return true;
        }
        return false;
    }
    if ev.is_command('o') {
        open_dialog(tx);
        return true;
    }
    if ev.mods.cmd || ev.mods.ctrl || ev.mods.alt {
        return false;
    }
    match &ev.key {
        Key::Text(label) if label == " " => match s.session.state() {
            SessionState::Running(_) => {
                s.dispatch(UiAction::Pause);
                true
            }
            state if state.resumable_job().is_some() => {
                s.dispatch(UiAction::Resume);
                true
            }
            _ => false,
        },
        Key::Text(label) if label == "1" => {
            s.set_preset(ViewPreset::Taku);
            true
        }
        Key::Text(label) if label == "2" => {
            s.set_preset(ViewPreset::Standard);
            true
        }
        Key::Text(label) if label == "3" => {
            s.set_preset(ViewPreset::Taidan);
            true
        }
        Key::Down => {
            s.move_selection(1, tx);
            !s.projection.rows().is_empty()
        }
        Key::Up => {
            s.move_selection(-1, tx);
            !s.projection.rows().is_empty()
        }
        Key::Text(label) if label.eq_ignore_ascii_case("j") => {
            s.move_selection(1, tx);
            !s.projection.rows().is_empty()
        }
        Key::Text(label) if label.eq_ignore_ascii_case("k") => {
            s.move_selection(-1, tx);
            !s.projection.rows().is_empty()
        }
        _ => false,
    }
}

fn worker_program() -> PathBuf {
    if let Some(path) = std::env::var_os("UMAYADO_WORKER_EXE").filter(|path| !path.is_empty()) {
        return PathBuf::from(path);
    }
    let name = format!("umayado{}", std::env::consts::EXE_SUFFIX);
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|folder| folder.join(&name)))
        .unwrap_or_else(|| PathBuf::from(name))
}

pub(crate) fn host_for(demo: bool) -> Box<dyn WorkerHost> {
    if demo {
        Box::new(DemoWorkerHost::new())
    } else {
        Box::new(ProcessWorkerHost::new(worker_program()))
    }
}

#[cfg(test)]
mod tests {
    use umayado_core::Span;
    use umayado_ui_model::theme::{TEXT_CONTRAST, ThemeMode, ThemeSelection, contrast_ratio};

    use super::*;

    fn themes() -> impl Iterator<Item = ResolvedTheme> {
        PaletteId::ALL.into_iter().flat_map(|palette| {
            [ThemeMode::Light, ThemeMode::Dark]
                .into_iter()
                .map(move |mode| ThemeSelection { mode, palette }.resolve(false))
        })
    }

    #[test]
    fn escape_closes_only_the_notice_on_screen() {
        let spec = rune::AppSpec::without_init("test", (100.0, 100.0), view);
        let handle = rune::App::new(spec).handle();
        let mut state = UiState::new(handle, host_for(true), PathBuf::new(), false, None);
        state.load_failed_fixture();
        state.settings_error = Some("保存できません".to_owned());
        state.local_error = Some("開けません".to_owned());
        let mut seen = Vec::new();
        let escape = KeyEvent {
            key: Key::Escape,
            mods: rune::Mods::default(),
        };
        let mut tx = Tx::default();
        while let Some((notice, _)) = state.notice() {
            seen.push(notice);
            assert!(on_key(&mut state, &escape, &mut tx));
        }
        assert!(!on_key(&mut state, &escape, &mut tx));
        assert_eq!(seen, [Notice::Failure, Notice::Settings, Notice::Local]);
    }

    #[test]
    fn used_token_pairs_keep_text_readable() {
        for theme in themes() {
            let t = theme.tokens;
            let hover_base = theme.flat(t.bg_base, Interaction::Hover).fill;
            let active_base = theme.flat(t.bg_base, Interaction::Active).fill;
            let hover_surface = theme.flat(t.bg_surface, Interaction::Hover).fill;
            let hover_chrome = theme.flat(t.bg_chrome, Interaction::Hover).fill;
            let active_chrome = theme.flat(t.bg_chrome, Interaction::Active).fill;
            let hover_elevated = theme.flat(t.bg_elevated, Interaction::Hover).fill;
            let active_elevated = theme.flat(t.bg_elevated, Interaction::Active).fill;
            let mut pairs = vec![
                ("timestamp rest", t.ink_muted, t.bg_base),
                ("timestamp base hover", t.ink_muted, hover_base),
                ("timestamp base active", t.ink_muted, active_base),
                ("timestamp surface", t.ink_muted, t.bg_surface),
                ("timestamp surface hover", t.ink_muted, hover_surface),
                ("timestamp selected", t.ink_muted, t.accent_surface),
                ("muted rest", t.ink_secondary, t.bg_base),
                ("muted base hover", t.ink_secondary, hover_base),
                ("muted base active", t.ink_secondary, active_base),
                ("muted surface", t.ink_secondary, t.bg_surface),
                ("muted chrome", t.ink_secondary, t.bg_chrome),
                ("muted elevated", t.ink_secondary, t.bg_elevated),
                ("primary selected", t.ink_primary, t.accent_surface),
                ("pending on selected", t.ink_secondary, t.accent_surface),
                ("danger on surface", t.danger, t.danger_surface),
                (
                    "danger hover",
                    t.danger,
                    t.danger_surface.mix(t.bg_base, 45),
                ),
                (
                    "danger press",
                    t.danger,
                    t.danger_surface.mix(t.bg_base, 75),
                ),
                ("warning on surface", t.warning, t.bg_surface),
                ("success on surface", t.success, t.bg_surface),
                ("primary chrome", t.ink_primary, t.bg_chrome),
                ("primary chrome hover", t.ink_primary, hover_chrome),
                ("primary chrome active", t.ink_primary, active_chrome),
                ("danger chrome", t.danger, t.bg_chrome),
                ("primary elevated hover", t.ink_primary, hover_elevated),
                ("primary elevated active", t.ink_primary, active_elevated),
            ];
            for state in [Interaction::Rest, Interaction::Hover, Interaction::Active] {
                let control = theme.filled(t.accent_primary, t.accent_on_primary, state);
                pairs.push(("accent button", control.ink, control.fill));
            }
            for (name, ink, background) in pairs {
                let ratio = contrast_ratio(ink, background);
                assert!(
                    ratio >= TEXT_CONTRAST,
                    "{:?} {:?} {name}: {ratio:.2}",
                    theme.palette,
                    theme.polarity
                );
            }
        }
    }

    #[test]
    fn consecutive_worker_events_share_one_projection_batch() {
        let actions = [
            UiAction::WorkerEvent(WorkerEvent::Ready),
            UiAction::WorkerEvent(WorkerEvent::Progress(umayado_ui_model::eta::Progress {
                decoded: SamplePos::new(16_000),
                total: None,
                replayed: false,
            })),
            UiAction::Pause,
            UiAction::WorkerEvent(WorkerEvent::Refused("理由".to_owned())),
            UiAction::WorkerEvent(WorkerEvent::Paused),
            UiAction::DismissBanner,
        ];
        let groups = group_actions(actions);
        assert_eq!(groups.len(), 4);
        assert!(matches!(&groups[0], ActionGroup::WorkerEvents(events) if events.len() == 2));
        assert!(matches!(&groups[1], ActionGroup::Other(UiAction::Pause)));
        assert!(matches!(&groups[2], ActionGroup::WorkerEvents(events) if events.len() == 2));
        assert!(matches!(
            &groups[3],
            ActionGroup::Other(UiAction::DismissBanner)
        ));
    }

    #[test]
    fn height_cache_invalidates_when_font_metrics_change() {
        let small = LayoutMetrics::new(ViewPreset::Taku, &FontConfig::new(None, 15, 160));
        let large = LayoutMetrics::new(
            ViewPreset::Taku,
            &FontConfig::new(Some("Yu Mincho".to_owned()), 22, 190),
        );
        let talk = LayoutMetrics::new(ViewPreset::Taidan, &FontConfig::new(None, 15, 160));
        let Some(span) = Span::new(SamplePos::ZERO, SamplePos::new(16_000)) else {
            return;
        };
        let rows = vec![DisplayRow {
            id: RowKey { region: 0, line: 0 },
            ordinal_index: 0,
            span,
            speaker: RowSpeaker::Single(1),
            text: "長い本文を何度か繰り返して折り返しの行数を作ります。".repeat(8),
            provisional: false,
        }];

        let mut cache = HeightCache::default();
        cache.prepare(&rows, ViewPreset::Taku, &small, 600);
        let small_height = cache.height(0);
        assert_eq!(cache.key.as_ref(), Some(&small.key));
        cache.prepare(&rows, ViewPreset::Taku, &small, 600);
        assert_eq!(cache.height(0), small_height);

        cache.prepare(&rows, ViewPreset::Taku, &large, 600);
        assert_eq!(cache.key.as_ref(), Some(&large.key));
        let large_height = cache.height(0);
        assert!(large_height > small_height);

        cache.prepare(&rows, ViewPreset::Taku, &large, 300);
        assert!(cache.height(0) > large_height);

        cache.prepare(&rows, ViewPreset::Taidan, &talk, 600);
        assert_eq!(cache.key.as_ref(), Some(&talk.key));
        assert!(cache.height(0) > small_height);
    }

    #[test]
    fn replay_batches_flush_on_cap_deadline_end_and_finished() {
        use umayado_core::speakers::Recognition;
        use umayado_ui_model::eta::Progress;
        use umayado_ui_model::projection::HeardRegion;

        let heard = |index: u64| {
            let start = index * 16_000;
            WorkerEvent::RegionHeard(HeardRegion {
                span: Span::new(SamplePos::new(start), SamplePos::new(start + 8_000)).unwrap(),
                heard: Recognition::from(format!("発話{index}")),
            })
        };
        let progress = |replayed: bool| {
            WorkerEvent::Progress(Progress {
                decoded: SamplePos::ZERO,
                total: None,
                replayed,
            })
        };

        let start = Instant::now();
        let mut batch = ReplayBatch::default();
        let ready = batch.accept(progress(true), start);
        assert_eq!(ready.len(), 1);
        for index in 0..REPLAY_BATCH_LIMIT as u64 - 1 {
            assert!(batch.accept(heard(index), start).is_empty());
        }
        let flushed = batch.accept(heard(REPLAY_BATCH_LIMIT as u64 - 1), start);
        assert_eq!(flushed.len(), REPLAY_BATCH_LIMIT);
        assert!(
            flushed
                .iter()
                .all(|event| matches!(event, WorkerEvent::RegionHeard(_)))
        );

        assert!(batch.accept(heard(20), start).is_empty());
        let flushed = batch.accept(progress(false), start);
        assert_eq!(flushed.len(), 2);
        assert!(matches!(flushed.first(), Some(WorkerEvent::RegionHeard(_))));
        assert!(matches!(flushed.last(), Some(WorkerEvent::Progress(_))));

        batch.accept(progress(true), start);
        let mut projection = TranscriptProjection::new(Mode::Plain);
        assert!(batch.accept(heard(40), start).is_empty());
        assert!(batch.accept(heard(41), start).is_empty());
        let flushed = batch.accept(
            WorkerEvent::Finished(umayado_ui_model::protocol::Summary {
                lines: 2,
                length: SamplePos::new(32_000),
                skipped: None,
            }),
            start,
        );
        assert_eq!(flushed.len(), 3);
        let facts: Vec<Fact> = flushed
            .into_iter()
            .filter_map(WorkerEvent::into_fact)
            .collect();
        assert!(matches!(facts.first(), Some(Fact::RegionHeard(_))));
        assert!(matches!(facts.last(), Some(Fact::Finished)));
        projection.ingest(facts);
        assert_eq!(projection.rows().len(), 2);
        assert!(projection.is_finished());

        let mut batch = ReplayBatch::default();
        batch.accept(progress(true), start);
        assert!(batch.accept(heard(60), start).is_empty());
        let flushed = batch.accept(heard(61), start + Duration::from_millis(50));
        assert_eq!(flushed.len(), 2);
    }

    #[test]
    fn buffered_replay_events_flush_after_deadline_without_new_events() {
        use umayado_core::speakers::Recognition;
        use umayado_ui_model::eta::Progress;
        use umayado_ui_model::projection::HeardRegion;

        let start = Instant::now();
        let mut batch = ReplayBatch::default();
        let progress = WorkerEvent::Progress(Progress {
            decoded: SamplePos::ZERO,
            total: Some(SamplePos::new(16_000)),
            replayed: true,
        });
        assert_eq!(batch.accept(progress, start).len(), 1);
        let heard = WorkerEvent::RegionHeard(HeardRegion {
            span: Span::new(SamplePos::ZERO, SamplePos::new(8_000)).unwrap(),
            heard: Recognition::from("発話0".to_owned()),
        });
        assert!(batch.accept(heard, start).is_empty());
        assert_eq!(
            batch.delay_until_due(start),
            Some(Duration::from_millis(50))
        );
        assert!(
            batch
                .flush_if_due(start + Duration::from_millis(49))
                .is_empty()
        );
        assert_eq!(
            batch.delay_until_due(start + Duration::from_millis(49)),
            Some(Duration::from_millis(1))
        );
        let flushed = batch.flush_if_due(start + Duration::from_millis(50));
        assert_eq!(flushed.len(), 1);
        assert!(matches!(flushed.first(), Some(WorkerEvent::RegionHeard(_))));
        assert!(!batch.expired(start + Duration::from_millis(50)));
        assert_eq!(
            batch.delay_until_due(start + Duration::from_millis(50)),
            None
        );
    }
}
