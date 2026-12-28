use umayado_ui_model::vocabulary::{MAX_LINE_BYTES, Term};

use super::*;

impl UiState {
    pub(crate) fn vocabulary_edit_mut(&mut self, index: usize) -> Option<&mut TextEdit> {
        self.vocabulary_edits.get_mut(index)
    }

    fn reset_vocabulary_edits(&mut self) {
        self.vocabulary_edits = self
            .sessions
            .vocabulary()
            .terms()
            .iter()
            .map(|term| TextEdit::new(term.encode_line()))
            .collect();
    }

    fn vocabulary_term_key(term: &Term) -> String {
        term.written().to_ascii_lowercase()
    }

    fn reconcile_vocabulary_edits(
        &mut self,
        previous: &Vocabulary,
        old_edits: Vec<TextEdit>,
        canonical_keys: &[String],
    ) {
        let terms = self.sessions.vocabulary().terms();
        let old_terms = previous.terms();
        let mut next = Vec::with_capacity(terms.len());
        for term in terms {
            let key = Self::vocabulary_term_key(term);
            let found = old_terms
                .iter()
                .position(|old| Self::vocabulary_term_key(old) == key);
            if let Some(index) = found {
                let mut edit = old_edits
                    .get(index)
                    .cloned()
                    .unwrap_or_else(|| TextEdit::new(term.encode_line()));
                let canonical = edit.text == old_terms[index].encode_line();
                if canonical || canonical_keys.iter().any(|changed| changed == &key) {
                    edit.replace_text(term.encode_line());
                }
                next.push(edit);
            } else {
                next.push(TextEdit::new(term.encode_line()));
            }
        }
        self.vocabulary_edits = next;
    }

    fn save_vocabulary_change(
        &mut self,
        vocabulary: Vocabulary,
        canonical_keys: &[String],
    ) -> bool {
        let previous = self.sessions.vocabulary().clone();
        let old_edits = self.vocabulary_edits.clone();
        match self.sessions.save_vocabulary(vocabulary) {
            Ok(()) => {
                self.reconcile_vocabulary_edits(&previous, old_edits, canonical_keys);
                true
            }
            Err(error) => {
                self.reconcile_vocabulary_edits(&previous, old_edits, &[]);
                self.vocabulary_error = Some(format!("用語を保存できませんでした: {error}"));
                false
            }
        }
    }

    fn vocabulary_has_pending_invalid(&self) -> bool {
        let vocabulary = self.sessions.vocabulary();
        let row_pending = vocabulary.terms().iter().enumerate().any(|(index, term)| {
            self.vocabulary_edits
                .get(index)
                .is_some_and(|edit| edit.text != term.encode_line())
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

    fn clear_vocabulary_error_when_resolved(&mut self) {
        if !self.vocabulary_has_pending_invalid() {
            self.vocabulary_error = None;
        }
    }

    pub(crate) fn commit_vocabulary_edit(&mut self, index: usize) {
        let Some(text) = self
            .vocabulary_edits
            .get(index)
            .map(|edit| edit.text.clone())
        else {
            return;
        };
        let term = match Term::parse(&text) {
            Ok(term) => term,
            Err(error) => {
                self.vocabulary_error = Some(error.japanese().to_owned());
                return;
            }
        };
        let mut vocabulary = self.sessions.vocabulary().clone();
        match vocabulary.replace(index, term) {
            Ok(()) => {
                let key = vocabulary
                    .terms()
                    .get(index)
                    .map(Self::vocabulary_term_key)
                    .into_iter()
                    .collect::<Vec<_>>();
                if self.save_vocabulary_change(vocabulary, &key) {
                    self.clear_vocabulary_error_when_resolved();
                }
            }
            Err(error) => self.vocabulary_error = Some(error.japanese().to_owned()),
        }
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
        let mut vocabulary = self.sessions.vocabulary().clone();
        match vocabulary.add(term) {
            Ok(()) => {
                let key = vocabulary
                    .terms()
                    .last()
                    .map(Self::vocabulary_term_key)
                    .into_iter()
                    .collect::<Vec<_>>();
                if self.save_vocabulary_change(vocabulary, &key) {
                    self.vocabulary_add_edit.replace_text("");
                    self.clear_vocabulary_error_when_resolved();
                }
            }
            Err(error) => self.vocabulary_error = Some(error.japanese().to_owned()),
        }
    }

    pub(crate) fn remove_vocabulary_term(&mut self, index: usize) {
        let mut vocabulary = self.sessions.vocabulary().clone();
        match vocabulary.remove(index) {
            Ok(_) => {
                if self.save_vocabulary_change(vocabulary, &[]) {
                    self.clear_vocabulary_error_when_resolved();
                }
            }
            Err(error) => self.vocabulary_error = Some(error.japanese().to_owned()),
        }
    }

    pub(crate) fn vocabulary_edit_key(&mut self, index: usize, ev: &KeyEvent, tx: &mut Tx) -> bool {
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
                self.commit_vocabulary_edit(index);
                tx.instant();
                true
            }
            Key::Escape => {
                self.reset_vocabulary_edits();
                self.vocabulary_error = None;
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
                self.vocabulary_error = None;
                tx.instant();
                true
            }
            _ => false,
        }
    }

    pub(crate) fn vocabulary_edit_blurred(&mut self, index: usize, tx: &mut Tx) {
        let composing = self
            .vocabulary_edits
            .get(index)
            .is_some_and(TextEdit::is_composing);
        if !composing {
            self.commit_vocabulary_edit(index);
            tx.instant();
        }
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
    if vocabulary.is_empty() {
        rows = rows.child(
            text("登録された用語はありません。")
                .key("vocabulary-empty")
                .font(TextStyle::new(12.0, 400.0))
                .color(color(t.ink_secondary))
                .py(8.0),
        );
    }
    for index in 0..vocabulary.len() {
        let Some(edit) = s.vocabulary_edits.get(index) else {
            continue;
        };
        let input = text_input(edit, TextStyle::new(13.0, 500.0).lh(18.0))
            .key(format!("vocabulary-term-{index}"))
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
            .on_edit_opt(move |state: &mut UiState| state.vocabulary_edit_mut(index))
            .on_input_key(move |state: &mut UiState, ev, tx| {
                state.vocabulary_edit_key(index, ev, tx)
            })
            .on_focus_change(move |state: &mut UiState, focused, tx| {
                if !focused {
                    state.vocabulary_edit_blurred(index, tx);
                }
            });
        let remove = flat_button(
            &format!("vocabulary-remove-{index}"),
            "削除",
            t.bg_chrome,
            t.ink_primary,
            &t,
            resolved,
            text_style(CONTROL_FONT),
        )
        .on_press(move |state: &mut UiState, tx: &mut Tx| {
            state.remove_vocabulary_term(index);
            tx.instant();
        });
        rows = rows.child(
            row()
                .key(format!("vocabulary-row-{index}"))
                .w_full()
                .items_center()
                .gap(8.0)
                .py(4.0)
                .child(input)
                .child(remove),
        );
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
