use std::fmt;
use std::fs::OpenOptions;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;

use umayado_core::SamplePos;
use umayado_ui_model::projection::{Fact, HeardRegion, SettledTurns};
use umayado_ui_model::protocol::SkippedAudio;

use crate::{Ending, Frame, FrameReader, HEADER_LEN, end_without_zero_padding, parse_header};

/// What a journal says about the end of a finished run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EndingSummary {
    pub length: SamplePos,
    pub lines: u64,
    pub skipped: Option<SkippedAudio>,
}

/// What was read from a journal, in the form the screen is rebuilt from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Recognised {
    pub facts: Vec<Fact>,
    pub ending: Option<EndingSummary>,
}

/// A damaged frame, with everything read before it.
#[derive(Debug)]
pub struct Damaged {
    pub reason: String,
    pub read: Recognised,
}

/// Why a journal could not be read whole.
#[derive(Debug)]
pub enum ReadError {
    /// A worker holds the journal and the system refuses to read its bytes.
    Busy,
    /// The file is not a usable journal header.
    Header(String),
    /// A frame in the middle is damaged.
    Damaged(Damaged),
    /// The file could not be opened or read.
    Io(io::Error),
}

impl fmt::Display for ReadError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Busy => formatter.write_str("文字起こしが使用中です"),
            Self::Header(reason) => {
                write!(formatter, "文字起こしのヘッダーを使えません: {reason}")
            }
            Self::Damaged(damaged) => {
                write!(
                    formatter,
                    "文字起こしのフレームが壊れています: {}",
                    damaged.reason
                )
            }
            Self::Io(error) => write!(formatter, "文字起こしを読めません: {error}"),
        }
    }
}

impl std::error::Error for ReadError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            Self::Busy | Self::Header(_) | Self::Damaged(_) => None,
        }
    }
}

/// Reads a journal for the screen, without the models, the audio, the DLL or
/// the key. The file is opened for reading only and its bytes are left as they
/// are. A torn tail ends the reading; a damaged frame returns
/// [`ReadError::Damaged`] carrying what came before it.
///
/// A journal with speakers stores every settled turn, but not how far the
/// diarization had settled when it paused. Read turns are therefore reported
/// with a watermark of zero, so an unfinished journal shows every region as
/// provisional rather than calling one settled too early.
///
/// # Errors
///
/// Returns [`ReadError::Busy`] when the journal is held and its bytes cannot be
/// read, [`ReadError::Header`] when the header is not a journal,
/// [`ReadError::Damaged`] for a damaged frame, and [`ReadError::Io`] for a
/// failed read.
pub fn read_recognition(path: &Path) -> Result<Recognised, ReadError> {
    read_recognition_file(path)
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
    let busy = false;
    if busy {
        ReadError::Busy
    } else {
        ReadError::Io(error)
    }
}

fn recognised(mut facts: Vec<Fact>, ending: Option<Ending>) -> Recognised {
    let ending = ending.map(|ending| EndingSummary {
        length: ending.length,
        lines: ending.count,
        skipped: ending.damage,
    });
    if ending.is_some() {
        facts.push(Fact::Finished);
    }
    Recognised { facts, ending }
}

fn read_damage(reason: impl Into<String>, facts: &[Fact], ending: Option<Ending>) -> ReadError {
    ReadError::Damaged(Damaged {
        reason: reason.into(),
        read: recognised(facts.to_vec(), ending),
    })
}

fn read_recognition_file(path: &Path) -> Result<Recognised, ReadError> {
    let bytes = read_only_bytes(path)?;
    let Some(header) = bytes.get(..HEADER_LEN as usize) else {
        return Err(ReadError::Header(String::from(
            "再開用ファイルのヘッダーが途中で切れています（このプログラムが作ったものではない可能性があります）",
        )));
    };
    let Some((_identity, nonce)) = parse_header(header) else {
        return Err(ReadError::Header(String::from(
            "復旧ファイルの形式が壊れているか、このプログラムの再開用ファイルではありません",
        )));
    };
    let mut source = io::Cursor::new(bytes.as_slice());
    let written_end = end_without_zero_padding(&mut source).map_err(ReadError::Io)?;
    source
        .seek(SeekFrom::Start(HEADER_LEN))
        .map_err(ReadError::Io)?;
    let mut frames = FrameReader::new(nonce, written_end);
    let mut facts = Vec::new();
    let mut ending = None;

    loop {
        match frames.read_frame(&mut source) {
            Ok(Frame::Eof | Frame::Torn) => break,
            Ok(_) if ending.is_some() => {
                return Err(read_damage(
                    "復旧ファイルの終了情報の後ろにデータがあります",
                    &facts,
                    ending,
                ));
            }
            Ok(Frame::Ending(decoded)) => {
                ending = Some(decoded);
            }
            Ok(Frame::Record(record)) => {
                facts.push(Fact::RegionHeard(HeardRegion {
                    span: record.boundary.span,
                    heard: record.heard,
                }));
            }
            Ok(Frame::Turns(batch)) => {
                facts.push(Fact::TurnsSettled(SettledTurns {
                    turns: batch.into_iter().map(|settled| settled.turn).collect(),
                    watermark: SamplePos::ZERO,
                }));
            }
            Err(error) => return Err(read_damage(error.to_string(), &facts, ending)),
        }
    }
    Ok(recognised(facts, ending))
}
