//! What the UI and its worker process say to each other over a pipe.
//!
//! A frame is a `u32` payload length and the payload: a tag byte and the
//! fields in order, all little-endian. Every message has one encoding, and a
//! payload that is not exactly one message is refused.

use std::marker::PhantomData;
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};

use umayado_core::speakers::{Recognition, Token, Turn};
use umayado_core::{SamplePos, Span};

use crate::eta::Progress;
use crate::projection::{Fact, HeardRegion, SettledTurns};
use crate::vocabulary::Vocabulary;

/// The longest payload. A length outside `1..=MAX_FRAME_BYTES` is refused
/// before anything is allocated for it.
pub const MAX_FRAME_BYTES: usize = 1_048_576;
const PREFIX_BYTES: usize = size_of::<u32>();

/// A path that is valid Unicode, so that the worker opens the very file the
/// user chose.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct JobPath(String);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NotUnicode(pub PathBuf);

impl TryFrom<PathBuf> for JobPath {
    type Error = NotUnicode;

    fn try_from(path: PathBuf) -> Result<Self, NotUnicode> {
        path.into_os_string()
            .into_string()
            .map(Self)
            .map_err(|path| NotUnicode(path.into()))
    }
}

impl From<String> for JobPath {
    fn from(path: String) -> Self {
        Self(path)
    }
}

impl JobPath {
    #[must_use]
    pub fn as_path(&self) -> &Path {
        Path::new(&self.0)
    }

    #[must_use]
    pub fn default_output(&self) -> Self {
        let output = self.as_path().with_extension("txt");
        Self(output.to_string_lossy().into_owned())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ModelChoice {
    File(JobPath),
    /// The model in `folder` that `selector` names, in the form that the CLI's
    /// `--model-id` takes.
    Managed {
        folder: JobPath,
        selector: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelSelection {
    pub asr: ModelChoice,
    pub vad: ModelChoice,
    pub diarization: Option<ModelChoice>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum JournalPlace {
    /// Beside the transcript, removed after publishing.
    BesideOutput,
    /// At the given path, kept after publishing.
    Kept(JobPath),
    /// At the given path, kept, and never written to the transcript by the worker.
    KeptUnpublished(JobPath),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JobSpec {
    pub input: JobPath,
    pub output: JobPath,
    pub models: ModelSelection,
    pub threads: NonZeroU32,
    pub journal: JournalPlace,
    pub vocabulary: Vocabulary,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HostCommand {
    Start(Box<JobSpec>),
    Pause,
    Cancel,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SkippedAudio {
    pub count: u64,
    pub first_at: SamplePos,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Summary {
    pub lines: u64,
    pub length: SamplePos,
    pub skipped: Option<SkippedAudio>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WorkerEvent {
    Ready,
    Progress(Progress),
    RegionHeard(HeardRegion),
    TurnsSettled(SettledTurns),
    /// The job stopped and its journal can be resumed.
    Paused,
    Cancelled,
    /// The transcript is in place.
    Finished(Summary),
    /// The job cannot run, with the reason to show.
    Refused(String),
}

impl WorkerEvent {
    #[must_use]
    pub fn into_fact(self) -> Option<Fact> {
        match self {
            Self::RegionHeard(region) => Some(Fact::RegionHeard(region)),
            Self::TurnsSettled(settled) => Some(Fact::TurnsSettled(settled)),
            Self::Finished(_) => Some(Fact::Finished),
            Self::Ready | Self::Progress(_) | Self::Paused | Self::Cancelled | Self::Refused(_) => {
                None
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TooLong;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DecodeError {
    /// The bytes end inside a frame, as when the worker died while writing.
    Truncated,
    Invalid(Invalid),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Invalid {
    /// The payload's length is 0 or over [`MAX_FRAME_BYTES`].
    FrameLength(u32),
    Tag(u8),
    /// A text is not UTF-8.
    Text,
    /// The fields need more bytes than the payload has, or fewer.
    PayloadLength,
    /// A span ends before it starts, or a token splits its text wrongly.
    Value,
}

pub trait Message: wire::Wire {}
impl Message for HostCommand {}
impl Message for WorkerEvent {}

/// Writes `message` as one frame.
///
/// # Errors
///
/// Returns [`TooLong`] when the payload would pass [`MAX_FRAME_BYTES`].
pub fn encode_frame<M: Message>(message: &M) -> Result<Vec<u8>, TooLong> {
    let mut frame = vec![0; PREFIX_BYTES];
    message.write(&mut frame)?;
    let length = frame.len() - PREFIX_BYTES;
    if length > MAX_FRAME_BYTES {
        return Err(TooLong);
    }
    let length = u32::try_from(length).map_err(|_| TooLong)?;
    frame[..PREFIX_BYTES].copy_from_slice(&length.to_le_bytes());
    Ok(frame)
}

/// Reads the frame at the start of `bytes` and says how many bytes it took.
///
/// # Errors
///
/// Returns [`DecodeError::Truncated`] when `bytes` ends inside the frame, and
/// [`DecodeError::Invalid`] when no more bytes could make it a message.
pub fn decode_frame<M: Message>(bytes: &[u8]) -> Result<(M, usize), DecodeError> {
    let (prefix, rest) = bytes.split_first_chunk().ok_or(DecodeError::Truncated)?;
    let length = payload_length(*prefix).map_err(DecodeError::Invalid)?;
    let payload = rest.get(..length).ok_or(DecodeError::Truncated)?;
    let message = decode_payload(payload).map_err(DecodeError::Invalid)?;
    Ok((message, PREFIX_BYTES + length))
}

fn payload_length(prefix: [u8; PREFIX_BYTES]) -> Result<usize, Invalid> {
    let length = u32::from_le_bytes(prefix);
    usize::try_from(length)
        .ok()
        .filter(|length| (1..=MAX_FRAME_BYTES).contains(length))
        .ok_or(Invalid::FrameLength(length))
}

fn decode_payload<W: wire::Wire>(mut payload: &[u8]) -> Result<W, Invalid> {
    let message = W::read(&mut payload)?;
    if payload.is_empty() {
        Ok(message)
    } else {
        Err(Invalid::PayloadLength)
    }
}

/// Cuts a byte stream into messages, whatever pieces it arrives in.
#[derive(Debug)]
pub struct FrameDecoder<M> {
    bytes: Vec<u8>,
    read: usize,
    message: PhantomData<M>,
}

impl<M> Default for FrameDecoder<M> {
    fn default() -> Self {
        Self {
            bytes: Vec::new(),
            read: 0,
            message: PhantomData,
        }
    }
}

impl<M: Message> FrameDecoder<M> {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(&mut self, bytes: &[u8]) {
        self.bytes.drain(..self.read);
        self.read = 0;
        self.bytes.extend_from_slice(bytes);
    }

    /// The next message, or `None` until more bytes arrive.
    ///
    /// # Errors
    ///
    /// Returns an [`Invalid`] when the stream is corrupt. Nothing after that
    /// can be trusted, so every later call returns it again.
    pub fn next_message(&mut self) -> Result<Option<M>, Invalid> {
        match decode_frame(&self.bytes[self.read..]) {
            Ok((message, used)) => {
                self.read += used;
                Ok(Some(message))
            }
            Err(DecodeError::Truncated) => Ok(None),
            Err(DecodeError::Invalid(invalid)) => Err(invalid),
        }
    }

    /// Call this at the end of the stream, once [`Self::next_message`] has no
    /// more to give.
    ///
    /// # Errors
    ///
    /// Returns [`DecodeError::Truncated`] when the stream ended inside a frame.
    pub fn finish(mut self) -> Result<(), DecodeError> {
        match self.next_message() {
            Err(invalid) => Err(DecodeError::Invalid(invalid)),
            Ok(None) if self.read == self.bytes.len() => Ok(()),
            Ok(_) => Err(DecodeError::Truncated),
        }
    }
}

mod wire {
    use std::num::NonZeroU32;

    use super::{
        HeardRegion, HostCommand, Invalid, JobPath, JobSpec, JournalPlace, ModelChoice,
        ModelSelection, Progress, Recognition, SamplePos, SettledTurns, SkippedAudio, Span,
        Summary, Token, TooLong, Turn, Vocabulary, WorkerEvent,
    };

    pub trait Wire: Sized {
        fn write(&self, out: &mut Vec<u8>) -> Result<(), TooLong>;
        fn read(bytes: &mut &[u8]) -> Result<Self, Invalid>;
    }

    fn take<'a>(bytes: &mut &'a [u8], count: usize) -> Result<&'a [u8], Invalid> {
        let (taken, rest) = bytes
            .split_at_checked(count)
            .ok_or(Invalid::PayloadLength)?;
        *bytes = rest;
        Ok(taken)
    }

    macro_rules! integers {
        ($($integer:ty),*) => {$(
            impl Wire for $integer {
                fn write(&self, out: &mut Vec<u8>) -> Result<(), TooLong> {
                    out.extend_from_slice(&self.to_le_bytes());
                    Ok(())
                }

                fn read(bytes: &mut &[u8]) -> Result<Self, Invalid> {
                    let (taken, rest) = bytes
                        .split_first_chunk()
                        .ok_or(Invalid::PayloadLength)?;
                    *bytes = rest;
                    Ok(Self::from_le_bytes(*taken))
                }
            }
        )*};
    }
    integers!(u8, u32, u64);

    macro_rules! fields {
        ($($name:ident { $($field:ident),* })*) => {$(
            impl Wire for $name {
                fn write(&self, out: &mut Vec<u8>) -> Result<(), TooLong> {
                    $(self.$field.write(out)?;)*
                    Ok(())
                }

                fn read(bytes: &mut &[u8]) -> Result<Self, Invalid> {
                    Ok(Self { $($field: Wire::read(bytes)?),* })
                }
            }
        )*};
    }
    impl Wire for NonZeroU32 {
        fn write(&self, out: &mut Vec<u8>) -> Result<(), TooLong> {
            self.get().write(out)
        }

        fn read(bytes: &mut &[u8]) -> Result<Self, Invalid> {
            NonZeroU32::new(u32::read(bytes)?).ok_or(Invalid::Value)
        }
    }

    fields! {
        ModelSelection { asr, vad, diarization }
        JobSpec { input, output, models, threads, journal, vocabulary }
        Progress { decoded, total, replayed }
        HeardRegion { span, heard }
        SettledTurns { turns, watermark }
        SkippedAudio { count, first_at }
        Summary { lines, length, skipped }
    }

    impl Wire for Vocabulary {
        fn write(&self, out: &mut Vec<u8>) -> Result<(), TooLong> {
            self.encode().write(out)
        }

        fn read(bytes: &mut &[u8]) -> Result<Self, Invalid> {
            let text = String::read(bytes)?;
            Self::decode(&text).map_err(|_| Invalid::Value)
        }
    }

    impl Wire for JournalPlace {
        fn write(&self, out: &mut Vec<u8>) -> Result<(), TooLong> {
            match self {
                Self::BesideOutput => {
                    out.push(0);
                    Ok(())
                }
                Self::Kept(path) => {
                    out.push(1);
                    path.write(out)
                }
                Self::KeptUnpublished(path) => {
                    out.push(2);
                    path.write(out)
                }
            }
        }

        fn read(bytes: &mut &[u8]) -> Result<Self, Invalid> {
            match u8::read(bytes)? {
                0 => Ok(Self::BesideOutput),
                1 => Wire::read(bytes).map(Self::Kept),
                2 => Wire::read(bytes).map(Self::KeptUnpublished),
                tag => Err(Invalid::Tag(tag)),
            }
        }
    }

    impl Wire for bool {
        fn write(&self, out: &mut Vec<u8>) -> Result<(), TooLong> {
            out.push(u8::from(*self));
            Ok(())
        }

        fn read(bytes: &mut &[u8]) -> Result<Self, Invalid> {
            match u8::read(bytes)? {
                0 => Ok(false),
                1 => Ok(true),
                tag => Err(Invalid::Tag(tag)),
            }
        }
    }

    impl<T: Wire> Wire for Option<T> {
        fn write(&self, out: &mut Vec<u8>) -> Result<(), TooLong> {
            self.is_some().write(out)?;
            if let Some(value) = self {
                value.write(out)?;
            }
            Ok(())
        }

        fn read(bytes: &mut &[u8]) -> Result<Self, Invalid> {
            bool::read(bytes)?.then(|| T::read(bytes)).transpose()
        }
    }

    pub(super) fn write_length(length: usize, out: &mut Vec<u8>) -> Result<(), TooLong> {
        let length = u32::try_from(length).map_err(|_| TooLong)?;
        length.write(out)
    }

    fn read_length(bytes: &mut &[u8]) -> Result<usize, Invalid> {
        usize::try_from(u32::read(bytes)?).map_err(|_| Invalid::PayloadLength)
    }

    impl<T: Wire> Wire for Vec<T> {
        fn write(&self, out: &mut Vec<u8>) -> Result<(), TooLong> {
            write_length(self.len(), out)?;
            for value in self {
                value.write(out)?;
            }
            Ok(())
        }

        fn read(bytes: &mut &[u8]) -> Result<Self, Invalid> {
            let count = read_length(bytes)?;
            let mut values = Vec::new();
            for _ in 0..count {
                values.push(T::read(bytes)?);
            }
            Ok(values)
        }
    }

    impl Wire for String {
        fn write(&self, out: &mut Vec<u8>) -> Result<(), TooLong> {
            write_length(self.len(), out)?;
            out.extend_from_slice(self.as_bytes());
            Ok(())
        }

        fn read(bytes: &mut &[u8]) -> Result<Self, Invalid> {
            let length = read_length(bytes)?;
            std::str::from_utf8(take(bytes, length)?)
                .map(str::to_owned)
                .map_err(|_| Invalid::Text)
        }
    }

    impl Wire for JobPath {
        fn write(&self, out: &mut Vec<u8>) -> Result<(), TooLong> {
            self.0.write(out)
        }

        fn read(bytes: &mut &[u8]) -> Result<Self, Invalid> {
            String::read(bytes).map(Self)
        }
    }

    impl Wire for SamplePos {
        fn write(&self, out: &mut Vec<u8>) -> Result<(), TooLong> {
            self.index().write(out)
        }

        fn read(bytes: &mut &[u8]) -> Result<Self, Invalid> {
            u64::read(bytes).map(Self::new)
        }
    }

    impl Wire for Span {
        fn write(&self, out: &mut Vec<u8>) -> Result<(), TooLong> {
            self.start().write(out)?;
            self.end().write(out)
        }

        fn read(bytes: &mut &[u8]) -> Result<Self, Invalid> {
            let (start, end) = (Wire::read(bytes)?, Wire::read(bytes)?);
            Self::new(start, end).ok_or(Invalid::Value)
        }
    }

    impl Wire for Turn {
        fn write(&self, out: &mut Vec<u8>) -> Result<(), TooLong> {
            self.span.write(out)?;
            self.speaker.write(out)
        }

        fn read(bytes: &mut &[u8]) -> Result<Self, Invalid> {
            Ok(Self {
                span: Wire::read(bytes)?,
                speaker: Wire::read(bytes)?,
            })
        }
    }

    impl Wire for Token {
        fn write(&self, out: &mut Vec<u8>) -> Result<(), TooLong> {
            self.span.write(out)?;
            (self.text_end as u64).write(out)
        }

        fn read(bytes: &mut &[u8]) -> Result<Self, Invalid> {
            Ok(Self {
                span: Wire::read(bytes)?,
                text_end: usize::try_from(u64::read(bytes)?).map_err(|_| Invalid::Value)?,
            })
        }
    }

    impl Wire for Recognition {
        fn write(&self, out: &mut Vec<u8>) -> Result<(), TooLong> {
            write_length(self.text().len(), out)?;
            out.extend_from_slice(self.text().as_bytes());
            write_length(self.tokens().len(), out)?;
            for token in self.tokens() {
                token.write(out)?;
            }
            Ok(())
        }

        fn read(bytes: &mut &[u8]) -> Result<Self, Invalid> {
            let text = String::read(bytes)?;
            Self::new(text, Wire::read(bytes)?).ok_or(Invalid::Value)
        }
    }

    impl Wire for ModelChoice {
        fn write(&self, out: &mut Vec<u8>) -> Result<(), TooLong> {
            match self {
                Self::File(path) => {
                    out.push(0);
                    path.write(out)
                }
                Self::Managed { folder, selector } => {
                    out.push(1);
                    folder.write(out)?;
                    selector.write(out)
                }
            }
        }

        fn read(bytes: &mut &[u8]) -> Result<Self, Invalid> {
            match u8::read(bytes)? {
                0 => Wire::read(bytes).map(Self::File),
                1 => Ok(Self::Managed {
                    folder: Wire::read(bytes)?,
                    selector: Wire::read(bytes)?,
                }),
                tag => Err(Invalid::Tag(tag)),
            }
        }
    }

    impl Wire for HostCommand {
        fn write(&self, out: &mut Vec<u8>) -> Result<(), TooLong> {
            match self {
                Self::Start(job) => {
                    out.push(1);
                    job.write(out)
                }
                Self::Pause => {
                    out.push(2);
                    Ok(())
                }
                Self::Cancel => {
                    out.push(3);
                    Ok(())
                }
            }
        }

        fn read(bytes: &mut &[u8]) -> Result<Self, Invalid> {
            match u8::read(bytes)? {
                1 => Wire::read(bytes).map(Box::new).map(Self::Start),
                2 => Ok(Self::Pause),
                3 => Ok(Self::Cancel),
                tag => Err(Invalid::Tag(tag)),
            }
        }
    }

    impl Wire for WorkerEvent {
        fn write(&self, out: &mut Vec<u8>) -> Result<(), TooLong> {
            match self {
                Self::Ready => {
                    out.push(1);
                    Ok(())
                }
                Self::Progress(progress) => {
                    out.push(2);
                    progress.write(out)
                }
                Self::RegionHeard(region) => {
                    out.push(3);
                    region.write(out)
                }
                Self::TurnsSettled(settled) => {
                    out.push(4);
                    settled.write(out)
                }
                Self::Paused => {
                    out.push(5);
                    Ok(())
                }
                Self::Cancelled => {
                    out.push(6);
                    Ok(())
                }
                Self::Finished(summary) => {
                    out.push(7);
                    summary.write(out)
                }
                Self::Refused(reason) => {
                    out.push(8);
                    reason.write(out)
                }
            }
        }

        fn read(bytes: &mut &[u8]) -> Result<Self, Invalid> {
            match u8::read(bytes)? {
                1 => Ok(Self::Ready),
                2 => Wire::read(bytes).map(Self::Progress),
                3 => Wire::read(bytes).map(Self::RegionHeard),
                4 => Wire::read(bytes).map(Self::TurnsSettled),
                5 => Ok(Self::Paused),
                6 => Ok(Self::Cancelled),
                7 => Wire::read(bytes).map(Self::Finished),
                8 => Wire::read(bytes).map(Self::Refused),
                tag => Err(Invalid::Tag(tag)),
            }
        }
    }
}

#[cfg(kani)]
mod proofs {
    use super::wire::Wire;
    use super::*;

    #[kani::proof]
    fn only_a_length_from_one_to_the_limit_is_taken() {
        let prefix: [u8; PREFIX_BYTES] = kani::any();
        let length = u32::from_le_bytes(prefix);
        match payload_length(prefix) {
            Ok(taken) => {
                assert!(taken == length as usize && (1..=MAX_FRAME_BYTES).contains(&taken))
            }
            Err(_) => assert!(length == 0 || length as usize > MAX_FRAME_BYTES),
        }
    }

    #[kani::proof]
    #[kani::unwind(21)]
    fn progress_comes_back_as_it_was_sent() {
        let sent = Progress {
            decoded: SamplePos::new(kani::any()),
            total: kani::any::<Option<u64>>().map(SamplePos::new),
            replayed: kani::any(),
        };
        let mut payload = Vec::with_capacity(19);
        assert!(sent.write(&mut payload).is_ok());
        assert!(decode_payload::<Progress>(&payload) == Ok(sent));
    }

    #[kani::proof]
    #[kani::unwind(18)]
    fn any_bytes_give_an_ordered_span_or_a_refusal() {
        let bytes: [u8; 17] = kani::any();
        let length: usize = kani::any();
        if length <= bytes.len() {
            match decode_payload::<Span>(&bytes[..length]) {
                Ok(span) => assert!(length == 16 && span.start() <= span.end()),
                Err(Invalid::Value) => assert!(length >= 16),
                Err(invalid) => assert!(length != 16 && invalid == Invalid::PayloadLength),
            }
        }
    }
}

#[cfg(test)]
#[path = "protocol_tests.rs"]
mod tests;
