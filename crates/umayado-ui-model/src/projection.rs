//! The rows on screen, projected from what the worker has reported.

use std::fmt;

use umayado_core::speakers::{
    AttributedLine, Labels, Recognition, SpeakerLabel, Turn, single_line,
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

/// Something that happened and never changes afterwards.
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
    /// The line's position in its region.
    pub line: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RowSpeaker {
    /// The job does not name speakers.
    Plain,
    Single(usize),
    Overlap(Vec<usize>),
    Unknown,
    /// The diarization has not reached the row yet.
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
    /// The label the transcript file writes, or `None` when it writes none.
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

/// The text of the speaker column, which is empty for [`RowSpeaker::Plain`].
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
    /// The row's position in the list, from 0.
    pub ordinal_index: usize,
    pub span: Span,
    pub speaker: RowSpeaker,
    /// One line, as the transcript file holds it.
    pub text: String,
    pub provisional: bool,
}

/// Up to where rows are final.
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

/// How many regions have rows, and how many rows those are.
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

    /// Takes every fact and then projects the rows once.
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
                provisional: false,
            });
        }
    }

    fn push_whole(&mut self, region: usize, speaker: RowSpeaker) {
        let HeardRegion { span, heard } = &self.heard_regions[region];
        if heard.is_blank() {
            return;
        }
        let text = single_line(heard.text());
        let text = if speaker == RowSpeaker::Pending {
            text.trim().to_owned()
        } else {
            text
        };
        self.rows.push(DisplayRow {
            id: RowKey { region, line: 0 },
            ordinal_index: self.rows.len(),
            span: *span,
            provisional: speaker == RowSpeaker::Pending,
            speaker,
            text,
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

    /// The worker's reports for `recording`: every region when it ends, and the
    /// turns in chunks of `chunk` samples, one chunk behind the regions.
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

    /// What the CLI's `publish` writes: labels over every saved turn, then each
    /// record in order, with line breaks as spaces.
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
                }
                prop_assert!(live.rows().is_sorted_by(|a, b| a.id < b.id));
            }
        }
    }
}
