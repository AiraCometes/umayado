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

enum WorkerBatch {
    Events(Vec<WorkerEvent>),
    Exited { code: Option<i32> },
    CancelTimedOut,
}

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

    pub(super) fn number_output(&self, draft: &mut Draft, redo: Option<&SessionId>) {
        if let Some(output) = draft.output() {
            let free = self.free_output_for(output.as_path(), redo);
            draft.set_output(free);
        }
    }

    pub(crate) fn saved_session(&self, id: &SessionId) -> Option<&Session> {
        self.sessions
            .sessions()
            .iter()
            .find(|stored| &stored.id == id)
            .map(|stored| &stored.session)
    }

    pub(crate) fn cancel_pending_scroll(&mut self) {
        self.pending_scroll = None;
        self.pending_scroll_delay = 0;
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
        let workers = umayado_core::worker_threads();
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
        let now_ms = self.clock_ms();
        let rows = if self.open_session_id() == Some(&session) {
            self.transcript().clone()
        } else {
            self.load_transcript(&session, &saved).projection
        };
        let live = Live::start(&saved, rows, now_ms);
        self.live.insert(session.clone(), live);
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
        let completed = self.hand_off_live(session, &saved_outcome);
        if matches!(saved_outcome, Outcome::Done(_)) {
            self.export_finished_txt(session, completed, view_matches);
        }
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

    fn export_finished_txt(
        &mut self,
        session: &SessionId,
        completed: Option<TranscriptProjection>,
        view_matches: bool,
    ) {
        let _ = self.sessions.flush();
        let open_matches = view_matches && self.open_session_id() == Some(session);
        let projection = match completed {
            Some(projection) => projection,
            None => match self.saved_session(session).cloned() {
                Some(saved) => self.load_transcript(session, &saved).projection,
                None => return,
            },
        };
        let history = if open_matches {
            if self.edits_quarantine_pending {
                let _ = self
                    .sessions
                    .update_now(session, |session| session.txt_stale = true);
                return;
            }
            self.edits.clone()
        } else {
            match self.sessions.load_edits(session) {
                Ok(loaded) if loaded.status == umayado_sessions::EditsStatus::Clean => {
                    loaded.history
                }
                Ok(_) | Err(_) => {
                    let _ = self
                        .sessions
                        .update_now(session, |session| session.txt_stale = true);
                    return;
                }
            }
        };
        let rendered = EditedTranscript::build(&projection, &history).render_txt();
        match self.sessions.export_txt(
            session,
            None,
            &rendered,
            None,
            false,
            ExportPolicy::ProtectExternal,
        ) {
            Ok(ExportOutcome::Written { .. }) => {}
            Ok(ExportOutcome::Conflict { .. }) => {
                if let Err(error) = self
                    .sessions
                    .update_now(session, |session| session.txt_stale = true)
                    && open_matches
                {
                    self.transient_error = Some(error);
                }
                if open_matches {
                    self.transient_error = Some(
                        "出力先の TXT ファイルが外部で変更されているため、上書きを中止しました。「TXTに書き出す」から確認してください。"
                            .to_owned(),
                    );
                }
            }
            Err(error) => {
                let _ = self
                    .sessions
                    .update_now(session, |session| session.txt_stale = true);
                if open_matches {
                    self.transient_error = Some(error);
                }
            }
        }
    }

    fn hand_off_live(
        &mut self,
        session_id: &SessionId,
        outcome: &Outcome,
    ) -> Option<TranscriptProjection> {
        let live = self.live.remove(session_id)?;
        let kept = !matches!(outcome, Outcome::Discarded);
        let shown = live.transcript().clone();
        if self.open_session_id() != Some(session_id) || !kept {
            return kept.then_some(shown);
        }
        let heard: HashSet<RowKey> = live
            .heard_transcript()
            .rows()
            .iter()
            .map(|row| row.id)
            .collect();
        match live.into_transcript() {
            Some(projection) => self.read = projection,
            None => {
                self.read = shown;
                self.restore_place_after_replay_stop(session_id, &heard);
            }
        }
        self.rows_version = self.rows_version.wrapping_add(1);
        self.refresh_shown();
        Some(self.read.clone())
    }

    fn restore_place_after_replay_stop(&mut self, session_id: &SessionId, heard: &HashSet<RowKey>) {
        let saved_selected = self
            .saved_session(session_id)
            .and_then(|session| session.last_viewed_row)
            .map(RowId::Recognised);
        let saved_scroll = self.saved_session(session_id).and_then(|session| {
            session
                .last_top_row
                .map(RowId::Recognised)
                .map(PendingScroll::Top)
                .or_else(|| saved_selected.map(PendingScroll::Reveal))
        });
        let rows_missing = self.read.rows().iter().any(|row| !heard.contains(&row.id));
        let has_row = |row: RowId| {
            row_key_of(row)
                .is_some_and(|key| self.read.rows().iter().any(|candidate| candidate.id == key))
        };
        let selected = self
            .selected
            .filter(|row| has_row(*row))
            .or_else(|| saved_selected.filter(|row| has_row(*row)));
        let scroll = if rows_missing {
            self.current_scroll_place()
                .or(saved_scroll)
                .and_then(|scroll| {
                    let (PendingScroll::Top(row) | PendingScroll::Reveal(row)) = scroll;
                    if has_row(row) {
                        Some(scroll)
                    } else {
                        selected.map(PendingScroll::Reveal)
                    }
                })
        } else {
            None
        };
        self.selected = selected;
        self.pending_scroll = scroll;
        self.pending_scroll_delay = u8::from(self.pending_scroll.is_some());
    }

    fn flush_live_replay_for(&mut self, session_id: &SessionId, finish: bool) {
        let change = match self.live.get_mut(session_id) {
            Some(live) if finish => live.finish(),
            Some(live) => live.drain(),
            None => Change::default(),
        };
        self.apply_live_change(session_id, change);
    }

    fn take_worker_batches(&self) -> Vec<(JobId, WorkerBatch)> {
        let messages = std::mem::take(&mut *match self.worker_messages.lock() {
            Ok(queued) => queued,
            Err(poisoned) => poisoned.into_inner(),
        });
        let mut batches: Vec<(JobId, WorkerBatch)> = Vec::new();
        for (job, message) in messages {
            let batch = match message {
                FromWorker::Event(event) => {
                    if let Some((last, WorkerBatch::Events(events))) = batches.last_mut()
                        && *last == job
                    {
                        events.push(event);
                        continue;
                    }
                    WorkerBatch::Events(vec![event])
                }
                FromWorker::Exited { code } => WorkerBatch::Exited { code },
                FromWorker::CancelTimedOut => WorkerBatch::CancelTimedOut,
            };
            batches.push((job, batch));
        }
        batches
    }

    pub(crate) fn drain_worker_messages(&mut self) {
        for (job, batch) in self.take_worker_batches() {
            match batch {
                WorkerBatch::Events(events) => self.handle_worker_events(job, events),
                WorkerBatch::Exited { code } => self.handle_worker_exit(job, code),
                WorkerBatch::CancelTimedOut => self.handle_worker_cancel_timeout(job),
            }
        }
        self.flush_replay_if_due(Instant::now());
    }

    pub(crate) fn drain_worker_messages_for_close(&mut self) -> Vec<(SessionId, Outcome)> {
        let mut exited = Vec::new();
        for (job, batch) in self.take_worker_batches() {
            match batch {
                WorkerBatch::Events(events) => self.handle_worker_events(job, events),
                WorkerBatch::Exited { code } => {
                    if let Some(session) = self.jobs.job(job).map(|job| job.session.clone()) {
                        self.flush_live_replay_for(&session, true);
                    }
                    exited.extend(self.jobs.exited_for_close(job, code));
                }
                WorkerBatch::CancelTimedOut => self.handle_worker_cancel_timeout(job),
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

    pub(crate) fn resume_session(&mut self, id: &SessionId) {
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
                self.transient_error = Some(
                    "音声ファイルが見つかりません（移動または削除された可能性があります）。"
                        .to_owned(),
                );
            }
            return;
        }
        self.failure_hidden = false;
        let effects = self.jobs.ask(id.clone());
        self.apply_effects(effects);
    }

    pub(crate) fn resume_view(&mut self) {
        if let Some(id) = self.open_session_id().cloned() {
            self.resume_session(&id);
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
        let spec = job_spec(&session, journal, umayado_core::worker_threads());
        let redo = if self.sessions.journal_exists(&id) {
            None
        } else {
            Some(id.clone())
        };
        self.leave_open_session(Some(PathBuf::from(&session.recording)));
        let mut draft = Draft::from_job(&spec, redo.clone());
        self.number_output(&mut draft, redo.as_ref());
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
                let vocabulary = self.sessions.vocabulary().clone();
                let update = self.sessions.update_now(&id, |session| {
                    session.name = name.clone();
                    session.recording = recording.clone();
                    session.output = output_text.clone();
                    session.models = models.clone();
                    session.model_ids = model_ids.clone();
                    session.vocabulary = vocabulary.clone();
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
                let mut session = Session::new_with_vocabulary(
                    recording,
                    output_text,
                    models,
                    model_ids,
                    self.sessions.vocabulary().clone(),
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
        let (history, damaged_notice, quarantine) = match self.sessions.load_edits(&id) {
            Ok(loaded) => {
                let notice = loaded.notice();
                let quarantine = loaded.status != EditsStatus::Clean;
                (loaded.history, notice, quarantine)
            }
            Err(error) => {
                self.transient_error = Some(error);
                (EditHistory::new(), None, false)
            }
        };
        self.edits = history;
        self.edits_damaged_notice = damaged_notice;
        self.edits_quarantine_pending = quarantine;
        self.row_edit = None;
        self.header_rename = None;
        self.visible = 0..0;
        self.speaker_filter.clear();
        self.filter_menu_open = false;
        self.read = TranscriptProjection::new(mode);
        self.load_review_for_session(&id);
        self.rows_version = self.rows_version.wrapping_add(1);
        self.refresh_shown();
        self.bump_shelf();
        self.sync_shelf_focus();
        let effects = self.jobs.ask(id);
        self.apply_effects(effects);
    }
}
