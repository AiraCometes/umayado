#![forbid(unsafe_code)]

use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use sha2::{Digest, Sha256};
use umayado_ui_model::edit::{EditHistory, EditedTranscript};
use umayado_ui_model::projection::{Mode, TranscriptProjection};
use umayado_ui_model::review::ReviewStore;
use umayado_ui_model::session::{
    LabelError, LabelId, Labels, Session, SessionError, SessionId, SessionIdError,
    SessionNameError, SessionStatus, decode_queue, encode_queue, validate_session_name,
};
use umayado_ui_model::vocabulary::{Term, Vocabulary, VocabularyError};

mod shipped_format {
    pub const RECORDS_DIR: &str = "records";
    pub const RECORD_FILE: &str = "record";
    pub const JOURNAL_FILE: &str = "recognition.rsm";
    pub const RECORD_LOCK: &str = "record.lock";
    pub const EDITS_FILE: &str = "edits";
    pub const EDITS_DAMAGED_PREFIX: &str = "edits.damaged-";
    pub const REVIEW_FILE: &str = "review";
    pub const REVIEW_DAMAGED_PREFIX: &str = "review.damaged-";
    pub const LABELS_FILE: &str = "labels";
    pub const LABELS_LOCK: &str = "labels.lock";
    pub const LABELS_DAMAGED_PREFIX: &str = "labels.damaged-";
    pub const VOCABULARY_FILE: &str = "vocabulary";
    pub const VOCABULARY_LOCK: &str = "vocabulary.lock";
    pub const VOCABULARY_DAMAGED_PREFIX: &str = "vocabulary.damaged-";
    pub const TOMBSTONE_PREFIX: &str = ".deleting-";
    pub const CANCEL_FILE: &str = "cancel";
    pub const RECORDS_ENV: &str = "UMAYADO_RECORDS";
}

use shipped_format::{
    CANCEL_FILE, EDITS_DAMAGED_PREFIX, EDITS_FILE, JOURNAL_FILE, LABELS_DAMAGED_PREFIX,
    LABELS_FILE, LABELS_LOCK, RECORD_FILE, RECORD_LOCK, RECORDS_DIR, RECORDS_ENV,
    REVIEW_DAMAGED_PREFIX, REVIEW_FILE, TOMBSTONE_PREFIX, VOCABULARY_DAMAGED_PREFIX,
    VOCABULARY_FILE, VOCABULARY_LOCK,
};

const QUEUE_FILE: &str = "queue";
const QUEUE_DAMAGED_PREFIX: &str = "queue.damaged-";

#[derive(Debug)]
pub enum LibraryError {
    Io(io::Error),
    MissingDataRoot,
    NotFound(SessionId),
    JournalBusy,
    UnsafePath,
    SessionId(SessionIdError),
    Session(SessionError),
    SessionName(SessionNameError),
    Labels(LabelError),
    Vocabulary(VocabularyError),
    VocabularyConflict,
}

impl LibraryError {
    #[must_use]
    pub fn japanese(&self) -> String {
        match self {
            Self::Io(error) => format!("ファイル操作に失敗しました: {error}"),
            Self::MissingDataRoot => "保存先のフォルダーを決められません。".to_owned(),
            Self::NotFound(_) => "セッションが見つかりません。".to_owned(),
            Self::JournalBusy => "処理中のセッションは削除できません。".to_owned(),
            Self::UnsafePath => "セッションフォルダーとして扱えないパスです。".to_owned(),
            Self::SessionId(error) => error.japanese().to_owned(),
            Self::Session(error) => error.japanese().to_owned(),
            Self::SessionName(error) => error.japanese().to_owned(),
            Self::Labels(error) => error.japanese().to_owned(),
            Self::Vocabulary(error) => error.japanese().to_owned(),
            Self::VocabularyConflict => {
                "用語が別の画面で変更されています。最新の内容を確認してください。".to_owned()
            }
        }
    }
}

impl fmt::Display for LibraryError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.japanese())
    }
}

impl std::error::Error for LibraryError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            Self::Session(error) => Some(error),
            Self::SessionName(error) => Some(error),
            Self::Labels(error) => Some(error),
            Self::Vocabulary(error) => Some(error),
            Self::SessionId(error) => Some(error),
            Self::MissingDataRoot
            | Self::NotFound(_)
            | Self::JournalBusy
            | Self::UnsafePath
            | Self::VocabularyConflict => None,
        }
    }
}

impl From<io::Error> for LibraryError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

impl From<SessionError> for LibraryError {
    fn from(error: SessionError) -> Self {
        Self::Session(error)
    }
}

impl From<SessionNameError> for LibraryError {
    fn from(error: SessionNameError) -> Self {
        Self::SessionName(error)
    }
}

impl From<LabelError> for LibraryError {
    fn from(error: LabelError) -> Self {
        Self::Labels(error)
    }
}

impl From<VocabularyError> for LibraryError {
    fn from(error: VocabularyError) -> Self {
        Self::Vocabulary(error)
    }
}

impl From<SessionIdError> for LibraryError {
    fn from(error: SessionIdError) -> Self {
        Self::SessionId(error)
    }
}

pub fn data_root_from(
    override_root: Option<&OsStr>,
    local_app_data: Option<&OsStr>,
) -> Result<PathBuf, LibraryError> {
    if let Some(path) = override_root
        && !path.is_empty()
    {
        return Ok(PathBuf::from(path));
    }
    let Some(base) = local_app_data.filter(|path| !path.is_empty()) else {
        return Err(LibraryError::MissingDataRoot);
    };
    Ok(PathBuf::from(base).join("umayado"))
}

pub fn default_data_root() -> Result<PathBuf, LibraryError> {
    let override_root = std::env::var_os(RECORDS_ENV);
    let local_app_data = std::env::var_os("LOCALAPPDATA");
    data_root_from(override_root.as_deref(), local_app_data.as_deref())
}

#[must_use]
pub fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoredSession {
    pub id: SessionId,
    pub session: Session,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnreadableFolder {
    pub folder: String,
    pub reason: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum QueueRead {
    Order(Vec<SessionId>),
    Missing,
    Unreadable,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EditsStatus {
    Clean,
    PartialDamage {
        damaged_lines: usize,
        cursor_damaged: bool,
    },
    Unreadable(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoadedEdits {
    pub history: EditHistory,
    pub status: EditsStatus,
}

impl LoadedEdits {
    #[must_use]
    pub fn notice(&self) -> Option<String> {
        match &self.status {
            EditsStatus::Clean => None,
            EditsStatus::PartialDamage {
                damaged_lines,
                cursor_damaged,
            } => {
                if *damaged_lines == 0 && *cursor_damaged {
                    Some(
                        "編集履歴の位置情報が壊れていたため、読めた修正をすべて適用しました。"
                            .to_owned(),
                    )
                } else {
                    Some(format!(
                        "壊れて読めない修正がありました（{damaged_lines} 件）。読めた分だけ戻しています。"
                    ))
                }
            }
            EditsStatus::Unreadable(reason) => {
                Some(format!("壊れて読めない修正ファイルがありました: {reason}"))
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReviewStatus {
    Clean,
    PartialDamage { damaged_lines: usize },
    Unreadable(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoadedReview {
    pub store: ReviewStore,
    pub status: ReviewStatus,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VocabularyStatus {
    Clean,
    Unreadable(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoadedVocabulary {
    pub vocabulary: Vocabulary,
    pub status: VocabularyStatus,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VocabularySave {
    Written { vocabulary: Vocabulary },
    Conflict { current: Vocabulary },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExportPolicy {
    ProtectExternal,
    OverwriteConfirmed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExportOutcome {
    Written {
        path: PathBuf,
        sha256: String,
        session: Box<Session>,
    },
    Conflict {
        path: PathBuf,
    },
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Listing {
    pub sessions: Vec<StoredSession>,
    pub unreadable: Vec<UnreadableFolder>,
    pub labels: Labels,
    pub labels_rebuilt: bool,
    pub labels_unreadable: bool,
}

struct LabelsView {
    labels: Labels,
    known: bool,
    rebuilt: bool,
}

#[derive(Clone, Debug)]
pub struct Library {
    root: PathBuf,
    sessions: PathBuf,
    vocabulary_baseline: Arc<Mutex<Option<Vocabulary>>>,
}

impl Library {
    pub fn open(root: &Path) -> Result<Self, LibraryError> {
        let sessions = root.join(RECORDS_DIR);
        fs::create_dir_all(&sessions)?;
        let library = Self {
            root: root.to_path_buf(),
            sessions,
            vocabulary_baseline: Arc::new(Mutex::new(None)),
        };
        library.clean_tombstones();
        library.clean_cancelled();
        Ok(library)
    }

    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    fn clean_tombstones(&self) {
        let Ok(entries) = fs::read_dir(&self.sessions) else {
            return;
        };
        for entry in entries {
            let Ok(entry) = entry else {
                continue;
            };
            let name = entry.file_name().to_string_lossy().into_owned();
            if !name.starts_with(TOMBSTONE_PREFIX) {
                continue;
            }
            let path = entry.path();
            match fs::symlink_metadata(&path) {
                Ok(metadata) if metadata.is_dir() => {
                    let _ = fs::remove_dir_all(&path);
                }
                Ok(_) => {
                    let _ = fs::remove_file(&path);
                }
                Err(_) => {}
            }
        }
    }

    fn clean_cancelled(&self) {
        let Ok(entries) = fs::read_dir(&self.sessions) else {
            return;
        };
        for entry in entries {
            let Ok(entry) = entry else {
                continue;
            };
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with(TOMBSTONE_PREFIX) {
                continue;
            }
            let Ok(id) = SessionId::parse(&name) else {
                continue;
            };
            let dir = entry.path();
            let is_dir = fs::symlink_metadata(&dir)
                .is_ok_and(|metadata| metadata.is_dir() && !metadata.file_type().is_symlink());
            if !is_dir || fs::symlink_metadata(dir.join(CANCEL_FILE)).is_err() {
                continue;
            }
            let tombstone = self.sessions.join(format!(
                "{}{}-{}",
                TOMBSTONE_PREFIX,
                id.as_str(),
                std::process::id()
            ));
            if fs::rename(&dir, &tombstone).is_ok() {
                let _ = sync_directory(&self.sessions);
                let _ = fs::remove_dir_all(&tombstone);
            }
        }
    }

    fn session_dir(&self, id: &SessionId) -> PathBuf {
        self.sessions.join(id.as_str())
    }

    fn session_file(&self, id: &SessionId) -> PathBuf {
        self.session_dir(id).join(RECORD_FILE)
    }

    #[must_use]
    pub fn journal_path(&self, id: &SessionId) -> PathBuf {
        self.session_dir(id).join(JOURNAL_FILE)
    }

    #[must_use]
    pub fn edits_path(&self, id: &SessionId) -> PathBuf {
        self.session_dir(id).join(EDITS_FILE)
    }

    #[must_use]
    pub fn review_path(&self, id: &SessionId) -> PathBuf {
        self.session_dir(id).join(REVIEW_FILE)
    }

    pub fn load_edits(&self, id: &SessionId) -> Result<LoadedEdits, LibraryError> {
        let bytes = match fs::read(self.edits_path(id)) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Ok(LoadedEdits {
                    history: EditHistory::new(),
                    status: EditsStatus::Clean,
                });
            }
            Err(error) => return Err(error.into()),
        };
        let Ok(text) = std::str::from_utf8(&bytes) else {
            return Ok(LoadedEdits {
                history: EditHistory::new(),
                status: EditsStatus::Unreadable(String::from("文字コードが不正です。")),
            });
        };
        match EditHistory::decode_lenient(text) {
            Ok(decoded) => {
                let status = if decoded.damaged_lines == 0 && !decoded.cursor_damaged {
                    EditsStatus::Clean
                } else {
                    EditsStatus::PartialDamage {
                        damaged_lines: decoded.damaged_lines,
                        cursor_damaged: decoded.cursor_damaged,
                    }
                };
                Ok(LoadedEdits {
                    history: decoded.history,
                    status,
                })
            }
            Err(error) => Ok(LoadedEdits {
                history: EditHistory::new(),
                status: EditsStatus::Unreadable(error.japanese().to_owned()),
            }),
        }
    }

    pub fn load_review(&self, id: &SessionId) -> Result<LoadedReview, LibraryError> {
        let bytes = match fs::read(self.review_path(id)) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Ok(LoadedReview {
                    store: ReviewStore::default(),
                    status: ReviewStatus::Clean,
                });
            }
            Err(error) => return Err(error.into()),
        };
        Ok(decode_review(&bytes))
    }

    pub fn update_review(
        &self,
        id: &SessionId,
        mutate: impl FnOnce(&mut ReviewStore),
    ) -> Result<LoadedReview, LibraryError> {
        let dir = self.session_dir(id);
        match fs::symlink_metadata(&dir) {
            Ok(metadata) if metadata.is_dir() => {}
            Ok(_) => return Err(LibraryError::UnsafePath),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Err(LibraryError::NotFound(id.clone()));
            }
            Err(error) => return Err(error.into()),
        }
        let _lock = ExclusiveLock::acquire(&dir.join(RECORD_LOCK))?;
        let review_path = dir.join(REVIEW_FILE);
        let mut store = match fs::read(&review_path) {
            Ok(bytes) => {
                let loaded = decode_review(&bytes);
                if loaded.status != ReviewStatus::Clean {
                    keep_damaged(&dir, REVIEW_DAMAGED_PREFIX, &bytes)?;
                }
                loaded.store
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => ReviewStore::default(),
            Err(error) => return Err(error.into()),
        };
        mutate(&mut store);
        write_atomic(&review_path, store.encode().as_bytes())?;
        Ok(LoadedReview {
            store,
            status: ReviewStatus::Clean,
        })
    }

    pub fn save_review(&self, id: &SessionId, store: &ReviewStore) -> Result<(), LibraryError> {
        let dir = self.session_dir(id);
        match fs::symlink_metadata(&dir) {
            Ok(metadata) if metadata.is_dir() => {}
            Ok(_) => return Err(LibraryError::UnsafePath),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Err(LibraryError::NotFound(id.clone()));
            }
            Err(error) => return Err(error.into()),
        }
        let _lock = ExclusiveLock::acquire(&dir.join(RECORD_LOCK))?;
        let review_path = dir.join(REVIEW_FILE);
        match fs::read(&review_path) {
            Ok(bytes) => {
                if !review_is_clean(&bytes) {
                    keep_damaged(&dir, REVIEW_DAMAGED_PREFIX, &bytes)?;
                }
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
        write_atomic(&review_path, store.encode().as_bytes())?;
        Ok(())
    }

    #[must_use]
    pub fn vocabulary_path(&self) -> PathBuf {
        self.root.join(VOCABULARY_FILE)
    }

    fn set_vocabulary_baseline(&self, vocabulary: Option<Vocabulary>) {
        if let Ok(mut baseline) = self.vocabulary_baseline.lock() {
            *baseline = vocabulary;
        }
    }

    fn vocabulary_baseline(&self) -> Option<Vocabulary> {
        self.vocabulary_baseline
            .lock()
            .ok()
            .and_then(|baseline| baseline.clone())
    }

    pub fn load_vocabulary(&self) -> Result<LoadedVocabulary, LibraryError> {
        let bytes = match fs::read(self.vocabulary_path()) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                let vocabulary = Vocabulary::new();
                self.set_vocabulary_baseline(Some(vocabulary.clone()));
                return Ok(LoadedVocabulary {
                    vocabulary,
                    status: VocabularyStatus::Clean,
                });
            }
            Err(error) => {
                self.set_vocabulary_baseline(None);
                return Err(error.into());
            }
        };
        let Ok(text) = std::str::from_utf8(&bytes) else {
            self.set_vocabulary_baseline(None);
            return Ok(LoadedVocabulary {
                vocabulary: Vocabulary::new(),
                status: VocabularyStatus::Unreadable(String::from("文字コードが不正です。")),
            });
        };
        match Vocabulary::decode_stored(text) {
            Ok(vocabulary) => {
                self.set_vocabulary_baseline(Some(vocabulary.clone()));
                Ok(LoadedVocabulary {
                    vocabulary,
                    status: VocabularyStatus::Clean,
                })
            }
            Err(error) => {
                self.set_vocabulary_baseline(None);
                Ok(LoadedVocabulary {
                    vocabulary: Vocabulary::new(),
                    status: VocabularyStatus::Unreadable(error.japanese().to_owned()),
                })
            }
        }
    }

    pub fn save_vocabulary(&self, vocabulary: &Vocabulary) -> Result<(), LibraryError> {
        let expected = self.vocabulary_baseline();
        match self.save_vocabulary_checked(expected.as_ref(), vocabulary)? {
            VocabularySave::Written { .. } => Ok(()),
            VocabularySave::Conflict { .. } => Err(LibraryError::VocabularyConflict),
        }
    }

    pub fn save_vocabulary_checked(
        &self,
        expected: Option<&Vocabulary>,
        desired: &Vocabulary,
    ) -> Result<VocabularySave, LibraryError> {
        let _lock = ExclusiveLock::acquire(&self.root.join(VOCABULARY_LOCK))?;
        let path = self.vocabulary_path();
        let current = match fs::read(&path) {
            Ok(bytes) => match std::str::from_utf8(&bytes)
                .ok()
                .and_then(|text| Vocabulary::decode_stored(text).ok())
            {
                Some(vocabulary) => Some(vocabulary),
                None => {
                    keep_damaged(&self.root, VOCABULARY_DAMAGED_PREFIX, &bytes)?;
                    None
                }
            },
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => return Err(error.into()),
        };
        let written = match current {
            Some(current) => {
                let baseline = expected.cloned().unwrap_or_default();
                match merge_vocabulary(&baseline, desired, &current) {
                    Some(merged) => merged,
                    None => return Ok(VocabularySave::Conflict { current }),
                }
            }
            None => desired.clone(),
        };
        write_atomic(&path, written.encode_stored().as_bytes())?;
        self.set_vocabulary_baseline(Some(written.clone()));
        Ok(VocabularySave::Written {
            vocabulary: written,
        })
    }

    fn labels_path(&self) -> PathBuf {
        self.root.join(LABELS_FILE)
    }

    fn queue_path(&self) -> PathBuf {
        self.root.join(QUEUE_FILE)
    }

    #[must_use]
    pub fn queue(&self) -> QueueRead {
        let path = self.queue_path();
        let bytes = match fs::read(&path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return QueueRead::Missing,
            Err(_) => return QueueRead::Unreadable,
        };
        let decoded = std::str::from_utf8(&bytes)
            .map_err(|_| SessionError::Damaged)
            .and_then(decode_queue);
        match decoded {
            Ok(order) => QueueRead::Order(order),
            Err(_) => {
                if keep_damaged(&self.root, QUEUE_DAMAGED_PREFIX, &bytes).is_ok() {
                    let _ = fs::remove_file(&path);
                    let _ = sync_directory(&self.root);
                }
                QueueRead::Unreadable
            }
        }
    }

    pub fn save_queue(&self, order: &[SessionId]) -> Result<(), LibraryError> {
        write_atomic(&self.queue_path(), encode_queue(order).as_bytes())?;
        Ok(())
    }

    fn read_labels_raw(&self) -> Result<LabelsRead, LibraryError> {
        match fs::read(self.labels_path()) {
            Ok(bytes) => {
                let decoded = std::str::from_utf8(&bytes)
                    .map_err(|_| LabelError::Damaged)
                    .and_then(Labels::decode);
                match decoded {
                    Ok(labels) => Ok(LabelsRead::Present(labels)),
                    Err(_) => Ok(LabelsRead::Damaged(bytes)),
                }
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(LabelsRead::Missing),
            Err(error) => Err(error.into()),
        }
    }

    fn readable_session_label_ids(&self) -> Result<BTreeSet<LabelId>, LibraryError> {
        let mut ids = BTreeSet::new();
        let entries = match fs::read_dir(&self.sessions) {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(ids),
            Err(error) => return Err(error.into()),
        };
        for entry in entries {
            let entry = entry?;
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with(TOMBSTONE_PREFIX) {
                continue;
            }
            let Ok(id) = SessionId::parse(&name) else {
                continue;
            };
            match entry.file_type() {
                Ok(file_type) if file_type.is_dir() => {}
                Ok(_) => continue,
                Err(_) => continue,
            }
            if let Ok(session) = read_session_at(&self.session_file(&id)) {
                ids.insert(session.label);
            }
        }
        Ok(ids)
    }

    fn repair_labels_locked(&self, bytes: &[u8]) -> Result<Labels, LibraryError> {
        let ids = self.readable_session_label_ids()?;
        let labels = Labels::rebuilt(ids);
        let kept = keep_damaged(&self.root, LABELS_DAMAGED_PREFIX, bytes)?;
        if let Err(error) = self.write_labels_file(&labels) {
            let _ = fs::remove_file(&kept);
            return Err(error);
        }
        Ok(labels)
    }

    fn fallback_labels(&self) -> Result<LabelsView, LibraryError> {
        let ids = self.readable_session_label_ids().unwrap_or_default();
        Ok(LabelsView {
            labels: Labels::rebuilt(ids),
            known: false,
            rebuilt: false,
        })
    }

    fn read_labels_for_change_locked(&self) -> Result<Labels, LibraryError> {
        match self.read_labels_raw()? {
            LabelsRead::Present(labels) => Ok(labels),
            LabelsRead::Missing => Ok(Labels::default()),
            LabelsRead::Damaged(bytes) => self.repair_labels_locked(&bytes),
        }
    }

    fn read_labels_view(&self) -> Result<LabelsView, LibraryError> {
        match self.read_labels_raw() {
            Ok(LabelsRead::Present(labels)) => Ok(LabelsView {
                labels,
                known: true,
                rebuilt: false,
            }),
            Ok(LabelsRead::Missing) => Ok(LabelsView {
                labels: Labels::default(),
                known: true,
                rebuilt: false,
            }),
            Ok(LabelsRead::Damaged(_)) => {
                let _lock = match ExclusiveLock::acquire(&self.root.join(LABELS_LOCK)) {
                    Ok(lock) => lock,
                    Err(_) => return self.fallback_labels(),
                };
                let raw = match self.read_labels_raw() {
                    Ok(raw) => raw,
                    Err(_) => return self.fallback_labels(),
                };
                match raw {
                    LabelsRead::Present(labels) => Ok(LabelsView {
                        labels,
                        known: true,
                        rebuilt: false,
                    }),
                    LabelsRead::Missing => Ok(LabelsView {
                        labels: Labels::default(),
                        known: true,
                        rebuilt: false,
                    }),
                    LabelsRead::Damaged(bytes) => match self.repair_labels_locked(&bytes) {
                        Ok(labels) => Ok(LabelsView {
                            labels,
                            known: true,
                            rebuilt: true,
                        }),
                        Err(_) => self.fallback_labels(),
                    },
                }
            }
            Err(_) => self.fallback_labels(),
        }
    }

    fn write_labels_file(&self, labels: &Labels) -> Result<(), LibraryError> {
        write_atomic(&self.labels_path(), labels.encode().as_bytes())?;
        Ok(())
    }

    pub fn labels(&self) -> Result<Labels, LibraryError> {
        Ok(self.read_labels_view()?.labels)
    }

    fn change_labels<T, F>(&self, change: F) -> Result<(T, Labels), LibraryError>
    where
        F: FnOnce(&mut Labels) -> Result<T, LabelError>,
    {
        let _lock = ExclusiveLock::acquire(&self.root.join(LABELS_LOCK))?;
        let mut labels = self.read_labels_for_change_locked()?;
        let value = change(&mut labels)?;
        self.write_labels_file(&labels)?;
        Ok((value, labels))
    }

    pub fn add_label(&self, name: &str) -> Result<(LabelId, Labels), LibraryError> {
        self.change_labels(|labels| labels.add(name))
    }

    pub fn rename_label(&self, id: &LabelId, name: &str) -> Result<Labels, LibraryError> {
        let ((), labels) = self.change_labels(|labels| {
            labels.rename(id, name)?;
            Ok(())
        })?;
        Ok(labels)
    }

    pub fn move_label(&self, id: &LabelId, to: usize) -> Result<Labels, LibraryError> {
        let ((), labels) = self.change_labels(|labels| {
            labels.move_to(id, to)?;
            Ok(())
        })?;
        Ok(labels)
    }

    pub fn remove_label(&self, id: &LabelId, to: &LabelId) -> Result<Labels, LibraryError> {
        let _lock = ExclusiveLock::acquire(&self.root.join(LABELS_LOCK))?;
        let labels = self.read_labels_for_change_locked()?;
        let mut after = labels.clone();
        after.remove(id, to)?;
        self.move_sessions_to_label(&labels, id, to)?;
        self.write_labels_file(&after)?;
        Ok(after)
    }

    fn move_sessions_to_label(
        &self,
        labels: &Labels,
        from: &LabelId,
        to: &LabelId,
    ) -> Result<(), LibraryError> {
        let entries = match fs::read_dir(&self.sessions) {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error.into()),
        };
        for entry in entries {
            let entry = entry?;
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with(TOMBSTONE_PREFIX) {
                continue;
            }
            let Ok(id) = SessionId::parse(&name) else {
                continue;
            };
            if !entry.file_type()?.is_dir() {
                continue;
            }
            self.relabel_session(labels, &id, from, to)?;
        }
        Ok(())
    }

    fn relabel_session(
        &self,
        labels: &Labels,
        id: &SessionId,
        from: &LabelId,
        to: &LabelId,
    ) -> Result<(), LibraryError> {
        let dir = self.session_dir(id);
        let lock_path = dir.join(RECORD_LOCK);
        let _lock = match ExclusiveLock::acquire(&lock_path) {
            Ok(lock) => lock,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error.into()),
        };
        let session = match read_session_at(&self.session_file(id)) {
            Ok(session) => session,
            Err(ReadError::NotFound) => return Ok(()),
            Err(ReadError::Io(error)) => return Err(error.into()),
            Err(ReadError::Session(_)) => return Ok(()),
        };
        if labels.resolve(&session.label) != *from {
            return Ok(());
        }
        let mut session = session;
        session.label = *to;
        write_atomic(&self.session_file(id), session.encode().as_bytes())?;
        Ok(())
    }

    pub fn create(&self, session: Session) -> Result<SessionId, LibraryError> {
        let (id, dir) = loop {
            let id = SessionId::generate()?;
            let dir = self.session_dir(&id);
            match fs::create_dir(&dir) {
                Ok(()) => break (id, dir),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(error.into()),
            }
        };
        if let Err(error) = write_atomic(&dir.join(RECORD_FILE), session.encode().as_bytes()) {
            let _ = fs::remove_dir_all(&dir);
            return Err(error.into());
        }
        Ok(id)
    }

    fn load_session_raw(&self, id: &SessionId) -> Result<Session, LibraryError> {
        match read_session_at(&self.session_file(id)) {
            Ok(session) => Ok(session),
            Err(ReadError::NotFound) => Err(LibraryError::NotFound(id.clone())),
            Err(ReadError::Io(error)) => Err(LibraryError::Io(error)),
            Err(ReadError::Session(error)) => Err(LibraryError::Session(error)),
        }
    }

    pub fn load(&self, id: &SessionId) -> Result<Session, LibraryError> {
        let mut session = self.load_session_raw(id)?;
        if session_may_be_published(&self.session_dir(id), &session)
            && let Some(reconciled) = self.reconcile_published(id)
        {
            session = reconciled;
        }
        let labels = self.read_labels_view()?.labels;
        session.label = labels.resolve(&session.label);
        Ok(session)
    }

    fn reconcile_published(&self, id: &SessionId) -> Option<Session> {
        let dir = self.session_dir(id);
        let _lock = ExclusiveLock::acquire(&dir.join(RECORD_LOCK)).ok()?;
        let mut session = read_session_at(&self.session_file(id)).ok()?;
        if !apply_published(&dir, &mut session) {
            return None;
        }
        let _ = write_atomic(&self.session_file(id), session.encode().as_bytes());
        Some(session)
    }

    pub fn update<F>(&self, id: &SessionId, change: F) -> Result<Session, LibraryError>
    where
        F: FnOnce(&mut Session),
    {
        let dir = self.session_dir(id);
        let metadata = match fs::metadata(&dir) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Err(LibraryError::NotFound(id.clone()));
            }
            Err(error) => return Err(error.into()),
        };
        if !metadata.is_dir() {
            return Err(LibraryError::UnsafePath);
        }
        let labels = self.read_labels_view()?.labels;
        let lock = ExclusiveLock::acquire(&dir.join(RECORD_LOCK));
        let _lock = match lock {
            Ok(lock) => lock,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Err(LibraryError::NotFound(id.clone()));
            }
            Err(error) => return Err(error.into()),
        };
        let mut session = self.load_session_raw(id)?;
        apply_published(&dir, &mut session);
        change(&mut session);
        write_atomic(&self.session_file(id), session.encode().as_bytes())?;
        let mut visible = session;
        visible.label = labels.resolve(&visible.label);
        Ok(visible)
    }

    pub fn save_edits(
        &self,
        id: &SessionId,
        history: &EditHistory,
        edited_ms: u64,
        txt_stale: bool,
        quarantine_existing_damage: bool,
    ) -> Result<Session, LibraryError> {
        let dir = self.session_dir(id);
        let metadata = match fs::metadata(&dir) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Err(LibraryError::NotFound(id.clone()));
            }
            Err(error) => return Err(error.into()),
        };
        if !metadata.is_dir() {
            return Err(LibraryError::UnsafePath);
        }
        let labels = self.read_labels_view()?.labels;
        let lock = ExclusiveLock::acquire(&dir.join(RECORD_LOCK));
        let _lock = match lock {
            Ok(lock) => lock,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Err(LibraryError::NotFound(id.clone()));
            }
            Err(error) => return Err(error.into()),
        };
        let mut session = self.load_session_raw(id)?;
        apply_published(&dir, &mut session);
        let edits_path = dir.join(EDITS_FILE);
        if quarantine_existing_damage {
            match fs::symlink_metadata(&edits_path) {
                Ok(_) => {
                    let bytes = fs::read(&edits_path)?;
                    keep_damaged(&dir, EDITS_DAMAGED_PREFIX, &bytes)?;
                }
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error.into()),
            }
        }
        write_atomic(&edits_path, history.encode().as_bytes())?;
        session.edited = edited_ms;
        session.txt_stale = txt_stale;
        write_atomic(&self.session_file(id), session.encode().as_bytes())?;
        let mut visible = session;
        visible.label = labels.resolve(&visible.label);
        Ok(visible)
    }

    pub fn rename_session(
        &self,
        id: &SessionId,
        name: &str,
        edited_ms: u64,
    ) -> Result<Session, LibraryError> {
        let validated = validate_session_name(name)?;
        self.update(id, move |session| {
            session.name = validated;
            session.edited = edited_ms;
        })
    }

    pub fn export_txt(
        &self,
        id: &SessionId,
        target_path: Option<&Path>,
        content: &str,
        baseline_unmodified_txt: Option<&str>,
        update_session_output: bool,
        policy: ExportPolicy,
    ) -> Result<ExportOutcome, LibraryError> {
        let dir = self.session_dir(id);
        let metadata = match fs::metadata(&dir) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Err(LibraryError::NotFound(id.clone()));
            }
            Err(error) => return Err(error.into()),
        };
        if !metadata.is_dir() {
            return Err(LibraryError::UnsafePath);
        }
        let labels = self.read_labels_view()?.labels;
        let lock = ExclusiveLock::acquire(&dir.join(RECORD_LOCK));
        let _lock = match lock {
            Ok(lock) => lock,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Err(LibraryError::NotFound(id.clone()));
            }
            Err(error) => return Err(error.into()),
        };
        let mut session = self.load_session_raw(id)?;
        apply_published(&dir, &mut session);
        let path = target_path.map_or_else(|| PathBuf::from(&session.output), Path::to_path_buf);
        if policy == ExportPolicy::ProtectExternal {
            match fs::symlink_metadata(&path) {
                Ok(_) => {
                    let existing = fs::read(&path)?;
                    let disk_hash = sha256_hex(&existing);
                    let app_written = if target_path.is_none() {
                        session.txt_sha256.as_deref() == Some(disk_hash.as_str())
                            || (session.txt_sha256.is_none()
                                && baseline_unmodified_txt
                                    .is_some_and(|raw| sha256_hex(raw.as_bytes()) == disk_hash))
                    } else {
                        Path::new(&session.output) == path
                            && session.txt_sha256.as_deref() == Some(disk_hash.as_str())
                    };
                    if !app_written {
                        return Ok(ExportOutcome::Conflict { path });
                    }
                }
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error.into()),
            }
        }
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)?;
        }
        write_atomic(&path, content.as_bytes())?;
        let sha256 = sha256_hex(content.as_bytes());
        if target_path.is_none() || update_session_output {
            if update_session_output && let Some(target) = target_path {
                session.output = target.to_string_lossy().into_owned();
            }
            session.txt_sha256 = Some(sha256.clone());
            session.txt_stale = false;
            write_atomic(&self.session_file(id), session.encode().as_bytes())?;
        }
        let mut visible = session;
        visible.label = labels.resolve(&visible.label);
        Ok(ExportOutcome::Written {
            path,
            sha256,
            session: Box::new(visible),
        })
    }

    pub fn mark_cancelled(&self, id: &SessionId) -> Result<(), LibraryError> {
        let dir = self.session_dir(id);
        match fs::symlink_metadata(&dir) {
            Ok(metadata) if metadata.is_dir() && !metadata.file_type().is_symlink() => {}
            Ok(_) => return Err(LibraryError::UnsafePath),
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error.into()),
        }
        write_atomic(&dir.join(CANCEL_FILE), b"1")?;
        Ok(())
    }

    pub fn clear_cancelled(&self, id: &SessionId) -> Result<(), LibraryError> {
        match fs::remove_file(self.session_dir(id).join(CANCEL_FILE)) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error.into()),
        }
    }

    pub fn delete(&self, id: &SessionId) -> Result<(), LibraryError> {
        let dir = self.session_dir(id);
        if dir.parent() != Some(self.sessions.as_path()) {
            return Err(LibraryError::UnsafePath);
        }
        match fs::symlink_metadata(&dir) {
            Ok(metadata) => {
                if !metadata.is_dir() || metadata.file_type().is_symlink() {
                    return Err(LibraryError::UnsafePath);
                }
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error.into()),
        }
        let lock = ExclusiveLock::acquire(&dir.join(RECORD_LOCK));
        let lock = match lock {
            Ok(lock) => lock,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error.into()),
        };
        if journal_busy(&dir.join(JOURNAL_FILE))? {
            return Err(LibraryError::JournalBusy);
        }
        drop(lock);
        let tombstone = self.sessions.join(format!(
            "{}{}-{}",
            TOMBSTONE_PREFIX,
            id.as_str(),
            std::process::id()
        ));
        fs::rename(&dir, &tombstone)?;
        sync_directory(&self.sessions)?;
        let _ = fs::remove_dir_all(&tombstone);
        Ok(())
    }

    pub fn list(&self) -> Result<Listing, LibraryError> {
        let view = self.read_labels_view()?;
        let labels = view.labels;
        let labels_rebuilt = view.rebuilt;
        let labels_unreadable = !view.known;
        let mut sessions = Vec::new();
        let mut unreadable = Vec::new();
        let entries = match fs::read_dir(&self.sessions) {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Ok(Listing {
                    sessions,
                    unreadable,
                    labels,
                    labels_rebuilt,
                    labels_unreadable,
                });
            }
            Err(error) => return Err(error.into()),
        };
        for entry in entries {
            let entry = entry?;
            let folder = entry.file_name().to_string_lossy().into_owned();
            if folder.starts_with(TOMBSTONE_PREFIX) {
                continue;
            }
            if fs::symlink_metadata(entry.path().join(CANCEL_FILE)).is_ok() {
                continue;
            }
            match entry.file_type() {
                Ok(file_type) if !file_type.is_dir() => continue,
                Ok(_) => {}
                Err(error) => {
                    unreadable.push(UnreadableFolder {
                        folder,
                        reason: error.to_string(),
                    });
                    continue;
                }
            }
            let Ok(id) = SessionId::parse(&folder) else {
                unreadable.push(UnreadableFolder {
                    folder,
                    reason: "セッション ID の形式が正しくありません。".to_owned(),
                });
                continue;
            };
            match read_session_at(&self.session_file(&id)) {
                Ok(mut session) => {
                    let dir = self.session_dir(&id);
                    if session_may_be_published(&dir, &session)
                        && let Some(reconciled) = self.reconcile_published(&id)
                    {
                        session = reconciled;
                    }
                    session.label = labels.resolve(&session.label);
                    sessions.push(StoredSession { id, session });
                }
                Err(error) => unreadable.push(UnreadableFolder {
                    folder,
                    reason: error.reason(),
                }),
            }
        }
        sessions.sort_by(|left, right| left.id.cmp(&right.id));
        unreadable.sort_by(|left, right| left.folder.cmp(&right.folder));
        Ok(Listing {
            sessions,
            unreadable,
            labels,
            labels_rebuilt,
            labels_unreadable,
        })
    }
}

struct ExclusiveLock(File);

impl ExclusiveLock {
    fn acquire(path: &Path) -> io::Result<Self> {
        let file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(path)?;
        fs2::FileExt::lock_exclusive(&file)?;
        Ok(Self(file))
    }
}

impl Drop for ExclusiveLock {
    fn drop(&mut self) {
        let _ = fs2::FileExt::unlock(&self.0);
    }
}

enum LabelsRead {
    Present(Labels),
    Missing,
    Damaged(Vec<u8>),
}

enum ReadError {
    NotFound,
    Io(io::Error),
    Session(SessionError),
}

impl ReadError {
    fn reason(&self) -> String {
        match self {
            Self::NotFound => "record ファイルがありません。".to_owned(),
            Self::Io(error) => error.to_string(),
            Self::Session(error) => error.japanese().to_owned(),
        }
    }
}

fn read_session_at(path: &Path) -> Result<Session, ReadError> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Err(ReadError::NotFound),
        Err(error) => return Err(ReadError::Io(error)),
    };
    let text =
        std::str::from_utf8(&bytes).map_err(|_| ReadError::Session(SessionError::Damaged))?;
    Session::decode(text).map_err(ReadError::Session)
}

fn decode_review(bytes: &[u8]) -> LoadedReview {
    let Ok(text) = std::str::from_utf8(bytes) else {
        return LoadedReview {
            store: ReviewStore::default(),
            status: ReviewStatus::Unreadable(String::from("文字コードが不正です。")),
        };
    };
    match ReviewStore::decode(text) {
        Ok(decoded) => {
            let status = if decoded.damaged_lines == 0 && !decoded.count_damaged {
                ReviewStatus::Clean
            } else {
                ReviewStatus::PartialDamage {
                    damaged_lines: decoded.damaged_lines,
                }
            };
            LoadedReview {
                store: decoded.store,
                status,
            }
        }
        Err(error) => LoadedReview {
            store: ReviewStore::default(),
            status: ReviewStatus::Unreadable(error.to_string()),
        },
    }
}

fn review_is_clean(bytes: &[u8]) -> bool {
    decode_review(bytes).status == ReviewStatus::Clean
}

fn vocabulary_term_key(term: &Term) -> String {
    term.written().to_ascii_lowercase()
}

fn merge_vocabulary(
    expected: &Vocabulary,
    desired: &Vocabulary,
    current: &Vocabulary,
) -> Option<Vocabulary> {
    let mut terms = current.terms().to_vec();
    let expected_terms = expected.terms();
    let desired_terms = desired.terms();
    let mut renamed_expected = vec![false; expected_terms.len()];
    let mut paired_desired = vec![false; desired_terms.len()];
    for index in 0..expected_terms.len().min(desired_terms.len()) {
        let expected_term = &expected_terms[index];
        let desired_term = &desired_terms[index];
        let expected_key = vocabulary_term_key(expected_term);
        let desired_key = vocabulary_term_key(desired_term);
        if expected_key == desired_key {
            continue;
        }
        let expected_kept = desired_terms
            .iter()
            .any(|term| vocabulary_term_key(term) == expected_key);
        let desired_known = expected_terms
            .iter()
            .any(|term| vocabulary_term_key(term) == desired_key);
        if expected_kept || desired_known {
            continue;
        }
        let position = terms
            .iter()
            .position(|term| vocabulary_term_key(term) == expected_key);
        let desired_position = terms
            .iter()
            .position(|term| vocabulary_term_key(term) == desired_key);
        match (position, desired_position) {
            (Some(position), None) if terms[position] == *expected_term => {
                terms[position] = desired_term.clone();
            }
            (None, Some(position)) if terms[position] == *desired_term => {}
            _ => return None,
        }
        renamed_expected[index] = true;
        paired_desired[index] = true;
    }
    for (index, expected_term) in expected_terms.iter().enumerate() {
        if renamed_expected[index] {
            continue;
        }
        let key = vocabulary_term_key(expected_term);
        let desired_term = desired_terms
            .iter()
            .find(|term| vocabulary_term_key(term) == key);
        if desired_term == Some(expected_term) {
            continue;
        }
        let position = terms
            .iter()
            .position(|term| vocabulary_term_key(term) == key);
        match (desired_term, position) {
            (None, None) => {}
            (None, Some(index)) if terms[index] == *expected_term => {
                terms.remove(index);
            }
            (Some(replacement), Some(index)) if terms[index] == *expected_term => {
                terms[index] = replacement.clone();
            }
            (None | Some(_), _) => return None,
        }
    }
    for (index, desired_term) in desired_terms.iter().enumerate() {
        if paired_desired[index] {
            continue;
        }
        let key = vocabulary_term_key(desired_term);
        if expected_terms
            .iter()
            .any(|term| vocabulary_term_key(term) == key)
        {
            continue;
        }
        match terms
            .iter()
            .position(|term| vocabulary_term_key(term) == key)
        {
            Some(index) if terms[index] == *desired_term => {}
            Some(_) => return None,
            None => terms.push(desired_term.clone()),
        }
    }
    Vocabulary::from_terms(terms).ok()
}

fn keep_damaged(dir: &Path, prefix: &str, bytes: &[u8]) -> Result<PathBuf, LibraryError> {
    let mut serial = 1_u64;
    loop {
        let path = dir.join(format!("{prefix}{serial}"));
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(mut file) => {
                file.write_all(bytes)?;
                file.sync_all()?;
                return Ok(path);
            }
            Err(error) => {
                if matches!(error.kind(), io::ErrorKind::AlreadyExists) {
                    serial = serial.checked_add(1).ok_or_else(|| {
                        LibraryError::Io(io::Error::other("no free name for damaged file"))
                    })?;
                    continue;
                }
                return Err(error.into());
            }
        }
    }
}

fn is_regular_file(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|metadata| metadata.file_type().is_file())
}

fn session_may_be_published(dir: &Path, session: &Session) -> bool {
    matches!(session.status, SessionStatus::Interrupted { .. })
        && is_regular_file(&dir.join(JOURNAL_FILE))
}

enum StoredEditsState {
    Absent,
    Clean(EditHistory),
    Damaged,
}

fn read_edits_state_in(dir: &Path) -> StoredEditsState {
    let bytes = match fs::read(dir.join(EDITS_FILE)) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return StoredEditsState::Absent,
        Err(_) => return StoredEditsState::Damaged,
    };
    let Ok(text) = std::str::from_utf8(&bytes) else {
        return StoredEditsState::Damaged;
    };
    match EditHistory::decode_strict(text) {
        Ok(history) => StoredEditsState::Clean(history),
        Err(_) => StoredEditsState::Damaged,
    }
}

fn apply_published(dir: &Path, session: &mut Session) -> bool {
    if !session_may_be_published(dir, session) {
        return false;
    }
    let journal_path = dir.join(JOURNAL_FILE);
    if journal_busy(&journal_path).unwrap_or(true) {
        return false;
    }
    let Ok(recognised) = umayado_journal::read_recognition(&journal_path) else {
        return false;
    };
    let Some(ending) = recognised.ending else {
        return false;
    };
    let mode = if session.models.diarization.is_some() {
        Mode::Diarized
    } else {
        Mode::Plain
    };
    let mut projection = TranscriptProjection::new(mode);
    projection.ingest(recognised.facts);
    if !projection.is_finished() {
        return false;
    }
    let Ok(lines) = u64::try_from(projection.rows().len()) else {
        return false;
    };
    if lines != ending.lines {
        return false;
    }
    let edits_state = read_edits_state_in(dir);
    let rendered = match &edits_state {
        StoredEditsState::Clean(history) => {
            Some(EditedTranscript::build(&projection, history).render_txt())
        }
        StoredEditsState::Absent => projection.render_final_txt(),
        StoredEditsState::Damaged => None,
    };
    session.status = SessionStatus::Done {
        lines: ending.lines,
        length: ending.length,
        skipped: ending.skipped,
    };
    session.length = Some(ending.length);
    match (rendered, fs::read(Path::new(&session.output))) {
        (Some(rendered), Ok(bytes)) if bytes == rendered.as_bytes() => {
            session.txt_sha256 = Some(sha256_hex(&bytes));
            session.txt_stale = false;
        }
        _ => session.txt_stale = true,
    }
    true
}

fn journal_busy(path: &Path) -> Result<bool, LibraryError> {
    let file = match OpenOptions::new().read(true).write(true).open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) if is_lock_contention(&error) => return Ok(true),
        Err(error) => return Err(error.into()),
    };
    match fs2::FileExt::try_lock_exclusive(&file) {
        Ok(()) => {
            let _ = fs2::FileExt::unlock(&file);
            Ok(false)
        }
        Err(error) if is_lock_contention(&error) => Ok(true),
        Err(error) => Err(error.into()),
    }
}

fn is_lock_contention(error: &io::Error) -> bool {
    error.kind() == io::ErrorKind::WouldBlock
        || error.raw_os_error() == fs2::lock_contended_error().raw_os_error()
        || (cfg!(windows) && matches!(error.raw_os_error(), Some(32 | 33)))
}

fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let parent = match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    };
    let temp = temp_path(path);
    let mut file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(&temp)?;
    if let Err(error) = file.write_all(bytes).and_then(|()| file.sync_all()) {
        drop(file);
        let _ = fs::remove_file(&temp);
        return Err(error);
    }
    drop(file);
    if let Err(error) = fs::rename(&temp, path) {
        let _ = fs::remove_file(&temp);
        return Err(error);
    }
    sync_directory(parent)
}

fn temp_path(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(".tmp");
    PathBuf::from(name)
}

#[cfg(unix)]
fn sync_directory(path: &Path) -> io::Result<()> {
    File::open(path)?.sync_all()
}

#[cfg(not(unix))]
fn sync_directory(_path: &Path) -> io::Result<()> {
    Ok(())
}

#[cfg(test)]
#[path = "tests.rs"]
mod tests;
