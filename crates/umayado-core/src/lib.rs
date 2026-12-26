#![forbid(unsafe_code)]

use std::collections::VecDeque;
use std::num::NonZeroU32;

pub mod speakers;

/// Threads for a model: half the machine, at least one.
#[must_use]
pub fn worker_threads() -> NonZeroU32 {
    let threads = std::thread::available_parallelism()
        .map_or(1, |count| count.get() / 2)
        .max(1);
    NonZeroU32::new(u32::try_from(threads).unwrap_or(u32::MAX)).unwrap_or(NonZeroU32::MIN)
}

/// What a model must be able to do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Task {
    /// Audio to text, through `speech_transcribe`.
    Recognition,
    /// Audio to the regions where someone speaks.
    Detection,
    /// Audio to who speaks when.
    Diarization,
}

impl Task {
    pub fn japanese(self) -> &'static str {
        match self {
            Self::Recognition => "音声認識",
            Self::Detection => "音声区間検出",
            Self::Diarization => "話者分離",
        }
    }
}

/// The one rate every stage after the decoder works at, in Hz.
pub const RATE: u32 = 16_000;

/// Padding the VAD adds before and after each region.
pub const SPEECH_PAD_MS: i32 = 200;

const SAMPLES_LIMIT: f64 = 18_446_744_073_709_551_616.0;

/// A place on the 16 kHz timeline: the index of a sample from the start of
/// the file, on the file's own clock.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SamplePos(u64);

impl SamplePos {
    /// The first sample of the file.
    pub const ZERO: Self = Self(0);

    #[must_use]
    pub const fn new(index: u64) -> Self {
        Self(index)
    }

    /// The sample's index from the start of the file.
    #[must_use]
    pub const fn index(self) -> u64 {
        self.0
    }

    /// The sample nearest to `seconds`, or `None` for a time that is negative,
    /// not a number, or too far away to be a sample index.
    #[must_use]
    pub fn from_seconds(seconds: f64) -> Option<Self> {
        let samples = (seconds * f64::from(RATE)).round();
        // The cast from `f64` to `u64` saturates, so a time from 2^64 samples
        // up would come out as the last sample instead of failing.
        if (0.0..SAMPLES_LIMIT).contains(&samples) {
            Some(Self(samples as u64))
        } else {
            None
        }
    }

    /// The 16 kHz sample that `frames` frames at `rate` reach, to the
    /// nearest sample, which is also how many 16 kHz samples they last.
    #[must_use]
    pub fn from_frames(frames: u64, rate: u32) -> Self {
        let rate = u128::from(rate.max(1));
        let samples = (u128::from(frames) * u128::from(RATE) + rate / 2) / rate;
        Self(u64::try_from(samples).unwrap_or(u64::MAX))
    }

    /// Seconds from the start of the file, for people to read.
    #[must_use]
    pub fn seconds(self) -> f64 {
        self.0 as f64 / f64::from(RATE)
    }

    /// The place `samples` samples later.
    #[must_use]
    pub const fn after(self, samples: u64) -> Self {
        Self(self.0.saturating_add(samples))
    }

    /// The place `samples` samples earlier, or the start of the file.
    #[must_use]
    pub const fn before(self, samples: u64) -> Self {
        Self(self.0.saturating_sub(samples))
    }

    /// How many samples lie from `earlier` up to this place, or 0 when
    /// `earlier` is not earlier.
    #[must_use]
    pub const fn since(self, earlier: Self) -> u64 {
        self.0.saturating_sub(earlier.0)
    }
}

/// A VAD region on the 16 kHz timeline, from `start` up to `end`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Span {
    start: SamplePos,
    end: SamplePos,
}

impl Span {
    /// A span from `start` to `end`, or `None` when it ends before it starts.
    #[must_use]
    pub fn new(start: SamplePos, end: SamplePos) -> Option<Self> {
        (start <= end).then_some(Self { start, end })
    }

    /// The span libspeech reports in seconds, with each edge on its nearest
    /// sample, or `None` when either time is not a real place in the file.
    #[must_use]
    pub fn from_seconds(start: f64, end: f64) -> Option<Self> {
        Self::new(
            SamplePos::from_seconds(start)?,
            SamplePos::from_seconds(end)?,
        )
    }

    #[must_use]
    pub fn start(self) -> SamplePos {
        self.start
    }

    #[must_use]
    pub fn end(self) -> SamplePos {
        self.end
    }

    #[must_use]
    pub fn is_empty(self) -> bool {
        self.start == self.end
    }

    /// How many samples the span holds.
    #[must_use]
    pub fn samples(self) -> u64 {
        self.end.since(self.start)
    }

    /// The shortest span that holds both.
    #[must_use]
    pub fn hull(self, other: Self) -> Self {
        Self {
            start: self.start.min(other.start),
            end: self.end.max(other.end),
        }
    }

    /// Whether the spans share a sample.
    #[must_use]
    pub fn overlaps(self, other: Self) -> bool {
        self.start.max(other.start) < self.end.min(other.end)
    }

    /// The place in the file of a span counted from the start of `region`,
    /// cut where the region ends.
    #[must_use]
    pub fn within(self, region: Self) -> Self {
        let placed = |at: SamplePos| region.start.after(at.index());
        Self {
            start: placed(self.start),
            end: placed(self.end),
        }
        .clamped(region.end)
    }

    /// The part of the span before `available_end`, which is empty at
    /// `available_end` when the span starts after it.
    #[must_use]
    pub fn clamped(self, available_end: SamplePos) -> Self {
        let start = self.start.min(available_end);
        let end = self.end.min(available_end);
        Self { start, end }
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

/// Samples kept behind the audio already pushed when no region is under way:
/// two seconds.
pub const IDLE_MARGIN: u64 = 2 * RATE as u64;

/// The place before which the window may drop samples.
///
/// A region under way owns the samples from its start, so the window keeps
/// them. With no region under way, the window keeps a margin larger than
/// `speech_pad_ms` plus one VAD chunk, which is all a region that starts later
/// can need.
#[must_use]
pub fn trim_target(speaking_start: Option<SamplePos>, pushed_end: SamplePos) -> SamplePos {
    match speaking_start {
        Some(start) => start.min(pushed_end),
        None => pushed_end.before(IDLE_MARGIN),
    }
}

/// The most samples the window holds: 60 seconds.
///
/// libspeech cuts a region at `max_speech_duration_s`, 25 s here, so the
/// window normally peaks near that plus the 2 s idle margin, the region whose
/// end still waits on the silence after it, and one push: under 30 s. Twice
/// that leaves room for any of those to run long, and costs 3.8 MB.
pub const WINDOW_LIMIT: u64 = 60 * RATE as u64;

/// Why a window could not take samples or give a span's samples.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WindowError {
    /// Taking the samples would grow the window past its limit, which only a
    /// VAD that never finishes its region can cause.
    Full { limit: u64 },
    /// The span starts before the first sample the window kept.
    BeforeOrigin { start: SamplePos, origin: SamplePos },
    /// The span ends past the last sample the window holds.
    PastEnd {
        end: SamplePos,
        available_end: SamplePos,
    },
}

/// Mono samples of the audio around the region under way, addressed by their
/// place on the 16 kHz timeline, never more than a fixed limit of them.
#[derive(Debug)]
pub struct Window {
    origin: SamplePos,
    samples: VecDeque<f32>,
    limit: u64,
}

impl Default for Window {
    fn default() -> Self {
        Self::with_limit(WINDOW_LIMIT)
    }
}

impl Window {
    /// An empty window at the start of the file that holds at most
    /// [`WINDOW_LIMIT`] samples.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// An empty window at the start of the file that holds at most `limit`
    /// samples.
    #[must_use]
    pub fn with_limit(limit: u64) -> Self {
        Self {
            origin: SamplePos::ZERO,
            samples: VecDeque::new(),
            limit,
        }
    }

    /// The place of the first kept sample.
    #[must_use]
    pub fn origin(&self) -> SamplePos {
        self.origin
    }

    /// The place one past the last kept sample.
    #[must_use]
    pub fn end(&self) -> SamplePos {
        self.origin.after(self.samples.len() as u64)
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.samples.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.samples.is_empty()
    }

    /// Appends mono samples at the end of the window.
    ///
    /// # Errors
    ///
    /// Returns [`WindowError::Full`] and keeps the window as it was when the
    /// samples would grow it past its limit. It never drops samples to make
    /// room, since a region given later could need them.
    pub fn push(&mut self, samples: &[f32]) -> Result<(), WindowError> {
        if self.samples.len() as u64 + samples.len() as u64 > self.limit {
            return Err(WindowError::Full { limit: self.limit });
        }
        self.samples.extend(samples.iter().copied());
        Ok(())
    }

    /// The samples of `span`, which must lie inside the window.
    ///
    /// Takes `&mut self` because a `VecDeque` is made contiguous before it can
    /// be borrowed as a slice, which moves its contents at most once per trim.
    ///
    /// # Errors
    ///
    /// Returns a [`WindowError`] rather than panicking or clamping when the
    /// span starts before the origin or ends past the window.
    pub fn slice(&mut self, span: Span) -> Result<&[f32], WindowError> {
        let origin = self.origin;
        let available_end = self.end();
        if span.start < origin {
            return Err(WindowError::BeforeOrigin {
                start: span.start,
                origin,
            });
        }
        if span.end > available_end {
            return Err(WindowError::PastEnd {
                end: span.end,
                available_end,
            });
        }
        let start = usize::try_from(span.start.since(origin)).unwrap_or(usize::MAX);
        let end = usize::try_from(span.end.since(origin)).unwrap_or(usize::MAX);
        let samples = self.samples.make_contiguous();
        Ok(&samples[start..end])
    }

    /// Drops every sample before `at`.
    ///
    /// A place at or before the origin changes nothing; one past the end
    /// empties the window and leaves its origin at the end.
    pub fn trim_before(&mut self, at: SamplePos) {
        let drop = usize::try_from(at.since(self.origin))
            .unwrap_or(usize::MAX)
            .min(self.samples.len());
        self.samples.drain(..drop);
        self.origin = self.origin.after(drop as u64);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;
    use proptest::test_runner::Config;

    /// Miri's isolation refuses proptest's on-disk failure file.
    fn config() -> Config {
        Config {
            cases: if cfg!(miri) { 4 } else { 256 },
            failure_persistence: None,
            ..Config::default()
        }
    }

    fn samples(most: usize) -> impl Strategy<Value = Vec<f32>> {
        let most = if cfg!(miri) { 9 } else { most };
        proptest::collection::vec(-1.0_f32..1.0, 0..most)
    }

    fn non_empty(most: usize) -> impl Strategy<Value = Vec<f32>> {
        let most = if cfg!(miri) { 9 } else { most };
        proptest::collection::vec(-1.0_f32..1.0, 1..most)
    }

    fn long_chunks() -> BoxedStrategy<Vec<usize>> {
        if cfg!(miri) {
            proptest::collection::vec(1_usize..9, 1..5).boxed()
        } else {
            proptest::collection::vec(8_000_usize..9_000, 60..64).boxed()
        }
    }

    fn chunk_count() -> std::ops::Range<usize> {
        if cfg!(miri) { 1..5_usize } else { 1..12_usize }
    }

    fn at(index: u64) -> SamplePos {
        SamplePos::new(index)
    }

    fn span(start: u64, end: u64) -> Span {
        Span::new(at(start), at(end)).unwrap_or_else(|| unreachable!())
    }

    fn span_strategy() -> impl Strategy<Value = Span> {
        (0_u64..1_000_000_000, 0_u64..1_000_000_000).prop_map(|(a, b)| span(a.min(b), a.max(b)))
    }

    proptest! {
        #![proptest_config(config())]

        #[test]
        fn a_clamped_span_is_inside_the_stream(
            given in span_strategy(),
            available in 0_u64..=1_000_000_000,
        ) {
            let clamped = given.clamped(at(available));
            prop_assert!(clamped.start() <= clamped.end());
            prop_assert!(clamped.end() <= at(available));
        }

        #[test]
        fn clamping_keeps_the_order_of_spans(
            first in span_strategy(),
            second in span_strategy(),
            available in 0_u64..=1_000_000_000,
        ) {
            let a = first.clamped(at(available));
            let b = second.clamped(at(available));
            if first.start() <= second.start() {
                prop_assert!(a.start() <= b.start());
            }
            if first.end() <= second.end() {
                prop_assert!(a.end() <= b.end());
            }
        }

        #[test]
        fn a_span_that_fits_is_kept_whole(given in span_strategy()) {
            prop_assert_eq!(given.clamped(given.end()), given);
        }

        #[test]
        fn a_sample_time_comes_back_as_its_own_sample(index in 0_u64..100_000_000) {
            let seconds = index as f64 / f64::from(RATE);
            prop_assert_eq!(SamplePos::from_seconds(seconds), Some(at(index)));
        }

        #[test]
        fn a_time_lands_on_its_nearest_sample(seconds in 0.0_f64..100_000.0) {
            let position = SamplePos::from_seconds(seconds).unwrap_or_else(|| unreachable!());
            prop_assert!((position.seconds() - seconds).abs() <= 0.5 / f64::from(RATE) + 1e-9);
        }

        #[test]
        fn later_times_are_never_earlier_samples(
            a in 0.0_f64..100_000.0,
            b in 0.0_f64..100_000.0,
        ) {
            let (early, late) = (a.min(b), a.max(b));
            prop_assert!(SamplePos::from_seconds(early) <= SamplePos::from_seconds(late));
        }

        #[test]
        fn slicing_the_window_returns_the_pushed_samples(
            chunks in proptest::collection::vec(samples(64), chunk_count()),
        ) {
            let mut window = Window::new();
            let mut pushed = Vec::new();
            for chunk in &chunks {
                window.push(chunk).expect("room");
                pushed.extend(chunk.iter().copied());
            }
            prop_assert_eq!(window.len(), pushed.len());
            let all = window.slice(span(0, pushed.len() as u64)).expect("full span");
            prop_assert_eq!(all, pushed.as_slice());
        }

        #[test]
        fn trimming_never_drops_a_sample_a_later_slice_needs(
            chunks in proptest::collection::vec(non_empty(32), chunk_count()),
            trims in proptest::collection::vec(0.0_f64..1.0, chunk_count()),
        ) {
            let mut window = Window::new();
            let mut pushed: Vec<f32> = Vec::new();
            for (chunk, fraction) in chunks.iter().zip(trims.iter().cycle()) {
                window.push(chunk).expect("room");
                pushed.extend(chunk.iter().copied());
                let before = window.origin();
                let target = at((pushed.len() as f64 * fraction).floor() as u64);
                window.trim_before(target);
                prop_assert_eq!(window.origin(), target.max(before));
                let kept = window.origin();
                let held = window
                    .slice(span(kept.index(), pushed.len() as u64))
                    .expect("kept span");
                prop_assert_eq!(
                    held,
                    &pushed[usize::try_from(kept.index()).expect("small index")..]
                );
            }
        }

        #[test]
        fn a_full_window_refuses_samples_and_keeps_what_it_held(
            chunks in proptest::collection::vec(non_empty(32), chunk_count()),
            limit in 0_u64..64,
        ) {
            let mut window = Window::with_limit(limit);
            let mut pushed: Vec<f32> = Vec::new();
            for chunk in &chunks {
                match window.push(chunk) {
                    Ok(()) => pushed.extend(chunk.iter().copied()),
                    Err(error) => prop_assert_eq!(error, WindowError::Full { limit }),
                }
                prop_assert!(window.len() as u64 <= limit);
                let held = window.slice(span(0, pushed.len() as u64)).expect("held span");
                prop_assert_eq!(held, pushed.as_slice());
            }
        }

        #[test]
        fn a_trim_rule_window_stays_bounded(chunks in long_chunks()) {
            let max_speech = 25 * u64::from(RATE);
            let mut window = Window::new();
            let mut pushed_end = SamplePos::ZERO;
            for length in &chunks {
                window.push(&vec![0.0; *length]).expect("room");
                pushed_end = pushed_end.after(*length as u64);
                let speaking = Some(pushed_end.before(max_speech));
                window.trim_before(trim_target(speaking, pushed_end));
                let bound = max_speech + IDLE_MARGIN + *length as u64;
                prop_assert!(window.len() as u64 <= bound);
            }
            let total: usize = chunks.iter().sum();
            if !cfg!(miri) {
                prop_assert!(total as u64 > max_speech + IDLE_MARGIN);
            }
        }
    }

    #[test]
    fn a_span_cannot_end_before_it_starts() {
        assert_eq!(Span::new(at(2), at(1)), None);
        assert_eq!(Span::from_seconds(2.0, 1.0), None);
    }

    #[test]
    fn a_time_that_is_not_a_place_is_refused() {
        assert_eq!(SamplePos::from_seconds(-0.001), None);
        assert_eq!(SamplePos::from_seconds(f64::NAN), None);
        assert_eq!(SamplePos::from_seconds(f64::INFINITY), None);
        assert_eq!(Span::from_seconds(0.0, f64::NAN), None);
    }

    #[test]
    fn a_time_past_the_last_sample_is_refused() {
        assert_eq!(SamplePos::from_seconds(f64::MAX), None);
        assert_eq!(SamplePos::from_seconds(1.0e300), None);
        assert_eq!(SamplePos::from_seconds(1.2e15), None);
        assert_eq!(
            SamplePos::from_seconds(1.0e15),
            Some(at(16_000_000_000_000_000_000))
        );
        assert_eq!(Span::from_seconds(0.0, f64::MAX), None);
    }

    #[test]
    fn libspeech_seconds_become_16_khz_samples() {
        assert_eq!(Span::from_seconds(1.5, 2.25), Some(span(24_000, 36_000)));
        assert_eq!(SamplePos::from_seconds(1.5 / 16_000.0), Some(at(2)));
    }

    #[test]
    fn frames_at_another_rate_land_on_their_nearest_sample() {
        assert_eq!(SamplePos::from_frames(48_000, 48_000), at(16_000));
        assert_eq!(SamplePos::from_frames(1, 48_000), at(0));
        assert_eq!(SamplePos::from_frames(2, 48_000), at(1));
        assert_eq!(SamplePos::from_frames(44_100, 44_100), at(16_000));
        assert_eq!(SamplePos::from_frames(1, 8_000), at(2));
    }

    #[test]
    fn slice_refuses_a_span_before_the_origin() {
        let mut window = Window::new();
        window.push(&[1.0, 2.0, 3.0]).expect("room");
        window.trim_before(at(2));
        assert_eq!(
            window.slice(span(1, 3)),
            Err(WindowError::BeforeOrigin {
                start: at(1),
                origin: at(2)
            })
        );
    }

    #[test]
    fn slice_refuses_a_span_past_the_end() {
        let mut window = Window::new();
        window.push(&[1.0, 2.0, 3.0]).expect("room");
        assert_eq!(
            window.slice(span(0, 4)),
            Err(WindowError::PastEnd {
                end: at(4),
                available_end: at(3)
            })
        );
    }

    #[test]
    fn a_window_holds_a_whole_region_and_its_margins() {
        let longest = 25 * u64::from(RATE) + IDLE_MARGIN + 2 * u64::from(RATE);
        assert!(WINDOW_LIMIT >= 2 * longest);
    }

    #[test]
    fn a_window_with_a_sample_is_not_empty() {
        let mut window = Window::new();
        assert!(window.is_empty());
        window.push(&[0.0]).expect("room");
        assert!(!window.is_empty());
    }

    #[test]
    fn trimming_past_the_end_empties_the_window() {
        let mut window = Window::new();
        window.push(&[1.0, 2.0, 3.0]).expect("room");
        window.trim_before(at(10));
        assert!(window.is_empty());
        assert_eq!(window.origin(), at(3));
        assert_eq!(window.end(), at(3));
    }

    #[test]
    fn trimming_backwards_changes_nothing() {
        let mut window = Window::new();
        window.push(&[1.0, 2.0, 3.0]).expect("room");
        window.trim_before(at(2));
        window.trim_before(at(1));
        assert_eq!(window.origin(), at(2));
        assert_eq!(window.len(), 1);
    }

    #[test]
    fn an_idle_trim_keeps_the_margin() {
        assert_eq!(trim_target(None, SamplePos::ZERO), SamplePos::ZERO);
        assert_eq!(trim_target(None, at(160_000)), at(128_000));
    }

    #[test]
    fn a_speaking_region_holds_the_window_at_its_start() {
        assert_eq!(trim_target(Some(at(68_000)), at(480_000)), at(68_000));
        assert_eq!(trim_target(Some(at(640_000)), at(480_000)), at(480_000));
    }
}

#[cfg(kani)]
mod verification {
    use super::*;

    fn any_span() -> Span {
        let start: u64 = kani::any();
        let end: u64 = kani::any();
        kani::assume(start <= end);
        Span {
            start: SamplePos::new(start),
            end: SamplePos::new(end),
        }
    }

    #[kani::proof]
    fn sample_range_bounds() {
        let span = any_span();
        let available = SamplePos::new(kani::any());
        let clamped = span.clamped(available);
        assert!(clamped.start() <= clamped.end());
        assert!(clamped.end() <= available);
    }

    #[kani::proof]
    fn spans_overlap_when_they_share_a_sample() {
        let (a, b) = (any_span(), any_span());
        let at = SamplePos::new(kani::any());
        let holds = |span: Span| span.start() <= at && at < span.end();
        if holds(a) && holds(b) {
            assert!(a.overlaps(b) && b.overlaps(a));
        }
        if a.overlaps(b) {
            assert!(holds_start(a, b) && !a.is_empty() && !b.is_empty());
        }
        let hull = a.hull(b);
        assert!(hull.start() <= a.start() && b.end() <= hull.end());
    }

    fn holds_start(a: Span, b: Span) -> bool {
        let at = a.start().max(b.start());
        at < a.end() && at < b.end()
    }

    #[kani::proof]
    fn a_placed_span_lies_inside_its_region() {
        let region = any_span();
        let placed = any_span().within(region);
        assert!(region.start() <= placed.start());
        assert!(placed.start() <= placed.end() && placed.end() <= region.end());
    }

    #[kani::proof]
    fn sample_range_monotonic() {
        let first = any_span();
        let second = any_span();
        let available = SamplePos::new(kani::any());
        let a = first.clamped(available);
        let b = second.clamped(available);
        if first.start() <= second.start() {
            assert!(a.start() <= b.start());
        }
        if first.end() <= second.end() {
            assert!(a.end() <= b.end());
        }
    }
}
