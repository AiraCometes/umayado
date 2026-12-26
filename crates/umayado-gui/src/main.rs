#![forbid(unsafe_code)]
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod audio;
mod bridge;
mod capture;
mod demo_data;
mod flow;
mod sessions;
mod settings_file;

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use rune::{App, AppSpec, FrameOutcome};

fn main() {
    // Without this, labels with no kana, such as 話者1, draw in a Chinese font.
    rune::text::set_language(Some("ja"));
    rune::text::prewarm_system_fonts();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let demo = args.iter().any(|arg| arg == "--demo");
    let capture_dir = args
        .iter()
        .position(|arg| arg == "--capture-suite")
        .and_then(|index| args.get(index + 1))
        .map(PathBuf::from);
    let capture_requested = capture_dir.is_some();
    let capture_gate = capture_requested.then(|| {
        Arc::new(bridge::CaptureGate::new(
            bridge::CAPTURE_INITIAL_REGION_LIMIT,
        ))
    });
    let host: Box<dyn bridge::WorkerHost> = if let Some(gate) = capture_gate.as_ref() {
        Box::new(bridge::DemoWorkerHost::for_capture(Arc::clone(gate)))
    } else {
        app::host_for(demo)
    };
    let models_folder = app::env_models_folder();
    let settings_path = if demo || capture_requested {
        None
    } else {
        settings_file::path()
    };
    let sessions_origin = if demo || capture_requested {
        sessions::SessionsOrigin::Temporary
    } else {
        sessions::SessionsOrigin::Default
    };

    let title = if capture_requested {
        "umayado (capture)"
    } else if demo {
        "umayado (demo)"
    } else {
        "umayado"
    };
    let spec = AppSpec {
        setup: Some(app::setup),
        poll: Some(app::poll),
        on_key: Some(app::on_key),
        min_size: Some((640.0, 480.0)),
        ..AppSpec::without_init(title, (1000.0, 700.0), app::view)
    };
    let app = App::new(spec).args(Vec::<String>::new());
    let handle = app.handle();
    let init_handle = handle.clone();
    let app = app.init(move || {
        app::UiState::with_sessions(
            init_handle,
            host,
            models_folder,
            demo && !capture_requested,
            settings_path,
            sessions_origin,
        )
    });

    let first_drawn = Arc::new(AtomicBool::new(false));
    let first_drawn_frame = Arc::clone(&first_drawn);
    let handle_ready = handle.clone();

    let app = app
        .on_close(app::on_close)
        .on_quit(app::on_close)
        .on_frame_encoded(move |frame| {
            if matches!(frame.outcome(), FrameOutcome::Drawn) {
                first_drawn_frame.store(true, Ordering::Release);
            }
        })
        .on_ready(move |window| {
            if let Some(dir) = capture_dir.clone() {
                let Some(gate) = capture_gate.as_ref() else {
                    eprintln!("CAPTURE_SUITE_ERROR missing capture gate");
                    std::process::exit(1);
                };
                if let Err(error) = capture::spawn_coordinator(
                    handle_ready.clone(),
                    window.clone(),
                    Arc::clone(&first_drawn),
                    dir,
                    Arc::clone(gate),
                ) {
                    eprintln!("CAPTURE_SUITE_ERROR spawn coordinator: {error}");
                    std::process::exit(1);
                }
                return;
            }
            if demo {
                let handle = handle_ready.clone();
                let first = Arc::clone(&first_drawn);
                let spawned = thread::Builder::new()
                    .name("umayado-demo-auto".to_owned())
                    .spawn(move || {
                        let start = Instant::now();
                        while !first.load(Ordering::Acquire)
                            && start.elapsed() < Duration::from_secs(10)
                        {
                            thread::sleep(Duration::from_millis(10));
                        }
                        thread::sleep(Duration::from_millis(450));
                        handle.update(|state, tx| {
                            state.prepare_demo_and_start();
                            tx.instant();
                        });
                    });
                if let Err(error) = spawned {
                    eprintln!("umayado: could not auto-start demo: {error}");
                }
            }
        });

    app.run();
}
