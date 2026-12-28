//! Registered recognition terms, their readings, and the text form both the
//! engine and the session snapshot use.

use std::collections::{BTreeSet, HashMap};
use std::fmt;
use std::ops::Range;

/// The most terms one vocabulary may hold.
pub const MAX_TERMS: usize = 500;
/// The longest written form, in UTF-8 bytes.
pub const MAX_WRITTEN_BYTES: usize = 256;
/// The longest reading, in UTF-8 bytes.
pub const MAX_READING_BYTES: usize = 128;
/// The most readings one term may list.
pub const MAX_READINGS: usize = 16;
/// The longest entry line, in UTF-8 bytes.
pub const MAX_LINE_BYTES: usize = 512;
/// The longest whole keyword text, in UTF-8 bytes.
pub const MAX_KEYWORD_BYTES: usize = 16 * 1024;

const HEX: &[u8; 16] = b"0123456789abcdef";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VocabularyError {
    EmptyWritten,
    EmptyReading,
    ContainsDelimiter,
    HasWhitespace,
    ControlChar,
    Oversized,
    TooManyTerms,
    TooManyReadings,
    DuplicateWritten,
    DuplicateReading,
    Ambiguous,
    InvalidIndex,
    Damaged,
    UnsupportedVersion,
}

impl VocabularyError {
    #[must_use]
    pub const fn japanese(self) -> &'static str {
        match self {
            Self::EmptyWritten => "用語を入力してください。",
            Self::EmptyReading => "読み仮名が空です。",
            Self::ContainsDelimiter => "用語や読み仮名に = や , は使えません。",
            Self::HasWhitespace => "読み仮名に空白は使えません。",
            Self::ControlChar => "用語に改行や制御文字は使えません。",
            Self::Oversized => "用語が長すぎます。",
            Self::TooManyTerms => "登録できる用語の数を超えています。",
            Self::TooManyReadings => "読み仮名の数が多すぎます。",
            Self::DuplicateWritten => "同じ用語がすでに登録されています。",
            Self::DuplicateReading => "同じ読み仮名がすでに登録されています。",
            Self::Ambiguous => "同じ語が別の用語と読み仮名で重なっています。",
            Self::InvalidIndex => "用語の位置が正しくありません。",
            Self::Damaged => "用語ファイルの内容を読み取れません。",
            Self::UnsupportedVersion => "用語ファイルの形式に対応していません。",
        }
    }
}

impl fmt::Display for VocabularyError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.japanese())
    }
}

impl std::error::Error for VocabularyError {}

fn has_control(text: &str) -> bool {
    text.chars()
        .any(|ch| ch.is_control() || matches!(ch, '\u{2028}' | '\u{2029}'))
}

fn ascii_lower(text: &str) -> String {
    text.chars()
        .map(|ch| {
            if ch.is_ascii_uppercase() {
                ch.to_ascii_lowercase()
            } else {
                ch
            }
        })
        .collect()
}

/// One registered term: its written form and optional readings that map to it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Term {
    written: String,
    readings: Vec<String>,
}

impl Term {
    /// Builds a term from its written form and optional readings.
    ///
    /// # Errors
    ///
    /// Returns a [`VocabularyError`] when either part is empty, contains a
    /// delimiter, control character, or forbidden whitespace, or is too long.
    pub fn new(
        written: impl Into<String>,
        readings: impl IntoIterator<Item = impl Into<String>>,
    ) -> Result<Self, VocabularyError> {
        let written = written.into().trim().to_owned();
        validate_written(&written)?;
        let readings: Vec<String> = readings
            .into_iter()
            .map(|reading| reading.into().trim().to_owned())
            .collect();
        if readings.len() > MAX_READINGS {
            return Err(VocabularyError::TooManyReadings);
        }
        let mut seen = BTreeSet::new();
        for reading in &readings {
            validate_reading(reading)?;
            let key = ascii_lower(reading);
            if key == ascii_lower(&written) {
                return Err(VocabularyError::Ambiguous);
            }
            if !seen.insert(key) {
                return Err(VocabularyError::DuplicateReading);
            }
        }
        Ok(Self { written, readings })
    }

    /// Parses one `written=reading,reading` entry. With no `=`, the term has
    /// no readings.
    ///
    /// # Errors
    ///
    /// Returns a [`VocabularyError`] for a malformed, ambiguous, control, or
    /// oversized entry.
    pub fn parse(text: &str) -> Result<Self, VocabularyError> {
        if text.len() > MAX_LINE_BYTES {
            return Err(VocabularyError::Oversized);
        }
        if has_control(text) {
            return Err(VocabularyError::ControlChar);
        }
        let (written, readings) = match text.split_once('=') {
            Some((written, rest)) => {
                if written.contains('=') || rest.contains('=') {
                    return Err(VocabularyError::ContainsDelimiter);
                }
                let values: Vec<String> = rest.split(',').map(str::to_owned).collect();
                if values.iter().any(|value| value.trim().is_empty()) {
                    return Err(VocabularyError::EmptyReading);
                }
                (written, values)
            }
            None => (text, Vec::new()),
        };
        if written.contains(',') {
            return Err(VocabularyError::ContainsDelimiter);
        }
        if readings.iter().any(|reading| reading.contains(',')) {
            return Err(VocabularyError::ContainsDelimiter);
        }
        Self::new(written.trim(), readings)
    }

    #[must_use]
    pub fn written(&self) -> &str {
        &self.written
    }

    #[must_use]
    pub fn readings(&self) -> &[String] {
        &self.readings
    }

    /// The canonical single-line form: `written=reading,reading` or `written`.
    #[must_use]
    pub fn encode_line(&self) -> String {
        if self.readings.is_empty() {
            self.written.clone()
        } else {
            format!("{}={}", self.written, self.readings.join(","))
        }
    }
}

fn validate_written(written: &str) -> Result<(), VocabularyError> {
    if written.is_empty() {
        return Err(VocabularyError::EmptyWritten);
    }
    if written.len() > MAX_WRITTEN_BYTES {
        return Err(VocabularyError::Oversized);
    }
    if has_control(written) {
        return Err(VocabularyError::ControlChar);
    }
    if written.contains('=') || written.contains(',') {
        return Err(VocabularyError::ContainsDelimiter);
    }
    Ok(())
}

fn validate_reading(reading: &str) -> Result<(), VocabularyError> {
    if reading.is_empty() {
        return Err(VocabularyError::EmptyReading);
    }
    if reading.len() > MAX_READING_BYTES {
        return Err(VocabularyError::Oversized);
    }
    if has_control(reading) {
        return Err(VocabularyError::ControlChar);
    }
    if reading.contains('=') || reading.contains(',') {
        return Err(VocabularyError::ContainsDelimiter);
    }
    if reading.chars().any(char::is_whitespace) {
        return Err(VocabularyError::HasWhitespace);
    }
    Ok(())
}

/// An occurrence of a vocabulary term's alias, reading, or case variant in a
/// row, with the replacement range in UTF-8 bytes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GlossaryMatch {
    pub range: Range<usize>,
    pub written: String,
}

/// A validated list of terms. Its order is the order the user entered them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Vocabulary {
    terms: Vec<Term>,
}

impl Vocabulary {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Builds a vocabulary while checking every cross-term ambiguity.
    ///
    /// # Errors
    ///
    /// Returns a [`VocabularyError`] when two terms share a written form or
    /// reading, or when a reading collides with another term's written form.
    pub fn from_terms(terms: Vec<Term>) -> Result<Self, VocabularyError> {
        if terms.len() > MAX_TERMS {
            return Err(VocabularyError::TooManyTerms);
        }
        let mut written = BTreeSet::new();
        let mut readings = BTreeSet::new();
        let mut patterns = BTreeSet::new();
        for term in &terms {
            let key = ascii_lower(term.written());
            if !written.insert(key.clone()) {
                return Err(VocabularyError::DuplicateWritten);
            }
        }
        for term in &terms {
            let key = ascii_lower(term.written());
            for reading in term.readings() {
                let reading_key = ascii_lower(reading);
                if written.contains(&reading_key) || !patterns.insert(reading_key.clone()) {
                    return Err(VocabularyError::Ambiguous);
                }
                if !readings.insert(reading_key) {
                    return Err(VocabularyError::DuplicateReading);
                }
            }
            if !patterns.insert(key) {
                return Err(VocabularyError::Ambiguous);
            }
        }
        let vocabulary = Self { terms };
        if vocabulary.encode().len() > MAX_KEYWORD_BYTES {
            return Err(VocabularyError::Oversized);
        }
        Ok(vocabulary)
    }

    /// Parses a newline-separated list of `written=reading,reading` entries.
    /// Blank lines are ignored, as the engine ignores them.
    ///
    /// # Errors
    ///
    /// Returns a [`VocabularyError`] for any malformed line or duplicate.
    pub fn decode(text: &str) -> Result<Self, VocabularyError> {
        let mut terms = Vec::new();
        for line in text.lines() {
            if line.trim().is_empty() {
                continue;
            }
            terms.push(Term::parse(line)?);
        }
        Self::from_terms(terms)
    }

    /// The canonical text sent as the engine's `keywords` option, one entry
    /// per line.
    #[must_use]
    pub fn encode(&self) -> String {
        self.terms
            .iter()
            .map(Term::encode_line)
            .collect::<Vec<String>>()
            .join("\n")
    }

    /// The exact text sent as the engine's `keywords` option. Mixed into a
    /// resume identity so any change to what the engine receives changes the
    /// key.
    #[must_use]
    pub fn canonical_key(&self) -> String {
        self.encode()
    }

    #[must_use]
    pub fn terms(&self) -> &[Term] {
        &self.terms
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.terms.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.terms.is_empty()
    }

    pub fn add(&mut self, term: Term) -> Result<(), VocabularyError> {
        let mut terms = self.terms.clone();
        terms.push(term);
        *self = Self::from_terms(terms)?;
        Ok(())
    }

    pub fn replace(&mut self, index: usize, term: Term) -> Result<(), VocabularyError> {
        let Some(slot) = self.terms.get_mut(index) else {
            return Err(VocabularyError::InvalidIndex);
        };
        let previous = std::mem::replace(slot, term);
        if let Err(error) = Self::from_terms(self.terms.clone()) {
            self.terms[index] = previous;
            return Err(error);
        }
        Ok(())
    }

    pub fn remove(&mut self, index: usize) -> Result<Term, VocabularyError> {
        if index >= self.terms.len() {
            return Err(VocabularyError::InvalidIndex);
        }
        Ok(self.terms.remove(index))
    }

    /// The signed on-disk form used by the session library.
    #[must_use]
    pub fn encode_stored(&self) -> String {
        let mut body = String::new();
        push_line(&mut body, "version", "1");
        push_line(&mut body, "count", &self.terms.len().to_string());
        for (index, term) in self.terms.iter().enumerate() {
            push_line(
                &mut body,
                &format!("term.{index}"),
                &escape(&term.encode_line()),
            );
        }
        sign(body)
    }

    /// Reads the signed on-disk form.
    ///
    /// # Errors
    ///
    /// Returns [`VocabularyError::UnsupportedVersion`] for another version and
    /// [`VocabularyError::Damaged`] for damaged or invalid contents.
    pub fn decode_stored(text: &str) -> Result<Self, VocabularyError> {
        let (body, _) = split_signed(text).map_err(|()| VocabularyError::Damaged)?;
        let mut fields = parse_fields(body).map_err(|()| VocabularyError::Damaged)?;
        match take(&mut fields, "version")? {
            "1" => {}
            _ => return Err(VocabularyError::UnsupportedVersion),
        }
        let count = take(&mut fields, "count")?
            .parse::<usize>()
            .map_err(|_| VocabularyError::Damaged)?;
        if count > MAX_TERMS {
            return Err(VocabularyError::Damaged);
        }
        let mut terms = Vec::with_capacity(count);
        for index in 0..count {
            let value = take(&mut fields, &format!("term.{index}"))?;
            let line = unescape(value).map_err(|()| VocabularyError::Damaged)?;
            terms.push(Term::parse(&line).map_err(|_| VocabularyError::Damaged)?);
        }
        if !fields.is_empty() {
            return Err(VocabularyError::Damaged);
        }
        Self::from_terms(terms).map_err(|_| VocabularyError::Damaged)
    }

    /// Compiles the term patterns once so many rows can be matched against
    /// the same vocabulary without rebuilding them per call.
    #[must_use]
    pub fn compile(&self) -> CompiledVocabulary {
        let mut compiled = CompiledVocabulary::default();
        let mut order = 0_usize;
        for (term_index, term) in self.terms.iter().enumerate() {
            compiled.written.push(term.written().to_owned());
            let mut patterns: Vec<&str> = Vec::with_capacity(term.readings().len() + 1);
            patterns.push(term.written());
            patterns.extend(term.readings().iter().map(String::as_str));
            for pattern in patterns {
                if pattern.is_empty() {
                    continue;
                }
                let chars: Vec<char> = pattern.chars().collect();
                let normalized: Vec<char> = chars.iter().copied().map(normalized_char).collect();
                let first = chars[0];
                let last = chars[chars.len() - 1];
                let japanese = chars.iter().copied().any(is_japanese_word_char);
                let pattern_index = compiled.patterns.len();
                compiled
                    .by_first
                    .entry(normalized[0])
                    .or_default()
                    .push(pattern_index);
                compiled.patterns.push(CompiledPattern {
                    term: term_index,
                    order,
                    normalized,
                    first,
                    last,
                    japanese,
                });
                order += 1;
            }
        }
        compiled
    }

    /// Finds places in `text` that should become a registered term's written
    /// form: explicit readings, aliases, and ASCII case variants. Matches
    /// already in the exact written form are skipped, overlapping matches keep
    /// the longest, and byte ranges always fall on character boundaries.
    #[must_use]
    pub fn matches(&self, text: &str) -> Vec<GlossaryMatch> {
        self.compile().matches(text)
    }
}

#[derive(Clone, Debug)]
struct CompiledPattern {
    term: usize,
    order: usize,
    normalized: Vec<char>,
    first: char,
    last: char,
    japanese: bool,
}

/// A vocabulary compiled once for matching many rows.
#[derive(Clone, Debug, Default)]
pub struct CompiledVocabulary {
    written: Vec<String>,
    patterns: Vec<CompiledPattern>,
    by_first: HashMap<char, Vec<usize>>,
}

impl CompiledVocabulary {
    /// Finds the same matches as [`Vocabulary::matches`] using the compiled
    /// patterns.
    #[must_use]
    pub fn matches(&self, text: &str) -> Vec<GlossaryMatch> {
        let text_chars: Vec<(usize, char)> = text.char_indices().collect();
        if text_chars.is_empty() || self.patterns.is_empty() {
            return Vec::new();
        }
        let normalized_text: Vec<char> = text_chars
            .iter()
            .map(|&(_, ch)| normalized_char(ch))
            .collect();
        let mut candidates: Vec<(Range<usize>, usize, bool, usize)> = Vec::new();
        for (start, &(start_byte, _)) in text_chars.iter().enumerate() {
            let Some(pattern_indices) = self.by_first.get(&normalized_text[start]) else {
                continue;
            };
            for &pattern_index in pattern_indices {
                let pattern = &self.patterns[pattern_index];
                let end_index = start + pattern.normalized.len();
                if end_index > text_chars.len()
                    || normalized_text[start..end_index] != pattern.normalized[..]
                {
                    continue;
                }
                let previous = start.checked_sub(1).map(|index| text_chars[index].1);
                let next = text_chars.get(end_index).map(|&(_, ch)| ch);
                if !boundary_before_ok(previous, pattern.first, pattern.japanese)
                    || !boundary_after_ok(next, pattern.last, pattern.japanese)
                {
                    continue;
                }
                let end_byte = if end_index < text_chars.len() {
                    text_chars[end_index].0
                } else {
                    text.len()
                };
                let range = start_byte..end_byte;
                let written = &self.written[pattern.term];
                let already = &text[range.clone()] == written.as_str();
                candidates.push((range, pattern.term, already, pattern.order));
            }
        }
        candidates.sort_by(
            |(a_range, _, a_already, a_order), (b_range, _, b_already, b_order)| {
                b_range
                    .len()
                    .cmp(&a_range.len())
                    .then_with(|| a_range.start.cmp(&b_range.start))
                    .then_with(|| b_already.cmp(a_already))
                    .then_with(|| a_order.cmp(b_order))
            },
        );
        let mut accepted: Vec<(Range<usize>, usize, bool)> = Vec::new();
        for (range, term, already, _) in candidates {
            if accepted
                .iter()
                .any(|(accepted_range, _, _)| ranges_overlap(accepted_range, &range))
            {
                continue;
            }
            accepted.push((range, term, already));
        }
        accepted.sort_by_key(|(range, _, _)| range.start);
        accepted
            .into_iter()
            .filter(|(_, _, already)| !already)
            .map(|(range, term, _)| GlossaryMatch {
                range,
                written: self.written[term].clone(),
            })
            .collect()
    }
}

fn ranges_overlap(a: &Range<usize>, b: &Range<usize>) -> bool {
    a.start < b.end && b.start < a.end
}

fn normalized_char(ch: char) -> char {
    if ('\u{3041}'..='\u{3096}').contains(&ch) {
        char::from_u32(ch as u32 + 0x60).unwrap_or(ch)
    } else if ch.is_ascii_uppercase() {
        ch.to_ascii_lowercase()
    } else {
        ch
    }
}

fn is_japanese_word_char(ch: char) -> bool {
    matches!(
        ch,
        '\u{3040}'..='\u{309f}'
            | '\u{30a0}'..='\u{30ff}'
            | '\u{31f0}'..='\u{31ff}'
            | '\u{3400}'..='\u{4dbf}'
            | '\u{4e00}'..='\u{9fff}'
            | '\u{f900}'..='\u{faff}'
            | '\u{ff66}'..='\u{ff9d}'
            | '々'
            | '〆'
            | '〇'
    )
}

fn is_particle_before(ch: char) -> bool {
    matches!(
        ch,
        'は' | 'が'
            | 'を'
            | 'に'
            | 'で'
            | 'と'
            | 'も'
            | 'へ'
            | 'や'
            | 'の'
            | 'か'
            | 'ね'
            | 'よ'
            | 'な'
            | 'さ'
            | 'だ'
            | 'わ'
            | 'え'
            | 'ろ'
            | 'ず'
            | 'ば'
            | 'ら'
            | 'り'
            | 'ど'
            | 'っ'
            | 'て'
            | 'け'
            | 'し'
    )
}

fn is_particle_after(ch: char) -> bool {
    matches!(
        ch,
        'は' | 'が'
            | 'を'
            | 'に'
            | 'で'
            | 'と'
            | 'も'
            | 'へ'
            | 'や'
            | 'の'
            | 'か'
            | 'ね'
            | 'よ'
            | 'な'
            | 'さ'
            | 'だ'
            | 'わ'
            | 'え'
            | 'ろ'
            | 'ず'
            | 'ば'
            | 'ま'
            | 'し'
            | 'け'
            | 'ど'
            | 'り'
            | 'っ'
    )
}

fn boundary_before_ok(ch: Option<char>, first: char, japanese: bool) -> bool {
    let Some(ch) = ch else {
        return true;
    };
    if first.is_ascii_alphabetic() && (ch.is_ascii_alphabetic() || ch == '_') {
        return false;
    }
    if japanese && is_japanese_word_char(ch) && !is_particle_before(ch) {
        return false;
    }
    true
}

fn boundary_after_ok(ch: Option<char>, last: char, japanese: bool) -> bool {
    let Some(ch) = ch else {
        return true;
    };
    if last.is_ascii_alphabetic() && (ch.is_ascii_alphabetic() || ch == '_') {
        return false;
    }
    if japanese && is_japanese_word_char(ch) && !is_particle_after(ch) {
        return false;
    }
    true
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

fn parse_fields(body: &str) -> Result<std::collections::BTreeMap<&str, &str>, ()> {
    let body = body.strip_suffix('\n').ok_or(())?;
    if body.is_empty() {
        return Err(());
    }
    let mut fields = std::collections::BTreeMap::new();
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

fn take<'a>(
    fields: &mut std::collections::BTreeMap<&'a str, &'a str>,
    key: &str,
) -> Result<&'a str, VocabularyError> {
    fields.remove(key).ok_or(VocabularyError::Damaged)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entries_round_trip_in_written_equals_readings_form() {
        let term = Term::parse(" 光の玉 = ヒカリノタマ , ヒカリ ").expect("term");
        assert_eq!(term.written(), "光の玉");
        assert_eq!(term.readings(), ["ヒカリノタマ", "ヒカリ"]);
        assert_eq!(term.encode_line(), "光の玉=ヒカリノタマ,ヒカリ");
        let plain = Term::parse("Wi-Fi").expect("plain");
        assert!(plain.readings().is_empty());
        assert_eq!(plain.encode_line(), "Wi-Fi");
        let vocabulary =
            Vocabulary::decode("Wi-Fi\r\n光の玉=ヒカリノタマ,ヒカリ\r\n").expect("decode");
        assert_eq!(vocabulary.encode(), "Wi-Fi\n光の玉=ヒカリノタマ,ヒカリ");
        assert_eq!(
            Vocabulary::decode(&vocabulary.encode()),
            Ok(vocabulary.clone())
        );
        assert_eq!(
            Vocabulary::decode_stored(&vocabulary.encode_stored()),
            Ok(vocabulary)
        );
    }

    #[test]
    fn malformed_ambiguous_control_and_oversized_entries_are_refused() {
        for (text, expected) in [
            ("", VocabularyError::EmptyWritten),
            ("   ", VocabularyError::EmptyWritten),
            ("A=", VocabularyError::EmptyReading),
            ("A=x,,y", VocabularyError::EmptyReading),
            ("A,B", VocabularyError::ContainsDelimiter),
            ("A=x=y", VocabularyError::ContainsDelimiter),
            ("A=x y", VocabularyError::HasWhitespace),
            ("A\nB", VocabularyError::ControlChar),
            ("A\u{0}B", VocabularyError::ControlChar),
            ("A\u{2028}B", VocabularyError::ControlChar),
        ] {
            assert_eq!(Term::parse(text), Err(expected), "{text:?}");
        }
        let long = "あ".repeat(MAX_WRITTEN_BYTES);
        assert_eq!(Term::parse(&long), Err(VocabularyError::Oversized));
        let many = (0..=MAX_READINGS)
            .map(|index| format!("よ{index}"))
            .collect::<Vec<_>>()
            .join(",");
        assert_eq!(
            Term::parse(&format!("語={many}")),
            Err(VocabularyError::TooManyReadings)
        );
        let a = Term::parse("API").expect("a");
        let duplicate = Term::parse("api").expect("duplicate");
        assert_eq!(
            Vocabulary::from_terms(vec![a.clone(), duplicate]),
            Err(VocabularyError::DuplicateWritten)
        );
        let alias = Term::parse("API=エーピーアイ").expect("alias");
        let other = Term::parse("エーピーアイ").expect("other");
        assert_eq!(
            Vocabulary::from_terms(vec![alias, other]),
            Err(VocabularyError::Ambiguous)
        );
        let twice = Term::parse("X=エックス,エックス").expect_err("duplicate reading");
        assert_eq!(twice, VocabularyError::DuplicateReading);
        let same = Term::parse("X=x").expect_err("same reading");
        assert_eq!(same, VocabularyError::Ambiguous);
    }

    #[test]
    fn canonical_key_keeps_exact_engine_encoding() {
        let upper = Vocabulary::decode("Wi-Fi\n光の玉=ヒカリノタマ,ヒカリ").expect("vocab");
        let lower = Vocabulary::decode("wi-fi\n光の玉=ヒカリノタマ,ヒカリ").expect("vocab");
        let reordered = Vocabulary::decode("光の玉=ヒカリ,ヒカリノタマ\nWi-Fi").expect("vocab");
        let lower_reading = Vocabulary::decode("Wi-Fi\n光の玉=ひかりのたま,ヒカリ").expect("vocab");
        assert_eq!(upper.canonical_key(), upper.encode());
        assert_ne!(upper.canonical_key(), lower.canonical_key());
        assert_ne!(upper.canonical_key(), reordered.canonical_key());
        assert_ne!(upper.canonical_key(), lower_reading.canonical_key());
        assert_eq!(Vocabulary::new().canonical_key(), "");
    }

    #[test]
    fn stored_text_refuses_damage_and_other_versions() {
        let vocabulary = Vocabulary::decode("Wi-Fi\n光の玉=ヒカリノタマ").expect("vocab");
        let stored = vocabulary.encode_stored();
        let (body, _) = split_signed(&stored).expect("signed");
        assert_eq!(
            Vocabulary::decode_stored(&sign(body.replace("version=1", "version=2"))),
            Err(VocabularyError::UnsupportedVersion)
        );
        for altered in [
            sign(body.replace("count=2", "count=3")),
            sign(body.replace("count=2", "count=x")),
            sign(body.replace("term.0=Wi-Fi", "term.0=")),
            sign(body.replace("term.0=Wi-Fi", "term.0=A%0aB")),
            stored.replace("checksum=", "checksum=0"),
            stored[..stored.len() - 2].to_owned(),
        ] {
            assert!(Vocabulary::decode_stored(&altered).is_err(), "{altered}");
        }
        let mut too_many = Vocabulary::new();
        for index in 0..MAX_TERMS {
            too_many
                .add(Term::parse(&format!("語{index}")).expect("term"))
                .expect("add");
        }
        assert_eq!(
            too_many.add(Term::parse("あふれ").expect("term")),
            Err(VocabularyError::TooManyTerms)
        );
    }

    #[test]
    fn matches_prefer_longest_skip_correct_and_use_japanese_byte_ranges() {
        let vocabulary = Vocabulary::decode("Wi-Fi\n光の玉=ヒカリノタマ,ヒカリ\nAPI=エーピーアイ")
            .expect("vocab");
        let text = "彼はwi-fiとヒカリノタマ、それからヒカリとapi、Wi-Fiは正しい。";
        let found = vocabulary.matches(text);
        let pairs: Vec<(&str, &str)> = found
            .iter()
            .map(|item| (&text[item.range.clone()], item.written.as_str()))
            .collect();
        assert_eq!(
            pairs,
            vec![
                ("wi-fi", "Wi-Fi"),
                ("ヒカリノタマ", "光の玉"),
                ("ヒカリ", "光の玉"),
                ("api", "API"),
            ]
        );
        for item in &found {
            assert!(text.is_char_boundary(item.range.start));
            assert!(text.is_char_boundary(item.range.end));
            assert_ne!(&text[item.range.clone()], item.written);
        }
        assert!(vocabulary.matches("Wi-Fiと光の玉とAPI").is_empty());
    }

    #[test]
    fn compiled_patterns_are_reusable_across_rows() {
        let vocabulary = Vocabulary::decode("Wi-Fi\n光の玉=ヒカリノタマ,ヒカリ\nAPI=エーピーアイ")
            .expect("vocab");
        let compiled = vocabulary.compile();
        for text in [
            "彼はwi-fiとヒカリノタマ、それからヒカリとapi、Wi-Fiは正しい。",
            "APIとエーピーアイと光の玉。",
            "何もない",
            "",
        ] {
            assert_eq!(compiled.matches(text), vocabulary.matches(text), "{text}");
        }
    }
}

#[cfg(test)]
mod boundary_tests {
    use super::*;

    fn pairs<'a>(vocabulary: &Vocabulary, text: &'a str) -> Vec<(&'a str, String)> {
        vocabulary
            .matches(text)
            .into_iter()
            .map(|item| (&text[item.range], item.written))
            .collect()
    }

    #[test]
    fn readings_do_not_match_inside_japanese_words_or_latin_partials() {
        let vocabulary = Vocabulary::decode("都市=トシ\n意味=イミ\nkm\nAPI").expect("vocab");
        let text = "第一公用語として、ジェイミーはrapidとskmとkmhと10kmと10KM、api、トシの都市、イミがある。";
        assert_eq!(
            pairs(&vocabulary, text),
            vec![
                ("KM", "km".to_owned()),
                ("api", "API".to_owned()),
                ("トシ", "都市".to_owned()),
                ("イミ", "意味".to_owned()),
            ]
        );
        assert!(pairs(&vocabulary, "として ジェイミー rapid skm kmh").is_empty());
    }

    #[test]
    fn legitimate_adjacent_particles_and_kana_readings_still_match() {
        let vocabulary = Vocabulary::decode("都市=トシ\n光の玉=ヒカリノタマ").expect("vocab");
        let text =
            "としは、としの、のとし、トシから、ヒカリノタマは、のヒカリノタマ、ヒカリノタマ。";
        assert_eq!(
            pairs(&vocabulary, text),
            vec![
                ("とし", "都市".to_owned()),
                ("とし", "都市".to_owned()),
                ("とし", "都市".to_owned()),
                ("トシ", "都市".to_owned()),
                ("ヒカリノタマ", "光の玉".to_owned()),
                ("ヒカリノタマ", "光の玉".to_owned()),
                ("ヒカリノタマ", "光の玉".to_owned()),
            ]
        );
    }
}
