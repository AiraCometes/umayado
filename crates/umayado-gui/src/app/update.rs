use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;

use rune::{Cursor, El, Tx, col, row, text};
use umayado_net::{AvailableUpdate, TransportConfig, TrustedKeys, UpdateStatus};
use umayado_ui_model::theme::ResolvedTheme;

use super::*;

#[derive(Clone, Debug, Default)]
pub(crate) enum UpdatePhase {
    #[default]
    Idle,
    Checking,
    UpToDate,
    Available(AvailableUpdate),
    Failed(String),
}

#[derive(Clone, Debug, Default)]
pub(crate) struct UpdateRegistry {
    pub(crate) phase: UpdatePhase,
}

pub(crate) fn lock_registry(registry: &Mutex<UpdateRegistry>) -> MutexGuard<'_, UpdateRegistry> {
    registry
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

struct CheckConfig {
    api_url: String,
    download_base_url: String,
    keys: TrustedKeys,
    transport: TransportConfig,
}

#[cfg(umayado_release_build)]
fn manual_update_config() -> Result<CheckConfig, String> {
    let keys = umayado_net::embedded_trusted_keys().map_err(|error| error.to_string())?;
    Ok(CheckConfig {
        api_url: umayado_net::RELEASE_API_URL.to_owned(),
        download_base_url: umayado_net::RELEASE_DOWNLOAD_BASE_URL.to_owned(),
        keys,
        transport: TransportConfig::default(),
    })
}

#[cfg(not(umayado_release_build))]
use std::fs;

#[cfg(not(umayado_release_build))]
fn manual_update_config() -> Result<CheckConfig, String> {
    let base_url = std::env::var("UMAYADO_UPDATE_TEST_BASE_URL")
        .ok()
        .filter(|value| !value.is_empty())
        .ok_or_else(|| String::from("UMAYADO_UPDATE_TEST_BASE_URL is not set"))?;
    let key_path = std::env::var("UMAYADO_UPDATE_TEST_PUBKEY")
        .ok()
        .filter(|value| !value.is_empty())
        .ok_or_else(|| String::from("UMAYADO_UPDATE_TEST_PUBKEY is not set"))?;
    let key_text = fs::read_to_string(&key_path).map_err(|error| format!("{key_path}: {error}"))?;
    let keys = umayado_net::parse_trusted_keys(&key_text).map_err(|error| error.to_string())?;
    let transport =
        if base_url.starts_with("http://127.0.0.1:") || base_url.starts_with("http://localhost:") {
            TransportConfig::allow_http_for_test()
        } else {
            TransportConfig::default()
        };
    let api_url = format!("{}/releases/latest", base_url.trim_end_matches('/'));
    Ok(CheckConfig {
        api_url,
        download_base_url: base_url,
        keys,
        transport,
    })
}

impl UiState {
    pub(crate) fn update_phase(&self) -> UpdatePhase {
        lock_registry(&self.update).phase.clone()
    }

    pub(crate) fn available_update(&self) -> Option<AvailableUpdate> {
        match &lock_registry(&self.update).phase {
            UpdatePhase::Available(update) => Some(update.clone()),
            _ => None,
        }
    }

    #[cfg(test)]
    pub(crate) fn set_update_phase_for_test(&mut self, phase: UpdatePhase) {
        lock_registry(&self.update).phase = phase;
    }

    pub(crate) fn start_update_check(&mut self, manual: bool) {
        if matches!(self.update_phase(), UpdatePhase::Checking) {
            return;
        }
        let config = match manual_update_config() {
            Ok(config) => config,
            Err(reason) => {
                if manual {
                    lock_registry(&self.update).phase = UpdatePhase::Failed(reason);
                }
                return;
            }
        };
        lock_registry(&self.update).phase = UpdatePhase::Checking;
        let shared = Arc::clone(&self.update);
        let handle = self.handle.clone();
        let current = env!("CARGO_PKG_VERSION").to_owned();
        let spawned = thread::Builder::new()
            .name(String::from("umayado-update-check"))
            .spawn(move || {
                let result = umayado_net::check_for_update(
                    &config.api_url,
                    &config.download_base_url,
                    &current,
                    &config.keys,
                    &config.transport,
                );
                let phase = match result {
                    Ok(UpdateStatus::Available(update)) => UpdatePhase::Available(update),
                    Ok(UpdateStatus::UpToDate) => UpdatePhase::UpToDate,
                    Err(error) => UpdatePhase::Failed(error.to_string()),
                };
                lock_registry(&shared).phase = phase;
                handle.update(|_state: &mut UiState, tx: &mut Tx| tx.instant());
            });
        if let Err(error) = spawned {
            lock_registry(&self.update).phase =
                UpdatePhase::Failed(format!("更新確認を開始できませんでした: {error}"));
        }
    }

    pub(crate) fn set_check_updates_on_startup(&mut self, on: bool) {
        if self.settings.check_updates_on_startup == on {
            return;
        }
        self.settings.check_updates_on_startup = on;
        self.persist_settings();
    }

    pub(crate) fn open_update_dialog(&mut self, opener: Option<String>, tx: &mut Tx) {
        self.popup_menu = None;
        self.session_filter_menu_open = false;
        self.filter_menu_open = false;
        self.dialog = Some(DialogState {
            kind: DialogKind::Update,
            opener,
        });
        tx.focus_when_shown("update-close", true);
        tx.instant();
    }

    pub(crate) fn open_update_release_page(&mut self, tx: &mut Tx) {
        let Some(update) = self.available_update() else {
            return;
        };
        if let Err(error) = open_release_url(&update.manifest.release_url) {
            self.transient_error = Some(format!("リリースページを開けませんでした: {error}"));
        }
        tx.instant();
    }

    pub(crate) fn begin_update(&mut self, tx: &mut Tx) {
        let Some(update) = self.available_update() else {
            return;
        };
        let installer = update_installer_path();
        let outcome = self.launch_update(&update, installer, open_release_url);
        if matches!(outcome, UpdateLaunch::Launched) {
            self.dialog = None;
            self.on_window_close();
            self.handle.quit();
        }
        tx.instant();
    }

    pub(crate) fn launch_update<F>(
        &mut self,
        update: &AvailableUpdate,
        installer: Result<PathBuf, String>,
        open_url: F,
    ) -> UpdateLaunch
    where
        F: FnOnce(&str) -> std::io::Result<()>,
    {
        let installer = match installer {
            Ok(path) => path,
            Err(reason) => {
                self.transient_error = Some(reason);
                return UpdateLaunch::Stayed;
            }
        };
        if !installer.is_file() {
            if let Err(error) = open_url(&update.manifest.release_url) {
                self.transient_error = Some(format!("リリースページを開けませんでした: {error}"));
            } else {
                self.transient_error = Some(String::from(
                    "GitHub のリリースページを開きました。ZIP を展開して更新してください。",
                ));
            }
            return UpdateLaunch::Stayed;
        }
        let running: Vec<JobId> = self.jobs.running().iter().map(|job| job.id).collect();
        for job in running {
            self.host.kill(job);
            self.host.forget(job);
        }
        match spawn_installer(&installer, &update.zip_sha256) {
            Ok(()) => UpdateLaunch::Launched,
            Err(error) => {
                self.transient_error =
                    Some(format!("更新プログラムを起動できませんでした: {error}"));
                UpdateLaunch::Stayed
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum UpdateLaunch {
    Stayed,
    Launched,
}

fn update_installer_path() -> Result<PathBuf, String> {
    let exe = std::env::current_exe()
        .map_err(|_| String::from("実行ファイルの場所を確認できませんでした。"))?;
    let folder = exe
        .parent()
        .ok_or_else(|| String::from("実行ファイルの場所を確認できませんでした。"))?;
    Ok(folder.join("install.ps1"))
}

#[cfg(not(umayado_release_build))]
fn test_installer_overrides() -> Option<(String, String)> {
    let base_url = std::env::var("UMAYADO_UPDATE_TEST_BASE_URL")
        .ok()
        .filter(|value| !value.is_empty())?;
    let key_path = std::env::var("UMAYADO_UPDATE_TEST_PUBKEY")
        .ok()
        .filter(|value| !value.is_empty())?;
    Some((base_url, key_path))
}

fn spawn_installer(installer: &Path, zip_sha256: &str) -> std::io::Result<()> {
    let mut command = Command::new("powershell.exe");
    command
        .arg("-NoProfile")
        .arg("-ExecutionPolicy")
        .arg("Bypass")
        .arg("-File")
        .arg(installer)
        .arg("-Update")
        .arg("-WaitPid")
        .arg(std::process::id().to_string())
        .arg("-Relaunch")
        .arg("-ExpectedSha256")
        .arg(zip_sha256);
    #[cfg(not(umayado_release_build))]
    if let Some((base_url, key_path)) = test_installer_overrides() {
        command
            .arg("-ReleaseBaseUrl")
            .arg(base_url)
            .arg("-AllowedSignersPath")
            .arg(key_path);
    }
    command
        .current_dir(std::env::temp_dir())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW);
    }
    command.spawn().map(|_| ())
}

fn open_release_url(url: &str) -> std::io::Result<()> {
    if !url.starts_with("https://") {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "release URL must use https://",
        ));
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let mut command = Command::new("cmd");
        command
            .args(["/C", "start", "", url])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        command.creation_flags(0x0800_0000);
        command.spawn().map(|_| ())
    }
    #[cfg(not(windows))]
    {
        Command::new("xdg-open")
            .arg(url)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map(|_| ())
    }
}

pub(crate) fn update_badge_el(s: &UiState, resolved: &ResolvedTheme) -> Option<El> {
    let update = s.available_update()?;
    let label = format!("更新あり v{}", update.manifest.version);
    let t = resolved.tokens;
    Some(
        flat_button(
            "update-badge",
            &label,
            t.accent_surface,
            t.accent_primary,
            &t,
            resolved,
            text_style(SMALL_FONT),
        )
        .on_press(|state: &mut UiState, tx: &mut Tx| {
            state.open_update_dialog(Some("update-badge".to_owned()), tx);
        }),
    )
}

pub(crate) fn update_settings_el(s: &UiState, resolved: &ResolvedTheme) -> El {
    let t = resolved.tokens;
    let on = s.settings.check_updates_on_startup;
    let toggle = row()
        .key("update-auto-toggle")
        .w(196.0)
        .gap(2.0)
        .padding(2.0)
        .radius(4.0)
        .fill(color(t.bg_chrome))
        .child(
            segmented_option("update-auto-on", "する", on, &t, resolved)
                .on_press(|state: &mut UiState| state.set_check_updates_on_startup(true)),
        )
        .child(
            segmented_option("update-auto-off", "しない", !on, &t, resolved)
                .on_press(|state: &mut UiState| state.set_check_updates_on_startup(false)),
        );

    let phase = s.update_phase();
    let (status, status_color) = match &phase {
        UpdatePhase::Idle => (String::from("未確認"), t.ink_secondary),
        UpdatePhase::Checking => (String::from("確認中…"), t.ink_secondary),
        UpdatePhase::UpToDate => (String::from("最新です"), t.success),
        UpdatePhase::Available(update) => (
            format!("更新あり v{}", update.manifest.version),
            t.accent_primary,
        ),
        UpdatePhase::Failed(_) => (String::from("確認できませんでした"), t.danger),
    };
    let checking = matches!(phase, UpdatePhase::Checking);
    let mut check = secondary_button(
        "update-check-now",
        "更新を確認",
        &t,
        resolved,
        text_style(CONTROL_FONT),
    );
    if checking {
        check = check
            .focusable(false)
            .aria_disabled(true)
            .cursor(Cursor::Default)
            .opacity(0.55);
    } else {
        check = check.on_press(|state: &mut UiState, tx: &mut Tx| {
            state.start_update_check(true);
            tx.instant();
        });
    }
    let mut check_controls = row()
        .key("update-check-controls")
        .items_center()
        .gap(10.0)
        .child(check)
        .child(
            text(status)
                .key("update-check-status")
                .font(TextStyle::new(12.0, 500.0))
                .color(color(status_color)),
        );
    if matches!(phase, UpdatePhase::Available(_)) {
        check_controls = check_controls.child(
            secondary_button(
                "update-open-details",
                "詳細を見る",
                &t,
                resolved,
                text_style(CONTROL_FONT),
            )
            .on_press(|state: &mut UiState, tx: &mut Tx| {
                state.open_update_dialog(Some("update-open-details".to_owned()), tx);
            }),
        );
    }

    col()
        .key("update-settings")
        .w_full()
        .padding(28.0)
        .child(
            col()
                .key("update-heading")
                .w_full()
                .gap(4.0)
                .pb(14.0)
                .child(
                    text("更新")
                        .font(TextStyle::new(16.0, 600.0))
                        .color(color(t.ink_primary)),
                )
                .child(
                    text("新しいバージョンが出ていないかを確認します。")
                        .font(TextStyle::new(11.5, 400.0))
                        .color(color(t.ink_secondary)),
                ),
        )
        .child(settings_row(
            "起動時に更新を確認する",
            "update-auto-row",
            toggle,
            &t,
        ))
        .child(settings_row(
            "現在のバージョン",
            "update-version-row",
            text(format!("v{}", env!("CARGO_PKG_VERSION")))
                .key("update-current-version")
                .font(TextStyle::new(12.0, 500.0))
                .color(color(t.ink_primary)),
            &t,
        ))
        .child(settings_row(
            "更新の確認",
            "update-check-row",
            check_controls,
            &t,
        ))
        .child(
            text("オフラインや確認に失敗したときは、通知せずにそのまま起動します。更新は署名と SHA-256 を確認してから行います。")
                .key("update-note")
                .font(TextStyle::new(11.5, 400.0))
                .color(color(t.ink_secondary))
                .w_full()
                .pt(12.0)
                .wrap(),
        )
        .child(match &phase {
            UpdatePhase::Failed(reason) => text(reason.clone())
                .key("update-check-error")
                .font(text_style(SMALL_FONT))
                .color(color(t.ink_muted))
                .w_full()
                .pt(6.0)
                .wrap(),
            _ => el().a11y_hidden(),
        })
}
