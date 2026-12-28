use umayado_ui_model::vocabulary::{MAX_LINE_BYTES, Term};

use super::*;
use crate::sessions::VocabularySaveOutcome;

const CONFLICT_PREFIX: &str = "用語が別の画面で変更されています。";

#[derive(Clone, Debug)]
pub(super) struct VocabularyConflict {
    current: Option<String>,
}

#[derive(Clone, Debug)]
pub(super) struct VocabularyRowState {
    pub(super) id: u64,
    term_key: Option<String>,
    conflict: Option<VocabularyConflict>,
}

enum VocabularySaveAttempt {
    Saved,
    Conflict,
    Failed,
}

fn vocabulary_term_key(term: &Term) -> String {
    term.written().to_ascii_lowercase()
}

pub(super) fn initial_vocabulary_rows(
    vocabulary: &Vocabulary,
) -> (Vec<TextEdit>, Vec<VocabularyRowState>) {
    let edits = vocabulary
        .terms()
        .iter()
        .map(|term| TextEdit::new(term.encode_line()))
        .collect();
    let rows = vocabulary
        .terms()
        .iter()
        .enumerate()
        .map(|(index, term)| VocabularyRowState {
            id: index as u64,
            term_key: Some(vocabulary_term_key(term)),
            conflict: None,
        })
        .collect();
    (edits, rows)
}

fn conflict_error_message(lines: &[Option<String>]) -> String {
    let details = lines
        .iter()
        .map(|line| match line {
            Some(line) => format!("現在の内容: {line}"),
            None => "現在の内容: 削除または名前が変更されています".to_owned(),
        })
        .collect::<Vec<_>>()
        .join(" / ");
    format!("{CONFLICT_PREFIX}{details}。下書きは保持しています。")
}

impl UiState {
    fn row_index(&self, row_id: u64) -> Option<usize> {
        self.vocabulary_rows.iter().position(|row| row.id == row_id)
    }

    fn vocabulary_edit_mut_by_row(&mut self, row_id: u64) -> Option<&mut TextEdit> {
        let index = self.row_index(row_id)?;
        self.vocabulary_edits.get_mut(index)
    }

    fn show_conflict_error(&mut self) -> bool {
        let lines = self
            .vocabulary_rows
            .iter()
            .filter_map(|row| {
                row.conflict
                    .as_ref()
                    .map(|conflict| conflict.current.clone())
            })
            .collect::<Vec<_>>();
        if lines.is_empty() {
            return false;
        }
        self.vocabulary_error = Some(conflict_error_message(&lines));
        true
    }

    fn set_conflict_error_for_key(&mut self, key: &str) {
        let current = self
            .sessions
            .vocabulary()
            .terms()
            .iter()
            .find(|term| vocabulary_term_key(term) == key)
            .map(Term::encode_line);
        self.vocabulary_error = Some(conflict_error_message(&[current]));
    }

    fn mark_row_conflict(&mut self, row_id: u64) {
        let Some(index) = self.row_index(row_id) else {
            return;
        };
        if self.vocabulary_rows[index].conflict.is_some() {
            return;
        }
        let vocabulary = self.sessions.vocabulary();
        let draft_key = self
            .vocabulary_edits
            .get(index)
            .and_then(|edit| Term::parse(&edit.text).ok())
            .map(|term| vocabulary_term_key(&term));
        let term_key = self.vocabulary_rows[index].term_key.clone();
        let current = draft_key
            .and_then(|key| {
                vocabulary
                    .terms()
                    .iter()
                    .find(|term| vocabulary_term_key(term) == key)
                    .map(Term::encode_line)
            })
            .or_else(|| {
                term_key.and_then(|key| {
                    vocabulary
                        .terms()
                        .iter()
                        .find(|term| vocabulary_term_key(term) == key)
                        .map(Term::encode_line)
                })
            });
        self.vocabulary_rows[index].conflict = Some(VocabularyConflict { current });
    }

    fn reconcile_vocabulary_rows(
        &mut self,
        previous: &Vocabulary,
        saved_row: Option<u64>,
        discarded_row: Option<u64>,
    ) {
        let current = self.sessions.vocabulary().clone();
        let old_edits = std::mem::take(&mut self.vocabulary_edits);
        let old_rows = std::mem::take(&mut self.vocabulary_rows);
        let mut next_id = self.vocabulary_next_row_id;
        let mut claimed = vec![false; current.terms().len()];
        let mut next_edits = Vec::with_capacity(current.terms().len());
        let mut next_rows = Vec::with_capacity(current.terms().len());

        for (old_index, row) in old_rows.into_iter().enumerate() {
            if Some(row.id) == discarded_row {
                continue;
            }
            let mut edit = old_edits
                .get(old_index)
                .cloned()
                .unwrap_or_else(|| TextEdit::new(""));
            let draft = Term::parse(&edit.text).ok();
            let old_term = row.term_key.as_deref().and_then(|key| {
                previous
                    .terms()
                    .iter()
                    .find(|term| vocabulary_term_key(term) == key)
            });
            let current_for_key = row.term_key.as_deref().and_then(|key| {
                current
                    .terms()
                    .iter()
                    .position(|term| vocabulary_term_key(term) == key)
            });
            let mut conflict = row.conflict.clone();
            let mut target_index = None;
            if Some(row.id) == saved_row {
                if let Some(draft_term) = &draft {
                    let draft_key = vocabulary_term_key(draft_term);
                    if let Some(index) = current.terms().iter().position(|term| {
                        vocabulary_term_key(term) == draft_key && term == draft_term
                    }) {
                        target_index = Some(index);
                        edit.replace_text(current.terms()[index].encode_line());
                        conflict = None;
                    }
                }
                if target_index.is_none()
                    && let Some(index) = current_for_key
                {
                    target_index = Some(index);
                    edit.replace_text(current.terms()[index].encode_line());
                    conflict = None;
                }
            } else {
                match current_for_key {
                    Some(index) => {
                        let new_term = &current.terms()[index];
                        let clean = old_term.is_some_and(|term| edit.text == term.encode_line());
                        if clean {
                            edit.replace_text(new_term.encode_line());
                            conflict = None;
                        } else if !old_term.is_some_and(|term| *term == *new_term) {
                            conflict = Some(VocabularyConflict {
                                current: Some(new_term.encode_line()),
                            });
                        }
                        target_index = Some(index);
                    }
                    None => {
                        let clean = old_term.is_some_and(|term| edit.text == term.encode_line());
                        if !clean {
                            let current_line = draft.as_ref().and_then(|draft_term| {
                                let key = vocabulary_term_key(draft_term);
                                current
                                    .terms()
                                    .iter()
                                    .find(|term| vocabulary_term_key(term) == key)
                                    .map(Term::encode_line)
                            });
                            let conflict = conflict.or(Some(VocabularyConflict {
                                current: current_line,
                            }));
                            next_edits.push(edit);
                            next_rows.push(VocabularyRowState {
                                id: row.id,
                                term_key: None,
                                conflict,
                            });
                        }
                        continue;
                    }
                }
            }
            let Some(index) = target_index else {
                let current_line = draft.as_ref().and_then(|draft_term| {
                    let key = vocabulary_term_key(draft_term);
                    current
                        .terms()
                        .iter()
                        .find(|term| vocabulary_term_key(term) == key)
                        .map(Term::encode_line)
                });
                let conflict = conflict.or(Some(VocabularyConflict {
                    current: current_line,
                }));
                next_edits.push(edit);
                next_rows.push(VocabularyRowState {
                    id: row.id,
                    term_key: None,
                    conflict,
                });
                continue;
            };
            if !claimed[index] {
                claimed[index] = true;
                next_edits.push(edit);
                next_rows.push(VocabularyRowState {
                    id: row.id,
                    term_key: Some(vocabulary_term_key(&current.terms()[index])),
                    conflict,
                });
            } else if conflict.is_some() || edit.text != current.terms()[index].encode_line() {
                next_edits.push(edit);
                next_rows.push(VocabularyRowState {
                    id: row.id,
                    term_key: None,
                    conflict,
                });
            }
        }

        for (index, term) in current.terms().iter().enumerate() {
            if claimed[index] {
                continue;
            }
            let id = next_id;
            next_id += 1;
            next_edits.push(TextEdit::new(term.encode_line()));
            next_rows.push(VocabularyRowState {
                id,
                term_key: Some(vocabulary_term_key(term)),
                conflict: None,
            });
        }
        self.vocabulary_edits = next_edits;
        self.vocabulary_rows = next_rows;
        self.vocabulary_next_row_id = next_id;
    }

    fn pending_validation_error(&self) -> Option<String> {
        let vocabulary = self.sessions.vocabulary();
        for (index, row) in self.vocabulary_rows.iter().enumerate() {
            let Some(edit) = self.vocabulary_edits.get(index) else {
                continue;
            };
            match &row.term_key {
                Some(key) => {
                    let Some(term_index) = vocabulary
                        .terms()
                        .iter()
                        .position(|term| vocabulary_term_key(term) == *key)
                    else {
                        continue;
                    };
                    if edit.text == vocabulary.terms()[term_index].encode_line() {
                        continue;
                    }
                    match Term::parse(&edit.text) {
                        Err(error) => return Some(error.japanese().to_owned()),
                        Ok(term) => {
                            let mut next = vocabulary.clone();
                            if let Err(error) = next.replace(term_index, term) {
                                return Some(error.japanese().to_owned());
                            }
                        }
                    }
                }
                None => {
                    if edit.text.is_empty() {
                        continue;
                    }
                    match Term::parse(&edit.text) {
                        Err(error) => return Some(error.japanese().to_owned()),
                        Ok(term) => {
                            let mut next = vocabulary.clone();
                            if let Err(error) = next.add(term) {
                                return Some(error.japanese().to_owned());
                            }
                        }
                    }
                }
            }
        }
        if !self.vocabulary_add_edit.text.is_empty() {
            match Term::parse(&self.vocabulary_add_edit.text) {
                Err(error) => return Some(error.japanese().to_owned()),
                Ok(term) => {
                    let mut next = vocabulary.clone();
                    if let Err(error) = next.add(term) {
                        return Some(error.japanese().to_owned());
                    }
                }
            }
        }
        None
    }

    fn vocabulary_has_pending_invalid(&self) -> bool {
        let vocabulary = self.sessions.vocabulary();
        let row_pending =
            self.vocabulary_rows
                .iter()
                .enumerate()
                .any(|(index, row)| match &row.term_key {
                    Some(key) => match vocabulary
                        .terms()
                        .iter()
                        .find(|term| vocabulary_term_key(term) == *key)
                    {
                        Some(term) => self
                            .vocabulary_edits
                            .get(index)
                            .is_some_and(|edit| edit.text != term.encode_line()),
                        None => true,
                    },
                    None => true,
                });
        let add_pending = if self.vocabulary_add_edit.text.is_empty() {
            false
        } else {
            match Term::parse(&self.vocabulary_add_edit.text) {
                Err(_) => true,
                Ok(term) => vocabulary.clone().add(term).is_err(),
            }
        };
        row_pending || add_pending
    }

    fn refresh_vocabulary_error_after_save(&mut self) {
        if self.show_conflict_error() {
            return;
        }
        if self
            .vocabulary_error
            .as_deref()
            .is_some_and(|error| error.starts_with(CONFLICT_PREFIX))
        {
            self.vocabulary_error = self.pending_validation_error();
        } else if !self.vocabulary_has_pending_invalid() {
            self.vocabulary_error = None;
        }
    }

    fn refresh_vocabulary_error_after_escape(&mut self) {
        if self.show_conflict_error() {
            return;
        }
        self.vocabulary_error = self.pending_validation_error();
    }

    fn save_vocabulary_attempt(
        &mut self,
        desired: Vocabulary,
        saved_row: Option<u64>,
        discarded_row: Option<u64>,
        conflict_row: Option<u64>,
        conflict_key: Option<String>,
    ) -> VocabularySaveAttempt {
        let previous = self.sessions.vocabulary().clone();
        match self.sessions.save_vocabulary_checked(desired) {
            Ok(VocabularySaveOutcome::Written) => {
                self.reconcile_vocabulary_rows(&previous, saved_row, discarded_row);
                self.refresh_vocabulary_error_after_save();
                VocabularySaveAttempt::Saved
            }
            Ok(VocabularySaveOutcome::Conflict) => {
                self.reconcile_vocabulary_rows(&previous, None, None);
                if let Some(row_id) = conflict_row.or(saved_row) {
                    self.mark_row_conflict(row_id);
                }
                if let Some(key) = conflict_key {
                    self.set_conflict_error_for_key(&key);
                } else if !self.show_conflict_error() {
                    self.vocabulary_error = Some(conflict_error_message(&[None]));
                }
                VocabularySaveAttempt::Conflict
            }
            Err(error) => {
                self.vocabulary_error = Some(format!("用語を保存できませんでした: {error}"));
                VocabularySaveAttempt::Failed
            }
        }
    }

    fn commit_vocabulary_row(&mut self, row_id: u64, explicit: bool) {
        let Some(index) = self.row_index(row_id) else {
            return;
        };
        let text = self
            .vocabulary_edits
            .get(index)
            .map(|edit| edit.text.clone())
            .unwrap_or_default();
        let term_key = self.vocabulary_rows[index].term_key.clone();
        let blocked = self.vocabulary_rows[index].conflict.is_some() || term_key.is_none();
        if !explicit && blocked {
            if self.vocabulary_rows[index].conflict.is_none() {
                self.mark_row_conflict(row_id);
            }
            self.show_conflict_error();
            return;
        }
        let term = match Term::parse(&text) {
            Ok(term) => term,
            Err(error) => {
                self.vocabulary_error = Some(error.japanese().to_owned());
                return;
            }
        };
        let mut vocabulary = self.sessions.vocabulary().clone();
        let parsed_key = vocabulary_term_key(&term);
        let replace_index = term_key.as_deref().and_then(|key| {
            vocabulary
                .terms()
                .iter()
                .position(|candidate| vocabulary_term_key(candidate) == key)
        });
        let replaced = if let Some(replace_index) = replace_index {
            vocabulary.replace(replace_index, term)
        } else {
            if let Some(existing) = vocabulary
                .terms()
                .iter()
                .find(|candidate| vocabulary_term_key(candidate) == parsed_key)
            {
                self.vocabulary_rows[index].conflict = Some(VocabularyConflict {
                    current: Some(existing.encode_line()),
                });
                self.show_conflict_error();
                return;
            }
            vocabulary.add(term)
        };
        if let Err(error) = replaced {
            self.vocabulary_error = Some(error.japanese().to_owned());
            return;
        }
        let _ = self.save_vocabulary_attempt(vocabulary, Some(row_id), None, Some(row_id), None);
    }

    pub(crate) fn commit_vocabulary_add(&mut self) {
        let text = self.vocabulary_add_edit.text.clone();
        let term = match Term::parse(&text) {
            Ok(term) => term,
            Err(error) => {
                self.vocabulary_error = Some(error.japanese().to_owned());
                return;
            }
        };
        let key = vocabulary_term_key(&term);
        let mut vocabulary = self.sessions.vocabulary().clone();
        if let Err(error) = vocabulary.add(term) {
            self.vocabulary_error = Some(error.japanese().to_owned());
            return;
        }
        if matches!(
            self.save_vocabulary_attempt(vocabulary, None, None, None, Some(key)),
            VocabularySaveAttempt::Saved
        ) {
            self.vocabulary_add_edit.replace_text("");
            self.refresh_vocabulary_error_after_save();
        }
    }

    fn vocabulary_conflict_confirms_latest(&self, index: usize) -> bool {
        let Some(row) = self.vocabulary_rows.get(index) else {
            return false;
        };
        let Some(conflict) = row.conflict.as_ref() else {
            return false;
        };
        let Some(term_key) = row.term_key.as_deref() else {
            return false;
        };
        let Some(latest) = self
            .sessions
            .vocabulary()
            .terms()
            .iter()
            .find(|term| vocabulary_term_key(term) == term_key)
            .map(Term::encode_line)
        else {
            return false;
        };
        conflict.current.as_deref() == Some(latest.as_str())
            && self
                .vocabulary_edits
                .get(index)
                .is_some_and(|edit| edit.text == latest)
    }

    pub(super) fn remove_vocabulary_row(&mut self, row_id: u64) {
        let Some(index) = self.row_index(row_id) else {
            return;
        };
        if self.vocabulary_rows[index].conflict.is_some()
            && !self.vocabulary_conflict_confirms_latest(index)
        {
            self.show_conflict_error();
            return;
        }
        let term_key = self.vocabulary_rows[index].term_key.clone();
        let Some(term_key) = term_key else {
            self.vocabulary_edits.remove(index);
            self.vocabulary_rows.remove(index);
            self.refresh_vocabulary_error_after_escape();
            return;
        };
        let current = self.sessions.vocabulary().clone();
        let Some(term_index) = current
            .terms()
            .iter()
            .position(|term| vocabulary_term_key(term) == term_key)
        else {
            self.vocabulary_edits.remove(index);
            self.vocabulary_rows.remove(index);
            self.refresh_vocabulary_error_after_escape();
            return;
        };
        let mut desired = current;
        if let Err(error) = desired.remove(term_index) {
            self.vocabulary_error = Some(error.japanese().to_owned());
            return;
        }
        let _ = self.save_vocabulary_attempt(desired, None, Some(row_id), Some(row_id), None);
    }

    fn reset_vocabulary_row(&mut self, row_id: u64) {
        let Some(index) = self.row_index(row_id) else {
            return;
        };
        let canonical = self.vocabulary_rows[index]
            .term_key
            .as_deref()
            .and_then(|key| {
                self.sessions
                    .vocabulary()
                    .terms()
                    .iter()
                    .find(|term| vocabulary_term_key(term) == key)
            })
            .map(Term::encode_line);
        if let Some(canonical) = canonical {
            if let Some(edit) = self.vocabulary_edits.get_mut(index) {
                edit.replace_text(canonical);
            }
            self.vocabulary_rows[index].conflict = None;
        } else {
            self.vocabulary_edits.remove(index);
            self.vocabulary_rows.remove(index);
        }
        self.refresh_vocabulary_error_after_escape();
    }

    fn vocabulary_edit_key_row(&mut self, row_id: u64, ev: &KeyEvent, tx: &mut Tx) -> bool {
        let Some(index) = self.row_index(row_id) else {
            return true;
        };
        let composing = self
            .vocabulary_edits
            .get(index)
            .is_some_and(TextEdit::is_composing);
        if composing {
            return true;
        }
        if ev.mods.cmd || ev.mods.ctrl || ev.mods.alt || ev.mods.logo {
            return false;
        }
        match &ev.key {
            Key::Enter => {
                self.commit_vocabulary_row(row_id, true);
                tx.instant();
                true
            }
            Key::Escape => {
                self.reset_vocabulary_row(row_id);
                tx.instant();
                true
            }
            _ => false,
        }
    }

    pub(crate) fn vocabulary_add_key(&mut self, ev: &KeyEvent, tx: &mut Tx) -> bool {
        if self.vocabulary_add_edit.is_composing() {
            return true;
        }
        if ev.mods.cmd || ev.mods.ctrl || ev.mods.alt || ev.mods.logo {
            return false;
        }
        match &ev.key {
            Key::Enter => {
                self.commit_vocabulary_add();
                tx.instant();
                true
            }
            Key::Escape => {
                self.vocabulary_add_edit.replace_text("");
                self.refresh_vocabulary_error_after_escape();
                tx.instant();
                true
            }
            _ => false,
        }
    }

    fn vocabulary_edit_blurred_row(&mut self, row_id: u64, tx: &mut Tx) {
        let Some(index) = self.row_index(row_id) else {
            return;
        };
        let composing = self
            .vocabulary_edits
            .get(index)
            .is_some_and(TextEdit::is_composing);
        if composing {
            return;
        }
        let Some(row) = self.vocabulary_rows.get(index) else {
            return;
        };
        let blocked = row.conflict.is_some() || row.term_key.is_none();
        let unchanged = row
            .term_key
            .as_deref()
            .and_then(|key| {
                self.sessions
                    .vocabulary()
                    .terms()
                    .iter()
                    .find(|term| vocabulary_term_key(term) == key)
            })
            .is_some_and(|term| {
                self.vocabulary_edits
                    .get(index)
                    .is_some_and(|edit| edit.text == term.encode_line())
            });
        if blocked {
            if self.vocabulary_rows[index].conflict.is_none() {
                self.mark_row_conflict(row_id);
            }
            self.show_conflict_error();
            tx.instant();
            return;
        }
        if !unchanged {
            self.commit_vocabulary_row(row_id, false);
        }
        tx.instant();
    }

    pub(crate) fn clear_vocabulary_errors(&mut self, tx: &mut Tx) {
        self.vocabulary_error = None;
        self.sessions.clear_vocabulary_notice();
        tx.instant();
    }
}

pub(crate) fn vocabulary_settings_el(s: &UiState, resolved: &ResolvedTheme) -> El {
    let t = resolved.tokens;
    let vocabulary = s.sessions.vocabulary();
    let mut rows = col()
        .key("vocabulary-list")
        .w_full()
        .gap(2.0)
        .pt(12.0)
        .child(
            text(format!("登録済みの用語（{} 件）", vocabulary.len()))
                .font(TextStyle::new(12.0, 600.0))
                .color(color(t.ink_primary)),
        );
    if s.vocabulary_edits.is_empty() {
        rows = rows.child(
            text("登録された用語はありません。")
                .key("vocabulary-empty")
                .font(TextStyle::new(12.0, 400.0))
                .color(color(t.ink_secondary))
                .py(8.0),
        );
    }
    for index in 0..s.vocabulary_edits.len() {
        let Some(edit) = s.vocabulary_edits.get(index) else {
            continue;
        };
        let Some(row_state) = s.vocabulary_rows.get(index) else {
            continue;
        };
        let row_id = row_state.id;
        let input = text_input(edit, TextStyle::new(13.0, 500.0).lh(18.0))
            .key(format!("vocabulary-term-{row_id}"))
            .single_line()
            .label("用語と読み")
            .placeholder("用語=読み,読み", color(t.ink_muted))
            .max_len(MAX_LINE_BYTES)
            .color(color(t.ink_primary))
            .grow(1.0)
            .min_w(0.0)
            .h(30.0)
            .px(7.0)
            .align_y(Align::Center)
            .radius(4.0)
            .fill(color(t.bg_base))
            .border(1.0, color(t.border_strong))
            .focus_ring(2.0, 1.0, color(t.focus_ring))
            .on_edit_opt(move |state: &mut UiState| state.vocabulary_edit_mut_by_row(row_id))
            .on_input_key(move |state: &mut UiState, ev, tx| {
                state.vocabulary_edit_key_row(row_id, ev, tx)
            })
            .on_focus_change(move |state: &mut UiState, focused, tx| {
                if !focused {
                    state.vocabulary_edit_blurred_row(row_id, tx);
                }
            });
        let remove = flat_button(
            &format!("vocabulary-remove-{row_id}"),
            "削除",
            t.bg_chrome,
            t.ink_primary,
            &t,
            resolved,
            text_style(CONTROL_FONT),
        )
        .on_press(move |state: &mut UiState, tx: &mut Tx| {
            state.remove_vocabulary_row(row_id);
            tx.instant();
        });
        let mut row_column = col()
            .key(format!("vocabulary-row-{row_id}"))
            .w_full()
            .gap(2.0)
            .py(4.0)
            .child(
                row()
                    .w_full()
                    .items_center()
                    .gap(8.0)
                    .child(input)
                    .child(remove),
            );
        if let Some(conflict) = &row_state.conflict {
            let note = match (&conflict.current, &row_state.term_key) {
                (Some(line), Some(term_key)) => {
                    let rename_target = Term::parse(line)
                        .ok()
                        .is_some_and(|term| vocabulary_term_key(&term) != *term_key);
                    if rename_target {
                        format!(
                            "登録済み: {line}。別の名前で Enter を押すと登録、Esc で元の内容に戻します。"
                        )
                    } else {
                        format!("現在の内容: {line}。Enter で上書き、Esc で現在の内容に戻します。")
                    }
                }
                (Some(line), None) => {
                    format!(
                        "登録済み: {line}。別の名前で Enter を押すと登録、Esc で下書きを破棄します。"
                    )
                }
                (None, _) => {
                    "削除または改名されています。Enter で新規登録、Esc で下書きを破棄します。"
                        .to_owned()
                }
            };
            row_column = row_column.child(
                text(note)
                    .key(format!("vocabulary-current-{row_id}"))
                    .font(text_style(SMALL_FONT))
                    .color(color(t.danger))
                    .w_full()
                    .wrap(),
            );
        }
        rows = rows.child(row_column);
    }
    rows = rows.child(
        row()
            .key("vocabulary-add-row")
            .w_full()
            .items_center()
            .gap(8.0)
            .pt(12.0)
            .border_sides([1.0, 0.0, 0.0, 0.0], color(t.border_subtle))
            .child(
                text_input(&s.vocabulary_add_edit, TextStyle::new(13.0, 500.0))
                    .key("vocabulary-add-input")
                    .single_line()
                    .label("追加する用語")
                    .placeholder("用語=読み,読み", color(t.ink_muted))
                    .max_len(MAX_LINE_BYTES)
                    .color(color(t.ink_primary))
                    .grow(1.0)
                    .min_w(0.0)
                    .h(30.0)
                    .px(7.0)
                    .align_y(Align::Center)
                    .radius(4.0)
                    .fill(color(t.bg_base))
                    .border(1.0, color(t.border_strong))
                    .focus_ring(2.0, 1.0, color(t.focus_ring))
                    .on_edit(|state: &mut UiState| &mut state.vocabulary_add_edit)
                    .on_input_key(|state: &mut UiState, ev, tx| state.vocabulary_add_key(ev, tx)),
            )
            .child(
                flat_button(
                    "vocabulary-add-button",
                    "追加",
                    t.accent_primary,
                    t.accent_on_primary,
                    &t,
                    resolved,
                    text_style(CONTROL_FONT),
                )
                .on_press(|state: &mut UiState, tx: &mut Tx| {
                    state.commit_vocabulary_add();
                    tx.instant();
                }),
            ),
    );
    let notice = s.sessions.vocabulary_notice();
    let mut page = col()
        .key("vocabulary-settings")
        .w_full()
        .padding(28.0)
        .child(
            col()
                .key("vocabulary-heading")
                .w_full()
                .gap(4.0)
                .pb(10.0)
                .child(
                    text("用語")
                        .font(TextStyle::new(16.0, 600.0))
                        .color(color(t.ink_primary)),
                )
                .child(
                    text("登録した用語は次の認識に反映されます。用語の指定に対応しないモデルでは、要確認の候補として示します。進行中のセッションは作成時の用語のままです。用語を認識に使うと、行ごとの再生はできますが、単語の追従と話速のチェックが一部または全体で使えなくなります。")
                        .key("vocabulary-help")
                        .font(TextStyle::new(11.5, 400.0))
                        .color(color(t.ink_secondary))
                        .w_full()
                        .wrap(),
                ),
        );
    if let Some(error) = &s.vocabulary_error {
        page = page.child(
            row()
                .key("vocabulary-error-row")
                .w_full()
                .items_center()
                .gap(8.0)
                .pb(8.0)
                .child(
                    text(error.clone())
                        .key("vocabulary-error")
                        .font(text_style(SMALL_FONT))
                        .color(color(t.danger))
                        .grow(1.0)
                        .wrap(),
                ),
        );
    }
    if let Some(notice) = notice {
        page = page.child(
            row()
                .key("vocabulary-notice-row")
                .w_full()
                .items_center()
                .gap(8.0)
                .pb(8.0)
                .child(
                    text(notice)
                        .key("vocabulary-damaged-notice")
                        .font(text_style(SMALL_FONT))
                        .color(color(t.danger))
                        .grow(1.0)
                        .wrap(),
                ),
        );
    }
    if s.vocabulary_error.is_some() || s.sessions.vocabulary_notice().is_some() {
        page = page.child(
            flat_button(
                "vocabulary-clear-error",
                "エラーを消す",
                t.bg_chrome,
                t.ink_primary,
                &t,
                resolved,
                text_style(CONTROL_FONT),
            )
            .on_press(|state: &mut UiState, tx: &mut Tx| {
                state.clear_vocabulary_errors(tx);
            }),
        );
    }
    page.child(
        text("1 行に 1 用語。「用語=読み,読み」の形で読みを登録できます。")
            .key("vocabulary-format-note")
            .font(TextStyle::new(11.5, 400.0))
            .color(color(t.ink_secondary))
            .w_full()
            .pb(6.0),
    )
    .child(rows)
}
