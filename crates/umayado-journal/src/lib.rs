//! The recognition journal's wire format, frame codec and read-only reader.

#![forbid(unsafe_code)]

use std::fmt;
use std::io::{self, Read, Seek, SeekFrom};

use sha2::{Digest, Sha256};
use umayado_core::speakers::{Recognition, Token, Turn};
use umayado_core::{SamplePos, Span};
use umayado_ui_model::protocol::SkippedAudio;

mod reading;
pub use reading::{Damaged, EndingSummary, ReadError, Recognised, read_recognition};

pub type Hash = [u8; 32];
const MAGIC: &[u8; 8] = b"UMAYADO1";
pub const HEADER_LEN: u64 = 88;
pub const RECORD_FIELDS: usize = 64;
pub const TURN_FIELDS: usize = 28;
pub const TOKEN_FIELDS: usize = 24;
const MAX_TEXT: usize = 16 * 1024 * 1024;
const ENDING_MARK: [u8; 8] = [0xff; 8];
const ENDING_FIELDS: usize = size_of::<[u64; 5]>() + size_of::<u8>();

#[derive(Debug)]
struct FormatFault(String);

impl fmt::Display for FormatFault {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl std::error::Error for FormatFault {}

pub fn mismatch(reason: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, FormatFault(reason.to_owned()))
}

pub fn mismatch_reason(error: &io::Error) -> Option<&str> {
    error
        .get_ref()?
        .downcast_ref::<FormatFault>()
        .map(|fault| fault.0.as_str())
}

pub fn header(identity: Hash, nonce: &[u8; 16]) -> Vec<u8> {
    let mut bytes = MAGIC.to_vec();
    bytes.extend_from_slice(&identity);
    bytes.extend_from_slice(nonce);
    bytes.extend_from_slice(&Sha256::digest(&bytes));
    bytes
}

pub fn parse_header(bytes: &[u8]) -> Option<(Hash, [u8; 16])> {
    let header = bytes.get(..HEADER_LEN as usize)?;
    if &header[..8] != MAGIC || Sha256::digest(&header[..56]).as_slice() != &header[56..] {
        return None;
    }
    let identity = std::array::from_fn(|index| header[8 + index]);
    let nonce = std::array::from_fn(|index| header[40 + index]);
    Some((identity, nonce))
}

pub fn end_without_zero_padding<R: Read + Seek>(source: &mut R) -> io::Result<u64> {
    let len = source.seek(SeekFrom::End(0))?;
    if len <= HEADER_LEN {
        return Ok(len);
    }
    let mut at = len;
    let mut chunk = [0_u8; 8 * 1024];
    while at > HEADER_LEN {
        let size = (at - HEADER_LEN).min(chunk.len() as u64) as usize;
        at -= size as u64;
        source.seek(SeekFrom::Start(at))?;
        source.read_exact(&mut chunk[..size])?;
        if let Some(position) = chunk[..size].iter().rposition(|byte| *byte != 0) {
            return Ok(at + position as u64 + 1);
        }
    }
    Ok(HEADER_LEN)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Ending {
    pub count: u64,
    pub length: SamplePos,
    pub max_window_samples: u64,
    pub damage: Option<SkippedAudio>,
}

impl Ending {
    pub fn encode(&self) -> Vec<u8> {
        let mut bytes = ENDING_MARK.to_vec();
        for number in [self.count, self.length.index(), self.max_window_samples] {
            bytes.extend_from_slice(&number.to_le_bytes());
        }
        match self.damage {
            None => {
                bytes.push(0);
                bytes.extend_from_slice(&0_u64.to_le_bytes());
                bytes.extend_from_slice(&0_u64.to_le_bytes());
            }
            Some(damage) => {
                bytes.push(1);
                bytes.extend_from_slice(&damage.count.to_le_bytes());
                bytes.extend_from_slice(&damage.first_at.index().to_le_bytes());
            }
        }
        bytes
    }

    fn decode(body: &[u8]) -> io::Result<Self> {
        let number = |at: usize| u64::from_le_bytes(std::array::from_fn(|i| body[at + i]));
        let damage = match body[24] {
            0 if number(25) == 0 && number(33) == 0 => None,
            1 if number(25) > 0 => Some(SkippedAudio {
                count: number(25),
                first_at: SamplePos::new(number(33)),
            }),
            _ => return Err(mismatch("復旧ファイルの終了情報が不正です")),
        };
        Ok(Self {
            count: number(0),
            length: SamplePos::new(number(8)),
            max_window_samples: number(16),
            damage,
        })
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct Boundary {
    pub ordinal: u64,
    pub span: Span,
    pub pushed: SamplePos,
    pub audio: Hash,
}

impl Boundary {
    pub fn encode(&self, bytes: &mut Vec<u8>) {
        for number in [
            self.ordinal,
            self.span.start().index(),
            self.span.end().index(),
            self.pushed.index(),
        ] {
            bytes.extend_from_slice(&number.to_le_bytes());
        }
        bytes.extend_from_slice(&self.audio);
    }

    pub fn decode(bytes: [u8; RECORD_FIELDS]) -> Option<Self> {
        let [ordinal, start, end, pushed] =
            std::array::from_fn(|i| u64::from_le_bytes(std::array::from_fn(|j| bytes[8 * i + j])));
        let pushed = SamplePos::new(pushed);
        let span = Span::new(SamplePos::new(start), SamplePos::new(end))
            .filter(|span| !span.is_empty() && span.end() <= pushed)?;
        Some(Self {
            ordinal,
            span,
            pushed,
            audio: std::array::from_fn(|i| bytes[32 + i]),
        })
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct Record {
    pub boundary: Boundary,
    pub heard: Recognition,
}

impl Record {
    pub fn text(&self) -> &str {
        self.heard.text()
    }

    pub fn decode_timed(boundary: Boundary, timed: &[u8]) -> Option<Self> {
        let (count, rest) = timed.split_first_chunk()?;
        let size = usize::try_from(u32::from_le_bytes(*count))
            .ok()?
            .checked_mul(TOKEN_FIELDS)?;
        let (tokens, text) = rest.split_at_checked(size)?;
        let tokens = tokens
            .as_chunks::<TOKEN_FIELDS>()
            .0
            .iter()
            .map(|token| {
                let number = |at: usize| u64::from_le_bytes(std::array::from_fn(|i| token[at + i]));
                let span = Span::new(SamplePos::new(number(0)), SamplePos::new(number(8)))?;
                let region = boundary.span;
                (region.start() <= span.start() && span.end() <= region.end()).then_some(Token {
                    span,
                    text_end: usize::try_from(number(16)).ok()?,
                })
            })
            .collect::<Option<_>>()?;
        let text = std::str::from_utf8(text).ok()?.to_owned();
        Some(Self {
            boundary,
            heard: Recognition::new(text, tokens)?,
        })
    }
}

pub fn encode_timed(heard: &Recognition, bytes: &mut Vec<u8>) {
    bytes.extend_from_slice(&(heard.tokens().len() as u32).to_le_bytes());
    for token in heard.tokens() {
        for number in [
            token.span.start().index(),
            token.span.end().index(),
            token.text_end as u64,
        ] {
            bytes.extend_from_slice(&number.to_le_bytes());
        }
    }
    bytes.extend_from_slice(heard.text().as_bytes());
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Settled {
    pub ordinal: u64,
    pub turn: Turn,
}

impl Settled {
    pub fn encode(&self) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(TURN_FIELDS);
        for number in [
            self.ordinal,
            self.turn.span.start().index(),
            self.turn.span.end().index(),
        ] {
            bytes.extend_from_slice(&number.to_le_bytes());
        }
        bytes.extend_from_slice(&self.turn.speaker.to_le_bytes());
        bytes
    }

    pub fn decode(bytes: [u8; TURN_FIELDS]) -> Option<Self> {
        let [ordinal, start, end] =
            std::array::from_fn(|i| u64::from_le_bytes(std::array::from_fn(|j| bytes[8 * i + j])));
        let span = Span::new(SamplePos::new(start), SamplePos::new(end))
            .filter(|span| !span.is_empty())?;
        Some(Self {
            ordinal,
            turn: Turn {
                span,
                speaker: u32::from_le_bytes(std::array::from_fn(|i| bytes[24 + i])),
            },
        })
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Text,
    Timed,
    Turns,
}

impl Kind {
    pub fn tag(self) -> u32 {
        match self {
            Self::Text => 0x0000_0000,
            Self::Timed => 0x5A5A_5A5A,
            Self::Turns => 0xA5A5_A5A5,
        }
    }

    pub fn read(tag: u32) -> Option<Self> {
        match tag {
            0x0000_0000 => Some(Self::Text),
            0x5A5A_5A5A => Some(Self::Timed),
            0xA5A5_A5A5 => Some(Self::Turns),
            _ => None,
        }
    }

    fn fields(self) -> usize {
        match self {
            Self::Text | Self::Timed => RECORD_FIELDS,
            Self::Turns => 0,
        }
    }
}

fn decode_turns(body: &[u8]) -> Option<Vec<Settled>> {
    if body.is_empty() {
        return None;
    }
    let mut turns = Vec::with_capacity(body.len() / TURN_FIELDS);
    let mut rest = body;
    while !rest.is_empty() {
        let (head, tail) = rest.split_first_chunk::<TURN_FIELDS>()?;
        turns.push(Settled::decode(*head)?);
        rest = tail;
    }
    Some(turns)
}

pub enum Frame {
    Record(Record),
    Turns(Vec<Settled>),
    Ending(Ending),
    Torn,
    Eof,
}

pub struct FrameReader {
    nonce: [u8; 16],
    known_written_end: u64,
}

impl FrameReader {
    pub fn new(nonce: [u8; 16], known_written_end: u64) -> Self {
        Self {
            nonce,
            known_written_end,
        }
    }

    pub fn nonce(&self) -> &[u8; 16] {
        &self.nonce
    }

    pub fn set_known_written_end(&mut self, end: u64) {
        self.known_written_end = end;
    }

    pub fn plain_checksum(&self, bytes: &[u8]) -> Hash {
        Sha256::new()
            .chain_update(self.nonce)
            .chain_update(bytes)
            .finalize()
            .into()
    }

    pub fn tagged_checksum(&self, kind: Kind, body: &[u8]) -> Hash {
        Sha256::new()
            .chain_update(self.nonce)
            .chain_update(kind.tag().to_le_bytes())
            .chain_update(body)
            .finalize()
            .into()
    }

    fn seal(&self, kind: Kind, body: &[u8]) -> Hash {
        if kind == Kind::Text {
            self.plain_checksum(body)
        } else {
            self.tagged_checksum(kind, body)
        }
    }

    fn checksum_matches_written_tail(
        &self,
        checksum_start: u64,
        expected: &Hash,
        stored: &[u8],
    ) -> bool {
        let Some(frame_end) = checksum_start.checked_add(expected.len() as u64) else {
            return false;
        };
        if frame_end <= self.known_written_end {
            return false;
        }
        let written = self.known_written_end.saturating_sub(checksum_start) as usize;
        written <= stored.len() && expected[..written] == stored[..written]
    }

    pub fn compose_frame(&self, kind: Kind, body: &[u8]) -> io::Result<Vec<u8>> {
        let Some(len) = body.len().checked_sub(kind.fields()) else {
            return Err(mismatch("復旧ファイルのフレーム長が不足しています"));
        };
        if len > MAX_TEXT {
            return Err(mismatch("認識結果が復旧ファイルの上限を超えています"));
        }
        let len = u32::try_from(len)
            .map_err(|_| mismatch("認識結果が復旧ファイルの上限を超えています"))?;
        let mut bytes = Vec::with_capacity(8 + body.len() + 32);
        bytes.extend_from_slice(&len.to_le_bytes());
        bytes.extend_from_slice(&(!len ^ kind.tag()).to_le_bytes());
        bytes.extend_from_slice(body);
        bytes.extend_from_slice(&self.seal(kind, body));
        Ok(bytes)
    }

    pub fn compose_ending(&self, ending: &Ending) -> Vec<u8> {
        let body = ending.encode();
        let mut bytes = body.clone();
        bytes.extend_from_slice(&self.plain_checksum(&body));
        bytes
    }

    pub fn read_frame<R: Read + Seek>(&mut self, source: &mut R) -> io::Result<Frame> {
        let offset = source.stream_position()?;
        if offset >= self.known_written_end {
            return Ok(Frame::Eof);
        }
        if offset.saturating_add(8) > self.known_written_end {
            return Ok(Frame::Torn);
        }
        let mut size = [0; 8];
        match source.read_exact(&mut size) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => return Ok(Frame::Torn),
            Err(error) => return Err(error),
        }
        if size == ENDING_MARK {
            return self.read_ending(source, offset);
        }
        let len = u32::from_le_bytes(std::array::from_fn(|i| size[i]));
        let check = u32::from_le_bytes(std::array::from_fn(|i| size[4 + i]));
        let kind = Kind::read(check ^ !len)
            .filter(|_| len as usize <= MAX_TEXT)
            .ok_or_else(|| mismatch("復旧ファイルのレコード長が不正です"))?;
        let body_len = kind.fields() + len as usize;
        let mut bytes = vec![0; body_len + 32];
        match source.read_exact(&mut bytes) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => return Ok(Frame::Torn),
            Err(error) => return Err(error),
        }
        let (body, checksum) = bytes.split_at(body_len);
        let expected = self.seal(kind, body);
        if expected.as_slice() != checksum {
            if self.checksum_matches_written_tail(offset + 8 + body_len as u64, &expected, checksum)
            {
                return Ok(Frame::Torn);
            }
            return Err(mismatch("復旧ファイルのレコードが破損しています"));
        }
        if kind == Kind::Turns {
            return decode_turns(body)
                .map(Frame::Turns)
                .ok_or_else(|| mismatch("復旧ファイルの話者の区間が不正です"));
        }
        let bytes: [u8; RECORD_FIELDS] = body
            .get(..RECORD_FIELDS)
            .and_then(|slice| slice.try_into().ok())
            .ok_or_else(|| mismatch("復旧ファイルの区間が不正です"))?;
        let boundary =
            Boundary::decode(bytes).ok_or_else(|| mismatch("復旧ファイルの区間が不正です"))?;
        let heard = &body[RECORD_FIELDS..];
        if kind == Kind::Timed {
            return Record::decode_timed(boundary, heard)
                .map(Frame::Record)
                .ok_or_else(|| mismatch("復旧ファイルの単語の時刻が不正です"));
        }
        let text = std::str::from_utf8(heard)
            .map_err(|_| mismatch("復旧ファイルの文字列が不正です"))?
            .to_owned();
        Ok(Frame::Record(Record {
            boundary,
            heard: Recognition::from(text),
        }))
    }

    fn read_ending<R: Read + Seek>(&mut self, source: &mut R, offset: u64) -> io::Result<Frame> {
        let mut bytes = [0_u8; ENDING_FIELDS + 32];
        match source.read_exact(&mut bytes) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => return Ok(Frame::Torn),
            Err(error) => return Err(error),
        }
        let (body, checksum) = bytes.split_at(ENDING_FIELDS);
        let mut authenticated = ENDING_MARK.to_vec();
        authenticated.extend_from_slice(body);
        let expected = self.plain_checksum(&authenticated);
        if expected.as_slice() != checksum {
            if self.checksum_matches_written_tail(
                offset + 8 + ENDING_FIELDS as u64,
                &expected,
                checksum,
            ) {
                return Ok(Frame::Torn);
            }
            return Err(mismatch("復旧ファイルの終了情報が破損しています"));
        }
        Ok(Frame::Ending(Ending::decode(body)?))
    }
}

#[cfg(kani)]
#[kani::proof]
#[kani::unwind(65)]
fn decoded_region_is_nonempty_and_already_read() {
    let bytes: [u8; RECORD_FIELDS] = kani::any();
    let field = |offset: usize| u64::from_le_bytes(std::array::from_fn(|i| bytes[offset + i]));
    let (start, end, pushed) = (field(8), field(16), field(24));
    let decoded = Boundary::decode(bytes);
    assert_eq!(decoded.is_some(), start < end && end <= pushed);
    if let Some(region) = decoded {
        assert_eq!(region.ordinal, field(0));
        assert_eq!(region.span.start().index(), start);
        assert_eq!(region.span.end().index(), end);
        assert_eq!(region.pushed.index(), pushed);
        assert!(region.audio == bytes[32..]);
    }
}

#[cfg(kani)]
#[kani::proof]
#[kani::unwind(29)]
fn decoded_turn_is_nonempty_and_the_one_saved() {
    let bytes: [u8; TURN_FIELDS] = kani::any();
    let field = |offset: usize| u64::from_le_bytes(std::array::from_fn(|i| bytes[offset + i]));
    let decoded = Settled::decode(bytes);
    assert_eq!(decoded.is_some(), field(8) < field(16));
    if let Some(settled) = decoded {
        assert_eq!(settled.ordinal, field(0));
        assert_eq!(settled.turn.span.start().index(), field(8));
        assert_eq!(settled.turn.span.end().index(), field(16));
        assert!(settled.turn.speaker.to_le_bytes() == bytes[24..]);
    }
}

#[cfg(kani)]
fn flipped_header_has_no_kind(kind: Kind, len: u32, flip: u32) {
    let check = !len ^ kind.tag();
    assert!(Kind::read(check ^ !(len ^ flip)).is_none());
    assert!(Kind::read((check ^ flip) ^ !len).is_none());
}

#[test]
fn saved_boundary_preserves_sample_positions_and_rejects_unread_audio() -> Result<(), &'static str>
{
    let boundary = Boundary {
        ordinal: 3,
        span: Span::new(SamplePos::new(16_000), SamplePos::new(24_000)).ok_or("invalid span")?,
        pushed: SamplePos::new(24_000),
        audio: [42; 32],
    };
    let mut bytes = Vec::new();
    boundary.encode(&mut bytes);
    let mut encoded: [u8; RECORD_FIELDS] = bytes.try_into().map_err(|_| "wrong frame size")?;
    assert_eq!(Boundary::decode(encoded), Some(boundary));
    encoded[24..32].copy_from_slice(&23_999_u64.to_le_bytes());
    assert!(Boundary::decode(encoded).is_none());
    Ok(())
}

#[cfg(kani)]
#[kani::proof]
fn no_single_bit_flip_in_header_aliases_another_frame_kind() {
    let len: u32 = kani::any();
    let bit: u32 = kani::any();
    kani::assume(bit < 32);
    let flip = 1_u32 << bit;
    flipped_header_has_no_kind(Kind::Text, len, flip);
    flipped_header_has_no_kind(Kind::Timed, len, flip);
    flipped_header_has_no_kind(Kind::Turns, len, flip);
}

#[cfg(test)]
mod tests;
