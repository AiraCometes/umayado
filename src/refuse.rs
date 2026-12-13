use std::fmt;
use std::io;
use std::path::PathBuf;

use crate::decode::DecodeError;
use crate::engine::EngineError;
use crate::pipeline::PipelineError;

/// Why no transcript was written.
#[derive(Debug)]
pub enum Refusal {
    /// There is nothing at the input path.
    InputMissing { path: PathBuf },
    /// No reader understands the input, or it failed before giving any audio.
    Unreadable { path: PathBuf, detail: String },
    /// The input is a container with no audio track.
    NoAudioTrack { path: PathBuf },
    /// The audio track decodes to no samples.
    EmptyAudio { path: PathBuf },
    /// The audio plays but the VAD hears no speech in it.
    NoSpeech { path: PathBuf, damaged: bool },
    /// The transcript path is taken, and a transcript is never overwritten.
    OutputExists { path: PathBuf },
    /// The transcript's `.part` is already there, from another run or the input.
    PartExists { path: PathBuf },
    /// The transcript could not be written or moved into place.
    OutputFailed { path: PathBuf, detail: String },
    /// The engine or a model could not be used.
    Engine { detail: String },
    /// A defect of this program, such as a sample range outside the window.
    Internal { detail: String },
}

impl Refusal {
    #[must_use]
    pub fn decode(path: &std::path::Path, error: DecodeError) -> Self {
        let path = path.to_path_buf();
        match error {
            DecodeError::Missing => Self::InputMissing { path },
            DecodeError::Unreadable(detail) => Self::Unreadable { path, detail },
            DecodeError::NoAudioTrack => Self::NoAudioTrack { path },
            DecodeError::Empty => Self::EmptyAudio { path },
        }
    }

    #[must_use]
    pub fn pipeline(
        input: &std::path::Path,
        output: &std::path::Path,
        error: PipelineError,
    ) -> Self {
        match error {
            PipelineError::Decode(error) => Self::decode(input, error),
            PipelineError::Engine(error) => Self::engine(error),
            PipelineError::EmptyAudio => Self::EmptyAudio {
                path: input.to_path_buf(),
            },
            PipelineError::NoSpeech { damaged } => Self::NoSpeech {
                path: input.to_path_buf(),
                damaged,
            },
            PipelineError::Window(error) => Self::Internal {
                detail: format!("音声の切り出しに失敗しました: {error:?}"),
            },
            PipelineError::Output(error) => Self::OutputFailed {
                path: output.to_path_buf(),
                detail: error.to_string(),
            },
        }
    }

    #[must_use]
    pub fn engine(error: EngineError) -> Self {
        Self::Engine {
            detail: error.detail().to_owned(),
        }
    }

    #[must_use]
    pub fn output(path: &std::path::Path, error: io::Error) -> Self {
        Self::OutputFailed {
            path: path.to_path_buf(),
            detail: error.to_string(),
        }
    }

    /// The exit status: 2 for refused input, 1 for every other error.
    #[must_use]
    pub fn exit_code(&self) -> u8 {
        match self {
            Self::InputMissing { .. }
            | Self::Unreadable { .. }
            | Self::NoAudioTrack { .. }
            | Self::EmptyAudio { .. }
            | Self::NoSpeech { .. }
            | Self::OutputExists { .. }
            | Self::PartExists { .. } => 2,
            Self::OutputFailed { .. } | Self::Engine { .. } | Self::Internal { .. } => 1,
        }
    }
}

impl fmt::Display for Refusal {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InputMissing { path } => {
                write!(
                    formatter,
                    "入力ファイルが見つかりません: {}",
                    path.display()
                )
            }
            Self::Unreadable { path, detail } => write!(
                formatter,
                "音声ファイルとして読み取れません: {}\n  理由: {detail}",
                path.display()
            ),
            Self::NoAudioTrack { path } => write!(
                formatter,
                "音声トラックがないファイルです: {}",
                path.display()
            ),
            Self::EmptyAudio { path } => {
                write!(formatter, "音声が入っていません: {}", path.display())
            }
            Self::NoSpeech { path, damaged } => {
                write!(
                    formatter,
                    "発話を検出できませんでした（無音か、話し声がない音声です）: {}",
                    path.display()
                )?;
                if *damaged {
                    formatter.write_str(
                        "\n  ファイルに読めない箇所がありました。壊れている可能性があります。",
                    )?;
                }
                Ok(())
            }
            Self::OutputExists { path } => write!(
                formatter,
                "出力先が既に存在します: {}\n  上書きしません。別の -o を指定してください。",
                path.display()
            ),
            Self::PartExists { path } => write!(
                formatter,
                "作業ファイルが既に存在します: {}\n  同じ出力先で別の処理が動いているか、前回の残りです。消さずに残しています。",
                path.display()
            ),
            Self::OutputFailed { path, detail } => write!(
                formatter,
                "出力ファイルを書き込めません: {}\n  理由: {detail}",
                path.display()
            ),
            Self::Engine { detail } => write!(formatter, "音声認識エンジンのエラー: {detail}"),
            Self::Internal { detail } => write!(formatter, "内部エラー: {detail}"),
        }
    }
}

impl std::error::Error for Refusal {}
