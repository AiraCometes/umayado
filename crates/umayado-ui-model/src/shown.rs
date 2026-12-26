//! Which transcript rows a speaker filter shows.

use std::collections::BTreeSet;

use umayado_core::{RATE, SamplePos, Span};

use crate::edit::{EditedRow, RowId};
use crate::projection::{DisplayRow, RowKey, RowSpeaker};

/// How long an ended row stays lit, in samples.
const HEARD_HOLD: u64 = 3 * RATE as u64;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SpeakerFilter {
    speakers: BTreeSet<usize>,
}

impl SpeakerFilter {
    pub fn toggle(&mut self, speaker: usize) {
        if !self.speakers.remove(&speaker) {
            self.speakers.insert(speaker);
        }
    }

    pub fn clear(&mut self) {
        self.speakers.clear();
    }

    #[must_use]
    pub fn is_all(&self) -> bool {
        self.speakers.is_empty()
    }

    pub fn selected(&self) -> impl Iterator<Item = usize> + '_ {
        self.speakers.iter().copied()
    }

    #[must_use]
    pub fn admits(&self, speaker: &RowSpeaker) -> bool {
        if self.is_all() {
            return true;
        }
        match speaker {
            RowSpeaker::Plain => true,
            RowSpeaker::Single(number) => self.speakers.contains(number),
            RowSpeaker::Overlap(numbers) => {
                numbers.iter().any(|number| self.speakers.contains(number))
            }
            RowSpeaker::Unknown | RowSpeaker::Pending => false,
        }
    }
}

#[must_use]
pub fn speakers_present(rows: &[DisplayRow]) -> Vec<usize> {
    speakers_present_of(rows)
}

#[must_use]
pub fn edited_speakers_present(rows: &[EditedRow]) -> Vec<usize> {
    speakers_present_of(rows)
}

fn speakers_present_of<T: RowLike>(rows: &[T]) -> Vec<usize> {
    let mut speakers = BTreeSet::new();
    for row in rows {
        match row.speaker() {
            RowSpeaker::Single(number) => {
                speakers.insert(*number);
            }
            RowSpeaker::Overlap(numbers) => speakers.extend(numbers.iter().copied()),
            RowSpeaker::Plain | RowSpeaker::Unknown | RowSpeaker::Pending => {}
        }
    }
    speakers.into_iter().collect()
}

#[must_use]
pub fn shown_rows(rows: &[DisplayRow], filter: &SpeakerFilter) -> Vec<usize> {
    shown_rows_of(rows, filter)
}

#[must_use]
pub fn edited_shown_rows(rows: &[EditedRow], filter: &SpeakerFilter) -> Vec<usize> {
    shown_rows_of(rows, filter)
}

fn shown_rows_of<T: RowLike>(rows: &[T], filter: &SpeakerFilter) -> Vec<usize> {
    rows.iter()
        .enumerate()
        .filter(|(_, row)| filter.admits(row.speaker()))
        .map(|(index, _)| index)
        .collect()
}

/// The row being heard at `at`, as an index into `rows`. A containing row
/// with the latest start wins; otherwise the row that ended last before `at`
/// stays lit for less than 3 seconds of recording time after it ends, then
/// none. A pressed row wins a tie on the start time and stays lit at its start
/// even when its span is empty.
#[must_use]
pub fn heard_row(rows: &[DisplayRow], at: SamplePos, pressed: Option<RowKey>) -> Option<usize> {
    heard_row_of(rows, at, pressed)
}

#[must_use]
pub fn edited_heard_row(
    rows: &[EditedRow],
    at: SamplePos,
    pressed: Option<RowId>,
) -> Option<usize> {
    heard_row_of(rows, at, pressed)
}

trait RowLike {
    type Id: Copy + Ord;

    fn id(&self) -> Self::Id;
    fn span(&self) -> Span;
    fn speaker(&self) -> &RowSpeaker;
}

impl RowLike for DisplayRow {
    type Id = RowKey;

    fn id(&self) -> Self::Id {
        self.id
    }

    fn span(&self) -> Span {
        self.span
    }

    fn speaker(&self) -> &RowSpeaker {
        &self.speaker
    }
}

impl RowLike for EditedRow {
    type Id = RowId;

    fn id(&self) -> Self::Id {
        self.id
    }

    fn span(&self) -> Span {
        self.span
    }

    fn speaker(&self) -> &RowSpeaker {
        &self.speaker
    }
}

fn heard_row_of<T: RowLike>(rows: &[T], at: SamplePos, pressed: Option<T::Id>) -> Option<usize> {
    let mut containing: Option<usize> = None;
    let mut ended: Option<usize> = None;
    for (index, row) in rows.iter().enumerate() {
        let span = row.span();
        let id = row.id();
        let contains =
            (span.start() <= at && at < span.end()) || (pressed == Some(id) && at == span.start());
        if contains {
            let better = containing.is_none_or(|best| {
                let best = &rows[best];
                let row_pressed = pressed == Some(id);
                let best_pressed = pressed == Some(best.id());
                span.start() > best.span().start()
                    || (span.start() == best.span().start()
                        && (row_pressed && !best_pressed
                            || (row_pressed == best_pressed && id.cmp(&best.id()).is_lt())))
            });
            if better {
                containing = Some(index);
            }
        }
        if span.end() <= at {
            let better = ended.is_none_or(|best| {
                let best = &rows[best];
                let row_pressed = pressed == Some(id);
                let best_pressed = pressed == Some(best.id());
                span.end() > best.span().end()
                    || (span.end() == best.span().end()
                        && (span.start() > best.span().start()
                            || (span.start() == best.span().start()
                                && (row_pressed && !best_pressed
                                    || (row_pressed == best_pressed
                                        && id.cmp(&best.id()).is_lt())))))
            });
            if better {
                ended = Some(index);
            }
        }
    }
    containing.or(ended.filter(|&index| at.since(rows[index].span().end()) < HEARD_HOLD))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::projection::RowKey;
    use proptest::prelude::*;
    use umayado_core::{SamplePos, Span};

    fn span() -> Span {
        Span::new(SamplePos::ZERO, SamplePos::new(1)).unwrap()
    }

    fn rows(speakers: Vec<RowSpeaker>) -> Vec<DisplayRow> {
        speakers
            .into_iter()
            .enumerate()
            .map(|(index, speaker)| DisplayRow {
                id: RowKey {
                    region: index,
                    line: 0,
                },
                ordinal_index: index,
                span: span(),
                speaker,
                text: String::new(),
                tokens: Vec::new(),
                provisional: false,
            })
            .collect()
    }

    fn speaker() -> impl Strategy<Value = RowSpeaker> {
        prop_oneof![
            Just(RowSpeaker::Plain),
            (0_usize..6).prop_map(RowSpeaker::Single),
            proptest::collection::vec(0_usize..6, 0..4).prop_map(RowSpeaker::Overlap),
            Just(RowSpeaker::Unknown),
            Just(RowSpeaker::Pending),
        ]
    }

    fn filtered(selected: Vec<usize>) -> SpeakerFilter {
        let mut filter = SpeakerFilter::default();
        for speaker in selected {
            filter.toggle(speaker);
        }
        filter
    }

    #[test]
    fn a_filter_starts_with_everyone_and_toggles_speakers() {
        let mut filter = SpeakerFilter::default();
        assert!(filter.is_all());
        for speaker in [
            RowSpeaker::Plain,
            RowSpeaker::Single(1),
            RowSpeaker::Overlap(vec![1, 2]),
            RowSpeaker::Unknown,
            RowSpeaker::Pending,
        ] {
            assert!(filter.admits(&speaker));
        }

        assert_eq!(filter.selected().collect::<Vec<_>>(), Vec::<usize>::new());

        filter.toggle(2);
        filter.toggle(1);
        assert_eq!(filter.selected().collect::<Vec<_>>(), vec![1, 2]);
        filter.clear();
        assert_eq!(filter.selected().collect::<Vec<_>>(), Vec::<usize>::new());

        filter.toggle(1);
        assert!(!filter.is_all());
        assert!(filter.admits(&RowSpeaker::Single(1)));
        assert!(!filter.admits(&RowSpeaker::Single(2)));
        assert!(filter.admits(&RowSpeaker::Overlap(vec![2, 1])));
        assert!(!filter.admits(&RowSpeaker::Overlap(vec![2, 3])));
        assert!(filter.admits(&RowSpeaker::Plain));
        assert!(!filter.admits(&RowSpeaker::Unknown));
        assert!(!filter.admits(&RowSpeaker::Pending));

        filter.toggle(2);
        assert!(filter.admits(&RowSpeaker::Single(2)));
        assert!(filter.admits(&RowSpeaker::Overlap(vec![2, 3])));

        filter.toggle(1);
        assert!(!filter.admits(&RowSpeaker::Single(1)));
        assert!(filter.admits(&RowSpeaker::Single(2)));

        filter.toggle(2);
        assert!(filter.is_all());
        assert!(filter.admits(&RowSpeaker::Unknown));

        filter.toggle(3);
        filter.clear();
        assert!(filter.is_all());
        assert!(filter.admits(&RowSpeaker::Pending));
    }

    #[test]
    fn speakers_present_lists_single_and_overlap_numbers_once_in_order() {
        let rows = rows(vec![
            RowSpeaker::Unknown,
            RowSpeaker::Single(3),
            RowSpeaker::Overlap(vec![2, 3]),
            RowSpeaker::Plain,
            RowSpeaker::Pending,
            RowSpeaker::Overlap(vec![1, 2]),
        ]);
        assert_eq!(speakers_present(&rows), vec![1, 2, 3]);
        assert_eq!(speakers_present(&[]), Vec::<usize>::new());
    }

    proptest! {
        #![proptest_config(crate::test_config())]

        #[test]
        fn shown_rows_are_an_ascending_subsequence_of_admitted_rows(
            speakers in proptest::collection::vec(speaker(), 0..if cfg!(miri) { 6 } else { 24 }),
            selected in proptest::collection::vec(0_usize..6, 0..5),
            everyone in any::<bool>(),
        ) {
            let rows = rows(speakers);
            let filter = if everyone {
                SpeakerFilter::default()
            } else {
                filtered(selected)
            };
            let shown = shown_rows(&rows, &filter);
            prop_assert!(shown.windows(2).all(|pair| pair[0] < pair[1]));
            prop_assert!(shown.iter().all(|&index| index < rows.len()));
            prop_assert!(shown.iter().all(|&index| filter.admits(&rows[index].speaker)));
            let expected: Vec<usize> = rows
                .iter()
                .enumerate()
                .filter(|(_, row)| filter.admits(&row.speaker))
                .map(|(index, _)| index)
                .collect();
            prop_assert_eq!(&shown, &expected);
            if filter.is_all() {
                prop_assert_eq!(shown, (0..rows.len()).collect::<Vec<_>>());
            }
            if !filter.is_all() {
                for unsure in [RowSpeaker::Unknown, RowSpeaker::Pending] {
                    prop_assert!(!filter.admits(&unsure));
                }
            }
        }

        #[test]
        fn an_overlap_row_stays_for_each_of_its_members(
            members in proptest::collection::vec(0_usize..8, 1..5),
            chosen in any::<prop::sample::Index>(),
        ) {
            let member = members[chosen.index(members.len())];
            let rows = rows(vec![RowSpeaker::Overlap(members)]);
            let filter = filtered(vec![member]);
            prop_assert_eq!(shown_rows(&rows, &filter), vec![0]);
        }

        #[test]
        fn speakers_present_matches_a_plain_reference(
            speakers in proptest::collection::vec(speaker(), 0..if cfg!(miri) { 6 } else { 24 }),
        ) {
            let rows = rows(speakers);
            let mut expected = Vec::new();
            for row in &rows {
                let numbers: &[usize] = match &row.speaker {
                    RowSpeaker::Single(number) => std::slice::from_ref(number),
                    RowSpeaker::Overlap(numbers) => numbers,
                    RowSpeaker::Plain | RowSpeaker::Unknown | RowSpeaker::Pending => &[],
                };
                for &number in numbers {
                    if !expected.contains(&number) {
                        expected.push(number);
                    }
                }
            }
            expected.sort_unstable();
            prop_assert_eq!(speakers_present(&rows), expected);
        }

        #[test]
        fn heard_row_matches_a_plain_reference(
            spans in proptest::collection::vec((0_u64..60_000, 0_u64..30_000), 0..12)
                .prop_map(|spans| spans.into_iter().collect::<Vec<_>>())
                .prop_shuffle(),
            pressed in proptest::option::of((0_usize..12, 0_usize..2)),
            arbitrary_at in 0_u64..160_000,
            anchored in proptest::option::of((any::<prop::sample::Index>(), 0_u64..96_000)),
        ) {
            let rows: Vec<DisplayRow> = spans
                .into_iter()
                .enumerate()
                .map(|(index, (start, length))| DisplayRow {
                    id: RowKey { region: index, line: 0 },
                    ordinal_index: index,
                    span: span_of(start, start + length),
                    speaker: RowSpeaker::Plain,
                    text: String::new(),
                    tokens: Vec::new(),
                    provisional: false,
                })
                .collect();
            let at = match anchored {
                Some((index, delta)) if !rows.is_empty() => {
                    let row = &rows[index.index(rows.len())];
                    row.span.end().after(delta)
                }
                _ => SamplePos::new(arbitrary_at),
            };
            let pressed = pressed.map(|(region, line)| RowKey { region, line });
            prop_assert_eq!(
                heard_row(&rows, at, pressed),
                heard_row_reference(&rows, at, pressed)
            );
        }
    }

    fn span_of(start: u64, end: u64) -> Span {
        Span::new(SamplePos::new(start), SamplePos::new(end)).unwrap()
    }

    fn row_at(region: usize, line: usize, start: u64, end: u64) -> DisplayRow {
        DisplayRow {
            id: RowKey { region, line },
            ordinal_index: region,
            span: span_of(start, end),
            speaker: RowSpeaker::Plain,
            text: String::new(),
            tokens: Vec::new(),
            provisional: false,
        }
    }

    fn heard_row_reference(
        rows: &[DisplayRow],
        at: SamplePos,
        pressed: Option<RowKey>,
    ) -> Option<usize> {
        let mut containing: Vec<usize> = rows
            .iter()
            .enumerate()
            .filter(|(_, row)| {
                (row.span.start() <= at && at < row.span.end())
                    || (Some(row.id) == pressed && at == row.span.start())
            })
            .map(|(index, _)| index)
            .collect();
        containing.sort_by(|&a, &b| {
            let (a, b) = (&rows[a], &rows[b]);
            b.span
                .start()
                .cmp(&a.span.start())
                .then_with(|| (Some(a.id) != pressed).cmp(&(Some(b.id) != pressed)))
                .then_with(|| a.id.cmp(&b.id))
        });
        if let Some(&index) = containing.first() {
            return Some(index);
        }
        let hold = 3 * u64::from(RATE);
        let mut ended: Vec<usize> = rows
            .iter()
            .enumerate()
            .filter(|(_, row)| row.span.end() <= at && at.since(row.span.end()) < hold)
            .map(|(index, _)| index)
            .collect();
        ended.sort_by(|&a, &b| {
            let (a, b) = (&rows[a], &rows[b]);
            b.span
                .end()
                .cmp(&a.span.end())
                .then_with(|| b.span.start().cmp(&a.span.start()))
                .then_with(|| (Some(a.id) != pressed).cmp(&(Some(b.id) != pressed)))
                .then_with(|| a.id.cmp(&b.id))
        });
        ended.first().copied()
    }

    #[test]
    fn heard_row_prefers_the_latest_start_then_the_smaller_key() {
        let rows = vec![
            row_at(0, 0, 10, 30),
            row_at(1, 0, 20, 40),
            row_at(0, 1, 20, 25),
            row_at(2, 0, 10, 30),
        ];
        assert_eq!(heard_row(&rows, SamplePos::new(0), None), None);
        assert_eq!(heard_row(&rows, SamplePos::new(10), None), Some(0));
        assert_eq!(heard_row(&rows, SamplePos::new(20), None), Some(2));
        assert_eq!(heard_row(&rows, SamplePos::new(26), None), Some(1));
        assert_eq!(heard_row(&rows, SamplePos::new(40), None), Some(1));
        assert_eq!(heard_row(&rows, SamplePos::new(41), None), Some(1));
    }

    #[test]
    fn heard_row_holds_the_last_ended_row_through_a_gap_and_at_an_end() {
        let rows = vec![row_at(1, 0, 15, 30), row_at(0, 0, 10, 30)];
        assert_eq!(heard_row(&rows, SamplePos::new(35), None), Some(0));
        assert_eq!(heard_row(&rows, SamplePos::new(30), None), Some(0));
        let same = vec![row_at(1, 0, 10, 30), row_at(0, 0, 10, 30)];
        assert_eq!(heard_row(&same, SamplePos::new(30), None), Some(1));
        let reversed = vec![row_at(0, 0, 10, 30), row_at(1, 0, 10, 30)];
        assert_eq!(heard_row(&reversed, SamplePos::new(30), None), Some(0));
        assert_eq!(
            heard_row(
                &reversed,
                SamplePos::new(30),
                Some(RowKey { region: 1, line: 0 })
            ),
            Some(1)
        );
        let rows = vec![row_at(2, 0, 50, 50), row_at(3, 0, 0, 100)];
        assert_eq!(heard_row(&rows, SamplePos::new(50), None), Some(1));
        let empty_only = vec![row_at(0, 0, 50, 50)];
        assert_eq!(heard_row(&empty_only, SamplePos::new(50), None), Some(0));
    }

    #[test]
    fn heard_row_releases_an_ended_row_at_three_seconds() {
        let hold = 3 * u64::from(RATE);
        let rows = vec![row_at(0, 0, 10_000, 20_000), row_at(1, 0, 100_000, 120_000)];
        assert_eq!(
            heard_row(&rows, SamplePos::new(20_000 + hold - 1), None),
            Some(0)
        );
        assert_eq!(heard_row(&rows, SamplePos::new(20_000 + hold), None), None);
        let long = vec![row_at(0, 0, 0, 100_000)];
        assert_eq!(heard_row(&long, SamplePos::new(90_000), None), Some(0));
    }

    #[test]
    fn pressed_row_wins_a_start_tie_and_a_later_start_still_wins() {
        let rows = vec![
            row_at(0, 0, 32_000, 64_000),
            row_at(1, 0, 32_000, 48_000),
            row_at(2, 0, 33_000, 40_000),
        ];
        let pressed = Some(RowKey { region: 1, line: 0 });
        assert_eq!(heard_row(&rows, SamplePos::new(32_000), pressed), Some(1));
        assert_eq!(heard_row(&rows, SamplePos::new(32_000), None), Some(0));
        assert_eq!(heard_row(&rows, SamplePos::new(35_000), pressed), Some(2));
        assert_eq!(heard_row(&rows, SamplePos::new(40_000), pressed), Some(1));
        assert_eq!(heard_row(&rows, SamplePos::new(50_000), pressed), Some(0));
        assert_eq!(
            heard_row(
                &rows,
                SamplePos::new(32_000),
                Some(RowKey { region: 9, line: 0 })
            ),
            Some(0)
        );
    }

    #[test]
    fn pressed_row_is_lit_at_its_start_even_with_an_empty_span() {
        let rows = vec![row_at(0, 0, 32_000, 64_000), row_at(1, 0, 32_000, 32_000)];
        let pressed = Some(RowKey { region: 1, line: 0 });
        assert_eq!(heard_row(&rows, SamplePos::new(32_000), pressed), Some(1));
        assert_eq!(heard_row(&rows, SamplePos::new(32_001), pressed), Some(0));
        assert_eq!(heard_row(&rows, SamplePos::new(32_000), None), Some(0));
    }

    fn edited_row(id: RowId, start: u64, end: u64, speaker: RowSpeaker) -> EditedRow {
        EditedRow {
            id,
            ordinal_index: 0,
            span: span_of(start, end),
            speaker,
            text: String::new(),
            tokens: Vec::new(),
            provisional: false,
        }
    }

    #[test]
    fn edited_rows_filter_present_and_hear_with_row_ids() {
        let inserted = |value| RowId::Inserted(crate::edit::InsertedRowId::new(value));
        let rows = vec![
            edited_row(
                RowId::Recognised(RowKey { region: 0, line: 0 }),
                10,
                30,
                RowSpeaker::Single(2),
            ),
            edited_row(inserted(1), 20, 40, RowSpeaker::Overlap(vec![1, 2])),
            edited_row(inserted(2), 30, 50, RowSpeaker::Unknown),
        ];
        assert_eq!(edited_speakers_present(&rows), vec![1, 2]);
        let mut filter = SpeakerFilter::default();
        filter.toggle(1);
        assert_eq!(edited_shown_rows(&rows, &filter), vec![1]);
        assert_eq!(edited_heard_row(&rows, SamplePos::new(25), None), Some(1));
        assert_eq!(
            edited_heard_row(&rows, SamplePos::new(20), Some(inserted(1))),
            Some(1)
        );
        assert_eq!(
            edited_heard_row(
                &rows,
                SamplePos::new(30),
                Some(RowId::Recognised(RowKey { region: 0, line: 0 }))
            ),
            Some(2)
        );
        assert_eq!(edited_heard_row(&rows, SamplePos::new(0), None), None);
    }
}
