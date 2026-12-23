use proptest::prelude::*;
use proptest::test_runner::Config;

use super::*;
use crate::SamplePos;

/// Miri's isolation refuses proptest's on-disk failure file.
fn config() -> Config {
    Config {
        cases: if cfg!(miri) { 4 } else { 256 },
        failure_persistence: None,
        ..Config::default()
    }
}

fn span(start: u64, end: u64) -> Span {
    Span::new(SamplePos::new(start), SamplePos::new(end)).unwrap()
}

fn turn(start: u64, end: u64, speaker: u32) -> Turn {
    Turn {
        span: span(start, end),
        speaker,
    }
}

fn heard(pieces: &[(u64, u64, &str)]) -> Recognition {
    let text: String = pieces.iter().map(|(_, _, piece)| *piece).collect();
    let pieces: Vec<_> = pieces
        .iter()
        .map(|(start, end, piece)| (span(*start, *end), (*piece).to_owned()))
        .collect();
    let heard = Recognition::from_pieces(text, &pieces);
    assert!(!heard.tokens().is_empty());
    heard
}

fn untimed(text: &str) -> Recognition {
    Recognition::from(text.to_owned())
}

#[test]
fn speakers_taking_turns_in_one_region_get_their_own_lines() {
    let turns = [turn(0, 1_000, 7), turn(1_200, 3_000, 2)];
    let heard = heard(&[
        (0, 500, "はい"),
        (500, 500, "。"),
        (500, 1_000, "ええ。"),
        (1_200, 2_900, "次"),
        (2_900, 2_900, "！？"),
    ]);
    assert_eq!(
        Labels::new(&turns).lines(span(0, 3_000), &heard),
        ["[話者1] はい。ええ。", "[話者2] 次！？"]
    );
}

#[test]
fn a_line_keeps_when_it_was_said_and_who_said_it() {
    let turns = [turn(0, 1_000, 7), turn(1_200, 3_000, 2)];
    let heard = heard(&[
        (100, 500, "はい。"),
        (600, 900, "ええ。"),
        (1_200, 2_900, "次"),
    ]);
    assert_eq!(
        Labels::new(&turns).attribute(span(0, 3_000), &heard),
        [
            AttributedLine {
                span: span(100, 900),
                speaker: SpeakerLabel::Single(1),
                text: "はい。ええ。".to_owned(),
                tokens: vec![
                    Token {
                        span: span(100, 500),
                        text_end: 9,
                    },
                    Token {
                        span: span(600, 900),
                        text_end: 18,
                    },
                ],
            },
            AttributedLine {
                span: span(1_200, 2_900),
                speaker: SpeakerLabel::Single(2),
                text: "次".to_owned(),
                tokens: vec![Token {
                    span: span(1_200, 2_900),
                    text_end: 3,
                }],
            },
        ]
    );
}

#[test]
fn tokens_ending_in_trimmed_blanks_do_not_duplicate() {
    let heard = Recognition::new(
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
    .unwrap();
    let lines = Labels::new(&[]).attribute(span(0, 10), &heard);
    assert_eq!(
        lines[0].tokens,
        [Token {
            span: span(0, 1),
            text_end: 6,
        }]
    );
    assert_eq!(lines[0].text, "はい");
}

#[test]
fn a_pause_inside_a_sentence_does_not_split_it() {
    let turns = [turn(0, 900, 0), turn(1_100, 2_000, 0)];
    let heard = heard(&[(0, 1_000, "よ"), (1_000, 2_000, "ろしく")]);
    assert_eq!(
        Labels::new(&turns).lines(span(0, 2_000), &heard),
        ["[話者1] よろしく"]
    );
}

#[test]
fn a_backchannel_leaves_the_sentence_to_its_speaker_and_an_overlap_names_both() {
    let long = heard(&[(0, 10_000, "長い話。")]);
    let lines = |from: u64| {
        let turns = [turn(0, 10_000, 1), turn(from, 10_000, 4)];
        Labels::new(&turns).lines(span(0, 10_000), &long)
    };
    assert_eq!(lines(8_001), ["[話者1] 長い話。"]);
    assert_eq!(lines(8_000), ["[重複: 話者1, 話者2] 長い話。"]);
}

#[test]
fn an_overlap_leaves_out_a_speaker_who_hardly_takes_part() {
    let turns = [turn(0, 10_000, 0), turn(0, 10_000, 1), turn(0, 999, 2)];
    assert_eq!(
        voice(span(0, 10_000), &turns),
        Voice::Several(vec![0, 1]),
        "9.99% of the overlap"
    );
    let turns = [turn(0, 10_000, 0), turn(0, 10_000, 1), turn(0, 1_000, 2)];
    assert_eq!(
        voice(span(0, 10_000), &turns),
        Voice::Several(vec![0, 1, 2])
    );
}

#[test]
fn nobody_is_named_without_enough_speech_or_a_dominant_speaker() {
    let sentence = span(0, 1_000);
    assert_eq!(voice(sentence, &[]), Voice::Unknown);
    assert_eq!(voice(sentence, &[turn(0, 499, 0)]), Voice::Unknown);
    assert_eq!(voice(sentence, &[turn(0, 500, 0)]), Voice::One(0));
    let shared = |at| [turn(0, at, 0), turn(at, 1_000, 1)];
    assert_eq!(voice(sentence, &shared(799)), Voice::Unknown);
    assert_eq!(voice(sentence, &shared(800)), Voice::One(0));
    assert_eq!(voice(sentence, &shared(200)), Voice::One(1));
    assert_eq!(
        voice(span(5, 5), &[turn(0, 10, 0)]),
        Voice::Unknown,
        "no time was said for the sentence"
    );
}

#[test]
fn the_same_speaker_twice_at_once_is_one_voice() {
    let turns = [turn(0, 700, 3), turn(300, 1_000, 3)];
    assert_eq!(voice(span(0, 1_000), &turns), Voice::One(3));
}

#[test]
fn a_region_without_times_is_judged_whole_and_without_the_pads() {
    let region = span(10_000, 26_400);
    let turns = [turn(13_200, 23_200, 0)];
    assert_eq!(
        Labels::new(&turns).lines(region, &untimed("一つ。二つ。")),
        ["[話者1] 一つ。二つ。"]
    );
    assert_eq!(without_padding(region), span(13_200, 23_200));
    assert_eq!(without_padding(span(0, 6_400)), span(0, 6_400));
    assert_eq!(without_padding(span(0, 6_401)), span(3_200, 3_201));
}

#[test]
fn an_unknown_line_uses_no_number_and_a_blank_text_gives_no_line() {
    let turns = [turn(5_000, 6_000, 9)];
    let mut labels = Labels::new(&turns);
    assert_eq!(
        labels.lines(span(0, 1_000), &untimed("誰？")),
        ["[不明] 誰？"]
    );
    assert!(
        labels
            .lines(span(5_000, 6_000), &untimed("\u{3000}\n"))
            .is_empty()
    );
    assert_eq!(
        labels.lines(span(5_000, 6_000), &untimed("はい")),
        ["[話者1] はい"]
    );
}

#[test]
fn numbers_follow_the_transcript_and_not_the_recording() {
    let turns = [
        turn(0, 100, 5),
        turn(2_000, 3_000, 8),
        turn(4_000, 5_000, 1),
        turn(6_000, 7_000, 8),
        turn(6_000, 7_000, 1),
    ];
    let mut labels = Labels::new(&turns);
    let mut line = |start| labels.lines(span(start, start + 1_000), &untimed("文"));
    assert_eq!(line(4_000), ["[話者1] 文"]);
    assert_eq!(line(2_000), ["[話者2] 文"]);
    assert_eq!(line(6_000), ["[重複: 話者1, 話者2] 文"]);
}

#[test]
fn speakers_first_named_together_are_numbered_by_when_they_speak() {
    for (a, b) in [(0, 1), (1, 0)] {
        let turns = [
            turn(0, 1_000, a),
            turn(0, 1_000, b),
            turn(2_000, 3_000, b),
            turn(2_500, 3_500, a),
        ];
        let mut labels = Labels::new(&turns);
        labels.lines(span(0, 1_000), &untimed("二人"));
        assert_eq!(
            labels.lines(span(3_000, 3_500), &untimed("次")),
            ["[話者2] 次"]
        );
    }
}

#[test]
fn sentences_end_after_the_last_mark_and_the_bracket_that_closes_it() {
    let heard = heard(&[
        (0, 1, "「行く"),
        (1, 2, "。"),
        (2, 3, "」"),
        (3, 4, "と!"),
        (4, 5, "?"),
        (5, 6, " え"),
    ]);
    let texts: Vec<_> = heard
        .sentences(span(0, 6))
        .into_iter()
        .map(|(part, said)| (&heard.text()[part], said))
        .collect();
    assert_eq!(
        texts,
        [
            ("「行く。」", span(0, 3)),
            ("と!?", span(3, 5)),
            (" え", span(5, 6))
        ]
    );
}

#[test]
fn sentences_end_after_a_corner_bracket_too() {
    let heard = heard(&[(0, 1, "【はい"), (1, 2, "！"), (2, 3, "】"), (3, 4, "次")]);
    let texts: Vec<_> = heard
        .sentences(span(0, 4))
        .into_iter()
        .map(|(part, said)| (&heard.text()[part], said))
        .collect();
    assert_eq!(texts, [("【はい！】", span(0, 3)), ("次", span(3, 4))]);
    for bracket in ['】', '》', '〉'] {
        let text = format!("はい！{bracket}次");
        let at = text.find('次').unwrap();
        assert!(ends_sentence(&text, at), "{bracket}");
    }
}

#[test]
fn pieces_that_do_not_spell_the_text_leave_it_without_times() {
    let pieces = |pieces: &[&str]| -> Vec<(Span, String)> {
        pieces
            .iter()
            .map(|piece| (span(0, 1), (*piece).to_owned()))
            .collect()
    };
    let from = |text: &str, given: &[&str]| {
        Recognition::from_pieces(text.to_owned(), &pieces(given))
            .tokens()
            .iter()
            .map(|token| token.text_end)
            .collect::<Vec<_>>()
    };
    assert_eq!(from("And so on", &["", " And", " so", " on"]), [3, 6, 9]);
    assert_eq!(from("鰯。", &["\u{fffd}", "\u{fffd}", "。"]), []);
    assert_eq!(from("はい。え", &["はい", "。"]), []);
    assert_eq!(from("はい", &["はい", "。"]), []);
    assert_eq!(from("", &[""]), []);
}

#[test]
fn tokens_must_rise_on_character_boundaries_and_reach_the_end() {
    let token = |text_end| Token {
        span: span(0, 1),
        text_end,
    };
    let made = |ends: &[usize]| {
        Recognition::new(
            "あい ".to_owned(),
            ends.iter().copied().map(token).collect(),
        )
        .is_some()
    };
    assert!(made(&[]) && made(&[3, 6]) && made(&[7]));
    for bad in [&[0, 6][..], &[3, 3, 6], &[6, 3], &[2, 6], &[3], &[3, 8]] {
        assert!(!made(bad), "{bad:?}");
    }
}

const END: u64 = 60;

fn turns() -> impl Strategy<Value = Vec<Turn>> {
    let most = if cfg!(miri) { 4 } else { 12 };
    proptest::collection::vec((0..END, 1..END, 0_u32..4), 0..most).prop_map(|turns| {
        turns
            .into_iter()
            .map(|(start, length, speaker)| turn(start, (start + length).min(END), speaker))
            .collect()
    })
}

fn regions() -> impl Strategy<Value = Vec<(Span, Recognition)>> {
    let sentence = proptest::sample::select(vec!["はい", "。", "え？", "次！", "」", " a"]);
    let region = (
        0..END,
        proptest::collection::vec((0_u64..15, sentence), 0..6),
        any::<bool>(),
    );
    let most = if cfg!(miri) { 3 } else { 8 };
    proptest::collection::vec(region, 1..most).prop_map(|regions| {
        regions
            .into_iter()
            .map(|(start, parts, timed)| {
                let mut at = start;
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
                (span(start, at + 1), heard)
            })
            .collect()
    })
}

fn attribute_reference(
    turns: &[Turn],
    region: Span,
    heard: &Recognition,
) -> Vec<(Span, Vec<Token>, String)> {
    if heard.is_blank() {
        return Vec::new();
    }
    let mut lines: Vec<(Voice, Span, Range<usize>)> = Vec::new();
    for (part, said) in heard.sentences(region) {
        let voice = voice(said, turns);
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
        .map(|(_, span, part)| {
            let raw = &heard.text()[part.clone()];
            let text = raw.trim().to_owned();
            let lead = raw.len() - raw.trim_start().len();
            let mut tokens = Vec::new();
            let mut at = 0;
            for token in heard.tokens() {
                if token.text_end > part.start && token.text_end <= part.end {
                    let text_end = (token.text_end - part.start)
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
            }
            (span, tokens, text)
        })
        .collect()
}

fn transcript(turns: &[Turn], regions: &[(Span, Recognition)]) -> Vec<String> {
    let mut labels = Labels::new(turns);
    regions
        .iter()
        .flat_map(|(region, heard)| labels.lines(*region, heard))
        .collect()
}

fn split(line: &str) -> (&str, &str) {
    line.strip_prefix('[').unwrap().split_once("] ").unwrap()
}

fn counted(sentence: Span, turns: &[Turn]) -> (u64, u64, BTreeMap<u32, (u64, u64)>) {
    let (mut covered, mut overlapped) = (0, 0);
    let mut talks: BTreeMap<u32, (u64, u64)> = BTreeMap::new();
    for at in sentence.start().index()..sentence.end().index() {
        let speaking: BTreeSet<u32> = turns
            .iter()
            .filter(|turn| (turn.span.start().index()..turn.span.end().index()).contains(&at))
            .map(|turn| turn.speaker)
            .collect();
        let shared = u64::from(speaking.len() > 1);
        covered += u64::from(!speaking.is_empty());
        overlapped += shared;
        for speaker in speaking {
            let talk = talks.entry(speaker).or_default();
            talk.0 += 1;
            talk.1 += shared;
        }
    }
    (covered, overlapped, talks)
}

proptest! {
    #![proptest_config(config())]

    #[test]
    fn renumbering_the_models_speakers_changes_no_line(
        turns in turns(),
        regions in regions(),
        ids in Just((0_u32..4).collect::<Vec<_>>()).prop_shuffle(),
        scale in 1_u32..1_000_000,
    ) {
        let renumbered: Vec<Turn> = turns
            .iter()
            .map(|turn| Turn {
                speaker: ids[turn.speaker as usize] * scale,
                ..*turn
            })
            .collect();
        prop_assert_eq!(transcript(&turns, &regions), transcript(&renumbered, &regions));
    }

    #[test]
    fn attributed_lines_keep_tokens_on_the_trimmed_text(
        turns in turns(),
        regions in regions(),
    ) {
        let labels = Labels::new(&turns);
        let mut labels = labels.clone();
        for (region, heard) in &regions {
            let lines = labels.attribute(*region, heard);
            let expected = attribute_reference(&labels.turns, *region, heard);
            prop_assert_eq!(lines.len(), expected.len());
            for (line, (span, tokens, text)) in lines.iter().zip(expected) {
                prop_assert_eq!(line.span, span);
                prop_assert_eq!(&line.text, &text);
                prop_assert_eq!(&line.tokens, &tokens);
                let mut at = 0;
                for token in &line.tokens {
                    prop_assert!(token.text_end > at);
                    prop_assert!(token.text_end <= line.text.len());
                    prop_assert!(line.text.is_char_boundary(token.text_end));
                    at = token.text_end;
                }
            }
        }
    }

    #[test]
    fn the_order_the_turns_settled_in_changes_no_line(
        (turns, shuffled) in turns().prop_flat_map(|turns| {
            (Just(turns.clone()), Just(turns).prop_shuffle())
        }),
        regions in regions(),
    ) {
        prop_assert_eq!(transcript(&turns, &regions), transcript(&shuffled, &regions));
    }

    #[test]
    fn the_lines_hold_all_of_the_text_and_introduce_numbers_in_order(
        turns in turns(),
        regions in regions(),
    ) {
        let lines = transcript(&turns, &regions);
        let dense = |text: &str| text.split_whitespace().collect::<String>();
        let said: String = lines.iter().map(|line| dense(split(line).1)).collect();
        let text: String = regions.iter().map(|(_, heard)| dense(heard.text())).collect();
        prop_assert_eq!(said, text);

        let mut known = 0;
        for line in &lines {
            let (label, _) = split(line);
            if label == "不明" {
                continue;
            }
            let names = label.strip_prefix("重複: ");
            let numbers: Vec<u32> = names
                .unwrap_or(label)
                .split(", ")
                .map(|name| name.strip_prefix("話者").unwrap().parse().unwrap())
                .collect();
            prop_assert_eq!(numbers.len() > 1, names.is_some());
            prop_assert!(numbers.is_sorted_by(|a, b| a < b), "{}", label);
            for number in numbers {
                prop_assert!((1..=known + 1).contains(&number), "{} after {}", label, known);
                known = known.max(number);
            }
        }
    }

    #[test]
    fn a_voice_follows_from_the_samples_each_speaker_holds(
        turns in turns(),
        start in 0..END,
        length in 1..END,
    ) {
        let sentence = span(start, start + length);
        let (covered, overlapped, talks) = counted(sentence, &turns);
        let reaches = |part: u64, whole: u64, percent: u64| part * 100 >= whole * percent;
        let expected = if covered == 0 || !reaches(covered, length, 50) {
            Voice::Unknown
        } else if reaches(overlapped, covered, 20) {
            let together = talks.iter().filter(|(_, talk)| reaches(talk.1, overlapped, 10));
            Voice::Several(together.map(|(speaker, _)| *speaker).collect())
        } else {
            let mut alone = talks.iter().filter(|(_, talk)| reaches(talk.0, covered, 80));
            let first = alone.next();
            prop_assert!(alone.next().is_none(), "two speakers hold the same sentence");
            first.map_or(Voice::Unknown, |(speaker, _)| Voice::One(*speaker))
        };
        prop_assert_eq!(voice(sentence, &turns), expected);
    }
}
