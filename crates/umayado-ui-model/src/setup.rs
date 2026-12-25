//! The job that is not a session yet, and the names a job writes.

use std::num::NonZeroU32;
use std::path::{Path, PathBuf};

use crate::protocol::{JobPath, JobSpec, JournalPlace};
use crate::session::{Session, SessionId};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OutputNameError {
    Empty,
    TooLong,
    ReservedName,
    ForbiddenChar,
    TrailingDot,
}

impl OutputNameError {
    #[must_use]
    pub const fn japanese(&self) -> &'static str {
        match self {
            Self::Empty => "出力ファイル名を入力してください。",
            Self::TooLong => "出力ファイル名が長すぎます。",
            Self::ReservedName => {
                "出力ファイル名に \".\"や \"..\" 、予約された名前は使用できません。"
            }
            Self::ForbiddenChar => "ファイル名に扱えない文字が含まれています。",
            Self::TrailingDot => "ファイル名の末尾に . や空白は置けません。",
        }
    }
}

/// Leaves 5 UTF-16 code units for the `.rsm` and `.part` sidecar suffixes
/// within Windows' 255-unit file name component limit.
const MAX_OUTPUT_NAME_UTF16: usize = 250;

/// Joins a user-typed file name onto `dir` after checking it is a plain file
/// name that Windows and the worker can both open.
pub fn compose_output_path(dir: &Path, file_name: &str) -> Result<PathBuf, OutputNameError> {
    if file_name.chars().any(|ch| ch <= '\u{001F}') {
        return Err(OutputNameError::ForbiddenChar);
    }
    let trimmed = file_name.trim();
    if trimmed.is_empty() {
        return Err(OutputNameError::Empty);
    }
    if trimmed.encode_utf16().count() > MAX_OUTPUT_NAME_UTF16 {
        return Err(OutputNameError::TooLong);
    }
    if trimmed == "." || trimmed == ".." {
        return Err(OutputNameError::ReservedName);
    }
    if file_name.trim_end().len() != file_name.len() || trimmed.ends_with('.') {
        return Err(OutputNameError::TrailingDot);
    }
    if trimmed
        .chars()
        .any(|ch| matches!(ch, '/' | '\\' | '<' | '>' | ':' | '"' | '|' | '?' | '*'))
    {
        return Err(OutputNameError::ForbiddenChar);
    }
    if is_reserved_device_name(trimmed) {
        return Err(OutputNameError::ReservedName);
    }
    Ok(dir.join(trimmed))
}

/// Returns `wanted`, or the lowest free `wanted (n)` name from 2, without
/// changing its folder or extension. A name near the Windows length limit
/// loses characters from its stem, never the number.
#[must_use]
pub fn free_output_name(wanted: &Path, taken: impl Fn(&Path) -> bool) -> PathBuf {
    if !taken(wanted) {
        return wanted.to_path_buf();
    }
    let Some(file_name) = wanted.file_name().and_then(|name| name.to_str()) else {
        return wanted.to_path_buf();
    };
    let path = Path::new(file_name);
    let extension = path
        .extension()
        .and_then(|ext| ext.to_str())
        .map_or_else(String::new, |ext| format!(".{ext}"));
    let stem = path
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or(file_name);
    let base = without_number_suffix(stem);
    let mut number = 2_u64;
    loop {
        let suffix = format!(" ({number})");
        let budget = MAX_OUTPUT_NAME_UTF16
            .saturating_sub(suffix.encode_utf16().count() + extension.encode_utf16().count());
        let mut fitted = String::new();
        let mut used = 0_usize;
        for ch in base.chars() {
            let width = ch.len_utf16();
            if used + width > budget {
                break;
            }
            fitted.push(ch);
            used += width;
        }
        let candidate = wanted.with_file_name(format!("{fitted}{suffix}{extension}"));
        if !taken(&candidate) {
            return candidate;
        }
        number = number.saturating_add(1);
    }
}

/// Returns `wanted`, or `wanted (n)` with the lowest free number from 2.
#[must_use]
pub fn free_session_name(wanted: &str, taken: impl Fn(&str) -> bool) -> String {
    if !taken(wanted) {
        return wanted.to_owned();
    }
    let base = without_number_suffix(wanted);
    let mut number = 2_u64;
    loop {
        let candidate = format!("{base} ({number})");
        if !taken(&candidate) {
            return candidate;
        }
        number = number.saturating_add(1);
    }
}

fn without_number_suffix(stem: &str) -> &str {
    let Some(open) = stem.rfind(" (") else {
        return stem;
    };
    let Some(digits) = stem[open + 2..].strip_suffix(')') else {
        return stem;
    };
    if open == 0 || digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return stem;
    }
    let Ok(number) = digits.parse::<u64>() else {
        return stem;
    };
    if number >= 2 { &stem[..open] } else { stem }
}

fn is_reserved_device_name(name: &str) -> bool {
    let (stem, _) = name.split_once('.').unwrap_or((name, ""));
    let stem = stem.trim_end().to_ascii_uppercase();
    if matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL") {
        return true;
    }
    let Some(rest) = stem
        .strip_prefix("COM")
        .or_else(|| stem.strip_prefix("LPT"))
    else {
        return false;
    };
    matches!(
        rest,
        "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "\u{00B9}" | "\u{00B2}" | "\u{00B3}"
    )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Problem {
    ManyFiles,
    PathNotUnicode,
    NoInput,
    NoModels,
}

impl Problem {
    #[must_use]
    pub const fn japanese(self) -> &'static str {
        match self {
            Self::ManyFiles => "ファイルは 1 つずつ指定してください。",
            Self::PathNotUnicode => {
                "ファイル名が扱えない文字を含んでいます。名前を変えてからもう一度指定してください。"
            }
            Self::NoInput => "音声ファイルを指定してください。",
            Self::NoModels => "モデルを選んでください。",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ChosenPaths {
    input: JobPath,
    output: JobPath,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Draft {
    chosen: Option<ChosenPaths>,
    redo: Option<SessionId>,
    problem: Option<Problem>,
}

impl Draft {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn from_job(spec: &JobSpec, redo: Option<SessionId>) -> Self {
        Self {
            chosen: Some(ChosenPaths {
                input: spec.input.clone(),
                output: spec.output.clone(),
            }),
            redo,
            problem: None,
        }
    }

    pub fn choose(&mut self, path: PathBuf) -> bool {
        match JobPath::try_from(path) {
            Err(_) => {
                self.problem = Some(Problem::PathNotUnicode);
                false
            }
            Ok(input) => {
                let output = input.default_output();
                self.chosen = Some(ChosenPaths { input, output });
                self.problem = None;
                true
            }
        }
    }

    pub fn drop_files(&mut self, mut paths: Vec<PathBuf>) -> bool {
        match (paths.pop(), paths.is_empty()) {
            (None, _) => false,
            (Some(path), true) => self.choose(path),
            (Some(_), false) => {
                self.problem = Some(Problem::ManyFiles);
                false
            }
        }
    }

    pub fn set_output(&mut self, path: PathBuf) {
        let Some(chosen) = self.chosen.as_mut() else {
            return;
        };
        match JobPath::try_from(path) {
            Err(_) => self.problem = Some(Problem::PathNotUnicode),
            Ok(output) => {
                chosen.output = output;
                self.problem = self.problem.filter(|problem| {
                    !matches!(problem, Problem::PathNotUnicode | Problem::NoInput)
                });
            }
        }
    }

    #[must_use]
    pub fn input(&self) -> Option<&JobPath> {
        self.chosen.as_ref().map(|chosen| &chosen.input)
    }

    #[must_use]
    pub fn output(&self) -> Option<&JobPath> {
        self.chosen.as_ref().map(|chosen| &chosen.output)
    }

    #[must_use]
    pub fn problem(&self) -> Option<Problem> {
        self.problem
    }

    #[must_use]
    pub fn redo(&self) -> Option<&SessionId> {
        self.redo.as_ref()
    }

    pub fn set_redo(&mut self, redo: Option<SessionId>) {
        self.redo = redo;
    }

    pub fn dismiss(&mut self) {
        self.problem = None;
    }
}

#[must_use]
/// `threads` is for a session that has no count of its own: its journal, if
/// any, was made before counts were saved.
pub fn job_spec(session: &Session, journal: JobPath, threads: NonZeroU32) -> JobSpec {
    JobSpec {
        input: JobPath::from(session.recording.clone()),
        output: JobPath::from(session.output.clone()),
        models: session.models.clone(),
        threads: session.threads.unwrap_or(threads),
        journal: JournalPlace::Kept(journal),
    }
}

#[cfg(test)]
#[path = "setup_tests.rs"]
mod tests;
