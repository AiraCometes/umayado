use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::num::NonZeroU32;
use std::str::FromStr;

use umayado_core::SamplePos;
use umayado_core::speakers::single_line;

use crate::jobs::Failure;
use crate::projection::RowKey;
use crate::protocol::{JobPath, ModelChoice, ModelSelection, SkippedAudio};
use crate::settings::RunModels;
use crate::vocabulary::{Term, Vocabulary};

const HEX: &[u8; 16] = b"0123456789abcdef";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionIdError {
    Invalid,
    Random,
}

impl SessionIdError {
    #[must_use]
    pub const fn japanese(&self) -> &'static str {
        match self {
            Self::Invalid => "セッション ID の形式が正しくありません。",
            Self::Random => "セッション ID を作れませんでした。",
        }
    }
}

impl fmt::Display for SessionIdError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.japanese())
    }
}

impl std::error::Error for SessionIdError {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionNameError {
    Empty,
}

impl SessionNameError {
    #[must_use]
    pub const fn japanese(&self) -> &'static str {
        match self {
            Self::Empty => "セッション名を入力してください。",
        }
    }
}

impl fmt::Display for SessionNameError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.japanese())
    }
}

impl std::error::Error for SessionNameError {}

pub fn validate_session_name(name: &str) -> Result<String, SessionNameError> {
    let cleaned = single_line(name);
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        return Err(SessionNameError::Empty);
    }
    Ok(trimmed.to_owned())
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SessionId(String);

impl SessionId {
    pub fn parse(text: &str) -> Result<Self, SessionIdError> {
        if text.len() == 32
            && text
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        {
            return Ok(Self(text.to_owned()));
        }
        Err(SessionIdError::Invalid)
    }

    pub fn generate() -> Result<Self, SessionIdError> {
        let mut bytes = [0_u8; 16];
        getrandom::fill(&mut bytes).map_err(|_| SessionIdError::Random)?;
        let mut text = String::with_capacity(32);
        for byte in bytes {
            text.push(HEX[usize::from(byte >> 4)] as char);
            text.push(HEX[usize::from(byte & 0x0f)] as char);
        }
        Ok(Self(text))
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for SessionId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl FromStr for SessionId {
    type Err = SessionIdError;

    fn from_str(text: &str) -> Result<Self, SessionIdError> {
        Self::parse(text)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct LabelId(u64);

impl LabelId {
    #[must_use]
    pub const fn new(value: u64) -> Self {
        Self(value)
    }

    #[must_use]
    pub const fn value(self) -> u64 {
        self.0
    }
}

impl fmt::Display for LabelId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}", self.0)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LabelError {
    EmptyName,
    DuplicateName,
    SameLabel,
    UnknownLabel,
    LastLabel,
    OutOfRange,
    TooMany,
    Damaged,
}

impl LabelError {
    #[must_use]
    pub const fn japanese(&self) -> &'static str {
        match self {
            Self::EmptyName => "ラベル名を入力してください。",
            Self::DuplicateName => "同じ名前のラベルがあります。",
            Self::SameLabel => "引き継ぎ先に同じラベルは選べません。",
            Self::UnknownLabel => "ラベルが見つかりません。",
            Self::LastLabel => "最後のラベルは削除できません。",
            Self::OutOfRange => "ラベルの位置が正しくありません。",
            Self::TooMany => "ラベルが多すぎます。",
            Self::Damaged => "ラベルファイルの内容を読み取れません。",
        }
    }
}

impl fmt::Display for LabelError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.japanese())
    }
}

impl std::error::Error for LabelError {}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Label {
    pub id: LabelId,
    pub name: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Labels {
    entries: Vec<Label>,
    next_id: u64,
}

impl Default for Labels {
    fn default() -> Self {
        Self {
            entries: vec![
                Label {
                    id: LabelId::new(1),
                    name: "未着手".to_owned(),
                },
                Label {
                    id: LabelId::new(2),
                    name: "修正中".to_owned(),
                },
                Label {
                    id: LabelId::new(3),
                    name: "仕上げ済み".to_owned(),
                },
            ],
            next_id: 4,
        }
    }
}

impl Labels {
    #[must_use]
    pub fn rebuilt(ids: impl IntoIterator<Item = LabelId>) -> Self {
        let mut all: BTreeSet<u64> = ids.into_iter().map(LabelId::value).collect();
        all.extend([1, 2, 3]);
        let entries: Vec<Label> = all
            .into_iter()
            .map(|id| {
                let name = match id {
                    1 => "未着手".to_owned(),
                    2 => "修正中".to_owned(),
                    3 => "仕上げ済み".to_owned(),
                    _ => format!("ラベル {id}"),
                };
                Label {
                    id: LabelId::new(id),
                    name,
                }
            })
            .collect();
        let max_id = entries
            .iter()
            .map(|label| label.id.value())
            .max()
            .unwrap_or(0);
        Self {
            entries,
            next_id: max_id.saturating_add(1),
        }
    }

    #[must_use]
    pub fn entries(&self) -> &[Label] {
        &self.entries
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    #[must_use]
    pub const fn is_empty(&self) -> bool {
        false
    }

    #[must_use]
    pub fn first(&self) -> &Label {
        &self.entries[0]
    }

    #[must_use]
    pub fn get(&self, id: &LabelId) -> Option<&Label> {
        self.entries.iter().find(|label| label.id == *id)
    }

    #[must_use]
    pub fn contains(&self, id: &LabelId) -> bool {
        self.get(id).is_some()
    }

    #[must_use]
    pub fn resolve(&self, id: &LabelId) -> LabelId {
        if self.contains(id) {
            *id
        } else {
            self.first().id
        }
    }

    #[must_use]
    pub fn name_of(&self, id: &LabelId) -> &str {
        match self.get(id) {
            Some(label) => &label.name,
            None => &self.first().name,
        }
    }

    fn checked_name(&self, name: &str, own: Option<LabelId>) -> Result<String, LabelError> {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return Err(LabelError::EmptyName);
        }
        if self
            .entries
            .iter()
            .any(|label| label.name == trimmed && own != Some(label.id))
        {
            return Err(LabelError::DuplicateName);
        }
        Ok(trimmed.to_owned())
    }

    pub fn add(&mut self, name: &str) -> Result<LabelId, LabelError> {
        let name = self.checked_name(name, None)?;
        let max_id = self
            .entries
            .iter()
            .map(|label| label.id.value())
            .max()
            .unwrap_or(0);
        if self.next_id <= max_id {
            return Err(LabelError::TooMany);
        }
        let id = LabelId::new(self.next_id);
        self.next_id = self.next_id.saturating_add(1);
        self.entries.push(Label { id, name });
        Ok(id)
    }

    pub fn rename(&mut self, id: &LabelId, name: &str) -> Result<(), LabelError> {
        let name = self.checked_name(name, Some(*id))?;
        let Some(entry) = self.entries.iter_mut().find(|label| label.id == *id) else {
            return Err(LabelError::UnknownLabel);
        };
        entry.name = name;
        Ok(())
    }

    pub fn move_to(&mut self, id: &LabelId, to: usize) -> Result<(), LabelError> {
        if to >= self.entries.len() {
            return Err(LabelError::OutOfRange);
        }
        let Some(index) = self.entries.iter().position(|label| label.id == *id) else {
            return Err(LabelError::UnknownLabel);
        };
        if index == to {
            return Ok(());
        }
        let label = self.entries.remove(index);
        self.entries.insert(to, label);
        Ok(())
    }

    pub fn remove(&mut self, id: &LabelId, to: &LabelId) -> Result<(), LabelError> {
        let Some(index) = self.entries.iter().position(|label| label.id == *id) else {
            return Err(LabelError::UnknownLabel);
        };
        if self.entries.len() == 1 {
            return Err(LabelError::LastLabel);
        }
        if *id == *to {
            return Err(LabelError::SameLabel);
        }
        if !self.contains(to) {
            return Err(LabelError::UnknownLabel);
        }
        self.entries.remove(index);
        Ok(())
    }

    #[must_use]
    pub fn encode(&self) -> String {
        let mut body = String::new();
        push_line(&mut body, "version", "1");
        push_line(&mut body, "count", &self.entries.len().to_string());
        push_line(&mut body, "next_id", &self.next_id.to_string());
        for (index, label) in self.entries.iter().enumerate() {
            push_line(
                &mut body,
                &format!("label.{index}.id"),
                &label.id.value().to_string(),
            );
            push_line(
                &mut body,
                &format!("label.{index}.name"),
                &escape(&label.name),
            );
        }
        sign(body)
    }

    pub fn decode(text: &str) -> Result<Self, LabelError> {
        let (body, _) = split_signed(text).map_err(|()| LabelError::Damaged)?;
        let mut fields = parse_fields(body).map_err(|()| LabelError::Damaged)?;
        match take(&mut fields, "version").map_err(|_| LabelError::Damaged)? {
            "1" => {}
            _ => return Err(LabelError::Damaged),
        }
        let count = parse_usize(take(&mut fields, "count").map_err(|_| LabelError::Damaged)?)
            .ok_or(LabelError::Damaged)?;
        if count == 0 {
            return Err(LabelError::Damaged);
        }
        let next_id = parse_u64(take(&mut fields, "next_id").map_err(|_| LabelError::Damaged)?)
            .ok_or(LabelError::Damaged)?;
        let mut entries: Vec<Label> = Vec::new();
        let mut ids = BTreeSet::new();
        let mut names = BTreeSet::new();
        for index in 0..count {
            let id_text =
                take(&mut fields, &format!("label.{index}.id")).map_err(|_| LabelError::Damaged)?;
            let id_value = parse_u64(id_text).ok_or(LabelError::Damaged)?;
            let id = LabelId::new(id_value);
            if !ids.insert(id) {
                return Err(LabelError::Damaged);
            }
            let name_text = take(&mut fields, &format!("label.{index}.name"))
                .map_err(|_| LabelError::Damaged)?;
            let name = unescape(name_text).map_err(|()| LabelError::Damaged)?;
            if name.trim() != name || name.is_empty() || !names.insert(name.clone()) {
                return Err(LabelError::Damaged);
            }
            entries.push(Label { id, name });
        }
        let max_id = entries
            .iter()
            .map(|label| label.id.value())
            .max()
            .unwrap_or(0);
        if next_id <= max_id && !(max_id == u64::MAX && next_id == u64::MAX) {
            return Err(LabelError::Damaged);
        }
        Ok(Self { entries, next_id })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SessionStatus {
    Interrupted {
        reached: SamplePos,
        settled: SamplePos,
    },
    Failed {
        failure: Failure,
        reached: SamplePos,
        settled: SamplePos,
    },
    Done {
        lines: u64,
        length: SamplePos,
        skipped: Option<SkippedAudio>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Session {
    pub name: String,
    pub recording: String,
    pub output: String,
    pub models: ModelSelection,
    pub model_ids: RunModels,
    pub created: u64,
    pub edited: u64,
    pub length: Option<SamplePos>,
    pub label: LabelId,
    pub archived: bool,
    pub threads: Option<NonZeroU32>,
    pub unseen: bool,
    pub txt_sha256: Option<String>,
    pub txt_stale: bool,
    pub last_viewed_row: Option<RowKey>,
    pub last_top_row: Option<RowKey>,
    pub status: SessionStatus,
    /// The vocabulary frozen when this session was created; empty for older
    /// sessions and sessions created without terms.
    pub vocabulary: Vocabulary,
}

impl Session {
    #[must_use]
    pub fn new(
        recording: impl Into<String>,
        output: impl Into<String>,
        models: ModelSelection,
        model_ids: RunModels,
        label: LabelId,
        now_ms: u64,
    ) -> Self {
        Self::new_with_vocabulary(
            recording,
            output,
            models,
            model_ids,
            Vocabulary::new(),
            label,
            now_ms,
        )
    }

    #[must_use]
    pub fn new_with_vocabulary(
        recording: impl Into<String>,
        output: impl Into<String>,
        models: ModelSelection,
        model_ids: RunModels,
        vocabulary: Vocabulary,
        label: LabelId,
        now_ms: u64,
    ) -> Self {
        let recording = recording.into();
        let name = name_from_recording(&recording);
        Self {
            name,
            recording,
            output: output.into(),
            models,
            model_ids,
            created: now_ms,
            edited: now_ms,
            length: None,
            label,
            archived: false,
            threads: None,
            unseen: false,
            txt_sha256: None,
            txt_stale: false,
            last_viewed_row: None,
            last_top_row: None,
            status: SessionStatus::Interrupted {
                reached: SamplePos::ZERO,
                settled: SamplePos::ZERO,
            },
            vocabulary,
        }
    }

    #[must_use]
    pub fn encode(&self) -> String {
        let mut body = String::new();
        push_line(&mut body, "version", "1");
        push_line(&mut body, "name", &escape(&self.name));
        push_line(&mut body, "recording", &escape(&self.recording));
        push_line(&mut body, "output", &escape(&self.output));
        encode_choice(&mut body, "models.asr", &self.models.asr);
        encode_choice(&mut body, "models.vad", &self.models.vad);
        match &self.models.diarization {
            Some(choice) => encode_choice(&mut body, "models.diarization", choice),
            None => push_line(&mut body, "models.diarization.kind", "none"),
        }
        push_line(&mut body, "model.asr", &escape(&self.model_ids.asr));
        push_line(&mut body, "model.vad", &escape(&self.model_ids.vad));
        let (diarization_present, diarization_id) = match &self.model_ids.diarization {
            Some(id) => ("true", id.as_str()),
            None => ("false", ""),
        };
        push_line(&mut body, "model.diarization.present", diarization_present);
        push_line(&mut body, "model.diarization", &escape(diarization_id));
        push_line(&mut body, "created", &self.created.to_string());
        push_line(&mut body, "edited", &self.edited.to_string());
        let (length_present, length) = match self.length {
            Some(length) => ("true", length.index().to_string()),
            None => ("false", String::new()),
        };
        push_line(&mut body, "length.present", length_present);
        push_line(&mut body, "length", &length);
        push_line(&mut body, "label", &self.label.value().to_string());
        push_line(&mut body, "archived", bool_word(self.archived));
        if let Some(threads) = self.threads {
            push_line(&mut body, "threads", &threads.get().to_string());
        }
        push_line(&mut body, "unseen", bool_word(self.unseen));
        if let Some(sha256) = &self.txt_sha256 {
            push_line(&mut body, "txt.sha256", sha256);
        }
        if self.txt_stale {
            push_line(&mut body, "txt.stale", "true");
        }
        let (row_present, region, line) = match self.last_viewed_row {
            Some(row) => ("true", row.region.to_string(), row.line.to_string()),
            None => ("false", String::new(), String::new()),
        };
        push_line(&mut body, "last_row.present", row_present);
        push_line(&mut body, "last_row.region", &region);
        push_line(&mut body, "last_row.line", &line);
        let (top_present, top_region, top_line) = match self.last_top_row {
            Some(row) => ("true", row.region.to_string(), row.line.to_string()),
            None => ("false", String::new(), String::new()),
        };
        push_line(&mut body, "last_top.present", top_present);
        push_line(&mut body, "last_top.region", &top_region);
        push_line(&mut body, "last_top.line", &top_line);
        push_line(
            &mut body,
            "vocabulary.count",
            &self.vocabulary.len().to_string(),
        );
        for (index, term) in self.vocabulary.terms().iter().enumerate() {
            push_line(
                &mut body,
                &format!("vocabulary.{index}"),
                &escape(&term.encode_line()),
            );
        }
        match &self.status {
            SessionStatus::Interrupted { reached, settled } => {
                push_line(&mut body, "status", "interrupted");
                push_line(
                    &mut body,
                    "interrupted.reached",
                    &reached.index().to_string(),
                );
                push_line(
                    &mut body,
                    "interrupted.settled",
                    &settled.index().to_string(),
                );
            }
            SessionStatus::Failed {
                failure,
                reached,
                settled,
            } => {
                push_line(&mut body, "status", "failed");
                match failure {
                    Failure::Refused(reason) => {
                        push_line(&mut body, "failed.kind", "refused");
                        push_line(&mut body, "failed.reason", &escape(reason));
                    }
                    Failure::Crashed { code } => {
                        push_line(&mut body, "failed.kind", "crashed");
                        let (present, text) = match code {
                            Some(code) => ("true", code.to_string()),
                            None => ("false", String::new()),
                        };
                        push_line(&mut body, "failed.code.present", present);
                        push_line(&mut body, "failed.code", &text);
                    }
                }
                push_line(&mut body, "failed.reached", &reached.index().to_string());
                push_line(&mut body, "failed.settled", &settled.index().to_string());
            }
            SessionStatus::Done {
                lines,
                length,
                skipped,
            } => {
                push_line(&mut body, "status", "done");
                push_line(&mut body, "done.lines", &lines.to_string());
                push_line(&mut body, "done.length", &length.index().to_string());
                let (present, count, first_at) = match skipped {
                    Some(skipped) => (
                        "true",
                        skipped.count.to_string(),
                        skipped.first_at.index().to_string(),
                    ),
                    None => ("false", String::new(), String::new()),
                };
                push_line(&mut body, "done.skipped.present", present);
                if skipped.is_some() {
                    push_line(&mut body, "done.skipped.count", &count);
                    push_line(&mut body, "done.skipped.first_at", &first_at);
                }
            }
        }
        sign(body)
    }

    pub fn decode(text: &str) -> Result<Self, SessionError> {
        let (body, _) = split_signed(text).map_err(|()| SessionError::Damaged)?;
        let mut fields = parse_fields(body).map_err(|()| SessionError::Damaged)?;
        match take(&mut fields, "version")? {
            "1" => {}
            _ => return Err(SessionError::UnsupportedVersion),
        }
        let name = take_string(&mut fields, "name")?;
        let recording = take_string(&mut fields, "recording")?;
        let output = take_string(&mut fields, "output")?;
        let asr = decode_choice(&mut fields, "models.asr", false)?.ok_or(SessionError::Damaged)?;
        let vad = decode_choice(&mut fields, "models.vad", false)?.ok_or(SessionError::Damaged)?;
        let diarization = decode_choice(&mut fields, "models.diarization", true)?;
        let asr_id = take_string(&mut fields, "model.asr")?;
        let vad_id = take_string(&mut fields, "model.vad")?;
        let diarization_present = take_bool(&mut fields, "model.diarization.present")?;
        let diarization_value = take_string(&mut fields, "model.diarization")?;
        if !diarization_present && !diarization_value.is_empty() {
            return Err(SessionError::Damaged);
        }
        let diarization_id = if diarization_present {
            Some(diarization_value)
        } else {
            None
        };
        let created = take_number(&mut fields, "created")?;
        let edited = take_number(&mut fields, "edited")?;
        let length_present = take_bool(&mut fields, "length.present")?;
        let length_text = take(&mut fields, "length")?;
        let length = if length_present {
            Some(SamplePos::new(
                parse_u64(length_text).ok_or(SessionError::Damaged)?,
            ))
        } else {
            if !length_text.is_empty() {
                return Err(SessionError::Damaged);
            }
            None
        };
        let label = LabelId::new(take_number(&mut fields, "label")?);
        let archived = take_bool(&mut fields, "archived")?;
        let threads = match fields.remove("threads") {
            None => None,
            Some(text) => Some(
                parse_u64(text)
                    .and_then(|value| u32::try_from(value).ok())
                    .and_then(NonZeroU32::new)
                    .ok_or(SessionError::Damaged)?,
            ),
        };
        let unseen = match fields.remove("unseen") {
            None | Some("false") => false,
            Some("true") => true,
            Some(_) => return Err(SessionError::Damaged),
        };
        let txt_sha256 = match fields.remove("txt.sha256") {
            None => None,
            Some(sha256) if is_sha256_hex(sha256) => Some(sha256.to_owned()),
            Some(_) => return Err(SessionError::Damaged),
        };
        let txt_stale = match fields.remove("txt.stale") {
            None | Some("false") => false,
            Some("true") => true,
            Some(_) => return Err(SessionError::Damaged),
        };
        let row_present = take_bool(&mut fields, "last_row.present")?;
        let region_text = take(&mut fields, "last_row.region")?;
        let line_text = take(&mut fields, "last_row.line")?;
        let last_viewed_row = if row_present {
            Some(RowKey {
                region: parse_usize(region_text).ok_or(SessionError::Damaged)?,
                line: parse_usize(line_text).ok_or(SessionError::Damaged)?,
            })
        } else {
            if !region_text.is_empty() || !line_text.is_empty() {
                return Err(SessionError::Damaged);
            }
            None
        };
        let top_present = take_bool(&mut fields, "last_top.present")?;
        let top_region_text = take(&mut fields, "last_top.region")?;
        let top_line_text = take(&mut fields, "last_top.line")?;
        let last_top_row = if top_present {
            Some(RowKey {
                region: parse_usize(top_region_text).ok_or(SessionError::Damaged)?,
                line: parse_usize(top_line_text).ok_or(SessionError::Damaged)?,
            })
        } else {
            if !top_region_text.is_empty() || !top_line_text.is_empty() {
                return Err(SessionError::Damaged);
            }
            None
        };
        let vocabulary = match fields.remove("vocabulary.count") {
            None => Vocabulary::new(),
            Some(text) => {
                let count = parse_usize(text).ok_or(SessionError::Damaged)?;
                if count > crate::vocabulary::MAX_TERMS {
                    return Err(SessionError::Damaged);
                }
                let mut terms: Vec<Term> = Vec::with_capacity(count);
                for index in 0..count {
                    let line = take_string(&mut fields, &format!("vocabulary.{index}"))?;
                    terms.push(Term::parse(&line).map_err(|_| SessionError::Damaged)?);
                }
                Vocabulary::from_terms(terms).map_err(|_| SessionError::Damaged)?
            }
        };
        if fields.keys().any(|key| key.starts_with("vocabulary.")) {
            return Err(SessionError::Damaged);
        }
        let status = match take(&mut fields, "status")? {
            "interrupted" => SessionStatus::Interrupted {
                reached: SamplePos::new(take_number(&mut fields, "interrupted.reached")?),
                settled: SamplePos::new(take_number(&mut fields, "interrupted.settled")?),
            },
            "failed" => {
                let failure = match take(&mut fields, "failed.kind")? {
                    "refused" => Failure::Refused(take_string(&mut fields, "failed.reason")?),
                    "crashed" => {
                        let present = take_bool(&mut fields, "failed.code.present")?;
                        let code_text = take(&mut fields, "failed.code")?;
                        let code = if present {
                            Some(parse_i32(code_text).ok_or(SessionError::Damaged)?)
                        } else {
                            if !code_text.is_empty() {
                                return Err(SessionError::Damaged);
                            }
                            None
                        };
                        Failure::Crashed { code }
                    }
                    _ => return Err(SessionError::Damaged),
                };
                let reached = SamplePos::new(take_number(&mut fields, "failed.reached")?);
                let settled = SamplePos::new(take_number(&mut fields, "failed.settled")?);
                SessionStatus::Failed {
                    failure,
                    reached,
                    settled,
                }
            }
            "done" => {
                let lines = take_number(&mut fields, "done.lines")?;
                let length = SamplePos::new(take_number(&mut fields, "done.length")?);
                let skipped_present = take_bool(&mut fields, "done.skipped.present")?;
                let skipped = if skipped_present {
                    Some(SkippedAudio {
                        count: take_number(&mut fields, "done.skipped.count")?,
                        first_at: SamplePos::new(take_number(
                            &mut fields,
                            "done.skipped.first_at",
                        )?),
                    })
                } else {
                    None
                };
                SessionStatus::Done {
                    lines,
                    length,
                    skipped,
                }
            }
            _ => return Err(SessionError::Damaged),
        };
        Ok(Self {
            name,
            recording,
            output,
            models: ModelSelection {
                asr,
                vad,
                diarization,
            },
            model_ids: RunModels {
                asr: asr_id,
                vad: vad_id,
                diarization: diarization_id,
            },
            created,
            edited,
            length,
            label,
            archived,
            threads,
            unseen,
            txt_sha256,
            txt_stale,
            last_viewed_row,
            last_top_row,
            status,
            vocabulary,
        })
    }
}

#[must_use]
pub fn encode_queue(order: &[SessionId]) -> String {
    let mut body = String::new();
    push_line(&mut body, "version", "1");
    push_line(&mut body, "count", &order.len().to_string());
    for (index, id) in order.iter().enumerate() {
        push_line(&mut body, &format!("id.{index}"), id.as_str());
    }
    sign(body)
}

/// Reads the waiting order written by [`encode_queue`].
///
/// # Errors
///
/// Returns [`SessionError::Damaged`] for damaged text or repeated ids, and
/// [`SessionError::UnsupportedVersion`] for another format version.
pub fn decode_queue(text: &str) -> Result<Vec<SessionId>, SessionError> {
    let (body, _) = split_signed(text).map_err(|()| SessionError::Damaged)?;
    let mut fields = parse_fields(body).map_err(|()| SessionError::Damaged)?;
    match take(&mut fields, "version")? {
        "1" => {}
        _ => return Err(SessionError::UnsupportedVersion),
    }
    let count = parse_usize(take(&mut fields, "count")?).ok_or(SessionError::Damaged)?;
    let mut seen = BTreeSet::new();
    let mut order = Vec::new();
    for index in 0..count {
        let text = take(&mut fields, &format!("id.{index}"))?;
        let id = SessionId::parse(text).map_err(|_| SessionError::Damaged)?;
        if !seen.insert(id.clone()) {
            return Err(SessionError::Damaged);
        }
        order.push(id);
    }
    if fields.keys().any(|key| key.starts_with("id.")) {
        return Err(SessionError::Damaged);
    }
    Ok(order)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionError {
    Damaged,
    UnsupportedVersion,
}

impl SessionError {
    #[must_use]
    pub const fn japanese(&self) -> &'static str {
        match self {
            Self::Damaged => "セッションファイルの内容を読み取れません。",
            Self::UnsupportedVersion => "セッションファイルの形式に対応していません。",
        }
    }
}

impl fmt::Display for SessionError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.japanese())
    }
}

impl std::error::Error for SessionError {}

#[must_use]
pub fn name_from_recording(recording: &str) -> String {
    let file = recording.rsplit(['/', '\\']).next().unwrap_or(recording);
    match file.rfind('.') {
        Some(0) | None => file.to_owned(),
        Some(index) => file[..index].to_owned(),
    }
}

fn bool_word(value: bool) -> &'static str {
    if value { "true" } else { "false" }
}

fn is_sha256_hex(text: &str) -> bool {
    text.len() == 64
        && text
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn job_path_text(path: &JobPath) -> String {
    path.as_path().to_string_lossy().into_owned()
}

fn encode_choice(out: &mut String, prefix: &str, choice: &ModelChoice) {
    match choice {
        ModelChoice::File(path) => {
            push_line(out, &format!("{prefix}.kind"), "file");
            push_line(
                out,
                &format!("{prefix}.path"),
                &escape(&job_path_text(path)),
            );
        }
        ModelChoice::Managed { folder, selector } => {
            push_line(out, &format!("{prefix}.kind"), "managed");
            push_line(
                out,
                &format!("{prefix}.path"),
                &escape(&job_path_text(folder)),
            );
            push_line(out, &format!("{prefix}.selector"), &escape(selector));
        }
    }
}

fn decode_choice<'a>(
    fields: &mut BTreeMap<&'a str, &'a str>,
    prefix: &str,
    allow_none: bool,
) -> Result<Option<ModelChoice>, SessionError> {
    let kind_key = format!("{prefix}.kind");
    let kind = take(fields, &kind_key)?;
    if kind == "none" {
        return if allow_none {
            Ok(None)
        } else {
            Err(SessionError::Damaged)
        };
    }
    let path_key = format!("{prefix}.path");
    let path = JobPath::from(take_string(fields, &path_key)?);
    match kind {
        "file" => Ok(Some(ModelChoice::File(path))),
        "managed" => {
            let selector_key = format!("{prefix}.selector");
            let selector = take_string(fields, &selector_key)?;
            Ok(Some(ModelChoice::Managed {
                folder: path,
                selector,
            }))
        }
        _ => Err(SessionError::Damaged),
    }
}

fn push_line(out: &mut String, key: &str, value: &str) {
    out.push_str(key);
    out.push('=');
    out.push_str(value);
    out.push('\n');
}

fn escape(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        if ch == '%' || ch.is_control() {
            let mut buffer = [0_u8; 4];
            for byte in ch.encode_utf8(&mut buffer).as_bytes() {
                out.push('%');
                out.push(HEX[usize::from(byte >> 4)] as char);
                out.push(HEX[usize::from(byte & 0x0f)] as char);
            }
        } else {
            out.push(ch);
        }
    }
    out
}

fn unescape(value: &str) -> Result<String, ()> {
    let mut bytes = value.as_bytes().iter().copied();
    let mut out = Vec::with_capacity(value.len());
    while let Some(byte) = bytes.next() {
        if byte == b'%' {
            let high = bytes.next().and_then(hex_value).ok_or(())?;
            let low = bytes.next().and_then(hex_value).ok_or(())?;
            out.push((high << 4) + low);
        } else {
            out.push(byte);
        }
    }
    String::from_utf8(out).map_err(|_| ())
}

fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn checksum_hex(body: &str) -> String {
    let mut low: u64 = 0xcbf2_9ce4_8422_2325;
    let mut high: u64 = 0x8422_2325_cbf2_9ce4;
    for byte in body.bytes() {
        low ^= u64::from(byte);
        low = low.wrapping_mul(0x0000_0100_0000_01b3);
        high ^= u64::from(byte).rotate_left(1);
        high = high.wrapping_mul(0x0000_0100_0000_01b3);
    }
    let mut out = String::with_capacity(32);
    for value in [low, high] {
        for shift in (0..16).rev() {
            out.push(HEX[((value >> (shift * 4)) & 0x0f) as usize] as char);
        }
    }
    out
}

fn sign(body: String) -> String {
    let checksum = checksum_hex(&body);
    let mut out = body;
    out.push_str("checksum=");
    out.push_str(&checksum);
    out.push('\n');
    out
}

fn split_signed(text: &str) -> Result<(&str, &str), ()> {
    let end = text.strip_suffix('\n').map_or(text.len(), str::len);
    let content = &text[..end];
    let split = content.rfind('\n').ok_or(())?;
    let checksum_line = &content[split + 1..];
    let checksum = checksum_line.strip_prefix("checksum=").ok_or(())?;
    let body = &text[..=split];
    if checksum_hex(body) != checksum {
        return Err(());
    }
    Ok((body, checksum))
}

fn parse_fields(body: &str) -> Result<BTreeMap<&str, &str>, ()> {
    let body = body.strip_suffix('\n').ok_or(())?;
    if body.is_empty() {
        return Err(());
    }
    let mut fields = BTreeMap::new();
    for line in body.split('\n') {
        if line.is_empty() {
            return Err(());
        }
        let (key, value) = line.split_once('=').ok_or(())?;
        if key.is_empty() || fields.insert(key, value).is_some() {
            return Err(());
        }
    }
    Ok(fields)
}

fn parse_u64(text: &str) -> Option<u64> {
    if !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

fn parse_i32(text: &str) -> Option<i32> {
    let (negative, digits) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text),
    };
    if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let value: i64 = digits.parse().ok()?;
    let signed = if negative { -value } else { value };
    i32::try_from(signed).ok()
}

fn parse_usize(text: &str) -> Option<usize> {
    let value = parse_u64(text)?;
    usize::try_from(value).ok()
}

fn take<'a>(fields: &mut BTreeMap<&'a str, &'a str>, key: &str) -> Result<&'a str, SessionError> {
    fields.remove(key).ok_or(SessionError::Damaged)
}

fn take_string<'a>(
    fields: &mut BTreeMap<&'a str, &'a str>,
    key: &str,
) -> Result<String, SessionError> {
    unescape(take(fields, key)?).map_err(|()| SessionError::Damaged)
}

fn take_number<'a>(
    fields: &mut BTreeMap<&'a str, &'a str>,
    key: &str,
) -> Result<u64, SessionError> {
    parse_u64(take(fields, key)?).ok_or(SessionError::Damaged)
}

fn take_bool<'a>(fields: &mut BTreeMap<&'a str, &'a str>, key: &str) -> Result<bool, SessionError> {
    match take(fields, key)? {
        "true" => Ok(true),
        "false" => Ok(false),
        _ => Err(SessionError::Damaged),
    }
}

#[cfg(test)]
#[path = "session_tests.rs"]
mod tests;
