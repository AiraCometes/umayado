//! The encoder's priming: frames a decoder gives before the file's first
//! sample, which must go so that the audio starts at time 0.
//!
//! Symphonia's MP3 and Vorbis decoders drop them on their own. Its AAC decoder
//! and the Opus decoder do not, and the containers say how many there are in
//! different places: an Opus stream's header, an MP4 track's edit list, or a
//! first packet timed before 0.

use std::num::{NonZeroU32, NonZeroU64};

use symphonia::core::units::TimeBase;

use crate::timeline::frames_to_ticks;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Priming {
    ByDecoder,
    Here { left: u64 },
}

/// Where a packet's audio starts once its priming is gone, and how much of it
/// is left.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Trimmed {
    pub(crate) start: i64,
    /// The length the container stated, less what the priming took. `None`
    /// when the container stated no length, or the priming took all of it.
    pub(crate) length: Option<NonZeroU64>,
}

impl Priming {
    pub(crate) fn left(self) -> u64 {
        match self {
            Self::ByDecoder => 0,
            Self::Here { left } => left,
        }
    }

    pub(crate) fn apply(
        &mut self,
        frames: &mut Vec<f32>,
        pts: i64,
        length: Option<NonZeroU64>,
        time_base: Option<TimeBase>,
        rate: NonZeroU32,
    ) -> Trimmed {
        let mut trimmed = Trimmed { start: pts, length };
        let Self::Here { left } = self else {
            return trimmed;
        };
        let mut drop = usize::try_from(*left)
            .unwrap_or(usize::MAX)
            .min(frames.len());
        *left -= drop as u64;
        if *left == 0 && pts < 0 {
            let ends_by_zero = length.is_some_and(|length| {
                pts.saturating_add(i64::try_from(length.get()).unwrap_or(i64::MAX)) <= 0
            });
            let before = if ends_by_zero {
                // A packet that ends by 0 is priming whole, however coarsely
                // its container rounds its time.
                frames.len()
            } else {
                time_base.map_or(0, |base| {
                    ticks_to_frames(pts.saturating_neg(), base, rate.get())
                })
            };
            drop = drop.max(before.min(frames.len()));
        }
        if drop == 0 {
            return trimmed;
        }
        frames.drain(..drop);
        let ticks = time_base.map_or(0, |base| frames_to_ticks(drop as u64, base, rate));
        trimmed.start = pts.saturating_add(ticks);
        trimmed.length = length.and_then(|length| {
            NonZeroU64::new(
                length
                    .get()
                    .saturating_sub(u64::try_from(ticks).unwrap_or(0)),
            )
        });
        trimmed
    }
}

fn ticks_to_frames(ticks: i64, base: TimeBase, rate: u32) -> usize {
    let ticks = u128::try_from(ticks).unwrap_or(0);
    let denom = u128::from(base.denom.get());
    let frames = (ticks * u128::from(base.numer.get()) * u128::from(rate) + denom / 2) / denom;
    usize::try_from(frames).unwrap_or(usize::MAX)
}

/// The pre-skip an Opus identification header states, in 48 kHz frames.
pub(crate) fn opus_pre_skip(header: &[u8]) -> Option<u64> {
    if header.len() < 12 || !header.starts_with(b"OpusHead") {
        return None;
    }
    Some(u64::from(u16::from_le_bytes([header[10], header[11]])))
}

/// The pre-skip an MP4 Opus configuration box states, in 48 kHz frames.
///
/// An MP4 track's extra data is the `dOps` box with the identification
/// header's magic put in front of it, and the pre-skip in it is big-endian
/// where a real identification header's is little-endian.
pub(crate) fn dops_pre_skip(header: &[u8]) -> Option<u64> {
    if header.len() < 12 || !header.starts_with(b"OpusHead") {
        return None;
    }
    Some(u64::from(u16::from_be_bytes([header[10], header[11]])))
}

pub(crate) fn mp4_edit_start(moov: &[u8], track_id: u32, rate: u32) -> Option<u64> {
    for trak in boxes(moov).filter(|(kind, _)| kind == b"trak") {
        let body = trak.1;
        let id = child(body, b"tkhd").and_then(after_timestamps);
        if id != Some(track_id) {
            continue;
        }
        let timescale = child(body, b"mdia")
            .and_then(|mdia| child(mdia, b"mdhd"))
            .and_then(after_timestamps)?;
        let media_time = child(body, b"edts")
            .and_then(|edts| child(edts, b"elst"))
            .and_then(first_media_time)?;
        let frames = u128::from(media_time) * u128::from(rate) / u128::from(timescale.max(1));
        return u64::try_from(frames).ok();
    }
    None
}

fn boxes(bytes: &[u8]) -> impl Iterator<Item = ([u8; 4], &[u8])> {
    let mut rest = bytes;
    std::iter::from_fn(move || {
        let size = u64::from(u32::from_be_bytes(rest.get(..4)?.try_into().ok()?));
        let kind: [u8; 4] = rest.get(4..8)?.try_into().ok()?;
        let (header, size) = match size {
            0 => (8, rest.len() as u64),
            1 => (16, u64::from_be_bytes(rest.get(8..16)?.try_into().ok()?)),
            size => (8, size),
        };
        let size = usize::try_from(size).ok()?;
        if size < header || size > rest.len() {
            return None;
        }
        let body = &rest[header..size];
        rest = &rest[size..];
        Some((kind, body))
    })
}

fn child<'a>(bytes: &'a [u8], kind: &[u8; 4]) -> Option<&'a [u8]> {
    boxes(bytes)
        .find(|(found, _)| found == kind)
        .map(|(_, body)| body)
}

fn be_u32(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(bytes.get(at..at + 4)?.try_into().ok()?))
}

fn be_u64(bytes: &[u8], at: usize) -> Option<u64> {
    Some(u64::from_be_bytes(bytes.get(at..at + 8)?.try_into().ok()?))
}

/// The u32 a full box states after its creation and modification times: a
/// `tkhd`'s track id or an `mdhd`'s timescale.
fn after_timestamps(bytes: &[u8]) -> Option<u32> {
    match bytes.first()? {
        0 => be_u32(bytes, 12),
        _ => be_u32(bytes, 20),
    }
}

fn first_media_time(elst: &[u8]) -> Option<u64> {
    let wide = *elst.first()? != 0;
    let entry = if wide { 20 } else { 12 };
    let held = elst.len().saturating_sub(8) / entry;
    let count = usize::try_from(be_u32(elst, 4)?).ok()?.min(held);
    (0..count).find_map(|index| {
        let at = 8 + index * entry;
        let media_time = if wide {
            i64::try_from(be_u64(elst, at + 8)?).ok()
        } else {
            i32::try_from(be_u32(elst, at + 4)?).ok().map(i64::from)
        };
        // -1 marks an empty edit, which plays nothing.
        media_time.and_then(|time| u64::try_from(time).ok())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;
    use proptest::test_runner::Config;

    fn config() -> Config {
        Config {
            cases: if cfg!(miri) { 4 } else { 256 },
            failure_persistence: None,
            ..Config::default()
        }
    }

    fn mp4_box(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&(8 + body.len() as u32).to_be_bytes());
        bytes.extend_from_slice(kind);
        bytes.extend_from_slice(body);
        bytes
    }

    fn full(version: u8, fields: &[u8]) -> Vec<u8> {
        let mut bytes = vec![version, 0, 0, 0];
        bytes.extend_from_slice(fields);
        bytes
    }

    fn trak(id: u32, timescale: u32, edits: &[i32]) -> Vec<u8> {
        let mut tkhd = vec![0; 8];
        tkhd.extend_from_slice(&id.to_be_bytes());
        tkhd.extend_from_slice(&[0; 68]);
        let mut mdhd = vec![0; 8];
        mdhd.extend_from_slice(&timescale.to_be_bytes());
        mdhd.extend_from_slice(&[0; 8]);
        let mut elst = (edits.len() as u32).to_be_bytes().to_vec();
        for media_time in edits {
            elst.extend_from_slice(&1_000_u32.to_be_bytes());
            elst.extend_from_slice(&media_time.to_be_bytes());
            elst.extend_from_slice(&0x0001_0000_u32.to_be_bytes());
        }
        let edts = mp4_box(b"edts", &mp4_box(b"elst", &full(0, &elst)));
        let mdia = mp4_box(b"mdia", &mp4_box(b"mdhd", &full(0, &mdhd)));
        let mut body = mp4_box(b"tkhd", &full(0, &tkhd));
        body.extend(edts);
        body.extend(mdia);
        mp4_box(b"trak", &body)
    }

    fn base(rate: u32) -> Option<TimeBase> {
        TimeBase::try_new(1, rate)
    }

    fn rate(at: u32) -> NonZeroU32 {
        NonZeroU32::new(at).unwrap_or_else(|| unreachable!())
    }

    fn with_edit_count(mut trak: Vec<u8>, count: u32) -> Vec<u8> {
        let at = trak
            .windows(4)
            .position(|word| word == b"elst")
            .expect("elst");
        trak[at + 8..at + 12].copy_from_slice(&count.to_be_bytes());
        trak
    }

    #[test]
    fn an_edit_count_past_the_end_of_its_box_stops_at_the_box() {
        let moov = with_edit_count(trak(1, 48_000, &[-1]), u32::MAX);
        let (send, receive) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = send.send(mp4_edit_start(&moov, 1, 48_000));
        });
        let read = receive.recv_timeout(std::time::Duration::from_secs(10));
        assert_eq!(
            read.expect("編集リストの読み取りが返ってきません"),
            None,
            "空の編集しかないのに開始位置が出ました"
        );
    }

    #[test]
    fn an_opus_header_gives_its_pre_skip() {
        let mut header = b"OpusHead".to_vec();
        header.extend_from_slice(&[1, 1, 0x38, 0x01, 0x80, 0xbb, 0, 0, 0, 0, 0]);
        assert_eq!(opus_pre_skip(&header), Some(312));
        assert_eq!(opus_pre_skip(b"OpusTags........"), None);
        assert_eq!(opus_pre_skip(b"OpusHead"), None);
    }

    #[test]
    fn an_mp4_configuration_box_states_its_pre_skip_the_other_way_round() {
        let mut header = b"OpusHead".to_vec();
        header.extend_from_slice(&[0, 1, 0x01, 0x38, 0x80, 0xbb, 0, 0, 0, 0, 0]);
        assert_eq!(dops_pre_skip(&header), Some(312));
        assert_eq!(dops_pre_skip(b"OpusTags........"), None);
        assert_eq!(dops_pre_skip(b"OpusHead"), None);
    }

    #[test]
    fn an_edit_list_gives_the_frames_it_skips_for_its_own_track() {
        let mut moov = trak(1, 90_000, &[0]);
        moov.extend(trak(2, 48_000, &[-1, 1_024]));
        assert_eq!(mp4_edit_start(&moov, 2, 48_000), Some(1_024));
        assert_eq!(mp4_edit_start(&moov, 1, 48_000), Some(0));
        assert_eq!(mp4_edit_start(&moov, 3, 48_000), None);
    }

    #[test]
    fn an_edit_in_another_timescale_is_scaled_to_the_rate() {
        let moov = trak(1, 44_100, &[2_048]);
        assert_eq!(mp4_edit_start(&moov, 1, 22_050), Some(1_024));
    }

    #[test]
    fn priming_is_dropped_across_packets() {
        let mut priming = Priming::Here { left: 1_500 };
        let mut first = vec![0.5; 1_024];
        let trimmed = priming.apply(
            &mut first,
            0,
            NonZeroU64::new(1_024),
            base(48_000),
            rate(48_000),
        );
        assert!(first.is_empty());
        assert_eq!(
            trimmed,
            Trimmed {
                start: 1_024,
                length: None
            }
        );
        let mut second = vec![0.5; 1_024];
        let trimmed = priming.apply(
            &mut second,
            1_024,
            NonZeroU64::new(1_024),
            base(48_000),
            rate(48_000),
        );
        assert_eq!(second.len(), 548);
        assert_eq!(
            trimmed,
            Trimmed {
                start: 1_500,
                length: NonZeroU64::new(548)
            }
        );
        let mut third = vec![0.5; 1_024];
        priming.apply(
            &mut third,
            2_048,
            NonZeroU64::new(1_024),
            base(48_000),
            rate(48_000),
        );
        assert_eq!(third.len(), 1_024);
    }

    #[test]
    fn a_packet_that_ends_by_zero_is_priming_whole() {
        // A Matroska AAC packet of 1024 frames timed in milliseconds.
        let mut priming = Priming::Here { left: 0 };
        let mut frames = vec![0.5; 1_024];
        priming.apply(
            &mut frames,
            -21,
            NonZeroU64::new(21),
            base(1_000),
            rate(48_000),
        );
        assert!(frames.is_empty());
    }

    #[test]
    fn frames_before_zero_are_dropped() {
        let mut priming = Priming::Here { left: 0 };
        let mut frames = vec![0.5; 960];
        let trimmed = priming.apply(
            &mut frames,
            -312,
            NonZeroU64::new(960),
            base(48_000),
            rate(48_000),
        );
        assert_eq!(frames.len(), 648);
        assert_eq!(trimmed.start, 0);
    }

    #[test]
    fn a_decoder_that_drops_its_own_priming_is_left_alone() {
        let mut priming = Priming::ByDecoder;
        let mut frames = vec![0.5; 47];
        let length = NonZeroU64::new(1_152);
        assert_eq!(
            priming.apply(&mut frames, -1_105, length, base(44_100), rate(44_100)),
            Trimmed {
                start: -1_105,
                length
            }
        );
        assert_eq!(frames.len(), 47);
    }

    proptest! {
        #![proptest_config(config())]

        #[test]
        fn exactly_the_priming_is_dropped(
            priming in 0_u64..5_000,
            lengths in proptest::collection::vec(1_usize..2_000, 1..12),
        ) {
            let mut dropper = Priming::Here { left: priming };
            let mut kept = 0_u64;
            let mut pts = 0_i64;
            for length in &lengths {
                let mut frames = vec![0.5; *length];
                dropper.apply(
                    &mut frames,
                    pts,
                    NonZeroU64::new(*length as u64),
                    base(48_000),
                    rate(48_000),
                );
                kept += frames.len() as u64;
                pts += *length as i64;
            }
            let total: u64 = lengths.iter().map(|length| *length as u64).sum();
            prop_assert_eq!(kept, total.saturating_sub(priming));
        }

        #[test]
        fn the_box_reader_never_panics(bytes in proptest::collection::vec(any::<u8>(), 0..200)) {
            let _ = mp4_edit_start(&bytes, 1, 48_000);
            let _ = opus_pre_skip(&bytes);
        }
    }
}
