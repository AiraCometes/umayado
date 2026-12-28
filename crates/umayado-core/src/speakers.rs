use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::ops::Range;

use crate::{RATE, SPEECH_PAD_MS, SamplePos, Span};

/// A stretch the diarization model gave to one speaker, by the model's number.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Turn {
    pub span: Span,
    pub speaker: u32,
}

/// When a piece of a text was said. The piece ends at byte `text_end`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Token {
    pub span: Span,
    pub text_end: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Recognition {
    text: String,
    tokens: Vec<Token>,
}

impl From<String> for Recognition {
    fn from(text: String) -> Self {
        Self {
            text,
            tokens: Vec::new(),
        }
    }
}

impl Recognition {
    /// `None` unless the tokens end at rising character boundaries and leave
    /// only blanks after the last one.
    #[must_use]
    pub fn new(text: String, tokens: Vec<Token>) -> Option<Self> {
        let mut at = 0;
        for token in &tokens {
            if token.text_end <= at || !text.is_char_boundary(token.text_end) {
                return None;
            }
            at = token.text_end;
        }
        (tokens.is_empty() || text[at..].trim().is_empty()).then_some(Self { text, tokens })
    }

    /// The text with the times of its pieces, or without any times when the
    /// pieces do not spell it.
    #[must_use]
    pub fn from_pieces(text: String, pieces: &[(Span, String)]) -> Self {
        let mut tokens = Vec::with_capacity(pieces.len());
        let mut at = 0;
        for (span, piece) in pieces {
            let piece = piece.trim();
            if piece.is_empty() {
                continue;
            }
            let rest = text[at..].trim_start();
            if !rest.starts_with(piece) {
                return Self::from(text);
            }
            at = text.len() - rest.len() + piece.len();
            tokens.push(Token {
                span: *span,
                text_end: at,
            });
        }
        if text[at..].trim().is_empty() {
            Self { text, tokens }
        } else {
            Self::from(text)
        }
    }

    #[must_use]
    pub fn text(&self) -> &str {
        &self.text
    }

    #[must_use]
    pub fn tokens(&self) -> &[Token] {
        &self.tokens
    }

    #[must_use]
    pub fn is_blank(&self) -> bool {
        self.text.trim().is_empty()
    }

    fn sentences(&self, region: Span) -> Vec<(Range<usize>, Span)> {
        let mut sentences = Vec::new();
        let mut start = 0;
        let mut said: Option<Span> = None;
        for token in &self.tokens {
            let span = said.map_or(token.span, |said| said.hull(token.span));
            if ends_sentence(&self.text, token.text_end) {
                sentences.push((start..token.text_end, span));
                start = token.text_end;
                said = None;
            } else {
                said = Some(span);
            }
        }
        let said = said.unwrap_or_else(|| without_padding(region));
        sentences.push((start..self.text.len(), said));
        sentences
    }
}

/// Whether `text` has a sentence boundary before its end, as the transcript's
/// sentence splitter sees one.
#[must_use]
pub fn has_internal_sentence_boundary(text: &str) -> bool {
    let mut boundaries = text.char_indices().skip(1);
    boundaries.any(|(at, _)| ends_sentence(text, at))
}

/// Checks for a sentence break at a UTF-8 byte offset in the transcript.
#[must_use]
pub fn ends_sentence(text: &str, at: usize) -> bool {
    let stop = |c: char| matches!(c, '。' | '！' | '？' | '!' | '?');
    let closing =
        |c: char| matches!(c, '」' | '』' | '）' | ')' | '】' | '》' | '〉') || c.is_whitespace();
    let Some((before, after)) = text.split_at_checked(at) else {
        return false;
    };
    before.trim_end_matches(closing).ends_with(stop)
        && after
            .trim_start()
            .chars()
            .next()
            .is_some_and(|next| !stop(next) && !closing(next))
}

fn without_padding(region: Span) -> Span {
    const PAD: u64 = SPEECH_PAD_MS as u64 * RATE as u64 / 1_000;
    if region.samples() > 2 * PAD {
        Span::new(region.start().after(PAD), region.end().before(PAD)).unwrap_or(region)
    } else {
        region
    }
}

const MIN_COVERAGE_PERCENT: u64 = 50;
const MIN_OVERLAP_PERCENT: u64 = 20;
const MIN_PARTICIPATION_PERCENT: u64 = 10;
const MIN_DOMINANCE_PERCENT: u64 = 80;

fn at_least(part: u64, whole: u64, percent: u64) -> bool {
    u128::from(part) * 100 >= u128::from(whole) * u128::from(percent)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Speech {
    sentence: u64,
    covered: u64,
    overlapped: u64,
}

impl Speech {
    fn is_sparse(self) -> bool {
        self.covered == 0 || !at_least(self.covered, self.sentence, MIN_COVERAGE_PERCENT)
    }

    fn is_overlap(self) -> bool {
        at_least(self.overlapped, self.covered, MIN_OVERLAP_PERCENT)
    }

    fn is_mostly(self, talk: u64) -> bool {
        at_least(talk, self.covered, MIN_DOMINANCE_PERCENT)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Voice {
    One(u32),
    Several(Vec<u32>),
    Unknown,
}

#[derive(Clone, Copy, Default)]
struct Talk {
    total: u64,
    shared: u64,
}

fn voice(sentence: Span, turns: &[Turn]) -> Voice {
    let mut cuts = BTreeSet::from([sentence.start(), sentence.end()]);
    for turn in turns {
        cuts.extend(
            [turn.span.start(), turn.span.end()]
                .into_iter()
                .filter(|at| (sentence.start()..sentence.end()).contains(at)),
        );
    }
    let mut speech = Speech {
        sentence: sentence.samples(),
        covered: 0,
        overlapped: 0,
    };
    let mut talks: BTreeMap<u32, Talk> = BTreeMap::new();
    for (&from, &to) in cuts.iter().zip(cuts.iter().skip(1)) {
        let samples = to.since(from);
        let speaking: BTreeSet<u32> = turns
            .iter()
            .filter(|turn| turn.span.start() <= from && to <= turn.span.end())
            .map(|turn| turn.speaker)
            .collect();
        let shared = if speaking.len() > 1 { samples } else { 0 };
        if !speaking.is_empty() {
            speech.covered += samples;
        }
        speech.overlapped += shared;
        for speaker in speaking {
            let talk = talks.entry(speaker).or_default();
            talk.total += samples;
            talk.shared += shared;
        }
    }

    if speech.is_sparse() {
        return Voice::Unknown;
    }
    if speech.is_overlap() {
        let together: Vec<u32> = talks
            .into_iter()
            .filter(|(_, talk)| at_least(talk.shared, speech.overlapped, MIN_PARTICIPATION_PERCENT))
            .map(|(speaker, _)| speaker)
            .collect();
        return if together.len() > 1 {
            Voice::Several(together)
        } else {
            Voice::Unknown
        };
    }
    talks
        .into_iter()
        .find(|(_, talk)| speech.is_mostly(talk.total))
        .map_or(Voice::Unknown, |(speaker, _)| Voice::One(speaker))
}

fn renumber_by_turn_history(turns: &[Turn]) -> Vec<Turn> {
    let mut spoken: BTreeMap<u32, Vec<Turn>> = BTreeMap::new();
    for turn in turns {
        spoken.entry(turn.speaker).or_default().push(*turn);
    }
    let mut speakers: Vec<_> = spoken.into_values().collect();
    for group in &mut speakers {
        group.sort_unstable_by_key(|turn| (turn.span.start(), turn.span.end()));
    }
    speakers.sort_unstable_by(|a, b| {
        a.iter()
            .map(|turn| (turn.span.start(), turn.span.end()))
            .cmp(b.iter().map(|turn| (turn.span.start(), turn.span.end())))
    });
    let mut renumbered: Vec<Turn> = speakers
        .into_iter()
        .zip(0..)
        .flat_map(|(group, speaker)| {
            group.into_iter().map(move |turn| Turn {
                span: turn.span,
                speaker,
            })
        })
        .collect();
    renumbered.sort_unstable_by_key(|turn| (turn.span.start(), turn.span.end(), turn.speaker));
    renumbered
}

/// Who a line belongs to. Speakers are numbered from 1 in the order the
/// transcript names them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SpeakerLabel {
    Single(usize),
    /// Several people talking at once, by rising number.
    Overlap(Vec<usize>),
    Unknown,
}

impl fmt::Display for SpeakerLabel {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unknown => formatter.write_str("不明"),
            Self::Single(number) => write!(formatter, "話者{number}"),
            Self::Overlap(numbers) => {
                let names: Vec<String> = numbers.iter().map(|n| format!("話者{n}")).collect();
                write!(formatter, "重複: {}", names.join(", "))
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AttributedLine {
    /// When it was said, from the times of its tokens, or from its region when
    /// the text has none.
    pub span: Span,
    pub speaker: SpeakerLabel,
    pub text: String,
    pub tokens: Vec<Token>,
}

impl AttributedLine {
    /// The line as the transcript writes it, before [`single_line`].
    #[must_use]
    pub fn format_txt(&self) -> String {
        format!("[{}] {}", self.speaker, self.text)
    }
}

/// `text` with every line break as a space, since a transcript holds one
/// utterance per line.
#[must_use]
pub fn single_line(text: &str) -> String {
    text.replace(['\n', '\r'], " ")
}

/// Attributes regions to speakers, numbering the speakers as it names them, so
/// the regions must come in transcript order.
#[derive(Clone, Debug)]
pub struct Labels {
    turns: Vec<Turn>,
    latest_ends: Vec<SamplePos>,
    named: Vec<u32>,
}

impl Labels {
    #[must_use]
    pub fn new(turns: &[Turn]) -> Self {
        let turns = renumber_by_turn_history(turns);
        let mut latest = SamplePos::ZERO;
        let latest_ends = turns
            .iter()
            .map(|turn| {
                latest = latest.max(turn.span.end());
                latest
            })
            .collect();
        Self {
            turns,
            latest_ends,
            named: Vec::new(),
        }
    }

    pub fn lines(&mut self, region: Span, heard: &Recognition) -> Vec<String> {
        self.attribute(region, heard)
            .iter()
            .map(AttributedLine::format_txt)
            .collect()
    }

    /// The region's lines, or none when its text is blank.
    pub fn attribute(&mut self, region: Span, heard: &Recognition) -> Vec<AttributedLine> {
        if heard.is_blank() {
            return Vec::new();
        }
        let end = self
            .turns
            .partition_point(|turn| turn.span.start() < region.end());
        let begin = self.latest_ends[..end].partition_point(|&latest| latest <= region.start());
        let near: Vec<Turn> = self.turns[begin..end]
            .iter()
            .filter(|turn| turn.span.overlaps(region))
            .copied()
            .collect();
        let mut lines: Vec<(Voice, Span, Range<usize>)> = Vec::new();
        for (part, said) in heard.sentences(region) {
            let voice = voice(said, &near);
            match lines.last_mut() {
                Some((Voice::One(last), span, line)) if voice == Voice::One(*last) => {
                    *span = span.hull(said);
                    line.end = part.end;
                }
                _ => lines.push((voice, said, part)),
            }
        }
        lines
            .into_iter()
            .map(|(voice, span, part)| {
                let start = part.start;
                let end = part.end;
                let raw = &heard.text[part];
                let text = raw.trim().to_owned();
                let lead = raw.len() - raw.trim_start().len();
                let mut tokens = Vec::new();
                let mut at = 0;
                for token in heard.tokens().iter().filter(|token| token.text_end <= end) {
                    let text_end = token
                        .text_end
                        .saturating_sub(start)
                        .saturating_sub(lead)
                        .min(text.len());
                    if text_end > at {
                        tokens.push(Token {
                            span: token.span,
                            text_end,
                        });
                        at = text_end;
                    }
                }
                AttributedLine {
                    span,
                    speaker: self.name(&voice),
                    text,
                    tokens,
                }
            })
            .collect()
    }

    fn name(&mut self, voice: &Voice) -> SpeakerLabel {
        match voice {
            Voice::Unknown => SpeakerLabel::Unknown,
            Voice::One(speaker) => SpeakerLabel::Single(self.number(*speaker)),
            Voice::Several(speakers) => {
                let mut numbers: Vec<usize> = speakers
                    .iter()
                    .map(|speaker| self.number(*speaker))
                    .collect();
                numbers.sort_unstable();
                SpeakerLabel::Overlap(numbers)
            }
        }
    }

    fn number(&mut self, speaker: u32) -> usize {
        let index = self.named.iter().position(|named| *named == speaker);
        index.unwrap_or_else(|| {
            self.named.push(speaker);
            self.named.len() - 1
        }) + 1
    }
}

#[cfg(kani)]
mod proofs {
    use super::*;

    fn any_speech() -> Speech {
        let speech = Speech {
            sentence: kani::any(),
            covered: kani::any(),
            overlapped: kani::any(),
        };
        kani::assume(speech.overlapped <= speech.covered && speech.covered <= speech.sentence);
        kani::assume(speech.sentence <= crate::WINDOW_LIMIT);
        speech
    }

    #[kani::proof]
    fn a_whole_is_a_large_enough_share_at_any_length() {
        let (part, whole): (u64, u64) = (kani::any(), kani::any());
        if part >= whole {
            assert!(at_least(part, whole, MIN_DOMINANCE_PERCENT));
        }
    }

    #[kani::proof]
    fn two_speakers_are_never_both_the_only_one() {
        let speech = any_speech();
        let (a, b): (u64, u64) = (kani::any(), kani::any());
        kani::assume(a <= speech.covered && b <= speech.covered);
        kani::assume(a + b <= speech.covered + speech.overlapped);
        if !speech.is_sparse() && !speech.is_overlap() {
            assert!(!(speech.is_mostly(a) && speech.is_mostly(b)));
        }
    }

    #[kani::proof]
    fn padding_is_removed_only_from_a_region_that_keeps_speech() {
        let (start, end): (u64, u64) = (kani::any(), kani::any());
        let region = Span::new(crate::SamplePos::new(start), crate::SamplePos::new(end));
        if let Some(region) = region.filter(|region| !region.is_empty()) {
            let kept = without_padding(region);
            assert!(!kept.is_empty());
            assert!(region.start() <= kept.start() && kept.end() <= region.end());
        }
    }
}

#[cfg(test)]
#[path = "speakers_tests.rs"]
mod tests;
