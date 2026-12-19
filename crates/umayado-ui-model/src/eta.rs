//! How far a job is and how long it has left.

use umayado_core::SamplePos;

/// Wall-clock time that must pass before a speed is taken. A push without
/// speech takes a few milliseconds and one that ends a region takes seconds,
/// so a shorter stretch says little.
const FOLD_MS: u64 = 1_000;
/// Each new stretch adds to 7/8 of the sums before it.
const DECAY: u64 = 8;
/// The most milliseconds or samples one stretch counts, which is over a month
/// and three days of audio, and keeps every sum far inside `u64`.
const STRETCH_LIMIT: u64 = u32::MAX as u64;

/// A step the worker reports.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Progress {
    pub decoded: SamplePos,
    /// The length the file states, when it states one.
    pub total: Option<SamplePos>,
    /// The text up to here came from an earlier run and not from the ASR.
    pub replayed: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ProgressSnapshot {
    /// 0 to 1000, and 1000 only when nothing is left.
    pub fraction_permille: Option<u16>,
    pub decoded: SamplePos,
    pub total: Option<SamplePos>,
    pub eta_seconds: Option<u64>,
}

/// Exponentially weighted sums of the audio processed and of the time it took.
///
/// The speed is their ratio. An average of the speeds themselves would let the
/// many fast pushes of silence hide the few slow ones that run the ASR.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Pace {
    samples: u64,
    ms: u64,
}

impl Pace {
    fn fold(self, samples: u64, ms: u64) -> Self {
        let keep = |sum: u64| sum - sum / DECAY;
        Self {
            samples: keep(self.samples) + samples.min(STRETCH_LIMIT),
            ms: keep(self.ms) + ms.min(STRETCH_LIMIT),
        }
    }

    fn seconds_for(self, samples: u64) -> Option<u64> {
        if samples == 0 {
            return Some(0);
        }
        let ms = (u128::from(samples) * u128::from(self.ms)).checked_div(self.samples.into())?;
        Some(u64::try_from((ms + 500) / 1_000).unwrap_or(u64::MAX))
    }
}

/// Time spent working: the caller's monotonic clock without the pauses.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct WorkClock {
    paused_ms: u64,
    paused_at: Option<u64>,
}

impl WorkClock {
    fn at(self, now_ms: u64) -> u64 {
        self.paused_at
            .map_or(now_ms, |paused_at| now_ms.min(paused_at))
            .saturating_sub(self.paused_ms)
    }

    fn pause(&mut self, now_ms: u64) {
        self.paused_at.get_or_insert(now_ms);
    }

    fn resume(&mut self, now_ms: u64) {
        if let Some(paused_at) = self.paused_at.take() {
            let gap = now_ms.saturating_sub(paused_at);
            self.paused_ms = self.paused_ms.saturating_add(gap);
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct Mark {
    at_ms: u64,
    decoded: SamplePos,
}

/// Estimates the time left from the speed of new work only.
///
/// `now_ms` is any monotonic clock the caller keeps. A worker that starts
/// again replays its journal from the start of the file, and either a new
/// estimator or the same one can follow it.
#[derive(Clone, Debug, Default)]
pub struct EtaEstimator {
    decoded: SamplePos,
    total: Option<SamplePos>,
    clock: WorkClock,
    /// Where the stretch being timed began.
    mark: Option<Mark>,
    pace: Pace,
}

impl EtaEstimator {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Takes a report. A replayed one only moves the place that the next
    /// stretch of new work is timed from.
    pub fn update(&mut self, now_ms: u64, progress: Progress) -> ProgressSnapshot {
        self.decoded = progress.decoded;
        self.total = progress.total;
        let here = Mark {
            at_ms: self.clock.at(now_ms),
            decoded: progress.decoded,
        };
        match self.mark {
            Some(mark) if !progress.replayed && mark.decoded <= here.decoded => {
                let ms = here.at_ms.saturating_sub(mark.at_ms);
                if ms >= FOLD_MS {
                    self.pace = self.pace.fold(here.decoded.since(mark.decoded), ms);
                    self.mark = Some(here);
                }
            }
            _ => self.mark = Some(here),
        }
        self.snapshot()
    }

    /// Stops the clock. A second pause changes nothing.
    pub fn on_paused(&mut self, now_ms: u64) {
        self.clock.pause(now_ms);
    }

    /// Starts the clock again, so that the pause counts as no time at all.
    pub fn on_resumed(&mut self, now_ms: u64) {
        self.clock.resume(now_ms);
    }

    #[must_use]
    pub fn snapshot(&self) -> ProgressSnapshot {
        ProgressSnapshot {
            fraction_permille: self
                .total
                .and_then(|total| permille(self.decoded.index(), total.index())),
            decoded: self.decoded,
            total: self.total,
            eta_seconds: self
                .total
                .and_then(|total| self.pace.seconds_for(total.since(self.decoded))),
        }
    }
}

fn permille(part: u64, whole: u64) -> Option<u16> {
    if whole == 0 {
        return None;
    }
    if part >= whole {
        return Some(1_000);
    }
    u16::try_from(u128::from(part) * 1_000 / u128::from(whole)).ok()
}

#[cfg(kani)]
mod proofs {
    use super::*;

    #[kani::proof]
    fn a_pace_stays_bounded_however_long_a_job_runs() {
        let bound = DECAY * STRETCH_LIMIT + DECAY;
        let pace = Pace {
            samples: kani::any(),
            ms: kani::any(),
        };
        if pace.samples <= bound && pace.ms <= bound {
            let next = pace.fold(kani::any(), kani::any());
            assert!(next.samples <= bound && next.ms <= bound);
        }
    }

    #[kani::proof]
    fn a_pause_adds_no_working_time() {
        let (start, gap, late): (u32, u32, u32) = (kani::any(), kani::any(), kani::any());
        let (start, gap, late) = (u64::from(start), u64::from(gap), u64::from(late));
        let mut clock = WorkClock::default();
        clock.pause(start);
        assert_eq!(clock.at(start + gap), start);
        clock.resume(start + gap);
        assert_eq!(clock.at(start + gap + late), start + late);
    }

    #[kani::proof]
    #[kani::unwind(3)]
    fn replayed_audio_is_never_timed() {
        let mut eta = EtaEstimator::new();
        for _ in 0..2 {
            eta.update(
                kani::any(),
                Progress {
                    decoded: SamplePos::new(kani::any()),
                    total: None,
                    replayed: true,
                },
            );
        }
        assert_eq!(eta.pace, Pace::default());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;
    use umayado_core::RATE;

    const HOUR: u64 = 3_600;

    fn at(seconds: u64) -> SamplePos {
        SamplePos::new(seconds * u64::from(RATE))
    }

    fn new_work(decoded: u64, total: u64) -> Progress {
        Progress {
            decoded: at(decoded),
            total: Some(at(total)),
            replayed: false,
        }
    }

    fn replay(decoded: u64, total: u64) -> Progress {
        Progress {
            replayed: true,
            ..new_work(decoded, total)
        }
    }

    #[test]
    fn a_steady_speed_gives_the_time_left() {
        let mut eta = EtaEstimator::new();
        assert_eq!(eta.update(0, new_work(0, HOUR)).eta_seconds, None);
        for second in 1..=10 {
            eta.update(second * 1_000, new_work(second * 10, HOUR));
        }
        let now = eta.snapshot();
        assert_eq!(now.eta_seconds, Some(350));
        assert_eq!(now.fraction_permille, Some(27));
        assert_eq!((now.decoded, now.total), (at(100), Some(at(HOUR))));
    }

    #[test]
    fn the_estimate_forgets_an_old_speed() {
        let mut eta = EtaEstimator::new();
        eta.update(0, new_work(0, HOUR));
        eta.update(1_000, new_work(500, HOUR));
        for second in 1..=60 {
            eta.update((second + 1) * 1_000, new_work(500 + second * 10, HOUR));
        }
        assert_eq!(
            eta.snapshot().eta_seconds,
            Some(250),
            "2500 s at 10 a second"
        );
    }

    #[test]
    fn many_short_steps_add_up_to_one_speed() {
        let mut eta = EtaEstimator::new();
        for step in 0..=500 {
            eta.update(step * 100, new_work(step, HOUR));
        }
        assert_eq!(eta.snapshot().eta_seconds, Some(310));
    }

    #[test]
    fn replaying_forty_minutes_promises_nothing() {
        let mut eta = EtaEstimator::new();
        for step in 0..=40 {
            let now = eta.update(step * 2_000, replay(step * 60, HOUR));
            assert_eq!(now.eta_seconds, None);
        }
        assert_eq!(eta.snapshot().fraction_permille, Some(666));
        let now = eta.update(81_000, new_work(2_410, HOUR));
        assert_eq!(now.eta_seconds, Some(119));
    }

    #[test]
    fn a_pause_does_not_slow_the_job_down() {
        let run = |pause: u64| {
            let mut eta = EtaEstimator::new();
            eta.update(0, new_work(0, HOUR));
            eta.update(2_000, new_work(20, HOUR));
            eta.on_paused(2_500);
            eta.on_paused(2_500 + pause / 2);
            eta.on_resumed(2_500 + pause);
            eta.on_resumed(2_600 + pause);
            eta.update(4_000 + pause, new_work(25, HOUR)).eta_seconds
        };
        let left = run(0);
        assert!(
            left.is_some_and(|left| left > 400),
            "{left:?} at the slower pace"
        );
        assert_eq!(run(HOUR * 1_000), left);
    }

    #[test]
    fn a_step_that_ends_during_a_pause_is_timed_up_to_the_pause() {
        let mut eta = EtaEstimator::new();
        eta.update(0, new_work(0, HOUR));
        eta.on_paused(2_000);
        let now = eta.update(60_000, new_work(20, HOUR));
        assert_eq!(now.eta_seconds, Some(358));
    }

    #[test]
    fn quick_silence_does_not_hide_the_slow_speech() {
        let mut eta = EtaEstimator::new();
        let (mut now_ms, mut heard) = (0, 0);
        eta.update(now_ms, new_work(heard, HOUR));
        for _ in 0..20 {
            now_ms += 1_000;
            heard += 50;
            eta.update(now_ms, new_work(heard, HOUR));
            now_ms += 9_000;
            heard += 10;
            eta.update(now_ms, new_work(heard, HOUR));
        }
        let left = HOUR - heard;
        let due = eta.snapshot().eta_seconds.unwrap();
        // The job runs at 6 times real time. The mean of its speeds is 25.
        assert!((left / 7..=left / 5).contains(&due), "{due} for {left}");
    }

    #[test]
    fn a_file_without_a_length_has_no_fraction_and_no_end() {
        let mut eta = EtaEstimator::new();
        for second in 0..5 {
            let progress = Progress {
                total: None,
                ..new_work(second, 0)
            };
            let now = eta.update(second * 1_000, progress);
            assert_eq!((now.fraction_permille, now.eta_seconds), (None, None));
        }
        assert_eq!(eta.update(5_000, new_work(0, 0)).fraction_permille, None);
    }

    #[test]
    fn audio_past_the_stated_length_is_the_end() {
        let mut eta = EtaEstimator::new();
        eta.update(0, new_work(0, 10));
        let now = eta.update(1_000, new_work(11, 10));
        assert_eq!(now.fraction_permille, Some(1_000));
        assert_eq!(now.eta_seconds, Some(0));
    }

    proptest! {
        #![proptest_config(crate::test_config())]

        #[test]
        fn no_report_breaks_the_estimate(
            steps in proptest::collection::vec(
                (any::<u64>(), any::<u64>(), any::<Option<u64>>(), any::<bool>(), 0..3_u8),
                0..24,
            ),
        ) {
            let mut eta = EtaEstimator::new();
            for (now_ms, decoded, total, replayed, pause) in steps {
                match pause {
                    0 => eta.on_paused(now_ms),
                    1 => eta.on_resumed(now_ms),
                    _ => {}
                }
                let now = eta.update(now_ms, Progress {
                    decoded: SamplePos::new(decoded),
                    total: total.map(SamplePos::new),
                    replayed,
                });
                prop_assert!(now.fraction_permille.is_none_or(|part| part <= 1_000));
                if now.fraction_permille == Some(1_000) {
                    prop_assert!(total.is_some_and(|total| decoded >= total));
                }
            }
        }
    }
}
