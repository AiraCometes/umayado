use rune::{PhysicalInput, PhysicalKeyCode};
use umayado_ui_model::edit::{
    InsertAnchor, estimate_inserted_span, format_timestamp_input, insert_anchor_for_playback,
    parse_timestamp_input, sanitize_row_text, shifted_row_span, validate_inserted_text,
    validate_speaker_name,
};
use umayado_ui_model::listen::EDIT_SKIP_SAMPLES;
use umayado_ui_model::shortcuts::{EditPlaybackAction, EditShortcut, ShortcutKey};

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

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum InsertSpeakerChoice {
    Existing(SpeakerChoice),
    New(String),
}

pub(crate) struct InsertRowDraft {
    pub(crate) after: InsertAnchor,
    pub(crate) estimated_span: Span,
    pub(crate) initial_time_text: String,
    pub(crate) speaker: InsertSpeakerChoice,
    pub(crate) body_edit: TextEdit,
    pub(crate) time_edit: TextEdit,
    pub(crate) new_speaker_edit: TextEdit,
    pub(crate) adding_new_speaker: bool,
    pub(crate) error: Option<String>,
}

pub(crate) struct AdjustTimeDraft {
    pub(crate) row: RowId,
    pub(crate) original_span: Span,
    pub(crate) initial_time_text: String,
    pub(crate) time_edit: TextEdit,
    pub(crate) error: Option<String>,
}

enum CapturedEditKey {
    Ignore,
    Cancel,
    SystemReserved,
    Unsupported,
    Shortcut(EditShortcut),
}

fn shortcut_key_from_char(character: char) -> Option<ShortcutKey> {
    match character {
        'a'..='z' | 'A'..='Z' => ShortcutKey::letter(character),
        '0'..='9' => ShortcutKey::digit(u8::try_from(character.to_digit(10)?).ok()?),
        _ => None,
    }
}

fn shortcut_key_from_physical(physical: Option<PhysicalKeyCode>) -> Option<ShortcutKey> {
    let code = rune::dom_code(physical?)?;
    if let Some(rest) = code.strip_prefix("Key") {
        let [letter] = rest.as_bytes() else {
            return None;
        };
        return ShortcutKey::letter(char::from(*letter));
    }
    let rest = code.strip_prefix("Digit")?;
    let [digit] = rest.as_bytes() else {
        return None;
    };
    ShortcutKey::digit(digit.checked_sub(b'0')?)
}

fn shortcut_key_from_physical_input(code: PhysicalKeyCode) -> Option<ShortcutKey> {
    if let Some(key) = shortcut_key_from_physical(Some(code)) {
        return Some(key);
    }
    let name = rune::dom_code(code)?;
    if let Some(rest) = name.strip_prefix('F') {
        return rest.parse::<u8>().ok().and_then(ShortcutKey::function);
    }
    match name {
        "Enter" | "NumpadEnter" => Some(ShortcutKey::Enter),
        "Space" => Some(ShortcutKey::Space),
        "ArrowUp" => Some(ShortcutKey::Up),
        "ArrowDown" => Some(ShortcutKey::Down),
        "ArrowLeft" => Some(ShortcutKey::Left),
        "ArrowRight" => Some(ShortcutKey::Right),
        "Home" => Some(ShortcutKey::Home),
        "End" => Some(ShortcutKey::End),
        "PageUp" => Some(ShortcutKey::PageUp),
        "PageDown" => Some(ShortcutKey::PageDown),
        "Tab" => Some(ShortcutKey::Tab),
        "Backspace" => Some(ShortcutKey::Backspace),
        "Delete" => Some(ShortcutKey::Delete),
        "Insert" => Some(ShortcutKey::Insert),
        "Escape" => Some(ShortcutKey::Escape),
        _ => None,
    }
}

fn edit_shortcut_from_physical(input: &PhysicalInput) -> Option<(EditShortcut, bool)> {
    let PhysicalInput::Key {
        key,
        mods,
        pressed: true,
        repeat,
        ..
    } = input
    else {
        return None;
    };
    if mods.logo {
        return None;
    }
    let key = shortcut_key_from_physical_input(*key)?;
    Some((
        EditShortcut::new(mods.ctrl || mods.cmd, mods.alt, mods.shift, key),
        *repeat,
    ))
}

fn classify_edit_key(ev: &KeyEvent, physical: Option<PhysicalKeyCode>) -> CapturedEditKey {
    if matches!(ev.key, Key::Modifier { .. }) {
        return CapturedEditKey::Ignore;
    }
    if matches!(ev.key, Key::Escape)
        && !ev.mods.ctrl
        && !ev.mods.cmd
        && !ev.mods.alt
        && !ev.mods.shift
        && !ev.mods.logo
    {
        return CapturedEditKey::Cancel;
    }
    if ev.mods.logo {
        return CapturedEditKey::SystemReserved;
    }
    let ctrl = ev.mods.ctrl || ev.mods.cmd || matches!(ev.key, Key::Command(_));
    let alt = ev.mods.alt;
    let shift = ev.mods.shift;
    let key = match &ev.key {
        Key::Command(character) => {
            shortcut_key_from_char(*character).or_else(|| shortcut_key_from_physical(physical))
        }
        Key::Text(text) if text == " " => Some(ShortcutKey::Space),
        Key::Text(text) => {
            let mut characters = text.chars();
            let only = characters.next().filter(|_| characters.next().is_none());
            only.and_then(shortcut_key_from_char)
                .or_else(|| shortcut_key_from_physical(physical))
        }
        Key::Function(number) => ShortcutKey::function(*number),
        Key::Enter => Some(ShortcutKey::Enter),
        Key::Up => Some(ShortcutKey::Up),
        Key::Down => Some(ShortcutKey::Down),
        Key::Left => Some(ShortcutKey::Left),
        Key::Right => Some(ShortcutKey::Right),
        Key::Home => Some(ShortcutKey::Home),
        Key::End => Some(ShortcutKey::End),
        Key::PageUp => Some(ShortcutKey::PageUp),
        Key::PageDown => Some(ShortcutKey::PageDown),
        Key::Tab => Some(ShortcutKey::Tab),
        Key::Backspace => Some(ShortcutKey::Backspace),
        Key::Delete => Some(ShortcutKey::Delete),
        Key::Insert => Some(ShortcutKey::Insert),
        Key::Escape => Some(ShortcutKey::Escape),
        _ => None,
    };
    let Some(key) = key else {
        return CapturedEditKey::Unsupported;
    };
    CapturedEditKey::Shortcut(EditShortcut::new(ctrl, alt, shift, key))
}

fn insert_anchor_after(rows: &[EditedRow], row: RowId) -> InsertAnchor {
    match row {
        RowId::Recognised(key)
            if rows
                .iter()
                .any(|entry| entry.id == row && entry.provisional) =>
        {
            InsertAnchor::AfterRegion(key.region)
        }
        _ => InsertAnchor::AfterRow(row),
    }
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

    pub(crate) fn commit_row_edit_no_tx(&mut self) {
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

    pub(crate) fn capture_edit_key_event(&mut self, ev: &KeyEvent, tx: &mut Tx) -> bool {
        if self.screen != ActiveScreen::Settings(SettingsSection::Controls) {
            return false;
        }
        let Some(action) = self.capturing_edit_key else {
            return false;
        };
        if tx.key_repeat() {
            return true;
        }
        match classify_edit_key(ev, tx.physical_key()) {
            CapturedEditKey::Ignore => true,
            CapturedEditKey::Cancel => {
                self.capturing_edit_key = None;
                self.edit_key_error = None;
                tx.instant();
                true
            }
            CapturedEditKey::SystemReserved => {
                self.edit_key_error =
                    Some("Windows キーを含む組み合わせは設定できません。".to_owned());
                self.capturing_edit_key = None;
                tx.instant();
                true
            }
            CapturedEditKey::Unsupported => {
                self.edit_key_error = Some(
                    "このキーは設定できません。Ctrl・Alt と英数字・矢印キー、Shift + Enter、ファンクションキーなどが使用できます。"
                        .to_owned(),
                );
                self.capturing_edit_key = None;
                tx.instant();
                true
            }
            CapturedEditKey::Shortcut(shortcut) => {
                match self.settings.edit_keys.set(action, shortcut) {
                    Ok(updated) => {
                        if updated != self.settings.edit_keys {
                            self.settings.edit_keys = updated;
                            self.persist_settings();
                        }
                        self.capturing_edit_key = None;
                        self.edit_key_error = None;
                        tx.instant();
                    }
                    Err(conflict) => {
                        self.edit_key_error = Some(conflict.japanese(shortcut));
                        self.capturing_edit_key = None;
                        tx.instant();
                    }
                }
                true
            }
        }
    }

    pub(crate) fn physical_edit_playback_key(&mut self, input: &PhysicalInput) -> bool {
        let Some((shortcut, repeat)) = edit_shortcut_from_physical(input) else {
            return false;
        };
        let Some(action) = self.settings.edit_keys.action_for(shortcut) else {
            return false;
        };
        let start = match self.dialog.as_ref().map(|dialog| &dialog.kind) {
            Some(DialogKind::InsertRow) => Some(self.insert_preview_start()),
            Some(DialogKind::AdjustTime) => Some(self.adjust_preview_start()),
            _ => None,
        };
        self.dispatch_edit_playback(action, start, repeat);
        true
    }

    pub(crate) fn edit_playback_key(&mut self, ev: &KeyEvent, tx: &mut Tx) -> bool {
        self.edit_playback_key_with_start(ev, tx, None)
    }

    pub(crate) fn dialog_edit_playback_key(&mut self, ev: &KeyEvent, tx: &mut Tx) -> bool {
        let start = match self.dialog.as_ref().map(|dialog| &dialog.kind) {
            Some(DialogKind::InsertRow) => Some(self.insert_preview_start()),
            Some(DialogKind::AdjustTime) => Some(self.adjust_preview_start()),
            _ => return false,
        };
        self.edit_playback_key_with_start(ev, tx, start)
    }

    fn edit_playback_key_with_start(
        &mut self,
        ev: &KeyEvent,
        tx: &mut Tx,
        start: Option<SamplePos>,
    ) -> bool {
        let physical = tx.physical_key();
        let CapturedEditKey::Shortcut(shortcut) = classify_edit_key(ev, physical) else {
            return false;
        };
        let Some(action) = self.settings.edit_keys.action_for(shortcut) else {
            return false;
        };
        self.dispatch_edit_playback(action, start, tx.key_repeat());
        true
    }

    fn dispatch_edit_playback(
        &mut self,
        action: EditPlaybackAction,
        start: Option<SamplePos>,
        repeat: bool,
    ) {
        if repeat
            && matches!(
                action,
                EditPlaybackAction::Toggle | EditPlaybackAction::PlayRowStart
            )
        {
            return;
        }
        match action {
            EditPlaybackAction::Toggle => self.request_playback(Intent::Toggle),
            EditPlaybackAction::PlayRowStart => {
                if let Some(start) = start {
                    self.request_playback(Intent::PlayFrom(start));
                } else {
                    self.play_editing_row_start();
                }
            }
            EditPlaybackAction::SkipBack => self.skip_playback(-EDIT_SKIP_SAMPLES),
            EditPlaybackAction::SkipForward => self.skip_playback(EDIT_SKIP_SAMPLES),
        }
    }

    pub(crate) fn current_playback_pos(&self) -> Option<SamplePos> {
        self.listening.heard_at(self.audio.clock().time)
    }

    pub(crate) fn open_audio_length(&self) -> Option<SamplePos> {
        if let Some(session_len) = self
            .open_session_id()
            .and_then(|id| self.saved_session(id))
            .and_then(|session| session.length)
        {
            return Some(session_len);
        }
        if let Some(live_len) = self
            .open_session_id()
            .and_then(|id| self.live.get(id))
            .and_then(|live| {
                live.length()
                    .or_else(|| (live.reached() > SamplePos::ZERO).then_some(live.reached()))
            })
        {
            return Some(live_len);
        }
        self.edited.rows().iter().map(|row| row.span.end()).max()
    }

    pub(crate) fn open_insert_row_dialog(
        &mut self,
        after: InsertAnchor,
        opener: Option<String>,
        tx: &mut Tx,
    ) {
        self.commit_row_edit_no_tx();
        self.popup_menu = None;
        self.session_filter_menu_open = false;
        self.filter_menu_open = false;
        let (estimated_span, speaker, time_text) = {
            let rows = self.edited.rows();
            let (prev, next, after_row) = match after {
                InsertAnchor::Start => (None, rows.first().map(|row| row.span), None),
                InsertAnchor::AfterRow(id) => match rows.iter().position(|row| row.id == id) {
                    Some(index) => (
                        Some(rows[index].span),
                        rows.get(index + 1).map(|row| row.span),
                        Some(&rows[index]),
                    ),
                    None => (rows.last().map(|row| row.span), None, None),
                },
                InsertAnchor::AfterRegion(region) => {
                    match rows.iter().rposition(
                        |row| matches!(row.id, RowId::Recognised(key) if key.region == region),
                    ) {
                        Some(index) => (
                            Some(rows[index].span),
                            rows.get(index + 1).map(|row| row.span),
                            Some(&rows[index]),
                        ),
                        None => (rows.last().map(|row| row.span), None, None),
                    }
                }
            };
            let estimated_span = estimate_inserted_span(
                prev,
                next,
                self.current_playback_pos(),
                self.open_audio_length(),
            );
            let after_speaker = after_row.and_then(|row| match &row.speaker {
                RowSpeaker::Single(number) => SpeakerId::new(*number).map(SpeakerChoice::Single),
                _ => None,
            });
            let speaker = if let Some(choice) = after_speaker {
                choice
            } else if self.transcript_mode_is_plain() {
                SpeakerChoice::Plain
            } else if let Some(first) = self.edited.known_speakers().first() {
                SpeakerChoice::Single(first.id)
            } else {
                SpeakerChoice::Unknown
            };
            let time_text = format_timestamp_input(estimated_span.start());
            (estimated_span, speaker, time_text)
        };
        self.insert_draft = Some(InsertRowDraft {
            after,
            estimated_span,
            initial_time_text: time_text.clone(),
            speaker: InsertSpeakerChoice::Existing(speaker),
            body_edit: TextEdit::new(""),
            time_edit: TextEdit::new(time_text),
            new_speaker_edit: TextEdit::new(""),
            adding_new_speaker: false,
            error: None,
        });
        self.dialog = Some(DialogState {
            kind: DialogKind::InsertRow,
            opener,
        });
        tx.focus_when_shown("insert-body-input", true);
        tx.instant();
    }

    pub(crate) fn open_insert_row_from_header(&mut self, tx: &mut Tx) {
        if self.open_session_id().is_none() {
            return;
        }
        let at = self.current_playback_pos();
        let after = {
            let rows = self.edited.rows();
            let heard = at
                .and_then(|at| edited_heard_row(rows, at, self.selected))
                .and_then(|index| rows.get(index))
                .map(|row| row.id);
            insert_anchor_for_playback(rows, self.selected, heard, at)
                .map_or(InsertAnchor::Start, |row| insert_anchor_after(rows, row))
        };
        self.open_insert_row_dialog(after, Some("insert-row".to_owned()), tx);
    }

    pub(crate) fn open_insert_row_above(&mut self, row: RowId, tx: &mut Tx) {
        let after = {
            let rows = self.edited.rows();
            let index = rows.iter().position(|entry| entry.id == row);
            index
                .and_then(|index| index.checked_sub(1))
                .and_then(|prev| rows.get(prev))
                .map_or(InsertAnchor::Start, |prev| {
                    insert_anchor_after(rows, prev.id)
                })
        };
        self.open_insert_row_dialog(after, Some(row_widget_key(row)), tx);
    }

    pub(crate) fn open_insert_row_below(&mut self, row: RowId, tx: &mut Tx) {
        let after = insert_anchor_after(self.edited.rows(), row);
        self.open_insert_row_dialog(after, Some(row_widget_key(row)), tx);
    }

    pub(crate) fn choose_insert_speaker(&mut self, choice: SpeakerChoice, tx: &mut Tx) {
        if let Some(draft) = self.insert_draft.as_mut() {
            draft.speaker = InsertSpeakerChoice::Existing(choice);
            draft.error = None;
        }
        tx.instant();
    }

    pub(crate) fn show_insert_new_speaker(&mut self, tx: &mut Tx) {
        if let Some(draft) = self.insert_draft.as_mut() {
            draft.adding_new_speaker = true;
            draft.error = None;
        }
        tx.focus_when_shown("insert-speaker-new-input", true);
        tx.instant();
    }

    fn shift_insert_time_target(
        current: SamplePos,
        delta_seconds: i64,
        len: Option<SamplePos>,
    ) -> SamplePos {
        let delta = delta_seconds.saturating_mul(i64::from(RATE));
        let target = if delta >= 0 {
            current.index().saturating_add(delta.unsigned_abs())
        } else {
            current.index().saturating_sub(delta.unsigned_abs())
        };
        let pos = SamplePos::new(target);
        len.map_or(pos, |len| pos.min(len))
    }

    pub(crate) fn shift_insert_time(&mut self, delta_seconds: i64, tx: &mut Tx) {
        let len = self.open_audio_length();
        let Some(draft) = self.insert_draft.as_mut() else {
            return;
        };
        let current = parse_timestamp_input(&draft.time_edit.text, len)
            .unwrap_or(draft.estimated_span.start());
        let pos = Self::shift_insert_time_target(current, delta_seconds, len);
        draft.time_edit.replace_text(format_timestamp_input(pos));
        draft.error = None;
        tx.instant();
    }

    pub(crate) fn use_playback_for_insert_time(&mut self, tx: &mut Tx) {
        let Some(at) = self.current_playback_pos() else {
            return;
        };
        let len = self.open_audio_length();
        let at = len.map_or(at, |len| at.min(len));
        let Some(draft) = self.insert_draft.as_mut() else {
            return;
        };
        draft.time_edit.replace_text(format_timestamp_input(at));
        draft.error = None;
        tx.instant();
    }

    fn insert_preview_start(&self) -> SamplePos {
        let Some(draft) = self.insert_draft.as_ref() else {
            return SamplePos::ZERO;
        };
        parse_timestamp_input(&draft.time_edit.text, self.open_audio_length())
            .unwrap_or(draft.estimated_span.start())
    }

    pub(crate) fn preview_insert_time(&mut self) {
        let start = self.insert_preview_start();
        self.request_playback(Intent::PlayFrom(start));
    }

    pub(crate) fn add_speaker_in_insert_dialog(&mut self, tx: &mut Tx) {
        let Some(text) = self
            .insert_draft
            .as_ref()
            .map(|draft| draft.new_speaker_edit.text.clone())
        else {
            return;
        };
        match validate_speaker_name(&text) {
            Err(error) => {
                if let Some(draft) = self.insert_draft.as_mut() {
                    draft.error = Some(error.japanese().to_owned());
                }
            }
            Ok(validated) => {
                if let Some(draft) = self.insert_draft.as_mut() {
                    draft.speaker = InsertSpeakerChoice::New(validated);
                    draft.adding_new_speaker = false;
                    draft.new_speaker_edit.replace_text("");
                    draft.error = None;
                }
                tx.focus_when_shown("insert-body-input", true);
            }
        }
        tx.instant();
    }

    pub(crate) fn confirm_insert_row(&mut self, tx: &mut Tx) {
        let Some(draft) = self.insert_draft.as_ref() else {
            return;
        };
        let text = match validate_inserted_text(&draft.body_edit.text) {
            Ok(text) => text,
            Err(error) => {
                if let Some(draft) = self.insert_draft.as_mut() {
                    draft.error = Some(error.japanese().to_owned());
                }
                tx.focus_when_shown("insert-body-input", true);
                tx.instant();
                return;
            }
        };
        let len = self.open_audio_length();
        let span = if draft.time_edit.text.trim() == draft.initial_time_text {
            draft.estimated_span
        } else {
            match parse_timestamp_input(&draft.time_edit.text, len) {
                Ok(start) => shifted_row_span(draft.estimated_span, start, len),
                Err(error) => {
                    if let Some(draft) = self.insert_draft.as_mut() {
                        draft.error = Some(error.japanese().to_owned());
                    }
                    tx.focus_when_shown("insert-time-input", true);
                    tx.instant();
                    return;
                }
            }
        };
        let after = draft.after;
        let speaker = if draft.adding_new_speaker {
            match validate_speaker_name(&draft.new_speaker_edit.text) {
                Ok(name) => InsertSpeakerChoice::New(name),
                Err(error) => {
                    if let Some(draft) = self.insert_draft.as_mut() {
                        draft.error = Some(error.japanese().to_owned());
                    }
                    tx.focus_when_shown("insert-speaker-new-input", true);
                    tx.instant();
                    return;
                }
            }
        } else {
            draft.speaker.clone()
        };
        let id = self.edits.next_inserted_row_id();
        let row = RowId::Inserted(id);
        match speaker {
            InsertSpeakerChoice::Existing(choice) => {
                let op = EditOp::InsertRow {
                    id,
                    after,
                    span,
                    speaker: choice,
                    text,
                };
                self.finish_insert_row(op, RowSpeaker::from(choice), row, tx);
            }
            InsertSpeakerChoice::New(name) => {
                let speaker = self.edited.next_speaker_id();
                let op = EditOp::InsertRowWithSpeaker {
                    id,
                    after,
                    span,
                    speaker,
                    speaker_name: name,
                    text,
                };
                self.finish_insert_row(op, RowSpeaker::Single(speaker.value()), row, tx);
            }
        }
    }

    fn finish_insert_row(
        &mut self,
        op: EditOp,
        inserted_speaker: RowSpeaker,
        row: RowId,
        tx: &mut Tx,
    ) {
        let _ = self.push_edit_op(op);
        if !self.speaker_filter.is_all() && !self.speaker_filter.admits(&inserted_speaker) {
            match inserted_speaker {
                RowSpeaker::Single(number) => self.speaker_filter.toggle(number),
                _ => self.speaker_filter.clear(),
            }
            self.rows_version = self.rows_version.wrapping_add(1);
        }
        self.refresh_shown();
        self.selected = Some(row);
        self.dialog = None;
        self.clear_dialog_edits();
        tx.scroll_into_view(row_widget_key(row));
        tx.instant();
    }

    pub(crate) fn open_adjust_time_dialog(
        &mut self,
        row: RowId,
        opener: Option<String>,
        tx: &mut Tx,
    ) {
        self.commit_row_edit_no_tx();
        self.popup_menu = None;
        self.session_filter_menu_open = false;
        self.filter_menu_open = false;
        let Some((span, provisional)) = self
            .edited
            .row(row)
            .map(|entry| (entry.span, entry.provisional))
        else {
            return;
        };
        if provisional {
            return;
        }
        let time_text = format_timestamp_input(span.start());
        self.adjust_time_draft = Some(AdjustTimeDraft {
            row,
            original_span: span,
            initial_time_text: time_text.clone(),
            time_edit: TextEdit::new(time_text),
            error: None,
        });
        self.dialog = Some(DialogState {
            kind: DialogKind::AdjustTime,
            opener,
        });
        tx.focus_when_shown("adjust-time-input", true);
        tx.instant();
    }

    pub(crate) fn shift_adjust_time(&mut self, delta_seconds: i64, tx: &mut Tx) {
        let len = self.open_audio_length();
        let Some(draft) = self.adjust_time_draft.as_mut() else {
            return;
        };
        let current = parse_timestamp_input(&draft.time_edit.text, len)
            .unwrap_or(draft.original_span.start());
        let pos = Self::shift_insert_time_target(current, delta_seconds, len);
        draft.time_edit.replace_text(format_timestamp_input(pos));
        draft.error = None;
        tx.instant();
    }

    pub(crate) fn use_playback_for_adjust_time(&mut self, tx: &mut Tx) {
        let Some(at) = self.current_playback_pos() else {
            return;
        };
        let len = self.open_audio_length();
        let at = len.map_or(at, |len| at.min(len));
        let Some(draft) = self.adjust_time_draft.as_mut() else {
            return;
        };
        draft.time_edit.replace_text(format_timestamp_input(at));
        draft.error = None;
        tx.instant();
    }

    fn adjust_preview_start(&self) -> SamplePos {
        let Some(draft) = self.adjust_time_draft.as_ref() else {
            return SamplePos::ZERO;
        };
        parse_timestamp_input(&draft.time_edit.text, self.open_audio_length())
            .unwrap_or(draft.original_span.start())
    }

    pub(crate) fn preview_adjust_time(&mut self) {
        let start = self.adjust_preview_start();
        self.request_playback(Intent::PlayFrom(start));
    }

    pub(crate) fn confirm_adjust_time(&mut self, tx: &mut Tx) {
        let len = self.open_audio_length();
        let Some(draft) = self.adjust_time_draft.as_ref() else {
            return;
        };
        if draft.time_edit.text.trim() == draft.initial_time_text {
            self.dismiss_dialog(tx);
            return;
        }
        let start = match parse_timestamp_input(&draft.time_edit.text, len) {
            Ok(start) => start,
            Err(error) => {
                if let Some(draft) = self.adjust_time_draft.as_mut() {
                    draft.error = Some(error.japanese().to_owned());
                }
                tx.focus_when_shown("adjust-time-input", true);
                tx.instant();
                return;
            }
        };
        let row = draft.row;
        let span = shifted_row_span(draft.original_span, start, len);
        if let Some(current) = self.edited.row(row).map(|entry| entry.span)
            && span != current
        {
            let _ = self.push_edit_op(EditOp::SetRowSpan { row, span });
        }
        self.dismiss_dialog(tx);
    }

    fn insert_dialog_composing(&self) -> bool {
        self.insert_draft.as_ref().is_some_and(|draft| {
            draft.body_edit.is_composing()
                || draft.time_edit.is_composing()
                || draft.new_speaker_edit.is_composing()
        })
    }

    pub(crate) fn insert_row_key(&mut self, ev: &KeyEvent, tx: &mut Tx) -> bool {
        let start = self.insert_preview_start();
        if self.edit_playback_key_with_start(ev, tx, Some(start)) {
            return true;
        }
        if self.insert_dialog_composing() {
            return matches!(ev.key, Key::Enter | Key::Escape);
        }
        if ev.mods.cmd || ev.mods.ctrl || ev.mods.alt || ev.mods.logo || ev.mods.shift {
            return false;
        }
        match ev.key {
            Key::Enter => {
                self.confirm_insert_row(tx);
                true
            }
            Key::Escape => {
                self.dismiss_dialog(tx);
                true
            }
            _ => false,
        }
    }

    pub(crate) fn insert_new_speaker_key(&mut self, ev: &KeyEvent, tx: &mut Tx) -> bool {
        let start = self.insert_preview_start();
        if self.edit_playback_key_with_start(ev, tx, Some(start)) {
            return true;
        }
        if self.insert_dialog_composing() {
            return matches!(ev.key, Key::Enter | Key::Escape);
        }
        if ev.mods.cmd || ev.mods.ctrl || ev.mods.alt || ev.mods.logo || ev.mods.shift {
            return false;
        }
        match ev.key {
            Key::Enter => {
                self.add_speaker_in_insert_dialog(tx);
                true
            }
            Key::Escape => {
                self.dismiss_dialog(tx);
                true
            }
            _ => false,
        }
    }

    pub(crate) fn adjust_time_key(&mut self, ev: &KeyEvent, tx: &mut Tx) -> bool {
        let start = self.adjust_preview_start();
        if self.edit_playback_key_with_start(ev, tx, Some(start)) {
            return true;
        }
        let composing = self
            .adjust_time_draft
            .as_ref()
            .is_some_and(|draft| draft.time_edit.is_composing());
        if composing {
            return matches!(ev.key, Key::Enter | Key::Escape);
        }
        if ev.mods.cmd || ev.mods.ctrl || ev.mods.alt || ev.mods.logo || ev.mods.shift {
            return false;
        }
        match ev.key {
            Key::Enter => {
                self.confirm_adjust_time(tx);
                true
            }
            Key::Escape => {
                self.dismiss_dialog(tx);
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
        if self.edit_playback_key(ev, tx) {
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
