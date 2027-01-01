use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::num::NonZeroU32;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use rune::text::installed_families;
use rune::{
    Align, AppHandle, Color, ColorSpan, Cursor, Cx, Drag, El, Family, FileDialogOptions, GridTrack,
    HelpLook, KeepAwakeGuard, Key, KeyEvent, Orientation, PhysicalInput, ScrollPos, ScrollSource,
    ScrollSpec, Side, TextEdit, TextStyle, Tx, col, el, row, spacer, text, text_input,
};
use umayado_core::{RATE, SamplePos, Span, Task};
use umayado_models::{Catalog, Entry};
use umayado_sessions::{EditsStatus, ExportOutcome, ExportPolicy};
use umayado_ui_model::edit::{
    EditHistory, EditOp, EditedRow, EditedTranscript, RowId, SpeakerChoice, SpeakerId,
};
use umayado_ui_model::eta::ProgressSnapshot;
use umayado_ui_model::jobs::{Failure, JobId, Jobs, Outcome, Phase, Standing, Stop, restore};
use umayado_ui_model::layout::{
    FontConfig, FontMetricsKey, LabelStyle, LayoutMetrics, RowLook, STRIP_HEIGHT_PX, ViewPreset,
};
use umayado_ui_model::listen::{
    AudioCommand, ClockOffset, Intent, Lead, Listening, Observed, PlayerTime, Transport,
    Unplayable, seek_time,
};
use umayado_ui_model::live::{Change, Live, progress_of};
use umayado_ui_model::projection::{
    Fact, Mode, RowKey, RowSpeaker, SettledTurns, TranscriptProjection,
};
use umayado_ui_model::protocol::{JobPath, JobSpec, JournalPlace, ModelChoice, ModelSelection};
use umayado_ui_model::review::{
    Decision, Detected, GlossaryCache, ReviewQueue, ReviewStore, Step, detect,
};
use umayado_ui_model::session::{LabelId, Session, SessionId, SessionStatus, name_from_recording};
use umayado_ui_model::settings::{
    InstalledModels, JkDirection, JobSettings, ModelPlan, RunModels, Settings, Slot, ViewSettings,
};
use umayado_ui_model::setup::{
    Draft, Problem, compose_output_path, free_output_name, free_session_name, job_spec,
};
use umayado_ui_model::shelf::{LocalTime, RowEnd, Shelf, ShelfData, ShelfSession, ShelfView};
use umayado_ui_model::shortcuts::{EditPlaybackAction, EditPlaybackKeys};
use umayado_ui_model::shown::{
    SpeakerFilter, edited_heard_row, edited_shown_rows, edited_speakers_present,
};
use umayado_ui_model::theme::{
    Interaction, PaletteId, Polarity, ResolvedTheme, Rgb, SemanticTokens, ThemeMode, ThemeSelection,
};
use umayado_ui_model::vocabulary::Vocabulary;

use crate::audio::{AudioOut, FakeAudio, FakeAudioState, RuneAudio, spawn_offset_probe};
use crate::bridge::{DemoWorkerHost, FromWorker, ProcessWorkerHost, WorkerHost, WorkerSink};
use crate::demo_data;
use crate::flow::FlowState;
use crate::sessions::{RecordingPresence, SessionEdit, SessionStore, SessionsOrigin, now_ms};
use crate::settings_file;

mod dialogs;
mod downloads;
mod editing;
#[cfg(test)]
mod editing_tests;
mod fixtures;
mod menus;
mod review;
mod sidebar;
mod undo;
mod update;
mod vocabulary;
#[cfg(test)]
mod vocabulary_tests;
mod work;

use dialogs::{DialogKind, DialogState};
use editing::{AdjustTimeDraft, HeaderRename, InsertRowDraft, InsertSpeakerChoice, RowBodyEdit};
use menus::{MenuAnchor, PopupMenuState};
use undo::UndoNote;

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

const FILTER_PANEL_WIDTH: f32 = 176.0;
const FILTER_LIST_MAX_HEIGHT: f32 = 248.0;
const PLAY_BUTTON_WIDTH: f32 = 84.0;
const PLAYBACK_WAKE: Duration = Duration::from_millis(16);

#[derive(Clone, PartialEq, Eq)]
struct ShelfKey {
    version: u64,
    open: Option<SessionId>,
    work: Vec<(bool, SessionId)>,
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
    Top(RowId),
    Reveal(RowId),
}

struct LoadedTranscript {
    projection: TranscriptProjection,
    notice: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SettingsSection {
    Transcript,
    Vocabulary,
    Appearance,
    Controls,
    Models,
    Update,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ActiveScreen {
    Workspace,
    Settings(SettingsSection),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Notice {
    Banner,
    QueueStopped,
    Failure,
    QueueDamaged,
    Session,
    Library,
    Unreadable,
    LabelsRebuilt,
    LabelsUnreadable,
    EditsDamaged,
    ReviewDamaged,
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
    id: RowId,
    text_hash: u64,
    opens_turn: bool,
    marked: bool,
    height: f32,
}

#[derive(Default)]
struct HeightCache {
    key: Option<FontMetricsKey>,
    body_width: u32,
    stack: bool,
    slots: Vec<RowHeightSlot>,
}

struct HeightLayout<'a> {
    preset: ViewPreset,
    metrics: &'a LayoutMetrics,
    body_width: u32,
    stack: bool,
    editing: Option<(RowId, &'a str)>,
    review: Option<&'a ReviewQueue>,
}

impl HeightCache {
    fn prepare(&mut self, rows: &[EditedRow], shown: &[usize], layout: HeightLayout<'_>) {
        let HeightLayout {
            preset,
            metrics,
            body_width,
            stack,
            editing,
            review,
        } = layout;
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
            let text = editing
                .filter(|(id, _)| *id == row.id)
                .map_or(row.text.as_str(), |(_, text)| text);
            let text_hash = fnv1a(text.as_bytes());
            let marked = review
                .and_then(|queue| queue.item(row.id))
                .is_some_and(|item| item.is_open());
            let reusable = self.slots.get(index).is_some_and(|slot| {
                slot.id == row.id
                    && slot.text_hash == text_hash
                    && slot.opens_turn == look.opens_turn
                    && slot.marked == marked
            });
            if reusable {
                continue;
            }
            let height = estimate_row_height(text, look, metrics, body_width, stack, marked);
            let slot = RowHeightSlot {
                id: row.id,
                text_hash,
                opens_turn: look.opens_turn,
                marked,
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
    marked: bool,
) -> f32 {
    let lines = estimate_lines(text, metrics.body_size_px as f32, body_width as f32);
    let marked_extra = if marked {
        review::ROW_REVIEW_LINE_HEIGHT_PX
    } else {
        0.0
    };
    if stack {
        let height = metrics.line_height_px as f32 * lines as f32
            + 30.0
            + metrics.divider_px as f32
            + marked_extra;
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
        + metrics.divider_px as f32
        + marked_extra;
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
    main_width: f32,
    list_shown: bool,
) -> u32 {
    let width = main_width.max(240.0);
    if list_shown && width < 560.0 {
        return (width - 42.0).max(80.0).round() as u32;
    }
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

trait SurfaceMix {
    fn hover_surface(&self) -> Rgb;
    fn press_surface(&self) -> Rgb;
}

impl SurfaceMix for SemanticTokens {
    fn hover_surface(&self) -> Rgb {
        self.bg_surface.mix(self.ink_primary, 5)
    }

    fn press_surface(&self) -> Rgb {
        self.bg_surface.mix(self.ink_primary, 9)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Heard {
    row: RowId,
    said: usize,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Following {
    #[default]
    Off,
    On {
        row: Option<RowId>,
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

enum InView {
    Nothing,
    Session(SessionId),
    Setup {
        draft: Draft,
        back: Option<SessionId>,
    },
}

impl InView {
    fn session(&self) -> Option<&SessionId> {
        match self {
            Self::Session(id) => Some(id),
            Self::Nothing | Self::Setup { .. } => None,
        }
    }

    fn draft(&self) -> Option<&Draft> {
        match self {
            Self::Setup { draft, .. } => Some(draft),
            Self::Nothing | Self::Session(_) => None,
        }
    }

    fn draft_mut(&mut self) -> Option<&mut Draft> {
        match self {
            Self::Setup { draft, .. } => Some(draft),
            Self::Nothing | Self::Session(_) => None,
        }
    }
}

pub(crate) struct UiState {
    handle: AppHandle<UiState>,
    host: Box<dyn WorkerHost>,
    jobs: Jobs,
    read: TranscriptProjection,
    live: HashMap<SessionId, Live>,
    speaker_filter: SpeakerFilter,
    filter_menu_open: bool,
    shown: Vec<usize>,
    speakers: Vec<usize>,
    clock: Instant,
    rows_version: u64,
    heights: RefCell<HeightCache>,
    settings: Settings,
    screen: ActiveScreen,
    capturing_edit_key: Option<EditPlaybackAction>,
    edit_key_error: Option<String>,
    drag_hover: bool,
    selected: Option<RowId>,
    visible: Range<usize>,
    edits: EditHistory,
    edits_damaged_notice: Option<String>,
    edits_quarantine_pending: bool,
    edited: EditedTranscript,
    detected: Detected,
    glossary_cache: GlossaryCache,
    review_store: ReviewStore,
    review: ReviewQueue,
    review_damaged_notice: Option<String>,
    review_last: Option<review::LastReviewDecision>,
    row_edit: Option<RowBodyEdit>,
    header_rename: Option<HeaderRename>,
    insert_draft: Option<InsertRowDraft>,
    adjust_time_draft: Option<AdjustTimeDraft>,
    speaker_edits: Vec<(SpeakerId, TextEdit)>,
    speaker_errors: Vec<(SpeakerId, String)>,
    new_speaker_edit: TextEdit,
    new_speaker_error: Option<String>,
    rename_session_edit: TextEdit,
    rename_session_error: Option<String>,
    env_models_folder: Option<PathBuf>,
    models_folder: PathBuf,
    models_folder_is_custom: bool,
    models_scan: Result<ModelOptions, String>,
    unusable_models: Vec<(String, String)>,
    downloads: Arc<Mutex<downloads::DownloadRegistry>>,
    update: Arc<Mutex<update::UpdateRegistry>>,
    demo_models: bool,
    output_name_edit: TextEdit,
    output_name_synced: String,
    output_name_error: Option<&'static str>,
    sessions: SessionStore,
    view: InView,
    shelf: Shelf,
    shelf_version: u64,
    shelf_cache: RefCell<ShelfCache>,
    shelf_shown: Vec<SessionId>,
    focus_session: Option<SessionId>,
    popup_menu: Option<PopupMenuState>,
    dialog: Option<DialogState>,
    label_edits: Vec<(LabelId, TextEdit)>,
    label_add_edit: TextEdit,
    vocabulary_edits: Vec<TextEdit>,
    vocabulary_rows: Vec<vocabulary::VocabularyRowState>,
    vocabulary_next_row_id: u64,
    vocabulary_add_edit: TextEdit,
    vocabulary_error: Option<String>,
    undo_note: Option<UndoNote>,
    fixture_media: Option<tempfile::TempDir>,
    pub(crate) flow: FlowState,
    #[cfg(test)]
    flow_now_override: Option<Instant>,
    search_edit: TextEdit,
    search_focused: bool,
    session_filter_menu_open: bool,
    folded: bool,
    grip_hovered: bool,
    sidebar_drag: Option<SidebarDrag>,
    work_open: bool,
    pending_scroll: Option<PendingScroll>,
    pending_scroll_delay: u8,
    pending_focus: Option<String>,
    pending_focus_delay: u8,
    list_focus_active: bool,
    shelf_now_override: Option<LocalTime>,
    presence: RecordingPresence,
    known_presence: HashMap<SessionId, (String, bool)>,
    presence_generation: usize,
    session_notice: Option<String>,
    recording_missing: bool,
    closed: bool,
    settings_path: Option<PathBuf>,
    settings_write_failed: bool,
    persistent_settings_error: Option<String>,
    sleep_guard: Option<KeepAwakeGuard>,
    failure_hidden: bool,
    transient_error: Option<String>,
    queue_stopped_notice: bool,
    worker_messages: Arc<Mutex<Vec<(JobId, FromWorker)>>>,
    listening: Listening,
    audio: Box<dyn AudioOut>,
    fake_audio: Option<Rc<RefCell<FakeAudioState>>>,
    listen_id: u64,
    listen_path: Option<PathBuf>,
    waker: Option<rune::Waker>,
    file_dialog_open: bool,
    heard: Option<Heard>,
    following: Following,
    pressed: Option<RowId>,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Probe {
    pub(crate) rows: usize,
    pub(crate) provisional: usize,
    pub(crate) running: bool,
    pub(crate) paused: bool,
    pub(crate) setup: bool,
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
    default_models_folder_from(std::env::var_os("LOCALAPPDATA").as_deref())
}

fn default_models_folder_from(local_app_data: Option<&std::ffi::OsStr>) -> PathBuf {
    match local_app_data.filter(|base| !base.is_empty()) {
        Some(base) => PathBuf::from(base).join("umayado").join("models"),
        None => PathBuf::from("models"),
    }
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
        at_once: umayado_ui_model::settings::Limit::default(),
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
        Self::with_sessions(
            handle,
            host,
            env_models,
            prepare_demo,
            settings_path,
            SessionsOrigin::Temporary,
        )
    }

    pub(crate) fn with_sessions(
        handle: AppHandle<UiState>,
        host: Box<dyn WorkerHost>,
        env_models: Option<PathBuf>,
        prepare_demo: bool,
        settings_path: Option<PathBuf>,
        sessions_origin: SessionsOrigin,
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
        let sessions = SessionStore::open(sessions_origin);
        let run_startup_update = settings_path.is_some() && settings.check_updates_on_startup;
        let (vocabulary_edits, vocabulary_rows) =
            vocabulary::initial_vocabulary_rows(sessions.vocabulary());
        let vocabulary_next_row_id = vocabulary_rows.len() as u64;
        let waiting = restore(sessions.initial_queue(), |id| sessions.can_wait(id));
        let jobs = Jobs::reopened(settings.job.at_once, waiting);
        let mut state = Self {
            handle,
            host,
            jobs,
            read: TranscriptProjection::new(Mode::Diarized),
            live: HashMap::new(),
            speaker_filter: SpeakerFilter::default(),
            filter_menu_open: false,
            shown: Vec::new(),
            speakers: Vec::new(),
            clock: Instant::now(),
            rows_version: 0,
            heights: RefCell::new(HeightCache::default()),
            settings,
            screen: ActiveScreen::Workspace,
            capturing_edit_key: None,
            edit_key_error: None,
            drag_hover: false,
            selected: None,
            visible: 0..0,
            edits: EditHistory::new(),
            edits_damaged_notice: None,
            edits_quarantine_pending: false,
            edited: EditedTranscript::build(
                &TranscriptProjection::new(Mode::Diarized),
                &EditHistory::new(),
            ),
            detected: Detected::default(),
            glossary_cache: GlossaryCache::default(),
            review_store: ReviewStore::default(),
            review: ReviewQueue::default(),
            review_damaged_notice: None,
            review_last: None,
            row_edit: None,
            header_rename: None,
            insert_draft: None,
            adjust_time_draft: None,
            speaker_edits: Vec::new(),
            speaker_errors: Vec::new(),
            new_speaker_edit: TextEdit::new(""),
            new_speaker_error: None,
            rename_session_edit: TextEdit::new(""),
            rename_session_error: None,
            env_models_folder: env_models,
            models_folder,
            models_folder_is_custom,
            models_scan,
            unusable_models,
            downloads: Arc::new(Mutex::new(downloads::DownloadRegistry::default())),
            update: Arc::new(Mutex::new(update::UpdateRegistry::default())),
            demo_models: false,
            output_name_edit: TextEdit::new(""),
            output_name_synced: String::new(),
            output_name_error: None,
            sessions,
            view: InView::Nothing,
            shelf: Shelf::new(),
            shelf_version: 0,
            shelf_cache: RefCell::new(ShelfCache::default()),
            shelf_shown: Vec::new(),
            focus_session: None,
            popup_menu: None,
            dialog: None,
            label_edits: Vec::new(),
            label_add_edit: TextEdit::new(""),
            vocabulary_edits,
            vocabulary_rows,
            vocabulary_next_row_id,
            vocabulary_add_edit: TextEdit::new(""),
            vocabulary_error: None,
            undo_note: None,
            fixture_media: None,
            flow: FlowState::new(),
            #[cfg(test)]
            flow_now_override: None,
            search_edit: TextEdit::new(""),
            search_focused: false,
            session_filter_menu_open: false,
            folded: sidebar_folded,
            grip_hovered: false,
            sidebar_drag: None,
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
            session_notice: None,
            recording_missing: false,
            closed: false,
            settings_path,
            settings_write_failed: false,
            persistent_settings_error: load_error,
            sleep_guard: None,
            failure_hidden: false,
            transient_error: None,
            queue_stopped_notice: false,
            worker_messages: Arc::new(Mutex::new(Vec::new())),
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
        if prepare_demo || state.sessions.sessions().is_empty() {
            state.view = InView::Setup {
                draft: Draft::new(),
                back: None,
            };
        }
        if prepare_demo {
            state.prepare_demo_inputs();
        }
        state.request_presence_all();
        if run_startup_update {
            state.start_update_check(false);
        }
        state
    }

    pub(crate) fn open_session_id(&self) -> Option<&SessionId> {
        self.view.session()
    }

    fn setup_input(&self) -> Option<&JobPath> {
        self.view.draft()?.input()
    }

    fn setup_output(&self) -> Option<&JobPath> {
        self.view.draft()?.output()
    }

    fn setup_problem(&self) -> Option<Problem> {
        self.view.draft()?.problem()
    }

    fn view_recording(&self) -> Option<PathBuf> {
        match &self.view {
            InView::Session(id) => self
                .sessions
                .sessions()
                .iter()
                .find(|stored| &stored.id == id)
                .map(|stored| PathBuf::from(&stored.session.recording)),
            InView::Setup { draft, .. } => draft.input().map(|input| input.as_path().to_path_buf()),
            InView::Nothing => None,
        }
    }

    fn shelf_now(&self) -> LocalTime {
        self.shelf_now_override
            .unwrap_or_else(|| umayado_supervisor::local_time(now_ms()))
    }

    pub(crate) fn transcript(&self) -> &TranscriptProjection {
        if let Some(id) = self.open_session_id()
            && let Some(live) = self.live.get(id)
        {
            return live.transcript();
        }
        &self.read
    }

    fn view_progress(&self) -> ProgressSnapshot {
        let Some(id) = self.open_session_id() else {
            return ProgressSnapshot::default();
        };
        self.progress_for(id)
    }

    fn bump_shelf(&mut self) {
        self.shelf_version = self.shelf_version.wrapping_add(1);
    }

    fn request_presence_all(&mut self) {
        let items: Vec<(SessionId, String)> = self
            .sessions
            .sessions()
            .iter()
            .map(|stored| (stored.id.clone(), stored.session.recording.clone()))
            .collect();
        self.presence.request(items);
    }

    fn request_presence_one(&mut self, id: &SessionId, path: &str) {
        self.presence.request(vec![(id.clone(), path.to_owned())]);
    }

    fn missing_for(&self, id: &SessionId, recording: &str) -> bool {
        self.known_presence
            .get(id)
            .filter(|(path, _)| path == recording)
            .is_some_and(|(_, exists)| !exists)
    }

    fn update_open_missing(&mut self) {
        let Some(id) = self.open_session_id().cloned() else {
            self.recording_missing = false;
            return;
        };
        let recording = self
            .sessions
            .sessions()
            .iter()
            .find(|stored| stored.id == id)
            .map(|stored| stored.session.recording.clone());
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
        for stored in self.sessions.sessions() {
            let before = self.known_presence.get(&stored.id);
            let after = snapshot.get(&stored.id);
            let before_missing = before
                .filter(|(path, _)| path == &stored.session.recording)
                .map(|(_, exists)| !exists);
            let after_missing = after
                .filter(|(path, _)| path == &stored.session.recording)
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
            open: self.open_session_id().cloned(),
            work: self.work_key_ids(),
            now: (now.year, now.month, now.day, now.hour, now.minute),
            shelf: self.shelf.clone(),
        };
        let mut cache = self.shelf_cache.borrow_mut();
        if cache.key.as_ref() != Some(&key) {
            let view = self.with_shelf_data(|data| self.shelf.view(data));
            cache.view = view;
            cache.key = Some(key);
        }
        let view = &mut cache.view;
        let (work, main, archive) = (&mut view.work, &mut view.main, &mut view.archive);
        for row in work
            .iter_mut()
            .chain(main.iter_mut())
            .chain(archive.iter_mut())
        {
            if let Some(job) = self.jobs.running().iter().find(|job| job.session == row.id) {
                row.end = RowEnd::Running {
                    percent: self.session_percent(&job.session),
                };
            }
        }
        drop(cache);
        std::cell::Ref::map(self.shelf_cache.borrow(), |cache| &cache.view)
    }

    pub(crate) fn sync_shelf_focus(&mut self) {
        let shown = self.shelf_view_cached().shown.clone();
        let order_changed = self.shelf_shown != shown;
        if let Some(focus) = self.focus_session.clone()
            && !shown.contains(&focus)
        {
            self.focus_session =
                umayado_ui_model::shelf::focus_after_leaving(&self.shelf_shown, &focus, &shown);
            if self.list_focus_active
                && let Some(next) = &self.focus_session
            {
                self.pending_focus = Some(sidebar::session_widget_key(next));
            }
        } else if order_changed
            && self.list_focus_active
            && let Some(focus) = self.focus_session.clone()
        {
            self.pending_focus = Some(sidebar::session_widget_key(&focus));
        }
        if self
            .focus_session
            .as_ref()
            .is_none_or(|id| !shown.contains(id))
        {
            self.focus_session = self
                .open_session_id()
                .cloned()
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
            self.session_filter_menu_open = false;
            self.flow.forget_sessions();
        }
        if !folded {
            if let Some(open) = self.open_session_id().cloned() {
                self.focus_session = Some(open);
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
        tx.scroll_to_instant("session-list-scroll", 0.0, 0.0);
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
        tx.scroll_to_instant("session-list-scroll", 0.0, 0.0);
    }

    pub(crate) fn show_work(&mut self, tx: &mut Tx) {
        if self.folded {
            self.set_folded(false);
            self.save_sidebar_settings();
        }
        self.work_open = true;
        self.clear_search_and_filter(tx);
        tx.instant();
    }

    pub(crate) fn focus_search(&mut self, tx: &mut Tx) {
        self.session_filter_menu_open = false;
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
            self.focus_session
                .clone()
                .filter(|id| view.shown.contains(id))
                .or_else(|| {
                    self.open_session_id()
                        .cloned()
                        .filter(|id| view.shown.contains(id))
                })
                .or_else(|| view.shown.first().cloned())
        };
        if let Some(id) = target {
            self.focus_session = Some(id.clone());
            self.list_focus_active = true;
            let key = sidebar::session_widget_key(&id);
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
                    self.open_session(&id);
                }
                true
            }
            Key::Down => {
                let first = self.shelf_view_cached().shown.first().cloned();
                if let Some(id) = first {
                    self.focus_session = Some(id.clone());
                    self.list_focus_active = true;
                    let key = sidebar::session_widget_key(&id);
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

    fn end_list_focus(&mut self) {
        self.list_focus_active = false;
        self.pending_focus = None;
    }

    fn drop_list_focus_when_focus_moved(&mut self, tx: &Tx) {
        if !self.list_focus_active || self.pending_focus.is_some() {
            return;
        }
        let Some(focused) = tx.focused() else {
            return;
        };
        if tx.focus_within("session-list-scroll")
            || tx.focus_within("work-list")
            || tx.focus_within("archive-list")
            || focus_key_is_session_control(focused)
        {
            return;
        }
        self.end_list_focus();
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
                self.open_session_id()
                    .cloned()
                    .filter(|id| view.shown.contains(id))
                    .or_else(|| {
                        self.focus_session
                            .clone()
                            .filter(|id| view.shown.contains(id))
                    })
                    .or_else(|| view.shown.first().cloned())
            };
            if let Some(id) = target {
                self.focus_session = Some(id.clone());
                self.list_focus_active = true;
                let key = sidebar::session_widget_key(&id);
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
                view.next_session(self.open_session_id()).cloned()
            } else {
                view.previous_session(self.open_session_id()).cloned()
            }
        };
        if let Some(id) = next {
            self.open_session(&id);
        }
    }

    pub(crate) fn new_recording(&mut self, tx: &mut Tx) {
        if self.search_focused {
            self.search_focused = false;
            tx.blur();
        }
        let previous = self.open_session_id().cloned();
        self.leave_open_session(None);
        self.view = InView::Setup {
            draft: Draft::new(),
            back: previous,
        };
        self.recording_missing = false;
        self.session_notice = None;
        self.selected = None;
        self.reset_transcript(Mode::Plain);
        self.flow.forget_sessions();
        self.output_name_error = None;
        self.sync_setup_panel(false);
        self.bump_shelf();
        self.sync_shelf_focus();
    }

    pub(crate) fn leave_setup(&mut self) {
        if self.sessions.sessions().is_empty() {
            return;
        }
        let back = match &self.view {
            InView::Setup { back, .. } => back.clone(),
            _ => None,
        };
        self.output_name_error = None;
        self.sync_setup_panel(false);
        if let Some(id) = back
            && self
                .sessions
                .sessions()
                .iter()
                .any(|stored| stored.id == id)
        {
            self.show_session(&id, false);
        } else {
            self.view = InView::Nothing;
            self.bump_shelf();
            self.sync_shelf_focus();
        }
    }

    fn prepare_demo_inputs(&mut self) {
        self.install_demo_models(demo_data::demo_catalog());
        if let Some(draft) = self.view.draft_mut() {
            let _ = draft.choose(demo_data::demo_input_path());
        }
        self.sync_setup_panel(true);
    }

    fn install_demo_models(&mut self, catalog: demo_data::DemoCatalog) {
        let options = demo_model_options(catalog);
        let at_once = self.settings.job.at_once;
        self.settings.job = demo_job(&options);
        self.settings.job.at_once = at_once;
        self.models_scan = Ok(options);
        self.unusable_models.clear();
        self.demo_models = true;
    }

    fn sync_setup_panel(&mut self, input_changed: bool) {
        if input_changed {
            self.output_name_error = None;
        }
        if self.setup_input().is_none() {
            return;
        }
        if input_changed {
            self.rescan_models();
        }
        let Some(output) = self.setup_output().cloned() else {
            return;
        };
        let name = display_file_name(output.as_path());
        let editing = self.output_name_edit.text != self.output_name_synced
            || self.output_name_error.is_some();
        if !input_changed && (editing || self.output_name_edit.text == name) {
            return;
        }
        self.set_output_name(name);
        let dir = output
            .as_path()
            .parent()
            .map_or_else(PathBuf::new, Path::to_path_buf);
        match compose_output_path(&dir, &self.output_name_edit.text) {
            Ok(normalized) => {
                if output.as_path() != normalized.as_path() {
                    if let Some(draft) = self.view.draft_mut() {
                        draft.set_output(normalized.clone());
                    }
                    self.set_output_name(display_file_name(&normalized));
                }
            }
            Err(error) => self.output_name_error = Some(error.japanese()),
        }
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
        let Some(output) = self.setup_output().cloned() else {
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
                self.set_output_path(path);
                true
            }
            Err(error) => {
                self.output_name_error = Some(error.japanese());
                true
            }
        }
    }

    fn change_output_folder(&mut self, folder: PathBuf) {
        let Some(current) = self.setup_output().cloned() else {
            return;
        };
        let Some(file_name) = current.as_path().file_name() else {
            return;
        };
        let path = folder.join(file_name);
        self.set_output_path(path);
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
        self.cancel_all_downloads();
        self.settings.models_folder = Some(folder.to_string_lossy().into_owned());
        self.apply_models_folder();
        self.persist_settings();
        self.rescan_models();
    }

    fn reset_models_folder(&mut self) {
        self.cancel_all_downloads();
        self.settings.models_folder = None;
        self.apply_models_folder();
        self.persist_settings();
        self.rescan_models();
    }

    fn worker_sink(&self) -> WorkerSink {
        let handle = self.handle.clone();
        let queued = Arc::clone(&self.worker_messages);
        Arc::new(move |job, message| {
            if let Ok(mut messages) = queued.lock() {
                messages.push((job, message));
            }
            handle.update(move |state, tx| {
                state.drain_worker_messages();
                state.arm_replay_wake(tx);
            });
        })
    }

    fn set_output_path(&mut self, path: PathBuf) {
        self.transient_error = None;
        if let Some(draft) = self.view.draft_mut() {
            draft.set_output(path);
            self.sync_setup_panel(false);
        }
    }

    fn pick_file(&mut self, path: PathBuf) {
        self.clear_local_notice();
        self.choose_setup_file(|draft| draft.choose(path));
    }

    pub(crate) fn drop_files(&mut self, paths: Vec<PathBuf>) {
        self.clear_local_notice();
        self.choose_setup_file(|draft| draft.drop_files(paths));
    }

    fn clear_local_notice(&mut self) {
        self.transient_error = None;
        self.failure_hidden = false;
    }

    fn choose_setup_file(&mut self, choose: impl FnOnce(&mut Draft) -> bool) {
        let previous = self.open_session_id().cloned();
        let back = match &self.view {
            InView::Setup { back, .. } => back.clone(),
            _ => previous.clone(),
        };
        let redo = match &self.view {
            InView::Setup { draft, .. } => draft.redo().cloned(),
            _ => previous
                .as_ref()
                .filter(|id| self.is_reusable_failed(id))
                .cloned(),
        };
        let mut draft = self.view.draft().cloned().unwrap_or_default();
        let accepted = choose(&mut draft);
        if accepted {
            self.leave_open_session(None);
            draft.set_redo(redo.clone());
            self.number_output(&mut draft, redo.as_ref());
            self.view = InView::Setup { draft, back };
            self.output_name_error = None;
            self.reset_transcript(Mode::Plain);
            self.bump_shelf();
            self.sync_setup_panel(true);
        } else if let Some(shown) = self.view.draft_mut() {
            *shown = draft;
            self.sync_setup_panel(false);
        } else if let Some(problem) = draft.problem() {
            self.transient_error = Some(problem.japanese().to_owned());
        }
    }

    pub(crate) fn dismiss_banner(&mut self) {
        if let Some(draft) = self.view.draft_mut() {
            draft.dismiss();
        }
    }

    pub(crate) fn clock_ms(&self) -> u64 {
        u64::try_from(self.clock.elapsed().as_millis()).unwrap_or(u64::MAX)
    }

    pub(crate) fn poll(&mut self, now: Instant, tx: &mut Tx) -> bool {
        let typed = self.sync_output_name_from_edit();
        self.sync_presence();
        self.drop_list_focus_when_focus_moved(tx);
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
        let undo_changed = self.poll_undo_note(tx);
        let changed = self.flush_replay_if_due(now);
        let playback_changed = self.poll_playback(tx);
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
        let rows = self.edited.rows();
        let index = edited_heard_row(rows, at, self.pressed)?;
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
            self.cancel_pending_scroll();
        }
    }

    fn play_from_row(&mut self, id: RowId, start: SamplePos) {
        self.selected = Some(id);
        self.cancel_pending_scroll();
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
        let Some(row) = self.edited.row(id) else {
            return false;
        };
        let start = row.span.start();
        self.pressed = Some(id);
        self.cancel_pending_scroll();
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

    fn leave_open_session(&mut self, next_audio: Option<PathBuf>) {
        if let Some(previous) = self.open_session_id().cloned() {
            self.save_last_viewed_row(Some(&previous));
        }
        self.set_listening_path(next_audio);
        self.detected = Detected::default();
        self.glossary_cache.clear();
        self.review_store = ReviewStore::default();
        self.review = ReviewQueue::default();
        self.review_damaged_notice = None;
        self.review_last = None;
    }

    fn restart_listening(&mut self) {
        let path = self.view_recording();
        self.set_listening_path(path);
    }

    fn instant_ms(&self, now: Instant) -> u64 {
        u64::try_from(now.saturating_duration_since(self.clock).as_millis()).unwrap_or(u64::MAX)
    }

    fn arm_replay_wake(&self, tx: &mut Tx) {
        self.arm_replay_wake_at(tx, Instant::now());
    }

    fn arm_replay_wake_at(&self, tx: &mut Tx, now: Instant) {
        let now_ms = self.instant_ms(now);
        let delay = self
            .live
            .values()
            .filter_map(|live| live.replay_delay(now_ms))
            .min();
        if let Some(delay) = delay {
            tx.wake_after(Duration::from_millis(delay));
        }
    }

    fn apply_live_change(&mut self, session_id: &SessionId, change: Change) {
        if !change.rows || self.open_session_id() != Some(session_id) {
            return;
        }
        let before: Vec<RowId> = self
            .review
            .items()
            .iter()
            .filter(|item| item.is_open())
            .map(|item| item.row)
            .collect();
        self.refresh_shown();
        let after: Vec<RowId> = self
            .review
            .items()
            .iter()
            .filter(|item| item.is_open())
            .map(|item| item.row)
            .collect();
        if change.relayout || before != after {
            self.rows_version = self.rows_version.wrapping_add(1);
        }
    }

    fn flush_replay_if_due(&mut self, now: Instant) -> bool {
        let now_ms = self.instant_ms(now);
        let keys: Vec<SessionId> = self.live.keys().cloned().collect();
        let mut changed = false;
        for id in keys {
            let change = match self.live.get_mut(&id) {
                Some(live) => live.flush_if_due(now_ms),
                None => continue,
            };
            if change.rows {
                changed = true;
            }
            self.apply_live_change(&id, change);
            if change.save {
                self.save_progress_now(&id, now);
            }
        }
        changed
    }

    fn save_progress_now(&mut self, session_id: &SessionId, now: Instant) {
        let now_ms = self.instant_ms(now);
        let Some(live) = self.live.get_mut(session_id) else {
            return;
        };
        live.mark_saved(now_ms);
        let reached = live.reached();
        let settled = live.settled();
        let length = live.length();
        self.sessions.enqueue(
            session_id.clone(),
            SessionEdit::Progress {
                reached,
                settled,
                length,
            },
        );
    }

    fn is_reusable_failed(&mut self, id: &SessionId) -> bool {
        let Ok(session) = self.sessions.load(id) else {
            return false;
        };
        matches!(session.status, SessionStatus::Failed { .. }) && !self.sessions.journal_exists(id)
    }

    fn reset_transcript(&mut self, mode: Mode) {
        self.speaker_filter.clear();
        self.restart_transcript(mode);
        self.restart_listening();
    }

    fn restart_transcript(&mut self, mode: Mode) {
        self.read = TranscriptProjection::new(mode);
        self.edits = EditHistory::new();
        self.edits_damaged_notice = None;
        self.edits_quarantine_pending = false;
        self.detected = Detected::default();
        self.glossary_cache.clear();
        self.review_store = ReviewStore::default();
        self.review = ReviewQueue::default();
        self.review_damaged_notice = None;
        self.review_last = None;
        self.row_edit = None;
        self.header_rename = None;
        self.rows_version = self.rows_version.wrapping_add(1);
        self.selected = None;
        self.visible = 0..0;
        self.filter_menu_open = false;
        self.refresh_shown();
    }

    fn refresh_shown(&mut self) {
        self.rebuild_edited_transcript();
        let (speakers, shown, next_selected) = {
            let rows = self.edited.rows();
            let speakers = edited_speakers_present(rows);
            let shown = edited_shown_rows(rows, &self.speaker_filter);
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
            (speakers, shown, next_selected)
        };
        self.selected = next_selected;
        self.shown = shown;
        self.speakers = speakers;
        if !self.filter_control_visible() {
            self.filter_menu_open = false;
        }
        if self
            .row_edit
            .as_ref()
            .is_some_and(|edit| self.edited.row(edit.row).is_none())
        {
            self.row_edit = None;
        }
        if self
            .header_rename
            .as_ref()
            .is_some_and(|rename| self.open_session_id() != Some(&rename.id))
        {
            self.header_rename = None;
        }
        let detected = detect(self.transcript());
        let glossary = match self.open_session_id().cloned() {
            Some(id) => {
                let vocabulary = self
                    .sessions
                    .sessions()
                    .iter()
                    .find(|stored| stored.id == id)
                    .map(|stored| &stored.session.vocabulary);
                match vocabulary {
                    Some(vocabulary) => self.glossary_cache.diagnostics(vocabulary, &self.edited),
                    None => {
                        self.glossary_cache.clear();
                        Vec::new()
                    }
                }
            }
            None => {
                self.glossary_cache.clear();
                Vec::new()
            }
        };
        let review = ReviewQueue::build(
            &detected.diagnostics,
            &glossary,
            &self.edited,
            &self.review_store,
            &self.speaker_filter,
        );
        self.detected = detected;
        self.review = review;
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

    fn rescan_models(&mut self) {
        if self.demo_models {
            return;
        }
        let (scan, unusable) = scan_models(&self.models_folder);
        self.models_scan = scan;
        self.unusable_models = unusable;
        self.refresh_license_models();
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
        if let Some(problem) = self.setup_problem() {
            return Some((Notice::Banner, problem.japanese().to_owned()));
        }
        if self.queue_stopped_notice {
            return Some((
                Notice::QueueStopped,
                "保存に失敗したため、キューの処理を停止しました。".to_owned(),
            ));
        }
        if let Some(failure) = self.view_failure()
            && !self.failure_hidden
        {
            let mut message = match failure {
                Failure::Refused(reason) => reason.clone(),
                Failure::Crashed { code: Some(code) } => {
                    format!("処理が中断されました（終了コード {code}）。")
                }
                Failure::Crashed { code: None } => "処理が中断されました。".to_owned(),
            };
            if let Some(extra) = &self.session_notice {
                message.push('\n');
                message.push_str(extra);
            }
            if self.recording_missing {
                message.push_str(
                    "\n音声ファイルが見つかりません（移動または削除された可能性があります）。",
                );
            }
            return Some((Notice::Failure, message));
        }
        if self.sessions.queue_damaged() {
            return Some((
                Notice::QueueDamaged,
                "キューを読み込めませんでした。待機中だったセッションは一時停止になっています。"
                    .to_owned(),
            ));
        }
        if let Some(error) = self.sessions.error() {
            return Some((Notice::Library, error));
        }
        if self.sessions.unreadable_count() > 0 && !self.sessions.unreadable_hidden() {
            return Some((
                Notice::Unreadable,
                format!(
                    "読み込めないセッションフォルダーが {} 件あります。",
                    self.sessions.unreadable_count()
                ),
            ));
        }
        if self.sessions.labels_rebuilt() {
            return Some((
                Notice::LabelsRebuilt,
                "ラベルファイルが破損していたため、ラベルを再作成しました。以前のファイルはバックアップされています。"
                    .to_owned(),
            ));
        }
        if self.sessions.labels_unreadable() {
            return Some((
                Notice::LabelsUnreadable,
                "ラベルを読み込めませんでした。セッションは表示していますが、ラベルの変更は保存できません。"
                    .to_owned(),
            ));
        }
        if let Some(message) = &self.edits_damaged_notice {
            return Some((Notice::EditsDamaged, message.clone()));
        }
        if let Some(message) = &self.review_damaged_notice {
            return Some((Notice::ReviewDamaged, message.clone()));
        }
        if let Some(error) = &self.session_notice {
            return Some((Notice::Session, error.clone()));
        }
        if let Some(error) = &self.persistent_settings_error {
            return Some((Notice::Settings, error.clone()));
        }
        self.transient_error
            .as_ref()
            .map(|error| (Notice::Local, error.clone()))
    }

    fn dismiss(&mut self, notice: Notice) {
        match notice {
            Notice::Banner => self.dismiss_banner(),
            Notice::QueueStopped => self.queue_stopped_notice = false,
            Notice::Failure => self.failure_hidden = true,
            Notice::QueueDamaged => self.sessions.dismiss_queue_damaged(),
            Notice::Session => self.session_notice = None,
            Notice::Library => self.sessions.dismiss_error(),
            Notice::Unreadable => self.sessions.dismiss_unreadable(),
            Notice::LabelsRebuilt => self.sessions.dismiss_labels_rebuilt(),
            Notice::LabelsUnreadable => self.sessions.dismiss_labels_unreadable(),
            Notice::EditsDamaged => self.edits_damaged_notice = None,
            Notice::ReviewDamaged => self.review_damaged_notice = None,
            Notice::Settings => self.persistent_settings_error = None,
            Notice::Local => self.transient_error = None,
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
        if self.output_name_error.is_some() || self.setup_input().is_none() {
            return;
        }
        let Some((_selection, models)) = self.ready_selection() else {
            return;
        };
        self.remember_models(&models);
        self.start_job();
        self.persist_settings();
        if self.view_job().is_some() {
            tx.focus("primary-action", true);
        }
    }

    pub(crate) fn open_session(&mut self, id: &SessionId) {
        if self.open_session_id() == Some(id) && !self.is_failed_without_journal(id) {
            self.focus_session = Some(id.clone());
            return;
        }
        self.show_session(id, true);
    }

    fn is_failed_without_journal(&self, id: &SessionId) -> bool {
        self.sessions
            .sessions()
            .iter()
            .find(|stored| stored.id == *id)
            .is_some_and(|stored| {
                matches!(stored.session.status, SessionStatus::Failed { .. })
                    && !self.sessions.journal_exists(id)
            })
    }

    fn show_session(&mut self, id: &SessionId, open_setup_for_failure: bool) {
        self.commit_pending_edits_before_switch();
        let running = matches!(self.jobs.standing(id), Some(Standing::Running(_)));
        let (session, loaded, journal) = if running {
            let Some(session) = self.saved_session(id).cloned() else {
                return;
            };
            (session, None, None)
        } else {
            let session = match self.sessions.load(id) {
                Ok(session) => session,
                Err(error) => {
                    self.transient_error = Some(error);
                    return;
                }
            };
            let Some(journal_path) = self.sessions.journal_path(id) else {
                self.transient_error = Some("セッションの保存先を開けません。".to_owned());
                return;
            };
            let journal = match JobPath::try_from(journal_path) {
                Ok(journal) => journal,
                Err(_) => {
                    self.transient_error =
                        Some("セッションの保存先のパスを使えません。".to_owned());
                    return;
                }
            };
            let journal_exists = self.sessions.journal_exists(id);
            let failed_without_journal =
                matches!(session.status, SessionStatus::Failed { .. }) && !journal_exists;
            let loaded = self.load_transcript(id, &session);
            (
                session,
                Some(loaded),
                Some((journal, failed_without_journal)),
            )
        };
        let recording = session.recording.clone();
        let (history, damaged_notice, quarantine) = match self.sessions.load_edits(id) {
            Ok(loaded) => {
                let notice = loaded.notice();
                let quarantine = loaded.status != EditsStatus::Clean;
                (loaded.history, notice, quarantine)
            }
            Err(error) => {
                self.transient_error = Some(error);
                (EditHistory::new(), None, false)
            }
        };
        self.edits = history;
        self.edits_damaged_notice = damaged_notice;
        self.edits_quarantine_pending = quarantine;
        self.row_edit = None;
        self.header_rename = None;
        if self.open_session_id() != Some(id) {
            self.leave_open_session(Some(PathBuf::from(&recording)));
        } else {
            self.set_listening_path(Some(PathBuf::from(&recording)));
        }
        self.load_review_for_session(id);
        if session.unseen {
            self.sessions.enqueue(id.clone(), SessionEdit::Seen(false));
        }
        self.recording_missing = self.missing_for(id, &recording);
        self.speaker_filter.clear();
        self.filter_menu_open = false;
        self.pending_scroll = None;
        self.pending_scroll_delay = 0;
        self.visible = 0..0;
        self.rows_version = self.rows_version.wrapping_add(1);
        self.failure_hidden = false;
        self.focus_session = Some(id.clone());
        self.session_notice = None;
        let setup_view = if running {
            self.view = InView::Session(id.clone());
            false
        } else {
            let (Some(loaded), Some((journal, failed_without_journal))) = (loaded, journal) else {
                return;
            };
            let setup_view = open_setup_for_failure && failed_without_journal;
            self.read = loaded.projection;
            if setup_view {
                let mut draft = Draft::from_job(
                    &job_spec(&session, journal, umayado_core::worker_threads()),
                    Some(id.clone()),
                );
                self.number_output(&mut draft, Some(id));
                self.view = InView::Setup {
                    draft,
                    back: Some(id.clone()),
                };
                self.flow.forget_sessions();
            } else {
                self.view = InView::Session(id.clone());
                self.session_notice = loaded.notice;
            }
            setup_view
        };
        if setup_view {
            self.selected = None;
            self.refresh_shown();
            self.sync_setup_panel(true);
        } else {
            self.rebuild_edited_transcript();
            self.restore_reading_place(&session);
            self.refresh_shown();
            self.sync_setup_panel(false);
        }
        self.bump_shelf();
        self.set_screen(ActiveScreen::Workspace);
        self.sync_shelf_focus();
        self.request_presence_one(id, &recording);
    }

    fn restore_reading_place(&mut self, session: &Session) {
        let (selected, scroll) = {
            let rows = self.edited.rows();
            let has_row = |row: RowId| rows.iter().any(|candidate| candidate.id == row);
            let selected = session
                .last_viewed_row
                .map(RowId::Recognised)
                .filter(|row| has_row(*row));
            let scroll = session
                .last_top_row
                .map(RowId::Recognised)
                .filter(|row| has_row(*row))
                .map(PendingScroll::Top)
                .or_else(|| selected.map(PendingScroll::Reveal));
            (selected, scroll)
        };
        self.selected = selected;
        self.pending_scroll = scroll;
        self.pending_scroll_delay = u8::from(self.pending_scroll.is_some());
    }

    fn load_transcript(&self, id: &SessionId, session: &Session) -> LoadedTranscript {
        let journal_path = self.sessions.journal_path(id);
        let journal_exists = self.sessions.journal_exists(id);
        let failed_without_journal =
            matches!(session.status, SessionStatus::Failed { .. }) && !journal_exists;
        let never_ran_without_journal = !journal_exists
            && matches!(
                &session.status,
                SessionStatus::Interrupted { reached, settled }
                    if *reached == SamplePos::ZERO && *settled == SamplePos::ZERO
            );
        let (facts, ending, mut notice) = if failed_without_journal || never_ran_without_journal {
            (Vec::new(), None, None)
        } else {
            match journal_path.as_deref() {
                Some(path) => match umayado_journal::read_recognition(path) {
                    Ok(recognised) => (recognised.facts, recognised.ending, None),
                    Err(umayado_journal::ReadError::Damaged(damaged)) => (
                        damaged.read.facts,
                        damaged.read.ending,
                        Some(format!(
                            "文字起こしデータの一部が破損しています: {}",
                            damaged.reason
                        )),
                    ),
                    Err(error) => (Vec::new(), None, Some(error.to_string())),
                },
                None => (
                    Vec::new(),
                    None,
                    Some("セッションの保存先を開けません。".to_owned()),
                ),
            }
        };
        let mode = if session.models.diarization.is_some() {
            Mode::Diarized
        } else {
            Mode::Plain
        };
        let mut projection = TranscriptProjection::new(mode);
        projection.ingest(facts);
        if matches!(session.status, SessionStatus::Done { .. }) && !projection.is_finished() {
            projection.ingest([Fact::Finished]);
        }
        if let SessionStatus::Interrupted { settled, .. } | SessionStatus::Failed { settled, .. } =
            &session.status
        {
            projection.ingest([Fact::TurnsSettled(SettledTurns {
                turns: Vec::new(),
                watermark: *settled,
            })]);
        }
        if let SessionStatus::Done { lines, .. } = &session.status
            && journal_exists
            && (ending.is_none()
                || u64::try_from(projection.rows().len()).is_ok_and(|shown| shown < *lines))
        {
            let missing = "文字起こしの一部が欠けています。";
            notice = Some(match notice {
                Some(existing) => format!("{existing}\n{missing}"),
                None => missing.to_owned(),
            });
        }
        LoadedTranscript { projection, notice }
    }

    pub(crate) fn relink_session(&mut self, id: &SessionId, path: PathBuf) {
        if self.session_running(id) {
            self.transient_error =
                Some("処理中のセッションの音声ファイルは変更できません。".to_owned());
            return;
        }
        let path = match JobPath::try_from(path) {
            Ok(path) => path,
            Err(_) => {
                self.transient_error = Some(Problem::PathNotUnicode.japanese().to_owned());
                return;
            }
        };
        let recording = path.as_path().to_string_lossy().into_owned();
        if let Err(error) = self
            .sessions
            .update_now(id, |session| session.recording = recording.clone())
        {
            self.transient_error = Some(error);
            return;
        }
        self.request_presence_one(id, &recording);
        self.bump_shelf();
        if self.open_session_id() != Some(id) {
            return;
        }
        let actual = path.as_path().to_path_buf();
        self.recording_missing = false;
        self.set_listening_path(Some(actual));
        self.sync_setup_panel(false);
    }

    pub(crate) fn relink_open_session(&mut self, path: PathBuf) {
        let Some(id) = self.open_session_id().cloned() else {
            return;
        };
        self.relink_session(&id, path);
    }

    pub(crate) fn save_last_viewed_row(&mut self, id: Option<&SessionId>) {
        let Some(id) = id else {
            return;
        };
        let selected = self.selected.and_then(row_key_of);
        let selected_visible = selected.is_some_and(|selected| {
            self.selected
                .is_some_and(|row| self.row_is_visible(row) && row_key_of(row) == Some(selected))
        });
        let top = if self.visible.is_empty() {
            match self.pending_scroll {
                Some(PendingScroll::Top(row)) => row_key_of(row),
                _ => None,
            }
        } else if selected_visible {
            None
        } else {
            self.topmost_visible_row().and_then(row_key_of)
        };
        self.sessions
            .enqueue(id.clone(), SessionEdit::LastView { selected, top });
    }

    fn row_is_visible(&self, row: RowId) -> bool {
        if self.visible.is_empty() {
            return false;
        }
        let rows = self.edited.rows();
        let Some(shown_index) = self.shown.iter().position(|&row_index| {
            rows.get(row_index)
                .is_some_and(|candidate| candidate.id == row)
        }) else {
            return false;
        };
        self.visible.contains(&shown_index)
    }

    fn current_scroll_place(&self) -> Option<PendingScroll> {
        if let Some(pending) = self.pending_scroll {
            return Some(pending);
        }
        if self.visible.is_empty() {
            return None;
        }
        self.topmost_visible_row().map(PendingScroll::Top)
    }

    fn topmost_visible_row(&self) -> Option<RowId> {
        let index = self.visible.start;
        let rows = self.edited.rows();
        let shown_index = *self.shown.get(index)?;
        rows.get(shown_index).map(|row| row.id)
    }

    pub(crate) fn on_window_close(&mut self) {
        if self.closed {
            return;
        }
        self.closed = true;
        self.cancel_all_downloads();
        self.commit_pending_edits_before_switch();
        let mut running: Vec<(SessionId, Option<Outcome>)> = self
            .drain_worker_messages_for_close()
            .into_iter()
            .map(|(session, outcome)| (session, Some(outcome)))
            .collect();
        running.extend(
            self.jobs
                .running()
                .iter()
                .map(|job| (job.session.clone(), self.jobs.closing_outcome(job.id))),
        );
        let now = Instant::now();
        let open_id = self.open_session_id().cloned();
        let mut skip_reading_place = None;
        for (session, outcome) in &running {
            match outcome {
                Some(Outcome::Done(_) | Outcome::Failed(_)) => {
                    self.sessions.clear_cancelled(session);
                    if let Some(outcome) = outcome {
                        let view_matches = open_id.as_ref() == Some(session);
                        self.save_final(session, outcome, now, view_matches);
                    }
                }
                Some(Outcome::Discarded) => {
                    self.sessions.mark_cancelled(session);
                    if open_id.as_ref() == Some(session) {
                        skip_reading_place = Some(session.clone());
                    }
                }
                Some(Outcome::Paused) | None => self.save_progress_now(session, now),
            }
        }
        let id = self.open_session_id().cloned();
        if skip_reading_place.as_ref() != id.as_ref() {
            self.save_last_viewed_row(id.as_ref());
        }
        self.sessions.finish();
    }

    #[cfg(test)]
    pub(crate) fn flush_sessions(&mut self) {
        let _ = self.sessions.flush();
    }

    pub(crate) fn with_shelf_data<R>(&self, f: impl FnOnce(&ShelfData<'_>) -> R) -> R {
        let entries: Vec<ShelfSession<'_>> = self
            .sessions
            .sessions()
            .iter()
            .map(|stored| ShelfSession {
                id: &stored.id,
                session: &stored.session,
                edited_local: umayado_supervisor::local_time(stored.session.edited),
                recording_missing: self.missing_for(&stored.id, &stored.session.recording),
                unseen: stored.session.unseen,
            })
            .collect();
        let work = self.work_items();
        let now = self.shelf_now();
        let data = ShelfData {
            sessions: &entries,
            labels: self.sessions.labels(),
            open: self.open_session_id(),
            work: &work,
            now,
        };
        f(&data)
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
        self.capturing_edit_key = None;
        if self.settings.jk_direction != direction {
            self.settings.jk_direction = direction;
            self.persist_settings();
        }
    }

    pub(crate) fn set_at_once(&mut self, limit: umayado_ui_model::settings::Limit) {
        if self.settings.job.at_once == limit {
            return;
        }
        self.settings.job.at_once = limit;
        let effects = self.jobs.set_limit(limit);
        self.apply_effects(effects);
        self.persist_settings();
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
        let rows = self.edited.rows();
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
        self.cancel_pending_scroll();
        tx.scroll_into_view(row_widget_key(id));
    }

    fn shows_workbench(&self) -> bool {
        matches!(self.view, InView::Setup { .. })
    }

    #[cfg(test)]
    fn start_ready(&self) -> bool {
        let installed = self.installed_models();
        let plan = self.settings.job.settle(&installed);
        self.can_start(self.setup_input().is_some(), &plan)
    }

    fn can_start(&self, has_input: bool, plan: &ModelPlan) -> bool {
        has_input
            && self.sessions.usable()
            && self.output_name_error.is_none()
            && matches!(plan, ModelPlan::Ready(_))
    }

    fn leave_settings(&mut self, _tx: &mut Tx) {
        self.set_screen(ActiveScreen::Workspace);
    }

    pub(crate) fn probe(&self) -> Probe {
        let rows = self.edited.rows();
        let view_paused = self.view_job().is_none()
            && self.view_waiting_place().is_none()
            && self.open_session_id().is_some_and(|id| {
                self.saved_session(id).is_some_and(|session| {
                    matches!(session.status, SessionStatus::Interrupted { .. })
                })
            });
        Probe {
            rows: rows.len(),
            provisional: rows.iter().filter(|row| row.provisional).count(),
            running: self
                .jobs
                .running()
                .iter()
                .any(|job| job.phase == Phase::Running),
            paused: view_paused,
            setup: self.shows_workbench(),
            eta: self.view_progress().eta_seconds.is_some(),
            selected: self.selected.is_some(),
            inhibited: self.sleep_guard.is_some(),
            idle: self.jobs.running().is_empty() && self.open_session_id().is_none(),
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
        if self.screen == ActiveScreen::Settings(SettingsSection::Controls)
            && screen != ActiveScreen::Settings(SettingsSection::Controls)
        {
            self.capturing_edit_key = None;
            self.edit_key_error = None;
        }
        if screen != ActiveScreen::Workspace {
            self.filter_menu_open = false;
            self.session_filter_menu_open = false;
            self.flow.forget_sessions();
        }
        self.screen = screen;
    }

    pub(crate) fn set_drag_hover(&mut self, hover: bool) {
        self.drag_hover = hover;
    }

    pub(crate) fn add_speaker_turns_for_capture(&mut self, speakers: &[usize]) {
        let Some(base) = self.edited.rows().last().map(|row| row.span.end()) else {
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
        self.read.ingest(facts);
        self.refresh_shown();
        self.rows_version = self.rows_version.wrapping_add(1);
    }

    pub(crate) fn set_output_name_for_capture(&mut self, text: &str) {
        self.output_name_edit.replace_text(text);
        let _ = self.sync_output_name_from_edit();
    }

    fn set_output_for_capture(&mut self, path: PathBuf) {
        if let Some(draft) = self.view.draft_mut() {
            draft.set_output(path);
        }
        if let Some(output) = self.setup_output().cloned() {
            let name = display_file_name(output.as_path());
            self.set_output_name(name);
            self.output_name_error = None;
        }
    }

    pub(crate) fn prepare_demo_and_start(&mut self) {
        if self.setup_input().is_none() {
            let back = self.open_session_id().cloned();
            self.view = InView::Setup {
                draft: Draft::new(),
                back,
            };
        }
        self.prepare_demo_inputs();
        let Some((_selection, models)) = self.ready_selection() else {
            return;
        };
        self.remember_models(&models);
        self.start_job();
    }

    fn fixture_spec(input: JobPath, models: ModelSelection) -> JobSpec {
        JobSpec {
            output: input.default_output(),
            input,
            models,
            threads: NonZeroU32::MIN,
            journal: JournalPlace::BesideOutput,
            vocabulary: umayado_ui_model::vocabulary::Vocabulary::new(),
        }
    }

    pub(crate) fn load_completed_fixture(&mut self) {
        self.install_demo_models(demo_data::demo_catalog());
        let mut projection = TranscriptProjection::new(Mode::Diarized);
        for event in demo_data::fixture_events() {
            if let Some(fact) = event.into_fact() {
                projection.apply(fact);
            }
        }
        self.read = projection;
        self.view = InView::Nothing;
        self.reset_fixture_state();
        self.bump_shelf();
        self.sync_shelf_focus();
    }

    pub(crate) fn load_failed_fixture(&mut self) {
        self.install_demo_models(demo_data::demo_catalog());
        let Some((selection, model_ids)) = self.ready_selection() else {
            return;
        };
        let Ok(input) = JobPath::try_from(PathBuf::from("demo/refuse.m4a")) else {
            return;
        };
        let spec = Self::fixture_spec(input.clone(), selection.clone());
        let mut session = Session::new(
            input.as_path().to_string_lossy().into_owned(),
            input
                .default_output()
                .as_path()
                .to_string_lossy()
                .into_owned(),
            selection,
            model_ids,
            self.sessions.default_label(),
            now_ms(),
        );
        session.status = SessionStatus::Failed {
            failure: Failure::Refused("音声ファイルを開けませんでした（デモ）。".to_owned()),
            reached: SamplePos::ZERO,
            settled: SamplePos::ZERO,
        };
        let id = self.sessions.create(session).ok();
        self.read = TranscriptProjection::new(Mode::Diarized);
        self.view = InView::Setup {
            draft: Draft::from_job(&spec, id),
            back: None,
        };
        self.reset_fixture_state();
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
        let mut draft = Draft::new();
        let _ = draft.choose(demo_data::demo_input_path());
        self.read = TranscriptProjection::new(Mode::Diarized);
        self.view = InView::Setup { draft, back: None };
        self.reset_fixture_state();
    }

    fn reset_fixture_state(&mut self) {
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
        self.restart_listening();
        self.sync_setup_panel(true);
    }

    pub(crate) fn capture_play_row(&mut self, shown_index: usize) {
        let Some(&row_index) = self.shown.get(shown_index) else {
            return;
        };
        let rows = self.edited.rows();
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
        let Some(row) = self.edited.rows().get(row_index) else {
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
        let Some(row) = self.edited.rows().get(row_index) else {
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

fn row_widget_key(id: RowId) -> String {
    match id {
        RowId::Recognised(key) => format!("row-{}-{}", key.region, key.line),
        RowId::Inserted(id) => format!("row-ins-{}", id.value()),
    }
}

fn row_key_of(id: RowId) -> Option<RowKey> {
    match id {
        RowId::Recognised(key) => Some(key),
        RowId::Inserted(_) => None,
    }
}

#[cfg(test)]
pub(crate) fn rid(key: RowKey) -> RowId {
    RowId::Recognised(key)
}

fn focus_key_is_session_control(key: &str) -> bool {
    [
        "session-",
        "session-more-",
        "session-label-",
        "work-pause-",
        "work-stop-",
        "work-up-",
        "work-down-",
        "work-take-out-",
    ]
    .iter()
    .any(|prefix| {
        key.strip_prefix(prefix)
            .is_some_and(|rest| SessionId::parse(rest).is_ok())
    })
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
    let body_width = body_width_px(s.settings.view.preset, &metrics, main_width, !s.folded);
    let editing = s
        .row_edit
        .as_ref()
        .map(|edit| (edit.row, edit.edit.text.as_str()));
    s.heights.borrow_mut().prepare(
        s.edited.rows(),
        &s.shown,
        HeightLayout {
            preset: s.settings.view.preset,
            metrics: &metrics,
            body_width,
            stack: !s.folded && main_width < 560.0,
            editing,
            review: Some(&s.review),
        },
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
        } else if let Some(id) = s.open_session_id() {
            if let Some(strip) = sidebar::strip_row_el(s, &resolved, id, main_width) {
                main = main.child(strip);
            }
        } else if !s.edited.rows().is_empty() {
            main = main.child(strip_el(s, &resolved));
        }
        if s.screen == ActiveScreen::Workspace
            && s.open_session_id().is_some()
            && !s.edited.rows().is_empty()
        {
            main = main.child(review::review_bar_el(s, &resolved, main_width));
        }
        if s.open_session_id().is_some()
            || s.setup_input().is_some()
            || !s.edited.rows().is_empty()
            || !s.speaker_filter.is_all()
        {
            let central = transcript_el(s, &resolved, &metrics, main_width, !s.folded);
            main = main.child(central);
        } else {
            main = main.child(sidebar::blank_main_el(&resolved));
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
    if s.session_filter_menu_shown() {
        root = root
            .child(menus::session_filter_scrim_el())
            .child(menus::session_filter_panel_el(s, &resolved));
    }
    if s.popup_menu.is_some() {
        root = root
            .child(menus::popup_scrim_el())
            .child(menus::popup_panel_el(s, &resolved));
    }
    if let ActiveScreen::Settings(section) = s.screen {
        root = root.child(settings_screen_el(s, &resolved, section));
    }
    if s.dialog.is_some() {
        root = root.child(dialogs::dialog_el(s, &resolved));
    }

    root.on_drop_files(|state: &mut UiState, files: &[PathBuf], tx: &mut Tx| {
        state.dismiss_filter_menu(tx);
        state.drop_files(files.to_vec());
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
            Ok(Some(path)) => state.pick_file(path),
            Ok(None) => {}
            Err(error) => {
                state.transient_error = Some(format!("ファイル選択を開けませんでした: {error}"));
            }
        }
    });
}

fn open_relink_dialog(state: &mut UiState, tx: &mut Tx) {
    let options = FileDialogOptions {
        title: "音声ファイルを選び直す".to_owned(),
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
            Ok(Some(path)) => state.relink_open_session(path),
            Ok(None) => {}
            Err(error) => {
                state.transient_error = Some(format!("ファイル選択を開けませんでした: {error}"));
            }
        }
    });
}

fn display_file_name(path: &Path) -> String {
    path.file_name().map_or_else(
        || path.display().to_string(),
        |name| name.to_string_lossy().into_owned(),
    )
}

fn playback_notice(s: &UiState) -> Option<&'static str> {
    if s.recording_missing {
        return Some("音声ファイルが見つかりません（移動または削除された可能性があります）");
    }
    match s.listening.transport() {
        Transport::Unplayable(Unplayable::Missing) => {
            Some("音声ファイルが見つかりません（移動または削除された可能性があります）")
        }
        Transport::Unplayable(Unplayable::Format) => {
            Some("この形式（Ogg/Opus）は再生できません。文字起こしはできます")
        }
        Transport::Unplayable(Unplayable::Failed(_)) => Some("音声を再生できませんでした"),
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

fn speaker_display(s: &UiState, speaker: usize) -> String {
    SpeakerId::new(speaker).map_or_else(|| format!("話者{speaker}"), |id| s.edited.speaker_name(id))
}

fn filter_label(s: &UiState) -> String {
    let picked: Vec<usize> = s.speaker_filter.selected().collect();
    match picked.as_slice() {
        [] => "全員".to_owned(),
        [speaker] => speaker_display(s, *speaker),
        [first, second] => format!(
            "{}, {}",
            speaker_display(s, *first),
            speaker_display(s, *second)
        ),
        [first, second, ..] => format!(
            "{}, {}, 他",
            speaker_display(s, *first),
            speaker_display(s, *second)
        ),
    }
}

fn filter_full_label(s: &UiState) -> String {
    let picked: Vec<usize> = s.speaker_filter.selected().collect();
    if picked.is_empty() {
        return "全員".to_owned();
    }
    picked
        .iter()
        .map(|speaker| speaker_display(s, *speaker))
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
                &speaker_display(s, speaker),
                selected,
                false,
                &t,
                resolved,
            )
            .on_press(move |state: &mut UiState| state.toggle_speaker(speaker)),
        );
    }
    options = options.child(
        menus::menu_item_el(
            menus::MenuItemSpec {
                key: "filter-edit-speakers".to_owned(),
                label: "話者の名前を編集…".to_owned(),
                hint: None,
                checked: None,
                destructive: false,
                disabled: false,
                autofocus: false,
                reserve_check: false,
            },
            &t,
            resolved,
        )
        .on_press(|state: &mut UiState, tx: &mut Tx| {
            state.filter_menu_open = false;
            state.open_speakers_dialog(Some("filter-trigger".to_owned()), tx);
        }),
    );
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

fn danger_strip(key: &str, message: &str, t: &SemanticTokens, actions: Vec<El>) -> El {
    let message: Vec<&str> = message.lines().map(str::trim).collect();
    let strip = row()
        .key(key)
        .w_full()
        .min_h(STRIP_HEIGHT_PX as f32)
        .px(12.0)
        .py(4.0)
        .gap(16.0)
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
    let mut buttons = row().gap(6.0).items_center();
    for action in actions {
        buttons = buttons.child(action);
    }
    strip.child(buttons)
}

fn notice_strip_el(s: &UiState, resolved: &ResolvedTheme) -> Option<El> {
    let t = resolved.tokens;
    let (notice, message) = s.notice()?;
    let button = |key, label| secondary_button(key, label, &t, resolved, text_style(CONTROL_FONT));
    let mut actions = Vec::new();
    if notice == Notice::Failure {
        let failed_session = matches!(s.view, InView::Session(_)) && s.view_failure().is_some();
        if failed_session && !s.recording_missing {
            let resume = button("failure-resume", "再開")
                .on_press(|state: &mut UiState| state.resume_view());
            actions.push(resume);
        }
        if failed_session {
            let setup = button("failure-setup-again", "設定し直す")
                .on_press(|state: &mut UiState| state.setup_again());
            actions.push(setup);
        }
    }
    let close = button("notice-dismiss", "閉じる")
        .on_press(move |state: &mut UiState| state.dismiss(notice));
    actions.push(close);
    Some(danger_strip("strip-notice", &message, &t, actions))
}

fn strip_el(s: &UiState, resolved: &ResolvedTheme) -> El {
    if let Some(notice) = notice_strip_el(s, resolved) {
        return notice;
    }
    let t = resolved.tokens;
    let total = s.edited.rows().len();
    let row_count = if s.speaker_filter.is_all() {
        format!("{total} 行")
    } else {
        format!("{} / {total} 行", s.shown.len())
    };
    let snapshot = s.view_progress();
    let snapshot = &snapshot;
    let times = progress_times(snapshot);
    let finished = s.transcript().is_finished();
    let (label, label_color, fraction, bar, time_text, eta_text) = if finished {
        (
            "完了",
            t.success,
            Some(1.0),
            Some(t.success),
            times,
            String::new(),
        )
    } else {
        (
            "待機中",
            t.ink_secondary,
            None,
            None,
            String::new(),
            String::new(),
        )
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
    if let (Some(fraction), Some(fill)) = (fraction, bar) {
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
        .child(spacer())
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
                    .and_then(|&row_index| state.edited.rows().get(row_index))
                    .map_or(Cow::Borrowed("row-missing"), |row| {
                        Cow::Owned(row_widget_key(row.id))
                    })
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
                state.cancel_pending_scroll();
            }
            tx.live_only();
            false
        })
        .on_scroll_offset_state(|state: &mut UiState, pos: ScrollPos, tx: &mut Tx| {
            if matches!(pos.source, ScrollSource::Direct | ScrollSource::Momentum) {
                state.following.stop();
                state.cancel_pending_scroll();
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
    let rows = s.edited.rows();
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
    let speaker_label = s.edited.format_speaker(&row.speaker);
    let review_line = review::row_review_text(s, row);
    let review_line = review_line.as_deref();
    let editing = s
        .row_edit
        .as_ref()
        .filter(|edit| edit.row == row.id && s.open_session_id() == Some(&edit.session));
    if ctx.stack {
        return stack_row_el(
            row,
            look,
            selected,
            ctx,
            &speaker_label,
            editing,
            review_line,
        );
    }
    match ctx.preset {
        ViewPreset::Taku => taku_row_el(
            row,
            look,
            selected,
            ctx,
            &speaker_label,
            editing,
            review_line,
        ),
        ViewPreset::Standard => standard_row_el(
            row,
            look,
            selected,
            ctx,
            &speaker_label,
            editing,
            review_line,
        ),
        ViewPreset::Taidan => taidan_row_el(
            row,
            look,
            selected,
            ctx,
            &speaker_label,
            editing,
            review_line,
        ),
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
    row: RowId,
    position: SamplePos,
    width: f32,
    metrics: &LayoutMetrics,
    provisional: bool,
    t: &SemanticTokens,
) -> El {
    let style = TextStyle::new(metrics.timestamp_size_px as f32, 500.0)
        .lh(metrics.line_height_px as f32)
        .mono();
    let row_id = row;
    let mut element = text(fmt_timestamp(position))
        .key(format!("row-time-{}", row_widget_key(row)))
        .font(style)
        .color(color(t.ink_muted))
        .pl(10.0)
        .w(width);
    if !provisional {
        element =
            element
                .cursor(Cursor::Pointer)
                .on_press(move |state: &mut UiState, tx: &mut Tx| {
                    state.open_adjust_time_dialog(row_id, Some(row_widget_key(row_id)), tx);
                });
    }
    element
}

fn marker_cell(row: &EditedRow, ctx: &RowBuildCtx) -> El {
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
    row: &EditedRow,
    look: RowLook,
    width: f32,
    strong_weight: f32,
    muted_weight: f32,
    ctx: &RowBuildCtx,
    speaker_label: &str,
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
        speaker_label.to_owned()
    };
    let style = TextStyle::new(ctx.metrics.timestamp_size_px as f32, weight)
        .lh(ctx.metrics.line_height_px as f32)
        .family(body_family(&ctx.font));
    let key = format!("row-speaker-{}", row_widget_key(row.id));
    let row_id = row.id;
    let anchor = key.clone();
    let mut element = text(label)
        .key(key)
        .font(style)
        .color(color(ink))
        .w(width)
        .truncate();
    if !matches!(row.speaker, RowSpeaker::Plain) {
        element =
            element
                .cursor(Cursor::Pointer)
                .on_press(move |state: &mut UiState, tx: &mut Tx| {
                    state.open_row_speaker_menu(row_id, MenuAnchor::Key(anchor.clone()), tx);
                });
    }
    element
}

fn body_cell(
    row: &EditedRow,
    ctx: &RowBuildCtx,
    max_width: Option<f32>,
    editing: Option<&RowBodyEdit>,
    review_line: Option<&str>,
) -> El {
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
    let content = if let Some(row_edit) = editing {
        let row_id = row.id;
        text_input(&row_edit.edit, style)
            .key("row-body-edit")
            .label("本文を編集")
            .color(color(ink))
            .wrap()
            .w_full()
            .min_w(0.0)
            .px(2.0)
            .radius(3.0)
            .fill(color(t.bg_elevated))
            .border(1.0, color(t.focus_ring))
            .on_physical_input(|state: &mut UiState, event: &PhysicalInput, _tx: &mut Tx| {
                state.physical_edit_playback_key(event)
            })
            .on_edit_opt(move |state: &mut UiState| state.row_edit_text_mut(row_id))
            .on_input_key(move |state: &mut UiState, ev: &KeyEvent, tx: &mut Tx| {
                state.row_body_edit_key(row_id, ev, tx)
            })
            .on_focus_change(move |state: &mut UiState, focused: bool, tx: &mut Tx| {
                if !focused {
                    state.row_edit_blurred(row_id, tx);
                }
            })
    } else {
        let mut cell = text(row.text.as_str())
            .key("row-body")
            .font(style)
            .color(color(ink))
            .wrap()
            .w_full()
            .min_w(0.0);
        if !spans.is_empty() {
            cell = cell.color_spans_shared(Rc::from(spans));
        }
        cell
    };
    let mut cell = col().grow(1.0).min_w(0.0).gap(2.0).child(content);
    if let Some(max) = max_width {
        cell = cell.max_w(max);
    }
    if let Some(reason) = review_line {
        cell = cell.child(
            text(reason.to_owned())
                .key(format!("row-review-{}", row_widget_key(row.id)))
                .font(TextStyle::new(11.0, 400.0).lh(14.0))
                .color(color(t.ink_secondary))
                .w_full()
                .min_w(0.0)
                .truncate_fade(),
        );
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

fn row_handlers(element: El, id: RowId, start: SamplePos, editing: bool) -> El {
    element
        .cursor(if editing {
            Cursor::Text
        } else {
            Cursor::Pointer
        })
        .on_press(move |state: &mut UiState, _tx: &mut Tx| {
            state.press_transcript_row(id, start);
        })
        .on_double_press(move |state: &mut UiState, tx: &mut Tx| {
            state.start_row_edit(id, tx);
        })
        .on_secondary_press(move |state: &mut UiState, point, tx: &mut Tx| {
            state.open_transcript_row_menu(id, MenuAnchor::Point(point.x, point.y), tx);
        })
}

fn stack_row_el(
    line: &EditedRow,
    look: RowLook,
    selected: bool,
    ctx: &RowBuildCtx,
    speaker_label: &str,
    editing: Option<&RowBodyEdit>,
    review_line: Option<&str>,
) -> El {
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
    let styled = row_handlers(
        apply_row_surface(base, selected, metrics, &ctx.resolved),
        line.id,
        line.span.start(),
        editing.is_some(),
    );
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
    let row_id = line.id;
    let mut time = text(fmt_timestamp(line.span.start()))
        .key(format!("row-time-{}", row_widget_key(line.id)))
        .font(time_style)
        .color(color(t.ink_muted))
        .grid_place(1, 1, 0, 1);
    if !line.provisional {
        time = time
            .cursor(Cursor::Pointer)
            .on_press(move |state: &mut UiState, tx: &mut Tx| {
                state.open_adjust_time_dialog(row_id, Some(row_widget_key(row_id)), tx);
            });
    }
    let speaker = if look.label == LabelStyle::Hidden {
        el().grid_place(2, 1, 0, 1)
    } else {
        let label = if matches!(line.speaker, RowSpeaker::Pending) {
            "[判定中]".to_owned()
        } else {
            speaker_label.to_owned()
        };
        let (weight, ink) = match look.label {
            LabelStyle::Strong => (500.0, t.ink_primary),
            LabelStyle::Muted | LabelStyle::Hidden => (500.0, t.ink_secondary),
        };
        let key = format!("row-speaker-{}", row_widget_key(line.id));
        let row_id = line.id;
        let anchor = key.clone();
        let mut element = text(label)
            .key(key)
            .font(
                TextStyle::new(metrics.timestamp_size_px as f32, weight)
                    .lh(20.0)
                    .family(body_family(&ctx.font)),
            )
            .color(color(ink))
            .pl(12.0)
            .grid_place(2, 1, 0, 1);
        if !matches!(line.speaker, RowSpeaker::Plain) {
            element = element.cursor(Cursor::Pointer).on_press(
                move |state: &mut UiState, tx: &mut Tx| {
                    state.open_row_speaker_menu(row_id, MenuAnchor::Key(anchor.clone()), tx);
                },
            );
        }
        element
    };
    let body = body_cell(line, ctx, None, editing, review_line).grid_place(1, 2, 1, 1);
    styled
        .child(lane.grid_place(0, 1, 0, 2))
        .child(time)
        .child(speaker)
        .child(body)
}

fn taku_row_el(
    line: &EditedRow,
    look: RowLook,
    selected: bool,
    ctx: &RowBuildCtx,
    speaker_label: &str,
    editing: Option<&RowBodyEdit>,
    review_line: Option<&str>,
) -> El {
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
    let styled = row_handlers(
        apply_row_surface(base_row, selected, metrics, &ctx.resolved),
        line.id,
        line.span.start(),
        editing.is_some(),
    );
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
        .child(timestamp_cell(
            line.id,
            line.span.start(),
            time_w,
            metrics,
            line.provisional,
            &t,
        ))
        .child(lane_cell_w(&line.speaker, lane_w, &t))
        .child(speaker_cell(
            line,
            look,
            speaker_w,
            500.0,
            500.0,
            ctx,
            speaker_label,
        ))
        .child(body_cell(line, ctx, None, editing, review_line))
}

fn standard_row_el(
    line: &EditedRow,
    look: RowLook,
    selected: bool,
    ctx: &RowBuildCtx,
    speaker_label: &str,
    editing: Option<&RowBodyEdit>,
    review_line: Option<&str>,
) -> El {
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
    let styled = row_handlers(
        apply_row_surface(base_row, selected, metrics, &ctx.resolved),
        line.id,
        line.span.start(),
        editing.is_some(),
    );
    styled
        .child(timestamp_cell(
            line.id,
            line.span.start(),
            STANDARD_TIME_W,
            metrics,
            line.provisional,
            &t,
        ))
        .child(speaker_cell(
            line,
            look,
            STANDARD_SPEAKER_W,
            600.0,
            400.0,
            ctx,
            speaker_label,
        ))
        .child(body_cell(line, ctx, Some(body_max), editing, review_line))
        .child(marker_cell(line, ctx))
}

fn taidan_row_el(
    line: &EditedRow,
    look: RowLook,
    selected: bool,
    ctx: &RowBuildCtx,
    speaker_label: &str,
    editing: Option<&RowBodyEdit>,
    review_line: Option<&str>,
) -> El {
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
            speaker_label,
        ))
        .child(body_cell(line, ctx, Some(body_max), editing, review_line))
        .child(marker_cell(line, ctx));
    let base_row = row()
        .key(row_widget_key(line.id))
        .role("listitem")
        .w_full()
        .justify_center()
        .px(TAIDAN_PAD_X)
        .pt(row_pad_top(look, metrics))
        .pb(metrics.row_padding_px as f32);
    let styled = row_handlers(
        apply_row_surface(base_row, selected, metrics, &ctx.resolved),
        line.id,
        line.span.start(),
        editing.is_some(),
    );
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
                    text("文字起こしの表示形式やフォントを調整します。")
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

fn transcript_settings_el(s: &UiState, resolved: &ResolvedTheme) -> El {
    let t = resolved.tokens;
    let at_once = s.settings.job.at_once;
    let count = at_once.get();
    let dec = if count > usize::from(umayado_ui_model::settings::Limit::MIN) {
        step_button("at-once-dec", "同時実行数を減らす", "-", &t, resolved).on_press(
            |state: &mut UiState| {
                let next = state.settings.job.at_once.step(-1);
                state.set_at_once(next);
            },
        )
    } else {
        step_button("at-once-dec", "同時実行数を減らす", "-", &t, resolved)
            .cursor(Cursor::Default)
            .aria_disabled(true)
            .opacity(0.45)
    };
    let inc = if count < usize::from(umayado_ui_model::settings::Limit::MAX) {
        step_button("at-once-inc", "同時実行数を増やす", "+", &t, resolved).on_press(
            |state: &mut UiState| {
                let next = state.settings.job.at_once.step(1);
                state.set_at_once(next);
            },
        )
    } else {
        step_button("at-once-inc", "同時実行数を増やす", "+", &t, resolved)
            .cursor(Cursor::Default)
            .aria_disabled(true)
            .opacity(0.45)
    };
    let control = row()
        .key("at-once-control")
        .items_center()
        .gap(8.0)
        .child(dec)
        .child(
            text(format!("{count} 件"))
                .key("at-once-value")
                .font(TextStyle::new(12.0, 500.0).mono())
                .color(color(t.ink_primary))
                .w(52.0)
                .align(Align::Center),
        )
        .child(inc);
    col()
        .key("transcript-settings")
        .w_full()
        .padding(28.0)
        .child(
            col()
                .key("transcript-heading")
                .w_full()
                .gap(4.0)
                .pb(14.0)
                .child(
                    text("文字起こし")
                        .font(TextStyle::new(16.0, 600.0))
                        .color(color(t.ink_primary)),
                ),
        )
        .child(settings_row("同時実行数", "at-once-row", control, &t))
        .child(
            text("増やすと 1 件あたりの処理が遅くなり、メモリ使用量も増えます。減らしても実行中の文字起こしは中断されません。")
                .key("at-once-note")
                .font(TextStyle::new(11.5, 400.0))
                .color(color(t.ink_secondary))
                .w_full()
                .pt(10.0)
                .wrap(),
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
    let mut content = col()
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
                    text("キーボード操作を設定します。")
                        .font(TextStyle::new(11.5, 400.0))
                        .color(color(t.ink_secondary)),
                ),
        )
        .child(settings_row("j / k キー", "jk-row", control, &t))
        .child(
            col()
                .key("edit-keys-heading")
                .w_full()
                .gap(4.0)
                .pt(22.0)
                .pb(8.0)
                .child(
                    text("編集中の再生キー")
                        .font(TextStyle::new(13.0, 600.0))
                        .color(color(t.ink_primary)),
                )
                .child(
                    text("ボタンをクリックして割り当てたいキーを押してください。Shift + Enter も設定できます。")
                        .font(TextStyle::new(11.5, 400.0))
                        .color(color(t.ink_secondary))
                        .w_full()
                        .wrap(),
                ),
        );
    for (action, row_key, button_key) in [
        (
            EditPlaybackAction::Toggle,
            "edit-key-row-toggle",
            "edit-key-toggle",
        ),
        (
            EditPlaybackAction::PlayRowStart,
            "edit-key-row-play-row-start",
            "edit-key-play-row-start",
        ),
        (
            EditPlaybackAction::SkipBack,
            "edit-key-row-skip-back",
            "edit-key-skip-back",
        ),
        (
            EditPlaybackAction::SkipForward,
            "edit-key-row-skip-forward",
            "edit-key-skip-forward",
        ),
    ] {
        let capturing = s.capturing_edit_key == Some(action);
        let label = if capturing {
            "キーを押してください…".to_owned()
        } else {
            s.settings.edit_keys.get(action).display_label()
        };
        let base = if capturing {
            t.accent_surface
        } else {
            t.bg_chrome
        };
        let hover = if capturing {
            t.accent_surface
        } else {
            resolved.flat(t.bg_chrome, Interaction::Hover).fill
        };
        let press = if capturing {
            t.accent_surface
        } else {
            resolved.flat(t.bg_chrome, Interaction::Active).fill
        };
        let button = el()
            .key(button_key)
            .role("button")
            .label(label.clone())
            .focusable(true)
            .cursor(Cursor::Pointer)
            .min_w(180.0)
            .h(28.0)
            .px(10.0)
            .center()
            .radius(4.0)
            .fill(color(base))
            .border(
                1.0,
                color(if capturing {
                    t.accent_primary
                } else {
                    t.border_subtle
                }),
            )
            .hover_fill(color(hover))
            .press_fill(color(press))
            .focus_ring(2.0, 1.0, color(t.focus_ring))
            .on_press(move |state: &mut UiState, tx: &mut Tx| {
                if state.capturing_edit_key == Some(action) {
                    state.capturing_edit_key = None;
                } else {
                    state.capturing_edit_key = Some(action);
                    state.edit_key_error = None;
                    tx.focus(button_key, true);
                }
                tx.instant();
            })
            .on_focus_change(move |state: &mut UiState, focused: bool, tx: &mut Tx| {
                if !focused && state.capturing_edit_key == Some(action) {
                    state.capturing_edit_key = None;
                    tx.instant();
                }
            })
            .child(
                text(label)
                    .font(TextStyle::new(12.5, 500.0))
                    .color(color(t.ink_primary)),
            );
        content = content.child(settings_row(action.japanese(), row_key, button, &t));
    }
    if let Some(message) = &s.edit_key_error {
        content = content.child(
            text(message.clone())
                .key("edit-key-error")
                .font(TextStyle::new(11.5, 400.0))
                .color(color(t.danger))
                .w_full()
                .pt(10.0)
                .wrap(),
        );
    }
    let reset_disabled = s.settings.edit_keys.is_default();
    let reset_ink = if reset_disabled {
        t.ink_muted
    } else {
        t.ink_primary
    };
    let mut reset = el()
        .key("edit-keys-reset")
        .role("button")
        .label("初期設定に戻す")
        .h(28.0)
        .px(12.0)
        .center()
        .radius(4.0)
        .fill(color(t.bg_chrome))
        .border(1.0, color(t.border_subtle))
        .child(
            text("初期設定に戻す")
                .font(TextStyle::new(12.0, 500.0))
                .color(color(reset_ink)),
        );
    if reset_disabled {
        reset = reset
            .focusable(false)
            .aria_disabled(true)
            .cursor(Cursor::Default)
            .opacity(0.45)
            .hover_fill(color(t.bg_chrome))
            .press_fill(color(t.bg_chrome));
    } else {
        reset = reset
            .focusable(true)
            .cursor(Cursor::Pointer)
            .hover_fill(color(resolved.flat(t.bg_chrome, Interaction::Hover).fill))
            .press_fill(color(resolved.flat(t.bg_chrome, Interaction::Active).fill))
            .focus_ring(2.0, 1.0, color(t.focus_ring))
            .on_press(|state: &mut UiState, tx: &mut Tx| {
                state.settings.edit_keys = EditPlaybackKeys::default();
                state.capturing_edit_key = None;
                state.edit_key_error = None;
                state.persist_settings();
                tx.instant();
            });
    }
    content.child(
        row()
            .key("edit-keys-reset-row")
            .w_full()
            .pt(12.0)
            .child(reset),
    )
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
        let row = EditedRow {
            id: RowId::Recognised(RowKey {
                region: index,
                line: 0,
            }),
            ordinal_index: index,
            span,
            speaker: RowSpeaker::Single(speaker),
            text: body.to_owned(),
            tokens: Vec::new(),
            provisional: false,
        };
        let speaker_label = row.speaker.to_string();
        let look = RowLook::new(ctx.preset, above.as_ref(), &row.speaker);
        let row_el = match ctx.preset {
            ViewPreset::Taku => taku_row_el(&row, look, false, &ctx, &speaker_label, None, None),
            ViewPreset::Standard => {
                standard_row_el(&row, look, false, &ctx, &speaker_label, None, None)
            }
            ViewPreset::Taidan => {
                taidan_row_el(&row, look, false, &ctx, &speaker_label, None, None)
            }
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
                        "音声認識・音声区間検出・話者分離に使うモデルファイル（.gguf）のフォルダーと一覧を管理します。",
                    )
                    .font(TextStyle::new(11.5, 400.0))
                    .color(color(t.ink_secondary))
                    .w_full()
                    .wrap(),
                ),
        )
        .child(downloads::downloader_el(s, resolved))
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
    screen.child(if s.drag_hover {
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
    let licenses = flat_button(
        "licenses-trigger",
        "出典とライセンス",
        t.bg_chrome,
        t.ink_primary,
        &t,
        resolved,
        text_style(CONTROL_FONT),
    )
    .on_press(|state: &mut UiState, tx: &mut Tx| {
        state.open_license_dialog(Some("licenses-trigger".to_owned()), tx);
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
    if !s.sessions.sessions().is_empty() {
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
    header = header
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
        .child(spacer());
    if let Some(badge) = update::update_badge_el(s, resolved) {
        header = header.child(badge);
    }
    header.child(licenses).child(settings)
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
    match s.setup_input() {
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
                            "別のファイルを参照…",
                            &t,
                            resolved,
                            text_style(CONTROL_FONT),
                        )
                        .on_press(|state: &mut UiState, tx: &mut Tx| open_dialog(state, tx)),
                    ),
                )
                .child(
                    text("別の音声ファイルをドロップして変更できます")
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
    let Some(output) = s.setup_output() else {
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
                    text("文字起こし設定")
                        .font(TextStyle::new(16.0, 600.0))
                        .color(color(t.ink_primary)),
                )
                .child(
                    text("音声ファイルを選ぶ前でも変更できます")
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
                row()
                    .gap(8.0)
                    .items_center()
                    .child(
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
                    )
                    .child(
                        accent_button_with_padding(
                            &format!("{key_prefix}-download-models"),
                            "モデルをダウンロード",
                            12.0,
                            6.0,
                            &t,
                            resolved,
                            text_style(CONTROL_FONT),
                        )
                        .on_press(|state: &mut UiState| {
                            state.set_screen(ActiveScreen::Settings(SettingsSection::Models));
                        }),
                    ),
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
    let has_input = s.setup_input().is_some();
    let installed = s.installed_models();
    let plan = s.settings.job.settle(&installed);
    let ready = s.can_start(has_input, &plan);
    let (message, message_color) = if let Some(error) = s.sessions.error() {
        (error, t.danger)
    } else if let Some(error) = s.output_name_error {
        (error.to_owned(), t.danger)
    } else if !has_input {
        (
            "音声ファイルを選択すると開始できます".to_owned(),
            t.ink_secondary,
        )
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
            text("ここにドロップして音声ファイルを読み込みます")
                .font(TextStyle::new(18.0, 600.0))
                .color(color(t.ink_primary)),
        )
        .child(
            text("ドロップしてもすぐには開始されません。設定を確認してから開始できます。")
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
            if state.capturing_edit_key.is_some() {
                state.capturing_edit_key = None;
                state.edit_key_error = None;
                tx.instant();
                return;
            }
            if let Some((notice, _)) = state.notice() {
                state.dismiss(notice);
            } else {
                state.leave_settings(tx);
            }
        })
        .on_key_preview(|state: &mut UiState, ev: &KeyEvent, tx: &mut Tx| {
            state.capture_edit_key_event(ev, tx)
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
                "settings-nav-transcript",
                "文字起こし",
                section == SettingsSection::Transcript,
                &t,
                resolved,
            )
            .on_press(|state: &mut UiState| {
                state.set_screen(ActiveScreen::Settings(SettingsSection::Transcript));
            }),
        )
        .child(
            nav_option(
                "settings-nav-vocabulary",
                "用語",
                section == SettingsSection::Vocabulary,
                &t,
                resolved,
            )
            .on_press(|state: &mut UiState| {
                state.set_screen(ActiveScreen::Settings(SettingsSection::Vocabulary));
            }),
        )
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
        .child(
            nav_option(
                "settings-nav-update",
                "更新",
                section == SettingsSection::Update,
                &t,
                resolved,
            )
            .on_press(|state: &mut UiState| {
                state.set_screen(ActiveScreen::Settings(SettingsSection::Update));
            }),
        )
        .child(
            col().w_full().pt(14.0).child(
                secondary_button(
                    "settings-licenses-trigger",
                    "出典とライセンス",
                    &t,
                    resolved,
                    text_style(CONTROL_FONT),
                )
                .on_press(|state: &mut UiState, tx: &mut Tx| {
                    state.open_license_dialog(Some("settings-licenses-trigger".to_owned()), tx);
                }),
            ),
        )
}

fn settings_content_el(s: &UiState, resolved: &ResolvedTheme, section: SettingsSection) -> El {
    let t = resolved.tokens;
    let content = match section {
        SettingsSection::Transcript => transcript_settings_el(s, resolved),
        SettingsSection::Vocabulary => vocabulary::vocabulary_settings_el(s, resolved),
        SettingsSection::Appearance => appearance_settings_el(s, resolved),
        SettingsSection::Controls => controls_settings_el(s, resolved),
        SettingsSection::Models => models_settings_el(s, resolved),
        SettingsSection::Update => update::update_settings_el(s, resolved),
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
        return s.dialog_edit_playback_key(ev, tx);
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
    if s.session_filter_menu_shown() {
        if matches!(ev.key, Key::Escape) {
            s.dismiss_session_filter_menu(tx);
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
    if s.capture_edit_key_event(ev, tx) {
        return true;
    }
    if s.screen != ActiveScreen::Workspace {
        return false;
    }
    if s.row_edit.is_some() {
        if s.edit_playback_key(ev, tx) {
            return true;
        }
        return false;
    }
    if ev.is_command('o') {
        open_dialog(s, tx);
        return true;
    }
    if ev.is_command('i')
        && !tx.text_focused()
        && !s.search_focused
        && s.open_session_id().is_some()
        && s.dialog.is_none()
    {
        s.open_insert_row_from_header(tx);
        return true;
    }
    if s.shows_workbench() {
        if matches!(ev.key, Key::Escape) && !s.sessions.sessions().is_empty() {
            s.leave_setup();
            return true;
        }
        return false;
    }
    if !tx.text_focused() && !s.search_focused && s.row_edit.is_none() && s.header_rename.is_none()
    {
        if is_undo_key(ev) {
            s.undo_transcript_edit(tx);
            return true;
        }
        if is_redo_key(ev) {
            s.redo_transcript_edit(tx);
            return true;
        }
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
    let plain = !(ev.mods.cmd || ev.mods.ctrl || ev.mods.alt || ev.mods.logo || ev.mods.shift);
    if !ev.mods.logo && s.open_session_id().is_some() {
        match &ev.key {
            Key::Text(label) if label == "]" => {
                s.review_step(Step::Next, tx);
                return true;
            }
            Key::Text(label) if label == "[" => {
                s.review_step(Step::Previous, tx);
                return true;
            }
            Key::Text(label) if label.eq_ignore_ascii_case("c") => {
                s.review_decide(Decision::Confirmed, tx);
                return true;
            }
            Key::Text(label) if label.eq_ignore_ascii_case("x") => {
                s.review_decide(Decision::Dismissed, tx);
                return true;
            }
            _ => {}
        }
    }
    if plain
        && (matches!(ev.key, Key::Function(2))
            || matches!(&ev.key, Key::Text(label) if label.eq_ignore_ascii_case("e")))
        && let Some(row) = s.selected
        && s.open_session_id().is_some()
    {
        s.start_row_edit(row, tx);
        return true;
    }
    if plain
        && matches!(ev.key, Key::Delete)
        && let Some(row) = s.selected
        && s.open_session_id().is_some()
        && !s.list_focus_active
    {
        s.delete_transcript_row(row, tx);
        return true;
    }
    if matches!(&ev.key, Key::Text(label) if label.eq_ignore_ascii_case("f")) && !s.folded {
        s.toggle_session_filter_menu(tx);
        return true;
    }
    match &ev.key {
        Key::PageUp | Key::PageDown | Key::Home | Key::End => {
            if !tx.text_focused() {
                s.following.stop();
            }
            false
        }
        Key::Text(label) if label == " " => {
            let state = s.open_session_id().map(|id| s.session_state(id));
            match state
                .and_then(|state| umayado_ui_model::shelf::space_action(state, s.recording_missing))
            {
                Some(umayado_ui_model::shelf::SpaceAction::Pause) => {
                    s.pause_view();
                    true
                }
                Some(umayado_ui_model::shelf::SpaceAction::Ask) => {
                    s.resume_view();
                    true
                }
                None => false,
            }
        }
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

fn is_undo_key(ev: &KeyEvent) -> bool {
    if ev.mods.alt || ev.mods.shift || !(ev.mods.ctrl || ev.mods.cmd) {
        return false;
    }
    match &ev.key {
        Key::Command('z') => true,
        Key::Text(label) => label.eq_ignore_ascii_case("z"),
        _ => false,
    }
}

fn is_redo_key(ev: &KeyEvent) -> bool {
    if ev.mods.alt || !(ev.mods.ctrl || ev.mods.cmd) {
        return false;
    }
    match &ev.key {
        Key::Command('z') | Key::Text(_) if ev.mods.shift => match &ev.key {
            Key::Command('z') => true,
            Key::Text(label) => label.eq_ignore_ascii_case("z"),
            _ => false,
        },
        Key::Command('y') => !ev.mods.shift,
        Key::Text(label) => !ev.mods.shift && label.eq_ignore_ascii_case("y"),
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
mod review_tests;

#[cfg(test)]
mod sessions_tests;

#[cfg(test)]
mod sidebar_tests;

#[cfg(test)]
mod tests;
