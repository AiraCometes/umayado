//! The GGUF models kept in a folder, and the choice of one for a job.

#![forbid(unsafe_code)]

mod gguf;

use std::fmt;
use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use sha2::{Digest, Sha256};
use umayado_core::Task;

use crate::gguf::Header;

/// The SHA-256 of a whole model file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ContentHash([u8; 32]);

impl ContentHash {
    fn parse(text: &str) -> Option<Self> {
        let digits: Vec<u8> = text
            .chars()
            .map(|digit| digit.to_digit(16).map(|value| value as u8))
            .collect::<Option<_>>()?;
        let digits: [u8; 64] = digits.try_into().ok()?;
        Some(Self(std::array::from_fn(|i| {
            (digits[2 * i] << 4) | digits[2 * i + 1]
        })))
    }

    pub fn bytes(self) -> [u8; 32] {
        self.0
    }
}

impl fmt::Display for ContentHash {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0
            .iter()
            .try_for_each(|byte| write!(formatter, "{byte:02x}"))
    }
}

/// How a user names a managed model: an [`Entry::id`], or the same without its
/// organization, version or weight type, then optionally `#` and the SHA-256
/// the file must have.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Selector {
    name: String,
    content: Option<ContentHash>,
}

impl Selector {
    /// Reads a selector. `None` when its name is empty or what follows its last
    /// `#` is not a SHA-256.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        let (name, content) = match text.rsplit_once('#') {
            Some((name, hash)) => (name, Some(ContentHash::parse(hash)?)),
            None => (text, None),
        };
        (!name.is_empty()).then(|| Self {
            name: name.to_owned(),
            content,
        })
    }
}

impl fmt::Display for Selector {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.name)?;
        match self.content {
            Some(content) => write!(formatter, "#{content}"),
            None => Ok(()),
        }
    }
}

/// Where a job takes one of its models from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ModelSource {
    /// This file, whatever it is called inside.
    File(PathBuf),
    /// The model that `selector` names among those in `folder`.
    Managed { folder: PathBuf, selector: Selector },
}

impl From<&Path> for ModelSource {
    fn from(path: &Path) -> Self {
        Self::File(path.to_path_buf())
    }
}

impl From<&PathBuf> for ModelSource {
    fn from(path: &PathBuf) -> Self {
        Self::File(path.clone())
    }
}

#[derive(Clone, Debug)]
pub struct Entry {
    header: Header,
    name: String,
    path: PathBuf,
}

impl Entry {
    fn read(file: &File, path: &Path) -> io::Result<Self> {
        let header = gguf::read_header(file)?;
        let name = header.name.clone().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "モデルの名前（general.name）がありません",
            )
        })?;
        Ok(Self {
            header,
            name,
            path: path.to_path_buf(),
        })
    }

    /// `organization/name@version:weights`, without the parts the file does not
    /// give. A `%` is written `%25` and a `#` is written `%23`. Two files can
    /// share it.
    #[must_use]
    pub fn id(&self) -> String {
        self.spelling([true; 3])
    }

    /// What the model does, or `None` when this program has no use for it.
    #[must_use]
    pub fn task(&self) -> Option<Task> {
        match self.task_name()? {
            "recognition" => Some(Task::Recognition),
            "detection" => Some(Task::Detection),
            "diarization" => Some(Task::Diarization),
            _ => None,
        }
    }

    /// The task in the file's own word.
    #[must_use]
    pub fn task_name(&self) -> Option<&str> {
        self.header.task.as_deref()
    }

    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    fn spelling(&self, [organization, version, weights]: [bool; 3]) -> String {
        let mut text = String::new();
        if let Some(part) = self.header.organization.as_ref().filter(|_| organization) {
            text.push_str(part);
            text.push('/');
        }
        text.push_str(&self.name);
        if let Some(part) = self.header.version.as_ref().filter(|_| version) {
            text.push('@');
            text.push_str(part);
        }
        if let Some(part) = self.header.file_type.filter(|_| weights) {
            text.push(':');
            text.push_str(&llama_ftype_name(part));
        }
        text.replace('%', "%25").replace('#', "%23")
    }

    /// Returns the exact ID and SHA-256 to reuse this file's contents.
    ///
    /// # Errors
    ///
    /// Fails when the file cannot be read or its header changed since scanning.
    pub fn selector(&self) -> Result<Selector, SelectError> {
        Ok(Selector {
            name: self.id(),
            content: Some(PinnedModel::listed(self)?.content()),
        })
    }

    fn fit(&self, name: &str) -> Fit {
        let spelled =
            |parts: u8| self.spelling(std::array::from_fn(|i| parts & (1 << i) != 0)) == name;
        if spelled(0b111) {
            Fit::Whole
        } else if (0..0b111).any(spelled) {
            Fit::Short
        } else {
            Fit::No
        }
    }
}

fn llama_ftype_name(code: u32) -> String {
    let name = match code {
        0 => "F32",
        1 => "F16",
        2 => "Q4_0",
        3 => "Q4_1",
        7 => "Q8_0",
        8 => "Q5_0",
        9 => "Q5_1",
        10 => "Q2_K",
        11 => "Q3_K_S",
        12 => "Q3_K_M",
        13 => "Q3_K_L",
        14 => "Q4_K_S",
        15 => "Q4_K_M",
        16 => "Q5_K_S",
        17 => "Q5_K_M",
        18 => "Q6_K",
        25 => "IQ4_NL",
        32 => "BF16",
        other => return format!("type{other}"),
    };
    name.to_owned()
}

#[derive(Clone, Debug)]
pub struct Unusable {
    pub path: PathBuf,
    pub reason: String,
}

type Listed = io::Result<(PathBuf, io::Result<bool>)>;

fn read_folder(folder: &Path) -> io::Result<impl Iterator<Item = Listed> + use<>> {
    Ok(fs::read_dir(folder)?.map(|item| {
        item.map(|item| {
            let path = item.path();
            (path, item.file_type().map(|file_type| file_type.is_dir()))
        })
    }))
}

#[derive(Clone, Debug, Default)]
pub struct Catalog {
    /// Sorted by ID, then path.
    pub models: Vec<Entry>,
    pub unusable: Vec<Unusable>,
}

impl Catalog {
    /// Reads the header of every `.gguf` file under `root`. Linked files are
    /// read and linked folders are not entered.
    ///
    /// # Errors
    ///
    /// Returns an error when the root cannot be listed. A folder under `root`
    /// that cannot be listed, a directory entry that cannot be fetched, and a
    /// file whose type or header cannot be read appear in `unusable` with their
    /// path and error. A failed directory entry fetch ends that folder's
    /// listing.
    pub fn scan(root: &Path) -> Result<Self, SelectError> {
        Self::scan_listed(root, read_folder)
    }

    fn scan_listed<I, L>(root: &Path, mut list: L) -> Result<Self, SelectError>
    where
        I: Iterator<Item = Listed>,
        L: FnMut(&Path) -> io::Result<I>,
    {
        let mut catalog = Self::default();
        let mut folders = vec![root.to_path_buf()];
        while let Some(folder) = folders.pop() {
            let items = match list(&folder) {
                Ok(items) => items,
                Err(error) => {
                    if folder == root {
                        return Err(SelectError::Folder {
                            path: folder,
                            detail: error.to_string(),
                        });
                    }
                    catalog.unusable.push(Unusable {
                        path: folder,
                        reason: error.to_string(),
                    });
                    continue;
                }
            };
            for item in items {
                let (path, is_dir) = match item {
                    Ok(item) => item,
                    Err(error) => {
                        catalog.unusable.push(Unusable {
                            path: folder.clone(),
                            reason: error.to_string(),
                        });
                        break;
                    }
                };
                let is_dir = match is_dir {
                    Ok(is_dir) => is_dir,
                    Err(error) => {
                        catalog.unusable.push(Unusable {
                            path,
                            reason: error.to_string(),
                        });
                        continue;
                    }
                };
                if is_dir {
                    folders.push(path);
                } else if path
                    .extension()
                    .is_some_and(|extension| extension.eq_ignore_ascii_case("gguf"))
                {
                    match File::open(&path).and_then(|file| Entry::read(&file, &path)) {
                        Ok(entry) => catalog.models.push(entry),
                        Err(error) => catalog.unusable.push(Unusable {
                            path,
                            reason: error.to_string(),
                        }),
                    }
                }
            }
        }
        catalog
            .models
            .sort_by_cached_key(|entry| (entry.id(), entry.path.clone()));
        catalog.unusable.sort_by(|a, b| a.path.cmp(&b.path));
        Ok(catalog)
    }

    /// Resolves a choice to its path and digest without loading the inference engine.
    ///
    /// # Errors
    ///
    /// Returns missing, incompatible, ambiguous or changed selections.
    pub fn resolve(
        &self,
        selector: &Selector,
        task: Task,
    ) -> Result<(PathBuf, ContentHash), SelectError> {
        let model = self.pin(selector, task)?;
        Ok((model.path, model.content))
    }

    pub fn pin(&self, selector: &Selector, task: Task) -> Result<PinnedModel, SelectError> {
        let fits: Vec<_> = self
            .models
            .iter()
            .map(|entry| (entry.fit(&selector.name), entry.task() == Some(task)))
            .collect();
        let fit = best_fit(&fits).map_err(|miss| match miss {
            Miss::WrongTask => SelectError::WrongTask {
                selector: selector.clone(),
                task,
            },
            Miss::Unknown => SelectError::Unknown {
                selector: selector.clone(),
                unusable: self.unusable.clone(),
            },
        })?;
        let named: Vec<&Entry> = self
            .models
            .iter()
            .zip(&fits)
            .filter(|(_, found)| **found == (fit, true))
            .map(|(entry, _)| entry)
            .collect();

        if let Some(wanted) = selector.content.as_ref() {
            let (candidates, mut opened) = listed_entries(&named);
            return match one_content(Some(wanted), &candidates) {
                ContentChoice::Index(index) | ContentChoice::Unreadable(index) => {
                    opened.swap_remove(index)
                }
                ContentChoice::Conflict(_) => Err(SelectError::OtherContent {
                    selector: selector.clone(),
                    found: content_choices(&named, &candidates),
                }),
            };
        }
        if named.iter().all(|entry| entry.id() == named[0].id()) {
            let (candidates, mut opened) = listed_entries(&named);
            return match one_content(None, &candidates) {
                ContentChoice::Index(index) | ContentChoice::Unreadable(index) => {
                    opened.swap_remove(index)
                }
                ContentChoice::Conflict(_) => Err(SelectError::Ambiguous {
                    selector: selector.clone(),
                    choices: content_choices(&named, &candidates),
                }),
            };
        }
        let mut choices = Vec::new();
        let mut start = 0;
        while start < named.len() {
            let id = named[start].id();
            let mut end = start + 1;
            while end < named.len() && named[end].id() == id {
                end += 1;
            }
            let group = &named[start..end];
            if let [entry] = group {
                choices.push((id, entry.path.clone()));
            } else {
                let (candidates, mut opened) = listed_entries(group);
                match one_content(None, &candidates) {
                    ContentChoice::Index(_) => {
                        choices.extend(group.iter().map(|entry| (id.clone(), entry.path.clone())));
                    }
                    ContentChoice::Conflict(_) => {
                        choices.extend(content_choices(group, &candidates));
                    }
                    ContentChoice::Unreadable(index) => {
                        opened.swap_remove(index)?;
                    }
                }
            }
            start = end;
        }
        Err(SelectError::Ambiguous {
            selector: selector.clone(),
            choices,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Fit {
    No,
    Short,
    Whole,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Miss {
    Unknown,
    WrongTask,
}

fn best_fit(models: &[(Fit, bool)]) -> Result<Fit, Miss> {
    let any = |fit, does_task| models.contains(&(fit, does_task));
    if any(Fit::Whole, true) {
        Ok(Fit::Whole)
    } else if any(Fit::Short, true) {
        Ok(Fit::Short)
    } else if any(Fit::Whole, false) || any(Fit::Short, false) {
        Err(Miss::WrongTask)
    } else {
        Err(Miss::Unknown)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Conflict {
    Absent,
    Several,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ContentChoice {
    Index(usize),
    Unreadable(usize),
    Conflict(Conflict),
}

fn one_content<H: PartialEq>(wanted: Option<&H>, candidates: &[Option<H>]) -> ContentChoice {
    match wanted {
        Some(wanted) => {
            if let Some(index) = candidates
                .iter()
                .position(|candidate| candidate.as_ref() == Some(wanted))
            {
                ContentChoice::Index(index)
            } else if let Some(index) = candidates.iter().position(Option::is_none) {
                ContentChoice::Unreadable(index)
            } else {
                ContentChoice::Conflict(Conflict::Absent)
            }
        }
        None => {
            if let Some(index) = candidates.iter().position(Option::is_none) {
                ContentChoice::Unreadable(index)
            } else if candidates.is_empty() {
                ContentChoice::Conflict(Conflict::Absent)
            } else if candidates
                .iter()
                .all(|candidate| candidate == &candidates[0])
            {
                ContentChoice::Index(0)
            } else {
                ContentChoice::Conflict(Conflict::Several)
            }
        }
    }
}

fn listed_entries(
    entries: &[&Entry],
) -> (
    Vec<Option<ContentHash>>,
    Vec<Result<PinnedModel, SelectError>>,
) {
    entries
        .iter()
        .map(|entry| match PinnedModel::listed(entry) {
            Ok(pinned) => (Some(pinned.content()), Ok(pinned)),
            Err(error) => (None, Err(error)),
        })
        .unzip()
}

fn content_choices(
    entries: &[&Entry],
    candidates: &[Option<ContentHash>],
) -> Vec<(String, PathBuf)> {
    entries
        .iter()
        .zip(candidates)
        .filter_map(|(entry, content)| {
            content
                .as_ref()
                .map(|content| (format!("{}#{content}", entry.id()), entry.path.clone()))
        })
        .collect()
}

/// Windows refuses to write, move or delete a model file while it is held
/// open. Other systems allow it, so [`PinnedModel::check`] runs once the engine
/// has read the path.
#[derive(Debug)]
pub struct PinnedModel {
    file: File,
    path: PathBuf,
    content: ContentHash,
    stamp: Stamp,
}

impl PinnedModel {
    pub fn open(path: &Path) -> io::Result<Self> {
        let path = if path.is_symlink() {
            path.canonicalize()?
        } else {
            path.to_path_buf()
        };
        let file = open_held(&path)?;
        let stamp = stamp(&file.metadata()?)?;
        let content = ContentHash(hash_file(&file)?);
        Ok(Self {
            file,
            path,
            content,
            stamp,
        })
    }

    fn listed(entry: &Entry) -> Result<Self, SelectError> {
        Self::open(&entry.path)
            .and_then(|pinned| {
                if gguf::read_header(&pinned.file)? == entry.header {
                    Ok(pinned)
                } else {
                    Err(io::Error::other("別のモデルに置き換わりました"))
                }
            })
            .map_err(|error| SelectError::Changed {
                path: entry.path.clone(),
                detail: error.to_string(),
            })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn content(&self) -> ContentHash {
        self.content
    }

    pub fn check(&self) -> io::Result<()> {
        if stamp(&fs::metadata(&self.path)?)? == self.stamp {
            Ok(())
        } else {
            Err(io::Error::other("読み込み中にモデルが置き換わりました"))
        }
    }
}

fn hash_file(mut file: &File) -> io::Result<[u8; 32]> {
    let mut hash = Sha256::new();
    io::copy(&mut file, &mut hash)?;
    Ok(hash.finalize().into())
}

#[cfg(windows)]
fn open_held(path: &Path) -> io::Result<File> {
    use std::os::windows::fs::OpenOptionsExt;
    use windows::Win32::Storage::FileSystem::FILE_SHARE_READ;
    fs::OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ.0)
        .open(path)
}

#[cfg(not(windows))]
fn open_held(path: &Path) -> io::Result<File> {
    File::open(path)
}

type Stamp = (u64, SystemTime, Option<(u64, u64)>);

fn stamp(metadata: &fs::Metadata) -> io::Result<Stamp> {
    #[cfg(unix)]
    let inode = {
        use std::os::unix::fs::MetadataExt;
        Some((metadata.dev(), metadata.ino()))
    };
    #[cfg(not(unix))]
    let inode = None;
    Ok((metadata.len(), metadata.modified()?, inode))
}

/// Why a model folder or managed model could not be used.
#[derive(Debug)]
pub enum SelectError {
    /// The root models folder cannot be listed.
    Folder { path: PathBuf, detail: String },
    /// No model has the name.
    Unknown {
        selector: Selector,
        unusable: Vec<Unusable>,
    },
    /// Only models of other tasks have the name.
    WrongTask { selector: Selector, task: Task },
    /// The name fits files of different contents.
    Ambiguous {
        selector: Selector,
        choices: Vec<(String, PathBuf)>,
    },
    /// No file with the name has the content asked for.
    OtherContent {
        selector: Selector,
        found: Vec<(String, PathBuf)>,
    },
    /// The file cannot be opened, went away or changed after it was listed.
    Changed { path: PathBuf, detail: String },
}

impl fmt::Display for SelectError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let files = |formatter: &mut fmt::Formatter<'_>, files: &[(String, PathBuf)]| {
            files
                .iter()
                .try_for_each(|(id, path)| write!(formatter, "\n  {id}（{}）", path.display()))
        };
        match self {
            Self::Folder { path, detail } => write!(
                formatter,
                "モデルのフォルダーを読めません: {}（{detail}）",
                path.display()
            ),
            Self::Unknown { selector, unusable } => {
                write!(
                    formatter,
                    "モデル {selector} が見つかりません。--list-models で一覧を確認してください。"
                )?;
                unusable.iter().try_for_each(|file| {
                    write!(
                        formatter,
                        "\n  使えないファイル: {}（{}）",
                        file.path.display(),
                        file.reason
                    )
                })
            }
            Self::WrongTask { selector, task } => write!(
                formatter,
                "{}モデルが必要ですが、{selector} は別の種類です",
                task.japanese()
            ),
            Self::Ambiguous { selector, choices } => {
                write!(
                    formatter,
                    "{selector} に当てはまるモデルが複数あります。次のどれかを指定してください。"
                )?;
                files(formatter, choices)
            }
            Self::OtherContent { selector, found } => {
                write!(
                    formatter,
                    "{selector} と SHA-256 が一致するモデルがありません。今あるのは次の内容です。"
                )?;
                files(formatter, found)
            }
            Self::Changed { path, detail } => write!(
                formatter,
                "選んだモデルを使えません: {}（{detail}）",
                path.display()
            ),
        }
    }
}

impl std::error::Error for SelectError {}

#[cfg(any(all(test, not(miri)), kani))]
mod promises {
    use super::*;

    pub(super) fn of_best_fit(models: [(Fit, bool); 3]) {
        let usable = |fit| models.contains(&(fit, true));
        match best_fit(&models) {
            Ok(fit) => {
                assert!(fit != Fit::No && usable(fit));
                assert!(fit == Fit::Whole || !usable(Fit::Whole));
            }
            Err(miss) => {
                assert!(!usable(Fit::Whole) && !usable(Fit::Short));
                let named = models.iter().any(|(fit, _)| *fit != Fit::No);
                assert!((miss == Miss::WrongTask) == named);
            }
        }
    }

    pub(super) fn of_one_content(wanted: Option<u8>, candidates: [Option<u8>; 3]) {
        match (one_content(wanted.as_ref(), &candidates), wanted) {
            (ContentChoice::Index(index), Some(wanted)) => {
                assert_eq!(candidates[index], Some(wanted));
            }
            (ContentChoice::Index(index), None) => {
                assert!(candidates[index].is_some());
                assert!(candidates.iter().all(|other| *other == candidates[index]));
            }
            (ContentChoice::Unreadable(index), Some(wanted)) => {
                assert!(candidates[index].is_none());
                assert!(!candidates.contains(&Some(wanted)));
            }
            (ContentChoice::Unreadable(index), None) => {
                assert!(candidates[index].is_none());
            }
            (ContentChoice::Conflict(conflict), Some(wanted)) => {
                assert_eq!(conflict, Conflict::Absent);
                assert!(candidates.iter().all(Option::is_some));
                assert!(!candidates.contains(&Some(wanted)));
            }
            (ContentChoice::Conflict(conflict), None) => {
                assert_eq!(conflict, Conflict::Several);
                assert!(candidates.iter().all(Option::is_some));
                assert!(candidates.iter().any(|other| *other != candidates[0]));
            }
        }
    }
}

#[cfg(kani)]
mod proofs {
    use super::*;

    fn any_model() -> (Fit, bool) {
        let fit = match kani::any::<u8>() % 3 {
            0 => Fit::No,
            1 => Fit::Short,
            _ => Fit::Whole,
        };
        (fit, kani::any())
    }

    #[kani::proof]
    #[kani::unwind(5)]
    fn a_chosen_model_does_the_task_and_has_the_closest_name() {
        promises::of_best_fit([any_model(), any_model(), any_model()]);
    }

    fn any_candidate() -> Option<u8> {
        match kani::any::<u8>() % 4 {
            0 => None,
            1 => Some(0),
            2 => Some(1),
            _ => Some(2),
        }
    }

    fn any_wanted() -> Option<u8> {
        match kani::any::<u8>() % 5 {
            0 => None,
            1 => Some(0),
            2 => Some(1),
            3 => Some(2),
            _ => Some(3),
        }
    }

    #[kani::proof]
    #[kani::unwind(5)]
    fn a_chosen_content_is_the_one_asked_for_or_the_only_one() {
        promises::of_one_content(
            any_wanted(),
            [any_candidate(), any_candidate(), any_candidate()],
        );
    }
}

#[cfg(all(test, not(miri)))]
#[path = "models_tests.rs"]
mod tests;
