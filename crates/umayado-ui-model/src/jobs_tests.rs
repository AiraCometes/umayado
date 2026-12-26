use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::num::NonZeroU32;

use proptest::prelude::*;
use umayado_core::SamplePos;

use super::*;

fn sid(value: u8) -> SessionId {
    SessionId::parse(&format!("{value:032x}")).unwrap()
}

fn nz(value: u32) -> NonZeroU32 {
    NonZeroU32::new(value).unwrap()
}

fn summary() -> Summary {
    Summary {
        lines: 1,
        length: SamplePos::ZERO,
        skipped: None,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
enum Saved {
    Interrupted,
    Failed,
    Done,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
struct Disk {
    sessions: BTreeMap<SessionId, Saved>,
    marks: BTreeSet<SessionId>,
    order: Vec<SessionId>,
}

impl Disk {
    fn apply(&mut self, effect: &Effect) {
        match effect {
            Effect::SaveAsked(id) => {
                self.sessions.insert(id.clone(), Saved::Interrupted);
            }
            Effect::MarkCancelled(id) => {
                self.marks.insert(id.clone());
            }
            Effect::SaveEnd { session, outcome } => {
                if matches!(outcome, Outcome::Discarded) {
                    self.sessions.remove(session);
                    self.marks.remove(session);
                    return;
                }
                self.marks.remove(session);
                let saved = match outcome {
                    Outcome::Done(_) => Saved::Done,
                    Outcome::Failed(_) => Saved::Failed,
                    Outcome::Paused => Saved::Interrupted,
                    Outcome::Discarded => Saved::Interrupted,
                };
                self.sessions.insert(session.clone(), saved);
            }
            Effect::SaveOrder(order) => self.order = order.clone(),
            _ => {}
        }
    }

    fn reload(&self, limit: Limit) -> Jobs {
        Jobs::reopened(
            limit,
            restore(self.order.clone(), |id| {
                !self.marks.contains(id) && self.sessions.get(id) == Some(&Saved::Interrupted)
            }),
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Says {
    Paused,
    Cancelled,
    Finished,
    Refused,
}

#[derive(Clone, Debug)]
enum Act {
    Ask(SessionId),
    Release,
    Limit(u8),
    Shift(SessionId, Shift),
    TakeOut(SessionId),
    PutBack,
    Pause(SessionId),
    Cancel(SessionId),
    TimedOut(SessionId),
    Says(SessionId, Says),
    Exit(SessionId, Option<i32>),
    Reopen,
}

fn acts(sessions: &[SessionId]) -> Vec<Act> {
    let mut acts = vec![Act::Release, Act::PutBack, Act::Reopen];
    let max_limit = if cfg!(miri) { 2 } else { 3 };
    acts.extend((1..=max_limit).map(Act::Limit));
    for session in sessions {
        acts.extend([
            Act::Ask(session.clone()),
            Act::Shift(session.clone(), Shift::Up),
            Act::Shift(session.clone(), Shift::Down),
            Act::TakeOut(session.clone()),
            Act::Pause(session.clone()),
            Act::Cancel(session.clone()),
            Act::TimedOut(session.clone()),
            Act::Says(session.clone(), Says::Paused),
            Act::Says(session.clone(), Says::Cancelled),
            Act::Says(session.clone(), Says::Finished),
            Act::Says(session.clone(), Says::Refused),
            Act::Exit(session.clone(), None),
        ]);
    }
    acts
}

const SESSIONS: u8 = if cfg!(miri) { 1 } else { 2 };

#[derive(Clone, PartialEq, Eq, Hash)]
struct World {
    jobs: Jobs,
    disk: Disk,
    undo: Option<(SessionId, Place)>,
}

impl World {
    fn from_interrupted(sessions: &[SessionId], limit: Limit) -> Self {
        let disk = Disk {
            sessions: sessions
                .iter()
                .cloned()
                .map(|id| (id, Saved::Interrupted))
                .collect(),
            ..Disk::default()
        };
        let jobs = disk.reload(limit);
        Self {
            jobs,
            disk,
            undo: None,
        }
    }

    fn without_job_ids(&self) -> Self {
        let mut key = self.clone();
        key.jobs.last_id = 0;
        for (at, job) in key.jobs.running.iter_mut().enumerate() {
            job.id = JobId(u64::try_from(at).unwrap_or(0));
        }
        key
    }

    fn step(&mut self, act: &Act) -> Vec<Effect> {
        let id_of = |jobs: &Jobs, session: &SessionId| {
            jobs.running
                .iter()
                .find(|job| job.session == *session)
                .map_or(JobId(0), |job| job.id)
        };
        match act {
            Act::Ask(session) => {
                let can = matches!(
                    self.disk.sessions.get(session),
                    Some(Saved::Interrupted | Saved::Failed)
                );
                if can {
                    self.jobs.ask(session.clone())
                } else {
                    Vec::new()
                }
            }
            Act::Release => self.jobs.release(),
            Act::Limit(value) => self.jobs.set_limit(Limit::new(*value).unwrap_or_default()),
            Act::Shift(session, by) => self.jobs.shift(session, *by),
            Act::TakeOut(session) => match self.jobs.take_out(session) {
                Some((place, effects)) => {
                    self.undo = Some((session.clone(), place));
                    effects
                }
                None => Vec::new(),
            },
            Act::PutBack => match self.undo.take() {
                Some((session, place))
                    if self.disk.sessions.get(&session) == Some(&Saved::Interrupted) =>
                {
                    self.jobs.put_back(session, &place)
                }
                _ => Vec::new(),
            },
            Act::Pause(session) => self.jobs.pause(session),
            Act::Cancel(session) => self.jobs.cancel(session),
            Act::TimedOut(session) => self.jobs.cancel_timed_out(id_of(&self.jobs, session)),
            Act::Says(session, says) => {
                let event = match says {
                    Says::Paused => WorkerEvent::Paused,
                    Says::Cancelled => WorkerEvent::Cancelled,
                    Says::Finished => WorkerEvent::Finished(summary()),
                    Says::Refused => WorkerEvent::Refused("理由".to_owned()),
                };
                self.jobs.hear(id_of(&self.jobs, session), &event);
                Vec::new()
            }
            Act::Exit(session, code) => self.jobs.exited(id_of(&self.jobs, session), *code),
            Act::Reopen => {
                for id in std::mem::take(&mut self.disk.marks) {
                    self.disk.sessions.remove(&id);
                }
                let limit = self.jobs.limit;
                self.jobs = self.disk.reload(limit);
                self.undo = None;
                Vec::new()
            }
        }
    }
}

fn check_step(before: &World, act: &Act, after: &World, effects: &[Effect]) {
    let (old, new) = (&before.jobs, &after.jobs);
    if !matches!(act, Act::Limit(_)) {
        assert_eq!(new.limit, old.limit, "{act:?} changed the limit");
    }
    let limit = new.limit.get();
    let spawned = effects
        .iter()
        .filter(|effect| matches!(effect, Effect::Spawn { .. }))
        .count();
    if spawned > 0 {
        assert!(new.running.len() <= limit, "{act:?} started past the limit");
    }
    assert!(
        new.hold.is_some() || new.waiting.is_empty() || new.running.len() >= limit,
        "idle room"
    );
    assert_eq!(new.is_held(), new.hold.is_some() && !new.waiting.is_empty());
    if old.hold.is_some() && !matches!(act, Act::Ask(_) | Act::Release) {
        assert_eq!(spawned, 0, "{act:?} started a held queue");
    }
    let mut all: Vec<SessionId> = new.waiting.clone();
    all.extend(new.running.iter().map(|job| job.session.clone()));
    let count = all.len();
    all.sort_unstable();
    all.dedup();
    assert_eq!(all.len(), count, "a session is in two places");
    if !matches!(act, Act::Exit(..) | Act::Reopen) {
        for job in &old.running {
            assert!(new.job(job.id).is_some(), "{act:?} dropped a running job");
        }
    }
    assert_eq!(
        after.disk.order, new.waiting,
        "{act:?} left the order unsaved"
    );
    for id in &new.waiting {
        assert_eq!(after.disk.sessions.get(id), Some(&Saved::Interrupted));
    }
    let ids: Vec<JobId> = effects
        .iter()
        .filter_map(|effect| match effect {
            Effect::Spawn { job, .. } => Some(*job),
            _ => None,
        })
        .collect();
    if !ids.is_empty() {
        let mut stopped = new.clone();
        let again = stopped.not_started(&ids);
        assert!(
            !again
                .iter()
                .any(|effect| matches!(effect, Effect::Spawn { .. }))
        );
        assert_eq!(stopped.hold, Some(Hold::AfterSaveFailed));
        for job in &new.running {
            let back = ids.contains(&job.id);
            assert_eq!(stopped.waiting.contains(&job.session), back);
            assert_eq!(stopped.job(job.id).is_some(), !back);
        }
        let first: Vec<SessionId> = new
            .running
            .iter()
            .filter(|job| ids.contains(&job.id))
            .map(|job| job.session.clone())
            .collect();
        assert!(stopped.waiting.starts_with(&first));
        assert_eq!(stopped.waiting[first.len()..], new.waiting[..]);
        let mut again = stopped.clone();
        again.release();
        let sessions = |jobs: &Jobs| {
            jobs.running
                .iter()
                .map(|job| job.session.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(sessions(&again), sessions(new));
    }
    let mut disk = before.disk.clone();
    let mut spawned = BTreeSet::new();
    for cut in 0..=effects.len() {
        if cut > 0 {
            disk.apply(&effects[cut - 1]);
            if let Effect::Spawn { session, .. } = &effects[cut - 1] {
                spawned.insert(session.clone());
                assert_eq!(disk, after.disk, "a job started before the saves");
            }
        }
        let reloaded = disk.reload(new.limit);
        assert!(reloaded.hold == Some(Hold::AfterReopen) && reloaded.running.is_empty());
        assert!(reloaded.waiting.iter().all(|id| !spawned.contains(id)));
        for id in before.disk.sessions.keys() {
            let gone = !disk.sessions.contains_key(id);
            assert!(
                !gone || before.disk.marks.contains(id),
                "lost without a cancel"
            );
        }
        let kept: Vec<SessionId> = old
            .waiting
            .iter()
            .filter(|id| new.waiting.contains(*id))
            .cloned()
            .collect();
        for id in kept {
            assert!(
                reloaded.waiting.contains(&id),
                "{act:?} lost its place at {cut}"
            );
        }
    }
}

#[test]
fn every_reachable_state_of_two_sessions_keeps_the_rules() {
    let sessions: Vec<SessionId> = (0..SESSIONS).map(sid).collect();
    let start = World::from_interrupted(&sessions, Limit::default());
    let all_acts = acts(&sessions);
    let mut seen = HashSet::from([start.without_job_ids()]);
    let (mut todo, mut steps) = (vec![start], 0_u64);
    let max_states = if cfg!(miri) { Some(24) } else { None };
    while let Some(world) = todo.pop() {
        if max_states.is_some_and(|limit| seen.len() >= limit) {
            break;
        }
        for act in &all_acts {
            let mut next = world.clone();
            let effects = next.step(act);
            for effect in &effects {
                next.disk.apply(effect);
            }
            steps += 1;
            check_step(&world, act, &next, &effects);
            let ids: Vec<JobId> = effects
                .iter()
                .filter_map(|effect| match effect {
                    Effect::Spawn { job, .. } => Some(*job),
                    _ => None,
                })
                .collect();
            if !ids.is_empty() {
                let mut stopped = next.clone();
                let effects = stopped.jobs.not_started(&ids);
                for effect in &effects {
                    stopped.disk.apply(effect);
                }
                if seen.insert(stopped.without_job_ids()) {
                    todo.push(stopped);
                }
            }
            if seen.insert(next.without_job_ids()) {
                todo.push(next);
            }
        }
        for session in world.jobs.waiting.clone() {
            let mut jobs = world.jobs.clone();
            let (place, _) = jobs.take_out(&session).unwrap();
            jobs.put_back(session, &place);
            assert_eq!(jobs, world.jobs, "undo did not restore the order");
        }
    }
    println!("{} states, {steps} steps", seen.len());
}

#[test]
fn asking_starts_when_there_is_room_and_waits_at_the_end_when_full() {
    let sessions: Vec<SessionId> = (1..=4).map(sid).collect();
    let mut jobs = Jobs::reopened(Limit::new(2).unwrap(), Vec::new());
    jobs.release();
    let effects = jobs.ask(sessions[0].clone());
    assert!(
        effects.iter().any(
            |effect| matches!(effect, Effect::Spawn { session, .. } if *session == sessions[0])
        )
    );
    assert_eq!(jobs.running().len(), 1);
    let effects = jobs.ask(sessions[1].clone());
    assert!(
        effects.iter().any(
            |effect| matches!(effect, Effect::Spawn { session, .. } if *session == sessions[1])
        )
    );
    assert_eq!(jobs.running().len(), 2);
    let effects = jobs.ask(sessions[2].clone());
    assert!(
        !effects
            .iter()
            .any(|effect| matches!(effect, Effect::Spawn { .. }))
    );
    assert_eq!(jobs.waiting(), &[sessions[2].clone()]);
    assert!(effects.iter().any(|effect| matches!(
        effect,
        Effect::SaveAsked(session) if *session == sessions[2]
    )));
    let effects = jobs.ask(sessions[3].clone());
    assert_eq!(jobs.waiting(), &[sessions[2].clone(), sessions[3].clone()]);
    assert!(effects.iter().any(|effect| matches!(
        effect,
        Effect::SaveOrder(order) if *order == vec![sessions[2].clone(), sessions[3].clone()]
    )));
    assert!(jobs.ask(sessions[2].clone()).is_empty());
}

#[test]
fn raising_the_limit_starts_waiting_sessions_and_lowering_keeps_the_running_ones() {
    let sessions: Vec<SessionId> = (1..=4).map(sid).collect();
    let mut jobs = Jobs::reopened(Limit::new(1).unwrap(), sessions.clone());
    jobs.release();
    assert_eq!(jobs.running().len(), 1);
    assert_eq!(jobs.waiting(), &sessions[1..]);
    let effects = jobs.set_limit(Limit::new(3).unwrap());
    assert_eq!(jobs.limit, Limit::new(3).unwrap());
    assert_eq!(
        jobs.running()
            .iter()
            .map(|job| job.session.clone())
            .collect::<Vec<_>>(),
        sessions[..3]
    );
    assert_eq!(jobs.waiting(), &sessions[3..]);
    assert_eq!(
        effects
            .iter()
            .filter(|effect| matches!(effect, Effect::Spawn { .. }))
            .count(),
        2
    );
    let before: Vec<JobId> = jobs.running().iter().map(|job| job.id).collect();
    let effects = jobs.set_limit(Limit::new(1).unwrap());
    assert_eq!(jobs.limit, Limit::new(1).unwrap());
    assert_eq!(
        jobs.running().iter().map(|job| job.id).collect::<Vec<_>>(),
        before
    );
    assert!(
        !effects
            .iter()
            .any(|effect| matches!(effect, Effect::Spawn { .. }))
    );
}

#[test]
fn shift_moves_waiting_sessions_and_saves_the_new_order() {
    let sessions: Vec<SessionId> = (1..=4).map(sid).collect();
    let mut jobs = Jobs::reopened(Limit::new(1).unwrap(), sessions.clone());
    let effects = jobs.shift(&sessions[1], Shift::Up);
    assert_eq!(
        jobs.waiting(),
        &[
            sessions[1].clone(),
            sessions[0].clone(),
            sessions[2].clone(),
            sessions[3].clone()
        ]
    );
    assert!(effects.iter().any(|effect| matches!(
        effect,
        Effect::SaveOrder(order) if order.as_slice() == jobs.waiting()
    )));
    assert!(jobs.shift(&sessions[1], Shift::Up).is_empty());
    let effects = jobs.shift(&sessions[1], Shift::Down);
    assert_eq!(jobs.waiting(), &sessions);
    assert!(
        effects
            .iter()
            .any(|effect| matches!(effect, Effect::SaveOrder(_)))
    );
    assert!(jobs.shift(&sessions[3], Shift::Down).is_empty());
    assert!(jobs.shift(&sid(9), Shift::Up).is_empty());
}

#[test]
fn cancel_asks_once_then_kills_and_ignores_other_sessions() {
    let sessions: Vec<SessionId> = (1..=3).map(sid).collect();
    let mut jobs = Jobs::reopened(Limit::new(1).unwrap(), sessions.clone());
    jobs.release();
    let effects = jobs.cancel(&sessions[0]);
    assert_eq!(
        effects,
        vec![
            Effect::MarkCancelled(sessions[0].clone()),
            Effect::Send {
                job: JobId(1),
                stop: Stop::Cancel,
            }
        ]
    );
    assert_eq!(
        jobs.job(JobId(1)).map(|job| job.phase),
        Some(Phase::Cancelling { killed: false })
    );
    let effects = jobs.cancel(&sessions[0]);
    assert_eq!(effects, vec![Effect::Kill(JobId(1))]);
    assert_eq!(
        jobs.job(JobId(1)).map(|job| job.phase),
        Some(Phase::Cancelling { killed: true })
    );
    assert!(jobs.cancel(&sessions[0]).is_empty());
    assert!(jobs.cancel_timed_out(JobId(1)).is_empty());
    assert!(jobs.cancel(&sessions[1]).is_empty());
    assert!(jobs.cancel(&sid(9)).is_empty());
}

#[test]
fn pause_asks_a_running_job_once_and_ignores_other_sessions() {
    let sessions: Vec<SessionId> = (1..=3).map(sid).collect();
    let mut jobs = Jobs::reopened(Limit::new(1).unwrap(), sessions.clone());
    jobs.release();
    let effects = jobs.pause(&sessions[0]);
    assert_eq!(
        effects,
        vec![Effect::Send {
            job: JobId(1),
            stop: Stop::Pause,
        }]
    );
    assert_eq!(
        jobs.job(JobId(1)).map(|job| job.phase),
        Some(Phase::Pausing)
    );
    assert!(jobs.pause(&sessions[0]).is_empty());
    assert_eq!(jobs.running().len(), 1);
    assert!(jobs.pause(&sessions[1]).is_empty());
}

#[test]
fn exited_for_close_reports_the_job_without_starting_the_next() {
    let sessions: Vec<SessionId> = (1..=3).map(sid).collect();
    let mut jobs = Jobs::reopened(Limit::new(1).unwrap(), sessions.clone());
    jobs.release();
    jobs.hear(JobId(1), &WorkerEvent::Finished(summary()));
    assert_eq!(
        jobs.exited_for_close(JobId(1), Some(0)),
        Some((sessions[0].clone(), Outcome::Done(summary())))
    );
    assert!(jobs.running().is_empty());
    assert_eq!(jobs.waiting(), &sessions[1..]);
    assert_eq!(jobs.exited_for_close(JobId(1), None), None);
}

#[test]
fn a_job_reports_the_first_ending_it_heard() {
    let session = sid(1);
    let mut jobs = Jobs::reopened(Limit::default(), vec![session]);
    jobs.release();
    assert_eq!(jobs.job(JobId(1)).and_then(Job::ending), None);
    jobs.hear(JobId(1), &WorkerEvent::Paused);
    assert_eq!(
        jobs.job(JobId(1)).and_then(Job::ending),
        Some(&Ending::Paused)
    );
    jobs.hear(JobId(1), &WorkerEvent::Finished(summary()));
    assert_eq!(
        jobs.job(JobId(1)).and_then(Job::ending),
        Some(&Ending::Paused)
    );
}

#[test]
fn two_jobs_ending_together_start_two_and_save_each_first() {
    let sessions: Vec<SessionId> = (1..=4).map(sid).collect();
    let mut jobs = Jobs::reopened(Limit::new(2).unwrap(), sessions.clone());
    jobs.release();
    jobs.hear(JobId(1), &WorkerEvent::Finished(summary()));
    jobs.hear(JobId(2), &WorkerEvent::Finished(summary()));
    let mut effects = jobs.exited(JobId(1), Some(0));
    effects.extend(jobs.exited(JobId(2), Some(0)));
    assert_eq!(effects.len(), 8, "{effects:?}");
    assert!(matches!(
        &effects[0],
        Effect::SaveEnd { session, outcome: Outcome::Done(_) }
            if *session == sessions[0]
    ));
    assert!(matches!(
        &effects[1],
        Effect::SaveOrder(order) if *order == vec![sessions[3].clone()]
    ));
    assert!(matches!(
        &effects[2],
        Effect::Flush { sessions: named }
            if named.as_slice() == [sessions[0].clone(), sessions[2].clone()]
    ));
    assert!(matches!(
        &effects[3],
        Effect::Spawn { job: JobId(3), session, together: 2 } if *session == sessions[2]
    ));
    assert!(matches!(
        &effects[4],
        Effect::SaveEnd { session, outcome: Outcome::Done(_) }
            if *session == sessions[1]
    ));
    assert!(matches!(&effects[5], Effect::SaveOrder(order) if order.is_empty()));
    assert!(matches!(
        &effects[6],
        Effect::Flush { sessions: named }
            if named.as_slice() == [sessions[1].clone(), sessions[3].clone()]
    ));
    assert!(matches!(
        &effects[7],
        Effect::Spawn { job: JobId(4), session, together: 2 } if *session == sessions[3]
    ));
}

#[test]
fn closing_keeps_a_refusal_or_finish_over_cancel_and_discards_an_unfinished_cancel() {
    let (one, two) = (sid(1), sid(2));
    let mut jobs = Jobs::reopened(Limit::new(2).unwrap(), vec![one.clone(), two.clone()]);
    jobs.release();
    jobs.cancel(&one);
    assert_eq!(jobs.closing_outcome(JobId(1)), Some(Outcome::Discarded));
    jobs.hear(JobId(1), &WorkerEvent::Refused("理由".to_owned()));
    assert_eq!(
        jobs.closing_outcome(JobId(1)),
        Some(Outcome::Failed(Failure::Refused("理由".to_owned())))
    );
    jobs.cancel(&two);
    jobs.hear(JobId(2), &WorkerEvent::Finished(summary()));
    assert_eq!(
        jobs.closing_outcome(JobId(2)),
        Some(Outcome::Done(summary()))
    );
}

#[test]
fn a_late_deadline_of_an_old_job_touches_nothing() {
    let (one, two) = (sid(1), sid(2));
    let mut jobs = Jobs::reopened(Limit::default(), vec![one.clone()]);
    jobs.release();
    jobs.cancel(&one);
    jobs.exited(JobId(1), None);
    jobs.ask(two.clone());
    jobs.cancel(&two);
    assert!(jobs.cancel_timed_out(JobId(1)).is_empty());
}

#[test]
fn an_unasked_cancelled_worker_fails_and_is_not_discarded() {
    let session = sid(1);
    let mut jobs = Jobs::reopened(Limit::default(), vec![session.clone()]);
    jobs.release();
    jobs.hear(JobId(1), &WorkerEvent::Cancelled);
    let effects = jobs.exited(JobId(1), Some(9));
    assert!(matches!(
        effects.as_slice(),
        [Effect::SaveEnd {
            session: ended,
            outcome: Outcome::Failed(Failure::Crashed { code: Some(9) }),
        }, Effect::KeepAwake(false)]
            if *ended == session
    ));
}

#[test]
fn a_worker_that_says_ready_changes_the_stage_once() {
    let session = sid(1);
    let mut jobs = Jobs::reopened(Limit::default(), vec![session]);
    jobs.release();
    assert_eq!(
        jobs.job(JobId(1)).map(|job| job.stage),
        Some(Stage::LoadingModels)
    );
    jobs.hear(JobId(1), &WorkerEvent::Ready);
    assert_eq!(
        jobs.job(JobId(1)).map(|job| job.stage),
        Some(Stage::Transcribing)
    );
    jobs.hear(
        JobId(1),
        &WorkerEvent::Progress(crate::eta::Progress {
            decoded: SamplePos::ZERO,
            total: None,
            replayed: false,
        }),
    );
    assert_eq!(
        jobs.job(JobId(1)).map(|job| job.stage),
        Some(Stage::Transcribing)
    );
}

#[test]
fn the_same_session_cannot_wait_and_run_or_enter_twice() {
    let session = sid(1);
    let mut jobs = Jobs::reopened(Limit::default(), vec![session.clone()]);
    assert!(matches!(
        jobs.standing(&session),
        Some(Standing::Waiting { ahead: 0 })
    ));
    assert!(jobs.ask(session.clone()).is_empty());
    jobs.release();
    assert!(matches!(
        jobs.standing(&session),
        Some(Standing::Running(_))
    ));
    assert!(jobs.ask(session.clone()).is_empty());
    assert_eq!(jobs.waiting().len(), 0);
    assert_eq!(jobs.running().len(), 1);
}

#[test]
fn not_started_puts_jobs_back_first_and_holds_the_queue() {
    let sessions: Vec<SessionId> = (1..=4).map(sid).collect();
    let mut jobs = Jobs::reopened(Limit::new(2).unwrap(), sessions.clone());
    jobs.release();
    let effects = jobs.not_started(&[JobId(1)]);
    assert!(
        effects
            .iter()
            .any(|effect| matches!(effect, Effect::SaveOrder(_)))
    );
    assert!(jobs.is_held());
    assert_eq!(
        jobs.waiting(),
        &[
            sessions[0].clone(),
            sessions[2].clone(),
            sessions[3].clone()
        ]
    );
    assert_eq!(jobs.running()[0].session, sessions[1]);
    assert_eq!(jobs.running()[0].id, JobId(2));
}

#[test]
fn bad_limits_read_as_one_and_threads_never_reach_zero() {
    for bad in ["", "0", "9", "-1", "2.0", " 2", "二", "256", "+2", "02"] {
        assert_eq!(Limit::parse(bad).get(), 1, "{bad}");
    }
    assert_eq!(Limit::parse("8").get(), 8);
    for alone in 1..=64 {
        for together in 0..=9 {
            assert!(threads_beside(nz(alone), together).get() <= alone);
            assert!(threads_beside(nz(alone), together).get() >= 1);
        }
    }
    assert_eq!(threads_beside(nz(4), 1), nz(4));
    assert_eq!(threads_beside(nz(4), 2), nz(2));
    assert_eq!(threads_beside(nz(4), 0), nz(4));
    assert_eq!(threads_beside(nz(4), 5), nz(1));
    assert_eq!(threads_beside(nz(1), 8), nz(1));
    assert_eq!(threads_beside(nz(3), usize::MAX), nz(1));
}

#[test]
fn restore_keeps_first_readable_and_drops_the_rest() {
    let sessions: Vec<SessionId> = (0..5).map(sid).collect();
    let allowed: BTreeSet<SessionId> = [1_u8, 3, 4].into_iter().map(sid).collect();
    let saved = vec![
        sessions[2].clone(),
        sessions[1].clone(),
        sessions[1].clone(),
        sessions[3].clone(),
        sessions[0].clone(),
        sessions[4].clone(),
    ];
    assert_eq!(
        restore(saved, |id| allowed.contains(id)),
        vec![
            sessions[1].clone(),
            sessions[3].clone(),
            sessions[4].clone()
        ]
    );
}

fn running_pairs(jobs: &Jobs) -> Vec<(JobId, SessionId)> {
    jobs.running()
        .iter()
        .map(|job| (job.id, job.session.clone()))
        .collect()
}

#[test]
fn raising_and_lowering_the_limit_never_removes_a_running_job() {
    let sessions: Vec<SessionId> = (0..8).map(sid).collect();
    for start in 1..=8_u8 {
        for other in 1..=8_u8 {
            for (first, second) in [(start, other), (other, start)] {
                let mut jobs = Jobs::reopened(Limit::new(start).unwrap(), sessions.clone());
                jobs.release();
                let before = running_pairs(&jobs);
                assert_eq!(before.len(), usize::from(start.min(8)));
                jobs.set_limit(Limit::new(first).unwrap());
                assert!(running_pairs(&jobs).starts_with(&before));
                jobs.set_limit(Limit::new(second).unwrap());
                assert!(running_pairs(&jobs).starts_with(&before));
            }
        }
    }
}

fn session_list() -> impl Strategy<Value = Vec<SessionId>> {
    proptest::collection::vec(any::<u64>(), 0..if cfg!(miri) { 3 } else { 8 }).prop_map(|values| {
        values
            .into_iter()
            .enumerate()
            .map(|(index, value)| {
                SessionId::parse(&format!(
                    "{:032x}",
                    (u128::try_from(index).unwrap_or(0) << 64) | u128::from(value)
                ))
                .unwrap()
            })
            .collect()
    })
}

fn pick_session() -> impl Strategy<Value = SessionId> {
    (0_u8..8).prop_map(sid)
}

fn says() -> impl Strategy<Value = Says> {
    prop_oneof![
        Just(Says::Paused),
        Just(Says::Cancelled),
        Just(Says::Finished),
        Just(Says::Refused),
    ]
}

fn act() -> impl Strategy<Value = Act> {
    prop_oneof![
        pick_session().prop_map(Act::Ask),
        Just(Act::Release),
        (1_u8..=8).prop_map(Act::Limit),
        (
            pick_session(),
            prop_oneof![Just(Shift::Up), Just(Shift::Down)]
        )
            .prop_map(|(session, by)| Act::Shift(session, by)),
        pick_session().prop_map(Act::TakeOut),
        Just(Act::PutBack),
        pick_session().prop_map(Act::Pause),
        pick_session().prop_map(Act::Cancel),
        pick_session().prop_map(Act::TimedOut),
        (pick_session(), says()).prop_map(|(session, says)| Act::Says(session, says)),
        (pick_session(), prop_oneof![Just(None), Just(Some(7))],)
            .prop_map(|(session, code)| Act::Exit(session, code)),
        Just(Act::Reopen),
    ]
}

fn restore_input() -> impl Strategy<Value = (Vec<SessionId>, BTreeSet<SessionId>)> {
    (
        proptest::collection::vec(0_u8..8, 0..if cfg!(miri) { 3 } else { 12 }),
        any::<u16>(),
    )
        .prop_map(|(values, mask)| {
            let saved = values.into_iter().map(sid).collect();
            let allowed = (0..8_u8)
                .filter(|index| mask & (1 << index) != 0)
                .map(sid)
                .collect();
            (saved, allowed)
        })
}

proptest! {
    #![proptest_config(crate::test_config())]

    #[test]
    fn random_actions_with_eight_sessions_keep_the_rules(
        actions in proptest::collection::vec(act(), 0..if cfg!(miri) { 8 } else { 40 }),
        limit in 1_u8..=8,
    ) {
        let sessions: Vec<SessionId> = (0..8).map(sid).collect();
        let mut world = World::from_interrupted(&sessions, Limit::new(limit).unwrap());
        for action in &actions {
            let mut next = world.clone();
            let effects = next.step(action);
            for effect in &effects {
                next.disk.apply(effect);
            }
            check_step(&world, action, &next, &effects);
            world = next;
        }
    }

    #[test]
    fn take_out_then_put_back_restores_any_order(
        order in session_list(),
        pick in 0_usize..8,
    ) {
        if order.is_empty() {
            return Ok(());
        }
        let session = order[pick % order.len()].clone();
        let mut jobs = Jobs::reopened(Limit::new(1).unwrap(), order.clone());
        let (place, effects) = jobs.take_out(&session).unwrap();
        prop_assert!(effects.iter().any(|effect| matches!(effect, Effect::SaveOrder(_))));
        prop_assert!(!jobs.waiting().contains(&session));
        let _ = jobs.put_back(session.clone(), &place);
        prop_assert_eq!(jobs.waiting(), order.as_slice());
    }

    #[test]
    fn take_out_with_other_moves_never_passes_a_waiting_predecessor(
        order in session_list(),
        pick in 0_usize..8,
        limit in 1_u8..=3,
        release in any::<bool>(),
        moves in proptest::collection::vec(0_u8..3, 0..6),
    ) {
        if order.is_empty() {
            return Ok(());
        }
        let session = order[pick % order.len()].clone();
        let mut jobs = Jobs::reopened(Limit::new(limit).unwrap(), order);
        let (place, _) = jobs.take_out(&session).unwrap();
        if release {
            let _ = jobs.release();
        }
        for (index, mv) in moves.iter().enumerate() {
            let waiting: Vec<SessionId> = jobs.waiting().to_vec();
            if waiting.is_empty() {
                break;
            }
            let target = waiting[index % waiting.len()].clone();
            match mv {
                0 => {
                    let _ = jobs.shift(&target, Shift::Up);
                }
                1 => {
                    let _ = jobs.shift(&target, Shift::Down);
                }
                _ => {
                    let _ = jobs.take_out(&target);
                }
            }
        }
        let _ = jobs.put_back(session.clone(), &place);
        if let Some(Standing::Waiting { ahead }) = jobs.standing(&session) {
            let waiting = jobs.waiting();
            for predecessor in &place.ahead {
                if let Some(at) = waiting.iter().position(|id| id == predecessor) {
                    prop_assert!(at < ahead, "passed a waiting predecessor");
                }
            }
        }
    }

    #[test]
    fn restore_keeps_the_first_allowed_in_order(
        (saved, allowed) in restore_input(),
    ) {
        let mut expected = Vec::new();
        for id in &saved {
            if allowed.contains(id) && !expected.contains(id) {
                expected.push(id.clone());
            }
        }
        prop_assert_eq!(restore(saved, |id| allowed.contains(id)), expected);
    }

    #[test]
    fn threads_beside_stays_within_bounds(
        alone in 1_u32..=1024,
        together in 0_usize..=32,
    ) {
        let result = threads_beside(nz(alone), together);
        prop_assert!(result.get() >= 1);
        prop_assert!(result.get() <= alone);
        if together <= 1 {
            prop_assert_eq!(result, nz(alone));
        }
    }

    #[test]
    fn a_finished_failed_or_paused_job_starts_the_next_waiting_one(
        waiting in session_list().prop_filter("at least two waiting", |order| order.len() >= 2),
        says in prop_oneof![Just(Says::Paused), Just(Says::Refused), Just(Says::Finished)],
    ) {
        let mut jobs = Jobs::reopened(Limit::new(1).unwrap(), waiting.clone());
        let started = jobs.release();
        let spawned_first = started
            .iter()
            .any(|effect| matches!(effect, Effect::Spawn { session, .. } if *session == waiting[0]));
        prop_assert!(spawned_first);
        let first = waiting[0].clone();
        let second = waiting[1].clone();
        let id = jobs.running()[0].id;
        let (event, outcome) = match says {
            Says::Paused => (WorkerEvent::Paused, Outcome::Paused),
            Says::Refused => (
                WorkerEvent::Refused("理由".to_owned()),
                Outcome::Failed(Failure::Refused("理由".to_owned())),
            ),
            Says::Finished => (WorkerEvent::Finished(summary()), Outcome::Done(summary())),
            Says::Cancelled => (
                WorkerEvent::Cancelled,
                Outcome::Failed(Failure::Crashed { code: Some(0) }),
            ),
        };
        jobs.hear(id, &event);
        let effects = jobs.exited(id, Some(0));
        let saved_first = effects.iter().any(|effect| {
            matches!(
                effect,
                Effect::SaveEnd { session, outcome: saved }
                    if *session == first && *saved == outcome
            )
        });
        prop_assert!(saved_first);
        let spawned_second = effects
            .iter()
            .any(|effect| matches!(effect, Effect::Spawn { session, .. } if *session == second));
        prop_assert!(spawned_second);
        prop_assert_eq!(jobs.running().len(), 1);
        prop_assert_eq!(&jobs.running()[0].session, &second);
        prop_assert_eq!(jobs.waiting(), &waiting[2..]);
    }
}
