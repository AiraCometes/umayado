use std::collections::VecDeque;
use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};
use umayado_ui_model::projection::{Fact, HeardRegion, Mode, SettledTurns};
use umayado_ui_model::protocol::SkippedAudio;

use crate::app::move_without_replacing;
use crate::core::{SamplePos, Span};
use crate::decode::Damage;
use crate::engine::{CancelFlag, STREAMING_MODE};
use crate::pipeline::{Diarizer, PipelineError, Region, Regions};
use crate::reading::{Damaged, EndingSummary, ReadError, Recognised};
use crate::speakers::{Labels, Recognition, Token, Turn, single_line};

type Hash = [u8; 32];
const MAGIC: &[u8; 8] = b"UMAYADO1";
const HEADER_LEN: u64 = 88;
const RECORD_FIELDS: usize = 64;
const TURN_FIELDS: usize = 28;
const TOKEN_FIELDS: usize = 24;
const MAX_TEXT: usize = 16 * 1024 * 1024;
const ENDING_MARK: [u8; 8] = [0xff; 8];
const ENDING_FIELDS: usize = size_of::<[u64; 5]>() + size_of::<u8>();

#[must_use]
pub fn journal_path(output: &Path) -> PathBuf {
    let mut name = output.as_os_str().to_os_string();
    name.push(".rsm");
    PathBuf::from(name)
}

pub(crate) fn file_hash(path: &Path) -> io::Result<Hash> {
    hash_file(&File::open(path)?)
}

pub(crate) fn hash_file(mut file: &File) -> io::Result<Hash> {
    let mut hash = Sha256::new();
    io::copy(&mut file, &mut hash)?;
    Ok(hash.finalize().into())
}

pub(crate) fn identity(output: &Path, files: [Hash; 5], threads: i32) -> io::Result<Hash> {
    let mut hash = Sha256::new();
    let parent = directory(output).canonicalize()?;
    hash.update(parent.as_os_str().as_encoded_bytes());
    hash.update([0]);
    if let Some(name) = output.file_name() {
        hash.update(name.as_encoded_bytes());
    }
    hash.update([0]);
    for file in files {
        hash.update(file);
    }
    hash.update(threads.to_le_bytes());
    Ok(hash.finalize().into())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Key {
    identity: Hash,
    layout: Layout,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Layout {
    Plain,
    Speakers,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Retention {
    Remove,
    Keep,
}

impl From<Hash> for Key {
    fn from(identity: Hash) -> Self {
        Self {
            identity,
            layout: Layout::Plain,
        }
    }
}

impl Key {
    pub(crate) fn with_speakers(plain: Hash, diarization: Hash) -> Self {
        let identity = Sha256::new()
            .chain_update(b"speakers\0")
            .chain_update(STREAMING_MODE.to_bytes_with_nul())
            .chain_update(plain)
            .chain_update(diarization)
            .finalize()
            .into();
        Self {
            identity,
            layout: Layout::Speakers,
        }
    }
}

fn directory(path: &Path) -> &Path {
    path.parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
}

#[cfg(unix)]
fn sync_directory(path: &Path) -> io::Result<()> {
    File::open(directory(path))?.sync_all()
}

#[cfg(not(unix))]
fn sync_directory(_path: &Path) -> io::Result<()> {
    Ok(())
}

#[derive(Debug)]
pub(crate) enum StateError {
    Busy,
    Unusable(String),
    Io(io::Error),
}

impl From<io::Error> for StateError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

#[derive(Debug)]
struct StateFault(String);

impl fmt::Display for StateFault {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl std::error::Error for StateFault {}

pub(crate) fn mismatch(reason: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, StateFault(reason.to_owned()))
}

pub(crate) fn state_reason(error: &io::Error) -> Option<&str> {
    error
        .get_ref()
        .and_then(|error| error.downcast_ref::<StateFault>())
        .map(|fault| fault.0.as_str())
}

fn state_read(error: io::Error) -> StateError {
    if error.kind() == io::ErrorKind::InvalidData {
        StateError::Unusable(error.to_string())
    } else {
        StateError::Io(error)
    }
}

fn header(identity: Hash, nonce: &[u8; 16]) -> Vec<u8> {
    let mut bytes = MAGIC.to_vec();
    bytes.extend_from_slice(&identity);
    bytes.extend_from_slice(nonce);
    bytes.extend_from_slice(&Sha256::digest(&bytes));
    bytes
}

fn is_regular(path: &Path) -> Result<bool, StateError> {
    match fs::symlink_metadata(path) {
        Ok(metadata) => Ok(metadata.is_file()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(StateError::Io(error)),
    }
}

fn create_journal(path: &Path, identity: Hash) -> Result<(), StateError> {
    #[cfg(windows)]
    let mut initial = tempfile::Builder::new().make_in(directory(path), |p| File::create_new(p))?;
    #[cfg(not(windows))]
    let mut initial = tempfile::NamedTempFile::new_in(directory(path))?;
    let mut storage = [std::mem::MaybeUninit::uninit(); 16];
    let nonce: &mut [u8; 16] = getrandom::fill_uninit(&mut storage)
        .map_err(io::Error::other)?
        .try_into()
        .map_err(io::Error::other)?;
    initial
        .write_all(&header(identity, nonce))
        .map_err(StateError::Io)?;
    initial.as_file().sync_all().map_err(StateError::Io)?;
    match move_without_replacing(initial.path(), path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Ok(()),
        Err(error) => Err(StateError::Io(error)),
    }
}

#[cfg(windows)]
const JOURNAL_ACCESS: u32 = 0x0012_0089 | 0x0012_0116 | 0x0001_0000;

fn open_journal_file(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true).write(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.access_mode(JOURNAL_ACCESS);
    }
    options.open(path)
}

fn open_file(path: &Path, identity: Hash) -> Result<File, StateError> {
    if is_regular(path)? {
        return open_journal_file(path).map_err(StateError::Io);
    }
    create_journal(path, identity)?;
    if !is_regular(path)? {
        return Err(StateError::Unusable(String::from(
            "復旧ファイルが通常のファイルではありません",
        )));
    }
    open_journal_file(path).map_err(StateError::Io)
}

struct LockedFile(File);

impl LockedFile {
    fn lock(file: File) -> Result<Self, StateError> {
        fs2::FileExt::try_lock_exclusive(&file).map_err(|error| {
            let contended = error.kind() == io::ErrorKind::WouldBlock
                || error.raw_os_error() == fs2::lock_contended_error().raw_os_error();
            if contended {
                StateError::Busy
            } else {
                StateError::Io(error)
            }
        })?;
        Ok(Self(file))
    }
}

impl std::ops::Deref for LockedFile {
    type Target = File;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl std::ops::DerefMut for LockedFile {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

impl Drop for LockedFile {
    fn drop(&mut self) {
        let _ = fs2::FileExt::unlock(&self.0);
    }
}

fn read_header(file: &mut File, identity: Hash) -> Result<[u8; 16], StateError> {
    let mut prior = [0; HEADER_LEN as usize];
    file.read_exact(&mut prior)
        .map_err(|error| match error.kind() {
            io::ErrorKind::UnexpectedEof => StateError::Unusable(String::from(
                "再開用ファイルのヘッダーが途中で切れています（このプログラムが作ったものではない可能性があります）",
            )),
            _ => StateError::Io(error),
        })?;
    if &prior[..8] != MAGIC || Sha256::digest(&prior[..56]).as_slice() != &prior[56..] {
        return Err(StateError::Unusable(String::from(
            "復旧ファイルの形式が壊れているか、このプログラムの再開用ファイルではありません",
        )));
    }
    let nonce = std::array::from_fn(|i| prior[40 + i]);
    let stored: Hash = std::array::from_fn(|i| prior[8 + i]);
    if stored != identity {
        return Err(StateError::Unusable(String::from(
            "前回の実行と入力ファイル・モデル・実行条件のどれかが違います",
        )));
    }
    Ok(nonce)
}

fn end_without_zero_padding(file: &mut File) -> io::Result<u64> {
    let len = file.seek(SeekFrom::End(0))?;
    if len <= HEADER_LEN {
        return Ok(len);
    }
    let mut at = len;
    let mut chunk = [0_u8; 8 * 1024];
    while at > HEADER_LEN {
        let size = (at - HEADER_LEN).min(chunk.len() as u64) as usize;
        at -= size as u64;
        file.seek(SeekFrom::Start(at))?;
        file.read_exact(&mut chunk[..size])?;
        if let Some(position) = chunk[..size].iter().rposition(|byte| *byte != 0) {
            return Ok(at + position as u64 + 1);
        }
    }
    Ok(HEADER_LEN)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Ending {
    pub count: u64,
    pub length: SamplePos,
    pub max_window_samples: u64,
    pub damage: Option<Damage>,
}

impl Ending {
    fn encode(&self) -> Vec<u8> {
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
            1 if number(25) > 0 => Some(Damage {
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
struct Boundary {
    ordinal: u64,
    span: Span,
    pushed: SamplePos,
    audio: Hash,
}

impl Boundary {
    fn encode(&self, bytes: &mut Vec<u8>) {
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

    fn decode(bytes: [u8; RECORD_FIELDS]) -> Option<Self> {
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
struct Record {
    boundary: Boundary,
    heard: Recognition,
}

impl Record {
    fn text(&self) -> &str {
        self.heard.text()
    }

    fn decode_timed(boundary: Boundary, timed: &[u8]) -> Option<Self> {
        let (count, rest) = timed.split_first_chunk()?;
        let size = usize::try_from(u32::from_le_bytes(*count))
            .ok()?
            .checked_mul(TOKEN_FIELDS)?;
        let (tokens, text) = rest.split_at_checked(size)?;
        let tokens = tokens
            .chunks_exact(TOKEN_FIELDS)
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

fn encode_timed(heard: &Recognition, bytes: &mut Vec<u8>) {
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
struct Settled {
    ordinal: u64,
    turn: Turn,
}

impl Settled {
    fn encode(&self) -> Vec<u8> {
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

    fn decode(bytes: [u8; TURN_FIELDS]) -> Option<Self> {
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
enum Kind {
    Text,
    Timed,
    Turns,
}

impl Kind {
    fn tag(self) -> u32 {
        match self {
            Self::Text => 0x0000_0000,
            Self::Timed => 0x5A5A_5A5A,
            Self::Turns => 0xA5A5_A5A5,
        }
    }

    fn read(tag: u32) -> Option<Self> {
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

fn plain_checksum(nonce: &[u8; 16], bytes: &[u8]) -> Hash {
    Sha256::new()
        .chain_update(nonce)
        .chain_update(bytes)
        .finalize()
        .into()
}

fn tagged_checksum(nonce: &[u8; 16], kind: Kind, body: &[u8]) -> Hash {
    Sha256::new()
        .chain_update(nonce)
        .chain_update(kind.tag().to_le_bytes())
        .chain_update(body)
        .finalize()
        .into()
}

fn decode_frame_body(kind: Kind, body: &[u8]) -> io::Result<Frame> {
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

enum Frame {
    Record(Record),
    Turns(Vec<Settled>),
    Ending(Ending),
    Torn,
    Eof,
}

pub(crate) struct Journal {
    file: LockedFile,
    path: PathBuf,
    nonce: [u8; 16],
    layout: Layout,
    audio: Sha256,
    replaying: bool,
    replayed: usize,
    pending_turns: VecDeque<Settled>,
    ending: Option<Ending>,
    known_written_end: u64,
}

impl Journal {
    pub(crate) fn open(path: PathBuf, key: impl Into<Key>) -> Result<Self, StateError> {
        let Key { identity, layout } = key.into();
        let mut file = LockedFile::lock(open_file(&path, identity)?)?;
        let nonce = read_header(&mut file, identity)?;
        // A previous sync may have failed even though the bytes are readable.
        file.sync_all().map_err(StateError::Io)?;
        sync_directory(&path).map_err(StateError::Io)?;
        Self::new(file, path, nonce, layout).map_err(StateError::Io)
    }

    fn probe(path: &Path, Key { identity, layout }: Key) -> Result<Option<Self>, StateError> {
        match fs::symlink_metadata(path) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Ok(metadata) if metadata.is_file() => {}
            Ok(_) => {
                return Err(StateError::Unusable(String::from(
                    "復旧ファイルが通常のファイルではありません",
                )));
            }
            Err(error) => return Err(StateError::Io(error)),
        }
        let file = open_journal_file(path).map_err(StateError::Io)?;
        let mut file = LockedFile::lock(file)?;
        let nonce = read_header(&mut file, identity)?;
        Self::new(file, path.to_path_buf(), nonce, layout)
            .map(Some)
            .map_err(StateError::Io)
    }

    fn new(
        mut file: LockedFile,
        path: PathBuf,
        nonce: [u8; 16],
        layout: Layout,
    ) -> io::Result<Self> {
        let known_written_end = end_without_zero_padding(&mut file)?;
        let replaying = known_written_end > HEADER_LEN;
        file.seek(SeekFrom::Start(HEADER_LEN))?;
        Ok(Self {
            file,
            path,
            nonce,
            layout,
            audio: Sha256::new(),
            replaying,
            replayed: 0,
            pending_turns: VecDeque::new(),
            ending: None,
            known_written_end,
        })
    }

    pub(crate) fn replayed(&self) -> usize {
        self.replayed
    }

    pub(crate) fn is_replaying(&self) -> bool {
        self.replaying
    }

    fn plain_checksum(&self, bytes: &[u8]) -> Hash {
        plain_checksum(&self.nonce, bytes)
    }

    fn tagged_checksum(&self, kind: Kind, body: &[u8]) -> Hash {
        tagged_checksum(&self.nonce, kind, body)
    }

    fn seal(&self, kind: Kind, body: &[u8]) -> Hash {
        if kind == Kind::Text {
            return self.plain_checksum(body);
        }
        self.tagged_checksum(kind, body)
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

    fn read_frame(&mut self) -> io::Result<Frame> {
        let offset = self.file.stream_position()?;
        if offset >= self.known_written_end {
            return Ok(Frame::Eof);
        }
        if offset.saturating_add(8) > self.known_written_end {
            return Ok(Frame::Torn);
        }
        let mut size = [0; 8];
        match self.file.read_exact(&mut size) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => return Ok(Frame::Torn),
            Err(error) => return Err(error),
        }
        if size == ENDING_MARK {
            return self.read_ending(offset);
        }
        let len = u32::from_le_bytes(std::array::from_fn(|i| size[i]));
        let check = u32::from_le_bytes(std::array::from_fn(|i| size[4 + i]));
        let kind = Kind::read(check ^ !len)
            .filter(|_| len as usize <= MAX_TEXT)
            .ok_or_else(|| mismatch("復旧ファイルのレコード長が不正です"))?;
        let body_len = kind.fields() + len as usize;
        let mut bytes = vec![0; body_len + 32];
        match self.file.read_exact(&mut bytes) {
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
        decode_frame_body(kind, body)
    }

    fn read_ending(&mut self, offset: u64) -> io::Result<Frame> {
        let mut bytes = [0_u8; ENDING_FIELDS + 32];
        match self.file.read_exact(&mut bytes) {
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

    fn append(
        &mut self,
        boundary: &Boundary,
        text: &str,
        sync: impl FnOnce(&File) -> io::Result<()>,
    ) -> io::Result<()> {
        let mut body = Vec::with_capacity(RECORD_FIELDS + text.len());
        boundary.encode(&mut body);
        body.extend_from_slice(text.as_bytes());
        self.write_frame(Kind::Text, &body)?;
        sync(&self.file)
    }

    fn write_frame(&mut self, kind: Kind, body: &[u8]) -> io::Result<()> {
        let len = body.len() - kind.fields();
        if len > MAX_TEXT {
            return Err(mismatch("認識結果が復旧ファイルの上限を超えています"));
        }
        let len = len as u32;
        let mut bytes = Vec::with_capacity(8 + body.len() + 32);
        bytes.extend_from_slice(&len.to_le_bytes());
        bytes.extend_from_slice(&(!len ^ kind.tag()).to_le_bytes());
        bytes.extend_from_slice(body);
        bytes.extend_from_slice(&self.seal(kind, body));
        self.file.write_all(&bytes)?;
        self.known_written_end = self.file.stream_position()?;
        Ok(())
    }

    fn append_ending(
        &mut self,
        ending: &Ending,
        sync: impl FnOnce(&File) -> io::Result<()>,
    ) -> io::Result<()> {
        let body = ending.encode();
        let mut bytes = body.clone();
        bytes.extend_from_slice(&self.plain_checksum(&body));
        self.file.write_all(&bytes)?;
        self.known_written_end = self.file.stream_position()?;
        sync(&self.file)
    }

    fn pushed(&mut self, samples: &[f32]) {
        self.audio.update((samples.len() as u64).to_le_bytes());
        let mut bytes = [0; 4096];
        for block in samples.chunks(bytes.len() / 4) {
            for (target, sample) in bytes.chunks_exact_mut(4).zip(block) {
                target.copy_from_slice(&sample.to_le_bytes());
            }
            self.audio.update(&bytes[..block.len() * 4]);
        }
    }

    fn cut(&mut self, offset: u64) -> io::Result<()> {
        self.file.set_len(offset)?;
        self.file.seek(SeekFrom::Start(offset))?;
        self.known_written_end = offset;
        self.file.sync_all()
    }

    fn replay(&mut self) -> io::Result<Option<Frame>> {
        if !self.pending_turns.is_empty() {
            return Err(mismatch("復旧ファイルと再計算した話者の区間が一致しません"));
        }
        if !self.replaying {
            return Ok(None);
        }
        let offset = self.file.stream_position()?;
        match self.read_frame()? {
            Frame::Torn => self.cut(offset)?,
            Frame::Eof => {}
            Frame::Ending(_) => {
                return Err(mismatch(
                    "復旧ファイルは前回の実行で完了していますが、音声区間をもう一度検出しました",
                ));
            }
            frame => return Ok(Some(frame)),
        }
        self.replaying = false;
        Ok(None)
    }

    #[cfg(all(test, not(miri)))]
    pub(crate) fn text(
        &mut self,
        region: Region<'_>,
        recognise: impl FnOnce(&[f32]) -> Result<String, PipelineError>,
    ) -> Result<bool, PipelineError> {
        self.heard(&region, |region| {
            recognise(region.samples).map(Recognition::from)
        })
    }

    #[cfg(all(test, not(miri)))]
    fn heard(
        &mut self,
        region: &Region<'_>,
        recognise: impl FnOnce(&Region<'_>) -> Result<Recognition, PipelineError>,
    ) -> Result<bool, PipelineError> {
        self.heard_recognition(region, recognise)
            .map(|heard| !heard.is_blank())
    }

    fn heard_recognition(
        &mut self,
        region: &Region<'_>,
        recognise: impl FnOnce(&Region<'_>) -> Result<Recognition, PipelineError>,
    ) -> Result<Recognition, PipelineError> {
        let boundary = Boundary {
            ordinal: region.ordinal as u64,
            span: region.span,
            pushed: region.pushed,
            audio: self
                .audio
                .clone()
                .chain_update([u8::from(region.at_end)])
                .finalize()
                .into(),
        };
        match self.replay()? {
            Some(Frame::Record(record)) if record.boundary == boundary => {
                self.replayed += 1;
                return Ok(record.heard);
            }
            Some(_) => {
                return Err(mismatch("復旧ファイルと再検出した音声区間が一致しません").into());
            }
            None => {}
        }
        let heard = recognise(region)?;
        if heard.tokens().is_empty() {
            self.append(&boundary, heard.text(), File::sync_all)?;
        } else {
            let mut body = Vec::new();
            boundary.encode(&mut body);
            encode_timed(&heard, &mut body);
            self.write_frame(Kind::Timed, &body)?;
            self.file.sync_all()?;
        }
        Ok(heard)
    }

    fn replay_or_append_turns(&mut self, turns: &[Settled]) -> io::Result<()> {
        if turns.is_empty() {
            return Ok(());
        }
        let mut next = 0;
        while next < turns.len() {
            if let Some(saved) = self.pending_turns.pop_front() {
                if saved != turns[next] {
                    return Err(mismatch("復旧ファイルと再計算した話者の区間が一致しません"));
                }
                next += 1;
                continue;
            }
            match self.replay()? {
                Some(Frame::Turns(batch)) => self.pending_turns.extend(batch),
                Some(_) => {
                    return Err(mismatch("復旧ファイルと再計算した話者の区間が一致しません"));
                }
                None => break,
            }
        }
        if next < turns.len() {
            let mut body = Vec::with_capacity((turns.len() - next) * TURN_FIELDS);
            for settled in &turns[next..] {
                body.extend_from_slice(&settled.encode());
            }
            self.write_frame(Kind::Turns, &body)?;
            self.file.sync_all()?;
        }
        Ok(())
    }

    fn finish(&mut self) -> io::Result<()> {
        if !self.pending_turns.is_empty() {
            return Err(mismatch(
                "再計算した話者の区間が復旧ファイルに記録された数より少なくなりました",
            ));
        }
        if !self.replaying {
            return Ok(());
        }
        let offset = self.file.stream_position()?;
        match self.read_frame()? {
            Frame::Record(_) => Err(mismatch(
                "再検出した音声区間が復旧ファイルに記録された数より少なくなりました",
            )),
            Frame::Turns(_) => Err(mismatch(
                "再計算した話者の区間が復旧ファイルに記録された数より少なくなりました",
            )),
            Frame::Ending(ending) => {
                self.ending = Some(ending);
                match self.read_frame()? {
                    Frame::Eof | Frame::Torn => Ok(()),
                    _ => Err(mismatch(
                        "復旧ファイルの終了情報の後ろに余分なデータがあります",
                    )),
                }
            }
            Frame::Torn => self.cut(offset),
            Frame::Eof => Ok(()),
        }
    }

    pub(crate) fn end(&mut self, ending: Ending) -> io::Result<()> {
        if let Some(stored) = self.ending {
            return if stored == ending {
                Ok(())
            } else {
                Err(mismatch("復旧ファイルの終了情報が今回の結果と一致しません"))
            };
        }
        self.append_ending(&ending, File::sync_all)?;
        self.ending = Some(ending);
        Ok(())
    }

    fn transcript_lines(
        &mut self,
        mut write: impl FnMut(&str) -> io::Result<()>,
    ) -> io::Result<usize> {
        let mut labels = match self.layout {
            Layout::Plain => None,
            Layout::Speakers => Some(Labels::new(&self.saved_turns()?)),
        };
        self.file.seek(SeekFrom::Start(HEADER_LEN))?;
        let mut count = 0;
        loop {
            match self.read_frame()? {
                Frame::Record(record) if record.heard.is_blank() => {}
                Frame::Record(record) => match &mut labels {
                    None => {
                        write(record.text())?;
                        count += 1;
                    }
                    Some(labels) => {
                        for line in labels.lines(record.boundary.span, &record.heard) {
                            write(&line)?;
                            count += 1;
                        }
                    }
                },
                Frame::Turns(_) => {}
                Frame::Ending(ending) => {
                    self.ending = Some(ending);
                    break;
                }
                Frame::Eof => break,
                Frame::Torn => {
                    return Err(mismatch("公開する復旧ファイルの末尾が途中です"));
                }
            }
        }
        Ok(count)
    }

    fn saved_turns(&mut self) -> io::Result<Vec<Turn>> {
        self.file.seek(SeekFrom::Start(HEADER_LEN))?;
        let mut turns = Vec::new();
        loop {
            match self.read_frame()? {
                Frame::Turns(batch) => {
                    turns.extend(batch.into_iter().map(|settled| settled.turn));
                }
                Frame::Record(_) => {}
                Frame::Ending(_) | Frame::Eof | Frame::Torn => return Ok(turns),
            }
        }
    }

    pub(crate) fn final_line_count(&mut self) -> io::Result<usize> {
        self.transcript_lines(|_| Ok(()))
    }

    fn stage_path(&self, output: &Path) -> PathBuf {
        let token: String = self
            .nonce
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        directory(output).join(format!(".umayado-{token}.txt"))
    }

    fn render_stage(&mut self, output: &Path) -> io::Result<PathBuf> {
        let stage = self.stage_path(output);
        match fs::remove_file(&stage) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        let mut writer = BufWriter::new(
            OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&stage)?,
        );
        let count = self.transcript_lines(|text| {
            writer.write_all(single_line(text).as_bytes())?;
            writer.write_all(b"\n")
        })?;
        if let Some(ending) = self.ending {
            if count as u64 != ending.count {
                return Err(mismatch(
                    "復旧ファイルの終了情報と記録された区間が一致しません",
                ));
            }
        }
        writer.flush()?;
        writer.get_ref().sync_all()?;
        Ok(stage)
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    pub(crate) fn publish(self, output: &Path) -> io::Result<()> {
        self.publish_with(output, Retention::Remove)
    }

    pub(crate) fn publish_with(mut self, output: &Path, retention: Retention) -> io::Result<()> {
        let stage = self.render_stage(output)?;
        move_without_replacing(&stage, output)?;
        sync_directory(output)?;
        if retention == Retention::Remove {
            let _ = self.discard();
            return Ok(());
        }
        Ok(())
    }

    pub(crate) fn discard(self) -> io::Result<()> {
        #[cfg(all(windows, not(miri)))]
        {
            crate::supervisor::delete_open_file(&self.file)?;
            Ok(())
        }
        #[cfg(any(not(windows), miri))]
        {
            let removed = match fs::remove_file(&self.path) {
                Ok(()) => Ok(()),
                Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
                Err(error) => Err(error),
            };
            let _ = sync_directory(&self.path);
            removed
        }
    }
}

impl fmt::Debug for Journal {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Journal")
            .field("path", &self.path)
            .finish_non_exhaustive()
    }
}

fn read_only_bytes(path: &Path) -> Result<Vec<u8>, ReadError> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows::Win32::Storage::FileSystem::{
            FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
        };
        options.share_mode(FILE_SHARE_READ.0 | FILE_SHARE_WRITE.0 | FILE_SHARE_DELETE.0);
    }
    let mut file = options.open(path).map_err(read_failure)?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes).map_err(read_failure)?;
    Ok(bytes)
}

fn read_failure(error: io::Error) -> ReadError {
    #[cfg(windows)]
    let busy = matches!(error.raw_os_error(), Some(32) | Some(33));
    #[cfg(not(windows))]
    let busy = {
        let _ = &error;
        false
    };
    if busy {
        ReadError::Busy
    } else {
        ReadError::Io(error)
    }
}

fn written_end(bytes: &[u8]) -> usize {
    let header = HEADER_LEN as usize;
    bytes[header..]
        .iter()
        .rposition(|byte| *byte != 0)
        .map_or(header, |position| header + position + 1)
}

fn torn_tail(
    expected: &Hash,
    stored: &[u8],
    checksum_start: usize,
    frame_end: usize,
    written_end: usize,
) -> bool {
    if frame_end <= written_end {
        return false;
    }
    let written = written_end.saturating_sub(checksum_start);
    written <= stored.len() && expected[..written] == stored[..written]
}

fn recognised(mode: Mode, mut facts: Vec<Fact>, ending: Option<Ending>) -> Recognised {
    let ending = ending.map(|ending| EndingSummary {
        length: ending.length,
        lines: ending.count,
        skipped: ending.damage.map(|damage| SkippedAudio {
            count: damage.count,
            first_at: damage.first_at,
        }),
    });
    if ending.is_some() {
        facts.push(Fact::Finished);
    }
    Recognised {
        mode,
        facts,
        ending,
    }
}

fn read_damage(
    reason: impl Into<String>,
    saw_turns: bool,
    facts: &[Fact],
    ending: Option<Ending>,
) -> ReadError {
    let mode = if saw_turns {
        Mode::Diarized
    } else {
        Mode::Plain
    };
    ReadError::Damaged(Damaged {
        reason: reason.into(),
        read: recognised(mode, facts.to_vec(), ending),
    })
}

pub(crate) fn read_recognition_file(path: &Path) -> Result<Recognised, ReadError> {
    let bytes = read_only_bytes(path)?;
    let Some(header) = bytes.get(..HEADER_LEN as usize) else {
        return Err(ReadError::Header(String::from(
            "再開用ファイルのヘッダーが途中で切れています（このプログラムが作ったものではない可能性があります）",
        )));
    };
    if &header[..8] != MAGIC || Sha256::digest(&header[..56]).as_slice() != &header[56..] {
        return Err(ReadError::Header(String::from(
            "復旧ファイルの形式が壊れているか、このプログラムの再開用ファイルではありません",
        )));
    }
    let nonce: [u8; 16] = std::array::from_fn(|index| header[40 + index]);
    let written_end = written_end(&bytes);
    let mut offset = HEADER_LEN as usize;
    let mut facts = Vec::new();
    let mut ending = None;
    let mut saw_turns = false;

    loop {
        if offset >= written_end {
            break;
        }
        let Some(header_end) = offset.checked_add(8) else {
            break;
        };
        if header_end > written_end {
            break;
        }
        let Some(frame_header) = bytes.get(offset..header_end) else {
            break;
        };
        if frame_header == ENDING_MARK {
            if ending.is_some() {
                return Err(read_damage(
                    "復旧ファイルの終了情報の後ろにデータがあります",
                    saw_turns,
                    &facts,
                    ending,
                ));
            }
            let body_end = header_end + ENDING_FIELDS;
            let frame_end = body_end + 32;
            if frame_end > bytes.len() {
                break;
            }
            let Some(body) = bytes.get(header_end..body_end) else {
                break;
            };
            let Some(stored) = bytes.get(body_end..frame_end) else {
                break;
            };
            let mut authenticated = Vec::with_capacity(8 + ENDING_FIELDS);
            authenticated.extend_from_slice(&ENDING_MARK);
            authenticated.extend_from_slice(body);
            let expected = plain_checksum(&nonce, &authenticated);
            if expected.as_slice() != stored {
                if torn_tail(&expected, stored, body_end, frame_end, written_end) {
                    break;
                }
                return Err(read_damage(
                    "復旧ファイルの終了情報が破損しています",
                    saw_turns,
                    &facts,
                    ending,
                ));
            }
            let decoded = match Ending::decode(body) {
                Ok(decoded) => decoded,
                Err(error) => {
                    return Err(read_damage(
                        format!("復旧ファイルの終了情報が不正です: {error}"),
                        saw_turns,
                        &facts,
                        ending,
                    ));
                }
            };
            ending = Some(decoded);
            offset = frame_end;
            continue;
        }
        let len = u32::from_le_bytes(std::array::from_fn(|index| frame_header[index]));
        let check = u32::from_le_bytes(std::array::from_fn(|index| frame_header[4 + index]));
        let kind = Kind::read(check ^ !len).filter(|_| len as usize <= MAX_TEXT);
        let Some(kind) = kind else {
            return Err(read_damage(
                "復旧ファイルのレコード長が不正です",
                saw_turns,
                &facts,
                ending,
            ));
        };
        if ending.is_some() {
            return Err(read_damage(
                "復旧ファイルの終了情報の後ろにデータがあります",
                saw_turns,
                &facts,
                ending,
            ));
        }
        let Some(body_end) = header_end.checked_add(kind.fields() + len as usize) else {
            return Err(read_damage(
                "復旧ファイルのレコード長が不正です",
                saw_turns,
                &facts,
                ending,
            ));
        };
        let Some(frame_end) = body_end.checked_add(32) else {
            return Err(read_damage(
                "復旧ファイルのレコード長が不正です",
                saw_turns,
                &facts,
                ending,
            ));
        };
        if frame_end > bytes.len() {
            break;
        }
        let Some(body) = bytes.get(header_end..body_end) else {
            break;
        };
        let Some(stored) = bytes.get(body_end..frame_end) else {
            break;
        };
        let expected = if kind == Kind::Text {
            plain_checksum(&nonce, body)
        } else {
            tagged_checksum(&nonce, kind, body)
        };
        if expected.as_slice() != stored {
            if torn_tail(&expected, stored, body_end, frame_end, written_end) {
                break;
            }
            return Err(read_damage(
                "復旧ファイルのレコードが破損しています",
                saw_turns,
                &facts,
                ending,
            ));
        }
        match decode_frame_body(kind, body) {
            Ok(Frame::Record(record)) => {
                if kind == Kind::Timed {
                    saw_turns = true;
                }
                facts.push(Fact::RegionHeard(HeardRegion {
                    span: record.boundary.span,
                    heard: record.heard,
                }));
            }
            Ok(Frame::Turns(batch)) => {
                saw_turns = true;
                facts.push(Fact::TurnsSettled(SettledTurns {
                    turns: batch.into_iter().map(|settled| settled.turn).collect(),
                    watermark: SamplePos::ZERO,
                }));
            }
            Ok(_) => {
                return Err(read_damage(
                    "復旧ファイルの内容が不正です",
                    saw_turns,
                    &facts,
                    ending,
                ));
            }
            Err(error) => {
                return Err(read_damage(error.to_string(), saw_turns, &facts, ending));
            }
        }
        offset = frame_end;
    }

    let mode = if saw_turns {
        Mode::Diarized
    } else {
        Mode::Plain
    };
    Ok(recognised(mode, facts, ending))
}

pub(crate) fn discard_matching(path: &Path, key: Key) -> Result<(), StateError> {
    match Journal::probe(path, key)? {
        Some(journal) => journal.discard().map_err(StateError::Io),
        None => Ok(()),
    }
}

#[derive(Debug)]
pub(crate) enum SettleOutcome {
    Settled(Ending, usize),
    NotReady,
    Stopped(Box<Journal>),
}

pub(crate) fn settle(
    path: &Path,
    key: impl Into<Key>,
    output: &Path,
    observer: Option<&dyn StreamObserver>,
) -> Result<SettleOutcome, StateError> {
    settle_with(path, key, output, observer, Retention::Remove)
}

pub(crate) fn settle_keeping(
    path: &Path,
    key: impl Into<Key>,
    output: &Path,
    observer: Option<&dyn StreamObserver>,
) -> Result<SettleOutcome, StateError> {
    settle_with(path, key, output, observer, Retention::Keep)
}

fn settle_with(
    path: &Path,
    key: impl Into<Key>,
    output: &Path,
    observer: Option<&dyn StreamObserver>,
    retention: Retention,
) -> Result<SettleOutcome, StateError> {
    let Some(mut journal) = Journal::probe(path, key.into())? else {
        return Ok(SettleOutcome::NotReady);
    };
    let Some(ending) = journal.scan_ending().map_err(state_read)? else {
        return Ok(SettleOutcome::NotReady);
    };
    let (count, rendered) = journal.render_digest().map_err(state_read)?;
    if count as u64 != ending.count {
        return Ok(SettleOutcome::NotReady);
    }
    let visible = match file_hash(output) {
        Ok(hash) => hash,
        Err(_) => return Ok(SettleOutcome::NotReady),
    };
    if rendered != visible {
        return Ok(SettleOutcome::NotReady);
    }
    if let Some(observer) = observer {
        if observer.stopped() {
            return Ok(SettleOutcome::Stopped(Box::new(journal)));
        }
        observer.ready();
        if observer.stopped() {
            return Ok(SettleOutcome::Stopped(Box::new(journal)));
        }
        observer.set_replaying(true);
        observer.progress(SamplePos::ZERO, Some(ending.length));
        let replayed = journal.replay_observer(observer, &ending);
        observer.set_replaying(false);
        match replayed.map_err(state_read)? {
            ReplayOutcome::Completed => {}
            ReplayOutcome::Stopped => return Ok(SettleOutcome::Stopped(Box::new(journal))),
        }
    }
    let _ = fs::remove_file(journal.stage_path(output));
    match retention {
        Retention::Remove => journal.discard().map_err(StateError::Io)?,
        Retention::Keep => drop(journal),
    }
    Ok(SettleOutcome::Settled(ending, count))
}

impl Journal {
    fn scan_ending(&mut self) -> io::Result<Option<Ending>> {
        self.file.seek(SeekFrom::Start(HEADER_LEN))?;
        let mut found = None;
        loop {
            match self.read_frame()? {
                Frame::Record(_) | Frame::Turns(_) if found.is_some() => {
                    return Err(mismatch("復旧ファイルの終了情報の後ろにデータがあります"));
                }
                Frame::Record(_) | Frame::Turns(_) => {}
                Frame::Ending(_) if found.is_some() => {
                    return Err(mismatch("復旧ファイルの終了情報が複数あります"));
                }
                Frame::Ending(ending) => found = Some(ending),
                Frame::Eof => break,
                Frame::Torn => return Ok(None),
            }
        }
        Ok(found)
    }

    fn render_digest(&mut self) -> io::Result<(usize, Hash)> {
        let mut hash = Sha256::new();
        let count = self.transcript_lines(|text| {
            hash.update(single_line(text).as_bytes());
            hash.update(b"\n");
            Ok(())
        })?;
        Ok((count, hash.finalize().into()))
    }

    fn replay_observer(
        &mut self,
        observer: &dyn StreamObserver,
        ending: &Ending,
    ) -> io::Result<ReplayOutcome> {
        self.file.seek(SeekFrom::Start(HEADER_LEN))?;
        loop {
            if observer.stopped() {
                return Ok(ReplayOutcome::Stopped);
            }
            match self.read_frame()? {
                Frame::Record(record) => {
                    observer.region_heard(record.boundary.span, record.heard);
                    if observer.stopped() {
                        return Ok(ReplayOutcome::Stopped);
                    }
                }
                Frame::Turns(batch) => {
                    let turns = batch.into_iter().map(|settled| settled.turn).collect();
                    observer.turns_settled(turns, SamplePos::ZERO);
                    if observer.stopped() {
                        return Ok(ReplayOutcome::Stopped);
                    }
                }
                Frame::Ending(_) | Frame::Eof => break,
                Frame::Torn => {
                    return Err(mismatch("公開する復旧ファイルの末尾が途中です"));
                }
            }
        }
        if self.layout == Layout::Speakers {
            observer.turns_settled(Vec::new(), ending.length);
            if observer.stopped() {
                return Ok(ReplayOutcome::Stopped);
            }
        }
        Ok(ReplayOutcome::Completed)
    }
}

enum ReplayOutcome {
    Completed,
    Stopped,
}

pub(crate) trait StreamObserver {
    fn ready(&self) {}

    fn progress(&self, _decoded: SamplePos, _total: Option<SamplePos>) {}

    fn region_heard(&self, span: Span, heard: Recognition);

    fn turns_settled(&self, turns: Vec<Turn>, watermark: SamplePos);

    fn set_replaying(&self, replayed: bool);

    fn stopped(&self) -> bool {
        false
    }
}

pub(crate) struct Resume<'a, F> {
    pub journal: &'a mut Journal,
    pub recognise: F,
    pub observer: Option<&'a dyn StreamObserver>,
    pub cancel: Option<&'a CancelFlag>,
}

impl<F> Regions for Resume<'_, F>
where
    F: FnMut(&[f32]) -> Result<String, PipelineError>,
{
    fn pushed(&mut self, samples: &[f32]) -> Result<(), PipelineError> {
        self.journal.pushed(samples);
        self.note_replay();
        Ok(())
    }

    fn stopped(&self) -> bool {
        self.cancel.is_some_and(CancelFlag::is_cancelled)
    }

    fn region(&mut self, region: Region<'_>) -> Result<bool, PipelineError> {
        let span = region.span;
        let heard = {
            let recognise = &mut self.recognise;
            self.journal.heard_recognition(&region, |region| {
                recognise(region.samples).map(Recognition::from)
            })?
        };
        let blank = heard.is_blank();
        if let Some(observer) = self.observer {
            observer.region_heard(span, heard);
        }
        self.note_replay();
        Ok(!blank)
    }

    fn finish(&mut self) -> io::Result<()> {
        let result = self.journal.finish();
        self.note_replay();
        result
    }
}

impl<F> Resume<'_, F> {
    fn note_replay(&self) {
        if let Some(observer) = self.observer {
            observer.set_replaying(self.journal.is_replaying());
        }
    }
}

pub(crate) struct ResumeSpeakers<'a, D, F> {
    journal: &'a mut Journal,
    diarizer: D,
    recognise: F,
    observer: Option<&'a dyn StreamObserver>,
    cancel: Option<&'a CancelFlag>,
    next_turn: usize,
    pushed: SamplePos,
    watermark: SamplePos,
}

impl<'a, D: Diarizer, F> ResumeSpeakers<'a, D, F> {
    #[cfg(all(test, not(miri)))]
    pub(crate) fn new(journal: &'a mut Journal, diarizer: D, recognise: F) -> Self {
        Self::with_observer(journal, diarizer, recognise, None, None)
    }

    pub(crate) fn with_observer(
        journal: &'a mut Journal,
        diarizer: D,
        recognise: F,
        observer: Option<&'a dyn StreamObserver>,
        cancel: Option<&'a CancelFlag>,
    ) -> Self {
        Self {
            journal,
            diarizer,
            recognise,
            observer,
            cancel,
            next_turn: 0,
            pushed: SamplePos::ZERO,
            watermark: SamplePos::ZERO,
        }
    }

    fn note_replay(&self) {
        if let Some(observer) = self.observer {
            observer.set_replaying(self.journal.is_replaying());
        }
    }

    fn save_settled(&mut self, at_end: bool) -> Result<(), PipelineError> {
        let count = self.diarizer.settled_turn_count()?;
        let mut settled = Vec::new();
        for index in self.next_turn..count {
            let mut turn = self.diarizer.turn(index)?;
            if !at_end && turn.span.end() > self.pushed {
                break;
            }
            if at_end {
                // The model works on frames, so the last one can end past the audio.
                turn.span = turn.span.clamped(self.pushed);
            }
            if !turn.span.is_empty() {
                settled.push(Settled {
                    ordinal: index as u64,
                    turn,
                });
            }
            self.next_turn = index + 1;
        }
        self.journal.replay_or_append_turns(&settled)?;
        let next_watermark = if at_end {
            self.pushed
        } else {
            let settled_at = self.diarizer.settled().map(|at| at.min(self.pushed));
            let safe = match (settled_at, self.diarizer.earliest_speaking()) {
                (Some(at), Some(open)) => Some(at.min(open)),
                (Some(at), None) => Some(at),
                (None, _) => None,
            };
            safe.map_or(self.watermark, |at| self.watermark.max(at))
        };
        let advanced = next_watermark > self.watermark;
        self.watermark = next_watermark;
        if let Some(observer) = self.observer {
            if advanced || at_end || !settled.is_empty() {
                let turns = settled.iter().map(|settled| settled.turn).collect();
                observer.turns_settled(turns, self.watermark);
            }
        }
        Ok(())
    }
}

impl<D, F> Regions for ResumeSpeakers<'_, D, F>
where
    D: Diarizer,
    F: FnMut(&Region<'_>) -> Result<Recognition, PipelineError>,
{
    fn pushed(&mut self, samples: &[f32]) -> Result<(), PipelineError> {
        self.journal.pushed(samples);
        self.pushed = self.pushed.after(samples.len() as u64);
        self.diarizer.push(samples)?;
        self.save_settled(false)?;
        self.note_replay();
        Ok(())
    }

    fn ended(&mut self) -> Result<(), PipelineError> {
        self.diarizer.end()?;
        self.save_settled(true)?;
        self.note_replay();
        Ok(())
    }

    fn stopped(&self) -> bool {
        self.cancel.is_some_and(CancelFlag::is_cancelled)
    }

    fn region(&mut self, region: Region<'_>) -> Result<bool, PipelineError> {
        let span = region.span;
        let heard = {
            let recognise = &mut self.recognise;
            self.journal.heard_recognition(&region, recognise)?
        };
        let blank = heard.is_blank();
        if let Some(observer) = self.observer {
            observer.region_heard(span, heard);
        }
        self.note_replay();
        Ok(!blank)
    }

    fn finish(&mut self) -> io::Result<()> {
        let result = self.journal.finish();
        self.note_replay();
        result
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

#[cfg(all(test, not(miri)))]
fn corrupt_byte_nonzero(byte: &mut u8) {
    *byte ^= if *byte == 1 { 2 } else { 1 };
}

#[cfg(all(test, not(miri)))]
#[path = "resume_tests.rs"]
mod tests;

#[cfg(all(test, not(miri)))]
#[path = "resume_speakers_tests.rs"]
mod speakers_tests;

#[cfg(all(test, not(miri)))]
#[path = "reading_tests.rs"]
mod reading_tests;
