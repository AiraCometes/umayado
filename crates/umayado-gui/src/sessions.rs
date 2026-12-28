use std::collections::{HashMap, HashSet, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{SystemTime, UNIX_EPOCH};

use umayado_core::SamplePos;
use umayado_sessions::{
    ExportOutcome, ExportPolicy, Library, LibraryError, Listing, LoadedEdits, LoadedReview,
    QueueRead, StoredSession, VocabularySave, VocabularyStatus, default_data_root,
};
use umayado_ui_model::edit::EditHistory;
use umayado_ui_model::projection::RowKey;
use umayado_ui_model::review::ReviewStore;
use umayado_ui_model::session::{LabelId, Labels, Session, SessionId, SessionStatus};
use umayado_ui_model::vocabulary::Vocabulary;

pub(crate) enum SessionsOrigin {
    Default,
    #[cfg(test)]
    At(PathBuf),
    Temporary,
}

#[derive(Clone, Debug)]
pub(crate) enum SessionEdit {
    Asked,
    Seen(bool),
    Progress {
        reached: SamplePos,
        settled: SamplePos,
        length: Option<SamplePos>,
    },
    Final {
        status: SessionStatus,
        length: Option<SamplePos>,
        edited: u64,
        unseen: Option<bool>,
    },
    LastView {
        selected: Option<RowKey>,
        top: Option<RowKey>,
    },
}

impl SessionEdit {
    fn apply(self, session: &mut Session) {
        match self {
            Self::Asked => {
                let (reached, settled) = match &session.status {
                    SessionStatus::Interrupted { reached, settled }
                    | SessionStatus::Failed {
                        reached, settled, ..
                    } => (*reached, *settled),
                    SessionStatus::Done { length, .. } => (*length, SamplePos::ZERO),
                };
                session.archived = false;
                session.status = SessionStatus::Interrupted { reached, settled };
            }
            Self::Seen(unseen) => {
                session.unseen = unseen;
            }
            Self::Progress {
                reached,
                settled,
                length,
            } => {
                if let Some(length) = length {
                    session.length = Some(length);
                }
                session.status = SessionStatus::Interrupted { reached, settled };
            }
            Self::Final {
                status,
                length,
                edited,
                unseen,
            } => {
                if let Some(length) = length {
                    session.length = Some(length);
                }
                session.status = status;
                session.edited = edited;
                if let Some(unseen) = unseen {
                    session.unseen = unseen;
                }
            }
            Self::LastView { selected, top } => {
                session.last_viewed_row = selected;
                session.last_top_row = top;
            }
        }
    }
}

struct SaveJob {
    id: SessionId,
    edit: SessionEdit,
}

#[derive(Clone, PartialEq, Eq, Hash)]
enum SaveTarget {
    Queue,
    Session(SessionId),
}

enum SaveOp {
    Edit(SaveJob),
    Queue(Vec<SessionId>),
}

impl SaveOp {
    fn target(&self) -> SaveTarget {
        match self {
            Self::Edit(job) => SaveTarget::Session(job.id.clone()),
            Self::Queue(_) => SaveTarget::Queue,
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
enum BarrierScope {
    All,
    BeforeStart(HashSet<SaveTarget>),
}

enum SaveCommand {
    Save(SaveOp),
    Barrier {
        reply: Sender<Result<(), String>>,
        scope: BarrierScope,
    },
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

pub(crate) struct RecordingPresence {
    entries: Arc<Mutex<HashMap<SessionId, (String, bool)>>>,
    pending: Arc<AtomicUsize>,
    generation: Arc<AtomicUsize>,
    sender: Sender<Vec<(SessionId, String)>>,
}

impl RecordingPresence {
    pub(crate) fn new(wake: impl Fn() + Send + 'static) -> Self {
        let entries: Arc<Mutex<HashMap<SessionId, (String, bool)>>> =
            Arc::new(Mutex::new(HashMap::new()));
        let pending = Arc::new(AtomicUsize::new(0));
        let generation = Arc::new(AtomicUsize::new(0));
        let (sender, receiver) = mpsc::channel::<Vec<(SessionId, String)>>();
        let shared = Arc::clone(&entries);
        let left = Arc::clone(&pending);
        let seen = Arc::clone(&generation);
        let _ = thread::Builder::new()
            .name("umayado-session-presence".to_owned())
            .spawn(move || {
                while let Ok(items) = receiver.recv() {
                    for (id, path) in items {
                        let exists = is_file_following_links(Path::new(&path));
                        if let Ok(mut map) = shared.lock() {
                            map.insert(id, (path, exists));
                        }
                        left.fetch_sub(1, Ordering::AcqRel);
                    }
                    seen.fetch_add(1, Ordering::AcqRel);
                    wake();
                }
            });
        Self {
            entries,
            pending,
            generation,
            sender,
        }
    }

    pub(crate) fn request(&self, items: Vec<(SessionId, String)>) {
        if items.is_empty() {
            return;
        }
        let count = items.len();
        self.pending.fetch_add(count, Ordering::AcqRel);
        if self.sender.send(items).is_err() {
            self.pending.fetch_sub(count, Ordering::AcqRel);
        }
    }

    pub(crate) fn snapshot(&self) -> HashMap<SessionId, (String, bool)> {
        self.entries
            .lock()
            .map(|map| map.clone())
            .unwrap_or_default()
    }

    pub(crate) fn pending(&self) -> usize {
        self.pending.load(Ordering::Acquire)
    }

    pub(crate) fn generation(&self) -> usize {
        self.generation.load(Ordering::Acquire)
    }
}

pub(crate) enum VocabularySaveOutcome {
    Written,
    Conflict,
}

pub(crate) struct SessionStore {
    library: Option<Library>,
    _temp: Option<tempfile::TempDir>,
    listing: Listing,
    unreadable_hidden: bool,
    labels_rebuilt: bool,
    labels_rebuilt_hidden: bool,
    labels_unreadable: bool,
    labels_unreadable_hidden: bool,
    queue: Vec<SessionId>,
    queue_damaged: bool,
    queue_damaged_hidden: bool,
    open_error: Option<String>,
    open_error_hidden: bool,
    vocabulary: Vocabulary,
    vocabulary_baseline: Option<Vocabulary>,
    vocabulary_notice: Option<String>,
    save_error: Arc<Mutex<Option<String>>>,
    saver: Option<Saver>,
}

impl SessionStore {
    pub(crate) fn open(origin: SessionsOrigin) -> Self {
        let mut temp = None;
        let library = match origin {
            SessionsOrigin::Default => default_data_root().map_err(|error| error.japanese()),
            #[cfg(test)]
            SessionsOrigin::At(root) => Ok(root),
            SessionsOrigin::Temporary => match tempfile::tempdir() {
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
                    Some(format!("セッションを読み込めません: {}", error.japanese())),
                ),
            },
            Err(error) => (
                None,
                Listing::default(),
                Some(format!("セッションの保存先を開けません: {error}")),
            ),
        };
        let labels_rebuilt = listing.labels_rebuilt;
        let labels_unreadable = listing.labels_unreadable;
        let (queue, queue_damaged) = match library.as_ref().map(Library::queue) {
            Some(QueueRead::Order(order)) => (order, false),
            Some(QueueRead::Unreadable) => (Vec::new(), true),
            Some(QueueRead::Missing) | None => (Vec::new(), false),
        };
        let (vocabulary, vocabulary_baseline, vocabulary_notice) =
            match library.as_ref().map(Library::load_vocabulary) {
                Some(Ok(loaded)) => match loaded.status {
                    VocabularyStatus::Clean => {
                        let baseline = loaded.vocabulary.clone();
                        (loaded.vocabulary, Some(baseline), None)
                    }
                    VocabularyStatus::Unreadable(reason) => (
                        Vocabulary::new(),
                        None,
                        Some(format!("用語ファイルを読み取れませんでした: {reason}")),
                    ),
                },
                Some(Err(error)) => (
                    Vocabulary::new(),
                    None,
                    Some(format!("用語を読み込めませんでした: {}", error.japanese())),
                ),
                None => (Vocabulary::new(), None, None),
            };
        let save_error = Arc::new(Mutex::new(None));
        let saver = library
            .as_ref()
            .map(|library| spawn_saver(library.clone(), Arc::clone(&save_error)));
        Self {
            library,
            _temp: temp,
            listing,
            unreadable_hidden: false,
            labels_rebuilt,
            labels_rebuilt_hidden: false,
            labels_unreadable,
            labels_unreadable_hidden: false,
            queue,
            queue_damaged,
            queue_damaged_hidden: false,
            open_error,
            open_error_hidden: false,
            vocabulary,
            vocabulary_baseline,
            vocabulary_notice,
            save_error,
            saver,
        }
    }

    pub(crate) fn usable(&self) -> bool {
        self.library.is_some() && self.open_error.is_none()
    }

    #[cfg(test)]
    pub(crate) fn root(&self) -> Option<&Path> {
        self.library.as_ref().map(Library::root)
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

    pub(crate) fn sessions(&self) -> &[StoredSession] {
        &self.listing.sessions
    }

    pub(crate) fn initial_queue(&self) -> Vec<SessionId> {
        self.queue.clone()
    }

    pub(crate) fn can_wait(&self, id: &SessionId) -> bool {
        self.listing.sessions.iter().any(|stored| {
            &stored.id == id
                && !stored.session.archived
                && matches!(stored.session.status, SessionStatus::Interrupted { .. })
        })
    }

    pub(crate) fn queue_damaged(&self) -> bool {
        self.queue_damaged && !self.queue_damaged_hidden
    }

    pub(crate) fn dismiss_queue_damaged(&mut self) {
        self.queue_damaged_hidden = true;
    }

    pub(crate) fn save_queue(&mut self, order: &[SessionId]) {
        let op = SaveOp::Queue(order.to_vec());
        if let Some(saver) = &self.saver
            && let Some(sender) = &saver.sender
            && sender.send(SaveCommand::Save(op)).is_ok()
        {
            return;
        }
        let Some(library) = &self.library else {
            return;
        };
        if let Err(error) = library.save_queue(order) {
            self.set_save_error(error.japanese());
        }
    }

    pub(crate) fn unreadable_count(&self) -> usize {
        self.listing.unreadable.len()
    }

    pub(crate) fn dismiss_unreadable(&mut self) {
        self.unreadable_hidden = true;
    }

    pub(crate) fn unreadable_hidden(&self) -> bool {
        self.unreadable_hidden
    }

    pub(crate) fn labels_rebuilt(&self) -> bool {
        self.labels_rebuilt && !self.labels_rebuilt_hidden
    }

    pub(crate) fn dismiss_labels_rebuilt(&mut self) {
        self.labels_rebuilt_hidden = true;
    }

    pub(crate) fn labels_unreadable(&self) -> bool {
        self.labels_unreadable && !self.labels_unreadable_hidden
    }

    pub(crate) fn labels_are_unreadable(&self) -> bool {
        self.labels_unreadable
    }

    pub(crate) fn dismiss_labels_unreadable(&mut self) {
        self.labels_unreadable_hidden = true;
    }

    pub(crate) fn default_label(&self) -> LabelId {
        self.listing.labels.first().id
    }

    pub(crate) fn journal_path(&self, id: &SessionId) -> Option<PathBuf> {
        self.library
            .as_ref()
            .map(|library| library.journal_path(id))
    }

    pub(crate) fn journal_exists(&self, id: &SessionId) -> bool {
        self.journal_path(id)
            .is_some_and(|path| is_regular_file(&path))
    }

    pub(crate) fn mark_cancelled(&mut self, id: &SessionId) {
        let Some(library) = &self.library else {
            return;
        };
        if let Err(error) = library.mark_cancelled(id) {
            self.set_save_error(error.japanese());
        }
    }

    pub(crate) fn clear_cancelled(&mut self, id: &SessionId) {
        let Some(library) = &self.library else {
            return;
        };
        if let Err(error) = library.clear_cancelled(id) {
            self.set_save_error(error.japanese());
        }
    }

    pub(crate) fn flush(&mut self) -> Result<(), String> {
        self.barrier(BarrierScope::All)
    }

    pub(crate) fn flush_before_start(&mut self, sessions: &[SessionId]) -> Result<(), String> {
        let mut needed = HashSet::from([SaveTarget::Queue]);
        needed.extend(sessions.iter().cloned().map(SaveTarget::Session));
        self.barrier(BarrierScope::BeforeStart(needed))
    }

    fn barrier(&mut self, scope: BarrierScope) -> Result<(), String> {
        let Some(saver) = &self.saver else {
            return Ok(());
        };
        let Some(sender) = &saver.sender else {
            return Err("保存を開始できませんでした。".to_owned());
        };
        let (reply, receiver) = mpsc::channel();
        sender
            .send(SaveCommand::Barrier { reply, scope })
            .map_err(|_| "保存を開始できませんでした。".to_owned())?;
        receiver
            .recv()
            .map_err(|_| "保存の完了を待てませんでした。".to_owned())?
    }

    pub(crate) fn finish(&mut self) {
        if let Some(mut saver) = self.saver.take() {
            saver.finish();
        }
    }

    pub(crate) fn enqueue(&mut self, id: SessionId, edit: SessionEdit) {
        if let Some(item) = self.listing.sessions.iter_mut().find(|item| item.id == id) {
            edit.clone().apply(&mut item.session);
        }
        if let Some(saver) = &self.saver
            && let Some(sender) = &saver.sender
        {
            let command = SaveCommand::Save(SaveOp::Edit(SaveJob {
                id: id.clone(),
                edit: edit.clone(),
            }));
            if sender.send(command).is_ok() {
                return;
            }
        }
        let Some(library) = &self.library else {
            return;
        };
        if let Err(error) = library.update(&id, |session| edit.apply(session)) {
            self.set_save_error(error.japanese());
        }
    }

    pub(crate) fn create(&mut self, session: Session) -> Result<SessionId, String> {
        let Some(library) = &self.library else {
            return Err(self
                .open_error
                .clone()
                .unwrap_or_else(|| "セッションの保存先を開けません。".to_owned()));
        };
        let id = library
            .create(session.clone())
            .map_err(|error| error.japanese())?;
        self.listing.sessions.push(StoredSession {
            id: id.clone(),
            session,
        });
        self.listing
            .sessions
            .sort_by(|left, right| left.id.cmp(&right.id));
        Ok(id)
    }

    pub(crate) fn load(&mut self, id: &SessionId) -> Result<Session, String> {
        let _ = self.flush();
        let Some(library) = &self.library else {
            return Err(self
                .open_error
                .clone()
                .unwrap_or_else(|| "セッションの保存先を開けません。".to_owned()));
        };
        library.load(id).map_err(|error| error.japanese())
    }

    pub(crate) fn update_now(
        &mut self,
        id: &SessionId,
        change: impl FnOnce(&mut Session),
    ) -> Result<Session, String> {
        let _ = self.flush();
        let Some(library) = &self.library else {
            return Err(self
                .open_error
                .clone()
                .unwrap_or_else(|| "セッションの保存先を開けません。".to_owned()));
        };
        let updated = library
            .update(id, change)
            .map_err(|error| error.japanese())?;
        if let Some(item) = self.listing.sessions.iter_mut().find(|item| item.id == *id) {
            item.session = updated.clone();
        }
        Ok(updated)
    }

    fn cache_session(&mut self, id: &SessionId, session: &Session) {
        if let Some(item) = self.listing.sessions.iter_mut().find(|item| item.id == *id) {
            item.session = session.clone();
        }
    }

    pub(crate) fn load_edits(&mut self, id: &SessionId) -> Result<LoadedEdits, String> {
        let _ = self.flush();
        let Some(library) = &self.library else {
            return Err(self
                .open_error
                .clone()
                .unwrap_or_else(|| "セッションの保存先を開けません。".to_owned()));
        };
        library.load_edits(id).map_err(|error| error.japanese())
    }

    pub(crate) fn save_edits(
        &mut self,
        id: &SessionId,
        history: &EditHistory,
        edited_ms: u64,
        txt_stale: bool,
        quarantine_existing_damage: bool,
    ) -> Result<Session, String> {
        let _ = self.flush();
        let Some(library) = &self.library else {
            return Err(self
                .open_error
                .clone()
                .unwrap_or_else(|| "セッションの保存先を開けません。".to_owned()));
        };
        let updated = library
            .save_edits(
                id,
                history,
                edited_ms,
                txt_stale,
                quarantine_existing_damage,
            )
            .map_err(|error| error.japanese())?;
        self.cache_session(id, &updated);
        Ok(updated)
    }

    pub(crate) fn load_review(&mut self, id: &SessionId) -> Result<LoadedReview, String> {
        let _ = self.flush();
        let Some(library) = &self.library else {
            return Err(self
                .open_error
                .clone()
                .unwrap_or_else(|| "セッションの保存先を開けません。".to_owned()));
        };
        library.load_review(id).map_err(|error| error.japanese())
    }

    pub(crate) fn update_review(
        &mut self,
        id: &SessionId,
        mutate: impl FnOnce(&mut ReviewStore),
    ) -> Result<LoadedReview, String> {
        let _ = self.flush();
        let Some(library) = &self.library else {
            return Err(self
                .open_error
                .clone()
                .unwrap_or_else(|| "セッションの保存先を開けません。".to_owned()));
        };
        library
            .update_review(id, mutate)
            .map_err(|error| error.japanese())
    }

    pub(crate) fn rename_session(
        &mut self,
        id: &SessionId,
        name: &str,
        edited_ms: u64,
    ) -> Result<Session, String> {
        let _ = self.flush();
        let Some(library) = &self.library else {
            return Err(self
                .open_error
                .clone()
                .unwrap_or_else(|| "セッションの保存先を開けません。".to_owned()));
        };
        let updated = library
            .rename_session(id, name, edited_ms)
            .map_err(|error| error.japanese())?;
        self.cache_session(id, &updated);
        Ok(updated)
    }

    pub(crate) fn export_txt(
        &mut self,
        id: &SessionId,
        target_path: Option<&Path>,
        content: &str,
        baseline_unmodified_txt: Option<&str>,
        update_session_output: bool,
        policy: ExportPolicy,
    ) -> Result<ExportOutcome, String> {
        let _ = self.flush();
        let Some(library) = &self.library else {
            return Err(self
                .open_error
                .clone()
                .unwrap_or_else(|| "セッションの保存先を開けません。".to_owned()));
        };
        let outcome = library
            .export_txt(
                id,
                target_path,
                content,
                baseline_unmodified_txt,
                update_session_output,
                policy,
            )
            .map_err(|error| error.japanese())?;
        if let ExportOutcome::Written { session, .. } = &outcome {
            self.cache_session(id, session);
        }
        Ok(outcome)
    }

    pub(crate) fn delete(&mut self, id: &SessionId) -> Result<(), String> {
        let _ = self.flush();
        let Some(library) = &self.library else {
            return Ok(());
        };
        library.delete(id).map_err(|error| error.japanese())?;
        self.listing.sessions.retain(|item| item.id != *id);
        Ok(())
    }

    pub(crate) fn add_label(&mut self, name: &str) -> Result<(LabelId, Labels), String> {
        let _ = self.flush();
        let Some(library) = &self.library else {
            return Err("セッションの保存先を開けません。".to_owned());
        };
        let (id, labels) = library.add_label(name).map_err(|error| error.japanese())?;
        self.listing.labels = labels.clone();
        Ok((id, labels))
    }

    pub(crate) fn rename_label(&mut self, id: &LabelId, name: &str) -> Result<Labels, String> {
        let _ = self.flush();
        let Some(library) = &self.library else {
            return Err("セッションの保存先を開けません。".to_owned());
        };
        let labels = library
            .rename_label(id, name)
            .map_err(|error| error.japanese())?;
        self.listing.labels = labels.clone();
        Ok(labels)
    }

    pub(crate) fn move_label(&mut self, id: &LabelId, to: usize) -> Result<Labels, String> {
        let _ = self.flush();
        let Some(library) = &self.library else {
            return Err("セッションの保存先を開けません。".to_owned());
        };
        let labels = library
            .move_label(id, to)
            .map_err(|error| error.japanese())?;
        self.listing.labels = labels.clone();
        Ok(labels)
    }

    pub(crate) fn remove_label(&mut self, id: &LabelId, to: &LabelId) -> Result<Labels, String> {
        let _ = self.flush();
        let Some(library) = &self.library else {
            return Err("セッションの保存先を開けません。".to_owned());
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

    pub(crate) fn vocabulary(&self) -> &Vocabulary {
        &self.vocabulary
    }

    pub(crate) fn vocabulary_notice(&self) -> Option<String> {
        self.vocabulary_notice.clone()
    }

    pub(crate) fn clear_vocabulary_notice(&mut self) {
        self.vocabulary_notice = None;
    }

    pub(crate) fn save_vocabulary_checked(
        &mut self,
        vocabulary: Vocabulary,
    ) -> Result<VocabularySaveOutcome, String> {
        let _ = self.flush();
        let Some(library) = &self.library else {
            return Err("用語の保存先を開けません。".to_owned());
        };
        match library.save_vocabulary_checked(self.vocabulary_baseline.as_ref(), &vocabulary) {
            Ok(VocabularySave::Written { vocabulary }) => {
                self.vocabulary_baseline = Some(vocabulary.clone());
                self.vocabulary = vocabulary;
                self.vocabulary_notice = None;
                Ok(VocabularySaveOutcome::Written)
            }
            Ok(VocabularySave::Conflict { current }) => {
                self.vocabulary_baseline = Some(current.clone());
                self.vocabulary = current;
                self.vocabulary_notice = None;
                Ok(VocabularySaveOutcome::Conflict)
            }
            Err(error) => Err(error.japanese()),
        }
    }

    #[cfg(test)]
    pub(crate) fn save_vocabulary(&mut self, vocabulary: Vocabulary) -> Result<(), String> {
        match self.save_vocabulary_checked(vocabulary)? {
            VocabularySaveOutcome::Written => Ok(()),
            VocabularySaveOutcome::Conflict => Err(
                "用語が別の画面で変更されています。最新の内容を確認してもう一度お試しください。"
                    .to_owned(),
            ),
        }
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
        .name("umayado-session-save".to_owned())
        .spawn(move || {
            let mut pending: VecDeque<SaveOp> = VecDeque::new();
            let mut failures: Vec<(SaveTarget, String)> = Vec::new();
            while let Ok(command) = receiver.recv() {
                match command {
                    SaveCommand::Save(op) => {
                        pending.push_back(op);
                        drain_saves(&library, &mut pending, &mut failures);
                        publish_save_errors(&errors, &failures);
                    }
                    SaveCommand::Barrier { reply, scope } => {
                        drain_saves(&library, &mut pending, &mut failures);
                        publish_save_errors(&errors, &failures);
                        let _ = reply.send(barrier_result(&failures, scope));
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

enum SaveOutcome {
    Done,
    Dropped,
    Failed(String),
}

fn drain_saves(
    library: &Library,
    pending: &mut VecDeque<SaveOp>,
    failures: &mut Vec<(SaveTarget, String)>,
) {
    let mut blocked: HashSet<SaveTarget> = HashSet::new();
    let mut index = 0;
    while index < pending.len() {
        let target = pending[index].target();
        if blocked.contains(&target) {
            index += 1;
            continue;
        }
        let outcome = match &pending[index] {
            SaveOp::Edit(job) => {
                match library.update(&job.id, |session| job.edit.clone().apply(session)) {
                    Ok(_) => SaveOutcome::Done,
                    Err(LibraryError::NotFound(_)) if !session_folder_exists(library, &job.id) => {
                        SaveOutcome::Dropped
                    }
                    Err(error) => SaveOutcome::Failed(error.japanese()),
                }
            }
            SaveOp::Queue(order) => match library.save_queue(order) {
                Ok(()) => SaveOutcome::Done,
                Err(error) => SaveOutcome::Failed(error.japanese()),
            },
        };
        match outcome {
            SaveOutcome::Done | SaveOutcome::Dropped => {
                pending.remove(index);
                failures.retain(|(failed, _)| failed != &target);
            }
            SaveOutcome::Failed(error) => {
                set_save_failure(failures, &target, error);
                blocked.insert(target);
                index += 1;
            }
        }
    }
}

fn session_folder_exists(library: &Library, id: &SessionId) -> bool {
    library.journal_path(id).parent().is_some_and(Path::is_dir)
}

fn set_save_failure(failures: &mut Vec<(SaveTarget, String)>, target: &SaveTarget, error: String) {
    if let Some((_, existing)) = failures.iter_mut().find(|(failed, _)| failed == target) {
        *existing = error;
    } else {
        failures.push((target.clone(), error));
    }
}

fn publish_save_errors(errors: &Arc<Mutex<Option<String>>>, failures: &[(SaveTarget, String)]) {
    if let Ok(mut slot) = errors.lock() {
        *slot = failures.first().map(|(_, error)| error.clone());
    }
}

fn barrier_result(failures: &[(SaveTarget, String)], scope: BarrierScope) -> Result<(), String> {
    let error = match scope {
        BarrierScope::All => failures.first().map(|(_, error)| error.clone()),
        BarrierScope::BeforeStart(needed) => failures
            .iter()
            .find(|(target, _)| needed.contains(target))
            .map(|(_, error)| error.clone()),
    };
    match error {
        Some(error) => Err(error),
        None => Ok(()),
    }
}

pub(crate) fn is_regular_file(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|metadata| metadata.file_type().is_file())
}

pub(crate) fn is_file_following_links(path: &Path) -> bool {
    fs::metadata(path).is_ok_and(|metadata| metadata.is_file())
}

pub(crate) fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| {
            u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use umayado_core::SamplePos;
    use umayado_ui_model::protocol::{JobPath, ModelChoice, ModelSelection};
    use umayado_ui_model::settings::RunModels;

    fn session() -> Session {
        let choice = ModelChoice::File(JobPath::from("model.gguf".to_owned()));
        Session::new(
            "C:/audio/meeting.wav".to_owned(),
            "C:/audio/meeting.txt".to_owned(),
            ModelSelection {
                asr: choice.clone(),
                vad: choice,
                diarization: None,
            },
            RunModels {
                asr: "asr".to_owned(),
                vad: "vad".to_owned(),
                diarization: None,
            },
            LabelId::new(1),
            1,
        )
    }

    #[test]
    fn a_failed_save_holds_only_its_own_target_and_orders_that_target() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("data");
        let mut store = SessionStore::open(SessionsOrigin::At(root.clone()));
        let a = store.create(session()).unwrap();
        let b = store.create(session()).unwrap();
        let record_a = root.join("records").join(a.as_str()).join("record");
        let backup = record_a.with_extension("bak");
        fs::rename(&record_a, &backup).unwrap();
        let row = |region| RowKey { region, line: 0 };
        store.enqueue(
            a.clone(),
            SessionEdit::LastView {
                selected: Some(row(1)),
                top: None,
            },
        );
        store.enqueue(
            a.clone(),
            SessionEdit::LastView {
                selected: Some(row(2)),
                top: None,
            },
        );
        store.enqueue(
            b.clone(),
            SessionEdit::LastView {
                selected: Some(row(9)),
                top: None,
            },
        );
        assert!(store.flush().is_err());
        assert!(store.error().is_some());
        assert_eq!(store.load(&b).unwrap().last_viewed_row, Some(row(9)));

        fs::rename(&backup, &record_a).unwrap();
        store.flush().unwrap();
        assert_eq!(store.load(&a).unwrap().last_viewed_row, Some(row(2)));
        assert_eq!(store.load(&b).unwrap().last_viewed_row, Some(row(9)));
        assert!(store.error().is_none());
    }

    #[test]
    fn a_failed_save_is_kept_and_tried_before_the_next_and_flush_reports_it() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("data");
        let mut store = SessionStore::open(SessionsOrigin::At(root.clone()));
        let id = store.create(session()).unwrap();
        let record = root.join("records").join(id.as_str()).join("record");
        let backup = record.with_extension("bak");
        fs::rename(&record, &backup).unwrap();
        store.enqueue(
            id.clone(),
            SessionEdit::LastView {
                selected: Some(RowKey { region: 3, line: 1 }),
                top: None,
            },
        );
        assert!(store.flush().is_err(), "a missing record reported success");

        fs::rename(&backup, &record).unwrap();
        store.enqueue(
            id.clone(),
            SessionEdit::Progress {
                reached: SamplePos::new(2_000),
                settled: SamplePos::ZERO,
                length: Some(SamplePos::new(4_000)),
            },
        );
        store.flush().unwrap();
        let saved = store.load(&id).unwrap();
        assert_eq!(saved.last_viewed_row, Some(RowKey { region: 3, line: 1 }));
        assert_eq!(
            saved.status,
            SessionStatus::Interrupted {
                reached: SamplePos::new(2_000),
                settled: SamplePos::ZERO,
            }
        );
        assert!(store.error().is_none());
    }
}
