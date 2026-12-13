//! The file's own clock, shared by every reader.
//!
//! A reader reports what it got from the file as a [`Step`] at the file's own
//! rate. The [`Timeline`] turns those steps into one gapless stream of mono
//! frames: a packet whose timestamp jumps ahead owes the jump back as silence,
//! a packet that fails to decode leaves its time to the next good packet, and
//! every lost stretch is counted once.

use symphonia::core::units::TimeBase;

use crate::core::SamplePos;

/// What a reader got from the file next.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Step {
    /// Mono frames at `rate`, starting at `pts` and lasting `dur` ticks, or
    /// as long as their frames when `dur` is 0. The frames are in the buffer
    /// the reader was given.
    Audio { pts: i64, dur: u64, rate: u32 },
    /// The stream resumes at `pts` with no audio before it.
    #[cfg_attr(
        all(not(windows), not(test)),
        expect(dead_code, reason = "only Media Foundation marks a resume")
    )]
    Resume { pts: i64 },
    /// A packet could not be used.
    Lost,
    /// Nothing this stream uses; ask again.
    Skip,
    /// The file ended where it should.
    End,
    /// The file ended before its last packet was complete.
    Truncated,
    /// The file could not be read further.
    Failed(String),
}

/// Decoded audio the decoder could not use.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Damage {
    /// How many separate stretches of audio were lost.
    pub count: u64,
    /// Where on the 16 kHz timeline the first one starts.
    pub first_at: SamplePos,
}

/// The length a file declares for its audio track, in its own frames.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Declared {
    pub(crate) frames: u64,
    /// Whether the container states the count rather than guessing it.
    pub(crate) exact: Exactness,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Exactness {
    /// The container states the count, and a stream more than `slack_ms`
    /// short of it was cut.
    Exact { slack_ms: u32 },
    /// The count is guessed, so a short stream says nothing.
    Estimated,
}

/// One stream's clock, owed silence and damage.
#[derive(Debug)]
pub(crate) struct Timeline {
    time_base: Option<TimeBase>,
    rate: Option<u32>,
    declared: Option<Declared>,
    clock: Clock,
    damage: Option<Damage>,
    produced: u64,
    silence_owed: u64,
    held: Vec<f32>,
    ended: bool,
}

impl Timeline {
    pub(crate) fn new(
        time_base: Option<TimeBase>,
        rate: Option<u32>,
        declared: Option<Declared>,
    ) -> Self {
        Self {
            time_base,
            rate: rate.filter(|rate| *rate > 0),
            declared,
            clock: Clock::default(),
            damage: None,
            produced: 0,
            silence_owed: 0,
            held: Vec::new(),
            ended: false,
        }
    }

    /// The file's rate, once a packet or the header has given it.
    pub(crate) fn rate(&self) -> Option<u32> {
        self.rate
    }

    pub(crate) fn damage(&self) -> Option<Damage> {
        self.damage
    }

    pub(crate) fn ended(&self) -> bool {
        self.ended
    }

    /// Takes one step a reader reported, with the frames it decoded.
    ///
    /// Returns the reader's failure when the stream fails before it gave any
    /// audio, which leaves nothing to keep.
    pub(crate) fn take(&mut self, step: Step, frames: &[f32]) -> Result<(), String> {
        match step {
            Step::Audio { pts, dur, rate } => self.audio(pts, dur, rate, frames),
            Step::Resume { pts } => self.arrive(pts, 0, &[]),
            Step::Lost => self.note_lost(),
            Step::Skip => {}
            Step::End => {
                self.ended = true;
                if self.cut_short() {
                    self.note_lost();
                }
            }
            Step::Truncated => {
                self.ended = true;
                self.note_lost();
            }
            Step::Failed(reason) => {
                self.ended = true;
                if self.produced == 0 && self.silence_owed == 0 && self.held.is_empty() {
                    return Err(reason);
                }
                self.note_lost();
            }
        }
        Ok(())
    }

    /// Appends the next owed frames to `out`, at most one second of silence at
    /// a time, and says whether it appended any.
    pub(crate) fn drain(&mut self, out: &mut Vec<f32>) -> bool {
        if self.silence_owed > 0 {
            let piece = self
                .silence_owed
                .min(u64::from(self.rate.unwrap_or(1)).max(1));
            out.resize(out.len() + usize::try_from(piece).unwrap_or(0), 0.0);
            self.silence_owed -= piece;
            self.produced += piece;
            return true;
        }
        if self.held.is_empty() {
            return false;
        }
        self.produced += self.held.len() as u64;
        out.append(&mut self.held);
        true
    }

    fn audio(&mut self, pts: i64, dur: u64, rate: u32, frames: &[f32]) {
        if rate == 0 || self.rate.is_some_and(|known| known != rate) {
            // A stream that changes rate cannot stay on one clock, so a
            // packet at another rate is audio this program cannot use.
            self.note_lost();
            return;
        }
        self.rate = Some(rate);
        if frames.is_empty() {
            return;
        }
        self.arrive(pts, dur, frames);
    }

    /// Walks the clock to audio that starts at `pts`, owing the silence the
    /// gap before it needs, and holds `frames` behind that silence.
    fn arrive(&mut self, pts: i64, dur: u64, frames: &[f32]) {
        let gap = self.gap(pts);
        if gap > 0 {
            self.note_lost();
            self.silence_owed += gap;
        }
        self.clock
            .decoded(pts, dur, frames.len() as u64, self.time_base, self.rate);
        self.held.extend_from_slice(frames);
    }

    fn note_lost(&mut self) {
        if !self.clock.mark_lost() {
            return;
        }
        let at = SamplePos::from_frames(self.produced, self.rate.unwrap_or(1));
        match &mut self.damage {
            Some(damage) => damage.count += 1,
            None => {
                self.damage = Some(Damage {
                    count: 1,
                    first_at: at,
                });
            }
        }
    }

    /// Frames the file declares are left after what is given out and owed.
    fn left(&self) -> Option<u64> {
        let owed = self.produced + self.silence_owed + self.held.len() as u64;
        self.declared
            .map(|declared| declared.frames.saturating_sub(owed))
    }

    fn gap(&self, pts: i64) -> u64 {
        match (self.time_base, self.rate) {
            (Some(time_base), Some(rate)) => self.clock.gap(pts, time_base, rate, self.left()),
            _ => 0,
        }
    }

    /// Whether the stream ended well before the length the container states.
    ///
    /// Only an exact count can answer that: a reader that guesses the count
    /// from the file's size falls short on an intact file too.
    fn cut_short(&self) -> bool {
        match (self.declared, self.rate) {
            (
                Some(Declared {
                    frames,
                    exact: Exactness::Exact { slack_ms },
                }),
                Some(rate),
            ) => {
                let given = self.produced + self.silence_owed + self.held.len() as u64;
                let slack = u64::from(slack_ms) * u64::from(rate) / 1_000;
                given < frames.saturating_sub(slack)
            }
            _ => false,
        }
    }
}

/// Where a stream's clock stands, in its track's time base.
///
/// A packet is expected at `next`, the gap before a packet that starts later
/// is owed back as silence, and only audio that actually decoded moves `next`
/// on. A lost stretch is counted once, and the next good packet's gap covers
/// all of it.
#[derive(Clone, Copy, Debug, Default)]
struct Clock {
    /// Where the next good packet should start, or `None` before the first.
    next: Option<i64>,
    /// A lost stretch is under way and has already been counted.
    lost: bool,
}

impl Clock {
    /// The frames of silence the gap before `pts` owes at `rate`, capped at
    /// `cap` frames, or 0 when there is no gap.
    fn gap(&self, pts: i64, time_base: TimeBase, rate: u32, cap: Option<u64>) -> u64 {
        match self.next {
            Some(expected) => gap_samples(expected, pts, time_base, rate, cap),
            None => 0,
        }
    }

    /// Marks a lost stretch that starts or continues here, and says whether it
    /// still needs counting. One stretch counts once, however many packets it
    /// swallows.
    fn mark_lost(&mut self) -> bool {
        let first = !self.lost;
        self.lost = true;
        first
    }

    /// Moves the clock past audio that starts at `pts`.
    fn decoded(
        &mut self,
        pts: i64,
        duration: u64,
        frames: u64,
        time_base: Option<TimeBase>,
        rate: Option<u32>,
    ) {
        self.next = Some(next_start(pts, duration, frames, time_base, rate));
        self.lost = false;
    }
}

/// Where the next packet starts after one that begins at `pts`, lasts
/// `duration` ticks when the container gives a length, and otherwise decoded
/// to `frames` frames.
///
/// Frames are converted with the track's `time_base` and `rate`. A container
/// that gives neither leaves no way to advance the clock, so it stays at
/// `pts`.
fn next_start(
    pts: i64,
    duration: u64,
    frames: u64,
    time_base: Option<TimeBase>,
    rate: Option<u32>,
) -> i64 {
    let length = match i64::try_from(duration) {
        Ok(duration) if duration > 0 => duration,
        _ => match (time_base, rate) {
            (Some(time_base), Some(rate)) => frames_to_ticks(frames, time_base, rate),
            _ => 0,
        },
    };
    pts.saturating_add(length)
}

/// The time base ticks of `frames` frames at the nonzero `rate`, rounded to
/// the nearest tick.
pub(crate) fn frames_to_ticks(frames: u64, time_base: TimeBase, rate: u32) -> i64 {
    let per_frame = u128::from(time_base.numer.get()) * u128::from(rate);
    let ticks =
        (u128::from(frames) * u128::from(time_base.denom.get()) + per_frame / 2) / per_frame;
    i64::try_from(ticks).unwrap_or(i64::MAX)
}

fn ticks_to_samples(ticks: i64, time_base: TimeBase, rate: u32) -> u64 {
    let seconds =
        ticks as f64 * f64::from(time_base.numer.get()) / f64::from(time_base.denom.get());
    (seconds * f64::from(rate)).round() as u64
}

/// The frames of audio missing between where a packet should start and where
/// it does, at `rate`, or 0 for a gap under 10 ms, which is container rounding.
/// `cap` limits it to what the file declares is left, so a corrupt timestamp
/// cannot demand hours of silence.
fn gap_samples(expected: i64, pts: i64, time_base: TimeBase, rate: u32, cap: Option<u64>) -> u64 {
    let ahead = pts.saturating_sub(expected);
    if ahead <= 0 {
        return 0;
    }
    let samples = ticks_to_samples(ahead, time_base, rate);
    if samples.saturating_mul(100) < u64::from(rate) {
        return 0;
    }
    cap.map_or(samples, |cap| samples.min(cap))
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;
    use proptest::test_runner::Config;

    fn samples_of(rate: u32) -> TimeBase {
        TimeBase::try_new(1, rate).unwrap_or_else(|| unreachable!())
    }

    /// Miri's isolation refuses proptest's on-disk failure file.
    fn config() -> Config {
        Config {
            cases: if cfg!(miri) { 4 } else { 256 },
            failure_persistence: None,
            ..Config::default()
        }
    }

    fn timeline(declared: Option<Declared>) -> Timeline {
        Timeline::new(Some(samples_of(1_000)), Some(1_000), declared)
    }

    /// The time base and rate pairs the readers here give: one tick a frame
    /// for a sample clock, Media Foundation's 1/10 000 000, and the 1/90 000
    /// of an MPEG transport stream. Each resolves to a sample or finer, which
    /// is what lets the clock be exact to the sample. A base coarser than a
    /// sample cannot say where one sample is, and neither can the clock,
    /// which is why no reader here gives one.
    const READER_BASES: [(u32, u32, u32); 12] = [
        (1, 8_000, 8_000),
        (1, 11_025, 11_025),
        (1, 16_000, 16_000),
        (1, 22_050, 22_050),
        (1, 44_100, 44_100),
        (1, 48_000, 48_000),
        (1, 96_000, 96_000),
        (1, 90_000, 44_100),
        (1, 90_000, 48_000),
        (1, 10_000_000, 22_050),
        (1, 10_000_000, 44_100),
        (1, 10_000_000, 48_000),
    ];

    fn audio(pts: i64, frames: u64) -> (Step, Vec<f32>) {
        (
            Step::Audio {
                pts,
                dur: frames,
                rate: 1_000,
            },
            vec![0.5; usize::try_from(frames).unwrap_or(0)],
        )
    }

    fn run(timeline: &mut Timeline, steps: Vec<(Step, Vec<f32>)>) -> Vec<f32> {
        let mut out = Vec::new();
        for (step, frames) in steps {
            timeline
                .take(step, &frames)
                .unwrap_or_else(|_| unreachable!());
            while timeline.drain(&mut out) {}
        }
        out
    }

    #[test]
    fn a_timestamp_jump_is_owed_back_as_silence_and_counted() {
        let mut line = timeline(None);
        let out = run(&mut line, vec![audio(0, 100), audio(300, 100)]);
        assert_eq!(out.len(), 400);
        assert!(out[100..300].iter().all(|sample| *sample == 0.0));
        assert_eq!(
            line.damage(),
            Some(Damage {
                count: 1,
                first_at: SamplePos::new(1_600)
            })
        );
    }

    #[test]
    fn a_lost_packet_leaves_its_time_to_the_next_good_one() {
        let mut line = timeline(None);
        let out = run(
            &mut line,
            vec![
                audio(0, 100),
                (Step::Lost, Vec::new()),
                (Step::Lost, Vec::new()),
                audio(300, 100),
            ],
        );
        assert_eq!(out.len(), 400);
        assert_eq!(line.damage().map(|damage| damage.count), Some(1));
    }

    #[test]
    fn owed_silence_is_given_out_in_pieces_and_never_dropped() {
        let mut line = timeline(None);
        line.take(audio(0, 10).0, &audio(0, 10).1)
            .unwrap_or_else(|_| unreachable!());
        let (step, frames) = audio(10 + 3_500, 10);
        line.take(step, &frames).unwrap_or_else(|_| unreachable!());
        line.take(Step::End, &[]).unwrap_or_else(|_| unreachable!());
        let mut pieces = Vec::new();
        let mut out = Vec::new();
        while line.drain(&mut out) {
            pieces.push(out.len());
        }
        assert_eq!(out.len(), 10 + 3_500 + 10);
        assert!(pieces.windows(2).all(|pair| pair[1] - pair[0] <= 1_000));
        assert!(line.ended());
        assert!(!line.drain(&mut out));
    }

    #[test]
    fn a_gap_never_exceeds_what_the_file_declares_is_left() {
        let declared = Declared {
            frames: 500,
            exact: Exactness::Exact { slack_ms: 20 },
        };
        let mut line = timeline(Some(declared));
        let out = run(&mut line, vec![audio(0, 100), audio(1_000_000, 100)]);
        assert_eq!(out.len(), 100 + 400 + 100);
    }

    #[test]
    fn a_stream_short_of_an_exact_length_is_cut() {
        let declared = Declared {
            frames: 1_000,
            exact: Exactness::Exact { slack_ms: 20 },
        };
        let mut line = timeline(Some(declared));
        run(&mut line, vec![audio(0, 500), (Step::End, Vec::new())]);
        assert!(line.damage().is_some());
    }

    #[test]
    fn a_stream_short_of_an_estimated_length_is_not_cut() {
        let declared = Declared {
            frames: 1_000,
            exact: Exactness::Estimated,
        };
        let mut line = timeline(Some(declared));
        run(&mut line, vec![audio(0, 500), (Step::End, Vec::new())]);
        assert_eq!(line.damage(), None);
    }

    #[test]
    fn a_stream_inside_the_shortfall_is_not_cut() {
        let declared = Declared {
            frames: 1_000,
            exact: Exactness::Exact { slack_ms: 20 },
        };
        let mut line = timeline(Some(declared));
        run(&mut line, vec![audio(0, 990), (Step::End, Vec::new())]);
        assert_eq!(line.damage(), None);
    }

    #[test]
    fn a_failure_before_any_audio_refuses_the_file() {
        let mut line = timeline(None);
        assert_eq!(
            line.take(Step::Failed(String::from("broken")), &[]),
            Err(String::from("broken"))
        );
    }

    #[test]
    fn a_failure_after_audio_keeps_it_and_counts_the_loss() {
        let mut line = timeline(None);
        let out = run(&mut line, vec![audio(0, 100)]);
        assert_eq!(out.len(), 100);
        assert_eq!(line.take(Step::Failed(String::from("broken")), &[]), Ok(()));
        assert!(line.ended());
        assert!(line.damage().is_some());
    }

    #[test]
    fn a_packet_at_another_rate_is_lost() {
        let mut line = timeline(None);
        let other = Step::Audio {
            pts: 100,
            dur: 100,
            rate: 2_000,
        };
        let out = run(&mut line, vec![audio(0, 100), (other, vec![0.5; 100])]);
        assert_eq!(out.len(), 100);
        assert!(line.damage().is_some());
    }

    #[test]
    fn a_resume_walks_the_clock_with_no_audio() {
        let mut line = timeline(None);
        let out = run(
            &mut line,
            vec![
                audio(0, 100),
                (Step::Resume { pts: 600 }, Vec::new()),
                audio(600, 100),
            ],
        );
        assert_eq!(out.len(), 700);
    }

    #[test]
    fn a_packet_with_a_length_advances_the_clock_by_that_length() {
        let base = samples_of(48_000);
        let mut clock = Clock::default();
        clock.decoded(0, 480, 999, Some(base), Some(48_000));
        assert_eq!(clock.gap(480, base, 48_000, None), 0);
        assert_eq!(clock.gap(960, base, 48_000, None), 480);
    }

    #[test]
    fn a_packet_without_a_length_advances_the_clock_by_its_frames() {
        let base = samples_of(48_000);
        let mut clock = Clock::default();
        clock.decoded(0, 0, 480, Some(base), Some(48_000));
        assert_eq!(clock.gap(480, base, 48_000, None), 0);
        assert_eq!(clock.gap(960, base, 48_000, None), 480);
    }

    #[test]
    fn one_lost_stretch_is_counted_once() {
        let base = samples_of(48_000);
        let mut clock = Clock::default();
        clock.decoded(0, 960, 960, Some(base), Some(48_000));
        assert!(clock.mark_lost());
        assert!(!clock.mark_lost());
        clock.decoded(3 * 960, 960, 960, Some(base), Some(48_000));
        assert!(clock.mark_lost());
    }

    #[test]
    fn a_media_foundation_gap_is_measured_in_hundred_nanoseconds() {
        let base = TimeBase::try_new(1, 10_000_000).unwrap_or_else(|| unreachable!());
        // 441 frames at 44.1 kHz is ten milliseconds, which is 100 000 units.
        assert_eq!(frames_to_ticks(441, base, 44_100), 100_000);
        // One frame is 226.757 units, which rounds to the nearest tick.
        assert_eq!(frames_to_ticks(1, base, 44_100), 227);
        let mut clock = Clock::default();
        clock.decoded(0, 0, 480, Some(base), Some(48_000));
        assert_eq!(clock.gap(100_000, base, 48_000, None), 0);
        assert_eq!(clock.gap(200_000, base, 48_000, None), 480);
    }

    proptest! {
        #![proptest_config(config())]

        #[test]
        fn the_clock_never_moves_backwards(
            pts in -1_000_000_i64..1_000_000,
            duration in 0_u64..100_000,
            frames in 0_u64..100_000,
            rate in 1_u32..=192_000,
        ) {
            let base = samples_of(rate);
            let end = next_start(pts, duration, frames, Some(base), Some(rate));
            prop_assert!(end >= pts);
        }

        #[test]
        fn a_packet_length_wins_over_its_frames(
            pts in -1_000_000_i64..1_000_000,
            duration in 1_u64..100_000,
            frames in 0_u64..100_000,
            rate in 1_u32..=192_000,
        ) {
            let base = samples_of(rate);
            let length = i64::try_from(duration).unwrap_or(i64::MAX);
            prop_assert_eq!(
                next_start(pts, duration, frames, Some(base), Some(rate)),
                pts + length
            );
        }

        #[test]
        fn frames_in_a_sample_time_base_are_ticks(
            pts in -1_000_000_i64..1_000_000,
            frames in 0_u64..1_000_000,
            rate in 1_u32..=192_000,
        ) {
            let base = samples_of(rate);
            let length = i64::try_from(frames).unwrap_or(i64::MAX);
            prop_assert_eq!(
                next_start(pts, 0, frames, Some(base), Some(rate)),
                pts + length
            );
        }

        #[test]
        fn a_clock_without_a_time_base_advances_by_nothing(
            pts in -1_000_000_i64..1_000_000,
            frames in 0_u64..1_000_000,
        ) {
            prop_assert_eq!(next_start(pts, 0, frames, None, None), pts);
        }

        #[test]
        fn a_stream_keeps_the_file_clock_whatever_it_loses(
            lengths in proptest::collection::vec(10_u64..200, 1..20),
            lost in proptest::collection::vec(any::<bool>(), 1..20),
        ) {
            // Packets of at least 10 ms laid end to end on the file's clock,
            // some of which fail to decode: the stream still ends exactly
            // where the last good one ends.
            let mut line = timeline(None);
            let mut out = Vec::new();
            let mut pts = 0_i64;
            let mut end_of_good = 0_u64;
            for (length, lose) in lengths.iter().zip(lost.iter().cycle()) {
                let frames = vec![0.5; usize::try_from(*length).unwrap_or(0)];
                let step = if *lose && pts > 0 {
                    Step::Lost
                } else {
                    end_of_good = u64::try_from(pts).unwrap_or(0) + length;
                    Step::Audio { pts, dur: *length, rate: 1_000 }
                };
                line.take(step, &frames).unwrap_or_else(|_| unreachable!());
                while line.drain(&mut out) {}
                pts += i64::try_from(*length).unwrap_or(0);
            }
            prop_assert_eq!(out.len() as u64, end_of_good);
        }
    }

    #[test]
    fn a_contiguous_packet_has_no_gap() {
        assert_eq!(gap_samples(960, 960, samples_of(48_000), 48_000, None), 0);
    }

    #[test]
    fn a_packet_that_starts_early_has_no_gap() {
        assert_eq!(gap_samples(960, 0, samples_of(48_000), 48_000, None), 0);
    }

    #[test]
    fn container_rounding_under_ten_ms_is_not_a_gap() {
        assert_eq!(gap_samples(0, 128, samples_of(48_000), 48_000, None), 0);
        let millis = TimeBase::try_new(1, 1000).unwrap_or_else(|| unreachable!());
        assert_eq!(gap_samples(20, 21, millis, 48_000, None), 0);
    }

    #[test]
    fn a_lost_stretch_becomes_its_length_in_samples_at_the_output_rate() {
        assert_eq!(
            gap_samples(1_000, 289_920 + 1_000, samples_of(48_000), 48_000, None),
            289_920
        );
        let millis = TimeBase::try_new(1, 1000).unwrap_or_else(|| unreachable!());
        assert_eq!(gap_samples(0, 6_040, millis, 16_000, None), 96_640);
    }

    /// A packet's length in ticks is its nearest whole tick, not the one
    /// below it: rounding down would leave the clock a fraction of a tick
    /// short at every packet, and over a long file that drift adds up.
    #[test]
    #[cfg_attr(miri, ignore = "a million conversions is too slow under Miri")]
    fn a_frame_length_is_rounded_to_the_nearest_tick() {
        for (numer, denom, rate) in READER_BASES {
            let base = TimeBase::try_new(numer, denom).unwrap_or_else(|| unreachable!());
            let per_frame = u128::from(numer) * u128::from(rate);
            for frames in (0_u64..4_000).chain((4_000..2_000_000).step_by(997)) {
                let ticks = u128::try_from(frames_to_ticks(frames, base, rate)).unwrap_or(0);
                let exact = u128::from(frames) * u128::from(denom);
                let rounded = ticks * per_frame;
                let error = rounded.max(exact) - rounded.min(exact);
                assert!(
                    error * 2 <= per_frame,
                    "{numer}/{denom} at {rate} Hz, {frames} frames came to {ticks} ticks"
                );
            }
        }
    }

    #[test]
    fn exactly_ten_ms_is_a_gap() {
        assert_eq!(gap_samples(0, 480, samples_of(48_000), 48_000, None), 480);
    }

    #[test]
    fn a_time_base_with_a_numerator_scales_the_gap() {
        let pairs = TimeBase::try_new(2, 96_000).unwrap_or_else(|| unreachable!());
        assert_eq!(gap_samples(0, 24_000, pairs, 48_000, None), 24_000);
    }

    /// The two conversions the clock runs, frames to ticks to move `next` on
    /// and ticks back to samples to pay a hole, have to invert each other.
    /// When they do not, every hole leaves the stream longer or shorter than
    /// the file by the difference, and every timestamp after it drifts.
    #[test]
    #[cfg_attr(miri, ignore = "a million conversions is too slow under Miri")]
    fn a_hole_is_owed_back_as_exactly_its_frames() {
        for (numer, denom, rate) in READER_BASES {
            let base = TimeBase::try_new(numer, denom).unwrap_or_else(|| unreachable!());
            let ticks = |frames: u64| {
                u64::try_from(frames_to_ticks(frames, base, rate)).unwrap_or(u64::MAX)
            };
            let length = ticks(480);
            for missing in (0_u64..2_000)
                .chain((2_000..40_000).step_by(97))
                .chain([1_000_000])
            {
                let mut line = Timeline::new(Some(base), Some(rate), None);
                let mut out = Vec::new();
                let first = Step::Audio {
                    pts: 0,
                    dur: length,
                    rate,
                };
                // The second packet starts where the first one ends, plus a
                // hole of `missing` frames that no packet covered.
                let second = Step::Audio {
                    pts: i64::try_from(length.saturating_add(ticks(missing))).unwrap_or(i64::MAX),
                    dur: length,
                    rate,
                };
                for (step, frames) in [(first, 480_usize), (second, 480)] {
                    line.take(step, &vec![0.5; frames])
                        .unwrap_or_else(|_| unreachable!());
                    while line.drain(&mut out) {}
                }
                // Under ten milliseconds the gap is container rounding, so it
                // owes nothing; above it, the hole and nothing else.
                let owed = if missing * 100 < u64::from(rate) {
                    0
                } else {
                    missing
                };
                assert_eq!(
                    out.len() as u64,
                    480 + owed + 480,
                    "{numer}/{denom} at {rate} Hz, {missing} frames missing"
                );
            }
        }
    }
}

#[cfg(kani)]
mod verification {
    //! What Kani proves about the clock, for every input it can reach.
    //!
    //! Every harness here stays on the integer path. Two conversions are
    //! replaced with an arbitrary result of the kind they return, so a proof
    //! never turns on `f64`, and never asks the solver to divide by a value
    //! it cannot fold to a constant:
    //!
    //! - `ticks_to_samples` runs on `f64`. The two harnesses that reach it
    //!   prove what the integer policy does with whatever a tick count
    //!   converts to.
    //! - `frames_to_ticks` divides by the time base's ticks per frame, which
    //!   is only constant once a caller picks one. The backward-step harness
    //!   therefore takes the step for any non-negative tick count, and
    //!   `a_frame_length_rounds_to_the_nearest_tick` is the one harness that
    //!   runs the real division.
    //!
    //! `a_hole_is_owed_back_as_exactly_its_frames` in the tests below covers
    //! what these two leave open: that the conversions agree.

    use super::*;

    /// The time base a reader gives for the pair named here. Both numbers
    /// are nonzero literals, so the fallback of one tick a second is never
    /// taken; if it were, an assertion below would fail rather than pass.
    fn base(numer: u32, denom: u32) -> TimeBase {
        TimeBase::try_new(numer, denom).unwrap_or_default()
    }

    /// Six years of 192 kHz audio, near 3.6e13 frames. The coarsest base here
    /// is 10 MHz, so a file this long still keeps its tick count under
    /// `i64::MAX`, where `frames_to_ticks` saturates.
    const LONGEST: u64 = 192_000 * 60 * 60 * 24 * 365 * 6;

    /// Stands in for the frame-to-tick conversion: any tick count it can
    /// return, which is never negative.
    fn any_length(_frames: u64, _base: TimeBase, _rate: u32) -> i64 {
        i64::try_from(kani::any::<u64>()).unwrap_or(i64::MAX)
    }

    /// Stands in for the tick-to-sample conversion, the one that runs on
    /// `f64`.
    fn any_samples(_ticks: i64, _base: TimeBase, _rate: u32) -> u64 {
        kani::any()
    }

    #[kani::proof]
    #[kani::stub(frames_to_ticks, any_length)]
    fn the_clock_never_moves_backwards() {
        let pts: i64 = kani::any();
        let duration: u64 = kani::any();
        let frames: u64 = kani::any();
        // Media Foundation's 10 MHz base.
        let ten_mhz = Some(base(1, 10_000_000));
        assert!(next_start(pts, duration, frames, ten_mhz, Some(48_000)) >= pts);
        // A stream whose reader gave no base and no rate.
        assert!(next_start(pts, duration, frames, None, None) >= pts);
    }

    #[kani::proof]
    fn the_clock_follows_the_length_the_container_states() {
        let pts: i64 = kani::any();
        let duration: u64 = kani::any();
        let frames: u64 = kani::any();
        // A length a packet can state, which is one that fits an `i64`.
        kani::assume(duration > 0);
        kani::assume(duration <= i64::MAX as u64);
        let length = i64::try_from(duration).unwrap_or(0);
        let advanced = next_start(pts, duration, frames, Some(base(1, 90_000)), Some(44_100));
        assert!(advanced == pts.saturating_add(length));
    }

    #[kani::proof]
    fn a_frame_length_rounds_to_the_nearest_tick() {
        let frames: u64 = kani::any();
        kani::assume(frames <= LONGEST);
        // 44.1 kHz in a 1/90 000 base: 2.04 ticks a frame.
        nearest_tick(frames, (1, 90_000), 44_100);
        // 48 kHz in a 1/10 000 000 base: 208.33 ticks a frame.
        nearest_tick(frames, (1, 10_000_000), 48_000);
        // A single-sample tick, the coarsest base here: one a frame.
        nearest_tick(frames, (1, 48_000), 48_000);
    }

    /// Asserts that a length of `frames` lands within half a tick of its
    /// exact time, which is what keeps a long file from drifting.
    fn nearest_tick(frames: u64, (numer, denom): (u32, u32), rate: u32) {
        let ticks = frames_to_ticks(frames, base(numer, denom), rate);
        let ticks = u128::try_from(ticks).unwrap_or(u128::MAX);
        let per_frame = u128::from(numer) * u128::from(rate);
        let exact = u128::from(frames) * u128::from(denom);
        let rounded = ticks * per_frame;
        let error = rounded.max(exact) - rounded.min(exact);
        assert!(error * 2 <= per_frame);
    }

    #[kani::proof]
    #[kani::stub(ticks_to_samples, any_samples)]
    fn silence_never_exceeds_what_the_file_declares_is_left() {
        let expected: i64 = kani::any();
        let pts: i64 = kani::any();
        let cap: u64 = kani::any();
        let owed = gap_samples(expected, pts, base(1, 48_000), 48_000, Some(cap));
        assert!(owed <= cap);
    }

    #[kani::proof]
    #[kani::stub(ticks_to_samples, any_samples)]
    fn a_jump_the_container_rounded_away_owes_no_silence() {
        let expected: i64 = kani::any();
        let pts: i64 = kani::any();
        let owed = gap_samples(expected, pts, base(1, 48_000), 48_000, None);
        // Either nothing, or at least ten milliseconds of it: silence for a
        // few ticks of container rounding would slow the file down packet by
        // packet, and every timestamp after it would come late.
        assert!(owed == 0 || owed >= 48_000 / 100);
    }

    #[kani::proof]
    fn a_lost_stretch_is_counted_once_however_many_packets_it_swallows() {
        // Up to six packets, each good or lost, in every order there is.
        let lost: u8 = kani::any();
        let time_base = base(1, 48_000);
        let mut clock = Clock::default();
        let mut counted = 0_u32;
        let mut stretches = 0_u32;
        let mut previous_lost = false;
        for index in 0_u32..6 {
            let lose = lost & (1 << index) != 0;
            if lose {
                if clock.mark_lost() {
                    counted += 1;
                }
                if !previous_lost {
                    stretches += 1;
                }
            } else {
                clock.decoded(
                    i64::from(index) * 960,
                    960,
                    960,
                    Some(time_base),
                    Some(48_000),
                );
            }
            previous_lost = lose;
        }
        assert!(counted == stretches);
    }
}
