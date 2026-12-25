use proptest::prelude::*;
use umayado_core::SamplePos;

use super::*;
use crate::protocol::ModelChoice;
use crate::record::{LabelId, RecordStatus};
use crate::settings::RunModels;

fn path(name: &str) -> JobPath {
    JobPath::from(name.to_owned())
}

fn models() -> ModelSelection {
    ModelSelection {
        asr: ModelChoice::File(path("asr.gguf")),
        vad: ModelChoice::File(path("vad.gguf")),
        diarization: None,
    }
}

fn spec() -> JobSpec {
    JobSpec {
        input: path("会議.wav"),
        output: path("会議.txt"),
        models: models(),
        journal: JournalPlace::BesideOutput,
    }
}

const SUMMARY: Summary = Summary {
    lines: 3,
    length: SamplePos::ZERO,
    skipped: None,
};

fn drop_files(names: &[&str]) -> UiAction {
    UiAction::DropFiles(names.iter().map(PathBuf::from).collect())
}

fn start() -> UiAction {
    UiAction::Start(JournalPlace::BesideOutput)
}

fn kept_spec() -> JobSpec {
    JobSpec {
        input: path("会議.wav"),
        output: path("会議.txt"),
        models: models(),
        journal: JournalPlace::Kept(path("records/meeting/recognition.rsm")),
    }
}

fn saved_record(status: RecordStatus) -> Record {
    let mut record = Record::new(
        "保存.wav",
        "保存.txt",
        models(),
        RunModels {
            asr: "asr".to_owned(),
            vad: "vad".to_owned(),
            diarization: None,
        },
        LabelId::new(1),
        0,
    );
    record.status = status;
    record
}

fn saved_journal() -> JobPath {
    path("records/saved/recognition.rsm")
}

fn saved_spec() -> JobSpec {
    JobSpec {
        input: path("保存.wav"),
        output: path("保存.txt"),
        models: models(),
        journal: JournalPlace::Kept(saved_journal()),
    }
}

fn open_saved(status: RecordStatus) -> UiAction {
    open_saved_with_journal(status, true)
}

fn open_saved_with_journal(status: RecordStatus, journal_exists: bool) -> UiAction {
    UiAction::OpenRecord {
        record: Box::new(saved_record(status)),
        journal: saved_journal(),
        journal_exists,
    }
}

fn saved_interrupted() -> RecordStatus {
    RecordStatus::Interrupted {
        reached: SamplePos::new(32_000),
        settled: SamplePos::new(16_000),
    }
}

fn saved_failed() -> RecordStatus {
    RecordStatus::Failed {
        failure: Failure::Refused("理由".to_owned()),
        reached: SamplePos::new(32_000),
        settled: SamplePos::new(16_000),
    }
}

fn saved_done() -> RecordStatus {
    RecordStatus::Done {
        lines: SUMMARY.lines,
        length: SUMMARY.length,
        skipped: SUMMARY.skipped,
    }
}

fn exited(code: i32) -> UiAction {
    UiAction::WorkerExited {
        code: Some(code),
        journal_exists: true,
    }
}

fn says(event: WorkerEvent) -> UiAction {
    UiAction::WorkerEvent(event)
}

#[cfg(windows)]
fn non_unicode_path() -> PathBuf {
    use std::os::windows::ffi::OsStringExt;
    std::ffi::OsString::from_wide(&[0xd800, 0x2e]).into()
}

#[cfg(unix)]
fn non_unicode_path() -> PathBuf {
    use std::os::unix::ffi::OsStringExt;
    std::ffi::OsString::from_vec(vec![0xff]).into()
}

fn after(actions: impl IntoIterator<Item = UiAction>) -> Session {
    let mut session = Session::new();
    for action in actions {
        session.handle(action);
    }
    session
}

fn running() -> Session {
    after([
        drop_files(&["会議.wav"]),
        UiAction::SelectModels(models()),
        start(),
    ])
}

fn active() -> [Session; 3] {
    [None, Some(UiAction::Pause), Some(UiAction::Cancel)].map(|action| {
        let mut session = running();
        if let Some(action) = action {
            session.handle(action);
        }
        session
    })
}

const AWAKE: SessionEffect = SessionEffect::SetSleepInhibit(true);
const MAY_SLEEP: SessionEffect = SessionEffect::SetSleepInhibit(false);

#[test]
fn starting_spawns_a_worker_and_hands_it_the_job() {
    let mut session = after([drop_files(&["会議.wav"]), UiAction::SelectModels(models())]);
    assert_eq!(
        session.handle(start()),
        [
            AWAKE,
            SessionEffect::SpawnWorker(JobId(1)),
            SessionEffect::SendCommand(HostCommand::Start(Box::new(spec()))),
        ]
    );
    let stage = |session: &Session| session.state().active_job().map(|job| job.stage);
    assert_eq!(stage(&session), Some(Stage::LoadingModels));
    session.handle(says(WorkerEvent::Ready));
    assert_eq!(stage(&session), Some(Stage::Transcribing));
    assert_eq!(session.handle(start()), []);
}

#[test]
fn starting_without_a_recording_or_models_says_which_is_missing() {
    let mut session = Session::new();
    assert_eq!(session.handle(start()), []);
    assert_eq!(session.banner(), Some(Banner::NoInput));
    session.handle(UiAction::PickFile("会議.wav".into()));
    assert_eq!(session.banner(), None);
    assert_eq!(session.handle(start()), []);
    assert_eq!(session.banner(), Some(Banner::NoModels));
    session.handle(UiAction::SelectModels(models()));
    assert_eq!(session.banner(), None);
    assert_eq!(session.state(), &SessionState::Idle);
}

#[test]
fn starting_uses_the_journal_place_it_is_given() {
    let mut session = after([drop_files(&["会議.wav"]), UiAction::SelectModels(models())]);
    let place = JournalPlace::Kept(path("records/meeting/recognition.rsm"));
    assert_eq!(
        session.handle(UiAction::Start(place)),
        [
            AWAKE,
            SessionEffect::SpawnWorker(JobId(1)),
            SessionEffect::SendCommand(HostCommand::Start(Box::new(kept_spec()))),
        ]
    );
    assert_eq!(
        session.state().active_job().map(|job| &job.spec),
        Some(&kept_spec())
    );
}

#[test]
fn output_names_are_trimmed_and_joined_under_the_folder() {
    let dir = Path::new("保存先");
    assert_eq!(
        compose_output_path(dir, "会議.txt"),
        Ok(dir.join("会議.txt"))
    );
    assert_eq!(
        compose_output_path(dir, "  会議.txt"),
        Ok(dir.join("会議.txt"))
    );
    assert_eq!(
        compose_output_path(dir, "\u{3000}会議.txt"),
        Ok(dir.join("会議.txt"))
    );
    assert_eq!(
        compose_output_path(dir, "a b(1).txt"),
        Ok(dir.join("a b(1).txt"))
    );
    assert_eq!(compose_output_path(dir, ".hidden"), Ok(dir.join(".hidden")));
    for name in [
        "console.txt",
        "com0.txt",
        "com10.txt",
        "lpt0.txt",
        "lpt10.txt",
        "aux_notes.txt",
        "prn2.txt",
        "COM¹0.txt",
    ] {
        assert_eq!(
            compose_output_path(dir, name),
            Ok(dir.join(name)),
            "{name:?}"
        );
    }
}

#[test]
fn output_names_with_empty_or_reserved_words_are_refused() {
    let dir = Path::new("出力");
    for name in ["", "   "] {
        assert_eq!(
            compose_output_path(dir, name),
            Err(OutputNameError::Empty),
            "{name:?}"
        );
    }
    for name in [".", "..", " . ", " .. "] {
        assert_eq!(
            compose_output_path(dir, name),
            Err(OutputNameError::ReservedName),
            "{name:?}"
        );
    }
}

#[test]
fn output_names_with_reserved_windows_device_names_are_refused() {
    let dir = Path::new("出力");
    let mut reserved: Vec<String> = [
        "CON",
        "con",
        "Con.txt",
        "PRN",
        "prn.log",
        "AUX",
        "aux.txt",
        "NUL",
        "nul.txt",
        "CoM¹.log",
        "com²",
        "COM³.txt",
        "lpt³",
        "LPT¹.txt",
        "LPT²",
        "CON .txt",
        "nul .log",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect();
    for digit in 1..=9 {
        reserved.push(format!("COM{digit}"));
        reserved.push(format!("com{digit}.txt"));
        reserved.push(format!("LPT{digit}"));
        reserved.push(format!("lpt{digit}.log"));
    }
    for name in &reserved {
        assert_eq!(
            compose_output_path(dir, name),
            Err(OutputNameError::ReservedName),
            "{name:?}"
        );
    }
}

#[test]
fn output_names_with_path_separators_or_windows_forbidden_characters_are_refused() {
    let dir = Path::new("出力");
    for name in [
        "a/b.txt",
        "a\\b.txt",
        "/",
        "\\",
        "a\0b",
        "a<b",
        "a>b",
        "a:b",
        "a\"b",
        "a|b",
        "a?b",
        "a*b",
        "a\tb.txt",
        "\tfoo.txt",
        "a\nb.txt",
        "a\rb.txt",
        "\u{001F}",
        "a\u{001F}b",
    ] {
        assert_eq!(
            compose_output_path(dir, name),
            Err(OutputNameError::ForbiddenChar),
            "{name:?}"
        );
    }
}

#[test]
fn output_names_with_a_trailing_dot_or_space_are_refused() {
    let dir = Path::new("出力");
    for name in [
        "foo.",
        "foo. ",
        "foo .",
        "...",
        "foo ",
        " foo ",
        "foo.\u{3000}",
        "\u{3000}foo ",
    ] {
        assert_eq!(
            compose_output_path(dir, name),
            Err(OutputNameError::TrailingDot),
            "{name:?}"
        );
    }
}

#[test]
fn output_name_errors_explain_themselves_in_japanese() {
    assert_eq!(
        OutputNameError::Empty.japanese(),
        "出力ファイル名を入力してください。"
    );
    assert_eq!(
        OutputNameError::ReservedName.japanese(),
        "出力ファイル名に \".\"や \"..\" 、予約された名前は使用できません。"
    );
    assert_eq!(
        OutputNameError::ForbiddenChar.japanese(),
        "ファイル名に扱えない文字が含まれています。"
    );
    assert_eq!(
        OutputNameError::TrailingDot.japanese(),
        "ファイル名の末尾に . や空白は置けません。"
    );
}

#[test]
fn a_new_input_resets_the_output_to_its_default() {
    let mut session = Session::new();
    assert_eq!(session.output(), None);
    assert_eq!(session.setup_output(), None);
    assert_eq!(session.handle(drop_files(&["会議.wav"])), []);
    assert_eq!(session.output(), Some(&path("会議.txt")));
    assert_eq!(session.setup_output(), Some(&path("会議.txt")));
    assert_eq!(session.handle(UiAction::SetOutput("別名.txt".into())), []);
    assert_eq!(session.output(), Some(&path("別名.txt")));
    assert_eq!(session.input(), Some(&path("会議.wav")));
    assert_eq!(session.setup_output(), Some(&path("別名.txt")));
    assert_eq!(session.handle(UiAction::PickFile("次.m4a".into())), []);
    assert_eq!(session.input(), Some(&path("次.m4a")));
    assert_eq!(session.output(), Some(&path("次.txt")));
    assert_eq!(session.setup_output(), Some(&path("次.txt")));
}

#[test]
fn setting_the_output_without_an_input_changes_nothing() {
    let mut session = Session::new();
    assert_eq!(session.handle(UiAction::SetOutput("別名.txt".into())), []);
    assert_eq!(session.output(), None);
    assert_eq!(session.banner(), None);
}

#[test]
fn setting_the_output_changes_where_the_job_writes() {
    let mut session = after([
        drop_files(&["会議.wav"]),
        UiAction::SetOutput("メモ.txt".into()),
        UiAction::SelectModels(models()),
    ]);
    let mut expected = spec();
    expected.output = path("メモ.txt");
    assert_eq!(
        session.handle(start()),
        [
            AWAKE,
            SessionEffect::SpawnWorker(JobId(1)),
            SessionEffect::SendCommand(HostCommand::Start(Box::new(expected))),
        ]
    );
}

#[test]
fn setting_the_output_while_a_job_is_active_or_discarding_is_refused() {
    let mut discarding = running();
    discarding.handle(says(WorkerEvent::Paused));
    discarding.handle(exited(0));
    discarding.handle(UiAction::Cancel);
    assert_eq!(discarding.state(), &SessionState::Discarding(spec()));
    for mut session in active().into_iter().chain(std::iter::once(discarding)) {
        let before = session.output().cloned();
        assert_eq!(session.handle(UiAction::SetOutput("別名.txt".into())), []);
        assert_eq!(session.banner(), Some(Banner::Busy));
        assert_eq!(session.output(), before.as_ref());
    }
}

#[test]
fn setting_the_output_clears_output_notices_and_leaves_other_notices() {
    let mut session = after([drop_files(&["会議.wav"])]);
    session.handle(drop_files(&["a.wav", "b.wav"]));
    assert_eq!(session.banner(), Some(Banner::ManyFiles));
    assert_eq!(session.handle(UiAction::SetOutput("別名.txt".into())), []);
    assert_eq!(session.banner(), Some(Banner::ManyFiles));
    assert_eq!(session.output(), Some(&path("別名.txt")));

    let mut no_input = Session::new();
    no_input.chosen = Some(ChosenPaths {
        input: path("会議.wav"),
        output: path("会議.txt"),
    });
    no_input.banner = Some(Banner::NoInput);
    assert_eq!(no_input.handle(UiAction::SetOutput("別名.txt".into())), []);
    assert_eq!(no_input.banner(), None);
}

#[cfg(any(windows, unix))]
#[test]
fn setting_the_output_to_a_non_unicode_path_is_refused_until_a_valid_one_is_set() {
    let mut session = after([drop_files(&["会議.wav"])]);
    assert_eq!(session.handle(UiAction::SetOutput(non_unicode_path())), []);
    assert_eq!(session.banner(), Some(Banner::PathNotUnicode));
    assert_eq!(session.output(), Some(&path("会議.txt")));
    assert_eq!(session.input(), Some(&path("会議.wav")));
    assert_eq!(session.handle(UiAction::SetOutput("別名.txt".into())), []);
    assert_eq!(session.banner(), None);
    assert_eq!(session.output(), Some(&path("別名.txt")));
}

#[test]
fn files_dropped_on_an_active_job_are_refused_and_change_nothing_else() {
    for before in active() {
        for names in [&["次.wav"][..], &["次.wav", "その次.wav"]] {
            let mut session = before.clone();
            assert_eq!(session.handle(drop_files(names)), []);
            assert_eq!(session.banner(), Some(Banner::Busy));
            session.handle(UiAction::DismissBanner);
            assert_eq!(session, before);
        }
    }
}

#[test]
fn many_files_at_once_are_refused_and_the_choice_stays() {
    let mut session = after([drop_files(&["会議.wav"])]);
    session.handle(drop_files(&["a.wav", "b.wav"]));
    assert_eq!(session.banner(), Some(Banner::ManyFiles));
    assert_eq!(session.input(), Some(&path("会議.wav")));
    let before = session.clone();
    session.handle(drop_files(&[]));
    assert_eq!(session, before);
}

#[cfg(any(windows, unix))]
#[test]
fn a_name_that_unicode_cannot_spell_is_refused() {
    let session = after([UiAction::PickFile(non_unicode_path())]);
    assert_eq!(session.banner(), Some(Banner::PathNotUnicode));
    assert_eq!(session.input(), None);
    assert_eq!(session.output(), None);
}

#[test]
fn a_paused_job_goes_on_with_the_same_files_and_models() {
    let mut session = running();
    assert_eq!(
        session.handle(UiAction::Pause),
        [SessionEffect::SendCommand(HostCommand::Pause)]
    );
    session.handle(says(WorkerEvent::Paused));
    assert!(matches!(session.state(), SessionState::Pausing(_)));
    assert_eq!(
        session.handle(UiAction::Resume),
        [],
        "the worker still holds the journal"
    );
    assert_eq!(session.handle(exited(0)), [MAY_SLEEP]);
    assert_eq!(session.state(), &SessionState::Paused(spec()));

    let mut other = models();
    other.diarization = Some(ModelChoice::File(path("diar.gguf")));
    session.handle(UiAction::SelectModels(other.clone()));
    assert_eq!(session.models(), Some(&other));
    assert_eq!(
        session.handle(UiAction::Resume),
        [
            AWAKE,
            SessionEffect::SpawnWorker(JobId(2)),
            SessionEffect::SendCommand(HostCommand::Start(Box::new(spec()))),
        ]
    );
}

#[test]
fn another_recording_takes_the_place_of_a_paused_one() {
    let mut session = running();
    session.handle(says(WorkerEvent::Paused));
    session.handle(exited(0));
    assert_eq!(session.handle(drop_files(&["次.wav"])), []);
    assert_eq!(session.state(), &SessionState::Idle);
    assert_eq!(session.input(), Some(&path("次.wav")));
}

#[test]
fn a_worker_that_says_nothing_has_crashed_whatever_its_exit_code() {
    for mut session in [running(), active()[1].clone()] {
        assert_eq!(session.handle(exited(0)), [MAY_SLEEP]);
        assert_eq!(
            session.state(),
            &SessionState::Failed {
                spec: spec(),
                failure: Failure::Crashed { code: Some(0) },
                resumable: true,
            }
        );
        assert_eq!(session.state().resumable_job(), Some(&spec()));
    }
}

#[test]
fn a_killed_cancel_with_a_journal_discards_it_before_returning_idle() {
    let mut session = running();
    session.handle(UiAction::Cancel);
    session.handle(UiAction::Cancel);
    assert_eq!(
        session.handle(exited(0)),
        [MAY_SLEEP, SessionEffect::DiscardJournal(spec())]
    );
    assert_eq!(session.state(), &SessionState::Discarding(spec()));
    assert_eq!(session.handle(UiAction::JournalDiscarded(Ok(()))), []);
    assert_eq!(session.state(), &SessionState::Idle);
}

#[test]
fn a_crash_before_the_journal_cannot_be_resumed() {
    let mut session = running();
    session.handle(UiAction::WorkerExited {
        code: None,
        journal_exists: false,
    });
    assert_eq!(session.state().resumable_job(), None);
    assert_eq!(session.handle(UiAction::Resume), []);
    assert_eq!(session.handle(start()).len(), 3);
}

#[test]
fn a_refusal_shows_the_reason_the_worker_gave() {
    let mut session = running();
    session.handle(says(WorkerEvent::Refused("理由".to_owned())));
    session.handle(exited(2));
    assert!(matches!(
        session.state(),
        SessionState::Failed { failure: Failure::Refused(reason), .. } if reason == "理由"
    ));
}

#[test]
fn a_finished_job_is_complete_even_when_it_was_being_stopped() {
    for mut session in active() {
        session.handle(says(WorkerEvent::Finished(SUMMARY)));
        assert_eq!(session.handle(exited(0)), [MAY_SLEEP]);
        assert_eq!(
            session.state(),
            &SessionState::Completed {
                spec: spec(),
                summary: SUMMARY,
            }
        );
    }
}

#[test]
fn a_cancel_is_asked_for_once_and_then_forced_once() {
    for code in [0, 1] {
        let mut session = running();
        assert_eq!(
            session.handle(UiAction::Cancel),
            [SessionEffect::SendCommand(HostCommand::Cancel)]
        );
        assert_eq!(
            session.handle(UiAction::Cancel),
            [SessionEffect::ForceKillWorker]
        );
        assert_eq!(session.handle(UiAction::Cancel), []);
        assert_eq!(
            session.handle(exited(code)),
            [MAY_SLEEP, SessionEffect::DiscardJournal(spec())]
        );
        assert_eq!(session.state(), &SessionState::Discarding(spec()));
        assert_eq!(session.handle(UiAction::JournalDiscarded(Ok(()))), []);
        assert_eq!(session.state(), &SessionState::Idle);
    }
}

#[test]
fn a_cancel_timeout_force_kills_once_and_its_exit_discards_the_journal() {
    for code in [0, 1] {
        let mut session = running();
        assert_eq!(
            session.handle(UiAction::Cancel),
            [SessionEffect::SendCommand(HostCommand::Cancel)]
        );
        let id = session.state().active_job().map(|job| job.id()).unwrap();
        assert_eq!(
            session.handle(UiAction::CancelTimedOut(id)),
            [SessionEffect::ForceKillWorker]
        );
        assert_eq!(session.handle(UiAction::CancelTimedOut(id)), []);
        assert_eq!(session.handle(UiAction::Cancel), []);
        assert_eq!(
            session.handle(exited(code)),
            [MAY_SLEEP, SessionEffect::DiscardJournal(spec())]
        );
        assert_eq!(session.state(), &SessionState::Discarding(spec()));
        assert_eq!(session.handle(UiAction::JournalDiscarded(Ok(()))), []);
        assert_eq!(session.state(), &SessionState::Idle);
    }
}

#[test]
fn a_cancel_whose_worker_exits_without_a_journal_still_discards() {
    let mut session = running();
    session.handle(UiAction::Cancel);
    assert_eq!(
        session.handle(UiAction::WorkerExited {
            code: Some(0),
            journal_exists: false,
        }),
        [MAY_SLEEP, SessionEffect::DiscardJournal(spec())]
    );
    assert_eq!(session.state(), &SessionState::Discarding(spec()));
    assert_eq!(session.handle(UiAction::JournalDiscarded(Ok(()))), []);
    assert_eq!(session.state(), &SessionState::Idle);
}

#[test]
fn a_cancel_refused_by_the_worker_keeps_the_reason_and_journal_resumable() {
    let mut session = running();
    session.handle(UiAction::Cancel);
    session.handle(says(WorkerEvent::Refused("理由".to_owned())));
    assert_eq!(session.handle(exited(2)), [MAY_SLEEP]);
    assert_eq!(
        session.state(),
        &SessionState::Failed {
            spec: spec(),
            failure: Failure::Refused("理由".to_owned()),
            resumable: true,
        }
    );
}

#[test]
fn a_cancel_timeout_before_any_cancel_changes_nothing() {
    let mut session = running();
    assert_eq!(session.handle(UiAction::CancelTimedOut(JobId(1))), []);
    assert!(matches!(session.state(), SessionState::Running(_)));
}

#[test]
fn a_stale_cancel_timeout_from_an_older_job_does_not_kill_the_new_one() {
    let mut session = running();
    let first = session.state().active_job().map(|job| job.id()).unwrap();
    session.handle(says(WorkerEvent::Paused));
    session.handle(exited(0));
    assert_eq!(session.state(), &SessionState::Paused(spec()));
    assert_eq!(
        session.handle(UiAction::Resume),
        [
            AWAKE,
            SessionEffect::SpawnWorker(JobId(2)),
            SessionEffect::SendCommand(HostCommand::Start(Box::new(spec()))),
        ]
    );
    let second = session.state().active_job().map(|job| job.id()).unwrap();
    assert_ne!(first, second);
    assert_eq!(
        session.handle(UiAction::Cancel),
        [SessionEffect::SendCommand(HostCommand::Cancel)]
    );
    assert_eq!(session.handle(UiAction::CancelTimedOut(first)), []);
    assert!(matches!(
        session.state(),
        SessionState::Cancelling {
            cancellation: Cancellation::Waiting,
            ..
        }
    ));
    assert_eq!(
        session.handle(UiAction::CancelTimedOut(second)),
        [SessionEffect::ForceKillWorker]
    );
    assert!(matches!(
        session.state(),
        SessionState::Cancelling {
            cancellation: Cancellation::Killing,
            ..
        }
    ));
}

#[test]
fn a_busy_banner_clears_when_the_worker_exits() {
    for mut session in active() {
        session.handle(drop_files(&["次.wav"]));
        assert_eq!(session.banner(), Some(Banner::Busy));
        session.handle(exited(0));
        assert_eq!(session.banner(), None);
        assert!(session.state().active_job().is_none());
    }
}

#[test]
fn a_cancel_wins_over_a_pause_already_under_way() {
    let mut session = running();
    session.handle(UiAction::Pause);
    session.handle(UiAction::Cancel);
    session.handle(says(WorkerEvent::Paused));
    assert_eq!(
        session.handle(exited(0)),
        [MAY_SLEEP, SessionEffect::DiscardJournal(spec())]
    );
    assert_eq!(session.state(), &SessionState::Discarding(spec()));
    assert_eq!(session.handle(UiAction::JournalDiscarded(Ok(()))), []);
    assert_eq!(session.state(), &SessionState::Idle);
}

#[test]
fn a_paused_job_can_be_given_up_without_a_worker() {
    let mut session = running();
    session.handle(says(WorkerEvent::Paused));
    session.handle(exited(0));
    assert_eq!(
        session.handle(UiAction::Cancel),
        [SessionEffect::DiscardJournal(spec())]
    );
    assert_eq!(session.state(), &SessionState::Discarding(spec()));
    assert_eq!(session.handle(UiAction::JournalDiscarded(Ok(()))), []);
    assert_eq!(session.state(), &SessionState::Idle);
}

#[test]
fn discarding_refuses_files_and_ignores_job_controls_until_done() {
    let mut session = running();
    session.handle(says(WorkerEvent::Paused));
    session.handle(exited(0));
    session.handle(UiAction::Cancel);
    assert_eq!(session.state(), &SessionState::Discarding(spec()));
    assert_eq!(session.handle(start()), []);
    assert_eq!(session.handle(UiAction::Resume), []);
    assert_eq!(session.handle(UiAction::Pause), []);
    assert_eq!(session.handle(UiAction::Cancel), []);
    assert_eq!(session.handle(UiAction::CancelTimedOut(JobId(1))), []);
    assert_eq!(session.handle(drop_files(&["次.wav"])), []);
    assert_eq!(session.banner(), Some(Banner::Busy));
    session.handle(UiAction::DismissBanner);
    assert_eq!(session.handle(UiAction::PickFile("次.wav".into())), []);
    assert_eq!(session.banner(), Some(Banner::Busy));
    assert_eq!(session.state(), &SessionState::Discarding(spec()));
    assert_eq!(session.handle(UiAction::JournalDiscarded(Ok(()))), []);
    assert_eq!(session.banner(), None);
    assert_eq!(session.state(), &SessionState::Idle);
}

#[test]
fn a_failed_discard_can_be_retried_or_set_up_again_and_says_the_reason() {
    let mut session = running();
    session.handle(says(WorkerEvent::Paused));
    session.handle(exited(0));
    session.handle(UiAction::Cancel);
    assert_eq!(
        session.handle(UiAction::JournalDiscarded(Err("消せません".to_owned()))),
        []
    );
    assert_eq!(
        session.state(),
        &SessionState::Failed {
            spec: spec(),
            failure: Failure::Refused("消せません".to_owned()),
            resumable: true,
        }
    );
    assert_eq!(
        session.handle(UiAction::Resume),
        [
            AWAKE,
            SessionEffect::SpawnWorker(JobId(2)),
            SessionEffect::SendCommand(HostCommand::Start(Box::new(spec()))),
        ]
    );
    let mut failed = running();
    failed.handle(says(WorkerEvent::Paused));
    failed.handle(exited(0));
    failed.handle(UiAction::Cancel);
    failed.handle(UiAction::JournalDiscarded(Err("消せません".to_owned())));
    assert_eq!(failed.handle(UiAction::SetupAgain), []);
    assert_eq!(failed.state(), &SessionState::Idle);
    assert_eq!(
        failed.handle(start()),
        [
            AWAKE,
            SessionEffect::SpawnWorker(JobId(2)),
            SessionEffect::SendCommand(HostCommand::Start(Box::new(spec()))),
        ]
    );
}

#[test]
fn opening_a_saved_record_restores_its_state_without_a_worker() {
    for (status, expected) in [
        (saved_interrupted(), SessionState::Paused(saved_spec())),
        (
            saved_failed(),
            SessionState::Failed {
                spec: saved_spec(),
                failure: Failure::Refused("理由".to_owned()),
                resumable: true,
            },
        ),
        (
            saved_done(),
            SessionState::Completed {
                spec: saved_spec(),
                summary: SUMMARY,
            },
        ),
    ] {
        let mut session = Session::new();
        let action = open_saved(status);
        let (effects, accepted) = session.handle_with_acceptance(action);
        assert_eq!(effects, []);
        assert!(accepted);
        assert_eq!(session.state(), &expected);
        assert_eq!(session.input(), Some(&path("保存.wav")));
        assert_eq!(session.output(), Some(&path("保存.txt")));
        assert_eq!(session.models(), Some(&models()));
    }
}

#[test]
fn an_opened_paused_record_resumes_with_its_own_journal() {
    let mut session = Session::new();
    assert_eq!(session.handle(open_saved(saved_interrupted())), []);
    assert_eq!(session.state(), &SessionState::Paused(saved_spec()));
    assert_eq!(session.state().resumable_job(), Some(&saved_spec()));
    assert_eq!(
        session.handle(UiAction::Resume),
        [
            AWAKE,
            SessionEffect::SpawnWorker(JobId(1)),
            SessionEffect::SendCommand(HostCommand::Start(Box::new(saved_spec()))),
        ]
    );
}

#[test]
fn an_opened_failed_record_keeps_the_transcript_and_offers_resume_and_setup_again() {
    let mut session = Session::new();
    assert_eq!(session.handle(open_saved(saved_failed())), []);
    assert_eq!(
        session.state(),
        &SessionState::Failed {
            spec: saved_spec(),
            failure: Failure::Refused("理由".to_owned()),
            resumable: true,
        }
    );
    assert_eq!(session.setup_input(), None);
    assert_eq!(session.setup_output(), None);
    assert_eq!(
        session.handle(UiAction::Resume),
        [
            AWAKE,
            SessionEffect::SpawnWorker(JobId(1)),
            SessionEffect::SendCommand(HostCommand::Start(Box::new(saved_spec()))),
        ]
    );
    session.handle(says(WorkerEvent::Refused("また理由".to_owned())));
    session.handle(exited(0));
    assert_eq!(
        session.state(),
        &SessionState::Failed {
            spec: saved_spec(),
            failure: Failure::Refused("また理由".to_owned()),
            resumable: true,
        }
    );
    assert_eq!(session.handle(UiAction::SetupAgain), []);
    assert_eq!(session.state(), &SessionState::Idle);
    assert_eq!(session.setup_input(), Some(&path("保存.wav")));
    assert_eq!(session.setup_output(), Some(&path("保存.txt")));
    assert_eq!(session.models(), Some(&models()));
    let mut expected = saved_spec();
    expected.journal = JournalPlace::BesideOutput;
    assert_eq!(
        session.handle(start()),
        [
            AWAKE,
            SessionEffect::SpawnWorker(JobId(2)),
            SessionEffect::SendCommand(HostCommand::Start(Box::new(expected))),
        ]
    );
}

#[test]
fn an_opened_failed_record_without_a_journal_opens_the_setup_with_its_chosen_job() {
    let mut session = Session::new();
    assert_eq!(
        session.handle(open_saved_with_journal(saved_failed(), false)),
        []
    );
    assert_eq!(
        session.state(),
        &SessionState::Failed {
            spec: saved_spec(),
            failure: Failure::Refused("理由".to_owned()),
            resumable: false,
        }
    );
    assert_eq!(session.setup_input(), Some(&path("保存.wav")));
    assert_eq!(session.setup_output(), Some(&path("保存.txt")));
    assert_eq!(session.handle(UiAction::Resume), []);
    let mut expected = saved_spec();
    expected.journal = JournalPlace::BesideOutput;
    assert_eq!(
        session.handle(start()),
        [
            AWAKE,
            SessionEffect::SpawnWorker(JobId(1)),
            SessionEffect::SendCommand(HostCommand::Start(Box::new(expected))),
        ]
    );
}

#[test]
fn opening_a_failed_record_keeps_whether_it_refused_or_crashed() {
    let crashed = RecordStatus::Failed {
        failure: Failure::Crashed { code: Some(9) },
        reached: SamplePos::new(4),
        settled: SamplePos::new(2),
    };
    let mut session = Session::new();
    session.handle(open_saved_with_journal(crashed, true));
    assert_eq!(
        session.state(),
        &SessionState::Failed {
            spec: saved_spec(),
            failure: Failure::Crashed { code: Some(9) },
            resumable: true,
        }
    );
}

#[test]
fn setup_again_only_leaves_a_failed_job_with_a_journal() {
    let mut paused = Session::new();
    paused.handle(open_saved(saved_interrupted()));
    let before = paused.clone();
    assert_eq!(paused.handle(UiAction::SetupAgain), []);
    assert_eq!(paused, before);

    let mut fresh = running();
    fresh.handle(UiAction::WorkerExited {
        code: None,
        journal_exists: false,
    });
    let before = fresh.clone();
    assert_eq!(fresh.handle(UiAction::SetupAgain), []);
    assert_eq!(fresh, before);
}

#[test]
fn opening_a_saved_record_is_refused_while_a_job_is_active_or_discarding() {
    let mut discarding = running();
    discarding.handle(says(WorkerEvent::Paused));
    discarding.handle(exited(0));
    discarding.handle(UiAction::Cancel);
    assert_eq!(discarding.state(), &SessionState::Discarding(spec()));
    for mut session in active().into_iter().chain(std::iter::once(discarding)) {
        let before = session.clone();
        assert_eq!(session.handle(open_saved(saved_done())), []);
        assert_eq!(session.banner(), Some(Banner::OpenBusy));
        session.handle(UiAction::DismissBanner);
        assert_eq!(session, before);
    }
    assert_ne!(Banner::OpenBusy.japanese(), Banner::Busy.japanese());
    assert!(Banner::OpenBusy.japanese().contains("一時停止"));
    assert!(Banner::Busy.japanese().contains("ファイル"));
}

#[test]
fn the_open_busy_banner_clears_when_the_worker_exits_or_the_discard_ends() {
    for mut session in active() {
        session.handle(open_saved(saved_done()));
        assert_eq!(session.banner(), Some(Banner::OpenBusy));
        session.handle(exited(0));
        assert_eq!(session.banner(), None);
    }
    let mut discarding = running();
    discarding.handle(says(WorkerEvent::Paused));
    discarding.handle(exited(0));
    discarding.handle(UiAction::Cancel);
    discarding.handle(open_saved(saved_done()));
    assert_eq!(discarding.banner(), Some(Banner::OpenBusy));
    discarding.handle(UiAction::JournalDiscarded(Ok(())));
    assert_eq!(discarding.banner(), None);
}

#[test]
fn closing_the_open_job_returns_idle_without_touching_its_journal() {
    for status in [saved_interrupted(), saved_failed(), saved_done()] {
        let mut session = Session::new();
        session.handle(open_saved(status));
        assert_eq!(session.handle(UiAction::Close), []);
        assert_eq!(session.state(), &SessionState::Idle);
        assert_eq!(session.input(), None);
        assert_eq!(session.output(), None);
        assert_eq!(session.setup_input(), None);
    }
    for mut session in active() {
        let before = session.clone();
        assert_eq!(session.handle(UiAction::Close), []);
        assert_eq!(session, before);
    }
    let mut discarding = running();
    discarding.handle(says(WorkerEvent::Paused));
    discarding.handle(exited(0));
    discarding.handle(UiAction::Cancel);
    let before = discarding.clone();
    assert_eq!(discarding.handle(UiAction::Close), []);
    assert_eq!(discarding, before);
    let mut idle = after([drop_files(&["会議.wav"])]);
    let before = idle.clone();
    assert_eq!(idle.handle(UiAction::Close), []);
    assert_eq!(idle, before);
}

#[test]
fn opening_another_saved_record_replaces_an_open_one_without_discard() {
    let mut session = Session::new();
    session.handle(open_saved(saved_interrupted()));
    assert_eq!(session.handle(open_saved(saved_done())), []);
    assert_eq!(
        session.state(),
        &SessionState::Completed {
            spec: saved_spec(),
            summary: SUMMARY,
        }
    );
}

#[test]
fn only_cancel_discards_a_journal_from_an_open_saved_record() {
    let mut session = Session::new();
    session.handle(open_saved(saved_interrupted()));
    for action in [
        UiAction::Close,
        open_saved(saved_done()),
        UiAction::PickFile("次.wav".into()),
        UiAction::DismissBanner,
    ] {
        let mut copy = session.clone();
        assert!(
            !copy
                .handle(action)
                .iter()
                .any(|effect| matches!(effect, SessionEffect::DiscardJournal(_)))
        );
    }
    let mut cancelled = session.clone();
    assert_eq!(
        cancelled.handle(UiAction::Cancel),
        [SessionEffect::DiscardJournal(saved_spec())]
    );
    assert_eq!(cancelled.state(), &SessionState::Discarding(saved_spec()));
}

#[test]
fn unexpected_cancelled_event_while_running_respects_journal_presence() {
    let mut session = running();
    session.handle(says(WorkerEvent::Cancelled));
    assert_eq!(
        session.handle(UiAction::WorkerExited {
            code: Some(0),
            journal_exists: false,
        }),
        [MAY_SLEEP]
    );
    assert_eq!(session.state(), &SessionState::Idle);

    let mut session = running();
    session.handle(says(WorkerEvent::Cancelled));
    assert_eq!(
        session.handle(UiAction::WorkerExited {
            code: Some(0),
            journal_exists: true,
        }),
        [MAY_SLEEP, SessionEffect::DiscardJournal(spec())]
    );
    assert_eq!(session.state(), &SessionState::Discarding(spec()));
}

#[test]
fn spurious_worker_exit_while_discarding_keeps_busy_banner() {
    let mut session = running();
    session.handle(says(WorkerEvent::Paused));
    session.handle(exited(0));
    session.handle(UiAction::Cancel);
    assert_eq!(session.state(), &SessionState::Discarding(spec()));

    session.handle(drop_files(&["別.wav"]));
    assert_eq!(session.banner(), Some(Banner::Busy));

    assert!(session.handle(exited(0)).is_empty());
    assert_eq!(session.banner(), Some(Banner::Busy));
}

#[test]
fn setup_input_is_the_chosen_file_only_when_a_job_can_be_set_up() {
    let input = path("会議.wav");
    let default_output = path("会議.txt");
    let mut idle = Session::new();
    assert_eq!(idle.setup_input(), None, "idle without a file");
    assert_eq!(idle.setup_output(), None, "idle without a file");
    idle.handle(UiAction::PickFile(input.as_path().to_path_buf()));
    assert_eq!(idle.setup_input(), Some(&input));
    assert_eq!(idle.setup_output(), Some(&default_output));

    let running = running();
    assert_eq!(running.setup_input(), None, "running");
    assert_eq!(running.setup_output(), None, "running");

    let mut pausing = running.clone();
    pausing.handle(UiAction::Pause);
    assert_eq!(pausing.setup_input(), None, "pausing");
    assert_eq!(pausing.setup_output(), None, "pausing");

    let mut cancelling = running.clone();
    cancelling.handle(UiAction::Cancel);
    assert_eq!(cancelling.setup_input(), None, "cancelling");
    assert_eq!(cancelling.setup_output(), None, "cancelling");

    let mut paused = running.clone();
    paused.handle(says(WorkerEvent::Paused));
    paused.handle(exited(0));
    assert_eq!(paused.state(), &SessionState::Paused(spec()));
    assert_eq!(paused.setup_input(), None, "paused");
    assert_eq!(paused.setup_output(), None, "paused");

    let mut discarding = paused.clone();
    discarding.handle(UiAction::Cancel);
    assert_eq!(discarding.state(), &SessionState::Discarding(spec()));
    assert_eq!(discarding.setup_input(), None, "discarding");
    assert_eq!(discarding.setup_output(), None, "discarding");

    let mut completed = running.clone();
    completed.handle(says(WorkerEvent::Finished(SUMMARY)));
    completed.handle(exited(0));
    assert_eq!(completed.setup_input(), None, "completed");
    assert_eq!(completed.setup_output(), None, "completed");

    let mut resumable = running.clone();
    resumable.handle(exited(0));
    assert!(matches!(
        resumable.state(),
        SessionState::Failed {
            resumable: true,
            ..
        }
    ));
    assert_eq!(resumable.setup_input(), None, "crashed but resumable");
    assert_eq!(resumable.setup_output(), None, "crashed but resumable");

    let mut refused = running.clone();
    refused.handle(says(WorkerEvent::Refused("話者分離が違います".into())));
    refused.handle(exited(0));
    assert!(matches!(
        refused.state(),
        SessionState::Failed {
            resumable: true,
            ..
        }
    ));
    assert_eq!(
        refused.setup_input(),
        None,
        "refused with a journal keeps the transcript"
    );
    assert_eq!(
        refused.setup_output(),
        None,
        "refused with a journal keeps the transcript"
    );
    assert_eq!(
        refused.handle(UiAction::Resume),
        [
            AWAKE,
            SessionEffect::SpawnWorker(JobId(2)),
            SessionEffect::SendCommand(HostCommand::Start(Box::new(spec()))),
        ]
    );
    let mut refused = running.clone();
    refused.handle(says(WorkerEvent::Refused("話者分離が違います".into())));
    refused.handle(exited(0));
    assert_eq!(refused.handle(UiAction::SetupAgain), []);
    assert_eq!(refused.setup_input(), Some(&input));
    assert_eq!(refused.setup_output(), Some(&default_output));

    let mut fresh = running;
    fresh.handle(UiAction::WorkerExited {
        code: None,
        journal_exists: false,
    });
    assert!(matches!(
        fresh.state(),
        SessionState::Failed {
            resumable: false,
            ..
        }
    ));
    assert_eq!(fresh.setup_input(), Some(&input), "failed with no journal");
    assert_eq!(
        fresh.setup_output(),
        Some(&default_output),
        "failed with no journal"
    );
}

#[test]
fn output_names_longer_than_250_utf16_units_are_refused() {
    let dir = Path::new("保存先");
    let at_limit = format!("{}.txt", "a".repeat(246));
    assert_eq!(at_limit.encode_utf16().count(), 250);
    assert_eq!(compose_output_path(dir, &at_limit), Ok(dir.join(&at_limit)));

    let over_limit = format!("{}.txt", "a".repeat(247));
    assert_eq!(over_limit.encode_utf16().count(), 251);
    assert_eq!(
        compose_output_path(dir, &over_limit),
        Err(OutputNameError::TooLong)
    );

    let win_sidecar_overflow = format!("{}.txt", "a".repeat(248));
    assert_eq!(win_sidecar_overflow.encode_utf16().count(), 252);
    assert_eq!(
        compose_output_path(dir, &win_sidecar_overflow),
        Err(OutputNameError::TooLong)
    );
    assert!(!OutputNameError::TooLong.japanese().is_empty());

    let surrogate_at_limit = format!("{}.txt", "\u{1F600}".repeat(123));
    assert_eq!(surrogate_at_limit.encode_utf16().count(), 250);
    assert_eq!(
        compose_output_path(dir, &surrogate_at_limit),
        Ok(dir.join(&surrogate_at_limit))
    );
    let surrogate_over = format!("{}a.txt", "\u{1F600}".repeat(123));
    assert_eq!(surrogate_over.encode_utf16().count(), 251);
    assert_eq!(
        compose_output_path(dir, &surrogate_over),
        Err(OutputNameError::TooLong)
    );
}

fn action() -> impl Strategy<Value = UiAction> {
    prop_oneof![
        Just(drop_files(&["会議.wav"])),
        Just(drop_files(&["a.wav", "b.wav"])),
        Just(UiAction::PickFile("次.wav".into())),
        Just(UiAction::SetOutput("別名.txt".into())),
        Just(UiAction::SetOutput(PathBuf::new())),
        Just(UiAction::SelectModels(models())),
        Just(start()),
        Just(UiAction::Start(JournalPlace::Kept(path(
            "records/job/recognition.rsm",
        )))),
        Just(open_saved(saved_interrupted())),
        Just(open_saved(saved_failed())),
        Just(open_saved_with_journal(saved_failed(), false)),
        Just(open_saved(saved_done())),
        Just(UiAction::SetupAgain),
        Just(UiAction::Close),
        Just(UiAction::Pause),
        Just(UiAction::Resume),
        Just(UiAction::Cancel),
        Just(UiAction::CancelTimedOut(JobId(1))),
        Just(UiAction::CancelTimedOut(JobId(2))),
        Just(UiAction::JournalDiscarded(Ok(()))),
        Just(UiAction::JournalDiscarded(Err(String::new()))),
        Just(UiAction::DismissBanner),
        Just(says(WorkerEvent::Ready)),
        Just(says(WorkerEvent::Paused)),
        Just(says(WorkerEvent::Cancelled)),
        Just(says(WorkerEvent::Finished(SUMMARY))),
        Just(says(WorkerEvent::Refused(String::new()))),
        (any::<Option<i32>>(), any::<bool>()).prop_map(|(code, journal_exists)| {
            UiAction::WorkerExited {
                code,
                journal_exists,
            }
        }),
    ]
}

proptest! {
    #![proptest_config(crate::test_config())]

    #[test]
    fn one_worker_lives_at_a_time_and_the_machine_stays_awake_for_it(
        actions in proptest::collection::vec(action(), 0..if cfg!(miri) { 8 } else { 60 }),
    ) {
        let mut session = after([
            drop_files(&["会議.wav"]),
            UiAction::SelectModels(models()),
        ]);
        let (mut alive, mut awake, mut cancel_seen) = (false, false, false);
        for action in actions {
            if matches!(
                &action,
                UiAction::Cancel | UiAction::WorkerEvent(WorkerEvent::Cancelled)
            ) {
                cancel_seen = true;
            }
            if matches!(&action, UiAction::WorkerExited { .. }) {
                alive = false;
            }
            for effect in session.handle(action) {
                match effect {
                    SessionEffect::SpawnWorker(_) => {
                        prop_assert!(!alive, "a second worker");
                        alive = true;
                    }
                    SessionEffect::SendCommand(_) | SessionEffect::ForceKillWorker => {
                        prop_assert!(alive, "nobody to tell");
                    }
                    SessionEffect::DiscardJournal(_) => {
                        prop_assert!(cancel_seen, "a journal was discarded without a cancel");
                        prop_assert!(!alive, "nobody to discard for");
                    }
                    SessionEffect::SetSleepInhibit(inhibit) => {
                        prop_assert_ne!(inhibit, awake);
                        awake = inhibit;
                    }
                }
            }
            prop_assert_eq!(session.state().active_job().is_some(), alive);
            prop_assert_eq!(awake, alive);
            prop_assert_eq!(session.input().is_some(), session.output().is_some());
            prop_assert_eq!(
                session.setup_input().is_some(),
                session.setup_output().is_some()
            );
        }
    }

    #[test]
    fn any_output_name_is_either_refused_or_a_plain_child_name(
        name in proptest::collection::vec(any::<char>(), 0..24)
            .prop_map(|chars| chars.into_iter().collect::<String>()),
    ) {
        let dir = Path::new("保存先");
        match compose_output_path(dir, &name) {
            Ok(path) => {
                let trimmed = name.trim();
                prop_assert_eq!(path.parent(), Some(dir));
                prop_assert_eq!(path.file_name().and_then(|name| name.to_str()), Some(trimmed));
                prop_assert!(!trimmed.is_empty());
                prop_assert!(trimmed.encode_utf16().count() <= 250);
                prop_assert!(trimmed != "." && trimmed != "..");
                prop_assert!(!trimmed.ends_with('.'));
                let has_control = name.chars().any(|ch| ch <= '\u{001F}');
                prop_assert!(!has_control);
                let has_trailing_space = name.trim_end() != name;
                prop_assert!(!has_trailing_space);
                prop_assert!(!is_reserved_device_name(trimmed));
                prop_assert!(
                    !trimmed.chars().any(|ch| matches!(
                        ch,
                        '/' | '\\' | '<' | '>' | ':' | '"' | '|' | '?' | '*'
                    ))
                );
            }
            Err(error) => prop_assert!(!error.japanese().is_empty()),
        }
    }

    #[test]
    fn plain_names_join_under_the_chosen_folder(
        stem in proptest::collection::vec(proptest::char::range('a', 'z'), 1..12)
            .prop_map(|chars| chars.into_iter().collect::<String>())
            .prop_filter(
                "unreserved device name",
                |stem| !matches!(stem.as_str(), "con" | "prn" | "aux" | "nul"),
            ),
        ext in proptest::collection::vec(proptest::char::range('a', 'z'), 1..5),
    ) {
        let ext: String = ext.into_iter().collect();
        let name = format!(" {stem}.{ext}");
        let dir = Path::new("保存先");
        prop_assert_eq!(
            compose_output_path(dir, &name),
            Ok(dir.join(format!("{stem}.{ext}")))
        );
    }
}

#[test]
fn a_cancel_refused_without_a_journal_is_not_resumable() {
    let mut session = running();
    session.handle(UiAction::Cancel);
    session.handle(says(WorkerEvent::Refused("理由".to_owned())));
    assert_eq!(
        session.handle(UiAction::WorkerExited {
            code: Some(0),
            journal_exists: false,
        }),
        [MAY_SLEEP]
    );
    assert_eq!(
        session.state(),
        &SessionState::Failed {
            spec: spec(),
            failure: Failure::Refused("理由".to_owned()),
            resumable: false,
        }
    );
    assert_eq!(session.state().resumable_job(), None);
}
