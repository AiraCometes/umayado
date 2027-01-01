use rune::{
    Align, Color, Cursor, El, Key, KeyEvent, PhysicalInput, Side, TextEdit, TextStyle, Tx, col, el,
    row, spacer, text, text_input,
};
use umayado_ui_model::session::LabelId;
use umayado_ui_model::shelf::{
    LabelDeletePlan, LabelDialogState, LabelErrorTarget, plan_label_delete,
};
use umayado_ui_model::theme::{Interaction, ResolvedTheme};

use super::menus::{MenuItemSpec, menu_item_el};
use super::*;

pub(crate) enum DialogKind {
    Delete { id: SessionId },
    Labels(LabelDialogState),
    Speakers,
    NewSpeaker { row: RowId },
    InsertRow,
    AdjustTime,
    RenameSession { id: SessionId },
    ExportConflict { id: SessionId, path: PathBuf },
}

pub(crate) struct DialogState {
    pub(crate) kind: DialogKind,
    pub(crate) opener: Option<String>,
}

fn label_input_key(id: LabelId) -> String {
    format!("label-input-{}", id.value())
}

fn label_delete_key(id: LabelId) -> String {
    format!("label-delete-{}", id.value())
}

fn label_move_choice_key(label: LabelId) -> String {
    format!("label-move-choice-{}", label.value())
}

fn label_up_key(id: LabelId) -> String {
    format!("label-up-{}", id.value())
}

fn label_down_key(id: LabelId) -> String {
    format!("label-down-{}", id.value())
}

fn dialog_button(
    key: &str,
    label: &str,
    danger: bool,
    t: &SemanticTokens,
    resolved: &ResolvedTheme,
) -> El {
    let base = if danger { t.bg_base } else { t.bg_chrome };
    let hover = if danger {
        t.danger_surface
    } else {
        resolved.flat(t.bg_chrome, Interaction::Hover).fill
    };
    let press = if danger {
        t.danger_surface.mix(t.bg_base, 30)
    } else {
        resolved.flat(t.bg_chrome, Interaction::Active).fill
    };
    let ink = if danger { t.danger } else { t.ink_primary };
    el().key(key)
        .role("button")
        .label(label.to_owned())
        .focusable(true)
        .focus_on_press()
        .cursor(Cursor::Pointer)
        .h(28.0)
        .min_w(84.0)
        .px(12.0)
        .center()
        .radius(4.0)
        .fill(color(base))
        .border(1.0, color(if danger { t.danger } else { t.border_subtle }))
        .hover_fill(color(hover))
        .press_fill(color(press))
        .focus_ring(2.0, 1.0, color(t.focus_ring))
        .child(
            text(label.to_owned())
                .font(TextStyle::new(13.0, 500.0))
                .color(color(ink)),
        )
}

fn dialog_small_button(
    key: &str,
    label: &str,
    glyph: &str,
    disabled: bool,
    danger: bool,
    t: &SemanticTokens,
) -> El {
    let ink = if disabled {
        t.ink_muted
    } else if danger {
        t.danger
    } else {
        t.ink_primary
    };
    let mut button = el()
        .key(key)
        .role("button")
        .label(label.to_owned())
        .focusable(!disabled)
        .focus_on_press()
        .cursor(if disabled {
            Cursor::Default
        } else {
            Cursor::Pointer
        })
        .h(26.0)
        .min_w(28.0)
        .px(7.0)
        .center()
        .radius(3.0)
        .fill(Color::TRANSPARENT)
        .hover_fill(if disabled {
            Color::TRANSPARENT
        } else {
            color(t.hover_surface())
        })
        .press_fill(if disabled {
            Color::TRANSPARENT
        } else {
            color(t.press_surface())
        })
        .focus_ring(2.0, -2.0, color(t.focus_ring))
        .child(
            text(glyph.to_owned())
                .font(TextStyle::new(13.0, 500.0).lh(18.0))
                .color(color(ink)),
        );
    if disabled {
        button = button.aria_disabled(true).opacity(0.45);
    }
    button
}

fn dialog_chip(
    key: &str,
    label: &str,
    checked: bool,
    t: &SemanticTokens,
    resolved: &ResolvedTheme,
) -> El {
    let fill = if checked {
        t.accent_surface
    } else {
        t.bg_chrome
    };
    let hover = if checked {
        t.accent_surface
    } else {
        resolved.flat(t.bg_chrome, Interaction::Hover).fill
    };
    let press = if checked {
        t.accent_surface
    } else {
        resolved.flat(t.bg_chrome, Interaction::Active).fill
    };
    let ink = if checked {
        t.accent_primary
    } else {
        t.ink_primary
    };
    el().key(key)
        .role("radio")
        .label(label.to_owned())
        .checked(checked)
        .focusable(true)
        .focus_on_press()
        .cursor(Cursor::Pointer)
        .h(26.0)
        .px(9.0)
        .center()
        .radius(3.0)
        .fill(color(fill))
        .border(
            1.0,
            color(if checked {
                t.accent_primary
            } else {
                t.border_subtle
            }),
        )
        .hover_fill(color(hover))
        .press_fill(color(press))
        .focus_ring(2.0, -2.0, color(t.focus_ring))
        .child(
            text(label.to_owned())
                .font(TextStyle::new(12.0, 500.0).lh(18.0))
                .color(color(ink))
                .max_w(140.0)
                .truncate(),
        )
}

fn label_move_target(name: &str, t: &SemanticTokens) -> El {
    el().key("label-move-target")
        .role("button")
        .label("移動先のラベル")
        .focusable(true)
        .focus_on_press()
        .cursor(Cursor::Pointer)
        .w(150.0)
        .h(26.0)
        .px(8.0)
        .gap(4.0)
        .items_center()
        .radius(3.0)
        .fill(color(t.bg_base))
        .border(1.0, color(t.border_strong))
        .hover_fill(color(t.hover_surface()))
        .press_fill(color(t.press_surface()))
        .focus_ring(2.0, -2.0, color(t.focus_ring))
        .child(
            text(name.to_owned())
                .font(TextStyle::new(13.0, 500.0).lh(18.0))
                .color(color(t.ink_primary))
                .grow(1.0)
                .min_w(0.0)
                .truncate_fade()
                .a11y_hidden(),
        )
        .child(
            text("▼")
                .font(TextStyle::new(7.0, 500.0).lh(16.0))
                .color(color(t.ink_secondary))
                .a11y_hidden(),
        )
}

fn label_error_text(message: &str, key: Option<String>, t: &SemanticTokens) -> El {
    let mut error = text(message.to_owned())
        .font(TextStyle::new(12.0, 400.0).lh(16.0))
        .color(color(t.danger))
        .wrap();
    if let Some(key) = key {
        error = error.key(key);
    }
    error
}

pub(crate) fn dialog_el(s: &UiState, resolved: &ResolvedTheme) -> El {
    let t = resolved.tokens;
    let Some(dialog) = s.dialog.as_ref() else {
        return el();
    };
    let scrim_color = color(t.bg_scrim.color).alpha(f32::from(t.bg_scrim.opacity_percent) / 100.0);
    let mut outer = col()
        .key("dialog-scrim")
        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .w_full()
        .h_full()
        .fill(scrim_color)
        .items_center()
        .justify_center()
        .modal_tx(false, |state: &mut UiState, tx: &mut Tx| {
            state.dismiss_dialog_or_ask(tx);
        });
    if matches!(&dialog.kind, DialogKind::InsertRow | DialogKind::AdjustTime) {
        outer = outer.on_key_preview(|state: &mut UiState, ev: &KeyEvent, tx: &mut Tx| {
            state.dialog_edit_playback_key(ev, tx)
        });
    }
    match &dialog.kind {
        DialogKind::Delete { id } => {
            let name = s
                .sessions
                .sessions()
                .iter()
                .find(|stored| &stored.id == id)
                .map(|stored| stored.session.name.clone())
                .unwrap_or_default();
            let cancel = dialog_button("delete-cancel", "キャンセル", false, &t, resolved)
                .autofocus()
                .on_press(|state: &mut UiState, tx: &mut Tx| state.dismiss_dialog(tx));
            let delete_id = id.clone();
            let confirm = dialog_button("delete-confirm", "削除する", true, &t, resolved).on_press(
                move |state: &mut UiState, tx: &mut Tx| {
                    state.confirm_delete(&delete_id, tx);
                },
            );
            let card = col()
                .key("delete-dialog")
                .w(440.0)
                .shrink()
                .fill(color(t.bg_base))
                .border(1.0, color(t.border_strong))
                .radius(4.0)
                .child(
                    row().w_full().px(20.0).pt(15.0).pb(10.0).child(
                        text("セッションを削除")
                            .font(TextStyle::new(15.0, 600.0).lh(22.0))
                            .color(color(t.ink_primary)),
                    ),
                )
                .child(
                    col()
                        .w_full()
                        .px(20.0)
                        .gap(8.0)
                        .child(
                            text(name)
                                .font(TextStyle::new(13.0, 400.0).lh(18.0))
                                .color(color(t.ink_primary))
                                .wrap(),
                        )
                        .child(
                            text("元の音声ファイルと出力済み TXT は残ります。このアプリ上のセッションデータのみ削除されます。")
                                .font(TextStyle::new(13.0, 400.0).lh(18.0))
                                .color(color(t.ink_primary))
                                .wrap(),
                        ),
                )
                .child(
                    row()
                        .w_full()
                        .px(20.0)
                        .pt(14.0)
                        .pb(16.0)
                        .gap(8.0)
                        .items_center()
                        .child(spacer())
                        .child(cancel)
                        .child(confirm),
                );
            outer
                .role("alertdialog")
                .label("セッションを削除")
                .child(card)
        }
        DialogKind::Labels(dialog_state) => {
            let labels = s.sessions.labels();
            let label_count = labels.len();
            let mut rows = col().key("label-dialog-body").w_full().px(20.0).gap(2.0);
            let mut move_menu = None;
            for (index, label) in labels.entries().iter().enumerate() {
                let id = label.id;
                let first = index == 0;
                let last = index + 1 == label_count;
                let count = s
                    .sessions
                    .sessions()
                    .iter()
                    .filter(|stored| stored.session.label == id)
                    .count();
                let Some(edit) = s.label_edit(id) else {
                    continue;
                };
                let mut input = text_input(edit, TextStyle::new(13.0, 500.0).lh(18.0))
                    .key(label_input_key(id))
                    .single_line()
                    .label("ラベルの名前")
                    .max_len(20)
                    .color(color(t.ink_primary))
                    .grow(1.0)
                    .min_w(0.0)
                    .h(28.0)
                    .px(7.0)
                    .align_y(Align::Center)
                    .radius(4.0)
                    .fill(Color::TRANSPARENT)
                    .border(1.0, Color::TRANSPARENT)
                    .hover_border(color(t.border_subtle))
                    .focus_ring(2.0, 1.0, color(t.focus_ring))
                    .on_edit(move |state: &mut UiState| state.label_edit_mut(id))
                    .on_input_key(move |state: &mut UiState, ev, tx| {
                        state.label_rename_key(id, ev, tx)
                    })
                    .on_focus_change(move |state: &mut UiState, focused, tx| {
                        if !focused {
                            state.label_rename_blurred(id, tx);
                        }
                    });
                if first {
                    input = input.autofocus();
                }
                let up_disabled = first;
                let up =
                    dialog_small_button(&label_up_key(id), "上へ", "↑", up_disabled, false, &t);
                let up = if up_disabled {
                    up
                } else {
                    up.on_press(move |state: &mut UiState, tx: &mut Tx| {
                        state.move_label_in_dialog(id, -1, tx);
                    })
                };
                let down_disabled = last;
                let down =
                    dialog_small_button(&label_down_key(id), "下へ", "↓", down_disabled, false, &t);
                let down = if down_disabled {
                    down
                } else {
                    down.on_press(move |state: &mut UiState, tx: &mut Tx| {
                        state.move_label_in_dialog(id, 1, tx);
                    })
                };
                let delete_disabled = label_count == 1;
                let delete = dialog_small_button(
                    &label_delete_key(id),
                    "削除",
                    "削除",
                    delete_disabled,
                    !delete_disabled,
                    &t,
                );
                let delete = if delete_disabled {
                    delete
                } else {
                    delete.on_press(move |state: &mut UiState, tx: &mut Tx| {
                        state.label_delete_pressed(id, tx);
                    })
                };
                let label_row = row()
                    .w_full()
                    .h(30.0)
                    .items_center()
                    .gap(2.0)
                    .child(input)
                    .child(
                        text(format!("{count} 件"))
                            .font(TextStyle::new(12.0, 400.0).lh(18.0))
                            .color(color(t.ink_secondary))
                            .w(52.0)
                            .align(Align::End)
                            .pr(12.0),
                    )
                    .child(up)
                    .child(down)
                    .child(delete);
                let mut row_col = col()
                    .key(format!("label-row-{}", id.value()))
                    .w_full()
                    .gap(0.0)
                    .pt(5.0)
                    .pb(5.0)
                    .border_sides([1.0, 0.0, 0.0, 0.0], color(t.border_subtle))
                    .child(label_row);
                if let Some(error) = &dialog_state.error
                    && error.target == LabelErrorTarget::Label(id)
                {
                    row_col = row_col.child(label_error_text(
                        &error.message,
                        Some(format!("label-error-{}", id.value())),
                        &t,
                    ));
                }
                if dialog_state.ask_delete == Some(id) {
                    let to = dialog_state.move_target(labels, id);
                    let target = label_move_target(labels.name_of(&to), &t).on_press(
                        |state: &mut UiState, tx: &mut Tx| {
                            state.label_move_menu_toggled(tx);
                        },
                    );
                    let move_cancel =
                        dialog_button("label-move-cancel", "キャンセル", false, &t, resolved)
                            .on_press(|state: &mut UiState, tx: &mut Tx| {
                                state.label_delete_cancelled(tx);
                            });
                    let move_confirm =
                        dialog_button("label-move-confirm", "移動して削除", true, &t, resolved)
                            .on_press(|state: &mut UiState, tx: &mut Tx| {
                                state.label_delete_confirmed(tx);
                            });
                    row_col = row_col.child(
                        col()
                            .key("label-move-panel")
                            .w_full()
                            .pb(6.0)
                            .gap(6.0)
                            .child(
                                text(format!("この {count} 件の移動先ラベル"))
                                    .font(TextStyle::new(12.0, 400.0).lh(16.0))
                                    .color(color(t.ink_secondary)),
                            )
                            .child(
                                row()
                                    .w_full()
                                    .gap(4.0)
                                    .items_center()
                                    .child(target)
                                    .child(spacer())
                                    .child(move_cancel)
                                    .child(move_confirm),
                            ),
                    );
                    if dialog_state.move_menu_open {
                        let mut choices = col()
                            .key("label-move-menu")
                            .role("menu")
                            .label("移動先のラベル")
                            .focus_group()
                            .focus_group_wrap(true)
                            .w(180.0)
                            .padding(4.0)
                            .gap(1.0)
                            .radius(4.0)
                            .fill(color(t.bg_elevated))
                            .border(1.0, color(t.border_strong))
                            .anchored_fit("label-move-target", Side::Bottom, Align::Start, 2.0)
                            .anchored_round()
                            .gap(1.0);
                        for other in labels.entries() {
                            if other.id == id {
                                continue;
                            }
                            let checked = other.id == to;
                            let other_id = other.id;
                            choices = choices.child(
                                menu_item_el(
                                    MenuItemSpec {
                                        key: label_move_choice_key(other.id),
                                        label: other.name.clone(),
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
                                .on_press(
                                    move |state: &mut UiState, tx: &mut Tx| {
                                        state.label_move_target_chosen(other_id, tx);
                                    },
                                ),
                            );
                        }
                        move_menu = Some(choices);
                    }
                }
                rows = rows.child(row_col);
            }
            rows = rows.child(
                row()
                    .key("label-add-row")
                    .w_full()
                    .gap(8.0)
                    .items_center()
                    .pt(11.0)
                    .border_sides([1.0, 0.0, 0.0, 0.0], color(t.border_subtle))
                    .child(
                        text_input(&s.label_add_edit, TextStyle::new(13.0, 500.0))
                            .key("label-add")
                            .single_line()
                            .label("新しいラベル")
                            .placeholder("新しいラベル", color(t.ink_muted))
                            .max_len(20)
                            .color(color(t.ink_primary))
                            .grow(1.0)
                            .min_w(0.0)
                            .h(28.0)
                            .px(7.0)
                            .align_y(Align::Center)
                            .radius(4.0)
                            .fill(color(t.bg_base))
                            .border(1.0, color(t.border_strong))
                            .focus_ring(2.0, 1.0, color(t.focus_ring))
                            .on_edit(|state: &mut UiState| &mut state.label_add_edit)
                            .on_input_key(|state: &mut UiState, ev, tx| {
                                state.label_add_key(ev, tx)
                            }),
                    )
                    .child(
                        dialog_button("label-add-button", "追加", false, &t, resolved)
                            .min_w(60.0)
                            .on_press(|state: &mut UiState, tx: &mut Tx| {
                                state.commit_label_add(tx);
                            }),
                    ),
            );
            if let Some(error) = &dialog_state.error
                && error.target == LabelErrorTarget::Add
            {
                rows = rows.child(label_error_text(
                    &error.message,
                    Some("label-add-error".to_owned()),
                    &t,
                ));
            }
            rows = rows.max_h(430.0).scroll(ScrollSpec {
                stick_bottom: false,
            });
            let close = dialog_button("label-dialog-close", "閉じる", false, &t, resolved)
                .on_press(|state: &mut UiState, tx: &mut Tx| state.dismiss_dialog(tx));
            let mut card = col()
                .key("label-dialog")
                .w(440.0)
                .shrink()
                .fill(color(t.bg_base))
                .border(1.0, color(t.border_strong))
                .radius(4.0)
                .child(
                    row().w_full().px(20.0).pt(15.0).pb(10.0).child(
                        text("ラベルを編集")
                            .font(TextStyle::new(15.0, 600.0).lh(22.0))
                            .color(color(t.ink_primary)),
                    ),
                )
                .child(rows)
                .child(
                    row()
                        .w_full()
                        .px(20.0)
                        .pt(14.0)
                        .pb(16.0)
                        .gap(8.0)
                        .items_center()
                        .child(spacer())
                        .child(close),
                );
            if let Some(menu) = move_menu {
                card = card.child(menu);
            }
            outer.role("dialog").label("ラベルを編集").child(card)
        }
        DialogKind::Speakers => {
            let speakers = s.edited.known_speakers();
            let mut rows = col().key("speaker-dialog-body").w_full().px(20.0).gap(2.0);
            for (index, info) in speakers.iter().enumerate() {
                let id = info.id;
                let Some(edit) = s.speaker_edit(id) else {
                    continue;
                };
                let mut input = text_input(edit, TextStyle::new(13.0, 500.0).lh(18.0))
                    .key(format!("speaker-input-{}", id.value()))
                    .single_line()
                    .label("話者の名前")
                    .color(color(t.ink_primary))
                    .grow(1.0)
                    .min_w(0.0)
                    .h(28.0)
                    .px(7.0)
                    .align_y(Align::Center)
                    .radius(4.0)
                    .fill(Color::TRANSPARENT)
                    .border(1.0, Color::TRANSPARENT)
                    .hover_border(color(t.border_subtle))
                    .focus_ring(2.0, 1.0, color(t.focus_ring))
                    .on_edit_opt(move |state: &mut UiState| state.speaker_edit_mut(id))
                    .on_input_key(move |state: &mut UiState, ev, tx| {
                        state.speaker_name_key(id, ev, tx)
                    })
                    .on_focus_change(move |state: &mut UiState, focused, tx| {
                        if !focused {
                            state.speaker_rename_blurred(id, tx);
                        }
                    });
                if index == 0 {
                    input = input.autofocus();
                }
                let mut row_col = col()
                    .key(format!("speaker-row-{}", id.value()))
                    .w_full()
                    .gap(0.0)
                    .pt(5.0)
                    .pb(5.0)
                    .border_sides([1.0, 0.0, 0.0, 0.0], color(t.border_subtle))
                    .child(
                        row()
                            .w_full()
                            .h(30.0)
                            .items_center()
                            .gap(2.0)
                            .child(input)
                            .child(
                                text(format!("{} 行", info.row_count))
                                    .font(TextStyle::new(12.0, 400.0).lh(18.0))
                                    .color(color(t.ink_secondary))
                                    .w(52.0)
                                    .align(Align::End)
                                    .pr(12.0),
                            ),
                    );
                if let Some(error) = s.speaker_error(id) {
                    row_col = row_col.child(label_error_text(
                        error,
                        Some(format!("speaker-error-{}", id.value())),
                        &t,
                    ));
                }
                rows = rows.child(row_col);
            }
            if speakers.is_empty() {
                rows = rows.child(
                    text("編集できる話者はまだありません。")
                        .font(TextStyle::new(12.0, 400.0).lh(18.0))
                        .color(color(t.ink_secondary))
                        .wrap(),
                );
            }
            rows = rows.max_h(430.0).scroll(ScrollSpec {
                stick_bottom: false,
            });
            let close = dialog_button("speaker-dialog-close", "閉じる", false, &t, resolved)
                .on_press(|state: &mut UiState, tx: &mut Tx| state.dismiss_dialog(tx));
            let card = col()
                .key("speaker-dialog")
                .w(440.0)
                .shrink()
                .fill(color(t.bg_base))
                .border(1.0, color(t.border_strong))
                .radius(4.0)
                .child(
                    row().w_full().px(20.0).pt(15.0).pb(10.0).child(
                        text("話者の名前を編集")
                            .font(TextStyle::new(15.0, 600.0).lh(22.0))
                            .color(color(t.ink_primary)),
                    ),
                )
                .child(rows)
                .child(
                    row()
                        .w_full()
                        .px(20.0)
                        .pt(14.0)
                        .pb(16.0)
                        .gap(8.0)
                        .items_center()
                        .child(spacer())
                        .child(close),
                );
            outer.role("dialog").label("話者の名前を編集").child(card)
        }
        DialogKind::NewSpeaker { row: _ } => {
            let input = text_input(&s.new_speaker_edit, TextStyle::new(13.0, 500.0))
                .key("new-speaker-input")
                .single_line()
                .label("新しい話者の名前")
                .placeholder("例: 田中", color(t.ink_muted))
                .color(color(t.ink_primary))
                .w_full()
                .h(30.0)
                .px(8.0)
                .align_y(Align::Center)
                .radius(4.0)
                .fill(color(t.bg_base))
                .border(1.0, color(t.border_strong))
                .focus_ring(2.0, 1.0, color(t.focus_ring))
                .autofocus()
                .on_edit(|state: &mut UiState| &mut state.new_speaker_edit)
                .on_input_key(|state: &mut UiState, ev, tx| state.new_speaker_key(ev, tx));
            let mut body = col().w_full().px(20.0).gap(8.0).child(input);
            if let Some(error) = &s.new_speaker_error {
                body = body.child(label_error_text(
                    error,
                    Some("new-speaker-error".to_owned()),
                    &t,
                ));
            }
            let cancel = dialog_button("new-speaker-cancel", "キャンセル", false, &t, resolved)
                .on_press(|state: &mut UiState, tx: &mut Tx| state.dismiss_dialog(tx));
            let confirm = dialog_button("new-speaker-confirm", "追加して設定", false, &t, resolved)
                .on_press(move |state: &mut UiState, tx: &mut Tx| {
                    state.confirm_new_speaker(tx);
                });
            let card = col()
                .key("new-speaker-dialog")
                .w(440.0)
                .shrink()
                .fill(color(t.bg_base))
                .border(1.0, color(t.border_strong))
                .radius(4.0)
                .child(
                    row().w_full().px(20.0).pt(15.0).pb(10.0).child(
                        text("新しい話者を追加")
                            .font(TextStyle::new(15.0, 600.0).lh(22.0))
                            .color(color(t.ink_primary)),
                    ),
                )
                .child(body)
                .child(
                    row()
                        .w_full()
                        .px(20.0)
                        .pt(14.0)
                        .pb(16.0)
                        .gap(8.0)
                        .items_center()
                        .child(spacer())
                        .child(cancel)
                        .child(confirm),
                );
            outer.role("dialog").label("新しい話者を追加").child(card)
        }
        DialogKind::InsertRow => {
            let Some(draft) = s.insert_draft.as_ref() else {
                return el();
            };
            let chip_width = |label: &str| (20.0 + label.chars().count() as f32 * 13.0).min(162.0);
            let mut rows_els: Vec<El> = Vec::new();
            let mut current: Vec<El> = Vec::new();
            let mut used = 0.0_f32;
            {
                let mut place = |element: El, label: &str| {
                    let width = chip_width(label);
                    if !current.is_empty() && used + 4.0 + width > 468.0 {
                        let mut row_el = row().w_full().gap(4.0).items_center();
                        for child in current.drain(..) {
                            row_el = row_el.child(child);
                        }
                        rows_els.push(row_el);
                        used = 0.0;
                    }
                    if !current.is_empty() {
                        used += 4.0;
                    }
                    current.push(element);
                    used += width;
                };
                for info in s.edited.known_speakers() {
                    let id = info.id;
                    let checked = matches!(
                        &draft.speaker,
                        InsertSpeakerChoice::Existing(SpeakerChoice::Single(selected))
                            if *selected == id
                    );
                    place(
                        dialog_chip(
                            &format!("insert-speaker-option-{}", id.value()),
                            &info.name,
                            checked,
                            &t,
                            resolved,
                        )
                        .on_press(
                            move |state: &mut UiState, tx: &mut Tx| {
                                state.choose_insert_speaker(SpeakerChoice::Single(id), tx);
                            },
                        ),
                        &info.name,
                    );
                }
                place(
                    dialog_chip(
                        "insert-speaker-option-unknown",
                        "不明",
                        matches!(
                            &draft.speaker,
                            InsertSpeakerChoice::Existing(SpeakerChoice::Unknown)
                        ),
                        &t,
                        resolved,
                    )
                    .on_press(|state: &mut UiState, tx: &mut Tx| {
                        state.choose_insert_speaker(SpeakerChoice::Unknown, tx);
                    }),
                    "不明",
                );
                if s.transcript_mode_is_plain()
                    || matches!(
                        &draft.speaker,
                        InsertSpeakerChoice::Existing(SpeakerChoice::Plain)
                    )
                {
                    place(
                        dialog_chip(
                            "insert-speaker-option-plain",
                            "話者なし",
                            matches!(
                                &draft.speaker,
                                InsertSpeakerChoice::Existing(SpeakerChoice::Plain)
                            ),
                            &t,
                            resolved,
                        )
                        .on_press(|state: &mut UiState, tx: &mut Tx| {
                            state.choose_insert_speaker(SpeakerChoice::Plain, tx);
                        }),
                        "話者なし",
                    );
                }
                if let InsertSpeakerChoice::New(name) = &draft.speaker {
                    place(
                        dialog_chip("insert-speaker-option-pending", name, true, &t, resolved),
                        name,
                    );
                }
                place(
                    dialog_small_button(
                        "insert-speaker-new-toggle",
                        "＋ 新しい話者",
                        "＋ 新しい話者",
                        false,
                        false,
                        &t,
                    )
                    .on_press(|state: &mut UiState, tx: &mut Tx| {
                        state.show_insert_new_speaker(tx);
                    }),
                    "＋ 新しい話者",
                );
            }
            if !current.is_empty() {
                let mut row_el = row().w_full().gap(4.0).items_center();
                for child in current.drain(..) {
                    row_el = row_el.child(child);
                }
                rows_els.push(row_el);
            }
            let speaker_row_count = rows_els.len();
            let mut speakers = col().key("insert-speaker-row").w_full().gap(4.0);
            for row_el in rows_els {
                speakers = speakers.child(row_el);
            }
            if speaker_row_count > 6 {
                speakers = speakers.max_h(112.0).scroll(ScrollSpec {
                    stick_bottom: false,
                });
            }
            let mut body = col()
                .key("insert-row-body")
                .w_full()
                .px(20.0)
                .gap(10.0)
                .child(speakers);
            if draft.adding_new_speaker {
                let new_input = text_input(&draft.new_speaker_edit, TextStyle::new(13.0, 500.0))
                    .key("insert-speaker-new-input")
                    .single_line()
                    .label("新しい話者の名前")
                    .placeholder("例: 田中", color(t.ink_muted))
                    .color(color(t.ink_primary))
                    .grow(1.0)
                    .min_w(0.0)
                    .h(30.0)
                    .px(8.0)
                    .align_y(Align::Center)
                    .radius(4.0)
                    .fill(color(t.bg_base))
                    .border(1.0, color(t.border_strong))
                    .focus_ring(2.0, 1.0, color(t.focus_ring))
                    .on_physical_input(
                        |state: &mut UiState, event: &PhysicalInput, _tx: &mut Tx| {
                            state.physical_edit_playback_key(event)
                        },
                    )
                    .on_edit_opt(|state: &mut UiState| {
                        state
                            .insert_draft
                            .as_mut()
                            .map(|draft| &mut draft.new_speaker_edit)
                    })
                    .on_input_key(|state: &mut UiState, ev, tx| {
                        state.insert_new_speaker_key(ev, tx)
                    });
                let add = dialog_button("insert-speaker-new-add", "追加", false, &t, resolved)
                    .on_press(|state: &mut UiState, tx: &mut Tx| {
                        state.add_speaker_in_insert_dialog(tx);
                    });
                body = body.child(
                    row()
                        .key("insert-speaker-new-row")
                        .w_full()
                        .gap(8.0)
                        .items_center()
                        .child(new_input)
                        .child(add),
                );
            }
            let body_input = text_input(&draft.body_edit, TextStyle::new(13.0, 500.0))
                .key("insert-body-input")
                .single_line()
                .label("本文")
                .placeholder("発言内容を入力", color(t.ink_muted))
                .color(color(t.ink_primary))
                .w_full()
                .h(30.0)
                .px(8.0)
                .align_y(Align::Center)
                .radius(4.0)
                .fill(color(t.bg_base))
                .border(1.0, color(t.border_strong))
                .focus_ring(2.0, 1.0, color(t.focus_ring))
                .autofocus()
                .on_physical_input(|state: &mut UiState, event: &PhysicalInput, _tx: &mut Tx| {
                    state.physical_edit_playback_key(event)
                })
                .on_edit_opt(|state: &mut UiState| {
                    state
                        .insert_draft
                        .as_mut()
                        .map(|draft| &mut draft.body_edit)
                })
                .on_input_key(|state: &mut UiState, ev, tx| state.insert_row_key(ev, tx));
            let time_input = text_input(&draft.time_edit, TextStyle::new(13.0, 500.0).mono())
                .key("insert-time-input")
                .single_line()
                .label("時刻")
                .color(color(t.ink_primary))
                .w(96.0)
                .h(30.0)
                .px(8.0)
                .align_y(Align::Center)
                .radius(4.0)
                .fill(color(t.bg_base))
                .border(1.0, color(t.border_strong))
                .focus_ring(2.0, 1.0, color(t.focus_ring))
                .on_physical_input(|state: &mut UiState, event: &PhysicalInput, _tx: &mut Tx| {
                    state.physical_edit_playback_key(event)
                })
                .on_edit_opt(|state: &mut UiState| {
                    state
                        .insert_draft
                        .as_mut()
                        .map(|draft| &mut draft.time_edit)
                })
                .on_input_key(|state: &mut UiState, ev, tx| state.insert_row_key(ev, tx));
            let shift = |key: &str, label: &str, delta: i64| {
                dialog_small_button(key, label, label, false, false, &t).on_press(
                    move |state: &mut UiState, tx: &mut Tx| {
                        state.shift_insert_time(delta, tx);
                    },
                )
            };
            let playback_disabled = s.current_playback_pos().is_none();
            let use_playback = dialog_small_button(
                "insert-time-use-playback",
                "現在の再生位置",
                "現在の再生位置",
                playback_disabled,
                false,
                &t,
            );
            let use_playback = if playback_disabled {
                use_playback
            } else {
                use_playback.on_press(|state: &mut UiState, tx: &mut Tx| {
                    state.use_playback_for_insert_time(tx);
                })
            };
            let preview_disabled = s.recording_missing;
            let preview = dialog_small_button(
                "insert-time-preview",
                "ここから再生",
                "ここから再生",
                preview_disabled,
                false,
                &t,
            );
            let preview = if preview_disabled {
                preview
            } else {
                preview.on_press(|state: &mut UiState, _tx: &mut Tx| {
                    state.preview_insert_time();
                })
            };
            body = body
                .child(body_input)
                .child(
                    row()
                        .key("insert-time-shift-row")
                        .w_full()
                        .gap(6.0)
                        .items_center()
                        .child(time_input)
                        .child(shift("insert-time-m5", "-5秒", -5))
                        .child(shift("insert-time-m1", "-1秒", -1))
                        .child(shift("insert-time-p1", "+1秒", 1))
                        .child(shift("insert-time-p5", "+5秒", 5))
                        .child(spacer())
                        .child(use_playback),
                )
                .child(
                    row()
                        .key("insert-time-actions-row")
                        .w_full()
                        .gap(8.0)
                        .items_center()
                        .child(preview)
                        .child(
                            text("再生位置より少し前の時刻を自動で設定しています。後から変更できます。")
                                .font(TextStyle::new(12.0, 400.0).lh(17.0))
                                .color(color(t.ink_secondary))
                                .wrap()
                                .grow(1.0)
                                .min_w(0.0),
                        ),
                );
            if let Some(error) = &draft.error {
                body = body.child(label_error_text(
                    error,
                    Some("insert-row-error".to_owned()),
                    &t,
                ));
            }
            let cancel = dialog_button("insert-row-cancel", "キャンセル", false, &t, resolved)
                .on_press(|state: &mut UiState, tx: &mut Tx| state.dismiss_dialog(tx));
            let confirm = dialog_button("insert-row-confirm", "挿入する", false, &t, resolved)
                .on_press(|state: &mut UiState, tx: &mut Tx| {
                    state.confirm_insert_row(tx);
                });
            let card = col()
                .key("insert-row-dialog")
                .w(520.0)
                .shrink()
                .fill(color(t.bg_base))
                .border(1.0, color(t.border_strong))
                .radius(4.0)
                .child(
                    row().w_full().px(20.0).pt(15.0).pb(10.0).child(
                        text("行を挿入")
                            .font(TextStyle::new(15.0, 600.0).lh(22.0))
                            .color(color(t.ink_primary)),
                    ),
                )
                .child(body)
                .child(
                    row()
                        .w_full()
                        .px(20.0)
                        .pt(14.0)
                        .pb(16.0)
                        .gap(8.0)
                        .items_center()
                        .child(spacer())
                        .child(cancel)
                        .child(confirm),
                );
            outer.role("dialog").label("行を挿入").child(card)
        }
        DialogKind::AdjustTime => {
            let Some(draft) = s.adjust_time_draft.as_ref() else {
                return el();
            };
            let (speaker_label, body_text) = s
                .edited
                .row(draft.row)
                .map(|entry| (s.edited.format_speaker(&entry.speaker), entry.text.clone()))
                .unwrap_or_default();
            let preview_row = row()
                .key("adjust-time-row-preview")
                .w_full()
                .gap(8.0)
                .items_center()
                .child(
                    text(speaker_label)
                        .font(TextStyle::new(13.0, 600.0).lh(18.0))
                        .color(color(t.ink_secondary))
                        .max_w(110.0)
                        .truncate(),
                )
                .child(
                    text(body_text)
                        .font(TextStyle::new(13.0, 400.0).lh(18.0))
                        .color(color(t.ink_primary))
                        .grow(1.0)
                        .min_w(0.0)
                        .truncate(),
                );
            let time_input = text_input(&draft.time_edit, TextStyle::new(13.0, 500.0).mono())
                .key("adjust-time-input")
                .single_line()
                .label("時刻")
                .color(color(t.ink_primary))
                .w(96.0)
                .h(30.0)
                .px(8.0)
                .align_y(Align::Center)
                .radius(4.0)
                .fill(color(t.bg_base))
                .border(1.0, color(t.border_strong))
                .focus_ring(2.0, 1.0, color(t.focus_ring))
                .autofocus()
                .on_physical_input(|state: &mut UiState, event: &PhysicalInput, _tx: &mut Tx| {
                    state.physical_edit_playback_key(event)
                })
                .on_edit_opt(|state: &mut UiState| {
                    state
                        .adjust_time_draft
                        .as_mut()
                        .map(|draft| &mut draft.time_edit)
                })
                .on_input_key(|state: &mut UiState, ev, tx| state.adjust_time_key(ev, tx));
            let shift = |key: &str, label: &str, delta: i64| {
                dialog_small_button(key, label, label, false, false, &t).on_press(
                    move |state: &mut UiState, tx: &mut Tx| {
                        state.shift_adjust_time(delta, tx);
                    },
                )
            };
            let playback_disabled = s.current_playback_pos().is_none();
            let use_playback = dialog_small_button(
                "adjust-time-use-playback",
                "現在の再生位置",
                "現在の再生位置",
                playback_disabled,
                false,
                &t,
            );
            let use_playback = if playback_disabled {
                use_playback
            } else {
                use_playback.on_press(|state: &mut UiState, tx: &mut Tx| {
                    state.use_playback_for_adjust_time(tx);
                })
            };
            let preview_disabled = s.recording_missing;
            let preview = dialog_small_button(
                "adjust-time-preview",
                "ここから再生",
                "ここから再生",
                preview_disabled,
                false,
                &t,
            );
            let preview = if preview_disabled {
                preview
            } else {
                preview.on_press(|state: &mut UiState, _tx: &mut Tx| {
                    state.preview_adjust_time();
                })
            };
            let mut body = col()
                .key("adjust-time-body")
                .w_full()
                .px(20.0)
                .gap(10.0)
                .child(preview_row)
                .child(
                    row()
                        .key("adjust-time-shift-row")
                        .w_full()
                        .gap(6.0)
                        .items_center()
                        .child(time_input)
                        .child(shift("adjust-time-m5", "-5秒", -5))
                        .child(shift("adjust-time-m1", "-1秒", -1))
                        .child(shift("adjust-time-p1", "+1秒", 1))
                        .child(shift("adjust-time-p5", "+5秒", 5))
                        .child(spacer())
                        .child(use_playback),
                )
                .child(
                    row()
                        .key("adjust-time-actions-row")
                        .w_full()
                        .gap(8.0)
                        .items_center()
                        .child(preview)
                        .child(
                            text("時刻を変更しても、行の並び順は変わりません。")
                                .font(TextStyle::new(12.0, 400.0).lh(17.0))
                                .color(color(t.ink_secondary))
                                .wrap()
                                .grow(1.0)
                                .min_w(0.0),
                        ),
                );
            if let Some(error) = &draft.error {
                body = body.child(label_error_text(
                    error,
                    Some("adjust-time-error".to_owned()),
                    &t,
                ));
            }
            let cancel = dialog_button("adjust-time-cancel", "キャンセル", false, &t, resolved)
                .on_press(|state: &mut UiState, tx: &mut Tx| state.dismiss_dialog(tx));
            let confirm = dialog_button("adjust-time-confirm", "保存する", false, &t, resolved)
                .on_press(|state: &mut UiState, tx: &mut Tx| {
                    state.confirm_adjust_time(tx);
                });
            let card = col()
                .key("adjust-time-dialog")
                .w(520.0)
                .shrink()
                .fill(color(t.bg_base))
                .border(1.0, color(t.border_strong))
                .radius(4.0)
                .child(
                    row().w_full().px(20.0).pt(15.0).pb(10.0).child(
                        text("時刻を調整")
                            .font(TextStyle::new(15.0, 600.0).lh(22.0))
                            .color(color(t.ink_primary)),
                    ),
                )
                .child(body)
                .child(
                    row()
                        .w_full()
                        .px(20.0)
                        .pt(14.0)
                        .pb(16.0)
                        .gap(8.0)
                        .items_center()
                        .child(spacer())
                        .child(cancel)
                        .child(confirm),
                );
            outer.role("dialog").label("時刻を調整").child(card)
        }
        DialogKind::RenameSession { id } => {
            let id = id.clone();
            let input = text_input(&s.rename_session_edit, TextStyle::new(13.0, 500.0))
                .key("rename-session-input")
                .single_line()
                .label("セッションの名前")
                .color(color(t.ink_primary))
                .w_full()
                .h(30.0)
                .px(8.0)
                .align_y(Align::Center)
                .radius(4.0)
                .fill(color(t.bg_base))
                .border(1.0, color(t.border_strong))
                .focus_ring(2.0, 1.0, color(t.focus_ring))
                .autofocus()
                .on_edit(|state: &mut UiState| &mut state.rename_session_edit)
                .on_input_key(|state: &mut UiState, ev, tx| state.rename_session_key(ev, tx));
            let mut body = col().w_full().px(20.0).gap(8.0).child(input);
            if let Some(error) = &s.rename_session_error {
                body = body.child(label_error_text(
                    error,
                    Some("rename-session-error".to_owned()),
                    &t,
                ));
            }
            let cancel = dialog_button("rename-session-cancel", "キャンセル", false, &t, resolved)
                .on_press(|state: &mut UiState, tx: &mut Tx| state.dismiss_dialog(tx));
            let confirm_id = id.clone();
            let confirm = dialog_button("rename-session-confirm", "変更する", false, &t, resolved)
                .on_press(move |state: &mut UiState, tx: &mut Tx| {
                    state.commit_rename_session(&confirm_id, tx);
                });
            let card = col()
                .key("rename-session-dialog")
                .w(440.0)
                .shrink()
                .fill(color(t.bg_base))
                .border(1.0, color(t.border_strong))
                .radius(4.0)
                .child(
                    row().w_full().px(20.0).pt(15.0).pb(10.0).child(
                        text("セッションの名前を変更")
                            .font(TextStyle::new(15.0, 600.0).lh(22.0))
                            .color(color(t.ink_primary)),
                    ),
                )
                .child(body)
                .child(
                    row()
                        .w_full()
                        .px(20.0)
                        .pt(14.0)
                        .pb(16.0)
                        .gap(8.0)
                        .items_center()
                        .child(spacer())
                        .child(cancel)
                        .child(confirm),
                );
            outer
                .role("dialog")
                .label("セッションの名前を変更")
                .child(card)
        }
        DialogKind::ExportConflict { id, path } => {
            let id = id.clone();
            let path = path.clone();
            let cancel = dialog_button("export-conflict-cancel", "キャンセル", false, &t, resolved)
                .autofocus()
                .on_press(|state: &mut UiState, tx: &mut Tx| state.dismiss_dialog(tx));
            let save_id = id.clone();
            let save_path = path.clone();
            let save_as = dialog_button(
                "export-conflict-save-as",
                "別名で保存…",
                false,
                &t,
                resolved,
            )
            .on_press(move |state: &mut UiState, tx: &mut Tx| {
                state.export_conflict_save_as(&save_id, &save_path, tx);
            });
            let overwrite_id = id.clone();
            let overwrite = dialog_button(
                "export-conflict-overwrite",
                "上書きする",
                true,
                &t,
                resolved,
            )
            .on_press(move |state: &mut UiState, tx: &mut Tx| {
                state.export_conflict_overwrite(&overwrite_id, tx);
            });
            let card = col()
                .key("export-conflict-dialog")
                .w(480.0)
                .shrink()
                .fill(color(t.bg_base))
                .border(1.0, color(t.border_strong))
                .radius(4.0)
                .child(
                    row().w_full().px(20.0).pt(15.0).pb(10.0).child(
                        text("TXT を上書きできません")
                            .font(TextStyle::new(15.0, 600.0).lh(22.0))
                            .color(color(t.ink_primary)),
                    ),
                )
                .child(
                    col()
                        .w_full()
                        .px(20.0)
                        .gap(8.0)
                        .child(
                            text("この TXT ファイルは外部で変更されています。上書きすると外部での変更内容が失われます。")
                                .font(TextStyle::new(13.0, 400.0).lh(18.0))
                                .color(color(t.ink_primary))
                                .wrap(),
                        )
                        .child(
                            text(path.display().to_string())
                                .key("export-conflict-path")
                                .font(TextStyle::new(12.0, 400.0).lh(17.0).mono())
                                .color(color(t.ink_secondary))
                                .wrap(),
                        ),
                )
                .child(
                    row()
                        .w_full()
                        .px(20.0)
                        .pt(14.0)
                        .pb(16.0)
                        .gap(8.0)
                        .items_center()
                        .child(spacer())
                        .child(cancel)
                        .child(save_as)
                        .child(overwrite),
                );
            outer
                .role("alertdialog")
                .label("TXT を上書きできません")
                .child(card)
        }
    }
}

impl UiState {
    pub(crate) fn open_delete_dialog(&mut self, id: &SessionId, opener: String, tx: &mut Tx) {
        self.popup_menu = None;
        self.session_filter_menu_open = false;
        self.filter_menu_open = false;
        self.dialog = Some(DialogState {
            kind: DialogKind::Delete { id: id.clone() },
            opener: Some(opener),
        });
        tx.focus_when_shown("delete-cancel", true);
        tx.instant();
    }

    pub(crate) fn confirm_delete(&mut self, id: &SessionId, tx: &mut Tx) {
        self.dialog = None;
        self.clear_dialog_edits();
        self.delete_session(id);
        self.focus_session_list(tx);
        tx.instant();
    }

    pub(crate) fn dismiss_dialog(&mut self, tx: &mut Tx) {
        let Some(dialog) = self.dialog.take() else {
            return;
        };
        self.clear_dialog_edits();
        self.restore_dialog_focus(dialog.opener.as_deref(), tx);
        tx.instant();
    }

    pub(crate) fn clear_dialog_edits(&mut self) {
        self.label_edits.clear();
        self.label_add_edit.replace_text("");
        self.speaker_edits.clear();
        self.speaker_errors.clear();
        self.new_speaker_edit.replace_text("");
        self.new_speaker_error = None;
        self.rename_session_edit.replace_text("");
        self.rename_session_error = None;
        self.insert_draft = None;
        self.adjust_time_draft = None;
    }

    pub(crate) fn dismiss_dialog_or_ask(&mut self, tx: &mut Tx) {
        if let Some(DialogState {
            kind: DialogKind::Labels(dialog),
            ..
        }) = self.dialog.as_mut()
        {
            if dialog.close_move_menu() {
                tx.focus_when_shown("label-move-target", true);
                tx.instant();
                return;
            }
            if let Some(id) = dialog.cancel_delete() {
                tx.focus_when_shown(label_delete_key(id), true);
                tx.instant();
                return;
            }
        }
        self.dismiss_dialog(tx);
    }

    fn restore_dialog_focus(&mut self, opener: Option<&str>, tx: &mut Tx) {
        if let Some(opener) = opener {
            if opener == "session-filter-trigger" || opener == "strip-label-button" {
                tx.focus_when_shown(opener, true);
                return;
            }
            if opener == "insert-row" {
                self.list_focus_active = false;
                tx.focus_when_shown("insert-row", true);
                return;
            }
            if opener.starts_with("row-") {
                self.list_focus_active = false;
                tx.blur();
                return;
            }
            if let Some(id) = opener
                .strip_prefix("session-")
                .and_then(|text| SessionId::parse(text).ok())
            {
                let shown = self.shelf_view_cached().shown.clone();
                if shown.contains(&id) {
                    self.focus_session = Some(id.clone());
                    self.list_focus_active = true;
                    let key = sidebar::session_widget_key(&id);
                    tx.focus(key.clone(), true);
                    tx.scroll_into_view(key);
                    return;
                }
            }
        }
        self.focus_session_list(tx);
    }

    pub(crate) fn open_label_dialog(&mut self, opener: Option<String>, tx: &mut Tx) {
        self.popup_menu = None;
        self.session_filter_menu_open = false;
        self.filter_menu_open = false;
        self.label_edits.clear();
        for label in self.sessions.labels().entries() {
            self.label_edits
                .push((label.id, TextEdit::new(label.name.clone())));
        }
        self.label_add_edit = TextEdit::new("");
        let first = self
            .sessions
            .labels()
            .entries()
            .first()
            .map(|label| label_input_key(label.id))
            .unwrap_or_else(|| "label-add".to_owned());
        self.dialog = Some(DialogState {
            kind: DialogKind::Labels(LabelDialogState::new()),
            opener,
        });
        tx.focus_when_shown(first, true);
        tx.instant();
    }

    pub(crate) fn label_edit(&self, id: LabelId) -> Option<&TextEdit> {
        self.label_edits
            .iter()
            .find(|(label, _)| *label == id)
            .map(|(_, edit)| edit)
    }

    pub(crate) fn label_edit_mut(&mut self, id: LabelId) -> &mut TextEdit {
        if let Some(index) = self.label_edits.iter().position(|(label, _)| *label == id) {
            return &mut self.label_edits[index].1;
        }
        let name = self.sessions.labels().name_of(&id).to_owned();
        self.label_edits.push((id, TextEdit::new(name)));
        let index = self.label_edits.len().saturating_sub(1);
        &mut self.label_edits[index].1
    }

    fn set_label_dialog_error(&mut self, target: LabelErrorTarget, message: String) {
        if let Some(DialogState {
            kind: DialogKind::Labels(dialog),
            ..
        }) = self.dialog.as_mut()
        {
            dialog.set_error(target, message);
        }
    }

    fn clear_label_dialog_error(&mut self, target: LabelErrorTarget) {
        if let Some(DialogState {
            kind: DialogKind::Labels(dialog),
            ..
        }) = self.dialog.as_mut()
        {
            dialog.clear_error(target);
        }
    }

    pub(crate) fn commit_label_rename(&mut self, id: LabelId) {
        if !matches!(
            self.dialog.as_ref().map(|dialog| &dialog.kind),
            Some(DialogKind::Labels(_))
        ) {
            return;
        }
        let Some(text) = self
            .label_edits
            .iter()
            .find(|(label, _)| *label == id)
            .map(|(_, edit)| edit.text.clone())
        else {
            return;
        };
        let old_name = self.sessions.labels().name_of(&id).to_owned();
        let trimmed = text.trim().to_owned();
        if old_name == trimmed {
            self.clear_label_dialog_error(LabelErrorTarget::Label(id));
            if let Some((_, edit)) = self.label_edits.iter_mut().find(|(label, _)| *label == id)
                && edit.text != trimmed
            {
                edit.replace_text(trimmed);
            }
            return;
        }
        match self.sessions.rename_label(&id, &text) {
            Err(error) => self.set_label_dialog_error(LabelErrorTarget::Label(id), error),
            Ok(_) => {
                self.clear_label_dialog_error(LabelErrorTarget::Label(id));
                if let Some((_, edit)) = self.label_edits.iter_mut().find(|(label, _)| *label == id)
                    && edit.text != trimmed
                {
                    edit.replace_text(trimmed);
                }
                self.bump_shelf();
                self.flow.invalidate_rest();
                self.sync_shelf_focus();
            }
        }
    }

    pub(crate) fn commit_label_add(&mut self, tx: &mut Tx) {
        let text = self.label_add_edit.text.clone();
        match self.sessions.add_label(&text) {
            Err(error) => self.set_label_dialog_error(LabelErrorTarget::Add, error),
            Ok((id, _)) => {
                self.clear_label_dialog_error(LabelErrorTarget::Add);
                self.label_add_edit.replace_text("");
                self.label_edits
                    .push((id, TextEdit::new(text.trim().to_owned())));
                self.bump_shelf();
                self.flow.invalidate_rest();
                tx.focus_when_shown("label-add", true);
            }
        }
        tx.instant();
    }

    pub(crate) fn label_rename_key(&mut self, id: LabelId, ev: &KeyEvent, tx: &mut Tx) -> bool {
        let composing = self
            .label_edits
            .iter()
            .find(|(label, _)| *label == id)
            .is_some_and(|(_, edit)| edit.is_composing());
        if composing {
            return true;
        }
        if ev.mods.cmd || ev.mods.ctrl || ev.mods.alt || ev.mods.logo {
            return false;
        }
        match &ev.key {
            Key::Enter => {
                self.commit_label_rename(id);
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

    pub(crate) fn label_add_key(&mut self, ev: &KeyEvent, tx: &mut Tx) -> bool {
        if self.label_add_edit.is_composing() {
            return true;
        }
        if ev.mods.cmd || ev.mods.ctrl || ev.mods.alt || ev.mods.logo {
            return false;
        }
        match &ev.key {
            Key::Enter => {
                self.commit_label_add(tx);
                true
            }
            Key::Escape => {
                self.dismiss_dialog_or_ask(tx);
                true
            }
            _ => false,
        }
    }

    pub(crate) fn label_rename_blurred(&mut self, id: LabelId, tx: &mut Tx) {
        let composing = self
            .label_edits
            .iter()
            .find(|(label, _)| *label == id)
            .is_some_and(|(_, edit)| edit.is_composing());
        if !composing {
            self.commit_label_rename(id);
            tx.instant();
        }
    }

    pub(crate) fn move_label_in_dialog(&mut self, id: LabelId, delta: i32, tx: &mut Tx) {
        let labels = self.sessions.labels();
        let Some(index) = labels.entries().iter().position(|label| label.id == id) else {
            return;
        };
        let Some(target) = usize::try_from(index as i32 + delta).ok() else {
            return;
        };
        if target >= labels.len() {
            return;
        }
        match self.sessions.move_label(&id, target) {
            Err(error) => self.transient_error = Some(error),
            Ok(_) => {
                self.bump_shelf();
                self.flow.invalidate_rest();
                self.sync_shelf_focus();
            }
        }
        tx.instant();
    }

    pub(crate) fn label_delete_pressed(&mut self, id: LabelId, tx: &mut Tx) {
        let count = self
            .sessions
            .sessions()
            .iter()
            .filter(|stored| stored.session.label == id)
            .count();
        match plan_label_delete(self.sessions.labels(), id, count > 0) {
            LabelDeletePlan::Unavailable => {}
            LabelDeletePlan::DeleteNow(to) => self.finish_remove_label(id, to, tx),
            LabelDeletePlan::Ask { from, to } => {
                if let Some(DialogState {
                    kind: DialogKind::Labels(dialog),
                    ..
                }) = self.dialog.as_mut()
                {
                    dialog.request_delete(from, to);
                }
                tx.focus_when_shown("label-move-target", true);
                tx.instant();
            }
        }
    }

    pub(crate) fn label_delete_cancelled(&mut self, tx: &mut Tx) {
        let focus = if let Some(DialogState {
            kind: DialogKind::Labels(dialog),
            ..
        }) = self.dialog.as_mut()
        {
            dialog.cancel_delete()
        } else {
            None
        };
        if let Some(id) = focus {
            tx.focus_when_shown(label_delete_key(id), true);
        }
        tx.instant();
    }

    pub(crate) fn label_move_menu_toggled(&mut self, tx: &mut Tx) {
        let (open, target) = if let Some(DialogState {
            kind: DialogKind::Labels(dialog),
            ..
        }) = self.dialog.as_mut()
        {
            let open = dialog.toggle_move_menu();
            (open, dialog.move_to)
        } else {
            (false, None)
        };
        if !open {
            tx.focus_when_shown("label-move-target", true);
        } else if let Some(to) = target {
            tx.focus_when_shown(format!("label-move-choice-{}", to.value()), true);
        }
        tx.instant();
    }

    pub(crate) fn label_move_target_chosen(&mut self, id: LabelId, tx: &mut Tx) {
        if let Some(DialogState {
            kind: DialogKind::Labels(dialog),
            ..
        }) = self.dialog.as_mut()
        {
            dialog.choose_move_target(id);
        }
        tx.focus_when_shown("label-move-target", true);
        tx.instant();
    }

    pub(crate) fn label_delete_confirmed(&mut self, tx: &mut Tx) {
        let Some(DialogState {
            kind: DialogKind::Labels(dialog),
            ..
        }) = self.dialog.as_ref()
        else {
            return;
        };
        let (Some(id), Some(to)) = (dialog.ask_delete, dialog.move_to) else {
            return;
        };
        self.finish_remove_label(id, to, tx);
    }

    fn finish_remove_label(&mut self, id: LabelId, to: LabelId, tx: &mut Tx) {
        match self.sessions.remove_label(&id, &to) {
            Err(error) => {
                self.set_label_dialog_error(LabelErrorTarget::Label(id), error);
            }
            Ok(_) => {
                self.shelf.filter.labels.remove(&id);
                self.label_edits.retain(|(label, _)| *label != id);
                self.drop_stale_undo_note();
                if let Some(DialogState {
                    kind: DialogKind::Labels(dialog),
                    ..
                }) = self.dialog.as_mut()
                {
                    dialog.finish_remove(id);
                }
                self.bump_shelf();
                self.flow.invalidate_rest();
                self.sync_shelf_focus();
                let focus = self
                    .sessions
                    .labels()
                    .entries()
                    .first()
                    .map(|label| label_input_key(label.id))
                    .unwrap_or_else(|| "label-add".to_owned());
                tx.focus_when_shown(focus, true);
            }
        }
        tx.instant();
    }

    pub(crate) fn delete_session(&mut self, id: &SessionId) {
        if self.session_running(id) {
            self.transient_error = Some("処理中のセッションは削除できません。".to_owned());
            return;
        }
        let waiting = matches!(self.jobs.standing(id), Some(Standing::Waiting { .. }));
        let was_open = self.open_session_id() == Some(id);
        if let Err(error) = self.sessions.delete(id) {
            self.transient_error = Some(error);
            return;
        }
        if waiting && let Some((_place, effects)) = self.jobs.take_out(id) {
            self.apply_effects(effects);
        }
        self.drop_stale_undo_note();
        if was_open {
            self.view = if self.sessions.sessions().is_empty() {
                InView::Setup {
                    draft: Draft::new(),
                    back: None,
                }
            } else {
                InView::Nothing
            };
            self.live.remove(id);
            self.recording_missing = false;
            self.session_notice = None;
            self.selected = None;
            self.reset_transcript(Mode::Plain);
        }
        self.flow.forget(&sidebar::session_widget_key(id));
        self.bump_shelf();
        self.sync_shelf_focus();
    }
}
