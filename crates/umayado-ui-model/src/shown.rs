//! Which transcript rows a speaker filter shows.

use std::collections::BTreeSet;

use crate::projection::{DisplayRow, RowSpeaker};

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
    let mut speakers = BTreeSet::new();
    for row in rows {
        match &row.speaker {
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
    rows.iter()
        .enumerate()
        .filter(|(_, row)| filter.admits(&row.speaker))
        .map(|(index, _)| index)
        .collect()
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
            speakers in proptest::collection::vec(speaker(), 0..24),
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
            speakers in proptest::collection::vec(speaker(), 0..24),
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
    }
}
