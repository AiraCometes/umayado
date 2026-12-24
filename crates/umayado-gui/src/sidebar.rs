use rune::{
    Color, Cursor, El, FocusGroupMove, GridTrack, GrowthSpec, HasPopup, JustifyItems, JustifySelf,
    LineCap, ScrollSpec, Shape, TextHighlight, Tx, canvas, col, el, row, spacer, text, text_input,
};
use umayado_ui_model::record::RecordId;
use umayado_ui_model::shelf::{EmptyList, RecordState, Row, RowEnd};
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
        .label("一覧の幅")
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

pub(crate) fn record_widget_key(id: &RecordId) -> String {
    format!("record-{}", id.as_str())
}

pub(crate) fn row_more_key(id: &RecordId) -> String {
    format!("record-more-{}", id.as_str())
}

pub(crate) fn row_label_key(id: &RecordId) -> String {
    format!("record-label-{}", id.as_str())
}

fn label_menu_key(label: LabelId) -> String {
    format!("label-menu-{}", label.value())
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

trait SurfaceMix {
    fn hover_surface(&self) -> Rgb;
    fn press_surface(&self) -> Rgb;
}

impl SurfaceMix for SemanticTokens {
    fn hover_surface(&self) -> Rgb {
        self.bg_surface.mix(self.ink_primary, 5)
    }

    fn press_surface(&self) -> Rgb {
        self.bg_surface.mix(self.ink_primary, 9)
    }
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
    let busy = s.session.is_busy();
    let fold = icon_button("fold-sidebar", "一覧をたたむ", fold_icon(&t), &t)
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
            .label("名前で探す")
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
            .label("検索を消す")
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
        .key("record-filter-trigger")
        .role("button")
        .label("絞り込み")
        .has_popup(HasPopup::Menu)
        .expanded(s.record_filter_menu_shown())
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
        .on_press(|state: &mut UiState, tx: &mut Tx| state.toggle_record_filter_menu(tx))
        .child(filter_icon(filter_on, &t));
    let mut new_button = icon_button("new-recording", "新しい録音", plus_icon(&t), &t);
    if busy {
        new_button = new_button
            .aria_disabled(true)
            .cursor(Cursor::Default)
            .hover_fill(Color::TRANSPARENT)
            .press_fill(Color::TRANSPARENT)
            .opacity(0.45);
    } else {
        new_button = new_button.on_press(|state: &mut UiState, tx: &mut Tx| {
            state.new_recording(tx);
        });
    }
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
        .records
        .labels()
        .entries()
        .iter()
        .filter(|label| s.shelf.filter.labels.contains(&label.id))
        .map(|label| label.name.clone())
        .chain(
            RecordState::ALL
                .iter()
                .filter(|state| s.shelf.filter.states.contains(state))
                .map(|state| state.japanese().to_owned()),
        )
        .collect();
    let names = names.join("、");
    let count = s.shelf_view_cached().main.len();
    let clear = el()
        .key("record-filter-clear")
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
            state.clear_record_filter();
            tx.focus("record-filter-trigger", false);
        })
        .child(
            text("解除")
                .font(TextStyle::new(12.0, 400.0).lh(16.0))
                .color(color(t.accent_primary)),
        );
    Some(
        col().key("record-filter-line").w_full().shrink().child(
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
                            .key("record-filter-names")
                            .font(TextStyle::new(12.0, 400.0).lh(18.0))
                            .color(color(t.ink_primary))
                            .min_w(0.0)
                            .shrink()
                            .truncate_fade(),
                    )
                    .child(
                        text(format!("{count} 件"))
                            .key("record-filter-count")
                            .font(TextStyle::new(12.0, 400.0).lh(18.0))
                            .color(color(t.ink_secondary)),
                    )
                    .child(spacer())
                    .child(clear),
            ),
        ),
    )
}

fn record_filter_option_el(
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

pub(crate) fn record_filter_scrim_el() -> El {
    el().key("record-filter-scrim")
        .role("none")
        .absolute(0.0, 0.0)
        .w_full()
        .h_full()
        .anchored_backdrop("record-filter-trigger")
        .on_press(|state: &mut UiState, tx: &mut Tx| state.dismiss_record_filter_menu(tx))
        .on_secondary_press_local(|state: &mut UiState, _event, tx: &mut Tx| {
            state.dismiss_record_filter_menu(tx);
        })
}

pub(crate) fn record_filter_panel_el(s: &UiState, resolved: &ResolvedTheme) -> El {
    let t = resolved.tokens;
    let counts = s.with_shelf_data(|data| s.shelf.counts(data));
    let labels = s.records.labels().entries();
    let mut options = col()
        .key("record-filter-options")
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
        let key = record_filter_label_key(label.id);
        let checked = s.shelf.filter.labels.contains(&label.id);
        let count = counts.label(&label.id);
        let id = label.id;
        options = options.child(
            record_filter_option_el(&key, &label.name, checked, count, first, &t, resolved)
                .on_press(move |state: &mut UiState| state.toggle_record_label_filter(id)),
        );
        first = false;
    }
    options = options.child(
        el().key("record-filter-edit-labels")
            .role("menuitem")
            .label("ラベルを編集…")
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
            .fill(color(t.bg_elevated))
            .hover_fill(color(resolved.flat(t.bg_elevated, Interaction::Hover).fill))
            .press_fill(color(
                resolved.flat(t.bg_elevated, Interaction::Active).fill,
            ))
            .focus_ring(2.0, -2.0, color(t.focus_ring))
            .on_press(|state: &mut UiState, tx: &mut Tx| {
                state.record_filter_menu_open = false;
                state.open_label_dialog(Some("record-filter-trigger".to_owned()), tx);
            })
            .child(outlined_spacer()),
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
    for record_state in RecordState::ALL {
        let key = record_filter_state_key(record_state);
        let checked = s.shelf.filter.states.contains(&record_state);
        let count = counts.state(record_state);
        options = options.child(
            record_filter_option_el(
                &key,
                record_state.japanese(),
                checked,
                count,
                first,
                &t,
                resolved,
            )
            .on_press(move |state: &mut UiState| state.toggle_record_state_filter(record_state)),
        );
        first = false;
    }
    col()
        .key("record-filter-menu")
        .role("menu")
        .label("絞り込み")
        .focus_group()
        .focus_group_wrap(true)
        .on_key(|state: &mut UiState, ev: &KeyEvent, tx: &mut Tx| {
            if matches!(ev.key, Key::Tab)
                && !(ev.mods.cmd || ev.mods.ctrl || ev.mods.alt || ev.mods.logo)
            {
                state.dismiss_record_filter_menu(tx);
                return true;
            }
            false
        })
        .w(FILTER_PANEL_WIDTH)
        .padding(4.0)
        .radius(4.0)
        .fill(color(t.bg_elevated))
        .border(1.0, color(t.border_strong))
        .focus_return("record-filter-trigger")
        .on_escape(|state: &mut UiState, tx: &mut Tx| {
            state.dismiss_record_filter_menu(tx);
        })
        .anchored_fit("record-filter-trigger", Side::Bottom, Align::Start, 8.0)
        .anchored_round()
        .child(options)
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
    }
}

fn row_label(row: &Row) -> String {
    let mut parts = vec![row.name.clone(), row.label.clone()];
    if let Some(length) = &row.length {
        parts.push(length.clone());
    }
    if row.recording_missing {
        parts.push("録音なし".to_owned());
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

fn row_key_action(state: &mut UiState, id: &RecordId, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if ev.mods.cmd || ev.mods.ctrl || ev.mods.alt || ev.mods.logo {
        return false;
    }
    match &ev.key {
        Key::Enter => {
            state.focus_record = Some(id.clone());
            state.open_record(id);
            true
        }
        Key::Text(label) if label.eq_ignore_ascii_case("l") => {
            state.focus_record = Some(id.clone());
            state.list_focus_active = true;
            let row_key = record_widget_key(id);
            state.open_label_menu(id, MenuAnchor::Key(row_key.clone()), row_key, tx);
            true
        }
        Key::Text(label) if label.eq_ignore_ascii_case("a") => {
            state.focus_record = Some(id.clone());
            state.list_focus_active = true;
            if state.record_archived(id) {
                state.unarchive_record(id);
            } else {
                state.archive_record(id);
            }
            true
        }
        Key::Delete => {
            state.focus_record = Some(id.clone());
            state.list_focus_active = true;
            if !state.record_running(id) {
                state.open_delete_dialog(id, record_widget_key(id), tx);
            }
            true
        }
        _ => false,
    }
}

fn row_more_button(id: &RecordId, t: &SemanticTokens) -> El {
    let key = row_more_key(id);
    let id = id.clone();
    let anchor = key.clone();
    el().key(key)
        .role("button")
        .label("この記録の操作")
        .has_popup(HasPopup::Menu)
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
            state.focus_record = Some(id.clone());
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
        .has_popup(HasPopup::Menu)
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
            state.focus_record = Some(id.clone());
            state.list_focus_active = true;
            state.open_label_menu(
                &id,
                MenuAnchor::Key(anchor.clone()),
                record_widget_key(&id),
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
    let key = record_widget_key(&item.id);
    let (_, hover, press) = row_surface(item.open, &t);
    let background = row_background(state, &key, item.open, &t);
    let held = state.held_record().as_ref() == Some(&item.id) || state.flow.hovered(&key);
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
            text("録音なし")
                .key("recording-missing")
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
            state.focus_record = Some(context_id.clone());
            state.list_focus_active = true;
            state.open_row_menu(&context_id, MenuAnchor::Point(point.x, point.y), tx);
        })
        .on_focus_change(move |state: &mut UiState, focused, tx: &mut Tx| {
            if focused {
                state.focus_record = Some(focus_id.clone());
                state.list_focus_active = true;
                let visible = tx.focus_visible();
                state.flow_focus(&focus_flow, visible, tx);
            } else {
                if state.focus_record.as_ref() == Some(&blur_id) {
                    state.list_focus_active = false;
                }
                state.flow_focus(&focus_flow, false, tx);
            }
        })
        .on_press(move |state: &mut UiState, tx: &mut Tx| {
            state.flow.clear_pressed();
            state.focus_record = Some(press_id.clone());
            state.open_record(&press_id);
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
    let key = record_widget_key(&item.id);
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
    let held = state.held_record().as_ref() == Some(&item.id) || state.flow.hovered(&key);
    let status = match &item.end {
        RowEnd::Running { percent } => format!("文字起こし中 {percent}%"),
        RowEnd::Paused => "一時停止".to_owned(),
        RowEnd::Failed => "失敗".to_owned(),
        RowEnd::Time(_) => String::new(),
    };
    let eta = state.progress.eta_seconds.map(fmt_eta).unwrap_or_default();
    let running = matches!(state.session.state(), SessionState::Running(_));
    let pausing = matches!(state.session.state(), SessionState::Pausing(_));
    let mut acts = row().gap(2.0).items_center();
    if running || pausing {
        let pause = el()
            .key("work-pause")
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
        let pause = if running {
            pause.on_press(|state: &mut UiState| state.dispatch(UiAction::Pause))
        } else {
            pause.aria_disabled(true)
        };
        acts = acts.child(pause);
    }
    let stop = el()
        .key("work-stop")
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
        .on_press(|state: &mut UiState| state.dispatch(UiAction::Cancel));
    acts = acts.child(stop);
    acts = acts.child(row_more_button(&item.id, &t));
    let end = overlay_end(
        Some(
            text(eta)
                .font(TextStyle::new(12.0, 400.0).lh(18.0))
                .color(color(t.ink_secondary)),
        ),
        acts,
        held,
    );
    let second = row()
        .w_full()
        .h(18.0)
        .mt(1.0)
        .gap(9.0)
        .items_center()
        .child(
            text(status)
                .key("work-state")
                .font(TextStyle::new(12.0, 600.0).lh(18.0))
                .color(color(t.accent_primary))
                .a11y_hidden(),
        )
        .child(spacer())
        .child(end);
    let fraction = state
        .progress
        .fraction_permille
        .map_or(0.0, |permille| f32::from(permille) / 1000.0)
        .clamp(0.0, 1.0);
    let track_fill = if pausing {
        t.ink_muted
    } else {
        t.accent_primary
    };
    let track = el()
        .w_full()
        .h(2.0)
        .mt(4.0)
        .fill(color(t.border_subtle))
        .a11y_hidden()
        .child(el().w_frac(fraction).h(2.0).fill(color(track_fill)));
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
    let content = col()
        .w_full()
        .min_w(0.0)
        .child(name)
        .child(second)
        .child(track);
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
            state.focus_record = Some(context_id.clone());
            state.list_focus_active = true;
            state.open_row_menu(&context_id, MenuAnchor::Point(point.x, point.y), tx);
        })
        .on_focus_change(move |state: &mut UiState, focused, tx: &mut Tx| {
            if focused {
                state.focus_record = Some(focus_id.clone());
                state.list_focus_active = true;
                let visible = tx.focus_visible();
                state.flow_focus(&focus_flow, visible, tx);
            } else {
                if state.focus_record.as_ref() == Some(&blur_id) {
                    state.list_focus_active = false;
                }
                state.flow_focus(&focus_flow, false, tx);
            }
        })
        .on_press(move |state: &mut UiState, tx: &mut Tx| {
            state.flow.clear_pressed();
            state.focus_record = Some(press_id.clone());
            state.open_record(&press_id);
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

fn active_key(s: &UiState, ids: &[RecordId]) -> String {
    if let Some(focus) = &s.focus_record
        && ids.contains(focus)
    {
        return record_widget_key(focus);
    }
    if let Some(open) = &s.open_record
        && ids.contains(open)
    {
        return record_widget_key(open);
    }
    ids.first().map(record_widget_key).unwrap_or_default()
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
            state.focus_record = Some(id.clone());
            tx.scroll_into_view(record_widget_key(&id));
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
    let ids: Vec<RecordId> = view.main.iter().map(|row| row.id.clone()).collect();
    let archive_ids: Vec<RecordId> = if archive_in_main && archive_open {
        view.archive.iter().map(|row| row.id.clone()).collect()
    } else {
        Vec::new()
    };
    drop(view);
    if count == 0 && !archive_in_main {
        let message = match empty {
            EmptyList::NoMatches => "当てはまる記録はありません",
            EmptyList::NoRecords | EmptyList::None => "記録はありません",
        };
        let mut empty_el = col()
            .key("record-list")
            .role("listbox")
            .label("記録")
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
                el().key("record-filter-reset")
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
    let mut scroll_content = col().key("record-list-content").w_full().shrink();
    if count > 0 {
        let rows = col()
            .key("record-list")
            .role("listbox")
            .label("記録")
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
                    state.shelf_view_cached().main.get(index).map_or_else(
                        || Cow::Borrowed("record-missing"),
                        |row| Cow::Owned(record_widget_key(&row.id)),
                    )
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
        .key("record-list-scroll")
        .w_full()
        .grow(1.0)
        .min_h(90.0)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .child(scroll_content)
}

fn work_section_el(s: &UiState, resolved: &ResolvedTheme) -> Option<El> {
    let t = resolved.tokens;
    let view = s.shelf_view_cached();
    let narrowed = view.narrowed;
    if narrowed {
        drop(view);
        s.shelf_running_id()?;
        let label = format!("文字起こし中 {}%", s.shelf_percent());
        return Some(
            col().key("work-section").w_full().shrink().child(
                row().w_full().px(8.0).child(
                    row()
                        .key("work-collapsed")
                        .w_full()
                        .h(28.0)
                        .px(10.0)
                        .items_center()
                        .a11y_hidden()
                        .child(
                            text(label)
                                .key("work-collapsed-label")
                                .font(TextStyle::new(12.0, 600.0).lh(16.0))
                                .color(color(t.accent_primary)),
                        ),
                ),
            ),
        );
    }
    if view.work.is_empty() {
        return None;
    }
    let ids: Vec<RecordId> = view.work.iter().map(|row| row.id.clone()).collect();
    let count = view.work.len();
    let status_text = view
        .work
        .first()
        .map(|row| row.end.japanese())
        .unwrap_or_default();
    drop(view);
    let header_inner = if s.work_open {
        row()
            .w_full()
            .gap(8.0)
            .items_center()
            .a11y_hidden()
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
            .child(chevron(true, &t))
    } else {
        row()
            .w_full()
            .gap(8.0)
            .items_center()
            .a11y_hidden()
            .child(
                text(&status_text)
                    .key("work-state")
                    .font(TextStyle::new(12.0, 600.0).lh(16.0))
                    .color(color(t.accent_primary)),
            )
            .child(spacer())
            .child(chevron(false, &t))
    };
    let header = el()
        .key("work-toggle")
        .role("button")
        .label(if s.work_open {
            format!("文字起こし {count} 件")
        } else {
            format!("文字起こしを開く {}", status_text)
        })
        .expanded(s.work_open)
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
            state.work_open = !state.work_open;
        })
        .child(header_inner);
    let mut section = col()
        .key("work-section")
        .w_full()
        .shrink()
        .child(row().w_full().px(8.0).child(header));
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
    let ids: Vec<RecordId> = view.archive.iter().map(|row| row.id.clone()).collect();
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
        .label("記録の一覧")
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
        .key("record-list-area")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .child(main_list_el(s, resolved, narrow));
    if let Some(note) = undo_note_el(s, resolved) {
        list_area = list_area.child(note);
    }
    sidebar.child(list_area).child(low)
}

fn undo_note_el(s: &UiState, resolved: &ResolvedTheme) -> Option<El> {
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

fn outlined_spacer() -> El {
    el().w(20.0)
}

struct MenuItemSpec {
    key: String,
    label: String,
    hint: Option<&'static str>,
    checked: Option<bool>,
    destructive: bool,
    disabled: bool,
    autofocus: bool,
    reserve_check: bool,
}

fn menu_item_el(spec: MenuItemSpec, t: &SemanticTokens, resolved: &ResolvedTheme) -> El {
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
    let (title, sealed, body): (&str, bool, El) = match &menu.kind {
        PopupKind::Row { id } => {
            let archived = s.record_archived(id);
            let running = s.record_running(id);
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
                    state.menu_open_record(&open_id, tx);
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
            items = items.child(el().w_full().h(1.0).my(3.0).fill(color(t.border_subtle)));
            let archive_disabled = !archived && running;
            let archive_item = menu_item_el(
                MenuItemSpec {
                    key: "row-menu-archive".to_owned(),
                    label: if archived {
                        "アーカイブから戻す".to_owned()
                    } else {
                        "アーカイブ".to_owned()
                    },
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
                    disabled: running,
                    autofocus: false,
                    reserve_check: false,
                },
                &t,
                resolved,
            );
            let delete_item = if running {
                delete_item
            } else {
                delete_item.on_press(move |state: &mut UiState, tx: &mut Tx| {
                    state.menu_delete(&delete_id, tx);
                })
            };
            items = items.child(delete_item);
            ("記録の操作", false, items)
        }
        PopupKind::Label { id } => {
            let current = s
                .records
                .records()
                .iter()
                .find(|stored| &stored.id == id)
                .map(|stored| stored.record.label);
            let mut items = col().w_full().gap(1.0);
            for label in s.records.labels().entries() {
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
                        state.choose_record_label(&choose_id, label_id, tx);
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
            ("ラベル", true, items)
        }
    };
    let panel = col()
        .key(if sealed { "label-menu" } else { "row-menu" })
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
    resolved: &ResolvedTheme,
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
    let _ = resolved;
    button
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
    let outer = col()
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
    match &dialog.kind {
        DialogKind::Delete { id } => {
            let name = s
                .records
                .records()
                .iter()
                .find(|stored| &stored.id == id)
                .map(|stored| stored.record.name.clone())
                .unwrap_or_default();
            let cancel = dialog_button("delete-cancel", "やめる", false, &t, resolved)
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
                        text("記録を削除")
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
                            text("録音と TXT は残ります。文字起こしはこのアプリから消えます。")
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
            outer.role("alertdialog").label("記録を削除").child(card)
        }
        DialogKind::Labels(dialog_state) => {
            let labels = s.records.labels();
            let label_count = labels.len();
            let mut rows = col().key("label-dialog-body").w_full().px(20.0).gap(2.0);
            let mut move_menu = None;
            for (index, label) in labels.entries().iter().enumerate() {
                let id = label.id;
                let first = index == 0;
                let last = index + 1 == label_count;
                let count = s
                    .records
                    .records()
                    .iter()
                    .filter(|stored| stored.record.label == id)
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
                let up = dialog_small_button(
                    &label_up_key(id),
                    "上へ",
                    "↑",
                    up_disabled,
                    false,
                    &t,
                    resolved,
                );
                let up = if up_disabled {
                    up
                } else {
                    up.on_press(move |state: &mut UiState, tx: &mut Tx| {
                        state.move_label_in_dialog(id, -1, tx);
                    })
                };
                let down_disabled = last;
                let down = dialog_small_button(
                    &label_down_key(id),
                    "下へ",
                    "↓",
                    down_disabled,
                    false,
                    &t,
                    resolved,
                );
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
                    resolved,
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
                    let to = dialog_state
                        .move_to
                        .filter(|to| labels.contains(to))
                        .unwrap_or_else(|| {
                            labels
                                .entries()
                                .iter()
                                .find(|other| other.id != id)
                                .map(|other| other.id)
                                .unwrap_or(id)
                        });
                    let target = dialog_small_button(
                        "label-move-target",
                        "移すラベル",
                        &format!("{} ▼", labels.name_of(&to)),
                        false,
                        false,
                        &t,
                        resolved,
                    )
                    .focusable(true)
                    .w(150.0)
                    .justify_self(JustifySelf::Start)
                    .border(1.0, color(t.border_strong))
                    .fill(color(t.bg_base))
                    .on_press(|state: &mut UiState, tx: &mut Tx| {
                        state.label_move_menu_toggled(tx);
                    });
                    let move_cancel =
                        dialog_button("label-move-cancel", "やめる", false, &t, resolved).on_press(
                            |state: &mut UiState, tx: &mut Tx| {
                                state.label_delete_cancelled(tx);
                            },
                        );
                    let move_confirm =
                        dialog_button("label-move-confirm", "移して削除", true, &t, resolved)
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
                                text(format!("この {count} 件を移すラベル"))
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
                            .label("移すラベル")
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
    }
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
            icon_button("fold-sidebar", "一覧を出す", fold_icon(&t), &t)
                .on_press(|state: &mut UiState, tx: &mut Tx| state.toggle_fold(tx)),
        );
    }
    let open_id = s.open_record.clone();
    if let Some(id) = &open_id
        && let Some(record) = s.records.records().iter().find(|stored| &stored.id == id)
    {
        bar = bar.child(
            flow_name_el(
                s,
                resolved,
                "header-title",
                &record.record.name,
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
    } else if let Some(input) = s.session.input() {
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
    let controls =
        open_id.is_some() || s.session.input().is_some() || !s.projection.rows().is_empty();
    if controls {
        let playing = s.listening.is_playing();
        let play_label = if playing {
            "⏸ 止める"
        } else {
            "▶ 再生"
        };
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
            bar = bar.child(filter_trigger_el_inline(s, &t, resolved, small));
        }
        let state = s.session.state();
        let primary = match state {
            SessionState::Running(_) => Some(("一時停止", Some(UiAction::Pause))),
            SessionState::Pausing(_) => Some(("一時停止中…", None)),
            SessionState::Paused(_) => Some((
                "再開",
                if s.recording_missing {
                    None
                } else {
                    Some(UiAction::Resume)
                },
            )),
            SessionState::Discarding(_) => Some(("一時データを破棄中…", None)),
            SessionState::Cancelling { .. } => Some(("中止しています…", None)),
            SessionState::Failed { .. } if state.resumable_job().is_some() => Some((
                "再開",
                if s.recording_missing {
                    None
                } else {
                    Some(UiAction::Resume)
                },
            )),
            _ => None,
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
                .label(label)
                .focusable(true)
                .h(28.0)
                .px(pad_x)
                .ml(margin_left)
                .radius(4.0)
                .center();
            if let Some(action) = action {
                button = button
                    .cursor(Cursor::Pointer)
                    .fill(color(rest.fill))
                    .hover_fill(color(hover.fill))
                    .press_fill(color(press.fill))
                    .focus_ring(2.0, -2.0, color(t.focus_ring))
                    .on_press(move |state: &mut UiState| state.dispatch(action.clone()))
                    .child(
                        text(label)
                            .font(text_style(MASTER_FONT))
                            .color(color(rest.ink)),
                    );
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
        let active_job = state.active_job().is_some();
        if active_job {
            let cancel_label = if matches!(state, SessionState::Cancelling { .. }) {
                "強制終了"
            } else {
                "中止"
            };
            let cancel = header_danger_button(cancel_label, &t, small)
                .on_press(|state: &mut UiState| state.dispatch(UiAction::Cancel));
            bar = bar.child(cancel);
        }
        if s.recording_missing {
            let relink = header_button(
                "relink-recording",
                "録音を選び直す",
                "録音を選び直す",
                text_style(CONTROL_FONT),
                &t,
            )
            .on_press(|state: &mut UiState, tx: &mut Tx| open_relink_dialog(state, tx));
            bar = bar.child(relink);
        }
    }
    bar
}

fn filter_trigger_el_inline(
    s: &UiState,
    t: &SemanticTokens,
    _resolved: &ResolvedTheme,
    small: bool,
) -> El {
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

pub(crate) fn record_in_list(s: &UiState, id: &RecordId) -> bool {
    if s.folded || s.setup_open {
        return false;
    }
    let view = s.shelf_view_cached();
    view.main.iter().any(|row| &row.id == id)
        || (view.archive_open && view.archive.iter().any(|row| &row.id == id))
}

pub(crate) fn strip_row_el(
    s: &UiState,
    resolved: &ResolvedTheme,
    id: &RecordId,
    main_width: f32,
) -> Option<El> {
    let t = resolved.tokens;
    let small = main_width < 480.0;
    let record = s.records.records().iter().find(|stored| &stored.id == id)?;
    let state = s.session.state();
    let (label, label_color) = match state {
        SessionState::Running(job) => (
            match job.stage {
                Stage::LoadingModels => "モデルを読み込み中",
                Stage::Transcribing => "文字起こし中",
            },
            t.accent_primary,
        ),
        SessionState::Pausing(_) => ("一時停止中…", t.warning),
        SessionState::Paused(_) => ("一時停止", t.warning),
        SessionState::Failed { .. } => ("失敗", t.danger),
        SessionState::Completed { .. } => ("文字起こし済み", t.success),
        SessionState::Discarding(_) => ("一時データを破棄中…", t.warning),
        SessionState::Cancelling { .. } => ("中止しています…", t.warning),
        SessionState::Idle => ("待機中", t.ink_secondary),
    };
    let (decoded_text, total_text) = match state {
        SessionState::Completed { summary, .. } => {
            let total = fmt_elapsed(summary.length.index() / u64::from(RATE));
            (total.clone(), total)
        }
        _ => {
            let times = progress_times(&s.progress);
            match times.split_once(" / ") {
                Some((decoded, total)) => (decoded.to_owned(), total.to_owned()),
                None => (times, String::new()),
            }
        }
    };
    let times = if small || total_text.is_empty() {
        decoded_text
    } else {
        format!("{decoded_text} / {total_text}")
    };
    let fraction = match state {
        SessionState::Completed { .. } => 1.0,
        _ => s
            .progress
            .fraction_permille
            .map_or(0.0, |permille| f32::from(permille) / 1000.0)
            .clamp(0.0, 1.0),
    };
    let bar_fill = match state {
        SessionState::Running(_) => t.accent_primary,
        SessionState::Failed { .. } => t.danger,
        SessionState::Completed { .. } => t.success,
        _ => t.ink_muted,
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
            text(label)
                .key("strip-state")
                .font(TextStyle::new(12.0, 600.0))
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
    if matches!(state, SessionState::Running(_)) {
        if let Some(seconds) = s.progress.eta_seconds {
            strip = strip.child(
                text(fmt_eta(seconds))
                    .font(TextStyle::new(12.0, 400.0))
                    .color(color(t.ink_secondary)),
            );
        }
    } else if matches!(state, SessionState::Completed { .. }) {
        // No remaining time once finished.
    }
    let total = s.projection.rows().len();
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
    if !record_in_list(s, id) {
        let missing = s.missing_for(&record.id, &record.record.recording);
        if missing {
            strip = strip.child(
                text("録音なし")
                    .font(TextStyle::new(12.0, 400.0))
                    .color(color(t.warning)),
            );
        }
        strip = strip.child(
            el().key("strip-label-button")
                .role("button")
                .label(format!(
                    "ラベル {}",
                    s.records.labels().name_of(&record.record.label)
                ))
                .has_popup(HasPopup::Menu)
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
                    let Some(id) = state.open_record.clone() else {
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
                    text(s.records.labels().name_of(&record.record.label).to_owned())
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
        let model = s
            .open_record
            .as_ref()
            .and_then(|id| {
                s.records
                    .records()
                    .iter()
                    .find(|stored| &stored.id == id)
                    .map(|stored| short_model_id(&stored.record.model_ids.asr))
            })
            .or_else(|| state_spec(s.session.state()).map(|spec| short_choice(&spec.models.asr)))
            .unwrap_or_default();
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

pub(crate) fn blank_main_el(s: &UiState, resolved: &ResolvedTheme) -> El {
    let t = resolved.tokens;
    let _ = s;
    col()
        .key("no-record-open")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .fill(color(t.bg_base))
        .child(
            row().w_full().px(16.0).pt(28.0).child(
                text("開いている記録はありません")
                    .font(TextStyle::new(13.0, 400.0).lh(18.0))
                    .color(color(t.ink_secondary)),
            ),
        )
}
