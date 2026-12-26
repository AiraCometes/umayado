use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use rune::text::installed_families;
use rune::{AppHandle, FramePixels, Key, KeyEvent, Mods, Tx, WindowHandle};
use umayado_ui_model::layout::{FontConfig, ViewPreset};
use umayado_ui_model::listen::Unplayable;
use umayado_ui_model::theme::{PaletteId, ThemeMode};

use crate::app::{ActiveScreen, Probe, SettingsSection, UiState};
use crate::bridge::CaptureGate;

pub(crate) fn spawn_coordinator(
    handle: AppHandle<UiState>,
    window: WindowHandle,
    first_drawn: Arc<AtomicBool>,
    out_dir: PathBuf,
    gate: Arc<CaptureGate>,
) -> std::io::Result<()> {
    thread::Builder::new()
        .name("umayado-capture".to_owned())
        .spawn(
            move || match run_capture(&handle, &window, &first_drawn, &out_dir, &gate) {
                Ok(()) => {
                    println!("CAPTURE_SUITE_OK {}", out_dir.display());
                    handle.quit();
                }
                Err(error) => {
                    eprintln!("CAPTURE_SUITE_ERROR {error}");
                    std::process::exit(1);
                }
            },
        )
        .map(|_| ())
}

fn run_capture(
    handle: &AppHandle<UiState>,
    window: &WindowHandle,
    first_drawn: &AtomicBool,
    out_dir: &Path,
    gate: &CaptureGate,
) -> Result<(), String> {
    fs::create_dir_all(out_dir)
        .map_err(|error| format!("create {}: {error}", out_dir.display()))?;
    let start = Instant::now();
    while !first_drawn.load(Ordering::Acquire) {
        if start.elapsed() > Duration::from_secs(20) {
            return Err("timeout waiting for first drawn frame".to_owned());
        }
        thread::sleep(Duration::from_millis(15));
    }
    thread::sleep(Duration::from_millis(650));

    resize(window, 1000.0, 700.0);
    update(handle, |state| {
        state.enable_fake_audio();
        set_taku_appearance(state, ThemeMode::Light, PaletteId::Standard)
    });
    settle(170);
    shot(handle, out_dir, "w01-start-empty-light-1000x700.png")?;

    resize(window, 1280.0, 800.0);
    settle(150);
    shot(handle, out_dir, "w02-start-empty-light-1280x800.png")?;

    update(handle, |state| {
        set_taku_appearance(state, ThemeMode::Dark, PaletteId::Standard)
    });
    settle(170);
    shot(handle, out_dir, "w03-start-empty-dark-1280x800.png")?;

    resize(window, 1000.0, 700.0);
    settle(150);
    shot(handle, out_dir, "w04-start-empty-dark-1000x700.png")?;

    update(handle, |state| {
        set_taku_appearance(state, ThemeMode::Light, PaletteId::Standard);
        state.set_drag_hover(true);
    });
    settle(170);
    shot(handle, out_dir, "w05-drop-hover-light-1000x700.png")?;

    update(handle, |state| {
        set_taku_appearance(state, ThemeMode::Dark, PaletteId::Standard);
        state.set_drag_hover(true);
    });
    settle(170);
    shot(handle, out_dir, "w06-drop-hover-dark-1000x700.png")?;

    update(handle, |state| {
        state.set_drag_hover(false);
        set_taku_appearance(state, ThemeMode::Light, PaletteId::Standard);
        state.load_setup_ready_fixture();
    });
    settle(190);
    shot(handle, out_dir, "w07-setup-ready-light-1000x700.png")?;

    update(handle, |state| {
        set_taku_appearance(state, ThemeMode::Dark, PaletteId::Standard)
    });
    settle(170);
    shot(handle, out_dir, "w08-setup-ready-dark-1000x700.png")?;

    update(handle, |state| {
        set_taku_appearance(state, ThemeMode::Light, PaletteId::Standard);
        state.load_setup_many_models_fixture();
    });
    settle(190);
    shot(handle, out_dir, "w09-setup-many-models-light-1000x700.png")?;

    update(handle, |state| {
        set_taku_appearance(state, ThemeMode::Light, PaletteId::Standard);
        state.load_missing_model_fixture();
    });
    settle(190);
    shot(
        handle,
        out_dir,
        "w10-setup-missing-model-light-1000x700.png",
    )?;

    update(handle, |state| {
        set_taku_appearance(state, ThemeMode::Light, PaletteId::Standard);
        state.load_setup_fixture();
        state.set_output_name_for_capture("会議/不良.txt");
    });
    settle(190);
    shot(handle, out_dir, "w11-setup-invalid-name-light-1000x700.png")?;

    update(handle, |state| {
        set_taku_appearance(state, ThemeMode::Light, PaletteId::Standard);
        state.load_failed_fixture();
    });
    settle(190);
    shot(
        handle,
        out_dir,
        "w12-setup-refusal-notice-light-1000x700.png",
    )?;

    update(handle, |state| {
        set_taku_appearance(state, ThemeMode::Light, PaletteId::Standard);
        state.load_completed_fixture();
        state.set_screen(ActiveScreen::Settings(SettingsSection::Appearance));
    });
    settle(190);
    shot(
        handle,
        out_dir,
        "w13-settings-appearance-light-1000x700.png",
    )?;

    update(handle, |state| {
        set_taku_appearance(state, ThemeMode::Dark, PaletteId::Dracula);
        state.set_screen(ActiveScreen::Settings(SettingsSection::Appearance));
    });
    settle(190);
    shot(
        handle,
        out_dir,
        "w14-settings-appearance-dracula-1000x700.png",
    )?;

    update(handle, |state| {
        set_taku_appearance(state, ThemeMode::Light, PaletteId::Standard);
        state.load_models_settings_fixture();
        state.set_screen(ActiveScreen::Settings(SettingsSection::Models));
    });
    settle(190);
    shot(handle, out_dir, "w15-settings-models-light-1000x700.png")?;

    update(handle, |state| {
        state.set_unusable_models_for_capture(vec![(
            "broken-model.gguf".to_owned(),
            "GGUF ヘッダーを読み取れませんでした。".to_owned(),
        )]);
    });
    settle(160);
    shot(
        handle,
        out_dir,
        "w16-settings-models-unusable-light-1000x700.png",
    )?;

    update(handle, |state| {
        set_taku_appearance(state, ThemeMode::Light, PaletteId::Standard);
        state.load_completed_fixture();
        state.set_screen(ActiveScreen::Settings(SettingsSection::Transcript));
    });
    settle(190);
    shot(
        handle,
        out_dir,
        "w17-settings-transcript-light-1000x700.png",
    )?;

    update(handle, |state| {
        set_taku_appearance(state, ThemeMode::Dark, PaletteId::Standard);
        state.set_screen(ActiveScreen::Settings(SettingsSection::Transcript));
    });
    settle(170);
    shot(handle, out_dir, "w18-settings-transcript-dark-1000x700.png")?;

    resize(window, 640.0, 700.0);
    update(handle, |state| {
        set_taku_appearance(state, ThemeMode::Light, PaletteId::Standard);
        state.set_screen(ActiveScreen::Settings(SettingsSection::Transcript));
    });
    settle(190);
    shot(handle, out_dir, "w19-settings-transcript-light-640x700.png")?;

    update(handle, |state| {
        set_taku_appearance(state, ThemeMode::Dark, PaletteId::Standard);
        state.set_screen(ActiveScreen::Settings(SettingsSection::Transcript));
    });
    settle(170);
    shot(handle, out_dir, "w20-settings-transcript-dark-640x700.png")?;
    resize(window, 1000.0, 700.0);

    update(handle, |state| {
        set_taku_appearance(state, ThemeMode::Light, PaletteId::Standard);
        state.set_drag_hover(false);
    });
    settle(120);
    update(handle, UiState::prepare_demo_and_start);
    wait_for(handle, Duration::from_secs(10), "streaming rows", |probe| {
        probe.running && probe.rows >= 6 && probe.provisional >= 2 && probe.eta && probe.inhibited
    })?;
    resize(window, 1280.0, 800.0);
    wait_for(
        handle,
        Duration::from_secs(5),
        "streaming at 1280",
        |probe| probe.running && probe.provisional >= 1,
    )?;
    shot(handle, out_dir, "03-streaming-taku-light-1280x800.png")?;

    resize(window, 1000.0, 700.0);
    wait_for(
        handle,
        Duration::from_secs(5),
        "streaming at 1000",
        |probe| probe.running && probe.provisional >= 1,
    )?;
    shot(handle, out_dir, "04-streaming-taku-light-1000x700.png")?;

    resize(window, 640.0, 700.0);
    wait_for(
        handle,
        Duration::from_secs(5),
        "streaming at 640",
        |probe| probe.running && probe.provisional >= 1,
    )?;
    shot(handle, out_dir, "04b-streaming-taku-light-640x700.png")?;
    update(handle, |state| {
        set_taku_appearance(state, ThemeMode::Dark, PaletteId::Standard)
    });
    settle(150);
    shot(handle, out_dir, "04c-streaming-taku-dark-640x700.png")?;
    update(handle, |state| {
        set_taku_appearance(state, ThemeMode::Light, PaletteId::Standard);
        state.capture_play_row(0);
    });
    wait_for(
        handle,
        Duration::from_secs(5),
        "streaming playing at 640",
        |probe| probe.running && probe.playing && probe.provisional >= 1,
    )?;
    settle(180);
    shot(
        handle,
        out_dir,
        "04d-streaming-playing-taku-light-640x700.png",
    )?;
    update(handle, |state| {
        set_taku_appearance(state, ThemeMode::Dark, PaletteId::Standard)
    });
    settle(150);
    shot(
        handle,
        out_dir,
        "04e-streaming-playing-taku-dark-640x700.png",
    )?;
    update(handle, |state| state.capture_toggle_playback());
    settle(120);
    resize(window, 1000.0, 700.0);
    update(handle, |state| {
        set_taku_appearance(state, ThemeMode::Light, PaletteId::Standard)
    });
    wait_for(
        handle,
        Duration::from_secs(5),
        "streaming back at 1000",
        |probe| probe.running && probe.provisional >= 1,
    )?;

    check_scroll_behavior(handle, gate)?;

    update(handle, |state| {
        state.drop_files(vec![PathBuf::from("demo/別の録音.m4a")]);
    });
    wait_for(handle, Duration::from_secs(5), "setup screen", |probe| {
        probe.setup
    })?;
    settle(140);
    shot(
        handle,
        out_dir,
        "05-setup-while-running-taku-light-1000x700.png",
    )?;

    update(handle, |state| {
        state.leave_setup();
        state.capture_clear_presence();
    });
    settle(140);
    update(handle, |state| state.pause_view());
    wait_for(handle, Duration::from_secs(6), "paused state", |probe| {
        probe.paused && !probe.inhibited
    })?;
    settle(140);
    shot(handle, out_dir, "06-paused-taku-light-1000x700.png")?;

    update(handle, |state| state.resume_view());
    let resumed = wait_for(handle, Duration::from_secs(6), "resumed run", |probe| {
        probe.running && probe.rows >= 3 && probe.inhibited
    })?;
    println!(
        "RESUME_OK rows={} provisional={} inhibited={}",
        resumed.rows, resumed.provisional, resumed.inhibited
    );
    update(handle, |state| state.cancel_view());
    let stopped = wait_for(handle, Duration::from_secs(5), "cancelled run", |probe| {
        probe.idle && !probe.inhibited
    })?;
    println!(
        "CANCEL_OK idle={} inhibited={}",
        stopped.idle, stopped.inhibited
    );
    settle(120);
    load_fixture_top(handle);
    settle(220);

    let matrix: [(ViewPreset, ThemeMode, f32, f32, &str); 12] = [
        (
            ViewPreset::Taku,
            ThemeMode::Light,
            1280.0,
            800.0,
            "07-taku-light-1280x800.png",
        ),
        (
            ViewPreset::Taku,
            ThemeMode::Dark,
            1280.0,
            800.0,
            "08-taku-dark-1280x800.png",
        ),
        (
            ViewPreset::Taku,
            ThemeMode::Light,
            1000.0,
            700.0,
            "09-taku-light-1000x700.png",
        ),
        (
            ViewPreset::Taku,
            ThemeMode::Dark,
            1000.0,
            700.0,
            "10-taku-dark-1000x700.png",
        ),
        (
            ViewPreset::Standard,
            ThemeMode::Light,
            1280.0,
            800.0,
            "11-standard-light-1280x800.png",
        ),
        (
            ViewPreset::Standard,
            ThemeMode::Dark,
            1280.0,
            800.0,
            "12-standard-dark-1280x800.png",
        ),
        (
            ViewPreset::Standard,
            ThemeMode::Light,
            1000.0,
            700.0,
            "13-standard-light-1000x700.png",
        ),
        (
            ViewPreset::Standard,
            ThemeMode::Dark,
            1000.0,
            700.0,
            "14-standard-dark-1000x700.png",
        ),
        (
            ViewPreset::Taidan,
            ThemeMode::Light,
            1280.0,
            800.0,
            "15-taidan-light-1280x800.png",
        ),
        (
            ViewPreset::Taidan,
            ThemeMode::Dark,
            1280.0,
            800.0,
            "16-taidan-dark-1280x800.png",
        ),
        (
            ViewPreset::Taidan,
            ThemeMode::Light,
            1000.0,
            700.0,
            "17-taidan-light-1000x700.png",
        ),
        (
            ViewPreset::Taidan,
            ThemeMode::Dark,
            1000.0,
            700.0,
            "18-taidan-dark-1000x700.png",
        ),
    ];
    let mut current_size = (1000.0f32, 700.0f32);
    for (preset, mode, width, height, name) in matrix {
        if current_size != (width, height) {
            resize(window, width, height);
            current_size = (width, height);
        }
        update(handle, move |state| {
            state.set_capture_view(preset, mode, PaletteId::Standard, FontConfig::default());
        });
        settle(160);
        shot(handle, out_dir, name)?;
    }

    if current_size != (1000.0, 700.0) {
        resize(window, 1000.0, 700.0);
    }
    let palettes: [(PaletteId, ThemeMode, &str); 5] = [
        (
            PaletteId::Catppuccin,
            ThemeMode::Light,
            "19-palette-catppuccin-latte-1000x700.png",
        ),
        (
            PaletteId::Catppuccin,
            ThemeMode::Dark,
            "20-palette-catppuccin-mocha-1000x700.png",
        ),
        (
            PaletteId::RosePine,
            ThemeMode::Light,
            "21-palette-rosepine-dawn-1000x700.png",
        ),
        (
            PaletteId::RosePine,
            ThemeMode::Dark,
            "22-palette-rosepine-main-1000x700.png",
        ),
        (
            PaletteId::Dracula,
            ThemeMode::Dark,
            "23-palette-dracula-1000x700.png",
        ),
    ];
    for (palette, mode, name) in palettes {
        update(handle, move |state| {
            set_taku_appearance(state, mode, palette)
        });
        settle(150);
        shot(handle, out_dir, name)?;
    }

    update(handle, |state| {
        set_taku_appearance(state, ThemeMode::Light, PaletteId::Standard)
    });
    settle(120);
    load_fixture_top(handle);
    let family = installed_families()
        .iter()
        .find(|family| {
            let name = family.name();
            name.contains("Mincho")
                || name.contains("明朝")
                || name.contains("Yu Gothic")
                || name.contains("Meiryo")
                || name.contains("BIZ UDP")
        })
        .map(|family| family.name().to_owned());
    update(handle, move |state| {
        state.set_capture_view(
            ViewPreset::Taku,
            ThemeMode::Light,
            PaletteId::Standard,
            FontConfig::new(family, 19, 180),
        );
    });
    settle(260);
    shot(
        handle,
        out_dir,
        "27-font-19px-180pct-taku-light-1000x700.png",
    )?;

    load_fixture_top(handle);
    update(handle, |state| {
        set_taku_appearance(state, ThemeMode::Light, PaletteId::Standard)
    });
    settle(200);
    let handled = press_k(handle)?;
    if !handled {
        return Err("keyboard K was not handled".to_owned());
    }
    wait_for(handle, Duration::from_secs(3), "selected row", |probe| {
        probe.selected
    })?;
    settle(140);
    shot(handle, out_dir, "28-selected-row-taku-light-1000x700.png")?;

    load_fixture_top(handle);
    update(handle, |state| {
        state.clear_speaker_filter();
        state.toggle_speaker(2);
    });
    let filtered: [(ViewPreset, ThemeMode, &str); 6] = [
        (
            ViewPreset::Taku,
            ThemeMode::Light,
            "29-filtered-taku-light-1000x700.png",
        ),
        (
            ViewPreset::Taku,
            ThemeMode::Dark,
            "30-filtered-taku-dark-1000x700.png",
        ),
        (
            ViewPreset::Standard,
            ThemeMode::Light,
            "31-filtered-standard-light-1000x700.png",
        ),
        (
            ViewPreset::Standard,
            ThemeMode::Dark,
            "32-filtered-standard-dark-1000x700.png",
        ),
        (
            ViewPreset::Taidan,
            ThemeMode::Light,
            "33-filtered-taidan-light-1000x700.png",
        ),
        (
            ViewPreset::Taidan,
            ThemeMode::Dark,
            "34-filtered-taidan-dark-1000x700.png",
        ),
    ];
    for (preset, mode, name) in filtered {
        update(handle, move |state| {
            state.set_capture_view(preset, mode, PaletteId::Standard, FontConfig::default());
        });
        settle(160);
        shot(handle, out_dir, name)?;
    }

    load_fixture_top(handle);
    update(handle, |state| {
        state.set_capture_view(
            ViewPreset::Taku,
            ThemeMode::Light,
            PaletteId::Standard,
            FontConfig::default(),
        );
        state.set_filter_menu_open(false);
        state.clear_speaker_filter();
        state.toggle_speaker(2);
    });
    update_tx(handle, |state, tx| state.toggle_filter_menu(tx));
    settle(180);
    shot(handle, out_dir, "35-filter-list-mouse-light-1000x700.png")?;

    update(handle, |state| {
        state.set_capture_view(
            ViewPreset::Taku,
            ThemeMode::Dark,
            PaletteId::Standard,
            FontConfig::default(),
        );
    });
    settle(180);
    shot(handle, out_dir, "36-filter-list-mouse-dark-1000x700.png")?;

    update(handle, |state| {
        state.set_capture_view(
            ViewPreset::Taku,
            ThemeMode::Light,
            PaletteId::Standard,
            FontConfig::default(),
        );
        state.set_filter_menu_open(false);
        state.clear_speaker_filter();
        state.toggle_speaker(1);
        state.toggle_speaker(2);
    });
    update_tx(handle, |state, tx| state.toggle_filter_menu(tx));
    settle(180);
    shot(handle, out_dir, "37-filter-list-multi-light-1000x700.png")?;

    update(handle, |state| {
        state.set_capture_view(
            ViewPreset::Taku,
            ThemeMode::Dark,
            PaletteId::Standard,
            FontConfig::default(),
        );
    });
    settle(180);
    shot(handle, out_dir, "38-filter-list-multi-dark-1000x700.png")?;

    update(handle, |state| {
        state.set_capture_view(
            ViewPreset::Taku,
            ThemeMode::Light,
            PaletteId::Standard,
            FontConfig::default(),
        );
        state.set_filter_menu_open(false);
        state.clear_speaker_filter();
        state.toggle_speaker(1);
        state.toggle_speaker(2);
        state.toggle_speaker(3);
    });
    settle(180);
    shot(handle, out_dir, "39-filter-closed-three-light-1000x700.png")?;

    load_fixture_top(handle);
    update(handle, |state| {
        state.set_capture_view(
            ViewPreset::Taku,
            ThemeMode::Light,
            PaletteId::Standard,
            FontConfig::default(),
        );
        state.set_filter_menu_open(false);
        state.add_speaker_turns_for_capture(&[4, 5, 6, 7]);
        state.clear_speaker_filter();
        state.toggle_speaker(1);
        state.toggle_speaker(2);
        state.toggle_speaker(4);
        state.toggle_speaker(7);
    });
    settle(180);
    handle.focus();
    let _ = window.raise();
    settle(300);
    move_pointer(handle, window, (5.0, 5.0))?;
    settle(120);
    hover_key(handle, window, "filter-trigger")?;
    settle(1600);
    shot(handle, out_dir, "40-filter-help-light-1000x700.png")?;

    update(handle, |state| {
        state.set_capture_view(
            ViewPreset::Taku,
            ThemeMode::Dark,
            PaletteId::Standard,
            FontConfig::default(),
        );
    });
    handle.focus();
    let _ = window.raise();
    settle(200);
    move_pointer(handle, window, (5.0, 5.0))?;
    settle(120);
    hover_key(handle, window, "filter-trigger")?;
    settle(1600);
    shot(handle, out_dir, "41-filter-help-dark-1000x700.png")?;

    update_tx(handle, |state, tx| {
        state.set_capture_view(
            ViewPreset::Taku,
            ThemeMode::Light,
            PaletteId::Standard,
            FontConfig::default(),
        );
        state.set_filter_menu_open(false);
        state.clear_speaker_filter();
        state.toggle_speaker(2);
        tx.focus("filter-trigger", true);
    });
    settle(150);
    update_tx(handle, |_, tx| {
        tx.send_key(KeyEvent {
            key: Key::Enter,
            mods: Mods::default(),
        });
    });
    settle(180);
    shot(
        handle,
        out_dir,
        "42-filter-list-keyboard-first-light-1000x700.png",
    )?;

    update(handle, |state| {
        state.set_capture_view(
            ViewPreset::Taku,
            ThemeMode::Dark,
            PaletteId::Standard,
            FontConfig::default(),
        );
    });
    settle(180);
    shot(
        handle,
        out_dir,
        "43-filter-list-keyboard-first-dark-1000x700.png",
    )?;

    update(handle, |state| {
        state.set_capture_view(
            ViewPreset::Taku,
            ThemeMode::Light,
            PaletteId::Standard,
            FontConfig::default(),
        );
    });
    update_tx(handle, |_, tx| tx.focus("filter-option-speaker-2", true));
    settle(180);
    shot(
        handle,
        out_dir,
        "44-filter-list-keyboard-middle-light-1000x700.png",
    )?;

    update(handle, |state| {
        state.set_capture_view(
            ViewPreset::Taku,
            ThemeMode::Dark,
            PaletteId::Standard,
            FontConfig::default(),
        );
    });
    settle(180);
    shot(
        handle,
        out_dir,
        "45-filter-list-keyboard-middle-dark-1000x700.png",
    )?;

    load_fixture_top(handle);
    update(handle, |state| {
        set_taku_appearance(state, ThemeMode::Light, PaletteId::Standard);
        state.capture_play_row(1);
    });
    settle(200);
    shot(handle, out_dir, "47-playing-taku-light-1000x700.png")?;
    update(handle, |state| {
        set_taku_appearance(state, ThemeMode::Dark, PaletteId::Standard)
    });
    settle(170);
    shot(handle, out_dir, "48-playing-taku-dark-1000x700.png")?;
    update(handle, |state| {
        set_taku_appearance(state, ThemeMode::Light, PaletteId::Standard);
        state.capture_toggle_playback();
    });
    settle(180);
    shot(handle, out_dir, "49-paused-taku-light-1000x700.png")?;
    update(handle, |state| {
        set_taku_appearance(state, ThemeMode::Dark, PaletteId::Standard)
    });
    settle(170);
    shot(handle, out_dir, "50-paused-taku-dark-1000x700.png")?;
    update(handle, |state| {
        set_taku_appearance(state, ThemeMode::Light, PaletteId::Standard);
        state.capture_set_unplayable(Unplayable::Format);
    });
    settle(180);
    shot(handle, out_dir, "51-unplayable-ogg-light-1000x700.png")?;
    update(handle, |state| {
        set_taku_appearance(state, ThemeMode::Dark, PaletteId::Standard)
    });
    settle(170);
    shot(handle, out_dir, "52-unplayable-ogg-dark-1000x700.png")?;
    update(handle, |state| {
        set_taku_appearance(state, ThemeMode::Light, PaletteId::Standard);
        state.capture_set_unplayable(Unplayable::Missing);
    });
    settle(180);
    shot(handle, out_dir, "53-unplayable-missing-light-1000x700.png")?;
    update(handle, |state| {
        set_taku_appearance(state, ThemeMode::Dark, PaletteId::Standard)
    });
    settle(170);
    shot(handle, out_dir, "54-unplayable-missing-dark-1000x700.png")?;

    let half_said: [(ViewPreset, ThemeMode, &str); 6] = [
        (
            ViewPreset::Taku,
            ThemeMode::Light,
            "55-playing-half-said-taku-light-1000x700.png",
        ),
        (
            ViewPreset::Taku,
            ThemeMode::Dark,
            "56-playing-half-said-taku-dark-1000x700.png",
        ),
        (
            ViewPreset::Standard,
            ThemeMode::Light,
            "57-playing-half-said-standard-light-1000x700.png",
        ),
        (
            ViewPreset::Standard,
            ThemeMode::Dark,
            "58-playing-half-said-standard-dark-1000x700.png",
        ),
        (
            ViewPreset::Taidan,
            ThemeMode::Light,
            "59-playing-half-said-taidan-light-1000x700.png",
        ),
        (
            ViewPreset::Taidan,
            ThemeMode::Dark,
            "60-playing-half-said-taidan-dark-1000x700.png",
        ),
    ];
    for (preset, mode, name) in half_said {
        load_fixture_top(handle);
        update(handle, move |state| {
            state.set_capture_view(preset, mode, PaletteId::Standard, FontConfig::default());
        });
        settle(160);
        update(handle, |state| state.capture_play_row(3));
        wait_until_playing_heard(handle)?;
        update(handle, |state| state.capture_seek_row(3));
        settle(220);
        shot(handle, out_dir, name)?;
    }

    load_fixture_top(handle);
    update(handle, |state| {
        state.set_capture_view(
            ViewPreset::Taku,
            ThemeMode::Light,
            PaletteId::Standard,
            FontConfig::default(),
        );
    });
    settle(150);
    update(handle, |state| state.capture_play_row(3));
    wait_until_playing_heard(handle)?;
    update(handle, |state| {
        state.capture_seek_row(3);
        state.capture_select_row(1);
    });
    settle(220);
    shot(
        handle,
        out_dir,
        "61-playing-half-said-selected-other-light-1000x700.png",
    )?;

    resize(window, 640.0, 700.0);
    load_fixture_top(handle);
    update(handle, |state| {
        state.set_capture_view(
            ViewPreset::Taku,
            ThemeMode::Light,
            PaletteId::Standard,
            FontConfig::default(),
        );
    });
    settle(150);
    update(handle, |state| state.capture_play_row(3));
    wait_until_playing_heard(handle)?;
    update(handle, |state| state.capture_seek_row(3));
    settle(220);
    shot(
        handle,
        out_dir,
        "62-playing-half-said-taku-light-640x700.png",
    )?;
    resize(window, 1000.0, 700.0);
    update(handle, |state| state.capture_toggle_playback());
    settle(120);

    update(handle, |state| {
        state.set_capture_view(
            ViewPreset::Taku,
            ThemeMode::Light,
            PaletteId::Standard,
            FontConfig::default(),
        );
        state.set_screen(ActiveScreen::Settings(SettingsSection::Controls));
    });
    settle(190);
    shot(handle, out_dir, "46-settings-controls-light-1000x700.png")?;

    resize(window, 1000.0, 700.0);
    update(handle, |state| {
        set_taku_appearance(state, ThemeMode::Light, PaletteId::Standard);
        state.set_screen(ActiveScreen::Workspace);
        state.capture_load_sessions();
    });
    update_tx(handle, |_, tx| tx.blur());
    park_pointer(handle, window)?;
    settle(220);
    shot_clean(handle, out_dir, "r01-list-light-1000x700.png")?;

    update(handle, |state| {
        set_taku_appearance(state, ThemeMode::Dark, PaletteId::Standard)
    });
    settle(170);
    shot_clean(handle, out_dir, "r02-list-dark-1000x700.png")?;

    resize(window, 640.0, 700.0);
    update(handle, |state| {
        set_taku_appearance(state, ThemeMode::Light, PaletteId::Standard)
    });
    settle(170);
    shot_clean(handle, out_dir, "r03-list-light-640x700.png")?;
    update(handle, |state| {
        set_taku_appearance(state, ThemeMode::Dark, PaletteId::Standard)
    });
    settle(170);
    shot_clean(handle, out_dir, "r04-list-dark-640x700.png")?;

    resize(window, 1280.0, 800.0);
    update(handle, |state| {
        set_taku_appearance(state, ThemeMode::Light, PaletteId::Standard)
    });
    settle(170);
    shot_clean(handle, out_dir, "r05-list-light-1280x800.png")?;

    resize(window, 1000.0, 700.0);
    update(handle, |state| {
        set_taku_appearance(state, ThemeMode::Light, PaletteId::Standard);
        state.capture_set_folded(true);
    });
    settle(170);
    shot_clean(handle, out_dir, "r06-folded-light-1000x700.png")?;

    update(handle, |state| {
        state.capture_set_folded(false);
        state.capture_set_archive_open(true);
    });
    settle(170);
    shot_clean(handle, out_dir, "r07-archive-open-light-1000x700.png")?;
    update(handle, |state| {
        state.capture_set_archive_open(false);
        state.capture_failed_named("2026-12-17_定例打ち合わせ");
    });
    settle(170);
    shot_clean(handle, out_dir, "r08-failed-open-light-1000x700.png")?;
    update(handle, |state| state.capture_dismiss_failure_notice());
    settle(170);
    shot_clean(handle, out_dir, "r16-failed-dismissed-light-1000x700.png")?;

    update(handle, |state| {
        state.capture_paused_named("2026-12-23_編集会議");
    });
    settle(170);
    shot_clean(handle, out_dir, "r09-paused-light-1000x700.png")?;

    update(handle, |state| {
        state.capture_open_named("2026-12-18_電話取材_佐藤さん");
    });
    settle(170);
    shot_clean(handle, out_dir, "r12-recording-missing-light-1000x700.png")?;

    update(handle, |state| {
        state.capture_close_open();
    });
    settle(170);
    shot_clean(handle, out_dir, "r13-no-session-open-light-1000x700.png")?;

    resize(window, 1000.0, 700.0);
    update(handle, |state| {
        set_taku_appearance(state, ThemeMode::Light, PaletteId::Standard);
        state.capture_running_named("2026-12-23_編集会議", 41, 3_092, 540);
    });
    settle(220);
    shot_clean(handle, out_dir, "r10-running-open-light-1000x700.png")?;

    update(handle, |state| {
        state.capture_set_work_open(false);
    });
    settle(170);
    shot_clean(handle, out_dir, "r14-work-collapsed-light-1000x700.png")?;
    update(handle, |state| {
        state.capture_set_work_open(true);
    });

    resize(window, 640.0, 700.0);
    update(handle, |state| {
        set_taku_appearance(state, ThemeMode::Dark, PaletteId::Standard)
    });
    settle(170);
    shot_clean(handle, out_dir, "r11-running-open-dark-640x700.png")?;

    update(handle, |state| {
        state.capture_set_folded(true);
    });
    settle(170);
    shot_clean(handle, out_dir, "r15-folded-running-dark-640x700.png")?;

    let long_name = "2026-12-15_対談_装丁の話_ロングバージョン_録り直し分を含む";
    resize(window, 1000.0, 700.0);
    update(handle, |state| {
        set_taku_appearance(state, ThemeMode::Light, PaletteId::Standard);
        state.capture_set_folded(false);
        state.capture_set_work_open(true);
        state.capture_load_sessions();
    });
    update_tx(handle, |_, tx| {
        tx.blur();
        tx.scroll_to_y("transcript", 0.0);
    });
    park_pointer(handle, window)?;
    settle(220);

    update(handle, |state| {
        state.capture_set_search("2026-12-1");
    });
    settle(280);
    shot_clean(handle, out_dir, "r17-search-hits-light-1000x700.png")?;

    update(handle, |state| {
        set_taku_appearance(state, ThemeMode::Dark, PaletteId::Standard);
    });
    settle(180);
    shot_clean(handle, out_dir, "r18-search-hits-dark-1000x700.png")?;

    update(handle, |state| {
        set_taku_appearance(state, ThemeMode::Light, PaletteId::Standard);
        state.capture_set_search("録り直し");
    });
    settle(320);
    shot_clean(handle, out_dir, "r19-search-hidden-hit-light-1000x700.png")?;

    update(handle, |state| {
        state.capture_set_search("ないはず");
    });
    settle(240);
    shot_clean(handle, out_dir, "r20-search-nothing-light-1000x700.png")?;

    update(handle, |state| {
        state.capture_set_search("");
        state.capture_set_filter(&[], &[]);
        state.capture_set_filter_menu(true);
    });
    settle(220);
    shot_clean(handle, out_dir, "r21-filter-menu-light-1000x700.png")?;

    update(handle, |state| {
        set_taku_appearance(state, ThemeMode::Dark, PaletteId::Standard);
    });
    settle(180);
    shot_clean(handle, out_dir, "r22-filter-menu-dark-1000x700.png")?;

    resize(window, 640.0, 700.0);
    settle(180);
    shot_clean(handle, out_dir, "r23-filter-menu-dark-640x700.png")?;

    resize(window, 1000.0, 700.0);
    update(handle, |state| {
        set_taku_appearance(state, ThemeMode::Light, PaletteId::Standard);
        state.capture_set_filter_menu(false);
        state.capture_set_filter(&[2], &[]);
    });
    settle(240);
    shot_clean(handle, out_dir, "r24-filter-on-light-1000x700.png")?;

    update(handle, |state| {
        set_taku_appearance(state, ThemeMode::Dark, PaletteId::Standard);
    });
    settle(180);
    shot_clean(handle, out_dir, "r25-filter-on-dark-1000x700.png")?;

    update(handle, |state| {
        set_taku_appearance(state, ThemeMode::Light, PaletteId::Standard);
        state.capture_set_filter(&[3], &[umayado_ui_model::shelf::SessionState::Paused]);
    });
    settle(240);
    shot_clean(handle, out_dir, "r26-filter-nothing-light-1000x700.png")?;

    update(handle, |state| {
        state.capture_set_filter(&[], &[]);
        state.capture_clear_flow();
    });
    settle(180);
    let hover_name = long_name.to_owned();
    update(handle, move |state| {
        state.capture_set_hover(&hover_name, true);
    });
    settle(160);
    shot(handle, out_dir, "r27-name-rest-light-1000x700.png")?;

    settle(1250);
    shot(handle, out_dir, "r28-name-half-light-1000x700.png")?;

    settle(1000);
    shot(handle, out_dir, "r29-name-end-light-1000x700.png")?;

    let press_name = long_name.to_owned();
    update(handle, move |state| {
        state.capture_set_pressed(&press_name);
    });
    settle(180);
    shot(handle, out_dir, "r33-name-pressed-light-1000x700.png")?;
    update(handle, |state| state.capture_clear_pressed());

    let hover_name = long_name.to_owned();
    update(handle, move |state| {
        state.capture_set_hover(&hover_name, false);
        state.capture_clear_flow();
    });
    park_pointer(handle, window)?;
    settle(180);

    update(handle, |state| {
        state.capture_load_sessions();
        state.capture_set_sidebar_width(Some(220));
    });
    update_tx(handle, |_, tx| {
        tx.blur();
        tx.scroll_to_y("transcript", 0.0);
    });
    settle(260);
    shot_clean(handle, out_dir, "r30-width-narrow-light-1000x700.png")?;

    update(handle, |state| {
        state.capture_set_sidebar_width(Some(460));
    });
    settle(240);
    shot_clean(handle, out_dir, "r31-width-wide-light-1000x700.png")?;

    resize(window, 640.0, 700.0);
    update(handle, |state| {
        state.capture_load_sessions();
        let Some(id) = state.capture_session_id(long_name) else {
            return;
        };
        state.open_session(&id);
    });
    update_tx(handle, |_, tx| tx.scroll_to_y("transcript", 0.0));
    settle(260);
    update(handle, |state| {
        state.capture_freeze_flow("header-title", 0.5);
    });
    settle(160);
    hover_key(handle, window, "flow-view-header-title")?;
    settle(180);
    shot_clean(handle, out_dir, "r32-header-long-light-640x700.png")?;
    update(handle, |state| state.capture_clear_flow());
    park_pointer(handle, window)?;

    resize(window, 1000.0, 700.0);
    update(handle, |state| {
        state.capture_load_sessions();
        state.set_capture_view(
            ViewPreset::Taku,
            ThemeMode::Light,
            PaletteId::Standard,
            FontConfig::default(),
        );
    });
    update_tx(handle, |_, tx| {
        tx.blur();
        tx.scroll_to_y("transcript", 0.0);
    });
    park_pointer(handle, window)?;
    settle(220);
    let undo_name = "2026-12-19_読書会_第14回";
    update(handle, move |state| {
        if let Some(id) = state.capture_session_id(undo_name) {
            state.archive_session(&id);
        }
    });
    settle(200);
    shot(handle, out_dir, "r34-archive-undo-light-1000x700.png")?;

    let overlays = [
        (OverlayShot::RowMenu, "16-row-menu"),
        (OverlayShot::Delete, "17-delete"),
        (OverlayShot::LabelMenu, "18-label-menu"),
        (OverlayShot::Labels, "19-labels"),
    ];
    for (kind, prefix) in overlays {
        for (mode, mode_name) in [(ThemeMode::Light, "light"), (ThemeMode::Dark, "dark")] {
            for (width, width_name) in [(1000.0, "1000"), (640.0, "640")] {
                let name = format!("{prefix}-{mode_name}-{width_name}x700.png");
                overlay_shot(handle, window, out_dir, kind, mode, width, &name)?;
            }
        }
    }
    capture_queue_shots(handle, window, out_dir)?;
    Ok(())
}

type SceneSetup = fn(&mut UiState);

fn capture_queue_shots(
    handle: &AppHandle<UiState>,
    window: &WindowHandle,
    out_dir: &Path,
) -> Result<(), String> {
    let scenes: [(&str, SceneSetup); 7] = [
        ("q01-one-running-two-waiting", |state| {
            state.capture_queue_one_running_two_waiting(false);
        }),
        ("q02-queue-hover", |state| {
            state.capture_queue_one_running_two_waiting(true);
        }),
        ("q03-two-running", |state| {
            state.capture_queue_two_running();
        }),
        ("q04-held-queue", |state| {
            state.capture_queue_held();
        }),
        ("q05-searching-line", |state| {
            state.capture_queue_searching();
        }),
        ("q06-folded-header", |state| {
            state.capture_queue_folded();
        }),
        ("q07-waiting-open", |state| {
            state.capture_queue_waiting_open();
        }),
    ];
    for (prefix, setup) in scenes {
        update(handle, setup);
        for (mode, mode_name) in [(ThemeMode::Light, "light"), (ThemeMode::Dark, "dark")] {
            for (width, width_name) in [(1000.0, "1000"), (640.0, "640")] {
                resize(window, width, 700.0);
                update(handle, move |state| {
                    set_taku_appearance(state, mode, PaletteId::Standard);
                });
                update_tx(handle, |_, tx| tx.blur());
                park_pointer(handle, window)?;
                settle(200);
                let name = format!("{prefix}-{mode_name}-{width_name}x700.png");
                shot(handle, out_dir, &name)?;
            }
        }
    }
    Ok(())
}

#[derive(Clone, Copy)]
enum OverlayShot {
    RowMenu,
    Delete,
    LabelMenu,
    Labels,
}

fn overlay_shot(
    handle: &AppHandle<UiState>,
    window: &WindowHandle,
    out_dir: &Path,
    kind: OverlayShot,
    mode: ThemeMode,
    width: f32,
    name: &str,
) -> Result<(), String> {
    resize(window, width, 700.0);
    update(handle, move |state| {
        state.capture_load_sessions();
        state.set_capture_view(
            ViewPreset::Taku,
            mode,
            PaletteId::Standard,
            FontConfig::default(),
        );
    });
    update_tx(handle, move |state, tx| match kind {
        OverlayShot::RowMenu => {
            state.capture_open_row_menu("2026-12-11_書店員アンケート聞き取り", tx);
        }
        OverlayShot::Delete => {
            state.capture_open_delete_dialog("2026-12-08_座談会_街の本屋", tx);
        }
        OverlayShot::LabelMenu => {
            state.capture_open_label_menu("2026-12-19_読書会_第14回", tx);
        }
        OverlayShot::Labels => {
            state.capture_open_labels_dialog(Some("修正中"), tx);
        }
    });
    park_pointer(handle, window)?;
    settle(220);
    shot(handle, out_dir, name)
}

fn shot_clean(handle: &AppHandle<UiState>, out_dir: &Path, name: &str) -> Result<(), String> {
    update_tx(handle, |_, tx| {
        tx.blur();
        tx.focus("fold-sidebar", false);
    });
    settle(40);
    shot(handle, out_dir, name)
}

fn set_taku_appearance(state: &mut UiState, mode: ThemeMode, palette: PaletteId) {
    state.set_capture_view(ViewPreset::Taku, mode, palette, FontConfig::default());
}

fn check_scroll_behavior(handle: &AppHandle<UiState>, gate: &CaptureGate) -> Result<(), String> {
    gate.raise_to(18);
    wait_for(handle, Duration::from_secs(5), "overflow rows", |probe| {
        probe.running && probe.rows >= 18 && probe.provisional >= 1
    })?;
    update_tx(handle, |_state, tx| {
        tx.scroll_to_y("transcript", 24.0);
    });
    pump_frame(handle)?;
    let (offset_before, max_before) = read_scroll(handle)?;
    if max_before <= offset_before + 80.0 {
        return Err(format!(
            "transcript did not overflow: offset={offset_before} max={max_before}"
        ));
    }
    let rows_before = probe(handle).map_or(0, |probe| probe.rows);
    let target_rows = rows_before + 2;
    gate.raise_to(rows_before + 2);
    wait_for(
        handle,
        Duration::from_secs(5),
        "append while reading",
        |probe| probe.running && probe.rows >= target_rows,
    )?;
    pump_frame(handle)?;
    let (offset_after, max_after) = read_scroll(handle)?;
    println!(
        "SCROLL_ANCHOR before=({offset_before:.2},{max_before:.2}) after=({offset_after:.2},{max_after:.2})"
    );
    if (offset_after - offset_before).abs() > 2.0 {
        return Err(format!(
            "reading position jumped while rows appended: {offset_before:.2} -> {offset_after:.2}"
        ));
    }
    if offset_after >= max_after - 0.5 {
        return Err(format!(
            "detached viewport snapped to bottom: offset={offset_after:.2} max={max_after:.2}"
        ));
    }

    update_tx(handle, |_state, tx| {
        tx.scroll_to_bottom_instant("transcript");
    });
    pump_frame(handle)?;
    let (offset_tail, max_tail) = read_scroll(handle)?;
    if (offset_tail - max_tail).abs() > 2.0 {
        return Err(format!(
            "did not land at the tail: offset={offset_tail:.2} max={max_tail:.2}"
        ));
    }
    let current = probe(handle).map_or(target_rows, |probe| probe.rows);
    let follow_rows = current + 2;
    gate.raise_to(current + 2);
    wait_for(
        handle,
        Duration::from_secs(5),
        "append while at tail",
        |probe| probe.running && probe.rows >= follow_rows,
    )?;
    pump_frame(handle)?;
    let (offset_follow, max_follow) = read_scroll(handle)?;
    println!(
        "SCROLL_FOLLOW tail=({offset_tail:.2},{max_tail:.2}) follow=({offset_follow:.2},{max_follow:.2})"
    );
    if max_follow <= max_tail {
        return Err(format!(
            "tail did not grow: max {max_tail:.2} -> {max_follow:.2}"
        ));
    }
    if (offset_follow - max_follow).abs() > 2.0 || offset_follow <= offset_tail {
        return Err(format!(
            "tail follow stopped: offset {offset_tail:.2} -> {offset_follow:.2}, max={max_follow:.2}"
        ));
    }
    Ok(())
}

fn pump_frame(handle: &AppHandle<UiState>) -> Result<(), String> {
    let (sender, receiver) = mpsc::channel::<Result<(), String>>();
    handle.update(move |_state, tx| {
        tx.capture_frame(move |_state: &mut UiState, result, _tx| {
            let _ = sender.send(result.map_err(|error| error.to_string()).map(|_| ()));
        });
    });
    receiver
        .recv_timeout(Duration::from_secs(10))
        .map_err(|error| format!("pump frame: {error}"))?
}

fn read_scroll(handle: &AppHandle<UiState>) -> Result<(f32, f32), String> {
    let (sender, receiver) = mpsc::channel();
    handle.update(move |_state, tx| {
        tx.read_scroll_offset("transcript", move |_state: &mut UiState, position, _tx| {
            let _ = sender.send(position.map(|position| (position.offset[1], position.max[1])));
        });
    });
    let value = receiver
        .recv_timeout(Duration::from_secs(4))
        .map_err(|error| format!("read scroll offset: {error}"))?;
    value.ok_or_else(|| "transcript scroll viewport not found".to_owned())
}

fn press_k(handle: &AppHandle<UiState>) -> Result<bool, String> {
    let (sender, receiver) = mpsc::channel();
    handle.update(move |state, tx| {
        let event = KeyEvent {
            key: Key::Text("k".to_owned()),
            mods: Mods::default(),
        };
        let handled = crate::app::on_key(state, &event, tx);
        let _ = sender.send(handled);
        tx.instant();
    });
    receiver
        .recv_timeout(Duration::from_secs(3))
        .map_err(|error| format!("keyboard check: {error}"))
}

fn update(handle: &AppHandle<UiState>, f: impl FnOnce(&mut UiState) + Send + 'static) {
    handle.update(move |state, tx| {
        f(state);
        tx.instant();
    });
}

fn update_tx(handle: &AppHandle<UiState>, f: impl FnOnce(&mut UiState, &mut Tx) + Send + 'static) {
    handle.update(move |state, tx| {
        f(state, tx);
        tx.instant();
    });
}

fn hover_key(handle: &AppHandle<UiState>, window: &WindowHandle, key: &str) -> Result<(), String> {
    let (sender, receiver) = mpsc::channel();
    let key = key.to_owned();
    handle.update(move |_state, tx| {
        tx.read_layout(key, move |_state: &mut UiState, rect, _tx| {
            let _ = sender.send(rect);
        });
    });
    let rect = receiver
        .recv_timeout(Duration::from_secs(4))
        .map_err(|error| format!("read hover target: {error}"))?
        .ok_or_else(|| "hover target not found".to_owned())?;
    let position = (
        f64::from(rect[0] + rect[2] * 0.5),
        f64::from(rect[1] + rect[3] * 0.5),
    );
    move_pointer(handle, window, position)
}

fn move_pointer(
    handle: &AppHandle<UiState>,
    window: &WindowHandle,
    position: (f64, f64),
) -> Result<(), String> {
    let (sender, receiver) = mpsc::channel();
    let window = window.clone();
    handle.update(move |_state, _tx| {
        let _ = sender.send(window.set_pointer_position(position));
    });
    receiver
        .recv_timeout(Duration::from_secs(4))
        .map_err(|error| format!("move pointer: {error}"))?
        .map_err(|error| format!("move pointer to hover target: {error}"))
}

fn wait_until_playing_heard(handle: &AppHandle<UiState>) -> Result<(), String> {
    wait_for(
        handle,
        Duration::from_secs(5),
        "playing row heard",
        |probe| probe.playing && probe.heard_said.is_some(),
    )?;
    Ok(())
}

fn load_fixture_top(handle: &AppHandle<UiState>) {
    update_tx(handle, |state, tx| {
        state.load_completed_fixture();
        tx.scroll_to_y("transcript", 0.0);
    });
}

fn park_pointer(handle: &AppHandle<UiState>, window: &WindowHandle) -> Result<(), String> {
    move_pointer(handle, window, (600.0, 680.0))
}

fn resize(window: &WindowHandle, width: f32, height: f32) {
    window.resize_instant((width, height));
    thread::sleep(Duration::from_millis(230));
}

fn settle(milliseconds: u64) {
    thread::sleep(Duration::from_millis(milliseconds));
}

fn probe(handle: &AppHandle<UiState>) -> Option<Probe> {
    let (sender, receiver) = mpsc::channel();
    handle.update_if(move |state, _tx| {
        let _ = sender.send(state.probe());
        false
    });
    receiver.recv_timeout(Duration::from_secs(3)).ok()
}

fn wait_for(
    handle: &AppHandle<UiState>,
    timeout: Duration,
    what: &str,
    predicate: impl Fn(&Probe) -> bool,
) -> Result<Probe, String> {
    let start = Instant::now();
    loop {
        if let Some(current) = probe(handle)
            && predicate(&current)
        {
            return Ok(current);
        }
        if start.elapsed() > timeout {
            return Err(format!("timeout waiting for {what}"));
        }
        thread::sleep(Duration::from_millis(25));
    }
}

fn shot(handle: &AppHandle<UiState>, out_dir: &Path, name: &str) -> Result<(), String> {
    thread::sleep(Duration::from_millis(110));
    let (sender, receiver) = mpsc::channel::<Result<FramePixels, String>>();
    handle.update(move |_state, tx| {
        tx.capture_frame(move |_state: &mut UiState, result, _tx| {
            let _ = sender.send(result.map_err(|error| error.to_string()));
        });
    });
    let pixels = receiver
        .recv_timeout(Duration::from_secs(20))
        .map_err(|error| format!("capture {name}: {error}"))?
        .map_err(|error| format!("capture {name}: {error}"))?;
    let png = pixels
        .to_png()
        .ok_or_else(|| format!("capture {name}: PNG encoding failed"))?;
    let path = out_dir.join(name);
    fs::write(&path, &png).map_err(|error| format!("write {}: {error}", path.display()))?;
    println!(
        "CAPTURE {name} {}x{} scale={} bytes={}",
        pixels.width,
        pixels.height,
        pixels.scale,
        png.len()
    );
    Ok(())
}
