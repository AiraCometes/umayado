//! Pure, OS-free parts of the transcript pipeline.
//!
//! Everything here is deterministic and free of I/O so that it runs under
//! Kani on Linux and under Miri, and so that a VAD span maps to samples the
//! same way on every run.

use std::collections::VecDeque;
use std::ops::Range;

/// A VAD region in seconds, exactly as libspeech reports it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Span {
    /// Seconds from the start of the audio.
    pub start: f64,
    /// Seconds from the start of the audio.
    pub end: f64,
}

impl Span {
    /// A span of finite, non-negative seconds with `start <= end`.
    #[must_use]
    pub fn new(start: f64, end: f64) -> Option<Self> {
        let valid = start.is_finite() && end.is_finite() && start >= 0.0 && start <= end;
        valid.then_some(Self { start, end })
    }
}

/// One recognized utterance, with the VAD span it came from.
#[derive(Clone, Debug, PartialEq)]
pub struct Utterance {
    /// Zero-based position in the transcript.
    pub index: usize,
    /// Where the VAD heard the utterance.
    pub span: Span,
    /// The recognized text, as the engine returned it.
    pub text: String,
}

/// The sample index a time in seconds rounds to.
///
/// The cast saturates, so a NaN or a negative time gives 0 and a time past the
/// end of `u64` gives its maximum.
fn sample_at(seconds: f64, rate: u32) -> u64 {
    (seconds * f64::from(rate)).round() as u64
}

/// The sample range of `span` at `rate`, clamped to `available_end`.
///
/// Rounds each edge to the nearest sample, so that a 10 ms VAD time on a 48 kHz
/// stream lands on a whole sample, and never returns a range that starts after
/// it ends or reaches past the samples that exist.
#[must_use]
pub fn sample_range(span: Span, rate: u32, available_end: u64) -> Range<u64> {
    let start = sample_at(span.start, rate).min(available_end);
    let end = sample_at(span.end, rate).min(available_end);
    start..end.max(start)
}

/// Seconds kept behind the audio already pushed when no region is under way.
pub const IDLE_MARGIN_SECONDS: f64 = 2.0;

/// The sample index before which the window may drop samples.
///
/// A region under way owns the samples from its start, so the window keeps
/// them. With no region under way, the window keeps a margin larger than
/// `speech_pad_ms` plus one VAD chunk, which is all a region that starts later
/// can need.
#[must_use]
pub fn trim_target(speaking_start: Option<f64>, pushed_end: u64, rate: u32) -> u64 {
    match speaking_start {
        Some(start) => sample_at(start, rate).min(pushed_end),
        None => pushed_end.saturating_sub(sample_at(IDLE_MARGIN_SECONDS, rate)),
    }
}

/// Why a window could not give a sample range.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WindowError {
    /// The range starts before the first sample the window kept.
    BeforeOrigin { start: u64, origin: u64 },
    /// The range ends past the last sample the window holds.
    PastEnd { end: u64, available_end: u64 },
    /// The range ends before it starts.
    Reversed { start: u64, end: u64 },
}

/// Mono samples of the audio around the region under way, addressed by
/// absolute sample index.
///
/// `origin` is the absolute index of the first kept sample. The window grows
/// only by `push` and shrinks only by `trim_before`, so its length is bounded
/// by how far ahead of a trim the pipeline pushes.
#[derive(Debug, Default)]
pub struct Window {
    origin: u64,
    samples: VecDeque<f32>,
}

impl Window {
    /// An empty window at absolute sample 0.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The absolute index of the first kept sample.
    #[must_use]
    pub fn origin(&self) -> u64 {
        self.origin
    }

    /// The absolute index one past the last kept sample.
    #[must_use]
    pub fn end(&self) -> u64 {
        self.origin + self.samples.len() as u64
    }

    /// The number of kept samples.
    #[must_use]
    pub fn len(&self) -> usize {
        self.samples.len()
    }

    /// Whether the window holds no samples.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.samples.is_empty()
    }

    /// Appends mono samples at the end of the window.
    pub fn push(&mut self, samples: &[f32]) {
        self.samples.extend(samples.iter().copied());
    }

    /// The samples of `range`, which must lie inside the window.
    ///
    /// Takes `&mut self` because a `VecDeque` is made contiguous before it can
    /// be borrowed as a slice, which moves its contents at most once per trim.
    ///
    /// # Errors
    ///
    /// Returns a [`WindowError`] rather than panicking or clamping when the
    /// range starts before the origin, ends past the window, or is reversed.
    pub fn slice(&mut self, range: Range<u64>) -> Result<&[f32], WindowError> {
        let origin = self.origin;
        let available_end = self.end();
        if range.start < origin {
            return Err(WindowError::BeforeOrigin {
                start: range.start,
                origin,
            });
        }
        if range.end > available_end {
            return Err(WindowError::PastEnd {
                end: range.end,
                available_end,
            });
        }
        if range.end < range.start {
            return Err(WindowError::Reversed {
                start: range.start,
                end: range.end,
            });
        }
        let start = usize::try_from(range.start - origin).unwrap_or(usize::MAX);
        let end = usize::try_from(range.end - origin).unwrap_or(usize::MAX);
        let samples = self.samples.make_contiguous();
        Ok(&samples[start..end])
    }

    /// Drops every sample before absolute index `at`.
    ///
    /// A target at or before the origin changes nothing; one past the end
    /// empties the window and leaves its origin at the end.
    pub fn trim_before(&mut self, at: u64) {
        if at <= self.origin {
            return;
        }
        let drop = usize::try_from(at - self.origin)
            .unwrap_or(usize::MAX)
            .min(self.samples.len());
        self.samples.drain(..drop);
        self.origin += drop as u64;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;
    use proptest::test_runner::Config;

    /// Miri interprets every operation, so it runs fewer cases. Neither run
    /// keeps proptest's on-disk failure file, which Miri's isolation refuses.
    fn config() -> Config {
        Config {
            cases: if cfg!(miri) { 4 } else { 256 },
            failure_persistence: None,
            ..Config::default()
        }
    }

    /// A chunk of mono samples of up to `most` samples natively. Miri
    /// interprets every operation, so it gets at most 9.
    fn samples(most: usize) -> impl Strategy<Value = Vec<f32>> {
        let most = if cfg!(miri) { 9 } else { most };
        proptest::collection::vec(-1.0_f32..1.0, 0..most)
    }

    /// A non-empty chunk of mono samples, capped as [`samples`] is.
    fn non_empty(most: usize) -> impl Strategy<Value = Vec<f32>> {
        let most = if cfg!(miri) { 9 } else { most };
        proptest::collection::vec(-1.0_f32..1.0, 1..most)
    }

    /// Chunks for the window-bound property: natively always more than the
    /// region plus the margin, so a broken trim cannot hide behind a short
    /// input; under Miri a few short ones.
    fn long_chunks() -> BoxedStrategy<Vec<Vec<f32>>> {
        if cfg!(miri) {
            proptest::collection::vec(non_empty(9), 1..5).boxed()
        } else {
            proptest::collection::vec(proptest::collection::vec(-1.0_f32..1.0, 500..600), 60..64)
                .boxed()
        }
    }

    /// How many chunks a property gets. Miri runs a few short ones, the native
    /// run many long ones.
    fn chunk_count(long: bool) -> std::ops::Range<usize> {
        match (cfg!(miri), long) {
            (true, _) => 1..5_usize,
            (false, true) => 1..64_usize,
            (false, false) => 1..12_usize,
        }
    }

    fn span_strategy() -> impl Strategy<Value = Span> {
        (0.0_f64..1.0e6, 0.0_f64..1.0e6).prop_map(|(a, b)| {
            let (start, end) = if a <= b { (a, b) } else { (b, a) };
            Span { start, end }
        })
    }

    proptest! {
        #![proptest_config(config())]

        #[test]
        fn sample_range_is_ordered_and_inside_the_stream(
            span in span_strategy(),
            rate in 1_u32..=192_000,
            available in 0_u64..=1_000_000_000,
        ) {
            let range = sample_range(span, rate, available);
            prop_assert!(range.start <= range.end);
            prop_assert!(range.end <= available);
        }

        #[test]
        fn sample_range_is_monotonic(
            first in span_strategy(),
            second in span_strategy(),
            rate in 1_u32..=192_000,
            available in 0_u64..=1_000_000_000,
        ) {
            let a = sample_range(first, rate, available);
            let b = sample_range(second, rate, available);
            if first.start <= second.start {
                prop_assert!(a.start <= b.start);
            }
            if first.end <= second.end {
                prop_assert!(a.end <= b.end);
            }
        }

        #[test]
        fn sample_range_keeps_a_span_that_fits(rate in 1_u32..=192_000) {
            let span = Span { start: 1.5, end: 2.5 };
            let range = sample_range(span, rate, u64::MAX);
            prop_assert_eq!(range.start, sample_at(1.5, rate));
            prop_assert_eq!(range.end, sample_at(2.5, rate));
        }

        #[test]
        fn slicing_the_window_returns_the_pushed_samples(
            chunks in proptest::collection::vec(samples(64), chunk_count(false)),
        ) {
            let mut window = Window::new();
            let mut pushed = Vec::new();
            for chunk in &chunks {
                window.push(chunk);
                pushed.extend(chunk.iter().copied());
            }
            prop_assert_eq!(window.len(), pushed.len());
            let all = window.slice(0..pushed.len() as u64).expect("full range");
            prop_assert_eq!(all, pushed.as_slice());
        }

        #[test]
        fn trimming_never_drops_a_sample_a_later_slice_needs(
            chunks in proptest::collection::vec(non_empty(32), chunk_count(false)),
            trims in proptest::collection::vec(0.0_f64..1.0, chunk_count(false)),
        ) {
            let mut window = Window::new();
            let mut pushed: Vec<f32> = Vec::new();
            for (chunk, fraction) in chunks.iter().zip(trims.iter().cycle()) {
                window.push(chunk);
                pushed.extend(chunk.iter().copied());
                let before = window.origin();
                let at = (pushed.len() as f64 * fraction).floor() as u64;
                window.trim_before(at);
                prop_assert_eq!(window.origin(), at.max(before));
                // Everything the window still holds is what was pushed.
                let kept = window.origin();
                let held = window.slice(kept..pushed.len() as u64).expect("kept range");
                prop_assert_eq!(
                    held,
                    &pushed[usize::try_from(kept).expect("small index")..]
                );
            }
        }

        #[test]
        fn a_trim_rule_window_stays_bounded(chunks in long_chunks()) {
            // A low rate keeps the test cheap while the window still overflows
            // its bound if the trim rule stops working.
            let rate = 1_000_u32;
            let max_speech = 25.0_f64;
            let mut window = Window::new();
            let mut pushed_end = 0_u64;
            for chunk in &chunks {
                window.push(chunk);
                pushed_end += chunk.len() as u64;
                // A region that began at the oldest point the window may keep.
                let speaking = Some(pushed_end as f64 / f64::from(rate) - max_speech);
                let target = trim_target(speaking, pushed_end, rate);
                window.trim_before(target);
                let bound = sample_at(max_speech, rate)
                    + sample_at(IDLE_MARGIN_SECONDS, rate)
                    + chunk.len() as u64;
                prop_assert!(window.len() as u64 <= bound);
            }
            // Natively the input is always past the bound, so a broken trim
            // fails here rather than passing on a short input.
            let total: usize = chunks.iter().map(Vec::len).sum();
            if !cfg!(miri) {
                prop_assert!(
                    total > sample_at(max_speech + IDLE_MARGIN_SECONDS, rate) as usize
                );
            }
        }
    }

    #[test]
    fn slice_refuses_a_range_before_the_origin() {
        let mut window = Window::new();
        window.push(&[1.0, 2.0, 3.0]);
        window.trim_before(2);
        assert_eq!(
            window.slice(1..3),
            Err(WindowError::BeforeOrigin {
                start: 1,
                origin: 2
            })
        );
    }

    #[test]
    fn slice_refuses_a_range_past_the_end() {
        let mut window = Window::new();
        window.push(&[1.0, 2.0, 3.0]);
        assert_eq!(
            window.slice(0..4),
            Err(WindowError::PastEnd {
                end: 4,
                available_end: 3
            })
        );
    }

    #[test]
    fn slice_refuses_a_reversed_range() {
        let mut window = Window::new();
        window.push(&[1.0, 2.0, 3.0]);
        let start = 2_u64;
        let end = start - 1;
        assert_eq!(
            window.slice(start..end),
            Err(WindowError::Reversed { start, end })
        );
    }

    #[test]
    fn a_window_with_a_sample_is_not_empty() {
        let mut window = Window::new();
        assert!(window.is_empty());
        window.push(&[0.0]);
        assert!(!window.is_empty());
    }

    #[test]
    fn trimming_past_the_end_empties_the_window() {
        let mut window = Window::new();
        window.push(&[1.0, 2.0, 3.0]);
        window.trim_before(10);
        assert!(window.is_empty());
        assert_eq!(window.origin(), 3);
        assert_eq!(window.end(), 3);
    }

    #[test]
    fn trimming_backwards_changes_nothing() {
        let mut window = Window::new();
        window.push(&[1.0, 2.0, 3.0]);
        window.trim_before(2);
        window.trim_before(1);
        assert_eq!(window.origin(), 2);
        assert_eq!(window.len(), 1);
    }

    #[test]
    fn an_idle_trim_keeps_the_margin() {
        let rate = 48_000_u32;
        assert_eq!(trim_target(None, 0, rate), 0);
        assert_eq!(
            trim_target(None, sample_at(10.0, rate), rate),
            sample_at(8.0, rate)
        );
    }

    #[test]
    fn a_speaking_region_holds_the_window_at_its_start() {
        let rate = 16_000_u32;
        assert_eq!(
            trim_target(Some(4.25), sample_at(30.0, rate), rate),
            sample_at(4.25, rate)
        );
        assert_eq!(
            trim_target(Some(40.0), sample_at(30.0, rate), rate),
            sample_at(30.0, rate)
        );
    }
}

#[cfg(kani)]
mod verification {
    use super::*;

    fn any_span() -> Span {
        let start: f64 = kani::any();
        let end: f64 = kani::any();
        kani::assume(start.is_finite());
        kani::assume(end.is_finite());
        kani::assume(start >= 0.0);
        kani::assume(start <= 1.0e5);
        kani::assume(end >= start);
        kani::assume(end <= 1.0e5);
        Span { start, end }
    }

    fn any_rate() -> u32 {
        let rate: u32 = kani::any();
        kani::assume(rate >= 1);
        kani::assume(rate <= 192_000);
        rate
    }

    #[kani::proof]
    fn sample_range_bounds() {
        let span = any_span();
        let rate = any_rate();
        let available: u64 = kani::any();
        kani::assume(available <= 1_000_000_000);
        let range = sample_range(span, rate, available);
        assert!(range.start <= range.end);
        assert!(range.end <= available);
    }

    #[kani::proof]
    fn sample_range_monotonic() {
        let first = any_span();
        let second = any_span();
        let rate = any_rate();
        let available: u64 = kani::any();
        kani::assume(available <= 1_000_000_000);
        let a = sample_range(first, rate, available);
        let b = sample_range(second, rate, available);
        if first.start <= second.start {
            assert!(a.start <= b.start);
        }
        if first.end <= second.end {
            assert!(a.end <= b.end);
        }
    }
}
