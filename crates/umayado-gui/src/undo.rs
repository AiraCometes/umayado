use rune::{Color, Cursor, El, TextStyle, Tx, el, row, text};
use umayado_ui_model::jobs::Place;
use umayado_ui_model::shelf::UndoAction;
use umayado_ui_model::theme::ResolvedTheme;

use super::*;

pub(crate) struct UndoNote {
    pub(crate) message: String,
    pub(crate) action: UndoAction,
    pub(crate) deadline: Instant,
    pub(crate) place: Option<Place>,
}

pub(crate) fn note_el(s: &UiState, resolved: &ResolvedTheme) -> Option<El> {
    let note = s.undo_note.as_ref()?;
    let t = resolved.tokens;
    Some(
        row()
            .key("undo-note")
            .role("status")
            .pin(Some(8.0), None, Some(8.0), Some(8.0))
            .max_w(330.0)
            .h(34.0)
            .pl(11.0)
            .pr(5.0)
            .gap(8.0)
            .items_center()
            .fill(color(t.bg_elevated))
            .border(1.0, color(t.border_strong))
            .radius(4.0)
            .child(
                text(note.message.clone())
                    .font(TextStyle::new(12.0, 400.0).lh(18.0))
                    .color(color(t.ink_primary))
                    .grow(1.0)
                    .min_w(0.0)
                    .truncate_fade(),
            )
            .child(
                el().key("undo-action")
                    .role("button")
                    .label("元に戻す")
                    .focusable(true)
                    .cursor(Cursor::Pointer)
                    .h(24.0)
                    .px(7.0)
                    .center()
                    .radius(3.0)
                    .fill(Color::TRANSPARENT)
                    .hover_fill(color(t.hover_surface()))
                    .press_fill(color(t.press_surface()))
                    .focus_ring(2.0, -2.0, color(t.focus_ring))
                    .on_press(|state: &mut UiState, tx: &mut Tx| state.apply_undo(tx))
                    .child(
                        text("元に戻す")
                            .font(TextStyle::new(12.0, 600.0).lh(18.0))
                            .color(color(t.accent_primary)),
                    ),
            ),
    )
}

impl UiState {
    fn set_undo_note(&mut self, message: &str, action: UndoAction) {
        self.undo_note = Some(UndoNote {
            message: message.to_owned(),
            action,
            deadline: Instant::now() + Duration::from_secs(8),
            place: None,
        });
    }

    pub(crate) fn set_take_out_note(&mut self, id: &SessionId, place: Place) {
        self.undo_note = Some(UndoNote {
            message: "キューから外しました".to_owned(),
            action: UndoAction::TakeOut { id: id.clone() },
            deadline: Instant::now() + Duration::from_secs(8),
            place: Some(place),
        });
    }

    fn undo_note_holds(&self, note: &UndoNote) -> bool {
        if !note.action.applicable(self.sessions.labels()) {
            return false;
        }
        let id = note.action.session_id();
        if !self
            .sessions
            .sessions()
            .iter()
            .any(|stored| &stored.id == id)
        {
            return false;
        }
        match &note.action {
            UndoAction::Archive { archived: true, .. } => self.jobs.standing(id).is_none(),
            UndoAction::TakeOut { .. } => note.place.is_some() && self.jobs.standing(id).is_none(),
            UndoAction::Archive {
                archived: false, ..
            }
            | UndoAction::Label { .. } => true,
        }
    }

    fn set_archived(&mut self, id: &SessionId, archived: bool) -> Result<bool, String> {
        if archived && self.jobs.standing(id).is_some() {
            return Ok(false);
        }
        self.sessions
            .update_now(id, |session| session.archived = archived)?;
        Ok(true)
    }

    pub(crate) fn archive_session(&mut self, id: &SessionId) {
        match self.set_archived(id, true) {
            Err(error) => self.transient_error = Some(error),
            Ok(false) => {}
            Ok(true) => {
                self.bump_shelf();
                self.flow.invalidate_rest();
                self.sync_shelf_focus();
                self.set_undo_note(
                    "アーカイブしました",
                    UndoAction::Archive {
                        id: id.clone(),
                        archived: false,
                    },
                );
            }
        }
    }

    pub(crate) fn unarchive_session(&mut self, id: &SessionId) {
        match self.set_archived(id, false) {
            Err(error) => self.transient_error = Some(error),
            Ok(_) => {
                self.bump_shelf();
                self.flow.invalidate_rest();
                self.sync_shelf_focus();
                self.set_undo_note(
                    "アーカイブから戻しました",
                    UndoAction::Archive {
                        id: id.clone(),
                        archived: true,
                    },
                );
            }
        }
    }

    pub(crate) fn apply_undo(&mut self, tx: &mut Tx) {
        let Some(note) = self.undo_note.take() else {
            return;
        };
        if !self.undo_note_holds(&note) {
            tx.instant();
            return;
        }
        match note.action {
            UndoAction::Archive { id, archived } => match self.set_archived(&id, archived) {
                Err(error) => self.transient_error = Some(error),
                Ok(false) => {}
                Ok(true) => {
                    self.bump_shelf();
                    self.flow.invalidate_rest();
                    self.sync_shelf_focus();
                    self.focus_session_list(tx);
                }
            },
            UndoAction::Label { id, previous } => {
                match self
                    .sessions
                    .update_now(&id, |session| session.label = previous)
                {
                    Err(error) => self.transient_error = Some(error),
                    Ok(_) => {
                        self.bump_shelf();
                        self.flow.invalidate_rest();
                        self.sync_shelf_focus();
                        self.focus_session_list(tx);
                    }
                }
            }
            UndoAction::TakeOut { id } => {
                if let Some(place) = note.place {
                    self.put_back_waiting(id, &place);
                    self.focus_session_list(tx);
                }
            }
        }
        tx.instant();
    }

    pub(crate) fn set_session_label(&mut self, id: &SessionId, label: LabelId) {
        if self.sessions.labels_are_unreadable() {
            self.transient_error =
                Some("ラベルを読み込めませんでした。ラベルは変更できません。".to_owned());
            return;
        }
        let old = self
            .sessions
            .sessions()
            .iter()
            .find(|stored| &stored.id == id)
            .map(|stored| stored.session.label);
        if old == Some(label) {
            return;
        }
        let was_visible = self.shelf_view_cached().shown.contains(id);
        let old_exists = old.is_some_and(|old| self.sessions.labels().contains(&old));
        let new_name = self.sessions.labels().name_of(&label).to_owned();
        match self
            .sessions
            .update_now(id, |session| session.label = label)
        {
            Err(error) => self.transient_error = Some(error),
            Ok(_) => {
                self.bump_shelf();
                self.flow.invalidate_rest();
                self.sync_shelf_focus();
                let still_visible = self.shelf_view_cached().shown.contains(id);
                if was_visible
                    && !still_visible
                    && let Some(previous) = old
                    && old_exists
                {
                    self.set_undo_note(
                        &format!("ラベルを「{new_name}」にしました"),
                        UndoAction::Label {
                            id: id.clone(),
                            previous,
                        },
                    );
                }
            }
        }
    }

    pub(super) fn drop_stale_undo_note(&mut self) -> bool {
        let holds = self
            .undo_note
            .as_ref()
            .is_some_and(|note| self.undo_note_holds(note));
        if holds {
            false
        } else {
            self.undo_note.take().is_some()
        }
    }

    pub(super) fn poll_undo_note(&mut self, tx: &mut Tx) -> bool {
        if self.drop_stale_undo_note() {
            return true;
        }
        if let Some(note) = &self.undo_note {
            let wall_now = Instant::now();
            let remaining = note.deadline.saturating_duration_since(wall_now);
            if remaining.is_zero() {
                self.undo_note = None;
                true
            } else {
                tx.wake_after(remaining);
                false
            }
        } else {
            false
        }
    }
}
