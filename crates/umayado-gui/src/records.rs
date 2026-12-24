use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{SystemTime, UNIX_EPOCH};

use umayado_core::SamplePos;
use umayado_records::{Library, Listing, StoredRecord, default_data_root};
use umayado_ui_model::projection::RowKey;
use umayado_ui_model::record::{LabelId, Labels, Record, RecordId, RecordStatus};

pub(crate) enum RecordsOrigin {
    Default,
    #[allow(dead_code)]
    At(PathBuf),
    Temporary,
}

#[derive(Clone, Debug)]
pub(crate) enum RecordEdit {
    Progress {
        reached: SamplePos,
        settled: SamplePos,
        length: Option<SamplePos>,
    },
    Final {
        status: RecordStatus,
        length: Option<SamplePos>,
        edited: u64,
    },
    LastViewedRow(Option<RowKey>),
}

impl RecordEdit {
    fn apply(self, record: &mut Record) {
        match self {
            Self::Progress {
                reached,
                settled,
                length,
            } => {
                if let Some(length) = length {
                    record.length = Some(length);
                }
                record.status = RecordStatus::Interrupted { reached, settled };
            }
            Self::Final {
                status,
                length,
                edited,
            } => {
                if let Some(length) = length {
                    record.length = Some(length);
                }
                record.status = status;
                record.edited = edited;
            }
            Self::LastViewedRow(row) => {
                record.last_viewed_row = row;
            }
        }
    }
}

struct SaveJob {
    id: RecordId,
    edit: RecordEdit,
}

enum SaveCommand {
    Update(SaveJob),
    Barrier(Sender<()>),
}

struct Saver {
    sender: Option<Sender<SaveCommand>>,
    handle: Option<JoinHandle<()>>,
}

impl Saver {
    fn finish(&mut self) {
        self.sender.take();
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for Saver {
    fn drop(&mut self) {
        self.finish();
    }
}

pub(crate) struct RecordStore {
    library: Option<Library>,
    _temp: Option<tempfile::TempDir>,
    listing: Listing,
    open_error: Option<String>,
    open_error_hidden: bool,
    save_error: Arc<Mutex<Option<String>>>,
    saver: Option<Saver>,
}

impl RecordStore {
    pub(crate) fn open(origin: RecordsOrigin) -> Self {
        let mut temp = None;
        let library = match origin {
            RecordsOrigin::Default => default_data_root().map_err(|error| error.japanese()),
            RecordsOrigin::At(root) => Ok(root),
            RecordsOrigin::Temporary => match tempfile::tempdir() {
                Ok(dir) => {
                    let root = dir.path().join("records");
                    temp = Some(dir);
                    Ok(root)
                }
                Err(error) => Err(error.to_string()),
            },
        };
        let opened = match library {
            Ok(root) => Library::open(&root).map_err(|error| error.japanese()),
            Err(error) => Err(error),
        };
        let (library, listing, open_error) = match opened {
            Ok(library) => match library.list() {
                Ok(listing) => (Some(library), listing, None),
                Err(error) => (
                    None,
                    Listing::default(),
                    Some(format!("記録を読み込めません: {}", error.japanese())),
                ),
            },
            Err(error) => (
                None,
                Listing::default(),
                Some(format!("記録の保存先を開けません: {error}")),
            ),
        };
        let save_error = Arc::new(Mutex::new(None));
        let saver = library
            .as_ref()
            .map(|library| spawn_saver(library.clone(), Arc::clone(&save_error)));
        Self {
            library,
            _temp: temp,
            listing,
            open_error,
            open_error_hidden: false,
            save_error,
            saver,
        }
    }

    pub(crate) fn usable(&self) -> bool {
        self.library.is_some() && self.open_error.is_none()
    }

    pub(crate) fn error(&self) -> Option<String> {
        if !self.open_error_hidden
            && let Some(error) = &self.open_error
        {
            return Some(error.clone());
        }
        self.save_error.lock().ok().and_then(|error| error.clone())
    }

    pub(crate) fn dismiss_error(&mut self) {
        if self.open_error.is_some() {
            self.open_error_hidden = true;
        }
        if let Ok(mut error) = self.save_error.lock() {
            *error = None;
        }
    }

    pub(crate) fn labels(&self) -> &Labels {
        &self.listing.labels
    }

    pub(crate) fn records(&self) -> &[StoredRecord] {
        &self.listing.records
    }

    pub(crate) fn default_label(&self) -> LabelId {
        self.listing.labels.first().id
    }

    pub(crate) fn journal_path(&self, id: &RecordId) -> Option<PathBuf> {
        self.library
            .as_ref()
            .map(|library| library.journal_path(id))
    }

    pub(crate) fn journal_exists(&self, id: &RecordId) -> bool {
        self.journal_path(id)
            .is_some_and(|path| is_regular_file(&path))
    }

    pub(crate) fn flush(&mut self) {
        let Some(saver) = &self.saver else {
            return;
        };
        let Some(sender) = &saver.sender else {
            return;
        };
        let (reply, receiver) = mpsc::channel();
        if sender.send(SaveCommand::Barrier(reply)).is_ok() {
            let _ = receiver.recv();
        }
    }

    pub(crate) fn finish(&mut self) {
        if let Some(mut saver) = self.saver.take() {
            saver.finish();
        }
    }

    pub(crate) fn enqueue(&mut self, id: RecordId, edit: RecordEdit) {
        if let Some(item) = self.listing.records.iter_mut().find(|item| item.id == id) {
            edit.clone().apply(&mut item.record);
        }
        if let Some(saver) = &self.saver
            && let Some(sender) = &saver.sender
        {
            let command = SaveCommand::Update(SaveJob {
                id: id.clone(),
                edit: edit.clone(),
            });
            if sender.send(command).is_ok() {
                return;
            }
        }
        let Some(library) = &self.library else {
            return;
        };
        if let Err(error) = library.update(&id, |record| edit.apply(record)) {
            self.set_save_error(error.japanese());
        }
    }

    pub(crate) fn create(&mut self, record: Record) -> Result<RecordId, String> {
        let Some(library) = &self.library else {
            return Err(self
                .open_error
                .clone()
                .unwrap_or_else(|| "記録の保存先を開けません。".to_owned()));
        };
        let id = library
            .create(record.clone())
            .map_err(|error| error.japanese())?;
        self.listing.records.push(StoredRecord {
            id: id.clone(),
            record,
        });
        self.listing
            .records
            .sort_by(|left, right| left.id.cmp(&right.id));
        Ok(id)
    }

    pub(crate) fn load(&mut self, id: &RecordId) -> Result<Record, String> {
        self.flush();
        let Some(library) = &self.library else {
            return Err(self
                .open_error
                .clone()
                .unwrap_or_else(|| "記録の保存先を開けません。".to_owned()));
        };
        library.load(id).map_err(|error| error.japanese())
    }

    pub(crate) fn update_now(
        &mut self,
        id: &RecordId,
        change: impl FnOnce(&mut Record),
    ) -> Result<Record, String> {
        self.flush();
        let Some(library) = &self.library else {
            return Err(self
                .open_error
                .clone()
                .unwrap_or_else(|| "記録の保存先を開けません。".to_owned()));
        };
        let updated = library
            .update(id, change)
            .map_err(|error| error.japanese())?;
        if let Some(item) = self.listing.records.iter_mut().find(|item| item.id == *id) {
            item.record = updated.clone();
        }
        Ok(updated)
    }

    pub(crate) fn delete(&mut self, id: &RecordId) -> Result<(), String> {
        self.flush();
        let Some(library) = &self.library else {
            return Ok(());
        };
        library.delete(id).map_err(|error| error.japanese())?;
        self.listing.records.retain(|item| item.id != *id);
        Ok(())
    }

    pub(crate) fn add_label(&mut self, name: &str) -> Result<(LabelId, Labels), String> {
        self.flush();
        let Some(library) = &self.library else {
            return Err("記録の保存先を開けません。".to_owned());
        };
        let (id, labels) = library.add_label(name).map_err(|error| error.japanese())?;
        self.listing.labels = labels.clone();
        Ok((id, labels))
    }

    pub(crate) fn rename_label(&mut self, id: &LabelId, name: &str) -> Result<Labels, String> {
        self.flush();
        let Some(library) = &self.library else {
            return Err("記録の保存先を開けません。".to_owned());
        };
        let labels = library
            .rename_label(id, name)
            .map_err(|error| error.japanese())?;
        self.listing.labels = labels.clone();
        Ok(labels)
    }

    pub(crate) fn move_label(&mut self, id: &LabelId, to: usize) -> Result<Labels, String> {
        self.flush();
        let Some(library) = &self.library else {
            return Err("記録の保存先を開けません。".to_owned());
        };
        let labels = library
            .move_label(id, to)
            .map_err(|error| error.japanese())?;
        self.listing.labels = labels.clone();
        Ok(labels)
    }

    pub(crate) fn remove_label(&mut self, id: &LabelId, to: &LabelId) -> Result<Labels, String> {
        self.flush();
        let Some(library) = &self.library else {
            return Err("記録の保存先を開けません。".to_owned());
        };
        let labels = library
            .remove_label(id, to)
            .map_err(|error| error.japanese())?;
        match library.list() {
            Ok(listing) => self.listing = listing,
            Err(error) => {
                self.listing.labels = labels.clone();
                self.set_save_error(error.japanese());
            }
        }
        Ok(labels)
    }

    fn set_save_error(&self, error: String) {
        if let Ok(mut slot) = self.save_error.lock() {
            *slot = Some(error);
        }
    }
}

fn spawn_saver(library: Library, errors: Arc<Mutex<Option<String>>>) -> Saver {
    let (sender, receiver) = mpsc::channel();
    let spawned = thread::Builder::new()
        .name("umayado-record-save".to_owned())
        .spawn(move || {
            while let Ok(command) = receiver.recv() {
                match command {
                    SaveCommand::Update(job) => {
                        let edit = job.edit;
                        if let Err(error) = library.update(&job.id, |record| edit.apply(record))
                            && let Ok(mut slot) = errors.lock()
                        {
                            *slot = Some(error.japanese());
                        }
                    }
                    SaveCommand::Barrier(reply) => {
                        let _ = reply.send(());
                    }
                }
            }
        });
    match spawned {
        Ok(handle) => Saver {
            sender: Some(sender),
            handle: Some(handle),
        },
        Err(_) => Saver {
            sender: None,
            handle: None,
        },
    }
}

pub(crate) fn is_regular_file(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|metadata| metadata.file_type().is_file())
}

pub(crate) fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| {
            u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
        })
}
