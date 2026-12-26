use rune::{Align, Cursor, El, Side, Tx, col, el, row, text};
use umayado_ui_model::jobs::Shift;
use umayado_ui_model::session::{LabelId, SessionId};
use umayado_ui_model::shelf::{RowMenu, SessionState};
use umayado_ui_model::theme::{Interaction, ResolvedTheme};

use super::*;

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum MenuAnchor {
    Key(String),
    Point(f32, f32),
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum PopupKind {
    Row { id: SessionId },
    Label { id: SessionId },
    TranscriptRow { row: RowId },
    RowSpeaker { row: RowId },
}

#[derive(Clone, Debug)]
pub(crate) struct PopupMenuState {
    pub(crate) kind: PopupKind,
    pub(crate) anchor: MenuAnchor,
    pub(crate) opener: String,
}

fn session_filter_label_key(label: LabelId) -> String {
    format!("session-filter-label-{}", label.value())
}

fn session_filter_state_key(state: SessionState) -> String {
    format!(
        "session-filter-state-{}",
        match state {
            SessionState::Running => "running",
            SessionState::Waiting => "waiting",
            SessionState::Paused => "paused",
            SessionState::Failed => "failed",
            SessionState::Done => "done",
        }
    )
}

fn label_menu_key(label: LabelId) -> String {
    format!("label-menu-{}", label.value())
}

fn session_filter_option_el(
    key: &str,
    label: &str,
    checked: bool,
    count: usize,
    first: bool,
    t: &SemanticTokens,
    resolved: &ResolvedTheme,
) -> El {
    let base = if checked {
        t.accent_surface
    } else {
        t.bg_elevated
    };
    let hover = if checked {
        t.accent_surface
    } else {
        resolved.flat(t.bg_elevated, Interaction::Hover).fill
    };
    let press = if checked {
        t.accent_surface
    } else {
        resolved.flat(t.bg_elevated, Interaction::Active).fill
    };
    let mut option = el()
        .key(key.to_owned())
        .role("menuitemcheckbox")
        .label(label.to_owned())
        .checked(checked)
        .focusable(true)
        .focus_on_press()
        .cursor(Cursor::Pointer)
        .w_full()
        .h(27.0)
        .pl(6.0)
        .pr(10.0)
        .gap(2.0)
        .items_center()
        .radius(3.0)
        .fill(color(base))
        .hover_fill(color(hover))
        .press_fill(color(press))
        .focus_ring(2.0, -2.0, color(t.focus_ring))
        .child(
            text(if checked { "✓" } else { "" })
                .font(TextStyle::new(12.0, 600.0).lh(16.0))
                .color(color(t.ink_primary))
                .w(20.0)
                .a11y_hidden(),
        )
        .child(
            text(label.to_owned())
                .font(TextStyle::new(12.0, if checked { 600.0 } else { 400.0 }).lh(16.0))
                .color(color(t.ink_primary))
                .grow(1.0)
                .min_w(0.0)
                .truncate_fade()
                .a11y_hidden(),
        )
        .child(
            text(count.to_string())
                .font(TextStyle::new(12.0, 400.0).lh(16.0))
                .color(color(t.ink_secondary))
                .a11y_hidden(),
        );
    if first {
        option = option.autofocus();
    }
    option
}

pub(crate) fn session_filter_scrim_el() -> El {
    el().key("session-filter-scrim")
        .role("none")
        .absolute(0.0, 0.0)
        .w_full()
        .h_full()
        .anchored_backdrop("session-filter-trigger")
        .on_press(|state: &mut UiState, tx: &mut Tx| state.dismiss_session_filter_menu(tx))
        .on_secondary_press_local(|state: &mut UiState, _event, tx: &mut Tx| {
            state.dismiss_session_filter_menu(tx);
        })
}

pub(crate) fn session_filter_panel_el(s: &UiState, resolved: &ResolvedTheme) -> El {
    let t = resolved.tokens;
    let counts = s.with_shelf_data(|data| s.shelf.counts(data));
    let labels = s.sessions.labels().entries();
    let mut options = col()
        .key("session-filter-options")
        .w_full()
        .min_h(0.0)
        .max_h(320.0)
        .shrink()
        .gap(1.0)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .child(
            row().w_full().px(10.0).pt(7.0).pb(3.0).child(
                text("ラベル")
                    .font(TextStyle::new(12.0, 400.0).lh(16.0))
                    .color(color(t.ink_secondary)),
            ),
        );
    let mut first = true;
    for label in labels {
        let key = session_filter_label_key(label.id);
        let checked = s.shelf.filter.labels.contains(&label.id);
        let count = counts.label(&label.id);
        let id = label.id;
        options = options.child(
            session_filter_option_el(&key, &label.name, checked, count, first, &t, resolved)
                .on_press(move |state: &mut UiState| state.toggle_session_label_filter(id)),
        );
        first = false;
    }
    options = options.child(
        menu_item_el(
            MenuItemSpec {
                key: "session-filter-edit-labels".to_owned(),
                label: "ラベルを編集…".to_owned(),
                hint: None,
                checked: None,
                destructive: false,
                disabled: false,
                autofocus: false,
                reserve_check: true,
            },
            &t,
            resolved,
        )
        .on_press(|state: &mut UiState, tx: &mut Tx| {
            state.session_filter_menu_open = false;
            state.open_label_dialog(Some("session-filter-trigger".to_owned()), tx);
        }),
    );
    options = options
        .child(el().w_full().h(1.0).my(3.0).fill(color(t.border_subtle)))
        .child(
            row().w_full().px(10.0).pt(7.0).pb(3.0).child(
                text("文字起こし")
                    .font(TextStyle::new(12.0, 400.0).lh(16.0))
                    .color(color(t.ink_secondary)),
            ),
        );
    for session_state in SessionState::ALL {
        let key = session_filter_state_key(session_state);
        let checked = s.shelf.filter.states.contains(&session_state);
        let count = counts.state(session_state);
        options = options.child(
            session_filter_option_el(
                &key,
                session_state.japanese(),
                checked,
                count,
                first,
                &t,
                resolved,
            )
            .on_press(move |state: &mut UiState| state.toggle_session_state_filter(session_state)),
        );
        first = false;
    }
    col()
        .key("session-filter-menu")
        .role("menu")
        .label("絞り込み")
        .focus_group()
        .focus_group_wrap(true)
        .on_key(|state: &mut UiState, ev: &KeyEvent, tx: &mut Tx| {
            if matches!(ev.key, Key::Tab)
                && !(ev.mods.cmd || ev.mods.ctrl || ev.mods.alt || ev.mods.logo)
            {
                state.dismiss_session_filter_menu(tx);
                return true;
            }
            false
        })
        .w(FILTER_PANEL_WIDTH)
        .padding(4.0)
        .radius(4.0)
        .fill(color(t.bg_elevated))
        .border(1.0, color(t.border_strong))
        .focus_return("session-filter-trigger")
        .on_escape(|state: &mut UiState, tx: &mut Tx| {
            state.dismiss_session_filter_menu(tx);
        })
        .anchored_fit("session-filter-trigger", Side::Bottom, Align::Start, 8.0)
        .anchored_round()
        .child(options)
}

pub(super) struct MenuItemSpec {
    pub(super) key: String,
    pub(super) label: String,
    pub(super) hint: Option<&'static str>,
    pub(super) checked: Option<bool>,
    pub(super) destructive: bool,
    pub(super) disabled: bool,
    pub(super) autofocus: bool,
    pub(super) reserve_check: bool,
}

pub(super) fn menu_item_el(spec: MenuItemSpec, t: &SemanticTokens, resolved: &ResolvedTheme) -> El {
    let selected = spec.checked == Some(true);
    let base = if selected {
        t.accent_surface
    } else {
        t.bg_elevated
    };
    let hover = if selected {
        t.accent_surface
    } else {
        resolved.flat(t.bg_elevated, Interaction::Hover).fill
    };
    let press = if selected {
        t.accent_surface
    } else {
        resolved.flat(t.bg_elevated, Interaction::Active).fill
    };
    let fg = if spec.disabled {
        t.ink_secondary
    } else if spec.destructive {
        t.danger
    } else {
        t.ink_primary
    };
    let role = if spec.checked.is_some() {
        "menuitemradio"
    } else {
        "menuitem"
    };
    let mut item = el()
        .key(spec.key)
        .role(role)
        .label(spec.label.clone())
        .focusable(!spec.disabled)
        .focus_on_press()
        .cursor(if spec.disabled {
            Cursor::Default
        } else {
            Cursor::Pointer
        })
        .w_full()
        .h(27.0)
        .pl(6.0)
        .pr(10.0)
        .gap(2.0)
        .items_center()
        .radius(3.0)
        .fill(color(base))
        .hover_fill(color(if spec.disabled { base } else { hover }))
        .press_fill(color(if spec.disabled { base } else { press }))
        .focus_ring(2.0, -2.0, color(t.focus_ring));
    if let Some(checked) = spec.checked {
        item = item.checked(checked);
    }
    if spec.disabled {
        item = item.aria_disabled(true).opacity(0.45);
    }
    if spec.autofocus && !spec.disabled {
        item = item.autofocus();
    }
    if spec.reserve_check {
        let mark = if selected { "✓" } else { "" };
        item = item.child(
            text(mark)
                .font(TextStyle::new(12.0, 600.0).lh(16.0))
                .color(color(t.ink_primary))
                .w(20.0)
                .a11y_hidden(),
        );
    } else {
        item = item.child(el().w(4.0));
    }
    item = item.child(
        text(spec.label)
            .font(TextStyle::new(12.0, if selected { 600.0 } else { 400.0 }).lh(16.0))
            .color(color(fg))
            .grow(1.0)
            .min_w(0.0)
            .truncate_fade()
            .a11y_hidden(),
    );
    if let Some(hint) = spec.hint {
        item = item.child(
            text(hint)
                .font(TextStyle::new(12.0, 400.0).lh(16.0))
                .color(color(t.ink_secondary))
                .pl(22.0)
                .a11y_hidden(),
        );
    }
    item
}

pub(crate) fn popup_scrim_el() -> El {
    el().key("popup-scrim")
        .role("none")
        .absolute(0.0, 0.0)
        .w_full()
        .h_full()
        .on_press(|state: &mut UiState, tx: &mut Tx| state.dismiss_popup_menu(tx))
        .on_secondary_press_local(|state: &mut UiState, _event, tx: &mut Tx| {
            state.dismiss_popup_menu(tx);
        })
}

pub(crate) fn popup_panel_el(s: &UiState, resolved: &ResolvedTheme) -> El {
    let t = resolved.tokens;
    let Some(menu) = s.popup_menu.as_ref() else {
        return el();
    };
    let (title, panel_key, body): (&str, &str, El) = match &menu.kind {
        PopupKind::Row { id } => {
            let state = s.session_state(id);
            let waiting_at = s.jobs.waiting().iter().position(|other| other == id);
            let waiting_len = s.jobs.waiting().len();
            let first = waiting_at == Some(0);
            let last = waiting_at.is_some_and(|at| at + 1 == waiting_len);
            let menu = RowMenu::new(
                state,
                s.session_archived(id),
                first,
                last,
                s.session_recording_missing(id),
            );
            let open_id = id.clone();
            let archive_id = id.clone();
            let delete_id = id.clone();
            let mut items = col().w_full().gap(1.0);
            items = items.child(
                menu_item_el(
                    MenuItemSpec {
                        key: "row-menu-open".to_owned(),
                        label: "開く".to_owned(),
                        hint: Some("Enter"),
                        checked: None,
                        destructive: false,
                        disabled: false,
                        autofocus: true,
                        reserve_check: false,
                    },
                    &t,
                    resolved,
                )
                .on_press(move |state: &mut UiState, tx: &mut Tx| {
                    state.menu_open_session(&open_id, tx);
                }),
            );
            let rename_id = id.clone();
            items = items.child(
                menu_item_el(
                    MenuItemSpec {
                        key: "row-menu-rename".to_owned(),
                        label: "名前を変更".to_owned(),
                        hint: Some("F2"),
                        checked: None,
                        destructive: false,
                        disabled: false,
                        autofocus: false,
                        reserve_check: false,
                    },
                    &t,
                    resolved,
                )
                .on_press(move |state: &mut UiState, tx: &mut Tx| {
                    let opener = sidebar::session_widget_key(&rename_id);
                    state.popup_menu = None;
                    state.open_rename_session_dialog(&rename_id, Some(opener), tx);
                }),
            );
            items = items.child(
                menu_item_el(
                    MenuItemSpec {
                        key: "row-menu-label".to_owned(),
                        label: "ラベル…".to_owned(),
                        hint: Some("L"),
                        checked: None,
                        destructive: false,
                        disabled: false,
                        autofocus: false,
                        reserve_check: false,
                    },
                    &t,
                    resolved,
                )
                .on_press(move |state: &mut UiState, tx: &mut Tx| {
                    state.switch_to_label_menu(tx);
                }),
            );
            let needs_work_separator = !menu.pause_disabled()
                || !menu.resume_disabled()
                || !menu.cancel_disabled()
                || !menu.take_out_disabled();
            if needs_work_separator {
                items = items.child(el().w_full().h(1.0).my(3.0).fill(color(t.border_subtle)));
            }
            if !menu.pause_disabled() {
                let pause_id = id.clone();
                items = items.child(
                    menu_item_el(
                        MenuItemSpec {
                            key: "row-menu-pause".to_owned(),
                            label: "一時停止".to_owned(),
                            hint: None,
                            checked: None,
                            destructive: false,
                            disabled: false,
                            autofocus: false,
                            reserve_check: false,
                        },
                        &t,
                        resolved,
                    )
                    .on_press(move |state: &mut UiState, tx: &mut Tx| {
                        state.popup_menu = None;
                        state.pause_session(&pause_id);
                        state.focus_session_list(tx);
                        tx.instant();
                    }),
                );
            }
            if !menu.resume_disabled() {
                let resume_id = id.clone();
                items = items.child(
                    menu_item_el(
                        MenuItemSpec {
                            key: "row-menu-resume".to_owned(),
                            label: "再開".to_owned(),
                            hint: None,
                            checked: None,
                            destructive: false,
                            disabled: false,
                            autofocus: false,
                            reserve_check: false,
                        },
                        &t,
                        resolved,
                    )
                    .on_press(move |state: &mut UiState, tx: &mut Tx| {
                        state.popup_menu = None;
                        state.resume_session(&resume_id);
                        state.focus_session_list(tx);
                        tx.instant();
                    }),
                );
            }
            if !menu.cancel_disabled() {
                let cancel_id = id.clone();
                items = items.child(
                    menu_item_el(
                        MenuItemSpec {
                            key: "row-menu-cancel".to_owned(),
                            label: "中止".to_owned(),
                            hint: None,
                            checked: None,
                            destructive: true,
                            disabled: false,
                            autofocus: false,
                            reserve_check: false,
                        },
                        &t,
                        resolved,
                    )
                    .on_press(move |state: &mut UiState, tx: &mut Tx| {
                        state.popup_menu = None;
                        state.cancel_session(&cancel_id);
                        state.focus_session_list(tx);
                        tx.instant();
                    }),
                );
            }
            if !menu.take_out_disabled() {
                items = items.child(el().w_full().h(1.0).my(3.0).fill(color(t.border_subtle)));
                let up_id = id.clone();
                let up_disabled = menu.move_up_disabled();
                let up = menu_item_el(
                    MenuItemSpec {
                        key: "row-menu-up".to_owned(),
                        label: menu.move_up_label().to_owned(),
                        hint: None,
                        checked: None,
                        destructive: false,
                        disabled: up_disabled,
                        autofocus: false,
                        reserve_check: false,
                    },
                    &t,
                    resolved,
                );
                let up = if up_disabled {
                    up
                } else {
                    up.on_press(move |state: &mut UiState, tx: &mut Tx| {
                        state.popup_menu = None;
                        state.move_waiting(&up_id, Shift::Up, tx);
                    })
                };
                items = items.child(up);
                let down_id = id.clone();
                let down_disabled = menu.move_down_disabled();
                let down = menu_item_el(
                    MenuItemSpec {
                        key: "row-menu-down".to_owned(),
                        label: menu.move_down_label().to_owned(),
                        hint: None,
                        checked: None,
                        destructive: false,
                        disabled: down_disabled,
                        autofocus: false,
                        reserve_check: false,
                    },
                    &t,
                    resolved,
                );
                let down = if down_disabled {
                    down
                } else {
                    down.on_press(move |state: &mut UiState, tx: &mut Tx| {
                        state.popup_menu = None;
                        state.move_waiting(&down_id, Shift::Down, tx);
                    })
                };
                items = items.child(down);
                let out_id = id.clone();
                items = items.child(
                    menu_item_el(
                        MenuItemSpec {
                            key: "row-menu-take-out".to_owned(),
                            label: menu.take_out_label().to_owned(),
                            hint: None,
                            checked: None,
                            destructive: false,
                            disabled: false,
                            autofocus: false,
                            reserve_check: false,
                        },
                        &t,
                        resolved,
                    )
                    .on_press(move |state: &mut UiState, tx: &mut Tx| {
                        state.popup_menu = None;
                        state.take_out_waiting(&out_id);
                        state.focus_session_list(tx);
                        tx.instant();
                    }),
                );
            }
            items = items.child(el().w_full().h(1.0).my(3.0).fill(color(t.border_subtle)));
            let archive_disabled = menu.archive_disabled();
            let archive_item = menu_item_el(
                MenuItemSpec {
                    key: "row-menu-archive".to_owned(),
                    label: menu.archive_label().to_owned(),
                    hint: Some("A"),
                    checked: None,
                    destructive: false,
                    disabled: archive_disabled,
                    autofocus: false,
                    reserve_check: false,
                },
                &t,
                resolved,
            );
            let archive_item = if archive_disabled {
                archive_item
            } else {
                archive_item.on_press(move |state: &mut UiState, tx: &mut Tx| {
                    state.menu_archive(&archive_id, tx);
                })
            };
            items = items.child(archive_item);
            let delete_item = menu_item_el(
                MenuItemSpec {
                    key: "row-menu-delete".to_owned(),
                    label: "削除…".to_owned(),
                    hint: Some("Delete"),
                    checked: None,
                    destructive: true,
                    disabled: menu.delete_disabled(),
                    autofocus: false,
                    reserve_check: false,
                },
                &t,
                resolved,
            );
            let delete_item = if menu.delete_disabled() {
                delete_item
            } else {
                delete_item.on_press(move |state: &mut UiState, tx: &mut Tx| {
                    state.menu_delete(&delete_id, tx);
                })
            };
            items = items.child(delete_item);
            ("セッションの操作", "row-menu", items)
        }
        PopupKind::Label { id } => {
            let current = s
                .sessions
                .sessions()
                .iter()
                .find(|stored| &stored.id == id)
                .map(|stored| stored.session.label);
            let mut items = col().w_full().gap(1.0);
            for label in s.sessions.labels().entries() {
                let checked = current == Some(label.id);
                let choose_id = id.clone();
                let label_id = label.id;
                items = items.child(
                    menu_item_el(
                        MenuItemSpec {
                            key: label_menu_key(label.id),
                            label: label.name.clone(),
                            hint: None,
                            checked: Some(checked),
                            destructive: false,
                            disabled: false,
                            autofocus: checked,
                            reserve_check: true,
                        },
                        &t,
                        resolved,
                    )
                    .on_press(move |state: &mut UiState, tx: &mut Tx| {
                        state.choose_session_label(&choose_id, label_id, tx);
                    }),
                );
            }
            items = items.child(el().w_full().h(1.0).my(3.0).fill(color(t.border_subtle)));
            let opener = menu.opener.clone();
            items = items.child(
                menu_item_el(
                    MenuItemSpec {
                        key: "label-menu-edit".to_owned(),
                        label: "ラベルを編集…".to_owned(),
                        hint: None,
                        checked: None,
                        destructive: false,
                        disabled: false,
                        autofocus: false,
                        reserve_check: true,
                    },
                    &t,
                    resolved,
                )
                .on_press(move |state: &mut UiState, tx: &mut Tx| {
                    state.open_label_dialog(Some(opener.clone()), tx);
                }),
            );
            ("ラベル", "label-menu", items)
        }
        PopupKind::TranscriptRow { row } => {
            let row_id = *row;
            let provisional = s.edited.row(row_id).is_some_and(|entry| entry.provisional);
            let mut items = col().w_full().gap(1.0);
            items = items.child(
                menu_item_el(
                    MenuItemSpec {
                        key: "transcript-menu-edit".to_owned(),
                        label: "本文を編集".to_owned(),
                        hint: Some("F2"),
                        checked: None,
                        destructive: false,
                        disabled: false,
                        autofocus: true,
                        reserve_check: false,
                    },
                    &t,
                    resolved,
                )
                .on_press(move |state: &mut UiState, tx: &mut Tx| {
                    state.popup_menu = None;
                    state.start_row_edit(row_id, tx);
                }),
            );
            items = items.child(
                menu_item_el(
                    MenuItemSpec {
                        key: "transcript-menu-speaker".to_owned(),
                        label: "話者を変更…".to_owned(),
                        hint: None,
                        checked: None,
                        destructive: false,
                        disabled: false,
                        autofocus: false,
                        reserve_check: false,
                    },
                    &t,
                    resolved,
                )
                .on_press(move |state: &mut UiState, tx: &mut Tx| {
                    state.switch_to_row_speaker_menu(row_id, tx);
                }),
            );
            items = items.child(
                menu_item_el(
                    MenuItemSpec {
                        key: "transcript-menu-rename-speakers".to_owned(),
                        label: "話者の名前を編集…".to_owned(),
                        hint: None,
                        checked: None,
                        destructive: false,
                        disabled: false,
                        autofocus: false,
                        reserve_check: false,
                    },
                    &t,
                    resolved,
                )
                .on_press(move |state: &mut UiState, tx: &mut Tx| {
                    state.popup_menu = None;
                    state.open_speakers_dialog(Some(row_widget_key(row_id)), tx);
                }),
            );
            let adjust_time = menu_item_el(
                MenuItemSpec {
                    key: "transcript-menu-adjust-time".to_owned(),
                    label: "時間を調整…".to_owned(),
                    hint: None,
                    checked: None,
                    destructive: false,
                    disabled: provisional,
                    autofocus: false,
                    reserve_check: false,
                },
                &t,
                resolved,
            );
            let adjust_time = if provisional {
                adjust_time
            } else {
                adjust_time.on_press(move |state: &mut UiState, tx: &mut Tx| {
                    state.open_adjust_time_dialog(row_id, Some(row_widget_key(row_id)), tx);
                })
            };
            items = items
                .child(el().w_full().h(1.0).my(3.0).fill(color(t.border_subtle)))
                .child(
                    menu_item_el(
                        MenuItemSpec {
                            key: "transcript-menu-insert-above".to_owned(),
                            label: "この上に挿入…".to_owned(),
                            hint: None,
                            checked: None,
                            destructive: false,
                            disabled: false,
                            autofocus: false,
                            reserve_check: false,
                        },
                        &t,
                        resolved,
                    )
                    .on_press(move |state: &mut UiState, tx: &mut Tx| {
                        state.open_insert_row_above(row_id, tx);
                    }),
                )
                .child(
                    menu_item_el(
                        MenuItemSpec {
                            key: "transcript-menu-insert-below".to_owned(),
                            label: "この下に挿入…".to_owned(),
                            hint: None,
                            checked: None,
                            destructive: false,
                            disabled: false,
                            autofocus: false,
                            reserve_check: false,
                        },
                        &t,
                        resolved,
                    )
                    .on_press(move |state: &mut UiState, tx: &mut Tx| {
                        state.open_insert_row_below(row_id, tx);
                    }),
                )
                .child(adjust_time);
            items = items
                .child(el().w_full().h(1.0).my(3.0).fill(color(t.border_subtle)))
                .child(
                    menu_item_el(
                        MenuItemSpec {
                            key: "transcript-menu-delete".to_owned(),
                            label: "行を削除".to_owned(),
                            hint: Some("Delete"),
                            checked: None,
                            destructive: true,
                            disabled: false,
                            autofocus: false,
                            reserve_check: false,
                        },
                        &t,
                        resolved,
                    )
                    .on_press(move |state: &mut UiState, tx: &mut Tx| {
                        state.delete_transcript_row(row_id, tx);
                    }),
                );
            ("行の操作", "transcript-row-menu", items)
        }
        PopupKind::RowSpeaker { row } => {
            let row_id = *row;
            let current = s.edited.row(row_id).map(|row| row.speaker.clone());
            let mut items = col().w_full().gap(1.0);
            for info in s.edited.known_speakers() {
                let checked = matches!(
                    &current,
                    Some(RowSpeaker::Single(number)) if *number == info.id.value()
                );
                let id = info.id;
                items = items.child(
                    menu_item_el(
                        MenuItemSpec {
                            key: format!("row-speaker-option-{}", id.value()),
                            label: info.name.clone(),
                            hint: None,
                            checked: Some(checked),
                            destructive: false,
                            disabled: false,
                            autofocus: false,
                            reserve_check: true,
                        },
                        &t,
                        resolved,
                    )
                    .on_press(move |state: &mut UiState, tx: &mut Tx| {
                        state.set_row_speaker_choice(row_id, SpeakerChoice::Single(id), tx);
                    }),
                );
            }
            let unknown_checked = matches!(&current, Some(RowSpeaker::Unknown));
            items = items.child(
                menu_item_el(
                    MenuItemSpec {
                        key: "row-speaker-option-unknown".to_owned(),
                        label: "不明".to_owned(),
                        hint: None,
                        checked: Some(unknown_checked),
                        destructive: false,
                        disabled: false,
                        autofocus: false,
                        reserve_check: true,
                    },
                    &t,
                    resolved,
                )
                .on_press(move |state: &mut UiState, tx: &mut Tx| {
                    state.set_row_speaker_choice(row_id, SpeakerChoice::Unknown, tx);
                }),
            );
            if s.transcript_mode_is_plain() || matches!(&current, Some(RowSpeaker::Plain)) {
                let plain_checked = matches!(&current, Some(RowSpeaker::Plain));
                items = items.child(
                    menu_item_el(
                        MenuItemSpec {
                            key: "row-speaker-option-plain".to_owned(),
                            label: "話者なし".to_owned(),
                            hint: None,
                            checked: Some(plain_checked),
                            destructive: false,
                            disabled: false,
                            autofocus: false,
                            reserve_check: true,
                        },
                        &t,
                        resolved,
                    )
                    .on_press(move |state: &mut UiState, tx: &mut Tx| {
                        state.set_row_speaker_choice(row_id, SpeakerChoice::Plain, tx);
                    }),
                );
            }
            items = items.child(el().w_full().h(1.0).my(3.0).fill(color(t.border_subtle)));
            items = items.child(
                menu_item_el(
                    MenuItemSpec {
                        key: "row-speaker-option-new".to_owned(),
                        label: "新しい話者…".to_owned(),
                        hint: None,
                        checked: None,
                        destructive: false,
                        disabled: false,
                        autofocus: false,
                        reserve_check: true,
                    },
                    &t,
                    resolved,
                )
                .on_press(move |state: &mut UiState, tx: &mut Tx| {
                    state.popup_menu = None;
                    state.open_new_speaker_dialog(row_id, tx);
                }),
            );
            items = items.child(
                menu_item_el(
                    MenuItemSpec {
                        key: "row-speaker-edit-names".to_owned(),
                        label: "話者の名前を編集…".to_owned(),
                        hint: None,
                        checked: None,
                        destructive: false,
                        disabled: false,
                        autofocus: false,
                        reserve_check: true,
                    },
                    &t,
                    resolved,
                )
                .on_press(move |state: &mut UiState, tx: &mut Tx| {
                    state.popup_menu = None;
                    state.open_speakers_dialog(Some(row_widget_key(row_id)), tx);
                }),
            );
            ("話者を変更", "row-speaker-menu", items)
        }
    };
    let panel = col()
        .key(panel_key)
        .role("menu")
        .label(title.to_owned())
        .focus_group()
        .focus_group_wrap(true)
        .on_key(|state: &mut UiState, ev: &KeyEvent, tx: &mut Tx| {
            if matches!(ev.key, Key::Tab)
                && !(ev.mods.cmd || ev.mods.ctrl || ev.mods.alt || ev.mods.logo)
            {
                state.dismiss_popup_menu(tx);
                return true;
            }
            false
        })
        .w(210.0)
        .padding(4.0)
        .gap(1.0)
        .radius(4.0)
        .fill(color(t.bg_elevated))
        .border(1.0, color(t.border_strong))
        .on_escape(|state: &mut UiState, tx: &mut Tx| state.dismiss_popup_menu(tx))
        .anchored_round()
        .child(body);
    match &menu.anchor {
        MenuAnchor::Key(key) => panel.anchored_fit(key.clone(), Side::Bottom, Align::Start, 2.0),
        MenuAnchor::Point(x, y) => {
            panel.anchored_rect_fit([*x, *y, 0.0, 0.0], Side::Bottom, Align::Start, 0.0)
        }
    }
}

impl UiState {
    pub(crate) fn session_filter_menu_shown(&self) -> bool {
        self.session_filter_menu_open
            && !self.folded
            && !self.shows_workbench()
            && self.screen == ActiveScreen::Workspace
    }

    fn first_session_filter_key(&self) -> String {
        self.sessions
            .labels()
            .entries()
            .first()
            .map(|label| session_filter_label_key(label.id))
            .unwrap_or_else(|| session_filter_state_key(SessionState::ALL[0]))
    }

    pub(crate) fn toggle_session_filter_menu(&mut self, tx: &mut Tx) {
        if self.session_filter_menu_shown() {
            self.dismiss_session_filter_menu(tx);
            return;
        }
        if self.folded || self.shows_workbench() || self.screen != ActiveScreen::Workspace {
            return;
        }
        self.filter_menu_open = false;
        self.session_filter_menu_open = true;
        tx.focus(self.first_session_filter_key(), tx.by_keys());
    }

    pub(crate) fn dismiss_session_filter_menu(&mut self, tx: &mut Tx) {
        if !self.session_filter_menu_open {
            return;
        }
        self.session_filter_menu_open = false;
        tx.focus("session-filter-trigger", tx.by_keys());
    }

    pub(crate) fn toggle_session_label_filter(&mut self, label: LabelId) {
        self.shelf.filter.toggle_label(label);
        self.bump_shelf();
        self.sync_shelf_focus();
        self.flow.invalidate_rest();
    }

    pub(crate) fn toggle_session_state_filter(&mut self, state: SessionState) {
        self.shelf.filter.toggle_state(state);
        self.bump_shelf();
        self.sync_shelf_focus();
        self.flow.invalidate_rest();
    }

    pub(crate) fn clear_session_filter(&mut self) {
        self.shelf.filter.labels.clear();
        self.shelf.filter.states.clear();
        self.bump_shelf();
        self.sync_shelf_focus();
        self.flow.invalidate_rest();
    }

    pub(crate) fn held_session(&self) -> Option<SessionId> {
        self.popup_menu.as_ref().and_then(|menu| match &menu.kind {
            PopupKind::Row { id } | PopupKind::Label { id } => Some(id.clone()),
            PopupKind::TranscriptRow { .. } | PopupKind::RowSpeaker { .. } => None,
        })
    }

    pub(crate) fn session_archived(&self, id: &SessionId) -> bool {
        self.sessions
            .sessions()
            .iter()
            .find(|stored| &stored.id == id)
            .is_some_and(|stored| stored.session.archived)
    }

    fn session_recording_missing(&self, id: &SessionId) -> bool {
        self.sessions
            .sessions()
            .iter()
            .find(|stored| &stored.id == id)
            .is_some_and(|stored| self.missing_for(id, &stored.session.recording))
    }

    fn open_popup(&mut self, menu: PopupMenuState, tx: &mut Tx) {
        self.session_filter_menu_open = false;
        self.filter_menu_open = false;
        self.flow.clear_pressed();
        self.popup_menu = Some(menu);
        tx.instant();
    }

    pub(crate) fn open_row_menu(&mut self, id: &SessionId, anchor: MenuAnchor, tx: &mut Tx) {
        if self.dialog.is_some() {
            return;
        }
        self.focus_session = Some(id.clone());
        self.list_focus_active = true;
        self.open_popup(
            PopupMenuState {
                kind: PopupKind::Row { id: id.clone() },
                anchor,
                opener: sidebar::session_widget_key(id),
            },
            tx,
        );
        tx.focus_when_shown("row-menu-open", true);
    }

    pub(crate) fn open_label_menu(
        &mut self,
        id: &SessionId,
        anchor: MenuAnchor,
        opener: String,
        tx: &mut Tx,
    ) {
        if self.dialog.is_some() {
            return;
        }
        self.focus_session = Some(id.clone());
        self.list_focus_active = true;
        self.open_popup(
            PopupMenuState {
                kind: PopupKind::Label { id: id.clone() },
                anchor,
                opener,
            },
            tx,
        );
        if let Some(current) = self
            .sessions
            .sessions()
            .iter()
            .find(|stored| &stored.id == id)
            .map(|stored| stored.session.label)
        {
            tx.focus_when_shown(format!("label-menu-{}", current.value()), true);
        }
    }

    pub(crate) fn switch_to_label_menu(&mut self, tx: &mut Tx) {
        let Some(menu) = self.popup_menu.take() else {
            return;
        };
        let id = match menu.kind {
            PopupKind::Row { id } | PopupKind::Label { id } => id,
            PopupKind::TranscriptRow { .. } | PopupKind::RowSpeaker { .. } => return,
        };
        self.popup_menu = Some(PopupMenuState {
            kind: PopupKind::Label { id: id.clone() },
            anchor: menu.anchor,
            opener: sidebar::session_widget_key(&id),
        });
        if let Some(current) = self
            .sessions
            .sessions()
            .iter()
            .find(|stored| stored.id == id)
            .map(|stored| stored.session.label)
        {
            tx.focus_when_shown(format!("label-menu-{}", current.value()), true);
        }
        tx.instant();
    }

    pub(crate) fn dismiss_popup_menu(&mut self, tx: &mut Tx) {
        let Some(menu) = self.popup_menu.take() else {
            return;
        };
        self.restore_menu_focus(&menu, tx);
        tx.instant();
    }

    fn restore_menu_focus(&mut self, menu: &PopupMenuState, tx: &mut Tx) {
        let id = match &menu.kind {
            PopupKind::Row { id } | PopupKind::Label { id } => Some(id.clone()),
            PopupKind::TranscriptRow { .. } | PopupKind::RowSpeaker { .. } => None,
        };
        if let Some(id) = id {
            let shown = self.shelf_view_cached().shown.clone();
            if shown.contains(&id) {
                self.focus_session = Some(id.clone());
                self.list_focus_active = true;
                let key = sidebar::session_widget_key(&id);
                tx.focus(key.clone(), true);
                tx.scroll_into_view(key);
                return;
            }
        } else {
            tx.focus(menu.opener.clone(), true);
            return;
        }
        if menu.opener == "strip-label-button" || menu.opener == "session-filter-trigger" {
            tx.focus(menu.opener.clone(), true);
            return;
        }
        self.focus_session_list(tx);
    }

    pub(super) fn focus_session_list(&mut self, tx: &mut Tx) {
        let shown = self.shelf_view_cached().shown.clone();
        if let Some(id) = self.focus_session.clone().filter(|id| shown.contains(id)) {
            self.list_focus_active = true;
            let key = sidebar::session_widget_key(&id);
            tx.focus(key.clone(), true);
            tx.scroll_into_view(key);
        }
    }

    pub(crate) fn menu_open_session(&mut self, id: &SessionId, tx: &mut Tx) {
        self.popup_menu = None;
        self.open_session(id);
        tx.instant();
    }

    pub(crate) fn menu_archive(&mut self, id: &SessionId, tx: &mut Tx) {
        self.popup_menu = None;
        if self.session_archived(id) {
            self.unarchive_session(id);
        } else {
            self.archive_session(id);
        }
        self.focus_session_list(tx);
        tx.instant();
    }

    pub(crate) fn menu_delete(&mut self, id: &SessionId, tx: &mut Tx) {
        self.popup_menu = None;
        self.open_delete_dialog(id, sidebar::session_widget_key(id), tx);
    }

    pub(crate) fn choose_session_label(&mut self, id: &SessionId, label: LabelId, tx: &mut Tx) {
        self.popup_menu = None;
        self.set_session_label(id, label);
        self.focus_session_list(tx);
        tx.instant();
    }
}
