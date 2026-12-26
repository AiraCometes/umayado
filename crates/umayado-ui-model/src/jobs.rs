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

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Ending {
    Paused,
    Cancelled,
    Finished(Summary),
    Refused(String),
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

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Outcome {
    Done(Summary),
    Paused,
    Failed(Failure),
    Discarded,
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

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Place {
    ahead: Vec<SessionId>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Hold {
    AfterReopen,
    AfterSaveFailed,
}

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
    hold: Option<Hold>,
    last_id: u64,
}

#[must_use]
pub fn threads_beside(threads_when_alone: NonZeroU32, together: usize) -> NonZeroU32 {
    let together = u32::try_from(together).unwrap_or(u32::MAX).max(1);
    NonZeroU32::new(threads_when_alone.get() / together).unwrap_or(NonZeroU32::MIN)
}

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
            hold: Some(Hold::AfterReopen),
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
        self.hold.is_some() && !self.waiting.is_empty()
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

    pub fn ask(&mut self, session: SessionId) -> Vec<Effect> {
        if self.standing(&session).is_some() {
            return Vec::new();
        }
        let first = if self.hold.is_some() {
            0
        } else {
            self.waiting.len()
        };
        self.hold = None;
        self.edit_then_start_ready(vec![Effect::SaveAsked(session.clone())], |jobs| {
            jobs.waiting.insert(first, session);
        })
    }

    pub fn release(&mut self) -> Vec<Effect> {
        self.hold = None;
        self.edit_then_start_ready(Vec::new(), |_| {})
    }

    /// The saves before these starts did not reach the disk. Nothing was
    /// spawned: the sessions wait again, first in the queue, and it is held.
    pub fn not_started(&mut self, ids: &[JobId]) -> Vec<Effect> {
        self.hold = Some(Hold::AfterSaveFailed);
        self.edit_then_start_ready(Vec::new(), |jobs| {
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
        self.edit_then_start_ready(Vec::new(), |jobs| jobs.limit = limit)
    }

    pub fn shift(&mut self, session: &SessionId, by: Shift) -> Vec<Effect> {
        self.edit_then_start_ready(Vec::new(), |jobs| {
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

    pub fn take_out(&mut self, session: &SessionId) -> Option<(Place, Vec<Effect>)> {
        let at = self.waiting.iter().position(|id| id == session)?;
        let place = Place {
            ahead: self.waiting[..at].to_vec(),
        };
        let effects = self.edit_then_start_ready(Vec::new(), |jobs| {
            jobs.waiting.remove(at);
        });
        Some((place, effects))
    }

    pub fn put_back(&mut self, session: SessionId, place: &Place) -> Vec<Effect> {
        if self.standing(&session).is_some() {
            return Vec::new();
        }
        let after = self.waiting.iter().rposition(|id| place.ahead.contains(id));
        let at = after.map_or(0, |at| at + 1);
        self.edit_then_start_ready(vec![Effect::SaveAsked(session.clone())], |jobs| {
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
        self.edit_then_start_ready(vec![end], |jobs| {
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

    fn edit_then_start_ready(
        &mut self,
        mut effects: Vec<Effect>,
        edit: impl FnOnce(&mut Self),
    ) -> Vec<Effect> {
        let (order, awake) = (self.waiting.clone(), !self.running.is_empty());
        edit(self);
        let mut started = Vec::new();
        while self.hold.is_none()
            && self.running.len() < self.limit.get()
            && !self.waiting.is_empty()
        {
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
