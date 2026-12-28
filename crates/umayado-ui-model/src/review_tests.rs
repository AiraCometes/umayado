use std::collections::BTreeSet;

use proptest::prelude::*;
use proptest::test_runner::TestCaseError;
use umayado_core::speakers::{Recognition, Token, Turn};
use umayado_core::{RATE, SamplePos, Span};

use super::*;
use crate::edit::{
    EditHistory, EditOp, InsertAnchor, InsertedRowId, RowId, SpeakerChoice, SpeakerId, checksum_hex,
};
use crate::projection::{
    Fact, HeardRegion, Mode, RowKey, RowSpeaker, SettledTurns, TranscriptProjection,
};
use crate::shown::SpeakerFilter;

fn span(start: u64, end: u64) -> Span {
    Span::new(SamplePos::new(start), SamplePos::new(end)).expect("valid span")
}

fn signed(body: &str) -> String {
    format!("{body}|crc={}", checksum_hex(body))
}

fn plain_projection(regions: &[(u64, u64, &str)]) -> TranscriptProjection {
    let mut projection = TranscriptProjection::new(Mode::Plain);
    projection.ingest(
        regions
            .iter()
            .map(|&(start, end, text)| {
                Fact::RegionHeard(HeardRegion {
                    span: span(start, end),
                    heard: Recognition::from(text.to_owned()),
                })
            })
            .chain([Fact::Finished]),
    );
    projection
}

fn region_with_timing(index: usize, timing: &Timing, pad: u64) -> HeardRegion {
    let chars = timing.chars as usize;
    let token_count = timing.tokens as usize;
    let zero_count = timing.zero_length as usize;
    let nonzero_count = token_count.saturating_sub(zero_count);
    let text = "a".repeat(chars);
    let region_start = index as u64 * 200_000;
    let hull_start = region_start + pad;
    let said = timing.said;
    let gap = timing.gap.min(said);
    let covered = said - gap;
    let mut spans: Vec<Span> = Vec::with_capacity(token_count);
    let mut cursor = hull_start;
    if gap == 0 {
        if nonzero_count > 0 {
            let base_len = covered / nonzero_count as u64;
            let remainder = covered % nonzero_count as u64;
            for n in 0..nonzero_count {
                let len = base_len + u64::from((n as u64) < remainder);
                spans.push(span(cursor, cursor + len));
                cursor += len;
            }
        }
    } else {
        let rest = covered - 1;
        let left_tokens = nonzero_count - 1;
        let base_len = rest / left_tokens as u64;
        let remainder = rest % left_tokens as u64;
        for n in 0..left_tokens {
            let len = base_len + u64::from((n as u64) < remainder);
            spans.push(span(cursor, cursor + len));
            cursor += len;
        }
        spans.push(span(hull_start + said - 1, hull_start + said));
    }
    for _ in 0..zero_count {
        spans.push(span(hull_start, hull_start));
    }
    let base_chars = chars / token_count;
    let char_remainder = chars % token_count;
    let mut at = 0;
    let tokens: Vec<Token> = spans
        .into_iter()
        .enumerate()
        .map(|(n, token_span)| {
            let len = base_chars + usize::from(n < char_remainder);
            at += len;
            Token {
                span: token_span,
                text_end: at,
            }
        })
        .collect();
    HeardRegion {
        span: span(region_start, region_start + pad * 2 + said),
        heard: Recognition::new(text, tokens).expect("valid recognition"),
    }
}

fn edited_row_for(id: RowId, at: Span, speaker: RowSpeaker, text: &str) -> EditedRow {
    EditedRow {
        id,
        ordinal_index: 0,
        span: at,
        speaker,
        text: text.to_owned(),
        tokens: Vec::new(),
        provisional: false,
    }
}

fn fast_timing() -> Timing {
    Timing {
        chars: 48,
        said: 115_200,
        gap: 11_520,
        tokens: 44,
        zero_length: 3,
    }
}

const GOLDEN: [([u64; 5], i64); 12] = [
    ([42, 88320, 2560, 33, 2], -59034),
    ([29, 106240, 11520, 25, 1], -1279574),
    ([17, 46080, 0, 16, 1], -2067864),
    ([24, 48640, 0, 20, 1], -375416),
    ([26, 88320, 0, 22, 1], -3081172),
    ([48, 115200, 11520, 44, 3], 511145),
    ([40, 143360, 10240, 35, 2], -1911508),
    ([57, 130560, 8960, 51, 3], 176380),
    ([32, 101120, 5120, 28, 1], -1803921),
    ([34, 78080, 1280, 29, 1], -847088),
    ([43, 147200, 6400, 40, 2], -2272835),
    ([35, 90880, 7680, 31, 3], -216674),
];

const ALL_TIMINGS: [(u64, u64, u64, u64, u64); 80] = [
    (42, 88320, 2560, 33, 2),
    (29, 106240, 11520, 25, 1),
    (17, 46080, 0, 16, 1),
    (24, 48640, 0, 20, 1),
    (26, 88320, 0, 22, 1),
    (48, 115200, 11520, 44, 3),
    (40, 143360, 10240, 35, 2),
    (57, 130560, 8960, 51, 3),
    (32, 101120, 5120, 28, 1),
    (34, 78080, 1280, 29, 1),
    (43, 147200, 6400, 40, 2),
    (35, 90880, 7680, 31, 3),
    (39, 128000, 10240, 32, 1),
    (26, 56320, 7680, 20, 2),
    (39, 134400, 11520, 34, 2),
    (53, 125440, 5120, 43, 2),
    (53, 131840, 6400, 43, 3),
    (35, 80640, 8960, 30, 2),
    (40, 129280, 8960, 32, 2),
    (33, 96000, 6400, 29, 2),
    (33, 134400, 33280, 25, 3),
    (42, 106240, 7680, 35, 2),
    (33, 111360, 23040, 27, 2),
    (42, 92160, 1280, 38, 2),
    (37, 107520, 5120, 32, 2),
    (49, 120320, 5120, 42, 2),
    (42, 151040, 5120, 38, 1),
    (37, 90880, 5120, 29, 3),
    (27, 81920, 0, 22, 1),
    (48, 122880, 5120, 42, 2),
    (37, 119040, 16640, 29, 2),
    (21, 51200, 0, 20, 1),
    (22, 65280, 10240, 19, 1),
    (25, 70400, 2560, 23, 2),
    (27, 74240, 8960, 27, 2),
    (8, 12800, 0, 5, 1),
    (47, 92160, 3840, 35, 2),
    (46, 101120, 3840, 40, 2),
    (40, 88320, 2560, 30, 2),
    (54, 117760, 12800, 46, 5),
    (28, 67840, 2560, 25, 1),
    (57, 120320, 16640, 48, 5),
    (55, 129280, 2560, 42, 2),
    (52, 108800, 6400, 40, 3),
    (37, 72960, 3840, 33, 3),
    (38, 94720, 3840, 29, 2),
    (30, 65280, 2560, 22, 2),
    (69, 133120, 10240, 54, 4),
    (49, 121600, 8960, 42, 3),
    (28, 56320, 2560, 19, 2),
    (49, 121600, 20480, 40, 3),
    (60, 111360, 5120, 49, 4),
    (32, 75520, 2560, 30, 2),
    (37, 103680, 3840, 30, 2),
    (50, 135680, 29440, 40, 3),
    (43, 108800, 7680, 34, 2),
    (40, 85760, 5120, 32, 3),
    (36, 87040, 2560, 35, 2),
    (59, 121600, 2560, 50, 2),
    (45, 98560, 5120, 37, 2),
    (40, 92160, 8960, 32, 3),
    (63, 110080, 12800, 47, 2),
    (35, 81920, 0, 27, 1),
    (45, 93440, 1280, 36, 2),
    (43, 102400, 5120, 34, 2),
    (36, 74240, 2560, 31, 1),
    (26, 70400, 6400, 23, 1),
    (40, 79360, 2560, 33, 2),
    (29, 60160, 2560, 22, 2),
    (33, 79360, 1280, 27, 2),
    (55, 122880, 7680, 49, 4),
    (32, 74240, 6400, 27, 2),
    (54, 113920, 8960, 45, 2),
    (33, 80640, 10240, 24, 3),
    (40, 94720, 14080, 34, 2),
    (43, 93440, 3840, 32, 2),
    (29, 67840, 3840, 22, 1),
    (48, 97280, 6400, 40, 2),
    (38, 90880, 2560, 34, 2),
    (44, 97280, 7680, 35, 2),
];

#[test]
fn golden_scores_match_frozen_rules() {
    assert_eq!(FLOOR, -59_194);
    for (index, &([chars, said, gap, tokens, zero_length], expected)) in GOLDEN.iter().enumerate() {
        let timing = Timing {
            chars,
            said,
            gap,
            tokens,
            zero_length,
        };
        let score = timing.score();
        assert_eq!(score.total(), expected, "row {index}");
        assert_eq!(score.is_suspect(), expected >= FLOOR, "row {index}");
        let fact = region_with_timing(index, &timing, 3_200);
        let measured = Timing::of(fact.heard.text(), fact.heard.tokens()).expect("measured timing");
        assert_eq!(measured, timing, "row {index}");
        assert_eq!(measured.score().total(), expected, "row {index}");
    }
    assert!(
        Timing {
            chars: 42,
            said: 88320,
            gap: 2560,
            tokens: 33,
            zero_length: 2,
        }
        .score()
        .is_suspect()
    );
    assert!(
        !Timing {
            chars: 29,
            said: 106240,
            gap: 11520,
            tokens: 25,
            zero_length: 1,
        }
        .score()
        .is_suspect()
    );
}

#[test]
fn golden_top_ten_percent_matches_frozen_rules() {
    let mut projection = TranscriptProjection::new(Mode::Plain);
    let facts: Vec<Fact> = ALL_TIMINGS
        .iter()
        .enumerate()
        .map(|(index, &(chars, said, gap, tokens, zero_length))| {
            let timing = Timing {
                chars,
                said,
                gap,
                tokens,
                zero_length,
            };
            Fact::RegionHeard(region_with_timing(index, &timing, 3_200))
        })
        .chain([Fact::Finished])
        .collect();
    projection.ingest(facts);
    let detected = detect(&projection);
    assert_eq!(detected.untimed_rows, 0);
    let selected: BTreeSet<usize> = detected
        .diagnostics
        .iter()
        .filter_map(|diagnostic| match diagnostic.finding {
            Finding::SuspectWords(_) => Some(diagnostic.row.region),
            _ => None,
        })
        .collect();
    assert_eq!(selected, BTreeSet::from([35, 61, 54, 41, 13, 50, 74, 47]));
    assert_eq!(detected.diagnostics.len(), 8);
}

#[test]
fn timing_uses_the_token_hull_not_the_padded_row_span() {
    let timing = fast_timing();
    let region = region_with_timing(0, &timing, 3_200);
    let hull_start = region.span.start().index() + 3_200;
    let hull = span(hull_start, hull_start + timing.said);

    let mut plain = TranscriptProjection::new(Mode::Plain);
    plain.ingest([Fact::RegionHeard(region.clone()), Fact::Finished]);

    let mut diarized = TranscriptProjection::new(Mode::Diarized);
    diarized.ingest([
        Fact::RegionHeard(region.clone()),
        Fact::TurnsSettled(SettledTurns {
            turns: vec![Turn {
                span: hull,
                speaker: 0,
            }],
            watermark: region.span.end(),
        }),
        Fact::Finished,
    ]);
    assert_ne!(plain.rows()[0].span, hull);
    assert_eq!(diarized.rows()[0].span, hull);

    let plain_detected = detect(&plain);
    let diarized_detected = detect(&diarized);
    let plain_finding = plain_detected
        .diagnostics
        .iter()
        .find_map(|diagnostic| match diagnostic.finding {
            Finding::SuspectWords(timing) => Some(timing),
            _ => None,
        })
        .expect("plain suspect");
    let diarized_finding = diarized_detected
        .diagnostics
        .iter()
        .find_map(|diagnostic| match diagnostic.finding {
            Finding::SuspectWords(timing) => Some(timing),
            _ => None,
        })
        .expect("diarized suspect");
    assert_eq!(plain_finding, diarized_finding);
    assert_eq!(
        plain_finding.score().total(),
        diarized_finding.score().total()
    );
}

#[test]
fn timing_measures_hull_union_gap_and_zero_tokens() {
    let text = "あ い う\nえ";
    let tokens = [
        Token {
            span: span(150, 300),
            text_end: 3,
        },
        Token {
            span: span(100, 200),
            text_end: 6,
        },
        Token {
            span: span(200, 200),
            text_end: 9,
        },
        Token {
            span: span(310, 320),
            text_end: 12,
        },
    ];
    let timing = Timing::of(text, &tokens).expect("timing");
    assert_eq!(
        timing,
        Timing {
            chars: 4,
            said: 220,
            gap: 10,
            tokens: 4,
            zero_length: 1,
        }
    );
    assert_eq!(Timing::of(text, &[]), None);
}

#[test]
fn score_clamps_zero_flag_and_sign_order() {
    let zero_said = Timing {
        chars: 9,
        said: 0,
        gap: 0,
        tokens: 1,
        zero_length: 0,
    };
    let score = zero_said.score();
    assert_eq!(score.pace, -PACE_MEAN);
    assert_eq!(score.gap, GAP_FULL as i64 - GAP_MEAN);

    let huge = Timing {
        chars: u64::MAX,
        said: 1,
        gap: u64::MAX,
        tokens: 1,
        zero_length: 0,
    }
    .score();
    let limit = i64::MAX / 4;
    assert_eq!(huge.pace, limit - PACE_MEAN);
    assert_eq!(huge.gap, GAP_FULL as i64 - GAP_MEAN);

    assert_eq!(
        Timing {
            chars: 1,
            said: 100,
            gap: 0,
            tokens: 5,
            zero_length: 1,
        }
        .score()
        .zero_length,
        ZERO_FLAG - ZERO_MEAN
    );
    assert_eq!(
        Timing {
            chars: 1,
            said: 100,
            gap: 0,
            tokens: 6,
            zero_length: 1,
        }
        .score()
        .zero_length,
        -ZERO_MEAN
    );

    let exact_floor = Score {
        pace: -PACE_MEAN,
        gap: -GAP_MEAN,
        zero_length: FLOOR + PACE_MEAN + GAP_MEAN,
    };
    assert_eq!(exact_floor.total(), FLOOR);
    assert!(exact_floor.is_suspect());
    let below = Score {
        zero_length: exact_floor.zero_length - 1,
        ..exact_floor
    };
    assert!(!below.is_suspect());

    let ordered = Score {
        pace: 2 * SIGMA,
        gap: 3 * SIGMA,
        zero_length: 3 * SIGMA,
    };
    assert_eq!(
        ordered.signs(),
        vec![Sign::TimeGap, Sign::ZeroLengthWords, Sign::FastSpeech]
    );
    let single = Score {
        pace: -1,
        gap: -2,
        zero_length: -3,
    };
    assert_eq!(single.signs(), vec![Sign::FastSpeech]);
}

#[test]
fn budget_rounds_half_up_and_is_bounded() {
    assert_eq!(budget(0), 0);
    assert_eq!(budget(1), 1);
    assert_eq!(budget(4), 1);
    assert_eq!(budget(5), 1);
    assert_eq!(budget(9), 1);
    assert_eq!(budget(10), 1);
    assert_eq!(budget(14), 1);
    assert_eq!(budget(15), 2);
    assert_eq!(budget(19), 2);
    assert_eq!(budget(24), 2);
    assert_eq!(budget(25), 3);
    for rows in 1..=300 {
        let kept = budget(rows);
        assert!((1..=rows).contains(&kept), "rows={rows}");
    }
}

#[test]
fn diagnostic_codes_sources_tags_and_text_keys() {
    let codes = [
        DiagnosticCode::SuspectWords,
        DiagnosticCode::RegionCut,
        DiagnosticCode::SpeakerUnknown,
        DiagnosticCode::SpeakerOverlap,
        DiagnosticCode::GlossaryCandidate,
        DiagnosticCode::ModelDisagreement,
    ];
    for code in codes {
        assert_eq!(DiagnosticCode::from_wire_tag(code.wire_tag()), Some(code));
        assert_eq!(code.source(), code.source());
        assert!(!code.short_japanese().is_empty());
        assert_eq!(
            code.is_about_text(),
            matches!(
                code,
                DiagnosticCode::SuspectWords
                    | DiagnosticCode::GlossaryCandidate
                    | DiagnosticCode::ModelDisagreement
            )
        );
    }
    assert_eq!(DiagnosticCode::from_wire_tag("unknown"), None);
    assert_eq!(
        DiagnosticCode::SuspectWords.source(),
        DiagnosticSource::WordTimes
    );
    assert_eq!(
        DiagnosticCode::RegionCut.source(),
        DiagnosticSource::VoiceDetection
    );
    assert_eq!(
        DiagnosticCode::SpeakerUnknown.source(),
        DiagnosticSource::Diarization
    );
    assert_eq!(
        DiagnosticCode::SpeakerOverlap.source(),
        DiagnosticSource::Diarization
    );
    assert_eq!(
        DiagnosticCode::GlossaryCandidate.source(),
        DiagnosticSource::Glossary
    );
    assert_eq!(
        DiagnosticCode::ModelDisagreement.source(),
        DiagnosticSource::MultiModel
    );
    assert_eq!(
        CandidateSource::Glossary.code(),
        DiagnosticCode::GlossaryCandidate
    );
    assert_eq!(
        CandidateSource::ModelDisagreement.code(),
        DiagnosticCode::ModelDisagreement
    );

    assert_eq!(TextKey::of("").value(), 0xcbf2_9ce4_8422_2325);
    assert_eq!(TextKey::of("a").value(), 0xaf63_dc4c_8601_ec8c);
    assert_eq!(TextKey::of(" a \n"), TextKey::of("a"));
    assert_ne!(TextKey::of("a"), TextKey::of("b"));
}

#[test]
fn edited_suspect_row_reasons_use_current_text_rate() {
    let row_key = RowKey { region: 0, line: 0 };
    let anchor = span(0, u64::from(RATE));
    let timing = Timing {
        chars: 40,
        said: u64::from(RATE),
        gap: 0,
        tokens: 4,
        zero_length: 0,
    };
    let diagnostic = Diagnostic::new(
        row_key,
        anchor,
        Finding::SuspectWords(timing),
        "あ".repeat(40),
    );
    let row = edited_row_for(
        RowId::Recognised(row_key),
        anchor,
        RowSpeaker::Plain,
        &"あ".repeat(20),
    );
    assert_eq!(diagnostic.state(Some(&row)), BaselineState::Updated);
    let reasons = diagnostic.reasons_for(Some(&row), |_| String::new());
    assert!(
        reasons
            .iter()
            .any(|reason| reason.contains("1秒に 20.0 文字")),
        "{reasons:?}"
    );
    assert!(
        reasons.iter().all(|reason| !reason.contains("40.0")),
        "{reasons:?}"
    );

    let merged = edited_row_for(
        RowId::Recognised(row_key),
        span(0, u64::from(RATE) * 2),
        RowSpeaker::Plain,
        &"あ".repeat(20),
    );
    assert_eq!(diagnostic.state(Some(&merged)), BaselineState::Updated);
    let merged_reasons = diagnostic.reasons_for(Some(&merged), |_| String::new());
    assert!(
        merged_reasons
            .iter()
            .any(|reason| reason.contains("1秒に 40.0 文字")),
        "{merged_reasons:?}"
    );
    assert!(
        merged_reasons.iter().all(|reason| !reason.contains("20.0")),
        "{merged_reasons:?}"
    );

    let region = region_with_timing(0, &timing, 3_200);
    let mut projection = TranscriptProjection::new(Mode::Plain);
    projection.ingest([Fact::RegionHeard(region), Fact::Finished]);
    let detected = detect(&projection);
    let row_id = RowId::Recognised(row_key);
    let mut history = EditHistory::new();
    history.push(EditOp::SetRowText {
        row: row_id,
        text: "あ".repeat(20),
    });
    let edited = EditedTranscript::build(&projection, &history);
    let queue = ReviewQueue::build(
        &detected.diagnostics,
        &[],
        &edited,
        &ReviewStore::default(),
        &SpeakerFilter::default(),
    );
    let item = queue.item(row_id).expect("review item");
    let finding = item
        .findings
        .iter()
        .find(|finding| matches!(finding.diagnostic.finding, Finding::SuspectWords(_)))
        .expect("suspect finding");
    assert_eq!(finding.state, BaselineState::Updated);
    let reasons = finding.reasons(edited.row(item.row), |id| id.default_name());
    assert!(
        reasons
            .iter()
            .any(|reason| reason.contains("1秒に 20.0 文字")),
        "{reasons:?}"
    );
    assert!(
        reasons.iter().all(|reason| !reason.contains("40.0")),
        "{reasons:?}"
    );
}

#[test]
fn reasons_are_non_empty_and_show_figures() {
    let fast = Finding::SuspectWords(Timing {
        chars: 10,
        said: 16_000,
        gap: 0,
        tokens: 5,
        zero_length: 0,
    });
    assert_eq!(
        fast.reasons(|_| String::new()),
        vec!["話速が高い（1秒に 10.0 文字）"]
    );

    let gap = Finding::SuspectWords(Timing {
        chars: 1,
        said: 10_000,
        gap: 2_500,
        tokens: 1,
        zero_length: 0,
    });
    assert_eq!(
        gap.reasons(|_| String::new()),
        vec!["単語時刻の空白が大きい（25%）"]
    );

    let zero = Finding::SuspectWords(Timing {
        chars: 1,
        said: 16_000,
        gap: 0,
        tokens: 4,
        zero_length: 1,
    });
    assert_eq!(
        zero.reasons(|_| String::new()),
        vec!["長さのない単語が多い（25%）"]
    );

    let zero_said = Finding::SuspectWords(Timing {
        chars: 1,
        said: 0,
        gap: 0,
        tokens: 0,
        zero_length: 0,
    });
    let reasons = zero_said.reasons(|_| String::new());
    assert_eq!(reasons, vec!["単語時刻の長さが 0 です"]);

    let zero_hull = Finding::SuspectWords(Timing {
        chars: 2,
        said: 0,
        gap: 0,
        tokens: 1,
        zero_length: 1,
    });
    let reasons = zero_hull.reasons(|_| String::new());
    assert_eq!(reasons, vec!["長さのない単語が多い（100%）"]);
    assert!(
        reasons
            .iter()
            .all(|reason| !reason.contains("空白が大きい（0%）"))
    );

    let combined = Finding::SuspectWords(fast_timing());
    let reasons = combined.reasons(|_| String::new());
    assert!(!reasons.is_empty());
    assert!(reasons.iter().all(|reason| !reason.is_empty()));

    assert_eq!(
        Finding::RegionCut.reasons(|_| String::new()),
        vec!["VAD上限(25秒)で分割"]
    );
    assert_eq!(
        Finding::SpeakerUnknown.reasons(|_| String::new()),
        vec!["話者不明"]
    );
    let speaker = SpeakerId::new(1).expect("nonzero");
    let speaker_two = SpeakerId::new(2).expect("nonzero");
    assert_eq!(
        Finding::SpeakerOverlap(vec![speaker, speaker_two]).reasons(|id| id.default_name()),
        vec!["話者が重複（話者1、話者2）"]
    );
    assert_eq!(
        Finding::SpeakerOverlap(Vec::new()).reasons(|id| id.default_name()),
        vec!["話者が重複"]
    );

    let candidate = Finding::Candidate {
        source: CandidateSource::Glossary,
        reason: "「間違い」に置換".to_owned(),
        fixes: Vec::new(),
    };
    assert_eq!(
        candidate.reasons(|_| String::new()),
        vec!["「間違い」に置換"]
    );
    let empty_candidate = Finding::Candidate {
        source: CandidateSource::ModelDisagreement,
        reason: "  ".to_owned(),
        fixes: Vec::new(),
    };
    assert_eq!(
        empty_candidate.reasons(|_| String::new()),
        vec!["モデル間で結果が不一致"]
    );
    assert_eq!(
        Finding::Candidate {
            source: CandidateSource::Glossary,
            reason: String::new(),
            fixes: Vec::new(),
        }
        .reasons(|_| String::new()),
        vec!["登録用語の候補"]
    );
}

#[test]
fn detect_structural_untimed_and_cut_boundaries() {
    let mut projection = TranscriptProjection::new(Mode::Plain);
    projection.ingest([
        Fact::RegionHeard(HeardRegion {
            span: span(0, CUT_SAMPLES),
            heard: Recognition::from("あ".to_owned()),
        }),
        Fact::RegionHeard(HeardRegion {
            span: span(1_000_000, 1_000_000 + CUT_SAMPLES - 1),
            heard: Recognition::from("い".to_owned()),
        }),
        Fact::RegionHeard(region_with_timing(20, &fast_timing(), 3_200)),
    ]);
    let before = detect(&projection);
    assert_eq!(before.untimed_rows, 2);
    let cuts: Vec<(RowKey, Span)> = before
        .diagnostics
        .iter()
        .filter_map(|diagnostic| match diagnostic.finding {
            Finding::RegionCut => Some((diagnostic.row, diagnostic.anchor)),
            _ => None,
        })
        .collect();
    assert_eq!(
        cuts,
        vec![(RowKey { region: 0, line: 0 }, span(0, CUT_SAMPLES))]
    );
    assert!(
        before
            .diagnostics
            .iter()
            .all(|diagnostic| !matches!(diagnostic.finding, Finding::SuspectWords(_)))
    );

    projection.apply(Fact::Finished);
    let after = detect(&projection);
    assert!(
        after
            .diagnostics
            .iter()
            .any(|diagnostic| matches!(diagnostic.finding, Finding::SuspectWords(_)))
    );
    assert_eq!(after.untimed_rows, 2);
}

#[test]
fn detect_ranking_ties_floor_and_provisional_rows() {
    let fast = fast_timing();
    let mut projection = TranscriptProjection::new(Mode::Plain);
    projection.ingest([
        Fact::RegionHeard(region_with_timing(0, &fast, 3_200)),
        Fact::RegionHeard(region_with_timing(1, &fast, 3_200)),
        Fact::Finished,
    ]);
    let detected = detect(&projection);
    let suspects: Vec<RowKey> = detected
        .diagnostics
        .iter()
        .filter_map(|diagnostic| match diagnostic.finding {
            Finding::SuspectWords(_) => Some(diagnostic.row),
            _ => None,
        })
        .collect();
    assert_eq!(suspects, vec![RowKey { region: 0, line: 0 }]);

    let slow = Timing {
        chars: 1,
        said: 1_000_000,
        gap: 0,
        tokens: 1,
        zero_length: 0,
    };
    let mut slow_projection = TranscriptProjection::new(Mode::Plain);
    slow_projection.ingest([
        Fact::RegionHeard(region_with_timing(0, &slow, 3_200)),
        Fact::RegionHeard(region_with_timing(1, &slow, 3_200)),
        Fact::Finished,
    ]);
    assert!(
        detect(&slow_projection)
            .diagnostics
            .iter()
            .all(|diagnostic| !matches!(diagnostic.finding, Finding::SuspectWords(_)))
    );

    let early = region_with_timing(1, &fast, 3_200);
    let late = region_with_timing(0, &fast, 3_200);
    let mut start_tie = TranscriptProjection::new(Mode::Plain);
    start_tie.ingest([
        Fact::RegionHeard(HeardRegion {
            span: early.span,
            heard: early.heard,
        }),
        Fact::RegionHeard(HeardRegion {
            span: late.span,
            heard: late.heard,
        }),
        Fact::Finished,
    ]);
    let selected = detect(&start_tie)
        .diagnostics
        .into_iter()
        .find_map(|diagnostic| match diagnostic.finding {
            Finding::SuspectWords(_) => Some(diagnostic.row),
            _ => None,
        })
        .expect("suspect");
    assert_eq!(selected, RowKey { region: 1, line: 0 });

    let mut provisional = TranscriptProjection::new(Mode::Diarized);
    provisional.apply(Fact::RegionHeard(region_with_timing(0, &fast, 3_200)));
    let live = detect(&provisional);
    assert!(live.diagnostics.is_empty());
    assert_eq!(live.untimed_rows, 0);
}

#[test]
fn detect_reports_unknown_overlap_and_last_row_of_cut_region() {
    let timing = Timing {
        chars: 12,
        said: 16_000,
        gap: 0,
        tokens: 4,
        zero_length: 0,
    };
    let region = region_with_timing(0, &timing, 3_200);
    let hull = {
        let first = region.heard.tokens()[0].span;
        let last = region.heard.tokens()[region.heard.tokens().len() - 1].span;
        first.hull(last)
    };
    let start = region.span.start().index();
    let long = span(start, start + CUT_SAMPLES);
    let mut unknown = TranscriptProjection::new(Mode::Diarized);
    unknown.ingest([
        Fact::RegionHeard(region.clone()),
        Fact::TurnsSettled(SettledTurns {
            turns: Vec::new(),
            watermark: span(start, start + 400_000).end(),
        }),
        Fact::Finished,
    ]);
    let unknown_found = detect(&unknown);
    assert!(unknown_found.diagnostics.iter().any(|diagnostic| {
        matches!(diagnostic.finding, Finding::SpeakerUnknown)
            && diagnostic.row == RowKey { region: 0, line: 0 }
    }));

    let mut overlap = TranscriptProjection::new(Mode::Diarized);
    overlap.ingest([
        Fact::RegionHeard(region.clone()),
        Fact::TurnsSettled(SettledTurns {
            turns: vec![
                Turn {
                    span: hull,
                    speaker: 0,
                },
                Turn {
                    span: hull,
                    speaker: 1,
                },
            ],
            watermark: span(start, start + 400_000).end(),
        }),
        Fact::Finished,
    ]);
    let overlap_found = detect(&overlap);
    let overlap_ids: Vec<SpeakerId> = overlap_found
        .diagnostics
        .iter()
        .find_map(|diagnostic| match &diagnostic.finding {
            Finding::SpeakerOverlap(ids) => Some(ids.clone()),
            _ => None,
        })
        .expect("overlap");
    assert_eq!(overlap_ids.len(), 2);

    let mut cut = TranscriptProjection::new(Mode::Plain);
    let mut long_region = region_with_timing(0, &timing, 3_200);
    long_region.span = long;
    cut.ingest([Fact::RegionHeard(long_region), Fact::Finished]);
    let cut_found = detect(&cut);
    assert!(cut_found.diagnostics.iter().any(|diagnostic| {
        matches!(diagnostic.finding, Finding::RegionCut)
            && diagnostic.row == RowKey { region: 0, line: 0 }
            && diagnostic.anchor == long
    }));
}

#[test]
fn baseline_state_covers_every_finding_and_edit() {
    let row_id = RowId::Recognised(RowKey { region: 0, line: 0 });
    let at = span(100, 500);
    let timing = fast_timing();
    let suspect = Diagnostic::new(
        RowKey { region: 0, line: 0 },
        at,
        Finding::SuspectWords(timing),
        "a".repeat(48),
    );
    let same = edited_row_for(row_id, at, RowSpeaker::Plain, &"a".repeat(48));
    assert_eq!(suspect.state(Some(&same)), BaselineState::Unchanged);
    assert_eq!(suspect.state(None), BaselineState::Absent);
    let slow = edited_row_for(row_id, at, RowSpeaker::Plain, "a");
    assert_eq!(suspect.state(Some(&slow)), BaselineState::Absent);
    let still_fast = edited_row_for(row_id, at, RowSpeaker::Plain, &"a".repeat(60));
    assert_eq!(suspect.state(Some(&still_fast)), BaselineState::Updated);
    let moved = edited_row_for(row_id, span(100, 900), RowSpeaker::Plain, "a");
    assert_eq!(suspect.state(Some(&moved)), BaselineState::Updated);

    let region_cut = Diagnostic::new(
        RowKey { region: 0, line: 1 },
        span(0, CUT_SAMPLES),
        Finding::RegionCut,
        "last".to_owned(),
    );
    let cut_row = edited_row_for(
        RowId::Recognised(RowKey { region: 0, line: 1 }),
        at,
        RowSpeaker::Plain,
        "last",
    );
    assert_eq!(region_cut.state(Some(&cut_row)), BaselineState::Unchanged);
    let changed = edited_row_for(
        RowId::Recognised(RowKey { region: 0, line: 1 }),
        at,
        RowSpeaker::Plain,
        "other",
    );
    assert_eq!(region_cut.state(Some(&changed)), BaselineState::Updated);
    let retargeted = edited_row_for(row_id, at, RowSpeaker::Plain, "last");
    assert_eq!(region_cut.state(Some(&retargeted)), BaselineState::Updated);
    assert_eq!(region_cut.state(None), BaselineState::Absent);

    let unknown = Diagnostic::new(
        RowKey { region: 0, line: 0 },
        at,
        Finding::SpeakerUnknown,
        "text".to_owned(),
    );
    assert_eq!(
        unknown.state(Some(&edited_row_for(
            row_id,
            at,
            RowSpeaker::Unknown,
            "text"
        ))),
        BaselineState::Unchanged
    );
    assert_eq!(
        unknown.state(Some(&edited_row_for(
            row_id,
            at,
            RowSpeaker::Unknown,
            "edited"
        ))),
        BaselineState::Updated
    );
    assert_eq!(
        unknown.state(Some(&edited_row_for(
            row_id,
            at,
            RowSpeaker::Overlap(vec![1, 2]),
            "text"
        ))),
        BaselineState::Updated
    );
    assert_eq!(
        unknown.state(Some(&edited_row_for(
            row_id,
            at,
            RowSpeaker::Pending,
            "text"
        ))),
        BaselineState::Updated
    );
    for resolved in [RowSpeaker::Single(1), RowSpeaker::Plain] {
        assert_eq!(
            unknown.state(Some(&edited_row_for(row_id, at, resolved, "text"))),
            BaselineState::Absent
        );
    }

    let one = SpeakerId::new(1).expect("nonzero");
    let two = SpeakerId::new(2).expect("nonzero");
    let overlap = Diagnostic::new(
        RowKey { region: 0, line: 0 },
        at,
        Finding::SpeakerOverlap(vec![one, two]),
        "text".to_owned(),
    );
    assert_eq!(
        overlap.state(Some(&edited_row_for(
            row_id,
            at,
            RowSpeaker::Overlap(vec![1, 2]),
            "text"
        ))),
        BaselineState::Unchanged
    );
    assert_eq!(
        overlap.state(Some(&edited_row_for(
            row_id,
            at,
            RowSpeaker::Overlap(vec![1, 2]),
            "edited"
        ))),
        BaselineState::Updated
    );
    assert_eq!(
        overlap.state(Some(&edited_row_for(
            row_id,
            at,
            RowSpeaker::Overlap(vec![1, 3]),
            "text"
        ))),
        BaselineState::Updated
    );
    assert_eq!(
        overlap.state(Some(&edited_row_for(
            row_id,
            at,
            RowSpeaker::Unknown,
            "text"
        ))),
        BaselineState::Updated
    );
    for resolved in [RowSpeaker::Single(1), RowSpeaker::Plain] {
        assert_eq!(
            overlap.state(Some(&edited_row_for(row_id, at, resolved, "text"))),
            BaselineState::Absent
        );
    }

    let candidate = Diagnostic::new(
        RowKey { region: 0, line: 0 },
        at,
        Finding::Candidate {
            source: CandidateSource::Glossary,
            reason: "fix".to_owned(),
            fixes: Vec::new(),
        },
        "text".to_owned(),
    );
    assert_eq!(
        candidate.state(Some(&edited_row_for(row_id, at, RowSpeaker::Plain, "text"))),
        BaselineState::Unchanged
    );
    assert_eq!(
        candidate.state(Some(&edited_row_for(
            row_id,
            at,
            RowSpeaker::Plain,
            "other"
        ))),
        BaselineState::Updated
    );
}

#[test]
fn set_region_text_merged_rows_avoid_rescore_and_cut_survives() {
    let first_span = span(3_200, 4_800);
    let second_span = span(40_000, 48_000);
    let text = "ああああああああああ。いい。";
    let tokens = vec![
        Token {
            span: first_span,
            text_end: 33,
        },
        Token {
            span: second_span,
            text_end: 42,
        },
    ];
    let recognized = Recognition::new(text.to_owned(), tokens).expect("recognition");
    let region = span(0, CUT_SAMPLES);
    let row0 = RowId::Recognised(RowKey { region: 0, line: 0 });
    let row1 = RowId::Recognised(RowKey { region: 0, line: 1 });

    let mut projection = TranscriptProjection::new(Mode::Diarized);
    projection.ingest([
        Fact::RegionHeard(HeardRegion {
            span: region,
            heard: recognized,
        }),
        Fact::TurnsSettled(SettledTurns {
            turns: vec![
                Turn {
                    span: first_span,
                    speaker: 0,
                },
                Turn {
                    span: second_span,
                    speaker: 1,
                },
            ],
            watermark: region.end(),
        }),
        Fact::Finished,
    ]);
    assert_eq!(projection.rows().len(), 2);
    let detected = detect(&projection);
    assert!(detected.diagnostics.iter().any(|diagnostic| {
        diagnostic.row == RowKey { region: 0, line: 0 }
            && matches!(diagnostic.finding, Finding::SuspectWords(_))
    }));
    assert!(detected.diagnostics.iter().any(|diagnostic| {
        diagnostic.row == RowKey { region: 0, line: 1 }
            && matches!(diagnostic.finding, Finding::RegionCut)
            && diagnostic.anchor == region
    }));

    let store = ReviewStore::default();
    let filter = SpeakerFilter::default();
    let mut history = EditHistory::new();
    history.push(EditOp::SetRegionText {
        region: 0,
        text: "あ".to_owned(),
    });
    let edited = EditedTranscript::build(&projection, &history);
    assert_eq!(edited.rows().len(), 1);
    let queue = ReviewQueue::build(&detected.diagnostics, &[], &edited, &store, &filter);
    assert_eq!(queue.open(), 1);
    let item = queue.item(row0).expect("merged row");
    assert_eq!(item.findings.len(), 2);
    let suspect_finding = item
        .findings
        .iter()
        .find(|finding| matches!(finding.diagnostic.finding, Finding::SuspectWords(_)))
        .expect("suspect finding");
    assert_eq!(suspect_finding.state, BaselineState::Updated);
    let cut_finding = item
        .findings
        .iter()
        .find(|finding| matches!(finding.diagnostic.finding, Finding::RegionCut))
        .expect("cut finding");
    assert_eq!(cut_finding.state, BaselineState::Updated);
    assert_eq!(cut_finding.key.anchor(), (region.start(), region.end()));
    assert_eq!(cut_finding.diagnostic.row, RowKey { region: 0, line: 1 });
    assert_eq!(item.row, row0);
    assert!(
        !suspect_finding
            .diagnostic
            .reasons(|id| id.default_name())
            .is_empty()
    );
    assert!(queue.item(row1).is_none());

    let mut delete_last = EditHistory::new();
    delete_last.push(EditOp::DeleteRow { row: row1 });
    let edited = EditedTranscript::build(&projection, &delete_last);
    let queue = ReviewQueue::build(&detected.diagnostics, &[], &edited, &store, &filter);
    let item = queue.item(row0).expect("surviving row");
    let cut_finding = item
        .findings
        .iter()
        .find(|finding| matches!(finding.diagnostic.finding, Finding::RegionCut))
        .expect("cut survives on remaining row");
    assert_eq!(cut_finding.state, BaselineState::Updated);
    let suspect_finding = item
        .findings
        .iter()
        .find(|finding| matches!(finding.diagnostic.finding, Finding::SuspectWords(_)))
        .expect("suspect");
    assert_eq!(suspect_finding.state, BaselineState::Unchanged);

    let mut delete_region = EditHistory::new();
    delete_region.push(EditOp::DeleteRegion { region: 0 });
    let edited = EditedTranscript::build(&projection, &delete_region);
    let queue = ReviewQueue::build(&detected.diagnostics, &[], &edited, &store, &filter);
    assert_eq!(queue.open(), 0);
    assert!(queue.items().is_empty());
}

#[test]
fn overlap_to_unknown_does_not_resolve_and_undo_restores() {
    let timing = Timing {
        chars: 5,
        said: 16_000,
        gap: 0,
        tokens: 4,
        zero_length: 0,
    };
    let region = region_with_timing(0, &timing, 3_200);
    let hull = {
        let first = region.heard.tokens()[0].span;
        let last = region.heard.tokens()[region.heard.tokens().len() - 1].span;
        first.hull(last)
    };
    let watermark = region.span.end();
    let mut projection = TranscriptProjection::new(Mode::Diarized);
    projection.ingest([
        Fact::RegionHeard(region),
        Fact::TurnsSettled(SettledTurns {
            turns: vec![
                Turn {
                    span: hull,
                    speaker: 0,
                },
                Turn {
                    span: hull,
                    speaker: 1,
                },
            ],
            watermark,
        }),
        Fact::Finished,
    ]);
    let detected = detect(&projection);
    let diagnostic = detected
        .diagnostics
        .iter()
        .find(|diagnostic| matches!(diagnostic.finding, Finding::SpeakerOverlap(_)))
        .expect("overlap");
    let participants = match &diagnostic.finding {
        Finding::SpeakerOverlap(ids) => ids.clone(),
        _ => Vec::new(),
    };
    assert!(!participants.is_empty());
    let row = RowId::Recognised(diagnostic.row);
    let store = ReviewStore::default();
    let filter = SpeakerFilter::default();
    let mut history = EditHistory::new();
    let build = |history: &EditHistory| {
        let edited = EditedTranscript::build(&projection, history);
        ReviewQueue::build(&detected.diagnostics, &[], &edited, &store, &filter)
    };

    let initial = build(&history);
    assert_eq!(initial.open(), 1);
    let key = initial.item(row).expect("item").findings[0].key;

    history.push(EditOp::SetRowSpeaker {
        row,
        speaker: SpeakerChoice::Unknown,
    });
    let unknown = build(&history);
    let item = unknown
        .item(row)
        .expect("still open after overlap -> unknown");
    assert_eq!(item.findings[0].state, BaselineState::Updated);
    assert_eq!(item.findings[0].key, key);

    history.push(EditOp::SetRowSpeaker {
        row,
        speaker: SpeakerChoice::Single(participants[0]),
    });
    let resolved = build(&history);
    assert_eq!(resolved.open(), 0);
    assert!(resolved.item(row).is_none());

    assert!(history.undo());
    let back = build(&history);
    assert!(back.item(row).is_some());
    assert_eq!(back.open(), 1);
    assert!(history.undo());
    assert_eq!(build(&history), initial);
    assert!(history.redo());
    assert_eq!(build(&history), back);
}

#[test]
fn review_store_anchor_match_modify_then_clear_leaves_no_resurgence() {
    let old_key = SuppressionKey {
        code: DiagnosticCode::SuspectWords,
        anchor: (SamplePos::new(100), SamplePos::new(500)),
        text: Some(TextKey::of("old")),
    };
    let new_key = SuppressionKey {
        code: DiagnosticCode::SuspectWords,
        anchor: (SamplePos::new(150), SamplePos::new(450)),
        text: Some(TextKey::of("new")),
    };
    let mut store = ReviewStore::default();
    store.decide(Suppression {
        key: old_key,
        decision: Decision::Confirmed,
    });
    assert_eq!(store.decision(old_key), Some(Decision::Confirmed));
    assert_eq!(store.decision(new_key), None);
    store.clear(new_key);
    assert_eq!(store.decisions.len(), 0);
    assert_eq!(store.decision(old_key), None);
    assert_eq!(store.decision(new_key), None);

    store.decide(Suppression {
        key: old_key,
        decision: Decision::Confirmed,
    });
    store.decide(Suppression {
        key: new_key,
        decision: Decision::Dismissed,
    });
    assert_eq!(store.decisions.len(), 1);
    assert_eq!(store.decision(old_key), None);
    assert_eq!(store.decision(new_key), Some(Decision::Dismissed));

    let mut matched = ReviewStore::default();
    matched.decide(Suppression {
        key: old_key,
        decision: Decision::Confirmed,
    });
    let same_text = SuppressionKey {
        text: old_key.text,
        ..new_key
    };
    assert_eq!(matched.decision(same_text), Some(Decision::Confirmed));
    let disjoint_text = SuppressionKey {
        text: old_key.text,
        anchor: (SamplePos::new(100), SamplePos::new(300)),
        ..new_key
    };
    assert_eq!(matched.decision(disjoint_text), None);
    let different_code = SuppressionKey {
        code: DiagnosticCode::RegionCut,
        text: old_key.text,
        ..new_key
    };
    assert_eq!(matched.decision(different_code), None);
    let structural_old = SuppressionKey {
        code: DiagnosticCode::RegionCut,
        anchor: old_key.anchor,
        text: None,
    };
    let structural_new = SuppressionKey {
        anchor: new_key.anchor,
        ..structural_old
    };
    matched.decide(Suppression {
        key: structural_old,
        decision: Decision::Confirmed,
    });
    matched.decide(Suppression {
        key: structural_new,
        decision: Decision::Dismissed,
    });
    assert_eq!(matched.decisions.len(), 2);
    assert!(!matched.decisions.contains_key(&structural_old));
    assert_eq!(matched.decision(structural_old), Some(Decision::Dismissed));
    assert_eq!(matched.decision(structural_new), Some(Decision::Dismissed));
    assert!(structural_old.matches(structural_old));
    assert!(!structural_old.matches(structural_new.assign_text(old_key.text)));
}

trait AssignText {
    fn assign_text(self, text: Option<TextKey>) -> Self;
}

impl AssignText for SuppressionKey {
    fn assign_text(self, text: Option<TextKey>) -> Self {
        SuppressionKey { text, ..self }
    }
}

#[test]
fn same_place_uses_strict_half_of_longer_span() {
    assert!(same_place((0, 10), (0, 10)));
    assert!(same_place((0, 10), (2, 8)));
    assert!(same_place((0, 20), (0, 11)));
    assert!(!same_place((0, 20), (0, 10)));
    assert!(!same_place((0, 10), (10, 20)));
    assert!(!same_place((0, 0), (1, 1)));
    assert!(same_place((0, 0), (0, 0)));
    assert!(same_place((10, 10), (10, 10)));
    assert!(!same_place((0, 10), (5, 15)));
    assert!(same_place((0, 10), (2, 12)));
    assert!(!same_place((0, 10), (6, 16)));
    assert!(same_place((0, 10), (2, 8)));
    assert_eq!(same_place((7, 100), (1, 50)), same_place((1, 50), (7, 100)));
}

#[test]
fn quick_fix_validates_and_undo_restores_queue() {
    let projection = plain_projection(&[(0, 8_000, "あいう"), (10_000, 18_000, "えお")]);
    let row0 = RowId::Recognised(RowKey { region: 0, line: 0 });
    let row1 = RowId::Recognised(RowKey { region: 1, line: 0 });
    let store = ReviewStore::default();
    let filter = SpeakerFilter::default();
    let diagnostics = Vec::new();
    let mut history = EditHistory::new();
    let edited = EditedTranscript::build(&projection, &history);
    let speaker_one = SpeakerId::new(1).expect("nonzero");

    let missing = QuickFix::AssignSpeaker {
        row: RowId::Inserted(InsertedRowId::new(9)),
        before: RowSpeaker::Plain,
        speaker: speaker_one,
    };
    assert_eq!(missing.to_edit(&edited), Err(FixRejected::RowMissing));
    let stale = QuickFix::AssignSpeaker {
        row: row0,
        before: RowSpeaker::Unknown,
        speaker: speaker_one,
    };
    assert_eq!(stale.to_edit(&edited), Err(FixRejected::Stale));
    let assign = QuickFix::AssignSpeaker {
        row: row0,
        before: RowSpeaker::Plain,
        speaker: speaker_one,
    };
    let op = assign.to_edit(&edited).expect("edit");
    assert_eq!(
        op,
        EditOp::SetRowSpeaker {
            row: row0,
            speaker: SpeakerChoice::Single(speaker_one),
        }
    );
    let before_queue = ReviewQueue::build(&diagnostics, &[], &edited, &store, &filter);
    history.push(op);
    let after = EditedTranscript::build(&projection, &history);
    let after_queue = ReviewQueue::build(&diagnostics, &[], &after, &store, &filter);
    assert_eq!(after_queue, before_queue);
    assert_eq!(assign.to_edit(&after), Err(FixRejected::Stale));
    assert!(history.undo());
    let undone = EditedTranscript::build(&projection, &history);
    let undone_queue = ReviewQueue::build(&diagnostics, &[], &undone, &store, &filter);
    assert_eq!(undone_queue, before_queue);

    let replace = QuickFix::ReplaceText {
        row: row0,
        before: "あいう".to_owned(),
        range: 0..3,
        with: "か".to_owned(),
    };
    assert_eq!(
        replace.to_edit(&edited).expect("replace"),
        EditOp::SetRowText {
            row: row0,
            text: "かいう".to_owned(),
        }
    );
    let range_missing = QuickFix::ReplaceText {
        row: row0,
        before: "あいう".to_owned(),
        range: 0..3,
        with: "か".to_owned(),
    };
    let edited_after_replace = {
        history.push(replace.to_edit(&edited).expect("replace"));
        EditedTranscript::build(&projection, &history)
    };
    assert_eq!(
        range_missing.to_edit(&edited_after_replace),
        Err(FixRejected::Stale)
    );
    let old_edited = EditedTranscript::build(&projection, &{
        let mut fresh = EditHistory::new();
        fresh.push(EditOp::SetRowText {
            row: row0,
            text: "あいう".to_owned(),
        });
        fresh
    });
    for range in [
        Range { start: 3, end: 2 },
        Range { start: 6, end: 3 },
        Range { start: 0, end: 4 },
        Range { start: 0, end: 13 },
        Range { start: 1, end: 3 },
        Range { start: 2, end: 5 },
    ] {
        let bad = QuickFix::ReplaceText {
            row: row0,
            before: "あいう".to_owned(),
            range,
            with: "か".to_owned(),
        };
        assert_eq!(bad.to_edit(&old_edited), Err(FixRejected::BadRange));
    }
    let empty_range = QuickFix::ReplaceText {
        row: row0,
        before: "あいう".to_owned(),
        range: 0..0,
        with: "か".to_owned(),
    };
    assert_eq!(
        empty_range.to_edit(&old_edited).expect("insert"),
        EditOp::SetRowText {
            row: row0,
            text: "かあいう".to_owned(),
        }
    );
    let missing_text = QuickFix::ReplaceText {
        row: RowId::Inserted(InsertedRowId::new(7)),
        before: String::new(),
        range: 0..0,
        with: String::new(),
    };
    assert_eq!(
        missing_text.to_edit(&old_edited),
        Err(FixRejected::RowMissing)
    );
    let valid = QuickFix::ReplaceText {
        row: row1,
        before: "えお".to_owned(),
        range: 0..3,
        with: "う".to_owned(),
    };
    assert_eq!(
        valid.to_edit(&edited).expect("valid"),
        EditOp::SetRowText {
            row: row1,
            text: "うお".to_owned(),
        }
    );
}

#[test]
fn quick_fix_rejects_provisional_rows() {
    let region = span(0, 8_000);
    let mut projection = TranscriptProjection::new(Mode::Diarized);
    projection.apply(Fact::RegionHeard(HeardRegion {
        span: region,
        heard: Recognition::from("はい".to_owned()),
    }));
    assert!(projection.rows()[0].provisional);
    let edited = EditedTranscript::build(&projection, &EditHistory::new());
    let row = RowId::Recognised(RowKey { region: 0, line: 0 });
    let speaker = SpeakerId::new(1).expect("nonzero");
    assert_eq!(
        QuickFix::AssignSpeaker {
            row,
            before: RowSpeaker::Pending,
            speaker,
        }
        .to_edit(&edited),
        Err(FixRejected::Stale)
    );
    assert_eq!(
        QuickFix::ReplaceText {
            row,
            before: "はい".to_owned(),
            range: 0..3,
            with: "いいえ".to_owned(),
        }
        .to_edit(&edited),
        Err(FixRejected::Stale)
    );
}

#[test]
fn candidate_extra_diagnostics_flow_through_queue_fixes_and_store() {
    let projection = plain_projection(&[(0, 8_000, "まちがい")]);
    let row = RowId::Recognised(RowKey { region: 0, line: 0 });
    let row_data = &projection.rows()[0];
    let fix = QuickFix::ReplaceText {
        row,
        before: "まちがい".to_owned(),
        range: 0..12,
        with: "間違い".to_owned(),
    };
    let extra = vec![Diagnostic::new(
        row_data.id,
        row_data.span,
        Finding::Candidate {
            source: CandidateSource::Glossary,
            reason: "「間違い」に置換".to_owned(),
            fixes: vec![fix.clone()],
        },
        row_data.text.clone(),
    )];
    let mut history = EditHistory::new();
    let mut store = ReviewStore::default();
    let filter = SpeakerFilter::default();
    let edited = EditedTranscript::build(&projection, &history);
    let queue = ReviewQueue::build(&[], &extra, &edited, &store, &filter);
    assert_eq!(queue.open(), 1);
    let item = queue.item(row).expect("candidate item");
    assert_eq!(item.findings[0].state, BaselineState::Unchanged);
    assert_eq!(
        item.findings[0].diagnostic.reasons(|id| id.default_name()),
        vec!["「間違い」に置換"]
    );
    assert_eq!(item.fixes(&edited), vec![fix.clone()]);
    let op = fix.to_edit(&edited).expect("fix");
    history.push(op);
    let edited = EditedTranscript::build(&projection, &history);
    let queue = ReviewQueue::build(&[], &extra, &edited, &store, &filter);
    let item = queue.item(row).expect("updated candidate");
    assert_eq!(item.findings[0].state, BaselineState::Updated);
    let key = item.findings[0].key;
    assert_eq!(key.code(), DiagnosticCode::GlossaryCandidate);
    assert!(key.text().is_some());
    store.decide(Suppression {
        key,
        decision: Decision::Dismissed,
    });
    let queue = ReviewQueue::build(&[], &extra, &edited, &store, &filter);
    assert_eq!(queue.open(), 0);
    assert_eq!(queue.checked(), 1);
    let encoded = store.encode();
    assert!(encoded.contains("glossary_candidate"));
    let decoded = ReviewStore::decode(&encoded).expect("decode");
    assert_eq!(decoded.store, store);
    assert_eq!(decoded.damaged_lines, 0);
    assert!(!decoded.count_damaged);
    assert!(history.undo());
    let edited = EditedTranscript::build(&projection, &history);
    let queue = ReviewQueue::build(&[], &extra, &edited, &store, &filter);
    assert_eq!(queue.open(), 1, "old text was not confirmed");
    assert_eq!(queue.item(row).expect("item").findings[0].decision, None);
}

#[test]
fn review_item_fixes_cover_overlap_unknown_candidate_and_empty() {
    let projection = plain_projection(&[
        (0, 8_000, "a"),
        (10_000, 18_000, "b"),
        (20_000, 28_000, "c"),
        (30_000, 38_000, "d"),
        (40_000, 48_000, "e"),
    ]);
    let rows: Vec<RowId> = projection
        .rows()
        .iter()
        .map(|row| RowId::Recognised(row.id))
        .collect();
    let one = SpeakerId::new(1).expect("nonzero");
    let two = SpeakerId::new(2).expect("nonzero");
    let three = SpeakerId::new(3).expect("nonzero");
    let mut history = EditHistory::new();
    history.push(EditOp::SetRowSpeaker {
        row: rows[0],
        speaker: SpeakerChoice::Unknown,
    });
    history.push(EditOp::SetRowSpeaker {
        row: rows[1],
        speaker: SpeakerChoice::Single(one),
    });
    history.push(EditOp::SetRowSpeaker {
        row: rows[2],
        speaker: SpeakerChoice::Unknown,
    });
    history.push(EditOp::SetRowSpeaker {
        row: rows[3],
        speaker: SpeakerChoice::Single(two),
    });
    history.push(EditOp::SetRowSpeaker {
        row: rows[4],
        speaker: SpeakerChoice::Single(three),
    });
    let edited = EditedTranscript::build(&projection, &history);
    let candidate_fix = QuickFix::AssignSpeaker {
        row: rows[1],
        before: RowSpeaker::Single(1),
        speaker: two,
    };
    let diagnostics = vec![
        Diagnostic::new(
            RowKey { region: 0, line: 0 },
            projection.rows()[0].span,
            Finding::SpeakerOverlap(vec![one, two]),
            "a",
        ),
        Diagnostic::new(
            RowKey { region: 1, line: 0 },
            projection.rows()[1].span,
            Finding::Candidate {
                source: CandidateSource::ModelDisagreement,
                reason: "candidate".to_owned(),
                fixes: vec![candidate_fix.clone()],
            },
            "b",
        ),
        Diagnostic::new(
            RowKey { region: 2, line: 0 },
            projection.rows()[2].span,
            Finding::SpeakerUnknown,
            "c",
        ),
        Diagnostic::new(
            RowKey { region: 3, line: 0 },
            projection.rows()[3].span,
            Finding::SuspectWords(fast_timing()),
            "d",
        ),
        Diagnostic::new(
            RowKey { region: 4, line: 0 },
            projection.rows()[4].span,
            Finding::RegionCut,
            "e",
        ),
    ];
    let store = ReviewStore::default();
    let filter = SpeakerFilter::default();
    let queue = ReviewQueue::build(&diagnostics, &[], &edited, &store, &filter);

    let overlap_fixes = queue.item(rows[0]).expect("overlap").fixes(&edited);
    assert_eq!(overlap_fixes.len(), 2);
    assert!(
        matches!(&overlap_fixes[0], QuickFix::AssignSpeaker { row, before: RowSpeaker::Unknown, speaker } if *row == rows[0] && *speaker == one)
    );
    assert!(
        matches!(&overlap_fixes[1], QuickFix::AssignSpeaker { speaker, .. } if *speaker == two)
    );

    let candidate_fixes = queue.item(rows[1]).expect("candidate").fixes(&edited);
    assert_eq!(candidate_fixes, vec![candidate_fix]);

    let unknown_fixes = queue.item(rows[2]).expect("unknown").fixes(&edited);
    let unknown_speakers: Vec<SpeakerId> = unknown_fixes
        .iter()
        .filter_map(|fix| match fix {
            QuickFix::AssignSpeaker { speaker, .. } => Some(*speaker),
            _ => None,
        })
        .collect();
    assert_eq!(unknown_speakers, vec![one, two, three]);

    assert!(
        queue
            .item(rows[3])
            .expect("suspect")
            .fixes(&edited)
            .is_empty()
    );
    assert!(queue.item(rows[4]).expect("cut").fixes(&edited).is_empty());

    let overlap_key = queue.item(rows[0]).expect("overlap").findings[0].key;
    let mut decision_store = ReviewStore::default();
    decision_store.decide(Suppression {
        key: overlap_key,
        decision: Decision::Confirmed,
    });
    let decided_queue = ReviewQueue::build(&diagnostics, &[], &edited, &decision_store, &filter);
    assert_eq!(decided_queue.open(), 4);
    assert_eq!(decided_queue.checked(), 1);
    let decided_item = decided_queue.item(rows[0]).expect("decided");
    assert!(!decided_item.is_open());
    assert!(decided_item.fixes(&edited).is_empty());

    let missing_item = ReviewItem {
        row: RowId::Inserted(InsertedRowId::new(42)),
        at: SamplePos::new(0),
        shown: true,
        findings: vec![ReviewFinding {
            diagnostic: diagnostics[0].clone(),
            state: BaselineState::Unchanged,
            key: overlap_key,
            decision: None,
        }],
    };
    assert!(missing_item.fixes(&edited).is_empty());
}

#[test]
fn speaker_candidates_respect_nearest_single_and_cap() {
    let projection = plain_projection(&[
        (0, 8_000, "a"),
        (10_000, 18_000, "b"),
        (20_000, 28_000, "c"),
        (30_000, 38_000, "d"),
    ]);
    let rows: Vec<RowId> = projection
        .rows()
        .iter()
        .map(|row| RowId::Recognised(row.id))
        .collect();
    let one = SpeakerId::new(1).expect("nonzero");
    let three = SpeakerId::new(3).expect("nonzero");
    let four = SpeakerId::new(4).expect("nonzero");
    let mut history = EditHistory::new();
    for (index, speaker) in [(0, 1), (1, 3), (2, 4)] {
        history.push(EditOp::SetRowSpeaker {
            row: rows[index],
            speaker: SpeakerChoice::Single(SpeakerId::new(speaker).expect("nonzero")),
        });
    }
    history.push(EditOp::SetRowSpeaker {
        row: rows[3],
        speaker: SpeakerChoice::Unknown,
    });
    let edited = EditedTranscript::build(&projection, &history);
    assert_eq!(speaker_candidates(rows[3], &edited), vec![four, one, three]);
    assert_eq!(speaker_candidates(rows[1], &edited), vec![one, four, three]);
    assert!(speaker_candidates(RowId::Inserted(InsertedRowId::new(99)), &edited).is_empty());
    assert_eq!(
        speaker_candidates(RowId::Recognised(RowKey { region: 9, line: 0 }), &edited),
        Vec::<SpeakerId>::new()
    );
}

#[test]
fn queue_groups_sorts_filters_steps_and_builds_overview() {
    let projection = plain_projection(&[
        (5_000, 8_000, "zero"),
        (1_000, 4_000, "one"),
        (3_000, 6_000, "two"),
        (2_000, 4_500, "three"),
        (4_000, 7_000, "four"),
    ]);
    let row_ids: Vec<RowId> = projection
        .rows()
        .iter()
        .map(|row| RowId::Recognised(row.id))
        .collect();
    let mut history = EditHistory::new();
    let one = SpeakerId::new(1).expect("nonzero");
    let two = SpeakerId::new(2).expect("nonzero");
    history.push(EditOp::SetRowSpeaker {
        row: row_ids[0],
        speaker: SpeakerChoice::Single(one),
    });
    history.push(EditOp::SetRowSpeaker {
        row: row_ids[1],
        speaker: SpeakerChoice::Single(two),
    });
    history.push(EditOp::SetRowSpeaker {
        row: row_ids[2],
        speaker: SpeakerChoice::Unknown,
    });
    history.push(EditOp::SetRowSpeaker {
        row: row_ids[3],
        speaker: SpeakerChoice::Single(one),
    });
    let edited = EditedTranscript::build(&projection, &history);
    let diag = |index: usize, finding: Finding| {
        Diagnostic::new(
            projection.rows()[index].id,
            projection.rows()[index].span,
            finding,
            projection.rows()[index].text.clone(),
        )
    };
    let diagnostics = vec![
        diag(0, Finding::SuspectWords(fast_timing())),
        diag(
            0,
            Finding::Candidate {
                source: CandidateSource::Glossary,
                reason: "candidate".to_owned(),
                fixes: Vec::new(),
            },
        ),
        diag(1, Finding::SuspectWords(fast_timing())),
        diag(2, Finding::SpeakerUnknown),
        diag(3, Finding::SuspectWords(fast_timing())),
        diag(4, Finding::RegionCut),
    ];
    let mut store = ReviewStore::default();
    let all_filter = SpeakerFilter::default();
    let provisional_queue = ReviewQueue::build(&diagnostics, &[], &edited, &store, &all_filter);
    let decided_key = provisional_queue
        .item(row_ids[3])
        .expect("row three")
        .findings[0]
        .key;
    store.decide(Suppression {
        key: decided_key,
        decision: Decision::Confirmed,
    });
    let queue = ReviewQueue::build(&diagnostics, &[], &edited, &store, &all_filter);
    assert_eq!(queue.items().len(), 5);
    assert_eq!(queue.open(), 4);
    assert_eq!(queue.checked(), 1);
    assert_eq!(queue.hidden_open(), 0);
    assert_eq!(queue.items()[0].row, row_ids[1]);
    assert_eq!(queue.items()[1].row, row_ids[3]);
    assert_eq!(queue.items()[2].row, row_ids[2]);
    assert_eq!(queue.items()[3].row, row_ids[4]);
    assert_eq!(queue.items()[4].row, row_ids[0]);
    assert_eq!(queue.item(row_ids[0]).expect("row0").findings.len(), 2);
    assert!(
        queue
            .items()
            .windows(2)
            .all(|pair| (pair[0].at, pair[0].row) < (pair[1].at, pair[1].row))
    );
    assert_eq!(queue.step(None, Step::Next), Some(row_ids[1]));
    assert_eq!(
        queue.step(
            Some((queue.item(row_ids[1]).expect("r1").at, row_ids[1])),
            Step::Next
        ),
        Some(row_ids[2])
    );
    assert_eq!(
        queue.step(
            Some((queue.item(row_ids[2]).expect("r2").at, row_ids[2])),
            Step::Previous
        ),
        Some(row_ids[1])
    );
    assert_eq!(
        queue.step(
            Some((queue.item(row_ids[1]).expect("r1").at, row_ids[1])),
            Step::Previous
        ),
        Some(row_ids[0])
    );
    assert_eq!(queue.step(None, Step::Previous), Some(row_ids[0]));
    assert_eq!(queue.first_hidden(None), None);
    assert!(queue.item(row_ids[2]).expect("unknown").shown);

    let mut filter = SpeakerFilter::default();
    filter.toggle(1);
    let filtered = ReviewQueue::build(&diagnostics, &[], &edited, &store, &filter);
    assert_eq!(filtered.open(), 4);
    assert_eq!(filtered.checked(), 1);
    assert_eq!(filtered.hidden_open(), 2);
    let shown_open = filtered
        .items()
        .iter()
        .filter(|item| item.is_open() && item.shown)
        .count();
    assert_eq!(shown_open + filtered.hidden_open(), filtered.open());
    assert_eq!(filtered.step(None, Step::Next), Some(row_ids[4]));
    assert_eq!(filtered.step(None, Step::Previous), Some(row_ids[0]));
    assert_eq!(
        filtered.step(
            Some((filtered.item(row_ids[4]).expect("r4").at, row_ids[4])),
            Step::Next
        ),
        Some(row_ids[0])
    );
    assert_eq!(filtered.first_hidden(None), Some(row_ids[1]));
    assert_eq!(
        filtered.first_hidden(Some((
            filtered.item(row_ids[1]).expect("r1").at,
            row_ids[1]
        ))),
        Some(row_ids[2])
    );
    assert_eq!(
        filtered.first_hidden(Some((
            filtered.item(row_ids[2]).expect("r2").at,
            row_ids[2]
        ))),
        Some(row_ids[1])
    );
    assert_eq!(
        filtered.first_hidden(Some((
            filtered.item(row_ids[0]).expect("r0").at,
            row_ids[0]
        ))),
        Some(row_ids[1])
    );

    let markers = queue.overview(SamplePos::new(6_000), 6);
    assert_eq!(markers.len(), 5);
    assert!(
        markers
            .iter()
            .all(|marker| marker.cell < 6 && marker.count == 1)
    );
    assert_eq!(markers[0].cell, 1);
    assert_eq!(markers[0].kind, MarkerKind::Open);
    assert_eq!(markers[1].kind, MarkerKind::Checked);
    assert_eq!(markers[2].kind, MarkerKind::Open);
    assert_eq!(markers[3].kind, MarkerKind::Open);
    assert_eq!(markers[4].kind, MarkerKind::Open);

    let grouped = filtered.overview(SamplePos::new(5_000), 2);
    assert_eq!(grouped.len(), 2);
    assert_eq!(grouped[0].cell, 0);
    assert_eq!(grouped[0].count, 2);
    assert_eq!(grouped[0].kind, MarkerKind::Hidden);
    assert_eq!(grouped[0].row, row_ids[1]);
    assert_eq!(grouped[1].cell, 1);
    assert_eq!(grouped[1].count, 3);
    assert_eq!(grouped[1].kind, MarkerKind::Open);
    assert_eq!(grouped[1].row, row_ids[4]);
    assert!(queue.overview(SamplePos::new(6_000), 0).is_empty());

    assert_eq!(cell_of(0, 0, 5), 0);
    assert_eq!(cell_of(10, 0, 5), 0);
    assert_eq!(cell_of(0, 100, 10), 0);
    assert_eq!(cell_of(50, 100, 10), 5);
    assert_eq!(cell_of(99, 100, 10), 9);
    assert_eq!(cell_of(100, 100, 10), 9);
    assert_eq!(cell_of(u64::MAX, u64::MAX, u32::MAX), u32::MAX - 1);
    assert_eq!(cell_of(u64::MAX - 1, u64::MAX, u32::MAX), u32::MAX - 1);
    assert_eq!(cell_of(0, 0, 0), 0);
}

#[test]
fn wire_codec_roundtrip_exact_format_and_damage() {
    let structural = SuppressionKey {
        code: DiagnosticCode::RegionCut,
        anchor: (SamplePos::new(9_600_000), SamplePos::new(9_996_800)),
        text: None,
    };
    let suspect = SuppressionKey {
        code: DiagnosticCode::SuspectWords,
        anchor: (SamplePos::new(4_812_800), SamplePos::new(4_902_400)),
        text: Some(TextKey::of("あいう")),
    };
    let candidate = SuppressionKey {
        code: DiagnosticCode::GlossaryCandidate,
        anchor: (SamplePos::new(100), SamplePos::new(200)),
        text: Some(TextKey::of("まちがい")),
    };
    let disagreement = SuppressionKey {
        code: DiagnosticCode::ModelDisagreement,
        anchor: (SamplePos::new(300), SamplePos::new(400)),
        text: Some(TextKey::of("a")),
    };
    let speaker = SuppressionKey {
        code: DiagnosticCode::SpeakerUnknown,
        anchor: (SamplePos::new(0), SamplePos::new(0)),
        text: None,
    };
    let mut store = ReviewStore::default();
    for (key, decision) in [
        (structural, Decision::Dismissed),
        (suspect, Decision::Confirmed),
        (candidate, Decision::Confirmed),
        (disagreement, Decision::Dismissed),
        (speaker, Decision::Confirmed),
    ] {
        store.decide(Suppression { key, decision });
    }
    let encoded = store.encode();
    let decoded = ReviewStore::decode(&encoded).expect("decodes");
    assert_eq!(decoded.store, store);
    assert_eq!(decoded.damaged_lines, 0);
    assert!(!decoded.count_damaged);
    assert_eq!(decoded.store.encode(), encoded);
    assert!(encoded.starts_with("version=1\n"));
    assert!(encoded.contains("|suspect_words|4812800|4902400|"));
    assert!(encoded.contains("|region_cut|9600000|9996800|-|crc="));
    assert!(encoded.contains("|glossary_candidate|100|200|"));
    assert!(encoded.contains("|model_disagreement|300|400|"));
    assert!(encoded.contains("|speaker_unknown|0|0|-|crc="));

    let single = {
        let mut store = ReviewStore::default();
        store.decide(Suppression {
            key: suspect,
            decision: Decision::Confirmed,
        });
        store
    };
    let expected = format!(
        "version=1\n{}\n{}\n",
        signed("count=1"),
        signed(&format!(
            "mark|confirmed|suspect_words|4812800|4902400|{:016x}",
            TextKey::of("あいう").value()
        ))
    );
    assert_eq!(single.encode(), expected);
    assert_eq!(
        ReviewStore::decode("").expect("empty").store,
        ReviewStore::default()
    );
    assert_eq!(ReviewStore::decode("").expect("empty").damaged_lines, 0);

    assert_eq!(
        ReviewStore::decode("version=2\n"),
        Err(ReviewDecodeError::UnsupportedVersion)
    );
    assert_eq!(
        ReviewStore::decode("nonsense\n"),
        Err(ReviewDecodeError::Damaged)
    );
    assert_eq!(ReviewStore::decode("\n\n"), Err(ReviewDecodeError::Damaged));
    assert_eq!(
        ReviewDecodeError::UnsupportedVersion.to_string(),
        "レビュー判定ファイルの形式に対応していません。"
    );
    assert_eq!(
        ReviewDecodeError::Damaged.to_string(),
        "レビュー判定ファイルの内容を読み取れません。"
    );

    let line = signed("mark|confirmed|suspect_words|100|200|0000000000000001");
    let mut wrong_crc = signed("mark|confirmed|suspect_words|300|400|0000000000000002");
    let last = wrong_crc.pop().expect("last crc digit");
    wrong_crc.push(if last == '0' { '1' } else { '0' });
    let mut corrupted = line.clone();
    corrupted.push('0');
    let partial = format!(
        "version=1\n{}\n{}\n{}\n{}\n",
        signed("count=3"),
        line,
        corrupted,
        wrong_crc
    );
    let decoded = ReviewStore::decode(&partial).expect("partial");
    assert_eq!(decoded.damaged_lines, 2);
    assert!(!decoded.count_damaged);
    assert_eq!(decoded.store.decisions.len(), 1);

    let reversed = signed("mark|confirmed|suspect_words|300|200|0000000000000001");
    let duplicate = line.clone();
    let file = format!(
        "version=1\n{}\n{}\n{}\n{}\n",
        signed("count=3"),
        line,
        reversed,
        duplicate
    );
    let decoded = ReviewStore::decode(&file).expect("damaged lines");
    assert_eq!(decoded.damaged_lines, 2);
    assert!(!decoded.count_damaged);

    let bad_variants = [
        "mark|maybe|suspect_words|100|200|0000000000000001",
        "mark|confirmed|unknown_code|100|200|-",
        "mark|confirmed|region_cut|100|200|0000000000000001",
        "mark|confirmed|suspect_words|100|200|-",
        "mark|confirmed|suspect_words|100|200|000000000000000A",
        "mark|confirmed|suspect_words|100|200|0000000000000001|extra",
        "wrong|confirmed|suspect_words|100|200|0000000000000001",
        "mark|confirmed|suspect_words|10x|200|0000000000000001",
    ];
    for body in bad_variants {
        let file = format!("version=1\n{}\n{}\n", signed("count=1"), signed(body));
        let decoded = ReviewStore::decode(&file).expect("lenient");
        assert_eq!(decoded.damaged_lines, 1, "{body}");
        assert_eq!(decoded.store.decisions.len(), 0, "{body}");
    }

    let missing_count = format!("version=1\n{line}\n");
    let decoded = ReviewStore::decode(&missing_count).expect("no count");
    assert!(decoded.count_damaged);
    assert_eq!(decoded.damaged_lines, 0);
    assert_eq!(decoded.store.decisions.len(), 1);

    let bad_count = format!(
        "version=1\n{}\n{}\n",
        "count=1|crc=00000000000000000000000000000000", line
    );
    let decoded = ReviewStore::decode(&bad_count).expect("bad count");
    assert!(decoded.count_damaged);
    assert_eq!(decoded.damaged_lines, 0);

    let wrong_count = format!("version=1\n{}\n{}\n", signed("count=3"), line);
    let decoded = ReviewStore::decode(&wrong_count).expect("wrong count");
    assert!(decoded.count_damaged);
    assert_eq!(decoded.damaged_lines, 0);
    assert_eq!(decoded.store.decisions.len(), 1);

    let bad_count_body = format!(
        "version=1\n{}\n",
        signed("count=99999999999999999999999999")
    );
    let decoded = ReviewStore::decode(&bad_count_body).expect("overflow count");
    assert!(decoded.count_damaged);
    let bad_short_crc = format!("version=1\n{}\n", "count=0|crc=abc");
    let decoded = ReviewStore::decode(&bad_short_crc).expect("short crc");
    assert!(decoded.count_damaged);
}

#[test]
fn wire_parse_helpers_cover_short_and_long_text_keys() {
    assert_eq!(parse_text_key("0000000000000001"), Some(1));
    assert_eq!(parse_text_key("ffffffffffffffff"), Some(u64::MAX));
    assert_eq!(parse_text_key(""), None);
    assert_eq!(parse_text_key("00000000000000001"), None);
    assert_eq!(parse_text_key("000000000000000g"), None);
    assert_eq!(parse_count_line(&signed("count=7")), Some(7));
    assert_eq!(parse_count_line(&signed("count=-1")), None);
    assert_eq!(parse_count_line(&signed("other=1")), None);
    assert_eq!(parse_count_line("count=1"), None);
    let decision = Decision::from_wire_tag("confirmed").expect("confirmed");
    assert_eq!(decision, Decision::Confirmed);
    assert_eq!(
        Decision::from_wire_tag("dismissed"),
        Some(Decision::Dismissed)
    );
    assert_eq!(Decision::from_wire_tag("other"), None);
}

proptest! {
    #![proptest_config(crate::test_config())]

    #[test]
    fn a_suspect_score_always_has_a_reason(
        chars in any::<u64>(), said in any::<u64>(), gap in any::<u64>(),
        tokens in any::<u64>(), zero_length in any::<u64>(),
    ) {
        let score = Timing { chars, said, gap, tokens, zero_length }.score();
        let best = score.pace.max(score.gap).max(score.zero_length);
        prop_assert!(!score.is_suspect() || best > 0);
        let signs = score.signs();
        prop_assert!(!signs.is_empty());
    }

    #[test]
    fn a_place_matches_at_most_one_of_two_disjoint_places(
        a in any::<(u64, u64)>(), b in any::<(u64, u64)>(), cut in any::<u64>(),
    ) {
        let place = |x: (u64, u64)| (x.0.min(x.1), x.0.max(x.1));
        let (a, b) = (place(a), place(b));
        prop_assert_eq!(same_place(a, b), same_place(b, a));
        let cut = cut.clamp(b.0, b.1);
        let (left, right) = ((b.0, cut), (cut, b.1));
        prop_assert!(left == right || !(same_place(a, left) && same_place(a, right)));
    }

    #[test]
    fn cells_stay_in_range_and_in_order(
        a in any::<u64>(), b in any::<u64>(), length in any::<u64>(), cells in 1_u32..4_096,
    ) {
        let (first, second) = (cell_of(a.min(b), length, cells), cell_of(a.max(b), length, cells));
        prop_assert!(first <= second && second < cells);
    }

    #[test]
    fn wire_roundtrip_keeps_store_and_random_text_decodes_without_panic(
        entries in proptest::collection::vec(
            (0_u8..6, any::<u64>(), any::<u64>(), any::<bool>(), any::<bool>(), any::<u64>()),
            0..6,
        ),
        text in proptest::collection::vec(any::<u8>(), 0..64).prop_map(|bytes| String::from_utf8_lossy(&bytes).into_owned()),
    ) {
        let codes = [
            DiagnosticCode::SuspectWords,
            DiagnosticCode::RegionCut,
            DiagnosticCode::SpeakerUnknown,
            DiagnosticCode::SpeakerOverlap,
            DiagnosticCode::GlossaryCandidate,
            DiagnosticCode::ModelDisagreement,
        ];
        let mut store = ReviewStore::default();
        for (code_index, start, end, has_text, confirmed, text_value) in entries {
            let code = codes[usize::from(code_index) % codes.len()];
            let text = if code.is_about_text() {
                if has_text { Some(TextKey(text_value)) } else { Some(TextKey::of("x")) }
            } else {
                None
            };
            let key = SuppressionKey {
                code,
                anchor: (SamplePos::new(start), SamplePos::new(start.max(end))),
                text,
            };
            store.decide(Suppression {
                key,
                decision: if confirmed { Decision::Confirmed } else { Decision::Dismissed },
            });
        }
        let encoded = store.encode();
        let decoded = ReviewStore::decode(&encoded).expect("own wire decodes");
        prop_assert_eq!(decoded.damaged_lines, 0);
        prop_assert!(!decoded.count_damaged);
        prop_assert_eq!(&decoded.store, &store);
        prop_assert_eq!(decoded.store.encode(), encoded);
        let _ = ReviewStore::decode(&text);
    }
}

struct Machine {
    projection: TranscriptProjection,
    detected: Detected,
    extra: Vec<Diagnostic>,
    history: EditHistory,
    store: ReviewStore,
    filter: SpeakerFilter,
    queue: ReviewQueue,
}

impl Machine {
    fn new() -> Self {
        let timing_fast = fast_timing();
        let timing_slow = Timing {
            chars: 5,
            said: 16_000,
            gap: 0,
            tokens: 4,
            zero_length: 0,
        };
        let mut projection = TranscriptProjection::new(Mode::Diarized);
        let mut turns: Vec<Turn> = Vec::new();
        let mut facts: Vec<Fact> = Vec::new();
        let mut regions: Vec<Span> = Vec::new();
        for index in 0..8_usize {
            let timing = if index == 4 {
                &timing_slow
            } else {
                &timing_fast
            };
            let mut region = region_with_timing(index, timing, 3_200);
            if index == 4 {
                let start = region.span.start().index();
                region.span = span(start, start + CUT_SAMPLES);
            }
            let hull = {
                let first = region.heard.tokens()[0].span;
                let last = region.heard.tokens()[region.heard.tokens().len() - 1].span;
                first.hull(last)
            };
            match index {
                2 => {}
                3 => {
                    turns.push(Turn {
                        span: hull,
                        speaker: 10,
                    });
                    turns.push(Turn {
                        span: hull,
                        speaker: 11,
                    });
                }
                4 => turns.push(Turn {
                    span: hull,
                    speaker: 4,
                }),
                7 => {
                    turns.push(Turn {
                        span: hull,
                        speaker: 7,
                    });
                }
                _ => turns.push(Turn {
                    span: hull,
                    speaker: index as u32,
                }),
            }
            regions.push(region.span);
            facts.push(Fact::RegionHeard(region));
        }
        facts.push(Fact::TurnsSettled(SettledTurns {
            turns,
            watermark: SamplePos::new(10_000_000),
        }));
        facts.push(Fact::Finished);
        projection.ingest(facts);
        let detected = detect(&projection);
        let first_row = &projection.rows()[0];
        let extra = vec![Diagnostic::new(
            first_row.id,
            first_row.span,
            Finding::Candidate {
                source: CandidateSource::Glossary,
                reason: "候補".to_owned(),
                fixes: vec![QuickFix::ReplaceText {
                    row: RowId::Recognised(first_row.id),
                    before: first_row.text.clone(),
                    range: 0..3,
                    with: "x".to_owned(),
                }],
            },
            first_row.text.clone(),
        )];
        let mut machine = Self {
            projection,
            detected,
            extra,
            history: EditHistory::new(),
            store: ReviewStore::default(),
            filter: SpeakerFilter::default(),
            queue: ReviewQueue::default(),
        };
        machine.refresh();
        machine
    }

    fn edited(&self) -> EditedTranscript {
        EditedTranscript::build(&self.projection, &self.history)
    }

    fn refresh(&mut self) {
        let edited = self.edited();
        self.queue = ReviewQueue::build(
            &self.detected.diagnostics,
            &self.extra,
            &edited,
            &self.store,
            &self.filter,
        );
    }

    fn current_row(&self, choice: usize) -> Option<RowId> {
        let edited = self.edited();
        let rows = edited.rows();
        if rows.is_empty() {
            return None;
        }
        Some(rows[choice % rows.len()].id)
    }

    fn check(&self) -> Result<(), TestCaseError> {
        let edited = self.edited();
        let fresh = ReviewQueue::build(
            &self.detected.diagnostics,
            &self.extra,
            &edited,
            &self.store,
            &self.filter,
        );
        prop_assert_eq!(&self.queue, &fresh);
        let items = self.queue.items();
        prop_assert!(
            items
                .windows(2)
                .all(|pair| (pair[0].at, pair[0].row) < (pair[1].at, pair[1].row))
        );
        let rows: BTreeSet<RowId> = items.iter().map(|item| item.row).collect();
        prop_assert_eq!(rows.len(), items.len());
        let shown_open = items
            .iter()
            .filter(|item| item.is_open() && item.shown)
            .count();
        prop_assert_eq!(shown_open + self.queue.hidden_open(), self.queue.open());
        prop_assert_eq!(self.queue.open() + self.queue.checked(), items.len());

        let stops: Vec<(SamplePos, RowId)> = items
            .iter()
            .filter(|item| item.is_open() && item.shown)
            .map(|item| (item.at, item.row))
            .collect();
        if stops.is_empty() {
            prop_assert_eq!(self.queue.step(None, Step::Next), None);
            prop_assert_eq!(self.queue.step(None, Step::Previous), None);
        } else {
            let first = stops[0].1;
            prop_assert_eq!(self.queue.step(None, Step::Next), Some(first));
            let last = stops[stops.len() - 1].1;
            prop_assert_eq!(self.queue.step(None, Step::Previous), Some(last));
            let mut seen = Vec::new();
            let mut current = first;
            for _ in 0..stops.len() {
                prop_assert!(!seen.contains(&current));
                seen.push(current);
                let at = items
                    .iter()
                    .find(|item| item.row == current)
                    .map(|item| (item.at, item.row))
                    .expect("item");
                current = self.queue.step(Some(at), Step::Next).expect("next");
            }
            prop_assert_eq!(current, first);
            prop_assert_eq!(seen.len(), stops.len());
            let mut seen_prev = Vec::new();
            let mut current = last;
            for _ in 0..stops.len() {
                prop_assert!(!seen_prev.contains(&current));
                seen_prev.push(current);
                let at = items
                    .iter()
                    .find(|item| item.row == current)
                    .map(|item| (item.at, item.row))
                    .expect("item");
                current = self.queue.step(Some(at), Step::Previous).expect("previous");
            }
            prop_assert_eq!(current, last);
        }

        let hidden = self.queue.hidden_open();
        if hidden == 0 {
            prop_assert_eq!(self.queue.first_hidden(None), None);
        } else {
            let first = self.queue.first_hidden(None).expect("hidden");
            let item = self.queue.item(first).expect("hidden item");
            prop_assert!(item.is_open() && !item.shown);
        }

        let original_suspects: BTreeSet<RowKey> = self
            .detected
            .diagnostics
            .iter()
            .filter(|diagnostic| matches!(diagnostic.finding, Finding::SuspectWords(_)))
            .map(|diagnostic| diagnostic.row)
            .collect();
        for item in items {
            for finding in &item.findings {
                match finding.diagnostic.finding {
                    Finding::RegionCut => {
                        prop_assert!(
                            matches!(item.row, RowId::Recognised(key) if key.region == finding.diagnostic.row.region)
                        );
                    }
                    _ => {
                        prop_assert_eq!(item.row, RowId::Recognised(finding.diagnostic.row));
                        if matches!(finding.diagnostic.finding, Finding::SuspectWords(_)) {
                            prop_assert!(original_suspects.contains(&finding.diagnostic.row));
                        }
                    }
                }
            }
        }

        let encoded = self.store.encode();
        let decoded = ReviewStore::decode(&encoded).expect("store wire");
        prop_assert_eq!(decoded.damaged_lines, 0);
        prop_assert!(!decoded.count_damaged);
        prop_assert_eq!(&decoded.store, &self.store);
        prop_assert_eq!(decoded.store.encode(), encoded);

        let markers = self.queue.overview(SamplePos::new(1_000_000), 17);
        prop_assert!(markers.windows(2).all(|pair| pair[0].cell < pair[1].cell));
        prop_assert!(
            markers
                .iter()
                .all(|marker| marker.cell < 17 && marker.count > 0)
        );
        Ok(())
    }

    fn apply(&mut self, action: &Action) -> Result<(), TestCaseError> {
        match action.kind % 14 {
            0 => {
                if let Some(row) = self.current_row(action.a) {
                    let text = match action.b % 4 {
                        0 => "a".to_owned(),
                        1 => "a".repeat(48),
                        2 => "あいう".to_owned(),
                        _ => "a".repeat(12),
                    };
                    self.history.push(EditOp::SetRowText { row, text });
                }
            }
            1 => {
                let region = action.a % 8;
                let text = match action.b % 4 {
                    0 => "a".to_owned(),
                    1 => "あ".to_owned(),
                    2 => "あいう".to_owned(),
                    _ => "a".repeat(60),
                };
                self.history.push(EditOp::SetRegionText { region, text });
            }
            2 => {
                if let Some(row) = self.current_row(action.a) {
                    let speaker = match action.b % 5 {
                        0 => SpeakerChoice::Plain,
                        1 => SpeakerChoice::Single(SpeakerId::new(1).expect("nonzero")),
                        2 => SpeakerChoice::Single(SpeakerId::new(2).expect("nonzero")),
                        3 => SpeakerChoice::Unknown,
                        _ => SpeakerChoice::Single(SpeakerId::new(3).expect("nonzero")),
                    };
                    self.history.push(EditOp::SetRowSpeaker { row, speaker });
                }
            }
            3 => {
                if let Some(row) = self.current_row(action.a) {
                    self.history.push(EditOp::DeleteRow { row });
                }
            }
            4 => {
                let id = self.history.next_inserted_row_id();
                let after = match self.current_row(action.a) {
                    Some(row) => InsertAnchor::AfterRow(row),
                    None => InsertAnchor::Start,
                };
                let start = action.b as u64 * 1_000;
                let length = (action.c as u64 + 1) * 100;
                let speaker = if action.c.is_multiple_of(3) {
                    SpeakerChoice::Single(SpeakerId::new((action.c % 4) + 1).expect("nonzero"))
                } else {
                    SpeakerChoice::Unknown
                };
                self.history.push(EditOp::InsertRow {
                    id,
                    after,
                    span: span(start, start + length),
                    speaker,
                    text: format!("inserted-{}-{}", action.a, action.b),
                });
            }
            5 => {
                if let Some(row) = self.current_row(action.a) {
                    let edited = self.edited();
                    if let Some(current) = edited.row(row) {
                        let new_start = current.span.start().after(action.b as u64 * 100);
                        let new_end = new_start.after(action.c as u64 * 50);
                        self.history.push(EditOp::SetRowSpan {
                            row,
                            span: span(new_start.index(), new_end.index()),
                        });
                    }
                }
            }
            6 => {
                let edited = self.edited();
                let mut fixes = Vec::new();
                for item in self.queue.items() {
                    for fix in item.fixes(&edited) {
                        if !fixes.contains(&fix) {
                            fixes.push(fix);
                        }
                    }
                }
                if !fixes.is_empty() {
                    let fix = fixes[action.a % fixes.len()].clone();
                    if let Ok(op) = fix.to_edit(&edited) {
                        let before_queue = self.queue.clone();
                        let before_ops = self.history.active_ops().len();
                        self.history.push(op);
                        prop_assert_eq!(self.history.active_ops().len(), before_ops + 1);
                        self.refresh();
                        let after_queue = self.queue.clone();
                        prop_assert!(self.history.undo());
                        self.refresh();
                        prop_assert_eq!(&self.queue, &before_queue);
                        prop_assert!(self.history.redo());
                        self.refresh();
                        prop_assert_eq!(&self.queue, &after_queue);
                    }
                }
            }
            7 => {
                let mut keys = Vec::new();
                for item in self.queue.items() {
                    for finding in &item.findings {
                        keys.push(finding.key);
                    }
                }
                if !keys.is_empty() {
                    let key = keys[action.a % keys.len()];
                    let decision = if action.b.is_multiple_of(2) {
                        Decision::Confirmed
                    } else {
                        Decision::Dismissed
                    };
                    self.store.decide(Suppression { key, decision });
                }
            }
            8 => {
                let mut keys = Vec::new();
                for item in self.queue.items() {
                    for finding in &item.findings {
                        keys.push(finding.key);
                    }
                }
                if !keys.is_empty() {
                    self.store.clear(keys[action.a % keys.len()]);
                }
            }
            9 => {
                self.history.undo();
            }
            10 => {
                self.history.redo();
            }
            11 => {
                self.filter.toggle((action.a % 3) + 1);
            }
            12 => {
                self.filter.clear();
            }
            _ => {
                self.history.push(EditOp::DeleteRegion {
                    region: action.a % 8,
                });
            }
        }
        self.refresh();
        Ok(())
    }
}

#[derive(Clone, Debug)]
struct Action {
    kind: u8,
    a: usize,
    b: usize,
    c: usize,
}

fn action_strategy() -> impl Strategy<Value = Action> {
    (0_u8..14, 0_usize..16, 0_usize..6, 0_usize..6).prop_map(|(kind, a, b, c)| Action {
        kind,
        a,
        b,
        c,
    })
}

proptest! {
    #![proptest_config(crate::test_config())]

    #[test]
    fn review_state_machine_keeps_invariants(
        actions in proptest::collection::vec(
            action_strategy(),
            1..if cfg!(miri) { 5 } else { 24 },
        ),
    ) {
        let mut machine = Machine::new();
        machine.check()?;
        for action in actions {
            machine.apply(&action)?;
            machine.check()?;
        }
    }
}

#[test]
fn cut_samples_matches_the_25_second_vad_limit() {
    assert_eq!(CUT_SAMPLES, 49 * u64::from(RATE) / 2);
    assert_eq!(CUT_SAMPLES, 392_000);
}

#[test]
fn glossary_candidates_use_frozen_vocabulary_edited_rows_and_stale_safety() {
    use crate::vocabulary::Vocabulary;

    let projection = plain_projection(&[(0, 8_000, "彼はwi-fiとヒカリノタマ。")]);
    let row = RowId::Recognised(RowKey { region: 0, line: 0 });
    let vocabulary = Vocabulary::decode("Wi-Fi\n光の玉=ヒカリノタマ").expect("vocabulary");
    let mut history = EditHistory::new();
    let edited = EditedTranscript::build(&projection, &history);
    let extra = super::glossary_diagnostics(&vocabulary, &edited);
    assert_eq!(extra.len(), 1);
    let queue = ReviewQueue::build(
        &[],
        &extra,
        &edited,
        &ReviewStore::default(),
        &SpeakerFilter::default(),
    );
    let item = queue.item(row).expect("glossary item");
    assert_eq!(
        item.findings[0].diagnostic.code(),
        DiagnosticCode::GlossaryCandidate
    );
    let fixes = item.fixes(&edited);
    assert_eq!(fixes.len(), 2);
    for (fix, expected) in fixes.iter().zip(["Wi-Fi", "光の玉"]) {
        assert!(matches!(fix, QuickFix::ReplaceText { .. }));
        let QuickFix::ReplaceText { with, range, .. } = fix else {
            continue;
        };
        assert_eq!(with, expected);
        let text = "彼はwi-fiとヒカリノタマ。";
        assert!(text.is_char_boundary(range.start));
        assert!(text.is_char_boundary(range.end));
    }
    let first = fixes[0].to_edit(&edited).expect("first fix");
    history.push(first);
    let edited = EditedTranscript::build(&projection, &history);
    let extra = super::glossary_diagnostics(&vocabulary, &edited);
    let queue = ReviewQueue::build(
        &[],
        &extra,
        &edited,
        &ReviewStore::default(),
        &SpeakerFilter::default(),
    );
    let fixes = queue.item(row).expect("remaining item").fixes(&edited);
    assert_eq!(fixes.len(), 1);
    let stale = QuickFix::ReplaceText {
        row,
        before: "彼はwi-fiとヒカリノタマ。".to_owned(),
        range: 0..1,
        with: "x".to_owned(),
    };
    assert_eq!(
        stale.to_edit(&edited),
        Err(crate::review::FixRejected::Stale)
    );
    let mut fixed_history = history.clone();
    fixed_history.push(fixes[0].to_edit(&edited).expect("second fix"));
    let edited = EditedTranscript::build(&projection, &fixed_history);
    assert!(super::glossary_diagnostics(&vocabulary, &edited).is_empty());
}

#[test]
fn glossary_candidates_guard_word_interior_readings_but_keep_adjacent_particles_and_wifi() {
    let projection = plain_projection(&[(0, 8_000, "第一公用語として、ジェイミーはwi-fiを使う。")]);
    let vocabulary = crate::vocabulary::Vocabulary::decode("都市=トシ\n意味=イミ\nWi-Fi").unwrap();
    let history = EditHistory::new();
    let edited = EditedTranscript::build(&projection, &history);
    let extra = super::glossary_diagnostics(&vocabulary, &edited);
    assert_eq!(extra.len(), 1);
    assert!(matches!(&extra[0].finding, Finding::Candidate { .. }));
    let fixes = match &extra[0].finding {
        Finding::Candidate { fixes, .. } => fixes,
        _ => return,
    };
    assert_eq!(fixes.len(), 1);
    assert!(matches!(&fixes[0], QuickFix::ReplaceText { .. }));
    match &fixes[0] {
        QuickFix::ReplaceText { range, with, .. } => {
            assert_eq!(with, "Wi-Fi");
            assert_eq!(&edited.rows()[0].text[range.clone()], "wi-fi");
        }
        _ => return,
    }
    let adjacent = plain_projection(&[(0, 8_000, "としはトシの都市です。")]);
    let edited = EditedTranscript::build(&adjacent, &history);
    let extra = super::glossary_diagnostics(&vocabulary, &edited);
    assert!(matches!(&extra[0].finding, Finding::Candidate { .. }));
    let fixes = match &extra[0].finding {
        Finding::Candidate { fixes, .. } => fixes,
        _ => return,
    };
    assert_eq!(fixes.len(), 2);
}

#[test]
fn glossary_cache_matches_fresh_results_across_edits_undo_spans_and_vocabulary() {
    use crate::vocabulary::Vocabulary;

    let projection = plain_projection(&[
        (0, 8_000, "彼はwi-fiとヒカリノタマ。"),
        (8_000, 16_000, "APIとapi。"),
    ]);
    let vocabulary = Vocabulary::decode("Wi-Fi\n光の玉=ヒカリノタマ\nAPI").expect("vocab");
    let row0_key = RowKey { region: 0, line: 0 };
    let row0 = RowId::Recognised(row0_key);
    let mut history = EditHistory::new();
    let edited = EditedTranscript::build(&projection, &history);
    let mut cache = super::GlossaryCache::new();

    let cold = cache.diagnostics(&vocabulary, &edited);
    assert_eq!(cold, super::glossary_diagnostics(&vocabulary, &edited));
    assert_eq!(cold.len(), 2);
    let cached = cache.diagnostics(&vocabulary, &edited);
    assert_eq!(cached, cold);
    assert_eq!(cached.len(), 2, "a cache hit did not duplicate rows");

    history.push(EditOp::SetRowText {
        row: row0,
        text: "直した".to_owned(),
    });
    let edited = EditedTranscript::build(&projection, &history);
    let after_edit = cache.diagnostics(&vocabulary, &edited);
    assert_eq!(
        after_edit,
        super::glossary_diagnostics(&vocabulary, &edited)
    );
    assert_eq!(after_edit.len(), 1);
    assert!(
        after_edit
            .iter()
            .all(|diagnostic| diagnostic.row != row0_key)
    );

    assert!(history.undo());
    let edited = EditedTranscript::build(&projection, &history);
    let after_undo = cache.diagnostics(&vocabulary, &edited);
    assert_eq!(after_undo, cold);

    let moved = span(1_000, 7_000);
    history.push(EditOp::SetRowSpan {
        row: row0,
        span: moved,
    });
    let edited = EditedTranscript::build(&projection, &history);
    let after_span = cache.diagnostics(&vocabulary, &edited);
    assert_eq!(
        after_span,
        super::glossary_diagnostics(&vocabulary, &edited)
    );
    assert_eq!(
        after_span
            .iter()
            .find(|diagnostic| diagnostic.row == row0_key)
            .map(|diagnostic| diagnostic.anchor),
        Some(moved)
    );

    let changed = Vocabulary::decode("Wi-Fi\nAPI").expect("vocab");
    let after_vocabulary = cache.diagnostics(&changed, &edited);
    assert_eq!(
        after_vocabulary,
        super::glossary_diagnostics(&changed, &edited)
    );
    assert!(!after_vocabulary.is_empty());
}

#[test]
fn glossary_cache_prunes_deleted_rows_and_stays_bounded() {
    use crate::vocabulary::Vocabulary;

    let capacity = if cfg!(miri) {
        8
    } else {
        super::MAX_GLOSSARY_CACHE_ROWS
    };
    let texts: Vec<String> = (0..=capacity)
        .map(|index| format!("行{index}、wi-fi。"))
        .collect();
    let regions: Vec<(u64, u64, &str)> = texts
        .iter()
        .enumerate()
        .map(|(index, text)| {
            let start = index as u64 * 10_000;
            (start, start + 5_000, text.as_str())
        })
        .collect();
    let projection = plain_projection(&regions);
    let vocabulary = Vocabulary::decode("Wi-Fi").expect("vocab");
    let history = EditHistory::new();
    let edited = EditedTranscript::build(&projection, &history);
    let mut cache = super::GlossaryCache::new();
    let diagnostics = cache.diagnostics_with_limit(&vocabulary, &edited, capacity);
    assert_eq!(diagnostics.len(), texts.len());
    assert_eq!(cache.rows.len(), capacity);

    let mut deleted = EditHistory::new();
    deleted.push(EditOp::DeleteRow {
        row: RowId::Recognised(RowKey { region: 0, line: 0 }),
    });
    let edited = EditedTranscript::build(&projection, &deleted);
    let after_delete = cache.diagnostics_with_limit(&vocabulary, &edited, capacity);
    assert_eq!(after_delete.len(), texts.len() - 1);
    assert!(
        !cache
            .rows
            .contains_key(&RowId::Recognised(RowKey { region: 0, line: 0 }))
    );
    assert_eq!(
        after_delete,
        super::glossary_diagnostics(&vocabulary, &edited)
    );
}
