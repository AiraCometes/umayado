use std::time::Instant;

use umayado_ui_model::jobs::{
    Effect, Failure, Job, JobId, Outcome, Place, Shift, Standing, threads_beside,
};
use umayado_ui_model::live::{Change, Live};
use umayado_ui_model::projection::{Mode, RowKey, TranscriptProjection};
use umayado_ui_model::protocol::{JobPath, WorkerEvent};
use umayado_ui_model::session::{Session, SessionId, SessionStatus};
use umayado_ui_model::setup::job_spec;
use umayado_ui_model::shelf::{SessionState, Work, work_line};

use super::*;

impl UiState {
    pub(crate) fn free_output_for(&self, wanted: &Path, redo: Option<&SessionId>) -> PathBuf {
        let folder = wanted
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .map_or_else(|| PathBuf::from("."), Path::to_path_buf);
        let files: HashSet<String> = std::fs::read_dir(&folder)
            .map(|entries| {
                entries
                    .filter_map(Result::ok)
                    .filter_map(|entry| entry.file_name().into_string().ok())
                    .map(|name| name.to_lowercase())
                    .collect()
            })
            .unwrap_or_default();
        let compare_key = |path: &Path| path.to_string_lossy().replace('\\', "/").to_lowercase();
        let resolved_folder: std::cell::OnceCell<Option<PathBuf>> = std::cell::OnceCell::new();
        free_output_name(wanted, |candidate| {
            let Some(name) = candidate.file_name().and_then(|name| name.to_str()) else {
                return true;
            };
            let name_key = name.to_lowercase();
            if files.contains(&name_key) {
                return true;
            }
            self.sessions.sessions().iter().any(|stored| {
                if Some(&stored.id) == redo
                    || matches!(stored.session.status, SessionStatus::Done { .. })
                {
                    return false;
                }
                let stored_path = Path::new(&stored.session.output);
                let Some(stored_name) = stored_path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .map(str::to_lowercase)
                else {
                    return compare_key(candidate) == compare_key(stored_path);
                };
                if stored_name != name_key {
                    return false;
                }
                if let Some(candidate_folder) = resolved_folder
                    .get_or_init(|| std::fs::canonicalize(&folder).ok())
                    .as_ref()
                    && let Some(stored_folder) = stored_path
                        .parent()
                        .filter(|parent| !parent.as_os_str().is_empty())
                        .and_then(|parent| std::fs::canonicalize(parent).ok())
                {
                    return *candidate_folder == stored_folder;
                }
                compare_key(candidate) == compare_key(stored_path)
            })
        })
    }

    pub(crate) fn saved_session(&self, id: &SessionId) -> Option<&Session> {
        self.sessions
            .sessions()
            .iter()
            .find(|stored| &stored.id == id)
            .map(|stored| &stored.session)
    }

    pub(crate) fn forget_kept_place(&mut self) {
        if let Some(id) = self.open_session_id().cloned() {
            self.replay_place.remove(&id);
        }
        self.pending_scroll = None;
        self.pending_scroll_delay = 0;
    }

    pub(crate) fn remember_running_place(&mut self, id: &SessionId) {
        if !self.session_running(id) {
            return;
        }
        let old = self.replay_place.get(id).copied();
        let selected = self
            .selected
            .or_else(|| old.and_then(|place| place.selected));
        let scroll = self
            .current_scroll_place()
            .or_else(|| old.and_then(|place| place.scroll));
        if selected.is_some() || scroll.is_some() {
            self.replay_place
                .insert(id.clone(), ReadingPlace { selected, scroll });
        }
    }

    /// Applies each part of the kept place once, when its row has arrived.
    pub(crate) fn restore_running_place_ready(&mut self, id: &SessionId) {
        if self.open_session_id() != Some(id) || self.read_rows_shown(id) {
            return;
        }
        let Some(mut place) = self.replay_place.remove(id) else {
            return;
        };
        let (selected, scroll) = {
            let rows = self.transcript().rows();
            let has_row = |row: &RowKey| rows.iter().any(|candidate| candidate.id == *row);
            (
                place.selected.take_if(|row| has_row(row)),
                place.scroll.take_if(|scroll| match scroll {
                    PendingScroll::Top(row) | PendingScroll::Reveal(row) => has_row(row),
                }),
            )
        };
        if place.selected.is_some() || place.scroll.is_some() {
            self.replay_place.insert(id.clone(), place);
        }
        if self.selected.is_none() && selected.is_some() {
            self.selected = selected;
            self.refresh_shown();
        }
        if self.pending_scroll.is_none() && scroll.is_some() {
            self.pending_scroll = scroll;
            self.pending_scroll_delay = 1;
        }
    }

    pub(crate) fn session_state(&self, id: &SessionId) -> SessionState {
        match self.jobs.standing(id) {
            Some(Standing::Running(_)) => SessionState::Running,
            Some(Standing::Waiting { .. }) => SessionState::Waiting,
            None => match self.saved_session(id).map(|session| &session.status) {
                Some(SessionStatus::Interrupted { .. }) => SessionState::Paused,
                Some(SessionStatus::Failed { .. }) => SessionState::Failed,
                _ => SessionState::Done,
            },
        }
    }

    pub(crate) fn session_running(&self, id: &SessionId) -> bool {
        matches!(self.jobs.standing(id), Some(Standing::Running(_)))
    }

    pub(crate) fn view_job(&self) -> Option<&Job> {
        let id = self.open_session_id()?;
        match self.jobs.standing(id) {
            Some(Standing::Running(job)) => Some(job),
            _ => None,
        }
    }

    pub(crate) fn view_waiting_place(&self) -> Option<usize> {
        let id = self.open_session_id()?;
        match self.jobs.standing(id) {
            Some(Standing::Waiting { ahead }) => Some(ahead + 1),
            _ => None,
        }
    }

    pub(crate) fn progress_for(&self, id: &SessionId) -> ProgressSnapshot {
        if let Some(live) = self.live.get(id) {
            return live.progress();
        }
        self.saved_session(id)
            .map_or_else(ProgressSnapshot::default, progress_of)
    }

    pub(crate) fn session_percent(&self, id: &SessionId) -> u8 {
        self.progress_for(id)
            .fraction_permille
            .map_or(0, |permille| u8::try_from(permille / 10).unwrap_or(100))
            .min(100)
    }

    pub(crate) fn work_items(&self) -> Vec<Work> {
        let running = self.jobs.running().iter().map(|job| Work::Running {
            id: job.session.clone(),
            percent: self.session_percent(&job.session),
        });
        let waiting = self
            .jobs
            .waiting()
            .iter()
            .cloned()
            .map(|id| Work::Waiting { id });
        running.chain(waiting).collect()
    }

    pub(crate) fn work_line(&self) -> Option<String> {
        work_line(&self.work_items())
    }

    pub(crate) fn work_key_ids(&self) -> Vec<(bool, SessionId)> {
        self.jobs
            .running()
            .iter()
            .map(|job| (true, job.session.clone()))
            .chain(self.jobs.waiting().iter().map(|id| (false, id.clone())))
            .collect()
    }

    pub(super) fn apply_effects(&mut self, effects: Vec<Effect>) {
        let mut index = 0;
        while index < effects.len() {
            let effect = effects[index].clone();
            index += 1;
            match effect {
                Effect::SaveAsked(session) => {
                    self.sessions.enqueue(session, SessionEdit::Asked);
                    self.bump_shelf();
                    self.sync_shelf_focus();
                }
                Effect::MarkCancelled(session) => {
                    self.sessions.mark_cancelled(&session);
                }
                Effect::SaveEnd { session, outcome } => {
                    self.finish_job(&session, outcome);
                }
                Effect::SaveOrder(order) => {
                    self.sessions.save_queue(&order);
                }
                Effect::Flush { sessions } => {
                    if self.sessions.flush_before_start(&sessions).is_err() {
                        let ids: Vec<JobId> = effects[index..]
                            .iter()
                            .filter_map(|effect| match effect {
                                Effect::Spawn { job, .. } => Some(*job),
                                _ => None,
                            })
                            .collect();
                        let follow = self.jobs.not_started(&ids);
                        self.queue_stopped_notice = true;
                        self.bump_shelf();
                        self.sync_shelf_focus();
                        self.apply_effects(follow);
                        return;
                    }
                    self.queue_stopped_notice = false;
                }
                Effect::KeepAwake(on) => {
                    if on {
                        if self.sleep_guard.is_none() {
                            self.sleep_guard =
                                KeepAwakeGuard::system("umayado 文字起こし処理中").ok();
                        }
                    } else {
                        self.sleep_guard = None;
                    }
                }
                Effect::Spawn {
                    job,
                    session,
                    together,
                } => {
                    if let Err(error) = self.spawn_job(job, session, together) {
                        let ids: Vec<JobId> = effects[index.saturating_sub(1)..]
                            .iter()
                            .filter_map(|effect| match effect {
                                Effect::Spawn { job, .. } => Some(*job),
                                _ => None,
                            })
                            .collect();
                        let follow = self.jobs.not_started(&ids);
                        self.transient_error = Some(error);
                        self.queue_stopped_notice = true;
                        self.bump_shelf();
                        self.sync_shelf_focus();
                        self.apply_effects(follow);
                        return;
                    }
                }
                Effect::Send { job, stop } => {
                    self.host.send(job, stop);
                }
                Effect::Kill(job) => {
                    self.host.kill(job);
                }
            }
        }
    }

    fn spawn_job(&mut self, job: JobId, session: SessionId, together: usize) -> Result<(), String> {
        let saved = self
            .saved_session(&session)
            .cloned()
            .ok_or_else(|| "セッションが見つかりません。".to_owned())?;
        let journal_path = self
            .sessions
            .journal_path(&session)
            .ok_or_else(|| "セッションの保存先を開けません。".to_owned())?;
        let journal = JobPath::try_from(journal_path)
            .map_err(|_| "セッションの保存先のパスを使えません。".to_owned())?;
        let workers = umayado::app::worker_threads();
        let saved = if self.sessions.journal_exists(&session) {
            saved
        } else {
            let chosen = threads_beside(workers, together);
            if saved.threads == Some(chosen) {
                saved
            } else {
                self.sessions
                    .update_now(&session, |session| session.threads = Some(chosen))?
            }
        };
        let spec = job_spec(&saved, journal, workers);
        let mode = if spec.models.diarization.is_some() {
            Mode::Diarized
        } else {
            Mode::Plain
        };
        let now_ms = self.clock_ms();
        let view_matches = self.open_session_id() == Some(&session);
        let mut live = Live::start(&saved, now_ms);
        if view_matches && self.transcript().rows().is_empty() {
            self.live.insert(session.clone(), live);
            self.read = TranscriptProjection::new(mode);
            self.rows_version = self.rows_version.wrapping_add(1);
            self.selected = None;
            self.visible = 0..0;
            self.filter_menu_open = false;
            self.refresh_shown();
        } else {
            if view_matches {
                live.expect_replay();
            }
            self.live.insert(session.clone(), live);
        }
        let sink = self.worker_sink();
        self.host.spawn(job, spec, sink);
        self.bump_shelf();
        Ok(())
    }

    fn finish_job(&mut self, session: &SessionId, outcome: Outcome) {
        let now = Instant::now();
        let view_matches = self.open_session_id() == Some(session);
        let mut saved_outcome = outcome;
        if matches!(saved_outcome, Outcome::Discarded) {
            match self.sessions.delete(session) {
                Ok(()) => {
                    self.live.remove(session);
                    self.replay_place.remove(session);
                    if view_matches {
                        self.view = if self.sessions.sessions().is_empty() {
                            InView::Setup {
                                draft: Draft::new(),
                                back: None,
                            }
                        } else {
                            InView::Nothing
                        };
                        self.recording_missing = false;
                        self.session_notice = None;
                        self.selected = None;
                        self.reset_transcript(Mode::Plain);
                    }
                    self.drop_stale_undo_note();
                    self.bump_shelf();
                    self.sync_shelf_focus();
                    return;
                }
                Err(reason) => {
                    self.sessions.clear_cancelled(session);
                    saved_outcome = Outcome::Failed(Failure::Refused(reason));
                }
            }
        } else {
            self.sessions.clear_cancelled(session);
        }
        self.save_final(session, &saved_outcome, now, view_matches);
        self.hand_off_live(session, &saved_outcome);
        if view_matches && matches!(saved_outcome, Outcome::Failed(_)) {
            self.failure_hidden = false;
            self.filter_menu_open = false;
        }
        self.bump_shelf();
        self.sync_shelf_focus();
    }

    pub(crate) fn save_final(
        &mut self,
        session: &SessionId,
        outcome: &Outcome,
        now: Instant,
        view_matches: bool,
    ) {
        let now_ms_value = self.instant_ms(now);
        let unseen = match outcome {
            Outcome::Done(_) => Some(!view_matches),
            _ => None,
        };
        let Some(live) = self.live.get_mut(session) else {
            return;
        };
        let Some(status) = live.status_after(outcome) else {
            return;
        };
        let length = match outcome {
            Outcome::Done(summary) => Some(summary.length),
            _ => live.length(),
        };
        live.mark_saved(now_ms_value);
        self.sessions.enqueue(
            session.clone(),
            SessionEdit::Final {
                status,
                length,
                edited: now_ms(),
                unseen,
            },
        );
    }

    fn hand_off_live(&mut self, session_id: &SessionId, outcome: &Outcome) {
        let Some(live) = self.live.remove(session_id) else {
            self.replay_place.remove(session_id);
            return;
        };
        let kept = !matches!(outcome, Outcome::Discarded);
        if self.open_session_id() != Some(session_id) || !kept {
            self.replay_place.remove(session_id);
            return;
        }
        let live_rows: HashSet<RowKey> =
            live.transcript().rows().iter().map(|row| row.id).collect();
        let rows_before = live.transcript().clone();
        let place = self.replay_place.remove(session_id);
        match live.into_transcript() {
            Some(projection) => {
                self.read = projection;
                if let Some(place) = place {
                    let rows = self.read.rows();
                    let has_row = |row: &RowKey| rows.iter().any(|candidate| candidate.id == *row);
                    let selected = self
                        .selected
                        .filter(|row| has_row(row))
                        .or_else(|| place.selected.filter(|row| has_row(row)));
                    self.selected = selected;
                    self.pending_scroll = None;
                    self.pending_scroll_delay = 0;
                    self.rows_version = self.rows_version.wrapping_add(1);
                    self.visible = 0..0;
                    self.refresh_shown();
                } else {
                    self.rows_version = self.rows_version.wrapping_add(1);
                    self.refresh_shown();
                }
            }
            None => {
                self.read = rows_before;
                if let Some(place) = place {
                    self.replay_place.insert(session_id.clone(), place);
                }
                self.restore_after_worker_exit_for(session_id, &live_rows);
            }
        }
    }

    fn restore_after_worker_exit_for(
        &mut self,
        session_id: &SessionId,
        live_rows: &HashSet<RowKey>,
    ) {
        if self.open_session_id() != Some(session_id) {
            self.replay_place.remove(session_id);
            return;
        }
        let kept = self.replay_place.remove(session_id);
        let session = self.saved_session(session_id).cloned();
        let saved_place = session.as_ref().and_then(ReadingPlace::from_saved);
        let place = ReadingPlace {
            selected: kept
                .and_then(|place| place.selected)
                .or_else(|| saved_place.and_then(|place| place.selected)),
            scroll: kept
                .and_then(|place| place.scroll)
                .or_else(|| self.current_scroll_place())
                .or_else(|| saved_place.and_then(|place| place.scroll)),
        };
        let Some(session) = session else {
            return;
        };
        let loaded = self.load_transcript(session_id, &session);
        let rows_missing = loaded
            .projection
            .rows()
            .iter()
            .any(|row| !live_rows.contains(&row.id));
        let has_row = |row: &RowKey| {
            loaded
                .projection
                .rows()
                .iter()
                .any(|candidate| candidate.id == *row)
        };
        let selected = self
            .selected
            .filter(|row| has_row(row))
            .or_else(|| place.selected.filter(|row| has_row(row)));
        let scroll = if rows_missing {
            match place.scroll {
                Some(PendingScroll::Top(row)) if has_row(&row) => Some(PendingScroll::Top(row)),
                Some(PendingScroll::Reveal(row)) if has_row(&row) => {
                    Some(PendingScroll::Reveal(row))
                }
                Some(PendingScroll::Top(_)) | Some(PendingScroll::Reveal(_)) => {
                    selected.map(PendingScroll::Reveal)
                }
                None => None,
            }
        } else {
            None
        };
        self.read = loaded.projection;
        self.session_notice = loaded.notice;
        self.rows_version = self.rows_version.wrapping_add(1);
        self.visible = 0..0;
        self.selected = selected;
        self.pending_scroll = scroll;
        self.pending_scroll_delay = u8::from(self.pending_scroll.is_some());
        self.refresh_shown();
    }

    fn flush_live_replay_for(&mut self, session_id: &SessionId, finish: bool) {
        let change = match self.live.get_mut(session_id) {
            Some(live) if finish => live.finish(),
            Some(live) => live.drain(),
            None => Change::default(),
        };
        self.apply_live_change(session_id, change);
    }

    fn take_worker_messages(&self) -> Vec<(JobId, FromWorker)> {
        let mut queued = match self.worker_messages.lock() {
            Ok(queued) => queued,
            Err(poisoned) => poisoned.into_inner(),
        };
        std::mem::take(&mut *queued)
    }

    pub(crate) fn drain_worker_messages(&mut self) {
        let messages = self.take_worker_messages();
        let mut index = 0;
        while index < messages.len() {
            let (job, message) = messages[index].clone();
            match message {
                FromWorker::Event(event) => {
                    let mut events = vec![event];
                    let mut next = index + 1;
                    while let Some((other_job, FromWorker::Event(next_event))) = messages.get(next)
                    {
                        if *other_job != job {
                            break;
                        }
                        events.push(next_event.clone());
                        next += 1;
                    }
                    index = next;
                    self.handle_worker_events(job, events);
                }
                FromWorker::Exited { code } => {
                    index += 1;
                    self.handle_worker_exit(job, code);
                }
                FromWorker::CancelTimedOut => {
                    index += 1;
                    self.handle_worker_cancel_timeout(job);
                }
            }
        }
        self.flush_replay_if_due(Instant::now());
    }

    pub(crate) fn drain_worker_messages_for_close(&mut self) -> Vec<(SessionId, Outcome)> {
        let messages = self.take_worker_messages();
        let mut exited = Vec::new();
        let mut index = 0;
        while index < messages.len() {
            let (job, message) = messages[index].clone();
            match message {
                FromWorker::Event(event) => {
                    let mut events = vec![event];
                    let mut next = index + 1;
                    while let Some((other_job, FromWorker::Event(next_event))) = messages.get(next)
                    {
                        if *other_job != job {
                            break;
                        }
                        events.push(next_event.clone());
                        next += 1;
                    }
                    index = next;
                    self.handle_worker_events(job, events);
                }
                FromWorker::Exited { code } => {
                    index += 1;
                    if let Some(session) = self.jobs.job(job).map(|job| job.session.clone()) {
                        self.flush_live_replay_for(&session, true);
                    }
                    if let Some((session, outcome)) = self.jobs.exited_for_close(job, code) {
                        exited.push((session, outcome));
                    }
                }
                FromWorker::CancelTimedOut => {
                    index += 1;
                    self.handle_worker_cancel_timeout(job);
                }
            }
        }
        exited
    }

    #[cfg(test)]
    pub(crate) fn worker_event(&mut self, job: JobId, event: WorkerEvent) {
        self.handle_worker_events(job, vec![event]);
    }

    #[cfg(test)]
    pub(crate) fn worker_exited(&mut self, job: JobId, code: Option<i32>) {
        self.handle_worker_exit(job, code);
    }

    #[cfg(test)]
    pub(crate) fn cancel_timed_out(&mut self, job: JobId) {
        self.handle_worker_cancel_timeout(job);
    }

    fn handle_worker_events(&mut self, job: JobId, events: Vec<WorkerEvent>) {
        if events.is_empty() {
            return;
        }
        let Some(session_id) = self.jobs.job(job).map(|job| job.session.clone()) else {
            return;
        };
        let now = Instant::now();
        let now_ms = self.instant_ms(now);
        let change = match self.live.get_mut(&session_id) {
            Some(live) => live.hear(events.clone(), now_ms),
            None => Change::default(),
        };
        self.apply_live_change(&session_id, change);
        let stage_before = self.jobs.job(job).map(|job| job.stage);
        for event in events {
            self.jobs.hear(job, &event);
        }
        let stage_after = self.jobs.job(job).map(|job| job.stage);
        if stage_before != stage_after || change.save {
            self.save_progress_now(&session_id, now);
        }
    }

    fn handle_worker_exit(&mut self, job: JobId, code: Option<i32>) {
        let Some(session_id) = self.jobs.job(job).map(|job| job.session.clone()) else {
            return;
        };
        self.flush_live_replay_for(&session_id, true);
        let effects = self.jobs.exited(job, code);
        self.apply_effects(effects);
        self.host.forget(job);
    }

    fn handle_worker_cancel_timeout(&mut self, job: JobId) {
        if self.jobs.job(job).is_none() {
            return;
        }
        let effects = self.jobs.cancel_timed_out(job);
        self.apply_effects(effects);
    }

    pub(crate) fn pause_session(&mut self, id: &SessionId) {
        if !matches!(self.jobs.standing(id), Some(Standing::Running(_))) {
            return;
        }
        let now = Instant::now();
        let now_ms = self.clock_ms();
        self.flush_live_replay_for(id, false);
        if let Some(live) = self.live.get_mut(id) {
            live.pause(now_ms);
        }
        let effects = self.jobs.pause(id);
        if effects.is_empty() {
            return;
        }
        self.apply_effects(effects);
        self.save_progress_now(id, now);
    }

    pub(crate) fn pause_view(&mut self) {
        if let Some(id) = self.open_session_id().cloned() {
            self.pause_session(&id);
        }
    }

    pub(crate) fn cancel_session(&mut self, id: &SessionId) {
        if !matches!(self.jobs.standing(id), Some(Standing::Running(_))) {
            return;
        }
        self.flush_live_replay_for(id, false);
        let effects = self.jobs.cancel(id);
        if effects.is_empty() {
            return;
        }
        self.apply_effects(effects);
    }

    pub(crate) fn cancel_view(&mut self) {
        if let Some(id) = self.open_session_id().cloned() {
            self.cancel_session(&id);
        }
    }

    pub(crate) fn ask_session(&mut self, id: &SessionId) {
        if self.jobs.standing(id).is_some() {
            return;
        }
        let Some(session) = self.saved_session(id).cloned() else {
            return;
        };
        let missing = if self.open_session_id() == Some(id) {
            self.recording_missing
        } else {
            self.missing_for(id, &session.recording)
        };
        if missing {
            if self.open_session_id() == Some(id) {
                self.transient_error = Some("録音が見つかりません（移動か削除）。".to_owned());
            }
            return;
        }
        self.failure_hidden = false;
        let effects = self.jobs.ask(id.clone());
        self.apply_effects(effects);
    }

    pub(crate) fn resume_session(&mut self, id: &SessionId) {
        self.ask_session(id);
    }

    pub(crate) fn resume_view(&mut self) {
        if let Some(id) = self.open_session_id().cloned() {
            if self.recording_missing {
                self.transient_error = Some("録音が見つかりません（移動か削除）。".to_owned());
                return;
            }
            self.ask_session(&id);
        }
    }

    pub(crate) fn release_queue(&mut self) {
        let effects = self.jobs.release();
        self.apply_effects(effects);
    }

    pub(crate) fn setup_again(&mut self) {
        let Some(id) = self.open_session_id().cloned() else {
            return;
        };
        let Some(session) = self.saved_session(&id).cloned() else {
            return;
        };
        if !matches!(session.status, SessionStatus::Failed { .. }) {
            return;
        }
        let Some(journal_path) = self.sessions.journal_path(&id) else {
            self.transient_error = Some("セッションの保存先を開けません。".to_owned());
            return;
        };
        let Ok(journal) = JobPath::try_from(journal_path) else {
            self.transient_error = Some("セッションの保存先のパスを使えません。".to_owned());
            return;
        };
        let spec = job_spec(&session, journal, umayado::app::worker_threads());
        let redo = if self.sessions.journal_exists(&id) {
            None
        } else {
            Some(id.clone())
        };
        self.leave_open_session(Some(PathBuf::from(&session.recording)));
        let mut draft = Draft::from_job(&spec, redo.clone());
        if let Some(output) = draft.output().map(|output| output.as_path().to_path_buf()) {
            let free = self.free_output_for(&output, redo.as_ref());
            if free != output {
                draft.set_output(free);
            }
        }
        self.view = InView::Setup {
            draft,
            back: Some(id),
        };
        self.output_name_error = None;
        self.sync_setup_panel(true);
        self.bump_shelf();
        self.sync_shelf_focus();
    }

    pub(crate) fn take_out_waiting(&mut self, id: &SessionId) -> bool {
        let Some((place, effects)) = self.jobs.take_out(id) else {
            return false;
        };
        self.apply_effects(effects);
        self.bump_shelf();
        self.sync_shelf_focus();
        self.set_take_out_note(id, place);
        true
    }

    pub(crate) fn put_back_waiting(&mut self, id: SessionId, place: &Place) {
        let effects = self.jobs.put_back(id, place);
        self.apply_effects(effects);
        self.bump_shelf();
        self.sync_shelf_focus();
    }

    pub(crate) fn move_waiting(&mut self, id: &SessionId, by: Shift, tx: &mut Tx) {
        if !matches!(self.jobs.standing(id), Some(Standing::Waiting { .. })) {
            return;
        }
        let effects = self.jobs.shift(id, by);
        self.apply_effects(effects);
        self.bump_shelf();
        self.focus_session = Some(id.clone());
        self.list_focus_active = true;
        self.sync_shelf_focus();
        let waiting = self.jobs.waiting();
        let at = waiting.iter().position(|other| other == id);
        let (first, last) = at.map_or((true, true), |at| (at == 0, at + 1 == waiting.len()));
        let key = match by {
            Shift::Up if first => sidebar::work_down_key(id),
            Shift::Down if last => sidebar::work_up_key(id),
            Shift::Up => sidebar::work_up_key(id),
            Shift::Down => sidebar::work_down_key(id),
        };
        self.pending_focus = Some(key.clone());
        self.pending_focus_delay = 0;
        tx.focus(key, true);
    }

    pub(crate) fn queue_start_button(&self) -> bool {
        self.jobs.is_held()
    }

    pub(crate) fn view_failure(&self) -> Option<&Failure> {
        match &self.view {
            InView::Session(id) => match self.saved_session(id).map(|session| &session.status) {
                Some(SessionStatus::Failed { failure, .. }) => Some(failure),
                _ => None,
            },
            InView::Setup { draft, .. } => {
                let id = draft.redo()?;
                match self.saved_session(id).map(|session| &session.status) {
                    Some(SessionStatus::Failed { failure, .. }) => Some(failure),
                    _ => None,
                }
            }
            InView::Nothing => None,
        }
    }

    pub(crate) fn start_job(&mut self) {
        if !self.sessions.usable() {
            return;
        }
        let Some(input) = self.setup_input().cloned() else {
            return;
        };
        let Some(output) = self.setup_output().cloned() else {
            return;
        };
        let Some((models, model_ids)) = self.ready_selection() else {
            return;
        };
        let recording = input.as_path().to_string_lossy().into_owned();
        let redo = self.view.draft().and_then(|draft| draft.redo().cloned());
        let reuse = redo.filter(|id| self.is_reusable_failed(id));
        let output = self.free_output_for(output.as_path(), reuse.as_ref());
        if self
            .setup_output()
            .is_some_and(|shown| shown.as_path() != output.as_path())
        {
            if let Some(draft) = self.view.draft_mut() {
                draft.set_output(output.clone());
            }
            self.set_output_name(display_file_name(&output));
        }
        let output_text = output.to_string_lossy().into_owned();
        let name = free_session_name(&name_from_recording(&recording), |name| {
            self.sessions
                .sessions()
                .iter()
                .any(|stored| Some(&stored.id) != reuse.as_ref() && stored.session.name == name)
        });
        let (id, saved) = match reuse {
            Some(id) => {
                let update = self.sessions.update_now(&id, |session| {
                    session.name = name.clone();
                    session.recording = recording.clone();
                    session.output = output_text.clone();
                    session.models = models.clone();
                    session.model_ids = model_ids.clone();
                    session.length = None;
                    session.unseen = false;
                    session.status = SessionStatus::Interrupted {
                        reached: SamplePos::ZERO,
                        settled: SamplePos::ZERO,
                    };
                    session.last_viewed_row = None;
                    session.last_top_row = None;
                    session.archived = false;
                });
                match update {
                    Ok(updated) => (id, updated),
                    Err(error) => {
                        self.transient_error = Some(error);
                        return;
                    }
                }
            }
            None => {
                self.recording_missing = false;
                self.session_notice = None;
                let mut session = Session::new(
                    recording,
                    output_text,
                    models,
                    model_ids,
                    self.sessions.default_label(),
                    now_ms(),
                );
                session.name = name;
                let id = match self.sessions.create(session.clone()) {
                    Ok(id) => id,
                    Err(error) => {
                        self.transient_error = Some(error);
                        return;
                    }
                };
                (id, session)
            }
        };
        let Some(journal_path) = self.sessions.journal_path(&id) else {
            self.transient_error = Some("セッションの保存先を開けません。".to_owned());
            return;
        };
        if JobPath::try_from(journal_path).is_err() {
            self.transient_error = Some("セッションの保存先のパスを使えません。".to_owned());
            return;
        }
        let mode = if saved.models.diarization.is_some() {
            Mode::Diarized
        } else {
            Mode::Plain
        };
        self.transient_error = None;
        self.failure_hidden = false;
        self.view = InView::Session(id.clone());
        self.session_notice = None;
        self.recording_missing = false;
        self.set_listening_path(Some(PathBuf::from(&saved.recording)));
        self.focus_session = Some(id.clone());
        self.pending_scroll = None;
        self.selected = None;
        self.visible = 0..0;
        self.speaker_filter.clear();
        self.filter_menu_open = false;
        self.read = TranscriptProjection::new(mode);
        self.rows_version = self.rows_version.wrapping_add(1);
        self.refresh_shown();
        self.bump_shelf();
        self.sync_shelf_focus();
        let effects = self.jobs.ask(id);
        self.apply_effects(effects);
    }
}
