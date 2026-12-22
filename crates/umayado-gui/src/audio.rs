//! Sound output and clock offset measurement for transcript playback.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use rune::{AppHandle, Player, PlayerState, Waker};
use umayado_ui_model::listen::{
    AudioCommand, ClockOffset, Observed, PlayerClock, PlayerTime, Unplayable,
};

use crate::app::UiState;

pub(crate) trait AudioOut {
    fn clock(&self) -> PlayerClock;
    fn state(&self) -> Option<Observed>;
    fn run(&mut self, command: &AudioCommand);
}

pub(crate) fn unplayable_before_open(path: &Path) -> Option<Unplayable> {
    if !path.is_file() {
        return Some(Unplayable::Missing);
    }
    let extension = path
        .extension()
        .and_then(|extension| extension.to_str())
        .map(str::to_ascii_lowercase);
    if matches!(extension.as_deref(), Some("ogg" | "oga" | "opus")) {
        return Some(Unplayable::Format);
    }
    None
}

pub(crate) struct RuneAudio {
    path: Option<PathBuf>,
    player: Option<Player>,
    unplayable: Option<Unplayable>,
    waker: Option<Waker>,
}

impl RuneAudio {
    pub(crate) fn new(path: Option<PathBuf>) -> Self {
        Self {
            path,
            player: None,
            unplayable: None,
            waker: None,
        }
    }

    pub(crate) fn with_waker(mut self, waker: Option<Waker>) -> Self {
        self.waker = waker;
        self
    }
}

fn player_time(seconds: f64) -> PlayerTime {
    if seconds.is_finite() && seconds > 0.0 {
        PlayerTime((seconds * 1_000_000.0).round() as u64)
    } else {
        PlayerTime(0)
    }
}

impl AudioOut for RuneAudio {
    fn clock(&self) -> PlayerClock {
        self.player
            .as_ref()
            .map_or(PlayerClock::default(), |player| {
                let seeking = player.is_seeking();
                PlayerClock {
                    time: player_time(player.time()),
                    seeking,
                }
            })
    }

    fn state(&self) -> Option<Observed> {
        if let Some(unplayable) = &self.unplayable {
            return Some(Observed::Unplayable(unplayable.clone()));
        }
        let player = self.player.as_ref()?;
        match player.state() {
            PlayerState::Ready => Some(Observed::Opened),
            PlayerState::Ended => Some(Observed::Ended),
            PlayerState::Failed(reason) => Some(Observed::Unplayable(Unplayable::Failed(reason))),
            PlayerState::Loading | PlayerState::Playing => None,
            _ => None,
        }
    }

    fn run(&mut self, command: &AudioCommand) {
        match command {
            AudioCommand::Open => {
                self.player = None;
                self.unplayable = None;
                let Some(path) = self.path.clone() else {
                    self.unplayable = Some(Unplayable::Missing);
                    return;
                };
                if let Some(unplayable) = unplayable_before_open(&path) {
                    self.unplayable = Some(unplayable);
                    return;
                }
                let player = Player::audio(path);
                if let Some(waker) = &self.waker {
                    player.set_waker(waker.clone());
                }
                player.preload();
                self.player = Some(player);
            }
            AudioCommand::Seek(time) => {
                if let Some(player) = &self.player {
                    player.seek(time.0 as f64 / 1_000_000.0);
                }
            }
            AudioCommand::Play => {
                if let Some(player) = &self.player {
                    player.play();
                }
            }
            AudioCommand::Pause => {
                if let Some(player) = &self.player {
                    player.pause();
                }
            }
        }
    }
}

pub(crate) struct FakeAudioState {
    pub(crate) clock: PlayerTime,
    pub(crate) seeking: bool,
    pub(crate) state: Option<Observed>,
    pub(crate) commands: Vec<AudioCommand>,
    pub(crate) auto_open: bool,
    pub(crate) precheck: bool,
    pub(crate) path: Option<PathBuf>,
    pub(crate) opened: bool,
    pub(crate) playing: bool,
}

impl Default for FakeAudioState {
    fn default() -> Self {
        Self {
            clock: PlayerTime(0),
            seeking: false,
            state: None,
            commands: Vec::new(),
            auto_open: true,
            precheck: false,
            path: None,
            opened: false,
            playing: false,
        }
    }
}

pub(crate) struct FakeAudio {
    shared: Rc<RefCell<FakeAudioState>>,
}

impl FakeAudio {
    pub(crate) fn new(shared: Rc<RefCell<FakeAudioState>>, path: Option<PathBuf>) -> Self {
        shared.borrow_mut().path = path;
        Self { shared }
    }
}

impl AudioOut for FakeAudio {
    fn clock(&self) -> PlayerClock {
        let state = self.shared.borrow();
        PlayerClock {
            time: state.clock,
            seeking: state.seeking,
        }
    }

    fn state(&self) -> Option<Observed> {
        self.shared.borrow().state.clone()
    }

    fn run(&mut self, command: &AudioCommand) {
        let mut state = self.shared.borrow_mut();
        state.commands.push(*command);
        match command {
            AudioCommand::Open => {
                state.opened = false;
                state.playing = false;
                state.seeking = false;
                state.state = None;
                let blocked = if state.precheck {
                    state.path.as_deref().and_then(unplayable_before_open)
                } else {
                    None
                };
                if let Some(unplayable) = blocked {
                    state.state = Some(Observed::Unplayable(unplayable));
                } else {
                    state.opened = true;
                    if state.auto_open {
                        state.state = Some(Observed::Opened);
                    }
                }
            }
            AudioCommand::Seek(_) => {
                state.seeking = true;
            }
            AudioCommand::Play => {
                state.playing = true;
                state.state = None;
            }
            AudioCommand::Pause => {
                state.playing = false;
                if state.opened {
                    state.state = Some(Observed::Opened);
                }
            }
        }
    }
}

pub(crate) fn spawn_offset_probe(handle: AppHandle<UiState>, listen_id: u64, path: PathBuf) {
    let _ = std::thread::Builder::new()
        .name("umayado-offset".to_owned())
        .spawn(move || {
            let samples = umayado_decode::playback_clock_offset(&path).unwrap_or(0);
            handle.update(move |state, tx| {
                state.receive_offset(listen_id, ClockOffset(samples));
                tx.instant();
            });
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_path(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "umayado-audio-{}-{}-{name}",
            std::process::id(),
            name.len()
        ))
    }

    #[test]
    fn missing_and_ogg_oga_opus_are_unplayable_before_open_in_any_case() {
        let missing = temp_path("missing.m4a");
        let _ = std::fs::remove_file(&missing);
        assert_eq!(unplayable_before_open(&missing), Some(Unplayable::Missing));

        let m4a = temp_path("ok.m4a");
        assert!(std::fs::write(&m4a, b"audio").is_ok());
        assert_eq!(unplayable_before_open(&m4a), None);
        let _ = std::fs::remove_file(&m4a);

        for name in ["a.ogg", "b.OGA", "c.OpUs", "d.opus", "e.OGG"] {
            let path = temp_path(name);
            assert!(std::fs::write(&path, b"audio").is_ok());
            assert_eq!(
                unplayable_before_open(&path),
                Some(Unplayable::Format),
                "{name}"
            );
            let _ = std::fs::remove_file(&path);
        }
    }

    #[test]
    fn opening_a_missing_or_ogg_file_reports_it_without_a_player() {
        let missing = temp_path("run-missing.m4a");
        let _ = std::fs::remove_file(&missing);
        let mut audio = RuneAudio::new(Some(missing));
        audio.run(&AudioCommand::Open);
        assert_eq!(
            audio.state(),
            Some(Observed::Unplayable(Unplayable::Missing))
        );

        let ogg = temp_path("run.OgG");
        assert!(std::fs::write(&ogg, b"audio").is_ok());
        let mut audio = RuneAudio::new(Some(ogg.clone()));
        audio.run(&AudioCommand::Open);
        assert_eq!(
            audio.state(),
            Some(Observed::Unplayable(Unplayable::Format))
        );
        let _ = std::fs::remove_file(&ogg);
    }
}
