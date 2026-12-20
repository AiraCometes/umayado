use proptest::prelude::*;
use umayado_core::SamplePos;

use super::*;
use crate::protocol::ModelChoice;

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

fn exited(code: i32) -> UiAction {
    UiAction::WorkerExited {
        code: Some(code),
        journal_exists: true,
    }
}

fn says(event: WorkerEvent) -> UiAction {
    UiAction::WorkerEvent(event)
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
        UiAction::Start,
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
        session.handle(UiAction::Start),
        [
            AWAKE,
            SessionEffect::SpawnWorker(JobId(1)),
            SessionEffect::SendCommand(HostCommand::Start(spec())),
        ]
    );
    let stage = |session: &Session| session.state().active_job().map(|job| job.stage);
    assert_eq!(stage(&session), Some(Stage::LoadingModels));
    session.handle(says(WorkerEvent::Ready));
    assert_eq!(stage(&session), Some(Stage::Transcribing));
    assert_eq!(session.handle(UiAction::Start), []);
}

#[test]
fn starting_without_a_recording_or_models_says_which_is_missing() {
    let mut session = Session::new();
    assert_eq!(session.handle(UiAction::Start), []);
    assert_eq!(session.banner(), Some(Banner::NoInput));
    session.handle(UiAction::PickFile("会議.wav".into()));
    assert_eq!(session.banner(), None);
    assert_eq!(session.handle(UiAction::Start), []);
    assert_eq!(session.banner(), Some(Banner::NoModels));
    session.handle(UiAction::SelectModels(models()));
    assert_eq!(session.banner(), None);
    assert_eq!(session.state(), &SessionState::Idle);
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

#[cfg(windows)]
#[test]
fn a_name_that_unicode_cannot_spell_is_refused() {
    use std::os::windows::ffi::OsStringExt;
    let name = std::ffi::OsString::from_wide(&[0xd800, 0x2e]);
    let session = after([UiAction::PickFile(name.into())]);
    assert_eq!(session.banner(), Some(Banner::PathNotUnicode));
    assert_eq!(session.input(), None);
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
            SessionEffect::SendCommand(HostCommand::Start(spec())),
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
    assert_eq!(session.handle(UiAction::Start).len(), 3);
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
fn a_cancel_whose_worker_exits_without_a_journal_is_idle_at_once() {
    let mut session = running();
    session.handle(UiAction::Cancel);
    assert_eq!(
        session.handle(UiAction::WorkerExited {
            code: Some(0),
            journal_exists: false,
        }),
        [MAY_SLEEP]
    );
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
            SessionEffect::SendCommand(HostCommand::Start(spec())),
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
    assert_eq!(session.handle(UiAction::Start), []);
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
fn a_failed_discard_can_be_set_up_again_and_says_the_reason() {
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
    assert_eq!(session.handle(UiAction::Resume), []);
    assert_eq!(
        session.handle(UiAction::Start),
        [
            AWAKE,
            SessionEffect::SpawnWorker(JobId(2)),
            SessionEffect::SendCommand(HostCommand::Start(spec())),
        ]
    );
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
    let mut idle = Session::new();
    assert_eq!(idle.setup_input(), None, "idle without a file");
    idle.handle(UiAction::PickFile(input.as_path().to_path_buf()));
    assert_eq!(idle.setup_input(), Some(&input));

    let running = running();
    assert_eq!(running.setup_input(), None, "running");

    let mut pausing = running.clone();
    pausing.handle(UiAction::Pause);
    assert_eq!(pausing.setup_input(), None, "pausing");

    let mut cancelling = running.clone();
    cancelling.handle(UiAction::Cancel);
    assert_eq!(cancelling.setup_input(), None, "cancelling");

    let mut paused = running.clone();
    paused.handle(says(WorkerEvent::Paused));
    paused.handle(exited(0));
    assert_eq!(paused.state(), &SessionState::Paused(spec()));
    assert_eq!(paused.setup_input(), None, "paused");

    let mut discarding = paused.clone();
    discarding.handle(UiAction::Cancel);
    assert_eq!(discarding.state(), &SessionState::Discarding(spec()));
    assert_eq!(discarding.setup_input(), None, "discarding");

    let mut completed = running.clone();
    completed.handle(says(WorkerEvent::Finished(SUMMARY)));
    completed.handle(exited(0));
    assert_eq!(completed.setup_input(), None, "completed");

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
        Some(&input),
        "refused with a journal"
    );
    assert_eq!(
        refused.handle(UiAction::Resume),
        [],
        "the settings on screen may differ from the refused job's"
    );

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
}

fn action() -> impl Strategy<Value = UiAction> {
    prop_oneof![
        Just(drop_files(&["会議.wav"])),
        Just(drop_files(&["a.wav", "b.wav"])),
        Just(UiAction::PickFile("次.wav".into())),
        Just(UiAction::SelectModels(models())),
        Just(UiAction::Start),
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
        let (mut alive, mut awake) = (false, false);
        for action in actions {
            if matches!(action, UiAction::WorkerExited { .. }) {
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
        }
    }
}
