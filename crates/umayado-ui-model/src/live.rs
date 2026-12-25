//! What a running job shows and saves.

use umayado_core::SamplePos;

use crate::eta::{EtaEstimator, Progress, ProgressSnapshot};
use crate::jobs::Outcome;
use crate::projection::{Fact, Mode, TranscriptProjection};
use crate::protocol::WorkerEvent;
use crate::session::{Session, SessionStatus};

const REPLAY_BATCH_LIMIT: usize = 128;
const REPLAY_BATCH_DELAY_MS: u64 = 50;
const PROGRESS_SAVE_INTERVAL_MS: u64 = 10_000;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Change {
    pub rows: bool,
    pub relayout: bool,
    pub save: bool,
}

#[derive(Default)]
struct ReplayBatch {
    replaying: bool,
    pending: Vec<WorkerEvent>,
    since: Option<u64>,
}

impl ReplayBatch {
    fn accept(&mut self, event: WorkerEvent, now_ms: u64) -> Vec<WorkerEvent> {
        let mut ready = Vec::new();
        match event {
            WorkerEvent::Progress(progress) => {
                if progress.replayed {
                    self.replaying = true;
                } else if self.replaying {
                    self.replaying = false;
                    self.take_into(&mut ready);
                }
                if self.expired(now_ms) {
                    self.take_into(&mut ready);
                }
                ready.push(WorkerEvent::Progress(progress));
            }
            WorkerEvent::RegionHeard(_) | WorkerEvent::TurnsSettled(_) if self.replaying => {
                if self.since.is_none() {
                    self.since = Some(now_ms);
                }
                self.pending.push(event);
                if self.pending.len() >= REPLAY_BATCH_LIMIT || self.expired(now_ms) {
                    self.take_into(&mut ready);
                }
            }
            event => {
                self.replaying = false;
                self.take_into(&mut ready);
                ready.push(event);
            }
        }
        ready
    }

    fn drain(&mut self) -> Vec<WorkerEvent> {
        let mut ready = Vec::new();
        self.take_into(&mut ready);
        ready
    }

    fn flush_if_due(&mut self, now_ms: u64) -> Vec<WorkerEvent> {
        if self.expired(now_ms) {
            self.drain()
        } else {
            Vec::new()
        }
    }

    fn delay_until_due(&self, now_ms: u64) -> Option<u64> {
        self.since
            .map(|since| REPLAY_BATCH_DELAY_MS.saturating_sub(now_ms.saturating_sub(since)))
    }

    fn finish(&mut self) -> Vec<WorkerEvent> {
        self.replaying = false;
        self.drain()
    }

    fn take_into(&mut self, ready: &mut Vec<WorkerEvent>) {
        self.since = None;
        ready.append(&mut self.pending);
    }

    fn expired(&self, now_ms: u64) -> bool {
        self.since
            .is_some_and(|since| now_ms.saturating_sub(since) >= REPLAY_BATCH_DELAY_MS)
    }
}

/// The rows, progress and saves of one running session.
pub struct Live {
    transcript: TranscriptProjection,
    replay: ReplayBatch,
    eta: EtaEstimator,
    progress: ProgressSnapshot,
    reached: SamplePos,
    settled: SamplePos,
    length: Option<SamplePos>,
    saved_at_ms: u64,
    replay_expected: bool,
    replay_complete: bool,
    stopped_during_replay: bool,
}

pub fn progress_of(saved: &Session) -> ProgressSnapshot {
    let (reached, length) = saved_positions(saved);
    let mut eta = EtaEstimator::new();
    eta.update(
        0,
        Progress {
            decoded: reached,
            total: length,
            replayed: false,
        },
    )
}

fn saved_positions(saved: &Session) -> (SamplePos, Option<SamplePos>) {
    match &saved.status {
        SessionStatus::Interrupted { reached, .. } | SessionStatus::Failed { reached, .. } => {
            (*reached, saved.length)
        }
        SessionStatus::Done { length, .. } => (*length, saved.length.or(Some(*length))),
    }
}

impl Live {
    #[must_use]
    pub fn start(saved: &Session, now_ms: u64) -> Self {
        let mode = if saved.models.diarization.is_some() {
            Mode::Diarized
        } else {
            Mode::Plain
        };
        let (reached, settled, length) = match &saved.status {
            SessionStatus::Interrupted { reached, settled }
            | SessionStatus::Failed {
                reached, settled, ..
            } => (*reached, *settled, saved.length),
            SessionStatus::Done { length, .. } => {
                (*length, SamplePos::ZERO, saved.length.or(Some(*length)))
            }
        };
        let mut eta = EtaEstimator::new();
        let progress = eta.update(
            0,
            Progress {
                decoded: reached,
                total: length,
                replayed: false,
            },
        );
        let replay_expected = !matches!(saved.status, SessionStatus::Done { .. })
            && (reached > SamplePos::ZERO || settled > SamplePos::ZERO || length.is_some());
        Self {
            transcript: TranscriptProjection::new(mode),
            replay: ReplayBatch::default(),
            eta,
            progress,
            reached,
            settled,
            length,
            saved_at_ms: now_ms,
            replay_expected,
            replay_complete: false,
            stopped_during_replay: false,
        }
    }

    /// A session that was open before a resume expects the journal to replay.
    pub fn expect_replay(&mut self) {
        self.replay_expected = true;
    }

    #[must_use]
    pub fn replaying(&self) -> bool {
        self.replay.replaying || (self.replay_expected && !self.replay_complete)
    }

    #[must_use]
    pub fn transcript(&self) -> &TranscriptProjection {
        &self.transcript
    }

    #[must_use]
    pub fn progress(&self) -> ProgressSnapshot {
        self.progress
    }

    #[must_use]
    pub fn reached(&self) -> SamplePos {
        self.reached
    }

    #[must_use]
    pub fn settled(&self) -> SamplePos {
        self.settled
    }

    #[must_use]
    pub fn length(&self) -> Option<SamplePos> {
        self.length
    }

    pub fn mark_saved(&mut self, now_ms: u64) {
        self.saved_at_ms = now_ms;
    }

    pub fn pause(&mut self, now_ms: u64) {
        self.eta.on_paused(now_ms);
    }

    #[must_use]
    pub fn replay_delay(&self, now_ms: u64) -> Option<u64> {
        self.replay.delay_until_due(now_ms)
    }

    pub fn hear(&mut self, events: Vec<WorkerEvent>, now_ms: u64) -> Change {
        let was_replaying = self.replaying();
        let mut facts = Vec::new();
        let mut relayout = false;
        for event in events {
            match &event {
                WorkerEvent::Progress(progress) => {
                    self.reached = self.reached.max(progress.decoded);
                    if let Some(total) = progress.total {
                        self.length = Some(total);
                    }
                    self.progress = self.eta.update(now_ms, *progress);
                    if progress.replayed {
                        self.replay_expected = true;
                    } else {
                        self.replay_complete = true;
                    }
                }
                WorkerEvent::Finished(_) => {
                    self.replay_complete = true;
                }
                WorkerEvent::Paused | WorkerEvent::Cancelled | WorkerEvent::Refused(_) => {
                    if self.replaying() {
                        self.stopped_during_replay = true;
                    }
                }
                WorkerEvent::Ready | WorkerEvent::RegionHeard(_) | WorkerEvent::TurnsSettled(_) => {
                }
            }
            for ready in self.replay.accept(event, now_ms) {
                if let Some(fact) = ready.into_fact() {
                    relayout |= !matches!(&fact, Fact::RegionHeard(_));
                    facts.push(fact);
                }
            }
        }
        let handoff = was_replaying && !self.replaying();
        let rows = !facts.is_empty() || handoff;
        if !facts.is_empty() {
            self.transcript.ingest(facts);
            self.settled = self.settled.max(self.transcript.diar_watermark());
        }
        Change {
            rows,
            relayout: relayout || handoff,
            save: self.save_due(now_ms),
        }
    }

    pub fn drain(&mut self) -> Change {
        let ready = self.replay.drain();
        self.ingest_ready(ready)
    }

    pub fn finish(&mut self) -> Change {
        let ready = self.replay.finish();
        self.ingest_ready(ready)
    }

    pub fn flush_if_due(&mut self, now_ms: u64) -> Change {
        let ready = self.replay.flush_if_due(now_ms);
        let mut change = self.ingest_ready(ready);
        change.save = self.save_due(now_ms);
        change
    }

    fn ingest_ready(&mut self, ready: Vec<WorkerEvent>) -> Change {
        let mut facts = Vec::new();
        let mut relayout = false;
        for event in ready {
            if let Some(fact) = event.into_fact() {
                relayout |= !matches!(&fact, Fact::RegionHeard(_));
                facts.push(fact);
            }
        }
        let rows = !facts.is_empty();
        if rows {
            self.transcript.ingest(facts);
            self.settled = self.settled.max(self.transcript.diar_watermark());
        }
        Change {
            rows,
            relayout,
            save: false,
        }
    }

    fn save_due(&self, now_ms: u64) -> bool {
        now_ms.saturating_sub(self.saved_at_ms) >= PROGRESS_SAVE_INTERVAL_MS
    }

    #[must_use]
    pub fn status_after(&self, outcome: &Outcome) -> Option<SessionStatus> {
        match outcome {
            Outcome::Done(summary) => Some(SessionStatus::Done {
                lines: summary.lines,
                length: summary.length,
                skipped: summary.skipped,
            }),
            Outcome::Paused => Some(SessionStatus::Interrupted {
                reached: self.reached,
                settled: self.settled,
            }),
            Outcome::Failed(failure) => Some(SessionStatus::Failed {
                failure: failure.clone(),
                reached: self.reached,
                settled: self.settled,
            }),
            Outcome::Discarded => None,
        }
    }

    #[must_use]
    pub fn into_transcript(self) -> Option<TranscriptProjection> {
        if self.stopped_during_replay || self.replaying() {
            None
        } else {
            Some(self.transcript)
        }
    }
}

#[cfg(test)]
#[path = "live_tests.rs"]
mod tests;
