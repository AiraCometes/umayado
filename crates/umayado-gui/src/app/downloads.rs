use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;

use rune::{El, Tx, col, el, row, spacer, text};
use umayado_net::{CatalogModel, ModelState, PINNED_MODELS, fetch_model, model_state};
use umayado_ui_model::theme::ResolvedTheme;

use super::*;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum DownloadPhase {
    Running,
    Cancelling,
    Cancelled,
    Failed(String),
}

#[derive(Clone, Debug)]
pub(crate) struct DownloadTask {
    pub(crate) phase: DownloadPhase,
    pub(crate) downloaded: u64,
    pub(crate) cancel: Arc<AtomicBool>,
}

#[derive(Default)]
pub(crate) struct DownloadRegistry {
    tasks: HashMap<&'static str, DownloadTask>,
}

pub(crate) fn lock_registry(
    registry: &Mutex<DownloadRegistry>,
) -> MutexGuard<'_, DownloadRegistry> {
    registry
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

pub(crate) fn model_by_key(key: &str) -> Option<&'static CatalogModel> {
    PINNED_MODELS.iter().find(|model| model.slug == key)
}

pub(crate) fn task_is_running(s: &UiState, key: &str) -> bool {
    let registry = lock_registry(&s.downloads);
    registry.tasks.get(key).is_some_and(|task| {
        matches!(
            task.phase,
            DownloadPhase::Running | DownloadPhase::Cancelling
        )
    })
}

pub(crate) fn task_snapshot(s: &UiState, key: &str) -> Option<DownloadTask> {
    let registry = lock_registry(&s.downloads);
    registry.tasks.get(key).cloned()
}

impl UiState {
    pub(crate) fn start_model_download(&mut self, model: &'static CatalogModel) {
        if task_is_running(self, model.slug) {
            return;
        }
        let folder = self.models_folder.clone();
        if model_state(model, &folder) == ModelState::Installed {
            return;
        }
        let cancel = Arc::new(AtomicBool::new(false));
        let downloaded = match model_state(model, &folder) {
            ModelState::Partial { downloaded } => downloaded,
            ModelState::Installed | ModelState::Missing => 0,
        };
        {
            let mut registry = lock_registry(&self.downloads);
            registry.tasks.insert(
                model.slug,
                DownloadTask {
                    phase: DownloadPhase::Running,
                    downloaded,
                    cancel: Arc::clone(&cancel),
                },
            );
        }
        let handle = self.handle.clone();
        let registry = Arc::clone(&self.downloads);
        let cancel_thread = Arc::clone(&cancel);
        let model_ref: &'static CatalogModel = model;
        let spawned = thread::Builder::new()
            .name(format!("umayado-download-{}", model.slug))
            .spawn(move || {
                let mut progress = |downloaded: u64| {
                    {
                        let mut registry = lock_registry(&registry);
                        if let Some(task) = registry.tasks.get_mut(model_ref.slug) {
                            task.downloaded = downloaded;
                        }
                    }
                    let wake = handle.clone();
                    wake.update(|_state: &mut UiState, tx: &mut Tx| tx.instant());
                };
                let result = fetch_model(model_ref, &folder, &cancel_thread, &mut progress);
                match result {
                    Ok(_) => {
                        let mut registry = lock_registry(&registry);
                        registry.tasks.remove(model_ref.slug);
                    }
                    Err(error) => {
                        let mut registry = lock_registry(&registry);
                        if let Some(task) = registry.tasks.get_mut(model_ref.slug) {
                            if error.is_cancelled() {
                                task.phase = DownloadPhase::Cancelled;
                            } else {
                                task.phase = DownloadPhase::Failed(error.to_string());
                            }
                        }
                    }
                }
                let wake = handle;
                wake.update(|state: &mut UiState, tx: &mut Tx| {
                    state.on_download_finished(model_ref.slug);
                    tx.instant();
                });
            });
        if let Err(error) = spawned {
            let mut registry = lock_registry(&self.downloads);
            registry.tasks.insert(
                model.slug,
                DownloadTask {
                    phase: DownloadPhase::Failed(format!(
                        "ダウンロードを開始できませんでした: {error}"
                    )),
                    downloaded,
                    cancel,
                },
            );
        }
        self.rescan_models();
    }

    pub(crate) fn start_required_downloads(&mut self) {
        for model in PINNED_MODELS.iter().filter(|model| model.required) {
            if !task_is_running(self, model.slug) {
                self.start_model_download(model);
            }
        }
    }

    pub(crate) fn cancel_model_download(&mut self, key: &str) {
        let mut registry = lock_registry(&self.downloads);
        if let Some(task) = registry.tasks.get_mut(key)
            && task.phase == DownloadPhase::Running
        {
            task.cancel.store(true, Ordering::Relaxed);
            task.phase = DownloadPhase::Cancelling;
        }
    }

    pub(crate) fn cancel_all_downloads(&mut self) {
        let mut registry = lock_registry(&self.downloads);
        for task in registry.tasks.values_mut() {
            if matches!(
                task.phase,
                DownloadPhase::Running | DownloadPhase::Cancelling
            ) {
                task.cancel.store(true, Ordering::Relaxed);
                task.phase = DownloadPhase::Cancelling;
            }
        }
    }

    pub(crate) fn on_download_finished(&mut self, _key: &str) {
        self.rescan_models();
    }
}

fn format_size(bytes: u64) -> String {
    if bytes >= 1_000_000_000 {
        format!("{:.2} GB", bytes as f64 / 1_000_000_000.0)
    } else if bytes >= 1_000_000 {
        format!("{:.1} MB", bytes as f64 / 1_000_000.0)
    } else if bytes >= 1_000 {
        format!("{:.0} KB", bytes as f64 / 1_000.0)
    } else {
        format!("{bytes} B")
    }
}

fn percent(downloaded: u64, total: u64) -> u64 {
    if total == 0 {
        return 0;
    }
    (downloaded.min(total).saturating_mul(100) / total).min(100)
}

fn progress_bar(key: String, fraction: f32, width: f32, t: &SemanticTokens) -> El {
    let filled = width * fraction.clamp(0.0, 1.0);
    row()
        .key(key)
        .w(width)
        .h(6.0)
        .radius(3.0)
        .fill(color(t.border_subtle))
        .child(
            el().w(filled)
                .h(6.0)
                .radius(3.0)
                .fill(color(t.accent_primary))
                .a11y_hidden(),
        )
}

fn action_button(
    key: String,
    label: String,
    enabled: bool,
    primary: bool,
    t: &SemanticTokens,
    resolved: &ResolvedTheme,
) -> El {
    if !enabled {
        return el()
            .key(key)
            .role("button")
            .label(label.clone())
            .focusable(false)
            .aria_disabled(true)
            .cursor(Cursor::Default)
            .h(30.0)
            .min_w(96.0)
            .px(12.0)
            .radius(4.0)
            .fill(color(t.bg_chrome))
            .border(1.0, color(t.border_subtle))
            .center()
            .opacity(0.55)
            .child(
                text(label)
                    .font(text_style(CONTROL_FONT))
                    .color(color(t.ink_secondary)),
            );
    }
    let base = if primary {
        t.accent_primary
    } else {
        t.bg_chrome
    };
    let ink = if primary {
        t.accent_on_primary
    } else {
        t.ink_primary
    };
    let hover = if primary {
        resolved
            .filled(t.accent_primary, ink, Interaction::Hover)
            .fill
    } else {
        resolved.flat(base, Interaction::Hover).fill
    };
    let press = if primary {
        resolved
            .filled(t.accent_primary, ink, Interaction::Active)
            .fill
    } else {
        resolved.flat(base, Interaction::Active).fill
    };
    el().key(key)
        .role("button")
        .label(label.clone())
        .focusable(true)
        .focus_on_press()
        .cursor(Cursor::Pointer)
        .h(30.0)
        .min_w(96.0)
        .px(12.0)
        .radius(4.0)
        .fill(color(base))
        .border(
            1.0,
            color(if primary {
                t.accent_primary
            } else {
                t.border_subtle
            }),
        )
        .hover_fill(color(hover))
        .press_fill(color(press))
        .focus_ring(2.0, 1.0, color(t.focus_ring))
        .center()
        .child(text(label).font(text_style(CONTROL_FONT)).color(color(ink)))
}

fn state_label(model: &CatalogModel, state: ModelState, task: Option<&DownloadTask>) -> String {
    if let Some(task) = task {
        match &task.phase {
            DownloadPhase::Running => {
                let pct = percent(task.downloaded, model.size);
                return format!(
                    "ダウンロード中 {} / {}（{pct}%）",
                    format_size(task.downloaded),
                    format_size(model.size)
                );
            }
            DownloadPhase::Cancelling => return String::from("キャンセル中…"),
            DownloadPhase::Cancelled => {
                return match state {
                    ModelState::Partial { downloaded } => format!(
                        "中断あり（{} / {}）",
                        format_size(downloaded),
                        format_size(model.size)
                    ),
                    ModelState::Installed => String::from("取得済み"),
                    ModelState::Missing => String::from("未取得"),
                };
            }
            DownloadPhase::Failed(_) => {}
        }
    }
    match state {
        ModelState::Installed => String::from("取得済み"),
        ModelState::Partial { downloaded } => format!(
            "中断あり（{} / {}）",
            format_size(downloaded),
            format_size(model.size)
        ),
        ModelState::Missing => String::from("未取得"),
    }
}

fn model_row_el(s: &UiState, model: &'static CatalogModel, resolved: &ResolvedTheme) -> El {
    let t = resolved.tokens;
    let state = model_state(model, &s.models_folder);
    let task = task_snapshot(s, model.slug);
    let running = task.as_ref().is_some_and(|task| {
        matches!(
            task.phase,
            DownloadPhase::Running | DownloadPhase::Cancelling
        )
    });
    let cancelling = task
        .as_ref()
        .is_some_and(|task| task.phase == DownloadPhase::Cancelling);
    let failed = task.as_ref().and_then(|task| match &task.phase {
        DownloadPhase::Failed(message) => Some(message.clone()),
        _ => None,
    });
    let downloaded = match state {
        ModelState::Installed => model.size,
        ModelState::Partial { downloaded } => downloaded,
        ModelState::Missing => task.as_ref().map_or(0, |task| task.downloaded),
    };
    let downloaded = task
        .as_ref()
        .filter(|task| {
            matches!(
                task.phase,
                DownloadPhase::Running | DownloadPhase::Cancelling
            )
        })
        .map_or(downloaded, |task| task.downloaded);
    let pct = percent(downloaded, model.size);
    let installed = state == ModelState::Installed;
    let (button_label, button_enabled, primary) = if installed {
        (String::from("取得済み"), false, false)
    } else if cancelling {
        (String::from("キャンセル中…"), false, false)
    } else if running {
        (String::from("キャンセル"), true, false)
    } else if matches!(state, ModelState::Partial { .. }) || failed.is_some() {
        (String::from("再開"), true, true)
    } else {
        (String::from("ダウンロード"), true, true)
    };
    let key = model.slug;
    let mut button = action_button(
        format!("models-download-button-{key}"),
        button_label,
        button_enabled,
        primary,
        &t,
        resolved,
    );
    if button_enabled {
        if running {
            let key_owned = key.to_owned();
            button = button.on_press(move |state: &mut UiState, tx: &mut Tx| {
                state.cancel_model_download(&key_owned);
                tx.instant();
            });
        } else {
            button = button.on_press(move |state: &mut UiState, tx: &mut Tx| {
                if let Some(model) = model_by_key(key) {
                    state.start_model_download(model);
                }
                tx.instant();
            });
        }
    }
    let show_bar = !installed && (downloaded > 0 || running);
    let mut card = col()
        .key(format!("models-download-row-{key}"))
        .w_full()
        .gap(4.0)
        .px(12.0)
        .py(9.0)
        .radius(4.0)
        .fill(color(t.bg_surface))
        .border(1.0, color(t.border_subtle))
        .child(
            row()
                .w_full()
                .items_center()
                .gap(8.0)
                .child(
                    text(model.label.to_owned())
                        .font(TextStyle::new(12.5, 600.0))
                        .color(color(t.ink_primary)),
                )
                .child(
                    text(model.task.japanese().to_owned())
                        .font(TextStyle::new(11.0, 500.0))
                        .color(color(t.ink_secondary)),
                )
                .child(spacer())
                .child(
                    text(state_label(model, state, task.as_ref()))
                        .key(format!("models-download-status-{key}"))
                        .font(TextStyle::new(11.5, 500.0))
                        .color(color(if installed {
                            t.accent_primary
                        } else if failed.is_some() {
                            t.danger
                        } else {
                            t.ink_secondary
                        })),
                )
                .child(button),
        )
        .child(
            row()
                .w_full()
                .items_center()
                .gap(8.0)
                .child(
                    text(format!(
                        "{} ・ ライセンス {}",
                        format_size(model.size),
                        model.license
                    ))
                    .key(format!("models-download-meta-{key}"))
                    .font(text_style(SMALL_FONT))
                    .color(color(t.ink_secondary)),
                )
                .child(
                    text(model.file.to_owned())
                        .font(TextStyle::new(11.0, 400.0).mono())
                        .color(color(t.ink_muted))
                        .grow(1.0)
                        .min_w(0.0)
                        .truncate_fade(),
                ),
        );
    if show_bar {
        card = card.child(
            row()
                .w_full()
                .items_center()
                .gap(8.0)
                .child(progress_bar(
                    format!("models-download-progress-{key}"),
                    pct as f32 / 100.0,
                    260.0,
                    &t,
                ))
                .child(
                    text(format!(
                        "{} / {}（{pct}%）",
                        format_size(downloaded),
                        format_size(model.size)
                    ))
                    .font(text_style(SMALL_FONT))
                    .color(color(t.ink_secondary)),
                ),
        );
    }
    if let Some(message) = failed {
        card = card.child(
            text(message)
                .key(format!("models-download-error-{key}"))
                .font(text_style(SMALL_FONT))
                .color(color(t.danger))
                .w_full()
                .wrap(),
        );
    }
    card
}

fn required_progress(s: &UiState) -> (u64, u64, usize, usize) {
    let required: Vec<&CatalogModel> = PINNED_MODELS.iter().filter(|m| m.required).collect();
    let total: u64 = required.iter().map(|model| model.size).sum();
    let mut done = 0_u64;
    let mut installed_count = 0_usize;
    for model in &required {
        let state = model_state(model, &s.models_folder);
        let task = task_snapshot(s, model.slug);
        match state {
            ModelState::Installed => {
                done += model.size;
                installed_count += 1;
            }
            ModelState::Partial { downloaded } => {
                done += task
                    .as_ref()
                    .filter(|task| {
                        matches!(
                            task.phase,
                            DownloadPhase::Running | DownloadPhase::Cancelling
                        )
                    })
                    .map_or(downloaded, |task| task.downloaded);
            }
            ModelState::Missing => {
                done += task
                    .as_ref()
                    .filter(|task| {
                        matches!(
                            task.phase,
                            DownloadPhase::Running | DownloadPhase::Cancelling
                        )
                    })
                    .map_or(0, |task| task.downloaded);
            }
        }
    }
    (done, total, installed_count, required.len())
}

pub(crate) fn downloader_el(s: &UiState, resolved: &ResolvedTheme) -> El {
    let t = resolved.tokens;
    let (done, total, installed_count, required_count) = required_progress(s);
    let any_running = PINNED_MODELS
        .iter()
        .any(|model| task_is_running(s, model.slug));
    let all_installed = installed_count == required_count;
    let pct = percent(done, total);
    let mut all_button = action_button(
        "models-download-required-all".to_owned(),
        if all_installed {
            String::from("必須モデルはそろっています")
        } else {
            String::from("必須モデルをまとめてダウンロード")
        },
        !all_installed && !any_running,
        !all_installed,
        &t,
        resolved,
    );
    if !all_installed && !any_running {
        all_button = all_button.on_press(|state: &mut UiState, tx: &mut Tx| {
            state.start_required_downloads();
            tx.instant();
        });
    }
    let mut summary = row()
        .key("models-download-required-summary")
        .w_full()
        .items_center()
        .gap(10.0)
        .child(
            text(format!(
                "必須モデル（{required_count} 点）　取得済み {installed_count} / {required_count}"
            ))
            .font(TextStyle::new(12.5, 600.0))
            .color(color(t.ink_primary)),
        )
        .child(
            text(format!(
                "{} / {}（{pct}%）",
                format_size(done),
                format_size(total)
            ))
            .key("models-download-required-progress-text")
            .font(text_style(SMALL_FONT))
            .color(color(t.ink_secondary)),
        )
        .child(spacer())
        .child(all_button);
    if any_running {
        let cancel_all = action_button(
            "models-download-cancel-all".to_owned(),
            String::from("すべてキャンセル"),
            true,
            false,
            &t,
            resolved,
        )
        .on_press(|state: &mut UiState, tx: &mut Tx| {
            state.cancel_all_downloads();
            tx.instant();
        });
        summary = summary.child(cancel_all);
    }
    let mut required = col()
        .key("models-download-required")
        .w_full()
        .gap(8.0)
        .child(summary)
        .child(progress_bar(
            "models-download-required-progress".to_owned(),
            pct as f32 / 100.0,
            320.0,
            &t,
        ));
    for model in PINNED_MODELS.iter().filter(|model| model.required) {
        required = required.child(model_row_el(s, model, resolved));
    }
    let mut optional = col()
        .key("models-download-optional")
        .w_full()
        .gap(8.0)
        .pt(8.0)
        .child(section_label("追加モデル（任意）", &t))
        .child(
            text("必須モデルがそろったあとに、必要に応じて追加できます。")
                .font(text_style(SMALL_FONT))
                .color(color(t.ink_secondary)),
        );
    for model in PINNED_MODELS.iter().filter(|model| !model.required) {
        optional = optional.child(model_row_el(s, model, resolved));
    }
    col()
        .key("models-downloader")
        .w_full()
        .gap(12.0)
        .child(section_label("モデルのダウンロード", &t))
        .child(
            text("初回は必須モデル 3 点をダウンロードします。取得元は Hugging Face の固定リビジョンで、完了時にサイズと SHA-256 を照合します。")
                .font(TextStyle::new(11.5, 400.0))
                .color(color(t.ink_secondary))
                .w_full()
                .wrap(),
        )
        .child(
            text("手動で置いた .gguf はそのまま使えます。ダウンロードを押すまで通信しません。")
                .font(text_style(SMALL_FONT))
                .color(color(t.ink_secondary))
                .w_full()
                .wrap(),
        )
        .child(required)
        .child(optional)
        .child(
            text("ダウンロードしたファイルは下のモデルフォルダーに保存されます。")
                .font(text_style(SMALL_FONT))
                .color(color(t.ink_muted))
                .w_full()
                .wrap(),
        )
}
