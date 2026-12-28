use std::cmp::Reverse;
use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::ops::Range;

use umayado_core::speakers::Token;
use umayado_core::{RATE, SamplePos, Span};

use crate::edit::{
    EditOp, EditedRow, EditedTranscript, RowId, SpeakerChoice, SpeakerId, checksum_hex, parse_u64,
};
use crate::projection::{DisplayRow, RowKey, RowSpeaker, TranscriptProjection};
use crate::shown::SpeakerFilter;
use crate::vocabulary::{CompiledVocabulary, Vocabulary};

const PACE_PER_CHAR: u128 = 13_594_233_723;
const GAP_FULL: u128 = 19_299_788;
const ZERO_FLAG: i64 = 8_832_506;
const PACE_MEAN: i64 = 5_657_774;
const GAP_MEAN: i64 = 1_310_615;
const ZERO_MEAN: i64 = 114_708;
const SIGMA: i64 = 1_000_000;
pub const FLOOR: i64 = -59_194;
pub const CUT_SAMPLES: u64 = 49 * RATE as u64 / 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Timing {
    pub chars: u64,
    pub said: u64,
    pub gap: u64,
    pub tokens: u64,
    pub zero_length: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Score {
    pace: i64,
    gap: i64,
    zero_length: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Sign {
    FastSpeech,
    TimeGap,
    ZeroLengthWords,
}

impl Timing {
    #[must_use]
    pub fn of(text: &str, tokens: &[Token]) -> Option<Self> {
        let hull = tokens.iter().map(|token| token.span).reduce(Span::hull)?;
        let mut spans: Vec<Span> = tokens.iter().map(|token| token.span).collect();
        spans.sort_unstable_by_key(|span| (span.start(), span.end()));
        let (mut covered, mut reached) = (0_u64, hull.start());
        for span in spans {
            covered = covered.saturating_add(span.end().since(span.start().max(reached)));
            reached = reached.max(span.end());
        }
        Some(Self {
            chars: count_chars(text),
            said: hull.samples(),
            gap: hull.samples().saturating_sub(covered),
            tokens: tokens.len() as u64,
            zero_length: tokens.iter().filter(|token| token.span.is_empty()).count() as u64,
        })
    }

    #[must_use]
    pub fn score(self) -> Score {
        let (pace, gap) = if self.said == 0 {
            (0, GAP_FULL)
        } else {
            let said = u128::from(self.said);
            (
                u128::from(self.chars) * PACE_PER_CHAR / said,
                u128::from(self.gap.min(self.said)) * GAP_FULL / said,
            )
        };
        let many_zero = u128::from(self.zero_length) * 5 >= u128::from(self.tokens.max(1));
        Score {
            pace: clamp(pace) - PACE_MEAN,
            gap: clamp(gap) - GAP_MEAN,
            zero_length: (if many_zero { ZERO_FLAG } else { 0 }) - ZERO_MEAN,
        }
    }
}

fn clamp(value: u128) -> i64 {
    const LIMIT: i64 = i64::MAX / 4;
    i64::try_from(value).map_or(LIMIT, |value| value.min(LIMIT))
}

fn count_chars(text: &str) -> u64 {
    text.chars().filter(|ch| !ch.is_whitespace()).count() as u64
}

impl Score {
    #[must_use]
    pub fn total(self) -> i64 {
        self.pace + self.gap + self.zero_length
    }

    #[must_use]
    pub fn is_suspect(self) -> bool {
        self.total() >= FLOOR
    }

    #[must_use]
    pub fn signs(self) -> Vec<Sign> {
        let mut parts = [
            (self.pace, Sign::FastSpeech),
            (self.gap, Sign::TimeGap),
            (self.zero_length, Sign::ZeroLengthWords),
        ];
        parts.sort_unstable_by_key(|&(part, sign)| (Reverse(part), sign));
        parts
            .into_iter()
            .enumerate()
            .filter(|&(place, (part, _))| place == 0 || part >= SIGMA)
            .map(|(_, (_, sign))| sign)
            .collect()
    }
}

#[must_use]
pub fn budget(rows: usize) -> usize {
    if rows == 0 {
        0
    } else {
        ((rows as u128 + 5) / 10).max(1) as usize
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum DiagnosticCode {
    SuspectWords,
    RegionCut,
    SpeakerUnknown,
    SpeakerOverlap,
    GlossaryCandidate,
    ModelDisagreement,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum DiagnosticSource {
    WordTimes,
    VoiceDetection,
    Diarization,
    Glossary,
    MultiModel,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum CandidateSource {
    Glossary,
    ModelDisagreement,
}

impl CandidateSource {
    #[must_use]
    pub const fn code(self) -> DiagnosticCode {
        match self {
            Self::Glossary => DiagnosticCode::GlossaryCandidate,
            Self::ModelDisagreement => DiagnosticCode::ModelDisagreement,
        }
    }
}

impl DiagnosticCode {
    #[must_use]
    pub const fn source(self) -> DiagnosticSource {
        match self {
            Self::SuspectWords => DiagnosticSource::WordTimes,
            Self::RegionCut => DiagnosticSource::VoiceDetection,
            Self::SpeakerUnknown | Self::SpeakerOverlap => DiagnosticSource::Diarization,
            Self::GlossaryCandidate => DiagnosticSource::Glossary,
            Self::ModelDisagreement => DiagnosticSource::MultiModel,
        }
    }

    #[must_use]
    pub const fn wire_tag(self) -> &'static str {
        match self {
            Self::SuspectWords => "suspect_words",
            Self::RegionCut => "region_cut",
            Self::SpeakerUnknown => "speaker_unknown",
            Self::SpeakerOverlap => "speaker_overlap",
            Self::GlossaryCandidate => "glossary_candidate",
            Self::ModelDisagreement => "model_disagreement",
        }
    }

    #[must_use]
    pub fn from_wire_tag(tag: &str) -> Option<Self> {
        match tag {
            "suspect_words" => Some(Self::SuspectWords),
            "region_cut" => Some(Self::RegionCut),
            "speaker_unknown" => Some(Self::SpeakerUnknown),
            "speaker_overlap" => Some(Self::SpeakerOverlap),
            "glossary_candidate" => Some(Self::GlossaryCandidate),
            "model_disagreement" => Some(Self::ModelDisagreement),
            _ => None,
        }
    }

    #[must_use]
    pub const fn is_about_text(self) -> bool {
        matches!(
            self,
            Self::SuspectWords | Self::GlossaryCandidate | Self::ModelDisagreement
        )
    }

    #[must_use]
    pub const fn short_japanese(self) -> &'static str {
        match self {
            Self::SuspectWords => "話速と単語時刻の指標が確認対象の範囲",
            Self::RegionCut => "VAD上限(25秒)で分割",
            Self::SpeakerUnknown => "話者不明",
            Self::SpeakerOverlap => "話者が重複",
            Self::GlossaryCandidate => "登録用語の候補",
            Self::ModelDisagreement => "モデル間で結果が不一致",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Finding {
    SuspectWords(Timing),
    RegionCut,
    SpeakerUnknown,
    SpeakerOverlap(Vec<SpeakerId>),
    Candidate {
        source: CandidateSource,
        reason: String,
        fixes: Vec<QuickFix>,
    },
}

impl Finding {
    #[must_use]
    pub fn code(&self) -> DiagnosticCode {
        match self {
            Self::SuspectWords(_) => DiagnosticCode::SuspectWords,
            Self::RegionCut => DiagnosticCode::RegionCut,
            Self::SpeakerUnknown => DiagnosticCode::SpeakerUnknown,
            Self::SpeakerOverlap(_) => DiagnosticCode::SpeakerOverlap,
            Self::Candidate { source, .. } => source.code(),
        }
    }

    #[must_use]
    pub fn reasons(&self, speaker_name: impl Fn(SpeakerId) -> String) -> Vec<String> {
        match self {
            Self::SuspectWords(timing) => timing_reasons(*timing),
            Self::RegionCut => vec!["VAD上限(25秒)で分割".to_owned()],
            Self::SpeakerUnknown => vec!["話者不明".to_owned()],
            Self::SpeakerOverlap(speakers) => {
                if speakers.is_empty() {
                    vec!["話者が重複".to_owned()]
                } else {
                    let names: Vec<String> = speakers
                        .iter()
                        .map(|speaker| speaker_name(*speaker))
                        .collect();
                    vec![format!("話者が重複（{}）", names.join("、"))]
                }
            }
            Self::Candidate { source, reason, .. } => {
                if reason.trim().is_empty() {
                    vec![source.code().short_japanese().to_owned()]
                } else {
                    vec![reason.clone()]
                }
            }
        }
    }
}

fn timing_reasons(timing: Timing) -> Vec<String> {
    let mut reasons: Vec<String> = timing
        .score()
        .signs()
        .into_iter()
        .filter_map(|sign| match sign {
            Sign::FastSpeech => {
                let tenths = if timing.said == 0 {
                    0
                } else {
                    u128::from(timing.chars) * u128::from(RATE) * 10 / u128::from(timing.said)
                };
                Some(format!(
                    "話速が高い（1秒に {}.{} 文字）",
                    tenths / 10,
                    tenths % 10
                ))
            }
            Sign::TimeGap if timing.said == 0 => None,
            Sign::TimeGap => {
                let percent =
                    u128::from(timing.gap.min(timing.said)) * 100 / u128::from(timing.said);
                Some(format!("単語時刻の空白が大きい（{percent}%）"))
            }
            Sign::ZeroLengthWords => {
                let percent = if timing.tokens == 0 {
                    0
                } else {
                    u128::from(timing.zero_length.min(timing.tokens)) * 100
                        / u128::from(timing.tokens)
                };
                Some(format!("長さのない単語が多い（{percent}%）"))
            }
        })
        .collect();
    if reasons.is_empty() {
        reasons.push("単語時刻の長さが 0 です".to_owned());
    }
    reasons
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Diagnostic {
    pub row: RowKey,
    pub anchor: Span,
    pub finding: Finding,
    pub baseline_text: String,
}

impl Diagnostic {
    #[must_use]
    pub fn new(
        row: RowKey,
        anchor: Span,
        finding: Finding,
        baseline_text: impl Into<String>,
    ) -> Self {
        Self {
            row,
            anchor,
            finding,
            baseline_text: baseline_text.into(),
        }
    }

    #[must_use]
    pub fn code(&self) -> DiagnosticCode {
        self.finding.code()
    }

    #[must_use]
    pub fn reasons(&self, speaker_name: impl Fn(SpeakerId) -> String) -> Vec<String> {
        self.reasons_for(None, speaker_name)
    }

    #[must_use]
    pub fn reasons_for(
        &self,
        row: Option<&EditedRow>,
        speaker_name: impl Fn(SpeakerId) -> String,
    ) -> Vec<String> {
        match &self.finding {
            Finding::SuspectWords(timing) => {
                let timing = match row {
                    Some(row) if row.span == self.anchor && row.text != self.baseline_text => {
                        Timing {
                            chars: count_chars(&row.text),
                            ..*timing
                        }
                    }
                    _ => *timing,
                };
                timing_reasons(timing)
            }
            _ => self.finding.reasons(speaker_name),
        }
    }

    #[must_use]
    pub fn state(&self, row: Option<&EditedRow>) -> BaselineState {
        let Some(row) = row else {
            return BaselineState::Absent;
        };
        match &self.finding {
            Finding::SuspectWords(timing) => {
                let text_changed = row.text != self.baseline_text;
                let span_changed = row.span != self.anchor;
                if span_changed {
                    return BaselineState::Updated;
                }
                if !text_changed {
                    return BaselineState::Unchanged;
                }
                let now = Timing {
                    chars: count_chars(&row.text),
                    ..*timing
                };
                if now.score().is_suspect() {
                    BaselineState::Updated
                } else {
                    BaselineState::Absent
                }
            }
            Finding::RegionCut => {
                if row.id != RowId::Recognised(self.row) || row.text != self.baseline_text {
                    BaselineState::Updated
                } else {
                    BaselineState::Unchanged
                }
            }
            Finding::SpeakerUnknown | Finding::SpeakerOverlap(_) => {
                if matches!(row.speaker, RowSpeaker::Single(_) | RowSpeaker::Plain) {
                    return BaselineState::Absent;
                }
                if row.text != self.baseline_text || !self.speaker_matches(&row.speaker) {
                    BaselineState::Updated
                } else {
                    BaselineState::Unchanged
                }
            }
            Finding::Candidate { .. } => {
                if row.text != self.baseline_text {
                    BaselineState::Updated
                } else {
                    BaselineState::Unchanged
                }
            }
        }
    }

    fn speaker_matches(&self, speaker: &RowSpeaker) -> bool {
        match &self.finding {
            Finding::SpeakerUnknown => matches!(speaker, RowSpeaker::Unknown),
            Finding::SpeakerOverlap(ids) => matches!(
                speaker,
                RowSpeaker::Overlap(numbers)
                    if ids.len() == numbers.len()
                        && ids
                            .iter()
                            .zip(numbers)
                            .all(|(id, number)| id.value() == *number)
            ),
            _ => false,
        }
    }

    #[must_use]
    pub fn key(&self, row: &EditedRow) -> SuppressionKey {
        let code = self.finding.code();
        SuppressionKey {
            code,
            anchor: (self.anchor.start(), self.anchor.end()),
            text: code.is_about_text().then(|| TextKey::of(&row.text)),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Detected {
    pub diagnostics: Vec<Diagnostic>,
    pub untimed_rows: usize,
}

#[must_use]
pub fn detect(projection: &TranscriptProjection) -> Detected {
    let rows: Vec<&DisplayRow> = projection
        .rows()
        .iter()
        .filter(|row| !row.provisional)
        .collect();
    let mut found = Detected::default();
    let mut ranked: Vec<(i64, SamplePos, RowKey, usize, Timing)> = Vec::new();
    for (index, row) in rows.iter().enumerate() {
        match Timing::of(&row.text, &row.tokens) {
            Some(timing) => {
                ranked.push((
                    timing.score().total(),
                    row.span.start(),
                    row.id,
                    index,
                    timing,
                ));
            }
            None => found.untimed_rows += 1,
        }
        match &row.speaker {
            RowSpeaker::Unknown => found.diagnostics.push(Diagnostic::new(
                row.id,
                row.span,
                Finding::SpeakerUnknown,
                row.text.clone(),
            )),
            RowSpeaker::Overlap(numbers) => {
                let speakers = numbers.iter().copied().filter_map(SpeakerId::new).collect();
                found.diagnostics.push(Diagnostic::new(
                    row.id,
                    row.span,
                    Finding::SpeakerOverlap(speakers),
                    row.text.clone(),
                ));
            }
            RowSpeaker::Plain | RowSpeaker::Single(_) | RowSpeaker::Pending => {}
        }
        let last_of_region = rows
            .get(index + 1)
            .is_none_or(|next| next.id.region != row.id.region);
        if last_of_region
            && let Some(region) = projection.region_span(row.id.region)
            && region.samples() >= CUT_SAMPLES
        {
            found.diagnostics.push(Diagnostic::new(
                row.id,
                region,
                Finding::RegionCut,
                row.text.clone(),
            ));
        }
    }
    if projection.is_finished() {
        let keep = budget(ranked.len());
        ranked.sort_unstable_by_key(|&(score, start, id, ..)| (Reverse(score), start, id));
        for (_, _, _, index, timing) in ranked
            .into_iter()
            .take(keep)
            .filter(|entry| entry.0 >= FLOOR)
        {
            let row = rows[index];
            found.diagnostics.push(Diagnostic::new(
                row.id,
                row.span,
                Finding::SuspectWords(timing),
                row.text.clone(),
            ));
        }
    }
    found
        .diagnostics
        .sort_by_key(|diagnostic| (diagnostic.row, diagnostic.finding.code()));
    found
}

/// Builds glossary replacement candidates for every editable recognised row
/// from the vocabulary frozen on the session.
#[must_use]
pub fn glossary_diagnostics(vocabulary: &Vocabulary, edited: &EditedTranscript) -> Vec<Diagnostic> {
    if vocabulary.is_empty() {
        return Vec::new();
    }
    let compiled = vocabulary.compile();
    edited
        .rows()
        .iter()
        .filter_map(|row| glossary_diagnostic(row, &compiled))
        .collect()
}

/// Builds one row's glossary replacement candidate using compiled patterns.
#[must_use]
pub fn glossary_diagnostic(row: &EditedRow, compiled: &CompiledVocabulary) -> Option<Diagnostic> {
    if row.provisional {
        return None;
    }
    let RowId::Recognised(row_key) = row.id else {
        return None;
    };
    let matches = compiled.matches(&row.text);
    if matches.is_empty() {
        return None;
    }
    let mut terms: Vec<&str> = Vec::new();
    let fixes: Vec<QuickFix> = matches
        .iter()
        .map(|found| {
            if !terms.contains(&found.written.as_str()) {
                terms.push(found.written.as_str());
            }
            QuickFix::ReplaceText {
                row: row.id,
                before: row.text.clone(),
                range: found.range.clone(),
                with: found.written.clone(),
            }
        })
        .collect();
    let quoted: Vec<String> = terms
        .into_iter()
        .map(|term| format!("「{term}」"))
        .collect();
    let reason = format!("登録用語 {} に置換", quoted.join("・"));
    Some(Diagnostic::new(
        row_key,
        row.span,
        Finding::Candidate {
            source: CandidateSource::Glossary,
            reason,
            fixes,
        },
        row.text.clone(),
    ))
}

/// The most rows kept in one [`GlossaryCache`].
pub const MAX_GLOSSARY_CACHE_ROWS: usize = 4096;

#[derive(Clone, Debug)]
struct CachedGlossaryRow {
    text: String,
    span: Span,
    diagnostic: Option<Diagnostic>,
    generation: u64,
}

/// Caches one row's glossary diagnostic by the session vocabulary, row id,
/// and exact row text so an edit only recomputes the row it changed.
#[derive(Clone, Debug, Default)]
pub struct GlossaryCache {
    vocabulary: Vocabulary,
    compiled: CompiledVocabulary,
    rows: HashMap<RowId, CachedGlossaryRow>,
    generation: u64,
}

impl GlossaryCache {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn clear(&mut self) {
        self.rows.clear();
    }

    /// Returns the glossary candidates for every editable recognised row,
    /// recomputing only rows whose text or span changed or whose vocabulary
    /// changed.
    pub fn diagnostics(
        &mut self,
        vocabulary: &Vocabulary,
        edited: &EditedTranscript,
    ) -> Vec<Diagnostic> {
        if self.vocabulary != *vocabulary {
            self.vocabulary = vocabulary.clone();
            self.compiled = vocabulary.compile();
            self.rows.clear();
        }
        if self.vocabulary.is_empty() {
            self.rows.clear();
            return Vec::new();
        }
        self.generation = self.generation.wrapping_add(1);
        let generation = self.generation;
        let mut diagnostics = Vec::new();
        for row in edited.rows() {
            if row.provisional || !matches!(row.id, RowId::Recognised(_)) {
                continue;
            }
            let has_room = self.rows.len() < MAX_GLOSSARY_CACHE_ROWS;
            match self.rows.entry(row.id) {
                std::collections::hash_map::Entry::Occupied(mut slot) => {
                    let cached = slot.get_mut();
                    if cached.text == row.text && cached.span == row.span {
                        cached.generation = generation;
                        if let Some(diagnostic) = &cached.diagnostic {
                            diagnostics.push(diagnostic.clone());
                        }
                    } else {
                        let diagnostic = glossary_diagnostic(row, &self.compiled);
                        cached.text.clear();
                        cached.text.push_str(&row.text);
                        cached.span = row.span;
                        cached.generation = generation;
                        if let Some(diagnostic) = &diagnostic {
                            diagnostics.push(diagnostic.clone());
                        }
                        cached.diagnostic = diagnostic;
                    }
                }
                std::collections::hash_map::Entry::Vacant(slot) => {
                    let diagnostic = glossary_diagnostic(row, &self.compiled);
                    if let Some(diagnostic) = &diagnostic {
                        diagnostics.push(diagnostic.clone());
                    }
                    if has_room {
                        slot.insert(CachedGlossaryRow {
                            text: row.text.clone(),
                            span: row.span,
                            diagnostic,
                            generation,
                        });
                    }
                }
            }
        }
        self.rows
            .retain(|_, cached| cached.generation == generation);
        diagnostics
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BaselineState {
    Unchanged,
    Updated,
    Absent,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TextKey(u64);

impl TextKey {
    #[must_use]
    pub fn of(text: &str) -> Self {
        let mut hash = 0xcbf2_9ce4_8422_2325_u64;
        let mut buffer = [0_u8; 4];
        for ch in text.chars().filter(|ch| !ch.is_whitespace()) {
            for byte in ch.encode_utf8(&mut buffer).bytes() {
                hash = (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3);
            }
        }
        Self(hash)
    }

    #[must_use]
    pub const fn value(self) -> u64 {
        self.0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SuppressionKey {
    code: DiagnosticCode,
    anchor: (SamplePos, SamplePos),
    text: Option<TextKey>,
}

impl SuppressionKey {
    #[must_use]
    pub const fn code(self) -> DiagnosticCode {
        self.code
    }

    #[must_use]
    pub const fn anchor(self) -> (SamplePos, SamplePos) {
        self.anchor
    }

    #[must_use]
    pub const fn text(self) -> Option<TextKey> {
        self.text
    }

    #[must_use]
    pub fn matches(self, other: Self) -> bool {
        self.code == other.code
            && self.text == other.text
            && same_place(
                (self.anchor.0.index(), self.anchor.1.index()),
                (other.anchor.0.index(), other.anchor.1.index()),
            )
    }

    fn same_place_as(self, other: Self) -> bool {
        self.code == other.code
            && same_place(
                (self.anchor.0.index(), self.anchor.1.index()),
                (other.anchor.0.index(), other.anchor.1.index()),
            )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Decision {
    Dismissed,
    Confirmed,
}

impl Decision {
    const fn wire_tag(self) -> &'static str {
        match self {
            Self::Dismissed => "dismissed",
            Self::Confirmed => "confirmed",
        }
    }

    fn from_wire_tag(tag: &str) -> Option<Self> {
        match tag {
            "dismissed" => Some(Self::Dismissed),
            "confirmed" => Some(Self::Confirmed),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Suppression {
    pub key: SuppressionKey,
    pub decision: Decision,
}

#[must_use]
pub fn same_place(a: (u64, u64), b: (u64, u64)) -> bool {
    if a == b {
        return true;
    }
    let shared = a.1.min(b.1).saturating_sub(a.0.max(b.0));
    let longer = a.1.saturating_sub(a.0).max(b.1.saturating_sub(b.0));
    u128::from(shared) * 2 > u128::from(longer)
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ReviewStore {
    decisions: BTreeMap<SuppressionKey, Decision>,
}

impl ReviewStore {
    #[must_use]
    pub fn decision(&self, key: SuppressionKey) -> Option<Decision> {
        self.decisions.get(&key).copied().or_else(|| {
            self.decisions
                .iter()
                .find(|(stored, _)| stored.matches(key))
                .map(|(_, decision)| *decision)
        })
    }

    pub fn decide(&mut self, suppression: Suppression) {
        let key = suppression.key;
        self.decisions
            .retain(|stored, _| !stored.same_place_as(key));
        self.decisions.insert(key, suppression.decision);
    }

    pub fn clear(&mut self, key: SuppressionKey) {
        self.decisions
            .retain(|stored, _| !stored.same_place_as(key));
    }

    #[must_use]
    pub fn encode(&self) -> String {
        let mut out = String::from("version=1\n");
        let count_body = format!("count={}", self.decisions.len());
        let count_crc = checksum_hex(&count_body);
        out.push_str(&count_body);
        out.push_str("|crc=");
        out.push_str(&count_crc);
        out.push('\n');
        for (key, decision) in &self.decisions {
            let text = match key.text {
                Some(TextKey(value)) => format!("{value:016x}"),
                None => "-".to_owned(),
            };
            let body = format!(
                "mark|{}|{}|{}|{}|{}",
                decision.wire_tag(),
                key.code.wire_tag(),
                key.anchor.0.index(),
                key.anchor.1.index(),
                text
            );
            let checksum = checksum_hex(&body);
            out.push_str(&body);
            out.push_str("|crc=");
            out.push_str(&checksum);
            out.push('\n');
        }
        out
    }

    pub fn decode(text: &str) -> Result<ReviewDecode, ReviewDecodeError> {
        if text.is_empty() {
            return Ok(ReviewDecode {
                store: Self::default(),
                damaged_lines: 0,
                count_damaged: false,
            });
        }
        let mut lines = text.lines().filter(|line| !line.is_empty());
        let header = lines.next().ok_or(ReviewDecodeError::Damaged)?;
        if header != "version=1" {
            if header.starts_with("version=") {
                return Err(ReviewDecodeError::UnsupportedVersion);
            }
            return Err(ReviewDecodeError::Damaged);
        }
        let mut damaged_lines = 0_usize;
        let mut count_damaged = false;
        let mut remaining = lines.peekable();
        let mut expected_count: Option<usize> = None;
        if remaining
            .peek()
            .is_some_and(|line| line.starts_with("count="))
        {
            if let Some(line) = remaining.next() {
                match parse_count_line(line) {
                    Some(count) => expected_count = Some(count),
                    None => count_damaged = true,
                }
            }
        } else {
            count_damaged = true;
        }
        let mut store = Self::default();
        let mut total_mark_lines = 0_usize;
        for line in remaining {
            total_mark_lines += 1;
            match parse_mark_line(line) {
                Some((key, decision)) => match store.decisions.entry(key) {
                    std::collections::btree_map::Entry::Vacant(slot) => {
                        slot.insert(decision);
                    }
                    std::collections::btree_map::Entry::Occupied(_) => damaged_lines += 1,
                },
                None => damaged_lines += 1,
            }
        }
        match expected_count {
            Some(expected) if expected == total_mark_lines => {}
            _ => count_damaged = true,
        }
        Ok(ReviewDecode {
            store,
            damaged_lines,
            count_damaged,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReviewDecode {
    pub store: ReviewStore,
    pub damaged_lines: usize,
    pub count_damaged: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReviewDecodeError {
    UnsupportedVersion,
    Damaged,
}

impl fmt::Display for ReviewDecodeError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::UnsupportedVersion => "レビュー判定ファイルの形式に対応していません。",
            Self::Damaged => "レビュー判定ファイルの内容を読み取れません。",
        })
    }
}

impl std::error::Error for ReviewDecodeError {}

fn parse_count_line(line: &str) -> Option<usize> {
    let (body, checksum) = line.rsplit_once("|crc=")?;
    if checksum.len() != 32 || checksum_hex(body) != checksum {
        return None;
    }
    let count = parse_u64(body.strip_prefix("count=")?)?;
    usize::try_from(count).ok()
}

fn parse_mark_line(line: &str) -> Option<(SuppressionKey, Decision)> {
    let (body, checksum) = line.rsplit_once("|crc=")?;
    if checksum.len() != 32 || checksum_hex(body) != checksum {
        return None;
    }
    let mut parts = body.split('|');
    if parts.next()? != "mark" {
        return None;
    }
    let decision = Decision::from_wire_tag(parts.next()?)?;
    let code = DiagnosticCode::from_wire_tag(parts.next()?)?;
    let start = parse_u64(parts.next()?)?;
    let end = parse_u64(parts.next()?)?;
    let text = parts.next()?;
    if parts.next().is_some() || start > end {
        return None;
    }
    let text = if code.is_about_text() {
        Some(TextKey(parse_text_key(text)?))
    } else {
        if text != "-" {
            return None;
        }
        None
    };
    Some((
        SuppressionKey {
            code,
            anchor: (SamplePos::new(start), SamplePos::new(end)),
            text,
        },
        decision,
    ))
}

fn parse_text_key(text: &str) -> Option<u64> {
    if text.len() != 16 {
        return None;
    }
    let mut value = 0_u64;
    for byte in text.bytes() {
        let digit = match byte {
            b'0'..=b'9' => byte - b'0',
            b'a'..=b'f' => byte - b'a' + 10,
            _ => return None,
        };
        value = value.wrapping_mul(16) + u64::from(digit);
    }
    Some(value)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum QuickFix {
    AssignSpeaker {
        row: RowId,
        before: RowSpeaker,
        speaker: SpeakerId,
    },
    ReplaceText {
        row: RowId,
        before: String,
        range: Range<usize>,
        with: String,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FixRejected {
    RowMissing,
    Stale,
    BadRange,
}

impl QuickFix {
    pub fn to_edit(&self, edited: &EditedTranscript) -> Result<EditOp, FixRejected> {
        let (Self::AssignSpeaker { row, .. } | Self::ReplaceText { row, .. }) = self;
        let current = edited.row(*row).ok_or(FixRejected::RowMissing)?;
        match self {
            Self::AssignSpeaker {
                row,
                before,
                speaker,
            } => {
                if current.speaker != *before || current.provisional {
                    return Err(FixRejected::Stale);
                }
                Ok(EditOp::SetRowSpeaker {
                    row: *row,
                    speaker: SpeakerChoice::Single(*speaker),
                })
            }
            Self::ReplaceText {
                row,
                before,
                range,
                with,
            } => {
                if current.text != *before || current.provisional {
                    return Err(FixRejected::Stale);
                }
                if range.start > range.end {
                    return Err(FixRejected::BadRange);
                }
                let head = before.get(..range.start).ok_or(FixRejected::BadRange)?;
                let tail = before.get(range.end..).ok_or(FixRejected::BadRange)?;
                Ok(EditOp::SetRowText {
                    row: *row,
                    text: format!("{head}{with}{tail}"),
                })
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReviewFinding {
    pub diagnostic: Diagnostic,
    pub state: BaselineState,
    pub key: SuppressionKey,
    pub decision: Option<Decision>,
}

impl ReviewFinding {
    #[must_use]
    pub fn reasons(
        &self,
        row: Option<&EditedRow>,
        speaker_name: impl Fn(SpeakerId) -> String,
    ) -> Vec<String> {
        self.diagnostic.reasons_for(row, speaker_name)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReviewItem {
    pub row: RowId,
    pub at: SamplePos,
    pub shown: bool,
    pub findings: Vec<ReviewFinding>,
}

impl ReviewItem {
    #[must_use]
    pub fn is_open(&self) -> bool {
        self.findings
            .iter()
            .any(|finding| finding.decision.is_none())
    }

    #[must_use]
    pub fn fixes(&self, edited: &EditedTranscript) -> Vec<QuickFix> {
        let Some(row) = edited.row(self.row) else {
            return Vec::new();
        };
        let mut fixes = Vec::new();
        for finding in &self.findings {
            if finding.decision.is_some() {
                continue;
            }
            match &finding.diagnostic.finding {
                Finding::SpeakerOverlap(speakers) => {
                    for &speaker in speakers {
                        push_unique(
                            &mut fixes,
                            QuickFix::AssignSpeaker {
                                row: self.row,
                                before: row.speaker.clone(),
                                speaker,
                            },
                        );
                    }
                }
                Finding::SpeakerUnknown => {
                    for speaker in speaker_candidates(self.row, edited).into_iter().take(3) {
                        push_unique(
                            &mut fixes,
                            QuickFix::AssignSpeaker {
                                row: self.row,
                                before: row.speaker.clone(),
                                speaker,
                            },
                        );
                    }
                }
                Finding::Candidate { fixes: offered, .. } => {
                    for fix in offered {
                        push_unique(&mut fixes, fix.clone());
                    }
                }
                Finding::SuspectWords(_) | Finding::RegionCut => {}
            }
        }
        fixes
    }
}

fn push_unique(fixes: &mut Vec<QuickFix>, fix: QuickFix) {
    if !fixes.contains(&fix) {
        fixes.push(fix);
    }
}

fn speaker_candidates(row: RowId, edited: &EditedTranscript) -> Vec<SpeakerId> {
    let rows = edited.rows();
    let Some(index) = rows.iter().position(|entry| entry.id == row) else {
        return Vec::new();
    };
    let mut out: Vec<SpeakerId> = Vec::new();
    let before = rows[..index].iter().rev().find_map(|entry| {
        (!entry.provisional)
            .then(|| single_speaker(&entry.speaker))
            .flatten()
    });
    if let Some(speaker) = before {
        out.push(speaker);
    }
    let after = rows[index + 1..].iter().find_map(|entry| {
        (!entry.provisional)
            .then(|| single_speaker(&entry.speaker))
            .flatten()
    });
    if let Some(speaker) = after
        && !out.contains(&speaker)
    {
        out.push(speaker);
    }
    for info in edited.known_speakers() {
        if out.len() >= 3 {
            break;
        }
        if !out.contains(&info.id) {
            out.push(info.id);
        }
    }
    out.truncate(3);
    out
}

fn single_speaker(speaker: &RowSpeaker) -> Option<SpeakerId> {
    match speaker {
        RowSpeaker::Single(number) => SpeakerId::new(*number),
        _ => None,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    Next,
    Previous,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ReviewQueue {
    items: Vec<ReviewItem>,
}

impl ReviewQueue {
    #[must_use]
    pub fn build(
        diagnostics: &[Diagnostic],
        extra: &[Diagnostic],
        edited: &EditedTranscript,
        store: &ReviewStore,
        filter: &SpeakerFilter,
    ) -> Self {
        let rows: BTreeMap<RowId, &EditedRow> =
            edited.rows().iter().map(|row| (row.id, row)).collect();
        let mut items: BTreeMap<(SamplePos, RowId), ReviewItem> = BTreeMap::new();
        for diagnostic in diagnostics.iter().chain(extra) {
            let target = if matches!(diagnostic.finding, Finding::RegionCut) {
                let original = RowId::Recognised(diagnostic.row);
                if let Some(row) = rows.get(&original) {
                    Some((original, *row))
                } else {
                    edited
                        .rows()
                        .iter()
                        .rev()
                        .find(|row| {
                            !row.provisional
                                && matches!(
                                    row.id,
                                    RowId::Recognised(key) if key.region == diagnostic.row.region
                                )
                        })
                        .map(|row| (row.id, row))
                }
            } else {
                let id = RowId::Recognised(diagnostic.row);
                rows.get(&id).copied().map(|row| (id, row))
            };
            let Some((id, row)) = target else {
                continue;
            };
            let state = diagnostic.state(Some(row));
            if state == BaselineState::Absent {
                continue;
            }
            let key = diagnostic.key(row);
            let at = row.span.start();
            items
                .entry((at, id))
                .or_insert_with(|| ReviewItem {
                    row: id,
                    at,
                    shown: filter.admits(&row.speaker),
                    findings: Vec::new(),
                })
                .findings
                .push(ReviewFinding {
                    diagnostic: diagnostic.clone(),
                    state,
                    key,
                    decision: store.decision(key),
                });
        }
        Self {
            items: items.into_values().collect(),
        }
    }

    #[must_use]
    pub fn items(&self) -> &[ReviewItem] {
        &self.items
    }

    #[must_use]
    pub fn item(&self, row: RowId) -> Option<&ReviewItem> {
        self.items.iter().find(|item| item.row == row)
    }

    #[must_use]
    pub fn open(&self) -> usize {
        self.items.iter().filter(|item| item.is_open()).count()
    }

    #[must_use]
    pub fn checked(&self) -> usize {
        self.items.iter().filter(|item| !item.is_open()).count()
    }

    #[must_use]
    pub fn hidden_open(&self) -> usize {
        self.items
            .iter()
            .filter(|item| item.is_open() && !item.shown)
            .count()
    }

    #[must_use]
    pub fn first_hidden(&self, from: Option<(SamplePos, RowId)>) -> Option<RowId> {
        let hidden = || {
            self.items
                .iter()
                .filter(|item| item.is_open() && !item.shown)
        };
        match from {
            Some(from) => hidden()
                .find(|item| (item.at, item.row) > from)
                .or_else(|| hidden().next())
                .map(|item| item.row),
            None => hidden().next().map(|item| item.row),
        }
    }

    #[must_use]
    pub fn step(&self, from: Option<(SamplePos, RowId)>, step: Step) -> Option<RowId> {
        let key = |item: &&ReviewItem| (item.at, item.row);
        let stops: Vec<&ReviewItem> = self
            .items
            .iter()
            .filter(|item| item.is_open() && item.shown)
            .collect();
        let found = match (step, from) {
            (Step::Next, Some(from)) => stops.iter().find(|item| key(item) > from).copied(),
            (Step::Previous, Some(from)) => {
                stops.iter().rev().find(|item| key(item) < from).copied()
            }
            (_, None) => None,
        };
        let wrapped = match step {
            Step::Next => stops.first().copied(),
            Step::Previous => stops.last().copied(),
        };
        found.or(wrapped).map(|item| item.row)
    }

    #[must_use]
    pub fn overview(&self, length: SamplePos, cells: u32) -> Vec<OverviewMarker> {
        if cells == 0 {
            return Vec::new();
        }
        let mut marks: BTreeMap<u32, OverviewMarker> = BTreeMap::new();
        for item in &self.items {
            let kind = match (item.is_open(), item.shown) {
                (true, true) => MarkerKind::Open,
                (true, false) => MarkerKind::Hidden,
                (false, _) => MarkerKind::Checked,
            };
            let cell = cell_of(item.at.index(), length.index(), cells);
            let new = OverviewMarker {
                cell,
                row: item.row,
                kind,
                count: 1,
            };
            marks
                .entry(cell)
                .and_modify(|mark| {
                    let count = mark.count + 1;
                    if kind < mark.kind {
                        *mark = new;
                    }
                    mark.count = count;
                })
                .or_insert(new);
        }
        marks.into_values().collect()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum MarkerKind {
    Open,
    Hidden,
    Checked,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OverviewMarker {
    pub cell: u32,
    pub row: RowId,
    pub kind: MarkerKind,
    pub count: usize,
}

#[must_use]
pub fn cell_of(at: u64, length: u64, cells: u32) -> u32 {
    if cells == 0 {
        return 0;
    }
    let last = cells - 1;
    if at >= length {
        return if length == 0 { 0 } else { last };
    }
    let cell = u128::from(at) * u128::from(cells) / u128::from(length);
    u32::try_from(cell).map_or(last, |cell| cell.min(last))
}

#[cfg(kani)]
mod proofs {
    use super::*;

    #[kani::proof]
    fn a_suspect_score_has_a_reason() {
        let pace: i64 = kani::any();
        let gap: i64 = kani::any();
        let zero_length: i64 = kani::any();
        let limit = i64::MAX / 4;
        if pace >= -PACE_MEAN
            && pace <= limit - PACE_MEAN
            && gap >= -GAP_MEAN
            && gap <= limit - GAP_MEAN
            && (zero_length == -ZERO_MEAN || zero_length == ZERO_FLAG - ZERO_MEAN)
        {
            let score = Score {
                pace,
                gap,
                zero_length,
            };
            let best = score.pace.max(score.gap).max(score.zero_length);
            if score.is_suspect() {
                assert!(best > 0);
                kani::cover!(score.pace > 0 && score.gap <= 0);
            }
            kani::cover!(score.zero_length > 0 && score.is_suspect());
        }
    }

    #[kani::proof]
    fn same_place_is_symmetric() {
        let a = (kani::any::<u64>(), kani::any::<u64>());
        let b = (kani::any::<u64>(), kani::any::<u64>());
        assert_eq!(same_place(a, b), same_place(b, a));
        kani::cover!(same_place(a, b) && a != b);
    }

    #[kani::proof]
    fn one_place_never_matches_two_disjoint_places() {
        let a = (kani::any::<u64>(), kani::any::<u64>());
        let b = (kani::any::<u64>(), kani::any::<u64>());
        let c = (kani::any::<u64>(), kani::any::<u64>());
        if a.0 <= a.1 && b.0 <= b.1 && c.0 <= c.1 && b.1 <= c.0 && b != c {
            assert!(!(same_place(a, b) && same_place(a, c)));
            kani::cover!(same_place(a, b));
        }
    }

    #[kani::proof]
    fn budget_stays_between_one_and_all_rows() {
        let rows: usize = kani::any();
        if rows > 0 {
            let kept = budget(rows);
            assert!(kept >= 1);
            assert!(kept <= rows);
            kani::cover!(rows == 15 && kept == 2);
            kani::cover!(rows < 5 && kept == 1);
        }
    }

    #[kani::proof]
    fn a_cell_is_always_on_the_ruler() {
        let at: u64 = kani::any();
        let length: u64 = kani::any();
        let cells: u32 = kani::any();
        if cells > 0 {
            let cell = cell_of(at, length, cells);
            assert!(cell < cells);
            kani::cover!(at >= length && length > 0 && cell == cells - 1);
            kani::cover!(at < length && cell > 0 && cell < cells - 1);
        }
    }
}

#[cfg(test)]
#[path = "review_tests.rs"]
mod tests;
