//! Which sessions run, which wait, in what order, and how many may run.
//!
//! One value owns every running and waiting session. A start always saves
//! the order and flushes earlier saves first, so a crash never shows a
//! session that started as still waiting.

use std::hash::{Hash, Hasher};
use std::num::NonZeroU32;

use crate::protocol::{Summary, WorkerEvent};
use crate::session::SessionId;
use crate::settings::Limit;

pub use crate::session::{decode_queue, encode_queue};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct JobId(pub u64);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Stage {
    LoadingModels,
    Transcribing,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Failure {
    Refused(String),
    Crashed { code: Option<i32> },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Ending {
    Paused,
    Cancelled,
    Finished(Summary),
    Refused(String),
}

fn hash_summary<H: Hasher>(summary: &Summary, state: &mut H) {
    summary.lines.hash(state);
    summary.length.hash(state);
    match summary.skipped {
        Some(skipped) => {
            true.hash(state);
            skipped.count.hash(state);
            skipped.first_at.hash(state);
        }
        None => false.hash(state),
    }
}

impl Hash for Ending {
    fn hash<H: Hasher>(&self, state: &mut H) {
        match self {
            Self::Paused => 0_u8.hash(state),
            Self::Cancelled => 1_u8.hash(state),
            Self::Finished(summary) => {
                2_u8.hash(state);
                hash_summary(summary, state);
            }
            Self::Refused(reason) => {
                3_u8.hash(state);
                reason.hash(state);
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Phase {
    Running,
    Pausing,
    Cancelling { killed: bool },
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Job {
    pub id: JobId,
    pub session: SessionId,
    pub phase: Phase,
    pub stage: Stage,
    ending: Option<Ending>,
}

impl Job {
    #[must_use]
    pub fn ending(&self) -> Option<&Ending> {
        self.ending.as_ref()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    Done(Summary),
    Paused,
    Failed(Failure),
    Discarded,
}

impl Hash for Outcome {
    fn hash<H: Hasher>(&self, state: &mut H) {
        match self {
            Self::Done(summary) => {
                0_u8.hash(state);
                hash_summary(summary, state);
            }
            Self::Paused => 1_u8.hash(state),
            Self::Failed(failure) => {
                2_u8.hash(state);
                failure.hash(state);
            }
            Self::Discarded => 3_u8.hash(state),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Stop {
    Pause,
    Cancel,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Effect {
    SaveAsked(SessionId),
    MarkCancelled(SessionId),
    SaveEnd {
        session: SessionId,
        outcome: Outcome,
    },
    SaveOrder(Vec<SessionId>),
    Flush {
        sessions: Vec<SessionId>,
    },
    KeepAwake(bool),
    Spawn {
        job: JobId,
        session: SessionId,
        together: usize,
    },
    Send {
        job: JobId,
        stop: Stop,
    },
    Kill(JobId),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Shift {
    Up,
    Down,
}

/// Where a session waited: the ones ahead of it when it was taken out.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Place(Vec<SessionId>);

#[derive(Debug, PartialEq, Eq)]
pub enum Standing<'a> {
    Running(&'a Job),
    Waiting { ahead: usize },
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Jobs {
    limit: Limit,
    running: Vec<Job>,
    waiting: Vec<SessionId>,
    /// Nothing starts until the user starts something: after a reopen, or
    /// after a save failed.
    held: bool,
    last_id: u64,
}

/// Threads for a job that has no journal yet. `alone` is what one job gets.
#[must_use]
pub fn threads_beside(alone: NonZeroU32, together: usize) -> NonZeroU32 {
    let together = u32::try_from(together).unwrap_or(u32::MAX).max(1);
    NonZeroU32::new(alone.get() / together).unwrap_or(NonZeroU32::MIN)
}

/// What a reload keeps of the saved order.
#[must_use]
pub fn restore(saved: Vec<SessionId>, can_wait: impl Fn(&SessionId) -> bool) -> Vec<SessionId> {
    let mut order = Vec::new();
    for id in saved {
        if can_wait(&id) && !order.contains(&id) {
            order.push(id);
        }
    }
    order
}

impl Jobs {
    #[must_use]
    pub fn reopened(limit: Limit, waiting: Vec<SessionId>) -> Self {
        Self {
            limit,
            running: Vec::new(),
            waiting,
            held: true,
            last_id: 0,
        }
    }

    #[must_use]
    pub fn running(&self) -> &[Job] {
        &self.running
    }

    #[must_use]
    pub fn waiting(&self) -> &[SessionId] {
        &self.waiting
    }

    #[must_use]
    pub fn is_held(&self) -> bool {
        self.held && !self.waiting.is_empty()
    }

    #[must_use]
    pub fn job(&self, id: JobId) -> Option<&Job> {
        self.running.iter().find(|job| job.id == id)
    }

    #[must_use]
    pub fn standing(&self, session: &SessionId) -> Option<Standing<'_>> {
        if let Some(job) = self.running.iter().find(|job| job.session == *session) {
            return Some(Standing::Running(job));
        }
        let ahead = self.waiting.iter().position(|id| id == session)?;
        Some(Standing::Waiting { ahead })
    }

    /// 開始 and 再開.
    pub fn ask(&mut self, session: SessionId) -> Vec<Effect> {
        if self.standing(&session).is_some() {
            return Vec::new();
        }
        let first = if self.held { 0 } else { self.waiting.len() };
        self.held = false;
        self.change(vec![Effect::SaveAsked(session.clone())], |jobs| {
            jobs.waiting.insert(first, session);
        })
    }

    /// Starts the queue that a reopened app holds.
    pub fn release(&mut self) -> Vec<Effect> {
        self.held = false;
        self.change(Vec::new(), |_| {})
    }

    /// The saves before these starts did not reach the disk. Nothing was
    /// spawned: the sessions wait again, first in the queue, and it is held.
    pub fn not_started(&mut self, ids: &[JobId]) -> Vec<Effect> {
        self.held = true;
        self.change(Vec::new(), |jobs| {
            let (back, stay): (Vec<Job>, Vec<Job>) = jobs
                .running
                .drain(..)
                .partition(|job| ids.contains(&job.id));
            jobs.running = stay;
            jobs.waiting
                .splice(0..0, back.into_iter().map(|job| job.session));
        })
    }

    pub fn set_limit(&mut self, limit: Limit) -> Vec<Effect> {
        self.change(Vec::new(), |jobs| jobs.limit = limit)
    }

    pub fn shift(&mut self, session: &SessionId, by: Shift) -> Vec<Effect> {
        self.change(Vec::new(), |jobs| {
            let Some(at) = jobs.waiting.iter().position(|id| id == session) else {
                return;
            };
            let to = match by {
                Shift::Up => at.checked_sub(1),
                Shift::Down => Some(at + 1).filter(|to| *to < jobs.waiting.len()),
            };
            if let Some(to) = to {
                jobs.waiting.swap(at, to);
            }
        })
    }

    /// キューから外す, and a waiting session that was deleted.
    pub fn take_out(&mut self, session: &SessionId) -> Option<(Place, Vec<Effect>)> {
        let at = self.waiting.iter().position(|id| id == session)?;
        let place = Place(self.waiting[..at].to_vec());
        let effects = self.change(Vec::new(), |jobs| {
            jobs.waiting.remove(at);
        });
        Some((place, effects))
    }

    pub fn put_back(&mut self, session: SessionId, place: &Place) -> Vec<Effect> {
        if self.standing(&session).is_some() {
            return Vec::new();
        }
        let after = self.waiting.iter().rposition(|id| place.0.contains(id));
        let at = after.map_or(0, |at| at + 1);
        self.change(vec![Effect::SaveAsked(session.clone())], |jobs| {
            jobs.waiting.insert(at, session);
        })
    }

    pub fn pause(&mut self, session: &SessionId) -> Vec<Effect> {
        match self.running.iter_mut().find(|job| job.session == *session) {
            Some(job) if job.phase == Phase::Running => {
                job.phase = Phase::Pausing;
                vec![Effect::Send {
                    job: job.id,
                    stop: Stop::Pause,
                }]
            }
            _ => Vec::new(),
        }
    }

    pub fn cancel(&mut self, session: &SessionId) -> Vec<Effect> {
        let Some(job) = self.running.iter_mut().find(|job| job.session == *session) else {
            return Vec::new();
        };
        match job.phase {
            Phase::Running | Phase::Pausing => {
                job.phase = Phase::Cancelling { killed: false };
                vec![
                    Effect::MarkCancelled(session.clone()),
                    Effect::Send {
                        job: job.id,
                        stop: Stop::Cancel,
                    },
                ]
            }
            Phase::Cancelling { .. } => {
                let id = job.id;
                self.cancel_timed_out(id)
            }
        }
    }

    pub fn cancel_timed_out(&mut self, id: JobId) -> Vec<Effect> {
        match self.running.iter_mut().find(|job| job.id == id) {
            Some(job) if job.phase == (Phase::Cancelling { killed: false }) => {
                job.phase = Phase::Cancelling { killed: true };
                vec![Effect::Kill(id)]
            }
            _ => Vec::new(),
        }
    }

    pub fn hear(&mut self, id: JobId, event: &WorkerEvent) {
        let Some(job) = self.running.iter_mut().find(|job| job.id == id) else {
            return;
        };
        let ending = match event {
            WorkerEvent::Ready => {
                if job.stage == Stage::LoadingModels {
                    job.stage = Stage::Transcribing;
                }
                return;
            }
            WorkerEvent::Progress(_)
            | WorkerEvent::RegionHeard(_)
            | WorkerEvent::TurnsSettled(_) => return,
            WorkerEvent::Paused => Ending::Paused,
            WorkerEvent::Cancelled => Ending::Cancelled,
            WorkerEvent::Finished(summary) => Ending::Finished(*summary),
            WorkerEvent::Refused(reason) => Ending::Refused(reason.clone()),
        };
        job.ending.get_or_insert(ending);
    }

    fn outcome_without_code(job: &Job) -> Option<Outcome> {
        match &job.ending {
            Some(Ending::Finished(summary)) => Some(Outcome::Done(*summary)),
            Some(Ending::Refused(reason)) => {
                Some(Outcome::Failed(Failure::Refused(reason.clone())))
            }
            _ if matches!(job.phase, Phase::Cancelling { .. }) => Some(Outcome::Discarded),
            _ => None,
        }
    }

    /// The outcome a worker exit would give this job now, when it does not
    /// depend on the exit code. `None` means closing saves its progress.
    #[must_use]
    pub fn closing_outcome(&self, id: JobId) -> Option<Outcome> {
        Self::outcome_without_code(self.job(id)?)
    }

    fn outcome_for(job: &Job, code: Option<i32>) -> Outcome {
        match Self::outcome_without_code(job) {
            Some(outcome) => outcome,
            None => match job.ending {
                Some(Ending::Paused) => Outcome::Paused,
                _ => Outcome::Failed(Failure::Crashed { code }),
            },
        }
    }

    pub fn exited(&mut self, id: JobId, code: Option<i32>) -> Vec<Effect> {
        let Some(at) = self.running.iter().position(|job| job.id == id) else {
            return Vec::new();
        };
        let job = self.running[at].clone();
        let outcome = Self::outcome_for(&job, code);
        let end = Effect::SaveEnd {
            session: job.session,
            outcome,
        };
        self.change(vec![end], |jobs| {
            jobs.running.remove(at);
        })
    }

    pub fn exited_for_close(
        &mut self,
        id: JobId,
        code: Option<i32>,
    ) -> Option<(SessionId, Outcome)> {
        let at = self.running.iter().position(|job| job.id == id)?;
        let job = self.running.remove(at);
        let outcome = Self::outcome_for(&job, code);
        Some((job.session, outcome))
    }

    /// The only place where jobs start, the order is saved and sleep is set.
    fn change(&mut self, mut effects: Vec<Effect>, edit: impl FnOnce(&mut Self)) -> Vec<Effect> {
        let (order, awake) = (self.waiting.clone(), !self.running.is_empty());
        edit(self);
        let mut started = Vec::new();
        while !self.held && self.running.len() < self.limit.get() && !self.waiting.is_empty() {
            let session = self.waiting.remove(0);
            self.last_id += 1;
            let id = JobId(self.last_id);
            self.running.push(Job {
                id,
                session: session.clone(),
                phase: Phase::Running,
                stage: Stage::LoadingModels,
                ending: None,
            });
            started.push((id, session));
        }
        if self.waiting != order {
            effects.push(Effect::SaveOrder(self.waiting.clone()));
        }
        let busy = !self.running.is_empty();
        if !started.is_empty() {
            let mut sessions: Vec<SessionId> = effects
                .iter()
                .filter_map(|effect| match effect {
                    Effect::SaveAsked(session) | Effect::SaveEnd { session, .. } => {
                        Some(session.clone())
                    }
                    _ => None,
                })
                .collect();
            for (_, session) in &started {
                if !sessions.contains(session) {
                    sessions.push(session.clone());
                }
            }
            effects.push(Effect::Flush { sessions });
        }
        if busy != awake {
            effects.push(Effect::KeepAwake(busy));
        }
        let together = self.running.len();
        effects.extend(started.into_iter().map(|(job, session)| Effect::Spawn {
            job,
            session,
            together,
        }));
        effects
    }
}

#[cfg(kani)]
mod proofs {
    use super::*;

    #[kani::proof]
    fn threads_beside_stays_between_one_and_alone() {
        let alone_raw: u32 = kani::any();
        if (1..=64).contains(&alone_raw) {
            let Some(alone) = NonZeroU32::new(alone_raw) else {
                return;
            };
            let together: usize = kani::any();
            if together <= 64 {
                let result = threads_beside(alone, together);
                assert!(result.get() >= 1 && result.get() <= alone.get());
            }
        }
    }
}

#[cfg(test)]
#[path = "jobs_tests.rs"]
mod tests;
