use umayado_sessions::ReviewStatus;
use umayado_ui_model::review::{
    BaselineState, Finding, MarkerKind, QuickFix, ReviewItem, Suppression, SuppressionKey,
};

use super::*;

pub(crate) const ROW_REVIEW_LINE_HEIGHT_PX: f32 = 16.0;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct LastReviewDecision {
    pub(crate) row: RowId,
    pub(crate) keys: Vec<SuppressionKey>,
}

pub(crate) fn review_damage_notice(status: &ReviewStatus) -> Option<String> {
    match status {
        ReviewStatus::Clean => None,
        ReviewStatus::PartialDamage { damaged_lines } if *damaged_lines == 0 => {
            Some("確認状態の件数が一致しませんでした。読み込めた分のみ復元しました。".to_owned())
        }
        ReviewStatus::PartialDamage { damaged_lines } => Some(format!(
            "確認状態の一部が破損していました（{damaged_lines} 件）。読み込めた分のみ復元しました。"
        )),
        ReviewStatus::Unreadable(reason) => Some(format!(
            "確認状態のファイルが破損しているため読み込めませんでした: {reason}"
        )),
    }
}

impl UiState {
    pub(crate) fn load_review_for_session(&mut self, id: &SessionId) {
        self.review_last = None;
        match self.sessions.load_review(id) {
            Ok(loaded) => {
                self.review_store = loaded.store;
                self.review_damaged_notice = review_damage_notice(&loaded.status);
            }
            Err(error) => {
                self.transient_error = Some(error);
                self.review_store = ReviewStore::default();
                self.review_damaged_notice = None;
            }
        }
    }

    fn apply_review(&mut self, apply: impl FnOnce(&mut ReviewStore)) -> bool {
        if let Some(id) = self.open_session_id().cloned() {
            match self.sessions.update_review(&id, apply) {
                Ok(loaded) => {
                    self.review_store = loaded.store;
                    true
                }
                Err(error) => {
                    self.transient_error = Some(format!("確認状態を保存できませんでした: {error}"));
                    false
                }
            }
        } else {
            apply(&mut self.review_store);
            true
        }
    }

    pub(crate) fn review_step(&mut self, step: Step, tx: &mut Tx) {
        let from = self.selected.and_then(|row| {
            let at = self
                .edited
                .row(row)
                .map(|entry| entry.span.start())
                .or_else(|| self.review.item(row).map(|item| item.at))?;
            Some((at, row))
        });
        if let Some(row) = self.review.step(from, step) {
            self.review_go_to(row, tx);
        }
    }

    pub(crate) fn review_go_to(&mut self, row: RowId, tx: &mut Tx) {
        if self.edited.row(row).is_none() {
            return;
        }
        if self.row_edit.is_some() {
            self.commit_row_edit_no_tx();
        }
        let hidden = self
            .edited
            .row(row)
            .is_some_and(|entry| !self.speaker_filter.admits(&entry.speaker));
        if hidden {
            self.clear_speaker_filter();
        }
        if self.edited.row(row).is_none() {
            return;
        }
        self.selected = Some(row);
        self.following.stop();
        self.cancel_pending_scroll();
        self.pending_scroll = Some(PendingScroll::Reveal(row));
        self.pending_scroll_delay = 1;
        tx.instant();
    }

    pub(crate) fn review_decide(&mut self, decision: Decision, tx: &mut Tx) {
        if self.row_edit.is_some() {
            self.commit_row_edit_no_tx();
        }
        let Some(row) = self.selected else {
            return;
        };
        let keys: Vec<SuppressionKey> = self
            .review
            .item(row)
            .map(|item| {
                item.findings
                    .iter()
                    .filter(|finding| finding.decision.is_none())
                    .map(|finding| finding.key)
                    .collect()
            })
            .unwrap_or_default();
        if keys.is_empty() {
            return;
        }
        if !self.apply_review(|store| {
            for key in &keys {
                store.decide(Suppression {
                    key: *key,
                    decision,
                });
            }
        }) {
            tx.instant();
            return;
        }
        self.review_last = Some(LastReviewDecision { row, keys });
        self.rows_version = self.rows_version.wrapping_add(1);
        self.refresh_shown();
        self.review_step(Step::Next, tx);
        tx.instant();
    }

    pub(crate) fn review_clear(&mut self, row: RowId, tx: &mut Tx) {
        if self.row_edit.is_some() {
            self.commit_row_edit_no_tx();
        }
        let keys: Vec<SuppressionKey> = self
            .review
            .item(row)
            .map(|item| item.findings.iter().map(|finding| finding.key).collect())
            .unwrap_or_default();
        if keys.is_empty() {
            return;
        }
        if !self.apply_review(|store| {
            for key in &keys {
                store.clear(*key);
            }
        }) {
            tx.instant();
            return;
        }
        if self
            .review_last
            .as_ref()
            .is_some_and(|last| last.row == row)
        {
            self.review_last = None;
        }
        self.rows_version = self.rows_version.wrapping_add(1);
        self.refresh_shown();
        tx.instant();
    }

    pub(crate) fn review_reopen_last(&mut self, tx: &mut Tx) {
        let Some(last) = self.review_last.clone() else {
            return;
        };
        if self.row_edit.is_some() {
            self.commit_row_edit_no_tx();
        }
        if !self.apply_review(|store| {
            for key in &last.keys {
                store.clear(*key);
            }
        }) {
            tx.instant();
            return;
        }
        self.review_last = None;
        self.rows_version = self.rows_version.wrapping_add(1);
        self.refresh_shown();
        if self.edited.row(last.row).is_some() {
            self.review_go_to(last.row, tx);
        }
        tx.instant();
    }

    pub(crate) fn review_apply(&mut self, fix: &QuickFix, tx: &mut Tx) {
        if self.row_edit.is_some() {
            self.commit_row_edit_no_tx();
        }
        match fix.to_edit(&self.edited) {
            Ok(op) => {
                let _ = self.push_edit_op(op);
            }
            Err(_) => {
                self.transient_error =
                    Some("行の内容が変更されたため、この候補は適用できません。".to_owned());
            }
        }
        tx.instant();
    }

    pub(crate) fn review_reveal_hidden(&mut self, tx: &mut Tx) {
        let Some(row) = self.review.first_hidden(None) else {
            return;
        };
        self.clear_speaker_filter();
        self.review_go_to(row, tx);
        tx.instant();
    }
}

pub(crate) fn row_review_text(s: &UiState, row: &EditedRow) -> Option<String> {
    let item = s.review.item(row.id)?;
    if !item.is_open() {
        return None;
    }
    let reasons = item_reasons(s, item, true);
    (!reasons.is_empty()).then(|| reasons.join("・"))
}

fn item_reasons(s: &UiState, item: &ReviewItem, open_only: bool) -> Vec<String> {
    let mut out = Vec::new();
    let row = s.edited.row(item.row);
    for finding in &item.findings {
        if open_only && finding.decision.is_some() {
            continue;
        }
        let mut reasons = finding.reasons(row, |speaker| speaker_display(s, speaker.value()));
        if finding.state == BaselineState::Updated {
            for reason in &mut reasons {
                reason.push_str("（編集後）");
            }
        }
        out.extend(reasons);
    }
    out
}

fn decided_label(item: &ReviewItem) -> &'static str {
    let mut confirmed = false;
    let mut dismissed = false;
    for finding in &item.findings {
        match finding.decision {
            Some(Decision::Confirmed) => confirmed = true,
            Some(Decision::Dismissed) => dismissed = true,
            None => {}
        }
    }
    match (confirmed, dismissed) {
        (true, false) => "確認済み",
        (false, true) => "除外済み",
        (true, true) => "確認済み・除外済み",
        (false, false) => "",
    }
}

fn row_has_decision(item: &ReviewItem) -> bool {
    item.findings
        .iter()
        .any(|finding| finding.decision.is_some())
}

fn review_count_text(s: &UiState) -> String {
    let shown_open: Vec<&ReviewItem> = s
        .review
        .items()
        .iter()
        .filter(|item| item.is_open() && item.shown)
        .collect();
    if let Some(selected) = s.selected
        && let Some(index) = shown_open.iter().position(|item| item.row == selected)
    {
        return format!("{} / {}", index + 1, shown_open.len());
    }
    format!("要確認 {} 件", s.review.open())
}

fn review_coverage_text(s: &UiState) -> String {
    let mut parts = Vec::new();
    let finished = s.transcript().is_finished();
    if !finished {
        parts.push("文字起こし完了後、発話速度や単語時刻の異常も検出します。".to_owned());
    } else if s.detected.untimed_rows > 0 {
        parts.push(format!(
            "単語時刻のない {} 行は、発話速度や無音区間の検出対象外です。",
            s.detected.untimed_rows
        ));
    }
    if finished && s.review.open() == 0 {
        if s.review.items().is_empty() {
            parts.push("要確認の行はありませんでした。".to_owned());
        } else {
            parts.push("要確認の行はすべて確認済みです。".to_owned());
        }
    }
    parts.push("要確認以外の行にも誤りが残る場合があります。".to_owned());
    parts.join("")
}

fn review_button(
    key: &str,
    label: &str,
    visible: &str,
    t: &SemanticTokens,
    resolved: &ResolvedTheme,
) -> El {
    el().key(key)
        .role("button")
        .label(label.to_owned())
        .focusable(true)
        .cursor(Cursor::Pointer)
        .px(8.0)
        .py(3.0)
        .radius(4.0)
        .fill(color(t.bg_chrome))
        .border(1.0, color(t.border_subtle))
        .hover_fill(color(resolved.flat(t.bg_chrome, Interaction::Hover).fill))
        .press_fill(color(resolved.flat(t.bg_chrome, Interaction::Active).fill))
        .focus_ring(2.0, 1.0, color(t.focus_ring))
        .center()
        .child(
            text(visible.to_owned())
                .font(TextStyle::new(12.0, 500.0))
                .color(color(t.ink_primary)),
        )
}

fn ruler_el(s: &UiState, t: &SemanticTokens, main_width: f32) -> El {
    let cells = ((main_width / 8.0) as u32).clamp(24, 160);
    let mut ruler = row()
        .key("review-ruler")
        .w_full()
        .h(14.0)
        .gap(0.0)
        .items_end();
    let mut markers = s
        .open_audio_length()
        .filter(|length| length.index() > 0)
        .map(|length| s.review.overview(length, cells).into_iter().peekable());
    for cell in 0..cells {
        let marker = markers
            .as_mut()
            .and_then(|iter| iter.peek().copied())
            .filter(|marker| marker.cell == cell);
        if let Some(marker) = marker {
            if let Some(iter) = &mut markers {
                iter.next();
            }
            let time = s
                .review
                .item(marker.row)
                .map_or(SamplePos::ZERO, |item| item.at);
            let kind = match marker.kind {
                MarkerKind::Open => "要確認",
                MarkerKind::Hidden => "フィルタ外",
                MarkerKind::Checked => "確認済み",
            };
            let label = format!("{} {kind} {} 件", fmt_timestamp(time), marker.count);
            let selected = s.selected == Some(marker.row);
            let height = match marker.kind {
                MarkerKind::Open => 14.0,
                MarkerKind::Hidden => 7.0,
                MarkerKind::Checked => 4.0,
            };
            let width = if selected { 4.0 } else { 2.0 };
            let fill = if selected || marker.kind == MarkerKind::Open {
                t.accent_primary
            } else {
                t.ink_muted
            };
            let row_id = marker.row;
            ruler = ruler.child(
                col()
                    .key(format!("review-tick-{}", row_widget_key(marker.row)))
                    .role("button")
                    .label(label)
                    .cursor(Cursor::Pointer)
                    .grow(1.0)
                    .min_w(0.0)
                    .h(14.0)
                    .justify_end()
                    .items_center()
                    .on_press(move |state: &mut UiState, tx: &mut Tx| {
                        state.review_go_to(row_id, tx);
                    })
                    .child(el().w(width).h(height).radius(1.0).fill(color(fill))),
            );
        } else {
            ruler = ruler.child(col().grow(1.0).min_w(0.0).h(14.0).a11y_hidden());
        }
    }
    ruler
}

pub(crate) fn review_bar_el(s: &UiState, resolved: &ResolvedTheme, main_width: f32) -> El {
    let t = resolved.tokens;
    let selected_item = s.selected.and_then(|row| s.review.item(row));
    let mut controls = row()
        .w_full()
        .min_h(26.0)
        .gap(6.0)
        .items_center()
        .child(
            review_button("review-prev", "前の要確認", "前へ", &t, resolved).on_press(
                |state: &mut UiState, tx: &mut Tx| {
                    state.review_step(Step::Previous, tx);
                },
            ),
        )
        .child(
            review_button("review-next", "次の要確認", "次へ", &t, resolved).on_press(
                |state: &mut UiState, tx: &mut Tx| {
                    state.review_step(Step::Next, tx);
                },
            ),
        )
        .child(
            text(review_count_text(s))
                .key("review-count")
                .font(TextStyle::new(12.0, 600.0).mono())
                .color(color(t.ink_primary))
                .help("要確認以外の行にも誤りが残る場合があります。"),
        );
    if let Some(item) = selected_item {
        let reasons = item_reasons(s, item, false);
        if !item.is_open() {
            let label = decided_label(item);
            if !label.is_empty() {
                controls = controls.child(
                    text(label.to_owned())
                        .font(TextStyle::new(12.0, 500.0))
                        .color(color(t.ink_secondary)),
                );
            }
        }
        if !reasons.is_empty() {
            controls = controls.child(
                text(reasons.join("・"))
                    .key("review-reason")
                    .font(TextStyle::new(12.0, 400.0))
                    .color(color(t.ink_secondary))
                    .grow(1.0)
                    .min_w(0.0)
                    .truncate_fade(),
            );
        } else {
            controls = controls.child(spacer());
        }
    } else {
        controls = controls.child(spacer());
    }
    if s.review.hidden_open() > 0 {
        let label = format!("フィルタ外に {} 件", s.review.hidden_open());
        controls = controls.child(
            review_button("review-hidden", &label, &label, &t, resolved).on_press(
                |state: &mut UiState, tx: &mut Tx| {
                    state.review_reveal_hidden(tx);
                },
            ),
        );
    }
    let reopen_last = s.review_last.as_ref().is_some_and(|last| {
        last.keys
            .iter()
            .any(|&key| s.review_store.decision(key).is_some())
    });
    if reopen_last {
        controls = controls.child(
            review_button(
                "review-reopen-last",
                "直前の判定を取り消す",
                "直前の判定を取り消す",
                &t,
                resolved,
            )
            .on_press(|state: &mut UiState, tx: &mut Tx| {
                state.review_reopen_last(tx);
            }),
        );
    }

    let mut actions = row().w_full().min_h(26.0).gap(6.0).items_center();
    if let Some(item) = selected_item.filter(|item| item.is_open()) {
        let mut text_index = 0_usize;
        for fix in item.fixes(&s.edited) {
            match &fix {
                QuickFix::AssignSpeaker { speaker, .. } => {
                    let label = speaker_display(s, speaker.value());
                    let key = format!("review-fix-speaker-{}", speaker.value());
                    let fix = fix.clone();
                    actions =
                        actions.child(review_button(&key, &label, &label, &t, resolved).on_press(
                            move |state: &mut UiState, tx: &mut Tx| {
                                state.review_apply(&fix, tx);
                            },
                        ));
                }
                QuickFix::ReplaceText { with, .. } => {
                    let key = format!("review-fix-text-{text_index}");
                    text_index += 1;
                    let fix = fix.clone();
                    actions =
                        actions.child(review_button(&key, with, with, &t, resolved).on_press(
                            move |state: &mut UiState, tx: &mut Tx| {
                                state.review_apply(&fix, tx);
                            },
                        ));
                }
            }
        }
        let offers_speaker_menu = item.findings.iter().any(|finding| {
            finding.decision.is_none()
                && matches!(
                    finding.diagnostic.finding,
                    Finding::SpeakerUnknown | Finding::SpeakerOverlap(_)
                )
        });
        if offers_speaker_menu {
            let row = item.row;
            actions = actions.child(
                review_button(
                    "review-speaker-more",
                    "その他の話者…",
                    "その他の話者…",
                    &t,
                    resolved,
                )
                .on_press(move |state: &mut UiState, tx: &mut Tx| {
                    state.open_row_speaker_menu(
                        row,
                        MenuAnchor::Key("review-speaker-more".to_owned()),
                        tx,
                    );
                }),
            );
        }
    }
    actions = actions.child(spacer());
    if let Some(item) = selected_item {
        let row = item.row;
        if row_has_decision(item) {
            actions = actions.child(
                review_button("review-clear", "取り消す", "取り消す", &t, resolved).on_press(
                    move |state: &mut UiState, tx: &mut Tx| {
                        state.review_clear(row, tx);
                    },
                ),
            );
        }
        if item.is_open() {
            actions = actions.child(
                review_button("review-dismiss", "除外", "除外", &t, resolved).on_press(
                    |state: &mut UiState, tx: &mut Tx| {
                        state.review_decide(Decision::Dismissed, tx);
                    },
                ),
            );
            actions = actions.child(
                review_button("review-confirm", "確認済み", "確認済み", &t, resolved).on_press(
                    |state: &mut UiState, tx: &mut Tx| {
                        state.review_decide(Decision::Confirmed, tx);
                    },
                ),
            );
        }
    }

    col()
        .key("review-bar")
        .role("group")
        .label("要確認の行")
        .w_full()
        .px(12.0)
        .py(5.0)
        .gap(3.0)
        .fill(color(t.bg_surface))
        .border_sides([0.0, 0.0, 1.0, 0.0], color(t.border_subtle))
        .child(ruler_el(s, &t, main_width))
        .child(controls)
        .child(actions)
        .child(
            text(review_coverage_text(s))
                .key("review-coverage")
                .font(TextStyle::new(11.0, 400.0))
                .color(color(t.ink_secondary))
                .w_full()
                .min_w(0.0)
                .wrap(),
        )
}
