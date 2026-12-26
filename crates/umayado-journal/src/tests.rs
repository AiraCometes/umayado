use std::io::{Cursor, Seek, SeekFrom};

use umayado_core::speakers::{Recognition, Token, Turn};
use umayado_core::{SamplePos, Span};
use umayado_ui_model::protocol::SkippedAudio;

use crate::{
    Boundary, Ending, Frame, FrameReader, HEADER_LEN, Kind, MAX_TEXT, RECORD_FIELDS, Settled,
    TURN_FIELDS, encode_timed, end_without_zero_padding, header, mismatch, mismatch_reason,
    parse_header,
};

const ID: [u8; 32] = [0x11; 32];

fn fixture_nonce() -> [u8; 16] {
    std::array::from_fn(|index| (index as u8).wrapping_add(1))
}

fn sample_span(start: u64, end: u64) -> Span {
    Span::new(SamplePos::new(start), SamplePos::new(end)).expect("valid span")
}

#[test]
fn header_round_trips_and_rejects_corruption() {
    let raw = header(ID, &fixture_nonce());
    assert_eq!(raw.len(), HEADER_LEN as usize);
    assert_eq!(parse_header(&raw), Some((ID, fixture_nonce())));

    assert!(parse_header(&raw[..HEADER_LEN as usize - 1]).is_none());

    let mut bad_magic = raw.clone();
    bad_magic[0] ^= 0xff;
    assert!(parse_header(&bad_magic).is_none());

    let mut bad_hash = raw;
    bad_hash[HEADER_LEN as usize - 1] ^= 1;
    assert!(parse_header(&bad_hash).is_none());
}

#[test]
fn mismatch_carries_reason_and_ignores_plain_io_errors() {
    let err = mismatch("custom reason");
    assert_eq!(mismatch_reason(&err), Some("custom reason"));
    assert_eq!(err.to_string(), "custom reason");
    let plain = std::io::Error::other("plain");
    assert_eq!(mismatch_reason(&plain), None);
}

#[test]
fn end_without_zero_padding_strips_only_trailing_zeros_past_header() {
    let mut bytes = header(ID, &fixture_nonce());
    bytes.extend_from_slice(&[1, 2, 3, 0, 0, 0]);
    let mut cursor = Cursor::new(bytes);
    assert_eq!(
        end_without_zero_padding(&mut cursor).expect("scan"),
        HEADER_LEN + 3
    );

    let mut only_header = header(ID, &fixture_nonce());
    only_header.extend_from_slice(&[0; 10]);
    let mut cursor = Cursor::new(only_header);
    assert_eq!(
        end_without_zero_padding(&mut cursor).expect("scan"),
        HEADER_LEN
    );

    let short = vec![0_u8; 10];
    let mut cursor = Cursor::new(short);
    assert_eq!(end_without_zero_padding(&mut cursor).expect("scan"), 10);
}

#[test]
fn boundary_and_settled_codecs_validate_invariants() {
    let boundary = Boundary {
        ordinal: 7,
        span: sample_span(16_000, 32_000),
        pushed: SamplePos::new(40_000),
        audio: [0xaa; 32],
    };
    let mut bytes = Vec::new();
    boundary.encode(&mut bytes);
    let raw: [u8; RECORD_FIELDS] = bytes.try_into().expect("size");
    assert_eq!(Boundary::decode(raw), Some(boundary));

    let mut empty_span = raw;
    empty_span[16..24].copy_from_slice(&16_000_u64.to_le_bytes());
    assert!(Boundary::decode(empty_span).is_none());

    let mut past_pushed = raw;
    past_pushed[24..32].copy_from_slice(&31_999_u64.to_le_bytes());
    assert!(Boundary::decode(past_pushed).is_none());

    let settled = Settled {
        ordinal: 3,
        turn: Turn {
            span: sample_span(100, 500),
            speaker: 2,
        },
    };
    let s_raw: [u8; TURN_FIELDS] = settled.encode().try_into().expect("turn size");
    assert_eq!(Settled::decode(s_raw), Some(settled));

    let mut bad_turn = s_raw;
    bad_turn[16..24].copy_from_slice(&100_u64.to_le_bytes());
    assert!(Settled::decode(bad_turn).is_none());
}

#[test]
fn compose_frame_rejects_short_and_oversized_bodies() {
    let reader = FrameReader::new(fixture_nonce(), HEADER_LEN);
    assert!(reader.compose_frame(Kind::Text, &[]).is_err());
    assert!(
        reader
            .compose_frame(Kind::Timed, &[0; RECORD_FIELDS - 1])
            .is_err()
    );

    let too_large = vec![0_u8; MAX_TEXT + 1];
    assert!(reader.compose_frame(Kind::Turns, &too_large).is_err());
}

#[test]
fn kind_tags_and_fields_round_trip() {
    for (kind, expected_fields) in [
        (Kind::Text, RECORD_FIELDS),
        (Kind::Timed, RECORD_FIELDS),
        (Kind::Turns, 0),
    ] {
        assert!(Kind::read(kind.tag()) == Some(kind));
        assert_eq!(kind.fields(), expected_fields);
    }
    assert!(Kind::read(0x1234_5678).is_none());
}

#[test]
fn frame_reader_round_trips_text_timed_turns_and_ending() {
    let mut reader = FrameReader::new(fixture_nonce(), HEADER_LEN);
    assert_eq!(reader.nonce(), &fixture_nonce());

    let b0 = Boundary {
        ordinal: 0,
        span: sample_span(0, 16_000),
        pushed: SamplePos::new(16_000),
        audio: [1; 32],
    };
    let mut text_body = Vec::new();
    b0.encode(&mut text_body);
    text_body.extend_from_slice("こんにちは".as_bytes());
    let f_text = reader
        .compose_frame(Kind::Text, &text_body)
        .expect("text frame");

    let b1 = Boundary {
        ordinal: 1,
        span: sample_span(16_000, 32_000),
        pushed: SamplePos::new(32_000),
        audio: [2; 32],
    };
    let heard = Recognition::new(
        String::from("世界"),
        vec![Token {
            span: sample_span(16_000, 32_000),
            text_end: "世界".len(),
        }],
    )
    .expect("valid timed");
    let mut timed_body = Vec::new();
    b1.encode(&mut timed_body);
    encode_timed(&heard, &mut timed_body);
    let f_timed = reader
        .compose_frame(Kind::Timed, &timed_body)
        .expect("timed frame");

    let turn = Settled {
        ordinal: 0,
        turn: Turn {
            span: sample_span(16_000, 32_000),
            speaker: 1,
        },
    };
    let f_turns = reader
        .compose_frame(Kind::Turns, &turn.encode())
        .expect("turns frame");

    let ending = Ending {
        count: 2,
        length: SamplePos::new(32_000),
        max_window_samples: 16_000,
        damage: Some(SkippedAudio {
            count: 3,
            first_at: SamplePos::new(8_000),
        }),
    };
    let f_end = reader.compose_ending(&ending);

    let mut stream = header(ID, &fixture_nonce());
    stream.extend_from_slice(&f_text);
    stream.extend_from_slice(&f_timed);
    stream.extend_from_slice(&f_turns);
    stream.extend_from_slice(&f_end);

    reader.set_known_written_end(stream.len() as u64);
    let mut cursor = Cursor::new(stream.as_slice());
    cursor.seek(SeekFrom::Start(HEADER_LEN)).expect("seek");

    let text_rec = match reader.read_frame(&mut cursor).expect("text") {
        Frame::Record(rec) => Some(rec),
        _ => None,
    }
    .expect("text record");
    assert_eq!(text_rec.text(), "こんにちは");

    let timed_rec = match reader.read_frame(&mut cursor).expect("timed") {
        Frame::Record(rec) => Some(rec),
        _ => None,
    }
    .expect("timed record");
    assert_eq!(timed_rec.boundary.ordinal, 1);
    assert_eq!(timed_rec.heard, heard);

    let turns_batch = match reader.read_frame(&mut cursor).expect("turns") {
        Frame::Turns(batch) => Some(batch),
        _ => None,
    }
    .expect("turns batch");
    assert_eq!(turns_batch, vec![turn]);

    let decoded_end = match reader.read_frame(&mut cursor).expect("ending") {
        Frame::Ending(decoded) => Some(decoded),
        _ => None,
    }
    .expect("ending frame");
    assert_eq!(decoded_end, ending);

    assert!(matches!(
        reader.read_frame(&mut cursor).expect("eof"),
        Frame::Eof
    ));
}

#[test]
fn frame_reader_distinguishes_torn_tail_from_mid_stream_corruption() {
    let b0 = Boundary {
        ordinal: 0,
        span: sample_span(0, 16_000),
        pushed: SamplePos::new(16_000),
        audio: [3; 32],
    };
    let mut body = Vec::new();
    b0.encode(&mut body);
    body.extend_from_slice(b"abc");

    let writer = FrameReader::new(fixture_nonce(), HEADER_LEN);
    let f0 = writer.compose_frame(Kind::Text, &body).expect("f0");
    let f1 = writer.compose_ending(&Ending {
        count: 1,
        length: SamplePos::new(16_000),
        max_window_samples: 16_000,
        damage: None,
    });

    let mut torn = header(ID, &fixture_nonce());
    torn.extend_from_slice(&f0[..f0.len() - 4]);
    let mut reader = FrameReader::new(fixture_nonce(), torn.len() as u64);
    let mut cursor = Cursor::new(torn.as_slice());
    cursor.seek(SeekFrom::Start(HEADER_LEN)).expect("seek");
    assert!(matches!(
        reader.read_frame(&mut cursor).expect("torn"),
        Frame::Torn
    ));

    let mut corrupt = header(ID, &fixture_nonce());
    corrupt.extend_from_slice(&f0);
    corrupt.extend_from_slice(&f1);
    let flip_at = HEADER_LEN as usize + 8;
    corrupt[flip_at] ^= 0x01;
    let mut reader = FrameReader::new(fixture_nonce(), corrupt.len() as u64);
    let mut cursor = Cursor::new(corrupt.as_slice());
    cursor.seek(SeekFrom::Start(HEADER_LEN)).expect("seek");
    assert!(reader.read_frame(&mut cursor).is_err());
}

#[cfg(not(miri))]
#[test]
fn read_recognition_rebuilds_facts_handles_damage_and_formats_errors() {
    use std::error::Error as _;

    use umayado_ui_model::projection::{Fact, HeardRegion, SettledTurns};

    use crate::{EndingSummary, ReadError, read_recognition};

    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("sample.rsm");

    let b0 = Boundary {
        ordinal: 0,
        span: sample_span(0, 16_000),
        pushed: SamplePos::new(16_000),
        audio: [5; 32],
    };
    let mut body = Vec::new();
    b0.encode(&mut body);
    body.extend_from_slice("テスト".as_bytes());
    let turn = Settled {
        ordinal: 0,
        turn: Turn {
            span: sample_span(0, 16_000),
            speaker: 0,
        },
    };
    let ending = Ending {
        count: 1,
        length: SamplePos::new(16_000),
        max_window_samples: 16_000,
        damage: None,
    };

    let writer = FrameReader::new(fixture_nonce(), HEADER_LEN);
    let mut bytes = header(ID, &fixture_nonce());
    bytes.extend_from_slice(&writer.compose_frame(Kind::Text, &body).expect("text"));
    bytes.extend_from_slice(
        &writer
            .compose_frame(Kind::Turns, &turn.encode())
            .expect("turns"),
    );
    bytes.extend_from_slice(&writer.compose_ending(&ending));
    bytes.extend_from_slice(&[0; 16]);
    std::fs::write(&path, &bytes).expect("write");

    let recognised = read_recognition(&path).expect("read");
    assert_eq!(
        recognised.ending,
        Some(EndingSummary {
            length: SamplePos::new(16_000),
            lines: 1,
            skipped: None,
        })
    );
    assert_eq!(
        recognised.facts,
        vec![
            Fact::RegionHeard(HeardRegion {
                span: sample_span(0, 16_000),
                heard: Recognition::new(String::from("テスト"), Vec::new()).expect("plain"),
            }),
            Fact::TurnsSettled(SettledTurns {
                turns: vec![turn.turn],
                watermark: SamplePos::ZERO,
            }),
            Fact::Finished,
        ]
    );

    let mut trailing = bytes.clone();
    trailing.truncate(bytes.len() - 16);
    trailing.extend_from_slice(
        &writer
            .compose_frame(Kind::Turns, &turn.encode())
            .expect("extra"),
    );
    std::fs::write(&path, &trailing).expect("write trailing");
    let err = read_recognition(&path).expect_err("trailing data");
    assert!(matches!(err, ReadError::Damaged(_)));
    assert!(err.source().is_none());
    assert!(!err.to_string().is_empty());

    std::fs::write(&path, b"short").expect("write short");
    let header_err = read_recognition(&path).expect_err("short header");
    assert!(matches!(header_err, ReadError::Header(_)));
    assert!(!header_err.to_string().is_empty());

    let missing = dir.path().join("missing.rsm");
    let io_err = read_recognition(&missing).expect_err("missing");
    assert!(matches!(io_err, ReadError::Io(_)));
    assert!(io_err.source().is_some());
    assert!(!io_err.to_string().is_empty());
    assert!(!ReadError::Busy.to_string().is_empty());
}

#[test]
fn zeroed_checksum_tail_is_torn_for_text_and_ending_frames() {
    let b0 = Boundary {
        ordinal: 0,
        span: sample_span(0, 16_000),
        pushed: SamplePos::new(16_000),
        audio: [6; 32],
    };
    let mut body = Vec::new();
    b0.encode(&mut body);
    body.extend_from_slice(b"hello");

    let writer = FrameReader::new(fixture_nonce(), HEADER_LEN);
    let mut f_text = writer.compose_frame(Kind::Text, &body).expect("text");
    let text_len = f_text.len();
    for byte in &mut f_text[text_len - 12..] {
        *byte = 0;
    }
    let mut text_stream = header(ID, &fixture_nonce());
    text_stream.extend_from_slice(&f_text);
    let mut reader = FrameReader::new(fixture_nonce(), HEADER_LEN + (text_len - 12) as u64);
    let mut cursor = Cursor::new(text_stream.as_slice());
    cursor.seek(SeekFrom::Start(HEADER_LEN)).expect("seek");
    assert!(matches!(
        reader.read_frame(&mut cursor).expect("torn text checksum"),
        Frame::Torn
    ));

    let mut bad_tail_text = f_text.clone();
    bad_tail_text[text_len - 32] ^= 0xff;
    let mut bad_tail_stream = header(ID, &fixture_nonce());
    bad_tail_stream.extend_from_slice(&bad_tail_text);
    let mut reader = FrameReader::new(fixture_nonce(), HEADER_LEN + (text_len - 12) as u64);
    let mut cursor = Cursor::new(bad_tail_stream.as_slice());
    cursor.seek(SeekFrom::Start(HEADER_LEN)).expect("seek");
    assert!(reader.read_frame(&mut cursor).is_err());

    let ending = Ending {
        count: 1,
        length: SamplePos::new(16_000),
        max_window_samples: 16_000,
        damage: None,
    };
    let mut f_end = writer.compose_ending(&ending);
    let end_len = f_end.len();
    for byte in &mut f_end[end_len - 10..] {
        *byte = 0;
    }
    let mut end_stream = header(ID, &fixture_nonce());
    end_stream.extend_from_slice(&f_end);
    let mut reader = FrameReader::new(fixture_nonce(), HEADER_LEN + (end_len - 10) as u64);
    let mut cursor = Cursor::new(end_stream.as_slice());
    cursor.seek(SeekFrom::Start(HEADER_LEN)).expect("seek");
    assert!(matches!(
        reader
            .read_frame(&mut cursor)
            .expect("torn ending checksum"),
        Frame::Torn
    ));

    let mut bad_end = writer.compose_ending(&ending);
    let mut short_end_stream = header(ID, &fixture_nonce());
    short_end_stream.extend_from_slice(&bad_end[..end_len - 4]);
    let mut reader = FrameReader::new(fixture_nonce(), short_end_stream.len() as u64);
    let mut cursor = Cursor::new(short_end_stream.as_slice());
    cursor.seek(SeekFrom::Start(HEADER_LEN)).expect("seek");
    assert!(matches!(
        reader
            .read_frame(&mut cursor)
            .expect("truncated ending frame"),
        Frame::Torn
    ));

    bad_end[end_len - 1] ^= 0xff;
    let mut bad_stream = header(ID, &fixture_nonce());
    bad_stream.extend_from_slice(&bad_end);
    let mut reader = FrameReader::new(fixture_nonce(), bad_stream.len() as u64);
    let mut cursor = Cursor::new(bad_stream.as_slice());
    cursor.seek(SeekFrom::Start(HEADER_LEN)).expect("seek");
    assert!(reader.read_frame(&mut cursor).is_err());
}

#[test]
fn ending_decode_rejects_invalid_damage_flags_and_counts() {
    let writer = FrameReader::new(fixture_nonce(), HEADER_LEN);
    let valid_body = Ending {
        count: 1,
        length: SamplePos::new(16_000),
        max_window_samples: 16_000,
        damage: None,
    }
    .encode();

    for mutate in [
        |body: &mut [u8]| {
            body[8 + 24] = 0;
            body[8 + 25..8 + 33].copy_from_slice(&1_u64.to_le_bytes());
        },
        |body: &mut [u8]| {
            body[8 + 24] = 0;
            body[8 + 33..8 + 41].copy_from_slice(&1_u64.to_le_bytes());
        },
        |body: &mut [u8]| {
            body[8 + 24] = 1;
            body[8 + 25..8 + 33].copy_from_slice(&0_u64.to_le_bytes());
        },
        |body: &mut [u8]| {
            body[8 + 24] = 2;
        },
    ] {
        let mut body = valid_body.clone();
        mutate(&mut body);
        let mut frame = body.clone();
        frame.extend_from_slice(&writer.plain_checksum(&body));
        let mut stream = header(ID, &fixture_nonce());
        stream.extend_from_slice(&frame);
        let mut reader = FrameReader::new(fixture_nonce(), stream.len() as u64);
        let mut cursor = Cursor::new(stream.as_slice());
        cursor.seek(SeekFrom::Start(HEADER_LEN)).expect("seek");
        assert!(reader.read_frame(&mut cursor).is_err());
    }
}

#[test]
fn decode_timed_rejects_tokens_outside_region_bounds() {
    let boundary = Boundary {
        ordinal: 0,
        span: sample_span(100, 200),
        pushed: SamplePos::new(200),
        audio: [7; 32],
    };
    let make_timed = |start: u64, end: u64| {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&1_u32.to_le_bytes());
        bytes.extend_from_slice(&start.to_le_bytes());
        bytes.extend_from_slice(&end.to_le_bytes());
        bytes.extend_from_slice(&("a".len() as u64).to_le_bytes());
        bytes.extend_from_slice(b"a");
        bytes
    };

    assert!(
        crate::Record::decode_timed(
            Boundary {
                ordinal: boundary.ordinal,
                span: boundary.span,
                pushed: boundary.pushed,
                audio: boundary.audio,
            },
            &make_timed(99, 150),
        )
        .is_none()
    );
    assert!(
        crate::Record::decode_timed(
            Boundary {
                ordinal: boundary.ordinal,
                span: boundary.span,
                pushed: boundary.pushed,
                audio: boundary.audio,
            },
            &make_timed(150, 201),
        )
        .is_none()
    );
}
