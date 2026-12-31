use std::fs;
use std::path::Path;

use rune::{
    Align, Color, Cursor, El, Key, KeyEvent, PhysicalInput, Side, TextEdit, TextStyle, Tx, col, el,
    row, spacer, text, text_input,
};
use umayado_models::json::{self, Value as JsonValue};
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
    Update,
    Licenses(Box<LicenseDialogState>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LicensePage {
    App,
    Runtime,
    Models,
}

pub(crate) struct LicenseDialogState {
    pub(crate) page: LicensePage,
    pub(crate) bundle: Option<LicenseBundle>,
    pub(crate) bundle_note: Option<String>,
    pub(crate) models: Result<Vec<LicenseModelRow>, String>,
    pub(crate) selected_license: String,
    pub(crate) selected_variant: usize,
    pub(crate) selected_notice: usize,
    pub(crate) selected_model_license: String,
}

#[derive(Clone, Debug)]
pub(crate) struct LicenseBundle {
    pub(crate) target: String,
    pub(crate) umayado_license: String,
    pub(crate) umayado_text: String,
    pub(crate) shipped_crate_count: usize,
    pub(crate) crates: Vec<LicenseCrate>,
    pub(crate) license_texts: Vec<LicenseTextGroup>,
    pub(crate) notices: Vec<LicenseNotice>,
    pub(crate) speech_cpp: Vec<SpeechComponent>,
    pub(crate) model_licenses: Vec<NamedText>,
}

#[derive(Clone, Debug)]
pub(crate) struct LicenseCrate {
    pub(crate) name: String,
    pub(crate) version: String,
    pub(crate) source: String,
    pub(crate) license_expression: String,
    pub(crate) resolved_licenses: Vec<String>,
}

#[derive(Clone, Debug)]
pub(crate) struct LicenseTextGroup {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) texts: Vec<String>,
}

#[derive(Clone, Debug)]
pub(crate) struct LicenseNotice {
    pub(crate) title: String,
    pub(crate) source: String,
    pub(crate) file: String,
    pub(crate) text: String,
}

#[derive(Clone, Debug)]
pub(crate) struct SpeechComponent {
    pub(crate) name: String,
    pub(crate) version: String,
    pub(crate) license: String,
    pub(crate) source: String,
    pub(crate) text: String,
}

#[derive(Clone, Debug)]
pub(crate) struct NamedText {
    pub(crate) id: String,
    pub(crate) text: String,
}

#[derive(Clone, Debug)]
pub(crate) struct LicenseModelRow {
    pub(crate) id: String,
    pub(crate) task: String,
    pub(crate) runtime: String,
    pub(crate) format: String,
    pub(crate) license: Option<String>,
    pub(crate) source_url: Option<String>,
    pub(crate) repo_url: Option<String>,
}

const UMAYADO_LICENSE_SELECTION: &str = "__umayado__";
const UNKNOWN_TEXT: &str = "不明";

fn json_text(value: &JsonValue, key: &str) -> Option<String> {
    value.get(key)?.as_str().map(str::to_owned)
}

fn json_texts(value: Option<&JsonValue>) -> Option<Vec<String>> {
    value?
        .as_array()?
        .iter()
        .map(|item| item.as_str().map(str::to_owned))
        .collect()
}

fn parse_license_bundle(text: &str) -> Option<LicenseBundle> {
    let value = json::parse(text)?;
    if value.get("schema")?.as_f64()? != 1.0 {
        return None;
    }
    let umayado = value.get("umayado")?;
    let crates = value
        .get("crates")?
        .as_array()?
        .iter()
        .map(|crate_value| {
            Some(LicenseCrate {
                name: json_text(crate_value, "name")?,
                version: json_text(crate_value, "version")?,
                source: json_text(crate_value, "source").unwrap_or_default(),
                license_expression: json_text(crate_value, "license_expression")
                    .unwrap_or_default(),
                resolved_licenses: json_texts(crate_value.get("resolved_licenses"))?,
            })
        })
        .collect::<Option<Vec<_>>>()?;
    let license_texts = value
        .get("license_texts")?
        .as_array()?
        .iter()
        .map(|group| {
            let id = json_text(group, "id")?;
            let name = json_text(group, "name").unwrap_or_else(|| id.clone());
            let texts = group
                .get("texts")?
                .as_array()?
                .iter()
                .filter_map(|item| {
                    item.get("text")
                        .and_then(JsonValue::as_str)
                        .or_else(|| item.as_str())
                        .map(str::to_owned)
                })
                .collect::<Vec<_>>();
            (!texts.is_empty()).then_some(LicenseTextGroup { id, name, texts })
        })
        .collect::<Option<Vec<_>>>()?;
    let notices = value
        .get("notices")?
        .as_array()?
        .iter()
        .map(|notice| {
            Some(LicenseNotice {
                title: json_text(notice, "title")?,
                source: json_text(notice, "source").unwrap_or_default(),
                file: json_text(notice, "file").unwrap_or_default(),
                text: json_text(notice, "text")?,
            })
        })
        .collect::<Option<Vec<_>>>()?;
    let speech_cpp = value
        .get("speech_cpp")?
        .as_array()?
        .iter()
        .map(|component| {
            Some(SpeechComponent {
                name: json_text(component, "name")?,
                version: json_text(component, "version")?,
                license: json_text(component, "license")?,
                source: json_text(component, "source")?,
                text: json_text(component, "text")?,
            })
        })
        .collect::<Option<Vec<_>>>()?;
    let model_licenses = value
        .get("model_license_texts")?
        .as_array()?
        .iter()
        .map(|model| {
            Some(NamedText {
                id: json_text(model, "license")?,
                text: json_text(model, "text")?,
            })
        })
        .collect::<Option<Vec<_>>>()?;
    Some(LicenseBundle {
        target: json_text(&value, "target").unwrap_or_default(),
        umayado_license: json_text(umayado, "license")?,
        umayado_text: json_text(umayado, "text")?,
        shipped_crate_count: value
            .get("shipped_crate_count")
            .and_then(JsonValue::as_f64)
            .unwrap_or(crates.len() as f64) as usize,
        crates,
        license_texts,
        notices,
        speech_cpp,
        model_licenses,
    })
}

fn read_limited_text(path: &Path, max_bytes: u64) -> Option<String> {
    let metadata = fs::metadata(path).ok()?;
    if metadata.len() > max_bytes {
        return None;
    }
    fs::read_to_string(path).ok()
}

fn load_license_bundle() -> (Option<LicenseBundle>, Option<String>) {
    let Some(path) = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|folder| folder.join("licenses.json")))
    else {
        return (
            None,
            Some(String::from("同梱の licenses.json を探せませんでした。")),
        );
    };
    if !path.is_file() {
        return (
            None,
            Some(String::from(
                "同梱の licenses.json が見つかりません。開発ビルドでは mise run licenses で生成し、実行ファイルの隣に置くと依存クレート一覧とライセンス本文を表示します。",
            )),
        );
    }
    let Some(text) = read_limited_text(&path, 4 * 1024 * 1024) else {
        return (
            None,
            Some(String::from(
                "licenses.json を読み込めませんでした。依存クレートの案内だけを表示します。",
            )),
        );
    };
    match parse_license_bundle(&text) {
        Some(bundle) if !bundle.crates.is_empty() => (Some(bundle), None),
        _ => (
            None,
            Some(String::from(
                "licenses.json の内容を読めませんでした。依存クレートの案内だけを表示します。",
            )),
        ),
    }
}

fn model_task_text(entry: &Entry) -> String {
    entry
        .task()
        .map(|task| task.japanese().to_owned())
        .or_else(|| entry.task_name().map(str::to_owned))
        .unwrap_or_else(|| String::from(UNKNOWN_TEXT))
}

fn scan_license_models(folder: &Path) -> Result<Vec<LicenseModelRow>, String> {
    let catalog = Catalog::scan(folder).map_err(|error| error.to_string())?;
    Ok(catalog
        .models
        .iter()
        .map(|entry| {
            let attribution = entry.attribution();
            LicenseModelRow {
                id: entry.id(),
                task: model_task_text(entry),
                runtime: attribution.runtime.clone(),
                format: attribution.format.clone(),
                license: attribution.license.clone(),
                source_url: attribution.source_url.clone(),
                repo_url: attribution.repo_url.clone(),
            }
        })
        .collect())
}

fn normalized_model_license(license: Option<&str>) -> Option<String> {
    let license = license?.trim();
    if license.is_empty() {
        return None;
    }
    if license.eq_ignore_ascii_case("LicenseRef-OpenMDW-1.1") {
        return Some(String::from("OpenMDW-1.1"));
    }
    Some(license.to_owned())
}

fn fallback_speech_components() -> Vec<SpeechComponent> {
    vec![
        SpeechComponent {
            name: String::from("speech.cpp"),
            version: String::from("0.20.3"),
            license: String::from("MIT"),
            source: String::from("https://github.com/nyosegawa/speech.cpp"),
            text: include_str!("../../../../licenses/speech-cpp/LICENSE")
                .trim()
                .to_owned(),
        },
        SpeechComponent {
            name: String::from("ggml"),
            version: String::from("submodule 2e0321200c448d94b3528ff69e432125967a8430"),
            license: String::from("MIT"),
            source: String::from("https://github.com/nyosegawa/ggml"),
            text: include_str!("../../../../licenses/speech-cpp/ggml-LICENSE")
                .trim()
                .to_owned(),
        },
    ]
}

fn fallback_model_licenses() -> Vec<NamedText> {
    vec![
        NamedText {
            id: String::from("Apache-2.0"),
            text: include_str!("../../../../licenses/models/Apache-2.0.txt")
                .trim()
                .to_owned(),
        },
        NamedText {
            id: String::from("MIT"),
            text: include_str!("../../../../licenses/models/MIT.txt")
                .trim()
                .to_owned(),
        },
        NamedText {
            id: String::from("CC-BY-4.0"),
            text: include_str!("../../../../licenses/models/CC-BY-4.0.txt")
                .trim()
                .to_owned(),
        },
        NamedText {
            id: String::from("OpenMDW-1.1"),
            text: include_str!("../../../../licenses/models/OpenMDW-1.1.txt")
                .trim()
                .to_owned(),
        },
    ]
}

fn known_or_unknown(value: Option<&str>) -> String {
    match value.map(str::trim).filter(|text| !text.is_empty()) {
        Some(text) => text.to_owned(),
        None => String::from(UNKNOWN_TEXT),
    }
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
        DialogKind::Update => {
            let close = dialog_button("update-close", "閉じる", false, &t, resolved)
                .on_press(|state: &mut UiState, tx: &mut Tx| state.dismiss_dialog(tx));
            let card = if let Some(update) = s.available_update() {
                let release = dialog_button(
                    "update-release-link",
                    "GitHub でリリースを見る",
                    false,
                    &t,
                    resolved,
                )
                .on_press(|state: &mut UiState, tx: &mut Tx| {
                    state.open_update_release_page(tx);
                });
                let update_now = dialog_button("update-now", "今すぐ更新", false, &t, resolved)
                    .autofocus()
                    .on_press(|state: &mut UiState, tx: &mut Tx| state.begin_update(tx));
                let notes = if update.manifest.notes.trim().is_empty() {
                    String::from("リリースノートはありません。")
                } else {
                    update.manifest.notes.clone()
                };
                col()
                    .key("update-dialog")
                    .w(620.0)
                    .h(520.0)
                    .shrink()
                    .fill(color(t.bg_base))
                    .border(1.0, color(t.border_strong))
                    .radius(6.0)
                    .child(
                        row().w_full().px(20.0).pt(15.0).pb(10.0).child(
                            text("アップデート")
                                .font(TextStyle::new(15.0, 600.0).lh(22.0))
                                .color(color(t.ink_primary)),
                        ),
                    )
                    .child(
                        col()
                            .key("update-dialog-body")
                            .w_full()
                            .grow(1.0)
                            .min_h(0.0)
                            .px(20.0)
                            .gap(8.0)
                            .child(
                                row()
                                    .key("update-version-row")
                                    .w_full()
                                    .gap(24.0)
                                    .child(
                                        text(format!(
                                            "現在のバージョン v{}",
                                            env!("CARGO_PKG_VERSION")
                                        ))
                                        .key("update-dialog-current-version")
                                        .font(TextStyle::new(12.0, 500.0))
                                        .color(color(t.ink_secondary)),
                                    )
                                    .child(
                                        text(format!(
                                            "新しいバージョン v{}",
                                            update.manifest.version
                                        ))
                                        .key("update-dialog-new-version")
                                        .font(TextStyle::new(12.5, 600.0))
                                        .color(color(t.accent_primary)),
                                    ),
                            )
                            .child(
                                row()
                                    .w_full()
                                    .gap(10.0)
                                    .items_center()
                                    .child(
                                        text(format!("タグ {}", update.manifest.tag))
                                            .key("update-dialog-tag")
                                            .font(text_style(SMALL_FONT))
                                            .color(color(t.ink_secondary)),
                                    )
                                    .child(
                                        text(update.manifest.published_at.clone())
                                            .key("update-dialog-published")
                                            .font(text_style(SMALL_FONT))
                                            .color(color(t.ink_secondary)),
                                    ),
                            )
                            .child(section_label("リリースノート", &t))
                            .child(
                                col()
                                    .key("update-notes")
                                    .w_full()
                                    .grow(1.0)
                                    .min_h(0.0)
                                    .padding(10.0)
                                    .gap(4.0)
                                    .radius(4.0)
                                    .fill(color(t.bg_surface))
                                    .border(1.0, color(t.border_subtle))
                                    .scroll(ScrollSpec {
                                        stick_bottom: false,
                                    })
                                    .child(
                                        text(notes)
                                            .key("update-notes-text")
                                            .font(TextStyle::new(12.5, 400.0).lh(18.0))
                                            .color(color(t.ink_primary))
                                            .w_full()
                                            .wrap(),
                                    ),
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
                            .child(release)
                            .child(spacer())
                            .child(close)
                            .child(update_now),
                    )
            } else {
                col()
                    .key("update-dialog")
                    .w(480.0)
                    .shrink()
                    .fill(color(t.bg_base))
                    .border(1.0, color(t.border_strong))
                    .radius(6.0)
                    .child(
                        row().w_full().px(20.0).pt(15.0).pb(10.0).child(
                            text("アップデート")
                                .font(TextStyle::new(15.0, 600.0).lh(22.0))
                                .color(color(t.ink_primary)),
                        ),
                    )
                    .child(
                        col().w_full().px(20.0).pb(10.0).child(
                            text("利用できる更新はありません。")
                                .font(TextStyle::new(12.5, 400.0))
                                .color(color(t.ink_secondary)),
                        ),
                    )
                    .child(
                        row()
                            .w_full()
                            .px(20.0)
                            .pt(8.0)
                            .pb(16.0)
                            .items_center()
                            .child(spacer())
                            .child(close),
                    )
            };
            outer.role("dialog").label("アップデート").child(card)
        }
        DialogKind::Licenses(state) => {
            let tabs = row()
                .key("licenses-tabs")
                .w_full()
                .gap(6.0)
                .px(20.0)
                .pb(10.0)
                .child(
                    license_tab(
                        "licenses-tab-app",
                        "アプリ本体",
                        state.page == LicensePage::App,
                        &t,
                        resolved,
                    )
                    .on_press(|state: &mut UiState, tx: &mut Tx| {
                        state.set_license_page(LicensePage::App, tx);
                    }),
                )
                .child(
                    license_tab(
                        "licenses-tab-runtime",
                        "推論ランタイム",
                        state.page == LicensePage::Runtime,
                        &t,
                        resolved,
                    )
                    .on_press(|state: &mut UiState, tx: &mut Tx| {
                        state.set_license_page(LicensePage::Runtime, tx);
                    }),
                )
                .child(
                    license_tab(
                        "licenses-tab-models",
                        "導入済みモデル",
                        state.page == LicensePage::Models,
                        &t,
                        resolved,
                    )
                    .on_press(|state: &mut UiState, tx: &mut Tx| {
                        state.set_license_page(LicensePage::Models, tx);
                    }),
                );
            let page = match state.page {
                LicensePage::App => licenses_app_page_el(s, state, resolved),
                LicensePage::Runtime => licenses_runtime_page_el(state, resolved),
                LicensePage::Models => licenses_models_page_el(s, state, resolved),
            };
            let body = col()
                .key("licenses-body")
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .px(20.0)
                .scroll(ScrollSpec {
                    stick_bottom: false,
                })
                .child(page);
            let close = dialog_button("licenses-close", "閉じる", false, &t, resolved)
                .on_press(|state: &mut UiState, tx: &mut Tx| state.dismiss_dialog(tx));
            let footer = row()
                .key("licenses-footer")
                .w_full()
                .px(20.0)
                .pt(12.0)
                .pb(16.0)
                .gap(8.0)
                .items_center()
                .child(
                    text("アプリ本体・推論ランタイム・導入済みモデルの出典とライセンスを確認できます。")
                        .font(TextStyle::new(11.5, 400.0).lh(16.0))
                        .color(color(t.ink_secondary))
                        .grow(1.0)
                        .min_w(0.0)
                        .wrap(),
                )
                .child(close);
            let card = col()
                .key("licenses-dialog")
                .w(800.0)
                .h(620.0)
                .shrink()
                .fill(color(t.bg_base))
                .border(1.0, color(t.border_strong))
                .radius(6.0)
                .child(
                    row()
                        .w_full()
                        .px(20.0)
                        .pt(15.0)
                        .pb(10.0)
                        .items_center()
                        .child(
                            text("出典とライセンス")
                                .font(TextStyle::new(15.0, 600.0).lh(22.0))
                                .color(color(t.ink_primary)),
                        ),
                )
                .child(tabs)
                .child(body)
                .child(footer);
            outer.role("dialog").label("出典とライセンス").child(card)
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

fn license_tab(
    key: &str,
    label: &str,
    selected: bool,
    t: &SemanticTokens,
    resolved: &ResolvedTheme,
) -> El {
    let base = if selected {
        t.accent_surface
    } else {
        t.bg_chrome
    };
    let hover = if selected {
        t.accent_surface
    } else {
        resolved.flat(t.bg_chrome, Interaction::Hover).fill
    };
    let press = if selected {
        t.accent_surface
    } else {
        resolved.flat(t.bg_chrome, Interaction::Active).fill
    };
    el().key(key)
        .role("tab")
        .label(label.to_owned())
        .checked(selected)
        .focusable(true)
        .cursor(Cursor::Pointer)
        .px(12.0)
        .py(6.0)
        .radius(4.0)
        .fill(color(base))
        .border(
            1.0,
            color(if selected {
                t.accent_primary
            } else {
                t.border_subtle
            }),
        )
        .hover_fill(color(hover))
        .press_fill(color(press))
        .focus_ring(2.0, 1.0, color(t.focus_ring))
        .child(
            text(label.to_owned())
                .font(TextStyle::new(12.5, if selected { 600.0 } else { 500.0 }).lh(18.0))
                .color(color(t.ink_primary)),
        )
}

fn license_text_panel(key: &str, body_key: &str, body: &str, resolved: &ResolvedTheme) -> El {
    let t = resolved.tokens;
    col()
        .key(key)
        .w_full()
        .max_h(110.0)
        .px(10.0)
        .py(8.0)
        .radius(4.0)
        .fill(color(t.bg_surface))
        .border(1.0, color(t.border_subtle))
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .child(
            text(body.to_owned())
                .key(body_key.to_owned())
                .font(TextStyle::new(11.0, 400.0).lh(16.0).mono())
                .color(color(t.ink_primary))
                .w_full()
                .wrap(),
        )
}

fn licenses_app_page_el(_s: &UiState, state: &LicenseDialogState, resolved: &ResolvedTheme) -> El {
    let t = resolved.tokens;
    let (license_name, umayado_text) = match state.bundle.as_ref() {
        Some(bundle) => (bundle.umayado_license.clone(), bundle.umayado_text.clone()),
        None => (
            String::from("MIT"),
            include_str!("../../../../LICENSE").trim().to_owned(),
        ),
    };
    let summary = match state.bundle.as_ref() {
        Some(bundle) => format!(
            "同梱クレート {} 件（{}）",
            bundle.shipped_crate_count, bundle.target
        ),
        None => String::from("依存クレート一覧は未生成"),
    };
    let mut page = col()
        .key("licenses-page-app")
        .w_full()
        .gap(10.0)
        .child(section_label("アプリ本体", &t))
        .child(
            row()
                .key("licenses-umayado-summary")
                .w_full()
                .gap(8.0)
                .items_center()
                .child(
                    text("Umayado 0.1.0")
                        .font(TextStyle::new(13.0, 600.0).lh(19.0))
                        .color(color(t.ink_primary)),
                )
                .child(
                    text(format!("— {license_name}"))
                        .font(TextStyle::new(12.0, 500.0).lh(18.0))
                        .color(color(t.ink_secondary)),
                )
                .child(spacer())
                .child(
                    text(summary)
                        .key("licenses-crate-count")
                        .font(TextStyle::new(11.5, 500.0).lh(17.0))
                        .color(color(t.ink_secondary)),
                ),
        );
    if let Some(bundle) = state.bundle.as_ref() {
        let mut selectors = row()
            .key("licenses-text-selectors")
            .w_full()
            .gap(6.0)
            .items_center()
            .child(
                dialog_chip(
                    "licenses-text-umayado",
                    "Umayado",
                    state.selected_license == UMAYADO_LICENSE_SELECTION,
                    &t,
                    resolved,
                )
                .on_press(|state: &mut UiState, tx: &mut Tx| {
                    state.select_license_text(String::from(UMAYADO_LICENSE_SELECTION), tx);
                }),
            );
        for group in &bundle.license_texts {
            let id = group.id.clone();
            let key = format!("licenses-text-{}", group.id);
            selectors = selectors.child(
                dialog_chip(
                    &key,
                    &group.id,
                    state.selected_license == group.id,
                    &t,
                    resolved,
                )
                .on_press(move |state: &mut UiState, tx: &mut Tx| {
                    state.select_license_text(id.clone(), tx);
                }),
            );
        }
        page = page.child(selectors);
        let selected = if state.selected_license == UMAYADO_LICENSE_SELECTION {
            None
        } else {
            bundle
                .license_texts
                .iter()
                .find(|group| group.id == state.selected_license)
                .or_else(|| bundle.license_texts.first())
        };
        let (heading, body, count) = match selected {
            Some(group) => {
                let count = group.texts.len();
                let index = state.selected_variant.min(count.saturating_sub(1));
                let body = group.texts.get(index).cloned().unwrap_or_default();
                (
                    format!("{}（{} / {} 件の著作権表示）", group.name, index + 1, count),
                    body,
                    count,
                )
            }
            None => (
                format!("Umayado — {license_name}"),
                bundle.umayado_text.clone(),
                1,
            ),
        };
        let mut text_head = row()
            .key("licenses-text-head")
            .w_full()
            .gap(8.0)
            .items_center()
            .child(
                text(heading)
                    .key("licenses-text-heading")
                    .font(TextStyle::new(11.5, 600.0).lh(17.0))
                    .color(color(t.ink_secondary))
                    .grow(1.0)
                    .min_w(0.0)
                    .truncate(),
            );
        if count > 1 {
            let index = state.selected_variant.min(count - 1);
            let prev_disabled = index == 0;
            let next_disabled = index + 1 == count;
            let mut prev = dialog_small_button(
                "licenses-text-prev",
                "前の著作権表示",
                "←",
                prev_disabled,
                false,
                &t,
            );
            if !prev_disabled {
                prev = prev.on_press(|state: &mut UiState, tx: &mut Tx| {
                    state.step_license_variant(-1, tx);
                });
            }
            let mut next = dialog_small_button(
                "licenses-text-next",
                "次の著作権表示",
                "→",
                next_disabled,
                false,
                &t,
            );
            if !next_disabled {
                next = next.on_press(|state: &mut UiState, tx: &mut Tx| {
                    state.step_license_variant(1, tx);
                });
            }
            text_head = text_head.child(prev).child(next);
        }
        page = page
            .child(text_head)
            .child(license_text_panel(
                "licenses-text-panel",
                "licenses-text-body",
                &body,
                resolved,
            ))
            .child(section_label(
                &format!("依存クレート（{} 件）", bundle.crates.len()),
                &t,
            ));
        let mut crates = col().key("licenses-crate-list").w_full().gap(2.0);
        for (index, item) in bundle.crates.iter().enumerate() {
            let resolved = if item.resolved_licenses.is_empty() {
                item.license_expression.clone()
            } else {
                item.resolved_licenses.join(", ")
            };
            crates = crates.child(
                text(format!(
                    "{} {} — {} [{}]",
                    item.name, item.version, resolved, item.source
                ))
                .key(format!("licenses-crate-{index}"))
                .font(TextStyle::new(11.5, 400.0).lh(17.0))
                .color(color(t.ink_primary))
                .w_full()
                .wrap(),
            );
        }
        page = page.child(crates);
        if !bundle.notices.is_empty() {
            page = page.child(section_label("第三者通知", &t));
            let mut notices = row()
                .key("licenses-notice-selectors")
                .w_full()
                .gap(6.0)
                .items_center();
            for (index, notice) in bundle.notices.iter().enumerate() {
                let key = format!("licenses-notice-{index}");
                notices = notices.child(
                    dialog_chip(
                        &key,
                        &notice.title,
                        state.selected_notice == index,
                        &t,
                        resolved,
                    )
                    .on_press(move |state: &mut UiState, tx: &mut Tx| {
                        state.select_notice(index, tx);
                    }),
                );
            }
            page = page.child(notices);
            if let Some(notice) = bundle
                .notices
                .get(state.selected_notice)
                .or_else(|| bundle.notices.first())
            {
                page = page
                    .child(
                        text(format!(
                            "{}（{}）— {}",
                            notice.title, notice.file, notice.source
                        ))
                        .key("licenses-notice-title")
                        .font(TextStyle::new(11.5, 600.0).lh(17.0))
                        .color(color(t.ink_secondary))
                        .w_full()
                        .wrap(),
                    )
                    .child(license_text_panel(
                        "licenses-notice-panel",
                        "licenses-notice-body",
                        &notice.text,
                        resolved,
                    ));
            }
        }
    } else {
        page = page
            .child(
                text(
                    state
                        .bundle_note
                        .clone()
                        .unwrap_or_else(|| String::from("同梱の licenses.json が見つかりません。")),
                )
                .key("licenses-bundle-missing")
                .font(TextStyle::new(12.0, 400.0).lh(18.0))
                .color(color(t.ink_secondary))
                .w_full()
                .wrap(),
            )
            .child(section_label("Umayado 本体のライセンス本文", &t))
            .child(license_text_panel(
                "licenses-umayado-text-panel",
                "licenses-umayado-text",
                &umayado_text,
                resolved,
            ));
    }
    page
}

fn licenses_runtime_page_el(state: &LicenseDialogState, resolved: &ResolvedTheme) -> El {
    let t = resolved.tokens;
    let fallback = fallback_speech_components();
    let components: &[SpeechComponent] = state
        .bundle
        .as_ref()
        .map(|bundle| bundle.speech_cpp.as_slice())
        .filter(|components| !components.is_empty())
        .unwrap_or(&fallback);
    let mut page = col()
        .key("licenses-page-runtime")
        .w_full()
        .gap(10.0)
        .child(section_label("推論ランタイム", &t))
        .child(
            text("音声認識・音声区間検出・話者分離は、同梱の speech.cpp と ggml が担当します。")
                .font(TextStyle::new(12.0, 400.0).lh(18.0))
                .color(color(t.ink_secondary))
                .w_full()
                .wrap(),
        );
    for (index, component) in components.iter().enumerate() {
        let panel_key = format!("licenses-runtime-text-panel-{index}");
        let body_key = format!("licenses-runtime-body-{index}");
        page = page.child(
            col()
                .key(format!("licenses-runtime-{index}"))
                .w_full()
                .gap(4.0)
                .px(10.0)
                .py(8.0)
                .radius(4.0)
                .fill(color(t.bg_surface))
                .border(1.0, color(t.border_subtle))
                .child(
                    row()
                        .w_full()
                        .gap(8.0)
                        .items_center()
                        .child(
                            text(format!("{} {}", component.name, component.version))
                                .key(format!("licenses-runtime-title-{index}"))
                                .font(TextStyle::new(12.5, 600.0).lh(18.0))
                                .color(color(t.ink_primary))
                                .grow(1.0)
                                .min_w(0.0)
                                .wrap(),
                        )
                        .child(
                            text(component.license.clone())
                                .font(TextStyle::new(11.5, 600.0).lh(17.0))
                                .color(color(t.accent_primary)),
                        ),
                )
                .child(
                    text(format!("出典: {}", component.source))
                        .key(format!("licenses-runtime-source-{index}"))
                        .font(TextStyle::new(11.5, 400.0).lh(17.0))
                        .color(color(t.ink_secondary))
                        .w_full()
                        .wrap(),
                )
                .child(license_text_panel(
                    &panel_key,
                    &body_key,
                    &component.text,
                    resolved,
                )),
        );
    }
    page
}

fn licenses_models_page_el(
    s: &UiState,
    state: &LicenseDialogState,
    resolved: &ResolvedTheme,
) -> El {
    let t = resolved.tokens;
    let mut page = col()
        .key("licenses-page-models")
        .w_full()
        .gap(10.0)
        .child(section_label("導入済みモデル", &t))
        .child(
            text(format!("モデルフォルダー: {}", s.models_folder.display()))
                .key("licenses-models-folder")
                .font(TextStyle::new(11.5, 400.0).lh(17.0))
                .color(color(t.ink_secondary))
                .w_full()
                .wrap(),
        );
    match &state.models {
        Err(error) => {
            page = page.child(
                text(format!("モデルを読み込めません: {error}"))
                    .key("licenses-models-error")
                    .font(TextStyle::new(12.0, 400.0).lh(18.0))
                    .color(color(t.danger))
                    .w_full()
                    .wrap(),
            );
        }
        Ok(rows) if rows.is_empty() => {
            page = page.child(
                text("モデルが見つかりません。")
                    .key("licenses-models-empty")
                    .font(TextStyle::new(12.0, 400.0).lh(18.0))
                    .color(color(t.ink_secondary)),
            );
        }
        Ok(rows) => {
            let mut list = col().key("licenses-models-list").w_full().gap(5.0);
            for (index, row_data) in rows.iter().enumerate() {
                let license = known_or_unknown(row_data.license.as_deref());
                let source = known_or_unknown(row_data.source_url.as_deref());
                let repo = known_or_unknown(row_data.repo_url.as_deref());
                list = list.child(
                    col()
                        .key(format!("licenses-model-{index}"))
                        .w_full()
                        .gap(2.0)
                        .px(10.0)
                        .py(5.0)
                        .radius(4.0)
                        .fill(color(t.bg_surface))
                        .border(1.0, color(t.border_subtle))
                        .child(
                            text(row_data.id.clone())
                                .key(format!("licenses-model-{index}-id"))
                                .font(TextStyle::new(12.5, 600.0).lh(17.0))
                                .color(color(t.ink_primary))
                                .w_full()
                                .wrap(),
                        )
                        .child(
                            row()
                                .w_full()
                                .gap(12.0)
                                .items_center()
                                .child(
                                    text(format!("タスク: {}", row_data.task))
                                        .key(format!("licenses-model-{index}-task"))
                                        .font(TextStyle::new(11.5, 400.0).lh(16.0))
                                        .color(color(t.ink_secondary)),
                                )
                                .child(
                                    text(format!(
                                        "ランタイム / 形式: {} / {}",
                                        row_data.runtime, row_data.format
                                    ))
                                    .key(format!("licenses-model-{index}-format"))
                                    .font(TextStyle::new(11.5, 400.0).lh(16.0))
                                    .color(color(t.ink_secondary)),
                                ),
                        )
                        .child(
                            text(format!("ライセンス: {license}"))
                                .key(format!("licenses-model-{index}-license"))
                                .font(TextStyle::new(11.5, 500.0).lh(16.0))
                                .color(color(t.ink_primary))
                                .w_full()
                                .wrap(),
                        )
                        .child(
                            text(format!("出典: {source}"))
                                .key(format!("licenses-model-{index}-source"))
                                .font(TextStyle::new(11.5, 400.0).lh(16.0))
                                .color(color(t.ink_secondary))
                                .w_full()
                                .wrap(),
                        )
                        .child(
                            text(format!("リポジトリ: {repo}"))
                                .key(format!("licenses-model-{index}-repo"))
                                .font(TextStyle::new(11.5, 400.0).lh(16.0))
                                .color(color(t.ink_secondary))
                                .w_full()
                                .wrap(),
                        ),
                );
            }
            page = page.child(list);
        }
    }
    let fallback = fallback_model_licenses();
    let model_texts: &[NamedText] = state
        .bundle
        .as_ref()
        .map(|bundle| bundle.model_licenses.as_slice())
        .filter(|texts| !texts.is_empty())
        .unwrap_or(&fallback);
    if !model_texts.is_empty() {
        page = page.child(section_label("モデルのライセンス本文", &t));
        let mut selectors = row()
            .key("licenses-model-license-selectors")
            .w_full()
            .gap(6.0)
            .items_center();
        for text_item in model_texts {
            let id = text_item.id.clone();
            let key = format!("licenses-model-license-{}", text_item.id);
            selectors = selectors.child(
                dialog_chip(
                    &key,
                    &text_item.id,
                    state.selected_model_license == text_item.id,
                    &t,
                    resolved,
                )
                .on_press(move |state: &mut UiState, tx: &mut Tx| {
                    state.select_model_license(id.clone(), tx);
                }),
            );
        }
        page = page.child(selectors);
        let selected = model_texts
            .iter()
            .find(|item| item.id == state.selected_model_license)
            .or_else(|| model_texts.first());
        if let Some(selected) = selected {
            page = page.child(license_text_panel(
                "licenses-model-license-panel",
                "licenses-model-license-body",
                &selected.text,
                resolved,
            ));
        }
    }
    page
}

impl UiState {
    pub(crate) fn open_license_dialog(&mut self, opener: Option<String>, tx: &mut Tx) {
        self.popup_menu = None;
        self.session_filter_menu_open = false;
        self.filter_menu_open = false;
        let (bundle, bundle_note) = load_license_bundle();
        let models = scan_license_models(&self.models_folder);
        let fallback = fallback_model_licenses();
        let model_texts: &[NamedText] = bundle
            .as_ref()
            .map(|bundle| bundle.model_licenses.as_slice())
            .filter(|texts| !texts.is_empty())
            .unwrap_or(&fallback);
        let selected_model_license = models
            .as_ref()
            .ok()
            .and_then(|rows| {
                rows.iter()
                    .filter_map(|row| normalized_model_license(row.license.as_deref()))
                    .find(|license| model_texts.iter().any(|item| &item.id == license))
            })
            .unwrap_or_else(|| String::from("MIT"));
        self.dialog = Some(DialogState {
            kind: DialogKind::Licenses(Box::new(LicenseDialogState {
                page: LicensePage::App,
                bundle,
                bundle_note,
                models,
                selected_license: String::from(UMAYADO_LICENSE_SELECTION),
                selected_variant: 0,
                selected_notice: 0,
                selected_model_license,
            })),
            opener,
        });
        tx.focus_when_shown("licenses-tab-app", true);
        tx.instant();
    }

    pub(crate) fn refresh_license_models(&mut self) {
        let models = scan_license_models(&self.models_folder);
        if let Some(DialogState {
            kind: DialogKind::Licenses(state),
            ..
        }) = self.dialog.as_mut()
        {
            state.models = models;
        }
    }

    pub(crate) fn set_license_page(&mut self, page: LicensePage, tx: &mut Tx) {
        if let Some(DialogState {
            kind: DialogKind::Licenses(state),
            ..
        }) = self.dialog.as_mut()
        {
            state.page = page;
            tx.instant();
        }
    }

    pub(crate) fn select_license_text(&mut self, id: String, tx: &mut Tx) {
        if let Some(DialogState {
            kind: DialogKind::Licenses(state),
            ..
        }) = self.dialog.as_mut()
        {
            state.selected_license = id;
            state.selected_variant = 0;
            tx.instant();
        }
    }

    pub(crate) fn step_license_variant(&mut self, delta: i32, tx: &mut Tx) {
        if let Some(DialogState {
            kind: DialogKind::Licenses(state),
            ..
        }) = self.dialog.as_mut()
        {
            let count = state
                .bundle
                .as_ref()
                .and_then(|bundle| {
                    bundle
                        .license_texts
                        .iter()
                        .find(|group| group.id == state.selected_license)
                })
                .map(|group| group.texts.len())
                .unwrap_or(0);
            if count == 0 {
                return;
            }
            let current = state.selected_variant.min(count - 1);
            state.selected_variant = if delta < 0 {
                current.saturating_sub(1)
            } else {
                (current + 1).min(count - 1)
            };
            tx.instant();
        }
    }

    pub(crate) fn select_notice(&mut self, index: usize, tx: &mut Tx) {
        if let Some(DialogState {
            kind: DialogKind::Licenses(state),
            ..
        }) = self.dialog.as_mut()
        {
            state.selected_notice = index;
            tx.instant();
        }
    }

    pub(crate) fn select_model_license(&mut self, id: String, tx: &mut Tx) {
        if let Some(DialogState {
            kind: DialogKind::Licenses(state),
            ..
        }) = self.dialog.as_mut()
        {
            state.selected_model_license = id;
            tx.instant();
        }
    }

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
            if opener == "session-filter-trigger"
                || opener == "strip-label-button"
                || opener == "settings-licenses-trigger"
                || opener == "licenses-trigger"
                || opener == "update-badge"
                || opener == "update-open-details"
            {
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

#[cfg(test)]
mod license_tests {
    use super::*;

    const SAMPLE: &str = r#"{
        "schema": 1,
        "target": "x86_64-pc-windows-msvc",
        "umayado": {"license": "MIT", "text": "MIT text"},
        "shipped_crate_count": 1,
        "crates": [{
            "name": "demo",
            "version": "1.0.0",
            "source": "crates.io",
            "license_expression": "MIT OR Apache-2.0",
            "resolved_licenses": ["MIT"]
        }],
        "license_texts": [{
            "id": "MIT",
            "name": "MIT License",
            "texts": [{"text": "MIT text"}]
        }],
        "notices": [{
            "title": "rune",
            "source": "https://example.test/rune",
            "file": "THIRD_PARTY_NOTICES.md",
            "text": "notice text"
        }],
        "speech_cpp": [{
            "name": "speech.cpp",
            "version": "0.20.3",
            "license": "MIT",
            "source": "https://github.com/nyosegawa/speech.cpp",
            "text": "MIT text"
        }],
        "model_license_texts": [{"license": "MIT", "text": "MIT text"}]
    }"#;

    #[test]
    fn a_bundle_reads_crates_texts_notices_speech_and_models() {
        let bundle = parse_license_bundle(SAMPLE).unwrap();
        assert_eq!(bundle.shipped_crate_count, 1);
        assert_eq!(bundle.crates.len(), 1);
        assert_eq!(bundle.crates[0].name, "demo");
        assert_eq!(bundle.crates[0].resolved_licenses, ["MIT"]);
        assert_eq!(bundle.license_texts[0].texts, ["MIT text"]);
        assert_eq!(bundle.notices[0].title, "rune");
        assert_eq!(bundle.speech_cpp[0].version, "0.20.3");
        assert_eq!(bundle.model_licenses[0].id, "MIT");
    }

    #[test]
    fn malformed_or_unknown_schema_bundles_are_refused() {
        for text in [
            "",
            "{oops",
            r#"{"schema":2,"crates":[]}"#,
            r#"{"schema":1,"crates":[],"license_texts":[]}"#,
        ] {
            assert!(parse_license_bundle(text).is_none(), "{text}");
        }
    }

    #[test]
    fn missing_fields_display_unknown_and_openmdw_is_normalized_for_lookup() {
        assert_eq!(known_or_unknown(None), "不明");
        assert_eq!(known_or_unknown(Some("  ")), "不明");
        assert_eq!(known_or_unknown(Some(" MIT ")), "MIT");
        assert_eq!(
            normalized_model_license(Some("LicenseRef-OpenMDW-1.1")),
            Some(String::from("OpenMDW-1.1"))
        );
        assert_eq!(normalized_model_license(None), None);
    }
}
