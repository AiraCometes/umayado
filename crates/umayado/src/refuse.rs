use std::fmt;
use std::io;
use std::path::{Path, PathBuf};

use umayado_ui_model::protocol::JournalPlace;

use crate::decode::DecodeError;
use crate::engine::EngineError;
use crate::models::SelectError;
use crate::pipeline::PipelineError;
use crate::resume::{self, StateError, UnusableReason};

const DAMAGED: &str = "\n  ファイルが破損している可能性があります。";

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
    EmptyAudio { path: PathBuf, damaged: bool },
    /// The audio plays but the VAD hears no speech in it.
    NoSpeech { path: PathBuf, damaged: bool },
    /// The transcript path is taken, and a transcript is never overwritten.
    OutputExists { path: PathBuf },
    /// The transcript's `.part` is already there, from another run or the input.
    PartExists { path: PathBuf },
    /// Another run holds the state file beside the transcript.
    StateBusy { path: PathBuf },
    /// The state file beside the transcript cannot be used for this run, and
    /// is left where it is.
    StateUnusable { path: PathBuf, reason: String },
    /// Another run holds a session's kept journal.
    SessionBusy,
    /// A session's kept journal belongs to different input, model, or run
    /// conditions.
    SessionConditionsChanged,
    /// A session's kept journal is damaged or does not match the replay. The
    /// message leaves the reason out.
    SessionUnusable { reason: String },
    /// The transcript could not be written or moved into place.
    OutputFailed { path: PathBuf, detail: String },
    /// A model folder or managed model could not be used.
    Model(SelectError),
    /// The engine or a model could not be used.
    Engine { detail: String },
    /// The speech detector kept one region open for longer than the window
    /// holds.
    RegionUnfinished { seconds: u64 },
    /// A defect of this program, such as a sample range outside the window.
    Internal { detail: String },
}

impl Refusal {
    #[must_use]
    pub fn decode(path: &Path, error: DecodeError) -> Self {
        let path = path.to_path_buf();
        match error {
            DecodeError::Missing => Self::InputMissing { path },
            DecodeError::Unreadable(detail) => Self::Unreadable { path, detail },
            DecodeError::NoAudioTrack => Self::NoAudioTrack { path },
            DecodeError::Empty { damaged } => Self::EmptyAudio { path, damaged },
        }
    }

    #[must_use]
    pub fn pipeline(
        input: &Path,
        output: &Path,
        place: &JournalPlace,
        error: PipelineError,
    ) -> Self {
        match error {
            PipelineError::Decode(error) => Self::decode(input, error),
            PipelineError::Engine(error) => Self::engine(error),
            PipelineError::EmptyAudio { damaged } => Self::EmptyAudio {
                path: input.to_path_buf(),
                damaged,
            },
            PipelineError::NoSpeech { damaged } => Self::NoSpeech {
                path: input.to_path_buf(),
                damaged,
            },
            PipelineError::Window(error) => Self::Internal {
                detail: format!("音声の切り出しに失敗しました: {error:?}"),
            },
            PipelineError::RegionUnfinished { limit } => Self::RegionUnfinished {
                seconds: limit / u64::from(crate::core::RATE),
            },
            PipelineError::Output(error) => {
                if let Some(reason) = resume::state_reason(&error) {
                    Self::unusable(place, &resume::journal_path(output), reason.clone())
                } else {
                    Self::OutputFailed {
                        path: output.to_path_buf(),
                        detail: error.to_string(),
                    }
                }
            }
            PipelineError::Cancelled => Self::Internal {
                detail: String::from("文字起こし処理が中断されました"),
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
    pub(crate) fn state(place: &JournalPlace, path: &Path, error: StateError) -> Self {
        match error {
            StateError::Busy => Self::busy(place, path),
            StateError::Unusable(reason) => Self::unusable(place, path, reason),
            StateError::Io(error) => Self::OutputFailed {
                path: path.to_path_buf(),
                detail: error.to_string(),
            },
        }
    }

    #[must_use]
    pub(crate) fn journal(place: &JournalPlace, path: &Path, error: io::Error) -> Self {
        match resume::state_reason(&error) {
            Some(reason) => Self::unusable(place, path, reason.clone()),
            None => Self::OutputFailed {
                path: path.to_path_buf(),
                detail: error.to_string(),
            },
        }
    }

    #[must_use]
    pub(crate) fn busy(place: &JournalPlace, path: &Path) -> Self {
        match place {
            JournalPlace::BesideOutput => Self::StateBusy {
                path: path.to_path_buf(),
            },
            JournalPlace::Kept(_) | JournalPlace::KeptUnpublished(_) => Self::SessionBusy,
        }
    }

    #[must_use]
    pub(crate) fn unusable(place: &JournalPlace, path: &Path, reason: UnusableReason) -> Self {
        match (place, reason) {
            (JournalPlace::BesideOutput, reason) => Self::StateUnusable {
                path: path.to_path_buf(),
                reason: reason.to_string(),
            },
            (
                JournalPlace::Kept(_) | JournalPlace::KeptUnpublished(_),
                UnusableReason::OtherConditions,
            ) => Self::SessionConditionsChanged,
            (
                JournalPlace::Kept(_) | JournalPlace::KeptUnpublished(_),
                UnusableReason::Unusable(reason),
            ) => Self::SessionUnusable { reason },
        }
    }

    #[must_use]
    pub fn output(path: &Path, error: io::Error) -> Self {
        Self::OutputFailed {
            path: path.to_path_buf(),
            detail: error.to_string(),
        }
    }

    /// The exit status: 2 for refused input or model choice, 1 for every other
    /// error.
    #[must_use]
    pub fn exit_code(&self) -> u8 {
        match self {
            Self::InputMissing { .. }
            | Self::Unreadable { .. }
            | Self::NoAudioTrack { .. }
            | Self::EmptyAudio { .. }
            | Self::NoSpeech { .. }
            | Self::OutputExists { .. }
            | Self::PartExists { .. }
            | Self::StateBusy { .. }
            | Self::StateUnusable { .. }
            | Self::SessionBusy
            | Self::SessionConditionsChanged
            | Self::SessionUnusable { .. }
            | Self::Model(_) => 2,
            Self::OutputFailed { .. }
            | Self::Engine { .. }
            | Self::RegionUnfinished { .. }
            | Self::Internal { .. } => 1,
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
            Self::EmptyAudio { path, damaged } => {
                write!(formatter, "音声が入っていません: {}", path.display())?;
                if *damaged {
                    formatter.write_str(DAMAGED)?;
                }
                Ok(())
            }
            Self::NoSpeech { path, damaged } => {
                write!(
                    formatter,
                    "発話を検出できませんでした（無音または発話がない音声の可能性があります）: {}",
                    path.display()
                )?;
                if *damaged {
                    formatter.write_str(DAMAGED)?;
                }
                Ok(())
            }
            Self::OutputExists { path } => write!(
                formatter,
                "出力先が既に存在します: {}\n  当該ファイルの名前の変更または移動をしてからもう一度実行してください。",
                path.display()
            ),
            Self::PartExists { path } => write!(
                formatter,
                "作業ファイルが既に存在します: {}\n  同じ出力先で別の処理が動いているか、前回の残りです。消さずに残しています。",
                path.display()
            ),
            Self::StateBusy { path } => write!(
                formatter,
                "再開用のファイルが使用中です: {}\n  同じ出力先で別の umayado が動いています。それが終わってから、もう一度実行してください。",
                path.display()
            ),
            Self::StateUnusable { path, reason } => write!(
                formatter,
                "再開用のファイルを使えません: {}\n  理由: {reason}\n  このファイルは変更せずに残しています。最初から書き起こすときは、このファイルを別の名前に変えて（移動して）から、もう一度実行してください。",
                path.display()
            ),
            Self::SessionBusy => write!(
                formatter,
                "別の umayado がこのセッションを処理中です。終わってから再開してください。"
            ),
            Self::SessionConditionsChanged => write!(
                formatter,
                "続きから再開できません。アプリ、録音、モデルのどれかが変わっています。"
            ),
            Self::SessionUnusable { .. } => write!(
                formatter,
                "続きから再開できません。保存された進捗を使えません。"
            ),
            Self::OutputFailed { path, detail } => write!(
                formatter,
                "出力ファイルを書き込めません: {}\n  理由: {detail}",
                path.display()
            ),
            Self::Model(error) => error.fmt(formatter),
            Self::Engine { detail } => write!(formatter, "音声認識エンジンのエラー: {detail}"),
            Self::RegionUnfinished { seconds } => write!(
                formatter,
                "音声区間検出の上限を超過しています: {seconds} 秒を超えて 1 つの区間が続いています\n  音声を削除せず、処理を停止しました。"
            ),
            Self::Internal { detail } => write!(formatter, "内部エラー: {detail}"),
        }
    }
}

impl std::error::Error for Refusal {}

#[cfg(test)]
mod tests {
    use super::*;

    fn empty(damaged: bool) -> Refusal {
        Refusal::EmptyAudio {
            path: PathBuf::from("音声.wav"),
            damaged,
        }
    }

    #[test]
    fn an_empty_audio_refusal_says_when_the_file_may_be_broken() {
        let text = empty(true).to_string();
        assert!(text.contains("音声が入っていません"), "{text}");
        assert!(text.contains("破損している可能性があります"), "{text}");
        assert_eq!(empty(true).exit_code(), 2);
    }

    #[test]
    fn a_region_the_detector_never_finished_stops_the_run() {
        let refusal = Refusal::pipeline(
            std::path::Path::new("音声.wav"),
            std::path::Path::new("音声.txt"),
            &JournalPlace::BesideOutput,
            PipelineError::RegionUnfinished { limit: 960_000 },
        );
        let text = refusal.to_string();
        assert!(
            text.contains("音声区間検出の上限を超過しています"),
            "{text}"
        );
        assert!(text.contains("60 秒"), "{text}");
        assert_eq!(refusal.exit_code(), 1);
    }

    #[test]
    fn an_empty_audio_refusal_without_damage_says_nothing_about_breaking() {
        let text = empty(false).to_string();
        assert!(text.contains("音声が入っていません"), "{text}");
        assert!(!text.contains("破損している"), "{text}");
    }

    #[test]
    fn an_unusable_state_file_names_itself_and_how_to_move_it_aside() {
        let refusal = Refusal::StateUnusable {
            path: PathBuf::from("録音.txt.rsm"),
            reason: String::from("前回の実行と入力ファイル・モデル・実行条件のどれかが違います"),
        };
        let text = refusal.to_string();
        assert!(text.contains("録音.txt.rsm"), "{text}");
        assert!(text.contains("移動"), "{text}");
        assert!(text.contains("前回の実行と入力ファイル"), "{text}");
        assert_eq!(refusal.exit_code(), 2);
    }

    #[test]
    fn a_replay_mismatch_points_at_the_state_file_and_exits_two() {
        let refusal = Refusal::pipeline(
            Path::new("音声.wav"),
            Path::new("音声.txt"),
            &JournalPlace::BesideOutput,
            PipelineError::Output(resume::mismatch(
                "復旧ファイルと再検出した音声区間が一致しません",
            )),
        );
        assert!(
            matches!(refusal, Refusal::StateUnusable { .. }),
            "{refusal:?}"
        );
        if let Refusal::StateUnusable { path, reason } = &refusal {
            assert_eq!(path, &PathBuf::from("音声.txt.rsm"));
            assert!(reason.contains("一致しません"), "{reason}");
        }
        assert_eq!(refusal.exit_code(), 2);
    }

    #[test]
    fn a_locked_state_file_says_to_wait() {
        let refusal = Refusal::StateBusy {
            path: PathBuf::from("録音.txt.rsm"),
        };
        let text = refusal.to_string();
        assert!(text.contains("使用中"), "{text}");
        assert!(text.contains("録音.txt.rsm"), "{text}");
        assert_eq!(refusal.exit_code(), 2);
    }

    #[test]
    fn a_real_io_failure_on_the_state_file_keeps_exit_one() {
        let refusal = Refusal::journal(
            &JournalPlace::BesideOutput,
            Path::new("録音.txt.rsm"),
            io::Error::other("disk full"),
        );
        assert!(
            matches!(refusal, Refusal::OutputFailed { .. }),
            "{refusal:?}"
        );
        assert_eq!(refusal.exit_code(), 1);
    }

    #[test]
    fn the_command_line_keeps_its_journal_messages_and_paths() {
        let path = Path::new("録音.txt.rsm");
        let conditions = Refusal::state(
            &JournalPlace::BesideOutput,
            path,
            StateError::Unusable(UnusableReason::OtherConditions),
        );
        assert_eq!(
            conditions.to_string(),
            "再開用のファイルを使えません: 録音.txt.rsm\n  理由: 前回の実行と入力ファイル・モデル・実行条件のどれかが違います\n  このファイルは変更せずに残しています。最初から書き起こすときは、このファイルを別の名前に変えて（移動して）から、もう一度実行してください。"
        );
        assert_eq!(conditions.exit_code(), 2);

        let damaged = Refusal::state(
            &JournalPlace::BesideOutput,
            path,
            StateError::Unusable(UnusableReason::Unusable(String::from(
                "復旧ファイルのレコード長が不正です",
            ))),
        );
        assert_eq!(
            damaged.to_string(),
            "再開用のファイルを使えません: 録音.txt.rsm\n  理由: 復旧ファイルのレコード長が不正です\n  このファイルは変更せずに残しています。最初から書き起こすときは、このファイルを別の名前に変えて（移動して）から、もう一度実行してください。"
        );
        assert_eq!(damaged.exit_code(), 2);

        let busy = Refusal::state(&JournalPlace::BesideOutput, path, StateError::Busy);
        assert_eq!(
            busy.to_string(),
            "再開用のファイルが使用中です: 録音.txt.rsm\n  同じ出力先で別の umayado が動いています。それが終わってから、もう一度実行してください。"
        );
        assert_eq!(busy.exit_code(), 2);
    }

    #[test]
    fn a_kept_journal_refusal_uses_session_variants_and_hides_the_path() {
        let path = Path::new("records/1/recognition.rsm");
        let journal =
            umayado_ui_model::protocol::JobPath::from(path.to_string_lossy().into_owned());
        for place in [
            JournalPlace::Kept(journal.clone()),
            JournalPlace::KeptUnpublished(journal),
        ] {
            let changed = Refusal::unusable(&place, path, UnusableReason::OtherConditions);
            assert!(
                matches!(changed, Refusal::SessionConditionsChanged),
                "{changed:?}"
            );
            let damaged = Refusal::unusable(
                &place,
                path,
                UnusableReason::Unusable(String::from("復旧ファイルのレコード長が不正です")),
            );
            assert!(
                matches!(damaged, Refusal::SessionUnusable { .. }),
                "{damaged:?}"
            );
            let busy = Refusal::busy(&place, path);
            assert!(matches!(busy, Refusal::SessionBusy), "{busy:?}");
            for refusal in [changed, damaged, busy] {
                let text = refusal.to_string();
                assert!(!text.contains("recognition.rsm"), "{text}");
                assert!(!text.contains("移動"), "{text}");
                assert_eq!(refusal.exit_code(), 2);
            }
        }
    }
}
