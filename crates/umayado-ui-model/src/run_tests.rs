use proptest::prelude::*;
use umayado_core::SamplePos;

use super::*;
use crate::protocol::{
    JobPath, JobSpec, JournalPlace, ModelChoice, ModelSelection, Summary, WorkerEvent,
};
use crate::session::{LabelId, SessionStatus};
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
        threads: NonZeroU32::MIN,
        journal: JournalPlace::BesideOutput,
    }
}

const SUMMARY: Summary = Summary {
    lines: 3,
    length: SamplePos::ZERO,
    skipped: None,
};

fn start() -> UiAction {
    UiAction::Start(Box::new(spec()))
}

fn kept_spec() -> JobSpec {
    JobSpec {
        input: path("会議.wav"),
        output: path("会議.txt"),
        models: models(),
        threads: NonZeroU32::MIN,
        journal: JournalPlace::Kept(path("records/meeting/recognition.rsm")),
    }
}

fn saved_session(status: SessionStatus) -> Session {
    let mut session = Session::new(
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
    session.status = status;
    session
}

fn saved_journal() -> JobPath {
    path("records/saved/recognition.rsm")
}

fn saved_spec() -> JobSpec {
    JobSpec {
        input: path("保存.wav"),
        output: path("保存.txt"),
        models: models(),
        threads: NonZeroU32::MIN,
        journal: JournalPlace::Kept(saved_journal()),
    }
}

fn open_saved(status: SessionStatus) -> UiAction {
    open_saved_with_journal(status, true)
}

fn open_saved_with_journal(status: SessionStatus, journal_exists: bool) -> UiAction {
    UiAction::OpenSession {
        session: Box::new(saved_session(status)),
        journal: saved_journal(),
        journal_exists,
    }
}

fn saved_interrupted() -> SessionStatus {
    SessionStatus::Interrupted {
        reached: SamplePos::new(32_000),
        settled: SamplePos::new(16_000),
    }
}

fn saved_failed() -> SessionStatus {
    SessionStatus::Failed {
        failure: Failure::Refused("理由".to_owned()),
        reached: SamplePos::new(32_000),
        settled: SamplePos::new(16_000),
    }
}

fn saved_done() -> SessionStatus {
    SessionStatus::Done {
        lines: SUMMARY.lines,
        length: SUMMARY.length,
        skipped: SUMMARY.skipped,
    }
}

fn exited(code: i32) -> UiAction {
    UiAction::WorkerExited {
        job: JobId(1),
        code: Some(code),
        journal_exists: true,
    }
}

fn says(event: WorkerEvent) -> UiAction {
    UiAction::WorkerEvent {
        job: JobId(1),
        event,
    }
}

fn after(actions: impl IntoIterator<Item = UiAction>) -> Run {
    let mut run = Run::new();
    for action in actions {
        run.handle(action);
    }
    run
}

fn running() -> Run {
    after([start()])
}

fn active() -> [Run; 3] {
    [None, Some(UiAction::Pause), Some(UiAction::Cancel)].map(|action| {
        let mut run = running();
        if let Some(action) = action {
            run.handle(action);
        }
        run
    })
}

const AWAKE: RunEffect = RunEffect::SetSleepInhibit(true);
const MAY_SLEEP: RunEffect = RunEffect::SetSleepInhibit(false);

#[test]
fn starting_spawns_a_worker_and_hands_it_the_job() {
    let mut run = Run::new();
    assert_eq!(
        run.handle(start()),
        [AWAKE, RunEffect::SpawnWorker(JobId(1)),]
    );
    let stage = |run: &Run| run.state().active_job().map(|job| job.stage);
    assert_eq!(stage(&run), Some(Stage::LoadingModels));
    run.handle(says(WorkerEvent::Ready));
    assert_eq!(stage(&run), Some(Stage::Transcribing));
    assert_eq!(run.handle(start()), []);
}

#[test]
fn starting_uses_the_journal_place_it_is_given() {
    let mut run = Run::new();
    assert_eq!(
        run.handle(UiAction::Start(Box::new(kept_spec()))),
        [AWAKE, RunEffect::SpawnWorker(JobId(1)),]
    );
    assert_eq!(
        run.state().active_job().map(|job| &job.spec),
        Some(&kept_spec())
    );
}

#[test]
fn a_paused_job_goes_on_with_the_same_job() {
    let mut run = running();
    assert_eq!(
        run.handle(UiAction::Pause),
        [RunEffect::SendCommand(HostCommand::Pause)]
    );
    run.handle(says(WorkerEvent::Paused));
    assert!(matches!(run.state(), RunState::Pausing(_)));
    assert_eq!(
        run.handle(UiAction::Resume),
        [],
        "the worker still holds the journal"
    );
    assert_eq!(run.handle(exited(0)), [MAY_SLEEP]);
    assert_eq!(run.state(), &RunState::Paused(spec()));

    assert_eq!(
        run.handle(UiAction::Resume),
        [AWAKE, RunEffect::SpawnWorker(JobId(2)),]
    );
}

#[test]
fn a_worker_that_says_nothing_has_crashed_whatever_its_exit_code() {
    for mut run in [running(), active()[1].clone()] {
        assert_eq!(run.handle(exited(0)), [MAY_SLEEP]);
        assert_eq!(
            run.state(),
            &RunState::Failed {
                spec: spec(),
                failure: Failure::Crashed { code: Some(0) },
                resumable: true,
            }
        );
        assert_eq!(run.state().resumable_job(), Some(&spec()));
    }
}

#[test]
fn a_killed_cancel_with_a_journal_discards_it_before_returning_idle() {
    let mut run = running();
    run.handle(UiAction::Cancel);
    run.handle(UiAction::Cancel);
    assert_eq!(
        run.handle(exited(0)),
        [
            MAY_SLEEP,
            RunEffect::DiscardJournal {
                job: Some(JobId(1)),
                spec: Box::new(spec())
            }
        ]
    );
    assert_eq!(run.state(), &RunState::Discarding(spec()));
    assert_eq!(run.handle(UiAction::JournalDiscarded(Ok(()))), []);
    assert_eq!(run.state(), &RunState::Idle);
}

#[test]
fn a_crash_before_the_journal_cannot_be_resumed() {
    let mut run = running();
    run.handle(UiAction::WorkerExited {
        job: JobId(1),
        code: None,
        journal_exists: false,
    });
    assert_eq!(run.state().resumable_job(), None);
    assert_eq!(run.handle(UiAction::Resume), []);
    assert_eq!(run.handle(start()).len(), 2);
}

#[test]
fn a_refusal_shows_the_reason_the_worker_gave() {
    let mut run = running();
    run.handle(says(WorkerEvent::Refused("理由".to_owned())));
    run.handle(exited(2));
    assert!(matches!(
        run.state(),
        RunState::Failed { failure: Failure::Refused(reason), .. } if reason == "理由"
    ));
}

#[test]
fn a_finished_job_is_complete_even_when_it_was_being_stopped() {
    for mut run in active() {
        run.handle(says(WorkerEvent::Finished(SUMMARY)));
        assert_eq!(run.handle(exited(0)), [MAY_SLEEP]);
        assert_eq!(
            run.state(),
            &RunState::Completed {
                spec: spec(),
                summary: SUMMARY,
            }
        );
    }
}

#[test]
fn a_cancel_is_asked_for_once_and_then_forced_once() {
    for code in [0, 1] {
        let mut run = running();
        assert_eq!(
            run.handle(UiAction::Cancel),
            [RunEffect::SendCommand(HostCommand::Cancel)]
        );
        assert_eq!(run.handle(UiAction::Cancel), [RunEffect::ForceKillWorker]);
        assert_eq!(run.handle(UiAction::Cancel), []);
        assert_eq!(
            run.handle(exited(code)),
            [
                MAY_SLEEP,
                RunEffect::DiscardJournal {
                    job: Some(JobId(1)),
                    spec: Box::new(spec())
                }
            ]
        );
        assert_eq!(run.state(), &RunState::Discarding(spec()));
        assert_eq!(run.handle(UiAction::JournalDiscarded(Ok(()))), []);
        assert_eq!(run.state(), &RunState::Idle);
    }
}

#[test]
fn a_cancel_timeout_force_kills_once_and_its_exit_discards_the_journal() {
    for code in [0, 1] {
        let mut run = running();
        assert_eq!(
            run.handle(UiAction::Cancel),
            [RunEffect::SendCommand(HostCommand::Cancel)]
        );
        let id = run.state().active_job().map(|job| job.id()).unwrap();
        assert_eq!(
            run.handle(UiAction::CancelTimedOut(id)),
            [RunEffect::ForceKillWorker]
        );
        assert_eq!(run.handle(UiAction::CancelTimedOut(id)), []);
        assert_eq!(run.handle(UiAction::Cancel), []);
        assert_eq!(
            run.handle(exited(code)),
            [
                MAY_SLEEP,
                RunEffect::DiscardJournal {
                    job: Some(JobId(1)),
                    spec: Box::new(spec())
                }
            ]
        );
        assert_eq!(run.state(), &RunState::Discarding(spec()));
        assert_eq!(run.handle(UiAction::JournalDiscarded(Ok(()))), []);
        assert_eq!(run.state(), &RunState::Idle);
    }
}

#[test]
fn a_cancel_whose_worker_exits_without_a_journal_still_discards() {
    let mut run = running();
    run.handle(UiAction::Cancel);
    assert_eq!(
        run.handle(UiAction::WorkerExited {
            job: JobId(1),
            code: Some(0),
            journal_exists: false,
        }),
        [
            MAY_SLEEP,
            RunEffect::DiscardJournal {
                job: Some(JobId(1)),
                spec: Box::new(spec())
            }
        ]
    );
    assert_eq!(run.state(), &RunState::Discarding(spec()));
    assert_eq!(run.handle(UiAction::JournalDiscarded(Ok(()))), []);
    assert_eq!(run.state(), &RunState::Idle);
}

#[test]
fn a_cancel_refused_by_the_worker_keeps_the_reason_and_journal_resumable() {
    let mut run = running();
    run.handle(UiAction::Cancel);
    run.handle(says(WorkerEvent::Refused("理由".to_owned())));
    assert_eq!(run.handle(exited(2)), [MAY_SLEEP]);
    assert_eq!(
        run.state(),
        &RunState::Failed {
            spec: spec(),
            failure: Failure::Refused("理由".to_owned()),
            resumable: true,
        }
    );
}

#[test]
fn a_cancel_timeout_before_any_cancel_changes_nothing() {
    let mut run = running();
    assert_eq!(run.handle(UiAction::CancelTimedOut(JobId(1))), []);
    assert!(matches!(run.state(), RunState::Running(_)));
}

#[test]
fn a_stale_cancel_timeout_from_an_older_job_does_not_kill_the_new_one() {
    let mut run = running();
    let first = run.state().active_job().map(|job| job.id()).unwrap();
    run.handle(says(WorkerEvent::Paused));
    run.handle(exited(0));
    assert_eq!(run.state(), &RunState::Paused(spec()));
    assert_eq!(
        run.handle(UiAction::Resume),
        [AWAKE, RunEffect::SpawnWorker(JobId(2)),]
    );
    let second = run.state().active_job().map(|job| job.id()).unwrap();
    assert_ne!(first, second);
    assert_eq!(
        run.handle(UiAction::Cancel),
        [RunEffect::SendCommand(HostCommand::Cancel)]
    );
    assert_eq!(run.handle(UiAction::CancelTimedOut(first)), []);
    assert!(matches!(
        run.state(),
        RunState::Cancelling {
            cancellation: Cancellation::Waiting,
            ..
        }
    ));
    assert_eq!(
        run.handle(UiAction::CancelTimedOut(second)),
        [RunEffect::ForceKillWorker]
    );
    assert!(matches!(
        run.state(),
        RunState::Cancelling {
            cancellation: Cancellation::Killing,
            ..
        }
    ));
}

#[test]
fn a_busy_banner_clears_when_the_worker_exits() {
    for mut run in active() {
        run.refuse_busy();
        assert_eq!(run.banner(), Some(Banner::Busy));
        run.handle(exited(0));
        assert_eq!(run.banner(), None);
        assert!(run.state().active_job().is_none());
    }
}

#[test]
fn a_cancel_wins_over_a_pause_already_under_way() {
    let mut run = running();
    run.handle(UiAction::Pause);
    run.handle(UiAction::Cancel);
    run.handle(says(WorkerEvent::Paused));
    assert_eq!(
        run.handle(exited(0)),
        [
            MAY_SLEEP,
            RunEffect::DiscardJournal {
                job: Some(JobId(1)),
                spec: Box::new(spec())
            }
        ]
    );
    assert_eq!(run.state(), &RunState::Discarding(spec()));
    assert_eq!(run.handle(UiAction::JournalDiscarded(Ok(()))), []);
    assert_eq!(run.state(), &RunState::Idle);
}

#[test]
fn a_paused_job_can_be_given_up_without_a_worker() {
    let mut run = running();
    run.handle(says(WorkerEvent::Paused));
    run.handle(exited(0));
    assert_eq!(
        run.handle(UiAction::Cancel),
        [RunEffect::DiscardJournal {
            job: None,
            spec: Box::new(spec()),
        }]
    );
    assert_eq!(run.state(), &RunState::Discarding(spec()));
    assert_eq!(run.handle(UiAction::JournalDiscarded(Ok(()))), []);
    assert_eq!(run.state(), &RunState::Idle);
}

#[test]
fn discarding_refuses_files_and_ignores_job_controls_until_done() {
    let mut run = running();
    run.handle(says(WorkerEvent::Paused));
    run.handle(exited(0));
    run.handle(UiAction::Cancel);
    assert_eq!(run.state(), &RunState::Discarding(spec()));
    assert_eq!(run.handle(start()), []);
    assert_eq!(run.handle(UiAction::Resume), []);
    assert_eq!(run.handle(UiAction::Pause), []);
    assert_eq!(run.handle(UiAction::Cancel), []);
    assert_eq!(run.handle(UiAction::CancelTimedOut(JobId(1))), []);
    run.refuse_busy();
    assert_eq!(run.banner(), Some(Banner::Busy));
    run.handle(UiAction::DismissBanner);
    assert_eq!(run.banner(), None);
    run.refuse_busy();
    assert_eq!(run.banner(), Some(Banner::Busy));
    assert_eq!(run.state(), &RunState::Discarding(spec()));
    assert_eq!(run.handle(UiAction::JournalDiscarded(Ok(()))), []);
    assert_eq!(run.banner(), None);
    assert_eq!(run.state(), &RunState::Idle);
}

#[test]
fn a_failed_discard_can_be_retried_or_set_up_again_and_says_the_reason() {
    let mut run = running();
    run.handle(says(WorkerEvent::Paused));
    run.handle(exited(0));
    run.handle(UiAction::Cancel);
    assert_eq!(
        run.handle(UiAction::JournalDiscarded(Err("消せません".to_owned()))),
        []
    );
    assert_eq!(
        run.state(),
        &RunState::Failed {
            spec: spec(),
            failure: Failure::Refused("消せません".to_owned()),
            resumable: true,
        }
    );
    assert_eq!(
        run.handle(UiAction::Resume),
        [AWAKE, RunEffect::SpawnWorker(JobId(2)),]
    );
    let mut failed = running();
    failed.handle(says(WorkerEvent::Paused));
    failed.handle(exited(0));
    failed.handle(UiAction::Cancel);
    failed.handle(UiAction::JournalDiscarded(Err("消せません".to_owned())));
    assert_eq!(failed.handle(UiAction::SetupAgain), []);
    assert_eq!(failed.state(), &RunState::Idle);
    assert_eq!(
        failed.handle(start()),
        [AWAKE, RunEffect::SpawnWorker(JobId(2)),]
    );
}

#[test]
fn opening_a_saved_session_restores_its_state_without_a_worker() {
    for (status, expected) in [
        (saved_interrupted(), RunState::Paused(saved_spec())),
        (
            saved_failed(),
            RunState::Failed {
                spec: saved_spec(),
                failure: Failure::Refused("理由".to_owned()),
                resumable: true,
            },
        ),
        (
            saved_done(),
            RunState::Completed {
                spec: saved_spec(),
                summary: SUMMARY,
            },
        ),
    ] {
        let mut run = Run::new();
        let action = open_saved(status);
        let (effects, accepted) = run.handle_with_acceptance(action);
        assert_eq!(effects, []);
        assert!(accepted);
        assert_eq!(run.state(), &expected);
    }
}

#[test]
fn an_opened_paused_session_resumes_with_its_own_journal() {
    let mut run = Run::new();
    assert_eq!(run.handle(open_saved(saved_interrupted())), []);
    assert_eq!(run.state(), &RunState::Paused(saved_spec()));
    assert_eq!(run.state().resumable_job(), Some(&saved_spec()));
    assert_eq!(
        run.handle(UiAction::Resume),
        [AWAKE, RunEffect::SpawnWorker(JobId(1)),]
    );
}

#[test]
fn an_opened_failed_session_keeps_the_transcript_and_offers_resume_and_setup_again() {
    let mut run = Run::new();
    assert_eq!(run.handle(open_saved(saved_failed())), []);
    assert_eq!(
        run.state(),
        &RunState::Failed {
            spec: saved_spec(),
            failure: Failure::Refused("理由".to_owned()),
            resumable: true,
        }
    );
    assert_eq!(
        run.handle(UiAction::Resume),
        [AWAKE, RunEffect::SpawnWorker(JobId(1)),]
    );
    run.handle(says(WorkerEvent::Refused("また理由".to_owned())));
    run.handle(exited(0));
    assert_eq!(
        run.state(),
        &RunState::Failed {
            spec: saved_spec(),
            failure: Failure::Refused("また理由".to_owned()),
            resumable: true,
        }
    );
    assert_eq!(run.handle(UiAction::SetupAgain), []);
    assert_eq!(run.state(), &RunState::Idle);
    let mut expected = saved_spec();
    expected.journal = JournalPlace::BesideOutput;
    assert_eq!(
        run.handle(UiAction::Start(Box::new(expected.clone()))),
        [AWAKE, RunEffect::SpawnWorker(JobId(2)),]
    );
}

#[test]
fn an_opened_failed_session_without_a_journal_opens_the_setup_with_its_chosen_job() {
    let mut run = Run::new();
    assert_eq!(
        run.handle(open_saved_with_journal(saved_failed(), false)),
        []
    );
    assert_eq!(
        run.state(),
        &RunState::Failed {
            spec: saved_spec(),
            failure: Failure::Refused("理由".to_owned()),
            resumable: false,
        }
    );
    assert_eq!(run.handle(UiAction::Resume), []);
    let mut expected = saved_spec();
    expected.journal = JournalPlace::BesideOutput;
    assert_eq!(
        run.handle(UiAction::Start(Box::new(expected.clone()))),
        [AWAKE, RunEffect::SpawnWorker(JobId(1)),]
    );
}

#[test]
fn opening_a_failed_session_keeps_whether_it_refused_or_crashed() {
    let crashed = SessionStatus::Failed {
        failure: Failure::Crashed { code: Some(9) },
        reached: SamplePos::new(4),
        settled: SamplePos::new(2),
    };
    let mut run = Run::new();
    run.handle(open_saved_with_journal(crashed, true));
    assert_eq!(
        run.state(),
        &RunState::Failed {
            spec: saved_spec(),
            failure: Failure::Crashed { code: Some(9) },
            resumable: true,
        }
    );
}

#[test]
fn setup_again_only_leaves_a_failed_job_with_a_journal() {
    let mut paused = Run::new();
    paused.handle(open_saved(saved_interrupted()));
    let before = paused.clone();
    assert_eq!(paused.handle(UiAction::SetupAgain), []);
    assert_eq!(paused, before);

    let mut fresh = running();
    fresh.handle(UiAction::WorkerExited {
        job: JobId(1),
        code: None,
        journal_exists: false,
    });
    let before = fresh.clone();
    assert_eq!(fresh.handle(UiAction::SetupAgain), []);
    assert_eq!(fresh, before);
}

#[test]
fn opening_a_saved_session_is_refused_while_a_job_is_active_or_discarding() {
    let mut discarding = running();
    discarding.handle(says(WorkerEvent::Paused));
    discarding.handle(exited(0));
    discarding.handle(UiAction::Cancel);
    assert_eq!(discarding.state(), &RunState::Discarding(spec()));
    for mut run in active().into_iter().chain(std::iter::once(discarding)) {
        let before = run.clone();
        assert_eq!(run.handle(open_saved(saved_done())), []);
        assert_eq!(run.banner(), Some(Banner::OpenBusy));
        run.handle(UiAction::DismissBanner);
        assert_eq!(run, before);
    }
    assert_ne!(Banner::OpenBusy.japanese(), Banner::Busy.japanese());
    assert!(Banner::OpenBusy.japanese().contains("一時停止"));
    assert!(Banner::Busy.japanese().contains("ファイル"));
}

#[test]
fn the_open_busy_banner_clears_when_the_worker_exits_or_the_discard_ends() {
    for mut run in active() {
        run.handle(open_saved(saved_done()));
        assert_eq!(run.banner(), Some(Banner::OpenBusy));
        run.handle(exited(0));
        assert_eq!(run.banner(), None);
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
        let mut run = Run::new();
        run.handle(open_saved(status));
        assert_eq!(run.handle(UiAction::Close), []);
        assert_eq!(run.state(), &RunState::Idle);
    }
    for mut run in active() {
        let before = run.clone();
        assert_eq!(run.handle(UiAction::Close), []);
        assert_eq!(run, before);
    }
    let mut discarding = running();
    discarding.handle(says(WorkerEvent::Paused));
    discarding.handle(exited(0));
    discarding.handle(UiAction::Cancel);
    let before = discarding.clone();
    assert_eq!(discarding.handle(UiAction::Close), []);
    assert_eq!(discarding, before);
    let mut idle = Run::new();
    let before = idle.clone();
    assert_eq!(idle.handle(UiAction::Close), []);
    assert_eq!(idle, before);
}

#[test]
fn opening_another_saved_session_replaces_an_open_one_without_discard() {
    let mut run = Run::new();
    run.handle(open_saved(saved_interrupted()));
    assert_eq!(run.handle(open_saved(saved_done())), []);
    assert_eq!(
        run.state(),
        &RunState::Completed {
            spec: saved_spec(),
            summary: SUMMARY,
        }
    );
}

#[test]
fn only_cancel_discards_a_journal_from_an_open_saved_session() {
    let mut run = Run::new();
    run.handle(open_saved(saved_interrupted()));
    for action in [
        UiAction::Close,
        open_saved(saved_done()),
        UiAction::PickFile("次.wav".into()),
        UiAction::DismissBanner,
    ] {
        let mut copy = run.clone();
        assert!(
            !copy
                .handle(action)
                .iter()
                .any(|effect| matches!(effect, RunEffect::DiscardJournal { .. }))
        );
    }
    let mut cancelled = run.clone();
    assert_eq!(
        cancelled.handle(UiAction::Cancel),
        [RunEffect::DiscardJournal {
            job: None,
            spec: Box::new(saved_spec())
        }]
    );
    assert_eq!(cancelled.state(), &RunState::Discarding(saved_spec()));
}

#[test]
fn unexpected_cancelled_event_while_running_respects_journal_presence() {
    let mut run = running();
    run.handle(says(WorkerEvent::Cancelled));
    assert_eq!(
        run.handle(UiAction::WorkerExited {
            job: JobId(1),
            code: Some(0),
            journal_exists: false,
        }),
        [MAY_SLEEP]
    );
    assert_eq!(run.state(), &RunState::Idle);

    let mut run = running();
    run.handle(says(WorkerEvent::Cancelled));
    assert_eq!(
        run.handle(UiAction::WorkerExited {
            job: JobId(1),
            code: Some(0),
            journal_exists: true,
        }),
        [
            MAY_SLEEP,
            RunEffect::DiscardJournal {
                job: Some(JobId(1)),
                spec: Box::new(spec())
            }
        ]
    );
    assert_eq!(run.state(), &RunState::Discarding(spec()));
}

#[test]
fn spurious_worker_exit_while_discarding_keeps_busy_banner() {
    let mut run = running();
    run.handle(says(WorkerEvent::Paused));
    run.handle(exited(0));
    run.handle(UiAction::Cancel);
    assert_eq!(run.state(), &RunState::Discarding(spec()));

    run.refuse_busy();
    assert_eq!(run.banner(), Some(Banner::Busy));

    assert!(run.handle(exited(0)).is_empty());
    assert_eq!(run.banner(), Some(Banner::Busy));
}

fn action() -> impl Strategy<Value = UiAction> {
    prop_oneof![
        Just(start()),
        Just(UiAction::Start(Box::new(kept_spec()))),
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
                job: JobId(1),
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
        let mut run = Run::new();
        let (mut alive, mut awake, mut cancel_seen) = (None, false, false);
        for action in actions {
            if matches!(
                &action,
                UiAction::Cancel
                    | UiAction::WorkerEvent {
                        event: WorkerEvent::Cancelled,
                        ..
                    }
            ) {
                cancel_seen = true;
            }
            let mut exited_job = None;
            if let UiAction::WorkerExited { job, .. } = &action
                && alive == Some(*job)
            {
                alive = None;
                exited_job = Some(*job);
            }
            for effect in run.handle(action) {
                match effect {
                    RunEffect::SpawnWorker(job) => {
                        prop_assert!(alive.is_none(), "a second worker");
                        alive = Some(job);
                    }
                    RunEffect::SendCommand(_) | RunEffect::ForceKillWorker => {
                        prop_assert!(alive.is_some(), "nobody to tell");
                    }
                    RunEffect::DiscardJournal { job, .. } => {
                        prop_assert!(cancel_seen, "a journal was discarded without a cancel");
                        prop_assert!(
                            job.is_none() || job == exited_job,
                            "a journal was discarded for another job"
                        );
                    }
                    RunEffect::SetSleepInhibit(inhibit) => {
                        prop_assert_ne!(inhibit, awake);
                        awake = inhibit;
                    }
                }
            }
            prop_assert_eq!(run.state().active_job().map(|job| job.id()), alive);
            prop_assert_eq!(awake, alive.is_some());
        }
    }


}

#[test]
fn a_cancel_refused_without_a_journal_is_not_resumable() {
    let mut run = running();
    run.handle(UiAction::Cancel);
    run.handle(says(WorkerEvent::Refused("理由".to_owned())));
    assert_eq!(
        run.handle(UiAction::WorkerExited {
            job: JobId(1),
            code: Some(0),
            journal_exists: false,
        }),
        [MAY_SLEEP]
    );
    assert_eq!(
        run.state(),
        &RunState::Failed {
            spec: spec(),
            failure: Failure::Refused("理由".to_owned()),
            resumable: false,
        }
    );
    assert_eq!(run.state().resumable_job(), None);
}
