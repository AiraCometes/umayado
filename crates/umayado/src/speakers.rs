use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;

use crate::core::{RATE, SamplePos, Span};
use crate::pipeline::SPEECH_PAD_MS;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Turn {
    pub span: Span,
    pub speaker: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Token {
    pub span: Span,
    pub text_end: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Recognition {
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
    pub(crate) fn new(text: String, tokens: Vec<Token>) -> Option<Self> {
        let mut at = 0;
        for token in &tokens {
            if token.text_end <= at || !text.is_char_boundary(token.text_end) {
                return None;
            }
            at = token.text_end;
        }
        (tokens.is_empty() || text[at..].trim().is_empty()).then_some(Self { text, tokens })
    }

    pub(crate) fn from_pieces(text: String, pieces: &[(Span, String)]) -> Self {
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

    pub(crate) fn text(&self) -> &str {
        &self.text
    }

    pub(crate) fn tokens(&self) -> &[Token] {
        &self.tokens
    }

    pub(crate) fn is_blank(&self) -> bool {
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

fn ends_sentence(text: &str, at: usize) -> bool {
    let stop = |c: char| matches!(c, '。' | '！' | '？' | '!' | '?');
    let closing =
        |c: char| matches!(c, '」' | '』' | '）' | ')' | '】' | '》' | '〉') || c.is_whitespace();
    let (before, after) = text.split_at(at);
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

pub(crate) struct Labels {
    turns: Vec<Turn>,
    latest_ends: Vec<SamplePos>,
    named: Vec<u32>,
}

impl Labels {
    pub(crate) fn new(turns: &[Turn]) -> Self {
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

    pub(crate) fn lines(&mut self, region: Span, heard: &Recognition) -> Vec<String> {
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
        let mut lines: Vec<(Voice, Range<usize>)> = Vec::new();
        for (part, said) in heard.sentences(region) {
            let voice = voice(said, &near);
            match lines.last_mut() {
                Some((Voice::One(last), line)) if voice == Voice::One(*last) => line.end = part.end,
                _ => lines.push((voice, part)),
            }
        }
        lines
            .into_iter()
            .map(|(voice, part)| format!("[{}] {}", self.name(&voice), heard.text[part].trim()))
            .collect()
    }

    fn name(&mut self, voice: &Voice) -> String {
        match voice {
            Voice::Unknown => String::from("不明"),
            Voice::One(speaker) => format!("話者{}", self.number(*speaker)),
            Voice::Several(speakers) => {
                let mut numbers: Vec<usize> = speakers
                    .iter()
                    .map(|speaker| self.number(*speaker))
                    .collect();
                numbers.sort_unstable();
                let names: Vec<String> = numbers.iter().map(|n| format!("話者{n}")).collect();
                format!("重複: {}", names.join(", "))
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
        kani::assume(speech.sentence <= crate::core::WINDOW_LIMIT);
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
        let region = Span::new(
            crate::core::SamplePos::new(start),
            crate::core::SamplePos::new(end),
        );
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
