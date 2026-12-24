//! Reading a kept journal without a worker, the audio, the models or the key.

use std::fmt;
use std::io;
use std::path::Path;

use umayado_ui_model::projection::{Fact, Mode};
use umayado_ui_model::protocol::SkippedAudio;

use crate::core::SamplePos;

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
            Self::Busy => formatter.write_str("書き起こし記録が使用中です"),
            Self::Header(reason) => {
                write!(formatter, "書き起こし記録のヘッダーを使えません: {reason}")
            }
            Self::Damaged(damaged) => {
                write!(
                    formatter,
                    "書き起こし記録のフレームが壊れています: {}",
                    damaged.reason
                )
            }
            Self::Io(error) => write!(formatter, "書き起こし記録を読めません: {error}"),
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
/// the key. The caller states the job's mode from its models. The file is
/// opened for reading only and its bytes are left as they are. A torn tail
/// ends the reading; a damaged frame returns [`ReadError::Damaged`] carrying
/// what came before it.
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
pub fn read_recognition(path: &Path, _mode: Mode) -> Result<Recognised, ReadError> {
    crate::resume::read_recognition_file(path)
}
