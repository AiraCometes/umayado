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

    #[test]
    fn exactly_ten_ms_is_a_gap() {
        assert_eq!(gap_samples(0, 480, samples_of(48_000), 48_000, None), 480);
    }

    #[test]
    fn a_time_base_with_a_numerator_scales_the_gap() {
        let pairs = TimeBase::try_new(2, 96_000).unwrap_or_else(|| unreachable!());
        assert_eq!(gap_samples(0, 24_000, pairs, 48_000, None), 24_000);
    }
}
