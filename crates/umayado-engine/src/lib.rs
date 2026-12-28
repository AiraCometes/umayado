//! The wrappers own the objects
//! libspeech returns and free them in the order the C API requires: a request
//! or a detection before the model that made it, and the model before the
//! library leaves.

use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::fmt;
use std::path::Path;
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use libloading::Library;

pub use umayado_core::Task;
use umayado_core::{RATE, SamplePos, Span};

/// The API major version this build speaks.
pub const API_MAJOR: i32 = 4;

/// The oldest API minor version this build accepts.
pub const API_MINOR_MIN: i32 = 0;

/// The version a loaded speech.dll reports for itself.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LibraryVersion {
    api_major: i32,
    api_minor: i32,
    release: Option<String>,
}

impl LibraryVersion {
    #[must_use]
    pub fn api_major(&self) -> i32 {
        self.api_major
    }

    #[must_use]
    pub fn api_minor(&self) -> i32 {
        self.api_minor
    }

    #[must_use]
    pub fn release(&self) -> Option<&str> {
        self.release.as_deref()
    }
}

impl fmt::Display for LibraryVersion {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.release.as_deref() {
            Some(release) => write!(
                formatter,
                "speech.cpp {release} (C API {}.{})",
                self.api_major, self.api_minor
            ),
            None => write!(formatter, "C API {}.{}", self.api_major, self.api_minor),
        }
    }
}

/// VAD region options, in seconds and milliseconds.
#[derive(Clone, Copy, Debug)]
pub struct VadOptions {
    /// `min_silence_duration_ms`: how long silence must last to end a region.
    pub min_silence_ms: i32,
    /// `speech_pad_ms`: padding added before and after each region.
    pub pad_ms: i32,
    /// `max_speech_duration_s`: the longest a region may be.
    pub max_speech_s: f64,
}

fn task_code(task: Task) -> i32 {
    match task {
        Task::Recognition => 1,
        Task::Detection => 2,
        Task::Diarization => 3,
    }
}

/// `speech_option` values from speech.h, C API 4.9 (speech.cpp 0.20.3).
const OPT_TIMESTAMPS: i32 = 8;
const OPT_KEYWORDS: i32 = 60;
const OPT_MIN_SILENCE_DURATION_MS: i32 = 41;
const OPT_SPEECH_PAD_MS: i32 = 42;
const OPT_MAX_SPEECH_DURATION_S: i32 = 43;
const OPT_STREAMING_MODE: i32 = 47;

/// The most accurate way to stream a diarization. The library's own default,
/// `low_latency`, is about twenty times slower on a CPU.
pub const STREAMING_MODE: &CStr = c"offline";

/// What libspeech or its use refused, in words a user can read.
#[derive(Clone, Debug)]
pub struct EngineError {
    detail: String,
    cancelled: bool,
}

impl EngineError {
    fn new(detail: impl Into<String>) -> Self {
        Self {
            detail: detail.into(),
            cancelled: false,
        }
    }

    fn cancelled() -> Self {
        Self {
            detail: String::from("音声認識がキャンセルされました"),
            cancelled: true,
        }
    }

    /// The message without its prefix.
    #[must_use]
    pub fn detail(&self) -> &str {
        &self.detail
    }

    /// Whether the library reported that the request was cancelled through a
    /// [`CancelFlag`].
    #[must_use]
    pub fn is_cancelled(&self) -> bool {
        self.cancelled
    }
}

/// A lightweight, thread-safe cancellation flag for a running request.
///
/// Clones share one flag. [`Self::cancel`] may be called from another thread
/// at any time, including before a request starts; the request active at that
/// moment is cancelled through `speech_request_cancel`, and the library stops
/// it at its next checkpoint.
#[derive(Clone, Debug, Default)]
pub struct CancelFlag {
    inner: Arc<CancelInner>,
}

#[derive(Debug, Default)]
struct CancelInner {
    cancelled: AtomicBool,
    active: Mutex<Option<ActiveRequest>>,
}

#[derive(Clone, Copy, Debug)]
struct ActiveRequest {
    ptr: usize,
    cancel: FnRequestCancel,
}

impl CancelFlag {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn is_cancelled(&self) -> bool {
        self.inner.cancelled.load(Ordering::SeqCst)
    }

    /// Cancels the active request, if any, and every later request that uses
    /// this flag.
    pub fn cancel(&self) {
        self.inner.cancelled.store(true, Ordering::SeqCst);
        let slot = match self.inner.active.lock() {
            Ok(slot) => slot,
            Err(poisoned) => poisoned.into_inner(),
        };
        if let Some(active) = *slot {
            // SAFETY: the lock is held while the call runs, and a request
            // unregisters under the same lock before it is freed, so `ptr` is
            // a live request object for the whole call.
            unsafe { (active.cancel)(active.ptr as *mut c_void) };
        }
    }

    fn register(&self, ptr: *mut c_void, cancel: FnRequestCancel) -> Registration<'_> {
        let mut slot = match self.inner.active.lock() {
            Ok(slot) => slot,
            Err(poisoned) => poisoned.into_inner(),
        };
        *slot = Some(ActiveRequest {
            ptr: ptr as usize,
            cancel,
        });
        if self.is_cancelled() {
            // SAFETY: the lock is held and `ptr` is the live request being
            // registered, which outlives this call.
            unsafe { cancel(ptr) };
        }
        drop(slot);
        Registration { flag: self, ptr }
    }
}

struct Registration<'a> {
    flag: &'a CancelFlag,
    ptr: *mut c_void,
}

impl Drop for Registration<'_> {
    fn drop(&mut self) {
        let mut slot = match self.flag.inner.active.lock() {
            Ok(slot) => slot,
            Err(poisoned) => poisoned.into_inner(),
        };
        if slot.is_some_and(|active| active.ptr == self.ptr as usize) {
            *slot = None;
        }
    }
}

impl fmt::Display for EngineError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.detail)
    }
}

impl std::error::Error for EngineError {}

type EngineStatus = i32;

macro_rules! ffi {
    ($($name:ident: ($($arg:ty),* $(,)?) -> $ret:ty;)*) => {
        $(
            // SAFETY: a value of this type is a pointer into speech.dll, called
            // only inside an unsafe block whose arguments match the declaration
            // in speech.h.
            type $name = unsafe extern "C" fn($($arg),*) -> $ret;
        )*
    };
}

ffi! {
    FnStatus: () -> i32;
    FnStatusOn: (*mut c_void) -> i32;
    FnLastError: () -> *const c_char;
    FnLoadParamsNew: (*mut *mut c_void) -> i32;
    FnPtr: (*mut c_void) -> ();
    FnLoadParamsSetDevice: (*mut c_void, *const c_char) -> i32;
    FnLoadParamsSetThreads: (*mut c_void, c_int) -> i32;
    FnModelLoad: (*const c_char, *const c_void, *mut *mut c_void) -> i32;
    FnModelInfoOpen: (*const c_char, *mut *mut c_void) -> i32;
    FnModelInfoTask: (*const c_void) -> c_int;
    FnModelInfoSpeakers: (*const c_void) -> c_int;
    FnModelInfoTakes: (*const c_void, c_int) -> c_int;
    FnRequestNew: (*mut c_void, *mut *mut c_void) -> i32;
    FnRequestSetInt: (*mut c_void, c_int, i64) -> i32;
    FnRequestSetFloat: (*mut c_void, c_int, f64) -> i32;
    FnRequestSetAudio: (*mut c_void, *const f32, usize, c_int) -> i32;
    FnRequestRun: (*mut c_void) -> i32;
    FnRequestCancel: (*mut c_void) -> ();
    FnRequestResult: (*const c_void) -> *const c_void;
    FnResultText: (*const c_void) -> *const c_char;
    FnDetectionStart: (*const c_void, c_int, *mut *mut c_void) -> i32;
    FnDetectionPush: (*mut c_void, *const f32, usize) -> i32;
    FnDetectionRegionCount: (*const c_void) -> usize;
    FnDetectionRegion: (*const c_void, usize, *mut f64, *mut f64) -> i32;
    FnDetectionSpeaking: (*const c_void, *mut f64, *mut c_int) -> c_int;
    FnRequestSetBool: (*mut c_void, c_int, c_int) -> i32;
    FnRequestSetString: (*mut c_void, c_int, *const c_char) -> i32;
    FnResultTokenCount: (*const c_void) -> usize;
    FnResultToken: (*const c_void, usize, *mut f64, *mut f64, *mut *const c_char) -> i32;
    FnDiarizationStart: (*const c_void, c_int, *mut *mut c_void) -> i32;
    FnDiarizationPush: (*mut c_void, *const f32, usize) -> i32;
    FnDiarizationSegmentCount: (*const c_void) -> usize;
    FnDiarizationSegment: (*const c_void, usize, *mut f64, *mut f64, *mut c_int) -> i32;
    FnDiarizationSettled: (*const c_void) -> f64;
    FnDiarizationSpeaking: (*mut c_void, c_int, *mut f64) -> c_int;
}

struct Fns {
    last_error: FnLastError,
    load_params_new: FnLoadParamsNew,
    load_params_free: FnPtr,
    load_params_set_device: FnLoadParamsSetDevice,
    load_params_set_threads: FnLoadParamsSetThreads,
    model_load: FnModelLoad,
    model_free: FnPtr,
    model_info_free: FnPtr,
    model_info_open: FnModelInfoOpen,
    model_info_task: FnModelInfoTask,
    model_info_speakers: FnModelInfoSpeakers,
    request_new: FnRequestNew,
    request_free: FnPtr,
    request_set_int: FnRequestSetInt,
    request_set_float: FnRequestSetFloat,
    request_set_audio: FnRequestSetAudio,
    transcribe: FnRequestRun,
    request_cancel: FnRequestCancel,
    request_result: FnRequestResult,
    result_text: FnResultText,
    detection_start: FnDetectionStart,
    detection_free: FnPtr,
    detection_push: FnDetectionPush,
    detection_end: FnStatusOn,
    detection_region_count: FnDetectionRegionCount,
    detection_region: FnDetectionRegion,
    detection_speaking: FnDetectionSpeaking,
}

#[derive(Clone, Copy, Debug)]
struct TimingFns {
    request_set_bool: FnRequestSetBool,
    result_token_count: FnResultTokenCount,
    result_token: FnResultToken,
}

impl TimingFns {
    fn load(library: &Library) -> Option<Self> {
        Some(Self {
            request_set_bool: symbol(library, "speech_request_set_bool").ok()?,
            result_token_count: symbol(library, "speech_result_token_count").ok()?,
            result_token: symbol(library, "speech_result_token").ok()?,
        })
    }
}

#[derive(Clone, Copy, Debug)]
struct KeywordFns {
    model_info_takes: FnModelInfoTakes,
    request_set_string: FnRequestSetString,
}

impl KeywordFns {
    fn load(library: &Library) -> Option<Self> {
        Some(Self {
            model_info_takes: symbol(library, "speech_model_info_takes").ok()?,
            request_set_string: symbol(library, "speech_request_set_string").ok()?,
        })
    }
}

#[derive(Clone, Copy, Debug)]
struct SpeakerFns {
    request_set_string: FnRequestSetString,
    diarization_start: FnDiarizationStart,
    diarization_free: FnPtr,
    diarization_push: FnDiarizationPush,
    diarization_end: FnStatusOn,
    diarization_segment_count: FnDiarizationSegmentCount,
    diarization_segment: FnDiarizationSegment,
    diarization_settled: FnDiarizationSettled,
    diarization_speaking: FnDiarizationSpeaking,
}

impl SpeakerFns {
    fn load(library: &Library) -> Result<Self, EngineError> {
        Ok(Self {
            request_set_string: symbol(library, "speech_request_set_string")?,
            diarization_start: symbol(library, "speech_diarization_start")?,
            diarization_free: symbol(library, "speech_diarization_free")?,
            diarization_push: symbol(library, "speech_diarization_push")?,
            diarization_end: symbol(library, "speech_diarization_end")?,
            diarization_segment_count: symbol(library, "speech_diarization_segment_count")?,
            diarization_segment: symbol(library, "speech_diarization_segment")?,
            diarization_settled: symbol(library, "speech_diarization_settled")?,
            diarization_speaking: symbol(library, "speech_diarization_speaking")?,
        })
    }
}

/// The library, once it has proved it speaks this program's API version.
pub struct Engine {
    fns: Fns,
    timing_fns: Option<TimingFns>,
    keyword_fns: Option<KeywordFns>,
    speaker_fns: Result<SpeakerFns, EngineError>,
    version: LibraryVersion,
    _library: Library,
}

impl fmt::Debug for Engine {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.debug_struct("Engine").finish_non_exhaustive()
    }
}

fn symbol<T: Copy>(library: &Library, name: &str) -> Result<T, EngineError> {
    let terminated = format!("{name}\0");
    // SAFETY: the caller names a function this program was built against, the
    // type is that function's declaration, and the library stays alive in
    // `Engine` for longer than any copied pointer is called.
    let found = unsafe { library.get::<T>(terminated.as_bytes()) }
        .map_err(|error| EngineError::new(format!("speech.dll に {name} がありません: {error}")))?;
    Ok(*found)
}

#[cfg(windows)]
fn load_library(path: &Path) -> Result<Library, EngineError> {
    use libloading::os::windows::{
        LOAD_LIBRARY_SEARCH_DEFAULT_DIRS, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR,
    };

    let resolved = std::path::absolute(path).map_err(|error| {
        EngineError::new(format!(
            "speech.dll のパスを解決できません ({}): {error}",
            path.display()
        ))
    })?;
    // SAFETY: loading a DLL runs its initializers, which is the point of this
    // call; the search flags let the DLL's own folder satisfy its imports, and
    // the handle is owned by `Engine` until it is dropped.
    let library = unsafe {
        libloading::os::windows::Library::load_with_flags(
            &resolved,
            LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_DEFAULT_DIRS,
        )
    }
    .map_err(|error| EngineError::new(format!("speech.dll を読み込めません: {error}")))?;
    Ok(library.into())
}

#[cfg(not(windows))]
fn load_library(path: &Path) -> Result<Library, EngineError> {
    // SAFETY: loading a shared library runs its initializers, which is the
    // point of this call, and the handle is owned by `Engine` until dropped.
    unsafe { Library::new(path) }
        .map_err(|error| EngineError::new(format!("speech.dll を読み込めません: {error}")))
}

fn read_library_version(library: &Library) -> Result<LibraryVersion, EngineError> {
    let api_major_fn: FnStatus = symbol(library, "speech_api_version_major")?;
    let api_minor_fn: FnStatus = symbol(library, "speech_api_version_minor")?;
    // SAFETY: the major version function takes no arguments and returns an int.
    let api_major = unsafe { api_major_fn() };
    // SAFETY: the minor version function takes no arguments and returns an int.
    let api_minor = unsafe { api_minor_fn() };
    let release = symbol::<FnLastError>(library, "speech_version")
        .ok()
        .and_then(|speech_version| {
            // SAFETY: the release function takes no arguments and returns
            // either NULL or a NUL-terminated UTF-8 string that lives for
            // the process.
            let pointer = unsafe { speech_version() };
            if pointer.is_null() {
                return None;
            }
            // SAFETY: `pointer` is non-NULL and NUL-terminated, as speech.h
            // states, and it lives as long as the process.
            let release = unsafe { CStr::from_ptr(pointer) }.to_str().ok()?;
            (!release.is_empty()).then(|| release.to_owned())
        });
    Ok(LibraryVersion {
        api_major,
        api_minor,
        release,
    })
}

fn check_api_version(
    version: &LibraryVersion,
    expected_major: i32,
    min_minor: i32,
) -> Result<(), EngineError> {
    if version.api_major != expected_major {
        return Err(EngineError::new(format!(
            "API のメジャーバージョンが一致しません（必要 {expected_major}、実際 {version}）"
        )));
    }
    if version.api_minor < min_minor {
        return Err(EngineError::new(format!(
            "API のマイナーバージョンが古すぎます（必要 {expected_major}.{min_minor} 以上、実際 {version}）"
        )));
    }
    Ok(())
}

impl Engine {
    /// Loads the library at `path` and checks its API version.
    ///
    /// # Errors
    ///
    /// Returns an error when the library cannot be loaded, lacks a symbol this
    /// program calls, or reports another API version.
    pub fn load_from(path: &Path) -> Result<Arc<Self>, EngineError> {
        if !path.is_file() {
            return Err(EngineError::new(format!(
                "speech.dll が見つかりません: {}",
                path.display()
            )));
        }
        let library = load_library(path)?;
        let version = read_library_version(&library)?;
        check_api_version(&version, API_MAJOR, API_MINOR_MIN)?;
        let fns = Fns {
            last_error: symbol(&library, "speech_last_error")?,
            load_params_new: symbol(&library, "speech_load_params_new")?,
            load_params_free: symbol(&library, "speech_load_params_free")?,
            load_params_set_device: symbol(&library, "speech_load_params_set_device")?,
            load_params_set_threads: symbol(&library, "speech_load_params_set_threads")?,
            model_load: symbol(&library, "speech_model_load")?,
            model_free: symbol(&library, "speech_model_free")?,
            model_info_free: symbol(&library, "speech_model_info_free")?,
            model_info_open: symbol(&library, "speech_model_info_open")?,
            model_info_task: symbol(&library, "speech_model_info_task")?,
            model_info_speakers: symbol(&library, "speech_model_info_speakers")?,
            request_new: symbol(&library, "speech_request_new")?,
            request_free: symbol(&library, "speech_request_free")?,
            request_set_int: symbol(&library, "speech_request_set_int")?,
            request_set_float: symbol(&library, "speech_request_set_float")?,
            request_set_audio: symbol(&library, "speech_request_set_audio")?,
            transcribe: symbol(&library, "speech_transcribe")?,
            request_cancel: symbol(&library, "speech_request_cancel")?,
            request_result: symbol(&library, "speech_request_result")?,
            result_text: symbol(&library, "speech_result_text")?,
            detection_start: symbol(&library, "speech_detection_start")?,
            detection_free: symbol(&library, "speech_detection_free")?,
            detection_push: symbol(&library, "speech_detection_push")?,
            detection_end: symbol(&library, "speech_detection_end")?,
            detection_region_count: symbol(&library, "speech_detection_region_count")?,
            detection_region: symbol(&library, "speech_detection_region")?,
            detection_speaking: symbol(&library, "speech_detection_speaking")?,
        };
        Ok(Arc::new(Self {
            fns,
            timing_fns: TimingFns::load(&library),
            keyword_fns: KeywordFns::load(&library),
            speaker_fns: SpeakerFns::load(&library),
            version,
            _library: library,
        }))
    }

    /// The version of the loaded library.
    #[must_use]
    pub fn version(&self) -> &LibraryVersion {
        &self.version
    }

    fn timing_fns(&self) -> Option<TimingFns> {
        self.timing_fns
    }

    fn keyword_fns(&self) -> Option<KeywordFns> {
        self.keyword_fns
    }

    fn speaker_fns(&self) -> Result<&SpeakerFns, EngineError> {
        self.speaker_fns.as_ref().map_err(Clone::clone)
    }

    fn last_error(&self) -> String {
        // SAFETY: the pointer is either NULL or a NUL-terminated UTF-8 string
        // that lives until the next call into the library on this thread, and
        // it is copied before this function returns.
        let message = unsafe { (self.fns.last_error)() };
        if message.is_null() {
            return String::from("理由は報告されていません");
        }
        // SAFETY: as above, the pointer is non-NULL and NUL-terminated.
        unsafe { CStr::from_ptr(message) }
            .to_string_lossy()
            .into_owned()
    }

    fn check(&self, status: EngineStatus, what: &str) -> Result<(), EngineError> {
        if status < 0 {
            let reason = self.last_error();
            return Err(EngineError::new(format!("{what}に失敗しました: {reason}")));
        }
        Ok(())
    }

    fn check_task(&self, path: &Path, task: Task) -> Result<(i32, bool), EngineError> {
        let name = c_path(path)?;
        let mut info: *mut c_void = ptr::null_mut();
        // SAFETY: `name` is NUL-terminated for the whole call and `info`
        // outlives it; the library writes one owned pointer into it.
        let status = unsafe { (self.fns.model_info_open)(name.as_ptr(), &mut info) };
        self.check(status, "モデルファイルの読み込み")?;
        if info.is_null() {
            return Err(EngineError::new(format!(
                "モデルファイルの情報がありません: {}",
                path.display()
            )));
        }
        // SAFETY: `info` is the object `speech_model_info_open` returned.
        let actual = unsafe { (self.fns.model_info_task)(info) };
        // SAFETY: `info` is the same live object and the call only reads it.
        let speakers = unsafe { (self.fns.model_info_speakers)(info) };
        // SAFETY: `info` is the same live object and the call only reads it.
        let takes_keywords = self
            .keyword_fns()
            .is_some_and(|fns| (unsafe { (fns.model_info_takes)(info, OPT_KEYWORDS) }) > 0);
        // SAFETY: `info` is freed exactly once here and is not used after.
        unsafe { (self.fns.model_info_free)(info) };
        if actual != task_code(task) {
            return Err(EngineError::new(format!(
                "{}モデルが必要ですが、このファイルは別の種類です（{}）",
                task.japanese(),
                path.display()
            )));
        }
        Ok((speakers, takes_keywords))
    }

    /// Threads for a model: half the machine, at least one.
    #[must_use]
    pub fn worker_threads() -> i32 {
        i32::try_from(umayado_core::worker_threads().get()).unwrap_or(i32::MAX)
    }
}

fn c_path(path: &Path) -> Result<CString, EngineError> {
    let text = path.to_str().ok_or_else(|| {
        EngineError::new(format!("パスが UTF-8 ではありません: {}", path.display()))
    })?;
    CString::new(text)
        .map_err(|_| EngineError::new(format!("パスに NUL 文字があります: {}", path.display())))
}

/// A loaded model. Every request and detection borrows it, so the library
/// frees it only after they are gone.
#[derive(Debug)]
pub struct Model {
    engine: Arc<Engine>,
    ptr: *mut c_void,
    speakers: i32,
    takes_keywords: bool,
}

impl Drop for Model {
    fn drop(&mut self) {
        // SAFETY: `ptr` came from `speech_model_load` and is freed once; every
        // request and detection borrows this model, so none is alive here.
        unsafe { (self.engine.fns.model_free)(self.ptr) };
    }
}

impl Model {
    /// Loads `path` after checking it declares `task`.
    ///
    /// # Errors
    ///
    /// Returns an error when the file is missing, declares another task, or
    /// the library cannot load it.
    pub fn load(
        engine: &Arc<Engine>,
        path: &Path,
        task: Task,
        threads: i32,
    ) -> Result<Self, EngineError> {
        let (speakers, takes_keywords) = engine.check_task(path, task)?;
        let name = c_path(path)?;
        let mut params: *mut c_void = ptr::null_mut();
        // SAFETY: the library writes one owned pointer into `params`.
        let status = unsafe { (engine.fns.load_params_new)(&mut params) };
        engine.check(status, "読み込み設定の作成")?;
        if params.is_null() {
            return Err(EngineError::new("読み込み設定がありません"));
        }
        let mut guard = LoadParamsGuard {
            engine: engine.as_ref(),
            params,
        };
        // SAFETY: `params` is the object the constructor returned.
        let status = unsafe { (engine.fns.load_params_set_device)(params, c"cpu".as_ptr()) };
        engine.check(status, "実行デバイスの設定")?;
        // SAFETY: `params` is the same live settings object, whose thread
        // count the library copies.
        let status = unsafe { (engine.fns.load_params_set_threads)(params, threads) };
        engine.check(status, "スレッド数の設定")?;
        let mut model: *mut c_void = ptr::null_mut();
        // SAFETY: `name` is NUL-terminated, `params` is a live settings object,
        // and the library writes one owned model pointer into `model`.
        let status = unsafe { (engine.fns.model_load)(name.as_ptr(), params, &mut model) };
        guard.free();
        engine.check(status, "モデルの読み込み")?;
        if model.is_null() {
            return Err(EngineError::new(format!(
                "モデルがありません: {}",
                path.display()
            )));
        }
        Ok(Self {
            engine: Arc::clone(engine),
            ptr: model,
            speakers,
            takes_keywords,
        })
    }

    /// Whether the model declares that it takes the `keywords` option, read
    /// from `speech_model_info_takes(60)` while opening the model file.
    #[must_use]
    pub fn takes_keywords(&self) -> bool {
        self.takes_keywords
    }

    /// A request with no input and no option set.
    ///
    /// # Errors
    ///
    /// Returns an error when the library refuses to make one.
    pub fn request(&self) -> Result<Request<'_>, EngineError> {
        let mut request: *mut c_void = ptr::null_mut();
        // SAFETY: the model outlives the request by the borrow, and the
        // library writes one owned pointer into `request`.
        let status = unsafe { (self.engine.fns.request_new)(self.ptr, &mut request) };
        self.engine.check(status, "リクエストの作成")?;
        if request.is_null() {
            return Err(EngineError::new("リクエストがありません"));
        }
        Ok(Request {
            model: self,
            ptr: request,
        })
    }
}

struct LoadParamsGuard<'a> {
    engine: &'a Engine,
    params: *mut c_void,
}

impl LoadParamsGuard<'_> {
    fn free(&mut self) {
        if !self.params.is_null() {
            // SAFETY: `params` came from `speech_load_params_new` and is freed
            // once, after which the NULL check above keeps it from being freed
            // again.
            unsafe { (self.engine.fns.load_params_free)(self.params) };
            self.params = ptr::null_mut();
        }
    }
}

impl Drop for LoadParamsGuard<'_> {
    fn drop(&mut self) {
        self.free();
    }
}

/// How one recognition request runs. The two modes set mutually exclusive
/// options: timed sets `timestamps`, while keywords sets `keywords` without
/// timestamps, as the C API refuses both together.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecognitionMode<'a> {
    Timed,
    Keywords(&'a str),
}

/// What a request in a [`RecognitionMode`] returned.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ModeRecognition {
    Timed {
        text: String,
        pieces: Vec<(Span, String)>,
    },
    Keywords {
        text: String,
    },
}

/// One recognition request against an ASR model.
#[derive(Debug)]
pub struct Request<'m> {
    model: &'m Model,
    ptr: *mut c_void,
}

impl Drop for Request<'_> {
    fn drop(&mut self) {
        // SAFETY: `ptr` came from `speech_request_new` and is freed once,
        // before the model it borrows.
        unsafe { (self.model.engine.fns.request_free)(self.ptr) };
    }
}

impl Request<'_> {
    /// Sets an integer option.
    ///
    /// # Errors
    ///
    /// Returns an error when the model does not take the option or the value.
    pub fn set_int(&self, option: i32, value: i64) -> Result<(), EngineError> {
        // SAFETY: `ptr` is a live request and the library copies the value.
        let status = unsafe { (self.model.engine.fns.request_set_int)(self.ptr, option, value) };
        self.model.engine.check(status, "整数オプションの設定")
    }

    /// Sets a number option.
    ///
    /// # Errors
    ///
    /// Returns an error when the model does not take the option or the value.
    pub fn set_float(&self, option: i32, value: f64) -> Result<(), EngineError> {
        // SAFETY: `ptr` is a live request and the library copies the value.
        let status = unsafe { (self.model.engine.fns.request_set_float)(self.ptr, option, value) };
        self.model.engine.check(status, "数値オプションの設定")
    }

    /// Gives the request mono samples at [`RATE`].
    ///
    /// # Errors
    ///
    /// Returns an error when the sample count is refused.
    pub fn set_audio(&self, samples: &[f32]) -> Result<(), EngineError> {
        // SAFETY: `samples` is valid for `samples.len()` reads for the whole
        // call, which is all the C API reads of it.
        let status = unsafe {
            (self.model.engine.fns.request_set_audio)(
                self.ptr,
                samples.as_ptr(),
                samples.len(),
                RATE as c_int,
            )
        };
        self.model.engine.check(status, "音声の設定")
    }

    /// Runs the recognition and returns the text.
    ///
    /// # Errors
    ///
    /// Returns an error when the library cannot transcribe or reports no result.
    pub fn transcribe(&self) -> Result<String, EngineError> {
        self.recognise(None).map(|(text, _)| text)
    }

    /// Runs the recognition and returns the text with the pieces it is made of
    /// and when each was said, counted from the start of the audio given.
    ///
    /// There are no pieces when the library lacks the timing symbols, refuses
    /// timestamps, gives no times, or gives one that is not a real place in the
    /// audio.
    ///
    /// # Errors
    ///
    /// Returns an error when the library cannot transcribe or reports no result.
    pub fn transcribe_timed(&self) -> Result<(String, Vec<(Span, String)>), EngineError> {
        self.transcribe_timed_with_cancel(None)
    }

    /// Runs the recognition with timestamps, stopping cooperatively when
    /// `cancel` is raised from any thread.
    ///
    /// # Errors
    ///
    /// Returns an error when the library cannot transcribe or reports no
    /// result, or an error whose [`EngineError::is_cancelled`] is true when
    /// the request was cancelled.
    pub fn transcribe_timed_cancellable(
        &self,
        cancel: &CancelFlag,
    ) -> Result<(String, Vec<(Span, String)>), EngineError> {
        self.transcribe_timed_with_cancel(Some(cancel))
    }

    fn transcribe_timed_with_cancel(
        &self,
        cancel: Option<&CancelFlag>,
    ) -> Result<(String, Vec<(Span, String)>), EngineError> {
        match self.transcribe_mode(RecognitionMode::Timed, cancel)? {
            ModeRecognition::Timed { text, pieces } => Ok((text, pieces)),
            ModeRecognition::Keywords { text } => Ok((text, Vec::new())),
        }
    }

    /// Runs the recognition with keywords and no timestamps, stopping
    /// cooperatively when `cancel` is raised. The request sets either
    /// `keywords` or `timestamps`, never both.
    ///
    /// # Errors
    ///
    /// Returns an error when the model does not take keywords, the library
    /// cannot transcribe, or the request was cancelled.
    pub fn transcribe_keywords_cancellable(
        &self,
        keywords: &str,
        cancel: &CancelFlag,
    ) -> Result<String, EngineError> {
        match self.transcribe_mode(RecognitionMode::Keywords(keywords), Some(cancel))? {
            ModeRecognition::Keywords { text } | ModeRecognition::Timed { text, .. } => Ok(text),
        }
    }

    /// Runs one request in `mode`, setting only the options that mode uses.
    ///
    /// In [`RecognitionMode::Timed`], a model or library that refuses or lacks
    /// timestamps still returns its text, with no pieces. In
    /// [`RecognitionMode::Keywords`], a refused keyword option is an error.
    ///
    /// # Errors
    ///
    /// Returns an error when a keyword option is refused, the library cannot
    /// transcribe, or the request was cancelled.
    pub fn transcribe_mode(
        &self,
        mode: RecognitionMode<'_>,
        cancel: Option<&CancelFlag>,
    ) -> Result<ModeRecognition, EngineError> {
        match mode {
            RecognitionMode::Timed => {
                let timing = self.model.engine.timing_fns();
                let status = timing.map(|fns| {
                    // SAFETY: `ptr` is a live request and the library copies the value.
                    unsafe { (fns.request_set_bool)(self.ptr, OPT_TIMESTAMPS, 1) }
                });
                let (text, result) = self.recognise(cancel)?;
                let Some(fns) = timing.filter(|_| status.is_some_and(|status| status >= 0)) else {
                    return Ok(ModeRecognition::Timed {
                        text,
                        pieces: Vec::new(),
                    });
                };
                // SAFETY: `result` belongs to this live request, which nothing
                // has run again since it was returned.
                let count = unsafe { (fns.result_token_count)(result) };
                let mut pieces = Vec::with_capacity(count);
                for index in 0..count {
                    let (mut start, mut end) = (0.0_f64, 0.0_f64);
                    let mut piece: *const c_char = ptr::null();
                    // SAFETY: as above for `result`; `index` is below its count
                    // and the three values outlive the call, which only writes
                    // them.
                    let status = unsafe {
                        (fns.result_token)(result, index, &mut start, &mut end, &mut piece)
                    };
                    if let Err(error) = self.model.engine.check(status, "単語の時刻の取り出し")
                    {
                        return if error.is_cancelled() {
                            Err(error)
                        } else {
                            Ok(ModeRecognition::Timed {
                                text,
                                pieces: Vec::new(),
                            })
                        };
                    }
                    let Some(span) = Span::from_seconds(start, end).filter(|_| !piece.is_null())
                    else {
                        return Ok(ModeRecognition::Timed {
                            text,
                            pieces: Vec::new(),
                        });
                    };
                    // SAFETY: the pointer is non-NULL, NUL-terminated and lives
                    // as long as the result.
                    let piece = unsafe { CStr::from_ptr(piece) };
                    pieces.push((span, piece.to_string_lossy().into_owned()));
                }
                Ok(ModeRecognition::Timed { text, pieces })
            }
            RecognitionMode::Keywords(keywords) => {
                self.set_keywords(keywords)?;
                let (text, _) = self.recognise(cancel)?;
                Ok(ModeRecognition::Keywords { text })
            }
        }
    }

    fn set_keywords(&self, keywords: &str) -> Result<(), EngineError> {
        if !self.model.takes_keywords {
            return Err(EngineError::new("このモデルは用語の指定に対応していません"));
        }
        let fns =
            self.model.engine.keyword_fns().ok_or_else(|| {
                EngineError::new("speech.dll に用語の指定に必要な関数がありません")
            })?;
        let keywords =
            CString::new(keywords).map_err(|_| EngineError::new("用語に NUL 文字があります"))?;
        // SAFETY: `ptr` is a live request and the library copies the string,
        // which is NUL-terminated for the whole call.
        let status = unsafe { (fns.request_set_string)(self.ptr, OPT_KEYWORDS, keywords.as_ptr()) };
        self.model.engine.check(status, "用語の設定")
    }

    /// The result stays alive until this request runs again or is dropped.
    fn recognise(
        &self,
        cancel: Option<&CancelFlag>,
    ) -> Result<(String, *const c_void), EngineError> {
        if cancel.is_some_and(CancelFlag::is_cancelled) {
            return Err(EngineError::cancelled());
        }
        let _registration =
            cancel.map(|flag| flag.register(self.ptr, self.model.engine.fns.request_cancel));
        // SAFETY: `ptr` is a live request with audio set.
        let status = unsafe { (self.model.engine.fns.transcribe)(self.ptr) };
        if status == 1 {
            return Err(EngineError::cancelled());
        }
        self.model.engine.check(status, "音声認識")?;
        // SAFETY: the result belongs to the request and is read before the
        // request is dropped; the call takes it by const pointer.
        let result = unsafe { (self.model.engine.fns.request_result)(self.ptr) };
        if result.is_null() {
            return Err(EngineError::new("認識結果がありません"));
        }
        // SAFETY: a non-NULL result owns a NUL-terminated UTF-8 text, which
        // the next call copies before the result is freed.
        let text = unsafe { (self.model.engine.fns.result_text)(result) };
        if text.is_null() {
            return Ok((String::new(), result));
        }
        // SAFETY: as above, the pointer is NUL-terminated and still alive.
        let text = unsafe { CStr::from_ptr(text) };
        Ok((text.to_string_lossy().into_owned(), result))
    }
}

/// A streamed detection against a VAD model.
#[derive(Debug)]
pub struct Detection<'m> {
    request: Request<'m>,
    ptr: *mut c_void,
}

impl Drop for Detection<'_> {
    fn drop(&mut self) {
        // SAFETY: `ptr` came from `speech_detection_start` and is freed once,
        // before the request and model it was started on.
        unsafe { (self.request.model.engine.fns.detection_free)(self.ptr) };
    }
}

impl<'m> Detection<'m> {
    /// Starts a detection of mono samples at [`RATE`] with `options` copied
    /// into it.
    ///
    /// # Errors
    ///
    /// Returns an error when the model is not a detection model or an option
    /// does not apply.
    pub fn start(vad: &'m Model, options: VadOptions) -> Result<Self, EngineError> {
        let request = vad.request()?;
        request.set_int(
            OPT_MIN_SILENCE_DURATION_MS,
            i64::from(options.min_silence_ms),
        )?;
        request.set_int(OPT_SPEECH_PAD_MS, i64::from(options.pad_ms))?;
        request.set_float(OPT_MAX_SPEECH_DURATION_S, options.max_speech_s)?;
        let mut detection: *mut c_void = ptr::null_mut();
        // SAFETY: the request holds no audio and is alive for as long as the
        // detection; the library copies its options and writes one owned
        // pointer into `detection`.
        let status = unsafe {
            (request.model.engine.fns.detection_start)(request.ptr, RATE as c_int, &mut detection)
        };
        request.model.engine.check(status, "音声区間検出の開始")?;
        if detection.is_null() {
            return Err(EngineError::new("音声区間検出がありません"));
        }
        Ok(Self {
            request,
            ptr: detection,
        })
    }

    /// Gives the detection the next mono samples at [`RATE`].
    ///
    /// # Errors
    ///
    /// Returns an error when the detection has ended or its push failed.
    pub fn push(&mut self, samples: &[f32]) -> Result<(), EngineError> {
        // SAFETY: `ptr` is a live detection and `samples` is valid for
        // `samples.len()` reads for the whole call.
        let status = unsafe {
            (self.request.model.engine.fns.detection_push)(
                self.ptr,
                samples.as_ptr(),
                samples.len(),
            )
        };
        self.request.model.engine.check(status, "音声区間の検出")
    }

    /// Ends the audio and gives the regions left.
    ///
    /// # Errors
    ///
    /// Returns an error when the detection already ended or failed.
    pub fn end(&mut self) -> Result<(), EngineError> {
        // SAFETY: `ptr` is a live detection that has not ended.
        let status = unsafe { (self.request.model.engine.fns.detection_end)(self.ptr) };
        self.request
            .model
            .engine
            .check(status, "音声区間検出の終了")
    }

    /// The number of regions given so far.
    #[must_use]
    pub fn region_count(&self) -> usize {
        // SAFETY: `ptr` is a live detection.
        unsafe { (self.request.model.engine.fns.detection_region_count)(self.ptr) }
    }

    /// The region at `index`, with each edge on the 16 kHz sample nearest the
    /// time the VAD gave.
    ///
    /// # Errors
    ///
    /// Returns an error when the library refuses the index or gives a time
    /// that a real span cannot have.
    pub fn region(&self, index: usize) -> Result<Span, EngineError> {
        let mut start = 0.0_f64;
        let mut end = 0.0_f64;
        // SAFETY: `ptr` is a live detection and the two doubles outlive the
        // call, which only writes them.
        let status = unsafe {
            (self.request.model.engine.fns.detection_region)(self.ptr, index, &mut start, &mut end)
        };
        self.request
            .model
            .engine
            .check(status, "音声区間の取り出し")?;
        Span::from_seconds(start, end)
            .ok_or_else(|| EngineError::new(format!("区間の時刻が不正です: {start}..{end}")))
    }

    /// Where the region under way began, while it has not been given yet.
    #[must_use]
    pub fn speaking_start(&self) -> Option<SamplePos> {
        let mut start = 0.0_f64;
        // SAFETY: `ptr` is a live detection; the NULL `kept` is allowed and
        // the double outlives the call.
        let speaking = unsafe {
            (self.request.model.engine.fns.detection_speaking)(
                self.ptr,
                &mut start,
                ptr::null_mut(),
            )
        };
        (speaking > 0)
            .then_some(start)
            .and_then(SamplePos::from_seconds)
    }
}

/// A streamed diarization against a diarization model.
#[derive(Debug)]
pub struct Diarization<'m> {
    request: Request<'m>,
    fns: SpeakerFns,
    ptr: *mut c_void,
    speakers: i32,
}

impl Drop for Diarization<'_> {
    fn drop(&mut self) {
        // SAFETY: `ptr` came from `speech_diarization_start` and is freed
        // once, before the request and model it was started on.
        unsafe { (self.fns.diarization_free)(self.ptr) };
    }
}

impl<'m> Diarization<'m> {
    /// Starts a diarization of mono samples at [`RATE`].
    ///
    /// # Errors
    ///
    /// Returns an error when the library cannot diarize, the model is not a
    /// diarization model, or it does not take the streaming mode.
    pub fn start(model: &'m Model) -> Result<Self, EngineError> {
        let engine = &model.engine;
        let fns = *engine.speaker_fns()?;
        let request = model.request()?;
        // SAFETY: `request` is live and the library copies the string.
        let status = unsafe {
            (fns.request_set_string)(request.ptr, OPT_STREAMING_MODE, STREAMING_MODE.as_ptr())
        };
        engine.check(status, "話者分離の方式の設定")?;
        let mut diarization: *mut c_void = ptr::null_mut();
        // SAFETY: the request holds no audio and is alive for as long as the
        // diarization; the library writes one owned pointer into
        // `diarization`.
        let status =
            unsafe { (fns.diarization_start)(request.ptr, RATE as c_int, &mut diarization) };
        engine.check(status, "話者分離の開始")?;
        if diarization.is_null() {
            return Err(EngineError::new("話者分離がありません"));
        }
        Ok(Self {
            request,
            fns,
            ptr: diarization,
            speakers: model.speakers,
        })
    }

    /// Gives the diarization the next mono samples at [`RATE`].
    ///
    /// # Errors
    ///
    /// Returns an error when the diarization has ended or its push failed.
    pub fn push(&mut self, samples: &[f32]) -> Result<(), EngineError> {
        // SAFETY: `ptr` is a live diarization and `samples` is valid for
        // `samples.len()` reads for the whole call.
        let status =
            unsafe { (self.fns.diarization_push)(self.ptr, samples.as_ptr(), samples.len()) };
        self.request.model.engine.check(status, "話者分離")
    }

    /// Ends the audio and settles the segments left.
    ///
    /// # Errors
    ///
    /// Returns an error when the diarization already ended or failed.
    pub fn end(&mut self) -> Result<(), EngineError> {
        // SAFETY: `ptr` is a live diarization that has not ended.
        let status = unsafe { (self.fns.diarization_end)(self.ptr) };
        self.request.model.engine.check(status, "話者分離の終了")
    }

    /// The number of segments settled so far. A settled segment never changes.
    ///
    /// # Errors
    ///
    /// Returns an error when the library cannot diarize.
    pub fn segment_count(&self) -> Result<usize, EngineError> {
        // SAFETY: `ptr` is a live diarization.
        Ok(unsafe { (self.fns.diarization_segment_count)(self.ptr) })
    }

    /// Where the audio settled so far ends, on the 16 kHz timeline.
    ///
    /// Before any audio settles the library reports zero, which is
    /// `Some(SamplePos::ZERO)`. After [`Self::end`] it reports infinity,
    /// meaning all pushed audio has settled; that and any other non-finite or
    /// negative value give `None`, so a caller that knows how far it pushed
    /// should treat `None` as the end of the pushed audio.
    #[must_use]
    pub fn settled(&self) -> Option<SamplePos> {
        // SAFETY: `ptr` is a live diarization.
        let seconds = unsafe { (self.fns.diarization_settled)(self.ptr) };
        if seconds.is_finite() {
            SamplePos::from_seconds(seconds)
        } else {
            None
        }
    }

    /// Where the earliest open speaker turn began, if any speaker is speaking.
    #[must_use]
    pub fn earliest_speaking(&self) -> Option<SamplePos> {
        let mut earliest: Option<SamplePos> = None;
        for speaker in 0..self.speakers {
            let mut start = 0.0_f64;
            // SAFETY: `ptr` is a live diarization, `speaker` is one of the
            // model's speaker numbers, and `start` is a writable local that the
            // call only writes.
            let speaking =
                unsafe { (self.fns.diarization_speaking)(self.ptr, speaker, &mut start) };
            if speaking > 0
                && let Some(at) = SamplePos::from_seconds(start)
            {
                earliest = Some(earliest.map_or(at, |current| current.min(at)));
            }
        }
        earliest
    }

    /// The segment at `index`, in the order they settled, and the model's
    /// number for its speaker. Its end can lie a little past the audio given.
    ///
    /// # Errors
    ///
    /// Returns an error when the library refuses the index, or gives a time or
    /// speaker that a real segment cannot have.
    pub fn segment(&self, index: usize) -> Result<(Span, u32), EngineError> {
        let (mut start, mut end) = (0.0_f64, 0.0_f64);
        let mut speaker: c_int = -1;
        // SAFETY: `ptr` is a live diarization and the three values outlive the
        // call, which only writes them.
        let status = unsafe {
            (self.fns.diarization_segment)(self.ptr, index, &mut start, &mut end, &mut speaker)
        };
        self.request
            .model
            .engine
            .check(status, "話者の区間の取り出し")?;
        Span::from_seconds(start, end)
            .zip(u32::try_from(speaker).ok())
            .ok_or_else(|| {
                EngineError::new(format!(
                    "話者の区間が不正です: {start}..{end}（話者 {speaker}）"
                ))
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn library_version(api_major: i32, api_minor: i32, release: Option<&str>) -> LibraryVersion {
        LibraryVersion {
            api_major,
            api_minor,
            release: release.map(str::to_owned),
        }
    }

    #[test]
    fn version_exposes_components_and_formats_them() {
        let with_release = library_version(4, 9, Some("0.20.3"));
        assert_eq!(with_release.api_major(), 4);
        assert_eq!(with_release.api_minor(), 9);
        assert_eq!(with_release.release(), Some("0.20.3"));
        assert_eq!(with_release.to_string(), "speech.cpp 0.20.3 (C API 4.9)");

        let without_release = library_version(4, 9, None);
        assert_eq!(without_release.release(), None);
        assert_eq!(without_release.to_string(), "C API 4.9");
    }

    #[test]
    fn exact_api_version_passes() {
        let version = library_version(API_MAJOR, API_MINOR_MIN, None);
        assert!(check_api_version(&version, API_MAJOR, API_MINOR_MIN).is_ok());
    }

    #[test]
    fn higher_minor_api_version_passes() {
        let version = library_version(API_MAJOR, API_MINOR_MIN + 9, None);
        assert!(check_api_version(&version, API_MAJOR, API_MINOR_MIN).is_ok());
    }

    #[test]
    fn lower_minor_api_version_is_rejected() {
        let version = library_version(API_MAJOR, 1, None);
        let result = check_api_version(&version, API_MAJOR, 2);
        assert!(result.is_err());
        if let Err(error) = result {
            let message = error.detail();
            assert!(message.contains("C API 4.1"), "{message}");
            assert!(message.contains("4.2"), "{message}");
        }
    }

    #[test]
    fn major_version_mismatch_is_rejected_with_release() {
        let version = library_version(5, 9, Some("0.20.3"));
        let result = check_api_version(&version, API_MAJOR, API_MINOR_MIN);
        assert!(result.is_err());
        if let Err(error) = result {
            let message = error.detail();
            assert!(
                message.contains("speech.cpp 0.20.3 (C API 5.9)"),
                "{message}"
            );
        }
    }
}
