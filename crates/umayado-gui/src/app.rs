use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::HashMap;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use rune::text::installed_families;
use rune::{
    Align, AppHandle, Color, ColorSpan, Cursor, Cx, Drag, El, Family, FileDialogOptions, GridTrack,
    HelpLook, KeepAwakeGuard, Key, KeyEvent, Orientation, ScrollPos, ScrollSource, ScrollSpec,
    Side, TextEdit, TextStyle, Tx, col, el, row, spacer, text, text_input,
};
use umayado_core::{RATE, SamplePos, Span, Task};
use umayado_models::{Catalog, Entry};
use umayado_ui_model::eta::{EtaEstimator, Progress, ProgressSnapshot};
use umayado_ui_model::layout::{
    FontConfig, FontMetricsKey, LabelStyle, LayoutMetrics, RowLook, STRIP_HEIGHT_PX, ViewPreset,
};
use umayado_ui_model::listen::{
    AudioCommand, ClockOffset, Intent, Lead, Listening, Observed, PlayerTime, Transport,
    Unplayable, seek_time,
};
use umayado_ui_model::projection::{
    DisplayRow, Fact, Mode, RowKey, RowSpeaker, SettledTurns, TranscriptProjection,
};
use umayado_ui_model::protocol::{
    JobPath, JobSpec, JournalPlace, ModelChoice, ModelSelection, WorkerEvent,
};
use umayado_ui_model::record::{LabelId, Record, RecordId, RecordStatus, name_from_recording};
use umayado_ui_model::session::{
    Banner, Failure, Session, SessionEffect, SessionState, Stage, UiAction, compose_output_path,
};
use umayado_ui_model::settings::{
    InstalledModels, JkDirection, JobSettings, ModelPlan, RunModels, Settings, Slot, ViewSettings,
};
use umayado_ui_model::shelf::RecordState;
use umayado_ui_model::shelf::{
    LocalTime, RowEnd, Running, Shelf, ShelfData, ShelfRecord, ShelfView,
};
use umayado_ui_model::shown::{SpeakerFilter, heard_row, shown_rows, speakers_present};
use umayado_ui_model::theme::{
    Interaction, PaletteId, Polarity, ResolvedTheme, Rgb, SemanticTokens, ThemeMode, ThemeSelection,
};

use crate::audio::{AudioOut, FakeAudio, FakeAudioState, RuneAudio, spawn_offset_probe};
use crate::bridge::{ActionSink, DemoWorkerHost, ProcessWorkerHost, WorkerHost};
use crate::demo_data;
use crate::flow::FlowState;
use crate::records::{RecordEdit, RecordStore, RecordingPresence, RecordsOrigin, now_ms};
use crate::settings_file;

#[path = "fixtures.rs"]
mod fixtures;
#[path = "sidebar.rs"]
mod sidebar;

const MASTER_FONT: (f32, f32) = (13.0, 500.0);
const CONTROL_FONT: (f32, f32) = (12.0, 500.0);
const SMALL_FONT: (f32, f32) = (11.0, 500.0);
const HEADER_HEIGHT_PX: f32 = 42.0;
const WORKBENCH_LEFT_FRAC: f32 = 0.43;
const SETTINGS_SIDEBAR_WIDTH: f32 = 200.0;

const TAKU_ROW_NUM_W: f32 = 44.0;
const TAKU_TIME_W: f32 = 82.0;
const TAKU_LANE_W: f32 = 66.0;
const TAKU_SPEAKER_W: f32 = 156.0;
const TAKU_ROW_NUM_W_TIGHT: f32 = 36.0;
const TAKU_TIME_W_TIGHT: f32 = 78.0;
const TAKU_LANE_W_TIGHT: f32 = 32.0;
const TAKU_SPEAKER_W_TIGHT: f32 = 118.0;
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

const FILTER_PANEL_WIDTH: f32 = 176.0;
const FILTER_LIST_MAX_HEIGHT: f32 = 248.0;
const PLAY_BUTTON_WIDTH: f32 = 84.0;
const PLAYBACK_WAKE: Duration = Duration::from_millis(16);

#[derive(Clone, PartialEq, Eq)]
struct ShelfKey {
    version: u64,
    open: Option<RecordId>,
    running: Option<RecordId>,
    now: (i32, u8, u8, u8, u8),
    shelf: Shelf,
}

struct ShelfCache {
    key: Option<ShelfKey>,
    view: ShelfView,
}

impl Default for ShelfCache {
    fn default() -> Self {
        Self {
            key: None,
            view: ShelfView {
                main: Vec::new(),
                work: Vec::new(),
                archive_count: 0,
                archive: Vec::new(),
                archive_open: false,
                narrowed: false,
                search_active: false,
                empty: umayado_ui_model::shelf::EmptyList::None,
                shown: Vec::new(),
            },
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct SidebarDrag {
    start_x: f32,
    start_width: f32,
    started_folded: bool,
    was_width: Option<u16>,
    was_folded: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PendingScroll {
    Top(RowKey),
    Reveal(RowKey),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SettingsSection {
    Appearance,
    Controls,
    Models,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ActiveScreen {
    Workspace,
    Settings(SettingsSection),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Notice {
    Banner,
    Failure,
    Record,
    Library,
    Unreadable,
    LabelsRebuilt,
    Settings,
    Local,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum MenuAnchor {
    Key(String),
    Point(f32, f32),
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum PopupKind {
    Row { id: RecordId },
    Label { id: RecordId },
}

#[derive(Clone, Debug)]
pub(crate) struct PopupMenuState {
    pub(crate) kind: PopupKind,
    pub(crate) anchor: MenuAnchor,
    pub(crate) opener: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum LabelErrorTarget {
    Label(LabelId),
    Add,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct LabelDialogError {
    pub(crate) target: LabelErrorTarget,
    pub(crate) message: String,
}

pub(crate) struct LabelDialogState {
    pub(crate) error: Option<LabelDialogError>,
    pub(crate) ask_delete: Option<LabelId>,
    pub(crate) move_to: Option<LabelId>,
    pub(crate) move_menu_open: bool,
}

pub(crate) enum DialogKind {
    Delete { id: RecordId },
    Labels(LabelDialogState),
}

pub(crate) struct DialogState {
    pub(crate) kind: DialogKind,
    pub(crate) opener: Option<String>,
}

pub(crate) enum UndoAction {
    Archive { id: RecordId, archived: bool },
    Label { id: RecordId, previous: LabelId },
}

impl UndoAction {
    fn record_id(&self) -> &RecordId {
        match self {
            Self::Archive { id, .. } | Self::Label { id, .. } => id,
        }
    }

    fn previous_label(&self) -> Option<LabelId> {
        match self {
            Self::Archive { .. } => None,
            Self::Label { previous, .. } => Some(*previous),
        }
    }
}

pub(crate) struct UndoNote {
    pub(crate) message: String,
    pub(crate) action: UndoAction,
    pub(crate) deadline: Instant,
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
    stack: bool,
    slots: Vec<RowHeightSlot>,
}

impl HeightCache {
    fn prepare(
        &mut self,
        rows: &[DisplayRow],
        shown: &[usize],
        preset: ViewPreset,
        metrics: &LayoutMetrics,
        body_width: u32,
        stack: bool,
    ) {
        let invalid = self.key.as_ref() != Some(&metrics.key)
            || self.body_width != body_width
            || self.stack != stack;
        if invalid {
            self.key = Some(metrics.key.clone());
            self.body_width = body_width;
            self.stack = stack;
            self.slots.clear();
        }
        if self.slots.len() > shown.len() {
            self.slots.truncate(shown.len());
        }
        for (index, &row_index) in shown.iter().enumerate() {
            let row = &rows[row_index];
            let above = index
                .checked_sub(1)
                .and_then(|previous| shown.get(previous))
                .and_then(|&previous_index| rows.get(previous_index))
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
            let height = estimate_row_height(&row.text, look, metrics, body_width, stack);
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

fn estimate_row_height(
    text: &str,
    look: RowLook,
    metrics: &LayoutMetrics,
    body_width: u32,
    stack: bool,
) -> f32 {
    let lines = estimate_lines(text, metrics.body_size_px as f32, body_width as f32);
    if stack {
        let height =
            metrics.line_height_px as f32 * lines as f32 + 30.0 + metrics.divider_px as f32;
        return height.max(18.0);
    }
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

fn body_width_px(
    preset: ViewPreset,
    metrics: &LayoutMetrics,
    window_width: f32,
    main_width: f32,
    list_shown: bool,
) -> u32 {
    let width = main_width.max(240.0);
    if list_shown && width < 560.0 {
        return (width - 42.0).max(80.0).round() as u32;
    }
    let _ = window_width;
    let body = match preset {
        ViewPreset::Taku if list_shown && width < 960.0 => width - 284.0,
        ViewPreset::Taku => width - 384.0,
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Heard {
    row: RowKey,
    said: usize,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Following {
    #[default]
    Off,
    On {
        row: Option<RowKey>,
        fresh: bool,
    },
}

impl Following {
    fn start(&mut self) {
        *self = Self::On {
            row: None,
            fresh: true,
        };
    }

    fn stop(&mut self) {
        *self = Self::Off;
    }

    fn is_on(self) -> bool {
        matches!(self, Self::On { .. })
    }
}

#[derive(Clone)]
struct RowBuildCtx {
    preset: ViewPreset,
    metrics: LayoutMetrics,
    font: FontConfig,
    resolved: ResolvedTheme,
    playing: bool,
    heard: Option<Heard>,
    stack: bool,
    tight: bool,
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
    speaker_filter: SpeakerFilter,
    filter_menu_open: bool,
    shown: Vec<usize>,
    speakers: Vec<usize>,
    replay_batch: ReplayBatch,
    eta: EtaEstimator,
    progress: ProgressSnapshot,
    clock: Instant,
    rows_version: u64,
    heights: RefCell<HeightCache>,
    settings: Settings,
    screen: ActiveScreen,
    drag_hover: bool,
    selected: Option<RowKey>,
    visible: Range<usize>,
    env_models_folder: Option<PathBuf>,
    models_folder: PathBuf,
    models_folder_is_custom: bool,
    models_scan: Result<ModelOptions, String>,
    unusable_models: Vec<(String, String)>,
    demo_models: bool,
    panel_input: Option<JobPath>,
    output_name_edit: TextEdit,
    output_name_synced: String,
    output_name_error: Option<&'static str>,
    records: RecordStore,
    open_record: Option<RecordId>,
    shelf: Shelf,
    shelf_version: u64,
    shelf_cache: RefCell<ShelfCache>,
    shelf_shown: Vec<RecordId>,
    focus_record: Option<RecordId>,
    popup_menu: Option<PopupMenuState>,
    dialog: Option<DialogState>,
    label_edits: Vec<(LabelId, TextEdit)>,
    label_add_edit: TextEdit,
    undo_note: Option<UndoNote>,
    fixture_media: Option<tempfile::TempDir>,
    pub(crate) flow: FlowState,
    #[cfg(test)]
    flow_now_override: Option<Instant>,
    search_edit: TextEdit,
    search_focused: bool,
    record_filter_menu_open: bool,
    folded: bool,
    grip_hovered: bool,
    sidebar_drag: Option<SidebarDrag>,
    setup_open: bool,
    setup_back_record: Option<RecordId>,
    work_open: bool,
    pending_scroll: Option<PendingScroll>,
    pending_scroll_delay: u8,
    pending_focus: Option<String>,
    pending_focus_delay: u8,
    list_focus_active: bool,
    shelf_now_override: Option<LocalTime>,
    presence: RecordingPresence,
    known_presence: HashMap<RecordId, (String, bool)>,
    presence_generation: usize,
    reached: SamplePos,
    settled: SamplePos,
    length: Option<SamplePos>,
    last_progress_save: Option<Instant>,
    record_notice: Option<String>,
    recording_missing: bool,
    closed: bool,
    settings_path: Option<PathBuf>,
    settings_write_failed: bool,
    persistent_settings_error: Option<String>,
    sleep_guard: Option<KeepAwakeGuard>,
    failure_hidden: bool,
    transient_error: Option<String>,
    open_busy: bool,
    queued_actions: Arc<Mutex<Vec<UiAction>>>,
    listening: Listening,
    audio: Box<dyn AudioOut>,
    fake_audio: Option<Rc<RefCell<FakeAudioState>>>,
    listen_id: u64,
    listen_path: Option<PathBuf>,
    waker: Option<rune::Waker>,
    file_dialog_open: bool,
    heard: Option<Heard>,
    following: Following,
    pressed: Option<RowKey>,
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
    pub(crate) playing: bool,
    pub(crate) heard_said: Option<usize>,
}

pub(crate) fn env_models_folder() -> Option<PathBuf> {
    std::env::var_os("UMAYADO_MODELS")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

fn default_models_folder() -> PathBuf {
    PathBuf::from("models")
}

fn resolve_models_folder(
    saved: Option<&str>,
    env_models: Option<&std::ffi::OsStr>,
    default_dir: &Path,
) -> (PathBuf, bool) {
    if let Some(folder) = saved.filter(|folder| !folder.is_empty()) {
        return (PathBuf::from(folder), true);
    }
    if let Some(folder) = env_models.filter(|folder| !folder.is_empty()) {
        return (PathBuf::from(folder), false);
    }
    (default_dir.to_path_buf(), false)
}

fn scan_models(folder: &Path) -> (Result<ModelOptions, String>, Vec<(String, String)>) {
    match Catalog::scan(folder) {
        Ok(catalog) => {
            let options = model_options(&catalog, folder);
            let unusable = catalog
                .unusable
                .into_iter()
                .map(|item| (display_file_name(&item.path), item.reason))
                .collect();
            (Ok(options), unusable)
        }
        Err(error) => (Err(error.to_string()), Vec::new()),
    }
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
    #[cfg(test)]
    pub(crate) fn new(
        handle: AppHandle<UiState>,
        host: Box<dyn WorkerHost>,
        env_models: Option<PathBuf>,
        prepare_demo: bool,
        settings_path: Option<PathBuf>,
    ) -> Self {
        Self::with_records(
            handle,
            host,
            env_models,
            prepare_demo,
            settings_path,
            RecordsOrigin::Temporary,
        )
    }

    pub(crate) fn with_records(
        handle: AppHandle<UiState>,
        host: Box<dyn WorkerHost>,
        env_models: Option<PathBuf>,
        prepare_demo: bool,
        settings_path: Option<PathBuf>,
        records_origin: RecordsOrigin,
    ) -> Self {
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
        let sidebar_folded = settings.sidebar.folded;
        let (models_folder, models_folder_is_custom) = resolve_models_folder(
            settings.models_folder.as_deref(),
            env_models.as_ref().map(|path| path.as_os_str()),
            &default_models_folder(),
        );
        let (models_scan, unusable_models) = scan_models(&models_folder);
        let wake_handle = handle.clone();
        let presence = RecordingPresence::new(move || {
            wake_handle.update(|state: &mut UiState, tx: &mut Tx| {
                state.sync_presence();
                tx.instant();
            });
        });
        let mut state = Self {
            handle,
            host,
            session: Session::new(),
            projection: TranscriptProjection::new(Mode::Diarized),
            speaker_filter: SpeakerFilter::default(),
            filter_menu_open: false,
            shown: Vec::new(),
            speakers: Vec::new(),
            replay_batch: ReplayBatch::default(),
            eta: EtaEstimator::new(),
            progress: ProgressSnapshot::default(),
            clock: Instant::now(),
            rows_version: 0,
            heights: RefCell::new(HeightCache::default()),
            settings,
            screen: ActiveScreen::Workspace,
            drag_hover: false,
            selected: None,
            visible: 0..0,
            env_models_folder: env_models,
            models_folder,
            models_folder_is_custom,
            models_scan,
            unusable_models,
            demo_models: false,
            panel_input: None,
            output_name_edit: TextEdit::new(""),
            output_name_synced: String::new(),
            output_name_error: None,
            records: RecordStore::open(records_origin),
            open_record: None,
            shelf: Shelf::new(),
            shelf_version: 0,
            shelf_cache: RefCell::new(ShelfCache::default()),
            shelf_shown: Vec::new(),
            focus_record: None,
            popup_menu: None,
            dialog: None,
            label_edits: Vec::new(),
            label_add_edit: TextEdit::new(""),
            undo_note: None,
            fixture_media: None,
            flow: FlowState::new(),
            #[cfg(test)]
            flow_now_override: None,
            search_edit: TextEdit::new(""),
            search_focused: false,
            record_filter_menu_open: false,
            folded: sidebar_folded,
            grip_hovered: false,
            sidebar_drag: None,
            setup_open: false,
            setup_back_record: None,
            work_open: true,
            pending_scroll: None,
            pending_scroll_delay: 0,
            pending_focus: None,
            pending_focus_delay: 0,
            list_focus_active: false,
            shelf_now_override: None,
            presence,
            known_presence: HashMap::new(),
            presence_generation: 0,
            reached: SamplePos::ZERO,
            settled: SamplePos::ZERO,
            length: None,
            last_progress_save: None,
            record_notice: None,
            recording_missing: false,
            closed: false,
            settings_path,
            settings_write_failed: false,
            persistent_settings_error: load_error,
            sleep_guard: None,
            failure_hidden: false,
            transient_error: None,
            open_busy: false,
            queued_actions: Arc::new(Mutex::new(Vec::new())),
            listening: Listening::new(Lead::MEASURED),
            audio: Box::new(RuneAudio::new(None)),
            fake_audio: None,
            listen_id: 0,
            listen_path: None,
            waker: None,
            file_dialog_open: false,
            heard: None,
            following: Following::Off,
            pressed: None,
        };
        if prepare_demo {
            state.prepare_demo_inputs();
        }
        state.setup_open = state.records.records().is_empty();
        state.request_presence_all();
        state
    }

    fn shelf_now(&self) -> LocalTime {
        self.shelf_now_override
            .unwrap_or_else(|| umayado::app::local_time(now_ms()))
    }

    fn shelf_running_id(&self) -> Option<RecordId> {
        if self.session.state().active_job().is_some() {
            self.open_record.clone()
        } else {
            None
        }
    }

    fn shelf_percent(&self) -> u8 {
        self.progress
            .fraction_permille
            .map_or(0, |permille| u8::try_from(permille / 10).unwrap_or(100))
            .min(100)
    }

    fn bump_shelf(&mut self) {
        self.shelf_version = self.shelf_version.wrapping_add(1);
    }

    fn request_presence_all(&mut self) {
        let items: Vec<(RecordId, String)> = self
            .records
            .records()
            .iter()
            .map(|stored| (stored.id.clone(), stored.record.recording.clone()))
            .collect();
        self.presence.request(items);
    }

    fn request_presence_one(&mut self, id: &RecordId, path: &str) {
        self.presence.request(vec![(id.clone(), path.to_owned())]);
    }

    fn missing_for(&self, id: &RecordId, recording: &str) -> bool {
        self.known_presence
            .get(id)
            .filter(|(path, _)| path == recording)
            .is_some_and(|(_, exists)| !exists)
    }

    fn update_open_missing(&mut self) {
        let Some(id) = self.open_record.clone() else {
            self.recording_missing = false;
            return;
        };
        let recording = self
            .records
            .records()
            .iter()
            .find(|stored| stored.id == id)
            .map(|stored| stored.record.recording.clone());
        self.recording_missing = recording
            .as_deref()
            .is_some_and(|recording| self.missing_for(&id, recording));
    }

    pub(crate) fn sync_presence(&mut self) {
        let generation = self.presence.generation();
        if generation == self.presence_generation {
            return;
        }
        self.presence_generation = generation;
        let snapshot = self.presence.snapshot();
        let mut changed = false;
        for stored in self.records.records() {
            let before = self.known_presence.get(&stored.id);
            let after = snapshot.get(&stored.id);
            let before_missing = before
                .filter(|(path, _)| path == &stored.record.recording)
                .map(|(_, exists)| !exists);
            let after_missing = after
                .filter(|(path, _)| path == &stored.record.recording)
                .map(|(_, exists)| !exists);
            if before_missing != after_missing {
                changed = true;
            }
        }
        self.known_presence = snapshot;
        if changed {
            self.bump_shelf();
        }
        self.update_open_missing();
    }

    pub(crate) fn wait_for_presence(&mut self) {
        let start = Instant::now();
        while self.presence.pending() > 0 && start.elapsed() < Duration::from_secs(5) {
            std::thread::yield_now();
            std::thread::sleep(Duration::from_millis(1));
        }
        std::thread::sleep(Duration::from_millis(2));
        self.sync_presence();
    }

    pub(crate) fn shelf_view_cached(&self) -> std::cell::Ref<'_, ShelfView> {
        let now = self.shelf_now();
        let key = ShelfKey {
            version: self.shelf_version,
            open: self.open_record.clone(),
            running: self.shelf_running_id(),
            now: (now.year, now.month, now.day, now.hour, now.minute),
            shelf: self.shelf.clone(),
        };
        let mut cache = self.shelf_cache.borrow_mut();
        if cache.key.as_ref() != Some(&key) {
            let view = self.with_shelf_data(|data| self.shelf.view(data));
            cache.view = view;
            cache.key = Some(key);
        }
        let percent = self.shelf_percent();
        if let Some(row) = cache.view.work.first_mut() {
            row.end = RowEnd::Running { percent };
        }
        drop(cache);
        std::cell::Ref::map(self.shelf_cache.borrow(), |cache| &cache.view)
    }

    pub(crate) fn sync_shelf_focus(&mut self) {
        let shown = self.shelf_view_cached().shown.clone();
        let order_changed = self.shelf_shown != shown;
        if let Some(focus) = self.focus_record.clone()
            && !shown.contains(&focus)
        {
            self.focus_record =
                umayado_ui_model::shelf::focus_after_leaving(&self.shelf_shown, &focus, &shown);
            if self.list_focus_active
                && let Some(next) = &self.focus_record
            {
                self.pending_focus = Some(sidebar::record_widget_key(next));
            }
        } else if order_changed
            && self.list_focus_active
            && let Some(focus) = self.focus_record.clone()
        {
            self.pending_focus = Some(sidebar::record_widget_key(&focus));
        }
        if self
            .focus_record
            .as_ref()
            .is_none_or(|id| !shown.contains(id))
        {
            self.focus_record = self
                .open_record
                .clone()
                .filter(|id| shown.contains(id))
                .or_else(|| shown.first().cloned());
        }
        self.shelf_shown = shown;
    }

    pub(crate) fn sidebar_width(&self, window_width: f32) -> f32 {
        sidebar::width(window_width, self.settings.sidebar.width_px())
    }

    fn save_sidebar_settings(&mut self) {
        self.settings.sidebar.folded = self.folded;
        self.persist_settings();
    }

    fn set_folded(&mut self, folded: bool) {
        self.folded = folded;
        self.settings.sidebar.folded = folded;
        if folded {
            self.record_filter_menu_open = false;
            self.flow.forget_records();
        }
        if !folded {
            if let Some(open) = self.open_record.clone() {
                self.focus_record = Some(open);
            }
            self.sync_shelf_focus();
        }
    }

    fn set_sidebar_width(&mut self, window_width: f32, width: f32) {
        let width = width.clamp(sidebar::SIDEBAR_MIN, sidebar::widest(window_width));
        self.settings.sidebar.width = Some(width.round() as u16);
        self.flow.invalidate_rest();
    }

    fn drag_sidebar(&mut self, drag: &Drag, window_width: f32) {
        use rune::Phase;
        let pointer_x = drag.window_point()[0];
        match drag.phase {
            Phase::Down => {
                self.sidebar_drag = Some(SidebarDrag {
                    start_x: pointer_x,
                    start_width: if self.folded {
                        0.0
                    } else {
                        self.sidebar_width(window_width)
                    },
                    started_folded: self.folded,
                    was_width: self.settings.sidebar.width,
                    was_folded: self.folded,
                });
            }
            Phase::Move => {
                let Some(drag_state) = self.sidebar_drag else {
                    return;
                };
                let target = if drag_state.started_folded {
                    pointer_x
                } else {
                    drag_state.start_width + (pointer_x - drag_state.start_x)
                };
                if target < sidebar::SIDEBAR_MIN - sidebar::SIDEBAR_FOLD_MARGIN {
                    self.folded = true;
                    self.settings.sidebar.width = drag_state.was_width;
                } else {
                    self.folded = false;
                    self.set_sidebar_width(window_width, target);
                }
                self.settings.sidebar.folded = self.folded;
            }
            Phase::Up => {
                let Some(drag_state) = self.sidebar_drag.take() else {
                    return;
                };
                if drag.cancelled() {
                    self.folded = drag_state.was_folded;
                    self.settings.sidebar.width = drag_state.was_width;
                    self.settings.sidebar.folded = self.folded;
                } else {
                    self.save_sidebar_settings();
                }
            }
        }
    }

    fn sidebar_grip_key(&mut self, ev: &KeyEvent, window_width: f32, tx: &mut Tx) -> bool {
        if ev.mods.cmd || ev.mods.ctrl || ev.mods.alt || ev.mods.logo {
            return false;
        }
        match ev.key {
            Key::Left => {
                if self.folded {
                    return true;
                }
                let current = self.sidebar_width(window_width);
                if current <= sidebar::SIDEBAR_MIN + 0.01 {
                    self.set_folded(true);
                    self.save_sidebar_settings();
                } else {
                    let width = current - sidebar::SIDEBAR_STEP;
                    self.set_sidebar_width(window_width, width);
                    self.save_sidebar_settings();
                }
                tx.instant();
                true
            }
            Key::Right => {
                if self.folded {
                    self.set_folded(false);
                } else {
                    let current = self.sidebar_width(window_width);
                    self.set_sidebar_width(window_width, current + sidebar::SIDEBAR_STEP);
                }
                self.save_sidebar_settings();
                tx.instant();
                true
            }
            _ => false,
        }
    }

    pub(crate) fn record_filter_menu_shown(&self) -> bool {
        self.record_filter_menu_open
            && !self.folded
            && !self.setup_open
            && self.screen == ActiveScreen::Workspace
    }

    fn first_record_filter_key(&self) -> String {
        self.records
            .labels()
            .entries()
            .first()
            .map(|label| record_filter_label_key(label.id))
            .unwrap_or_else(|| record_filter_state_key(RecordState::ALL[0]))
    }

    pub(crate) fn toggle_record_filter_menu(&mut self, tx: &mut Tx) {
        if self.record_filter_menu_shown() {
            self.dismiss_record_filter_menu(tx);
            return;
        }
        if self.folded || self.setup_open || self.screen != ActiveScreen::Workspace {
            return;
        }
        self.filter_menu_open = false;
        self.record_filter_menu_open = true;
        tx.focus(self.first_record_filter_key(), tx.by_keys());
    }

    pub(crate) fn dismiss_record_filter_menu(&mut self, tx: &mut Tx) {
        if !self.record_filter_menu_open {
            return;
        }
        self.record_filter_menu_open = false;
        tx.focus("record-filter-trigger", tx.by_keys());
    }

    pub(crate) fn toggle_record_label_filter(&mut self, label: LabelId) {
        self.shelf.filter.toggle_label(label);
        self.bump_shelf();
        self.sync_shelf_focus();
        self.flow.invalidate_rest();
    }

    pub(crate) fn toggle_record_state_filter(&mut self, state: RecordState) {
        self.shelf.filter.toggle_state(state);
        self.bump_shelf();
        self.sync_shelf_focus();
        self.flow.invalidate_rest();
    }

    pub(crate) fn clear_record_filter(&mut self) {
        self.shelf.filter.labels.clear();
        self.shelf.filter.states.clear();
        self.bump_shelf();
        self.sync_shelf_focus();
        self.flow.invalidate_rest();
    }

    fn flow_time(&self, fallback: Instant) -> Instant {
        #[cfg(test)]
        let result = self.flow_now_override.unwrap_or(fallback);
        #[cfg(not(test))]
        let result = fallback;
        result
    }

    pub(crate) fn flow_hover(&mut self, key: &str, hovered: bool, tx: &mut Tx) {
        self.flow.hover_changed(key, hovered);
        let now = self.flow_time(Instant::now());
        self.flow.advance(now, tx);
    }

    pub(crate) fn flow_focus(&mut self, key: &str, focused: bool, tx: &mut Tx) {
        self.flow.focus_changed(key, focused);
        let now = self.flow_time(Instant::now());
        self.flow.advance(now, tx);
    }

    pub(crate) fn search_changed(&mut self, tx: &mut Tx) {
        let text = self.search_edit.text.clone();
        if self.shelf.filter.search == text {
            return;
        }
        self.shelf.filter.search = text;
        self.bump_shelf();
        self.sync_shelf_focus();
        self.flow.invalidate_rest();
        tx.scroll_to_instant("record-list-scroll", 0.0, 0.0);
    }

    fn clear_search(&mut self, tx: &mut Tx) {
        self.search_edit.replace_text(String::new());
        self.search_changed(tx);
    }

    fn clear_search_and_filter(&mut self, tx: &mut Tx) {
        self.search_edit.replace_text(String::new());
        self.shelf.filter = umayado_ui_model::shelf::Filter::new();
        self.bump_shelf();
        self.sync_shelf_focus();
        self.flow.invalidate_rest();
        tx.scroll_to_instant("record-list-scroll", 0.0, 0.0);
    }

    pub(crate) fn focus_search(&mut self, tx: &mut Tx) {
        self.record_filter_menu_open = false;
        self.search_edit
            .set_selection(0, self.search_edit.text.len());
        if self.folded {
            self.set_folded(false);
            self.save_sidebar_settings();
            tx.focus_when_shown("search-input", true);
        } else {
            tx.focus("search-input", true);
        }
        tx.instant();
    }

    fn leave_search_field(&mut self, tx: &mut Tx) {
        let target = {
            let view = self.shelf_view_cached();
            self.focus_record
                .clone()
                .filter(|id| view.shown.contains(id))
                .or_else(|| {
                    self.open_record
                        .clone()
                        .filter(|id| view.shown.contains(id))
                })
                .or_else(|| view.shown.first().cloned())
        };
        if let Some(id) = target {
            self.focus_record = Some(id.clone());
            self.list_focus_active = true;
            let key = sidebar::record_widget_key(&id);
            tx.focus(key.clone(), true);
            tx.scroll_into_view(key);
        } else {
            self.search_focused = false;
            tx.blur();
        }
    }

    pub(crate) fn search_input_key(&mut self, ev: &KeyEvent, tx: &mut Tx) -> bool {
        if self.search_edit.is_composing() {
            return true;
        }
        if ev.mods.cmd || ev.mods.ctrl || ev.mods.alt || ev.mods.logo {
            return false;
        }
        match &ev.key {
            Key::Escape => {
                if self.search_edit.text.is_empty() {
                    self.leave_search_field(tx);
                } else {
                    self.clear_search(tx);
                    tx.focus("search-input", false);
                }
                true
            }
            Key::Enter => {
                let first = {
                    let view = self.shelf_view_cached();
                    view.search_active
                        .then(|| view.shown.first().cloned())
                        .flatten()
                };
                if let Some(id) = first {
                    self.open_record(&id);
                }
                true
            }
            Key::Down => {
                let first = self.shelf_view_cached().shown.first().cloned();
                if let Some(id) = first {
                    self.focus_record = Some(id.clone());
                    self.list_focus_active = true;
                    let key = sidebar::record_widget_key(&id);
                    tx.focus(key.clone(), true);
                    tx.scroll_into_view(key);
                }
                true
            }
            _ => false,
        }
    }

    pub(crate) fn search_focus_changed(&mut self, focused: bool) {
        self.search_focused = focused;
    }

    pub(crate) fn toggle_fold(&mut self, tx: &mut Tx) {
        let folded = !self.folded;
        if folded && self.search_focused {
            self.search_focused = false;
            tx.blur();
        }
        self.set_folded(folded);
        self.save_sidebar_settings();
        if !folded {
            let target = {
                let view = self.shelf_view_cached();
                self.open_record
                    .clone()
                    .filter(|id| view.shown.contains(id))
                    .or_else(|| {
                        self.focus_record
                            .clone()
                            .filter(|id| view.shown.contains(id))
                    })
                    .or_else(|| view.shown.first().cloned())
            };
            if let Some(id) = target {
                self.focus_record = Some(id.clone());
                self.list_focus_active = true;
                let key = sidebar::record_widget_key(&id);
                self.pending_focus = Some(key.clone());
                self.pending_focus_delay = 2;
                tx.scroll_into_view(key);
                tx.instant();
            }
        }
    }

    pub(crate) fn open_step(&mut self, delta: i32) {
        let next = {
            let view = self.shelf_view_cached();
            if delta >= 0 {
                view.next_record(self.open_record.as_ref()).cloned()
            } else {
                view.previous_record(self.open_record.as_ref()).cloned()
            }
        };
        if let Some(id) = next {
            self.open_record(&id);
        }
    }

    pub(crate) fn new_recording(&mut self, tx: &mut Tx) {
        if self.session.is_busy() {
            self.open_busy = true;
            return;
        }
        if self.search_focused {
            self.search_focused = false;
            tx.blur();
        }
        let previous = self.open_record.clone();
        if let Some(id) = previous.clone() {
            self.save_last_viewed_row(Some(&id));
            self.dispatch(UiAction::Close);
        }
        self.open_record = None;
        self.recording_missing = false;
        self.record_notice = None;
        self.selected = None;
        self.reached = SamplePos::ZERO;
        self.settled = SamplePos::ZERO;
        self.length = None;
        self.reset_transcript(Mode::Plain);
        self.session.clear_setup();
        self.setup_back_record = previous;
        self.setup_open = true;
        self.flow.forget_records();
        self.panel_input = None;
        self.output_name_error = None;
        let _ = self.sync_setup_panel();
        self.bump_shelf();
        self.sync_shelf_focus();
    }

    pub(crate) fn leave_setup(&mut self) {
        if self.session.is_busy() || self.records.records().is_empty() {
            return;
        }
        self.setup_open = false;
        self.panel_input = None;
        self.output_name_error = None;
        let back = self.setup_back_record.take();
        self.session.clear_setup();
        let _ = self.sync_setup_panel();
        if let Some(id) = back
            && self.records.records().iter().any(|stored| stored.id == id)
        {
            self.open_record(&id);
        } else {
            self.bump_shelf();
            self.sync_shelf_focus();
        }
    }

    fn prepare_demo_inputs(&mut self) {
        self.install_demo_models(demo_data::demo_catalog());
        let _ = self
            .session
            .handle(UiAction::PickFile(demo_data::demo_input_path()));
        self.panel_input = None;
        let _ = self.sync_setup_panel();
    }

    fn install_demo_models(&mut self, catalog: demo_data::DemoCatalog) {
        let options = demo_model_options(catalog);
        self.settings.job = demo_job(&options);
        self.models_scan = Ok(options);
        self.unusable_models.clear();
        self.demo_models = true;
    }

    fn sync_setup_panel(&mut self) -> bool {
        let shown = self.session.setup_input().cloned();
        if shown == self.panel_input {
            return false;
        }
        self.panel_input = shown;
        self.output_name_error = None;
        if self.panel_input.is_some() {
            self.rescan_models();
            let name = self
                .session
                .setup_output()
                .map_or_else(String::new, |output| display_file_name(output.as_path()));
            self.set_output_name(name);
            let output = self.session.setup_output().cloned();
            let dir = output
                .as_ref()
                .and_then(|output| output.as_path().parent())
                .map_or_else(PathBuf::new, Path::to_path_buf);
            match compose_output_path(&dir, &self.output_name_edit.text) {
                Ok(normalized) => {
                    if output.as_ref().map(|output| output.as_path()) != Some(normalized.as_path())
                    {
                        let _ = self.session.handle(UiAction::SetOutput(normalized.clone()));
                        self.set_output_name(display_file_name(&normalized));
                    }
                }
                Err(error) => self.output_name_error = Some(error.japanese()),
            }
        }
        true
    }

    fn set_output_name(&mut self, name: String) {
        self.output_name_edit.replace_text(name.clone());
        self.output_name_synced = name;
    }

    fn sync_output_name_from_edit(&mut self) -> bool {
        if self.output_name_edit.text == self.output_name_synced {
            return false;
        }
        self.output_name_synced = self.output_name_edit.text.clone();
        let Some(output) = self.session.setup_output().cloned() else {
            self.output_name_error = None;
            return false;
        };
        let dir = output
            .as_path()
            .parent()
            .map_or_else(PathBuf::new, Path::to_path_buf);
        match compose_output_path(&dir, &self.output_name_edit.text) {
            Ok(path) => {
                self.output_name_error = None;
                self.dispatch(UiAction::SetOutput(path));
                true
            }
            Err(error) => {
                self.output_name_error = Some(error.japanese());
                true
            }
        }
    }

    fn change_output_folder(&mut self, folder: PathBuf) {
        let Some(current) = self.session.setup_output().cloned() else {
            return;
        };
        let Some(file_name) = current.as_path().file_name() else {
            return;
        };
        let path = folder.join(file_name);
        self.dispatch(UiAction::SetOutput(path));
    }

    fn apply_models_folder(&mut self) {
        let (folder, is_custom) = resolve_models_folder(
            self.settings.models_folder.as_deref(),
            self.env_models_folder.as_ref().map(|path| path.as_os_str()),
            &default_models_folder(),
        );
        self.models_folder = folder;
        self.models_folder_is_custom = is_custom;
    }

    fn set_models_folder(&mut self, folder: PathBuf) {
        self.settings.models_folder = Some(folder.to_string_lossy().into_owned());
        self.apply_models_folder();
        self.persist_settings();
        self.rescan_models();
    }

    fn reset_models_folder(&mut self) {
        self.settings.models_folder = None;
        self.apply_models_folder();
        self.persist_settings();
        self.rescan_models();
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
        let typed = self.sync_output_name_from_edit();
        self.sync_presence();
        if let Some(pending) = self.pending_scroll {
            if self.pending_scroll_delay > 0 {
                self.pending_scroll_delay -= 1;
            } else {
                self.pending_scroll = None;
                match pending {
                    PendingScroll::Top(row) => tx.scroll_key_to(row_widget_key(row), 0.0),
                    PendingScroll::Reveal(row) => tx.scroll_into_view(row_widget_key(row)),
                }
            }
        }
        if self.pending_focus.is_some() {
            if self.pending_focus_delay > 0 {
                self.pending_focus_delay -= 1;
            } else if let Some(key) = self.pending_focus.take() {
                tx.focus(key, true);
            }
        }
        let flow_now = self.flow_time(now);
        self.flow.advance(flow_now, tx);
        let undo_changed = if let Some(note) = &self.undo_note {
            let wall_now = Instant::now();
            let remaining = note.deadline.saturating_duration_since(wall_now);
            if remaining.is_zero() {
                self.undo_note = None;
                true
            } else {
                tx.wake_after(remaining);
                false
            }
        } else {
            false
        };
        let changed = self.flush_replay_if_due(now);
        let playback_changed = self.poll_playback(tx);
        self.maybe_save_progress(now);
        self.arm_replay_wake_at(tx, now);
        if self.listening.is_playing() {
            self.follow_heard(tx);
            tx.wake_after(PLAYBACK_WAKE);
        }
        typed || changed || playback_changed || undo_changed
    }

    fn poll_playback(&mut self, tx: &mut Tx) -> bool {
        let observing = matches!(
            self.listening.transport(),
            Transport::Playing { .. } | Transport::Paused { .. }
        );
        if !observing {
            let changed = self.heard.take().is_some();
            self.end_following(tx);
            return changed;
        }
        let before = std::mem::discriminant(self.listening.transport());
        let mut changed = false;
        if let Some(observed) = self.audio.state() {
            let commands = self.listening.observe(observed);
            if !commands.is_empty() {
                self.run_audio_commands(commands);
                changed = true;
            }
        }
        let clock = self.audio.clock();
        if self.listening.is_playing() {
            self.listening.sync(clock);
        }
        let next = if self.listening.is_playing() {
            self.heard_now(clock.time)
        } else {
            None
        };
        if self.heard != next {
            self.heard = next;
            changed = true;
        }
        if !self.listening.is_playing() {
            self.end_following(tx);
        }
        changed || std::mem::discriminant(self.listening.transport()) != before
    }

    fn end_following(&self, tx: &mut Tx) {
        if !self.following.is_on() {
            return;
        }
        self.scroll_after_input(tx, |state, pos, tx| {
            state.following.stop();
            tx.stop_scroll("transcript");
            if pos.is_some_and(|pos| pos.offset[1] >= pos.max[1] - 0.5) {
                tx.scroll_to_bottom_instant("transcript");
            }
        });
    }

    /// The poll runs before the input of its frame. This runs `scroll` after that input, and
    /// only if the input left the following as it was.
    fn scroll_after_input(
        &self,
        tx: &mut Tx,
        scroll: impl FnOnce(&mut Self, Option<ScrollPos>, &mut Tx) + 'static,
    ) {
        let asked = self.following;
        tx.read_scroll_offset("transcript", move |state: &mut Self, pos, tx| {
            if state.following == asked {
                scroll(state, pos, tx);
            }
            tx.live_only();
        });
    }

    fn heard_now(&self, clock: PlayerTime) -> Option<Heard> {
        let at = self.listening.heard_at(clock)?;
        let rows = self.projection.rows();
        let index = heard_row(rows, at, self.pressed)?;
        if self.shown.binary_search(&index).is_err() {
            return None;
        }
        let row = &rows[index];
        Some(Heard {
            row: row.id,
            said: row.said_until(at),
        })
    }

    fn follow_heard(&mut self, tx: &mut Tx) {
        let Following::On { row, fresh } = &mut self.following else {
            return;
        };
        let heard = self.heard.map(|heard| heard.row);
        if !std::mem::take(fresh) && *row == heard {
            return;
        }
        *row = heard;
        self.scroll_after_input(tx, move |_, _, tx| {
            tx.stop_scroll("transcript");
            tx.release_stick_bottom("transcript");
            if let Some(heard) = heard {
                tx.scroll_center_unless_visible_in("transcript", row_widget_key(heard));
            }
        });
    }

    fn new_audio(&self, path: Option<PathBuf>) -> Box<dyn AudioOut> {
        if let Some(shared) = &self.fake_audio {
            return Box::new(FakeAudio::new(Rc::clone(shared), path));
        }
        Box::new(RuneAudio::new(path).with_waker(self.waker.clone()))
    }

    pub(crate) fn enable_fake_audio(&mut self) -> Rc<RefCell<FakeAudioState>> {
        let shared = Rc::new(RefCell::new(FakeAudioState::default()));
        self.fake_audio = Some(Rc::clone(&shared));
        self.audio = self.new_audio(self.listen_path.clone());
        shared
    }

    pub(crate) fn receive_offset(&mut self, listen_id: u64, offset: ClockOffset) {
        if listen_id != self.listen_id {
            return;
        }
        let commands = self.listening.observe(Observed::Offset(offset));
        self.run_audio_commands(commands);
    }

    fn start_offset_probe(&self) {
        let Some(path) = self.listen_path.clone() else {
            return;
        };
        spawn_offset_probe(self.handle.clone(), self.listen_id, path);
    }

    fn run_audio_commands(&mut self, commands: Vec<AudioCommand>) {
        for command in commands {
            if matches!(command, AudioCommand::Open) {
                self.start_offset_probe();
            }
            self.audio.run(&command);
        }
    }

    fn request_playback(&mut self, intent: Intent) {
        if self.recording_missing {
            return;
        }
        if matches!(intent, Intent::Toggle)
            && matches!(self.listening.transport(), Transport::Stopped)
        {
            self.pressed = None;
        }
        let clock = self.audio.clock();
        let commands = self.listening.request(intent, clock);
        self.run_audio_commands(commands);
        if self.listening.is_playing() {
            self.following.start();
        }
    }

    fn play_from_row(&mut self, id: RowKey, start: SamplePos) {
        self.selected = Some(id);
        if self.recording_missing {
            return;
        }
        self.pressed = Some(id);
        self.request_playback(Intent::PlayFrom(start));
    }

    fn play_selected_row(&mut self) -> bool {
        if self.recording_missing {
            return false;
        }
        let Some(id) = self.selected else {
            return false;
        };
        let Some(row) = self.projection.rows().iter().find(|row| row.id == id) else {
            return false;
        };
        let start = row.span.start();
        self.pressed = Some(id);
        self.request_playback(Intent::PlayFrom(start));
        true
    }

    fn set_listening_path(&mut self, path: Option<PathBuf>) {
        self.audio.run(&AudioCommand::Pause);
        self.listening = Listening::new(Lead::MEASURED);
        self.listen_id = self.listen_id.wrapping_add(1);
        self.listen_path = path.clone();
        self.audio = self.new_audio(path);
        self.heard = None;
        self.pressed = None;
    }

    fn restart_listening(&mut self) {
        let path = self
            .session
            .input()
            .map(|input| input.as_path().to_path_buf());
        self.set_listening_path(path);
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
        self.transient_error = None;
        let mut facts = Vec::with_capacity(events.len() + self.replay_batch.pending.len());
        let mut relayout = false;
        let now = Instant::now();
        let mut stage_changed = false;
        for event in events {
            let stage_before = self.session.state().active_job().map(|job| job.stage);
            if let WorkerEvent::Progress(progress) = &event {
                self.reached = self.reached.max(progress.decoded);
                if let Some(total) = progress.total {
                    self.length = Some(total);
                }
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
            let stage_after = self.session.state().active_job().map(|job| job.stage);
            if stage_before != stage_after {
                stage_changed = true;
            }
        }
        if !facts.is_empty() {
            self.projection.ingest(facts);
            self.refresh_shown();
            if relayout {
                self.rows_version = self.rows_version.wrapping_add(1);
            }
        }
        self.settled = self.settled.max(self.projection.diar_watermark());
        if stage_changed {
            self.save_progress_now(now);
        } else {
            self.maybe_save_progress(now);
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
            self.refresh_shown();
            if relayout {
                self.rows_version = self.rows_version.wrapping_add(1);
            }
        }
        self.settled = self.settled.max(self.projection.diar_watermark());
    }

    fn save_progress_now(&mut self, now: Instant) {
        let Some(id) = self.open_record.clone() else {
            return;
        };
        if self.session.state().active_job().is_none() {
            return;
        }
        self.records.enqueue(
            id,
            RecordEdit::Progress {
                reached: self.reached,
                settled: self.settled,
                length: self.length,
            },
        );
        self.last_progress_save = Some(now);
    }

    fn maybe_save_progress(&mut self, now: Instant) {
        if self.session.state().active_job().is_none() {
            return;
        }
        let due = match self.last_progress_save {
            Some(last) => now.duration_since(last) >= Duration::from_secs(10),
            None => true,
        };
        if due {
            self.save_progress_now(now);
        }
    }

    fn save_final_for_state(&mut self, state: &SessionState) {
        let Some(id) = self.open_record.clone() else {
            return;
        };
        let (status, length) = match state {
            SessionState::Completed { summary, .. } => (
                RecordStatus::Done {
                    lines: summary.lines,
                    length: summary.length,
                    skipped: summary.skipped,
                },
                Some(summary.length),
            ),
            SessionState::Paused(_) => (
                RecordStatus::Interrupted {
                    reached: self.reached,
                    settled: self.settled,
                },
                self.length,
            ),
            SessionState::Failed { failure, .. } => (
                RecordStatus::Failed {
                    failure: failure.clone(),
                    reached: self.reached,
                    settled: self.settled,
                },
                self.length,
            ),
            _ => return,
        };
        self.records.enqueue(
            id,
            RecordEdit::Final {
                status,
                length,
                edited: now_ms(),
            },
        );
        self.last_progress_save = Some(Instant::now());
        self.bump_shelf();
        self.sync_shelf_focus();
    }

    fn dispatch_other(&mut self, action: UiAction) {
        if matches!(&action, UiAction::Resume) && self.recording_missing {
            self.transient_error = Some("録音が見つかりません（移動か削除）。".to_owned());
            return;
        }
        let is_selection = matches!(&action, UiAction::PickFile(_) | UiAction::DropFiles(_));
        let is_exit = matches!(&action, UiAction::WorkerExited { .. });
        let is_setup_again = matches!(&action, UiAction::SetupAgain);
        let flushed = if is_exit {
            self.replay_batch.finish()
        } else {
            self.replay_batch.drain()
        };
        self.ingest_events(flushed);
        if !matches!(&action, UiAction::DismissBanner) {
            self.transient_error = None;
        }
        if matches!(
            &action,
            UiAction::PickFile(_)
                | UiAction::DropFiles(_)
                | UiAction::Start(_)
                | UiAction::Resume
                | UiAction::SelectModels(_)
                | UiAction::SetupAgain
        ) {
            self.failure_hidden = false;
        }
        if let UiAction::Pause = &action
            && matches!(self.session.state(), SessionState::Running(_))
        {
            self.eta.on_paused(self.clock_ms());
        }
        let resumes = matches!(&action, UiAction::Resume);
        let before_state = self.session.state().clone();
        let was_active = before_state.active_job().is_some();
        let was_idle = matches!(before_state, SessionState::Idle);
        let (effects, selection_accepted) = self.session.handle_with_acceptance(action);
        let spawns = effects
            .iter()
            .any(|effect| matches!(effect, SessionEffect::SpawnWorker(_)));
        if spawns && !resumes {
            self.speaker_filter.clear();
        }
        self.apply_effects(effects);
        if is_selection && selection_accepted {
            let previous = self.open_record.clone();
            self.leave_record_for_new_input();
            if let Some(previous) = previous {
                self.setup_back_record = Some(previous);
            }
            self.setup_open = true;
        }
        let state = self.session.state().clone();
        if is_setup_again && let Some(id) = self.open_record.clone() {
            self.save_last_viewed_row(Some(&id));
        }
        let discarded = (!was_idle && matches!(state, SessionState::Idle))
            || (was_active
                && matches!(state, SessionState::Failed { .. })
                && state.resumable_job().is_none());
        if selection_accepted || discarded {
            self.reset_transcript(Mode::Plain);
        }
        if selection_accepted {
            self.panel_input = None;
            self.bump_shelf();
        }
        if is_exit {
            match &state {
                SessionState::Idle | SessionState::Discarding(_) => {}
                _ => self.save_final_for_state(&state),
            }
        } else if before_state != state {
            match &state {
                SessionState::Running(_)
                | SessionState::Pausing(_)
                | SessionState::Cancelling { .. } => self.save_progress_now(Instant::now()),
                SessionState::Paused(_) | SessionState::Failed { .. } => {
                    self.save_final_for_state(&state);
                }
                _ => {}
            }
        }
        if was_active
            && matches!(&state, SessionState::Failed { .. })
            && state.resumable_job().is_none()
        {
            self.setup_open = true;
            self.setup_back_record = self.open_record.clone();
        }
        if is_setup_again && matches!(&state, SessionState::Idle) {
            self.setup_open = true;
            self.setup_back_record = self.open_record.clone();
        }
        if !self.session.is_busy() {
            self.open_busy = false;
        }
        let _ = self.sync_setup_panel();
    }

    fn leave_record_for_new_input(&mut self) {
        let Some(id) = self.open_record.clone() else {
            return;
        };
        if self.is_reusable_failed(&id) {
            return;
        }
        self.save_last_viewed_row(Some(&id));
        self.open_record = None;
        self.recording_missing = false;
        self.record_notice = None;
    }

    fn is_reusable_failed(&mut self, id: &RecordId) -> bool {
        let Ok(record) = self.records.load(id) else {
            return false;
        };
        matches!(record.status, RecordStatus::Failed { .. }) && !self.records.journal_exists(id)
    }

    fn reset_transcript(&mut self, mode: Mode) {
        self.speaker_filter.clear();
        self.restart_transcript(mode);
        self.restart_listening();
    }

    fn restart_transcript(&mut self, mode: Mode) {
        self.projection = TranscriptProjection::new(mode);
        self.eta = EtaEstimator::new();
        self.progress = ProgressSnapshot::default();
        self.rows_version = self.rows_version.wrapping_add(1);
        self.selected = None;
        self.visible = 0..0;
        self.filter_menu_open = false;
        self.refresh_shown();
    }

    fn refresh_shown(&mut self) {
        let rows = self.projection.rows();
        let speakers = speakers_present(rows);
        let shown = shown_rows(rows, &self.speaker_filter);
        let next_selected = match self.selected {
            None => None,
            Some(selected) => match rows.iter().position(|row| row.id == selected) {
                Some(index) if shown.contains(&index) => Some(selected),
                Some(index) => shown
                    .iter()
                    .rev()
                    .find(|&&shown_index| shown_index < index)
                    .map(|&shown_index| rows[shown_index].id),
                None => None,
            },
        };
        self.selected = next_selected;
        self.shown = shown;
        self.speakers = speakers;
        if !self.filter_control_visible() {
            self.filter_menu_open = false;
        }
    }

    fn filter_changed(&mut self) {
        self.refresh_shown();
        self.rows_version = self.rows_version.wrapping_add(1);
    }

    pub(crate) fn toggle_speaker(&mut self, speaker: usize) {
        self.speaker_filter.toggle(speaker);
        self.filter_changed();
    }

    pub(crate) fn clear_speaker_filter(&mut self) {
        if !self.speaker_filter.is_all() {
            self.speaker_filter.clear();
            self.filter_changed();
        }
    }

    pub(crate) fn toggle_filter_menu(&mut self, tx: &mut Tx) {
        if self.filter_list_shown() {
            self.dismiss_filter_menu(tx);
        } else if self.screen == ActiveScreen::Workspace && self.filter_control_visible() {
            self.filter_menu_open = true;
            tx.focus("filter-option-all", tx.by_keys());
        }
    }

    pub(crate) fn set_filter_menu_open(&mut self, open: bool) {
        self.filter_menu_open = open;
    }

    fn dismiss_filter_menu(&mut self, tx: &mut Tx) {
        let was_shown = self.filter_list_shown();
        self.filter_menu_open = false;
        if was_shown {
            tx.focus("filter-trigger", tx.by_keys());
        }
    }

    fn filter_control_visible(&self) -> bool {
        !self.shows_workbench() && (!self.speaker_filter.is_all() || !self.speakers.is_empty())
    }

    fn filter_list_shown(&self) -> bool {
        self.screen == ActiveScreen::Workspace
            && self.filter_control_visible()
            && self.filter_menu_open
    }

    fn apply_effects(&mut self, effects: Vec<SessionEffect>) {
        for effect in effects {
            match effect {
                SessionEffect::SetSleepInhibit(on) => {
                    if on {
                        if self.sleep_guard.is_none() {
                            self.sleep_guard =
                                KeepAwakeGuard::system("umayado 文字起こし処理中").ok();
                        }
                    } else {
                        self.sleep_guard = None;
                    }
                }
                SessionEffect::SpawnWorker(job_id) => {
                    let leftover = self.replay_batch.finish();
                    self.ingest_events(leftover);
                    let (mode, journal) = match self.session.state().active_job() {
                        Some(job) => (
                            if job.spec.models.diarization.is_some() {
                                Mode::Diarized
                            } else {
                                Mode::Plain
                            },
                            match &job.spec.journal {
                                JournalPlace::Kept(path) => path.as_path().to_path_buf(),
                                JournalPlace::BesideOutput => {
                                    umayado::app::state_path(job.spec.output.as_path())
                                }
                            },
                        ),
                        None => (Mode::Plain, PathBuf::new()),
                    };
                    self.restart_transcript(mode);
                    let sink = self.action_sink();
                    self.host.spawn(job_id, journal, sink);
                }
                SessionEffect::SendCommand(command) => self.host.send(command),
                SessionEffect::ForceKillWorker => self.host.force_kill(),
                SessionEffect::DiscardJournal(_spec) => {
                    let result = if self.open_record.is_some() {
                        self.discard_current_record()
                    } else {
                        Ok(())
                    };
                    let effects = self.session.handle(UiAction::JournalDiscarded(result));
                    self.apply_effects(effects);
                }
            }
        }
    }

    fn discard_current_record(&mut self) -> Result<(), String> {
        let Some(id) = self.open_record.clone() else {
            return Ok(());
        };
        let result = self.records.delete(&id);
        if result.is_ok() {
            self.open_record = None;
            self.recording_missing = false;
            self.record_notice = None;
            self.selected = None;
            self.reached = SamplePos::ZERO;
            self.settled = SamplePos::ZERO;
            self.length = None;
            self.bump_shelf();
            self.setup_open = self.records.records().is_empty();
            self.sync_shelf_focus();
        }
        result
    }

    fn rescan_models(&mut self) {
        if self.demo_models {
            return;
        }
        let (scan, unusable) = scan_models(&self.models_folder);
        self.models_scan = scan;
        self.unusable_models = unusable;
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

    fn notice(&self) -> Option<(Notice, String)> {
        if let Some(banner) = self.session.banner() {
            return Some((Notice::Banner, banner.japanese().to_owned()));
        }
        if let SessionState::Failed { failure, .. } = self.session.state()
            && !self.failure_hidden
        {
            let mut message = match failure {
                Failure::Refused(reason) => reason.clone(),
                Failure::Crashed { code: Some(code) } => {
                    format!("処理が中断されました（終了コード {code}）。")
                }
                Failure::Crashed { code: None } => "処理が中断されました。".to_owned(),
            };
            if let Some(extra) = &self.record_notice {
                message.push('\n');
                message.push_str(extra);
            }
            if self.recording_missing {
                message.push_str("\n録音が見つかりません（移動か削除）。");
            }
            return Some((Notice::Failure, message));
        }
        if let Some(error) = self.records.error() {
            return Some((Notice::Library, error));
        }
        if self.records.unreadable_count() > 0 && !self.records.unreadable_hidden() {
            return Some((
                Notice::Unreadable,
                format!(
                    "読めない記録フォルダーが {} 件あります。",
                    self.records.unreadable_count()
                ),
            ));
        }
        if self.records.labels_rebuilt() {
            return Some((
                Notice::LabelsRebuilt,
                "ラベルファイルが壊れていたため、ラベルを作り直しました。以前の内容は保存しています。"
                    .to_owned(),
            ));
        }
        if let Some(error) = &self.record_notice {
            return Some((Notice::Record, error.clone()));
        }
        if let Some(error) = &self.persistent_settings_error {
            return Some((Notice::Settings, error.clone()));
        }
        if self.open_busy {
            return Some((Notice::Local, Banner::OpenBusy.japanese().to_owned()));
        }
        self.transient_error
            .as_ref()
            .map(|error| (Notice::Local, error.clone()))
    }

    fn dismiss(&mut self, notice: Notice) {
        match notice {
            Notice::Banner => self.dispatch(UiAction::DismissBanner),
            Notice::Failure => self.failure_hidden = true,
            Notice::Record => self.record_notice = None,
            Notice::Library => self.records.dismiss_error(),
            Notice::Unreadable => self.records.dismiss_unreadable(),
            Notice::LabelsRebuilt => self.records.dismiss_labels_rebuilt(),
            Notice::Settings => self.persistent_settings_error = None,
            Notice::Local => {
                self.transient_error = None;
                self.open_busy = false;
            }
        }
    }

    fn persist_settings(&mut self) {
        let Some(path) = self.settings_path.clone() else {
            return;
        };
        match settings_file::save(&path, &self.settings) {
            Ok(()) => {
                self.settings_write_failed = false;
                self.persistent_settings_error = None;
            }
            Err(error) => {
                if !self.settings_write_failed {
                    self.settings_write_failed = true;
                    self.persistent_settings_error =
                        Some(format!("設定を保存できませんでした: {error}"));
                }
            }
        }
    }

    fn start_from_panel(&mut self, tx: &mut Tx) {
        let _ = self.sync_output_name_from_edit();
        if self.output_name_error.is_some() || self.session.setup_input().is_none() {
            return;
        }
        let Some((selection, models)) = self.ready_selection() else {
            return;
        };
        self.remember_models(&models);
        self.dispatch(UiAction::SelectModels(selection));
        self.start_job();
        self.persist_settings();
        if matches!(self.session.state(), SessionState::Running(_)) {
            tx.focus("primary-action", true);
        }
    }

    fn start_job(&mut self) {
        if self.session.is_busy() || !self.records.usable() {
            return;
        }
        let Some(input) = self.session.setup_input().cloned() else {
            return;
        };
        let Some(output) = self.session.setup_output().cloned() else {
            return;
        };
        let Some((models, model_ids)) = self.ready_selection() else {
            return;
        };
        let now = Instant::now();
        let recording = input.as_path().to_string_lossy().into_owned();
        let output_text = output.as_path().to_string_lossy().into_owned();
        let reuse = self
            .open_record
            .clone()
            .filter(|id| self.is_reusable_failed(id));
        let id = match reuse {
            Some(id) => {
                let update = self.records.update_now(&id, |record| {
                    record.name = name_from_recording(&recording);
                    record.recording = recording.clone();
                    record.output = output_text.clone();
                    record.models = models.clone();
                    record.model_ids = model_ids.clone();
                    record.length = None;
                    record.status = RecordStatus::Interrupted {
                        reached: SamplePos::ZERO,
                        settled: SamplePos::ZERO,
                    };
                    record.last_viewed_row = None;
                    record.last_top_row = None;
                });
                match update {
                    Ok(_) => id,
                    Err(error) => {
                        self.transient_error = Some(error);
                        return;
                    }
                }
            }
            None => {
                if let Some(previous) = self.open_record.clone() {
                    self.save_last_viewed_row(Some(&previous));
                    self.open_record = None;
                    self.recording_missing = false;
                    self.record_notice = None;
                }
                let record = Record::new(
                    recording,
                    output_text,
                    models,
                    model_ids,
                    self.records.default_label(),
                    now_ms(),
                );
                match self.records.create(record) {
                    Ok(id) => id,
                    Err(error) => {
                        self.transient_error = Some(error);
                        return;
                    }
                }
            }
        };
        let Some(journal_path) = self.records.journal_path(&id) else {
            self.transient_error = Some("記録の保存先を開けません。".to_owned());
            return;
        };
        let journal = match JobPath::try_from(journal_path) {
            Ok(path) => path,
            Err(_) => {
                self.transient_error = Some("記録の保存先のパスを使えません。".to_owned());
                return;
            }
        };
        self.open_record = Some(id.clone());
        self.reached = SamplePos::ZERO;
        self.settled = SamplePos::ZERO;
        self.length = None;
        self.last_progress_save = Some(now);
        self.record_notice = None;
        self.recording_missing = false;
        self.setup_open = false;
        self.setup_back_record = None;
        self.focus_record = Some(id.clone());
        self.pending_scroll = None;
        self.bump_shelf();
        self.sync_shelf_focus();
        self.dispatch(UiAction::Start(JournalPlace::Kept(journal)));
    }

    pub(crate) fn open_record(&mut self, id: &RecordId) {
        if self.open_record.as_ref() == Some(id) {
            self.focus_record = Some(id.clone());
            return;
        }
        if self.session.is_busy() {
            self.open_busy = true;
            return;
        }
        self.open_busy = false;
        let record = match self.records.load(id) {
            Ok(record) => record,
            Err(error) => {
                self.transient_error = Some(error);
                return;
            }
        };
        let recording = record.recording.clone();
        let Some(journal_path) = self.records.journal_path(id) else {
            self.transient_error = Some("記録の保存先を開けません。".to_owned());
            return;
        };
        let journal = match JobPath::try_from(journal_path.clone()) {
            Ok(journal) => journal,
            Err(_) => {
                self.transient_error = Some("記録の保存先のパスを使えません。".to_owned());
                return;
            }
        };
        let journal_exists = self.records.journal_exists(id);
        let (facts, ending, damage) = match umayado::read_recognition(&journal_path) {
            Ok(recognised) => (recognised.facts, recognised.ending, None),
            Err(umayado::ReadError::Damaged(damaged)) => (
                damaged.read.facts,
                damaged.read.ending,
                Some(format!(
                    "書き起こし記録の一部が壊れています: {}",
                    damaged.reason
                )),
            ),
            Err(error) => (Vec::new(), None, Some(error.to_string())),
        };
        let mode = if record.models.diarization.is_some() {
            Mode::Diarized
        } else {
            Mode::Plain
        };
        let mut projection = TranscriptProjection::new(mode);
        projection.ingest(facts);
        let failed_without_journal =
            matches!(record.status, RecordStatus::Failed { .. }) && !journal_exists;
        if let RecordStatus::Interrupted { settled, .. } | RecordStatus::Failed { settled, .. } =
            &record.status
        {
            projection.ingest([Fact::TurnsSettled(SettledTurns {
                turns: Vec::new(),
                watermark: *settled,
            })]);
        }
        if self.open_record.as_ref() != Some(id)
            && let Some(previous) = self.open_record.clone()
        {
            self.save_last_viewed_row(Some(&previous));
        }
        let (reached, settled, length) = match &record.status {
            RecordStatus::Interrupted { reached, settled } => (
                *reached,
                *settled,
                record.length.or(ending.map(|ending| ending.length)),
            ),
            RecordStatus::Failed {
                reached, settled, ..
            } => (
                *reached,
                *settled,
                record.length.or(ending.map(|ending| ending.length)),
            ),
            RecordStatus::Done { length, .. } => {
                (*length, SamplePos::ZERO, record.length.or(Some(*length)))
            }
        };
        let mut eta = EtaEstimator::new();
        let progress = eta.update(
            0,
            Progress {
                decoded: reached,
                total: length,
                replayed: false,
            },
        );
        self.eta = eta;
        self.progress = progress;
        self.reached = reached;
        self.settled = settled;
        self.length = length;
        self.last_progress_save = Some(Instant::now());
        self.recording_missing = self.missing_for(id, &recording);
        self.set_listening_path(Some(PathBuf::from(&recording)));
        self.projection = projection;
        let has_row = |row: &RowKey| {
            self.projection
                .rows()
                .iter()
                .any(|candidate| candidate.id == *row)
        };
        self.selected = record.last_viewed_row.filter(|row| has_row(row));
        let top_row = record.last_top_row.filter(|row| has_row(row));
        self.pending_scroll = match top_row {
            Some(row) => Some(PendingScroll::Top(row)),
            None => record
                .last_viewed_row
                .filter(|row| has_row(row))
                .map(PendingScroll::Reveal),
        };
        self.pending_scroll_delay = u8::from(self.pending_scroll.is_some());
        self.visible = 0..0;
        self.rows_version = self.rows_version.wrapping_add(1);
        self.speaker_filter.clear();
        self.filter_menu_open = false;
        self.refresh_shown();
        self.failure_hidden = false;
        self.open_record = Some(id.clone());
        self.focus_record = Some(id.clone());
        self.setup_open = failed_without_journal;
        self.setup_back_record = failed_without_journal.then(|| id.clone());
        if failed_without_journal {
            self.flow.forget_records();
        }
        self.bump_shelf();
        let effects = self.session.handle(UiAction::OpenRecord {
            record: Box::new(record),
            journal,
            journal_exists,
        });
        self.apply_effects(effects);
        self.record_notice = damage;
        let _ = self.sync_setup_panel();
        self.set_screen(ActiveScreen::Workspace);
        self.sync_shelf_focus();
        self.request_presence_one(id, &recording);
    }

    #[cfg(test)]
    pub(crate) fn close_record(&mut self) {
        if self.session.is_busy() {
            return;
        }
        if let Some(id) = self.open_record.clone() {
            self.save_last_viewed_row(Some(&id));
        }
        self.dispatch(UiAction::Close);
        self.open_record = None;
        self.recording_missing = false;
        self.record_notice = None;
        self.selected = None;
        self.reached = SamplePos::ZERO;
        self.settled = SamplePos::ZERO;
        self.length = None;
        self.bump_shelf();
        self.sync_shelf_focus();
    }

    pub(crate) fn held_record(&self) -> Option<RecordId> {
        self.popup_menu.as_ref().map(|menu| match &menu.kind {
            PopupKind::Row { id } | PopupKind::Label { id } => id.clone(),
        })
    }

    pub(crate) fn record_archived(&self, id: &RecordId) -> bool {
        self.records
            .records()
            .iter()
            .find(|stored| &stored.id == id)
            .is_some_and(|stored| stored.record.archived)
    }

    pub(crate) fn record_running(&self, id: &RecordId) -> bool {
        self.shelf_running_id().as_ref() == Some(id)
    }

    fn set_undo_note(&mut self, message: &str, action: UndoAction) {
        self.undo_note = Some(UndoNote {
            message: message.to_owned(),
            action,
            deadline: Instant::now() + Duration::from_secs(8),
        });
    }

    fn open_popup(&mut self, menu: PopupMenuState, tx: &mut Tx) {
        self.record_filter_menu_open = false;
        self.filter_menu_open = false;
        self.flow.clear_pressed();
        self.popup_menu = Some(menu);
        tx.instant();
    }

    pub(crate) fn open_row_menu(&mut self, id: &RecordId, anchor: MenuAnchor, tx: &mut Tx) {
        if self.dialog.is_some() {
            return;
        }
        self.focus_record = Some(id.clone());
        self.list_focus_active = true;
        self.open_popup(
            PopupMenuState {
                kind: PopupKind::Row { id: id.clone() },
                anchor,
                opener: sidebar::record_widget_key(id),
            },
            tx,
        );
        tx.focus_when_shown("row-menu-open", true);
    }

    pub(crate) fn open_label_menu(
        &mut self,
        id: &RecordId,
        anchor: MenuAnchor,
        opener: String,
        tx: &mut Tx,
    ) {
        if self.dialog.is_some() {
            return;
        }
        self.focus_record = Some(id.clone());
        self.list_focus_active = true;
        self.open_popup(
            PopupMenuState {
                kind: PopupKind::Label { id: id.clone() },
                anchor,
                opener,
            },
            tx,
        );
        if let Some(current) = self
            .records
            .records()
            .iter()
            .find(|stored| &stored.id == id)
            .map(|stored| stored.record.label)
        {
            tx.focus_when_shown(format!("label-menu-{}", current.value()), true);
        }
    }

    pub(crate) fn switch_to_label_menu(&mut self, tx: &mut Tx) {
        let Some(menu) = self.popup_menu.take() else {
            return;
        };
        let id = match menu.kind {
            PopupKind::Row { id } | PopupKind::Label { id } => id,
        };
        self.popup_menu = Some(PopupMenuState {
            kind: PopupKind::Label { id: id.clone() },
            anchor: menu.anchor,
            opener: sidebar::record_widget_key(&id),
        });
        if let Some(current) = self
            .records
            .records()
            .iter()
            .find(|stored| stored.id == id)
            .map(|stored| stored.record.label)
        {
            tx.focus_when_shown(format!("label-menu-{}", current.value()), true);
        }
        tx.instant();
    }

    pub(crate) fn dismiss_popup_menu(&mut self, tx: &mut Tx) {
        let Some(menu) = self.popup_menu.take() else {
            return;
        };
        self.restore_menu_focus(&menu, tx);
        tx.instant();
    }

    fn restore_menu_focus(&mut self, menu: &PopupMenuState, tx: &mut Tx) {
        let id = match &menu.kind {
            PopupKind::Row { id } | PopupKind::Label { id } => id.clone(),
        };
        let shown = self.shelf_view_cached().shown.clone();
        if shown.contains(&id) {
            self.focus_record = Some(id.clone());
            self.list_focus_active = true;
            let key = sidebar::record_widget_key(&id);
            tx.focus(key.clone(), true);
            tx.scroll_into_view(key);
            return;
        }
        if menu.opener == "strip-label-button" || menu.opener == "record-filter-trigger" {
            tx.focus(menu.opener.clone(), true);
            return;
        }
        self.focus_record_list(tx);
    }

    fn focus_record_list(&mut self, tx: &mut Tx) {
        let shown = self.shelf_view_cached().shown.clone();
        if let Some(id) = self.focus_record.clone().filter(|id| shown.contains(id)) {
            self.list_focus_active = true;
            let key = sidebar::record_widget_key(&id);
            tx.focus(key.clone(), true);
            tx.scroll_into_view(key);
        }
    }

    pub(crate) fn menu_open_record(&mut self, id: &RecordId, tx: &mut Tx) {
        self.popup_menu = None;
        self.open_record(id);
        tx.instant();
    }

    pub(crate) fn menu_archive(&mut self, id: &RecordId, tx: &mut Tx) {
        self.popup_menu = None;
        if self.record_archived(id) {
            self.unarchive_record(id);
        } else {
            self.archive_record(id);
        }
        self.focus_record_list(tx);
        tx.instant();
    }

    pub(crate) fn menu_delete(&mut self, id: &RecordId, tx: &mut Tx) {
        self.popup_menu = None;
        self.open_delete_dialog(id, sidebar::record_widget_key(id), tx);
    }

    pub(crate) fn choose_record_label(&mut self, id: &RecordId, label: LabelId, tx: &mut Tx) {
        self.popup_menu = None;
        self.set_record_label(id, label);
        self.focus_record_list(tx);
        tx.instant();
    }

    pub(crate) fn archive_record(&mut self, id: &RecordId) {
        if self.record_running(id) {
            return;
        }
        match self.records.update_now(id, |record| record.archived = true) {
            Err(error) => self.transient_error = Some(error),
            Ok(_) => {
                self.bump_shelf();
                self.flow.invalidate_rest();
                self.sync_shelf_focus();
                self.set_undo_note(
                    "アーカイブしました",
                    UndoAction::Archive {
                        id: id.clone(),
                        archived: false,
                    },
                );
            }
        }
    }

    pub(crate) fn unarchive_record(&mut self, id: &RecordId) {
        match self
            .records
            .update_now(id, |record| record.archived = false)
        {
            Err(error) => self.transient_error = Some(error),
            Ok(_) => {
                self.bump_shelf();
                self.flow.invalidate_rest();
                self.sync_shelf_focus();
                self.set_undo_note(
                    "アーカイブから戻しました",
                    UndoAction::Archive {
                        id: id.clone(),
                        archived: true,
                    },
                );
            }
        }
    }

    pub(crate) fn apply_undo(&mut self, tx: &mut Tx) {
        let Some(note) = self.undo_note.take() else {
            return;
        };
        match note.action {
            UndoAction::Archive { id, archived } => {
                match self
                    .records
                    .update_now(&id, |record| record.archived = archived)
                {
                    Err(error) => self.transient_error = Some(error),
                    Ok(_) => {
                        self.bump_shelf();
                        self.flow.invalidate_rest();
                        self.sync_shelf_focus();
                        self.focus_record_list(tx);
                    }
                }
            }
            UndoAction::Label { id, previous } => {
                if self.records.labels().contains(&previous) {
                    match self
                        .records
                        .update_now(&id, |record| record.label = previous)
                    {
                        Err(error) => self.transient_error = Some(error),
                        Ok(_) => {
                            self.bump_shelf();
                            self.flow.invalidate_rest();
                            self.sync_shelf_focus();
                            self.focus_record_list(tx);
                        }
                    }
                }
            }
        }
        tx.instant();
    }

    pub(crate) fn set_record_label(&mut self, id: &RecordId, label: LabelId) {
        let old = self
            .records
            .records()
            .iter()
            .find(|stored| &stored.id == id)
            .map(|stored| stored.record.label);
        if old == Some(label) {
            return;
        }
        let was_visible = self.shelf_view_cached().shown.contains(id);
        let old_exists = old.is_some_and(|old| self.records.labels().contains(&old));
        let new_name = self.records.labels().name_of(&label).to_owned();
        match self.records.update_now(id, |record| record.label = label) {
            Err(error) => self.transient_error = Some(error),
            Ok(_) => {
                self.bump_shelf();
                self.flow.invalidate_rest();
                self.sync_shelf_focus();
                let still_visible = self.shelf_view_cached().shown.contains(id);
                if was_visible
                    && !still_visible
                    && let Some(previous) = old
                    && old_exists
                {
                    self.set_undo_note(
                        &format!("ラベルを「{new_name}」にしました"),
                        UndoAction::Label {
                            id: id.clone(),
                            previous,
                        },
                    );
                }
            }
        }
    }

    pub(crate) fn open_delete_dialog(&mut self, id: &RecordId, opener: String, tx: &mut Tx) {
        self.popup_menu = None;
        self.record_filter_menu_open = false;
        self.filter_menu_open = false;
        self.dialog = Some(DialogState {
            kind: DialogKind::Delete { id: id.clone() },
            opener: Some(opener),
        });
        tx.focus_when_shown("delete-cancel", true);
        tx.instant();
    }

    pub(crate) fn confirm_delete(&mut self, id: &RecordId, tx: &mut Tx) {
        self.dialog = None;
        self.label_edits.clear();
        self.label_add_edit.replace_text("");
        self.delete_record(id);
        self.focus_record_list(tx);
        tx.instant();
    }

    pub(crate) fn dismiss_dialog(&mut self, tx: &mut Tx) {
        let Some(dialog) = self.dialog.take() else {
            return;
        };
        self.label_edits.clear();
        self.label_add_edit.replace_text("");
        self.restore_dialog_focus(dialog.opener.as_deref(), tx);
        tx.instant();
    }

    pub(crate) fn dismiss_dialog_or_ask(&mut self, tx: &mut Tx) {
        if let Some(DialogState {
            kind: DialogKind::Labels(dialog),
            ..
        }) = self.dialog.as_mut()
        {
            if dialog.move_menu_open {
                dialog.move_menu_open = false;
                tx.focus_when_shown("label-move-target", true);
                tx.instant();
                return;
            }
            if let Some(id) = dialog.ask_delete.take() {
                dialog.move_to = None;
                tx.focus_when_shown(label_delete_key(id), true);
                tx.instant();
                return;
            }
        }
        self.dismiss_dialog(tx);
    }

    fn restore_dialog_focus(&mut self, opener: Option<&str>, tx: &mut Tx) {
        if let Some(opener) = opener {
            if opener == "record-filter-trigger" || opener == "strip-label-button" {
                tx.focus_when_shown(opener, true);
                return;
            }
            if let Some(id) = opener
                .strip_prefix("record-")
                .and_then(|text| RecordId::parse(text).ok())
            {
                let shown = self.shelf_view_cached().shown.clone();
                if shown.contains(&id) {
                    self.focus_record = Some(id.clone());
                    self.list_focus_active = true;
                    let key = sidebar::record_widget_key(&id);
                    tx.focus(key.clone(), true);
                    tx.scroll_into_view(key);
                    return;
                }
            }
        }
        self.focus_record_list(tx);
    }

    pub(crate) fn open_label_dialog(&mut self, opener: Option<String>, tx: &mut Tx) {
        self.popup_menu = None;
        self.record_filter_menu_open = false;
        self.filter_menu_open = false;
        self.label_edits.clear();
        for label in self.records.labels().entries() {
            self.label_edits
                .push((label.id, TextEdit::new(label.name.clone())));
        }
        self.label_add_edit = TextEdit::new("");
        let first = self
            .records
            .labels()
            .entries()
            .first()
            .map(|label| label_input_key(label.id))
            .unwrap_or_else(|| "label-add".to_owned());
        self.dialog = Some(DialogState {
            kind: DialogKind::Labels(LabelDialogState {
                error: None,
                ask_delete: None,
                move_to: None,
                move_menu_open: false,
            }),
            opener,
        });
        tx.focus_when_shown(first, true);
        tx.instant();
    }

    pub(crate) fn label_edit(&self, id: LabelId) -> Option<&TextEdit> {
        self.label_edits
            .iter()
            .find(|(label, _)| *label == id)
            .map(|(_, edit)| edit)
    }

    pub(crate) fn label_edit_mut(&mut self, id: LabelId) -> &mut TextEdit {
        if let Some(index) = self.label_edits.iter().position(|(label, _)| *label == id) {
            return &mut self.label_edits[index].1;
        }
        let name = self.records.labels().name_of(&id).to_owned();
        self.label_edits.push((id, TextEdit::new(name)));
        let index = self.label_edits.len().saturating_sub(1);
        &mut self.label_edits[index].1
    }

    fn set_label_dialog_error(&mut self, target: LabelErrorTarget, message: String) {
        if let Some(DialogState {
            kind: DialogKind::Labels(dialog),
            ..
        }) = self.dialog.as_mut()
        {
            dialog.error = Some(LabelDialogError { target, message });
        }
    }

    fn clear_label_dialog_error(&mut self, target: LabelErrorTarget) {
        if let Some(DialogState {
            kind: DialogKind::Labels(dialog),
            ..
        }) = self.dialog.as_mut()
            && dialog
                .error
                .as_ref()
                .is_some_and(|error| error.target == target)
        {
            dialog.error = None;
        }
    }

    pub(crate) fn commit_label_rename(&mut self, id: LabelId) {
        if !matches!(
            self.dialog.as_ref().map(|dialog| &dialog.kind),
            Some(DialogKind::Labels(_))
        ) {
            return;
        }
        let Some(text) = self
            .label_edits
            .iter()
            .find(|(label, _)| *label == id)
            .map(|(_, edit)| edit.text.clone())
        else {
            return;
        };
        let mut labels = self.records.labels().clone();
        let old_name = labels.name_of(&id).to_owned();
        if let Err(error) = labels.rename(&id, &text) {
            self.set_label_dialog_error(LabelErrorTarget::Label(id), error.japanese().to_owned());
            return;
        }
        let trimmed = text.trim().to_owned();
        if old_name == trimmed {
            self.clear_label_dialog_error(LabelErrorTarget::Label(id));
            if let Some((_, edit)) = self.label_edits.iter_mut().find(|(label, _)| *label == id)
                && edit.text != trimmed
            {
                edit.replace_text(trimmed);
            }
            return;
        }
        match self.records.rename_label(&id, &text) {
            Err(error) => self.set_label_dialog_error(LabelErrorTarget::Label(id), error),
            Ok(_) => {
                self.clear_label_dialog_error(LabelErrorTarget::Label(id));
                if let Some((_, edit)) = self.label_edits.iter_mut().find(|(label, _)| *label == id)
                    && edit.text != trimmed
                {
                    edit.replace_text(trimmed);
                }
                self.bump_shelf();
                self.flow.invalidate_rest();
                self.sync_shelf_focus();
            }
        }
    }

    pub(crate) fn commit_label_add(&mut self, tx: &mut Tx) {
        let text = self.label_add_edit.text.clone();
        let mut labels = self.records.labels().clone();
        match labels.add(&text) {
            Err(error) => {
                self.set_label_dialog_error(LabelErrorTarget::Add, error.japanese().to_owned());
            }
            Ok(_) => match self.records.add_label(&text) {
                Err(error) => self.set_label_dialog_error(LabelErrorTarget::Add, error),
                Ok((id, _)) => {
                    self.clear_label_dialog_error(LabelErrorTarget::Add);
                    self.label_add_edit.replace_text("");
                    self.label_edits
                        .push((id, TextEdit::new(text.trim().to_owned())));
                    self.bump_shelf();
                    self.flow.invalidate_rest();
                    tx.focus_when_shown("label-add", true);
                }
            },
        }
        tx.instant();
    }

    pub(crate) fn label_rename_key(&mut self, id: LabelId, ev: &KeyEvent, tx: &mut Tx) -> bool {
        let composing = self
            .label_edits
            .iter()
            .find(|(label, _)| *label == id)
            .is_some_and(|(_, edit)| edit.is_composing());
        if composing {
            return true;
        }
        if ev.mods.cmd || ev.mods.ctrl || ev.mods.alt || ev.mods.logo {
            return false;
        }
        match &ev.key {
            Key::Enter => {
                self.commit_label_rename(id);
                tx.instant();
                true
            }
            Key::Escape => {
                self.dismiss_dialog_or_ask(tx);
                true
            }
            _ => false,
        }
    }

    pub(crate) fn label_add_key(&mut self, ev: &KeyEvent, tx: &mut Tx) -> bool {
        if self.label_add_edit.is_composing() {
            return true;
        }
        if ev.mods.cmd || ev.mods.ctrl || ev.mods.alt || ev.mods.logo {
            return false;
        }
        match &ev.key {
            Key::Enter => {
                self.commit_label_add(tx);
                true
            }
            Key::Escape => {
                self.dismiss_dialog_or_ask(tx);
                true
            }
            _ => false,
        }
    }

    pub(crate) fn label_rename_blurred(&mut self, id: LabelId, tx: &mut Tx) {
        let composing = self
            .label_edits
            .iter()
            .find(|(label, _)| *label == id)
            .is_some_and(|(_, edit)| edit.is_composing());
        if !composing {
            self.commit_label_rename(id);
            tx.instant();
        }
    }

    pub(crate) fn move_label_in_dialog(&mut self, id: LabelId, delta: i32, tx: &mut Tx) {
        let labels = self.records.labels();
        let Some(index) = labels.entries().iter().position(|label| label.id == id) else {
            return;
        };
        let Some(target) = usize::try_from(index as i32 + delta).ok() else {
            return;
        };
        if target >= labels.len() {
            return;
        }
        match self.records.move_label(&id, target) {
            Err(error) => self.transient_error = Some(error),
            Ok(_) => {
                self.bump_shelf();
                self.flow.invalidate_rest();
                self.sync_shelf_focus();
            }
        }
        tx.instant();
    }

    pub(crate) fn label_delete_pressed(&mut self, id: LabelId, tx: &mut Tx) {
        let labels = self.records.labels().clone();
        if labels.len() <= 1 {
            return;
        }
        let count = self
            .records
            .records()
            .iter()
            .filter(|stored| stored.record.label == id)
            .count();
        let Some(to) = labels
            .entries()
            .iter()
            .find(|label| label.id != id)
            .map(|label| label.id)
        else {
            return;
        };
        if count == 0 {
            self.finish_remove_label(id, to, tx);
            return;
        }
        if let Some(DialogState {
            kind: DialogKind::Labels(dialog),
            ..
        }) = self.dialog.as_mut()
        {
            dialog.ask_delete = Some(id);
            dialog.move_to = Some(to);
            dialog.move_menu_open = false;
        }
        tx.focus_when_shown("label-move-target", true);
        tx.instant();
    }

    pub(crate) fn label_delete_cancelled(&mut self, tx: &mut Tx) {
        let mut focus = None;
        if let Some(DialogState {
            kind: DialogKind::Labels(dialog),
            ..
        }) = self.dialog.as_mut()
            && let Some(id) = dialog.ask_delete.take()
        {
            dialog.move_to = None;
            dialog.move_menu_open = false;
            focus = Some(id);
        }
        if let Some(id) = focus {
            tx.focus_when_shown(label_delete_key(id), true);
        }
        tx.instant();
    }

    pub(crate) fn label_move_menu_toggled(&mut self, tx: &mut Tx) {
        let open = if let Some(DialogState {
            kind: DialogKind::Labels(dialog),
            ..
        }) = self.dialog.as_mut()
        {
            dialog.move_menu_open = !dialog.move_menu_open;
            dialog.move_menu_open
        } else {
            false
        };
        if !open {
            tx.focus_when_shown("label-move-target", true);
        } else if let Some(DialogState {
            kind: DialogKind::Labels(dialog),
            ..
        }) = self.dialog.as_ref()
            && let Some(to) = dialog.move_to
        {
            tx.focus_when_shown(format!("label-move-choice-{}", to.value()), true);
        }
        tx.instant();
    }

    pub(crate) fn label_move_target_chosen(&mut self, id: LabelId, tx: &mut Tx) {
        if let Some(DialogState {
            kind: DialogKind::Labels(dialog),
            ..
        }) = self.dialog.as_mut()
        {
            dialog.move_to = Some(id);
            dialog.move_menu_open = false;
        }
        tx.focus_when_shown("label-move-target", true);
        tx.instant();
    }

    pub(crate) fn label_delete_confirmed(&mut self, tx: &mut Tx) {
        let Some(DialogState {
            kind: DialogKind::Labels(dialog),
            ..
        }) = self.dialog.as_ref()
        else {
            return;
        };
        let (Some(id), Some(to)) = (dialog.ask_delete, dialog.move_to) else {
            return;
        };
        self.finish_remove_label(id, to, tx);
    }

    fn finish_remove_label(&mut self, id: LabelId, to: LabelId, tx: &mut Tx) {
        let mut labels = self.records.labels().clone();
        if let Err(error) = labels.remove(&id, &to) {
            self.set_label_dialog_error(LabelErrorTarget::Label(id), error.japanese().to_owned());
            tx.instant();
            return;
        }
        match self.records.remove_label(&id, &to) {
            Err(error) => {
                self.set_label_dialog_error(LabelErrorTarget::Label(id), error);
            }
            Ok(_) => {
                self.shelf.filter.labels.remove(&id);
                self.label_edits.retain(|(label, _)| *label != id);
                if self
                    .undo_note
                    .as_ref()
                    .is_some_and(|note| note.action.previous_label() == Some(id))
                {
                    self.undo_note = None;
                }
                if let Some(DialogState {
                    kind: DialogKind::Labels(dialog),
                    ..
                }) = self.dialog.as_mut()
                {
                    dialog.ask_delete = None;
                    dialog.move_to = None;
                    dialog.move_menu_open = false;
                    if dialog
                        .error
                        .as_ref()
                        .is_some_and(|error| error.target == LabelErrorTarget::Label(id))
                    {
                        dialog.error = None;
                    }
                }
                self.bump_shelf();
                self.flow.invalidate_rest();
                self.sync_shelf_focus();
                let focus = self
                    .records
                    .labels()
                    .entries()
                    .first()
                    .map(|label| label_input_key(label.id))
                    .unwrap_or_else(|| "label-add".to_owned());
                tx.focus_when_shown(focus, true);
            }
        }
        tx.instant();
    }

    #[cfg(test)]
    pub(crate) fn add_label(&mut self, name: &str) -> Result<LabelId, String> {
        let result = self.records.add_label(name).map(|(id, _)| id);
        if let Err(error) = &result {
            self.transient_error = Some(error.clone());
        } else {
            self.bump_shelf();
        }
        result
    }

    #[cfg(test)]
    pub(crate) fn rename_label(&mut self, id: &LabelId, name: &str) -> Result<(), String> {
        let result = self.records.rename_label(id, name).map(|_| ());
        if let Err(error) = &result {
            self.transient_error = Some(error.clone());
        } else {
            self.bump_shelf();
        }
        result
    }

    #[cfg(test)]
    pub(crate) fn move_label(&mut self, id: &LabelId, to: usize) -> Result<(), String> {
        let result = self.records.move_label(id, to).map(|_| ());
        if let Err(error) = &result {
            self.transient_error = Some(error.clone());
        } else {
            self.bump_shelf();
        }
        result
    }

    #[cfg(test)]
    pub(crate) fn remove_label(&mut self, id: &LabelId, to: &LabelId) -> Result<(), String> {
        let result = self.records.remove_label(id, to).map(|_| ());
        if let Err(error) = &result {
            self.transient_error = Some(error.clone());
        } else {
            self.shelf.filter.labels.remove(id);
            self.bump_shelf();
            self.sync_shelf_focus();
        }
        result
    }

    pub(crate) fn delete_record(&mut self, id: &RecordId) {
        if self.open_record.as_ref() == Some(id) && self.session.state().active_job().is_some() {
            self.transient_error = Some("処理中の記録は削除できません。".to_owned());
            return;
        }
        let was_open = self.open_record.as_ref() == Some(id);
        let result = self.records.delete(id);
        if let Err(error) = result {
            self.transient_error = Some(error);
            return;
        }
        if self
            .undo_note
            .as_ref()
            .is_some_and(|note| note.action.record_id() == id)
        {
            self.undo_note = None;
        }
        if was_open {
            self.dispatch(UiAction::Close);
            self.open_record = None;
            self.recording_missing = false;
            self.record_notice = None;
            self.selected = None;
            self.reached = SamplePos::ZERO;
            self.settled = SamplePos::ZERO;
            self.length = None;
        }
        self.flow.forget(&sidebar::record_widget_key(id));
        self.bump_shelf();
        self.sync_shelf_focus();
    }

    pub(crate) fn relink_record(&mut self, id: &RecordId, path: PathBuf) {
        if self.open_record.as_ref() == Some(id) && self.session.state().active_job().is_some() {
            self.transient_error = Some("処理中の記録の録音は変更できません。".to_owned());
            return;
        }
        let path = match JobPath::try_from(path) {
            Ok(path) => path,
            Err(_) => {
                self.transient_error = Some(Banner::PathNotUnicode.japanese().to_owned());
                return;
            }
        };
        let recording = path.as_path().to_string_lossy().into_owned();
        let updated = match self
            .records
            .update_now(id, |record| record.recording = recording.clone())
        {
            Ok(updated) => updated,
            Err(error) => {
                self.transient_error = Some(error);
                return;
            }
        };
        if self.open_record.as_ref() != Some(id) {
            return;
        }
        let actual = path.as_path().to_path_buf();
        self.recording_missing = false;
        self.request_presence_one(id, &recording);
        self.bump_shelf();
        self.set_listening_path(Some(actual));
        let Some(journal_path) = self.records.journal_path(id) else {
            return;
        };
        let Ok(journal) = JobPath::try_from(journal_path) else {
            return;
        };
        let journal_exists = self.records.journal_exists(id);
        let effects = self.session.handle(UiAction::OpenRecord {
            record: Box::new(updated),
            journal,
            journal_exists,
        });
        self.apply_effects(effects);
        let _ = self.sync_setup_panel();
    }

    pub(crate) fn relink_open_record(&mut self, path: PathBuf) {
        let Some(id) = self.open_record.clone() else {
            return;
        };
        self.relink_record(&id, path);
    }

    pub(crate) fn save_last_viewed_row(&mut self, id: Option<&RecordId>) {
        let Some(id) = id else {
            return;
        };
        let top = self.topmost_visible_row();
        let selected_visible = self
            .selected
            .is_some_and(|selected| self.row_is_visible(selected));
        let top = if self.visible.is_empty() || selected_visible {
            None
        } else {
            top
        };
        self.records.enqueue(
            id.clone(),
            RecordEdit::LastView {
                selected: self.selected,
                top,
            },
        );
    }

    fn row_is_visible(&self, row: RowKey) -> bool {
        if self.visible.is_empty() {
            return false;
        }
        let rows = self.projection.rows();
        let Some(shown_index) = self.shown.iter().position(|&row_index| {
            rows.get(row_index)
                .is_some_and(|candidate| candidate.id == row)
        }) else {
            return false;
        };
        self.visible.contains(&shown_index)
    }

    fn topmost_visible_row(&self) -> Option<RowKey> {
        let index = self.visible.start;
        let rows = self.projection.rows();
        let shown_index = *self.shown.get(index)?;
        rows.get(shown_index).map(|row| row.id)
    }

    pub(crate) fn on_window_close(&mut self) {
        if self.closed {
            return;
        }
        self.closed = true;
        if self.session.state().active_job().is_some() {
            self.save_progress_now(Instant::now());
        }
        let id = self.open_record.clone();
        self.save_last_viewed_row(id.as_ref());
        self.records.finish();
    }

    #[cfg(test)]
    pub(crate) fn flush_records(&mut self) {
        self.records.flush();
    }

    pub(crate) fn with_shelf_data<R>(&self, f: impl FnOnce(&ShelfData<'_>) -> R) -> R {
        let entries: Vec<ShelfRecord<'_>> = self
            .records
            .records()
            .iter()
            .map(|stored| ShelfRecord {
                id: &stored.id,
                record: &stored.record,
                edited_local: umayado::app::local_time(stored.record.edited),
                recording_missing: self.missing_for(&stored.id, &stored.record.recording),
            })
            .collect();
        let percent = self.shelf_percent();
        let running = self.shelf_running_id().map(|id| Running::new(id, percent));
        let now = self.shelf_now();
        let data = ShelfData {
            records: &entries,
            labels: self.records.labels(),
            open: self.open_record.as_ref(),
            running: running.as_ref(),
            now,
        };
        f(&data)
    }

    #[cfg(test)]
    pub(crate) fn shelf_view(&self, shelf: &Shelf) -> ShelfView {
        self.with_shelf_data(|data| shelf.view(data))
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

    fn set_jk_direction(&mut self, direction: JkDirection) {
        if self.settings.jk_direction != direction {
            self.settings.jk_direction = direction;
            self.persist_settings();
        }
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
        if self.shown.is_empty() {
            return;
        }
        self.following.stop();
        let rows = self.projection.rows();
        let last = self.shown.len().saturating_sub(1);
        let current = self.selected.and_then(|id| {
            self.shown
                .iter()
                .position(|&row_index| rows.get(row_index).is_some_and(|row| row.id == id))
        });
        let next = match current {
            Some(index) => {
                let moved = index as i64 + i64::from(delta);
                usize::try_from(moved.clamp(0, last as i64)).unwrap_or(0)
            }
            None => self.visible.start.min(last),
        };
        let id = rows[self.shown[next]].id;
        self.selected = Some(id);
        tx.scroll_into_view(row_widget_key(id));
    }

    fn shows_workbench(&self) -> bool {
        self.setup_open
    }

    #[cfg(test)]
    fn start_ready(&self) -> bool {
        let installed = self.installed_models();
        let plan = self.settings.job.settle(&installed);
        self.can_start(self.session.setup_input().is_some(), &plan)
    }

    fn can_start(&self, has_input: bool, plan: &ModelPlan) -> bool {
        has_input
            && self.records.usable()
            && self.output_name_error.is_none()
            && matches!(plan, ModelPlan::Ready(_))
    }

    fn leave_settings(&mut self, _tx: &mut Tx) {
        self.set_screen(ActiveScreen::Workspace);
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
            playing: self.listening.is_playing(),
            heard_said: self.heard.map(|heard| heard.said),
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
        self.set_screen(ActiveScreen::Workspace);
        self.drag_hover = false;
    }

    pub(crate) fn set_screen(&mut self, screen: ActiveScreen) {
        if screen != ActiveScreen::Workspace {
            self.filter_menu_open = false;
            self.record_filter_menu_open = false;
            self.flow.forget_records();
        }
        self.screen = screen;
    }

    pub(crate) fn set_drag_hover(&mut self, hover: bool) {
        self.drag_hover = hover;
    }

    pub(crate) fn add_speaker_turns_for_capture(&mut self, speakers: &[usize]) {
        let Some(base) = self.projection.rows().last().map(|row| row.span.end()) else {
            return;
        };
        let mut facts = Vec::new();
        let mut turns = Vec::new();
        for (index, &speaker) in speakers.iter().enumerate() {
            let start = base.index() + (index as u64 + 1) * 32_000;
            let Some(span) = Span::new(SamplePos::new(start), SamplePos::new(start + 16_000))
            else {
                continue;
            };
            let Ok(speaker) = u32::try_from(speaker) else {
                continue;
            };
            facts.push(Fact::RegionHeard(
                umayado_ui_model::projection::HeardRegion {
                    span,
                    heard: umayado_core::speakers::Recognition::from(format!(
                        "追加の発話{}",
                        index + 1
                    )),
                },
            ));
            turns.push(umayado_core::speakers::Turn { span, speaker });
        }
        let Some(last) = turns.last() else {
            return;
        };
        let watermark = last.span.end();
        facts.push(Fact::TurnsSettled(
            umayado_ui_model::projection::SettledTurns { turns, watermark },
        ));
        self.projection.ingest(facts);
        self.refresh_shown();
        self.rows_version = self.rows_version.wrapping_add(1);
    }

    pub(crate) fn set_output_name_for_capture(&mut self, text: &str) {
        self.output_name_edit.replace_text(text);
        let _ = self.sync_output_name_from_edit();
    }

    fn set_output_for_capture(&mut self, path: PathBuf) {
        let _ = self.session.handle(UiAction::SetOutput(path));
        if let Some(output) = self.session.setup_output() {
            let name = display_file_name(output.as_path());
            self.set_output_name(name);
            self.output_name_error = None;
        }
    }

    pub(crate) fn prepare_demo_and_start(&mut self) {
        self.prepare_demo_inputs();
        let Some((selection, models)) = self.ready_selection() else {
            return;
        };
        self.remember_models(&models);
        self.dispatch(UiAction::SelectModels(selection));
        self.start_job();
    }

    pub(crate) fn load_completed_fixture(&mut self) {
        self.install_demo_models(demo_data::demo_catalog());
        let Some((selection, _)) = self.ready_selection() else {
            return;
        };
        let mut session = Session::new();
        let _ = session.handle(UiAction::SelectModels(selection));
        let _ = session.handle(UiAction::PickFile(demo_data::demo_input_path()));
        let _ = session.handle(fixture_start_action());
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
        self.projection = projection;
        self.progress = eta.snapshot();
        self.eta = eta;
        self.reset_fixture_state();
        self.setup_open = false;
        self.bump_shelf();
        self.sync_shelf_focus();
    }

    pub(crate) fn load_failed_fixture(&mut self) {
        self.install_demo_models(demo_data::demo_catalog());
        let Some((selection, _)) = self.ready_selection() else {
            return;
        };
        let mut session = Session::new();
        let _ = session.handle(UiAction::SelectModels(selection));
        let _ = session.handle(UiAction::PickFile(PathBuf::from("demo/refuse.m4a")));
        let _ = session.handle(fixture_start_action());
        let _ = session.handle(UiAction::WorkerEvent(WorkerEvent::Refused(
            "音声ファイルを開けませんでした（デモ）。".to_owned(),
        )));
        let _ = session.handle(UiAction::WorkerExited {
            code: Some(0),
            journal_exists: false,
        });
        self.session = session;
        self.projection = TranscriptProjection::new(Mode::Diarized);
        self.eta = EtaEstimator::new();
        self.progress = ProgressSnapshot::default();
        self.reset_fixture_state();
        self.setup_open = true;
    }

    pub(crate) fn load_setup_fixture(&mut self) {
        self.load_setup(demo_data::demo_catalog());
    }

    pub(crate) fn load_setup_ready_fixture(&mut self) {
        self.load_setup(demo_data::demo_catalog());
        self.set_output_for_capture(PathBuf::from(
            "D:\\録音\\2026-12\\2026-12-08_座談会_街の本屋.txt",
        ));
    }

    pub(crate) fn load_setup_many_models_fixture(&mut self) {
        self.load_setup(demo_data::demo_catalog_many());
    }

    pub(crate) fn load_missing_model_fixture(&mut self) {
        self.load_setup(demo_data::demo_catalog_missing_asr());
    }

    pub(crate) fn load_models_settings_fixture(&mut self) {
        self.demo_models = false;
        self.rescan_models();
        self.set_screen(ActiveScreen::Workspace);
        self.drag_hover = false;
    }

    pub(crate) fn set_unusable_models_for_capture(&mut self, unusable: Vec<(String, String)>) {
        self.install_demo_models(demo_data::demo_catalog());
        self.unusable_models = unusable;
    }

    fn load_setup(&mut self, catalog: demo_data::DemoCatalog) {
        self.install_demo_models(catalog);
        let mut session = Session::new();
        let _ = session.handle(UiAction::PickFile(demo_data::demo_input_path()));
        self.session = session;
        self.projection = TranscriptProjection::new(Mode::Diarized);
        self.eta = EtaEstimator::new();
        self.progress = ProgressSnapshot::default();
        self.reset_fixture_state();
        self.setup_open = true;
        self.panel_input = None;
        let _ = self.sync_setup_panel();
    }

    fn reset_fixture_state(&mut self) {
        self.replay_batch = ReplayBatch::default();
        self.rows_version = self.rows_version.wrapping_add(1);
        self.selected = None;
        self.visible = 0..0;
        self.filter_menu_open = false;
        self.speaker_filter.clear();
        self.refresh_shown();
        self.set_screen(ActiveScreen::Workspace);
        self.drag_hover = false;
        self.failure_hidden = false;
        self.transient_error = None;
        self.panel_input = None;
        self.restart_listening();
        let _ = self.sync_setup_panel();
    }

    pub(crate) fn capture_play_row(&mut self, shown_index: usize) {
        let Some(&row_index) = self.shown.get(shown_index) else {
            return;
        };
        let rows = self.projection.rows();
        let Some(row) = rows.get(row_index) else {
            return;
        };
        let (id, start) = (row.id, row.span.start());
        self.play_from_row(id, start);
    }

    pub(crate) fn capture_toggle_playback(&mut self) {
        self.request_playback(Intent::Toggle);
    }

    pub(crate) fn capture_seek_row(&mut self, shown_index: usize) {
        let Some(&row_index) = self.shown.get(shown_index) else {
            return;
        };
        let Some(row) = self.projection.rows().get(row_index) else {
            return;
        };
        let at = row.span.start().after(row.span.samples() * 3 / 5);
        if let Some(fake) = &self.fake_audio {
            let mut state = fake.borrow_mut();
            state.clock = seek_time(at, 0, ClockOffset(0));
            state.seeking = false;
        }
    }

    pub(crate) fn capture_select_row(&mut self, shown_index: usize) {
        let Some(&row_index) = self.shown.get(shown_index) else {
            return;
        };
        let Some(row) = self.projection.rows().get(row_index) else {
            return;
        };
        self.selected = Some(row.id);
    }

    pub(crate) fn capture_set_unplayable(&mut self, unplayable: Unplayable) {
        self.listening = Listening::new(Lead::MEASURED);
        let commands = self.listening.observe(Observed::Unplayable(unplayable));
        self.run_audio_commands(commands);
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

fn record_filter_label_key(label: LabelId) -> String {
    format!("record-filter-label-{}", label.value())
}

pub(crate) fn label_input_key(id: LabelId) -> String {
    format!("label-input-{}", id.value())
}

pub(crate) fn label_delete_key(id: LabelId) -> String {
    format!("label-delete-{}", id.value())
}

fn record_filter_state_key(state: RecordState) -> String {
    format!(
        "record-filter-state-{}",
        match state {
            RecordState::Running => "running",
            RecordState::Paused => "paused",
            RecordState::Failed => "failed",
            RecordState::Done => "done",
        }
    )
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

pub(crate) fn setup(s: &mut UiState, waker: rune::Waker) {
    s.waker = Some(waker);
}

pub(crate) fn on_close(s: &mut UiState, _tx: &mut Tx) {
    s.on_window_close();
}

pub(crate) fn view(s: &UiState, cx: &mut Cx<UiState>) -> El {
    let system_dark = cx.system_dark();
    let resolved = s.settings.view.theme.resolve(system_dark);
    s.flow.set_reduced_motion(cx.system_reduced_motion());
    cx.help_look(help_look(&resolved));
    let t = resolved.tokens;
    let metrics = LayoutMetrics::new(s.settings.view.preset, &s.settings.view.font);
    let window_size = cx.window_size();
    let main_width = if s.folded {
        window_size.0
    } else {
        window_size.0 - s.sidebar_width(window_size.0)
    };
    let body_width = body_width_px(
        s.settings.view.preset,
        &metrics,
        window_size.0,
        main_width,
        !s.folded,
    );
    s.heights.borrow_mut().prepare(
        s.projection.rows(),
        &s.shown,
        s.settings.view.preset,
        &metrics,
        body_width,
        !s.folded && main_width < 560.0,
    );

    let mut root = col().key("root").w_full().h_full().fill(color(t.bg_base));

    if s.shows_workbench() {
        root = root.child(workbench_screen_el(s, &resolved));
    } else {
        let mut body = row().key("app-body").w_full().grow(1.0).min_h(0.0);
        if !s.folded {
            body = body.child(sidebar::sidebar_el(s, &resolved, window_size.0));
        }
        let mut main = col()
            .key("main")
            .grow(1.0)
            .min_w(0.0)
            .h_full()
            .min_h(0.0)
            .child(sidebar::header_el(s, &resolved, main_width));
        if let Some(notice) = notice_strip_el(s, &resolved) {
            main = main.child(notice);
        } else if let Some(id) = &s.open_record {
            if let Some(strip) = sidebar::strip_row_el(s, &resolved, id, main_width) {
                main = main.child(strip);
            }
        } else if !s.projection.rows().is_empty() {
            main = main.child(strip_el(s, &resolved));
        }
        if s.open_record.is_some() || s.session.input().is_some() || !s.projection.rows().is_empty()
        {
            let central = transcript_el(s, &resolved, &metrics, main_width, !s.folded);
            main = main.child(central);
        } else {
            main = main.child(sidebar::blank_main_el(s, &resolved));
        }
        root = root.child(body.child(main));
        if s.drag_hover && s.screen == ActiveScreen::Workspace {
            root = root.child(
                el().key("drop-line")
                    .pin(Some(0.0), Some(0.0), Some(0.0), None)
                    .h(2.0)
                    .fill(color(t.accent_primary))
                    .a11y_hidden(),
            );
        }
        if s.screen == ActiveScreen::Workspace {
            root = root.child(sidebar::grip_el(s, &resolved, window_size.0));
        }
    }
    if s.filter_list_shown() {
        root = root
            .child(filter_scrim_el())
            .child(filter_panel_el(s, &resolved));
    }
    if s.record_filter_menu_shown() {
        root = root
            .child(sidebar::record_filter_scrim_el())
            .child(sidebar::record_filter_panel_el(s, &resolved));
    }
    if s.popup_menu.is_some() {
        root = root
            .child(sidebar::popup_scrim_el())
            .child(sidebar::popup_panel_el(s, &resolved));
    }
    if s.dialog.is_some() {
        root = root.child(sidebar::dialog_el(s, &resolved));
    }
    if let ActiveScreen::Settings(section) = s.screen {
        root = root.child(settings_screen_el(s, &resolved, section));
    }

    root.on_drop_files(|state: &mut UiState, files: &[PathBuf], tx: &mut Tx| {
        state.dismiss_filter_menu(tx);
        state.dispatch(UiAction::DropFiles(files.to_vec()));
    })
    .on_drop_hover(|state: &mut UiState, over: bool, _tx: &mut Tx| {
        state.drag_hover = over;
    })
    .on_window_focus(|state: &mut UiState, focused: bool, tx: &mut Tx| {
        if focused {
            state.request_presence_all();
            state.sync_presence();
            tx.instant();
        }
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

fn accent_button_with_padding(
    key: &str,
    label: &str,
    padding_x: f32,
    padding_y: f32,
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
        .px(padding_x)
        .py(padding_y)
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

fn open_dialog(state: &mut UiState, tx: &mut Tx) {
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
    state.file_dialog_open = true;
    tx.open_file(options, |state: &mut UiState, result, _tx: &mut Tx| {
        state.file_dialog_open = false;
        match result {
            Ok(Some(path)) => state.dispatch(UiAction::PickFile(path)),
            Ok(None) => {}
            Err(error) => {
                state.transient_error = Some(format!("ファイル選択を開けませんでした: {error}"));
            }
        }
    });
}

fn open_relink_dialog(state: &mut UiState, tx: &mut Tx) {
    let options = FileDialogOptions {
        title: "録音を選び直す".to_owned(),
        ..Default::default()
    }
    .filter(
        "音声ファイル",
        &[
            "wav", "mp3", "m4a", "mp4", "flac", "ogg", "oga", "opus", "aac", "mkv", "webm",
        ],
    );
    state.file_dialog_open = true;
    tx.open_file(options, |state: &mut UiState, result, _tx: &mut Tx| {
        state.file_dialog_open = false;
        match result {
            Ok(Some(path)) => state.relink_open_record(path),
            Ok(None) => {}
            Err(error) => {
                state.transient_error = Some(format!("ファイル選択を開けませんでした: {error}"));
            }
        }
    });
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

fn fixture_start_action() -> UiAction {
    UiAction::Start(JournalPlace::Kept(JobPath::from(
        "fixture/recognition.rsm".to_owned(),
    )))
}

fn state_spec(state: &SessionState) -> Option<&JobSpec> {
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

fn playback_notice(s: &UiState) -> Option<&'static str> {
    if s.recording_missing {
        return Some("録音が見つかりません（移動か削除）");
    }
    match s.listening.transport() {
        Transport::Unplayable(Unplayable::Missing) => Some("録音が見つかりません（移動か削除）"),
        Transport::Unplayable(Unplayable::Format) => {
            Some("この形式（Ogg/Opus）は再生できません。文字起こしはできます")
        }
        Transport::Unplayable(Unplayable::Failed(_)) => Some("録音を再生できませんでした"),
        _ => None,
    }
}

fn help_look(resolved: &ResolvedTheme) -> HelpLook {
    let t = resolved.tokens;
    HelpLook::system(matches!(resolved.polarity, Polarity::Dark))
        .fill(color(t.bg_elevated))
        .ink(color(t.ink_primary))
        .ring(1.0, color(t.border_strong))
        .radius(4.0)
        .padding(7.0, 4.0)
        .font(TextStyle::new(12.0, 500.0).lh(16.0))
        .max_width(None)
}

fn filter_label(s: &UiState) -> String {
    let picked: Vec<usize> = s.speaker_filter.selected().collect();
    match picked.as_slice() {
        [] => "全員".to_owned(),
        [speaker] => format!("話者{speaker}"),
        [first, second] => format!("話者{first}, 話者{second}"),
        [first, second, ..] => format!("話者{first}, 話者{second}, 他"),
    }
}

fn filter_full_label(s: &UiState) -> String {
    let picked: Vec<usize> = s.speaker_filter.selected().collect();
    if picked.is_empty() {
        return "全員".to_owned();
    }
    picked
        .iter()
        .map(|speaker| format!("話者{speaker}"))
        .collect::<Vec<_>>()
        .join(", ")
}

fn filter_option_el(
    key: &str,
    label: &str,
    checked: bool,
    autofocus: bool,
    t: &SemanticTokens,
    resolved: &ResolvedTheme,
) -> El {
    let base = if checked {
        t.accent_surface
    } else {
        t.bg_elevated
    };
    let hover = if checked {
        t.accent_surface
    } else {
        resolved.flat(t.bg_elevated, Interaction::Hover).fill
    };
    let press = if checked {
        t.accent_surface
    } else {
        resolved.flat(t.bg_elevated, Interaction::Active).fill
    };
    let check = if checked { "✓" } else { "" };
    let mut option = el()
        .key(key)
        .role("option")
        .label(label.to_owned())
        .checked(checked)
        .focusable(true)
        .cursor(Cursor::Pointer)
        .w_full()
        .px(8.0)
        .py(5.0)
        .radius(3.0)
        .gap(8.0)
        .items_center()
        .fill(color(base))
        .hover_fill(color(hover))
        .press_fill(color(press))
        .focus_ring(2.0, -2.0, color(t.focus_ring))
        .child(
            text(check)
                .font(TextStyle::new(12.5, 600.0))
                .color(color(t.ink_primary))
                .w(14.0)
                .a11y_hidden(),
        )
        .child(
            text(label.to_owned())
                .font(TextStyle::new(12.5, if checked { 600.0 } else { 400.0 }))
                .color(color(t.ink_primary))
                .grow(1.0)
                .min_w(0.0)
                .truncate()
                .a11y_hidden(),
        );
    if autofocus {
        option = option.autofocus();
    }
    option
}

fn filter_scrim_el() -> El {
    el().key("filter-scrim")
        .role("none")
        .absolute(0.0, 0.0)
        .w_full()
        .h_full()
        .anchored_backdrop("filter-trigger")
        .on_press(|state: &mut UiState, tx: &mut Tx| state.dismiss_filter_menu(tx))
        .on_secondary_press_local(|state: &mut UiState, _event, tx: &mut Tx| {
            state.dismiss_filter_menu(tx);
        })
}

fn filter_panel_el(s: &UiState, resolved: &ResolvedTheme) -> El {
    let t = resolved.tokens;
    let speakers = &s.speakers;
    let mut options = col()
        .key("filter-options")
        .w_full()
        .max_h(FILTER_LIST_MAX_HEIGHT)
        .min_h(0.0)
        .shrink()
        .gap(1.0)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .child(
            filter_option_el(
                "filter-option-all",
                "全員",
                s.speaker_filter.is_all(),
                true,
                &t,
                resolved,
            )
            .on_press(|state: &mut UiState| state.clear_speaker_filter()),
        );
    for &speaker in speakers {
        let selected =
            !s.speaker_filter.is_all() && s.speaker_filter.admits(&RowSpeaker::Single(speaker));
        options = options.child(
            filter_option_el(
                &format!("filter-option-speaker-{speaker}"),
                &format!("話者{speaker}"),
                selected,
                false,
                &t,
                resolved,
            )
            .on_press(move |state: &mut UiState| state.toggle_speaker(speaker)),
        );
    }
    col()
        .key("filter-list")
        .role("listbox")
        .label("話者で絞り込み")
        .multiselectable(true)
        .focus_group()
        .on_focus_within_change(|state: &mut UiState, within, _tx: &mut Tx| {
            if !within && state.filter_list_shown() {
                state.filter_menu_open = false;
            }
        })
        .on_key(|state: &mut UiState, ev: &KeyEvent, tx: &mut Tx| {
            if matches!(ev.key, Key::Tab)
                && !(ev.mods.cmd || ev.mods.ctrl || ev.mods.alt || ev.mods.logo)
            {
                state.dismiss_filter_menu(tx);
                return true;
            }
            false
        })
        .w(FILTER_PANEL_WIDTH)
        .padding(4.0)
        .radius(4.0)
        .fill(color(t.bg_elevated))
        .border(1.0, color(t.border_strong))
        .focus_return("filter-trigger")
        .on_escape(|state: &mut UiState, tx: &mut Tx| {
            state.dismiss_filter_menu(tx);
        })
        .anchored_fit("filter-trigger", Side::Bottom, Align::Start, 8.0)
        .anchored_round()
        .child(options)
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

fn notice_strip_el(s: &UiState, resolved: &ResolvedTheme) -> Option<El> {
    let t = resolved.tokens;
    let (notice, message) = s.notice()?;
    let mut actions = Vec::new();
    if notice == Notice::Failure {
        if s.session.state().resumable_job().is_some() && !s.recording_missing {
            let resume = danger_strip_action("failure-resume", "再開", &t)
                .on_press(|state: &mut UiState| state.dispatch(UiAction::Resume));
            actions.push(resume);
        }
        if s.session.state().resumable_job().is_some() {
            let setup = danger_strip_action("failure-setup-again", "設定し直す", &t)
                .on_press(|state: &mut UiState| state.dispatch(UiAction::SetupAgain));
            actions.push(setup);
        }
    }
    let close = danger_strip_action("notice-dismiss", "閉じる", &t)
        .on_press(move |state: &mut UiState| state.dismiss(notice));
    actions.push(close);
    Some(danger_strip("strip-notice", &message, &t, actions))
}

fn strip_el(s: &UiState, resolved: &ResolvedTheme) -> El {
    if let Some(notice) = notice_strip_el(s, resolved) {
        return notice;
    }
    let t = resolved.tokens;
    let total = s.projection.rows().len();
    let row_count = if s.speaker_filter.is_all() {
        format!("{total} 行")
    } else {
        format!("{} / {total} 行", s.shown.len())
    };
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
                eta.unwrap_or_else(|| "残り時間を計算中".to_owned()),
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
    strip
        .child(
            text(row_count)
                .key("row-count")
                .font(TextStyle::new(12.0, 500.0).mono())
                .color(color(t.ink_secondary)),
        )
        .child(
            state_spec(s.session.state())
                .map(|spec| short_choice(&spec.models.asr))
                .map(|model| {
                    text(model)
                        .key("job-model")
                        .font(TextStyle::new(12.0, 400.0).mono())
                        .color(color(t.ink_secondary))
                })
                .unwrap_or_else(spacer),
        )
}

fn transcript_el(
    s: &UiState,
    resolved: &ResolvedTheme,
    metrics: &LayoutMetrics,
    main_width: f32,
    list_shown: bool,
) -> El {
    let t = resolved.tokens;
    let stack = list_shown && main_width < 560.0;
    if s.shown.is_empty() && !s.speaker_filter.is_all() {
        return el()
            .key("list-pane")
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .fill(color(t.bg_base))
            .child(
                col().w_full().px(18.0).py(16.0).child(
                    text("選んだ話者の行はまだありません")
                        .key("filter-empty")
                        .font(text_style(CONTROL_FONT))
                        .color(color(t.ink_secondary))
                        .wrap(),
                ),
            );
    }
    let ctx = RowBuildCtx {
        preset: s.settings.view.preset,
        metrics: metrics.clone(),
        font: s.settings.view.font.clone(),
        resolved: *resolved,
        playing: s.listening.is_playing(),
        heard: s.heard,
        stack,
        tight: list_shown && main_width < 960.0,
    };
    let ctx_for_rows = ctx.clone();
    let count = s.shown.len();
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
                state
                    .shown
                    .get(index)
                    .and_then(|&row_index| state.projection.rows().get(row_index))
                    .map_or_else(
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
        })
        .on_mount(|state: &mut UiState, tx: &mut Tx| {
            if state.following.is_on() {
                tx.release_stick_bottom("transcript");
            }
        });

    let scroller = col()
        .key("transcript")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec::stick_bottom())
        .on_wheel(|state: &mut UiState, wheel, tx: &mut Tx| {
            // Mirrors Rune's shift_scroll_delta: Shift turns a wheel sideways only when it has
            // no horizontal part, and that leaves this list in place.
            let sideways = wheel.mods.shift
                && !wheel.mods.ctrl
                && wheel.dx == 0.0
                && (cfg!(not(target_os = "macos")) || !wheel.precise);
            if wheel.dy != 0.0 && !sideways {
                state.following.stop();
            }
            tx.live_only();
            false
        })
        .on_scroll_offset_state(|state: &mut UiState, pos: ScrollPos, tx: &mut Tx| {
            if matches!(pos.source, ScrollSource::Direct | ScrollSource::Momentum) {
                state.following.stop();
            }
            tx.live_only();
        })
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
    let Some(&row_index) = s.shown.get(index) else {
        return el();
    };
    let Some(row) = rows.get(row_index) else {
        return el();
    };
    let above = index
        .checked_sub(1)
        .and_then(|previous| s.shown.get(previous))
        .and_then(|&previous_index| rows.get(previous_index))
        .map(|previous| &previous.speaker);
    let look = RowLook::new(ctx.preset, above, &row.speaker);
    let selected = s.selected == Some(row.id);
    if ctx.stack {
        return stack_row_el(row, look, selected, ctx);
    }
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
        .pl(10.0)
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
    let mut spans = Vec::new();
    let ink = if ctx.playing {
        match ctx.heard.filter(|heard| heard.row == row.id) {
            Some(heard) => {
                let mut said = heard.said.min(row.text.len());
                while !row.text.is_char_boundary(said) {
                    said -= 1;
                }
                if said > 0 {
                    spans.push(ColorSpan::new(0, said as u32, color(t.ink_primary)));
                }
                t.ink_secondary
            }
            None => t.ink_muted,
        }
    } else if row.provisional {
        t.ink_secondary
    } else {
        t.ink_primary
    };
    let mut cell = text(row.text.as_str())
        .key("row-body")
        .font(style)
        .color(color(ink))
        .wrap()
        .grow(1.0)
        .min_w(0.0);
    if !spans.is_empty() {
        cell = cell.color_spans_shared(Rc::from(spans));
    }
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

fn lane_cell_w(speaker: &RowSpeaker, width: f32, t: &SemanticTokens) -> El {
    let mut lane = row().w(width);
    let slots = speaker_slots(speaker);
    let mut cursor = 0.0f32;
    for slot in slots {
        let x = f32::from(slot) * 6.0 + 4.0;
        let margin = (x - cursor).max(0.0);
        lane = lane.child(el().w(2.0).ml(margin).fill(color(t.speaker_lane)));
        cursor = x + 2.0;
    }
    lane
}

fn stack_row_el(line: &DisplayRow, look: RowLook, selected: bool, ctx: &RowBuildCtx) -> El {
    let t = ctx.resolved.tokens;
    let metrics = &ctx.metrics;
    let base = el()
        .key(row_widget_key(line.id))
        .role("listitem")
        .w_full()
        .pr(14.0)
        .pt(5.0)
        .pb(5.0)
        .grid_columns(&[
            GridTrack::fixed(28.0),
            GridTrack::auto(),
            GridTrack::fr(1.0),
        ]);
    let (id, start) = (line.id, line.span.start());
    let styled = apply_row_surface(base, selected, metrics, &ctx.resolved)
        .cursor(Cursor::Pointer)
        .on_press(move |state: &mut UiState, _tx: &mut Tx| state.play_from_row(id, start));
    let mut lane = row().w(28.0).h_full().items_start();
    let mut cursor = 0.0f32;
    for slot in speaker_slots(&line.speaker) {
        let x = f32::from(slot) * 6.0 + 4.0;
        let margin = (x - cursor).max(0.0);
        lane = lane.child(el().w(2.0).h_full().ml(margin).fill(color(t.speaker_lane)));
        cursor = x + 2.0;
    }
    let time_style = TextStyle::new(metrics.timestamp_size_px as f32, 500.0)
        .lh(20.0)
        .mono();
    let time = text(fmt_timestamp(line.span.start()))
        .font(time_style)
        .color(color(t.ink_muted))
        .grid_place(1, 1, 0, 1);
    let speaker = if look.label == LabelStyle::Hidden {
        el().grid_place(2, 1, 0, 1)
    } else {
        let label = if matches!(line.speaker, RowSpeaker::Pending) {
            "[判定中]".to_owned()
        } else {
            line.speaker.to_string()
        };
        let (weight, ink) = match look.label {
            LabelStyle::Strong => (500.0, t.ink_primary),
            LabelStyle::Muted | LabelStyle::Hidden => (500.0, t.ink_secondary),
        };
        text(label)
            .font(
                TextStyle::new(metrics.timestamp_size_px as f32, weight)
                    .lh(20.0)
                    .family(body_family(&ctx.font)),
            )
            .color(color(ink))
            .pl(12.0)
            .grid_place(2, 1, 0, 1)
    };
    let body = body_cell(line, ctx, None).grid_place(1, 2, 1, 1);
    styled
        .child(lane.grid_place(0, 1, 0, 2))
        .child(time)
        .child(speaker)
        .child(body)
}

fn taku_row_el(line: &DisplayRow, look: RowLook, selected: bool, ctx: &RowBuildCtx) -> El {
    let t = ctx.resolved.tokens;
    let metrics = &ctx.metrics;
    let (num_w, time_w, lane_w, speaker_w, pad_r) = if ctx.tight {
        (
            TAKU_ROW_NUM_W_TIGHT,
            TAKU_TIME_W_TIGHT,
            TAKU_LANE_W_TIGHT,
            TAKU_SPEAKER_W_TIGHT,
            20.0,
        )
    } else {
        (
            TAKU_ROW_NUM_W,
            TAKU_TIME_W,
            TAKU_LANE_W,
            TAKU_SPEAKER_W,
            36.0,
        )
    };
    let base_row = row()
        .key(row_widget_key(line.id))
        .role("listitem")
        .w_full()
        .pr(pad_r)
        .pt(row_pad_top(look, metrics))
        .pb(metrics.row_padding_px as f32);
    let (id, start) = (line.id, line.span.start());
    let styled = apply_row_surface(base_row, selected, metrics, &ctx.resolved)
        .cursor(Cursor::Pointer)
        .on_press(move |state: &mut UiState, _tx: &mut Tx| state.play_from_row(id, start));
    let number_style = TextStyle::new(metrics.timestamp_size_px as f32, 500.0)
        .lh(metrics.line_height_px as f32)
        .mono();
    styled
        .child(
            text(format!("{}", line.ordinal_index + 1))
                .font(number_style)
                .color(color(t.ink_muted))
                .w(num_w)
                .align(Align::End),
        )
        .child(timestamp_cell(line.span.start(), time_w, metrics, &t))
        .child(lane_cell_w(&line.speaker, lane_w, &t))
        .child(speaker_cell(
            line,
            look,
            speaker_w,
            500.0,
            500.0,
            ctx,
            body_family(&ctx.font),
        ))
        .child(body_cell(line, ctx, None))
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
    let (id, start) = (line.id, line.span.start());
    let styled = apply_row_surface(base_row, selected, metrics, &ctx.resolved)
        .cursor(Cursor::Pointer)
        .on_press(move |state: &mut UiState, _tx: &mut Tx| state.play_from_row(id, start));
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
    let (id, start) = (line.id, line.span.start());
    let styled = apply_row_surface(base_row, selected, metrics, &ctx.resolved)
        .cursor(Cursor::Pointer)
        .on_press(move |state: &mut UiState, _tx: &mut Tx| state.play_from_row(id, start));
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

fn section_label(label: &str, t: &SemanticTokens) -> El {
    text(label.to_owned())
        .font(TextStyle::new(11.5, 600.0))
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

fn secondary_button(
    key: &str,
    label: &str,
    t: &SemanticTokens,
    resolved: &ResolvedTheme,
    font: TextStyle,
) -> El {
    el().key(key)
        .role("button")
        .label(label.to_owned())
        .focusable(true)
        .cursor(Cursor::Pointer)
        .px(12.0)
        .py(6.0)
        .radius(4.0)
        .fill(color(t.bg_chrome))
        .border(1.0, color(t.border_subtle))
        .hover_fill(color(resolved.flat(t.bg_chrome, Interaction::Hover).fill))
        .press_fill(color(resolved.flat(t.bg_chrome, Interaction::Active).fill))
        .focus_ring(2.0, 1.0, color(t.focus_ring))
        .center()
        .child(
            text(label.to_owned())
                .font(font)
                .color(color(t.ink_primary)),
        )
}

fn radio_option(
    key: &str,
    label: &str,
    selected: bool,
    t: &SemanticTokens,
    resolved: &ResolvedTheme,
) -> El {
    let base = t.bg_base;
    let dot = if selected { "●" } else { "○" };
    let dot_color = if selected {
        t.accent_primary
    } else {
        t.ink_muted
    };
    el().key(key)
        .role("radio")
        .label(label.to_owned())
        .checked(selected)
        .focusable(true)
        .cursor(Cursor::Pointer)
        .w_full()
        .px(6.0)
        .py(4.0)
        .radius(4.0)
        .gap(8.0)
        .items_center()
        .fill(color(base))
        .hover_fill(color(resolved.flat(base, Interaction::Hover).fill))
        .press_fill(color(resolved.flat(base, Interaction::Active).fill))
        .focus_ring(2.0, 1.0, color(t.focus_ring))
        .child(
            text(dot)
                .font(TextStyle::new(13.0, 500.0))
                .color(color(dot_color))
                .w(14.0),
        )
        .child(
            text(label.to_owned())
                .font(TextStyle::new(12.5, if selected { 600.0 } else { 400.0 }))
                .color(color(t.ink_primary))
                .grow(1.0)
                .min_w(0.0)
                .truncate(),
        )
}

fn nav_option(
    key: &str,
    label: &str,
    selected: bool,
    t: &SemanticTokens,
    resolved: &ResolvedTheme,
) -> El {
    let base = if selected {
        t.accent_surface
    } else {
        t.bg_surface
    };
    let hover = if selected {
        t.accent_surface
    } else {
        resolved.flat(t.bg_surface, Interaction::Hover).fill
    };
    let press = if selected {
        t.accent_surface
    } else {
        resolved.flat(t.bg_surface, Interaction::Active).fill
    };
    let accent = if selected { t.accent_primary } else { base };
    el().key(key)
        .role("tab")
        .label(label.to_owned())
        .checked(selected)
        .focusable(true)
        .cursor(Cursor::Pointer)
        .w_full()
        .px(10.0)
        .py(7.0)
        .radius(4.0)
        .border_sides([0.0, 0.0, 0.0, 3.0], color(accent))
        .fill(color(base))
        .hover_fill(color(hover))
        .press_fill(color(press))
        .focus_ring(2.0, 1.0, color(t.focus_ring))
        .child(
            text(label.to_owned())
                .font(TextStyle::new(12.5, if selected { 600.0 } else { 500.0 }))
                .color(color(t.ink_primary))
                .grow(1.0)
                .min_w(0.0)
                .truncate(),
        )
}

fn segmented_group(key: &str, width: f32, options: Vec<El>, t: &SemanticTokens) -> El {
    row()
        .key(key)
        .w(width)
        .gap(2.0)
        .padding(2.0)
        .radius(4.0)
        .fill(color(t.bg_chrome))
        .children(options)
}

fn settings_row(label: &str, key: &str, control: El, t: &SemanticTokens) -> El {
    row()
        .key(key)
        .w_full()
        .py(7.0)
        .gap(16.0)
        .items_center()
        .border_sides([0.0, 0.0, 1.0, 0.0], color(t.border_subtle))
        .child(
            text(label.to_owned())
                .font(TextStyle::new(12.0, 500.0))
                .color(color(t.ink_primary))
                .w(132.0)
                .shrink(),
        )
        .child(control)
}

fn appearance_settings_el(s: &UiState, resolved: &ResolvedTheme) -> El {
    let t = resolved.tokens;
    let view = &s.settings.view;
    let metrics = LayoutMetrics::new(view.preset, &view.font);

    let preset_options = ViewPreset::ALL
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
    let preset_control = segmented_group("preset-group", 264.0, preset_options, &t);

    let theme_options = [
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
    let theme_control = segmented_group("theme-group", 264.0, theme_options, &t);

    let palette_options = PaletteId::ALL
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
    let mut palette_control = col().key("palette-control").gap(5.0).child(segmented_group(
        "palette-group",
        432.0,
        palette_options,
        &t,
    ));
    if view.theme.is_forced_dark() {
        palette_control = palette_control.child(
            text("Dracula はダークテーマでのみ使用できます。")
                .key("dracula-hint")
                .font(text_style(SMALL_FONT))
                .color(color(t.ink_secondary)),
        );
    }

    let size_control = row()
        .key("size-control")
        .items_center()
        .gap(8.0)
        .child(
            step_button("font-size-dec", "文字を小さく", "-", &t, resolved)
                .on_press(|state: &mut UiState| state.adjust_font_size(-1)),
        )
        .child(
            text(format!("{} px", view.font.size_px()))
                .font(TextStyle::new(12.0, 500.0).mono())
                .color(color(t.ink_primary))
                .w(52.0)
                .align(Align::Center),
        )
        .child(
            step_button("font-size-inc", "文字を大きく", "+", &t, resolved)
                .on_press(|state: &mut UiState| state.adjust_font_size(1)),
        )
        .child(el().w(18.0))
        .child(
            text("行間")
                .font(text_style(CONTROL_FONT))
                .color(color(t.ink_primary)),
        )
        .child(
            step_button("font-lh-dec", "行間を狭く", "-", &t, resolved)
                .on_press(|state: &mut UiState| state.adjust_line_height(-5)),
        )
        .child(
            text(format!("{}%", view.font.line_height_percent()))
                .font(TextStyle::new(12.0, 500.0).mono())
                .color(color(t.ink_primary))
                .w(52.0)
                .align(Align::Center),
        )
        .child(
            step_button("font-lh-inc", "行間を広く", "+", &t, resolved)
                .on_press(|state: &mut UiState| state.adjust_line_height(5)),
        );

    let selected_family = view.font.body_family().map(str::to_owned);
    let mut family_rows = col().key("font-family-options").w_full().gap(1.0).child(
        radio_option(
            "font-family-default",
            "既定（システムの日本語フォント）",
            selected_family.is_none(),
            &t,
            resolved,
        )
        .on_press(|state: &mut UiState| state.set_font_family(None)),
    );
    for (index, family) in installed_families().iter().enumerate() {
        let name = family.name();
        let selected = selected_family.as_deref() == Some(name);
        let key = format!("font-family-{index}");
        family_rows = family_rows.child(
            radio_option(&key, name, selected, &t, resolved)
                .on_press(move |state: &mut UiState| state.set_font_family(Some(name.to_owned()))),
        );
    }
    let family_list = col()
        .key("font-family-list")
        .w(460.0)
        .min_w(0.0)
        .h(124.0)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .child(family_rows);

    col()
        .key("appearance-settings")
        .w_full()
        .padding(28.0)
        .child(
            col()
                .key("appearance-heading")
                .w_full()
                .gap(4.0)
                .pb(14.0)
                .child(
                    text("表示とフォント")
                        .font(TextStyle::new(16.0, 600.0))
                        .color(color(t.ink_primary)),
                )
                .child(
                    text("文字起こしの見え方を調整します。")
                        .font(TextStyle::new(11.5, 400.0))
                        .color(color(t.ink_secondary)),
                ),
        )
        .child(settings_row("表示形式", "preset-row", preset_control, &t))
        .child(settings_row("明暗テーマ", "theme-row", theme_control, &t))
        .child(settings_row(
            "カラーテーマ",
            "palette-row",
            palette_control,
            &t,
        ))
        .child(settings_row(
            "フォントサイズ・行間",
            "size-row",
            size_control,
            &t,
        ))
        .child(settings_row("フォント", "font-row", family_list, &t))
        .child(
            col()
                .key("appearance-preview-section")
                .w_full()
                .pt(12.0)
                .gap(8.0)
                .child(
                    text("プレビュー")
                        .font(TextStyle::new(12.5, 600.0))
                        .color(color(t.ink_primary)),
                )
                .child(preview_el(s, resolved, &metrics)),
        )
}

fn controls_settings_el(s: &UiState, resolved: &ResolvedTheme) -> El {
    let t = resolved.tokens;
    let options = [
        (JkDirection::JUpKDown, "j で上、k で下", "jk-up-down"),
        (JkDirection::JDownKUp, "j で下、k で上", "jk-down-up"),
    ]
    .into_iter()
    .map(|(direction, label, key)| {
        segmented_option(
            key,
            label,
            s.settings.jk_direction == direction,
            &t,
            resolved,
        )
        .on_press(move |state: &mut UiState| state.set_jk_direction(direction))
    })
    .collect();
    let control = segmented_group("jk-direction-group", 264.0, options, &t);
    col()
        .key("controls-settings")
        .w_full()
        .padding(28.0)
        .child(
            col()
                .key("controls-heading")
                .w_full()
                .gap(4.0)
                .pb(14.0)
                .child(
                    text("操作")
                        .font(TextStyle::new(16.0, 600.0))
                        .color(color(t.ink_primary)),
                )
                .child(
                    text("キーボードで行を移動する向きを選びます。")
                        .font(TextStyle::new(11.5, 400.0))
                        .color(color(t.ink_secondary)),
                ),
        )
        .child(settings_row("j / k キー", "jk-row", control, &t))
}

fn preview_el(s: &UiState, resolved: &ResolvedTheme, metrics: &LayoutMetrics) -> El {
    let t = resolved.tokens;
    let ctx = RowBuildCtx {
        preset: s.settings.view.preset,
        metrics: metrics.clone(),
        font: s.settings.view.font.clone(),
        resolved: *resolved,
        playing: false,
        heard: None,
        stack: false,
        tight: false,
    };
    let specs = [
        (
            1usize,
            12u64,
            17u64,
            "はい。棚はですね、うちは開店したときから古い棚をそのまま使っていて、高さが微妙に揃ってなくて、文庫の段だけちょっと余るんです。",
        ),
        (
            1usize,
            20u64,
            25u64,
            "でもその余ったところに、小さい札を置いてあるじゃないですか。",
        ),
        (
            2usize,
            28u64,
            33u64,
            "それを読むのが好きで通ってる、というお客さんもいます。",
        ),
    ];
    let mut preview = col()
        .key("appearance-preview")
        .w_full()
        .padding(10.0)
        .fill(color(t.bg_base))
        .border(1.0, color(t.border_subtle))
        .radius(4.0);
    let mut above: Option<RowSpeaker> = None;
    for (index, (speaker, start_s, end_s, body)) in specs.into_iter().enumerate() {
        let Some(span) = Span::new(
            SamplePos::new(start_s * u64::from(RATE)),
            SamplePos::new(end_s * u64::from(RATE)),
        ) else {
            continue;
        };
        let row = DisplayRow {
            id: RowKey {
                region: index,
                line: 0,
            },
            ordinal_index: index,
            span,
            speaker: RowSpeaker::Single(speaker),
            text: body.to_owned(),
            tokens: Vec::new(),
            provisional: false,
        };
        let look = RowLook::new(ctx.preset, above.as_ref(), &row.speaker);
        let row_el = match ctx.preset {
            ViewPreset::Taku => taku_row_el(&row, look, false, &ctx),
            ViewPreset::Standard => standard_row_el(&row, look, false, &ctx),
            ViewPreset::Taidan => taidan_row_el(&row, look, false, &ctx),
        };
        preview = preview.child(row_el);
        above = Some(row.speaker);
    }
    preview
}

fn models_settings_el(s: &UiState, resolved: &ResolvedTheme) -> El {
    let t = resolved.tokens;
    let mut content = col()
        .key("models-settings")
        .w_full()
        .padding(28.0)
        .gap(18.0)
        .child(
            col()
                .key("models-heading")
                .w_full()
                .gap(4.0)
                .child(
                    text("モデル管理")
                        .font(TextStyle::new(16.0, 600.0))
                        .color(color(t.ink_primary)),
                )
                .child(
                    text(
                        "音声認識・音声区間検出・話者分離に使うモデルファイル（.gguf）を選べます。",
                    )
                    .font(TextStyle::new(11.5, 400.0))
                    .color(color(t.ink_secondary))
                    .w_full()
                    .wrap(),
                ),
        )
        .child(models_folder_el(s, resolved));
    match &s.models_scan {
        Ok(options) => {
            content = content
                .child(models_task_group_el(
                    "models-asr",
                    Task::Recognition,
                    &options.asr,
                    resolved,
                ))
                .child(models_task_group_el(
                    "models-vad",
                    Task::Detection,
                    &options.vad,
                    resolved,
                ))
                .child(models_task_group_el(
                    "models-diarization",
                    Task::Diarization,
                    &options.diarization,
                    resolved,
                ));
        }
        Err(error) => {
            content = content.child(
                text(format!("モデルを読み込めません: {error}"))
                    .key("models-scan-error")
                    .font(text_style(CONTROL_FONT))
                    .color(color(t.danger))
                    .w_full()
                    .wrap(),
            );
        }
    }
    if !s.unusable_models.is_empty() {
        let mut unusable = col().key("models-unusable").w_full().gap(8.0).child(
            text(format!(
                "読み込めなかったモデル（{} 件）",
                s.unusable_models.len()
            ))
            .font(TextStyle::new(12.5, 600.0))
            .color(color(t.warning))
            .w_full(),
        );
        for (index, (name, reason)) in s.unusable_models.iter().enumerate() {
            unusable = unusable.child(
                col()
                    .key(format!("models-unusable-{index}"))
                    .w_full()
                    .gap(2.0)
                    .child(
                        text(name.clone())
                            .font(TextStyle::new(12.0, 600.0))
                            .color(color(t.ink_primary))
                            .w_full()
                            .wrap(),
                    )
                    .child(
                        text(reason.clone())
                            .font(TextStyle::new(11.5, 400.0))
                            .color(color(t.ink_secondary))
                            .w_full()
                            .wrap(),
                    ),
            );
        }
        content = content.child(unusable);
    }
    content
}

fn models_folder_el(s: &UiState, resolved: &ResolvedTheme) -> El {
    let t = resolved.tokens;
    let change = secondary_button(
        "models-change-folder",
        "フォルダーを変更…",
        &t,
        resolved,
        text_style(CONTROL_FONT),
    )
    .on_press(|_state: &mut UiState, tx: &mut Tx| open_models_folder_dialog(tx));
    let rescan = secondary_button(
        "models-rescan",
        "再読み込み",
        &t,
        resolved,
        text_style(CONTROL_FONT),
    )
    .on_press(|state: &mut UiState, tx: &mut Tx| {
        state.rescan_models();
        tx.instant();
    });
    let mut buttons = row()
        .key("models-folder-actions")
        .items_center()
        .gap(8.0)
        .child(change)
        .child(rescan);
    if s.models_folder_is_custom {
        let reset = secondary_button(
            "models-reset-folder",
            "既定に戻す",
            &t,
            resolved,
            text_style(CONTROL_FONT),
        )
        .on_press(|state: &mut UiState, tx: &mut Tx| {
            state.reset_models_folder();
            tx.instant();
        });
        buttons = buttons.child(reset);
    }
    col()
        .key("models-folder")
        .w_full()
        .gap(8.0)
        .child(section_label("現在のモデルフォルダー", &t))
        .child(
            text(s.models_folder.display().to_string())
                .font(TextStyle::new(12.5, 500.0))
                .color(color(t.ink_primary))
                .w_full()
                .wrap(),
        )
        .child(
            text(models_folder_source_hint(s))
                .key("models-folder-source")
                .font(text_style(SMALL_FONT))
                .color(color(t.ink_secondary))
                .w_full()
                .wrap(),
        )
        .child(buttons)
}

fn models_folder_source_hint(s: &UiState) -> String {
    let env = s
        .env_models_folder
        .as_ref()
        .map(|path| path.display().to_string());
    if s.models_folder_is_custom {
        match env {
            Some(env) => format!(
                "設定で選択したフォルダーを使用中です。「既定に戻す」で UMAYADO_MODELS（{env}）に戻ります。"
            ),
            None => {
                "設定で選択したフォルダーを使用中です。「既定に戻す」で既定のフォルダーに戻ります。"
                    .to_owned()
            }
        }
    } else if env.is_some() {
        "環境変数 UMAYADO_MODELS で指定されたフォルダーを使用中です。".to_owned()
    } else {
        "既定のフォルダーを使用中です。".to_owned()
    }
}

fn models_task_group_el(
    key: &str,
    task: Task,
    options: &[ModelOption],
    resolved: &ResolvedTheme,
) -> El {
    let t = resolved.tokens;
    let mut group = col().key(key).w_full().gap(6.0).child(
        row()
            .w_full()
            .items_center()
            .gap(8.0)
            .child(
                text(task.japanese().to_owned())
                    .font(TextStyle::new(12.5, 600.0))
                    .color(color(t.ink_primary)),
            )
            .child(
                text(format!("{} 件", options.len()))
                    .font(TextStyle::new(11.0, 500.0))
                    .color(color(t.ink_secondary)),
            ),
    );
    if options.is_empty() {
        group = group.child(
            text("モデルが見つかりません")
                .font(TextStyle::new(12.0, 400.0))
                .color(color(t.ink_secondary)),
        );
    } else {
        for (index, option) in options.iter().enumerate() {
            group = group.child(
                row()
                    .key(format!("{key}-item-{index}"))
                    .w_full()
                    .px(8.0)
                    .py(4.0)
                    .child(
                        text(option.id.clone())
                            .font(TextStyle::new(12.0, 400.0))
                            .color(color(t.ink_primary))
                            .grow(1.0)
                            .min_w(0.0)
                            .truncate(),
                    ),
            );
        }
    }
    group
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

fn workbench_screen_el(s: &UiState, resolved: &ResolvedTheme) -> El {
    let t = resolved.tokens;
    let mut screen = col()
        .key("workbench-screen")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .fill(color(t.bg_base))
        .child(workbench_header_el(s, resolved));
    if let Some(notice) = notice_strip_el(s, resolved) {
        screen = screen.child(notice);
    }
    screen.child(if s.drag_hover && !s.session.is_busy() {
        drag_overlay_el(resolved)
    } else {
        workbench_body_el(s, resolved)
    })
}

fn workbench_header_el(s: &UiState, resolved: &ResolvedTheme) -> El {
    let t = resolved.tokens;
    let settings = flat_button(
        "settings-trigger",
        "詳細設定",
        t.bg_chrome,
        t.ink_primary,
        &t,
        resolved,
        text_style(CONTROL_FONT),
    )
    .on_press(|state: &mut UiState| {
        state.set_screen(ActiveScreen::Settings(SettingsSection::Appearance));
    });
    let mut header = row()
        .key("workbench-header")
        .w_full()
        .h(HEADER_HEIGHT_PX)
        .px(16.0)
        .gap(10.0)
        .items_center()
        .fill(color(t.bg_chrome))
        .border_sides([0.0, 0.0, 1.0, 0.0], color(t.border_subtle));
    if !s.records.records().is_empty() {
        let back = flat_button(
            "workbench-back",
            "← 戻る",
            t.bg_chrome,
            t.ink_primary,
            &t,
            resolved,
            text_style(CONTROL_FONT),
        )
        .on_press(|state: &mut UiState, _tx: &mut Tx| state.leave_setup());
        header = header.child(back).child(vertical_separator(&t));
    }
    header
        .child(
            text("umayado")
                .font(TextStyle::new(14.0, 600.0))
                .color(color(t.ink_primary)),
        )
        .child(
            text("音声文字起こし")
                .font(text_style(SMALL_FONT))
                .color(color(t.ink_secondary)),
        )
        .child(spacer())
        .child(settings)
}

fn workbench_body_el(s: &UiState, resolved: &ResolvedTheme) -> El {
    row()
        .key("workbench-body")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .child(workbench_left_el(s, resolved))
        .child(workbench_right_el(s, resolved))
}

fn workbench_left_el(s: &UiState, resolved: &ResolvedTheme) -> El {
    let t = resolved.tokens;
    let content = col()
        .key("workbench-left-content")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .padding(28.0)
        .gap(24.0)
        .child(recording_section_el(s, resolved))
        .child(output_section_el(s, resolved))
        .child(spacer())
        .child(formats_note_el(resolved));
    col()
        .key("workbench-left")
        .w_frac(WORKBENCH_LEFT_FRAC)
        .h_full()
        .min_h(0.0)
        .fill(color(t.bg_surface))
        .border_sides([0.0, 1.0, 0.0, 0.0], color(t.border_subtle))
        .child(content)
}

fn recording_section_el(s: &UiState, resolved: &ResolvedTheme) -> El {
    let t = resolved.tokens;
    let mut section = col()
        .key("recording-section")
        .w_full()
        .gap(8.0)
        .child(section_label("音声ファイル", &t));
    match s.session.setup_input() {
        Some(input) => {
            let path = input.as_path();
            let name = display_file_name(path);
            section = section.child(
                text(name)
                    .font(TextStyle::new(17.0, 600.0))
                    .color(color(t.ink_primary))
                    .w_full()
                    .min_w(0.0)
                    .wrap(),
            );
            if let Some(parent) = path
                .parent()
                .filter(|parent| !parent.as_os_str().is_empty())
            {
                section = section.child(
                    text(parent.display().to_string())
                        .font(TextStyle::new(11.5, 500.0))
                        .color(color(t.ink_secondary))
                        .w_full()
                        .min_w(0.0)
                        .truncate(),
                );
            }
            section = section
                .child(
                    row().w_full().child(
                        secondary_button(
                            "workbench-open",
                            "別の録音を参照…",
                            &t,
                            resolved,
                            text_style(CONTROL_FONT),
                        )
                        .on_press(|state: &mut UiState, tx: &mut Tx| open_dialog(state, tx)),
                    ),
                )
                .child(
                    text("別の録音をドロップして差し替えられます")
                        .font(TextStyle::new(11.5, 400.0))
                        .color(color(t.ink_secondary))
                        .w_full()
                        .wrap(),
                );
        }
        None => {
            section = section
                .gap(10.0)
                .child(
                    text("音声ファイルを開く")
                        .font(TextStyle::new(19.0, 600.0))
                        .color(color(t.ink_primary))
                        .w_full()
                        .wrap(),
                )
                .child(
                    text("音声ファイルをここへドロップ、または参照して選びます")
                        .font(TextStyle::new(12.5, 400.0))
                        .color(color(t.ink_secondary))
                        .w_full()
                        .wrap(),
                )
                .child(
                    row().w_full().child(
                        secondary_button(
                            "workbench-open",
                            "ファイルを参照…",
                            &t,
                            resolved,
                            text_style(CONTROL_FONT),
                        )
                        .on_press(|state: &mut UiState, tx: &mut Tx| open_dialog(state, tx)),
                    ),
                );
        }
    }
    section
}

fn display_folder(path: &Path) -> String {
    if path.as_os_str().is_empty() {
        "現在のフォルダー".to_owned()
    } else {
        path.display().to_string()
    }
}

fn output_section_el(s: &UiState, resolved: &ResolvedTheme) -> El {
    let t = resolved.tokens;
    let Some(output) = s.session.setup_output() else {
        return col()
            .key("output-section")
            .w_full()
            .gap(8.0)
            .child(section_label("出力ファイル", &t))
            .child(
                text("音声ファイルを選ぶと、出力ファイル名と保存場所を設定できます")
                    .font(TextStyle::new(12.0, 400.0))
                    .color(color(t.ink_secondary))
                    .w_full()
                    .wrap(),
            );
    };
    let dir = output
        .as_path()
        .parent()
        .map_or_else(PathBuf::new, Path::to_path_buf);
    let dir_for_dialog = dir.clone();
    let input = text_input(&s.output_name_edit, TextStyle::new(13.0, 500.0))
        .key("output-name-input")
        .single_line()
        .label("出力ファイル名")
        .placeholder("出力ファイル名", color(t.ink_muted))
        .color(color(t.ink_primary))
        .w_full()
        .h(34.0)
        .px(10.0)
        .align_y(Align::Center)
        .radius(4.0)
        .fill(color(t.bg_base))
        .border(1.0, color(t.border_strong))
        .focus_ring(2.0, 1.0, color(t.focus_ring))
        .on_edit(|state: &mut UiState| &mut state.output_name_edit);
    let mut section = col()
        .key("output-section")
        .w_full()
        .gap(8.0)
        .child(section_label("出力ファイル", &t))
        .child(
            col()
                .key("output-file-name")
                .w_full()
                .gap(5.0)
                .child(
                    text("ファイル名")
                        .font(TextStyle::new(11.0, 500.0))
                        .color(color(t.ink_secondary)),
                )
                .child(input),
        );
    if let Some(error) = s.output_name_error {
        section = section.child(
            text(error.to_owned())
                .key("output-name-error")
                .font(TextStyle::new(11.5, 500.0))
                .color(color(t.danger))
                .w_full()
                .wrap(),
        );
    }
    let folder_button = secondary_button(
        "output-folder-button",
        "変更…",
        &t,
        resolved,
        text_style(CONTROL_FONT),
    )
    .on_press(move |_state: &mut UiState, tx: &mut Tx| {
        open_output_folder_dialog(Some(dir_for_dialog.clone()), tx);
    });
    section.child(
        row()
            .key("output-folder-row")
            .w_full()
            .items_center()
            .gap(10.0)
            .child(
                col()
                    .grow(1.0)
                    .min_w(0.0)
                    .gap(2.0)
                    .child(
                        text("保存場所")
                            .font(TextStyle::new(11.0, 500.0))
                            .color(color(t.ink_secondary)),
                    )
                    .child(
                        text(display_folder(&dir))
                            .font(TextStyle::new(12.0, 400.0))
                            .color(color(t.ink_secondary))
                            .w_full()
                            .min_w(0.0)
                            .truncate(),
                    ),
            )
            .child(folder_button),
    )
}

fn formats_note_el(resolved: &ResolvedTheme) -> El {
    let t = resolved.tokens;
    col()
        .key("formats-note")
        .w_full()
        .gap(3.0)
        .child(
            text("読み込める形式")
                .font(text_style(SMALL_FONT))
                .color(color(t.ink_secondary)),
        )
        .child(
            text("wav / mp3 / m4a / mp4 / flac / ogg / opus / aac / mkv / webm")
                .font(TextStyle::new(11.0, 400.0))
                .color(color(t.ink_secondary))
                .w_full()
                .wrap(),
        )
}

fn workbench_right_el(s: &UiState, resolved: &ResolvedTheme) -> El {
    let t = resolved.tokens;
    let empty = ModelOptions::default();
    let options = match &s.models_scan {
        Ok(options) => options,
        Err(_) => &empty,
    };
    let content = col()
        .key("workbench-settings-content")
        .w_full()
        .px(32.0)
        .py(26.0)
        .gap(20.0)
        .child(
            col()
                .key("workbench-settings-heading")
                .w_full()
                .gap(3.0)
                .child(
                    text("書き起こし設定")
                        .font(TextStyle::new(16.0, 600.0))
                        .color(color(t.ink_primary)),
                )
                .child(
                    text("録音を選ぶ前でも変更できます")
                        .font(TextStyle::new(11.5, 400.0))
                        .color(color(t.ink_secondary)),
                ),
        )
        .child(model_section_el(
            s,
            Slot::Asr,
            "音声認識モデル（ASR）",
            &options.asr,
            resolved,
        ))
        .child(model_section_el(
            s,
            Slot::Vad,
            "VAD モデル（音声区間検出）",
            &options.vad,
            resolved,
        ))
        .child(diarization_section_el(s, &options.diarization, resolved));
    let scroller = col()
        .key("workbench-settings-scroll")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .child(content);
    col()
        .key("workbench-right")
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .fill(color(t.bg_base))
        .child(scroller)
        .child(workbench_action_bar_el(s, resolved))
}

fn empty_models_el(s: &UiState, key_prefix: &str, resolved: &ResolvedTheme) -> El {
    let t = resolved.tokens;
    let message = match &s.models_scan {
        Err(error) => format!("モデルを読み込めません: {error}"),
        Ok(_) => "モデルが見つかりません".to_owned(),
    };
    col()
        .key(format!("{key_prefix}-empty"))
        .w_full()
        .gap(6.0)
        .child(
            text(message)
                .font(text_style(CONTROL_FONT))
                .color(color(t.ink_secondary))
                .w_full()
                .wrap(),
        )
        .child(
            row().w_full().child(
                secondary_button(
                    &format!("{key_prefix}-open-models"),
                    "モデル管理を開く",
                    &t,
                    resolved,
                    text_style(CONTROL_FONT),
                )
                .on_press(|state: &mut UiState| {
                    state.set_screen(ActiveScreen::Settings(SettingsSection::Models));
                }),
            ),
        )
}

fn slot_key_prefix(slot: Slot) -> &'static str {
    match slot {
        Slot::Asr => "asr",
        Slot::Vad => "vad",
        Slot::Diarizer => "diarization",
    }
}

fn model_option_rows(
    s: &UiState,
    slot: Slot,
    options: &[ModelOption],
    resolved: &ResolvedTheme,
) -> El {
    let t = resolved.tokens;
    let installed = s.installed_models();
    let selected = s.settings.job.settled(slot, &installed).map(str::to_owned);
    let prefix = slot_key_prefix(slot);
    let mut rows = col().key(format!("{prefix}-options")).w_full().gap(1.0);
    for (index, option) in options.iter().enumerate() {
        let key = format!("{prefix}-option-{index}");
        let is_selected = selected.as_deref() == Some(option.id.as_str());
        let id = option.id.clone();
        rows = rows.child(
            radio_option(&key, &option.id, is_selected, &t, resolved)
                .on_press(move |state: &mut UiState| state.choose_model(slot, &id)),
        );
    }
    rows
}

fn model_section_el(
    s: &UiState,
    slot: Slot,
    label: &str,
    options: &[ModelOption],
    resolved: &ResolvedTheme,
) -> El {
    let t = resolved.tokens;
    let key_prefix = slot_key_prefix(slot);
    let mut children = vec![section_label(label, &t)];
    if options.is_empty() {
        children.push(empty_models_el(s, key_prefix, resolved));
    } else {
        children.push(model_option_rows(s, slot, options, resolved));
    }
    col()
        .key(format!("{key_prefix}-section"))
        .w_full()
        .gap(7.0)
        .children(children)
}

fn diarization_section_el(s: &UiState, options: &[ModelOption], resolved: &ResolvedTheme) -> El {
    let t = resolved.tokens;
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
    let off = segmented_option("diarize-off", "なし", !shown_on, &t, resolved)
        .on_press(|state: &mut UiState| state.set_diarize(false));
    let segmented = row()
        .key("diarize-toggle")
        .w(196.0)
        .gap(2.0)
        .padding(2.0)
        .radius(4.0)
        .fill(color(t.bg_chrome))
        .children(vec![on, off]);
    let header = row()
        .w_full()
        .items_center()
        .gap(12.0)
        .child(section_label("話者分離", &t).grow(1.0))
        .child(segmented);
    let mut section = col()
        .key("diarization-section")
        .w_full()
        .gap(7.0)
        .child(header);
    if !has_model {
        section = section.child(empty_models_el(
            s,
            slot_key_prefix(Slot::Diarizer),
            resolved,
        ));
    } else if s.settings.job.diarize {
        section = section.child(model_option_rows(s, Slot::Diarizer, options, resolved));
    }
    section
}

fn workbench_action_bar_el(s: &UiState, resolved: &ResolvedTheme) -> El {
    let t = resolved.tokens;
    let has_input = s.session.setup_input().is_some();
    let installed = s.installed_models();
    let plan = s.settings.job.settle(&installed);
    let ready = s.can_start(has_input, &plan);
    let (message, message_color) = if let Some(error) = s.records.error() {
        (error, t.danger)
    } else if let Some(error) = s.output_name_error {
        (error.to_owned(), t.danger)
    } else if !has_input {
        ("録音を入れると開始できます".to_owned(), t.ink_secondary)
    } else if let ModelPlan::Missing(slot) = plan {
        (missing_model_message(slot).to_owned(), t.ink_secondary)
    } else {
        ("準備ができました".to_owned(), t.ink_secondary)
    };
    let start = if ready {
        accent_button_with_padding(
            "setup-start",
            "開始",
            22.0,
            8.0,
            &t,
            resolved,
            text_style(MASTER_FONT),
        )
        .min_w(96.0)
        .h(34.0)
        .center()
        .on_press(|state: &mut UiState, tx: &mut Tx| state.start_from_panel(tx))
    } else {
        el().key("setup-start")
            .role("button")
            .label("開始")
            .focusable(true)
            .aria_disabled(true)
            .cursor(Cursor::Default)
            .min_w(96.0)
            .h(34.0)
            .px(22.0)
            .py(8.0)
            .radius(5.0)
            .fill(color(t.bg_chrome))
            .border(1.0, color(t.border_subtle))
            .center()
            .child(
                text("開始")
                    .font(text_style(MASTER_FONT))
                    .color(color(t.ink_secondary)),
            )
    };
    row()
        .key("workbench-action-bar")
        .w_full()
        .px(28.0)
        .py(14.0)
        .gap(16.0)
        .items_center()
        .fill(color(t.bg_base))
        .border_sides([1.0, 0.0, 0.0, 0.0], color(t.border_subtle))
        .child(
            text(message)
                .key("workbench-readiness")
                .font(text_style(CONTROL_FONT))
                .color(color(message_color))
                .grow(1.0)
                .min_w(0.0)
                .wrap(),
        )
        .child(start)
}

fn drag_overlay_el(resolved: &ResolvedTheme) -> El {
    let t = resolved.tokens;
    col()
        .key("workbench-drop-overlay")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .items_center()
        .justify_center()
        .gap(8.0)
        .fill(color(t.accent_surface))
        .border(2.0, color(t.accent_primary))
        .child(
            text("離すとこの録音を読み込みます")
                .font(TextStyle::new(18.0, 600.0))
                .color(color(t.ink_primary)),
        )
        .child(
            text("すぐには始まりません。設定を確認してから開始します")
                .font(TextStyle::new(12.5, 400.0))
                .color(color(t.ink_primary)),
        )
}

fn open_output_folder_dialog(directory: Option<PathBuf>, tx: &mut Tx) {
    let options = FileDialogOptions {
        title: "保存先フォルダーを選ぶ".to_owned(),
        directory,
        ..Default::default()
    };
    tx.open_folder(
        options,
        |state: &mut UiState, result, tx: &mut Tx| match result {
            Ok(Some(folder)) => {
                state.change_output_folder(folder);
                tx.instant();
            }
            Ok(None) => {}
            Err(error) => {
                state.transient_error = Some(format!("フォルダー選択を開けませんでした: {error}"));
            }
        },
    );
}

fn open_models_folder_dialog(tx: &mut Tx) {
    let options = FileDialogOptions {
        title: "モデルフォルダーを選ぶ".to_owned(),
        ..Default::default()
    };
    tx.open_folder(
        options,
        |state: &mut UiState, result, tx: &mut Tx| match result {
            Ok(Some(folder)) => {
                state.set_models_folder(folder);
                tx.instant();
            }
            Ok(None) => {}
            Err(error) => {
                state.transient_error = Some(format!("フォルダー選択を開けませんでした: {error}"));
            }
        },
    );
}

fn settings_screen_el(s: &UiState, resolved: &ResolvedTheme, section: SettingsSection) -> El {
    let t = resolved.tokens;
    let mut screen = col()
        .key("settings-screen")
        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .w_full()
        .h_full()
        .min_h(0.0)
        .fill(color(t.bg_base))
        .modal_tx(false, |state: &mut UiState, tx: &mut Tx| {
            if let Some((notice, _)) = state.notice() {
                state.dismiss(notice);
            } else {
                state.leave_settings(tx);
            }
        })
        .child(settings_header_el(resolved));
    if let Some(notice) = notice_strip_el(s, resolved) {
        screen = screen.child(notice);
    }
    screen.child(
        row()
            .key("settings-body")
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .child(settings_sidebar_el(resolved, section))
            .child(settings_content_el(s, resolved, section)),
    )
}

fn settings_header_el(resolved: &ResolvedTheme) -> El {
    let t = resolved.tokens;
    let back = flat_button(
        "settings-back",
        "← 戻る",
        t.bg_chrome,
        t.ink_primary,
        &t,
        resolved,
        text_style(MASTER_FONT),
    )
    .on_press(|state: &mut UiState, tx: &mut Tx| state.leave_settings(tx));
    row()
        .key("settings-header")
        .w_full()
        .h(HEADER_HEIGHT_PX)
        .px(16.0)
        .gap(12.0)
        .items_center()
        .fill(color(t.bg_chrome))
        .border_sides([0.0, 0.0, 1.0, 0.0], color(t.border_subtle))
        .child(back)
        .child(vertical_separator(&t))
        .child(
            text("詳細設定")
                .font(TextStyle::new(14.0, 600.0))
                .color(color(t.ink_primary)),
        )
}

fn settings_sidebar_el(resolved: &ResolvedTheme, section: SettingsSection) -> El {
    let t = resolved.tokens;
    col()
        .key("settings-sidebar")
        .w(SETTINGS_SIDEBAR_WIDTH)
        .h_full()
        .min_h(0.0)
        .px(12.0)
        .py(18.0)
        .gap(2.0)
        .fill(color(t.bg_surface))
        .border_sides([0.0, 1.0, 0.0, 0.0], color(t.border_subtle))
        .child(
            nav_option(
                "settings-nav-appearance",
                "表示とフォント",
                section == SettingsSection::Appearance,
                &t,
                resolved,
            )
            .on_press(|state: &mut UiState| {
                state.set_screen(ActiveScreen::Settings(SettingsSection::Appearance));
            }),
        )
        .child(
            nav_option(
                "settings-nav-controls",
                "操作",
                section == SettingsSection::Controls,
                &t,
                resolved,
            )
            .on_press(|state: &mut UiState| {
                state.set_screen(ActiveScreen::Settings(SettingsSection::Controls));
            }),
        )
        .child(
            nav_option(
                "settings-nav-models",
                "モデル管理",
                section == SettingsSection::Models,
                &t,
                resolved,
            )
            .on_press(|state: &mut UiState| {
                state.set_screen(ActiveScreen::Settings(SettingsSection::Models));
            }),
        )
}

fn settings_content_el(s: &UiState, resolved: &ResolvedTheme, section: SettingsSection) -> El {
    let t = resolved.tokens;
    let content = match section {
        SettingsSection::Appearance => appearance_settings_el(s, resolved),
        SettingsSection::Controls => controls_settings_el(s, resolved),
        SettingsSection::Models => models_settings_el(s, resolved),
    };
    col()
        .key("settings-content")
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .min_h(0.0)
        .fill(color(t.bg_base))
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .child(content)
}

pub(crate) fn on_key(s: &mut UiState, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if s.dialog.is_some() {
        return false;
    }
    if s.popup_menu.is_some() {
        if matches!(ev.key, Key::Escape) {
            s.dismiss_popup_menu(tx);
            return true;
        }
        let app_key = matches!(
            &ev.key,
            Key::Left
                | Key::Right
                | Key::Up
                | Key::Down
                | Key::Tab
                | Key::PageUp
                | Key::PageDown
                | Key::Home
                | Key::End
                | Key::Delete
        ) || matches!(
            &ev.key,
            Key::Text(label)
                if matches!(
                    label.as_str(),
                    " " | "1" | "2" | "3" | "j" | "k" | "J" | "K" | "p" | "P" | "f" | "F"
                )
        );
        return app_key;
    }
    if s.filter_list_shown() {
        if matches!(ev.key, Key::Escape) {
            s.dismiss_filter_menu(tx);
            return true;
        }
        let transcript_key = matches!(&ev.key, Key::Left | Key::Right | Key::Up | Key::Down)
            || matches!(
                &ev.key,
                Key::Text(label)
                    if matches!(
                        label.as_str(),
                        " " | "1" | "2" | "3" | "j" | "k" | "J" | "K" | "p" | "P"
                    )
            );
        if transcript_key {
            return true;
        }
        return false;
    }
    if s.record_filter_menu_shown() {
        if matches!(ev.key, Key::Escape) {
            s.dismiss_record_filter_menu(tx);
            return true;
        }
        return false;
    }
    if matches!(ev.key, Key::Escape)
        && let Some((notice, _)) = s.notice()
    {
        s.dismiss(notice);
        return true;
    }
    if s.screen != ActiveScreen::Workspace {
        return false;
    }
    if ev.is_command('o') {
        open_dialog(s, tx);
        return true;
    }
    if s.setup_open {
        if matches!(ev.key, Key::Escape) && !s.records.records().is_empty() {
            s.leave_setup();
            return true;
        }
        return false;
    }
    if ev.is_command('k') {
        s.focus_search(tx);
        return true;
    }
    if ev.mods.ctrl && matches!(&ev.key, Key::Tab) {
        s.open_step(if ev.mods.shift { -1 } else { 1 });
        return true;
    }
    if ev.is_command('b') {
        s.toggle_fold(tx);
        return true;
    }
    if ev.is_command('n') {
        s.new_recording(tx);
        return true;
    }
    if ev.mods.cmd || ev.mods.ctrl || ev.mods.alt {
        return false;
    }
    if tx.text_focused() || s.search_focused {
        return false;
    }
    if matches!(&ev.key, Key::Text(label) if label.eq_ignore_ascii_case("f")) && !s.folded {
        s.toggle_record_filter_menu(tx);
        return true;
    }
    match &ev.key {
        Key::PageUp | Key::PageDown | Key::Home | Key::End => {
            if !tx.text_focused() {
                s.following.stop();
            }
            false
        }
        Key::Text(label) if label == " " => match s.session.state() {
            SessionState::Running(_) => {
                s.dispatch(UiAction::Pause);
                true
            }
            state if state.resumable_job().is_some() && !s.recording_missing => {
                s.dispatch(UiAction::Resume);
                true
            }
            _ => false,
        },
        Key::Enter => {
            if s.file_dialog_open
                || tx.text_focused()
                || tx.focused().is_some()
                || tx.focused_path().is_some()
            {
                return false;
            }
            s.play_selected_row()
        }
        Key::Text(label) if label.eq_ignore_ascii_case("p") => {
            if s.file_dialog_open || tx.text_focused() {
                return false;
            }
            s.request_playback(Intent::Toggle);
            true
        }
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
            !s.shown.is_empty()
        }
        Key::Up => {
            s.move_selection(-1, tx);
            !s.shown.is_empty()
        }
        Key::Text(label) if label.eq_ignore_ascii_case("j") => {
            s.move_selection(s.settings.jk_direction.j_step(), tx);
            !s.shown.is_empty()
        }
        Key::Text(label) if label.eq_ignore_ascii_case("k") => {
            s.move_selection(-s.settings.jk_direction.j_step(), tx);
            !s.shown.is_empty()
        }
        _ => false,
    }
}

#[cfg(test)]
pub(crate) fn command_event(letter: char) -> KeyEvent {
    let mods = rune::Mods::CMD | rune::Mods::CTRL;
    KeyEvent {
        key: Key::Command(letter.to_ascii_lowercase()),
        mods,
    }
}

#[cfg(test)]
pub(crate) fn control_tab_event(shift: bool) -> KeyEvent {
    let mods = rune::Mods::CMD
        | rune::Mods::CTRL
        | if shift {
            rune::Mods::SHIFT
        } else {
            rune::Mods::NONE
        };
    KeyEvent {
        key: Key::Tab,
        mods,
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
#[path = "records_tests.rs"]
mod records_tests;

#[cfg(test)]
#[path = "sidebar_tests.rs"]
mod sidebar_tests;

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use umayado_core::Span;
    use umayado_ui_model::listen::{PlayerTime, heard_pos, seek_time};
    use umayado_ui_model::projection::HeardRegion;
    use umayado_ui_model::session::Banner;
    use umayado_ui_model::theme::{
        NON_TEXT_CONTRAST, TEXT_CONTRAST, ThemeMode, ThemeSelection, contrast_ratio,
    };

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
        let mut state = UiState::new(handle, host_for(true), None, false, None);
        state.load_failed_fixture();
        state.persistent_settings_error = Some("保存できません".to_owned());
        state.transient_error = Some("開けません".to_owned());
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
    fn escape_leaves_settings_only_after_the_notice_on_screen() {
        let spec = rune::AppSpec::without_init("test", (1000.0, 700.0), view);
        let handle = rune::App::new(spec).handle();
        let mut state = UiState::new(handle, host_for(true), None, false, None);
        state.load_completed_fixture();
        state.set_screen(ActiveScreen::Settings(SettingsSection::Models));
        state.transient_error = Some("開けません".to_owned());
        let mut runtime =
            rune::Runtime::new(state, view, (1000.0, 700.0), rune::Env::new(true, 1.0));
        runtime.on_key = Some(on_key);
        settle_frames(&mut runtime, 4);

        runtime_press(&mut runtime, Key::Escape);
        assert_eq!(runtime.state.notice().map(|(notice, _)| notice), None);
        assert_eq!(
            runtime.state.screen,
            ActiveScreen::Settings(SettingsSection::Models)
        );
        runtime_press(&mut runtime, Key::Escape);
        assert_eq!(runtime.state.screen, ActiveScreen::Workspace);
        assert!(matches!(
            runtime.state.session.state(),
            SessionState::Completed { .. }
        ));
    }

    #[test]
    fn editing_the_output_name_validates_and_updates_the_session() {
        let spec = rune::AppSpec::without_init("test", (100.0, 100.0), view);
        let handle = rune::App::new(spec).handle();
        let mut state = UiState::new(handle, host_for(true), None, false, None);
        state.load_setup_fixture();
        assert!(state.session.setup_output().is_some());
        let mut tx = Tx::default();

        state.output_name_edit.replace_text("別名.txt");
        assert!(state.poll(Instant::now(), &mut tx));
        assert_eq!(state.output_name_error, None);
        assert_eq!(
            state
                .session
                .setup_output()
                .map(|output| display_file_name(output.as_path())),
            Some("別名.txt".to_owned())
        );

        let before = state.session.setup_output().cloned();
        state.output_name_edit.replace_text("bad/name.txt");
        assert!(state.poll(Instant::now(), &mut tx));
        assert!(state.output_name_error.is_some());
        assert_eq!(state.session.setup_output(), before.as_ref());

        state.output_name_edit.replace_text("  整った.txt");
        assert!(state.poll(Instant::now(), &mut tx));
        assert_eq!(state.output_name_error, None);
        assert_eq!(
            state
                .session
                .setup_output()
                .map(|output| display_file_name(output.as_path())),
            Some("整った.txt".to_owned())
        );

        state.change_output_folder(PathBuf::from("別フォルダー"));
        assert_eq!(
            state
                .session
                .setup_output()
                .map(|output| output.as_path().to_path_buf()),
            Some(PathBuf::from("別フォルダー").join("整った.txt"))
        );
    }

    #[test]
    fn refused_drop_keeps_edited_output_name_and_disabled_start() {
        let spec = rune::AppSpec::without_init("test", (100.0, 100.0), view);
        let handle = rune::App::new(spec).handle();
        let mut state = UiState::new(handle, host_for(true), None, false, None);
        state.load_setup_fixture();
        assert!(state.start_ready());
        state.output_name_edit.replace_text("会議/不良.txt");
        assert!(state.poll(Instant::now(), &mut Tx::default()));
        assert!(state.output_name_error.is_some());
        assert!(!state.start_ready());

        state.dispatch(UiAction::DropFiles(vec![
            PathBuf::from("one.wav"),
            PathBuf::from("two.wav"),
        ]));
        assert_eq!(state.session.banner(), Some(Banner::ManyFiles));
        assert_eq!(state.output_name_edit.text, "会議/不良.txt");
        assert!(state.output_name_error.is_some());
        assert!(!state.start_ready());

        state.dispatch(UiAction::PickFile(demo_data::demo_input_path()));
        assert_eq!(state.session.banner(), None);
        assert_eq!(
            state.output_name_edit.text,
            "2026-12-08_座談会_街の本屋.txt"
        );
        assert_eq!(state.output_name_error, None);
        assert!(state.start_ready());
    }

    #[test]
    fn accepted_drop_resets_invalid_output_name_and_starts_ready() {
        let spec = rune::AppSpec::without_init("test", (100.0, 100.0), view);
        let handle = rune::App::new(spec).handle();
        let mut state = UiState::new(handle, host_for(true), None, false, None);
        state.load_setup_fixture();
        state.output_name_edit.replace_text("会議/不良.txt");
        assert!(state.poll(Instant::now(), &mut Tx::default()));
        assert!(state.output_name_error.is_some());

        state.dispatch(UiAction::DropFiles(vec![PathBuf::from("次の録音.wav")]));
        assert_eq!(state.session.banner(), None);
        assert_eq!(state.output_name_edit.text, "次の録音.txt");
        assert_eq!(state.output_name_error, None);
        assert!(state.start_ready());
    }

    #[test]
    fn leading_whitespace_default_output_name_is_normalized_before_it_can_overflow() {
        let spec = rune::AppSpec::without_init("test", (100.0, 100.0), view);
        let handle = rune::App::new(spec).handle();
        let mut state = UiState::new(handle, host_for(true), None, false, None);
        state.load_setup_fixture();

        let input = format!("{}{}.wav", "\u{3000}".repeat(3), "a".repeat(246));
        assert_eq!(input.encode_utf16().count(), 253);
        state.dispatch(UiAction::PickFile(PathBuf::from(input)));
        let output = state.session.setup_output().unwrap();
        let name = display_file_name(output.as_path());
        assert_eq!(state.output_name_error, None);
        assert_eq!(name.encode_utf16().count(), 250);
        assert!(name.starts_with('a'));
        assert_eq!(state.output_name_edit.text, name);
        assert!(format!("{name}.rsm").encode_utf16().count() <= 254);
        assert!(state.start_ready());

        let over = format!("{}{}.wav", "\u{3000}".repeat(3), "a".repeat(247));
        assert_eq!(over.encode_utf16().count(), 254);
        state.dispatch(UiAction::PickFile(PathBuf::from(over)));
        assert_eq!(
            state.output_name_error,
            Some(umayado_ui_model::session::OutputNameError::TooLong.japanese())
        );
        assert!(!state.start_ready());
    }

    #[test]
    fn long_default_output_name_is_rejected_until_shortened() {
        let spec = rune::AppSpec::without_init("test", (100.0, 100.0), view);
        let handle = rune::App::new(spec).handle();
        let mut state = UiState::new(handle, host_for(true), None, false, None);
        state.load_setup_fixture();

        let input = format!("{}.wav", "a".repeat(248));
        assert_eq!(input.encode_utf16().count(), 252);
        state.dispatch(UiAction::PickFile(PathBuf::from(input)));
        let output_name = state
            .session
            .setup_output()
            .map(|output| display_file_name(output.as_path()))
            .unwrap();
        assert_eq!(output_name.encode_utf16().count(), 252);
        assert_eq!(
            state.output_name_error,
            Some(umayado_ui_model::session::OutputNameError::TooLong.japanese())
        );
        assert!(!state.start_ready());

        state.output_name_edit.replace_text("短い.txt");
        assert!(state.poll(Instant::now(), &mut Tx::default()));
        assert_eq!(state.output_name_error, None);
        assert!(state.start_ready());
    }

    fn transcript_index(runtime: &rune::Runtime<UiState>) -> Option<usize> {
        runtime
            .tree
            .nodes
            .iter()
            .position(|node| node.named("transcript"))
    }

    fn named_scroll(runtime: &rune::Runtime<UiState>, name: &str) -> (f64, f64) {
        let index = runtime
            .tree
            .nodes
            .iter()
            .position(|node| node.named(name))
            .unwrap();
        let id = runtime.tree.nodes[index].id;
        let scroll = runtime.scroll.scrolls.get(&id).unwrap();
        (scroll.offset, scroll.max)
    }

    fn transcript_scroll(runtime: &rune::Runtime<UiState>) -> (f64, f64) {
        named_scroll(runtime, "transcript")
    }

    fn settle_frames(runtime: &mut rune::Runtime<UiState>, count: usize) {
        for _ in 0..count {
            runtime.frame(1.0 / 60.0);
        }
    }

    fn open_settings(runtime: &mut rune::Runtime<UiState>, section: SettingsSection) {
        runtime.update(|state, _| state.set_screen(ActiveScreen::Settings(section)));
        settle_frames(runtime, 4);
        assert!(
            transcript_index(runtime).is_some(),
            "settings unmounted the transcript"
        );
    }

    fn close_settings(runtime: &mut rune::Runtime<UiState>) {
        runtime.update(|state, tx| state.leave_settings(tx));
        settle_frames(runtime, 4);
    }

    fn append_fixture_rows(state: &mut UiState, count: usize) {
        use umayado_core::speakers::Recognition;
        use umayado_ui_model::projection::HeardRegion;

        let base = demo_data::fixture_script()
            .last()
            .unwrap()
            .span
            .end()
            .index();
        for index in 0..count {
            let start = base + (index as u64 + 1) * 32_000;
            let span = Span::new(SamplePos::new(start), SamplePos::new(start + 16_000)).unwrap();
            state.projection.apply(Fact::RegionHeard(HeardRegion {
                span,
                heard: Recognition::from(format!("追加の発話{}", index + 1)),
            }));
        }
        state.refresh_shown();
        state.rows_version = state.rows_version.wrapping_add(1);
    }

    fn bump_rows(runtime: &mut rune::Runtime<UiState>, count: usize) {
        runtime.update(|state, _| append_fixture_rows(state, count));
        settle_frames(runtime, 4);
    }

    fn append_speaker_turns(state: &mut UiState, speakers: &[usize]) {
        state.add_speaker_turns_for_capture(speakers);
    }

    fn scroll_fixture() -> rune::Runtime<UiState> {
        let spec = rune::AppSpec::without_init("test", (1000.0, 700.0), view);
        let handle = rune::App::new(spec).handle();
        let mut state = UiState::new(handle, host_for(true), None, false, None);
        state.load_completed_fixture();
        let mut runtime =
            rune::Runtime::new(state, view, (1000.0, 700.0), rune::Env::new(true, 1.0));
        settle_frames(&mut runtime, 4);
        runtime
    }

    fn shown_ids(runtime: &rune::Runtime<UiState>) -> Vec<RowKey> {
        let rows = runtime.state.projection.rows();
        runtime
            .state
            .shown
            .iter()
            .map(|&index| rows[index].id)
            .collect()
    }

    fn drawn_rows(runtime: &rune::Runtime<UiState>) -> Vec<(String, f32, f32, rune::Color)> {
        let mut rows: Vec<_> = runtime
            .elements()
            .into_iter()
            .filter(|element| {
                !element.exiting
                    && element.role == "listitem"
                    && element
                        .key
                        .as_deref()
                        .is_some_and(|key| key.starts_with("row-"))
            })
            .map(|element| {
                (
                    element.key.unwrap_or_default(),
                    element.rect[1],
                    element.rect[3],
                    element.fill,
                )
            })
            .collect();
        rows.sort_by(|a, b| a.1.total_cmp(&b.1));
        rows
    }

    fn press(runtime: &mut rune::Runtime<UiState>, key: Key) -> bool {
        let mut handled = false;
        runtime.update(|state, tx| {
            handled = on_key(
                state,
                &KeyEvent {
                    key,
                    mods: rune::Mods::default(),
                },
                tx,
            );
        });
        settle_frames(runtime, 2);
        handled
    }

    fn runtime_press(runtime: &mut rune::Runtime<UiState>, key: Key) {
        runtime_press_mods(runtime, key, rune::Mods::default());
    }

    fn runtime_press_mods(runtime: &mut rune::Runtime<UiState>, key: Key, mods: rune::Mods) {
        runtime.key(KeyEvent { key, mods });
        settle_frames(runtime, 2);
    }

    fn running_dropdown_fixture() -> rune::Runtime<UiState> {
        let mut runtime = scroll_fixture();
        let (selection, _) = runtime.state.ready_selection().expect("demo models");
        let mut session = Session::new();
        let _ = session.handle(UiAction::SelectModels(selection));
        let _ = session.handle(UiAction::PickFile(demo_data::demo_input_path()));
        let action = fixture_start_action();
        let _ = session.handle(action);
        runtime.state.session = session;
        settle_frames(&mut runtime, 4);
        runtime
    }

    fn open_filter_dropdown(runtime: &mut rune::Runtime<UiState>) {
        runtime.update(|_, tx| tx.focus("filter-trigger", true));
        settle_frames(runtime, 4);
        runtime_press(runtime, Key::Enter);
        assert!(element(runtime, "filter-list").is_some());
        assert_eq!(focused_key(runtime).as_deref(), Some("filter-option-all"));
    }

    fn element(runtime: &rune::Runtime<UiState>, key: &str) -> Option<rune::ElementInfo> {
        runtime
            .elements()
            .into_iter()
            .find(|element| element.key.as_deref() == Some(key) && !element.exiting)
    }

    fn focused_key(runtime: &rune::Runtime<UiState>) -> Option<String> {
        runtime
            .elements()
            .into_iter()
            .find(|element| element.focused)
            .and_then(|element| element.key)
    }

    fn rest_on(runtime: &mut rune::Runtime<UiState>, key: &str) -> Option<(String, [f32; 4])> {
        let rect = element(runtime, key)?.rect;
        runtime.pointer_move(rect[0] + rect[2] * 0.5, rect[1] + rect[3] * 0.5);
        runtime.frame(1.0 / 60.0);
        runtime.frame(runtime.help_delay + 0.1);
        runtime
            .help_tooltip()
            .map(|(text, rect)| (text.to_owned(), rect))
    }

    fn a11y_find<'a>(
        value: &'a rune::rune_json::Value,
        key: &str,
    ) -> Option<&'a rune::rune_json::Value> {
        if value["key"] == key {
            return Some(value);
        }
        value["children"]
            .as_array()?
            .iter()
            .find_map(|child| a11y_find(child, key))
    }

    fn a11y_state(node: &rune::rune_json::Value, state: &str) -> bool {
        node["states"]
            .as_array()
            .is_some_and(|states| states.iter().any(|value| value == state))
    }

    fn filter_label_text(runtime: &rune::Runtime<UiState>) -> String {
        element(runtime, "filter-label")
            .and_then(|element| element.text)
            .unwrap_or_default()
    }

    fn option_has_check(runtime: &rune::Runtime<UiState>, key: &str) -> bool {
        let elements = runtime.elements();
        let Some(index) = elements
            .iter()
            .position(|element| element.key.as_deref() == Some(key) && !element.exiting)
        else {
            return false;
        };
        elements
            .iter()
            .any(|element| element.parent == Some(index) && element.text.as_deref() == Some("✓"))
    }

    fn option_ring_inside(runtime: &rune::Runtime<UiState>, key: &str) -> bool {
        let elements = runtime.elements();
        let Some(option) = elements
            .iter()
            .find(|element| element.key.as_deref() == Some(key) && !element.exiting)
        else {
            return false;
        };
        let [x, y, w, h] = option.rect;
        runtime.instances.iter().any(|instance| {
            instance.fill == [0.0; 4]
                && instance.border[3] > 0.0
                && instance.params[0] > 0.0
                && (instance.rect[0] - x).abs() < 0.75
                && (instance.rect[1] - y).abs() < 0.75
                && (instance.rect[2] - w).abs() < 0.75
                && (instance.rect[3] - h).abs() < 0.75
        })
    }

    struct SilentHost;

    impl WorkerHost for SilentHost {
        fn spawn(
            &mut self,
            _job_id: umayado_ui_model::session::JobId,
            _output: PathBuf,
            _actions: ActionSink,
        ) {
        }

        fn send(&mut self, _command: umayado_ui_model::protocol::HostCommand) {}

        fn force_kill(&mut self) {}
    }

    fn pause_fixture_recording(state: &mut UiState) {
        let (selection, _) = state.ready_selection().expect("demo models");
        let mut session = Session::new();
        let _ = session.handle(UiAction::SelectModels(selection));
        let _ = session.handle(UiAction::PickFile(demo_data::demo_input_path()));
        let action = fixture_start_action();
        let _ = session.handle(action);
        let _ = session.handle(UiAction::WorkerEvent(WorkerEvent::Paused));
        let _ = session.handle(UiAction::WorkerExited {
            code: Some(0),
            journal_exists: true,
        });
        assert!(matches!(session.state(), SessionState::Paused(_)));
        state.session = session;
    }

    #[test]
    fn speaker_filter_hides_other_lines_and_keeps_overlaps() {
        let mut runtime = scroll_fixture();
        let total = runtime.state.projection.rows().len();
        assert_eq!(runtime.state.shown.len(), total);
        runtime.update(|state, _| state.toggle_speaker(2));
        settle_frames(&mut runtime, 4);
        let rows = runtime.state.projection.rows();
        let expected: Vec<usize> = rows
            .iter()
            .enumerate()
            .filter(|(_, row)| match &row.speaker {
                RowSpeaker::Single(speaker) => *speaker == 2,
                RowSpeaker::Overlap(speakers) => speakers.contains(&2),
                _ => false,
            })
            .map(|(index, _)| index)
            .collect();
        assert_eq!(runtime.state.shown, expected);
        assert!(expected.len() < total);
        assert!(expected.iter().any(|&index| {
            matches!(&rows[index].speaker, RowSpeaker::Overlap(speakers) if speakers.contains(&2))
        }));
        let hidden = rows
            .iter()
            .position(|row| row.speaker == RowSpeaker::Single(1))
            .unwrap();
        assert!(!runtime.state.shown.contains(&hidden));
        assert!(
            runtime
                .state
                .shown
                .iter()
                .all(|&index| rows[index].speaker != RowSpeaker::Unknown)
        );
        runtime.update(|state, _| state.clear_speaker_filter());
        settle_frames(&mut runtime, 4);
        assert_eq!(runtime.state.shown, (0..total).collect::<Vec<_>>());
    }

    #[test]
    fn arrow_keys_move_the_selection_only_through_shown_lines() {
        let mut runtime = scroll_fixture();
        runtime.update(|state, _| state.toggle_speaker(2));
        runtime.update(|_, tx| tx.scroll_to_y("transcript", 0.0));
        settle_frames(&mut runtime, 4);
        let ids = shown_ids(&runtime);
        assert!(ids.len() > 2);
        assert!(
            runtime
                .state
                .shown
                .windows(2)
                .any(|pair| pair[1] > pair[0] + 1)
        );
        runtime.update(|state, _| state.selected = None);
        assert!(press(&mut runtime, Key::Down));
        assert_eq!(runtime.state.selected, Some(ids[0]));
        for expected in &ids[1..] {
            assert!(press(&mut runtime, Key::Down));
            assert_eq!(runtime.state.selected, Some(*expected));
        }
        assert!(press(&mut runtime, Key::Down));
        assert_eq!(runtime.state.selected, Some(*ids.last().unwrap()));
        assert!(press(&mut runtime, Key::Up));
        assert_eq!(runtime.state.selected, Some(ids[ids.len() - 2]));
        assert!(press(&mut runtime, Key::Text("j".to_owned())));
        assert_eq!(runtime.state.selected, Some(ids[ids.len() - 3]));
        assert!(press(&mut runtime, Key::Text("k".to_owned())));
        assert_eq!(runtime.state.selected, Some(ids[ids.len() - 2]));
    }

    #[test]
    fn settings_jk_direction_applies_at_once_and_is_saved() {
        let dir =
            std::env::temp_dir().join(format!("umayado-gui-jk-direction-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let settings_path = dir.join("settings.txt");
        let spec = rune::AppSpec::without_init("test", (1000.0, 700.0), view);
        let handle = rune::App::new(spec).handle();
        let mut state = UiState::new(
            handle,
            host_for(true),
            None,
            false,
            Some(settings_path.clone()),
        );
        state.load_completed_fixture();
        let mut runtime =
            rune::Runtime::new(state, view, (1000.0, 700.0), rune::Env::new(true, 1.0));
        settle_frames(&mut runtime, 4);
        let ids = shown_ids(&runtime);
        runtime.update(|state, _| state.selected = Some(ids[1]));
        settle_frames(&mut runtime, 4);
        assert!(press(&mut runtime, Key::Text("j".into())));
        assert_eq!(runtime.state.selected, Some(ids[0]));
        assert!(press(&mut runtime, Key::Text("k".into())));
        assert_eq!(runtime.state.selected, Some(ids[1]));

        open_settings(&mut runtime, SettingsSection::Controls);
        assert!(element(&runtime, "controls-settings").is_some());
        assert_eq!(
            element(&runtime, "jk-up-down").unwrap().label.as_deref(),
            Some("j で上、k で下")
        );
        assert_eq!(
            element(&runtime, "jk-down-up").unwrap().label.as_deref(),
            Some("j で下、k で上")
        );
        runtime.click("jk-down-up");
        settle_frames(&mut runtime, 4);
        assert_eq!(runtime.state.settings.jk_direction, JkDirection::JDownKUp);
        let saved = settings_file::load(&settings_path).unwrap();
        assert_eq!(saved.jk_direction, JkDirection::JDownKUp);
        assert!(saved.encode().contains("jk_direction=j-down\n"));
        close_settings(&mut runtime);
        assert!(press(&mut runtime, Key::Text("j".into())));
        assert_eq!(runtime.state.selected, Some(ids[2]));
        assert!(press(&mut runtime, Key::Text("k".into())));
        assert_eq!(runtime.state.selected, Some(ids[1]));

        let restarted = UiState::new(
            rune::App::new(rune::AppSpec::without_init("test", (1000.0, 700.0), view)).handle(),
            host_for(true),
            None,
            false,
            Some(settings_path.clone()),
        );
        assert_eq!(restarted.settings.jk_direction, JkDirection::JDownKUp);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_hidden_selection_moves_to_the_nearest_shown_line_before_it() {
        let mut runtime = scroll_fixture();
        let rows = runtime.state.projection.rows();
        let hidden_index = rows
            .iter()
            .position(|row| row.speaker == RowSpeaker::Single(3))
            .unwrap();
        let hidden_id = rows[hidden_index].id;
        let expected = rows[..hidden_index]
            .iter()
            .enumerate()
            .rev()
            .find(|(_, row)| match &row.speaker {
                RowSpeaker::Single(speaker) => *speaker == 2,
                RowSpeaker::Overlap(speakers) => speakers.contains(&2),
                _ => false,
            })
            .map(|(index, _)| rows[index].id);
        assert!(expected.is_some());
        assert!(matches!(rows[0].speaker, RowSpeaker::Single(1)));
        let first_hidden = rows[0].id;
        runtime.update(|state, _| state.selected = Some(hidden_id));
        runtime.update(|state, _| state.toggle_speaker(2));
        settle_frames(&mut runtime, 4);
        assert_eq!(runtime.state.selected, expected);

        runtime.update(|state, _| {
            state.clear_speaker_filter();
            state.selected = Some(first_hidden);
        });
        runtime.update(|state, _| state.toggle_speaker(2));
        settle_frames(&mut runtime, 4);
        assert_eq!(runtime.state.selected, None);
    }

    #[test]
    fn rows_rebuilt_by_new_turns_keep_the_filter() {
        let mut runtime = scroll_fixture();
        runtime.update(|state, _| state.toggle_speaker(2));
        settle_frames(&mut runtime, 4);
        let version_before = runtime.state.rows_version;
        let last_end = runtime
            .state
            .projection
            .rows()
            .last()
            .map(|row| row.span.end())
            .unwrap();
        let start = last_end.after(u64::from(RATE));
        let end = start.after(u64::from(RATE));
        let span = Span::new(start, end).unwrap();
        let settled = WorkerEvent::TurnsSettled(umayado_ui_model::projection::SettledTurns {
            turns: vec![umayado_core::speakers::Turn { span, speaker: 2 }],
            watermark: end,
        });
        runtime.update(|state, _| state.dispatch(UiAction::WorkerEvent(settled)));
        settle_frames(&mut runtime, 4);
        assert!(!runtime.state.speaker_filter.is_all());
        assert_ne!(runtime.state.rows_version, version_before);
        let rows = runtime.state.projection.rows();
        let expected: Vec<usize> = rows
            .iter()
            .enumerate()
            .filter(|(_, row)| match &row.speaker {
                RowSpeaker::Single(speaker) => *speaker == 2,
                RowSpeaker::Overlap(speakers) => speakers.contains(&2),
                _ => false,
            })
            .map(|(index, _)| index)
            .collect();
        assert_eq!(runtime.state.shown, expected);
        assert!(!expected.is_empty());
        assert!(expected.len() < rows.len());
    }

    #[test]
    fn appended_rows_while_filtered_respect_the_filter() {
        let mut runtime = scroll_fixture();
        runtime.update(|state, _| state.toggle_speaker(2));
        settle_frames(&mut runtime, 4);
        let rows_before = runtime.state.projection.rows().len();
        let shown_before = runtime.state.shown.clone();
        bump_rows(&mut runtime, 3);
        let rows = runtime.state.projection.rows();
        assert_eq!(rows.len(), rows_before + 3);
        assert_eq!(runtime.state.shown, shown_before);
        assert!(
            rows[rows_before..]
                .iter()
                .all(|row| !runtime.state.speaker_filter.admits(&row.speaker))
        );
        let total = rows.len();
        runtime.update(|state, _| state.clear_speaker_filter());
        settle_frames(&mut runtime, 4);
        assert_eq!(runtime.state.shown, (0..total).collect::<Vec<_>>());
    }

    #[test]
    fn a_filtered_single_line_split_by_new_turns_updates_drawn_rows_and_selection() {
        fn piece(start: u64, end: u64) -> Span {
            Span::new(SamplePos::new(start), SamplePos::new(end)).unwrap()
        }

        let first = "最初の短い文。";
        let second = "これは二つ目の長い文で、折り返しの行数が変わることを確かめるために十分な長さにしておきます。";
        let heard = umayado_core::speakers::Recognition::from_pieces(
            format!("{first}{second}"),
            &[
                (piece(0, 16_000), first.to_owned()),
                (piece(16_000, 32_000), second.to_owned()),
            ],
        );
        let spec = rune::AppSpec::without_init("test", (1000.0, 700.0), view);
        let handle = rune::App::new(spec).handle();
        let mut state = UiState::new(handle, host_for(true), None, false, None);
        state.load_completed_fixture();
        state.reset_transcript(Mode::Diarized);
        state.toggle_speaker(1);
        state.projection.apply(Fact::RegionHeard(
            umayado_ui_model::projection::HeardRegion {
                span: piece(0, 32_000),
                heard,
            },
        ));
        state.projection.apply(Fact::TurnsSettled(
            umayado_ui_model::projection::SettledTurns {
                turns: vec![umayado_core::speakers::Turn {
                    span: piece(0, 32_000),
                    speaker: 0,
                }],
                watermark: SamplePos::new(32_000),
            },
        ));
        state.refresh_shown();
        state.rows_version = state.rows_version.wrapping_add(1);
        state.selected = Some(RowKey { region: 0, line: 0 });
        let mut runtime =
            rune::Runtime::new(state, view, (1000.0, 700.0), rune::Env::new(true, 1.0));
        settle_frames(&mut runtime, 4);
        assert_eq!(runtime.state.shown.len(), 1);
        assert_eq!(runtime.state.speakers, vec![1]);
        let before = drawn_rows(&runtime);
        assert_eq!(before.len(), 1);
        assert_eq!(before[0].0, "row-0-0");
        let selected_fill = before[0].3;
        let original_height = before[0].2;

        runtime.update(|state, _| {
            state.dispatch(UiAction::WorkerEvent(WorkerEvent::TurnsSettled(
                umayado_ui_model::projection::SettledTurns {
                    turns: vec![
                        umayado_core::speakers::Turn {
                            span: piece(0, 32_000),
                            speaker: 0,
                        },
                        umayado_core::speakers::Turn {
                            span: piece(16_000, 32_000),
                            speaker: 1,
                        },
                    ],
                    watermark: SamplePos::new(32_000),
                },
            )));
        });
        settle_frames(&mut runtime, 20);
        assert_eq!(runtime.state.shown.len(), 2);
        assert_eq!(runtime.state.speakers, vec![1, 2]);
        let after = drawn_rows(&runtime);
        let keys: Vec<&str> = after.iter().map(|(key, _, _, _)| key.as_str()).collect();
        assert_eq!(keys, vec!["row-0-0", "row-0-1"]);
        assert!(after[0].1 < after[1].1, "drawn rows out of order");
        assert!(
            after[0].2 < original_height,
            "first line did not shrink: {original_height} -> {}",
            after[0].2
        );
        assert!(
            after[1].2 > after[0].2,
            "second line should wrap taller: {} vs {}",
            after[1].2,
            after[0].2
        );
        assert_eq!(
            after[0].3, selected_fill,
            "selection moved off the first drawn line"
        );
        assert_ne!(after[1].3, selected_fill, "second line drawn as selected");
        assert_eq!(runtime.state.selected, Some(RowKey { region: 0, line: 0 }));
    }

    #[test]
    fn the_saved_txt_is_unchanged_by_the_filter() {
        let mut runtime = scroll_fixture();
        let before_txt = runtime.state.projection.render_final_txt();
        assert!(before_txt.is_some());
        let before_rows = runtime.state.projection.rows().to_vec();
        runtime.update(|state, _| state.toggle_speaker(2));
        runtime.update(|state, _| state.toggle_speaker(3));
        settle_frames(&mut runtime, 4);
        runtime.update(|state, _| state.clear_speaker_filter());
        settle_frames(&mut runtime, 4);
        assert_eq!(runtime.state.projection.render_final_txt(), before_txt);
        assert_eq!(runtime.state.projection.rows(), before_rows.as_slice());
    }

    #[test]
    fn speaker_filter_dropdown_toggles_speakers_and_stays_open() {
        let mut runtime = scroll_fixture();
        let trigger = runtime
            .find_by_role("combobox", "話者で絞り込み")
            .expect("filter trigger");
        assert_eq!(trigger.expanded, Some(false));
        assert_eq!(filter_label_text(&runtime), "全員");
        assert!(trigger.rect[2] <= 130.0);

        runtime.click("filter-trigger");
        settle_frames(&mut runtime, 4);
        assert_eq!(
            element(&runtime, "filter-trigger").unwrap().expanded,
            Some(true)
        );
        let tree = runtime.accessibility_json();
        let list = a11y_find(&tree, "filter-list").expect("listbox");
        assert_eq!(list["role"], "list-box");
        assert_eq!(list["name"], "話者で絞り込み");
        assert!(a11y_state(
            a11y_find(&tree, "filter-option-all").unwrap(),
            "selected"
        ));
        assert!(!a11y_state(
            a11y_find(&tree, "filter-option-speaker-1").unwrap(),
            "selected"
        ));

        runtime.click("filter-option-speaker-1");
        settle_frames(&mut runtime, 4);
        runtime.click("filter-option-speaker-2");
        settle_frames(&mut runtime, 4);
        assert!(
            element(&runtime, "filter-list").is_some(),
            "list closed after picking"
        );
        assert_eq!(filter_label_text(&runtime), "話者1, 話者2");
        assert!(element(&runtime, "filter-trigger").unwrap().rect[2] <= 130.0);
        let tree = runtime.accessibility_json();
        let trigger = a11y_find(&tree, "filter-trigger").unwrap();
        assert_eq!(trigger["name"], "話者で絞り込み");
        assert_eq!(trigger["value"], "話者1, 話者2");
        assert!(a11y_state(trigger, "expanded"));
        assert_eq!(trigger["hasPopup"], "listbox");
        assert!(a11y_state(
            a11y_find(&tree, "filter-option-speaker-1").unwrap(),
            "selected"
        ));
        assert!(a11y_state(
            a11y_find(&tree, "filter-option-speaker-2").unwrap(),
            "selected"
        ));
        assert!(!a11y_state(
            a11y_find(&tree, "filter-option-speaker-3").unwrap(),
            "selected"
        ));
        assert!(!a11y_state(
            a11y_find(&tree, "filter-option-all").unwrap(),
            "selected"
        ));

        runtime.click("filter-option-speaker-3");
        settle_frames(&mut runtime, 4);
        assert_eq!(filter_label_text(&runtime), "話者1, 話者2, 他");
        runtime.click("filter-option-all");
        settle_frames(&mut runtime, 4);
        assert!(
            element(&runtime, "filter-list").is_some(),
            "all closed the list"
        );
        assert_eq!(filter_label_text(&runtime), "全員");
        assert!(a11y_state(
            a11y_find(&runtime.accessibility_json(), "filter-option-all").unwrap(),
            "selected"
        ));
        runtime.click("filter-option-speaker-2");
        settle_frames(&mut runtime, 4);
        assert_eq!(filter_label_text(&runtime), "話者2");
    }

    #[test]
    fn speaker_filter_focus_ring_follows_keyboard_not_pointer() {
        let mut runtime = scroll_fixture();
        runtime.click("filter-trigger");
        settle_frames(&mut runtime, 4);
        let option = element(&runtime, "filter-option-all").expect("first option");
        assert!(option.focused);
        assert!(!option.focus_visible, "mouse open showed a focus ring");
        runtime.pointer_down(500.0, 400.0);
        runtime.pointer_up(500.0, 400.0);
        settle_frames(&mut runtime, 4);
        let trigger = element(&runtime, "filter-trigger").expect("trigger");
        assert!(trigger.focused);
        assert!(!trigger.focus_visible, "mouse close showed a focus ring");
        runtime_press(&mut runtime, Key::Enter);
        let option = element(&runtime, "filter-option-all").expect("first option");
        assert!(option.focused);
        assert!(
            option.focus_visible,
            "Enter after a mouse close hid the focus ring"
        );

        let mut runtime = scroll_fixture();
        runtime.update(|_, tx| tx.focus("filter-trigger", true));
        settle_frames(&mut runtime, 4);
        runtime_press(&mut runtime, Key::Enter);
        let option = element(&runtime, "filter-option-all").expect("first option");
        assert!(option.focused);
        assert!(option.focus_visible, "keyboard open hid the focus ring");
        runtime_press(&mut runtime, Key::Escape);
        let trigger = element(&runtime, "filter-trigger").expect("trigger");
        assert!(trigger.focused);
        assert!(trigger.focus_visible, "keyboard close hid the focus ring");

        let mut runtime = scroll_fixture();
        runtime.update(|_, tx| tx.focus("filter-trigger", true));
        settle_frames(&mut runtime, 4);
        runtime.click("filter-trigger");
        settle_frames(&mut runtime, 4);
        let option = element(&runtime, "filter-option-all").expect("first option");
        assert!(
            !option.focus_visible,
            "pointer open kept keyboard focus visible"
        );

        let mut runtime = scroll_fixture();
        runtime.click("filter-trigger");
        settle_frames(&mut runtime, 4);
        runtime_press(&mut runtime, Key::Escape);
        let trigger = element(&runtime, "filter-trigger").expect("trigger");
        assert!(trigger.focused);
        assert!(
            trigger.focus_visible,
            "Escape after a mouse open hid the focus ring"
        );
    }

    #[test]
    fn speaker_filter_selected_option_uses_accent_fill_and_check_mark() {
        let mut runtime = scroll_fixture();
        runtime.update(|state, _| {
            state.toggle_speaker(1);
            state.toggle_speaker(2);
        });
        settle_frames(&mut runtime, 4);
        let resolved = runtime.state.settings.view.theme.resolve(true);
        let t = resolved.tokens;
        runtime.click("filter-trigger");
        settle_frames(&mut runtime, 4);
        let one = element(&runtime, "filter-option-speaker-1").unwrap();
        let two = element(&runtime, "filter-option-speaker-2").unwrap();
        let three = element(&runtime, "filter-option-speaker-3").unwrap();
        let all = element(&runtime, "filter-option-all").unwrap();
        assert_eq!(one.effective_fill, Some(color(t.accent_surface)));
        assert_eq!(two.effective_fill, Some(color(t.accent_surface)));
        assert_eq!(three.effective_fill, Some(color(t.bg_elevated)));
        assert_eq!(all.effective_fill, Some(color(t.bg_elevated)));
        assert!(!option_has_check(&runtime, "filter-option-all"));
        assert!(option_has_check(&runtime, "filter-option-speaker-1"));
        assert!(option_has_check(&runtime, "filter-option-speaker-2"));
        assert!(!option_has_check(&runtime, "filter-option-speaker-3"));

        let one_rect = one.rect;
        runtime.pointer_move(
            one_rect[0] + one_rect[2] * 0.5,
            one_rect[1] + one_rect[3] * 0.5,
        );
        settle_frames(&mut runtime, 4);
        assert_eq!(
            element(&runtime, "filter-option-speaker-1")
                .unwrap()
                .effective_fill,
            Some(color(t.accent_surface)),
            "selected hover changed its fill"
        );
        let three_rect = three.rect;
        runtime.pointer_move(
            three_rect[0] + three_rect[2] * 0.5,
            three_rect[1] + three_rect[3] * 0.5,
        );
        settle_frames(&mut runtime, 4);
        assert_eq!(
            element(&runtime, "filter-option-speaker-3")
                .unwrap()
                .effective_fill,
            Some(color(resolved.flat(t.bg_elevated, Interaction::Hover).fill)),
            "unselected hover did not use the flat hover fill"
        );
    }

    #[test]
    fn speaker_filter_focus_ring_is_inside_every_focused_option() {
        let mut runtime = scroll_fixture();
        let mut last_end = runtime
            .state
            .projection
            .rows()
            .last()
            .map(|row| row.span.end())
            .unwrap();
        let mut facts = Vec::new();
        let mut turns = Vec::new();
        for index in 0..10u64 {
            let start = last_end.index() + (index + 1) * 32_000;
            let span = Span::new(SamplePos::new(start), SamplePos::new(start + 16_000)).unwrap();
            facts.push(Fact::RegionHeard(
                umayado_ui_model::projection::HeardRegion {
                    span,
                    heard: umayado_core::speakers::Recognition::from(format!(
                        "追加の発話{}",
                        index + 1
                    )),
                },
            ));
            turns.push(umayado_core::speakers::Turn {
                span,
                speaker: u32::try_from(index).unwrap() + 4,
            });
        }
        last_end = turns.last().unwrap().span.end();
        facts.push(Fact::TurnsSettled(
            umayado_ui_model::projection::SettledTurns {
                turns,
                watermark: last_end,
            },
        ));
        runtime.update(|state, _| {
            state.projection.ingest(facts);
            state.refresh_shown();
            state.rows_version = state.rows_version.wrapping_add(1);
        });
        settle_frames(&mut runtime, 4);
        runtime.update(|_, tx| tx.focus("filter-trigger", true));
        settle_frames(&mut runtime, 4);
        runtime_press(&mut runtime, Key::Enter);
        let focused = focused_key(&runtime).expect("focused option");
        assert!(
            option_ring_inside(&runtime, &focused),
            "first option ring clipped"
        );
        runtime_press(&mut runtime, Key::Down);
        let focused = focused_key(&runtime).expect("focused option");
        assert!(
            option_ring_inside(&runtime, &focused),
            "middle option ring clipped"
        );
        runtime_press(&mut runtime, Key::End);
        let focused = focused_key(&runtime).expect("focused option");
        assert!(
            option_ring_inside(&runtime, &focused),
            "last option ring clipped"
        );
    }

    #[test]
    fn speaker_filter_short_label_fits_two_digit_speakers_at_640_while_running() {
        let mut runtime = running_dropdown_fixture();
        runtime.update(|state, _| {
            append_speaker_turns(state, &(4..=15).collect::<Vec<_>>());
            state.toggle_speaker(10);
            state.toggle_speaker(11);
            state.toggle_speaker(12);
        });
        settle_frames(&mut runtime, 4);
        assert_eq!(filter_label_text(&runtime), "話者10, 話者11, 他");
        runtime.set_viewport((640.0, 700.0), 1.0);
        settle_frames(&mut runtime, 4);
        assert!(matches!(
            runtime.state.session.state(),
            SessionState::Running(_)
        ));
        let trigger = element(&runtime, "filter-trigger").expect("trigger");
        assert!(trigger.rect[2] <= 160.0);
        assert!(trigger.rect[0] + trigger.rect[2] <= 640.0);
        let label = element(&runtime, "filter-label").expect("label");
        assert_eq!(label.text.as_deref(), Some("話者10, 話者11, 他"));
        assert!(!label.text_cut, "two-digit speaker label was cut off");

        runtime.update(|state, _| {
            state.clear_speaker_filter();
            state.toggle_speaker(1);
            state.toggle_speaker(2);
            state.toggle_speaker(10);
        });
        settle_frames(&mut runtime, 4);
        assert_eq!(filter_label_text(&runtime), "話者1, 話者2, 他");
        runtime.update(|state, _| {
            state.clear_speaker_filter();
            state.toggle_speaker(11);
            state.toggle_speaker(10);
        });
        settle_frames(&mut runtime, 4);
        assert_eq!(filter_label_text(&runtime), "話者10, 話者11");
    }

    #[test]
    fn speaker_filter_help_lists_all_selected_speakers_and_hides_while_open() {
        let mut runtime = scroll_fixture();
        assert!(rest_on(&mut runtime, "filter-trigger").is_none());
        assert!(element(&runtime, "filter-trigger").unwrap().help.is_none());

        runtime.update(|state, _| state.toggle_speaker(2));
        settle_frames(&mut runtime, 4);
        assert_eq!(
            element(&runtime, "filter-trigger").unwrap().help.as_deref(),
            Some("話者2")
        );
        let (text, _) = rest_on(&mut runtime, "filter-trigger").expect("one speaker tooltip");
        assert_eq!(text, "話者2");

        runtime.update(|state, _| {
            state.toggle_speaker(1);
            state.toggle_speaker(3);
        });
        settle_frames(&mut runtime, 4);
        let (text, _) = rest_on(&mut runtime, "filter-trigger").expect("many speaker tooltip");
        assert_eq!(text, "話者1, 話者2, 話者3");

        runtime.click("filter-trigger");
        settle_frames(&mut runtime, 4);
        assert!(element(&runtime, "filter-list").is_some());
        assert!(element(&runtime, "filter-trigger").unwrap().help.is_none());
        assert!(rest_on(&mut runtime, "filter-trigger").is_none());
    }

    #[test]
    fn speaker_filter_help_wraps_many_speakers_inside_the_window() {
        let mut runtime = running_dropdown_fixture();
        runtime.update(|state, _| {
            append_speaker_turns(state, &(4..=40).collect::<Vec<_>>());
            for speaker in 1..=40 {
                state.toggle_speaker(speaker);
            }
        });
        settle_frames(&mut runtime, 4);
        runtime.set_viewport((640.0, 700.0), 1.0);
        settle_frames(&mut runtime, 4);
        let (text, rect) = rest_on(&mut runtime, "filter-trigger").expect("tooltip");
        assert!(text.starts_with("話者1, 話者2,"), "{text}");
        assert!(text.ends_with("話者40"), "{text}");
        assert!(rect[0] >= 0.0 && rect[1] >= 0.0, "{rect:?}");
        assert!(rect[0] + rect[2] <= 640.0, "{rect:?}");
        assert!(rect[1] + rect[3] <= 700.0, "{rect:?}");
        assert!(rect[3] > 30.0, "many speakers did not wrap: {rect:?}");
    }

    #[test]
    fn speaker_filter_a11y_value_is_the_full_list_without_a_duplicate_description() {
        let mut runtime = scroll_fixture();
        runtime.update(|state, _| {
            state.toggle_speaker(1);
            state.toggle_speaker(2);
            state.toggle_speaker(3);
        });
        settle_frames(&mut runtime, 4);
        let tree = runtime.accessibility_json();
        let trigger = a11y_find(&tree, "filter-trigger").expect("trigger");
        assert_eq!(trigger["name"], "話者で絞り込み");
        assert_eq!(trigger["value"], "話者1, 話者2, 話者3");
        assert!(
            trigger["description"]
                .as_str()
                .is_none_or(|description| description.is_empty()),
            "{trigger:?}"
        );

        runtime.click("filter-trigger");
        settle_frames(&mut runtime, 4);
        let tree = runtime.accessibility_json();
        let trigger = a11y_find(&tree, "filter-trigger").expect("trigger");
        assert_eq!(trigger["value"], "話者1, 話者2, 話者3");
        assert!(
            trigger["description"]
                .as_str()
                .is_none_or(|description| description.is_empty()),
            "{trigger:?}"
        );
    }

    #[test]
    fn speaker_filter_help_look_uses_the_app_theme_tokens() {
        let mut runtime = scroll_fixture();
        let theme = ThemeSelection {
            mode: ThemeMode::Light,
            palette: PaletteId::Standard,
        };
        runtime.update(|state, _| state.settings.view.theme = theme);
        settle_frames(&mut runtime, 4);
        let resolved = theme.resolve(true);
        let t = resolved.tokens;
        let look = runtime.core().help_look();
        assert_eq!(look.fill, color(t.bg_elevated));
        assert_eq!(look.ink, color(t.ink_primary));
        assert_eq!(look.font, TextStyle::new(12.0, 500.0).lh(16.0));
    }

    #[test]
    fn speaker_filter_dropdown_keyboard_dismissal_and_focus_return() {
        let mut runtime = scroll_fixture();
        runtime.update(|_, tx| tx.focus("filter-trigger", true));
        settle_frames(&mut runtime, 4);
        assert_eq!(focused_key(&runtime).as_deref(), Some("filter-trigger"));

        runtime_press(&mut runtime, Key::Enter);
        assert!(
            element(&runtime, "filter-list").is_some(),
            "Enter did not open"
        );
        assert_eq!(focused_key(&runtime).as_deref(), Some("filter-option-all"));
        runtime_press(&mut runtime, Key::Down);
        assert_eq!(
            focused_key(&runtime).as_deref(),
            Some("filter-option-speaker-1")
        );
        runtime_press(&mut runtime, Key::Text(" ".into()));
        assert!(
            element(&runtime, "filter-list").is_some(),
            "Space closed the list"
        );
        assert_eq!(filter_label_text(&runtime), "話者1");
        runtime_press(&mut runtime, Key::Down);
        assert_eq!(
            focused_key(&runtime).as_deref(),
            Some("filter-option-speaker-2")
        );
        runtime_press(&mut runtime, Key::Enter);
        assert_eq!(filter_label_text(&runtime), "話者1, 話者2");
        assert!(
            element(&runtime, "filter-list").is_some(),
            "Enter closed the list"
        );
        runtime_press(&mut runtime, Key::Up);
        assert_eq!(
            focused_key(&runtime).as_deref(),
            Some("filter-option-speaker-1")
        );

        runtime_press(&mut runtime, Key::Escape);
        assert!(
            element(&runtime, "filter-list").is_none(),
            "Escape did not close"
        );
        assert_eq!(
            element(&runtime, "filter-trigger").unwrap().expanded,
            Some(false)
        );
        assert_eq!(focused_key(&runtime).as_deref(), Some("filter-trigger"));

        runtime_press(&mut runtime, Key::Text(" ".into()));
        assert!(
            element(&runtime, "filter-list").is_some(),
            "Space did not open"
        );
        runtime.pointer_down(500.0, 400.0);
        runtime.pointer_up(500.0, 400.0);
        settle_frames(&mut runtime, 4);
        assert!(
            element(&runtime, "filter-list").is_none(),
            "outside click did not close"
        );
        assert_eq!(
            element(&runtime, "filter-trigger").unwrap().expanded,
            Some(false)
        );
    }

    #[test]
    fn speaker_filter_tab_and_shift_tab_close_list_and_return_focus() {
        for mods in [rune::Mods::default(), rune::Mods::SHIFT] {
            let mut runtime = running_dropdown_fixture();
            open_filter_dropdown(&mut runtime);
            runtime_press_mods(&mut runtime, Key::Tab, mods);
            assert!(
                element(&runtime, "filter-list").is_none(),
                "Tab ({mods:?}) left the filter list open"
            );
            assert_eq!(
                focused_key(&runtime).as_deref(),
                Some("filter-trigger"),
                "Tab ({mods:?}) did not focus the filter control"
            );
        }
    }

    #[test]
    fn speaker_filter_tab_three_times_and_space_keep_job_running() {
        let mut runtime = running_dropdown_fixture();
        open_filter_dropdown(&mut runtime);
        for _ in 0..3 {
            runtime_press(&mut runtime, Key::Tab);
        }
        assert!(element(&runtime, "filter-list").is_none());
        assert!(matches!(
            runtime.state.session.state(),
            SessionState::Running(_)
        ));
        assert_eq!(focused_key(&runtime).as_deref(), Some("cancel-button"));
    }

    #[test]
    fn speaker_filter_shift_tab_three_times_and_space_do_not_cancel_job() {
        let mut runtime = running_dropdown_fixture();
        open_filter_dropdown(&mut runtime);
        for _ in 0..3 {
            runtime_press_mods(&mut runtime, Key::Tab, rune::Mods::SHIFT);
        }
        runtime_press(&mut runtime, Key::Text(" ".into()));
        assert!(
            element(&runtime, "filter-list").is_none(),
            "filter list stayed open after Shift+Tab x3 and Space"
        );
        assert!(
            !matches!(
                runtime.state.session.state(),
                SessionState::Cancelling { .. } | SessionState::Idle
            ),
            "Shift+Tab x3 and Space cancelled the running job"
        );
    }

    #[test]
    fn speaker_filter_closes_when_focus_leaves_the_list() {
        let mut runtime = running_dropdown_fixture();
        open_filter_dropdown(&mut runtime);
        runtime.update(|_, tx| tx.focus("settings-trigger", true));
        settle_frames(&mut runtime, 4);
        assert!(
            element(&runtime, "filter-list").is_none(),
            "filter list stayed open with focus outside"
        );
        assert_eq!(focused_key(&runtime).as_deref(), Some("settings-trigger"));

        let mut runtime = running_dropdown_fixture();
        runtime.update(|_, tx| tx.focus("filter-trigger", true));
        settle_frames(&mut runtime, 4);
        runtime.update(|state, _| state.set_filter_menu_open(true));
        settle_frames(&mut runtime, 4);
        assert!(element(&runtime, "filter-list").is_some());
        assert_eq!(focused_key(&runtime).as_deref(), Some("filter-trigger"));
        runtime.update(|_, tx| tx.focus("settings-trigger", true));
        settle_frames(&mut runtime, 4);
        assert!(
            element(&runtime, "filter-list").is_none(),
            "filter list stayed open after its control lost focus"
        );
        assert_eq!(focused_key(&runtime).as_deref(), Some("settings-trigger"));
    }

    #[test]
    fn speaker_filter_dropdown_blocks_transcript_shortcuts() {
        let mut runtime = scroll_fixture();
        let (selection, _) = runtime.state.ready_selection().expect("demo models");
        let mut session = Session::new();
        let _ = session.handle(UiAction::SelectModels(selection));
        let _ = session.handle(UiAction::PickFile(demo_data::demo_input_path()));
        let action = fixture_start_action();
        let _ = session.handle(action);
        runtime.state.session = session;
        let ids = shown_ids(&runtime);
        assert!(ids.len() >= 3);
        runtime.update(|state, _| state.selected = Some(ids[0]));
        settle_frames(&mut runtime, 4);
        let preset = runtime.state.settings.view.preset;

        assert!(press(&mut runtime, Key::Text("k".into())));
        assert_eq!(runtime.state.selected, Some(ids[1]));
        assert!(press(&mut runtime, Key::Text("j".into())));
        assert_eq!(runtime.state.selected, Some(ids[0]));

        runtime.update(|_, tx| tx.focus("filter-trigger", true));
        settle_frames(&mut runtime, 4);
        runtime_press(&mut runtime, Key::Enter);
        assert!(element(&runtime, "filter-list").is_some());

        for key in [
            Key::Text("j".into()),
            Key::Text("k".into()),
            Key::Up,
            Key::Down,
            Key::Text("1".into()),
            Key::Text("2".into()),
            Key::Text("3".into()),
            Key::Text(" ".into()),
        ] {
            assert!(
                press(&mut runtime, key.clone()),
                "{key:?} was not consumed while the filter list was open"
            );
        }
        assert!(
            matches!(runtime.state.session.state(), SessionState::Running(_)),
            "Space paused the transcript while the filter list was open"
        );
        assert_eq!(runtime.state.selected, Some(ids[0]));
        assert_eq!(runtime.state.settings.view.preset, preset);
        assert!(element(&runtime, "filter-list").is_some());

        assert!(press(&mut runtime, Key::Escape));
        assert!(element(&runtime, "filter-list").is_none());
        assert_eq!(
            element(&runtime, "filter-trigger").unwrap().expanded,
            Some(false)
        );
        assert!(press(&mut runtime, Key::Text("k".into())));
        assert_eq!(runtime.state.selected, Some(ids[1]));
    }

    #[test]
    fn speaker_filter_dropdown_limits_height_and_scrolls_many_speakers() {
        let mut runtime = scroll_fixture();
        let last_end = runtime
            .state
            .projection
            .rows()
            .last()
            .map(|row| row.span.end())
            .unwrap();
        let base = last_end.index();
        let mut facts = Vec::new();
        let mut turns = Vec::new();
        for index in 0..12u64 {
            let start = base + (index + 1) * 32_000;
            let span = Span::new(SamplePos::new(start), SamplePos::new(start + 16_000)).unwrap();
            facts.push(Fact::RegionHeard(
                umayado_ui_model::projection::HeardRegion {
                    span,
                    heard: umayado_core::speakers::Recognition::from(format!(
                        "追加の発話{}",
                        index + 1
                    )),
                },
            ));
            turns.push(umayado_core::speakers::Turn {
                span,
                speaker: u32::try_from(index).unwrap() + 4,
            });
        }
        let watermark = turns.last().unwrap().span.end();
        facts.push(Fact::TurnsSettled(
            umayado_ui_model::projection::SettledTurns { turns, watermark },
        ));
        runtime.update(|state, _| {
            state.projection.ingest(facts);
            state.refresh_shown();
            state.rows_version = state.rows_version.wrapping_add(1);
        });
        settle_frames(&mut runtime, 4);
        assert!(speakers_present(runtime.state.projection.rows()).len() > 8);
        runtime.update(|_, tx| tx.focus("filter-trigger", true));
        settle_frames(&mut runtime, 4);
        runtime_press(&mut runtime, Key::Enter);
        let list = element(&runtime, "filter-list").expect("listbox");
        assert!(
            list.rect[3] <= FILTER_LIST_MAX_HEIGHT + 16.0,
            "list height {} exceeds max",
            list.rect[3]
        );
        let index = runtime
            .tree
            .nodes
            .iter()
            .position(|node| node.named("filter-options"))
            .unwrap();
        let id = runtime.tree.nodes[index].id;
        let scroll = runtime.scroll.scrolls.get(&id).expect("filter scroll");
        assert!(
            scroll.max > 0.0,
            "many speakers did not scroll: max={}",
            scroll.max
        );
        runtime_press(&mut runtime, Key::End);
        assert!(
            focused_key(&runtime)
                .as_deref()
                .is_some_and(|key| key.starts_with("filter-option-speaker-"))
        );
    }

    #[test]
    fn choosing_another_recording_clears_the_speaker_filter() {
        let mut runtime = scroll_fixture();
        runtime.state.host = Box::new(SilentHost);
        runtime.update(|state, _| state.toggle_speaker(2));
        settle_frames(&mut runtime, 4);
        assert_eq!(filter_label_text(&runtime), "話者2");

        runtime.update(|state, _| {
            state.dispatch(UiAction::PickFile(PathBuf::from("demo/別の録音.m4a")));
        });
        settle_frames(&mut runtime, 4);
        assert!(
            runtime.state.speaker_filter.is_all(),
            "filter survived choosing another recording"
        );
        assert!(element(&runtime, "filter-trigger").is_none());

        runtime.update(|state, _| {
            state.start_job();
            let span = Span::new(SamplePos::ZERO, SamplePos::new(16_000)).unwrap();
            state.projection.apply(Fact::RegionHeard(
                umayado_ui_model::projection::HeardRegion {
                    span,
                    heard: umayado_core::speakers::Recognition::from("未判定".to_owned()),
                },
            ));
            state.refresh_shown();
            state.rows_version = state.rows_version.wrapping_add(1);
        });
        settle_frames(&mut runtime, 4);
        assert_eq!(runtime.state.shown, vec![0]);
        assert!(element(&runtime, "filter-trigger").is_none());
    }

    #[test]
    fn dropping_an_audio_file_while_the_list_is_open_takes_it_and_closes_the_list() {
        let mut runtime = scroll_fixture();
        runtime.state.host = Box::new(SilentHost);
        runtime.update(|state, _| state.toggle_speaker(2));
        runtime.update(|_, tx| tx.focus("filter-trigger", true));
        settle_frames(&mut runtime, 4);
        runtime_press(&mut runtime, Key::Enter);
        assert!(element(&runtime, "filter-list").is_some());

        runtime.drop_files(
            vec![PathBuf::from("demo/別の録音.m4a")],
            Some((500.0, 400.0)),
        );
        settle_frames(&mut runtime, 4);
        assert!(
            runtime
                .state
                .session
                .input()
                .is_some_and(|input| input.as_path().ends_with("別の録音.m4a")),
            "drop was swallowed while the filter list was open"
        );
        assert!(
            runtime.state.speaker_filter.is_all(),
            "filter survived choosing the dropped recording"
        );
        assert!(
            element(&runtime, "filter-list").is_none(),
            "list stayed open after the drop"
        );

        let mut rejected = scroll_fixture();
        rejected.update(|_, tx| tx.focus("filter-trigger", true));
        settle_frames(&mut rejected, 4);
        runtime_press(&mut rejected, Key::Enter);
        assert!(element(&rejected, "filter-list").is_some());
        rejected.drop_files(
            vec![PathBuf::from("one.wav"), PathBuf::from("two.wav")],
            Some((500.0, 400.0)),
        );
        settle_frames(&mut rejected, 4);
        assert_eq!(rejected.state.session.banner(), Some(Banner::ManyFiles));
        assert!(
            element(&rejected, "filter-list").is_none(),
            "list stayed open after a rejected drop"
        );
    }

    #[test]
    fn resuming_the_same_recording_keeps_the_speaker_filter() {
        let mut runtime = scroll_fixture();
        runtime.state.host = Box::new(SilentHost);
        runtime.update(|state, _| {
            pause_fixture_recording(state);
            state.toggle_speaker(2);
        });
        settle_frames(&mut runtime, 4);
        assert_eq!(filter_label_text(&runtime), "話者2");

        runtime.update(|state, _| state.dispatch(UiAction::Resume));
        settle_frames(&mut runtime, 4);
        assert!(matches!(
            runtime.state.session.state(),
            SessionState::Running(_)
        ));
        assert!(
            !runtime.state.speaker_filter.is_all(),
            "resuming the same recording dropped the filter"
        );
        assert_eq!(filter_label_text(&runtime), "話者2");
        assert!(element(&runtime, "filter-trigger").is_some());

        runtime.update(|state, _| {
            let span = Span::new(SamplePos::ZERO, SamplePos::new(16_000)).unwrap();
            state.projection.apply(Fact::RegionHeard(
                umayado_ui_model::projection::HeardRegion {
                    span,
                    heard: umayado_core::speakers::Recognition::from("再開".to_owned()),
                },
            ));
            state.refresh_shown();
            state.rows_version = state.rows_version.wrapping_add(1);
        });
        settle_frames(&mut runtime, 4);
        assert!(runtime.state.shown.is_empty());
    }

    #[test]
    fn discarding_the_transcript_clears_the_speaker_filter() {
        let mut runtime = scroll_fixture();
        runtime.state.host = Box::new(SilentHost);
        runtime.update(|state, _| {
            pause_fixture_recording(state);
            state.toggle_speaker(2);
        });
        settle_frames(&mut runtime, 4);
        runtime.update(|state, _| state.dispatch(UiAction::Cancel));
        settle_frames(&mut runtime, 4);
        assert_eq!(runtime.state.session.state(), &SessionState::Idle);
        assert!(
            runtime.state.speaker_filter.is_all(),
            "filter survived discarding the transcript"
        );
        assert!(runtime.state.projection.rows().is_empty());
        assert!(element(&runtime, "filter-trigger").is_none());
    }

    #[test]
    fn discarding_before_the_first_line_drops_the_filter_for_the_same_recording() {
        let mut runtime = scroll_fixture();
        runtime.state.host = Box::new(SilentHost);
        runtime.update(|state, _| {
            pause_fixture_recording(state);
            state.toggle_speaker(2);
        });
        runtime.update(|state, _| state.dispatch(UiAction::Resume));
        assert!(matches!(
            runtime.state.session.state(),
            SessionState::Running(_)
        ));
        assert!(runtime.state.projection.rows().is_empty());
        assert!(!runtime.state.speaker_filter.is_all());

        runtime.update(|state, _| state.dispatch(UiAction::Cancel));
        runtime.update(|state, _| {
            state.dispatch(UiAction::WorkerExited {
                code: Some(0),
                journal_exists: true,
            });
        });
        assert_eq!(runtime.state.session.state(), &SessionState::Idle);
        settle_frames(&mut runtime, 4);
        assert!(
            runtime.state.speaker_filter.is_all(),
            "filter survived discarding an empty resumed transcript"
        );

        runtime.update(|state, _| state.start_job());
        settle_frames(&mut runtime, 4);
        assert!(matches!(
            runtime.state.session.state(),
            SessionState::Running(_)
        ));
        assert!(
            runtime.state.speaker_filter.is_all(),
            "new run of the same recording kept the old filter"
        );
    }

    #[test]
    fn choosing_everyone_with_no_decided_speakers_closes_the_list_and_restores_shortcuts() {
        let mut runtime = scroll_fixture();
        runtime.state.host = Box::new(SilentHost);
        runtime.update(|state, _| {
            pause_fixture_recording(state);
            state.toggle_speaker(2);
        });
        runtime.update(|state, _| state.dispatch(UiAction::Resume));
        assert!(matches!(
            runtime.state.session.state(),
            SessionState::Running(_)
        ));
        runtime.update(|state, _| {
            let span = Span::new(SamplePos::ZERO, SamplePos::new(16_000)).unwrap();
            state.projection.apply(Fact::RegionHeard(
                umayado_ui_model::projection::HeardRegion {
                    span,
                    heard: umayado_core::speakers::Recognition::from("未判定".to_owned()),
                },
            ));
            state.refresh_shown();
            state.rows_version = state.rows_version.wrapping_add(1);
        });
        settle_frames(&mut runtime, 4);
        assert!(runtime.state.shown.is_empty());
        assert!(!runtime.state.speaker_filter.is_all());

        runtime.update(|_, tx| tx.focus("filter-trigger", true));
        settle_frames(&mut runtime, 4);
        runtime_press(&mut runtime, Key::Enter);
        assert!(element(&runtime, "filter-list").is_some());
        runtime.click("filter-option-all");
        settle_frames(&mut runtime, 4);
        assert!(runtime.state.speaker_filter.is_all());
        assert!(
            element(&runtime, "filter-trigger").is_none(),
            "control stayed with no speakers and no filter"
        );
        assert!(
            element(&runtime, "filter-list").is_none(),
            "list stayed on screen with no control"
        );
        assert_eq!(runtime.state.shown.len(), 1);
        assert!(
            press(&mut runtime, Key::Text("j".into())),
            "j was not handled after the list vanished"
        );
        assert!(
            runtime.state.selected.is_some(),
            "j stayed dead after the list vanished"
        );
        assert!(press(&mut runtime, Key::Text("k".into())));
        assert!(press(&mut runtime, Key::Text(" ".into())));
        assert!(
            matches!(runtime.state.session.state(), SessionState::Pausing(_)),
            "Space stayed dead after the list vanished"
        );
    }

    #[test]
    fn worker_failure_without_a_journal_closes_the_list_and_returns_to_setup() {
        let mut runtime = scroll_fixture();
        runtime.state.host = Box::new(SilentHost);
        runtime.update(|state, _| {
            pause_fixture_recording(state);
            state.toggle_speaker(2);
        });
        settle_frames(&mut runtime, 4);
        runtime.update(|state, _| state.dispatch(UiAction::Resume));
        settle_frames(&mut runtime, 4);
        assert!(matches!(
            runtime.state.session.state(),
            SessionState::Running(_)
        ));
        runtime.update(|_, tx| tx.focus("filter-trigger", true));
        settle_frames(&mut runtime, 4);
        runtime_press(&mut runtime, Key::Enter);
        assert!(element(&runtime, "filter-list").is_some());

        runtime.update(|state, _| {
            state.dispatch(UiAction::WorkerExited {
                code: Some(1),
                journal_exists: false,
            });
        });
        settle_frames(&mut runtime, 4);
        assert!(runtime.state.shows_workbench());
        assert!(element(&runtime, "workbench-screen").is_some());
        assert!(element(&runtime, "filter-trigger").is_none());
        assert!(
            element(&runtime, "filter-list").is_none(),
            "filter list stayed over the setup screen"
        );
        assert!(
            runtime.state.speaker_filter.is_all(),
            "abandoned transcript kept the filter"
        );
    }

    #[test]
    fn speaker_filter_control_appears_with_speakers_or_a_filter() {
        let runtime = scroll_fixture();
        assert!(element(&runtime, "filter-trigger").is_some());
        let spec = rune::AppSpec::without_init("test", (1000.0, 700.0), view);
        let handle = rune::App::new(spec).handle();
        let mut state = UiState::new(handle, host_for(true), None, false, None);
        state.load_completed_fixture();
        state.reset_transcript(Mode::Diarized);
        let mut empty = rune::Runtime::new(state, view, (1000.0, 700.0), rune::Env::new(true, 1.0));
        settle_frames(&mut empty, 4);
        assert!(element(&empty, "filter-trigger").is_none());

        empty.update(|state, _| state.toggle_speaker(2));
        settle_frames(&mut empty, 4);
        assert!(element(&empty, "filter-trigger").is_some());
        assert_eq!(filter_label_text(&empty), "話者2");
    }

    #[test]
    fn toolbar_shows_one_separator_without_primary_or_cancel() {
        let runtime = scroll_fixture();
        assert!(matches!(
            runtime.state.session.state(),
            SessionState::Completed { .. }
        ));
        let separators = runtime
            .elements()
            .into_iter()
            .filter(|element| {
                (element.rect[2] - 1.0).abs() < 0.05
                    && (element.rect[3] - 18.0).abs() < 0.05
                    && element.rect[1] < sidebar::RECORD_HEADER_HEIGHT
            })
            .count();
        assert_eq!(separators, 0, "the record header has no separator");
    }

    #[test]
    fn filtered_transcript_strip_shows_shown_of_total_lines() {
        let mut runtime = scroll_fixture();
        let total = runtime.state.projection.rows().len();
        let expected_all = format!("{total} 行");
        assert_eq!(
            element(&runtime, "row-count").unwrap().text.as_deref(),
            Some(expected_all.as_str())
        );
        runtime.update(|state, _| state.toggle_speaker(2));
        settle_frames(&mut runtime, 4);
        let shown = runtime.state.shown.len();
        assert!(shown < total);
        let expected_filtered = format!("{shown} / {total} 行");
        assert_eq!(
            element(&runtime, "row-count").unwrap().text.as_deref(),
            Some(expected_filtered.as_str())
        );
    }

    #[test]
    fn filtered_empty_transcript_shows_one_plain_line() {
        let spec = rune::AppSpec::without_init("test", (1000.0, 700.0), view);
        let handle = rune::App::new(spec).handle();
        let mut state = UiState::new(handle, host_for(true), None, false, None);
        state.load_completed_fixture();
        state.reset_transcript(Mode::Diarized);
        state.toggle_speaker(2);
        let mut runtime =
            rune::Runtime::new(state, view, (1000.0, 700.0), rune::Env::new(true, 1.0));
        settle_frames(&mut runtime, 4);
        assert!(runtime.state.shown.is_empty());
        assert_eq!(
            element(&runtime, "filter-empty").unwrap().text.as_deref(),
            Some("選んだ話者の行はまだありません")
        );
        assert!(element(&runtime, "filter-trigger").is_some());
        runtime.update(|state, _| state.clear_speaker_filter());
        settle_frames(&mut runtime, 4);
        assert!(element(&runtime, "filter-empty").is_none());
    }

    #[test]
    fn same_height_settings_round_trip_keeps_transcript_detached_without_shift() {
        let mut runtime = scroll_fixture();
        let (_, max) = transcript_scroll(&runtime);
        assert!(max > 160.0, "fixture must overflow: max={max}");

        runtime.wheel(500.0, 400.0, 0.25);
        settle_frames(&mut runtime, 4);
        let (saved, max_before) = transcript_scroll(&runtime);
        assert!(
            saved < max_before - 0.1,
            "expected near-bottom detached offset below {max_before}, got {saved}"
        );
        assert_eq!(runtime.scroll_pinned("transcript"), Some(false));

        open_settings(&mut runtime, SettingsSection::Appearance);
        let (during, _) = transcript_scroll(&runtime);
        assert!(
            (during - saved).abs() <= 0.05,
            "settings shifted detached offset: saved={saved} during={during}"
        );
        assert_eq!(runtime.scroll_pinned("transcript"), Some(false));

        close_settings(&mut runtime);
        let (restored, restored_max) = transcript_scroll(&runtime);
        assert_eq!(runtime.scroll_pinned("transcript"), Some(false));
        assert!(
            (restored - saved).abs() <= 0.05,
            "same-height round-trip shifted offset: saved={saved} restored={restored}"
        );
        assert!((restored_max - max_before).abs() <= 0.05);
    }

    #[test]
    fn resized_settings_round_trips_keep_detached_offset_and_never_repin() {
        let mut runtime = scroll_fixture();
        let (_, max_700) = transcript_scroll(&runtime);
        runtime.wheel(500.0, 400.0, 0.25);
        settle_frames(&mut runtime, 4);
        assert_eq!(runtime.scroll_pinned("transcript"), Some(false));

        open_settings(&mut runtime, SettingsSection::Appearance);
        runtime.set_viewport((1000.0, 800.0), 1.0);
        settle_frames(&mut runtime, 4);
        close_settings(&mut runtime);
        let (after_first, max_800) = transcript_scroll(&runtime);
        assert_eq!(runtime.scroll_pinned("transcript"), Some(false));
        assert!(
            max_800 < max_700 - 50.0,
            "taller viewport should shrink max scroll: {max_700} -> {max_800}"
        );
        assert!(
            (after_first - max_800).abs() <= 0.05,
            "resize should clamp detached offset to {max_800}, got {after_first}"
        );

        open_settings(&mut runtime, SettingsSection::Appearance);
        runtime.set_viewport((1000.0, 700.0), 1.0);
        settle_frames(&mut runtime, 4);
        close_settings(&mut runtime);
        let (after_second, max_back) = transcript_scroll(&runtime);
        assert_eq!(runtime.scroll_pinned("transcript"), Some(false));
        assert!(
            (max_back - max_700).abs() <= 0.05,
            "returning to 700 should restore max {max_700}, got {max_back}"
        );
        assert!(
            (after_second - after_first).abs() <= 0.05,
            "second round-trip jumped offset: {after_first} -> {after_second}"
        );
        assert!(
            after_second < max_back - 50.0,
            "detached offset jumped back to bottom: {after_second}/{max_back}"
        );

        bump_rows(&mut runtime, 5);
        let (after_append, max_append) = transcript_scroll(&runtime);
        assert_eq!(runtime.scroll_pinned("transcript"), Some(false));
        assert!(
            (after_append - after_first).abs() <= 0.05,
            "append moved detached offset: {after_first} -> {after_append}"
        );
        assert!(
            max_append > max_back + 5.0,
            "appended rows did not grow max: {max_back} -> {max_append}"
        );
    }

    #[test]
    fn sub_epsilon_detach_survives_settings_and_append() {
        let mut runtime = scroll_fixture();
        let (_, max_before) = transcript_scroll(&runtime);
        runtime.wheel(500.0, 400.0, 0.005);
        settle_frames(&mut runtime, 4);
        let (saved, _) = transcript_scroll(&runtime);
        assert!(
            (saved - max_before).abs() < 0.05,
            "sub-epsilon wheel should stay near {max_before}, got {saved}"
        );
        assert_eq!(runtime.scroll_pinned("transcript"), Some(false));

        open_settings(&mut runtime, SettingsSection::Appearance);
        close_settings(&mut runtime);
        let (restored, max_restored) = transcript_scroll(&runtime);
        assert_eq!(runtime.scroll_pinned("transcript"), Some(false));
        assert!(
            (restored - saved).abs() <= 0.05,
            "sub-epsilon offset jumped: saved={saved} restored={restored}"
        );

        bump_rows(&mut runtime, 5);
        let (after_append, max_append) = transcript_scroll(&runtime);
        assert_eq!(runtime.scroll_pinned("transcript"), Some(false));
        assert!(
            (after_append - saved).abs() <= 0.05,
            "sub-epsilon offset moved on append: saved={saved} after={after_append}"
        );
        assert!(
            max_append > max_restored + 5.0,
            "appended rows did not grow max: {max_restored} -> {max_append}"
        );
        assert!(
            after_append < max_append - 20.0,
            "sub-epsilon viewport jumped to tail: {after_append}/{max_append}"
        );
    }

    #[test]
    fn tail_follow_survives_settings_resize_and_appended_rows() {
        let mut runtime = scroll_fixture();
        runtime.update(|_, tx| tx.scroll_to_bottom_instant("transcript"));
        settle_frames(&mut runtime, 4);
        let (tail, tail_max) = transcript_scroll(&runtime);
        assert_eq!(runtime.scroll_pinned("transcript"), Some(true));
        assert!((tail - tail_max).abs() <= 0.05);

        open_settings(&mut runtime, SettingsSection::Appearance);
        runtime.set_viewport((1000.0, 800.0), 1.0);
        settle_frames(&mut runtime, 4);
        assert_eq!(runtime.scroll_pinned("transcript"), Some(true));
        runtime.set_viewport((1000.0, 700.0), 1.0);
        settle_frames(&mut runtime, 4);
        close_settings(&mut runtime);
        assert_eq!(runtime.scroll_pinned("transcript"), Some(true));

        let (_, max_back) = transcript_scroll(&runtime);
        bump_rows(&mut runtime, 5);
        let (follow, follow_max) = transcript_scroll(&runtime);
        assert_eq!(runtime.scroll_pinned("transcript"), Some(true));
        assert!((follow - follow_max).abs() <= 0.05);
        assert!(
            follow_max > max_back + 5.0,
            "appended rows did not grow max: {max_back} -> {follow_max}"
        );
    }

    fn assert_tail_repin_survives_resize(
        mut runtime: rune::Runtime<UiState>,
        operation: impl FnOnce(&mut rune::Runtime<UiState>),
    ) {
        let (_, max_700) = transcript_scroll(&runtime);
        assert!(max_700 > 160.0, "fixture must overflow: max={max_700}");
        assert_eq!(runtime.scroll_pinned("transcript"), Some(true));
        runtime.wheel(500.0, 400.0, 0.25);
        settle_frames(&mut runtime, 4);
        assert_eq!(runtime.scroll_pinned("transcript"), Some(false));

        runtime.set_viewport((1000.0, 800.0), 1.0);
        settle_frames(&mut runtime, 4);
        let (clamped, max_800) = transcript_scroll(&runtime);
        assert_eq!(runtime.scroll_pinned("transcript"), Some(false));
        assert!(
            (clamped - max_800).abs() <= 0.05,
            "resize should clamp detached offset to {max_800}, got {clamped}"
        );

        operation(&mut runtime);
        settle_frames(&mut runtime, 4);
        let (repinned, repinned_max) = transcript_scroll(&runtime);
        assert_eq!(runtime.scroll_pinned("transcript"), Some(true));
        assert!(
            (repinned - repinned_max).abs() <= 0.05,
            "re-pinned offset did not reach tail: {repinned}/{repinned_max}"
        );

        runtime.set_viewport((1000.0, 810.0), 1.0);
        settle_frames(&mut runtime, 4);
        let (_, max_810) = transcript_scroll(&runtime);
        assert_eq!(runtime.scroll_pinned("transcript"), Some(true));
        bump_rows(&mut runtime, 5);
        let (follow, follow_max) = transcript_scroll(&runtime);
        assert_eq!(runtime.scroll_pinned("transcript"), Some(true));
        assert!(
            (follow - follow_max).abs() <= 0.05,
            "tail follow stopped after resize: {follow}/{follow_max}"
        );
        assert!(
            follow_max > max_810 + 5.0,
            "appended rows did not grow max: {max_810} -> {follow_max}"
        );
    }

    #[test]
    fn reengaging_tail_follow_at_bottom_survives_resize_for_every_input() {
        assert_tail_repin_survives_resize(scroll_fixture(), |runtime| {
            runtime.wheel(500.0, 400.0, -1.0);
        });
        assert_tail_repin_survives_resize(scroll_fixture(), |runtime| {
            runtime.key(KeyEvent {
                key: Key::End,
                mods: rune::Mods::default(),
            });
        });
        assert_tail_repin_survives_resize(scroll_fixture(), |runtime| {
            runtime.key(KeyEvent {
                key: Key::PageDown,
                mods: rune::Mods::default(),
            });
        });
        assert_tail_repin_survives_resize(scroll_fixture(), |runtime| {
            runtime.update(|_, tx| tx.scroll_to_bottom_instant("transcript"));
        });
    }

    #[test]
    fn detached_reading_offset_stays_put_while_rows_append() {
        let mut runtime = scroll_fixture();
        runtime.update(|_, tx| tx.scroll_to_y("transcript", 24.0));
        settle_frames(&mut runtime, 4);
        let (offset_before, max_before) = transcript_scroll(&runtime);
        assert!(max_before > offset_before + 80.0);
        assert_eq!(runtime.scroll_pinned("transcript"), Some(false));

        bump_rows(&mut runtime, 2);
        let (offset_after, max_after) = transcript_scroll(&runtime);
        assert_eq!(runtime.scroll_pinned("transcript"), Some(false));
        assert!(
            (offset_after - offset_before).abs() <= 2.0,
            "reading position jumped while rows appended: {offset_before} -> {offset_after}"
        );
        assert!(max_after > max_before);
        assert!(offset_after < max_after - 0.5);
    }

    #[test]
    fn workspace_shortcuts_do_not_touch_the_hidden_transcript_while_settings_is_open() {
        let mut runtime = scroll_fixture();
        runtime.update(|_, tx| tx.scroll_to_y("transcript", 240.0));
        settle_frames(&mut runtime, 4);
        let (saved, saved_max) = transcript_scroll(&runtime);
        assert!(saved < saved_max - 40.0);
        assert_eq!(runtime.scroll_pinned("transcript"), Some(false));
        let preset_before = runtime.state.settings.view.preset;

        open_settings(&mut runtime, SettingsSection::Appearance);
        let keys = [
            KeyEvent {
                key: Key::Text("j".to_owned()),
                mods: rune::Mods::default(),
            },
            KeyEvent {
                key: Key::Down,
                mods: rune::Mods::default(),
            },
            KeyEvent {
                key: Key::Text(" ".to_owned()),
                mods: rune::Mods::default(),
            },
            KeyEvent {
                key: Key::Text("1".to_owned()),
                mods: rune::Mods::default(),
            },
        ];
        for event in keys {
            for _ in 0..22 {
                let mut handled = true;
                runtime.update(|state, tx| handled = on_key(state, &event, tx));
                assert!(!handled, "settings leaked shortcut {:?}", event.key);
                settle_frames(&mut runtime, 1);
            }
        }
        close_settings(&mut runtime);

        let (after, _) = transcript_scroll(&runtime);
        assert!(
            (after - saved).abs() <= 0.05,
            "settings shortcuts scrolled hidden transcript: saved={saved} after={after}"
        );
        assert_eq!(runtime.state.selected, None);
        assert_eq!(runtime.state.settings.view.preset, preset_before);
    }

    #[test]
    fn wheel_over_settings_does_not_scroll_transcript() {
        let mut runtime = scroll_fixture();
        runtime.update(|_, tx| tx.scroll_to_y("transcript", 240.0));
        settle_frames(&mut runtime, 4);
        let (saved, max_before) = transcript_scroll(&runtime);
        assert!(
            saved < max_before - 40.0,
            "expected detached transcript: {saved}/{max_before}"
        );
        assert_eq!(runtime.scroll_pinned("transcript"), Some(false));

        open_settings(&mut runtime, SettingsSection::Appearance);
        runtime.wheel(500.0, 400.0, -200.0);
        settle_frames(&mut runtime, 4);
        let (during, _) = transcript_scroll(&runtime);
        assert!(
            (during - saved).abs() <= 0.05,
            "wheel over settings scrolled transcript: saved={saved} during={during}"
        );
        assert_eq!(runtime.scroll_pinned("transcript"), Some(false));

        close_settings(&mut runtime);
        let (after, _) = transcript_scroll(&runtime);
        assert!((after - saved).abs() <= 0.05);
    }

    #[test]
    fn models_folder_precedence_is_shared_by_startup_change_restart_and_reset() {
        let dir = std::env::temp_dir().join(format!(
            "umayado-gui-models-precedence-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let settings_dir = dir.join("settings");
        let env_models = dir.join("env-models");
        let settings_models = dir.join("settings-models");
        let changed = dir.join("changed-models");
        for path in [&settings_dir, &env_models, &settings_models, &changed] {
            std::fs::create_dir_all(path).unwrap();
        }
        let default_dir = default_models_folder();
        let saved = settings_models.to_string_lossy().into_owned();
        let env_os = env_models.as_os_str();
        assert_eq!(
            resolve_models_folder(Some(&saved), Some(env_os), &default_dir),
            (settings_models.clone(), true)
        );
        assert_eq!(
            resolve_models_folder(Some(""), Some(env_os), &default_dir),
            (env_models.clone(), false)
        );
        assert_eq!(
            resolve_models_folder(Some(&saved), None, &default_dir),
            (settings_models.clone(), true)
        );
        assert_eq!(
            resolve_models_folder(None, Some(env_os), &default_dir),
            (env_models.clone(), false)
        );
        assert_eq!(
            resolve_models_folder(None, None, &default_dir),
            (default_dir.clone(), false)
        );
        assert_eq!(
            resolve_models_folder(Some(""), Some(std::ffi::OsStr::new("")), &default_dir),
            (default_dir.clone(), false)
        );

        let settings_path = settings_dir.join("settings.txt");
        let settings = Settings {
            models_folder: Some(saved),
            ..Settings::default()
        };
        settings_file::save(&settings_path, &settings).unwrap();

        let spec = rune::AppSpec::without_init("test", (100.0, 100.0), view);
        let handle = rune::App::new(spec).handle();
        let mut state = UiState::new(
            handle,
            host_for(true),
            Some(env_models.clone()),
            false,
            Some(settings_path.clone()),
        );
        assert_eq!(state.models_folder, settings_models);
        assert!(state.models_folder_is_custom);

        state.set_models_folder(changed.clone());
        assert_eq!(state.models_folder, changed);
        assert!(state.models_folder_is_custom);
        let persisted = settings_file::load(&settings_path).unwrap();
        assert_eq!(
            persisted.models_folder,
            Some(changed.to_string_lossy().into_owned())
        );
        let restarted_settings = Settings::decode(&persisted.encode());
        assert_eq!(
            restarted_settings.models_folder,
            Some(changed.to_string_lossy().into_owned())
        );

        let spec = rune::AppSpec::without_init("test", (100.0, 100.0), view);
        let handle = rune::App::new(spec).handle();
        let mut restarted = UiState::new(
            handle,
            host_for(true),
            Some(env_models.clone()),
            false,
            Some(settings_path.clone()),
        );
        assert_eq!(restarted.models_folder, changed);
        assert!(restarted.models_folder_is_custom);

        restarted.reset_models_folder();
        assert_eq!(restarted.models_folder, env_models);
        assert!(!restarted.models_folder_is_custom);
        assert_eq!(restarted.settings.models_folder, None);
        assert_eq!(
            settings_file::load(&settings_path).unwrap().models_folder,
            None
        );

        let spec = rune::AppSpec::without_init("test", (100.0, 100.0), view);
        let handle = rune::App::new(spec).handle();
        let after_reset = UiState::new(
            handle,
            host_for(true),
            Some(env_models.clone()),
            false,
            Some(settings_path.clone()),
        );
        assert_eq!(after_reset.models_folder, env_models);
        assert!(!after_reset.models_folder_is_custom);

        let spec = rune::AppSpec::without_init("test", (100.0, 100.0), view);
        let handle = rune::App::new(spec).handle();
        let mut no_env = UiState::new(
            handle,
            host_for(true),
            None,
            false,
            Some(settings_path.clone()),
        );
        assert_eq!(no_env.models_folder, default_dir);
        no_env.set_models_folder(changed);
        no_env.reset_models_folder();
        assert_eq!(no_env.models_folder, default_dir);
        assert!(!no_env.models_folder_is_custom);
        let _ = std::fs::remove_dir_all(&dir);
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
                ("filter check", t.ink_primary, t.accent_surface),
                ("pending on selected", t.ink_secondary, t.accent_surface),
                ("radio dot", t.accent_primary, t.bg_base),
                ("danger base", t.danger, t.bg_base),
                ("warning base", t.warning, t.bg_base),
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
            for background in [t.bg_surface, t.accent_surface] {
                let ratio = contrast_ratio(t.accent_primary, background);
                assert!(
                    ratio >= NON_TEXT_CONTRAST,
                    "{:?} {:?} nav indicator: {ratio:.2}",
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
            tokens: Vec::new(),
            provisional: false,
        }];

        let shown = [0usize];
        let mut cache = HeightCache::default();
        cache.prepare(&rows, &shown, ViewPreset::Taku, &small, 600, false);
        let small_height = cache.height(0);
        assert_eq!(cache.key.as_ref(), Some(&small.key));
        cache.prepare(&rows, &shown, ViewPreset::Taku, &small, 600, false);
        assert_eq!(cache.height(0), small_height);

        cache.prepare(&rows, &shown, ViewPreset::Taku, &large, 600, false);
        assert_eq!(cache.key.as_ref(), Some(&large.key));
        let large_height = cache.height(0);
        assert!(large_height > small_height);

        cache.prepare(&rows, &shown, ViewPreset::Taku, &large, 300, false);
        assert!(cache.height(0) > large_height);

        cache.prepare(&rows, &shown, ViewPreset::Taidan, &talk, 600, false);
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

    fn playback_fixture() -> (rune::Runtime<UiState>, Rc<RefCell<FakeAudioState>>) {
        let spec = rune::AppSpec::without_init("test", (1000.0, 700.0), view);
        let handle = rune::App::new(spec).handle();
        let mut state = UiState::new(handle, host_for(true), None, false, None);
        let fake = state.enable_fake_audio();
        state.load_completed_fixture();
        let mut runtime =
            rune::Runtime::new(state, view, (1000.0, 700.0), rune::Env::new(true, 1.0));
        runtime.poll = Some(poll);
        runtime.on_key = Some(on_key);
        settle_frames(&mut runtime, 4);
        runtime.update(|_, tx| tx.scroll_to_y("transcript", 0.0));
        settle_frames(&mut runtime, 4);
        (runtime, fake)
    }

    fn long_gap_fixture() -> (rune::Runtime<UiState>, Rc<RefCell<FakeAudioState>>) {
        use umayado_core::speakers::Recognition;

        let (mut runtime, fake) = playback_fixture();
        runtime.update(|state, _| {
            state.reset_transcript(Mode::Plain);
            let mut facts = Vec::new();
            for index in 0..40usize {
                let start = index as u64 * 96_000;
                let span =
                    Span::new(SamplePos::new(start), SamplePos::new(start + 16_000)).unwrap();
                facts.push(Fact::RegionHeard(HeardRegion {
                    span,
                    heard: Recognition::from(format!("発話{index}")),
                }));
            }
            facts.push(Fact::Finished);
            state.projection.ingest(facts);
            state.refresh_shown();
            state.rows_version = state.rows_version.wrapping_add(1);
        });
        settle_frames(&mut runtime, 4);
        (runtime, fake)
    }

    fn running_playback_fixture() -> (rune::Runtime<UiState>, Rc<RefCell<FakeAudioState>>) {
        let (mut runtime, fake) = playback_fixture();
        let (selection, _) = runtime.state.ready_selection().expect("demo models");
        let mut session = Session::new();
        let _ = session.handle(UiAction::SelectModels(selection));
        let _ = session.handle(UiAction::PickFile(demo_data::demo_input_path()));
        let action = fixture_start_action();
        let _ = session.handle(action);
        runtime.state.session = session;
        settle_frames(&mut runtime, 4);
        (runtime, fake)
    }

    fn take_commands(fake: &Rc<RefCell<FakeAudioState>>) -> Vec<AudioCommand> {
        std::mem::take(&mut fake.borrow_mut().commands)
    }

    fn visible_row(runtime: &rune::Runtime<UiState>, nth: usize) -> DisplayRow {
        let mut rows: Vec<(String, f32)> = runtime
            .elements()
            .into_iter()
            .filter(|element| {
                !element.exiting
                    && element.role == "listitem"
                    && element
                        .key
                        .as_deref()
                        .is_some_and(|key| key.starts_with("row-"))
            })
            .filter_map(|element| {
                let rect = element.rect;
                let key = element.key?;
                (rect[1] >= 73.0 && rect[1] + rect[3] <= 700.0).then_some((key, rect[1]))
            })
            .collect();
        rows.sort_by(|a, b| a.1.total_cmp(&b.1));
        assert!(
            rows.len() > nth,
            "not enough visible rows: {:?}",
            rows.iter().map(|(key, _)| key).collect::<Vec<_>>()
        );
        let key = &rows[nth].0;
        runtime
            .state
            .projection
            .rows()
            .iter()
            .find(|row| row_widget_key(row.id) == *key)
            .expect("visible row")
            .clone()
    }

    fn click_row(runtime: &mut rune::Runtime<UiState>, row: &DisplayRow) {
        let key = row_widget_key(row.id);
        let rect = runtime
            .elements()
            .into_iter()
            .find(|element| element.key.as_deref() == Some(key.as_str()) && !element.exiting)
            .expect("row element")
            .rect;
        let x = rect[0] + rect[2] * 0.5;
        let y = rect[1] + rect[3] * 0.5;
        runtime.pointer_move(x, y);
        runtime.pointer_down(x, y);
        runtime.pointer_up(x, y);
        settle_frames(runtime, 4);
    }

    fn start_row_playback(
        runtime: &mut rune::Runtime<UiState>,
        fake: &Rc<RefCell<FakeAudioState>>,
        nth: usize,
    ) -> SamplePos {
        let row = visible_row(runtime, nth);
        take_commands(fake);
        click_row(runtime, &row);
        let commands = take_commands(fake);
        assert!(commands.contains(&AudioCommand::Play));
        row.span.start()
    }

    type BodyRuns = BTreeMap<String, Vec<(Range<usize>, rune::Color, rune::TextStyle)>>;

    fn row_in_region(runtime: &rune::Runtime<UiState>, region: usize) -> DisplayRow {
        runtime
            .state
            .projection
            .rows()
            .iter()
            .find(|row| row.id.region == region)
            .cloned()
            .expect("row for region")
    }

    fn click_element(runtime: &mut rune::Runtime<UiState>, key: &str) {
        let rect = element(runtime, key).expect("element").rect;
        let x = rect[0] + rect[2] * 0.5;
        let y = rect[1] + rect[3] * 0.5;
        runtime.pointer_move(x, y);
        runtime.pointer_down(x, y);
        runtime.pointer_up(x, y);
        settle_frames(runtime, 4);
    }

    fn click_row_in_region(
        runtime: &mut rune::Runtime<UiState>,
        fake: &Rc<RefCell<FakeAudioState>>,
        region: usize,
    ) -> DisplayRow {
        let row = row_in_region(runtime, region);
        take_commands(fake);
        click_row(runtime, &row);
        let commands = take_commands(fake);
        assert!(
            commands.contains(&AudioCommand::Play),
            "no Play for {region}"
        );
        row
    }

    fn set_fake_clock(fake: &Rc<RefCell<FakeAudioState>>, at: SamplePos) {
        let clock = seek_time(at, 0, ClockOffset(0));
        let mut state = fake.borrow_mut();
        state.clock = clock;
        state.seeking = false;
    }

    fn move_clock(
        runtime: &mut rune::Runtime<UiState>,
        fake: &Rc<RefCell<FakeAudioState>>,
        at: SamplePos,
    ) {
        set_fake_clock(fake, at);
        settle_frames(runtime, 30);
    }

    fn theme_tokens(runtime: &rune::Runtime<UiState>) -> SemanticTokens {
        runtime.state.settings.view.theme.resolve(true).tokens
    }

    fn body_runs(runtime: &mut rune::Runtime<UiState>) -> BodyRuns {
        let frame = runtime.frame_snapshot(0.0);
        let elements = runtime.elements();
        let mut rows: BodyRuns = BTreeMap::new();
        for command in frame.snapshot.commands {
            let rune::PaintCommand::Text(run) = command else {
                continue;
            };
            let Some(index) = run.element_index else {
                continue;
            };
            let Some(body) = elements.get(index) else {
                continue;
            };
            if body.exiting || body.key.as_deref() != Some("row-body") {
                continue;
            }
            let mut element = body;
            loop {
                if let Some(key) = &element.key
                    && key.starts_with("row-")
                    && key != "row-body"
                {
                    rows.entry(key.clone()).or_default().push((
                        run.bytes.clone(),
                        run.color,
                        run.style,
                    ));
                    break;
                }
                let Some(parent) = element.parent else {
                    break;
                };
                element = &elements[parent];
            }
        }
        rows
    }

    fn color_at(runs: &BodyRuns, row: &str, byte: usize) -> rune::Color {
        runs.get(row)
            .and_then(|row_runs| {
                row_runs
                    .iter()
                    .find(|(bytes, _, _)| bytes.contains(&byte))
                    .map(|(_, color, _)| *color)
            })
            .expect("body color")
    }

    fn single_style(runs: &BodyRuns, row: &str) -> rune::TextStyle {
        let row_runs = runs.get(row).expect("body runs");
        assert!(!row_runs.is_empty(), "no body runs for {row}");
        let style = row_runs[0].2;
        for (_, _, other) in row_runs {
            assert_eq!(*other, style, "style changed inside {row}");
        }
        style
    }

    fn assert_centered(runtime: &rune::Runtime<UiState>, id: RowKey) {
        let key = row_widget_key(id);
        let scroller = element(runtime, "transcript")
            .expect("transcript scroller")
            .rect;
        let row = element(runtime, &key).expect("row mounted").rect;
        let row_center = row[1] + row[3] * 0.5;
        let view_center = scroller[1] + scroller[3] * 0.5;
        let (offset, max) = transcript_scroll(runtime);
        assert!(
            (row_center - view_center).abs() <= 2.0,
            "{key} not centered: row={row:?} scroller={scroller:?} offset={offset:.2} max={max:.2}"
        );
    }

    fn bottom_visible_row(runtime: &rune::Runtime<UiState>) -> DisplayRow {
        let mut keys: Vec<(String, f32)> = runtime
            .elements()
            .into_iter()
            .filter(|element| {
                !element.exiting
                    && element.role == "listitem"
                    && element
                        .key
                        .as_deref()
                        .is_some_and(|key| key.starts_with("row-"))
            })
            .filter_map(|element| {
                let rect = element.rect;
                let key = element.key?;
                (rect[1] >= 73.0 && rect[1] + rect[3] <= 700.0).then_some((key, rect[1]))
            })
            .collect();
        keys.sort_by(|a, b| a.1.total_cmp(&b.1));
        let key = keys
            .last()
            .map(|(key, _)| key.clone())
            .expect("visible row");
        runtime
            .state
            .projection
            .rows()
            .iter()
            .find(|row| row_widget_key(row.id) == key)
            .expect("visible row")
            .clone()
    }

    #[test]
    fn clicking_a_row_selects_it_and_plays_from_its_start_with_the_lead() {
        let (mut runtime, fake) = playback_fixture();
        take_commands(&fake);
        let row = visible_row(&runtime, 1);
        click_row(&mut runtime, &row);
        assert_eq!(runtime.state.selected, Some(row.id));
        let commands = take_commands(&fake);
        assert_eq!(commands.first(), Some(&AudioCommand::Open));
        let seek_index = commands
            .iter()
            .position(|command| matches!(command, AudioCommand::Seek(_)))
            .expect("seek");
        let play_index = commands
            .iter()
            .position(|command| *command == AudioCommand::Play)
            .expect("play");
        assert!(seek_index < play_index);
        assert_eq!(
            commands[seek_index],
            AudioCommand::Seek(seek_time(
                row.span.start(),
                Lead::MEASURED.from_stopped,
                ClockOffset(0)
            ))
        );
    }

    #[test]
    fn arrows_and_jk_move_selection_silently_and_enter_plays_the_selection() {
        let (mut runtime, fake) = playback_fixture();
        take_commands(&fake);
        runtime_press(&mut runtime, Key::Down);
        runtime_press(&mut runtime, Key::Down);
        runtime_press(&mut runtime, Key::Text("j".into()));
        runtime_press(&mut runtime, Key::Text("k".into()));
        runtime_press(&mut runtime, Key::Up);
        assert!(take_commands(&fake).is_empty());
        let selected = runtime.state.selected.expect("selection");
        let row = runtime
            .state
            .projection
            .rows()
            .iter()
            .find(|row| row.id == selected)
            .expect("selected row")
            .clone();
        runtime_press(&mut runtime, Key::Enter);
        let commands = take_commands(&fake);
        assert!(commands.contains(&AudioCommand::Play));
        assert!(commands.iter().any(|command| {
            *command
                == AudioCommand::Seek(seek_time(
                    row.span.start(),
                    Lead::MEASURED.from_stopped,
                    ClockOffset(0),
                ))
        }));
    }

    #[test]
    fn enter_on_a_focused_button_or_speaker_list_does_not_play() {
        let (mut runtime, fake) = playback_fixture();
        runtime_press(&mut runtime, Key::Down);
        take_commands(&fake);
        runtime.update(|_, tx| tx.focus("settings-trigger", true));
        settle_frames(&mut runtime, 4);
        runtime_press(&mut runtime, Key::Enter);
        settle_frames(&mut runtime, 4);
        assert_eq!(runtime.state.screen, ActiveScreen::Workspace);
        assert!(take_commands(&fake).is_empty());

        let (mut runtime, fake) = playback_fixture();
        runtime_press(&mut runtime, Key::Down);
        take_commands(&fake);
        runtime.update(|_, tx| tx.focus("filter-trigger", true));
        settle_frames(&mut runtime, 4);
        runtime_press(&mut runtime, Key::Enter);
        assert!(element(&runtime, "filter-list").is_some());
        runtime_press(&mut runtime, Key::Down);
        runtime_press(&mut runtime, Key::Enter);
        settle_frames(&mut runtime, 4);
        assert_eq_filter_changed(&runtime);
        assert!(take_commands(&fake).is_empty());
    }

    fn assert_eq_filter_changed(runtime: &rune::Runtime<UiState>) {
        assert!(!runtime.state.speaker_filter.is_all());
    }

    #[test]
    fn p_and_the_toolbar_button_play_and_pause() {
        let (mut runtime, fake) = playback_fixture();
        take_commands(&fake);
        runtime_press(&mut runtime, Key::Text("p".into()));
        assert!(runtime.state.listening.is_playing());
        assert_eq!(
            element(&runtime, "play-button").unwrap().label.as_deref(),
            Some("⏸ 止める")
        );
        let commands = take_commands(&fake);
        assert_eq!(commands.first(), Some(&AudioCommand::Open));
        assert!(commands.contains(&AudioCommand::Play));

        runtime_press(&mut runtime, Key::Text("p".into()));
        assert!(!runtime.state.listening.is_playing());
        assert_eq!(
            element(&runtime, "play-button").unwrap().label.as_deref(),
            Some("▶ 再生")
        );
        assert_eq!(take_commands(&fake), vec![AudioCommand::Pause]);

        runtime.click("play-button");
        settle_frames(&mut runtime, 4);
        assert!(runtime.state.listening.is_playing());
        let commands = take_commands(&fake);
        assert_eq!(commands.len(), 2);
        assert!(matches!(commands[0], AudioCommand::Seek(_)));
        assert_eq!(commands[1], AudioCommand::Play);

        runtime.click("play-button");
        settle_frames(&mut runtime, 4);
        assert!(!runtime.state.listening.is_playing());
        assert_eq!(take_commands(&fake), vec![AudioCommand::Pause]);
    }

    #[test]
    fn space_pauses_the_transcription_not_the_playback() {
        let (mut runtime, fake) = running_playback_fixture();
        runtime_press(&mut runtime, Key::Text("p".into()));
        settle_frames(&mut runtime, 4);
        assert!(runtime.state.listening.is_playing());
        take_commands(&fake);
        runtime_press(&mut runtime, Key::Text(" ".into()));
        assert!(matches!(
            runtime.state.session.state(),
            SessionState::Pausing(_)
        ));
        assert!(runtime.state.listening.is_playing());
        assert!(take_commands(&fake).is_empty());
    }

    #[test]
    fn p_in_a_text_field_settings_filter_list_or_dialog_does_not_touch_playback() {
        let (mut runtime, fake) = playback_fixture();
        runtime_press(&mut runtime, Key::Text("p".into()));
        settle_frames(&mut runtime, 4);
        assert!(runtime.state.listening.is_playing());
        take_commands(&fake);

        runtime.click("settings-trigger");
        settle_frames(&mut runtime, 4);
        runtime_press(&mut runtime, Key::Text("p".into()));
        assert!(take_commands(&fake).is_empty());
        assert!(runtime.state.listening.is_playing());
        runtime.update(|state, tx| state.leave_settings(tx));
        settle_frames(&mut runtime, 4);

        runtime.click("filter-trigger");
        settle_frames(&mut runtime, 4);
        assert!(element(&runtime, "filter-list").is_some());
        runtime_press(&mut runtime, Key::Text("p".into()));
        assert!(take_commands(&fake).is_empty());
        assert!(runtime.state.listening.is_playing());
        runtime_press(&mut runtime, Key::Escape);
        settle_frames(&mut runtime, 4);

        runtime.update(|state, _| state.file_dialog_open = true);
        runtime_press(&mut runtime, Key::Text("p".into()));
        assert!(take_commands(&fake).is_empty());
        assert!(runtime.state.listening.is_playing());
        runtime.update(|state, _| state.file_dialog_open = false);

        let spec = rune::AppSpec::without_init("test", (1000.0, 700.0), view);
        let handle = rune::App::new(spec).handle();
        let mut state = UiState::new(handle, host_for(true), None, false, None);
        let fake = state.enable_fake_audio();
        state.load_setup_ready_fixture();
        state.request_playback(Intent::Toggle);
        assert!(state.listening.is_playing());
        let mut runtime =
            rune::Runtime::new(state, view, (1000.0, 700.0), rune::Env::new(true, 1.0));
        runtime.poll = Some(poll);
        runtime.on_key = Some(on_key);
        settle_frames(&mut runtime, 4);
        take_commands(&fake);
        runtime.update(|_, tx| tx.focus("output-name-input", true));
        settle_frames(&mut runtime, 4);
        runtime_press(&mut runtime, Key::Text("p".into()));
        assert!(take_commands(&fake).is_empty());
        assert!(runtime.state.listening.is_playing());
        assert!(runtime.state.output_name_edit.text.contains('p'));
    }

    #[test]
    fn pausing_and_resuming_after_the_lead_in_continues_from_the_stopped_position() {
        let (mut runtime, fake) = playback_fixture();
        let start = start_row_playback(&mut runtime, &fake, 0);
        let seek = seek_time(start, Lead::MEASURED.from_stopped, ClockOffset(0));
        let clock = PlayerTime(seek.0 + 1_500_000);
        fake.borrow_mut().clock = clock;
        fake.borrow_mut().seeking = false;
        settle_frames(&mut runtime, 4);
        runtime_press(&mut runtime, Key::Text("p".into()));
        assert_eq!(take_commands(&fake), vec![AudioCommand::Pause]);
        let expected = heard_pos(clock, ClockOffset(0));
        assert_eq!(
            runtime.state.listening.transport(),
            &Transport::Paused {
                at: expected,
                anchor: None,
            }
        );
        runtime_press(&mut runtime, Key::Text("p".into()));
        assert_eq!(
            take_commands(&fake),
            vec![
                AudioCommand::Seek(seek_time(expected, 0, ClockOffset(0))),
                AudioCommand::Play,
            ]
        );
    }

    #[test]
    fn pausing_in_the_lead_in_resumes_from_the_real_position_and_keeps_the_anchor() {
        let (mut runtime, fake) = playback_fixture();
        let start = start_row_playback(&mut runtime, &fake, 0);
        let seek = seek_time(start, Lead::MEASURED.from_stopped, ClockOffset(0));
        let clock = PlayerTime(seek.0 + 200_000);
        fake.borrow_mut().clock = clock;
        fake.borrow_mut().seeking = false;
        settle_frames(&mut runtime, 4);
        runtime_press(&mut runtime, Key::Text("p".into()));
        assert_eq!(take_commands(&fake), vec![AudioCommand::Pause]);
        let expected = heard_pos(clock, ClockOffset(0));
        assert!(expected < start);
        assert_eq!(
            runtime.state.listening.transport(),
            &Transport::Paused {
                at: expected,
                anchor: Some(start),
            }
        );
        runtime_press(&mut runtime, Key::Text("p".into()));
        assert_eq!(
            take_commands(&fake),
            vec![
                AudioCommand::Seek(seek_time(expected, 0, ClockOffset(0))),
                AudioCommand::Play,
            ]
        );
    }

    #[test]
    fn a_backward_seek_follows_the_clock_once_the_player_lands() {
        let (mut runtime, fake) = playback_fixture();
        let later = start_row_playback(&mut runtime, &fake, 2);
        let first_seek = seek_time(later, Lead::MEASURED.from_stopped, ClockOffset(0));
        let old_clock = PlayerTime(first_seek.0 + 3_000_000);
        fake.borrow_mut().clock = old_clock;
        fake.borrow_mut().seeking = false;
        settle_frames(&mut runtime, 4);
        let earlier = visible_row(&runtime, 0);
        click_row(&mut runtime, &earlier);
        let late = PlayerTime(old_clock.0 + 5_000_000);
        fake.borrow_mut().clock = late;
        fake.borrow_mut().seeking = false;
        settle_frames(&mut runtime, 4);
        assert_eq!(
            runtime.state.listening.heard_at(late),
            Some(heard_pos(late, ClockOffset(0)))
        );
    }

    #[test]
    fn pausing_right_after_choosing_a_row_uses_the_new_row_not_the_stale_clock() {
        let (mut runtime, fake) = playback_fixture();
        let first = start_row_playback(&mut runtime, &fake, 2);
        let first_seek = seek_time(first, Lead::MEASURED.from_stopped, ClockOffset(0));
        let old_clock = PlayerTime(first_seek.0 + 3_000_000);
        fake.borrow_mut().clock = old_clock;
        fake.borrow_mut().seeking = false;
        settle_frames(&mut runtime, 4);
        let earlier = visible_row(&runtime, 0);
        let earlier_start = earlier.span.start();
        take_commands(&fake);
        click_row(&mut runtime, &earlier);
        runtime_press(&mut runtime, Key::Text("p".into()));
        let commands = take_commands(&fake);
        assert!(commands.contains(&AudioCommand::Pause));
        let expected = earlier_start.before(Lead::MEASURED.while_playing);
        assert_eq!(
            runtime.state.listening.transport(),
            &Transport::Paused {
                at: expected,
                anchor: Some(earlier_start),
            }
        );
        runtime_press(&mut runtime, Key::Text("p".into()));
        assert_eq!(
            take_commands(&fake),
            vec![
                AudioCommand::Seek(seek_time(expected, 0, ClockOffset(0))),
                AudioCommand::Play,
            ]
        );
    }

    #[test]
    fn a_second_row_while_opening_wins_and_a_pause_while_opening_stays_silent() {
        let (mut runtime, fake) = playback_fixture();
        fake.borrow_mut().auto_open = false;
        take_commands(&fake);
        let first = visible_row(&runtime, 0);
        let second = visible_row(&runtime, 1);
        let second_start = second.span.start();
        runtime.pointer_move(500.0, 300.0);
        let first_rect = runtime
            .elements()
            .into_iter()
            .find(|element| {
                element.key.as_deref() == Some(row_widget_key(first.id).as_str())
                    && !element.exiting
            })
            .expect("first row")
            .rect;
        runtime.pointer_down(
            first_rect[0] + first_rect[2] * 0.5,
            first_rect[1] + first_rect[3] * 0.5,
        );
        runtime.pointer_up(
            first_rect[0] + first_rect[2] * 0.5,
            first_rect[1] + first_rect[3] * 0.5,
        );
        settle_frames(&mut runtime, 2);
        let second_rect = runtime
            .elements()
            .into_iter()
            .find(|element| {
                element.key.as_deref() == Some(row_widget_key(second.id).as_str())
                    && !element.exiting
            })
            .expect("second row")
            .rect;
        runtime.pointer_down(
            second_rect[0] + second_rect[2] * 0.5,
            second_rect[1] + second_rect[3] * 0.5,
        );
        runtime.pointer_up(
            second_rect[0] + second_rect[2] * 0.5,
            second_rect[1] + second_rect[3] * 0.5,
        );
        settle_frames(&mut runtime, 2);
        assert_eq!(take_commands(&fake), vec![AudioCommand::Open]);
        fake.borrow_mut().state = Some(Observed::Opened);
        settle_frames(&mut runtime, 4);
        let commands = take_commands(&fake);
        assert_eq!(
            commands,
            vec![
                AudioCommand::Seek(seek_time(
                    second_start,
                    Lead::MEASURED.from_stopped,
                    ClockOffset(0)
                )),
                AudioCommand::Play,
            ]
        );

        let (mut runtime, fake) = playback_fixture();
        fake.borrow_mut().auto_open = false;
        take_commands(&fake);
        let row = visible_row(&runtime, 0);
        click_row(&mut runtime, &row);
        take_commands(&fake);
        runtime_press(&mut runtime, Key::Text("p".into()));
        assert_eq!(take_commands(&fake), vec![AudioCommand::Pause]);
        assert!(!runtime.state.listening.is_playing());
        fake.borrow_mut().state = Some(Observed::Opened);
        settle_frames(&mut runtime, 4);
        assert!(take_commands(&fake).is_empty());
        assert!(!runtime.state.listening.is_playing());
    }

    #[test]
    fn after_the_end_a_row_plays_and_p_starts_from_the_beginning() {
        let (mut runtime, fake) = playback_fixture();
        let start = start_row_playback(&mut runtime, &fake, 0);
        fake.borrow_mut().state = Some(Observed::Ended);
        settle_frames(&mut runtime, 4);
        assert_eq!(runtime.state.listening.transport(), &Transport::Stopped);
        assert!(!runtime.state.listening.is_playing());
        take_commands(&fake);
        let row = visible_row(&runtime, 0);
        click_row(&mut runtime, &row);
        let commands = take_commands(&fake);
        assert!(commands.contains(&AudioCommand::Play));
        assert!(commands.iter().any(|command| {
            *command
                == AudioCommand::Seek(seek_time(
                    start,
                    Lead::MEASURED.from_stopped,
                    ClockOffset(0),
                ))
        }));
        fake.borrow_mut().state = Some(Observed::Ended);
        settle_frames(&mut runtime, 4);
        assert_eq!(runtime.state.listening.transport(), &Transport::Stopped);
        take_commands(&fake);
        runtime_press(&mut runtime, Key::Text("p".into()));
        assert_eq!(
            take_commands(&fake),
            vec![
                AudioCommand::Seek(seek_time(
                    SamplePos::ZERO,
                    Lead::MEASURED.from_stopped,
                    ClockOffset(0)
                )),
                AudioCommand::Play,
            ]
        );
    }

    #[test]
    fn changing_the_recording_stops_sound_and_ignores_late_offset_and_state() {
        let (mut runtime, fake) = playback_fixture();
        runtime.state.host = Box::new(SilentHost);
        start_row_playback(&mut runtime, &fake, 0);
        let old_id = runtime.state.listen_id;
        take_commands(&fake);
        let next_audio =
            std::env::temp_dir().join(format!("umayado-next-recording-{}.wav", std::process::id()));
        std::fs::write(&next_audio, b"audio").unwrap();
        runtime.update(|state, _| {
            state.dispatch(UiAction::PickFile(next_audio.clone()));
            state.start_job();
        });
        settle_frames(&mut runtime, 4);
        let commands = take_commands(&fake);
        assert!(commands.contains(&AudioCommand::Pause));
        assert_ne!(runtime.state.listen_id, old_id);
        assert_eq!(runtime.state.listening.transport(), &Transport::Closed);
        assert!(!runtime.state.listening.is_playing());

        runtime.update(|state, _| {
            let span = Span::new(SamplePos::new(16_000), SamplePos::new(32_000)).unwrap();
            state.projection.apply(Fact::RegionHeard(HeardRegion {
                span,
                heard: umayado_core::speakers::Recognition::from("新しい行".to_owned()),
            }));
            state.refresh_shown();
            state.rows_version = state.rows_version.wrapping_add(1);
        });
        settle_frames(&mut runtime, 4);
        runtime.update(|state, _| state.receive_offset(old_id, ClockOffset(5_000)));
        fake.borrow_mut().state = Some(Observed::Unplayable(Unplayable::Failed(
            "old recording".to_owned(),
        )));
        settle_frames(&mut runtime, 4);
        assert_eq!(runtime.state.listening.transport(), &Transport::Closed);
        assert!(playback_notice(&runtime.state).is_none());
        take_commands(&fake);
        let row = visible_row(&runtime, 0);
        click_row(&mut runtime, &row);
        let commands = take_commands(&fake);
        let expected = AudioCommand::Seek(seek_time(
            SamplePos::new(16_000),
            Lead::MEASURED.from_stopped,
            ClockOffset(0),
        ));
        let with_old_offset = AudioCommand::Seek(seek_time(
            SamplePos::new(16_000),
            Lead::MEASURED.from_stopped,
            ClockOffset(5_000),
        ));
        assert_ne!(expected, with_old_offset);
        assert!(commands.contains(&expected));
        assert!(!commands.contains(&with_old_offset));
    }

    #[test]
    fn clearing_the_transcript_stops_sound_and_resets_playback() {
        let (mut runtime, fake) = playback_fixture();
        runtime.state.host = Box::new(SilentHost);
        runtime.update(|state, _| pause_fixture_recording(state));
        settle_frames(&mut runtime, 4);
        runtime_press(&mut runtime, Key::Text("p".into()));
        settle_frames(&mut runtime, 4);
        assert!(runtime.state.listening.is_playing());
        let old_id = runtime.state.listen_id;
        take_commands(&fake);
        runtime.update(|state, _| state.dispatch(UiAction::Cancel));
        settle_frames(&mut runtime, 4);
        let commands = take_commands(&fake);
        assert!(commands.contains(&AudioCommand::Pause));
        assert_ne!(runtime.state.listen_id, old_id);
        assert_eq!(runtime.state.listening.transport(), &Transport::Closed);
        assert!(!runtime.state.listening.is_playing());
    }

    #[test]
    fn unplayable_recordings_show_a_japanese_reason_beside_the_button() {
        let (mut runtime, fake) = playback_fixture();
        fake.borrow_mut().precheck = true;
        let missing = std::env::temp_dir().join(format!(
            "umayado-playback-missing-{}.m4a",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&missing);
        runtime.update(|state, _| state.set_listening_path(Some(missing.clone())));
        settle_frames(&mut runtime, 4);
        take_commands(&fake);
        let row = visible_row(&runtime, 0);
        click_row(&mut runtime, &row);
        assert_eq!(take_commands(&fake), vec![AudioCommand::Open]);
        assert_eq!(
            runtime.state.listening.transport(),
            &Transport::Unplayable(Unplayable::Missing)
        );
        assert_eq!(
            element(&runtime, "playback-notice")
                .unwrap()
                .text
                .as_deref(),
            Some("録音が見つかりません（移動か削除）")
        );
        runtime.update(|state, _| {
            state.transient_error = Some("消えるエラー".to_owned());
            state.dispatch(UiAction::WorkerEvent(WorkerEvent::Ready));
        });
        settle_frames(&mut runtime, 4);
        assert!(element(&runtime, "playback-notice").is_some());

        let created = std::fs::write(&missing, b"audio");
        assert!(created.is_ok());
        take_commands(&fake);
        click_row(&mut runtime, &row);
        let commands = take_commands(&fake);
        assert_eq!(commands.first(), Some(&AudioCommand::Open));
        assert!(commands.contains(&AudioCommand::Play));
        assert!(element(&runtime, "playback-notice").is_none());
        let _ = std::fs::remove_file(&missing);

        let ogg = std::env::temp_dir().join(format!(
            "umayado-playback-format-{}.OgG",
            std::process::id()
        ));
        let written = std::fs::write(&ogg, b"ogg");
        assert!(written.is_ok());
        runtime.update(|state, _| state.set_listening_path(Some(ogg.clone())));
        settle_frames(&mut runtime, 4);
        take_commands(&fake);
        let row = visible_row(&runtime, 0);
        click_row(&mut runtime, &row);
        assert_eq!(take_commands(&fake), vec![AudioCommand::Open]);
        assert_eq!(
            runtime.state.listening.transport(),
            &Transport::Unplayable(Unplayable::Format)
        );
        assert_eq!(
            element(&runtime, "playback-notice")
                .unwrap()
                .text
                .as_deref(),
            Some("この形式（Ogg/Opus）は再生できません。文字起こしはできます")
        );
        let _ = std::fs::remove_file(&ogg);

        let (mut runtime, fake) = playback_fixture();
        start_row_playback(&mut runtime, &fake, 0);
        fake.borrow_mut().state = Some(Observed::Unplayable(Unplayable::Failed("boom".to_owned())));
        settle_frames(&mut runtime, 4);
        assert!(matches!(
            runtime.state.listening.transport(),
            Transport::Unplayable(Unplayable::Failed(_))
        ));
        assert_eq!(
            element(&runtime, "playback-notice")
                .unwrap()
                .text
                .as_deref(),
            Some("録音を再生できませんでした")
        );
        assert!(!runtime.state.listening.is_playing());
        take_commands(&fake);
        runtime_press(&mut runtime, Key::Text("p".into()));
        let row = visible_row(&runtime, 0);
        click_row(&mut runtime, &row);
        assert!(take_commands(&fake).is_empty());
    }

    #[test]
    fn playing_asks_for_the_next_poll_and_idle_asks_for_none() {
        let (mut runtime, fake) = playback_fixture();
        settle_frames(&mut runtime, 4);
        let idle = runtime.wake_deadline();
        runtime_press(&mut runtime, Key::Text("p".into()));
        settle_frames(&mut runtime, 4);
        assert!(runtime.state.listening.is_playing());
        assert!(runtime.wake_deadline().is_some());
        runtime_press(&mut runtime, Key::Text("p".into()));
        settle_frames(&mut runtime, 4);
        assert!(!runtime.state.listening.is_playing());
        assert_eq!(runtime.wake_deadline(), idle);
        let _ = take_commands(&fake);
    }

    #[test]
    fn rows_shown_while_transcribing_play_and_the_filter_does_not_stop_playback() {
        let (mut runtime, fake) = running_playback_fixture();
        take_commands(&fake);
        let row = visible_row(&runtime, 0);
        click_row(&mut runtime, &row);
        let commands = take_commands(&fake);
        assert!(commands.contains(&AudioCommand::Play));
        assert!(runtime.state.listening.is_playing());
        let seek = seek_time(
            row.span.start(),
            Lead::MEASURED.from_stopped,
            ClockOffset(0),
        );
        fake.borrow_mut().clock = PlayerTime(seek.0 + 60_000_000);
        fake.borrow_mut().seeking = false;
        settle_frames(&mut runtime, 4);
        assert!(runtime.state.listening.is_playing());
        runtime.update(|state, _| state.toggle_speaker(2));
        settle_frames(&mut runtime, 4);
        assert!(runtime.state.listening.is_playing());
        assert!(take_commands(&fake).is_empty());
    }

    #[test]
    fn an_ogg_recording_can_still_be_transcribed() {
        let spec = rune::AppSpec::without_init("test", (1000.0, 700.0), view);
        let handle = rune::App::new(spec).handle();
        let mut state = UiState::new(handle, Box::new(SilentHost), None, false, None);
        state.load_setup_fixture();
        let (selection, _) = state.ready_selection().expect("demo models");
        state.dispatch(UiAction::SelectModels(selection));
        state.dispatch(UiAction::PickFile(PathBuf::from("demo/録音.OGG")));
        state.start_job();
        assert!(matches!(state.session.state(), SessionState::Running(_)));
    }

    #[test]
    fn playback_button_has_its_own_names_and_fits_at_640_while_transcribing() {
        let (mut runtime, fake) = running_playback_fixture();
        runtime.set_viewport((640.0, 700.0), 1.0);
        settle_frames(&mut runtime, 4);
        let idle = element(&runtime, "play-button").expect("play button");
        assert_eq!(idle.rect[2], sidebar::PLAY_BUTTON_WIDTH_SMALL);
        assert_eq!(idle.label.as_deref(), Some("▶ 再生"));
        let idle_label = element(&runtime, "play-button-label").expect("play label");
        assert_eq!(idle_label.text.as_deref(), Some("▶ 再生"));
        assert!(!idle_label.text_cut);

        runtime_press(&mut runtime, Key::Text("p".into()));
        settle_frames(&mut runtime, 4);
        assert!(runtime.state.listening.is_playing());
        assert!(matches!(
            runtime.state.session.state(),
            SessionState::Running(_)
        ));

        let play = element(&runtime, "play-button").expect("play button");
        let primary = element(&runtime, "primary-action").expect("primary action");
        assert_eq!(play.rect[2], sidebar::PLAY_BUTTON_WIDTH_SMALL);
        assert_eq!(play.label.as_deref(), Some("⏸ 止める"));
        assert_eq!(primary.label.as_deref(), Some("一時停止"));
        assert_ne!(play.label, primary.label);
        let label = element(&runtime, "play-button-label").expect("play label");
        assert_eq!(label.text.as_deref(), Some("⏸ 止める"));
        assert!(!label.text_cut, "playback button label was cut off");
        assert!(
            label.rect[0] >= play.rect[0]
                && label.rect[0] + label.rect[2] <= play.rect[0] + play.rect[2],
            "playback label {:?} outside button {:?}",
            label.rect,
            play.rect
        );

        let keys = [
            "flow-view-header-title",
            "play-button",
            "filter-trigger",
            "primary-action",
            "cancel-button",
        ];
        let mut rects: Vec<(&str, [f32; 4])> = keys
            .iter()
            .filter_map(|key| element(&runtime, key).map(|element| (*key, element.rect)))
            .collect();
        for (key, rect) in &rects {
            assert!(
                rect[0] >= 0.0 && rect[0] + rect[2] <= 640.0,
                "{key} outside the window: {rect:?}"
            );
            assert!(
                rect[1] >= 0.0 && rect[1] + rect[3] <= sidebar::RECORD_HEADER_HEIGHT,
                "{key} outside the header: {rect:?}"
            );
        }
        rects.sort_by(|a, b| a.1[0].total_cmp(&b.1[0]));
        for pair in rects.windows(2) {
            let (first_key, first) = pair[0];
            let (second_key, second) = pair[1];
            assert!(
                first[0] + first[2] <= second[0] + 0.01,
                "{first_key} overlaps {second_key}: {first:?} {second:?}"
            );
        }
        for key in ["filter-label", "job-model"] {
            let element = element(&runtime, key).expect(key);
            assert!(!element.text_cut, "{key} was cut off");
        }
        let _ = take_commands(&fake);
    }

    #[test]
    fn the_toolbar_keeps_its_layout_when_playback_toggles() {
        let (mut runtime, _fake) = playback_fixture();
        runtime_press(&mut runtime, Key::Text("p".into()));
        settle_frames(&mut runtime, 4);
        let keys = ["flow-view-header-title", "play-button", "filter-trigger"];
        let before: Vec<[f32; 4]> = keys
            .iter()
            .map(|key| element(&runtime, key).expect("toolbar element").rect)
            .collect();
        let play = element(&runtime, "play-button").expect("play button");
        assert_eq!(play.rect[2], PLAY_BUTTON_WIDTH);
        runtime_press(&mut runtime, Key::Text("p".into()));
        settle_frames(&mut runtime, 4);
        let after: Vec<[f32; 4]> = keys
            .iter()
            .map(|key| element(&runtime, key).expect("toolbar element").rect)
            .collect();
        assert_eq!(before, after);
    }

    #[test]
    fn while_playing_the_heard_row_splits_at_said_and_other_rows_are_muted() {
        use umayado_core::speakers::Recognition;

        let (mut runtime, fake) = playback_fixture();
        let row = click_row_in_region(&mut runtime, &fake, 3);
        let t = theme_tokens(&runtime);
        let at = row.span.start().after(row.span.samples() * 3 / 5);
        move_clock(&mut runtime, &fake, at);
        let runs = body_runs(&mut runtime);
        assert_eq!(color_at(&runs, "row-3-0", 0), color(t.ink_primary));
        assert_eq!(color_at(&runs, "row-3-0", 20), color(t.ink_primary));
        assert_eq!(color_at(&runs, "row-3-0", 21), color(t.ink_secondary));
        assert_eq!(color_at(&runs, "row-3-0", 29), color(t.ink_secondary));
        assert_eq!(color_at(&runs, "row-0-0", 0), color(t.ink_muted));
        assert_eq!(color_at(&runs, "row-1-0", 0), color(t.ink_muted));

        let spec = rune::AppSpec::without_init("test", (1000.0, 700.0), view);
        let handle = rune::App::new(spec).handle();
        let mut state = UiState::new(handle, host_for(true), None, false, None);
        let fake = state.enable_fake_audio();
        state.load_completed_fixture();
        state.reset_transcript(Mode::Diarized);
        let span = Span::new(SamplePos::ZERO, SamplePos::new(48_000)).unwrap();
        let heard = Recognition::from_pieces(
            "わざとじゃないです。".to_owned(),
            &[
                (
                    Span::new(SamplePos::new(0), SamplePos::new(14_400)).unwrap(),
                    "わざと".to_owned(),
                ),
                (
                    Span::new(SamplePos::new(14_400), SamplePos::new(24_000)).unwrap(),
                    "じゃ".to_owned(),
                ),
                (
                    Span::new(SamplePos::new(24_000), SamplePos::new(33_600)).unwrap(),
                    "ない".to_owned(),
                ),
                (
                    Span::new(SamplePos::new(33_600), SamplePos::new(48_000)).unwrap(),
                    "です。".to_owned(),
                ),
            ],
        );
        state
            .projection
            .apply(Fact::RegionHeard(HeardRegion { span, heard }));
        state.refresh_shown();
        state.rows_version = state.rows_version.wrapping_add(1);
        let mut runtime =
            rune::Runtime::new(state, view, (1000.0, 700.0), rune::Env::new(true, 1.0));
        runtime.poll = Some(poll);
        runtime.on_key = Some(on_key);
        settle_frames(&mut runtime, 4);
        let pending = row_in_region(&runtime, 0);
        assert!(pending.provisional);
        click_row(&mut runtime, &pending);
        let _ = take_commands(&fake);
        move_clock(&mut runtime, &fake, SamplePos::new(28_800));
        let t = theme_tokens(&runtime);
        let runs = body_runs(&mut runtime);
        assert_eq!(color_at(&runs, "row-0-0", 0), color(t.ink_primary));
        assert_eq!(color_at(&runs, "row-0-0", 20), color(t.ink_primary));
        assert_eq!(color_at(&runs, "row-0-0", 21), color(t.ink_secondary));
        assert_eq!(color_at(&runs, "row-0-0", 29), color(t.ink_secondary));
        runtime_press(&mut runtime, Key::Text("p".into()));
        settle_frames(&mut runtime, 30);
        let runs = body_runs(&mut runtime);
        assert_eq!(color_at(&runs, "row-0-0", 0), color(t.ink_secondary));
        assert_eq!(color_at(&runs, "row-0-0", 29), color(t.ink_secondary));
    }

    #[test]
    fn a_long_silence_puts_out_the_light_until_the_next_row_speaks() {
        let (mut runtime, fake) = long_gap_fixture();
        let list = element(&runtime, "transcript").expect("transcript").rect;
        runtime.update(|_, tx| tx.scroll_to_y("transcript", 200.0));
        settle_frames(&mut runtime, 4);
        let list_bottom = list[1] + list[3];
        let mut visible: Vec<(String, f32, f32)> =
            runtime
                .elements()
                .into_iter()
                .filter(|element| {
                    !element.exiting
                        && element.role == "listitem"
                        && element
                            .key
                            .as_deref()
                            .is_some_and(|key| key.starts_with("row-"))
                })
                .filter_map(|element| {
                    let rect = element.rect;
                    (rect[1] >= list[1] - 0.5 && rect[1] + rect[3] <= list_bottom + 0.5)
                        .then_some((element.key?, rect[1], rect[3]))
                })
                .collect();
        visible.sort_by(|a, b| a.1.total_cmp(&b.1));
        let played_key = visible.last().expect("visible row").0.clone();
        let played = runtime
            .state
            .projection
            .rows()
            .iter()
            .find(|row| row_widget_key(row.id) == played_key)
            .cloned()
            .expect("played row");
        let next = runtime
            .state
            .projection
            .rows()
            .iter()
            .find(|row| row.id.region == played.id.region + 1)
            .cloned()
            .expect("next row");
        let next_key = row_widget_key(next.id);
        let played_rect = element(&runtime, &played_key).expect("played element").rect;
        let (offset, _) = transcript_scroll(&runtime);
        let target = offset + f64::from(played_rect[1] + played_rect[3] - list_bottom);
        runtime.update(|_, tx| tx.scroll_to_y("transcript", target as f32));
        settle_frames(&mut runtime, 4);
        let next_offscreen =
            element(&runtime, &next_key).is_none_or(|element| element.rect[1] >= list_bottom - 0.5);
        assert!(
            next_offscreen,
            "next row already visible: {:?}",
            element(&runtime, &next_key).map(|element| element.rect)
        );

        take_commands(&fake);
        click_row(&mut runtime, &played);
        assert!(take_commands(&fake).contains(&AudioCommand::Play));
        let (offset_clicked, _) = transcript_scroll(&runtime);
        assert!(
            (offset_clicked - target).abs() <= 1.0,
            "clicking the row scrolled it: {target:.2} -> {offset_clicked:.2}"
        );
        let t = theme_tokens(&runtime);
        let hold = 3 * u64::from(RATE);
        move_clock(&mut runtime, &fake, played.span.end().after(hold - 100));
        let runs = body_runs(&mut runtime);
        assert_eq!(color_at(&runs, &played_key, 0), color(t.ink_primary));
        for (key, row_runs) in &runs {
            if key == &played_key {
                continue;
            }
            for (bytes, ink, _) in row_runs {
                assert_eq!(*ink, color(t.ink_muted), "{key} {bytes:?} is lit");
            }
        }
        let (offset_lit, _) = transcript_scroll(&runtime);
        assert!(runtime.state.following.is_on());

        move_clock(&mut runtime, &fake, played.span.end().after(hold + 100));
        let runs = body_runs(&mut runtime);
        assert!(!runs.is_empty(), "no rows drawn");
        for (key, row_runs) in &runs {
            for (bytes, ink, _) in row_runs {
                assert_eq!(*ink, color(t.ink_muted), "{key} {bytes:?} is lit");
            }
        }
        let (offset_gone, _) = transcript_scroll(&runtime);
        assert!(
            (offset_gone - offset_lit).abs() <= 1.0,
            "the list moved when the light went out: {offset_lit:.2} -> {offset_gone:.2}"
        );
        assert!(runtime.state.following.is_on());

        set_fake_clock(&fake, next.span.start().after(1_000));
        settle_frames(&mut runtime, 120);
        let runs = body_runs(&mut runtime);
        assert_eq!(color_at(&runs, &next_key, 0), color(t.ink_primary));
        let (offset_next, _) = transcript_scroll(&runtime);
        assert!(
            offset_next > offset_gone + 10.0,
            "the list did not follow the next row: {offset_gone:.2} -> {offset_next:.2}"
        );
        assert_centered(&runtime, next.id);
        assert!(runtime.state.following.is_on());
    }

    #[test]
    fn highlighting_changes_only_colors_not_layout() {
        let (mut runtime, fake) = playback_fixture();
        let row = click_row_in_region(&mut runtime, &fake, 3);
        let t = theme_tokens(&runtime);
        move_clock(
            &mut runtime,
            &fake,
            row.span.start().after(row.span.samples() / 5),
        );
        let before_runs = body_runs(&mut runtime);
        let before_style = single_style(&before_runs, "row-3-0");
        let before_rows = drawn_rows(&runtime);
        assert_eq!(color_at(&before_runs, "row-3-0", 0), color(t.ink_primary));
        assert_eq!(
            color_at(&before_runs, "row-3-0", 15),
            color(t.ink_secondary)
        );

        move_clock(
            &mut runtime,
            &fake,
            row.span.start().after(row.span.samples() * 4 / 5),
        );
        let after_runs = body_runs(&mut runtime);
        let after_style = single_style(&after_runs, "row-3-0");
        let after_rows = drawn_rows(&runtime);
        assert_eq!(before_style, after_style);
        assert_eq!(before_rows, after_rows);
        assert_eq!(color_at(&after_runs, "row-3-0", 15), color(t.ink_primary));
    }

    #[test]
    fn paused_stopped_and_unplayable_rows_return_to_normal_colors() {
        let (mut runtime, fake) = playback_fixture();
        let row = click_row_in_region(&mut runtime, &fake, 3);
        let t = theme_tokens(&runtime);
        move_clock(
            &mut runtime,
            &fake,
            row.span.start().after(row.span.samples() * 3 / 5),
        );
        let runs = body_runs(&mut runtime);
        assert_eq!(color_at(&runs, "row-3-0", 21), color(t.ink_secondary));
        assert_eq!(color_at(&runs, "row-0-0", 0), color(t.ink_muted));

        runtime_press(&mut runtime, Key::Text("p".into()));
        settle_frames(&mut runtime, 30);
        let runs = body_runs(&mut runtime);
        assert_eq!(color_at(&runs, "row-3-0", 0), color(t.ink_primary));
        assert_eq!(color_at(&runs, "row-3-0", 21), color(t.ink_primary));
        assert_eq!(color_at(&runs, "row-0-0", 0), color(t.ink_primary));

        runtime_press(&mut runtime, Key::Text("p".into()));
        settle_frames(&mut runtime, 30);
        fake.borrow_mut().state = Some(Observed::Ended);
        settle_frames(&mut runtime, 30);
        assert_eq!(runtime.state.listening.transport(), &Transport::Stopped);
        let runs = body_runs(&mut runtime);
        assert_eq!(color_at(&runs, "row-3-0", 0), color(t.ink_primary));
        assert_eq!(color_at(&runs, "row-0-0", 0), color(t.ink_primary));

        click_row_in_region(&mut runtime, &fake, 3);
        fake.borrow_mut().state = Some(Observed::Unplayable(Unplayable::Failed("boom".to_owned())));
        settle_frames(&mut runtime, 30);
        let runs = body_runs(&mut runtime);
        assert_eq!(color_at(&runs, "row-3-0", 0), color(t.ink_primary));
        assert_eq!(color_at(&runs, "row-0-0", 0), color(t.ink_primary));
    }

    #[test]
    fn selection_keeps_its_background_while_playback_moves_the_heard_row() {
        let (mut runtime, fake) = playback_fixture();
        click_row_in_region(&mut runtime, &fake, 0);
        runtime.pointer_move(5.0, 5.0);
        runtime_press(&mut runtime, Key::Down);
        settle_frames(&mut runtime, 30);
        let selected = runtime.state.selected.expect("selected row");
        let selected_key = row_widget_key(selected);
        let t = theme_tokens(&runtime);
        assert_eq!(
            element(&runtime, &selected_key)
                .expect("selected row")
                .effective_fill,
            Some(color(t.accent_surface))
        );
        assert_eq!(
            element(&runtime, "row-0-0")
                .expect("heard row")
                .effective_fill,
            Some(color(t.bg_base))
        );

        let row2 = row_in_region(&runtime, 2);
        move_clock(&mut runtime, &fake, row2.span.start().after(1_000));
        assert_eq!(runtime.state.selected, Some(selected));
        assert_eq!(
            element(&runtime, &selected_key)
                .expect("selected row")
                .effective_fill,
            Some(color(t.accent_surface))
        );
        let runs = body_runs(&mut runtime);
        assert_eq!(color_at(&runs, &selected_key, 0), color(t.ink_muted));
        assert_eq!(color_at(&runs, "row-2-0", 0), color(t.ink_primary));
    }

    #[test]
    fn filtering_out_the_heard_row_mutes_everything_and_following_returns_when_visible() {
        let (mut runtime, fake) = running_playback_fixture();
        click_row_in_region(&mut runtime, &fake, 0);
        let first = row_in_region(&runtime, 0);
        move_clock(&mut runtime, &fake, first.span.start().after(1_000));
        runtime.update(|state, _| state.toggle_speaker(2));
        settle_frames(&mut runtime, 30);
        let t = theme_tokens(&runtime);
        let runs = body_runs(&mut runtime);
        for (row, row_runs) in &runs {
            for (bytes, ink, _) in row_runs {
                assert_eq!(*ink, color(t.ink_muted), "{row} {bytes:?} is lit");
            }
        }
        let (offset_before, _) = transcript_scroll(&runtime);
        let hidden = row_in_region(&runtime, 5);
        assert!(matches!(hidden.speaker, RowSpeaker::Single(1)));
        move_clock(&mut runtime, &fake, hidden.span.start().after(1_000));
        settle_frames(&mut runtime, 30);
        let (offset_hidden, _) = transcript_scroll(&runtime);
        assert!((offset_hidden - offset_before).abs() <= 2.0);
        let runs = body_runs(&mut runtime);
        for row_runs in runs.values() {
            for (_, ink, _) in row_runs {
                assert_eq!(*ink, color(t.ink_muted));
            }
        }

        let visible = row_in_region(&runtime, 34);
        assert!(matches!(visible.speaker, RowSpeaker::Single(2)));
        move_clock(&mut runtime, &fake, visible.span.start().after(1_000));
        settle_frames(&mut runtime, 90);
        let (offset_visible, _) = transcript_scroll(&runtime);
        assert!(offset_visible > offset_hidden + 10.0);
        let runs = body_runs(&mut runtime);
        assert_eq!(
            color_at(&runs, &row_widget_key(visible.id), 0),
            color(t.ink_primary)
        );
    }

    #[test]
    fn pressing_a_row_during_the_lead_in_keeps_that_row_heard() {
        let (mut runtime, fake) = playback_fixture();
        let row2 = click_row_in_region(&mut runtime, &fake, 2);
        move_clock(&mut runtime, &fake, row2.span.start().after(1_000));
        let t = theme_tokens(&runtime);
        let runs = body_runs(&mut runtime);
        assert_eq!(color_at(&runs, "row-2-0", 0), color(t.ink_primary));
        let row3 = row_in_region(&runtime, 3);
        click_row(&mut runtime, &row3);
        let _ = take_commands(&fake);
        settle_frames(&mut runtime, 30);
        let runs = body_runs(&mut runtime);
        assert_eq!(color_at(&runs, "row-3-0", 0), color(t.ink_primary));
        assert_eq!(color_at(&runs, "row-3-0", 15), color(t.ink_secondary));
        for (bytes, ink, _) in &runs["row-2-0"] {
            assert_eq!(*ink, color(t.ink_muted), "row2 {bytes:?} still lit");
        }
    }

    #[test]
    fn row_press_and_p_start_following_and_visible_rows_do_not_scroll() {
        let (mut runtime, fake) = playback_fixture();
        let row3 = click_row_in_region(&mut runtime, &fake, 3);
        let (offset_start, _) = transcript_scroll(&runtime);
        move_clock(
            &mut runtime,
            &fake,
            row3.span.start().after(row3.span.samples() / 2),
        );
        settle_frames(&mut runtime, 30);
        let (offset_same, _) = transcript_scroll(&runtime);
        assert!((offset_same - offset_start).abs() <= 1.0);
        let row4 = row_in_region(&runtime, 4);
        move_clock(&mut runtime, &fake, row4.span.start().after(1_000));
        settle_frames(&mut runtime, 30);
        let (offset_visible, _) = transcript_scroll(&runtime);
        assert!((offset_visible - offset_start).abs() <= 1.0);
        let far = row_in_region(&runtime, 25);
        move_clock(&mut runtime, &fake, far.span.start().after(1_000));
        settle_frames(&mut runtime, 90);
        let (offset_far, _) = transcript_scroll(&runtime);
        assert!(offset_far > offset_start + 10.0);
        assert_centered(&runtime, far.id);

        let (mut runtime, fake) = playback_fixture();
        runtime_press(&mut runtime, Key::Text("p".into()));
        settle_frames(&mut runtime, 4);
        let far = row_in_region(&runtime, 25);
        move_clock(&mut runtime, &fake, far.span.start().after(1_000));
        settle_frames(&mut runtime, 90);
        assert_centered(&runtime, far.id);
    }

    #[test]
    fn button_enter_and_resume_start_following() {
        let (mut runtime, fake) = playback_fixture();
        click_element(&mut runtime, "play-button");
        let far = row_in_region(&runtime, 25);
        move_clock(&mut runtime, &fake, far.span.start().after(1_000));
        settle_frames(&mut runtime, 90);
        assert_centered(&runtime, far.id);

        click_element(&mut runtime, "play-button");
        settle_frames(&mut runtime, 30);
        runtime.update(|_, tx| tx.scroll_to_y("transcript", 0.0));
        settle_frames(&mut runtime, 4);
        click_element(&mut runtime, "play-button");
        settle_frames(&mut runtime, 90);
        assert_centered(&runtime, far.id);

        let (mut runtime, _fake) = playback_fixture();
        let far = row_in_region(&runtime, 25);
        runtime.update(|state, _| state.selected = Some(far.id));
        runtime_press(&mut runtime, Key::Enter);
        settle_frames(&mut runtime, 90);
        assert_centered(&runtime, far.id);
    }

    #[test]
    fn a_tall_heard_row_scrolls_once_without_repeating() {
        use umayado_core::speakers::Recognition;

        let spec = rune::AppSpec::without_init("test", (1000.0, 700.0), view);
        let handle = rune::App::new(spec).handle();
        let mut state = UiState::new(handle, host_for(true), None, false, None);
        let fake = state.enable_fake_audio();
        state.load_completed_fixture();
        state.reset_transcript(Mode::Plain);
        let text = "画面より高い行を作るために同じ文章を何度も繰り返します。".repeat(90);
        let half = text
            .char_indices()
            .nth(text.chars().count() / 2)
            .map_or(text.len(), |(index, _)| index);
        let span = Span::new(SamplePos::ZERO, SamplePos::new(32_000)).unwrap();
        let heard = Recognition::from_pieces(
            text.clone(),
            &[
                (
                    Span::new(SamplePos::new(0), SamplePos::new(16_000)).unwrap(),
                    text[..half].to_owned(),
                ),
                (
                    Span::new(SamplePos::new(16_000), SamplePos::new(32_000)).unwrap(),
                    text[half..].to_owned(),
                ),
            ],
        );
        state
            .projection
            .apply(Fact::RegionHeard(HeardRegion { span, heard }));
        state.refresh_shown();
        state.rows_version = state.rows_version.wrapping_add(1);
        let mut runtime =
            rune::Runtime::new(state, view, (1000.0, 700.0), rune::Env::new(true, 1.0));
        runtime.poll = Some(poll);
        runtime.on_key = Some(on_key);
        settle_frames(&mut runtime, 4);
        let row = row_in_region(&runtime, 0);
        assert!(
            element(&runtime, &row_widget_key(row.id))
                .expect("tall row")
                .rect[3]
                > 650.0,
            "row was not taller than the viewport"
        );
        runtime_press(&mut runtime, Key::Text("p".into()));
        settle_frames(&mut runtime, 90);
        let (offset_after_center, _) = transcript_scroll(&runtime);
        assert!(offset_after_center > 0.0);
        move_clock(&mut runtime, &fake, SamplePos::new(20_000));
        settle_frames(&mut runtime, 60);
        let (offset_later, _) = transcript_scroll(&runtime);
        assert!((offset_later - offset_after_center).abs() <= 1.0);
        let runs = body_runs(&mut runtime);
        let t = theme_tokens(&runtime);
        let row_runs = runs
            .get(&row_widget_key(row.id))
            .expect("tall row was not drawn");
        assert!(!row_runs.is_empty());
        for (_, ink, _) in row_runs {
            assert_eq!(*ink, color(t.ink_primary));
        }
    }

    #[test]
    fn hand_scroll_stops_following_but_programmatic_resize_and_new_rows_do_not() {
        let (mut runtime, fake) = playback_fixture();
        click_row_in_region(&mut runtime, &fake, 0);
        let row25 = row_in_region(&runtime, 25);
        move_clock(&mut runtime, &fake, row25.span.start().after(1_000));
        settle_frames(&mut runtime, 90);
        assert_centered(&runtime, row25.id);

        runtime.update(|_, tx| tx.scroll_to_y("transcript", 0.0));
        settle_frames(&mut runtime, 4);
        let row26 = row_in_region(&runtime, 26);
        move_clock(&mut runtime, &fake, row26.span.start().after(1_000));
        settle_frames(&mut runtime, 90);
        assert_centered(&runtime, row26.id);

        bump_rows(&mut runtime, 40);
        let row40 = row_in_region(&runtime, 40);
        move_clock(&mut runtime, &fake, row40.span.start().after(1_000));
        settle_frames(&mut runtime, 90);
        assert_centered(&runtime, row40.id);

        runtime.set_viewport((1000.0, 800.0), 1.0);
        settle_frames(&mut runtime, 4);
        let row55 = row_in_region(&runtime, 55);
        move_clock(&mut runtime, &fake, row55.span.start().after(1_000));
        settle_frames(&mut runtime, 90);
        assert_centered(&runtime, row55.id);

        let (before_wheel, _) = transcript_scroll(&runtime);
        runtime.wheel(500.0, 400.0, 0.05);
        settle_frames(&mut runtime, 20);
        let (after_wheel, _) = transcript_scroll(&runtime);
        assert!((after_wheel - before_wheel).abs() > 0.01);
        let row56 = row_in_region(&runtime, 56);
        move_clock(&mut runtime, &fake, row56.span.start().after(1_000));
        settle_frames(&mut runtime, 60);
        let (after_advance, _) = transcript_scroll(&runtime);
        assert!((after_advance - after_wheel).abs() <= 2.0);
        let t = theme_tokens(&runtime);
        let runs = body_runs(&mut runtime);
        assert_eq!(
            color_at(&runs, &row_widget_key(row56.id), 0),
            color(t.ink_primary)
        );
        let row70 = row_in_region(&runtime, 70);
        move_clock(&mut runtime, &fake, row70.span.start().after(1_000));
        settle_frames(&mut runtime, 90);
        let (after_far, _) = transcript_scroll(&runtime);
        assert!((after_far - after_wheel).abs() <= 2.0);

        runtime.update(|state, _| state.selected = Some(row25.id));
        runtime_press(&mut runtime, Key::Enter);
        settle_frames(&mut runtime, 90);
        assert_centered(&runtime, row25.id);
    }

    #[test]
    fn momentum_scroll_stops_following() {
        let (mut runtime, fake) = playback_fixture();
        click_row_in_region(&mut runtime, &fake, 0);
        let row25 = row_in_region(&runtime, 25);
        move_clock(&mut runtime, &fake, row25.span.start().after(1_000));
        settle_frames(&mut runtime, 90);
        assert_centered(&runtime, row25.id);
        let (before_fling, _) = transcript_scroll(&runtime);
        runtime.update(|_, tx| tx.fling("transcript", [0.0, 900.0]));
        settle_frames(&mut runtime, 240);
        let (after_fling, _) = transcript_scroll(&runtime);
        assert!((after_fling - before_fling).abs() > 0.01);
        let row35 = row_in_region(&runtime, 35);
        move_clock(&mut runtime, &fake, row35.span.start().after(1_000));
        settle_frames(&mut runtime, 90);
        let (after_advance, _) = transcript_scroll(&runtime);
        assert!((after_advance - after_fling).abs() <= 2.0);
    }

    #[test]
    fn selection_keys_stop_following_and_enter_follows_again() {
        let (mut runtime, fake) = playback_fixture();
        click_row_in_region(&mut runtime, &fake, 0);
        let row3 = row_in_region(&runtime, 3);
        move_clock(&mut runtime, &fake, row3.span.start().after(1_000));
        settle_frames(&mut runtime, 30);
        let (offset_before, _) = transcript_scroll(&runtime);
        runtime_press(&mut runtime, Key::Down);
        settle_frames(&mut runtime, 30);
        let (offset_selected, _) = transcript_scroll(&runtime);
        assert!((offset_selected - offset_before).abs() <= 2.0);
        let row4 = row_in_region(&runtime, 4);
        move_clock(&mut runtime, &fake, row4.span.start().after(1_000));
        settle_frames(&mut runtime, 30);
        let (offset_later, _) = transcript_scroll(&runtime);
        assert!((offset_later - offset_selected).abs() <= 2.0);
        let t = theme_tokens(&runtime);
        let runs = body_runs(&mut runtime);
        assert_eq!(color_at(&runs, "row-4-0", 0), color(t.ink_primary));
        assert_eq!(color_at(&runs, "row-3-0", 0), color(t.ink_muted));

        runtime_press(&mut runtime, Key::Enter);
        settle_frames(&mut runtime, 30);
        let far = row_in_region(&runtime, 20);
        move_clock(&mut runtime, &fake, far.span.start().after(1_000));
        settle_frames(&mut runtime, 90);
        assert_centered(&runtime, far.id);

        runtime_press(&mut runtime, Key::Text("j".into()));
        settle_frames(&mut runtime, 30);
        let (offset_after_j, _) = transcript_scroll(&runtime);
        let row25 = row_in_region(&runtime, 25);
        move_clock(&mut runtime, &fake, row25.span.start().after(1_000));
        settle_frames(&mut runtime, 60);
        let (after_j, _) = transcript_scroll(&runtime);
        assert!((after_j - offset_after_j).abs() <= 2.0);
    }

    #[test]
    fn new_rows_do_not_pull_while_following_but_stick_to_bottom_when_not() {
        let (mut runtime, fake) = running_playback_fixture();
        runtime.update(|_, tx| tx.scroll_to_bottom_instant("transcript"));
        settle_frames(&mut runtime, 4);
        assert_eq!(runtime.scroll_pinned("transcript"), Some(true));
        let bottom = bottom_visible_row(&runtime);
        click_row(&mut runtime, &bottom);
        let _ = take_commands(&fake);
        settle_frames(&mut runtime, 30);
        let (offset_before, max_before) = transcript_scroll(&runtime);
        bump_rows(&mut runtime, 3);
        settle_frames(&mut runtime, 30);
        let (offset_after, max_after) = transcript_scroll(&runtime);
        assert!(max_after > max_before + 5.0);
        assert!((offset_after - offset_before).abs() <= 1.0);

        runtime_press(&mut runtime, Key::Up);
        settle_frames(&mut runtime, 30);
        assert_eq!(runtime.scroll_pinned("transcript"), Some(false));
        let (offset_stopped, _) = transcript_scroll(&runtime);
        assert!((offset_stopped - offset_after).abs() <= 1.0);

        let (mut runtime, _fake) = running_playback_fixture();
        runtime.update(|_, tx| tx.scroll_to_bottom_instant("transcript"));
        settle_frames(&mut runtime, 4);
        assert_eq!(runtime.scroll_pinned("transcript"), Some(true));
        let (tail, tail_max) = transcript_scroll(&runtime);
        bump_rows(&mut runtime, 2);
        settle_frames(&mut runtime, 30);
        let (follow, follow_max) = transcript_scroll(&runtime);
        assert!(follow_max > tail_max);
        assert!((follow - follow_max).abs() <= 1.0);
        assert!((tail - tail_max).abs() <= 1.0);
    }

    #[test]
    fn a_pending_row_split_moves_the_highlight_to_the_right_new_row() {
        use umayado_core::speakers::{Recognition, Turn};

        let first = "最初の短い文。";
        let second = "これは二つ目の長い文で、折り返しの行数が変わることを確かめるために十分な長さにしておきます。";
        let heard = Recognition::from_pieces(
            format!("{first}{second}"),
            &[
                (
                    Span::new(SamplePos::new(0), SamplePos::new(16_000)).unwrap(),
                    first.to_owned(),
                ),
                (
                    Span::new(SamplePos::new(16_000), SamplePos::new(32_000)).unwrap(),
                    second.to_owned(),
                ),
            ],
        );
        let spec = rune::AppSpec::without_init("test", (1000.0, 700.0), view);
        let handle = rune::App::new(spec).handle();
        let mut state = UiState::new(handle, host_for(true), None, false, None);
        let fake = state.enable_fake_audio();
        state.load_completed_fixture();
        state.reset_transcript(Mode::Diarized);
        let span = Span::new(SamplePos::ZERO, SamplePos::new(32_000)).unwrap();
        state
            .projection
            .apply(Fact::RegionHeard(HeardRegion { span, heard }));
        state.refresh_shown();
        state.rows_version = state.rows_version.wrapping_add(1);
        let mut runtime =
            rune::Runtime::new(state, view, (1000.0, 700.0), rune::Env::new(true, 1.0));
        runtime.poll = Some(poll);
        runtime.on_key = Some(on_key);
        settle_frames(&mut runtime, 4);
        let pending = row_in_region(&runtime, 0);
        click_row(&mut runtime, &pending);
        let _ = take_commands(&fake);
        move_clock(&mut runtime, &fake, SamplePos::new(20_000));
        let t = theme_tokens(&runtime);
        let runs = body_runs(&mut runtime);
        assert_eq!(color_at(&runs, "row-0-0", 0), color(t.ink_primary));

        runtime.update(|state, _| {
            state.dispatch(UiAction::WorkerEvent(WorkerEvent::TurnsSettled(
                umayado_ui_model::projection::SettledTurns {
                    turns: vec![
                        Turn {
                            span: Span::new(SamplePos::new(0), SamplePos::new(16_000)).unwrap(),
                            speaker: 0,
                        },
                        Turn {
                            span: Span::new(SamplePos::new(16_000), SamplePos::new(32_000))
                                .unwrap(),
                            speaker: 1,
                        },
                    ],
                    watermark: SamplePos::new(32_000),
                },
            )));
        });
        settle_frames(&mut runtime, 30);
        let runs = body_runs(&mut runtime);
        for (bytes, ink, _) in &runs["row-0-0"] {
            assert_eq!(*ink, color(t.ink_muted), "row-0-0 {bytes:?} still lit");
        }
        assert_eq!(color_at(&runs, "row-0-1", 0), color(t.ink_primary));
    }

    #[test]
    fn a_late_clock_offset_moves_the_highlight() {
        let (mut runtime, fake) = playback_fixture();
        let row0 = click_row_in_region(&mut runtime, &fake, 0);
        move_clock(&mut runtime, &fake, row0.span.start().after(1_000));
        let t = theme_tokens(&runtime);
        let runs = body_runs(&mut runtime);
        assert_eq!(color_at(&runs, "row-0-0", 0), color(t.ink_primary));
        let row2 = row_in_region(&runtime, 2);
        let offset = i64::try_from(row2.span.start().since(row0.span.start())).unwrap();
        let id = runtime.state.listen_id;
        runtime.update(|state, _| state.receive_offset(id, ClockOffset(offset)));
        settle_frames(&mut runtime, 30);
        let runs = body_runs(&mut runtime);
        assert_eq!(color_at(&runs, "row-2-0", 0), color(t.ink_primary));
        for (bytes, ink, _) in &runs["row-0-0"] {
            assert_eq!(*ink, color(t.ink_muted), "row-0-0 {bytes:?} still lit");
        }
    }

    #[test]
    fn changing_the_recording_clears_highlight_and_following() {
        let (mut runtime, fake) = playback_fixture();
        runtime.state.host = Box::new(SilentHost);
        let row = click_row_in_region(&mut runtime, &fake, 3);
        move_clock(
            &mut runtime,
            &fake,
            row.span.start().after(row.span.samples() * 3 / 5),
        );
        let t = theme_tokens(&runtime);
        let runs = body_runs(&mut runtime);
        assert_eq!(color_at(&runs, "row-3-0", 0), color(t.ink_primary));
        assert_eq!(color_at(&runs, "row-3-0", 21), color(t.ink_secondary));
        take_commands(&fake);
        runtime.update(|state, _| {
            state.dispatch(UiAction::PickFile(PathBuf::from("demo/別の録音.m4a")));
            state.start_job();
        });
        settle_frames(&mut runtime, 4);
        runtime.update(|state, _| {
            let span = Span::new(SamplePos::new(16_000), SamplePos::new(32_000)).unwrap();
            state.projection.apply(Fact::RegionHeard(HeardRegion {
                span,
                heard: umayado_core::speakers::Recognition::from("新しい行".to_owned()),
            }));
            state.projection.apply(Fact::Finished);
            state.refresh_shown();
            state.rows_version = state.rows_version.wrapping_add(1);
        });
        settle_frames(&mut runtime, 30);
        let runs = body_runs(&mut runtime);
        assert_eq!(color_at(&runs, "row-0-0", 0), color(t.ink_primary));
        assert_eq!(runtime.state.heard, None);
        assert_eq!(runtime.state.following, Following::Off);
        let commands = take_commands(&fake);
        assert!(commands.contains(&AudioCommand::Pause));
    }

    fn same_start_fixture() -> (rune::Runtime<UiState>, Rc<RefCell<FakeAudioState>>) {
        use umayado_core::speakers::Recognition;

        let spec = rune::AppSpec::without_init("test", (1000.0, 700.0), view);
        let handle = rune::App::new(spec).handle();
        let mut state = UiState::new(handle, host_for(true), None, false, None);
        let fake = state.enable_fake_audio();
        state.load_completed_fixture();
        state.reset_transcript(Mode::Plain);
        for (start, end, text) in [(32_000, 64_000, "A"), (32_000, 48_000, "B")] {
            let span = Span::new(SamplePos::new(start), SamplePos::new(end)).unwrap();
            state.projection.apply(Fact::RegionHeard(HeardRegion {
                span,
                heard: Recognition::from(text.to_owned()),
            }));
        }
        state.refresh_shown();
        state.rows_version = state.rows_version.wrapping_add(1);
        let mut runtime =
            rune::Runtime::new(state, view, (1000.0, 700.0), rune::Env::new(true, 1.0));
        runtime.poll = Some(poll);
        runtime.on_key = Some(on_key);
        settle_frames(&mut runtime, 4);
        (runtime, fake)
    }

    #[test]
    fn pressed_row_wins_a_start_tie_for_click_and_enter() {
        let (mut runtime, fake) = same_start_fixture();
        let t = theme_tokens(&runtime);
        click_row_in_region(&mut runtime, &fake, 1);
        settle_frames(&mut runtime, 30);
        let runs = body_runs(&mut runtime);
        assert_eq!(color_at(&runs, "row-1-0", 0), color(t.ink_primary));
        assert_eq!(color_at(&runs, "row-0-0", 0), color(t.ink_muted));
        assert_eq!(runtime.state.selected, Some(RowKey { region: 1, line: 0 }));

        let (mut runtime, _fake) = same_start_fixture();
        runtime_press(&mut runtime, Key::Down);
        runtime_press(&mut runtime, Key::Down);
        assert_eq!(runtime.state.selected, Some(RowKey { region: 1, line: 0 }));
        runtime_press(&mut runtime, Key::Enter);
        settle_frames(&mut runtime, 30);
        let runs = body_runs(&mut runtime);
        assert_eq!(color_at(&runs, "row-1-0", 0), color(t.ink_primary));
        assert_eq!(color_at(&runs, "row-0-0", 0), color(t.ink_muted));
    }

    #[test]
    fn hiding_the_followed_row_stops_the_following_glide() {
        let (mut runtime, fake) = playback_fixture();
        runtime.set_viewport((1000.0, 400.0), 1.0);
        runtime.update(|state, _| state.toggle_speaker(2));
        settle_frames(&mut runtime, 4);
        click_row_in_region(&mut runtime, &fake, 1);
        let visible = row_in_region(&runtime, 25);
        assert!(matches!(visible.speaker, RowSpeaker::Single(2)));
        let (_, max) = transcript_scroll(&runtime);
        assert!(max > 100.0, "filtered list must overflow: max={max}");
        set_fake_clock(&fake, visible.span.start().after(1_000));
        settle_frames(&mut runtime, 2);
        let (offset_mid, _) = transcript_scroll(&runtime);
        assert!(offset_mid > 0.0, "following glide did not start");

        let hidden = row_in_region(&runtime, 26);
        assert!(matches!(hidden.speaker, RowSpeaker::Single(1)));
        set_fake_clock(&fake, hidden.span.start().after(1_000));
        settle_frames(&mut runtime, 2);
        let (offset_gone, _) = transcript_scroll(&runtime);
        settle_frames(&mut runtime, 30);
        let t = theme_tokens(&runtime);
        let runs = body_runs(&mut runtime);
        for row_runs in runs.values() {
            for (_, ink, _) in row_runs {
                assert_eq!(*ink, color(t.ink_muted));
            }
        }
        settle_frames(&mut runtime, 60);
        let (offset_later, _) = transcript_scroll(&runtime);
        assert!(
            (offset_later - offset_gone).abs() <= 2.0,
            "glide kept going after the row went away: {offset_gone:.2} -> {offset_later:.2}"
        );
    }

    #[test]
    fn starting_playback_during_momentum_ends_the_coast_and_keeps_following() {
        let (mut runtime, fake) = playback_fixture();
        let row3 = row_in_region(&runtime, 3);
        runtime.update(|state, _| state.selected = Some(row3.id));
        let (before_fling, _) = transcript_scroll(&runtime);
        runtime.fling(500.0, 400.0, -1_500.0);
        settle_frames(&mut runtime, 1);
        let (coasting, _) = transcript_scroll(&runtime);
        assert!(coasting > before_fling + 0.5, "fling did not coast");
        runtime_press(&mut runtime, Key::Enter);
        assert!(runtime.state.listening.is_playing());
        settle_frames(&mut runtime, 2);
        let (stopped, _) = transcript_scroll(&runtime);
        settle_frames(&mut runtime, 30);
        let (later, _) = transcript_scroll(&runtime);
        assert!(
            (later - stopped).abs() <= 2.0,
            "coast kept going after playback started: {stopped:.2} -> {later:.2}"
        );
        let far = row_in_region(&runtime, 25);
        move_clock(&mut runtime, &fake, far.span.start().after(1_000));
        settle_frames(&mut runtime, 90);
        assert_centered(&runtime, far.id);
    }

    #[test]
    fn pausing_following_at_the_bottom_resticks_for_new_rows() {
        let (mut runtime, fake) = running_playback_fixture();
        runtime.update(|_, tx| tx.scroll_to_bottom_instant("transcript"));
        settle_frames(&mut runtime, 4);
        assert_eq!(runtime.scroll_pinned("transcript"), Some(true));
        let bottom = bottom_visible_row(&runtime);
        click_row(&mut runtime, &bottom);
        let _ = take_commands(&fake);
        settle_frames(&mut runtime, 30);
        runtime_press(&mut runtime, Key::Text("p".into()));
        settle_frames(&mut runtime, 30);
        assert!(!runtime.state.listening.is_playing());
        assert_eq!(runtime.scroll_pinned("transcript"), Some(true));
        let (_, max_before) = transcript_scroll(&runtime);
        bump_rows(&mut runtime, 3);
        settle_frames(&mut runtime, 30);
        let (offset, max_after) = transcript_scroll(&runtime);
        assert!(max_after > max_before + 5.0);
        assert!(
            (offset - max_after).abs() <= 1.0,
            "new rows did not stay in view after pausing: {offset:.2}/{max_after:.2}"
        );
    }

    #[test]
    fn hand_scrolling_does_not_rebuild_the_view() {
        let mut runtime = scroll_fixture();
        settle_frames(&mut runtime, 4);
        let (offset_before, _) = transcript_scroll(&runtime);
        let before = runtime.frame_damage().commit;
        runtime.wheel(500.0, 400.0, 0.25);
        settle_frames(&mut runtime, 4);
        let (offset_after, max_after) = transcript_scroll(&runtime);
        assert!(
            (offset_after - offset_before).abs() > 0.05,
            "wheel did not move: {offset_before:.2} -> {offset_after:.2} max={max_after:.2}"
        );
        let damage = runtime.frame_damage();
        assert_eq!(
            damage.commit, before,
            "scrolling rebuilt the view: {:?}",
            damage.rebuilt
        );
    }

    #[test]
    fn following_ending_at_the_bottom_with_arrows_or_end_resticks() {
        let (mut runtime, fake) = running_playback_fixture();
        runtime.update(|_, tx| tx.scroll_to_bottom_instant("transcript"));
        settle_frames(&mut runtime, 4);
        let bottom = bottom_visible_row(&runtime);
        click_row(&mut runtime, &bottom);
        let _ = take_commands(&fake);
        settle_frames(&mut runtime, 30);
        runtime_press(&mut runtime, Key::Up);
        settle_frames(&mut runtime, 30);
        assert_eq!(runtime.scroll_pinned("transcript"), Some(true));
        let (_, max_before) = transcript_scroll(&runtime);
        bump_rows(&mut runtime, 2);
        settle_frames(&mut runtime, 30);
        let (offset, max_after) = transcript_scroll(&runtime);
        assert!(max_after > max_before + 5.0);
        assert!((offset - max_after).abs() <= 1.0);

        for observed in [
            Observed::Ended,
            Observed::Unplayable(Unplayable::Failed("boom".to_owned())),
        ] {
            let (mut runtime, fake) = running_playback_fixture();
            runtime.update(|_, tx| tx.scroll_to_bottom_instant("transcript"));
            settle_frames(&mut runtime, 4);
            let bottom = bottom_visible_row(&runtime);
            click_row(&mut runtime, &bottom);
            let _ = take_commands(&fake);
            settle_frames(&mut runtime, 30);
            fake.borrow_mut().state = Some(observed);
            settle_frames(&mut runtime, 30);
            assert!(!runtime.state.listening.is_playing());
            assert_eq!(runtime.scroll_pinned("transcript"), Some(true));
            let (_, max_before) = transcript_scroll(&runtime);
            bump_rows(&mut runtime, 2);
            settle_frames(&mut runtime, 30);
            let (offset, max_after) = transcript_scroll(&runtime);
            assert!(max_after > max_before + 5.0);
            assert!((offset - max_after).abs() <= 1.0);
        }
    }

    #[test]
    fn starting_playback_during_wheel_ease_ends_it_and_keeps_following() {
        let (mut runtime, fake) = playback_fixture();
        let row3 = row_in_region(&runtime, 3);
        runtime.update(|state, _| state.selected = Some(row3.id));
        let (before_wheel, _) = transcript_scroll(&runtime);
        runtime.wheel_event(
            rune::WheelEvent::new(0.0, -100.0)
                .at(500.0, 400.0)
                .notch(true),
        );
        settle_frames(&mut runtime, 1);
        let (easing, _) = transcript_scroll(&runtime);
        assert!(easing > before_wheel + 0.5, "wheel did not ease");
        runtime_press(&mut runtime, Key::Enter);
        assert!(runtime.state.listening.is_playing());
        settle_frames(&mut runtime, 2);
        let (stopped, _) = transcript_scroll(&runtime);
        settle_frames(&mut runtime, 30);
        let (later, _) = transcript_scroll(&runtime);
        assert!(
            (later - stopped).abs() <= 2.0,
            "wheel ease kept going after playback started: {stopped:.2} -> {later:.2}"
        );
        let far = row_in_region(&runtime, 25);
        move_clock(&mut runtime, &fake, far.span.start().after(1_000));
        settle_frames(&mut runtime, 90);
        assert_centered(&runtime, far.id);
    }

    fn following_at_the_end() -> (rune::Runtime<UiState>, Rc<RefCell<FakeAudioState>>) {
        let (mut runtime, fake) = running_playback_fixture();
        let near = row_in_region(&runtime, 3);
        click_row(&mut runtime, &near);
        let last = runtime
            .state
            .projection
            .rows()
            .iter()
            .max_by_key(|row| row.span.start())
            .cloned()
            .expect("last row");
        move_clock(&mut runtime, &fake, last.span.start().after(1_000));
        settle_frames(&mut runtime, 120);
        let (offset, max) = transcript_scroll(&runtime);
        assert!((offset - max).abs() <= 0.5, "not at the end");
        assert_eq!(runtime.scroll_pinned("transcript"), Some(false));
        (runtime, fake)
    }

    #[test]
    fn a_wheel_notch_up_from_the_end_moves_the_list_while_following() {
        let (mut runtime, _fake) = following_at_the_end();
        let (before, _) = transcript_scroll(&runtime);
        let notch = |lines| {
            rune::WheelEvent::new(0.0, lines)
                .at(500.0, 400.0)
                .notch(true)
        };
        runtime.wheel_event(notch(100.0));
        for _ in 0..240 {
            runtime.frame(1.0 / 240.0);
        }
        let (after, _) = transcript_scroll(&runtime);
        assert!(before - after > 50.0, "notch lost: {before} -> {after}");

        runtime.wheel_event(notch(-300.0));
        settle_frames(&mut runtime, 60);
        assert_eq!(runtime.scroll_pinned("transcript"), Some(true));
    }

    #[test]
    fn an_arrow_at_the_end_brings_a_far_selection_into_view_while_following() {
        let (mut runtime, _fake) = following_at_the_end();
        runtime_press(&mut runtime, Key::Down);
        settle_frames(&mut runtime, 120);
        let selected = runtime.state.selected.expect("selected row");
        assert_eq!(selected.region, 4);
        let row = element(&runtime, &row_widget_key(selected))
            .expect("selected row mounted")
            .rect;
        let list = element(&runtime, "transcript").expect("transcript").rect;
        assert!(row[1] >= list[1] - 1.0 && row[1] + row[3] <= list[1] + list[3] + 1.0);
    }

    #[test]
    fn a_wheel_notch_wins_over_a_row_change_in_the_same_frame() {
        let (mut runtime, fake) = playback_fixture();
        click_row_in_region(&mut runtime, &fake, 0);
        let row25 = row_in_region(&runtime, 25);
        move_clock(&mut runtime, &fake, row25.span.start().after(1_000));
        settle_frames(&mut runtime, 90);
        assert_centered(&runtime, row25.id);
        let (before, _) = transcript_scroll(&runtime);

        let far = row_in_region(&runtime, 35);
        runtime.wheel_event(
            rune::WheelEvent::new(0.0, 100.0)
                .at(500.0, 400.0)
                .notch(true),
        );
        set_fake_clock(&fake, far.span.start().after(1_000));
        settle_frames(&mut runtime, 90);
        let (after, _) = transcript_scroll(&runtime);
        assert!(before - after > 50.0, "notch lost: {before} -> {after}");
    }

    #[test]
    fn scrolling_up_as_the_recording_ends_keeps_the_new_place() {
        for (notch, points) in [(false, 20.0), (true, 100.0)] {
            let (mut runtime, fake) = following_at_the_end();
            let (before, _) = transcript_scroll(&runtime);
            runtime.wheel_event(
                rune::WheelEvent::new(0.0, points)
                    .at(500.0, 400.0)
                    .notch(notch),
            );
            fake.borrow_mut().state = Some(Observed::Ended);
            settle_frames(&mut runtime, 60);
            assert!(!runtime.state.listening.is_playing());
            let (after, _) = transcript_scroll(&runtime);
            assert!(before - after > 15.0, "notch={notch}: {before} -> {after}");
        }
    }

    #[test]
    fn resuming_on_a_hidden_row_at_the_end_is_not_pulled_by_new_rows() {
        let (mut runtime, fake) = running_playback_fixture();
        let hidden = click_row_in_region(&mut runtime, &fake, 0);
        assert!(matches!(hidden.speaker, RowSpeaker::Single(1)));
        runtime_press(&mut runtime, Key::Text("p".into()));
        runtime.update(|state, _| state.toggle_speaker(2));
        settle_frames(&mut runtime, 4);
        runtime.update(|_, tx| tx.scroll_to_bottom_instant("transcript"));
        settle_frames(&mut runtime, 4);
        assert_eq!(runtime.scroll_pinned("transcript"), Some(true));
        runtime_press(&mut runtime, Key::Text("p".into()));
        settle_frames(&mut runtime, 30);
        assert!(runtime.state.listening.is_playing());
        assert_eq!(runtime.state.heard, None);

        let (before, max_before) = transcript_scroll(&runtime);
        runtime.update(|state, _| append_speaker_turns(state, &[2, 2, 2]));
        settle_frames(&mut runtime, 30);
        let (after, max_after) = transcript_scroll(&runtime);
        assert!(max_after > max_before + 5.0, "no new rows shown");
        assert!((after - before).abs() <= 1.0, "pulled: {before} -> {after}");
    }

    #[test]
    fn playing_from_the_beginning_forgets_the_pressed_row_but_resuming_keeps_it() {
        let (mut runtime, fake) = same_start_fixture();
        let t = theme_tokens(&runtime);
        let at = SamplePos::new(33_000);
        click_row_in_region(&mut runtime, &fake, 1);
        move_clock(&mut runtime, &fake, at);
        runtime_press(&mut runtime, Key::Text("p".into()));
        settle_frames(&mut runtime, 4);
        runtime_press(&mut runtime, Key::Text("p".into()));
        move_clock(&mut runtime, &fake, at);
        let runs = body_runs(&mut runtime);
        assert_eq!(color_at(&runs, "row-1-0", 0), color(t.ink_primary));

        fake.borrow_mut().state = Some(Observed::Ended);
        settle_frames(&mut runtime, 4);
        assert_eq!(runtime.state.listening.transport(), &Transport::Stopped);
        fake.borrow_mut().state = None;
        runtime_press(&mut runtime, Key::Text("p".into()));
        move_clock(&mut runtime, &fake, at);
        assert!(runtime.state.listening.is_playing());
        let runs = body_runs(&mut runtime);
        assert_eq!(color_at(&runs, "row-0-0", 0), color(t.ink_primary));
        assert_eq!(color_at(&runs, "row-1-0", 0), color(t.ink_muted));
    }

    #[test]
    fn page_up_wins_over_a_row_change_in_the_same_frame() {
        let (mut runtime, fake) = playback_fixture();
        click_row_in_region(&mut runtime, &fake, 0);
        let row25 = row_in_region(&runtime, 25);
        move_clock(&mut runtime, &fake, row25.span.start().after(1_000));
        settle_frames(&mut runtime, 90);
        let (before, _) = transcript_scroll(&runtime);

        let next = row_in_region(&runtime, 26);
        runtime.key(KeyEvent {
            key: Key::PageUp,
            mods: rune::Mods::default(),
        });
        set_fake_clock(&fake, next.span.start().after(1_000));
        settle_frames(&mut runtime, 90);
        let (after, _) = transcript_scroll(&runtime);
        assert!(before - after > 200.0, "page lost: {before} -> {after}");
    }

    #[test]
    fn a_rebuilt_list_does_not_pull_while_the_heard_row_is_hidden() {
        thread_local! {
            static REPLAYED: std::cell::Cell<Option<TranscriptProjection>> =
                const { std::cell::Cell::new(None) };
        }
        let (mut runtime, fake) = running_playback_fixture();
        click_row_in_region(&mut runtime, &fake, 0);
        runtime.update(|state, _| state.toggle_speaker(2));
        settle_frames(&mut runtime, 30);
        assert_eq!(runtime.state.heard, None);

        let rows = runtime.state.projection.clone();
        runtime.update(|state, _| state.restart_transcript(Mode::Diarized));
        settle_frames(&mut runtime, 60);
        assert!(
            element(&runtime, "filter-empty").is_some(),
            "list still shown"
        );
        assert!(
            element(&runtime, "transcript").is_none(),
            "list still mounted"
        );
        // Replayed rows arrive inside the poll, before the list is laid out again.
        REPLAYED.set(Some(rows));
        runtime.poll = Some(|state, clock, tx| {
            let replayed = REPLAYED.take();
            let changed = replayed.is_some();
            if let Some(rows) = replayed {
                state.projection = rows;
                state.refresh_shown();
                state.rows_version = state.rows_version.wrapping_add(1);
            }
            poll(state, clock, tx) || changed
        });
        settle_frames(&mut runtime, 30);
        assert!(runtime.state.listening.is_playing());
        assert_eq!(runtime.state.heard, None);

        let (before, max_before) = transcript_scroll(&runtime);
        runtime.update(|state, _| append_speaker_turns(state, &[2, 2, 2]));
        settle_frames(&mut runtime, 30);
        let (after, max_after) = transcript_scroll(&runtime);
        assert!(max_after > max_before + 5.0, "no new rows shown");
        assert!((after - before).abs() <= 1.0, "pulled: {before} -> {after}");
    }

    #[test]
    fn a_sideways_wheel_turn_keeps_following() {
        let (mut runtime, fake) = playback_fixture();
        click_row_in_region(&mut runtime, &fake, 0);
        let mut turn = rune::WheelEvent::new(0.0, 100.0)
            .at(500.0, 400.0)
            .notch(true);
        turn.mods.shift = true;
        runtime.wheel_event(turn);
        settle_frames(&mut runtime, 30);
        let far = row_in_region(&runtime, 25);
        move_clock(&mut runtime, &fake, far.span.start().after(1_000));
        settle_frames(&mut runtime, 90);
        assert_centered(&runtime, far.id);
    }

    #[test]
    fn a_diagonal_shift_wheel_turn_scrolls_and_ends_following() {
        let (mut runtime, fake) = playback_fixture();
        click_row_in_region(&mut runtime, &fake, 0);
        let row25 = row_in_region(&runtime, 25);
        move_clock(&mut runtime, &fake, row25.span.start().after(1_000));
        settle_frames(&mut runtime, 90);
        assert_centered(&runtime, row25.id);
        let (before, _) = transcript_scroll(&runtime);

        let mut turn = rune::WheelEvent::new(1.0, 100.0)
            .at(500.0, 400.0)
            .notch(true);
        turn.mods.shift = true;
        runtime.wheel_event(turn);
        let next = row_in_region(&runtime, 26);
        set_fake_clock(&fake, next.span.start().after(1_000));
        settle_frames(&mut runtime, 90);
        assert!(runtime.state.listening.is_playing());
        let (after, _) = transcript_scroll(&runtime);
        assert!(before - after > 50.0, "notch lost: {before} -> {after}");
        assert_eq!(runtime.state.following, Following::Off);
    }

    #[test]
    fn a_second_wheel_notch_over_the_toolbar_within_100_ms_does_not_move_the_list() {
        let notch = |dy| rune::WheelEvent::new(0.0, dy).at(500.0, 400.0).notch(true);
        let (mut single, _) = playback_fixture();
        single.wheel_event(notch(-100.0));
        settle_frames(&mut single, 60);
        let (one_notch, _) = transcript_scroll(&single);
        assert!(one_notch > 50.0, "first notch did not move: {one_notch}");

        let (mut runtime, _) = playback_fixture();
        let toolbar = element(&runtime, "toolbar").expect("toolbar").rect;
        let x = toolbar[0] + toolbar[2] * 0.5;
        let y = toolbar[1] + toolbar[3] * 0.5;
        runtime.wheel_event(notch(-100.0));
        runtime.frame(1.0 / 60.0);
        runtime.pointer_move(x, y);
        runtime.frame(1.0 / 60.0);
        runtime.wheel_event(rune::WheelEvent::new(0.0, -100.0).at(x, y).notch(true));
        settle_frames(&mut runtime, 60);
        let (after, _) = transcript_scroll(&runtime);
        assert!(
            (after - one_notch).abs() <= 2.0,
            "second notch over the toolbar moved the list: one={one_notch:.2} after={after:.2}"
        );
    }

    #[test]
    fn a_second_wheel_notch_over_the_speaker_list_within_100_ms_scrolls_the_list() {
        let add_speakers = |runtime: &mut rune::Runtime<UiState>| {
            runtime.update(|state, _| {
                append_speaker_turns(state, &[4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15]);
            });
            settle_frames(runtime, 4);
            assert!(speakers_present(runtime.state.projection.rows()).len() > 8);
        };
        let notch = |dy| rune::WheelEvent::new(0.0, dy).at(500.0, 400.0).notch(true);
        let (mut single, _) = playback_fixture();
        add_speakers(&mut single);
        single.wheel_event(notch(-100.0));
        settle_frames(&mut single, 60);
        let (one_notch, _) = transcript_scroll(&single);
        assert!(one_notch > 50.0, "first notch did not move: {one_notch}");

        let (mut runtime, _) = playback_fixture();
        add_speakers(&mut runtime);
        runtime.wheel_event(notch(-100.0));
        runtime.frame(1.0 / 60.0);
        let trigger = element(&runtime, "filter-trigger")
            .expect("filter trigger")
            .rect;
        let tx = trigger[0] + trigger[2] * 0.5;
        let ty = trigger[1] + trigger[3] * 0.5;
        runtime.pointer_move(tx, ty);
        runtime.pointer_down(tx, ty);
        runtime.pointer_up(tx, ty);
        runtime.frame(1.0 / 60.0);
        runtime.frame(1.0 / 60.0);
        let list = element(&runtime, "filter-list").expect("filter list").rect;
        let x = list[0] + list[2] * 0.5;
        let y = list[1] + list[3] * 0.5;
        runtime.pointer_move(x, y);
        runtime.frame(1.0 / 60.0);
        runtime.wheel_event(rune::WheelEvent::new(0.0, -100.0).at(x, y).notch(true));
        settle_frames(&mut runtime, 60);
        let (filter_offset, filter_max) = named_scroll(&runtime, "filter-options");
        assert!(
            filter_max > 0.0,
            "speaker list cannot scroll: max={filter_max}"
        );
        assert!(
            filter_offset > 50.0,
            "second notch over the speaker list did not scroll it: offset={filter_offset:.2}"
        );
        let (after, _) = transcript_scroll(&runtime);
        assert!(
            (after - one_notch).abs() <= 2.0,
            "second notch over the speaker list moved the transcript: one={one_notch:.2} after={after:.2}"
        );
    }

    #[test]
    fn idle_after_playing_requests_no_wake() {
        let (mut runtime, fake) = playback_fixture();
        settle_frames(&mut runtime, 4);
        let idle = runtime.wake_deadline();
        assert_eq!(idle, None);
        click_row_in_region(&mut runtime, &fake, 0);
        settle_frames(&mut runtime, 4);
        assert!(runtime.wake_deadline().is_some());
        fake.borrow_mut().state = Some(Observed::Ended);
        settle_frames(&mut runtime, 4);
        assert_eq!(runtime.state.listening.transport(), &Transport::Stopped);
        assert_eq!(runtime.wake_deadline(), idle);
    }
}
