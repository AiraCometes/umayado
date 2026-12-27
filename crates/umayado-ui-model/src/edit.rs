//! Edits to a transcript, their history, and the transcript they produce.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::num::NonZeroUsize;

use umayado_core::speakers::{Token, single_line};
use umayado_core::{SamplePos, Span};

use crate::projection::{RowKey, RowSpeaker, TranscriptProjection, said_until_in};

const HEX: &[u8; 16] = b"0123456789abcdef";

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct InsertedRowId(u64);

impl InsertedRowId {
    #[must_use]
    pub const fn new(value: u64) -> Self {
        Self(value)
    }

    #[must_use]
    pub const fn value(self) -> u64 {
        self.0
    }
}

impl fmt::Display for InsertedRowId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}", self.0)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum RowId {
    Recognised(RowKey),
    Inserted(InsertedRowId),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum InsertAnchor {
    Start,
    AfterRow(RowId),
    AfterRegion(usize),
}

impl From<Option<RowId>> for InsertAnchor {
    fn from(after: Option<RowId>) -> Self {
        match after {
            Some(row) => Self::AfterRow(row),
            None => Self::Start,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SpeakerId(NonZeroUsize);

impl SpeakerId {
    #[must_use]
    pub fn new(value: usize) -> Option<Self> {
        NonZeroUsize::new(value).map(Self)
    }

    #[must_use]
    pub const fn value(self) -> usize {
        self.0.get()
    }

    #[must_use]
    pub fn default_name(self) -> String {
        format!("話者{}", self.0)
    }
}

impl fmt::Display for SpeakerId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}", self.0)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum SpeakerChoice {
    Plain,
    Single(SpeakerId),
    Unknown,
}

impl From<SpeakerChoice> for RowSpeaker {
    fn from(choice: SpeakerChoice) -> Self {
        match choice {
            SpeakerChoice::Plain => Self::Plain,
            SpeakerChoice::Single(speaker) => Self::Single(speaker.value()),
            SpeakerChoice::Unknown => Self::Unknown,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EditOp {
    SetRowText {
        row: RowId,
        text: String,
    },
    SetRowSpeaker {
        row: RowId,
        speaker: SpeakerChoice,
    },
    SetRowSpan {
        row: RowId,
        span: Span,
    },
    RenameSpeaker {
        speaker: SpeakerId,
        name: Option<String>,
    },
    DeleteRow {
        row: RowId,
    },
    SetRegionText {
        region: usize,
        text: String,
    },
    DeleteRegion {
        region: usize,
    },
    InsertRow {
        id: InsertedRowId,
        after: InsertAnchor,
        span: Span,
        speaker: SpeakerChoice,
        text: String,
    },
    InsertRowWithSpeaker {
        id: InsertedRowId,
        after: InsertAnchor,
        span: Span,
        speaker: SpeakerId,
        speaker_name: String,
        text: String,
    },
    CreateSpeakerForRow {
        row: RowId,
        speaker: SpeakerId,
        name: String,
    },
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EditHistory {
    ops: Vec<EditOp>,
    cursor: usize,
}

impl EditHistory {
    #[must_use]
    pub fn new() -> Self {
        Self {
            ops: Vec::new(),
            cursor: 0,
        }
    }

    #[must_use]
    pub fn ops(&self) -> &[EditOp] {
        &self.ops
    }

    #[must_use]
    pub fn cursor(&self) -> usize {
        self.cursor
    }

    #[must_use]
    pub fn active_ops(&self) -> &[EditOp] {
        &self.ops[..self.cursor]
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.ops.is_empty()
    }

    pub fn push(&mut self, op: EditOp) {
        self.ops.truncate(self.cursor);
        self.ops.push(op);
        self.cursor = self.ops.len();
    }

    #[must_use]
    pub fn can_undo(&self) -> bool {
        self.cursor > 0
    }

    #[must_use]
    pub fn can_redo(&self) -> bool {
        self.cursor < self.ops.len()
    }

    pub fn undo(&mut self) -> bool {
        if self.cursor == 0 {
            return false;
        }
        self.cursor -= 1;
        true
    }

    pub fn redo(&mut self) -> bool {
        if self.cursor >= self.ops.len() {
            return false;
        }
        self.cursor += 1;
        true
    }

    #[must_use]
    pub fn next_inserted_row_id(&self) -> InsertedRowId {
        let highest = self
            .ops
            .iter()
            .filter_map(|op| match op {
                EditOp::InsertRow { id, .. } | EditOp::InsertRowWithSpeaker { id, .. } => {
                    Some(id.value())
                }
                _ => None,
            })
            .max()
            .unwrap_or(0);
        InsertedRowId::new(highest.saturating_add(1))
    }

    #[must_use]
    pub fn max_speaker_id(&self) -> Option<SpeakerId> {
        let mut highest: Option<usize> = None;
        let mut consider = |speaker: SpeakerId| {
            let value = speaker.value();
            highest = Some(highest.map_or(value, |current| current.max(value)));
        };
        for op in &self.ops {
            match op {
                EditOp::SetRowSpeaker {
                    speaker: SpeakerChoice::Single(speaker),
                    ..
                }
                | EditOp::InsertRow {
                    speaker: SpeakerChoice::Single(speaker),
                    ..
                } => consider(*speaker),
                EditOp::RenameSpeaker { speaker, .. }
                | EditOp::CreateSpeakerForRow { speaker, .. }
                | EditOp::InsertRowWithSpeaker { speaker, .. } => consider(*speaker),
                _ => {}
            }
        }
        highest.and_then(SpeakerId::new)
    }

    #[must_use]
    pub fn encode(&self) -> String {
        let mut out = String::new();
        out.push_str("version=1\n");
        out.push_str(&encode_cursor(self.cursor));
        out.push('\n');
        for op in &self.ops {
            out.push_str(&encode_record(op));
            out.push('\n');
        }
        out
    }

    pub fn decode_strict(text: &str) -> Result<Self, EditsDecodeError> {
        let decoded = Self::decode_lenient(text)?;
        if decoded.damaged_lines > 0 || decoded.cursor_damaged {
            return Err(EditsDecodeError::Damaged);
        }
        Ok(decoded.history)
    }

    pub fn decode_lenient(text: &str) -> Result<EditsDecode, EditsDecodeError> {
        if text.is_empty() {
            return Ok(EditsDecode {
                history: Self::new(),
                damaged_lines: 0,
                cursor_damaged: false,
            });
        }
        let mut lines = text.lines().filter(|line| !line.is_empty());
        let header = lines.next().ok_or(EditsDecodeError::Damaged)?;
        if header != "version=1" {
            if header.starts_with("version=") {
                return Err(EditsDecodeError::UnsupportedVersion);
            }
            return Err(EditsDecodeError::Damaged);
        }

        let mut damaged_lines = 0_usize;
        let mut cursor_damaged = false;
        let mut cursor_value: Option<usize> = None;
        let mut lines = lines.peekable();
        let has_cursor_line = lines.peek().is_some_and(|line| line.starts_with("cursor="));
        if has_cursor_line {
            if let Some(line) = lines.next() {
                match parse_cursor_line(line) {
                    Some(value) => cursor_value = Some(value),
                    None => cursor_damaged = true,
                }
            }
        } else {
            cursor_damaged = true;
        }

        let mut ops = Vec::new();
        let mut total_raw = 0_usize;
        let mut active_before_cursor = 0_usize;
        for line in lines {
            let raw_index = total_raw;
            total_raw += 1;
            match parse_record_line(line) {
                Some(op) => {
                    if cursor_value.is_some_and(|raw_cursor| raw_index < raw_cursor) {
                        active_before_cursor += 1;
                    }
                    ops.push(op);
                }
                None => damaged_lines += 1,
            }
        }

        let cursor = match cursor_value {
            Some(raw_cursor) => {
                if raw_cursor > total_raw {
                    cursor_damaged = true;
                }
                active_before_cursor.min(ops.len())
            }
            None => {
                cursor_damaged = true;
                ops.len()
            }
        };
        Ok(EditsDecode {
            history: Self { ops, cursor },
            damaged_lines,
            cursor_damaged,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EditsDecode {
    pub history: EditHistory,
    pub damaged_lines: usize,
    pub cursor_damaged: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EditsDecodeError {
    UnsupportedVersion,
    Damaged,
}

impl EditsDecodeError {
    #[must_use]
    pub const fn japanese(&self) -> &'static str {
        match self {
            Self::UnsupportedVersion => "編集履歴ファイルの形式に対応していません。",
            Self::Damaged => "編集履歴ファイルの内容を読み取れません。",
        }
    }
}

impl fmt::Display for EditsDecodeError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.japanese())
    }
}

impl std::error::Error for EditsDecodeError {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpeakerNameError {
    Empty,
}

impl SpeakerNameError {
    #[must_use]
    pub const fn japanese(&self) -> &'static str {
        match self {
            Self::Empty => "話者名を入力してください。",
        }
    }
}

impl fmt::Display for SpeakerNameError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.japanese())
    }
}

impl std::error::Error for SpeakerNameError {}

pub fn validate_speaker_name(name: &str) -> Result<String, SpeakerNameError> {
    let cleaned = single_line(name);
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        return Err(SpeakerNameError::Empty);
    }
    Ok(trimmed.to_owned())
}

#[must_use]
pub fn sanitize_row_text(text: &str) -> String {
    single_line(text)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RowTextError {
    Empty,
}

impl RowTextError {
    #[must_use]
    pub const fn japanese(&self) -> &'static str {
        match self {
            Self::Empty => "本文を入力してください。",
        }
    }
}

impl fmt::Display for RowTextError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.japanese())
    }
}

impl std::error::Error for RowTextError {}

pub fn validate_inserted_text(text: &str) -> Result<String, RowTextError> {
    let cleaned = single_line(text);
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        return Err(RowTextError::Empty);
    }
    Ok(trimmed.to_owned())
}

pub const INSERT_REACTION_LAG_SECONDS: u64 = 2;
pub const INSERT_DEFAULT_DURATION_SECONDS: u64 = 3;
pub const INSERT_PLAYBACK_NEAR_MARGIN_SECONDS: u64 = 10;

fn span_from_bounds(start: SamplePos, end: SamplePos) -> Span {
    Span::new(start, end).unwrap_or_else(|| unreachable!("span bounds were clamped in order"))
}

#[must_use]
pub fn estimate_inserted_span(
    prev: Option<Span>,
    next: Option<Span>,
    playback_at: Option<SamplePos>,
    audio_length: Option<SamplePos>,
) -> Span {
    let lag = INSERT_REACTION_LAG_SECONDS * u64::from(umayado_core::RATE);
    let default_dur = INSERT_DEFAULT_DURATION_SECONDS * u64::from(umayado_core::RATE);
    let near_margin = INSERT_PLAYBACK_NEAR_MARGIN_SECONDS * u64::from(umayado_core::RATE);
    let playback_is_near = playback_at.is_some_and(|at| {
        let after_prev = prev.is_none_or(|span| at >= span.start());
        let before_next =
            next.is_none_or(|span| at.index() <= span.end().index().saturating_add(near_margin));
        after_prev && before_next
    });
    let raw_start = match (playback_is_near, playback_at) {
        (true, Some(at)) => {
            let candidate = SamplePos::new(at.index().saturating_sub(lag));
            match (prev, next) {
                (Some(prev), Some(next)) if prev.start() <= next.start() => {
                    candidate.max(prev.start()).min(next.start())
                }
                (Some(prev), _) => candidate.max(prev.start()),
                (None, Some(next)) => candidate.min(next.start()),
                (None, None) => candidate,
            }
        }
        _ => match (prev, next) {
            (Some(prev), Some(next)) => prev.end().min(next.start()),
            (Some(prev), None) => prev.end(),
            (None, Some(next)) => SamplePos::new(next.start().index().saturating_sub(default_dur)),
            (None, None) => SamplePos::ZERO,
        },
    };
    let mut start = raw_start;
    if let Some(len) = audio_length {
        start = start.min(len);
    }
    let mut end = SamplePos::new(start.index().saturating_add(default_dur));
    if let Some(next) = next
        && next.start() > start
    {
        end = end.min(next.start());
    }
    if let Some(len) = audio_length {
        end = end.min(len);
    }
    end = end.max(start);
    span_from_bounds(start, end)
}

#[must_use]
pub fn shifted_row_span(span: Span, new_start: SamplePos, audio_length: Option<SamplePos>) -> Span {
    let mut start = new_start;
    if let Some(len) = audio_length {
        start = start.min(len);
    }
    let default_dur = INSERT_DEFAULT_DURATION_SECONDS * u64::from(umayado_core::RATE);
    let duration = match span.end().since(span.start()) {
        0 => default_dur,
        duration => duration,
    };
    let mut end = SamplePos::new(start.index().saturating_add(duration));
    if let Some(len) = audio_length {
        end = end.min(len);
    }
    end = end.max(start);
    span_from_bounds(start, end)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TimestampError {
    Empty,
    InvalidFormat,
    OutOfRange,
}

impl TimestampError {
    #[must_use]
    pub const fn japanese(&self) -> &'static str {
        match self {
            Self::Empty => "時刻を入力してください。",
            Self::InvalidFormat => "時刻は 分:秒 または 時:分:秒 で入力してください。",
            Self::OutOfRange => "音声の長さを超えています。",
        }
    }
}

impl fmt::Display for TimestampError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.japanese())
    }
}

impl std::error::Error for TimestampError {}

#[must_use]
pub fn format_timestamp_input(pos: SamplePos) -> String {
    let total_secs = pos.index() / u64::from(umayado_core::RATE);
    let hours = total_secs / 3600;
    let minutes = (total_secs % 3600) / 60;
    let secs = total_secs % 60;
    if hours > 0 {
        format!("{hours}:{minutes:02}:{secs:02}")
    } else {
        format!("{minutes:02}:{secs:02}")
    }
}

fn parse_timestamp_component(text: &str) -> Result<u64, TimestampError> {
    if text.is_empty() || !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(TimestampError::InvalidFormat);
    }
    text.parse::<u64>()
        .map_err(|_| TimestampError::InvalidFormat)
}

pub fn parse_timestamp_input(
    text: &str,
    audio_length: Option<SamplePos>,
) -> Result<SamplePos, TimestampError> {
    let normalized: String = text
        .trim()
        .chars()
        .map(|ch| match ch {
            '０'..='９' => {
                let offset = (ch as u32).saturating_sub('０' as u32);
                char::from_u32(u32::from(b'0') + offset).unwrap_or(ch)
            }
            '：' => ':',
            other => other,
        })
        .collect();
    if normalized.is_empty() {
        return Err(TimestampError::Empty);
    }
    let parts: Vec<&str> = normalized.split(':').collect();
    let total_secs = match parts.as_slice() {
        [minutes, secs] => {
            let minutes = parse_timestamp_component(minutes)?;
            let secs = parse_timestamp_component(secs)?;
            if secs >= 60 {
                return Err(TimestampError::InvalidFormat);
            }
            minutes
                .checked_mul(60)
                .and_then(|total| total.checked_add(secs))
                .ok_or(TimestampError::InvalidFormat)?
        }
        [hours, minutes, secs] => {
            let hours = parse_timestamp_component(hours)?;
            let minutes = parse_timestamp_component(minutes)?;
            let secs = parse_timestamp_component(secs)?;
            if minutes >= 60 || secs >= 60 {
                return Err(TimestampError::InvalidFormat);
            }
            hours
                .checked_mul(3600)
                .and_then(|total| {
                    minutes
                        .checked_mul(60)
                        .and_then(|minute_secs| total.checked_add(minute_secs))
                })
                .and_then(|total| total.checked_add(secs))
                .ok_or(TimestampError::InvalidFormat)?
        }
        _ => return Err(TimestampError::InvalidFormat),
    };
    let samples = total_secs
        .checked_mul(u64::from(umayado_core::RATE))
        .ok_or(TimestampError::InvalidFormat)?;
    let pos = SamplePos::new(samples);
    if let Some(len) = audio_length
        && pos > len
    {
        return Err(TimestampError::OutOfRange);
    }
    Ok(pos)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EditedRow {
    pub id: RowId,
    pub ordinal_index: usize,
    pub span: Span,
    pub speaker: RowSpeaker,
    pub text: String,
    pub tokens: Vec<Token>,
    pub provisional: bool,
}

impl EditedRow {
    #[must_use]
    pub fn said_until(&self, at: SamplePos) -> usize {
        said_until_in(&self.text, &self.tokens, at)
    }
}

#[must_use]
pub fn insert_anchor_for_playback(
    rows: &[EditedRow],
    selected: Option<RowId>,
    heard: Option<RowId>,
    playback_at: Option<SamplePos>,
) -> Option<RowId> {
    let exists = |id: RowId| rows.iter().any(|row| row.id == id);
    if let Some(at) = playback_at {
        if let Some(id) = heard
            && exists(id)
        {
            return Some(id);
        }
        let lag = INSERT_REACTION_LAG_SECONDS * u64::from(umayado_core::RATE);
        let target = SamplePos::new(at.index().saturating_sub(lag));
        return rows
            .iter()
            .rev()
            .find(|row| row.span.start() <= target)
            .map(|row| row.id);
    }
    if let Some(id) = selected
        && exists(id)
    {
        return Some(id);
    }
    rows.last().map(|row| row.id)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SpeakerInfo {
    pub id: SpeakerId,
    pub name: String,
    pub row_count: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EditedTranscript {
    rows: Vec<EditedRow>,
    speaker_names: BTreeMap<SpeakerId, String>,
    known_speakers: Vec<SpeakerInfo>,
    history_max_speaker: Option<SpeakerId>,
}

impl EditedTranscript {
    #[must_use]
    pub fn build(projection: &TranscriptProjection, history: &EditHistory) -> Self {
        let mut rows: Vec<EditedRow> = projection
            .rows()
            .iter()
            .map(|row| EditedRow {
                id: RowId::Recognised(row.id),
                ordinal_index: row.ordinal_index,
                span: row.span,
                speaker: row.speaker.clone(),
                text: row.text.clone(),
                tokens: row.tokens.clone(),
                provisional: row.provisional,
            })
            .collect();
        let mut speaker_names: BTreeMap<SpeakerId, String> = BTreeMap::new();

        for op in history.active_ops() {
            match op {
                EditOp::SetRowText { row, text } => {
                    if let Some(entry) = rows.iter_mut().find(|entry| entry.id == *row) {
                        entry.text = sanitize_row_text(text);
                        entry.tokens.clear();
                    }
                }
                EditOp::SetRowSpeaker { row, speaker } => {
                    if let Some(entry) = rows.iter_mut().find(|entry| entry.id == *row) {
                        entry.speaker = (*speaker).into();
                        entry.provisional = false;
                    }
                }
                EditOp::SetRowSpan { row, span } => {
                    if let Some(entry) = rows.iter_mut().find(|entry| entry.id == *row) {
                        entry.span = *span;
                        entry.tokens.clear();
                    }
                }
                EditOp::RenameSpeaker { speaker, name } => match name {
                    Some(name) => {
                        speaker_names.insert(*speaker, single_line(name).trim().to_owned());
                    }
                    None => {
                        speaker_names.remove(speaker);
                    }
                },
                EditOp::DeleteRow { row } => {
                    rows.retain(|entry| entry.id != *row);
                }
                EditOp::SetRegionText { region, text } => {
                    let mut first_index: Option<usize> = None;
                    let mut combined_span: Option<Span> = None;
                    for (index, entry) in rows.iter().enumerate() {
                        if matches!(entry.id, RowId::Recognised(key) if key.region == *region) {
                            if first_index.is_none() {
                                first_index = Some(index);
                            }
                            combined_span = Some(
                                combined_span.map_or(entry.span, |span| span.hull(entry.span)),
                            );
                        }
                    }
                    if let (Some(first_index), Some(span)) = (first_index, combined_span) {
                        let kept_id = RowId::Recognised(RowKey {
                            region: *region,
                            line: 0,
                        });
                        if let Some(entry) = rows.get_mut(first_index) {
                            entry.id = kept_id;
                            entry.span = span;
                            entry.text = sanitize_row_text(text);
                            entry.tokens.clear();
                        }
                        let mut seen = false;
                        rows.retain(|entry| {
                            if matches!(entry.id, RowId::Recognised(key) if key.region == *region) {
                                if seen {
                                    return false;
                                }
                                seen = true;
                            }
                            true
                        });
                    }
                }
                EditOp::DeleteRegion { region } => {
                    rows.retain(|entry| {
                        !matches!(entry.id, RowId::Recognised(key) if key.region == *region)
                    });
                }
                EditOp::InsertRow {
                    id,
                    after,
                    span,
                    speaker,
                    text,
                } => {
                    let row_id = RowId::Inserted(*id);
                    let inserted = EditedRow {
                        id: row_id,
                        ordinal_index: 0,
                        span: *span,
                        speaker: (*speaker).into(),
                        text: sanitize_row_text(text),
                        tokens: Vec::new(),
                        provisional: false,
                    };
                    insert_edited_row(&mut rows, inserted, *after);
                }
                EditOp::InsertRowWithSpeaker {
                    id,
                    after,
                    span,
                    speaker,
                    speaker_name,
                    text,
                } => {
                    speaker_names.insert(*speaker, single_line(speaker_name).trim().to_owned());
                    let row_id = RowId::Inserted(*id);
                    let inserted = EditedRow {
                        id: row_id,
                        ordinal_index: 0,
                        span: *span,
                        speaker: RowSpeaker::Single(speaker.value()),
                        text: sanitize_row_text(text),
                        tokens: Vec::new(),
                        provisional: false,
                    };
                    insert_edited_row(&mut rows, inserted, *after);
                }
                EditOp::CreateSpeakerForRow { row, speaker, name } => {
                    speaker_names.insert(*speaker, single_line(name).trim().to_owned());
                    if let Some(entry) = rows.iter_mut().find(|entry| entry.id == *row) {
                        entry.speaker = RowSpeaker::Single(speaker.value());
                        entry.provisional = false;
                    }
                }
            }
        }
        for (index, row) in rows.iter_mut().enumerate() {
            row.ordinal_index = index;
        }

        let mut known: BTreeSet<SpeakerId> = BTreeSet::new();
        for row in &rows {
            add_speaker_ids(&row.speaker, &mut known);
        }
        for row in projection.rows() {
            add_speaker_ids(&row.speaker, &mut known);
        }
        known.extend(speaker_names.keys().copied());
        let known_speakers = known
            .into_iter()
            .map(|id| {
                let name = speaker_names
                    .get(&id)
                    .cloned()
                    .unwrap_or_else(|| id.default_name());
                let row_count = rows
                    .iter()
                    .filter(|row| row_has_speaker(&row.speaker, id))
                    .count();
                SpeakerInfo {
                    id,
                    name,
                    row_count,
                }
            })
            .collect();

        Self {
            rows,
            speaker_names,
            known_speakers,
            history_max_speaker: history.max_speaker_id(),
        }
    }

    #[must_use]
    pub fn rows(&self) -> &[EditedRow] {
        &self.rows
    }

    #[must_use]
    pub fn row(&self, id: RowId) -> Option<&EditedRow> {
        self.rows.iter().find(|row| row.id == id)
    }

    #[must_use]
    pub fn speaker_name(&self, id: SpeakerId) -> String {
        self.speaker_names
            .get(&id)
            .cloned()
            .unwrap_or_else(|| id.default_name())
    }

    #[must_use]
    pub fn format_speaker(&self, speaker: &RowSpeaker) -> String {
        match speaker {
            RowSpeaker::Plain => String::new(),
            RowSpeaker::Pending => "判定中".to_owned(),
            RowSpeaker::Unknown => "不明".to_owned(),
            RowSpeaker::Single(number) => self.number_name(*number),
            RowSpeaker::Overlap(numbers) => {
                let names: Vec<String> = numbers
                    .iter()
                    .map(|number| self.number_name(*number))
                    .collect();
                format!("重複: {}", names.join(", "))
            }
        }
    }

    fn number_name(&self, number: usize) -> String {
        match SpeakerId::new(number) {
            Some(id) => self.speaker_name(id),
            None => format!("話者{number}"),
        }
    }

    #[must_use]
    pub fn known_speakers(&self) -> &[SpeakerInfo] {
        &self.known_speakers
    }

    #[must_use]
    pub fn next_speaker_id(&self) -> SpeakerId {
        let known_max = self
            .known_speakers
            .iter()
            .map(|info| info.id.value())
            .max()
            .unwrap_or(0);
        let history_max = self.history_max_speaker.map_or(0, SpeakerId::value);
        let next = known_max.max(history_max).saturating_add(1);
        match SpeakerId::new(next) {
            Some(id) => id,
            None => SpeakerId(NonZeroUsize::MIN),
        }
    }

    #[must_use]
    pub fn render_txt(&self) -> String {
        let mut txt = String::new();
        for row in &self.rows {
            if !matches!(&row.speaker, RowSpeaker::Plain) {
                txt.push('[');
                txt.push_str(&self.format_speaker(&row.speaker));
                txt.push_str("] ");
            }
            txt.push_str(&row.text);
            txt.push('\n');
        }
        txt
    }

    #[must_use]
    pub fn has_active_edits(&self, history: &EditHistory) -> bool {
        !history.active_ops().is_empty()
    }
}

fn resolve_insert_position(rows: &[EditedRow], after: InsertAnchor) -> usize {
    match after {
        InsertAnchor::Start => 0,
        InsertAnchor::AfterRow(row) => rows
            .iter()
            .position(|entry| entry.id == row)
            .map_or(rows.len(), |index| index + 1),
        InsertAnchor::AfterRegion(region) => rows
            .iter()
            .rposition(|entry| matches!(entry.id, RowId::Recognised(key) if key.region == region))
            .map_or(rows.len(), |index| index + 1),
    }
}

fn insert_edited_row(rows: &mut Vec<EditedRow>, inserted: EditedRow, after: InsertAnchor) {
    if let Some(existing) = rows.iter_mut().find(|entry| entry.id == inserted.id) {
        *existing = inserted;
    } else {
        let position = resolve_insert_position(rows, after);
        rows.insert(position, inserted);
    }
}

fn add_speaker_ids(speaker: &RowSpeaker, ids: &mut BTreeSet<SpeakerId>) {
    match speaker {
        RowSpeaker::Single(number) => {
            if let Some(id) = SpeakerId::new(*number) {
                ids.insert(id);
            }
        }
        RowSpeaker::Overlap(numbers) => {
            for number in numbers {
                if let Some(id) = SpeakerId::new(*number) {
                    ids.insert(id);
                }
            }
        }
        RowSpeaker::Plain | RowSpeaker::Unknown | RowSpeaker::Pending => {}
    }
}

fn row_has_speaker(speaker: &RowSpeaker, id: SpeakerId) -> bool {
    match speaker {
        RowSpeaker::Single(number) => *number == id.value(),
        RowSpeaker::Overlap(numbers) => numbers.iter().any(|number| *number == id.value()),
        RowSpeaker::Plain | RowSpeaker::Unknown | RowSpeaker::Pending => false,
    }
}

fn encode_cursor(cursor: usize) -> String {
    let body = format!("cursor={cursor}");
    let checksum = checksum_hex(&body);
    format!("{body}|crc={checksum}")
}

fn parse_cursor_line(line: &str) -> Option<usize> {
    let (body, checksum) = line.rsplit_once("|crc=")?;
    if checksum.len() != 32 || checksum_hex(body) != checksum {
        return None;
    }
    parse_usize(body.strip_prefix("cursor=")?)
}

fn encode_record(op: &EditOp) -> String {
    let (kind, fields): (&str, Vec<String>) = match op {
        EditOp::SetRowText { row, text } => ("set_text", vec![row_id_text(*row), text.clone()]),
        EditOp::SetRowSpeaker { row, speaker } => (
            "set_speaker",
            vec![row_id_text(*row), speaker_choice_text(*speaker)],
        ),
        EditOp::SetRowSpan { row, span } => (
            "set_span",
            vec![
                row_id_text(*row),
                span.start().index().to_string(),
                span.end().index().to_string(),
            ],
        ),
        EditOp::RenameSpeaker { speaker, name } => {
            let (present, name) = match name {
                Some(name) => ("some", name.clone()),
                None => ("none", String::new()),
            };
            (
                "rename_speaker",
                vec![speaker.value().to_string(), present.to_owned(), name],
            )
        }
        EditOp::DeleteRow { row } => ("delete_row", vec![row_id_text(*row)]),
        EditOp::SetRegionText { region, text } => {
            ("set_region_text", vec![region.to_string(), text.clone()])
        }
        EditOp::DeleteRegion { region } => ("delete_region", vec![region.to_string()]),
        EditOp::InsertRow {
            id,
            after,
            span,
            speaker,
            text,
        } => (
            "insert_row",
            vec![
                id.value().to_string(),
                insert_anchor_text(*after),
                span.start().index().to_string(),
                span.end().index().to_string(),
                speaker_choice_text(*speaker),
                text.clone(),
            ],
        ),
        EditOp::InsertRowWithSpeaker {
            id,
            after,
            span,
            speaker,
            speaker_name,
            text,
        } => (
            "insert_row_speaker",
            vec![
                id.value().to_string(),
                insert_anchor_text(*after),
                span.start().index().to_string(),
                span.end().index().to_string(),
                speaker.value().to_string(),
                speaker_name.clone(),
                text.clone(),
            ],
        ),
        EditOp::CreateSpeakerForRow { row, speaker, name } => (
            "create_speaker",
            vec![row_id_text(*row), speaker.value().to_string(), name.clone()],
        ),
    };
    let mut body = String::from("op|");
    body.push_str(kind);
    for field in &fields {
        body.push('|');
        body.push_str(&escape_field(field));
    }
    let checksum = checksum_hex(&body);
    format!("{body}|crc={checksum}")
}

fn parse_record_line(line: &str) -> Option<EditOp> {
    let (body, checksum) = line.rsplit_once("|crc=")?;
    if checksum.len() != 32 || checksum_hex(body) != checksum {
        return None;
    }
    let mut parts = body.split('|');
    if parts.next()? != "op" {
        return None;
    }
    let kind = parts.next()?;
    let mut fields = Vec::new();
    for raw in parts {
        fields.push(unescape_field(raw).ok()?);
    }
    let fields = fields.as_slice();
    match kind {
        "set_text" => {
            let [row, text] = fields else {
                return None;
            };
            Some(EditOp::SetRowText {
                row: parse_row_id(row)?,
                text: text.clone(),
            })
        }
        "set_speaker" => {
            let [row, speaker] = fields else {
                return None;
            };
            Some(EditOp::SetRowSpeaker {
                row: parse_row_id(row)?,
                speaker: parse_speaker_choice(speaker)?,
            })
        }
        "set_span" => {
            let [row, start, end] = fields else {
                return None;
            };
            Some(EditOp::SetRowSpan {
                row: parse_row_id(row)?,
                span: Span::new(
                    SamplePos::new(parse_u64(start)?),
                    SamplePos::new(parse_u64(end)?),
                )?,
            })
        }
        "rename_speaker" => {
            let [speaker, present, name] = fields else {
                return None;
            };
            let speaker = parse_speaker_id(speaker)?;
            let name = match present.as_str() {
                "some" => Some(name.clone()),
                "none" if name.is_empty() => None,
                _ => return None,
            };
            Some(EditOp::RenameSpeaker { speaker, name })
        }
        "delete_row" => {
            let [row] = fields else {
                return None;
            };
            Some(EditOp::DeleteRow {
                row: parse_row_id(row)?,
            })
        }
        "set_region_text" => {
            let [region, text] = fields else {
                return None;
            };
            Some(EditOp::SetRegionText {
                region: parse_usize(region)?,
                text: text.clone(),
            })
        }
        "delete_region" => {
            let [region] = fields else {
                return None;
            };
            Some(EditOp::DeleteRegion {
                region: parse_usize(region)?,
            })
        }
        "insert_row" => {
            let [id, after, start, end, speaker, text] = fields else {
                return None;
            };
            let id = InsertedRowId::new(parse_u64(id)?);
            let start = SamplePos::new(parse_u64(start)?);
            let end = SamplePos::new(parse_u64(end)?);
            Some(EditOp::InsertRow {
                id,
                after: parse_insert_anchor(after)?,
                span: Span::new(start, end)?,
                speaker: parse_speaker_choice(speaker)?,
                text: text.clone(),
            })
        }
        "insert_row_speaker" => {
            let [id, after, start, end, speaker, speaker_name, text] = fields else {
                return None;
            };
            let id = InsertedRowId::new(parse_u64(id)?);
            let start = SamplePos::new(parse_u64(start)?);
            let end = SamplePos::new(parse_u64(end)?);
            Some(EditOp::InsertRowWithSpeaker {
                id,
                after: parse_insert_anchor(after)?,
                span: Span::new(start, end)?,
                speaker: parse_speaker_id(speaker)?,
                speaker_name: speaker_name.clone(),
                text: text.clone(),
            })
        }
        "create_speaker" => {
            let [row, speaker, name] = fields else {
                return None;
            };
            Some(EditOp::CreateSpeakerForRow {
                row: parse_row_id(row)?,
                speaker: parse_speaker_id(speaker)?,
                name: name.clone(),
            })
        }
        _ => None,
    }
}

fn insert_anchor_text(anchor: InsertAnchor) -> String {
    match anchor {
        InsertAnchor::Start => "none".to_owned(),
        InsertAnchor::AfterRow(row) => format!("row:{}", row_id_text(row)),
        InsertAnchor::AfterRegion(region) => format!("region:{region}"),
    }
}

fn parse_insert_anchor(text: &str) -> Option<InsertAnchor> {
    if text == "none" {
        return Some(InsertAnchor::Start);
    }
    if let Some(rest) = text.strip_prefix("row:") {
        return Some(InsertAnchor::AfterRow(parse_row_id(rest)?));
    }
    if let Some(rest) = text.strip_prefix("region:") {
        return Some(InsertAnchor::AfterRegion(parse_usize(rest)?));
    }
    None
}

fn row_id_text(row: RowId) -> String {
    match row {
        RowId::Recognised(key) => format!("r:{}:{}", key.region, key.line),
        RowId::Inserted(id) => format!("i:{}", id.value()),
    }
}

fn parse_row_id(text: &str) -> Option<RowId> {
    if let Some(rest) = text.strip_prefix("r:") {
        let (region, line) = rest.split_once(':')?;
        return Some(RowId::Recognised(RowKey {
            region: parse_usize(region)?,
            line: parse_usize(line)?,
        }));
    }
    if let Some(rest) = text.strip_prefix("i:") {
        return Some(RowId::Inserted(InsertedRowId::new(parse_u64(rest)?)));
    }
    None
}

fn speaker_choice_text(choice: SpeakerChoice) -> String {
    match choice {
        SpeakerChoice::Plain => "plain".to_owned(),
        SpeakerChoice::Single(speaker) => format!("single:{}", speaker.value()),
        SpeakerChoice::Unknown => "unknown".to_owned(),
    }
}

fn parse_speaker_choice(text: &str) -> Option<SpeakerChoice> {
    match text {
        "plain" => Some(SpeakerChoice::Plain),
        "unknown" => Some(SpeakerChoice::Unknown),
        other => Some(SpeakerChoice::Single(parse_speaker_id(
            other.strip_prefix("single:")?,
        )?)),
    }
}

fn parse_speaker_id(text: &str) -> Option<SpeakerId> {
    SpeakerId::new(parse_usize(text)?)
}

fn escape_field(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        if ch == '%' || ch == '|' || ch.is_control() {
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

fn unescape_field(value: &str) -> Result<String, ()> {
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

pub(crate) fn checksum_hex(body: &str) -> String {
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

pub(crate) fn parse_u64(text: &str) -> Option<u64> {
    if !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

fn parse_usize(text: &str) -> Option<usize> {
    let value = parse_u64(text)?;
    usize::try_from(value).ok()
}

#[cfg(kani)]
mod proofs {
    use super::*;

    fn any_op() -> EditOp {
        EditOp::DeleteRow {
            row: RowId::Inserted(InsertedRowId::new(kani::any())),
        }
    }

    fn bounded_history() -> EditHistory {
        EditHistory {
            ops: Vec::with_capacity(3),
            cursor: 0,
        }
    }

    #[kani::proof]
    #[kani::unwind(6)]
    fn history_cursor_never_exceeds_len() {
        let mut history = bounded_history();
        history.push(any_op());
        if kani::any() {
            history.push(any_op());
        }
        if kani::any() {
            let _ = history.undo();
        }
        if kani::any() {
            let _ = history.redo();
        }
        if kani::any() {
            history.push(any_op());
        }
        assert!(history.cursor() <= history.ops().len());
        assert_eq!(history.active_ops().len(), history.cursor());
    }

    #[kani::proof]
    #[kani::unwind(6)]
    fn undo_then_redo_restores_cursor() {
        let mut history = bounded_history();
        history.push(any_op());
        if kani::any() {
            history.push(any_op());
        }
        if kani::any() {
            let _ = history.undo();
        }
        if history.can_undo() {
            let before = history.cursor();
            assert!(history.undo());
            assert_eq!(history.cursor(), before - 1);
            assert!(history.redo());
            assert_eq!(history.cursor(), before);
        }
    }

    #[kani::proof]
    #[kani::unwind(6)]
    fn push_truncates_undone_tail_and_sets_cursor_to_len() {
        let mut history = bounded_history();
        history.push(any_op());
        if kani::any() {
            history.push(any_op());
        }
        if kani::any() {
            let _ = history.undo();
        }
        let active = history.cursor();
        history.push(any_op());
        assert_eq!(history.ops().len(), active + 1);
        assert_eq!(history.cursor(), history.ops().len());
    }

    fn any_span() -> Span {
        let start = kani::any::<u64>();
        let len = kani::any::<u64>();
        let end = start.saturating_add(len);
        span_from_bounds(SamplePos::new(start), SamplePos::new(end))
    }

    fn optional_span() -> Option<Span> {
        if kani::any() { Some(any_span()) } else { None }
    }

    fn optional_pos() -> Option<SamplePos> {
        if kani::any() {
            Some(SamplePos::new(kani::any()))
        } else {
            None
        }
    }

    #[kani::proof]
    fn estimate_inserted_span_always_respects_bounds_and_order() {
        let prev = optional_span();
        let next = optional_span();
        let playback_at = optional_pos();
        let audio_length = optional_pos();
        let span = estimate_inserted_span(prev, next, playback_at, audio_length);
        assert!(span.start() <= span.end());
        if let Some(len) = audio_length {
            assert!(span.start() <= len);
            assert!(span.end() <= len);
        }
        if let Some(next) = next {
            if prev.is_none_or(|prev| prev.start() <= next.start()) {
                assert!(span.start() <= next.start());
            }
            if next.start() > span.start() {
                assert!(span.end() <= next.start());
            }
        }
        if let Some(prev) = prev {
            let ordered = next.is_none_or(|next| prev.start() <= next.start());
            let within_length = audio_length.is_none_or(|len| prev.start() <= len);
            if ordered && within_length {
                assert!(span.start() >= prev.start());
            }
        }
    }

    #[kani::proof]
    fn shifted_row_span_never_exceeds_audio_length() {
        let span = any_span();
        let new_start = SamplePos::new(kani::any());
        let audio_length = optional_pos();
        let shifted = shifted_row_span(span, new_start, audio_length);
        assert!(shifted.start() <= shifted.end());
        if let Some(len) = audio_length {
            assert!(shifted.start() <= len);
            assert!(shifted.end() <= len);
        }
    }
}

#[cfg(test)]
#[path = "edit_tests.rs"]
mod tests;
