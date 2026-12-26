use umayado_ui_model::edit::{sanitize_row_text, validate_speaker_name};
use umayado_ui_model::listen::EDIT_SKIP_SAMPLES;

use super::menus::PopupKind;
use super::*;

pub(crate) struct RowBodyEdit {
    pub(crate) session: SessionId,
    pub(crate) row: RowId,
    pub(crate) original: String,
    pub(crate) edit: TextEdit,
}

pub(crate) struct HeaderRename {
    pub(crate) id: SessionId,
    pub(crate) edit: TextEdit,
    pub(crate) error: Option<String>,
}

impl UiState {
    pub(crate) fn rebuild_edited_transcript(&mut self) {
        let edited = EditedTranscript::build(self.transcript(), &self.edits);
        self.edited = edited;
    }

    pub(crate) fn commit_pending_edits_before_switch(&mut self) {
        self.commit_row_edit_no_tx();
        if self.header_rename.is_some() {
            let _ = self.commit_header_rename_now();
        }
    }

    fn persist_edits(&mut self) -> bool {
        let Some(id) = self.open_session_id().cloned() else {
            return false;
        };
        let quarantine = self.edits_quarantine_pending;
        match self
            .sessions
            .save_edits(&id, &self.edits, now_ms(), true, quarantine)
        {
            Ok(_) => {
                self.edits_quarantine_pending = false;
                true
            }
            Err(error) => {
                self.transient_error = Some(format!("編集を保存できませんでした: {error}"));
                false
            }
        }
    }

    pub(crate) fn push_edit_op(&mut self, op: EditOp) -> bool {
        if self.open_session_id().is_none() {
            return false;
        }
        self.edits.push(op);
        let saved = self.persist_edits();
        self.rows_version = self.rows_version.wrapping_add(1);
        self.refresh_shown();
        self.bump_shelf();
        self.sync_shelf_focus();
        saved
    }

    #[cfg(test)]
    pub(crate) fn apply_edit_op(&mut self, op: EditOp) {
        let _ = self.push_edit_op(op);
    }

    pub(crate) fn undo_transcript_edit(&mut self, tx: &mut Tx) {
        if !self.edits.undo() {
            return;
        }
        let _ = self.persist_edits();
        self.rows_version = self.rows_version.wrapping_add(1);
        self.refresh_shown();
        self.bump_shelf();
        self.sync_shelf_focus();
        tx.instant();
    }

    pub(crate) fn redo_transcript_edit(&mut self, tx: &mut Tx) {
        if !self.edits.redo() {
            return;
        }
        let _ = self.persist_edits();
        self.rows_version = self.rows_version.wrapping_add(1);
        self.refresh_shown();
        self.bump_shelf();
        self.sync_shelf_focus();
        tx.instant();
    }

    pub(crate) fn row_edit_row(&self) -> Option<RowId> {
        self.row_edit.as_ref().map(|edit| edit.row)
    }

    pub(crate) fn row_edit_text_mut(&mut self, row: RowId) -> Option<&mut TextEdit> {
        self.row_edit
            .as_mut()
            .filter(|edit| edit.row == row)
            .map(|edit| &mut edit.edit)
    }

    pub(crate) fn press_transcript_row(&mut self, id: RowId, start: SamplePos) {
        if self.row_edit_row() == Some(id) {
            return;
        }
        if self.row_edit.is_some() {
            self.commit_row_edit_no_tx();
        }
        self.play_from_row(id, start);
    }

    pub(crate) fn start_row_edit(&mut self, row: RowId, tx: &mut Tx) {
        let Some(session) = self.open_session_id().cloned() else {
            return;
        };
        if let Some(existing) = &self.row_edit
            && existing.session == session
            && existing.row == row
        {
            tx.focus("row-body-edit", true);
            return;
        }
        if self.row_edit.is_some() {
            self.commit_row_edit_no_tx();
        }
        let Some(data) = self.edited.row(row) else {
            return;
        };
        let text = data.text.clone();
        self.row_edit = Some(RowBodyEdit {
            session,
            row,
            original: text.clone(),
            edit: TextEdit::new(text),
        });
        self.selected = Some(row);
        self.cancel_pending_scroll();
        self.following.stop();
        tx.focus("row-body-edit", true);
        tx.instant();
    }

    pub(crate) fn commit_row_edit(&mut self, tx: &mut Tx) {
        self.commit_row_edit_no_tx();
        tx.blur();
        tx.instant();
    }

    pub(crate) fn cancel_row_edit(&mut self, tx: &mut Tx) {
        self.row_edit = None;
        tx.blur();
        tx.instant();
    }

    fn commit_row_edit_no_tx(&mut self) {
        let Some(edit) = self.row_edit.take() else {
            return;
        };
        if self.open_session_id() != Some(&edit.session) {
            return;
        }
        let cleaned = sanitize_row_text(&edit.edit.text);
        let current_row = self.edited.row(edit.row);
        let current = current_row
            .map(|row| row.text.clone())
            .unwrap_or(edit.original);
        if current == cleaned {
            return;
        }
        let op = match (edit.row, current_row.is_some_and(|row| row.provisional)) {
            (RowId::Recognised(key), true) => EditOp::SetRegionText {
                region: key.region,
                text: cleaned,
            },
            _ => EditOp::SetRowText {
                row: edit.row,
                text: cleaned,
            },
        };
        self.edits.push(op);
        let _ = self.persist_edits();
        self.rows_version = self.rows_version.wrapping_add(1);
        self.refresh_shown();
        self.bump_shelf();
        self.sync_shelf_focus();
    }

    pub(crate) fn row_edit_blurred(&mut self, row: RowId, tx: &mut Tx) {
        let Some(edit) = self.row_edit.as_ref() else {
            return;
        };
        if edit.row != row || edit.edit.is_composing() {
            return;
        }
        self.commit_row_edit_no_tx();
        tx.instant();
    }

    pub(crate) fn alt_playback_key(&mut self, ev: &KeyEvent) -> bool {
        if !ev.mods.alt || ev.mods.ctrl || ev.mods.cmd || ev.mods.logo || ev.mods.shift {
            return false;
        }
        match &ev.key {
            Key::Text(label) if label.eq_ignore_ascii_case("p") => {
                self.request_playback(Intent::Toggle);
                true
            }
            Key::Command('p') => {
                self.request_playback(Intent::Toggle);
                true
            }
            Key::Up => {
                self.play_editing_row_start();
                true
            }
            Key::Left => {
                self.skip_playback(-EDIT_SKIP_SAMPLES);
                true
            }
            Key::Right => {
                self.skip_playback(EDIT_SKIP_SAMPLES);
                true
            }
            _ => false,
        }
    }

    fn play_editing_row_start(&mut self) {
        let Some(row_id) = self.row_edit.as_ref().map(|edit| edit.row) else {
            return;
        };
        let Some(row) = self.edited.row(row_id) else {
            return;
        };
        let start = row.span.start();
        self.play_from_row(row_id, start);
    }

    fn skip_playback(&mut self, delta_samples: i64) {
        if self.recording_missing {
            return;
        }
        let fallback = self
            .row_edit
            .as_ref()
            .and_then(|edit| self.edited.row(edit.row))
            .or_else(|| self.selected.and_then(|id| self.edited.row(id)))
            .map_or(SamplePos::ZERO, |row| row.span.start());
        let clock = self.audio.clock();
        let commands = self.listening.request(
            Intent::Skip {
                delta_samples,
                fallback,
            },
            clock,
        );
        self.run_audio_commands(commands);
        if self.listening.is_playing() {
            self.following.start();
            self.cancel_pending_scroll();
        }
    }

    pub(crate) fn row_body_edit_key(&mut self, row: RowId, ev: &KeyEvent, tx: &mut Tx) -> bool {
        let Some(edit) = self.row_edit.as_ref() else {
            return false;
        };
        if edit.row != row {
            return false;
        }
        if self.alt_playback_key(ev) {
            return true;
        }
        let composing = self
            .row_edit
            .as_ref()
            .is_some_and(|edit| edit.row == row && edit.edit.is_composing());
        if composing {
            return matches!(ev.key, Key::Enter | Key::Escape);
        }
        let plain = !(ev.mods.cmd || ev.mods.ctrl || ev.mods.alt || ev.mods.logo || ev.mods.shift);
        if plain {
            match ev.key {
                Key::Enter => {
                    self.commit_row_edit(tx);
                    return true;
                }
                Key::Escape => {
                    self.cancel_row_edit(tx);
                    return true;
                }
                _ => {}
            }
        }
        false
    }

    pub(crate) fn transcript_mode_is_plain(&self) -> bool {
        self.open_session_id()
            .and_then(|id| self.saved_session(id))
            .is_none_or(|session| session.models.diarization.is_none())
    }

    pub(crate) fn open_transcript_row_menu(&mut self, row: RowId, anchor: MenuAnchor, tx: &mut Tx) {
        if self.dialog.is_some() {
            return;
        }
        self.selected = Some(row);
        self.session_filter_menu_open = false;
        self.filter_menu_open = false;
        self.flow.clear_pressed();
        self.popup_menu = Some(PopupMenuState {
            kind: PopupKind::TranscriptRow { row },
            anchor,
            opener: row_widget_key(row),
        });
        tx.focus_when_shown("transcript-menu-edit", true);
        tx.instant();
    }

    pub(crate) fn open_row_speaker_menu(&mut self, row: RowId, anchor: MenuAnchor, tx: &mut Tx) {
        if self.dialog.is_some() {
            return;
        }
        self.selected = Some(row);
        self.session_filter_menu_open = false;
        self.filter_menu_open = false;
        self.flow.clear_pressed();
        self.popup_menu = Some(PopupMenuState {
            kind: PopupKind::RowSpeaker { row },
            anchor,
            opener: row_widget_key(row),
        });
        let focus = self.row_speaker_focus_key(row);
        tx.focus_when_shown(focus, true);
        tx.instant();
    }

    pub(crate) fn switch_to_row_speaker_menu(&mut self, row: RowId, tx: &mut Tx) {
        let Some(menu) = self.popup_menu.take() else {
            return;
        };
        self.popup_menu = Some(PopupMenuState {
            kind: PopupKind::RowSpeaker { row },
            anchor: menu.anchor,
            opener: menu.opener,
        });
        let focus = self.row_speaker_focus_key(row);
        tx.focus_when_shown(focus, true);
        tx.instant();
    }

    fn row_speaker_focus_key(&self, row: RowId) -> String {
        match self.edited.row(row).map(|row| &row.speaker) {
            Some(RowSpeaker::Single(number)) => {
                format!("row-speaker-option-{number}")
            }
            Some(RowSpeaker::Unknown) => "row-speaker-option-unknown".to_owned(),
            Some(RowSpeaker::Plain) => "row-speaker-option-plain".to_owned(),
            _ => self.edited.known_speakers().first().map_or_else(
                || "row-speaker-option-new".to_owned(),
                |info| format!("row-speaker-option-{}", info.id.value()),
            ),
        }
    }

    pub(crate) fn set_row_speaker_choice(
        &mut self,
        row: RowId,
        choice: SpeakerChoice,
        tx: &mut Tx,
    ) {
        self.popup_menu = None;
        let Some(current) = self.edited.row(row) else {
            return;
        };
        if current.speaker != RowSpeaker::from(choice) {
            let _ = self.push_edit_op(EditOp::SetRowSpeaker {
                row,
                speaker: choice,
            });
        }
        tx.instant();
    }

    pub(crate) fn delete_transcript_row(&mut self, row: RowId, tx: &mut Tx) {
        self.popup_menu = None;
        let Some(provisional) = self.edited.row(row).map(|entry| entry.provisional) else {
            return;
        };
        if self.row_edit.as_ref().is_some_and(|edit| edit.row == row) {
            self.row_edit = None;
        }
        let op = match (row, provisional) {
            (RowId::Recognised(key), true) => EditOp::DeleteRegion { region: key.region },
            _ => EditOp::DeleteRow { row },
        };
        let _ = self.push_edit_op(op);
        tx.instant();
    }

    pub(crate) fn open_speakers_dialog(&mut self, opener: Option<String>, tx: &mut Tx) {
        self.popup_menu = None;
        self.session_filter_menu_open = false;
        self.filter_menu_open = false;
        self.speaker_edits.clear();
        self.speaker_errors.clear();
        for info in self.edited.known_speakers() {
            self.speaker_edits
                .push((info.id, TextEdit::new(info.name.clone())));
        }
        let first = self.speaker_edits.first().map_or_else(
            || "speaker-dialog-close".to_owned(),
            |(id, _)| format!("speaker-input-{}", id.value()),
        );
        self.dialog = Some(DialogState {
            kind: DialogKind::Speakers,
            opener,
        });
        tx.focus_when_shown(first, true);
        tx.instant();
    }

    pub(crate) fn speaker_edit(&self, id: SpeakerId) -> Option<&TextEdit> {
        self.speaker_edits
            .iter()
            .find(|(speaker, _)| *speaker == id)
            .map(|(_, edit)| edit)
    }

    pub(crate) fn speaker_edit_mut(&mut self, id: SpeakerId) -> Option<&mut TextEdit> {
        self.speaker_edits
            .iter_mut()
            .find(|(speaker, _)| *speaker == id)
            .map(|(_, edit)| edit)
    }

    pub(crate) fn speaker_error(&self, id: SpeakerId) -> Option<&str> {
        self.speaker_errors
            .iter()
            .find(|(speaker, _)| *speaker == id)
            .map(|(_, message)| message.as_str())
    }

    fn clear_speaker_error(&mut self, id: SpeakerId) {
        self.speaker_errors.retain(|(speaker, _)| *speaker != id);
    }

    pub(crate) fn commit_speaker_rename(&mut self, id: SpeakerId) {
        if !matches!(
            self.dialog.as_ref().map(|dialog| &dialog.kind),
            Some(DialogKind::Speakers)
        ) {
            return;
        }
        let Some(text) = self
            .speaker_edits
            .iter()
            .find(|(speaker, _)| *speaker == id)
            .map(|(_, edit)| edit.text.clone())
        else {
            return;
        };
        match validate_speaker_name(&text) {
            Err(error) => {
                let message = error.japanese().to_owned();
                if let Some(entry) = self
                    .speaker_errors
                    .iter_mut()
                    .find(|(speaker, _)| *speaker == id)
                {
                    entry.1 = message;
                } else {
                    self.speaker_errors.push((id, message));
                }
            }
            Ok(validated) => {
                self.clear_speaker_error(id);
                let current = self.edited.speaker_name(id);
                if current != validated {
                    let _ = self.push_edit_op(EditOp::RenameSpeaker {
                        speaker: id,
                        name: Some(validated.clone()),
                    });
                }
                if let Some((_, edit)) = self
                    .speaker_edits
                    .iter_mut()
                    .find(|(speaker, _)| *speaker == id)
                    && edit.text != validated
                {
                    edit.replace_text(validated);
                }
            }
        }
    }

    pub(crate) fn speaker_name_key(&mut self, id: SpeakerId, ev: &KeyEvent, tx: &mut Tx) -> bool {
        let composing = self
            .speaker_edits
            .iter()
            .find(|(speaker, _)| *speaker == id)
            .is_some_and(|(_, edit)| edit.is_composing());
        if composing {
            return true;
        }
        if ev.mods.cmd || ev.mods.ctrl || ev.mods.alt || ev.mods.logo {
            return false;
        }
        match ev.key {
            Key::Enter => {
                self.commit_speaker_rename(id);
                tx.instant();
                true
            }
            Key::Escape => {
                self.dismiss_dialog_or_ask(tx);
                true
            }
            _ => false,
        }
    }

    pub(crate) fn speaker_rename_blurred(&mut self, id: SpeakerId, tx: &mut Tx) {
        let composing = self
            .speaker_edits
            .iter()
            .find(|(speaker, _)| *speaker == id)
            .is_some_and(|(_, edit)| edit.is_composing());
        if !composing {
            self.commit_speaker_rename(id);
            tx.instant();
        }
    }

    pub(crate) fn open_new_speaker_dialog(&mut self, row: RowId, tx: &mut Tx) {
        self.popup_menu = None;
        self.session_filter_menu_open = false;
        self.filter_menu_open = false;
        self.new_speaker_edit.replace_text("");
        self.new_speaker_error = None;
        self.dialog = Some(DialogState {
            kind: DialogKind::NewSpeaker { row },
            opener: Some(row_widget_key(row)),
        });
        tx.focus_when_shown("new-speaker-input", true);
        tx.instant();
    }

    pub(crate) fn new_speaker_key(&mut self, ev: &KeyEvent, tx: &mut Tx) -> bool {
        if self.new_speaker_edit.is_composing() {
            return true;
        }
        if ev.mods.cmd || ev.mods.ctrl || ev.mods.alt || ev.mods.logo {
            return false;
        }
        match ev.key {
            Key::Enter => {
                self.confirm_new_speaker(tx);
                true
            }
            Key::Escape => {
                self.dismiss_dialog_or_ask(tx);
                true
            }
            _ => false,
        }
    }

    pub(crate) fn confirm_new_speaker(&mut self, tx: &mut Tx) {
        let Some(DialogKind::NewSpeaker { row }) = self.dialog.as_ref().map(|dialog| &dialog.kind)
        else {
            return;
        };
        let row = *row;
        let text = self.new_speaker_edit.text.clone();
        match validate_speaker_name(&text) {
            Err(error) => {
                self.new_speaker_error = Some(error.japanese().to_owned());
            }
            Ok(validated) => {
                let id = self.edited.next_speaker_id();
                self.new_speaker_error = None;
                let _ = self.push_edit_op(EditOp::CreateSpeakerForRow {
                    row,
                    speaker: id,
                    name: validated,
                });
                self.dialog = None;
                self.new_speaker_edit.replace_text("");
            }
        }
        tx.instant();
    }

    pub(crate) fn open_rename_session_dialog(
        &mut self,
        id: &SessionId,
        opener: Option<String>,
        tx: &mut Tx,
    ) {
        self.popup_menu = None;
        self.session_filter_menu_open = false;
        self.filter_menu_open = false;
        let Some(name) = self.saved_session(id).map(|session| session.name.clone()) else {
            return;
        };
        self.rename_session_edit = TextEdit::new(name);
        self.rename_session_error = None;
        self.dialog = Some(DialogState {
            kind: DialogKind::RenameSession { id: id.clone() },
            opener,
        });
        tx.focus_when_shown("rename-session-input", true);
        tx.instant();
    }

    pub(crate) fn rename_session_key(&mut self, ev: &KeyEvent, tx: &mut Tx) -> bool {
        if self.rename_session_edit.is_composing() {
            return true;
        }
        if ev.mods.cmd || ev.mods.ctrl || ev.mods.alt || ev.mods.logo {
            return false;
        }
        match ev.key {
            Key::Enter => {
                let Some(id) = self.dialog.as_ref().and_then(|dialog| match &dialog.kind {
                    DialogKind::RenameSession { id } => Some(id.clone()),
                    _ => None,
                }) else {
                    return true;
                };
                self.commit_rename_session(&id, tx);
                true
            }
            Key::Escape => {
                self.dismiss_dialog_or_ask(tx);
                true
            }
            _ => false,
        }
    }

    pub(crate) fn commit_rename_session(&mut self, id: &SessionId, tx: &mut Tx) {
        let text = self.rename_session_edit.text.clone();
        match self.sessions.rename_session(id, &text, now_ms()) {
            Err(error) => {
                self.rename_session_error = Some(error);
                tx.focus_when_shown("rename-session-input", true);
            }
            Ok(session) => {
                self.rename_session_error = None;
                self.rename_session_edit.replace_text(session.name);
                self.dialog = None;
                self.bump_shelf();
                self.flow.invalidate_rest();
                self.sync_shelf_focus();
            }
        }
        tx.instant();
    }

    pub(crate) fn start_header_rename(&mut self, tx: &mut Tx) {
        if self.header_rename.is_some() {
            return;
        }
        let Some(id) = self.open_session_id().cloned() else {
            return;
        };
        let Some(name) = self.saved_session(&id).map(|session| session.name.clone()) else {
            return;
        };
        self.header_rename = Some(HeaderRename {
            id,
            edit: TextEdit::new(name),
            error: None,
        });
        tx.focus("session-name-input", true);
        tx.instant();
    }

    pub(crate) fn header_rename_key(&mut self, ev: &KeyEvent, tx: &mut Tx) -> bool {
        let Some(rename) = self.header_rename.as_ref() else {
            return false;
        };
        if rename.edit.is_composing() {
            return true;
        }
        if ev.mods.cmd || ev.mods.ctrl || ev.mods.alt || ev.mods.logo {
            return false;
        }
        match ev.key {
            Key::Enter => {
                if self.commit_header_rename_now() {
                    tx.blur();
                } else {
                    tx.focus("session-name-input", true);
                }
                tx.instant();
                true
            }
            Key::Escape => {
                self.cancel_header_rename(tx);
                true
            }
            _ => false,
        }
    }

    fn commit_header_rename_now(&mut self) -> bool {
        let Some(rename) = self.header_rename.as_ref() else {
            return true;
        };
        if rename.edit.is_composing() {
            return false;
        }
        let id = rename.id.clone();
        let text = rename.edit.text.clone();
        match self.sessions.rename_session(&id, &text, now_ms()) {
            Ok(_) => {
                self.header_rename = None;
                self.bump_shelf();
                self.flow.invalidate_rest();
                self.sync_shelf_focus();
                true
            }
            Err(error) => {
                if let Some(rename) = self.header_rename.as_mut() {
                    rename.error = Some(error);
                }
                false
            }
        }
    }

    pub(crate) fn header_rename_blurred(&mut self, tx: &mut Tx) {
        let composing = self
            .header_rename
            .as_ref()
            .is_some_and(|rename| rename.edit.is_composing());
        if composing {
            return;
        }
        if self.commit_header_rename_now() {
            tx.instant();
        }
    }

    fn cancel_header_rename(&mut self, tx: &mut Tx) {
        self.header_rename = None;
        tx.blur();
        tx.instant();
    }

    pub(crate) fn export_manual(&mut self, tx: &mut Tx) {
        self.commit_row_edit_no_tx();
        let Some(id) = self.open_session_id().cloned() else {
            return;
        };
        let content = self.edited.render_txt();
        let baseline = self.transcript().render_final_txt();
        match self.sessions.export_txt(
            &id,
            None,
            &content,
            baseline.as_deref(),
            false,
            ExportPolicy::ProtectExternal,
        ) {
            Ok(ExportOutcome::Written { .. }) => {
                self.bump_shelf();
                self.sync_shelf_focus();
            }
            Ok(ExportOutcome::Conflict { path }) => {
                let _ = self
                    .sessions
                    .update_now(&id, |session| session.txt_stale = true);
                self.bump_shelf();
                self.open_export_conflict_dialog(&id, path, tx);
            }
            Err(error) => {
                self.transient_error = Some(error);
            }
        }
        tx.instant();
    }

    fn open_export_conflict_dialog(&mut self, id: &SessionId, path: PathBuf, tx: &mut Tx) {
        self.popup_menu = None;
        self.session_filter_menu_open = false;
        self.filter_menu_open = false;
        self.dialog = Some(DialogState {
            kind: DialogKind::ExportConflict {
                id: id.clone(),
                path,
            },
            opener: None,
        });
        tx.focus_when_shown("export-conflict-cancel", true);
        tx.instant();
    }

    pub(crate) fn export_conflict_overwrite(&mut self, id: &SessionId, tx: &mut Tx) {
        let content = self.edited.render_txt();
        match self.sessions.export_txt(
            id,
            None,
            &content,
            None,
            false,
            ExportPolicy::OverwriteConfirmed,
        ) {
            Ok(ExportOutcome::Written { .. }) => {
                self.close_export_conflict(id);
                self.bump_shelf();
                self.sync_shelf_focus();
            }
            Ok(ExportOutcome::Conflict { .. }) => {}
            Err(error) => {
                self.transient_error = Some(error);
            }
        }
        tx.instant();
    }

    pub(crate) fn export_conflict_save_as(&mut self, id: &SessionId, path: &Path, tx: &mut Tx) {
        let folder = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .map_or_else(|| PathBuf::from("."), Path::to_path_buf);
        let suggestion = self.free_output_for(path, Some(id));
        let file_name = suggestion
            .file_name()
            .map(|name| name.to_string_lossy().into_owned());
        let options = FileDialogOptions {
            title: "TXT を別名で保存".to_owned(),
            directory: Some(folder),
            file_name,
            ..Default::default()
        }
        .filter("テキストファイル", &["txt"]);
        self.file_dialog_open = true;
        let id = id.clone();
        tx.save_file(options, move |state: &mut UiState, result, tx: &mut Tx| {
            state.file_dialog_open = false;
            match result {
                Ok(Some(path)) => {
                    state.export_after_save_as(&id, &path, tx);
                }
                Ok(None) => {}
                Err(error) => {
                    state.transient_error =
                        Some(format!("ファイル選択を開けませんでした: {error}"));
                }
            }
        });
    }

    fn export_after_save_as(&mut self, id: &SessionId, path: &Path, tx: &mut Tx) {
        let content = self.edited.render_txt();
        match self.sessions.export_txt(
            id,
            Some(path),
            &content,
            None,
            true,
            ExportPolicy::OverwriteConfirmed,
        ) {
            Ok(ExportOutcome::Written { .. }) => {
                self.close_export_conflict(id);
                self.bump_shelf();
                self.sync_shelf_focus();
            }
            Ok(ExportOutcome::Conflict { .. }) => {}
            Err(error) => {
                self.transient_error = Some(error);
            }
        }
        tx.instant();
    }

    fn close_export_conflict(&mut self, id: &SessionId) {
        if matches!(
            self.dialog.as_ref().map(|dialog| &dialog.kind),
            Some(DialogKind::ExportConflict { id: open, .. }) if open == id
        ) {
            self.dialog = None;
        }
    }
}
