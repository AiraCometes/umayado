use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use crate::app::move_without_replacing;
use crate::core::{SamplePos, Span};
use crate::decode::Damage;
use crate::pipeline::{PipelineError, Region, Regions};

type Hash = [u8; 32];
const MAGIC: &[u8; 8] = b"UMAYADO1";
const HEADER_LEN: u64 = 88;
const RECORD_FIELDS: usize = 64;
const MAX_TEXT: usize = 16 * 1024 * 1024;
/// The terminal frame starts with a length and check no record can carry, so
/// an older reader refuses it instead of reading it as a record.
const ENDING_MARK: [u8; 8] = [0xff; 8];
/// count, length, window peak, damaged, damage count, first damage position.
const ENDING_FIELDS: usize = 8 + 8 + 8 + 1 + 8 + 8;

/// Where the resumable state for `output` lives: the output path with `.rsm`
/// appended. A state file is only ever read, moved aside, or removed by the run
/// that owns it, and is never written as part of a transcript.
#[must_use]
pub fn journal_path(output: &Path) -> PathBuf {
    let mut name = output.as_os_str().to_os_string();
    name.push(".rsm");
    PathBuf::from(name)
}

pub(crate) fn file_hash(path: &Path) -> io::Result<Hash> {
    let mut file = File::open(path)?;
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

fn invalid(reason: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, reason)
}

/// Why a state file cannot be used, told apart from a filesystem failure so
/// that the command can point at the file instead of reporting a write error.
#[derive(Debug)]
pub(crate) enum StateError {
    /// Another run holds the state file's lock.
    Busy,
    /// The file is foreign, damaged, or was made by a different run, and is
    /// left exactly as it is.
    Unusable(String),
    /// The file itself could not be read or written.
    Io(io::Error),
}

impl From<io::Error> for StateError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

/// A journal that cannot be replayed against this run. It reaches the caller
/// through the pipeline's `io::Error` channel so that the pipeline API stays
/// unchanged.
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

/// The reason a journal refused this run, when `error` came from one.
pub(crate) fn state_reason(error: &io::Error) -> Option<&str> {
    error
        .get_ref()
        .and_then(|error| error.downcast_ref::<StateFault>())
        .map(|fault| fault.0.as_str())
}

/// A read that fails because the journal's own bytes are wrong, not because
/// the filesystem failed.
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
    let mut initial = tempfile::NamedTempFile::new_in(directory(path))?;
    let mut nonce = [0; 16];
    getrandom::fill(&mut nonce).map_err(io::Error::other)?;
    initial
        .write_all(&header(identity, &nonce))
        .map_err(StateError::Io)?;
    initial.as_file().sync_all().map_err(StateError::Io)?;
    match move_without_replacing(initial.path(), path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Ok(()),
        Err(error) => Err(StateError::Io(error)),
    }
}

fn open_file(path: &Path, identity: Hash) -> Result<File, StateError> {
    if is_regular(path)? {
        return OpenOptions::new()
            .read(true)
            .write(true)
            .open(path)
            .map_err(StateError::Io);
    }
    create_journal(path, identity)?;
    if !is_regular(path)? {
        return Err(StateError::Unusable(String::from(
            "復旧ファイルが通常のファイルではありません",
        )));
    }
    OpenOptions::new()
        .read(true)
        .write(true)
        .open(path)
        .map_err(StateError::Io)
}

fn lock(file: &File) -> Result<(), StateError> {
    fs2::FileExt::try_lock_exclusive(file).map_err(|error| {
        let contended = error.kind() == io::ErrorKind::WouldBlock
            || (error.raw_os_error().is_some()
                && error.raw_os_error() == fs2::lock_contended_error().raw_os_error());
        if contended {
            StateError::Busy
        } else {
            StateError::Io(error)
        }
    })
}

fn read_header(file: &mut File, identity: Hash) -> Result<[u8; 16], StateError> {
    let mut prior = [0; HEADER_LEN as usize];
    file.read_exact(&mut prior)
        .map_err(|error| match error.kind() {
            io::ErrorKind::UnexpectedEof => {
                StateError::Unusable(String::from(
                "再開用ファイルのヘッダーが途中で切れています（このプログラムが作ったものではない可能性があります）",
            ))
            }
            _ => StateError::Io(error),
        })?;
    // The checksum covers the magic, so a file that fails it was not written
    // by this program, whatever else it holds.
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

/// The end of the last nonzero byte in the file, and never before the header.
///
/// A filesystem can report a file longer than the bytes a crash let reach it,
/// filling the gap with zeros. Those zeros are unread space, not frames, but
/// zeros in front of further frames are corruption and stay inside the data.
fn written_end(file: &mut File) -> io::Result<u64> {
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
            _ => return Err(invalid("復旧ファイルの終了情報が不正です")),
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

    fn decode(bytes: [u8; RECORD_FIELDS]) -> io::Result<Self> {
        let [ordinal, start, end, pushed] =
            std::array::from_fn(|i| u64::from_le_bytes(std::array::from_fn(|j| bytes[8 * i + j])));
        let pushed = SamplePos::new(pushed);
        let span = Span::new(SamplePos::new(start), SamplePos::new(end))
            .filter(|span| !span.is_empty() && span.end() <= pushed)
            .ok_or_else(|| invalid("復旧ファイルの区間が不正です"))?;
        Ok(Self {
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
    text: String,
}

enum Frame {
    Record(Record),
    Ending(Ending),
    Torn,
    Eof,
}

pub(crate) struct Journal {
    file: File,
    path: PathBuf,
    nonce: [u8; 16],
    audio: Sha256,
    replaying: bool,
    replayed: usize,
    ending: Option<Ending>,
    /// The end of the last written byte. A crash can leave the file's length
    /// past the bytes that reached the disk, with zeros in between; those
    /// zeros are not data.
    data_end: u64,
}

impl Journal {
    pub(crate) fn open(path: PathBuf, identity: Hash) -> Result<Self, StateError> {
        let mut file = open_file(&path, identity)?;
        lock(&file)?;
        let nonce = read_header(&mut file, identity)?;
        // A previous sync may have failed even though the bytes are readable.
        file.sync_all().map_err(StateError::Io)?;
        sync_directory(&path).map_err(StateError::Io)?;
        Self::new(file, path, nonce).map_err(StateError::Io)
    }

    /// Opens an existing state file without creating, truncating, or syncing
    /// it, so that a run that only reads it leaves it exactly as it found it.
    pub(crate) fn probe(path: &Path, identity: Hash) -> Result<Option<Self>, StateError> {
        if !is_regular(path)? {
            return Ok(None);
        }
        let mut file = OpenOptions::new()
            .read(true)
            .write(true)
            .open(path)
            .map_err(StateError::Io)?;
        lock(&file)?;
        let nonce = read_header(&mut file, identity)?;
        Self::new(file, path.to_path_buf(), nonce)
            .map(Some)
            .map_err(StateError::Io)
    }

    fn new(mut file: File, path: PathBuf, nonce: [u8; 16]) -> io::Result<Self> {
        let data_end = written_end(&mut file)?;
        file.seek(SeekFrom::Start(HEADER_LEN))?;
        Ok(Self {
            file,
            path,
            nonce,
            audio: Sha256::new(),
            replaying: true,
            replayed: 0,
            ending: None,
            data_end,
        })
    }

    /// How many regions took their text from an earlier run.
    pub(crate) fn replayed(&self) -> usize {
        self.replayed
    }

    fn checksum(&self, bytes: &[u8]) -> Hash {
        Sha256::new()
            .chain_update(self.nonce)
            .chain_update(bytes)
            .finalize()
            .into()
    }

    fn read_frame(&mut self) -> io::Result<Frame> {
        if self.file.stream_position()? >= self.data_end {
            return Ok(Frame::Eof);
        }
        let read = (|| {
            let mut size = [0; 8];
            self.read_within(&mut size)?;
            if size == ENDING_MARK {
                return self.read_ending();
            }
            let len = u32::from_le_bytes(std::array::from_fn(|i| size[i]));
            let check = u32::from_le_bytes(std::array::from_fn(|i| size[4 + i]));
            if check != !len || len as usize > MAX_TEXT {
                return Err(invalid("復旧ファイルのレコード長が不正です"));
            }
            let mut bytes = vec![0; RECORD_FIELDS + len as usize + 32];
            self.read_within(&mut bytes)?;
            let (body, checksum) = bytes.split_at(RECORD_FIELDS + len as usize);
            if self.checksum(body) != checksum {
                return Err(invalid("復旧ファイルのレコードが破損しています"));
            }
            let boundary = Boundary::decode(std::array::from_fn(|i| body[i]))?;
            let text = std::str::from_utf8(&body[RECORD_FIELDS..])
                .map_err(|_| invalid("復旧ファイルの文字列が不正です"))?
                .to_owned();
            Ok(Frame::Record(Record { boundary, text }))
        })();
        match read {
            // The frame reaches the zero fill a crash left behind, so it was
            // never written whole.
            Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => Ok(Frame::Torn),
            result => result,
        }
    }

    /// Reads only up to the last written byte, so that the zeros a crash can
    /// leave past it read as a frame that stops short, never as data.
    fn read_within(&mut self, buffer: &mut [u8]) -> io::Result<()> {
        let start = self.file.stream_position()?;
        if start.saturating_add(buffer.len() as u64) > self.data_end {
            return Err(io::Error::from(io::ErrorKind::UnexpectedEof));
        }
        self.file.read_exact(buffer)
    }

    fn read_ending(&mut self) -> io::Result<Frame> {
        let mut bytes = [0_u8; ENDING_FIELDS + 32];
        self.read_within(&mut bytes)?;
        let (body, checksum) = bytes.split_at(ENDING_FIELDS);
        let mut authenticated = ENDING_MARK.to_vec();
        authenticated.extend_from_slice(body);
        if self.checksum(&authenticated) != checksum {
            return Err(invalid("復旧ファイルの終了情報が破損しています"));
        }
        Ok(Frame::Ending(Ending::decode(body)?))
    }

    fn append(
        &mut self,
        boundary: &Boundary,
        text: &str,
        sync: impl FnOnce(&File) -> io::Result<()>,
    ) -> io::Result<()> {
        if text.len() > MAX_TEXT {
            return Err(invalid("認識結果が復旧ファイルの上限を超えています"));
        }
        let len = text.len() as u32;
        let mut bytes = Vec::with_capacity(8 + RECORD_FIELDS + text.len() + 32);
        bytes.extend_from_slice(&len.to_le_bytes());
        bytes.extend_from_slice(&(!len).to_le_bytes());
        boundary.encode(&mut bytes);
        bytes.extend_from_slice(text.as_bytes());
        bytes.extend_from_slice(&self.checksum(&bytes[8..]));
        self.file.write_all(&bytes)?;
        self.data_end = self.file.stream_position()?;
        sync(&self.file)
    }

    fn append_ending(
        &mut self,
        ending: &Ending,
        sync: impl FnOnce(&File) -> io::Result<()>,
    ) -> io::Result<()> {
        let body = ending.encode();
        let mut bytes = body.clone();
        bytes.extend_from_slice(&self.checksum(&body));
        self.file.write_all(&bytes)?;
        self.data_end = self.file.stream_position()?;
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
        self.data_end = offset;
        self.file.sync_all()
    }

    fn text(
        &mut self,
        region: Region<'_>,
        recognise: impl FnOnce(&[f32]) -> Result<String, PipelineError>,
    ) -> Result<bool, PipelineError> {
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
        if self.replaying {
            let offset = self.file.stream_position()?;
            match self.read_frame()? {
                Frame::Record(record) if record.boundary == boundary => {
                    self.replayed += 1;
                    return Ok(!record.text.trim().is_empty());
                }
                Frame::Record(_) => {
                    return Err(mismatch("復旧ファイルと再検出した音声区間が一致しません").into());
                }
                Frame::Ending(_) => {
                    return Err(mismatch(
                        "復旧ファイルは前回の実行で完了していますが、音声区間をもう一度検出しました",
                    )
                    .into());
                }
                Frame::Torn => self.cut(offset)?,
                Frame::Eof => {}
            }
            self.replaying = false;
        }
        let text = recognise(region.samples)?;
        self.append(&boundary, &text, File::sync_all)?;
        Ok(!text.trim().is_empty())
    }

    fn finish(&mut self) -> io::Result<()> {
        if !self.replaying {
            return Ok(());
        }
        let offset = self.file.stream_position()?;
        match self.read_frame()? {
            Frame::Record(_) => Err(mismatch(
                "再検出した音声区間が復旧ファイルに記録された数より少なくなりました",
            )),
            Frame::Ending(ending) => {
                self.ending = Some(ending);
                match self.read_frame()? {
                    // Bytes after the terminal frame can only be a zero fill.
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

    /// Records the run's summary in an authenticated terminal frame. A frame
    /// already there from an earlier run is checked against this run instead
    /// of being written a second time.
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

    /// Walks the records in order, giving each non-blank line to `write`.
    fn transcript_lines(
        &mut self,
        mut write: impl FnMut(&str) -> io::Result<()>,
    ) -> io::Result<usize> {
        self.file.seek(SeekFrom::Start(HEADER_LEN))?;
        let mut count = 0;
        loop {
            match self.read_frame()? {
                Frame::Record(record) => {
                    if !record.text.trim().is_empty() {
                        write(&record.text)?;
                        count += 1;
                    }
                }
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
        // Only the matching, locked journal can name this staging file.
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
            writer.write_all(text.replace(['\n', '\r'], " ").as_bytes())?;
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

    pub(crate) fn publish(mut self, output: &Path) -> io::Result<()> {
        let stage = self.render_stage(output)?;
        move_without_replacing(&stage, output)?;
        sync_directory(output)?;
        // From here a rerun sees the finished output, even if cleanup is
        // interrupted; the next run settles it from the terminal frame.
        let Self { file, path, .. } = self;
        drop(file);
        let _ = fs::remove_file(&path);
        let _ = sync_directory(&path);
        Ok(())
    }

    /// Removes this run's state, which an empty or speechless input leaves
    /// nothing worth resuming.
    pub(crate) fn discard(self) {
        let Self { file, path, .. } = self;
        drop(file);
        let _ = fs::remove_file(&path);
        let _ = sync_directory(&path);
    }
}

/// Finishes a run that was cut after its transcript became visible and before
/// its state file was removed.
///
/// The output must be byte for byte what the authenticated, complete journal
/// says, under the identity this run just computed. Anything else leaves both
/// files exactly as they are, so a transcript the user edited is never
/// mistaken for this run's.
pub(crate) fn settle(
    path: &Path,
    identity: Hash,
    output: &Path,
) -> Result<Option<(Ending, usize)>, StateError> {
    let Some(mut journal) = Journal::probe(path, identity)? else {
        return Ok(None);
    };
    let Some(ending) = journal.scan_ending().map_err(state_read)? else {
        return Ok(None);
    };
    let (count, rendered) = journal.render_digest().map_err(state_read)?;
    if count as u64 != ending.count {
        return Ok(None);
    }
    let visible = match file_hash(output) {
        Ok(hash) => hash,
        Err(_) => return Ok(None),
    };
    if rendered != visible {
        return Ok(None);
    }
    // The staging copy is named by this journal's nonce and is ours to remove.
    let _ = fs::remove_file(journal.stage_path(output));
    match fs::remove_file(&journal.path) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(StateError::Io(error)),
    }
    let _ = sync_directory(&journal.path);
    Ok(Some((ending, count)))
}

impl Journal {
    fn scan_ending(&mut self) -> io::Result<Option<Ending>> {
        self.file.seek(SeekFrom::Start(HEADER_LEN))?;
        let mut found = None;
        loop {
            match self.read_frame()? {
                Frame::Record(_) if found.is_some() => {
                    return Err(invalid("復旧ファイルの終了情報の後ろにデータがあります"));
                }
                Frame::Record(_) => {}
                Frame::Ending(_) if found.is_some() => {
                    return Err(invalid("復旧ファイルの終了情報が複数あります"));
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
            hash.update(text.replace(['\n', '\r'], " ").as_bytes());
            hash.update(b"\n");
            Ok(())
        })?;
        Ok((count, hash.finalize().into()))
    }
}

pub(crate) struct Resume<'a, F> {
    pub journal: &'a mut Journal,
    pub recognise: F,
}

impl<F> Regions for Resume<'_, F>
where
    F: FnMut(&[f32]) -> Result<String, PipelineError>,
{
    fn pushed(&mut self, samples: &[f32]) {
        self.journal.pushed(samples);
    }

    fn region(&mut self, region: Region<'_>) -> Result<bool, PipelineError> {
        self.journal.text(region, &mut self.recognise)
    }

    fn finish(&mut self) -> io::Result<()> {
        self.journal.finish()
    }
}

#[cfg(all(test, not(miri)))]
#[path = "resume_tests.rs"]
mod tests;
