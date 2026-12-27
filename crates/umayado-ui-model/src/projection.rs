use std::fmt;

use umayado_core::speakers::{
    AttributedLine, Labels, Recognition, SpeakerLabel, Token, Turn, single_line,
};
use umayado_core::{SamplePos, Span};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// Text only: a region is final as soon as it is heard.
    Plain,
    /// Speakers are named once the diarization has settled that far.
    Diarized,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HeardRegion {
    pub span: Span,
    pub heard: Recognition,
}

/// New turns, and the place up to which the diarization is done.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SettledTurns {
    pub turns: Vec<Turn>,
    pub watermark: SamplePos,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Fact {
    RegionHeard(HeardRegion),
    TurnsSettled(SettledTurns),
    Finished,
}

/// A row's identity. A provisional row and the first line it settles into
/// share one, so the list keeps its place.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct RowKey {
    /// The region's position among the regions heard, counting blank ones.
    pub region: usize,
    pub line: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RowSpeaker {
    Plain,
    Single(usize),
    Overlap(Vec<usize>),
    Unknown,
    Pending,
}

impl From<SpeakerLabel> for RowSpeaker {
    fn from(label: SpeakerLabel) -> Self {
        match label {
            SpeakerLabel::Single(number) => Self::Single(number),
            SpeakerLabel::Overlap(numbers) => Self::Overlap(numbers),
            SpeakerLabel::Unknown => Self::Unknown,
        }
    }
}

impl RowSpeaker {
    #[must_use]
    pub fn label(&self) -> Option<SpeakerLabel> {
        match self {
            Self::Plain | Self::Pending => None,
            Self::Single(number) => Some(SpeakerLabel::Single(*number)),
            Self::Overlap(numbers) => Some(SpeakerLabel::Overlap(numbers.clone())),
            Self::Unknown => Some(SpeakerLabel::Unknown),
        }
    }
}

impl fmt::Display for RowSpeaker {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Pending => formatter.write_str("判定中"),
            other => other
                .label()
                .map_or(Ok(()), |label| write!(formatter, "{label}")),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DisplayRow {
    pub id: RowKey,
    pub ordinal_index: usize,
    pub span: Span,
    pub speaker: RowSpeaker,
    /// One line, as the transcript file holds it.
    pub text: String,
    pub tokens: Vec<Token>,
    pub provisional: bool,
}

impl DisplayRow {
    /// How many bytes of `text` have been reached at `at`. A token counts from
    /// the moment it starts; without tokens the whole text counts.
    #[must_use]
    pub fn said_until(&self, at: SamplePos) -> usize {
        said_until_in(&self.text, &self.tokens, at)
    }
}

pub(crate) fn said_until_in(text: &str, tokens: &[Token], at: SamplePos) -> usize {
    if tokens.is_empty() {
        return text.len();
    }
    let mut reached = 0;
    for token in tokens {
        if token.span.start() <= at {
            reached = reached.max(token.text_end.min(text.len()));
        }
    }
    if !text.is_char_boundary(reached) {
        loop {
            reached = reached.saturating_sub(1);
            if text.is_char_boundary(reached) {
                break;
            }
        }
    }
    reached
}

#[derive(Clone, Copy, Debug)]
struct Frontier {
    mode: Mode,
    diar_watermark: SamplePos,
    finished: bool,
}

impl Frontier {
    fn advance(&mut self, watermark: SamplePos) {
        self.diar_watermark = self.diar_watermark.max(watermark);
    }

    fn covers(self, region: Span) -> bool {
        self.finished || self.mode == Mode::Plain || region.end() <= self.diar_watermark
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct Prefix {
    regions: usize,
    rows: usize,
}

/// Keeps the facts and the rows they give.
///
/// The rows are always those that [`Labels`] gives over every turn settled so
/// far, followed by the regions the diarization has not reached. Regions come
/// in the order the worker heard them, which is the transcript's.
///
/// A new region costs only itself. New turns relabel every settled row,
/// because a later turn can tell apart two people who were first named
/// together, which swaps their numbers. [`Self::ingest`] does that once per
/// batch, so a replayed journal should come in batches.
///
/// A resumed worker replays the journal from the start, so one projection
/// must not follow a worker across a restart or it would repeat every row.
/// Make a fresh projection for each worker spawn.
#[derive(Clone, Debug)]
pub struct TranscriptProjection {
    heard_regions: Vec<HeardRegion>,
    settled_turns: Vec<Turn>,
    frontier: Frontier,

    labels: Labels,
    rows: Vec<DisplayRow>,
    settled: Prefix,
    shown_regions: usize,
}

impl TranscriptProjection {
    #[must_use]
    pub fn new(mode: Mode) -> Self {
        Self {
            heard_regions: Vec::new(),
            settled_turns: Vec::new(),
            frontier: Frontier {
                mode,
                diar_watermark: SamplePos::ZERO,
                finished: false,
            },
            labels: Labels::new(&[]),
            rows: Vec::new(),
            settled: Prefix::default(),
            shown_regions: 0,
        }
    }

    pub fn apply(&mut self, fact: Fact) {
        self.ingest([fact]);
    }

    pub fn ingest(&mut self, facts: impl IntoIterator<Item = Fact>) {
        let known_turns = self.settled_turns.len();
        for fact in facts {
            match fact {
                Fact::RegionHeard(region) => self.heard_regions.push(region),
                Fact::TurnsSettled(SettledTurns { turns, watermark }) => {
                    self.settled_turns.extend(turns);
                    self.frontier.advance(watermark);
                }
                Fact::Finished => self.frontier.finished = true,
            }
        }
        if self.settled_turns.len() > known_turns {
            self.labels = Labels::new(&self.settled_turns);
            self.rows.clear();
            self.settled = Prefix::default();
            self.shown_regions = 0;
        }
        self.project();
    }

    #[must_use]
    pub fn rows(&self) -> &[DisplayRow] {
        &self.rows
    }

    #[must_use]
    pub fn is_finished(&self) -> bool {
        self.frontier.finished
    }

    #[must_use]
    pub fn region_span(&self, region: usize) -> Option<Span> {
        self.heard_regions.get(region).map(|r| r.span)
    }

    #[must_use]
    pub fn diar_watermark(&self) -> SamplePos {
        self.frontier.diar_watermark
    }

    /// The transcript file, byte for byte as the CLI writes it, or `None`
    /// before the job has finished.
    #[must_use]
    pub fn render_final_txt(&self) -> Option<String> {
        self.is_finished().then(|| {
            let mut txt = String::new();
            for row in &self.rows {
                match row.speaker.label() {
                    None => txt.push_str(&row.text),
                    Some(speaker) => {
                        let line = AttributedLine {
                            span: row.span,
                            speaker,
                            text: row.text.clone(),
                            tokens: row.tokens.clone(),
                        };
                        txt.push_str(&line.format_txt());
                    }
                }
                txt.push('\n');
            }
            txt
        })
    }

    fn project(&mut self) {
        let newly_settled = self.heard_regions[self.settled.regions..]
            .iter()
            .take_while(|region| self.frontier.covers(region.span))
            .count();
        if newly_settled > 0 {
            self.rows.truncate(self.settled.rows);
            let end = self.settled.regions + newly_settled;
            for index in self.settled.regions..end {
                match self.frontier.mode {
                    Mode::Plain => self.push_whole(index, RowSpeaker::Plain),
                    Mode::Diarized => self.push_attributed(index),
                }
            }
            self.settled = Prefix {
                regions: end,
                rows: self.rows.len(),
            };
            self.shown_regions = end;
        }
        for index in self.shown_regions..self.heard_regions.len() {
            self.push_whole(index, RowSpeaker::Pending);
        }
        self.shown_regions = self.heard_regions.len();
    }

    fn push_attributed(&mut self, region: usize) {
        let HeardRegion { span, heard } = &self.heard_regions[region];
        let lines = self.labels.attribute(*span, heard);
        for (line, said) in lines.into_iter().enumerate() {
            self.rows.push(DisplayRow {
                id: RowKey { region, line },
                ordinal_index: self.rows.len(),
                span: said.span,
                speaker: said.speaker.into(),
                text: single_line(&said.text),
                tokens: said.tokens,
                provisional: false,
            });
        }
    }

    fn push_whole(&mut self, region: usize, speaker: RowSpeaker) {
        let HeardRegion { span, heard } = &self.heard_regions[region];
        if heard.is_blank() {
            return;
        }
        let raw = heard.text();
        let text = single_line(raw);
        let (text, tokens) = if speaker == RowSpeaker::Pending {
            let lead = raw.len() - raw.trim_start().len();
            let text = text.trim().to_owned();
            let mut shifted = Vec::new();
            let mut at = 0;
            for token in heard.tokens() {
                let text_end = token.text_end.saturating_sub(lead).min(text.len());
                if text_end > at {
                    shifted.push(Token {
                        span: token.span,
                        text_end,
                    });
                    at = text_end;
                }
            }
            (text, shifted)
        } else {
            (text, heard.tokens().to_vec())
        };
        self.rows.push(DisplayRow {
            id: RowKey { region, line: 0 },
            ordinal_index: self.rows.len(),
            span: *span,
            provisional: speaker == RowSpeaker::Pending,
            speaker,
            text,
            tokens,
        });
    }
}

#[cfg(kani)]
mod proofs {
    use super::*;

    fn any_frontier(mode: Mode) -> Frontier {
        Frontier {
            mode,
            diar_watermark: SamplePos::new(kani::any()),
            finished: kani::any(),
        }
    }

    #[kani::proof]
    fn a_settled_region_never_becomes_provisional_again() {
        let before = any_frontier(Mode::Diarized);
        let mut after = before;
        after.advance(SamplePos::new(kani::any()));
        assert!(after.diar_watermark >= before.diar_watermark);
        let (start, end) = (SamplePos::new(kani::any()), SamplePos::new(kani::any()));
        if let Some(region) = Span::new(start, end) {
            assert!(!before.covers(region) || after.covers(region));
            assert_eq!(
                before.covers(region),
                before.finished || end <= before.diar_watermark
            );
        }
    }

    #[kani::proof]
    fn a_region_without_speakers_is_always_settled() {
        let (start, end) = (SamplePos::new(kani::any()), SamplePos::new(kani::any()));
        if let Some(region) = Span::new(start, end) {
            assert!(any_frontier(Mode::Plain).covers(region));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn span(start: u64, end: u64) -> Span {
        Span::new(SamplePos::new(start), SamplePos::new(end)).unwrap()
    }

    fn region(start: u64, end: u64, text: &str) -> Fact {
        Fact::RegionHeard(HeardRegion {
            span: span(start, end),
            heard: Recognition::from(text.to_owned()),
        })
    }

    fn assert_rising_tokens(row: &DisplayRow) {
        let mut at = 0;
        for token in &row.tokens {
            assert!(token.text_end > at, "tokens did not rise");
            assert!(token.text_end <= row.text.len(), "token past text");
            assert!(
                row.text.is_char_boundary(token.text_end),
                "token not on a char boundary"
            );
            at = token.text_end;
        }
    }

    #[test]
    fn pending_rows_trim_tokens_with_their_leading_blanks() {
        let mut live = TranscriptProjection::new(Mode::Diarized);
        live.apply(Fact::RegionHeard(HeardRegion {
            span: span(0, 100),
            heard: Recognition::from_pieces(
                " \r\nはい 次 ".to_owned(),
                &[
                    (span(0, 10), "はい".to_owned()),
                    (span(10, 20), "次".to_owned()),
                ],
            ),
        }));
        let row = &live.rows()[0];
        assert!(row.provisional);
        assert_eq!(row.text, "はい 次");
        assert_eq!(
            row.tokens,
            [
                Token {
                    span: span(0, 10),
                    text_end: 6,
                },
                Token {
                    span: span(10, 20),
                    text_end: 10,
                },
            ]
        );
        assert_rising_tokens(row);
    }

    #[test]
    fn pending_rows_do_not_duplicate_tokens_clamped_at_the_trimmed_end() {
        let mut live = TranscriptProjection::new(Mode::Diarized);
        live.apply(Fact::RegionHeard(HeardRegion {
            span: span(0, 100),
            heard: Recognition::new(
                " はい ".to_owned(),
                vec![
                    Token {
                        span: span(0, 1),
                        text_end: 7,
                    },
                    Token {
                        span: span(1, 2),
                        text_end: 8,
                    },
                ],
            )
            .unwrap(),
        }));
        let row = &live.rows()[0];
        assert_eq!(row.text, "はい");
        assert_eq!(
            row.tokens,
            [Token {
                span: span(0, 1),
                text_end: 6,
            }]
        );
        assert_rising_tokens(row);
    }

    #[test]
    fn said_until_uses_token_starts_and_stays_on_char_boundaries() {
        let mut row = DisplayRow {
            id: RowKey { region: 0, line: 0 },
            ordinal_index: 0,
            span: span(0, 100),
            speaker: RowSpeaker::Plain,
            text: "あい".to_owned(),
            tokens: vec![
                Token {
                    span: span(100, 200),
                    text_end: 6,
                },
                Token {
                    span: span(50, 150),
                    text_end: 3,
                },
            ],
            provisional: false,
        };
        assert_eq!(row.said_until(SamplePos::new(0)), 0);
        assert_eq!(row.said_until(SamplePos::new(50)), 3);
        assert_eq!(row.said_until(SamplePos::new(99)), 3);
        assert_eq!(row.said_until(SamplePos::new(100)), 6);
        assert_eq!(row.said_until(SamplePos::new(1_000)), 6);
        row.tokens = vec![Token {
            span: span(0, 1),
            text_end: 2,
        }];
        assert_eq!(row.said_until(SamplePos::new(1)), 0);
        row.tokens.clear();
        assert_eq!(row.said_until(SamplePos::new(0)), 6);
    }

    fn settled(turns: &[(u64, u64, u32)], watermark: u64) -> Fact {
        Fact::TurnsSettled(SettledTurns {
            turns: turns
                .iter()
                .map(|&(start, end, speaker)| Turn {
                    span: span(start, end),
                    speaker,
                })
                .collect(),
            watermark: SamplePos::new(watermark),
        })
    }

    fn shown(projection: &TranscriptProjection) -> Vec<(String, &str, bool)> {
        projection
            .rows()
            .iter()
            .map(|row| (row.speaker.to_string(), row.text.as_str(), row.provisional))
            .collect()
    }

    #[test]
    fn without_speakers_a_region_is_final_at_once() {
        let mut plain = TranscriptProjection::new(Mode::Plain);
        plain.apply(region(0, 10, " 一つ\r\n目 "));
        plain.apply(region(10, 20, "\u{3000}"));
        plain.apply(region(20, 30, "二つ目"));
        let row = |text| (String::new(), text, false);
        assert_eq!(shown(&plain), [row(" 一つ  目 "), row("二つ目")]);
        assert_eq!(plain.rows()[1].id, RowKey { region: 2, line: 0 });
        assert_eq!(plain.rows()[1].ordinal_index, 1);
        assert_eq!(plain.render_final_txt(), None);
        plain.apply(Fact::Finished);
        assert_eq!(
            plain.render_final_txt().as_deref(),
            Some(" 一つ  目 \n二つ目\n")
        );
    }

    #[test]
    fn pending_rows_trim_their_text_but_plain_rows_keep_it() {
        let mut live = TranscriptProjection::new(Mode::Diarized);
        live.apply(region(0, 100, " はい\n "));
        assert_eq!(shown(&live), [(String::from("判定中"), "はい", true)]);
        live.apply(settled(&[(0, 100, 3)], 100));
        assert_eq!(shown(&live), [(String::from("話者1"), "はい", false)]);

        let mut plain = TranscriptProjection::new(Mode::Plain);
        plain.apply(region(0, 100, " はい\n "));
        assert_eq!(shown(&plain), [(String::new(), " はい  ", false)]);
        plain.apply(Fact::Finished);
        assert_eq!(plain.render_final_txt().as_deref(), Some(" はい  \n"));
    }

    #[test]
    fn text_waits_as_pending_until_the_watermark_covers_its_region() {
        let mut live = TranscriptProjection::new(Mode::Diarized);
        live.apply(region(0, 100, "はい"));
        live.apply(region(100, 200, "次"));
        let pending = |text| (String::from("判定中"), text, true);
        assert_eq!(shown(&live), [pending("はい"), pending("次")]);
        let before = live.rows()[0].id;

        live.apply(settled(&[(0, 100, 3), (100, 199, 5)], 199));
        assert_eq!(
            shown(&live),
            [(String::from("話者1"), "はい", false), pending("次")]
        );
        assert_eq!(live.rows()[0].id, before);

        live.apply(settled(&[], 200));
        assert_eq!(shown(&live)[1], (String::from("話者2"), "次", false));
        assert_eq!(live.rows().len(), 2);
    }

    #[test]
    fn the_end_settles_what_the_watermark_never_reached() {
        let mut live = TranscriptProjection::new(Mode::Diarized);
        live.apply(region(0, 100, "誰"));
        live.apply(Fact::Finished);
        assert_eq!(shown(&live), [(String::from("不明"), "誰", false)]);
        assert_eq!(live.render_final_txt().as_deref(), Some("[不明] 誰\n"));
    }

    #[test]
    fn a_later_turn_can_swap_two_people_first_named_together() {
        let mut live = TranscriptProjection::new(Mode::Diarized);
        live.ingest([
            region(0, 100, "二人"),
            region(200, 300, "一人"),
            settled(&[(0, 100, 0), (0, 100, 1), (200, 300, 0)], 300),
        ]);
        let names = |live: &TranscriptProjection| {
            live.rows()
                .iter()
                .map(|row| row.speaker.clone())
                .collect::<Vec<_>>()
        };
        let both = RowSpeaker::Overlap(vec![1, 2]);
        assert_eq!(names(&live), [both.clone(), RowSpeaker::Single(2)]);
        live.apply(settled(&[(400, 500, 1)], 500));
        assert_eq!(names(&live), [both, RowSpeaker::Single(1)]);
    }

    #[test]
    fn a_long_journal_replays_in_one_projection() {
        let count: u64 = if cfg!(miri) { 20 } else { 20_000 };
        let facts = (0..count).flat_map(|index| {
            let start = index * 10;
            [
                region(start, start + 10, "はい。"),
                settled(&[(start, start + 10, (index % 2) as u32)], start + 10),
            ]
        });
        let mut replayed = TranscriptProjection::new(Mode::Diarized);
        replayed.ingest(facts);
        assert_eq!(replayed.rows().len() as u64, count);
        assert!(replayed.rows().iter().all(|row| !row.provisional));
    }

    #[derive(Clone, Debug)]
    struct Recording {
        regions: Vec<HeardRegion>,
        turns: Vec<Turn>,
    }

    fn recording() -> impl Strategy<Value = Recording> {
        let most = if cfg!(miri) { 4 } else { 12 };
        let piece = proptest::sample::select(vec!["はい", "。", "え？", "次！", "」", " a", "\n"]);
        let said = (
            1_u64..30,
            proptest::collection::vec((0_u64..12, piece), 0..5),
            any::<bool>(),
        );
        let turn = (0_u64..300, 1_u64..60, 0_u32..4);
        (
            proptest::collection::vec(said, 0..most),
            proptest::collection::vec(turn, 0..most),
        )
            .prop_map(|(said, turns)| {
                let mut at = 0;
                let mut regions = Vec::new();
                for (gap, parts, timed) in said {
                    at += gap;
                    let start = at;
                    let mut pieces = Vec::new();
                    for (length, piece) in parts {
                        pieces.push((span(at, at + length), piece.to_owned()));
                        at += length;
                    }
                    at += 1;
                    let text: String = pieces.iter().map(|(_, piece)| piece.as_str()).collect();
                    regions.push(HeardRegion {
                        span: span(start, at),
                        heard: if timed {
                            Recognition::from_pieces(text, &pieces)
                        } else {
                            Recognition::from(text)
                        },
                    });
                }
                let turns = turns
                    .into_iter()
                    .map(|(start, length, speaker)| Turn {
                        span: span(start, start + length),
                        speaker,
                    })
                    .collect();
                Recording { regions, turns }
            })
    }

    fn reports(recording: &Recording, chunk: u64) -> Vec<Fact> {
        let mut facts = Vec::new();
        let mut regions = recording.regions.iter().cloned().peekable();
        for index in 0..=360 / chunk {
            let (settled, heard) = (index * chunk, (index + 1) * chunk);
            while let Some(region) = regions.next_if(|region| region.span.end().index() <= heard) {
                facts.push(Fact::RegionHeard(region));
            }
            facts.push(Fact::TurnsSettled(SettledTurns {
                turns: recording
                    .turns
                    .iter()
                    .filter(|turn| turn.span.end().index() / chunk == index)
                    .copied()
                    .collect(),
                watermark: SamplePos::new(settled),
            }));
        }
        facts.extend(regions.map(Fact::RegionHeard));
        facts.push(Fact::Finished);
        facts
    }

    fn cli_txt(recording: &Recording, mode: Mode) -> String {
        let mut labels = Labels::new(&recording.turns);
        let mut txt = String::new();
        for HeardRegion { span, heard } in &recording.regions {
            let lines = match mode {
                Mode::Diarized => labels.lines(*span, heard),
                Mode::Plain if heard.is_blank() => Vec::new(),
                Mode::Plain => vec![heard.text().to_owned()],
            };
            for line in lines {
                txt.push_str(&line.replace(['\n', '\r'], " "));
                txt.push('\n');
            }
        }
        txt
    }

    proptest! {
        #![proptest_config(crate::test_config())]

        #[test]
        fn a_finished_projection_is_the_file_the_cli_writes(
            recording in recording(),
            chunk in 20_u64..200,
        ) {
            for mode in [Mode::Diarized, Mode::Plain] {
                let mut live = TranscriptProjection::new(mode);
                for fact in reports(&recording, chunk) {
                    live.apply(fact);
                }
                prop_assert_eq!(live.render_final_txt(), Some(cli_txt(&recording, mode)));
            }
        }

        #[test]
        fn facts_give_the_same_rows_one_by_one_and_in_any_batches(
            recording in recording(),
            chunk in 20_u64..200,
            sizes in proptest::collection::vec(1_usize..6, 1..8),
        ) {
            let facts = reports(&recording, chunk);
            let mut live = TranscriptProjection::new(Mode::Diarized);
            let mut batched = TranscriptProjection::new(Mode::Diarized);
            let mut rest = facts.as_slice();
            for size in sizes.iter().cycle() {
                if rest.is_empty() {
                    break;
                }
                let (batch, later) = rest.split_at(rest.len().min(*size));
                for fact in batch {
                    live.apply(fact.clone());
                }
                batched.ingest(batch.iter().cloned());
                rest = later;

                prop_assert_eq!(live.rows(), batched.rows());
                for (index, row) in live.rows().iter().enumerate() {
                    prop_assert_eq!(row.ordinal_index, index);
                    let end = recording.regions[row.id.region].span.end();
                    prop_assert_eq!(
                        row.provisional,
                        !live.is_finished() && end > live.diar_watermark()
                    );
                    prop_assert_eq!(row.provisional, row.speaker == RowSpeaker::Pending);
                    let mut at = 0;
                    for token in &row.tokens {
                        prop_assert!(token.text_end > at);
                        prop_assert!(token.text_end <= row.text.len());
                        prop_assert!(row.text.is_char_boundary(token.text_end));
                        at = token.text_end;
                    }
                }
                prop_assert!(live.rows().is_sorted_by(|a, b| a.id < b.id));
            }
        }
    }

    fn token_case() -> impl Strategy<Value = (HeardRegion, bool)> {
        let piece = proptest::sample::select(vec![
            "はい", "。", "え？", "次！", "」", " a", "\n", "\r\n", "　", "あ",
        ]);
        (
            1_u64..30,
            proptest::collection::vec((0_u64..10, piece), 0..6),
            any::<bool>(),
        )
            .prop_map(|(gap, parts, timed)| {
                let mut at = gap;
                let start = at;
                let mut pieces = Vec::new();
                for (length, piece) in parts {
                    pieces.push((span(at, at + length), piece.to_owned()));
                    at += length;
                }
                let text: String = pieces.iter().map(|(_, piece)| piece.as_str()).collect();
                let heard = if timed {
                    Recognition::from_pieces(text, &pieces)
                } else {
                    Recognition::from(text)
                };
                (
                    HeardRegion {
                        span: span(start, at + 1),
                        heard,
                    },
                    timed,
                )
            })
    }

    fn expected_trimmed_tokens(tokens: &[Token], lead: usize, len: usize) -> Vec<Token> {
        let mut out = Vec::new();
        let mut at = 0;
        for token in tokens {
            let text_end = token.text_end.saturating_sub(lead).min(len);
            if text_end > at {
                out.push(Token {
                    span: token.span,
                    text_end,
                });
                at = text_end;
            }
        }
        out
    }

    proptest! {
        #![proptest_config(crate::test_config())]

        #[test]
        fn projection_tokens_stay_on_the_trimmed_text((region, timed) in token_case()) {
            let raw = region.heard.text();
            let single = single_line(raw);
            let lead = single.len() - single.trim_start().len();
            let trimmed = single.trim().to_owned();
            let expected = if timed {
                expected_trimmed_tokens(region.heard.tokens(), lead, trimmed.len())
            } else {
                Vec::new()
            };

            let mut pending = TranscriptProjection::new(Mode::Diarized);
            pending.apply(Fact::RegionHeard(region.clone()));
            if let Some(row) = pending.rows().first() {
                prop_assert_eq!(&row.text, &trimmed);
                prop_assert_eq!(&row.tokens, &expected);
                assert_rising_tokens(row);
            }

            let mut settled = TranscriptProjection::new(Mode::Diarized);
            settled.apply(Fact::RegionHeard(region.clone()));
            settled.apply(Fact::Finished);
            for row in settled.rows() {
                assert_rising_tokens(row);
                if settled.rows().len() == 1 {
                    prop_assert_eq!(&row.text, &trimmed);
                    prop_assert_eq!(&row.tokens, &expected);
                }
            }

            let mut plain = TranscriptProjection::new(Mode::Plain);
            plain.apply(Fact::RegionHeard(region.clone()));
            let expected_plain = if timed {
                region.heard.tokens().to_vec()
            } else {
                Vec::new()
            };
            for row in plain.rows() {
                assert_rising_tokens(row);
                prop_assert_eq!(&row.text, &single);
                prop_assert_eq!(&row.tokens, &expected_plain);
            }
        }

        #[test]
        fn said_until_is_monotone_and_lands_on_a_char_boundary(
            chars in proptest::collection::vec(
                proptest::sample::select(vec!["あ", "い", "漢", "a", " ", "\n"]),
                0..10,
            ),
            tokens in proptest::collection::vec((0_u64..120, 0_u64..20, 0_usize..25), 0..6),
            at_a in 0_u64..120,
            at_b in 0_u64..120,
        ) {
            let text: String = chars.concat();
            let row = DisplayRow {
                id: RowKey { region: 0, line: 0 },
                ordinal_index: 0,
                span: span(0, 120),
                speaker: RowSpeaker::Plain,
                text: text.clone(),
                tokens: tokens
                    .into_iter()
                    .map(|(start, length, text_end)| Token {
                        span: span(start, start + length),
                        text_end,
                    })
                    .collect(),
                provisional: false,
            };
            let low = at_a.min(at_b);
            let high = at_a.max(at_b);
            let earlier = row.said_until(SamplePos::new(low));
            let later = row.said_until(SamplePos::new(high));
            prop_assert!(earlier <= later);
            prop_assert!(later <= text.len());
            prop_assert!(text.is_char_boundary(earlier));
            prop_assert!(text.is_char_boundary(later));
            let mut untimed = row.clone();
            untimed.tokens.clear();
            prop_assert_eq!(untimed.said_until(SamplePos::new(low)), text.len());
        }
    }
}
