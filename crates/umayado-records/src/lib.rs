use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use umayado_ui_model::projection::{Mode, TranscriptProjection};
use umayado_ui_model::record::{
    LabelError, LabelId, Labels, Record, RecordError, RecordId, RecordIdError, RecordStatus,
};

const RECORDS_DIR: &str = "records";
const RECORD_FILE: &str = "record";
const JOURNAL_FILE: &str = "recognition.rsm";
const RECORD_LOCK: &str = "record.lock";
const LABELS_FILE: &str = "labels";
const LABELS_LOCK: &str = "labels.lock";
const LABELS_DAMAGED_PREFIX: &str = "labels.damaged-";
const TOMBSTONE_PREFIX: &str = ".deleting-";
const CANCEL_FILE: &str = "cancel";

#[derive(Debug)]
pub enum LibraryError {
    Io(io::Error),
    MissingDataRoot,
    NotFound(RecordId),
    JournalBusy,
    UnsafePath,
    RecordId(RecordIdError),
    Record(RecordError),
    Labels(LabelError),
}

impl LibraryError {
    #[must_use]
    pub fn japanese(&self) -> String {
        match self {
            Self::Io(error) => format!("ファイル操作に失敗しました: {error}"),
            Self::MissingDataRoot => "保存先のフォルダーを決められません。".to_owned(),
            Self::NotFound(_) => "記録が見つかりません。".to_owned(),
            Self::JournalBusy => "処理中の記録は削除できません。".to_owned(),
            Self::UnsafePath => "記録フォルダーとして扱えないパスです。".to_owned(),
            Self::RecordId(error) => error.japanese().to_owned(),
            Self::Record(error) => error.japanese().to_owned(),
            Self::Labels(error) => error.japanese().to_owned(),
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
            Self::Record(error) => Some(error),
            Self::Labels(error) => Some(error),
            Self::RecordId(error) => Some(error),
            Self::MissingDataRoot | Self::NotFound(_) | Self::JournalBusy | Self::UnsafePath => {
                None
            }
        }
    }
}

impl From<io::Error> for LibraryError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

impl From<RecordError> for LibraryError {
    fn from(error: RecordError) -> Self {
        Self::Record(error)
    }
}

impl From<LabelError> for LibraryError {
    fn from(error: LabelError) -> Self {
        Self::Labels(error)
    }
}

impl From<RecordIdError> for LibraryError {
    fn from(error: RecordIdError) -> Self {
        Self::RecordId(error)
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
    let override_root = std::env::var_os("UMAYADO_RECORDS");
    let local_app_data = std::env::var_os("LOCALAPPDATA");
    data_root_from(override_root.as_deref(), local_app_data.as_deref())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoredRecord {
    pub id: RecordId,
    pub record: Record,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnreadableFolder {
    pub folder: String,
    pub reason: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Listing {
    pub records: Vec<StoredRecord>,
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
    records: PathBuf,
}

impl Library {
    pub fn open(root: &Path) -> Result<Self, LibraryError> {
        let records = root.join(RECORDS_DIR);
        fs::create_dir_all(&records)?;
        let library = Self {
            root: root.to_path_buf(),
            records,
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
        let Ok(entries) = fs::read_dir(&self.records) else {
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
        let Ok(entries) = fs::read_dir(&self.records) else {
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
            let Ok(id) = RecordId::parse(&name) else {
                continue;
            };
            let dir = entry.path();
            let is_dir = fs::symlink_metadata(&dir)
                .is_ok_and(|metadata| metadata.is_dir() && !metadata.file_type().is_symlink());
            if !is_dir || fs::symlink_metadata(dir.join(CANCEL_FILE)).is_err() {
                continue;
            }
            let tombstone = self.records.join(format!(
                "{}{}-{}",
                TOMBSTONE_PREFIX,
                id.as_str(),
                std::process::id()
            ));
            if fs::rename(&dir, &tombstone).is_ok() {
                let _ = sync_directory(&self.records);
                let _ = fs::remove_dir_all(&tombstone);
            }
        }
    }

    fn record_dir(&self, id: &RecordId) -> PathBuf {
        self.records.join(id.as_str())
    }

    fn record_file(&self, id: &RecordId) -> PathBuf {
        self.record_dir(id).join(RECORD_FILE)
    }

    #[must_use]
    pub fn journal_path(&self, id: &RecordId) -> PathBuf {
        self.record_dir(id).join(JOURNAL_FILE)
    }

    fn labels_path(&self) -> PathBuf {
        self.root.join(LABELS_FILE)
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

    fn keep_damaged_labels(&self, bytes: &[u8]) -> Result<PathBuf, LibraryError> {
        let mut serial = 1_u64;
        loop {
            let path = self.root.join(format!("{LABELS_DAMAGED_PREFIX}{serial}"));
            match OpenOptions::new().write(true).create_new(true).open(&path) {
                Ok(mut file) => {
                    file.write_all(bytes)?;
                    file.sync_all()?;
                    return Ok(path);
                }
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                    serial = serial.checked_add(1).ok_or_else(|| {
                        LibraryError::Io(io::Error::other("no free name for damaged labels"))
                    })?;
                }
                Err(error) => return Err(error.into()),
            }
        }
    }

    fn readable_record_label_ids(&self) -> Result<BTreeSet<LabelId>, LibraryError> {
        let mut ids = BTreeSet::new();
        let entries = match fs::read_dir(&self.records) {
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
            let Ok(id) = RecordId::parse(&name) else {
                continue;
            };
            match entry.file_type() {
                Ok(file_type) if file_type.is_dir() => {}
                Ok(_) => continue,
                Err(_) => continue,
            }
            if let Ok(record) = read_record_at(&self.record_file(&id)) {
                ids.insert(record.label);
            }
        }
        Ok(ids)
    }

    fn repair_labels_locked(&self, bytes: &[u8]) -> Result<Labels, LibraryError> {
        let ids = self.readable_record_label_ids()?;
        let labels = Labels::rebuilt(ids);
        let kept = self.keep_damaged_labels(bytes)?;
        if let Err(error) = self.write_labels_file(&labels) {
            let _ = fs::remove_file(&kept);
            return Err(error);
        }
        Ok(labels)
    }

    fn fallback_labels(&self) -> Result<LabelsView, LibraryError> {
        let ids = self.readable_record_label_ids().unwrap_or_default();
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
        self.move_records_to_label(&labels, id, to)?;
        self.write_labels_file(&after)?;
        Ok(after)
    }

    fn move_records_to_label(
        &self,
        labels: &Labels,
        from: &LabelId,
        to: &LabelId,
    ) -> Result<(), LibraryError> {
        let entries = match fs::read_dir(&self.records) {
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
            let Ok(id) = RecordId::parse(&name) else {
                continue;
            };
            if !entry.file_type()?.is_dir() {
                continue;
            }
            self.relabel_record(labels, &id, from, to)?;
        }
        Ok(())
    }

    fn relabel_record(
        &self,
        labels: &Labels,
        id: &RecordId,
        from: &LabelId,
        to: &LabelId,
    ) -> Result<(), LibraryError> {
        let dir = self.record_dir(id);
        let lock_path = dir.join(RECORD_LOCK);
        let _lock = match ExclusiveLock::acquire(&lock_path) {
            Ok(lock) => lock,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error.into()),
        };
        let record = match read_record_at(&self.record_file(id)) {
            Ok(record) => record,
            Err(ReadError::NotFound) => return Ok(()),
            Err(ReadError::Io(error)) => return Err(error.into()),
            Err(ReadError::Record(_)) => return Ok(()),
        };
        if labels.resolve(&record.label) != *from {
            return Ok(());
        }
        let mut record = record;
        record.label = *to;
        write_atomic(&self.record_file(id), record.encode().as_bytes())?;
        Ok(())
    }

    pub fn create(&self, record: Record) -> Result<RecordId, LibraryError> {
        let (id, dir) = loop {
            let id = RecordId::generate()?;
            let dir = self.record_dir(&id);
            match fs::create_dir(&dir) {
                Ok(()) => break (id, dir),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(error.into()),
            }
        };
        if let Err(error) = write_atomic(&dir.join(RECORD_FILE), record.encode().as_bytes()) {
            let _ = fs::remove_dir_all(&dir);
            return Err(error.into());
        }
        Ok(id)
    }

    fn load_record_raw(&self, id: &RecordId) -> Result<Record, LibraryError> {
        match read_record_at(&self.record_file(id)) {
            Ok(record) => Ok(record),
            Err(ReadError::NotFound) => Err(LibraryError::NotFound(id.clone())),
            Err(ReadError::Io(error)) => Err(LibraryError::Io(error)),
            Err(ReadError::Record(error)) => Err(LibraryError::Record(error)),
        }
    }

    pub fn load(&self, id: &RecordId) -> Result<Record, LibraryError> {
        let mut record = self.load_record_raw(id)?;
        if record_may_be_published(&self.record_dir(id), &record)
            && let Some(reconciled) = self.reconcile_published(id)
        {
            record = reconciled;
        }
        let labels = self.read_labels_view()?.labels;
        record.label = labels.resolve(&record.label);
        Ok(record)
    }

    fn reconcile_published(&self, id: &RecordId) -> Option<Record> {
        let dir = self.record_dir(id);
        let _lock = ExclusiveLock::acquire(&dir.join(RECORD_LOCK)).ok()?;
        let mut record = read_record_at(&self.record_file(id)).ok()?;
        if !apply_published(&dir, &mut record) {
            return None;
        }
        let _ = write_atomic(&self.record_file(id), record.encode().as_bytes());
        Some(record)
    }

    pub fn update<F>(&self, id: &RecordId, change: F) -> Result<Record, LibraryError>
    where
        F: FnOnce(&mut Record),
    {
        let dir = self.record_dir(id);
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
        let mut record = self.load_record_raw(id)?;
        apply_published(&dir, &mut record);
        change(&mut record);
        write_atomic(&self.record_file(id), record.encode().as_bytes())?;
        let mut visible = record;
        visible.label = labels.resolve(&visible.label);
        Ok(visible)
    }

    pub fn mark_cancelled(&self, id: &RecordId) -> Result<(), LibraryError> {
        let dir = self.record_dir(id);
        match fs::symlink_metadata(&dir) {
            Ok(metadata) if metadata.is_dir() && !metadata.file_type().is_symlink() => {}
            Ok(_) => return Err(LibraryError::UnsafePath),
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error.into()),
        }
        write_atomic(&dir.join(CANCEL_FILE), b"1")?;
        Ok(())
    }

    pub fn clear_cancelled(&self, id: &RecordId) -> Result<(), LibraryError> {
        match fs::remove_file(self.record_dir(id).join(CANCEL_FILE)) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error.into()),
        }
    }

    pub fn delete(&self, id: &RecordId) -> Result<(), LibraryError> {
        let dir = self.record_dir(id);
        if dir.parent() != Some(self.records.as_path()) {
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
        let tombstone = self.records.join(format!(
            "{}{}-{}",
            TOMBSTONE_PREFIX,
            id.as_str(),
            std::process::id()
        ));
        fs::rename(&dir, &tombstone)?;
        sync_directory(&self.records)?;
        let _ = fs::remove_dir_all(&tombstone);
        Ok(())
    }

    pub fn list(&self) -> Result<Listing, LibraryError> {
        let view = self.read_labels_view()?;
        let labels = view.labels;
        let labels_rebuilt = view.rebuilt;
        let labels_unreadable = !view.known;
        let mut records = Vec::new();
        let mut unreadable = Vec::new();
        let entries = match fs::read_dir(&self.records) {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Ok(Listing {
                    records,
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
            let Ok(id) = RecordId::parse(&folder) else {
                unreadable.push(UnreadableFolder {
                    folder,
                    reason: "記録 ID の形式が正しくありません。".to_owned(),
                });
                continue;
            };
            match read_record_at(&self.record_file(&id)) {
                Ok(mut record) => {
                    let dir = self.record_dir(&id);
                    if record_may_be_published(&dir, &record)
                        && let Some(reconciled) = self.reconcile_published(&id)
                    {
                        record = reconciled;
                    }
                    record.label = labels.resolve(&record.label);
                    records.push(StoredRecord { id, record });
                }
                Err(error) => unreadable.push(UnreadableFolder {
                    folder,
                    reason: error.reason(),
                }),
            }
        }
        records.sort_by(|left, right| left.id.cmp(&right.id));
        unreadable.sort_by(|left, right| left.folder.cmp(&right.folder));
        Ok(Listing {
            records,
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
    Record(RecordError),
}

impl ReadError {
    fn reason(&self) -> String {
        match self {
            Self::NotFound => "record ファイルがありません。".to_owned(),
            Self::Io(error) => error.to_string(),
            Self::Record(error) => error.japanese().to_owned(),
        }
    }
}

fn read_record_at(path: &Path) -> Result<Record, ReadError> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Err(ReadError::NotFound),
        Err(error) => return Err(ReadError::Io(error)),
    };
    let text = std::str::from_utf8(&bytes).map_err(|_| ReadError::Record(RecordError::Damaged))?;
    Record::decode(text).map_err(ReadError::Record)
}

fn is_regular_file(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|metadata| metadata.file_type().is_file())
}

fn record_may_be_published(dir: &Path, record: &Record) -> bool {
    matches!(record.status, RecordStatus::Interrupted { .. })
        && is_regular_file(Path::new(&record.output))
        && is_regular_file(&dir.join(JOURNAL_FILE))
}

fn apply_published(dir: &Path, record: &mut Record) -> bool {
    if !record_may_be_published(dir, record) {
        return false;
    }
    let Ok(recognised) = umayado::read_recognition(&dir.join(JOURNAL_FILE)) else {
        return false;
    };
    let Some(ending) = recognised.ending else {
        return false;
    };
    let mode = if record.models.diarization.is_some() {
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
    let Some(rendered) = projection.render_final_txt() else {
        return false;
    };
    let Ok(bytes) = fs::read(Path::new(&record.output)) else {
        return false;
    };
    if bytes != rendered.as_bytes() {
        return false;
    }
    record.status = RecordStatus::Done {
        lines: ending.lines,
        length: ending.length,
        skipped: ending.skipped,
    };
    record.length = Some(ending.length);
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
    if error.kind() == io::ErrorKind::WouldBlock
        || error.raw_os_error() == fs2::lock_contended_error().raw_os_error()
    {
        return true;
    }
    #[cfg(windows)]
    {
        matches!(error.raw_os_error(), Some(32 | 33))
    }
    #[cfg(not(windows))]
    {
        false
    }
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
