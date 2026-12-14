use std::fs::{self, File, OpenOptions};
use std::io::{self, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use crate::app::move_without_replacing;
use crate::core::{SamplePos, Span};
use crate::pipeline::{PipelineError, Region, Regions};

type Hash = [u8; 32];
const MAGIC: &[u8; 8] = b"UMAYADO1";
const HEADER_LEN: u64 = 88;
const RECORD_FIELDS: usize = 64;
const MAX_TEXT: usize = 16 * 1024 * 1024;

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

fn header(identity: Hash, nonce: &[u8; 16]) -> Vec<u8> {
    let mut bytes = MAGIC.to_vec();
    bytes.extend_from_slice(&identity);
    bytes.extend_from_slice(nonce);
    bytes.extend_from_slice(&Sha256::digest(&bytes));
    bytes
}

fn open_journal(path: &Path, identity: Hash) -> io::Result<File> {
    let open = || {
        if !fs::symlink_metadata(path)?.is_file() {
            return Err(invalid("復旧ファイルが通常のファイルではありません"));
        }
        OpenOptions::new().read(true).write(true).open(path)
    };
    match open() {
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            let mut initial = tempfile::NamedTempFile::new_in(directory(path))?;
            let mut nonce = [0; 16];
            getrandom::fill(&mut nonce).map_err(io::Error::other)?;
            initial.write_all(&header(identity, &nonce))?;
            initial.as_file().sync_all()?;
            match move_without_replacing(initial.path(), path) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error),
            }
            open()
        }
        result => result,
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
    Torn,
    End,
}

pub(crate) struct Journal {
    file: File,
    path: PathBuf,
    nonce: [u8; 16],
    audio: Sha256,
    replaying: bool,
}

impl Journal {
    pub(crate) fn open(path: PathBuf, identity: Hash) -> io::Result<Self> {
        let mut file = open_journal(&path, identity)?;
        fs2::FileExt::try_lock_exclusive(&file)?;
        let mut prior = [0; HEADER_LEN as usize];
        file.read_exact(&mut prior)
            .map_err(|error| match error.kind() {
                io::ErrorKind::UnexpectedEof => invalid("復旧ファイルのヘッダーが途中です"),
                _ => error,
            })?;
        let nonce = std::array::from_fn(|i| prior[40 + i]);
        if prior.as_slice() != header(identity, &nonce) {
            return Err(invalid(
                "復旧ファイルの形式または入力・モデル・実行条件が一致しません",
            ));
        }
        // A previous sync may have failed even though the bytes are readable.
        file.sync_all()?;
        sync_directory(&path)?;
        Ok(Self {
            file,
            path,
            nonce,
            audio: Sha256::new(),
            replaying: true,
        })
    }

    fn checksum(&self, bytes: &[u8]) -> Hash {
        Sha256::new()
            .chain_update(self.nonce)
            .chain_update(bytes)
            .finalize()
            .into()
    }

    fn read_frame(&mut self) -> io::Result<Frame> {
        let mut size = [0; 8];
        if self.file.read(&mut size[..1])? == 0 {
            return Ok(Frame::End);
        }
        let read = (|| {
            self.file.read_exact(&mut size[1..])?;
            let len = u32::from_le_bytes(std::array::from_fn(|i| size[i]));
            let check = u32::from_le_bytes(std::array::from_fn(|i| size[4 + i]));
            if check != !len || len as usize > MAX_TEXT {
                return Err(invalid("復旧ファイルのレコード長が不正です"));
            }
            let mut bytes = vec![0; RECORD_FIELDS + len as usize + 32];
            self.file.read_exact(&mut bytes)?;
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
            Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => Ok(Frame::Torn),
            result => result,
        }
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
                    return Ok(!record.text.trim().is_empty());
                }
                Frame::Record(_) => {
                    return Err(invalid("復旧ファイルと再検出した区間が一致しません").into());
                }
                Frame::Torn => {
                    self.file.set_len(offset)?;
                    self.file.seek(SeekFrom::Start(offset))?;
                    self.file.sync_all()?;
                }
                Frame::End => {}
            }
            self.replaying = false;
        }
        let text = recognise(region.samples)?;
        self.append(&boundary, &text, File::sync_all)?;
        Ok(!text.trim().is_empty())
    }

    fn finish(&mut self) -> io::Result<()> {
        if self.replaying {
            let offset = self.file.stream_position()?;
            match self.read_frame()? {
                Frame::Record(_) => {
                    return Err(invalid("再検出した区間が復旧ファイルより短くなりました"));
                }
                Frame::Torn => {
                    self.file.set_len(offset)?;
                    self.file.sync_all()?;
                }
                Frame::End => {}
            }
        }
        Ok(())
    }

    fn render_stage(&mut self, output: &Path) -> io::Result<PathBuf> {
        let token: String = self
            .nonce
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        let stage = directory(output).join(format!(".umayado-{token}.txt"));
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
        self.file.seek(SeekFrom::Start(HEADER_LEN))?;
        loop {
            match self.read_frame()? {
                Frame::Record(record) => {
                    if !record.text.trim().is_empty() {
                        writer.write_all(record.text.replace(['\n', '\r'], " ").as_bytes())?;
                        writer.write_all(b"\n")?;
                    }
                }
                Frame::End => break,
                Frame::Torn => return Err(invalid("公開する復旧ファイルの末尾が途中です")),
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
        // From here a rerun sees the finished output, even if cleanup is interrupted.
        let _ = fs::remove_file(&self.path);
        Ok(())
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
