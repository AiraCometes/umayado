use std::io;

pub use crate::core::SPEECH_PAD_MS;
use crate::core::speakers::{Recognition, Token, Turn, has_internal_sentence_boundary};
use crate::core::{SamplePos, Span, Utterance, Window, WindowError, trim_target};
use crate::decode::{AudioSource, Damage, DecodeError};
use crate::engine::{
    CancelFlag, Detection, Diarization, EngineError, ModeRecognition, Model, RecognitionMode,
    VadOptions,
};

/// How long silence must last to end a region.
pub const MIN_SILENCE_MS: i32 = 600;
/// The longest a region may be, which bounds the window.
pub const MAX_SPEECH_S: f64 = 25.0;
/// Samples gathered before each push to the VAD: half a second.
///
/// Every push makes libspeech run the model on its threads, so pushing each
/// decoded packet of a few hundred samples pays that handoff dozens of times
/// a second.
const PUSH_SAMPLES: usize = 8_000;

/// Where a finished utterance goes, in the order the VAD gave it.
pub trait Sink {
    /// Receives one recognized utterance.
    ///
    /// # Errors
    ///
    /// Returns an error when the destination cannot take it, which stops the
    /// run before more recognition is spent.
    fn utterance(&mut self, utterance: &Utterance) -> io::Result<()>;
}

impl Sink for Vec<Utterance> {
    fn utterance(&mut self, utterance: &Utterance) -> io::Result<()> {
        self.push(utterance.clone());
        Ok(())
    }
}

/// What a finished run produced, without the text.
#[derive(Debug, Default)]
pub struct Transcript {
    /// How many utterances were emitted.
    pub count: usize,
    /// Where the audio ended on the 16 kHz timeline, which is its length.
    pub length: SamplePos,
    /// What the decoder had to skip.
    pub damage: Option<Damage>,
    pub max_window_samples: u64,
}

/// Why the run stopped.
#[derive(Debug)]
pub enum PipelineError {
    /// The audio could not be read.
    Decode(DecodeError),
    /// The engine refused a request.
    Engine(EngineError),
    /// The audio track held no samples.
    EmptyAudio { damaged: bool },
    /// The audio held no speech.
    NoSpeech { damaged: bool },
    /// The window did not hold a span a region needed.
    Window(WindowError),
    /// The VAD kept a region open until the window reached its limit.
    RegionUnfinished {
        /// Samples the window held.
        limit: u64,
    },
    /// The destination could not take an utterance.
    Output(io::Error),
    /// Cancellation was requested while a request was running.
    Cancelled,
}

impl From<DecodeError> for PipelineError {
    fn from(error: DecodeError) -> Self {
        Self::Decode(error)
    }
}

impl From<io::Error> for PipelineError {
    fn from(error: io::Error) -> Self {
        Self::Output(error)
    }
}

impl From<EngineError> for PipelineError {
    fn from(error: EngineError) -> Self {
        Self::Engine(error)
    }
}

impl From<WindowError> for PipelineError {
    fn from(error: WindowError) -> Self {
        match error {
            WindowError::Full { limit } => Self::RegionUnfinished { limit },
            error => Self::Window(error),
        }
    }
}

/// Runs the whole pipeline for `source`.
///
/// Each decoded chunk goes to the window and to the VAD, every region the VAD
/// then gives is recognized from the window, and the window is trimmed to what
/// the next region can still need, so its length is bounded by
/// [`MAX_SPEECH_S`] plus the VAD's own margins rather than by the file. A VAD
/// that keeps a region open past the window's limit stops the run, since
/// dropping samples to stay under it would lose a later region's audio.
///
/// # Errors
///
/// Returns a [`PipelineError`] when the audio cannot be read, the engine fails,
/// the audio is empty, or no speech was found.
pub fn run(
    source: &mut AudioSource,
    asr: &Model,
    vad: &Model,
    sink: &mut dyn Sink,
    progress: &mut dyn FnMut(SamplePos, Option<SamplePos>),
) -> Result<Transcript, PipelineError> {
    run_with(source, vad, &mut Plain { asr, sink }, progress)
}

pub(crate) struct Region<'a> {
    pub index: usize,
    pub ordinal: usize,
    pub span: Span,
    pub pushed: SamplePos,
    pub at_end: bool,
    pub samples: &'a [f32],
}

pub(crate) trait Regions {
    fn pushed(&mut self, _samples: &[f32]) -> Result<(), PipelineError> {
        Ok(())
    }
    fn ended(&mut self) -> Result<(), PipelineError> {
        Ok(())
    }
    fn stopped(&self) -> bool {
        false
    }
    fn region(&mut self, region: Region<'_>) -> Result<bool, PipelineError>;
    fn finish(&mut self) -> io::Result<()> {
        Ok(())
    }
}

struct Plain<'a> {
    asr: &'a Model,
    sink: &'a mut dyn Sink,
}

impl Regions for Plain<'_> {
    fn region(&mut self, region: Region<'_>) -> Result<bool, PipelineError> {
        let text = recognise(self.asr, region.samples)?;
        if text.trim().is_empty() {
            return Ok(false);
        }
        self.sink.utterance(&Utterance {
            index: region.index,
            span: region.span,
            text,
        })?;
        Ok(true)
    }
}

pub(crate) fn run_with(
    source: &mut AudioSource,
    vad: &Model,
    regions: &mut dyn Regions,
    progress: &mut dyn FnMut(SamplePos, Option<SamplePos>),
) -> Result<Transcript, PipelineError> {
    let options = VadOptions {
        min_silence_ms: MIN_SILENCE_MS,
        pad_ms: SPEECH_PAD_MS,
        max_speech_s: MAX_SPEECH_S,
    };
    run_detected(source, Detection::start(vad, options)?, regions, progress)
}

pub(crate) trait Detector {
    fn push(&mut self, samples: &[f32]) -> Result<(), EngineError>;
    fn end(&mut self) -> Result<(), EngineError>;
    fn region_count(&self) -> usize;
    fn region(&self, index: usize) -> Result<Span, EngineError>;
    fn speaking_start(&self) -> Option<SamplePos>;
}

impl Detector for Detection<'_> {
    fn push(&mut self, samples: &[f32]) -> Result<(), EngineError> {
        Detection::push(self, samples)
    }

    fn end(&mut self) -> Result<(), EngineError> {
        Detection::end(self)
    }

    fn region_count(&self) -> usize {
        Detection::region_count(self)
    }

    fn region(&self, index: usize) -> Result<Span, EngineError> {
        Detection::region(self, index)
    }

    fn speaking_start(&self) -> Option<SamplePos> {
        Detection::speaking_start(self)
    }
}

pub(crate) trait Diarizer {
    fn push(&mut self, samples: &[f32]) -> Result<(), EngineError>;
    fn end(&mut self) -> Result<(), EngineError>;
    fn settled_turn_count(&self) -> Result<usize, EngineError>;
    fn turn(&self, index: usize) -> Result<Turn, EngineError>;
    fn settled(&self) -> Option<SamplePos> {
        None
    }
    fn earliest_speaking(&self) -> Option<SamplePos> {
        None
    }
}

impl Diarizer for Diarization<'_> {
    fn push(&mut self, samples: &[f32]) -> Result<(), EngineError> {
        Diarization::push(self, samples)
    }

    fn end(&mut self) -> Result<(), EngineError> {
        Diarization::end(self)
    }

    fn settled_turn_count(&self) -> Result<usize, EngineError> {
        self.segment_count()
    }

    fn turn(&self, index: usize) -> Result<Turn, EngineError> {
        self.segment(index)
            .map(|(span, speaker)| Turn { span, speaker })
    }

    fn settled(&self) -> Option<SamplePos> {
        Diarization::settled(self)
    }

    fn earliest_speaking(&self) -> Option<SamplePos> {
        Diarization::earliest_speaking(self)
    }
}

pub(crate) fn run_detected(
    source: &mut AudioSource,
    detection: impl Detector,
    regions: &mut dyn Regions,
    progress: &mut dyn FnMut(SamplePos, Option<SamplePos>),
) -> Result<Transcript, PipelineError> {
    let mut pass = Pass {
        detection,
        window: Window::new(),
        pushed: SamplePos::ZERO,
        next_region: 0,
        transcript: Transcript::default(),
    };
    let mut chunk = Vec::new();

    let mut more = true;
    while more {
        if regions.stopped() {
            return Err(PipelineError::Cancelled);
        }
        chunk.clear();
        while more && chunk.len() < PUSH_SAMPLES {
            more = source.read(&mut chunk)?;
        }
        if chunk.is_empty() {
            continue;
        }
        pass.push(&chunk)?;
        regions.pushed(&chunk)?;
        pass.emit(regions, false)?;
        pass.trim();
        progress(pass.pushed, source.duration());
    }

    if pass.pushed == SamplePos::ZERO {
        return Err(PipelineError::EmptyAudio {
            damaged: source.damage().is_some(),
        });
    }
    pass.detection.end()?;
    regions.ended()?;
    // The end releases the last region, whose audio is still in the window.
    pass.emit(regions, true)?;
    regions.finish()?;

    let mut transcript = pass.transcript;
    transcript.length = pass.pushed;
    transcript.damage = source.damage();
    if transcript.count == 0 {
        return Err(PipelineError::NoSpeech {
            damaged: transcript.damage.is_some(),
        });
    }
    Ok(transcript)
}

struct Pass<D> {
    detection: D,
    window: Window,
    pushed: SamplePos,
    next_region: usize,
    transcript: Transcript,
}

impl<D: Detector> Pass<D> {
    fn push(&mut self, chunk: &[f32]) -> Result<(), PipelineError> {
        self.window.push(chunk)?;
        self.transcript.max_window_samples = self
            .transcript
            .max_window_samples
            .max(self.window.len() as u64);
        self.detection.push(chunk)?;
        self.pushed = self.pushed.after(chunk.len() as u64);
        Ok(())
    }

    fn trim(&mut self) {
        let target = trim_target(self.detection.speaking_start(), self.pushed);
        self.window.trim_before(target);
    }

    fn emit(&mut self, regions: &mut dyn Regions, at_end: bool) -> Result<(), PipelineError> {
        while self.next_region < self.detection.region_count() {
            if regions.stopped() {
                return Err(PipelineError::Cancelled);
            }
            let span = self
                .detection
                .region(self.next_region)?
                .clamped(self.pushed);
            self.next_region += 1;
            if span.is_empty() {
                continue;
            }
            let samples = self.window.slice(span)?;
            if regions.region(Region {
                index: self.transcript.count,
                ordinal: self.next_region - 1,
                span,
                pushed: self.pushed,
                at_end,
                samples,
            })? {
                self.transcript.count += 1;
            }
        }
        Ok(())
    }
}

pub(crate) fn recognise(asr: &Model, samples: &[f32]) -> Result<String, PipelineError> {
    let request = asr.request()?;
    request.set_audio(samples)?;
    Ok(request.transcribe()?)
}

#[cfg(test)]
pub(crate) fn recognise_timed_cancellable(
    asr: &Model,
    region: &Region<'_>,
    cancel: Option<&CancelFlag>,
) -> Result<Recognition, PipelineError> {
    recognise_region(asr, region, RecognitionMode::Timed, false, cancel)
}

pub(crate) fn recognise_region(
    asr: &Model,
    region: &Region<'_>,
    mode: RecognitionMode<'_>,
    split_speakers: bool,
    cancel: Option<&CancelFlag>,
) -> Result<Recognition, PipelineError> {
    if cancel.is_some_and(CancelFlag::is_cancelled) {
        return Err(PipelineError::Cancelled);
    }
    match mode {
        RecognitionMode::Timed => timed_recognition(asr, region, cancel),
        RecognitionMode::Keywords(keywords) => {
            let request = asr.request()?;
            request.set_audio(region.samples)?;
            let text = match request
                .transcribe_mode(RecognitionMode::Keywords(keywords), cancel)
                .map_err(cancelled_or_engine)?
            {
                ModeRecognition::Keywords { text } | ModeRecognition::Timed { text, .. } => text,
            };
            drop(request);
            if split_speakers && has_internal_sentence_boundary(&text) {
                if cancel.is_some_and(CancelFlag::is_cancelled) {
                    return Err(PipelineError::Cancelled);
                }
                let timed = timed_recognition(asr, region, cancel)?;
                Ok(align_keyword_recognition(&text, &timed))
            } else {
                Ok(Recognition::from(text))
            }
        }
    }
}

fn timed_recognition(
    asr: &Model,
    region: &Region<'_>,
    cancel: Option<&CancelFlag>,
) -> Result<Recognition, PipelineError> {
    let request = asr.request()?;
    request.set_audio(region.samples)?;
    let (text, mut pieces) = match request
        .transcribe_mode(RecognitionMode::Timed, cancel)
        .map_err(cancelled_or_engine)?
    {
        ModeRecognition::Timed { text, pieces } => (text, pieces),
        ModeRecognition::Keywords { text } => (text, Vec::new()),
    };
    for (said, _) in &mut pieces {
        *said = said.within(region.span);
    }
    // The engine can give an empty leading token whose span starts where the
    // speech was first detected (for example 0.0..0.32 s). Keep that real
    // span on the first piece instead of dropping it with the empty text.
    if let Some(first) = pieces
        .iter()
        .position(|(_, piece)| !piece.trim().is_empty())
    {
        let leading = pieces[..first]
            .iter()
            .map(|(span, _)| *span)
            .reduce(Span::hull);
        if let Some(leading) = leading {
            pieces[first].0 = pieces[first].0.hull(leading);
        }
        if let Some(last) = pieces
            .iter()
            .rposition(|(_, piece)| !piece.trim().is_empty())
            && last >= first
        {
            let trailing = pieces[last + 1..]
                .iter()
                .map(|(span, _)| *span)
                .reduce(Span::hull);
            if let Some(trailing) = trailing {
                pieces[last].0 = pieces[last].0.hull(trailing);
            }
        }
    }
    Ok(Recognition::from_pieces(text, &pieces))
}

/// Keeps real timed token spans from `timed` while using `keyword_text`, the
/// text written with keywords. Only characters matched through a case-insensitive
/// alignment transfer a span, and inserted characters ride on the adjacent real
/// token. When alignment cannot map anything, no timestamp is invented.
fn align_keyword_recognition(keyword_text: &str, timed: &Recognition) -> Recognition {
    if timed.tokens().is_empty() || timed.text().is_empty() {
        return Recognition::from(keyword_text.to_owned());
    }
    if keyword_text.len() == timed.text().len() && keyword_text.eq_ignore_ascii_case(timed.text()) {
        return Recognition::new(keyword_text.to_owned(), timed.tokens().to_vec())
            .unwrap_or_else(|| Recognition::from(keyword_text.to_owned()));
    }
    let timed_spans = timed_tokens(timed);
    if timed_spans.is_empty() {
        return Recognition::from(keyword_text.to_owned());
    }
    let timed_chars: Vec<char> = timed.text().chars().collect();
    let keyword_chars: Vec<char> = keyword_text.chars().collect();
    if timed_chars.is_empty() || keyword_chars.is_empty() {
        return Recognition::from(keyword_text.to_owned());
    }
    let timed_owner = timed_char_owners(timed.text(), &timed_spans, timed_chars.len());
    let keyword_bytes = keyword_char_bytes(keyword_text);
    let mapping = if timed_chars.len().saturating_mul(keyword_chars.len()) <= 4_000_000 {
        ascii_lcs_mapping(&timed_chars, &keyword_chars)
    } else {
        vec![None; keyword_chars.len()]
    };
    let mut owners: Vec<Option<usize>> = vec![None; keyword_chars.len()];
    let mut any = false;
    for (keyword_index, mapped) in mapping.iter().enumerate() {
        if let Some(timed_index) = mapped
            && let Some(owner) = timed_owner[*timed_index]
        {
            owners[keyword_index] = Some(owner);
            any = true;
        }
    }
    // Keyword characters inserted in a changed hunk inherit the timed token(s)
    // deleted in that same hunk, so a changed reading keeps its real span.
    let mut index = 0;
    while index < keyword_chars.len() {
        if owners[index].is_some() {
            index += 1;
            continue;
        }
        let start = index;
        while index < keyword_chars.len() && owners[index].is_none() {
            index += 1;
        }
        let end = index;
        let previous_timed = mapping[..start].iter().rev().find_map(|mapped| *mapped);
        let next_timed = mapping[end..].iter().find_map(|mapped| *mapped);
        let from = previous_timed.map_or(0, |position| position + 1);
        let to = next_timed.unwrap_or(timed_chars.len());
        let mut counts: std::collections::BTreeMap<usize, usize> =
            std::collections::BTreeMap::new();
        for owner in timed_owner.iter().take(to).skip(from).flatten() {
            *counts.entry(*owner).or_default() += 1;
        }
        if let Some((&owner, _)) = counts
            .iter()
            .max_by_key(|&(&owner, &count)| (count, std::cmp::Reverse(owner)))
        {
            for slot in &mut owners[start..end] {
                *slot = Some(owner);
            }
        }
    }
    if !any {
        let span = timed_spans
            .iter()
            .map(|(_, span)| *span)
            .reduce(Span::hull)
            .unwrap_or_else(|| timed_spans[0].1);
        let end = keyword_text.len();
        if end == 0 {
            return Recognition::from(keyword_text.to_owned());
        }
        return Recognition::new(
            keyword_text.to_owned(),
            vec![Token {
                span,
                text_end: end,
            }],
        )
        .unwrap_or_else(|| Recognition::from(keyword_text.to_owned()));
    }
    let mut previous: Option<usize> = None;
    for owner in &mut owners {
        if owner.is_some() {
            previous = *owner;
        } else {
            *owner = previous;
        }
    }
    let mut next: Option<usize> = None;
    for owner in owners.iter_mut().rev() {
        if owner.is_some() {
            next = *owner;
        } else if next.is_some() {
            *owner = next;
        }
    }
    let fallback = owners.iter().flatten().copied().next().unwrap_or(0);
    let mut tokens = Vec::new();
    let mut index = 0;
    while index < keyword_chars.len() {
        let owner = owners[index].unwrap_or(fallback).min(timed_spans.len() - 1);
        let mut end = index;
        while end + 1 < keyword_chars.len()
            && owners[end + 1]
                .unwrap_or(fallback)
                .min(timed_spans.len() - 1)
                == owner
        {
            end += 1;
        }
        let text_end = keyword_bytes[end + 1];
        tokens.push(Token {
            span: timed_spans[owner].1,
            text_end,
        });
        index = end + 1;
    }
    Recognition::new(keyword_text.to_owned(), tokens)
        .unwrap_or_else(|| Recognition::from(keyword_text.to_owned()))
}

fn timed_tokens(timed: &Recognition) -> Vec<(std::ops::Range<usize>, Span)> {
    let text = timed.text();
    let mut pieces = Vec::new();
    let mut start = 0;
    for token in timed.tokens() {
        let end = token.text_end;
        if end > start
            && end <= text.len()
            && text.is_char_boundary(start)
            && text.is_char_boundary(end)
        {
            pieces.push((start..end, token.span));
        }
        start = end;
    }
    pieces
}

fn timed_char_owners(
    text: &str,
    pieces: &[(std::ops::Range<usize>, Span)],
    char_count: usize,
) -> Vec<Option<usize>> {
    let mut owners = vec![None; char_count];
    for (char_index, (start, _)) in text.char_indices().enumerate() {
        if char_index >= char_count {
            break;
        }
        owners[char_index] = pieces.iter().position(|(range, _)| range.contains(&start));
    }
    owners
}

fn keyword_char_bytes(text: &str) -> Vec<usize> {
    let mut bytes: Vec<usize> = text.char_indices().map(|(index, _)| index).collect();
    bytes.push(text.len());
    bytes
}

fn chars_match(left: char, right: char) -> bool {
    left == right || (left.is_ascii() && right.is_ascii() && left.eq_ignore_ascii_case(&right))
}

fn ascii_lcs_mapping(timed: &[char], keyword: &[char]) -> Vec<Option<usize>> {
    let (n, m) = (timed.len(), keyword.len());
    let mut dp = vec![vec![0_u32; m + 1]; n + 1];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            dp[i][j] = if chars_match(timed[i], keyword[j]) {
                dp[i + 1][j + 1].saturating_add(1)
            } else {
                dp[i + 1][j].max(dp[i][j + 1])
            };
        }
    }
    let mut mapping = vec![None; m];
    let (mut i, mut j) = (0, 0);
    while i < n && j < m {
        if chars_match(timed[i], keyword[j]) && dp[i][j] == dp[i + 1][j + 1].saturating_add(1) {
            mapping[j] = Some(i);
            i += 1;
            j += 1;
        } else if dp[i + 1][j] >= dp[i][j + 1] {
            i += 1;
        } else {
            j += 1;
        }
    }
    mapping
}

fn cancelled_or_engine(error: EngineError) -> PipelineError {
    if error.is_cancelled() {
        PipelineError::Cancelled
    } else {
        PipelineError::Engine(error)
    }
}

#[cfg(test)]
mod tests {
    use super::MAX_SPEECH_S;
    use umayado_core::RATE;
    use umayado_ui_model::review::CUT_SAMPLES;

    #[test]
    fn cut_samples_stays_half_a_second_below_max_speech() {
        let cut_s = CUT_SAMPLES as f64 / f64::from(RATE);
        assert_eq!(cut_s, MAX_SPEECH_S - 0.5);
    }
}

#[cfg(test)]
mod b9_tests {
    use super::*;

    fn span(start: u64, end: u64) -> Span {
        Span::new(SamplePos::new(start), SamplePos::new(end)).expect("span")
    }

    #[test]
    fn case_only_equal_byte_length_keeps_every_original_token_and_span() {
        let pieces = vec![
            (span(10, 20), "彼".to_owned()),
            (span(20, 30), "は".to_owned()),
            (span(30, 40), "w".to_owned()),
            (span(40, 50), "i".to_owned()),
            (span(50, 60), "-".to_owned()),
            (span(60, 70), "f".to_owned()),
            (span(70, 80), "i".to_owned()),
            (span(80, 90), "。".to_owned()),
        ];
        let timed = Recognition::from_pieces("彼はwi-fi。".to_owned(), &pieces);
        assert!(!timed.tokens().is_empty());
        let aligned = align_keyword_recognition("彼はWi-Fi。", &timed);
        assert_eq!(aligned.text(), "彼はWi-Fi。");
        assert_eq!(aligned.tokens(), timed.tokens());
    }

    #[test]
    fn changed_reading_keeps_real_spans_and_never_invents_one() {
        let pieces = vec![
            (span(100, 120), "彼".to_owned()),
            (span(120, 140), "は".to_owned()),
            (span(140, 180), "はーす".to_owned()),
            (span(180, 200), "。".to_owned()),
        ];
        let timed = Recognition::from_pieces("彼ははーす。".to_owned(), &pieces);
        let aligned = align_keyword_recognition("彼はHaas。", &timed);
        assert_eq!(aligned.text(), "彼はHaas。");
        let allowed: Vec<Span> = timed.tokens().iter().map(|token| token.span).collect();
        let mut at = 0;
        for token in aligned.tokens() {
            assert!(token.text_end > at);
            assert!(aligned.text().is_char_boundary(token.text_end));
            assert!(
                allowed.contains(&token.span),
                "invented span {:?}",
                token.span
            );
            at = token.text_end;
        }
        assert!(aligned.text()[at..].trim().is_empty());
        assert!(
            aligned
                .tokens()
                .iter()
                .any(|token| token.span == span(140, 180)),
            "changed reading lost its real span"
        );
    }

    #[test]
    fn untimed_result_stays_untimed() {
        let timed = Recognition::from("彼はwi-fi。".to_owned());
        let aligned = align_keyword_recognition("彼はWi-Fi。", &timed);
        assert_eq!(aligned.text(), "彼はWi-Fi。");
        assert!(aligned.tokens().is_empty());
    }
}
