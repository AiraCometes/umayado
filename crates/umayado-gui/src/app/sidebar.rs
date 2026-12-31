use rune::{
    Color, Cursor, El, FocusGroupMove, GridTrack, GrowthSpec, HasPopup, JustifyItems, JustifySelf,
    LineCap, ScrollSpec, Shape, TextHighlight, Tx, canvas, col, el, row, spacer, text, text_input,
};
use umayado_ui_model::jobs::Stage;
use umayado_ui_model::session::SessionId;
use umayado_ui_model::shelf::{EmptyList, Row, RowEnd, SessionState};
use umayado_ui_model::theme::{Interaction, ResolvedTheme};

use super::*;

pub(crate) const SIDEBAR_WIDTH: f32 = 288.0;
pub(crate) const SIDEBAR_NARROW: f32 = 268.0;
pub(crate) const SIDEBAR_WIDE: f32 = 320.0;
pub(crate) const SIDEBAR_MIN: f32 = 220.0;
pub(crate) const SIDEBAR_MAX: f32 = 460.0;
pub(crate) const SIDEBAR_FOLD_MARGIN: f32 = 50.0;
pub(crate) const SIDEBAR_STEP: f32 = 16.0;
pub(crate) const RECORD_HEADER_HEIGHT: f32 = 47.0;
pub(crate) const PLAY_BUTTON_WIDTH_SMALL: f32 = 64.0;
const ROW_STEP: f32 = 52.0;

pub(crate) fn widest(window_width: f32) -> f32 {
    (window_width - 340.0).clamp(SIDEBAR_MIN, SIDEBAR_MAX)
}

pub(crate) fn width(window_width: f32, saved: Option<f32>) -> f32 {
    let default = if window_width >= 1200.0 {
        SIDEBAR_WIDE
    } else if window_width <= 800.0 {
        SIDEBAR_NARROW
    } else {
        SIDEBAR_WIDTH
    };
    saved
        .unwrap_or(default)
        .clamp(SIDEBAR_MIN, widest(window_width))
}

pub(crate) fn grip_el(s: &UiState, resolved: &ResolvedTheme, window_width: f32) -> El {
    let t = resolved.tokens;
    let current = width(window_width, s.settings.sidebar.width_px());
    let left = if s.folded { -3.0 } else { current - 4.0 };
    let line = if s.grip_hovered || s.sidebar_drag.is_some() {
        color(t.border_strong)
    } else {
        Color::TRANSPARENT
    };
    el().key("sidebar-grip")
        .role("separator")
        .label("サイドバーの幅")
        .orientation(Orientation::Vertical)
        .range_value(
            if s.folded { 0.0 } else { f64::from(current) },
            0.0,
            f64::from(widest(window_width)),
        )
        .focusable(true)
        .cursor(Cursor::ResizeColumn)
        .pin(Some(left), Some(0.0), None, Some(0.0))
        .w(7.0)
        .focus_ring(2.0, -2.0, color(t.focus_ring))
        .on_hover_change(|state: &mut UiState, hovered, _tx| {
            state.grip_hovered = hovered;
        })
        .on_drag(move |state: &mut UiState, drag, _tx| {
            state.drag_sidebar(drag, window_width);
        })
        .on_key(move |state: &mut UiState, ev, tx| state.sidebar_grip_key(ev, window_width, tx))
        .child(el().w(1.0).h_full().ml(3.0).fill(line).a11y_hidden())
}

pub(crate) fn session_widget_key(id: &SessionId) -> String {
    format!("session-{}", id.as_str())
}

pub(crate) fn row_more_key(id: &SessionId) -> String {
    format!("session-more-{}", id.as_str())
}

pub(crate) fn row_label_key(id: &SessionId) -> String {
    format!("session-label-{}", id.as_str())
}

pub(crate) fn work_pause_key(id: &SessionId) -> String {
    format!("work-pause-{}", id.as_str())
}

pub(crate) fn work_stop_key(id: &SessionId) -> String {
    format!("work-stop-{}", id.as_str())
}

pub(crate) fn work_state_key(id: &SessionId) -> String {
    format!("work-state-{}", id.as_str())
}

pub(crate) fn work_up_key(id: &SessionId) -> String {
    format!("work-up-{}", id.as_str())
}

pub(crate) fn work_down_key(id: &SessionId) -> String {
    format!("work-down-{}", id.as_str())
}

pub(crate) fn work_take_out_key(id: &SessionId) -> String {
    format!("work-take-out-{}", id.as_str())
}

fn icon_button(key: &str, label: &str, icon: El, t: &SemanticTokens) -> El {
    el().key(key)
        .role("button")
        .label(label.to_owned())
        .focusable(true)
        .cursor(Cursor::Pointer)
        .w(28.0)
        .h(28.0)
        .center()
        .radius(4.0)
        .hover_fill(color(t.hover_surface()))
        .press_fill(color(t.press_surface()))
        .focus_ring(2.0, -2.0, color(t.focus_ring))
        .child(icon.a11y_hidden())
}

fn fold_icon(t: &SemanticTokens) -> El {
    el().w(16.0).h(16.0).center().child(
        el().w(13.0)
            .h(11.0)
            .border(1.2, color(t.ink_secondary))
            .radius(2.0)
            .child(el().w(1.2).h(11.0).ml(3.6).fill(color(t.ink_secondary))),
    )
}

fn plus_icon(t: &SemanticTokens) -> El {
    text("+")
        .font(TextStyle::new(17.0, 400.0).lh(16.0))
        .color(color(t.ink_secondary))
}

fn shape_icon(path: &str, color: Color, size: f32) -> El {
    canvas(
        Shape::new()
            .stroke_svg(path, 1.3, LineCap::Round, color)
            .view_box(16.0, 16.0),
    )
    .w(size)
    .h(size)
    .a11y_hidden()
}

fn search_icon(t: &SemanticTokens) -> El {
    shape_icon(
        "M11.2 7.1a4.1 4.1 0 1 1-8.2 0a4.1 4.1 0 0 1 8.2 0zM10.1 10.1L13.3 13.3",
        color(t.ink_secondary),
        16.0,
    )
}

fn filter_icon(active: bool, t: &SemanticTokens) -> El {
    shape_icon(
        "M2.5 4.5h11M4.5 8h7M6.5 11.5h3",
        color(if active {
            t.accent_primary
        } else {
            t.ink_secondary
        }),
        16.0,
    )
}

fn close_icon(t: &SemanticTokens) -> El {
    shape_icon("M3 3l10 10M13 3L3 13", color(t.ink_secondary), 12.0)
}

fn chevron(open: bool, t: &SemanticTokens) -> El {
    text(if open { "⌄" } else { "›" })
        .font(TextStyle::new(13.0, 500.0).lh(16.0))
        .color(color(t.ink_secondary))
}

fn top_bar_el(s: &UiState, resolved: &ResolvedTheme) -> El {
    let t = resolved.tokens;
    let fold = icon_button("fold-sidebar", "サイドバーを閉じる", fold_icon(&t), &t)
        .on_press(|state: &mut UiState, tx: &mut Tx| state.toggle_fold(tx));
    let search_box = row()
        .key("search-box")
        .grow(1.0)
        .min_w(0.0)
        .h(28.0)
        .pl(7.0)
        .pr(2.0)
        .gap(0.0)
        .items_center()
        .radius(4.0)
        .border(
            1.0,
            if s.search_focused {
                color(t.border_strong)
            } else {
                Color::TRANSPARENT
            },
        )
        .fill(if s.search_focused {
            color(t.bg_base)
        } else {
            Color::TRANSPARENT
        })
        .child(search_icon(&t));
    let search_box = if s.search_focused {
        search_box
    } else {
        search_box.hover_fill(color(t.hover_surface()))
    }
    .child(
        text_input(&s.search_edit, TextStyle::new(13.0, 400.0))
            .key("search-input")
            .single_line()
            .label("名前で検索")
            .placeholder("検索", color(t.ink_secondary))
            .color(color(t.ink_primary))
            .grow(1.0)
            .min_w(0.0)
            .h(26.0)
            .px(6.0)
            .align_y(Align::Center)
            .fill(Color::TRANSPARENT)
            .on_edit(|state: &mut UiState| &mut state.search_edit)
            .on_input_change(|state: &mut UiState, tx: &mut Tx| state.search_changed(tx))
            .on_input_key(|state: &mut UiState, ev, tx| state.search_input_key(ev, tx))
            .select_all_on_focus(true)
            .on_focus_change(|state: &mut UiState, focused, _tx| {
                state.search_focus_changed(focused);
            }),
    );
    let search_box = search_box.child(
        el().key("search-clear")
            .role("button")
            .label("検索をクリア")
            .focusable(true)
            .hidden(s.search_edit.text.is_empty())
            .cursor(Cursor::Pointer)
            .w(24.0)
            .h(24.0)
            .center()
            .radius(3.0)
            .hover_fill(color(t.hover_surface()))
            .press_fill(color(t.press_surface()))
            .focus_ring(2.0, -2.0, color(t.focus_ring))
            .on_press(|state: &mut UiState, tx: &mut Tx| {
                state.clear_search(tx);
                tx.focus("search-input", false);
            })
            .child(close_icon(&t)),
    );
    let filter_on = s.shelf.filter.is_filtered();
    let filter_button = el()
        .key("session-filter-trigger")
        .role("button")
        .label("絞り込み")
        .has_popup(HasPopup::Menu)
        .expanded(s.session_filter_menu_shown())
        .focusable(true)
        .cursor(Cursor::Pointer)
        .w(28.0)
        .h(28.0)
        .center()
        .radius(4.0)
        .hover_fill(color(t.hover_surface()))
        .press_fill(color(t.press_surface()))
        .focus_ring(2.0, -2.0, color(t.focus_ring))
        .help("絞り込み（F）")
        .on_press(|state: &mut UiState, tx: &mut Tx| state.toggle_session_filter_menu(tx))
        .child(filter_icon(filter_on, &t));
    let new_button = icon_button("new-recording", "新しい文字起こし", plus_icon(&t), &t).on_press(
        |state: &mut UiState, tx: &mut Tx| {
            state.new_recording(tx);
        },
    );
    row()
        .key("sidebar-top")
        .w_full()
        .h(RECORD_HEADER_HEIGHT)
        .px(8.0)
        .gap(2.0)
        .items_center()
        .child(fold)
        .child(search_box)
        .child(filter_button)
        .child(new_button)
}

fn filter_line_el(s: &UiState, resolved: &ResolvedTheme) -> Option<El> {
    if !s.shelf.filter.is_filtered() {
        return None;
    }
    let t = resolved.tokens;
    let names: Vec<String> = s
        .sessions
        .labels()
        .entries()
        .iter()
        .filter(|label| s.shelf.filter.labels.contains(&label.id))
        .map(|label| label.name.clone())
        .chain(
            SessionState::ALL
                .iter()
                .filter(|state| s.shelf.filter.states.contains(state))
                .map(|state| state.japanese().to_owned()),
        )
        .collect();
    let names = names.join("、");
    let count = s.shelf_view_cached().main.len();
    let clear = el()
        .key("session-filter-clear")
        .role("button")
        .label("解除")
        .focusable(true)
        .cursor(Cursor::Pointer)
        .h(22.0)
        .px(6.0)
        .radius(3.0)
        .center()
        .hover_fill(color(t.hover_surface()))
        .press_fill(color(t.press_surface()))
        .focus_ring(2.0, -2.0, color(t.focus_ring))
        .on_press(|state: &mut UiState, tx: &mut Tx| {
            state.clear_session_filter();
            tx.focus("session-filter-trigger", false);
        })
        .child(
            text("解除")
                .font(TextStyle::new(12.0, 400.0).lh(16.0))
                .color(color(t.accent_primary)),
        );
    Some(
        col().key("session-filter-line").w_full().shrink().child(
            row().w_full().h(26.0).px(8.0).items_center().child(
                row()
                    .w_full()
                    .h(26.0)
                    .pl(10.0)
                    .pr(4.0)
                    .gap(8.0)
                    .items_center()
                    .child(
                        text(names)
                            .key("session-filter-names")
                            .font(TextStyle::new(12.0, 400.0).lh(18.0))
                            .color(color(t.ink_primary))
                            .min_w(0.0)
                            .shrink()
                            .truncate_fade(),
                    )
                    .child(
                        text(format!("{count} 件"))
                            .key("session-filter-count")
                            .font(TextStyle::new(12.0, 400.0).lh(18.0))
                            .color(color(t.ink_secondary)),
                    )
                    .child(spacer())
                    .child(clear),
            ),
        ),
    )
}

pub(crate) fn row_surface(open: bool, t: &SemanticTokens) -> (Rgb, Rgb, Rgb) {
    if open {
        (
            t.bg_elevated,
            t.bg_elevated.mix(t.ink_primary, 5),
            t.bg_elevated.mix(t.ink_primary, 9),
        )
    } else {
        (
            t.bg_surface,
            t.bg_surface.mix(t.ink_primary, 5),
            t.bg_surface.mix(t.ink_primary, 9),
        )
    }
}

pub(crate) fn row_background(state: &UiState, key: &str, open: bool, t: &SemanticTokens) -> Rgb {
    let (fill, hover, press) = row_surface(open, t);
    if state.flow.pressed(key) {
        press
    } else if state.flow.hovered(key) {
        hover
    } else {
        fill
    }
}

fn end_text(row: &Row, t: &SemanticTokens) -> Option<El> {
    match &row.end {
        RowEnd::Time(value) => Some(
            text(value.clone())
                .font(TextStyle::new(12.0, 400.0).lh(18.0))
                .color(color(t.ink_muted)),
        ),
        RowEnd::Failed => Some(
            text("失敗")
                .font(TextStyle::new(12.0, 600.0).lh(18.0))
                .color(color(t.danger)),
        ),
        RowEnd::Paused => Some(
            text("一時停止")
                .font(TextStyle::new(12.0, 600.0).lh(18.0))
                .color(color(t.warning)),
        ),
        RowEnd::Running { percent } => Some(
            text(format!("文字起こし中 {percent}%"))
                .font(TextStyle::new(12.0, 600.0).lh(18.0))
                .color(color(t.accent_primary)),
        ),
        RowEnd::Waiting { place } => Some(
            text(format!("キュー {place}"))
                .font(TextStyle::new(12.0, 400.0).lh(18.0))
                .color(color(t.ink_secondary)),
        ),
        RowEnd::Done => Some(
            text("文字起こし済み")
                .font(TextStyle::new(12.0, 600.0).lh(18.0))
                .color(color(t.success)),
        ),
    }
}

fn row_label(row: &Row) -> String {
    let mut parts = vec![row.name.clone(), row.label.clone()];
    if let Some(length) = &row.length {
        parts.push(length.clone());
    }
    if row.recording_missing {
        parts.push("音声なし".to_owned());
    }
    if row.txt_stale {
        parts.push("TXT未更新".to_owned());
    }
    let end = row.end.japanese();
    if !end.is_empty() {
        parts.push(end);
    }
    parts.join(" ")
}

#[allow(clippy::too_many_arguments)]
fn flow_name_el(
    s: &UiState,
    resolved: &ResolvedTheme,
    flow_key: &str,
    name: &str,
    font: TextStyle,
    ink: Color,
    background: Color,
    marks: &[Range<usize>],
    hover_here: bool,
    content_key: Option<&str>,
) -> El {
    let t = resolved.tokens;
    let lives = s.flow.lives_for(flow_key);
    let mark_keys: Vec<String> = (0..marks.len())
        .map(|index| format!("flow-mark-{flow_key}-{index}"))
        .collect();
    s.flow.register_marks(flow_key, &mark_keys);
    let content_flow_key = flow_key.to_owned();
    let content_key = content_key
        .map(str::to_owned)
        .unwrap_or_else(|| format!("flow-content-{flow_key}"));
    let mut content = text(name.to_owned())
        .key(content_key)
        .font(font)
        .color(ink)
        .nowrap()
        .w_fit()
        .shrink_by(0.0)
        .live_offset(&lives.offset)
        .on_layout_tx(move |state: &mut UiState, rect: [f32; 4], tx: &mut Tx| {
            state.flow.content_layout(&content_flow_key, rect, tx);
        });
    if !marks.is_empty() {
        let highlights: Vec<TextHighlight> = marks
            .iter()
            .enumerate()
            .map(|(index, range)| {
                TextHighlight::new(range.clone(), color(t.accent_surface))
                    .key(mark_keys[index].clone())
                    .pad(1.0)
                    .radius(2.0)
                    .vpad(0.5)
            })
            .collect();
        content = content.text_highlights(highlights);
    }
    let left = el()
        .key(format!("flow-left-{flow_key}"))
        .absolute(0.0, 0.0)
        .w(1.0)
        .h(19.0)
        .live_rect(&lives.left_rect)
        .live_opacity(&lives.left_opacity)
        .linear_gradient(
            std::f32::consts::FRAC_PI_2,
            [(0.0, background), (1.0, background.alpha(0.0))],
        )
        .a11y_hidden();
    let right = el()
        .key(format!("flow-right-{flow_key}"))
        .absolute(0.0, 0.0)
        .w(1.0)
        .h(19.0)
        .live_rect(&lives.right_rect)
        .live_opacity(&lives.right_opacity)
        .linear_gradient(
            std::f32::consts::FRAC_PI_2,
            [(0.0, background.alpha(0.0)), (1.0, background)],
        )
        .a11y_hidden();
    let view_flow_key = flow_key.to_owned();
    let mut viewport = el()
        .key(format!("flow-view-{flow_key}"))
        .min_w(0.0)
        .h(19.0)
        .clip_x()
        .on_layout_tx(move |state: &mut UiState, rect: [f32; 4], tx: &mut Tx| {
            state.flow.viewport_layout(&view_flow_key, rect, tx);
        });
    if hover_here {
        let hover_key = flow_key.to_owned();
        viewport = viewport.on_hover_change(move |state: &mut UiState, hovered, tx: &mut Tx| {
            state.flow_hover(&hover_key, hovered, tx);
        });
    }
    if s.flow.reduced_motion() {
        viewport = viewport.help(name.to_owned());
    }
    viewport.child(content).child(left).child(right)
}

fn row_key_action(state: &mut UiState, id: &SessionId, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if ev.mods.cmd || ev.mods.ctrl || ev.mods.alt || ev.mods.logo {
        return false;
    }
    match &ev.key {
        Key::Enter => {
            state.focus_session = Some(id.clone());
            state.open_session(id);
            true
        }
        Key::Function(2) => {
            state.focus_session = Some(id.clone());
            state.list_focus_active = true;
            let opener = session_widget_key(id);
            state.open_rename_session_dialog(id, Some(opener), tx);
            true
        }
        Key::Text(label) if label.eq_ignore_ascii_case("l") => {
            state.focus_session = Some(id.clone());
            state.list_focus_active = true;
            let row_key = session_widget_key(id);
            state.open_label_menu(id, MenuAnchor::Key(row_key.clone()), row_key, tx);
            true
        }
        Key::Text(label) if label.eq_ignore_ascii_case("a") => {
            state.focus_session = Some(id.clone());
            state.list_focus_active = true;
            if state.session_archived(id) {
                state.unarchive_session(id);
            } else {
                state.archive_session(id);
            }
            true
        }
        Key::Delete => {
            state.focus_session = Some(id.clone());
            state.list_focus_active = true;
            if !state.session_running(id) {
                state.open_delete_dialog(id, session_widget_key(id), tx);
            }
            true
        }
        _ => false,
    }
}

fn row_more_button(id: &SessionId, t: &SemanticTokens) -> El {
    let key = row_more_key(id);
    let id = id.clone();
    let anchor = key.clone();
    el().key(key)
        .role("button")
        .label("このセッションの操作")
        .focusable(false)
        .cursor(Cursor::Pointer)
        .h(20.0)
        .min_w(22.0)
        .px(5.0)
        .center()
        .radius(3.0)
        .fill(Color::TRANSPARENT)
        .hover_fill(color(t.hover_surface()))
        .press_fill(color(t.press_surface()))
        .on_press(move |state: &mut UiState, tx: &mut Tx| {
            state.flow.clear_pressed();
            state.focus_session = Some(id.clone());
            state.list_focus_active = true;
            state.open_row_menu(&id, MenuAnchor::Key(anchor.clone()), tx);
        })
        .child(
            text("⋯")
                .font(TextStyle::new(15.0, 500.0).lh(18.0))
                .color(color(t.ink_secondary)),
        )
}

fn row_label_button(item: &Row, t: &SemanticTokens) -> El {
    let key = row_label_key(&item.id);
    let id = item.id.clone();
    let anchor = key.clone();
    el().key(key)
        .role("button")
        .label(format!("ラベル {}", item.label))
        .focusable(false)
        .cursor(Cursor::Pointer)
        .h(18.0)
        .px(5.0)
        .ml(-5.0)
        .gap(4.0)
        .items_center()
        .min_w(0.0)
        .shrink()
        .radius(3.0)
        .fill(Color::TRANSPARENT)
        .hover_fill(color(t.hover_surface()))
        .press_fill(color(t.press_surface()))
        .on_press(move |state: &mut UiState, tx: &mut Tx| {
            state.flow.clear_pressed();
            state.focus_session = Some(id.clone());
            state.list_focus_active = true;
            state.open_label_menu(
                &id,
                MenuAnchor::Key(anchor.clone()),
                session_widget_key(&id),
                tx,
            );
        })
        .child(
            text(item.label.clone())
                .font(TextStyle::new(12.0, 400.0).lh(18.0))
                .color(color(t.ink_secondary))
                .min_w(0.0)
                .shrink()
                .truncate_fade()
                .a11y_hidden(),
        )
        .child(
            text("▼")
                .font(TextStyle::new(7.0, 500.0).lh(18.0))
                .color(color(t.ink_secondary))
                .a11y_hidden(),
        )
}

fn overlay_end(rest: Option<El>, acts: El, held: bool) -> El {
    let rest = el()
        .key("row-end-rest")
        .grid_place(0, 1, 0, 1)
        .justify_self(JustifySelf::End)
        .a11y_hidden()
        .child(rest.unwrap_or_else(el));
    let rest = if held {
        rest.group_opacity(0.0, 0.0)
    } else {
        rest.group_opacity(1.0, 0.0)
    };
    let acts_cell = el()
        .key("row-end-acts")
        .grid_place(0, 1, 0, 1)
        .justify_self(JustifySelf::End)
        .child(acts);
    let acts_cell = if held {
        acts_cell.group_opacity(1.0, 1.0)
    } else {
        acts_cell.group_opacity(0.0, 1.0)
    };
    el().key("row-end")
        .h(18.0)
        .grid_columns(&[GridTrack::auto()])
        .justify_items(JustifyItems::End)
        .child(rest)
        .child(acts_cell)
}

fn list_row_el(
    state: &UiState,
    resolved: &ResolvedTheme,
    item: &Row,
    section: ListSection,
    narrow: bool,
) -> El {
    let t = resolved.tokens;
    let key = session_widget_key(&item.id);
    let (_, hover, press) = row_surface(item.open, &t);
    let background = row_background(state, &key, item.open, &t);
    let held = state.held_session().as_ref() == Some(&item.id) || state.flow.hovered(&key);
    let name = flow_name_el(
        state,
        resolved,
        &key,
        &item.name,
        TextStyle::new(13.0, 500.0).lh(19.0),
        color(t.ink_primary),
        color(background),
        &item.marks,
        false,
        None,
    )
    .w_full()
    .min_w(0.0)
    .mr(5.0)
    .a11y_hidden();
    let mut second = row()
        .w_full()
        .h(18.0)
        .mt(1.0)
        .gap(9.0)
        .items_center()
        .child(row_label_button(item, &t));
    if let Some(length) = &item.length
        && !narrow
    {
        second = second.child(
            text(length.clone())
                .key("row-length")
                .font(TextStyle::new(12.0, 400.0).lh(18.0))
                .color(color(t.ink_muted))
                .a11y_hidden(),
        );
    }
    if item.recording_missing {
        second = second.child(
            text("音声なし")
                .key("recording-missing")
                .font(TextStyle::new(12.0, 400.0).lh(18.0))
                .color(color(t.warning))
                .a11y_hidden(),
        );
    }
    if item.txt_stale {
        second = second.child(
            text("TXT未更新")
                .key("txt-stale")
                .font(TextStyle::new(12.0, 400.0).lh(18.0))
                .color(color(t.warning))
                .a11y_hidden(),
        );
    }
    second = second.child(spacer().key("row-spacer"));
    second = second.child(overlay_end(
        end_text(item, &t),
        row_more_button(&item.id, &t),
        held,
    ));
    let content = col().w_full().min_w(0.0).child(name).child(second);
    let id = item.id.clone();
    let focus_id = id.clone();
    let blur_id = id.clone();
    let press_id = id.clone();
    let press_key = key.clone();
    let focus_flow = key.clone();
    let hover_flow = key.clone();
    let more_press_key = key.clone();
    let unmount_key = key.clone();
    let context_id = id.clone();
    let mut element = col()
        .key(key)
        .role("option")
        .label(row_label(item))
        .focusable(true)
        .focus_on_press()
        .a11y_selected(item.open)
        .cursor(Cursor::Pointer)
        .hover_group()
        .w_full()
        .mb(2.0)
        .pt(6.0)
        .pb(6.0)
        .pl(10.0)
        .pr(5.0)
        .radius(4.0)
        .fill(color(background))
        .hover_fill(color(hover))
        .press_fill(color(press))
        .focus_ring(2.0, -2.0, color(t.focus_ring))
        .on_pressing_change(move |state: &mut UiState, pressing, tx| {
            let changed = state.flow.set_pressed(if pressing {
                Some(&more_press_key)
            } else {
                None
            });
            if changed {
                tx.instant();
            }
        })
        .on_hover_change(move |state: &mut UiState, hovered, tx: &mut Tx| {
            state.flow_hover(&hover_flow, hovered, tx);
        })
        .on_unmount(move |state: &mut UiState, _tx: &mut Tx| {
            state.flow.forget(&unmount_key);
        })
        .on_secondary_press(move |state: &mut UiState, point, tx: &mut Tx| {
            state.focus_session = Some(context_id.clone());
            state.list_focus_active = true;
            state.open_row_menu(&context_id, MenuAnchor::Point(point.x, point.y), tx);
        })
        .on_focus_change(move |state: &mut UiState, focused, tx: &mut Tx| {
            if focused {
                state.focus_session = Some(focus_id.clone());
                state.list_focus_active = true;
                let visible = tx.focus_visible();
                state.flow_focus(&focus_flow, visible, tx);
            } else {
                if state.focus_session.as_ref() == Some(&blur_id) {
                    state.list_focus_active = false;
                }
                state.flow_focus(&focus_flow, false, tx);
            }
        })
        .on_press(move |state: &mut UiState, tx: &mut Tx| {
            state.flow.clear_pressed();
            state.focus_session = Some(press_id.clone());
            state.open_session(&press_id);
            tx.focus(press_key.clone(), false);
        })
        .on_key(move |state: &mut UiState, ev: &KeyEvent, tx: &mut Tx| {
            row_key_action(state, &id, ev, tx)
        })
        .child(content);
    if state.flow.reduced_motion() {
        element = element.help(item.name.clone());
    }
    if section == ListSection::Work {
        element = element.hover_group();
    }
    element
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ListSection {
    Main,
    Work,
    Archive,
}

fn work_row_el(state: &UiState, resolved: &ResolvedTheme, item: &Row) -> El {
    let t = resolved.tokens;
    let key = session_widget_key(&item.id);
    let (_, hover, press) = row_surface(item.open, &t);
    let id = item.id.clone();
    let focus_id = id.clone();
    let blur_id = id.clone();
    let press_id = id.clone();
    let press_key = key.clone();
    let focus_flow = key.clone();
    let hover_flow = key.clone();
    let press_observer_key = key.clone();
    let unmount_key = key.clone();
    let context_id = id.clone();
    let background = row_background(state, &key, item.open, &t);
    let held = state.held_session().as_ref() == Some(&item.id) || state.flow.hovered(&key);
    let status = item.end.japanese();
    let status_color = match &item.end {
        RowEnd::Running { .. } => t.accent_primary,
        RowEnd::Waiting { .. } => t.ink_secondary,
        _ => t.accent_primary,
    };
    let job = match state.jobs.standing(&item.id) {
        Some(umayado_ui_model::jobs::Standing::Running(job)) => Some(job),
        _ => None,
    };
    let waiting = matches!(item.end, RowEnd::Waiting { .. });
    let pausing = job.is_some_and(|job| job.phase == umayado_ui_model::jobs::Phase::Pausing);
    let mut acts = row().gap(2.0).items_center();
    if let Some(job) = job {
        let running = job.phase == umayado_ui_model::jobs::Phase::Running;
        let pause = el()
            .key(work_pause_key(&item.id))
            .role("button")
            .label("一時停止")
            .focusable(true)
            .focus_group_item(false)
            .cursor(if running {
                Cursor::Pointer
            } else {
                Cursor::Default
            })
            .h(20.0)
            .px(5.0)
            .radius(3.0)
            .center()
            .hover_fill(color(t.bg_elevated.mix(t.ink_primary, 5)))
            .focus_ring(2.0, -2.0, color(t.focus_ring))
            .child(
                text("一時停止")
                    .font(TextStyle::new(12.0, 500.0).lh(18.0))
                    .color(color(if running { t.ink_primary } else { t.ink_muted })),
            );
        let pause_id = item.id.clone();
        let pause = if running {
            pause.on_press(move |state: &mut UiState| state.pause_session(&pause_id))
        } else {
            pause.aria_disabled(true)
        };
        acts = acts.child(pause);
        let stop_id = item.id.clone();
        let stop = el()
            .key(work_stop_key(&item.id))
            .role("button")
            .label("中止")
            .focusable(true)
            .focus_group_item(false)
            .cursor(Cursor::Pointer)
            .h(20.0)
            .px(5.0)
            .radius(3.0)
            .center()
            .hover_fill(color(t.bg_elevated.mix(t.ink_primary, 5)))
            .focus_ring(2.0, -2.0, color(t.focus_ring))
            .child(
                text("中止")
                    .font(TextStyle::new(12.0, 500.0).lh(18.0))
                    .color(color(t.danger)),
            )
            .on_press(move |state: &mut UiState| state.cancel_session(&stop_id));
        acts = acts.child(stop);
    } else if waiting {
        let place = match item.end {
            RowEnd::Waiting { place } => place,
            _ => 1,
        };
        let first = place <= 1;
        let last = place >= state.jobs.waiting().len();
        for (shift, up) in [
            (umayado_ui_model::jobs::Shift::Up, true),
            (umayado_ui_model::jobs::Shift::Down, false),
        ] {
            let disabled = if up { first } else { last };
            let label = if up {
                "順番を前へ"
            } else {
                "順番を後へ"
            };
            let button_key = if up {
                work_up_key(&item.id)
            } else {
                work_down_key(&item.id)
            };
            let glyph = if up { "↑" } else { "↓" };
            let button_id = item.id.clone();
            let mut button = el()
                .key(button_key)
                .role("button")
                .label(label)
                .focusable(true)
                .focus_group_item(false)
                .cursor(if disabled {
                    Cursor::Default
                } else {
                    Cursor::Pointer
                })
                .h(20.0)
                .min_w(22.0)
                .px(5.0)
                .radius(3.0)
                .center()
                .hover_fill(color(if disabled {
                    t.bg_surface
                } else {
                    t.bg_elevated.mix(t.ink_primary, 5)
                }))
                .focus_ring(2.0, -2.0, color(t.focus_ring))
                .child(
                    text(glyph)
                        .font(TextStyle::new(12.0, 500.0).lh(18.0))
                        .color(color(if disabled { t.ink_muted } else { t.ink_primary })),
                );
            if disabled {
                button = button.aria_disabled(true).opacity(0.45);
            } else {
                button = button.on_press(move |state: &mut UiState, tx: &mut Tx| {
                    state.move_waiting(&button_id, shift, tx);
                });
            }
            acts = acts.child(button);
        }
        let take_id = item.id.clone();
        let take = el()
            .key(work_take_out_key(&item.id))
            .role("button")
            .label("キューから外す")
            .focusable(true)
            .focus_group_item(false)
            .cursor(Cursor::Pointer)
            .h(20.0)
            .px(5.0)
            .radius(3.0)
            .center()
            .hover_fill(color(t.bg_elevated.mix(t.ink_primary, 5)))
            .focus_ring(2.0, -2.0, color(t.focus_ring))
            .child(
                text("キューから外す")
                    .font(TextStyle::new(12.0, 500.0).lh(18.0))
                    .color(color(t.ink_primary)),
            )
            .on_press(move |state: &mut UiState| {
                state.take_out_waiting(&take_id);
            });
        acts = acts.child(take);
    }
    acts = acts.child(row_more_button(&item.id, &t));
    let rest = if waiting {
        item.length.clone().map(|length| {
            text(length)
                .font(TextStyle::new(12.0, 400.0).lh(18.0))
                .color(color(t.ink_secondary))
        })
    } else {
        state
            .progress_for(&item.id)
            .eta_seconds
            .map(fmt_eta)
            .map(|eta| {
                text(eta)
                    .font(TextStyle::new(12.0, 400.0).lh(18.0))
                    .color(color(t.ink_secondary))
            })
    };
    let end = overlay_end(rest, acts, held);
    let second = row()
        .w_full()
        .h(18.0)
        .mt(1.0)
        .gap(9.0)
        .items_center()
        .child(
            text(status)
                .key(work_state_key(&item.id))
                .font(TextStyle::new(12.0, if waiting { 400.0 } else { 600.0 }).lh(18.0))
                .color(color(status_color))
                .a11y_hidden(),
        )
        .child(spacer())
        .child(end);
    let name = flow_name_el(
        state,
        resolved,
        &key,
        &item.name,
        TextStyle::new(13.0, 500.0).lh(19.0),
        color(t.ink_primary),
        color(background),
        &item.marks,
        false,
        None,
    )
    .w_full()
    .min_w(0.0)
    .mr(5.0)
    .a11y_hidden();
    let mut content = col().w_full().min_w(0.0).child(name).child(second);
    if !waiting {
        let fraction = state
            .progress_for(&item.id)
            .fraction_permille
            .map_or(0.0, |permille| f32::from(permille) / 1000.0)
            .clamp(0.0, 1.0);
        let track_fill = if pausing {
            t.ink_muted
        } else {
            t.accent_primary
        };
        content = content.child(
            el().w_full()
                .h(2.0)
                .mt(4.0)
                .fill(color(t.border_subtle))
                .a11y_hidden()
                .child(el().w_frac(fraction).h(2.0).fill(color(track_fill))),
        );
    }
    col()
        .key(key)
        .role("option")
        .label(row_label(item))
        .focusable(true)
        .focus_on_press()
        .a11y_selected(item.open)
        .cursor(Cursor::Pointer)
        .hover_group()
        .w_full()
        .mb(2.0)
        .pt(6.0)
        .pb(6.0)
        .pl(10.0)
        .pr(5.0)
        .radius(4.0)
        .fill(color(background))
        .hover_fill(color(hover))
        .press_fill(color(press))
        .focus_ring(2.0, -2.0, color(t.focus_ring))
        .on_pressing_change(move |state: &mut UiState, pressing, tx| {
            let changed = state.flow.set_pressed(if pressing {
                Some(&press_observer_key)
            } else {
                None
            });
            if changed {
                tx.instant();
            }
        })
        .on_hover_change(move |state: &mut UiState, hovered, tx: &mut Tx| {
            state.flow_hover(&hover_flow, hovered, tx);
        })
        .on_unmount(move |state: &mut UiState, _tx: &mut Tx| {
            state.flow.forget(&unmount_key);
        })
        .on_secondary_press(move |state: &mut UiState, point, tx: &mut Tx| {
            state.focus_session = Some(context_id.clone());
            state.list_focus_active = true;
            state.open_row_menu(&context_id, MenuAnchor::Point(point.x, point.y), tx);
        })
        .on_focus_change(move |state: &mut UiState, focused, tx: &mut Tx| {
            if focused {
                state.focus_session = Some(focus_id.clone());
                state.list_focus_active = true;
                let visible = tx.focus_visible();
                state.flow_focus(&focus_flow, visible, tx);
            } else {
                if state.focus_session.as_ref() == Some(&blur_id) {
                    state.list_focus_active = false;
                }
                state.flow_focus(&focus_flow, false, tx);
            }
        })
        .on_press(move |state: &mut UiState, tx: &mut Tx| {
            state.flow.clear_pressed();
            state.focus_session = Some(press_id.clone());
            state.open_session(&press_id);
            tx.focus(press_key.clone(), false);
        })
        .on_key(move |state: &mut UiState, ev: &KeyEvent, tx: &mut Tx| {
            row_key_action(state, &id, ev, tx)
        })
        .child(content)
}

fn section_header(label: String, count: Option<usize>, open: bool, t: &SemanticTokens) -> El {
    let mut content = row().w_full().gap(8.0).items_center().child(
        text(label)
            .font(TextStyle::new(12.0, 400.0).lh(16.0))
            .color(color(t.ink_secondary)),
    );
    if let Some(count) = count {
        content = content.child(spacer()).child(
            text(count.to_string())
                .font(TextStyle::new(12.0, 400.0).lh(16.0))
                .color(color(t.ink_secondary)),
        );
    }
    content.child(chevron(open, t))
}

fn active_key(s: &UiState, ids: &[SessionId]) -> String {
    if let Some(focus) = &s.focus_session
        && ids.contains(focus)
    {
        return session_widget_key(focus);
    }
    if let Some(open) = s.open_session_id()
        && ids.contains(open)
    {
        return session_widget_key(open);
    }
    ids.first().map(session_widget_key).unwrap_or_default()
}

fn list_focus_handler(
    section: ListSection,
) -> impl Fn(&mut UiState, FocusGroupMove, &mut Tx) + 'static {
    move |state: &mut UiState, mv: FocusGroupMove, tx: &mut Tx| {
        let view = state.shelf_view_cached();
        let id = match section {
            ListSection::Main => view.main.get(mv.index).map(|row| row.id.clone()),
            ListSection::Work => view.work.get(mv.index).map(|row| row.id.clone()),
            ListSection::Archive => view.archive.get(mv.index).map(|row| row.id.clone()),
        };
        drop(view);
        if let Some(id) = id {
            state.focus_session = Some(id.clone());
            tx.scroll_into_view(session_widget_key(&id));
        }
    }
}

fn main_list_el(s: &UiState, resolved: &ResolvedTheme, narrow: bool) -> El {
    let t = resolved.tokens;
    let view = s.shelf_view_cached();
    let count = view.main.len();
    let archive_in_main = view.narrowed && view.archive_count > 0;
    let archive_count = view.archive_count;
    let archive_open = view.archive_open;
    let search_active = view.search_active;
    let empty = view.empty;
    let ids: Vec<SessionId> = view.main.iter().map(|row| row.id.clone()).collect();
    let archive_ids: Vec<SessionId> = if archive_in_main && archive_open {
        view.archive.iter().map(|row| row.id.clone()).collect()
    } else {
        Vec::new()
    };
    drop(view);
    if count == 0 && !archive_in_main {
        let message = match empty {
            EmptyList::NoMatches => "一致するセッションはありません",
            EmptyList::NoSessions | EmptyList::None => "セッションはありません",
        };
        let mut empty_el = col()
            .key("session-list")
            .role("listbox")
            .label("セッション")
            .focusable(true)
            .w_full()
            .px(18.0)
            .pt(14.0)
            .pb(14.0)
            .gap(6.0)
            .child(
                text(message)
                    .font(TextStyle::new(12.0, 400.0).lh(18.0))
                    .color(color(t.ink_secondary))
                    .wrap(),
            );
        if empty == EmptyList::NoMatches && search_active && s.shelf.filter.is_filtered() {
            empty_el = empty_el.child(
                el().key("session-filter-reset")
                    .role("button")
                    .label("検索と絞り込みを解除")
                    .focusable(true)
                    .cursor(Cursor::Pointer)
                    .h(26.0)
                    .px(7.0)
                    .ml(-7.0)
                    .radius(3.0)
                    .center()
                    .hover_fill(color(t.hover_surface()))
                    .press_fill(color(t.press_surface()))
                    .focus_ring(2.0, -2.0, color(t.focus_ring))
                    .on_press(|state: &mut UiState, tx: &mut Tx| {
                        state.clear_search_and_filter(tx);
                        tx.focus("search-input", true);
                    })
                    .child(
                        text("検索と絞り込みを解除")
                            .font(TextStyle::new(12.0, 400.0).lh(18.0))
                            .color(color(t.accent_primary)),
                    ),
            );
        }
        return empty_el;
    }
    let active = active_key(s, &ids);
    let resolved = *resolved;
    let mut scroll_content = col().key("session-list-content").w_full().shrink();
    if count > 0 {
        let rows = col()
            .key("session-list")
            .role("listbox")
            .label("セッション")
            .focus_group()
            .focus_group_active(active)
            .focus_group_wrap(false)
            .on_focus_group_move(list_focus_handler(ListSection::Main))
            .w_full()
            .px(8.0)
            .growth(GrowthSpec::default())
            .virtual_rows(
                count,
                ROW_STEP,
                |state: &UiState, index| {
                    state
                        .shelf_view_cached()
                        .main
                        .get(index)
                        .map_or(Cow::Borrowed("session-missing"), |row| {
                            Cow::Owned(session_widget_key(&row.id))
                        })
                },
                move |state: &UiState, index| {
                    let view = state.shelf_view_cached();
                    let Some(row) = view.main.get(index) else {
                        return el();
                    };
                    list_row_el(state, &resolved, row, ListSection::Main, narrow)
                },
            )
            .virtual_row_heights(|_: &UiState, _| ROW_STEP);
        scroll_content = scroll_content.child(rows);
    }
    if archive_in_main {
        let mut archive = col().key("archive-in-main").w_full().shrink();
        if search_active {
            archive = archive.child(
                row().key("search-archive-heading").w_full().px(8.0).child(
                    row()
                        .w_full()
                        .h(28.0)
                        .px(10.0)
                        .gap(8.0)
                        .items_center()
                        .a11y_hidden()
                        .child(
                            text("アーカイブ")
                                .font(TextStyle::new(12.0, 400.0).lh(16.0))
                                .color(color(t.ink_secondary)),
                        )
                        .child(spacer())
                        .child(
                            text(archive_count.to_string())
                                .font(TextStyle::new(12.0, 400.0).lh(16.0))
                                .color(color(t.ink_secondary)),
                        ),
                ),
            );
        } else {
            let header = el()
                .key("archive-toggle")
                .role("button")
                .label(format!("アーカイブ {archive_count} 件"))
                .expanded(archive_open)
                .focusable(true)
                .cursor(Cursor::Pointer)
                .w_full()
                .h(28.0)
                .px(10.0)
                .radius(4.0)
                .hover_fill(color(t.hover_surface()))
                .press_fill(color(t.press_surface()))
                .focus_ring(2.0, -2.0, color(t.focus_ring))
                .on_press(|state: &mut UiState| {
                    state.shelf.archive_open = !state.shelf.archive_open;
                    state.bump_shelf();
                    state.sync_shelf_focus();
                })
                .child(section_header(
                    "アーカイブ".to_owned(),
                    Some(archive_count),
                    archive_open,
                    &t,
                ));
            archive = archive.child(row().w_full().px(8.0).child(header));
        }
        if archive_open {
            let active_archive = active_key(s, &archive_ids);
            let mut list = col()
                .key("archive-list")
                .role("listbox")
                .label("アーカイブ")
                .focus_group()
                .focus_group_active(active_archive)
                .focus_group_wrap(false)
                .on_focus_group_move(list_focus_handler(ListSection::Archive))
                .w_full()
                .px(8.0)
                .pb(4.0);
            let view = s.shelf_view_cached();
            for row in &view.archive {
                list = list.child(list_row_el(s, &resolved, row, ListSection::Archive, narrow));
            }
            archive = archive.child(list);
        }
        scroll_content = scroll_content.child(archive);
    }
    col()
        .key("session-list-scroll")
        .w_full()
        .grow(1.0)
        .min_h(90.0)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .child(scroll_content)
}

fn work_line_parts(line: &str) -> (&str, Option<&str>) {
    match line.split_once('\u{3000}') {
        Some((running, waiting)) => (running, Some(waiting)),
        None => (line, None),
    }
}

fn work_line_children(
    line: &str,
    first_key: &str,
    second_key: &str,
    t: &SemanticTokens,
) -> Vec<El> {
    let (running, waiting) = work_line_parts(line);
    let mut children = vec![
        text(running.to_owned())
            .key(first_key.to_owned())
            .font(TextStyle::new(12.0, 600.0).lh(16.0))
            .color(color(t.accent_primary))
            .min_w(0.0)
            .truncate_fade()
            .a11y_hidden(),
    ];
    if let Some(waiting) = waiting {
        children.push(
            text(waiting.to_owned())
                .key(second_key.to_owned())
                .font(TextStyle::new(12.0, 400.0).lh(16.0))
                .color(color(t.ink_secondary))
                .min_w(0.0)
                .truncate_fade()
                .a11y_hidden(),
        );
    }
    children
}

fn queue_start_el(resolved: &ResolvedTheme) -> El {
    let t = resolved.tokens;
    el().key("queue-start")
        .role("button")
        .label("キューを開始")
        .focusable(true)
        .cursor(Cursor::Pointer)
        .h(24.0)
        .px(8.0)
        .radius(4.0)
        .center()
        .fill(Color::TRANSPARENT)
        .hover_fill(color(t.hover_surface()))
        .press_fill(color(t.press_surface()))
        .focus_ring(2.0, -2.0, color(t.focus_ring))
        .on_press(|state: &mut UiState| state.release_queue())
        .child(
            text("キューを開始")
                .font(TextStyle::new(12.0, 600.0).lh(16.0))
                .color(color(t.accent_primary)),
        )
}

fn work_section_el(s: &UiState, resolved: &ResolvedTheme) -> Option<El> {
    let t = resolved.tokens;
    let work = s.work_items();
    if work.is_empty() {
        return None;
    }
    let line = s.work_line().unwrap_or_default();
    let view = s.shelf_view_cached();
    let narrowed = view.narrowed;
    if narrowed {
        drop(view);
        let mut line_row = row()
            .key("work-collapsed")
            .w_full()
            .h(28.0)
            .px(10.0)
            .gap(8.0)
            .items_center();
        for child in work_line_children(&line, "work-collapsed-label", "work-collapsed-queue", &t) {
            line_row = line_row.child(child);
        }
        if s.jobs.is_held() {
            line_row = line_row.child(spacer()).child(queue_start_el(resolved));
        }
        return Some(
            col()
                .key("work-section")
                .w_full()
                .shrink()
                .child(row().w_full().px(8.0).child(line_row)),
        );
    }
    let ids: Vec<SessionId> = view.work.iter().map(|row| row.id.clone()).collect();
    let count = view.work.len();
    drop(view);
    let mut header_inner = row().w_full().gap(8.0).items_center().a11y_hidden();
    if s.work_open {
        header_inner = header_inner
            .child(
                text("文字起こし")
                    .font(TextStyle::new(12.0, 400.0).lh(16.0))
                    .color(color(t.ink_secondary)),
            )
            .child(spacer())
            .child(
                text(count.to_string())
                    .font(TextStyle::new(12.0, 400.0).lh(16.0))
                    .color(color(t.ink_secondary)),
            )
            .child(chevron(true, &t));
    } else {
        for child in work_line_children(&line, "work-collapsed-label", "work-collapsed-queue", &t) {
            header_inner = header_inner.child(child);
        }
        header_inner = header_inner.child(spacer()).child(chevron(false, &t));
    }
    let header = el()
        .key("work-toggle")
        .role("button")
        .label(if s.work_open {
            format!("文字起こし {count} 件")
        } else {
            format!("文字起こしを開く {line}")
        })
        .expanded(s.work_open)
        .focusable(true)
        .cursor(Cursor::Pointer)
        .grow(1.0)
        .min_w(0.0)
        .h(28.0)
        .px(10.0)
        .radius(4.0)
        .hover_fill(color(t.hover_surface()))
        .press_fill(color(t.press_surface()))
        .focus_ring(2.0, -2.0, color(t.focus_ring))
        .on_press(|state: &mut UiState| {
            state.work_open = !state.work_open;
        })
        .child(header_inner);
    let mut header_row = row().w_full().px(8.0).gap(4.0).items_center().child(header);
    if s.jobs.is_held() {
        header_row = header_row.child(queue_start_el(resolved));
    }
    let mut section = col()
        .key("work-section")
        .w_full()
        .shrink()
        .child(header_row);
    if s.work_open {
        let active = active_key(s, &ids);
        let view = s.shelf_view_cached();
        let mut list = col()
            .key("work-list")
            .role("listbox")
            .label("文字起こし")
            .focus_group()
            .focus_group_active(active)
            .focus_group_wrap(false)
            .on_focus_group_move(list_focus_handler(ListSection::Work))
            .w_full()
            .px(8.0)
            .pb(4.0);
        for row in &view.work {
            list = list.child(work_row_el(s, resolved, row));
        }
        section = section.child(list);
    }
    Some(section)
}

fn archive_section_el(s: &UiState, resolved: &ResolvedTheme, narrow: bool) -> El {
    let t = resolved.tokens;
    let view = s.shelf_view_cached();
    let count = view.archive_count;
    let open = view.archive_open;
    let ids: Vec<SessionId> = view.archive.iter().map(|row| row.id.clone()).collect();
    drop(view);
    let header = el()
        .key("archive-toggle")
        .role("button")
        .label(format!("アーカイブ {count} 件"))
        .expanded(open)
        .focusable(true)
        .cursor(Cursor::Pointer)
        .w_full()
        .h(28.0)
        .px(10.0)
        .radius(4.0)
        .hover_fill(color(t.hover_surface()))
        .press_fill(color(t.press_surface()))
        .focus_ring(2.0, -2.0, color(t.focus_ring))
        .on_press(|state: &mut UiState| {
            state.shelf.archive_open = !state.shelf.archive_open;
            state.bump_shelf();
            state.sync_shelf_focus();
        })
        .child(section_header(
            "アーカイブ".to_owned(),
            Some(count),
            open,
            &t,
        ));
    let mut section = col()
        .key("archive-section")
        .w_full()
        .shrink()
        .child(row().w_full().px(8.0).child(header));
    if open {
        let view = s.shelf_view_cached();
        let active = active_key(s, &ids);
        let mut list = col()
            .key("archive-list")
            .role("listbox")
            .label("アーカイブ")
            .focus_group()
            .focus_group_active(active)
            .focus_group_wrap(false)
            .on_focus_group_move(list_focus_handler(ListSection::Archive))
            .w_full()
            .px(8.0)
            .pb(4.0)
            .max_h(260.0)
            .scroll(ScrollSpec {
                stick_bottom: false,
            });
        for row in &view.archive {
            list = list.child(list_row_el(s, resolved, row, ListSection::Archive, narrow));
        }
        section = section.child(list);
    }
    section
}

pub(crate) fn sidebar_el(s: &UiState, resolved: &ResolvedTheme, window_width: f32) -> El {
    let t = resolved.tokens;
    let width = width(window_width, s.settings.sidebar.width_px());
    let narrow = width < 264.0;
    let mut low = col()
        .key("sidebar-low")
        .w_full()
        .shrink()
        .max_h_frac(0.62)
        .pt(4.0)
        .border_sides([1.0, 0.0, 0.0, 0.0], color(t.border_subtle));
    if let Some(work) = work_section_el(s, resolved) {
        low = low.child(work);
    }
    let narrowed = s.shelf_view_cached().narrowed;
    if !narrowed {
        low = low.child(archive_section_el(s, resolved, narrow));
    }
    let settings = el()
        .key("settings-trigger")
        .role("button")
        .label("詳細設定")
        .focusable(true)
        .cursor(Cursor::Pointer)
        .h(28.0)
        .px(10.0)
        .radius(4.0)
        .hover_fill(color(t.hover_surface()))
        .press_fill(color(t.press_surface()))
        .focus_ring(2.0, -2.0, color(t.focus_ring))
        .on_press(|state: &mut UiState| {
            state.set_screen(ActiveScreen::Settings(SettingsSection::Appearance));
        })
        .child(
            text("詳細設定")
                .font(TextStyle::new(12.0, 400.0).lh(16.0))
                .color(color(t.ink_secondary)),
        );
    let settings_row = row()
        .key("settings-row")
        .w_full()
        .h(34.0)
        .px(8.0)
        .pb(6.0)
        .items_center()
        .child(settings);
    low = low.child(settings_row);
    let mut sidebar = col()
        .key("sidebar")
        .role("region")
        .label("セッション一覧")
        .w(width)
        .h_full()
        .min_h(0.0)
        .shrink()
        .fill(color(t.bg_surface))
        .border_sides([0.0, 1.0, 0.0, 0.0], color(t.border_subtle))
        .child(top_bar_el(s, resolved));
    if let Some(line) = filter_line_el(s, resolved) {
        sidebar = sidebar.child(line);
    }
    let mut list_area = col()
        .key("session-list-area")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .child(main_list_el(s, resolved, narrow));
    if let Some(note) = super::undo::note_el(s, resolved) {
        list_area = list_area.child(note);
    }
    sidebar.child(list_area).child(low)
}

fn header_button(
    key: &str,
    label: &str,
    text_value: &str,
    font: TextStyle,
    t: &SemanticTokens,
) -> El {
    el().key(key)
        .role("button")
        .label(label.to_owned())
        .focusable(true)
        .cursor(Cursor::Pointer)
        .h(28.0)
        .px(9.0)
        .radius(4.0)
        .center()
        .fill(Color::TRANSPARENT)
        .hover_fill(color(t.bg_base.mix(t.ink_primary, 5)))
        .press_fill(color(t.bg_base.mix(t.ink_primary, 9)))
        .focus_ring(2.0, -2.0, color(t.focus_ring))
        .child(
            text(text_value.to_owned())
                .font(font)
                .color(color(t.ink_primary)),
        )
}

fn header_danger_button(text_value: &str, t: &SemanticTokens, small: bool) -> El {
    el().key("cancel-button")
        .role("button")
        .label(text_value.to_owned())
        .focusable(true)
        .cursor(Cursor::Pointer)
        .h(28.0)
        .px(if small { 6.0 } else { 9.0 })
        .radius(4.0)
        .center()
        .fill(Color::TRANSPARENT)
        .hover_fill(color(t.bg_base.mix(t.ink_primary, 5)))
        .press_fill(color(t.bg_base.mix(t.ink_primary, 9)))
        .focus_ring(2.0, -2.0, color(t.focus_ring))
        .child(
            text(text_value.to_owned())
                .font(text_style(MASTER_FONT))
                .color(color(t.danger)),
        )
}

fn header_edit_button(
    key: &str,
    label: &str,
    enabled: bool,
    marked: bool,
    small: bool,
    t: &SemanticTokens,
    resolved: &ResolvedTheme,
) -> El {
    let ink = if !enabled {
        t.ink_muted
    } else if marked {
        t.accent_primary
    } else {
        t.ink_primary
    };
    let base = el()
        .key(key)
        .role("button")
        .label(label.to_owned())
        .focusable(enabled)
        .cursor(if enabled {
            Cursor::Pointer
        } else {
            Cursor::Default
        })
        .h(28.0)
        .px(if small { 5.0 } else { 8.0 })
        .center()
        .radius(4.0)
        .fill(Color::TRANSPARENT)
        .focus_ring(2.0, -2.0, color(t.focus_ring))
        .child(
            text(label.to_owned())
                .font(text_style(CONTROL_FONT))
                .color(color(ink)),
        );
    if enabled {
        base.hover_fill(color(resolved.flat(t.bg_base, Interaction::Hover).fill))
            .press_fill(color(resolved.flat(t.bg_base, Interaction::Active).fill))
    } else {
        base.aria_disabled(true).opacity(0.45)
    }
}

pub(crate) fn header_el(s: &UiState, resolved: &ResolvedTheme, main_width: f32) -> El {
    let t = resolved.tokens;
    let small = main_width < 480.0;
    let mut bar = row()
        .key("toolbar")
        .w_full()
        .h(RECORD_HEADER_HEIGHT)
        .pl(if s.folded { 8.0 } else { 16.0 })
        .pr(if small { 6.0 } else { 10.0 })
        .gap(2.0)
        .items_center()
        .fill(color(t.bg_base));
    if s.folded {
        bar = bar.child(
            icon_button("fold-sidebar", "サイドバーを開く", fold_icon(&t), &t)
                .on_press(|state: &mut UiState, tx: &mut Tx| state.toggle_fold(tx)),
        );
    }
    let open_id = s.open_session_id().cloned();
    if let Some(id) = &open_id {
        if let Some(rename) = &s.header_rename
            && &rename.id == id
        {
            let input = text_input(&rename.edit, TextStyle::new(14.0, 600.0).lh(19.0))
                .key("session-name-input")
                .single_line()
                .label("セッションの名前")
                .color(color(t.ink_primary))
                .grow(1.0)
                .min_w(0.0)
                .mr(if small { 6.0 } else { 10.0 })
                .h(28.0)
                .px(8.0)
                .align_y(Align::Center)
                .radius(4.0)
                .fill(color(t.bg_base))
                .border(1.0, color(t.border_strong))
                .focus_ring(2.0, 1.0, color(t.focus_ring))
                .autofocus()
                .on_edit_opt(|state: &mut UiState| {
                    state.header_rename.as_mut().map(|rename| &mut rename.edit)
                })
                .on_input_key(|state: &mut UiState, ev: &KeyEvent, tx: &mut Tx| {
                    state.header_rename_key(ev, tx)
                })
                .on_focus_change(|state: &mut UiState, focused: bool, tx: &mut Tx| {
                    if !focused {
                        state.header_rename_blurred(tx);
                    }
                });
            bar = bar.child(input);
            if let Some(error) = &rename.error {
                bar = bar.child(
                    text(error.clone())
                        .key("session-name-error")
                        .font(text_style(SMALL_FONT))
                        .color(color(t.danger))
                        .max_w(180.0)
                        .min_w(0.0)
                        .truncate(),
                );
            }
        } else if let Some(session) = s.saved_session(id) {
            let title = flow_name_el(
                s,
                resolved,
                "header-title",
                &session.name,
                TextStyle::new(14.0, 600.0).lh(19.0),
                color(t.ink_primary),
                color(t.bg_base),
                &[],
                true,
                Some("file-name"),
            )
            .grow(1.0)
            .min_w(0.0);
            let button = row()
                .key("header-title-button")
                .role("button")
                .label(session.name.clone())
                .focusable(true)
                .cursor(Cursor::Pointer)
                .grow(1.0)
                .min_w(0.0)
                .items_center()
                .mr(if small { 6.0 } else { 10.0 })
                .on_press(|state: &mut UiState, tx: &mut Tx| state.start_header_rename(tx))
                .on_key(|state: &mut UiState, ev: &KeyEvent, tx: &mut Tx| {
                    if !(ev.mods.cmd || ev.mods.ctrl || ev.mods.alt || ev.mods.logo)
                        && matches!(ev.key, Key::Enter)
                    {
                        state.start_header_rename(tx);
                        true
                    } else {
                        false
                    }
                })
                .child(title);
            bar = bar.child(button);
        }
    } else if let Some(input) = s.setup_input() {
        bar = bar.child(
            flow_name_el(
                s,
                resolved,
                "header-title",
                &display_file_name(input.as_path()),
                TextStyle::new(14.0, 600.0).lh(19.0),
                color(t.ink_primary),
                color(t.bg_base),
                &[],
                true,
                Some("file-name"),
            )
            .grow(1.0)
            .min_w(0.0)
            .mr(if small { 6.0 } else { 10.0 }),
        );
    } else {
        bar = bar.child(spacer());
    }
    if s.folded
        && s.view_job().is_none()
        && let Some(line) = s.work_line()
    {
        let label = format!("{line}（サイドバーで表示）");
        let mut button = el()
            .key("work-show")
            .role("button")
            .label(label)
            .focusable(true)
            .cursor(Cursor::Pointer)
            .h(28.0)
            .px(if small { 6.0 } else { 9.0 })
            .radius(4.0)
            .center()
            .gap(4.0)
            .fill(Color::TRANSPARENT)
            .hover_fill(color(t.bg_base.mix(t.ink_primary, 5)))
            .press_fill(color(t.bg_base.mix(t.ink_primary, 9)))
            .focus_ring(2.0, -2.0, color(t.focus_ring))
            .on_press(|state: &mut UiState, tx: &mut Tx| state.show_work(tx));
        let (running, waiting) = work_line_parts(&line);
        button = button.child(
            text(running.to_owned())
                .key("work-show-label")
                .font(TextStyle::new(12.0, 600.0).lh(18.0))
                .color(color(t.accent_primary)),
        );
        if let Some(waiting) = waiting {
            button = button.child(
                text(waiting.to_owned())
                    .key("work-show-queue")
                    .font(TextStyle::new(12.0, 400.0).lh(18.0))
                    .color(color(t.ink_secondary)),
            );
        }
        bar = bar.child(button);
    }
    if !small && open_id.is_some() {
        let add = header_edit_button("insert-row", "行を挿入", true, false, small, &t, resolved);
        bar = bar.child(add.on_press(|state: &mut UiState, tx: &mut Tx| {
            state.open_insert_row_from_header(tx);
        }));
    }
    if !small
        && let Some(id) = &open_id
        && (!s.edited.rows().is_empty() || !s.edits.is_empty())
    {
        let undo_enabled = s.edits.can_undo();
        let undo = header_edit_button(
            "edit-undo",
            "元に戻す",
            undo_enabled,
            false,
            small,
            &t,
            resolved,
        );
        bar = bar.child(if undo_enabled {
            undo.on_press(|state: &mut UiState, tx: &mut Tx| state.undo_transcript_edit(tx))
        } else {
            undo
        });
        let redo_enabled = s.edits.can_redo();
        let redo = header_edit_button(
            "edit-redo",
            "やり直す",
            redo_enabled,
            false,
            small,
            &t,
            resolved,
        );
        bar = bar.child(if redo_enabled {
            redo.on_press(|state: &mut UiState, tx: &mut Tx| state.redo_transcript_edit(tx))
        } else {
            redo
        });
        let export_enabled = !s.edited.rows().is_empty();
        let stale = s.saved_session(id).is_some_and(|session| session.txt_stale);
        let export = header_edit_button(
            "export-txt",
            "TXTに書き出す",
            export_enabled,
            stale,
            small,
            &t,
            resolved,
        );
        bar = bar.child(if export_enabled {
            export.on_press(|state: &mut UiState, tx: &mut Tx| state.export_manual(tx))
        } else {
            export
        });
    }
    let controls = open_id.is_some()
        || s.setup_input().is_some()
        || !s.transcript().rows().is_empty()
        || !s.speaker_filter.is_all();
    let waiting = s.view_waiting_place().is_some();
    if controls {
        if !waiting || !s.transcript().rows().is_empty() {
            let playing = s.listening.is_playing();
            let play_label = if playing { "⏸ 停止" } else { "▶ 再生" };
            let play_width = if small {
                PLAY_BUTTON_WIDTH_SMALL
            } else {
                PLAY_BUTTON_WIDTH
            };
            let play = if s.recording_missing {
                el().key("play-button")
                    .role("button")
                    .label("再生")
                    .focusable(true)
                    .aria_disabled(true)
                    .cursor(Cursor::Default)
                    .w(play_width)
                    .h(28.0)
                    .center()
                    .radius(4.0)
                    .child(
                        text(play_label)
                            .key("play-button-label")
                            .font(text_style(MASTER_FONT))
                            .color(color(t.ink_muted))
                            .opacity(0.45),
                    )
            } else {
                el().key("play-button")
                    .role("button")
                    .label(play_label)
                    .focusable(true)
                    .cursor(Cursor::Pointer)
                    .w(play_width)
                    .h(28.0)
                    .center()
                    .radius(4.0)
                    .fill(Color::TRANSPARENT)
                    .hover_fill(color(t.bg_base.mix(t.ink_primary, 5)))
                    .press_fill(color(t.bg_base.mix(t.ink_primary, 9)))
                    .focus_ring(2.0, -2.0, color(t.focus_ring))
                    .on_press(|state: &mut UiState| state.request_playback(Intent::Toggle))
                    .child(
                        text(play_label)
                            .key("play-button-label")
                            .font(text_style(MASTER_FONT))
                            .color(color(t.ink_primary)),
                    )
            };
            bar = bar.child(play);
            if let Some(reason) = playback_notice(s) {
                bar = bar.child(
                    text(reason)
                        .key("playback-notice")
                        .font(text_style((12.0, 400.0)))
                        .color(color(t.danger))
                        .max_w(240.0)
                        .min_w(0.0)
                        .truncate_fade(),
                );
            }
            if s.filter_control_visible() {
                bar = bar.child(filter_trigger_el_inline(s, &t, small));
            }
        }
        let job = s.view_job();
        let primary: Option<(String, Option<&'static str>)> = if let Some(job) = job {
            match job.phase {
                Phase::Running => Some(("一時停止".to_owned(), Some("pause"))),
                Phase::Pausing => Some(("一時停止中…".to_owned(), None)),
                Phase::Cancelling { .. } => Some(("中止中…".to_owned(), None)),
            }
        } else if waiting {
            Some(("キューから外す".to_owned(), Some("take_out")))
        } else {
            let status = open_id
                .as_ref()
                .and_then(|id| s.saved_session(id))
                .map(|session| session.status.clone());
            match status {
                Some(SessionStatus::Interrupted { .. }) => Some((
                    "再開".to_owned(),
                    if s.recording_missing {
                        None
                    } else {
                        Some("resume")
                    },
                )),
                Some(SessionStatus::Failed { .. }) => Some((
                    "再開".to_owned(),
                    if s.recording_missing {
                        None
                    } else {
                        Some("resume")
                    },
                )),
                _ => None,
            }
        };
        if let Some((label, action)) = primary {
            let rest = resolved.filled(t.accent_primary, t.accent_on_primary, Interaction::Rest);
            let hover = resolved.filled(t.accent_primary, t.accent_on_primary, Interaction::Hover);
            let press = resolved.filled(t.accent_primary, t.accent_on_primary, Interaction::Active);
            let pad_x = if small { 8.0 } else { 13.0 };
            let margin_left = if small { 2.0 } else { 4.0 };
            let mut button = el()
                .key("primary-action")
                .role("button")
                .label(label.clone())
                .focusable(true)
                .h(28.0)
                .px(pad_x)
                .ml(margin_left)
                .radius(4.0)
                .center();
            if let Some(action) = action {
                let (base_fill, hover_fill, press_fill, ink) = if action == "take_out" {
                    (
                        Color::TRANSPARENT,
                        color(t.bg_base.mix(t.ink_primary, 5)),
                        color(t.bg_base.mix(t.ink_primary, 9)),
                        t.ink_primary,
                    )
                } else {
                    (
                        color(rest.fill),
                        color(hover.fill),
                        color(press.fill),
                        rest.ink,
                    )
                };
                button = button
                    .cursor(Cursor::Pointer)
                    .fill(base_fill)
                    .hover_fill(hover_fill)
                    .press_fill(press_fill)
                    .focus_ring(2.0, -2.0, color(t.focus_ring))
                    .on_press(move |state: &mut UiState| match action {
                        "pause" => state.pause_view(),
                        "resume" => state.resume_view(),
                        "take_out" => {
                            if let Some(id) = state.open_session_id().cloned() {
                                state.take_out_waiting(&id);
                            }
                        }
                        _ => {}
                    })
                    .child(text(label).font(text_style(MASTER_FONT)).color(color(ink)));
            } else {
                button = button
                    .aria_disabled(true)
                    .cursor(Cursor::Default)
                    .fill(color(t.bg_chrome))
                    .border(1.0, color(t.border_subtle))
                    .child(
                        text(label)
                            .font(text_style(MASTER_FONT))
                            .color(color(t.ink_secondary)),
                    );
            }
            bar = bar.child(button);
        }
        if let Some(job) = s.view_job() {
            let cancel_label = if matches!(job.phase, Phase::Cancelling { .. }) {
                "強制終了"
            } else {
                "中止"
            };
            let cancel = header_danger_button(cancel_label, &t, small)
                .on_press(|state: &mut UiState| state.cancel_view());
            bar = bar.child(cancel);
        }
        if s.recording_missing {
            let relink = header_button(
                "relink-recording",
                "音声ファイルを選び直す",
                "音声ファイルを選び直す",
                text_style(CONTROL_FONT),
                &t,
            )
            .on_press(|state: &mut UiState, tx: &mut Tx| open_relink_dialog(state, tx));
            bar = bar.child(relink);
        }
    }
    if let Some(badge) = super::update::update_badge_el(s, resolved) {
        bar = bar.child(badge);
    }
    bar
}

fn filter_trigger_el_inline(s: &UiState, t: &SemanticTokens, small: bool) -> El {
    let label = filter_label(s);
    let full_label = filter_full_label(s);
    let mut trigger = row()
        .key("filter-trigger")
        .role("combobox")
        .label("話者で絞り込み")
        .a11y_value(full_label.clone())
        .expanded(s.filter_list_shown())
        .has_popup(HasPopup::Listbox)
        .controls("filter-list")
        .focusable(true)
        .press_on_return()
        .cursor(Cursor::Pointer)
        .h(28.0)
        .px(if small { 5.0 } else { 9.0 })
        .gap(4.0)
        .max_w(160.0)
        .min_w(0.0)
        .radius(4.0)
        .items_center()
        .fill(Color::TRANSPARENT)
        .hover_fill(color(t.bg_base.mix(t.ink_primary, 5)))
        .press_fill(color(t.bg_base.mix(t.ink_primary, 9)))
        .focus_ring(2.0, -2.0, color(t.focus_ring))
        .on_focus_change(|state: &mut UiState, focused, tx: &mut Tx| {
            if !focused && state.filter_list_shown() && !tx.focus_within("filter-list") {
                state.filter_menu_open = false;
            }
        })
        .on_press(|state: &mut UiState, tx: &mut Tx| state.toggle_filter_menu(tx));
    if !s.speaker_filter.is_all() && !s.filter_list_shown() {
        trigger = trigger.help(full_label).description("");
    }
    trigger
        .child(
            text(label)
                .key("filter-label")
                .font(text_style(MASTER_FONT))
                .color(color(t.ink_primary))
                .shrink()
                .truncate_fade()
                .a11y_hidden(),
        )
        .child(
            text("▼")
                .key("filter-marker")
                .font(TextStyle::new(7.0, 500.0).lh(16.0))
                .color(color(t.ink_secondary))
                .a11y_hidden(),
        )
}

pub(crate) fn session_in_list(s: &UiState, id: &SessionId) -> bool {
    if s.folded || s.shows_workbench() {
        return false;
    }
    let view = s.shelf_view_cached();
    view.main.iter().any(|row| &row.id == id)
        || (view.archive_open && view.archive.iter().any(|row| &row.id == id))
}

pub(crate) fn strip_row_el(
    s: &UiState,
    resolved: &ResolvedTheme,
    id: &SessionId,
    main_width: f32,
) -> Option<El> {
    let t = resolved.tokens;
    let small = main_width < 480.0;
    let session = s.saved_session(id)?;
    let job = s.view_job();
    let waiting_place = s.view_waiting_place();
    let (label, label_color) = if let Some(job) = job {
        match job.phase {
            Phase::Running => (
                match job.stage {
                    Stage::LoadingModels => "モデルを読み込み中",
                    Stage::Transcribing => "文字起こし中",
                },
                t.accent_primary,
            ),
            Phase::Pausing => ("一時停止中…", t.warning),
            Phase::Cancelling { .. } => ("中止中…", t.warning),
        }
    } else if let Some(place) = waiting_place {
        (&format!("キュー {place}")[..], t.ink_secondary)
    } else {
        match &session.status {
            SessionStatus::Interrupted { .. } => ("一時停止", t.warning),
            SessionStatus::Failed { .. } => ("失敗", t.danger),
            SessionStatus::Done { .. } => ("文字起こし済み", t.success),
        }
    };
    let view_progress = s.view_progress();
    let full_times = progress_times(&view_progress);
    let times = if small {
        full_times
            .split_once(" / ")
            .map_or_else(|| full_times.clone(), |(decoded, _)| decoded.to_owned())
    } else {
        full_times
    };
    let fraction = match (&job, &session.status) {
        (Some(job), _) if job.phase == Phase::Running => view_progress
            .fraction_permille
            .map_or(0.0, |permille| f32::from(permille) / 1000.0)
            .clamp(0.0, 1.0),
        (Some(_), _) => view_progress
            .fraction_permille
            .map_or(0.0, |permille| f32::from(permille) / 1000.0)
            .clamp(0.0, 1.0),
        (None, SessionStatus::Done { .. }) if waiting_place.is_none() => 1.0,
        _ => view_progress
            .fraction_permille
            .map_or(0.0, |permille| f32::from(permille) / 1000.0)
            .clamp(0.0, 1.0),
    };
    let bar_fill = if let Some(job) = job {
        match job.phase {
            Phase::Running => t.accent_primary,
            Phase::Pausing | Phase::Cancelling { .. } => t.ink_muted,
        }
    } else if waiting_place.is_some() {
        t.ink_muted
    } else {
        match &session.status {
            SessionStatus::Failed { .. } => t.danger,
            SessionStatus::Done { .. } => t.success,
            SessionStatus::Interrupted { .. } => t.ink_muted,
        }
    };
    let mut strip = row()
        .key("strip")
        .w_full()
        .h(STRIP_HEIGHT_PX as f32)
        .px(16.0)
        .pb(3.0)
        .gap(if small { 9.0 } else { 12.0 })
        .items_center()
        .fill(color(t.bg_base))
        .border_sides([0.0, 0.0, 1.0, 0.0], color(t.border_subtle))
        .child(
            text(label.to_owned())
                .key("strip-state")
                .font(TextStyle::new(
                    12.0,
                    if waiting_place.is_some() {
                        400.0
                    } else {
                        600.0
                    },
                ))
                .color(color(label_color)),
        );
    if !times.is_empty() {
        strip = strip.child(
            text(times)
                .key("strip-times")
                .font(TextStyle::new(12.0, 500.0).mono())
                .color(color(t.ink_secondary)),
        );
    }
    strip = strip.child(
        el().grow(1.0)
            .min_w(12.0)
            .h(2.0)
            .fill(color(t.border_subtle))
            .child(el().w_frac(fraction).h(2.0).fill(color(bar_fill))),
    );
    if let Some(job) = job
        && job.phase == Phase::Running
        && let Some(seconds) = view_progress.eta_seconds
    {
        strip = strip.child(
            text(fmt_eta(seconds))
                .font(TextStyle::new(12.0, 400.0))
                .color(color(t.ink_secondary)),
        );
    }
    let total = s.edited.rows().len();
    if total > 0 || waiting_place.is_none() {
        let row_count = if s.speaker_filter.is_all() {
            format!("{total} 行")
        } else {
            format!("{} / {total} 行", s.shown.len())
        };
        strip = strip.child(
            text(row_count)
                .key("row-count")
                .font(TextStyle::new(12.0, 500.0).mono())
                .color(color(t.ink_secondary)),
        );
    }
    if !session_in_list(s, id) {
        let missing = s.missing_for(id, &session.recording);
        if missing {
            strip = strip.child(
                text("音声なし")
                    .font(TextStyle::new(12.0, 400.0))
                    .color(color(t.warning)),
            );
        }
        if session.txt_stale {
            strip = strip.child(
                text("TXT未更新")
                    .key("txt-stale")
                    .font(TextStyle::new(12.0, 400.0))
                    .color(color(t.warning)),
            );
        }
        strip = strip.child(
            el().key("strip-label-button")
                .role("button")
                .label(format!(
                    "ラベル {}",
                    s.sessions.labels().name_of(&session.label)
                ))
                .focusable(true)
                .cursor(Cursor::Pointer)
                .h(22.0)
                .px(5.0)
                .ml(-5.0)
                .gap(4.0)
                .items_center()
                .radius(3.0)
                .fill(Color::TRANSPARENT)
                .hover_fill(color(t.bg_base.mix(t.ink_primary, 5)))
                .press_fill(color(t.bg_base.mix(t.ink_primary, 9)))
                .focus_ring(2.0, -2.0, color(t.focus_ring))
                .on_press(|state: &mut UiState, tx: &mut Tx| {
                    let Some(id) = state.open_session_id().cloned() else {
                        return;
                    };
                    state.list_focus_active = false;
                    state.open_label_menu(
                        &id,
                        MenuAnchor::Key("strip-label-button".to_owned()),
                        "strip-label-button".to_owned(),
                        tx,
                    );
                })
                .child(
                    text(s.sessions.labels().name_of(&session.label).to_owned())
                        .key("strip-label")
                        .font(TextStyle::new(12.0, 400.0))
                        .color(color(t.ink_primary)),
                )
                .child(
                    text("▼")
                        .font(TextStyle::new(7.0, 500.0).lh(16.0))
                        .color(color(t.ink_secondary)),
                ),
        );
    }
    if !small {
        let model = short_model_id(&session.model_ids.asr);
        strip = strip.child(
            text(model)
                .key("job-model")
                .font(TextStyle::new(12.0, 400.0).mono())
                .color(color(t.ink_secondary)),
        );
    }
    Some(strip)
}

fn short_model_id(id: &str) -> String {
    let tail = id.rsplit('/').next().unwrap_or(id);
    tail.split(['@', ':']).next().unwrap_or(tail).to_owned()
}

pub(crate) fn blank_main_el(resolved: &ResolvedTheme) -> El {
    let t = resolved.tokens;
    col()
        .key("no-session-open")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .fill(color(t.bg_base))
        .child(
            row().w_full().px(16.0).pt(28.0).child(
                text("開いているセッションはありません")
                    .font(TextStyle::new(13.0, 400.0).lh(18.0))
                    .color(color(t.ink_secondary)),
            ),
        )
}
