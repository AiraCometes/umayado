use std::collections::VecDeque;
use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};
use umayado_journal::{
    Boundary, Frame, FrameReader, HEADER_LEN, Hash, Kind, RECORD_FIELDS, Settled, TURN_FIELDS,
    encode_timed, end_without_zero_padding, header, mismatch_reason, parse_header,
};
use umayado_ui_model::protocol::SkippedAudio;
use umayado_ui_model::vocabulary::Vocabulary;

pub(crate) use umayado_journal::{Ending, mismatch};

use crate::app::move_without_replacing;
use crate::core::speakers::{Labels, Recognition, Turn, single_line};
use crate::core::{SamplePos, Span};
use crate::decode::Damage;
use crate::engine::{CancelFlag, STREAMING_MODE};
use crate::pipeline::{Diarizer, PipelineError, Region, Regions};

pub(crate) fn skipped_audio(damage: Damage) -> SkippedAudio {
    SkippedAudio {
        count: damage.count,
        first_at: damage.first_at,
    }
}

pub(crate) fn pipeline_damage(skipped: SkippedAudio) -> Damage {
    Damage {
        count: skipped.count,
        first_at: skipped.first_at,
    }
}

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
    let mut buffer = [0_u8; 64 * 1024];
    loop {
        match file.read(&mut buffer) {
            Ok(0) => return Ok(hash.finalize().into()),
            Ok(count) => hash.update(&buffer[..count]),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        }
    }
}

#[cfg(test)]
pub(crate) fn identity(output: &Path, files: [Hash; 5], threads: i32) -> io::Result<Hash> {
    identity_with_vocabulary(output, files, threads, None)
}

pub(crate) fn identity_with_vocabulary(
    output: &Path,
    files: [Hash; 5],
    threads: i32,
    vocabulary: Option<&Vocabulary>,
) -> io::Result<Hash> {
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
    if let Some(vocabulary) = vocabulary.filter(|vocabulary| !vocabulary.is_empty()) {
        hash.update(b"vocabulary\0");
        hash.update(vocabulary.canonical_key().as_bytes());
    }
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

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum UnusableReason {
    /// The journal was made by a run with different input, models, or conditions.
    OtherConditions,
    /// The journal is damaged or disagrees with the audio being replayed.
    Unusable(String),
}

impl fmt::Display for UnusableReason {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::OtherConditions => {
                formatter.write_str("前回の実行と入力ファイル・モデル・実行条件のどれかが違います")
            }
            Self::Unusable(reason) => formatter.write_str(reason),
        }
    }
}

#[derive(Debug)]
pub(crate) enum StateError {
    Busy,
    Unusable(UnusableReason),
    Io(io::Error),
}

impl From<io::Error> for StateError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

pub(crate) fn state_reason(error: &io::Error) -> Option<UnusableReason> {
    mismatch_reason(error).map(|reason| UnusableReason::Unusable(reason.to_owned()))
}

fn state_read(error: io::Error) -> StateError {
    if error.kind() == io::ErrorKind::InvalidData {
        let reason = state_reason(&error);
        StateError::Unusable(reason.unwrap_or_else(|| UnusableReason::Unusable(error.to_string())))
    } else {
        StateError::Io(error)
    }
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
        return Err(StateError::Unusable(UnusableReason::Unusable(
            String::from("復旧ファイルが通常のファイルではありません"),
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
            io::ErrorKind::UnexpectedEof => {
                StateError::Unusable(UnusableReason::Unusable(String::from(
                    "再開用ファイルのヘッダーが途中で切れています（このプログラムが作ったものではない可能性があります）",
                )))
            }
            _ => StateError::Io(error),
        })?;
    let Some((stored, nonce)) = parse_header(&prior) else {
        return Err(StateError::Unusable(UnusableReason::Unusable(
            String::from(
                "復旧ファイルの形式が壊れているか、このプログラムの再開用ファイルではありません",
            ),
        )));
    };
    if stored != identity {
        return Err(StateError::Unusable(UnusableReason::OtherConditions));
    }
    Ok(nonce)
}

pub(crate) struct Journal {
    file: LockedFile,
    path: PathBuf,
    frames: FrameReader,
    layout: Layout,
    audio: Sha256,
    replaying: bool,
    replayed: usize,
    pending_turns: VecDeque<Settled>,
    ending: Option<Ending>,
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
                return Err(StateError::Unusable(UnusableReason::Unusable(
                    String::from("復旧ファイルが通常のファイルではありません"),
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
        let known_written_end = end_without_zero_padding(&mut *file)?;
        let replaying = known_written_end > HEADER_LEN;
        file.seek(SeekFrom::Start(HEADER_LEN))?;
        Ok(Self {
            file,
            path,
            frames: FrameReader::new(nonce, known_written_end),
            layout,
            audio: Sha256::new(),
            replaying,
            replayed: 0,
            pending_turns: VecDeque::new(),
            ending: None,
        })
    }

    pub(crate) fn replayed(&self) -> usize {
        self.replayed
    }

    pub(crate) fn is_replaying(&self) -> bool {
        self.replaying
    }
}

impl Journal {
    fn read_frame(&mut self) -> io::Result<Frame> {
        self.frames.read_frame(&mut *self.file)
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
        let bytes = self.frames.compose_frame(kind, body)?;
        self.file.write_all(&bytes)?;
        self.frames
            .set_known_written_end(self.file.stream_position()?);
        Ok(())
    }

    fn append_ending(
        &mut self,
        ending: &Ending,
        sync: impl FnOnce(&File) -> io::Result<()>,
    ) -> io::Result<()> {
        let bytes = self.frames.compose_ending(ending);
        self.file.write_all(&bytes)?;
        self.frames
            .set_known_written_end(self.file.stream_position()?);
        sync(&self.file)
    }

    fn pushed(&mut self, samples: &[f32]) {
        self.audio.update((samples.len() as u64).to_le_bytes());
        let mut bytes = [0; 4096];
        for block in samples.chunks(bytes.len() / 4) {
            for (target, sample) in bytes.as_chunks_mut::<4>().0.iter_mut().zip(block) {
                *target = sample.to_le_bytes();
            }
            self.audio.update(&bytes[..block.len() * 4]);
        }
    }

    fn cut(&mut self, offset: u64) -> io::Result<()> {
        self.file.set_len(offset)?;
        self.file.seek(SeekFrom::Start(offset))?;
        self.frames.set_known_written_end(offset);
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
            .frames
            .nonce()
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
        if let Some(ending) = self.ending
            && count as u64 != ending.count
        {
            return Err(mismatch(
                "復旧ファイルの終了情報と記録された区間が一致しません",
            ));
        }
        writer.flush()?;
        writer.get_ref().sync_all()?;
        Ok(stage)
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    pub(crate) fn publish(mut self, output: &Path, retention: Retention) -> io::Result<()> {
        let stage = self.render_stage(output)?;
        move_without_replacing(&stage, output)?;
        sync_directory(output)?;
        if retention == Retention::Remove {
            let _ = self.discard();
        }
        Ok(())
    }

    pub(crate) fn discard(self) -> io::Result<()> {
        #[cfg(all(windows, not(miri)))]
        {
            umayado_supervisor::delete_open_file(&self.file)?;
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
    retention: Retention,
    observer: Option<&dyn StreamObserver>,
) -> Result<SettleOutcome, StateError> {
    settle_finished(path, key, Some(output), retention, observer)
}

pub(crate) fn settle_unpublished(
    path: &Path,
    key: impl Into<Key>,
    retention: Retention,
    observer: Option<&dyn StreamObserver>,
) -> Result<SettleOutcome, StateError> {
    settle_finished(path, key, None, retention, observer)
}

fn settle_finished(
    path: &Path,
    key: impl Into<Key>,
    output: Option<&Path>,
    retention: Retention,
    observer: Option<&dyn StreamObserver>,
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
    if let Some(output) = output {
        let visible = match file_hash(output) {
            Ok(hash) => hash,
            Err(_) => return Ok(SettleOutcome::NotReady),
        };
        if rendered != visible {
            return Ok(SettleOutcome::NotReady);
        }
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
    if let Some(output) = output {
        let _ = fs::remove_file(journal.stage_path(output));
    }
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
    F: FnMut(&Region<'_>) -> Result<Recognition, PipelineError>,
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
        if let Some(observer) = self.observer
            && (advanced || at_end || !settled.is_empty())
        {
            let turns = settled.iter().map(|settled| settled.turn).collect();
            observer.turns_settled(turns, self.watermark);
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
