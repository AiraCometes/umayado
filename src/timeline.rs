use std::num::{NonZeroU32, NonZeroU64};

use symphonia::core::units::TimeBase;

use crate::core::{RATE, SamplePos, WINDOW_LIMIT};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Step {
    Audio {
        pts: i64,
        /// How long the packet runs, in the track's time base. `None` when the
        /// container states no length, or the priming took all of it.
        dur: Option<NonZeroU64>,
        rate: u32,
    },
    #[cfg_attr(
        all(not(windows), not(test)),
        expect(dead_code, reason = "only Media Foundation marks a resume")
    )]
    Resume {
        pts: i64,
    },
    Lost,
    Skip,
    End,
    Truncated,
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Declared {
    pub(crate) frames: u64,
    pub(crate) exact: Exactness,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Exactness {
    Exact { slack_ms: u32 },
    Estimated,
}

/// Where the file says its audio content begins.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Origin {
    /// The container tick the track's first sample sits at, which is where a
    /// lost first packet owes its time from.
    pub(crate) at: i64,
    /// Frames of silence the file declares before that sample, which an MP4
    /// edit list's empty edits play. The output pays them first, and they are
    /// not damage.
    pub(crate) silence: u64,
}

#[derive(Debug)]
pub(crate) struct Timeline {
    time_base: Option<TimeBase>,
    rate: Option<NonZeroU32>,
    declared: Option<Declared>,
    origin: Origin,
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
        origin: Origin,
    ) -> Self {
        Self {
            time_base,
            rate: rate.and_then(NonZeroU32::new),
            declared,
            origin,
            clock: Clock::default(),
            damage: None,
            produced: 0,
            silence_owed: origin.silence,
            held: Vec::new(),
            ended: false,
        }
    }

    pub(crate) fn rate(&self) -> Option<u32> {
        self.rate.map(NonZeroU32::get)
    }

    pub(crate) fn damage(&self) -> Option<Damage> {
        self.damage
    }

    pub(crate) fn ended(&self) -> bool {
        self.ended
    }

    pub(crate) fn take(&mut self, step: Step, frames: &[f32]) -> Result<(), String> {
        match step {
            Step::Audio { pts, dur, rate } => self.audio(pts, dur, rate, frames),
            Step::Resume { pts } => self.arrive(pts, None, &[]),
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

    pub(crate) fn drain(&mut self, out: &mut Vec<f32>) -> bool {
        if self.silence_owed > 0 {
            let piece = self
                .silence_owed
                .min(u64::from(self.rate.map_or(1, NonZeroU32::get)));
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

    fn audio(&mut self, pts: i64, dur: Option<NonZeroU64>, rate: u32, frames: &[f32]) {
        let Some(rate) = NonZeroU32::new(rate) else {
            self.note_lost();
            return;
        };
        if self.rate.is_some_and(|known| known != rate) {
            self.note_lost();
            return;
        }
        self.rate = Some(rate);
        if frames.is_empty() {
            return;
        }
        self.arrive(pts, dur, frames);
    }

    fn arrive(&mut self, pts: i64, dur: Option<NonZeroU64>, frames: &[f32]) {
        // The first packet that arrives starts the clock. When packets before
        // it failed to decode, the only place their audio can begin is where
        // the file says its audio starts.
        if self.clock.next.is_none() && self.clock.lost {
            self.clock.next = Some(self.origin.at);
        }
        let hole = self.gap(pts);
        if hole.silence > 0 || hole.corrupt {
            self.note_lost();
            self.silence_owed += hole.silence;
        }
        self.clock
            .decoded(pts, dur, frames.len() as u64, self.time_base, self.rate);
        self.held.extend_from_slice(frames);
    }

    fn note_lost(&mut self) {
        if !self.clock.starts_lost_stretch() {
            return;
        }
        let at = SamplePos::from_frames(self.produced, self.rate.map_or(1, NonZeroU32::get));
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

    /// How many of the frames the file declares are still to come. The
    /// declared silence sits on the output's clock but not on the file's, so
    /// it is not counted against the declared length.
    fn left(&self) -> Option<u64> {
        let given = (self.produced + self.silence_owed + self.held.len() as u64)
            .saturating_sub(self.origin.silence);
        self.declared
            .map(|declared| declared.frames.saturating_sub(given))
    }

    /// The room the file gives a hole: what an exact length has left of it,
    /// and a guess for a file that states no exact length.
    fn room(&self) -> Room {
        match self.declared {
            Some(Declared {
                exact: Exactness::Exact { .. },
                ..
            }) => Room::Exact(self.left().unwrap_or(0)),
            _ => Room::Guessed,
        }
    }

    fn gap(&self, pts: i64) -> Hole {
        match (self.time_base, self.rate) {
            (Some(time_base), Some(rate)) => self.clock.gap(pts, time_base, rate, self.room()),
            _ => Hole::default(),
        }
    }

    fn cut_short(&self) -> bool {
        match (self.declared, self.rate) {
            (
                Some(Declared {
                    frames,
                    exact: Exactness::Exact { slack_ms },
                }),
                Some(rate),
            ) => {
                let given = (self.produced + self.silence_owed + self.held.len() as u64)
                    .saturating_sub(self.origin.silence);
                let slack = u64::from(slack_ms) * u64::from(rate.get()) / MILLIS_PER_SECOND;
                given < frames.saturating_sub(slack)
            }
            _ => false,
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct Clock {
    next: Option<i64>,
    lost: bool,
}

impl Clock {
    fn gap(&self, pts: i64, time_base: TimeBase, rate: NonZeroU32, room: Room) -> Hole {
        let loss = if self.lost {
            Loss::Known
        } else {
            Loss::Unknown
        };
        match self.next {
            Some(expected) => gap_samples(expected, pts, time_base, rate, room, loss),
            None => Hole::default(),
        }
    }

    fn starts_lost_stretch(&mut self) -> bool {
        let first = !self.lost;
        self.lost = true;
        first
    }

    fn decoded(
        &mut self,
        pts: i64,
        duration: Option<NonZeroU64>,
        frames: u64,
        time_base: Option<TimeBase>,
        rate: Option<NonZeroU32>,
    ) {
        self.next = Some(next_start(pts, duration, frames, time_base, rate));
        self.lost = false;
    }
}

fn next_start(
    pts: i64,
    duration: Option<NonZeroU64>,
    frames: u64,
    time_base: Option<TimeBase>,
    rate: Option<NonZeroU32>,
) -> i64 {
    let length = match duration.and_then(|duration| i64::try_from(duration.get()).ok()) {
        Some(stated) => stated,
        None => match (time_base, rate) {
            (Some(time_base), Some(rate)) => frames_to_ticks(frames, time_base, rate),
            _ => 0,
        },
    };
    pts.saturating_add(length)
}

pub(crate) fn frames_to_ticks(frames: u64, time_base: TimeBase, rate: NonZeroU32) -> i64 {
    let per_frame = u128::from(time_base.numer.get()) * u128::from(rate.get());
    let ticks =
        (u128::from(frames) * u128::from(time_base.denom.get()) + per_frame / 2) / per_frame;
    i64::try_from(ticks).unwrap_or(i64::MAX)
}

fn ticks_to_samples(ticks: i64, time_base: TimeBase, rate: u32) -> u64 {
    let seconds =
        ticks as f64 * f64::from(time_base.numer.get()) / f64::from(time_base.denom.get());
    (seconds * f64::from(rate)).round() as u64
}

/// A jump shorter than this many milliseconds is the container rounding its
/// timestamps, not audio that went missing.
const ROUNDING_MS: u64 = 10;

/// Milliseconds in a second, the unit [`ROUNDING_MS`] is in.
const MILLIS_PER_SECOND: u64 = 1_000;

/// Whether a jump of `samples` at `rate` is short enough to be the container
/// rounding it away.
fn is_container_rounding(samples: u64, rate: u32) -> bool {
    samples.saturating_mul(MILLIS_PER_SECOND) < u64::from(rate) * ROUNDING_MS
}

/// Whether a packet at a hole failed to decode, which tells audio the file
/// holds and lost from a jump the container rounded its timestamps into.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Loss {
    Known,
    Unknown,
}

/// The silence a hole of `samples` is owed, and whether the hole is too long
/// to be anything but a corrupt timestamp.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Hole {
    /// The samples of silence to pay.
    silence: u64,
    /// The hole is longer than the output can hold, so the clock starts again
    /// at the packet and nothing is paid.
    corrupt: bool,
}

/// What the file says is left of it, which caps the silence a hole is paid.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Room {
    /// The file states its length exactly, so no hole runs past what is left
    /// of it.
    Exact(u64),
    /// The file states no length, or only a guess it may fall short of, so no
    /// hole can be measured against it.
    Guessed,
}

/// The longest hole the output's window can hold, in samples at `rate`.
fn longest_hole(rate: u32) -> u64 {
    WINDOW_LIMIT.saturating_mul(u64::from(rate)) / u64::from(RATE)
}

/// The silence a hole of `samples` is owed: all of it when the packet there
/// failed to decode, none of a jump the container is only rounding, and never
/// more than its room holds.
///
/// Only an exact length is room enough to cap a hole with. A guessed one may
/// be short, and an estimate of nothing would otherwise erase a loss the
/// decoder reported; so a guessed file pays the hole up to the window, and a
/// hole longer than the window is a corrupt timestamp that pays nothing.
fn owed_silence(samples: u64, rate: u32, loss: Loss, room: Room) -> Hole {
    let rounded = loss == Loss::Unknown && is_container_rounding(samples, rate);
    match room {
        Room::Exact(left) => Hole {
            silence: if rounded { 0 } else { samples.min(left) },
            corrupt: false,
        },
        Room::Guessed if rounded => Hole::default(),
        Room::Guessed => {
            let longest = longest_hole(rate);
            if samples > longest {
                Hole {
                    silence: 0,
                    corrupt: true,
                }
            } else {
                Hole {
                    silence: samples,
                    corrupt: false,
                }
            }
        }
    }
}

fn gap_samples(
    expected: i64,
    pts: i64,
    time_base: TimeBase,
    rate: NonZeroU32,
    room: Room,
    loss: Loss,
) -> Hole {
    let ahead = pts.saturating_sub(expected);
    if ahead <= 0 {
        return Hole::default();
    }
    let samples = ticks_to_samples(ahead, time_base, rate.get());
    owed_silence(samples, rate.get(), loss, room)
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;
    use proptest::test_runner::Config;

    fn samples_of(rate: u32) -> TimeBase {
        TimeBase::try_new(1, rate).unwrap_or_else(|| unreachable!())
    }

    /// The rate named here, as the clock takes it.
    fn rate(at: u32) -> NonZeroU32 {
        NonZeroU32::new(at).unwrap_or_else(|| unreachable!())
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
        Timeline::new(
            Some(samples_of(1_000)),
            Some(1_000),
            declared,
            Origin::default(),
        )
    }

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
                dur: NonZeroU64::new(frames),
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

    /// The silence a hole is owed in a file that states no exact length.
    fn owed(expected: i64, pts: i64, time_base: TimeBase, rate: NonZeroU32, loss: Loss) -> u64 {
        gap_samples(expected, pts, time_base, rate, Room::Guessed, loss).silence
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
    fn a_lost_first_packet_is_paid_back_from_where_the_track_starts() {
        let mut line = timeline(None);
        let out = run(&mut line, vec![(Step::Lost, Vec::new()), audio(640, 100)]);
        assert_eq!(out.len(), 640 + 100);
        assert_eq!(line.damage().map(|damage| damage.count), Some(1));
    }

    #[test]
    fn a_declared_silence_is_paid_before_the_audio_and_is_not_damage() {
        let mut line = Timeline::new(
            Some(samples_of(1_000)),
            Some(1_000),
            None,
            Origin {
                at: 0,
                silence: 500,
            },
        );
        let out = run(&mut line, vec![audio(0, 100)]);
        assert_eq!(out.len(), 500 + 100);
        assert!(out[..500].iter().all(|sample| *sample == 0.0));
        assert_eq!(line.damage(), None);
    }

    #[test]
    fn a_declared_silence_is_not_part_of_the_audio_the_file_declares() {
        let declared = Declared {
            frames: 1_000,
            exact: Exactness::Exact { slack_ms: 20 },
        };
        let mut line = Timeline::new(
            Some(samples_of(1_000)),
            Some(1_000),
            Some(declared),
            Origin {
                at: 0,
                silence: 2_000,
            },
        );
        let out = run(&mut line, vec![audio(0, 500), (Step::End, Vec::new())]);
        assert_eq!(out.len(), 2_000 + 500);
        assert!(line.damage().is_some());
    }

    #[test]
    fn a_declared_silence_is_not_silence_owed_for_a_hole() {
        let declared = Declared {
            frames: 1_000,
            // Exact, so the length is what caps the hole: a guessed one is
            // answerable for nothing.
            exact: Exactness::Exact { slack_ms: 20 },
        };
        let mut line = Timeline::new(
            Some(samples_of(1_000)),
            Some(1_000),
            Some(declared),
            Origin {
                at: 0,
                silence: 100,
            },
        );
        let out = run(&mut line, vec![audio(0, 100), audio(10_000, 100)]);
        // Nine hundred frames of the declared thousand are left to cap the
        // hole with; the hundred of silence are not part of that thousand.
        assert_eq!(out.len(), 100 + 100 + 900 + 100);
    }

    #[test]
    fn a_lost_first_packet_is_paid_from_the_tick_the_audio_starts_at() {
        let mut line = Timeline::new(
            Some(samples_of(1_000)),
            Some(1_000),
            None,
            Origin {
                at: 300,
                silence: 0,
            },
        );
        let out = run(&mut line, vec![(Step::Lost, Vec::new()), audio(600, 100)]);
        assert_eq!(out.len(), 300 + 100);
        assert_eq!(
            line.damage().map(|damage| damage.first_at),
            Some(SamplePos::new(0))
        );
    }

    #[test]
    fn a_first_packet_that_starts_late_is_where_the_audio_starts() {
        // Audio that begins a second into a file owes nothing before it; no
        // packet of it went missing.
        let mut line = timeline(None);
        let out = run(&mut line, vec![audio(1_000, 100)]);
        assert_eq!(out.len(), 100);
        assert_eq!(line.damage(), None);
    }

    #[test]
    fn a_lost_packet_under_ten_ms_is_still_paid_back() {
        let mut line = timeline(None);
        let out = run(
            &mut line,
            vec![audio(0, 100), (Step::Lost, Vec::new()), audio(108, 100)],
        );
        assert_eq!(out.len(), 100 + 8 + 100);
        assert_eq!(line.damage().map(|damage| damage.count), Some(1));
    }

    #[test]
    fn a_jump_with_no_loss_under_ten_ms_is_still_rounded_away() {
        let mut line = timeline(None);
        let out = run(&mut line, vec![audio(0, 100), audio(108, 100)]);
        assert_eq!(out.len(), 100 + 100);
        assert_eq!(line.damage(), None);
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
    fn a_known_loss_is_paid_even_when_the_length_left_is_an_estimate_of_zero() {
        // A file that only estimates its own length says nothing about whether
        // a packet went missing, so an estimate of nothing left must not erase
        // the eight milliseconds the decoder reported.
        let declared = Declared {
            frames: 0,
            exact: Exactness::Estimated,
        };
        let mut line = timeline(Some(declared));
        let out = run(
            &mut line,
            vec![audio(0, 100), (Step::Lost, Vec::new()), audio(108, 100)],
        );
        assert_eq!(out.len(), 100 + 8 + 100);
        assert_eq!(line.damage().map(|damage| damage.count), Some(1));
    }

    #[test]
    fn a_hole_is_paid_up_to_the_window_and_no_further() {
        // The output's window holds 60 s of 16 kHz audio, which is 60 000
        // samples at this test's 1 kHz rate.
        let mut line = timeline(None);
        let out = run(&mut line, vec![audio(0, 100), audio(60_100, 100)]);
        assert_eq!(out.len(), 100 + 60_000 + 100);
        assert_eq!(line.damage().map(|damage| damage.count), Some(1));

        // A jump longer than that is a corrupt timestamp: it is counted, it
        // pays nothing, and the packet after it keeps its own time.
        let mut line = timeline(None);
        let out = run(&mut line, vec![audio(0, 100), audio(60_101, 100)]);
        assert_eq!(out.len(), 100 + 100);
        assert_eq!(line.damage().map(|damage| damage.count), Some(1));
        let out = run(&mut line, vec![audio(60_201, 100)]);
        assert_eq!(out.len(), 100);
    }

    #[test]
    fn a_corrupt_timestamp_resyncs_onto_the_packets_after_it() {
        // A length the file only guesses, so no hole is capped by it and a hole
        // longer than the window is a corrupt timestamp.
        let declared = Declared {
            frames: 10_000,
            exact: Exactness::Estimated,
        };
        let mut line = timeline(Some(declared));
        let mut steps = vec![audio(0, 100)];
        // 60.1 s is past the 60 s the window holds, so it is counted, it pays
        // no silence, and the clock starts again on the packet that carries it.
        let mut at = 60_101;
        steps.push(audio(at, 100));
        for _ in 0..4 {
            at += 100;
            steps.push(audio(at, 100));
        }
        let out = run(&mut line, steps);
        // The six packets' own audio and nothing else: the jump paid no
        // silence, and every packet after it followed the one before with no
        // gap of its own.
        assert_eq!(out.len(), 6 * 100);
        assert!(out[100..].iter().all(|sample| *sample == 0.5));
        assert_eq!(
            line.damage(),
            Some(Damage {
                count: 1,
                first_at: SamplePos::new(1_600),
            })
        );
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
            dur: NonZeroU64::new(100),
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
        clock.decoded(0, NonZeroU64::new(480), 999, Some(base), Some(rate(48_000)));
        assert_eq!(clock.gap(480, base, rate(48_000), Room::Guessed).silence, 0);
        assert_eq!(
            clock.gap(960, base, rate(48_000), Room::Guessed).silence,
            480
        );
    }

    #[test]
    fn a_packet_without_a_length_advances_the_clock_by_its_frames() {
        let base = samples_of(48_000);
        let mut clock = Clock::default();
        clock.decoded(0, None, 480, Some(base), Some(rate(48_000)));
        assert_eq!(clock.gap(480, base, rate(48_000), Room::Guessed).silence, 0);
        assert_eq!(
            clock.gap(960, base, rate(48_000), Room::Guessed).silence,
            480
        );
    }

    #[test]
    fn one_lost_stretch_is_counted_once() {
        let base = samples_of(48_000);
        let mut clock = Clock::default();
        clock.decoded(0, NonZeroU64::new(960), 960, Some(base), Some(rate(48_000)));
        assert!(clock.starts_lost_stretch());
        assert!(!clock.starts_lost_stretch());
        clock.decoded(
            3 * 960,
            NonZeroU64::new(960),
            960,
            Some(base),
            Some(rate(48_000)),
        );
        assert!(clock.starts_lost_stretch());
    }

    #[test]
    fn a_media_foundation_gap_is_measured_in_hundred_nanoseconds() {
        let base = TimeBase::try_new(1, 10_000_000).unwrap_or_else(|| unreachable!());
        assert_eq!(frames_to_ticks(441, base, rate(44_100)), 100_000);
        assert_eq!(frames_to_ticks(1, base, rate(44_100)), 227);
        let mut clock = Clock::default();
        clock.decoded(0, None, 480, Some(base), Some(rate(48_000)));
        assert_eq!(
            clock
                .gap(100_000, base, rate(48_000), Room::Guessed)
                .silence,
            0
        );
        assert_eq!(
            clock
                .gap(200_000, base, rate(48_000), Room::Guessed)
                .silence,
            480
        );
    }

    proptest! {
        #![proptest_config(config())]

        #[test]
        fn the_clock_never_moves_backwards(
            pts in -1_000_000_i64..1_000_000,
            duration in 0_u64..100_000,
            frames in 0_u64..100_000,
            hz in 1_u32..=192_000,
        ) {
            let base = samples_of(hz);
            let end = next_start(pts, NonZeroU64::new(duration), frames, Some(base), Some(rate(hz)));
            prop_assert!(end >= pts);
        }

        #[test]
        fn a_packet_length_wins_over_its_frames(
            pts in -1_000_000_i64..1_000_000,
            duration in 1_u64..100_000,
            frames in 0_u64..100_000,
            hz in 1_u32..=192_000,
        ) {
            let base = samples_of(hz);
            let length = i64::try_from(duration).unwrap_or(i64::MAX);
            prop_assert_eq!(
                next_start(pts, NonZeroU64::new(duration), frames, Some(base), Some(rate(hz))),
                pts + length
            );
        }

        #[test]
        fn frames_in_a_sample_time_base_are_ticks(
            pts in -1_000_000_i64..1_000_000,
            frames in 0_u64..1_000_000,
            hz in 1_u32..=192_000,
        ) {
            let base = samples_of(hz);
            let length = i64::try_from(frames).unwrap_or(i64::MAX);
            prop_assert_eq!(
                next_start(pts, None, frames, Some(base), Some(rate(hz))),
                pts + length
            );
        }

        #[test]
        fn a_clock_without_a_time_base_advances_by_nothing(
            pts in -1_000_000_i64..1_000_000,
            frames in 0_u64..1_000_000,
        ) {
            prop_assert_eq!(next_start(pts, None, frames, None, None), pts);
        }

        #[test]
        fn a_stream_keeps_the_file_clock_whatever_it_loses(
            lengths in proptest::collection::vec(10_u64..200, 1..20),
            lost in proptest::collection::vec(any::<bool>(), 1..20),
        ) {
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
                    Step::Audio { pts, dur: NonZeroU64::new(*length), rate: 1_000 }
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
        assert_eq!(
            owed(960, 960, samples_of(48_000), rate(48_000), Loss::Unknown),
            0
        );
    }

    #[test]
    fn a_packet_that_starts_early_has_no_gap() {
        assert_eq!(
            owed(960, 0, samples_of(48_000), rate(48_000), Loss::Unknown),
            0
        );
    }

    #[test]
    fn container_rounding_under_ten_ms_is_not_a_gap() {
        assert_eq!(
            owed(0, 128, samples_of(48_000), rate(48_000), Loss::Unknown),
            0
        );
        let millis = TimeBase::try_new(1, 1000).unwrap_or_else(|| unreachable!());
        assert_eq!(owed(20, 21, millis, rate(48_000), Loss::Unknown), 0);
    }

    #[test]
    fn a_lost_stretch_becomes_its_length_in_samples_at_the_output_rate() {
        assert_eq!(
            owed(
                1_000,
                289_920 + 1_000,
                samples_of(48_000),
                rate(48_000),
                Loss::Unknown
            ),
            289_920
        );
        let millis = TimeBase::try_new(1, 1000).unwrap_or_else(|| unreachable!());
        assert_eq!(owed(0, 6_040, millis, rate(16_000), Loss::Unknown), 96_640);
    }

    #[test]
    #[cfg_attr(miri, ignore = "a million conversions is too slow under Miri")]
    fn a_frame_length_is_rounded_to_the_nearest_tick() {
        for (numer, denom, hz) in READER_BASES {
            let base = TimeBase::try_new(numer, denom).unwrap_or_else(|| unreachable!());
            let per_frame = u128::from(numer) * u128::from(hz);
            for frames in (0_u64..4_000).chain((4_000..2_000_000).step_by(997)) {
                let ticks = u128::try_from(frames_to_ticks(frames, base, rate(hz))).unwrap_or(0);
                let exact = u128::from(frames) * u128::from(denom);
                let rounded = ticks * per_frame;
                let error = rounded.max(exact) - rounded.min(exact);
                assert!(
                    error * 2 <= per_frame,
                    "{numer}/{denom} at {hz} Hz, {frames} frames came to {ticks} ticks"
                );
            }
        }
    }

    #[test]
    fn exactly_ten_ms_is_a_gap() {
        assert_eq!(
            owed(0, 480, samples_of(48_000), rate(48_000), Loss::Unknown),
            480
        );
    }

    #[test]
    fn a_time_base_with_a_numerator_scales_the_gap() {
        let pairs = TimeBase::try_new(2, 96_000).unwrap_or_else(|| unreachable!());
        assert_eq!(owed(0, 24_000, pairs, rate(48_000), Loss::Unknown), 24_000);
    }

    #[test]
    #[cfg_attr(miri, ignore = "a million conversions is too slow under Miri")]
    fn a_hole_is_owed_back_as_exactly_its_frames() {
        for (numer, denom, hz) in READER_BASES {
            let base = TimeBase::try_new(numer, denom).unwrap_or_else(|| unreachable!());
            let ticks = |frames: u64| {
                u64::try_from(frames_to_ticks(frames, base, rate(hz))).unwrap_or(u64::MAX)
            };
            let length = ticks(480);
            // A length the file states exactly, and long enough that no hole
            // runs past it, so this test measures the conversion alone.
            let declared = Declared {
                frames: 1 << 40,
                exact: Exactness::Exact { slack_ms: 20 },
            };
            for missing in (0_u64..2_000)
                .chain((2_000..40_000).step_by(97))
                .chain([1_000_000])
            {
                let mut line =
                    Timeline::new(Some(base), Some(hz), Some(declared), Origin::default());
                let mut out = Vec::new();
                let first = Step::Audio {
                    pts: 0,
                    dur: NonZeroU64::new(length),
                    rate: hz,
                };
                let second = Step::Audio {
                    pts: i64::try_from(length.saturating_add(ticks(missing))).unwrap_or(i64::MAX),
                    dur: NonZeroU64::new(length),
                    rate: hz,
                };
                for (step, frames) in [(first, 480_usize), (second, 480)] {
                    line.take(step, &vec![0.5; frames])
                        .unwrap_or_else(|_| unreachable!());
                    while line.drain(&mut out) {}
                }
                let expected = if is_container_rounding(missing, hz) {
                    0
                } else {
                    missing
                };
                assert_eq!(
                    out.len() as u64,
                    480 + expected + 480,
                    "{numer}/{denom} at {hz} Hz, {missing} frames missing"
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

    /// The rate a reader gives for the number named here, which is a nonzero
    /// literal at every call.
    fn rate(at: u32) -> NonZeroU32 {
        NonZeroU32::new(at).unwrap_or(NonZeroU32::MIN)
    }

    /// Stands in for the frame-to-tick conversion: any tick count it can
    /// return, which is never negative.
    fn any_length(_frames: u64, _base: TimeBase, _rate: NonZeroU32) -> i64 {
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
        let duration = NonZeroU64::new(kani::any());
        let frames: u64 = kani::any();
        // Media Foundation's 10 MHz base.
        let ten_mhz = Some(base(1, 10_000_000));
        assert!(next_start(pts, duration, frames, ten_mhz, Some(rate(48_000))) >= pts);
        // A stream whose reader gave no base and no rate.
        assert!(next_start(pts, duration, frames, None, None) >= pts);
    }

    #[kani::proof]
    fn the_clock_follows_the_length_the_container_states() {
        let pts: i64 = kani::any();
        let stated: u64 = kani::any();
        let frames: u64 = kani::any();
        // A length a packet can state, which is one that fits an `i64`.
        kani::assume(stated > 0);
        kani::assume(stated <= i64::MAX as u64);
        let length = i64::try_from(stated).unwrap_or(0);
        let duration = NonZeroU64::new(stated);
        let advanced = next_start(
            pts,
            duration,
            frames,
            Some(base(1, 90_000)),
            Some(rate(44_100)),
        );
        assert!(advanced == pts.saturating_add(length));
    }

    /// The most frames the rounding harnesses take. The rounding divides a
    /// 128-bit product, which the solver could not finish in 25 minutes for
    /// lengths up to six years of 192 kHz audio; longer lengths are left to the unit test
    /// `a_frame_length_is_rounded_to_the_nearest_tick`.
    const ROUNDING_FRAMES: u64 = 1 << 20;

    fn any_rounding_frames() -> u64 {
        let frames: u64 = kani::any();
        kani::assume(frames <= ROUNDING_FRAMES);
        frames
    }

    #[kani::proof]
    fn a_frame_length_rounds_to_the_nearest_tick_at_90_khz() {
        // 44.1 kHz in a 1/90 000 base: 2.04 ticks a frame.
        nearest_tick(any_rounding_frames(), (1, 90_000), 44_100);
    }

    #[kani::proof]
    fn a_frame_length_rounds_to_the_nearest_tick_at_10_mhz() {
        // 48 kHz in a 1/10 000 000 base: 208.33 ticks a frame.
        nearest_tick(any_rounding_frames(), (1, 10_000_000), 48_000);
    }

    #[kani::proof]
    fn a_frame_length_rounds_to_the_nearest_tick_at_one_sample() {
        // A single-sample tick, the coarsest base here: one a frame.
        nearest_tick(any_rounding_frames(), (1, 48_000), 48_000);
    }

    /// Asserts that a length of `frames` lands within half a tick of its
    /// exact time, which is what keeps a long file from drifting.
    fn nearest_tick(frames: u64, (numer, denom): (u32, u32), hz: u32) {
        let ticks = frames_to_ticks(frames, base(numer, denom), rate(hz));
        let ticks = u128::try_from(ticks).unwrap_or(u128::MAX);
        let per_frame = u128::from(numer) * u128::from(hz);
        let exact = u128::from(frames) * u128::from(denom);
        let rounded = ticks * per_frame;
        let error = rounded.max(exact) - rounded.min(exact);
        assert!(error * 2 <= per_frame);
    }

    #[kani::proof]
    #[kani::stub(ticks_to_samples, any_samples)]
    fn silence_never_exceeds_the_room_the_file_gives_it() {
        let expected: i64 = kani::any();
        let pts: i64 = kani::any();
        let cap: u64 = kani::any();
        // An exact length is the only one that caps a hole, and it caps every
        // hole: the one a packet loss left and the one a jump did.
        let known = gap_samples(
            expected,
            pts,
            base(1, 48_000),
            rate(48_000),
            Room::Exact(cap),
            Loss::Known,
        );
        let unknown = gap_samples(
            expected,
            pts,
            base(1, 48_000),
            rate(48_000),
            Room::Exact(cap),
            Loss::Unknown,
        );
        assert!(known.silence <= cap && unknown.silence <= cap);
        assert!(!known.corrupt && !unknown.corrupt);
        // A file that states no exact length is answerable for no hole at all,
        // so a hole is paid whole up to the 60 s the window holds, and a
        // longer one is a corrupt timestamp that pays nothing and is counted.
        let guessed = gap_samples(
            expected,
            pts,
            base(1, 48_000),
            rate(48_000),
            Room::Guessed,
            Loss::Known,
        );
        assert!(guessed.silence <= longest_hole(48_000));
        assert!(!guessed.corrupt || guessed.silence == 0);
        let jumped = gap_samples(
            expected,
            pts,
            base(1, 48_000),
            rate(48_000),
            Room::Guessed,
            Loss::Unknown,
        );
        assert!(jumped.silence <= longest_hole(48_000));
    }

    #[kani::proof]
    #[kani::stub(ticks_to_samples, any_samples)]
    fn a_jump_the_container_rounded_away_owes_no_silence() {
        let expected: i64 = kani::any();
        let pts: i64 = kani::any();
        let owed = gap_samples(
            expected,
            pts,
            base(1, 48_000),
            rate(48_000),
            Room::Guessed,
            Loss::Unknown,
        )
        .silence;
        // Either nothing, or at least ten milliseconds of it: silence for a
        // few ticks of container rounding would slow the file down packet by
        // packet, and every timestamp after it would come late.
        assert!(owed == 0 || owed.saturating_mul(MILLIS_PER_SECOND) >= 48_000 * ROUNDING_MS);
    }

    #[kani::proof]
    fn a_known_lost_stretch_is_paid_in_full() {
        // The conversion into samples is `f64` and stubbed out of the two
        // harnesses above; this one proves what the policy does with every
        // sample count it can return.
        let samples: u64 = kani::any();
        // An exact length caps the loss at what is left of it.
        let cap: u64 = kani::any();
        let exact = owed_silence(samples, 48_000, Loss::Known, Room::Exact(cap));
        assert!(exact.silence == samples.min(cap) && !exact.corrupt);
        // A guessed one pays it whole, up to the window, and a loss longer
        // than the window is a corrupt timestamp.
        let longest = longest_hole(48_000);
        let guessed = owed_silence(samples, 48_000, Loss::Known, Room::Guessed);
        assert!(guessed.silence == if samples <= longest { samples } else { 0 });
        assert!(guessed.corrupt == (samples > longest));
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
                if clock.starts_lost_stretch() {
                    counted += 1;
                }
                if !previous_lost {
                    stretches += 1;
                }
            } else {
                clock.decoded(
                    i64::from(index) * 960,
                    NonZeroU64::new(960),
                    960,
                    Some(time_base),
                    Some(rate(48_000)),
                );
            }
            previous_lost = lose;
        }
        assert!(counted == stretches);
    }
}
