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
    use std::time::{Duration, Instant};

    use umayado_core::SamplePos;
    use umayado_ui_model::listen::{Intent, Lead, Listening, Transport, heard_pos, seek_time};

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

    struct RealHarness {
        audio: RuneAudio,
        listening: Listening,
        play_commands: usize,
        last_command_at: Option<Instant>,
        last_play: Option<(PlayerClock, Duration)>,
    }

    impl RealHarness {
        fn new(path: PathBuf) -> Self {
            Self {
                audio: RuneAudio::new(Some(path)),
                listening: Listening::new(Lead::MEASURED),
                play_commands: 0,
                last_command_at: None,
                last_play: None,
            }
        }

        fn run_commands(&mut self, commands: Vec<AudioCommand>) {
            for command in commands {
                if matches!(command, AudioCommand::Open) {
                    self.audio.run(&command);
                    if let Some(player) = &self.audio.player {
                        player.set_volume(0.0);
                        assert_eq!(player.volume(), 0.0);
                    }
                    self.last_command_at = Some(Instant::now());
                    continue;
                }
                if matches!(command, AudioCommand::Play) {
                    if let Some(player) = &self.audio.player {
                        assert_eq!(player.volume(), 0.0, "playback must stay silent");
                    }
                    self.play_commands += 1;
                    self.audio.run(&command);
                    let after = Instant::now();
                    self.last_command_at = Some(after);
                    let clock = self.audio.clock();
                    let read = Instant::now();
                    self.last_play = Some((clock, read.duration_since(after)));
                    continue;
                }
                self.audio.run(&command);
                self.last_command_at = Some(Instant::now());
            }
        }

        fn pump(&mut self) {
            if let Some(observed) = self.audio.state() {
                let commands = self.listening.observe(observed);
                self.run_commands(commands);
            }
            if self.listening.is_playing() {
                let clock = self.audio.clock();
                self.listening.sync(clock);
                if let Some((last, _)) = self.last_play
                    && last.seeking
                    && !clock.seeking
                {
                    self.last_play = Some((clock, Duration::ZERO));
                }
            }
        }

        fn wait_for(
            &mut self,
            what: &str,
            timeout: Duration,
            mut ready: impl FnMut(&Self) -> bool,
        ) {
            let start = Instant::now();
            loop {
                self.pump();
                if ready(self) {
                    return;
                }
                assert!(
                    start.elapsed() <= timeout,
                    "timeout waiting for {what}: transport={:?} clock={:?} state={:?}",
                    self.listening.transport(),
                    self.audio.clock(),
                    self.audio.state()
                );
                std::thread::sleep(Duration::from_millis(5));
            }
        }

        fn play_from(&mut self, start: SamplePos) {
            let clock = self.audio.clock();
            let commands = self.listening.request(Intent::PlayFrom(start), clock);
            self.run_commands(commands);
        }

        fn toggle(&mut self) {
            let clock = self.audio.clock();
            let commands = self.listening.request(Intent::Toggle, clock);
            self.run_commands(commands);
        }
    }

    fn ms(samples: f64) -> f64 {
        samples / 16.0
    }

    #[test]
    fn real_player_plays_and_resumes_from_rows() {
        let Ok(dir) = std::env::var("UMAYADO_REAL_PLAYER_DIR") else {
            return;
        };
        rune::media::video::enable_playback();
        for name in ["m4a_aac.m4a", "mp3_cbr.mp3"] {
            let path = PathBuf::from(&dir).join(name);
            assert!(path.is_file(), "missing fixture {}", path.display());
            check_press_row(&path);
            check_backward_row(&path);
            check_pause_resume(&path);
            check_row_then_pause(&path);
            check_end_and_replay(&path);
        }
    }

    fn check_press_row(path: &Path) {
        let mut h = RealHarness::new(path.to_path_buf());
        let start = SamplePos::new(48_000);
        let target = seek_time(start, Lead::MEASURED.from_stopped, ClockOffset(0));
        h.play_from(start);
        h.wait_for("row to start playing", Duration::from_secs(5), |h| {
            h.play_commands > 0 && !h.audio.clock().seeking
        });
        let (clock, read_delay) = h.last_play.expect("play clock");
        let start_error_ms = (clock.time.0 as i64 - target.0 as i64) as f64 / 1_000.0
            - read_delay.as_secs_f64() * 1_000.0;
        assert!(
            start_error_ms.abs() <= 100.0,
            "{}: clock started {start_error_ms:.1} ms from seek target {target:?}, got {clock:?}",
            path.display()
        );
        let before = clock.time;
        std::thread::sleep(Duration::from_millis(300));
        h.pump();
        let after = h.audio.clock().time;
        let advanced_ms = (after.0 as i64 - before.0 as i64) as f64 / 1_000.0;
        assert!(
            advanced_ms > 100.0,
            "{}: clock advanced only {advanced_ms:.1} ms",
            path.display()
        );
        println!(
            "REAL {} press_row: start_error_ms={start_error_ms:.2} advanced_ms={advanced_ms:.2}",
            path.display()
        );
    }

    fn check_backward_row(path: &Path) {
        let mut h = RealHarness::new(path.to_path_buf());
        let first = SamplePos::new(80_000);
        h.play_from(first);
        h.wait_for("first row playing", Duration::from_secs(5), |h| {
            h.play_commands > 0 && !h.audio.clock().seeking
        });
        std::thread::sleep(Duration::from_millis(300));
        h.pump();
        let earlier = SamplePos::new(first.index() - 1_600);
        h.play_from(earlier);
        let pressed = h.last_command_at.expect("backward seek command");
        while pressed.elapsed() < Duration::from_secs(1) {
            h.pump();
            std::thread::sleep(Duration::from_millis(10));
        }
        h.pump();
        let clock = h.audio.clock();
        let heard = h
            .listening
            .heard_at(clock.time)
            .expect("heard position after backward seek");
        let expected = earlier.before(Lead::MEASURED.while_playing).index() as f64
            + pressed.elapsed().as_secs_f64() * 16_000.0;
        let error_ms = ms(heard.index() as f64 - expected);
        assert!(
            error_ms.abs() <= 100.0,
            "{}: backward row position off by {error_ms:.1} ms (heard={} expected~{expected:.0} clock={clock:?})",
            path.display(),
            heard.index()
        );
        println!(
            "REAL {} backward_row: position_error_ms={error_ms:.2} heard={} elapsed_ms={:.1}",
            path.display(),
            heard.index(),
            pressed.elapsed().as_secs_f64() * 1_000.0
        );
    }

    fn check_pause_resume(path: &Path) {
        let mut h = RealHarness::new(path.to_path_buf());
        let start = SamplePos::new(64_000);
        h.play_from(start);
        h.wait_for("row playing before pause", Duration::from_secs(5), |h| {
            h.play_commands > 0 && !h.audio.clock().seeking
        });
        std::thread::sleep(Duration::from_millis(300));
        h.pump();
        h.toggle();
        assert!(
            matches!(h.listening.transport(), Transport::Paused { .. }),
            "{}: expected paused, got {:?}",
            path.display(),
            h.listening.transport()
        );
        let paused_at = match h.listening.transport() {
            Transport::Paused { at, .. } => *at,
            _ => return,
        };
        std::thread::sleep(Duration::from_secs(1));
        h.pump();
        assert!(!h.listening.is_playing());
        h.toggle();
        h.wait_for("resume after pause", Duration::from_secs(5), |h| {
            h.listening.is_playing() && !h.audio.clock().seeking
        });
        let (clock, read_delay) = h.last_play.expect("resume play clock");
        let clock_at_start = PlayerTime(
            clock
                .time
                .0
                .saturating_sub((read_delay.as_secs_f64() * 1_000_000.0) as u64),
        );
        let resumed = heard_pos(clock_at_start, ClockOffset(0));
        let error_ms = ms(resumed.index() as f64 - paused_at.index() as f64);
        assert!(
            error_ms.abs() <= 50.0,
            "{}: resume off by {error_ms:.1} ms from paused {paused_at:?}, resumed {resumed:?}",
            path.display()
        );
        println!(
            "REAL {} pause_resume: resume_error_ms={error_ms:.2} paused_at={} resumed_at={}",
            path.display(),
            paused_at.index(),
            resumed.index()
        );
    }

    fn check_row_then_pause(path: &Path) {
        let mut h = RealHarness::new(path.to_path_buf());
        let old = SamplePos::new(48_000);
        h.play_from(old);
        h.wait_for("old row playing", Duration::from_secs(5), |h| {
            h.play_commands > 0 && !h.audio.clock().seeking
        });
        std::thread::sleep(Duration::from_millis(250));
        h.pump();
        let new = SamplePos::new(96_000);
        let new_start = new.before(Lead::MEASURED.while_playing);
        h.play_from(new);
        h.toggle();
        assert!(
            matches!(h.listening.transport(), Transport::Paused { .. }),
            "{}: expected paused after new row, got {:?}",
            path.display(),
            h.listening.transport()
        );
        let paused_at = match h.listening.transport() {
            Transport::Paused { at, .. } => *at,
            _ => return,
        };
        let pause_error_ms = ms(paused_at.index() as f64 - new_start.index() as f64);
        assert!(
            pause_error_ms.abs() <= 50.0,
            "{}: immediate pause landed {pause_error_ms:.1} ms from new row start {new_start:?}, got {paused_at:?}",
            path.display()
        );
        std::thread::sleep(Duration::from_millis(250));
        h.pump();
        h.toggle();
        h.wait_for("resume new row", Duration::from_secs(5), |h| {
            h.listening.is_playing() && !h.audio.clock().seeking
        });
        let (clock, read_delay) = h.last_play.expect("new row resume clock");
        let clock_at_start = PlayerTime(
            clock
                .time
                .0
                .saturating_sub((read_delay.as_secs_f64() * 1_000_000.0) as u64),
        );
        let resumed = heard_pos(clock_at_start, ClockOffset(0));
        let resume_error_ms = ms(resumed.index() as f64 - new_start.index() as f64);
        assert!(
            resume_error_ms.abs() <= 100.0,
            "{}: resumed {resume_error_ms:.1} ms from new row start {new_start:?}, got {resumed:?}",
            path.display()
        );
        let resumed_instant = Instant::now();
        while resumed_instant.elapsed() < Duration::from_secs(1) {
            h.pump();
            std::thread::sleep(Duration::from_millis(10));
        }
        h.pump();
        let later = h
            .listening
            .heard_at(h.audio.clock().time)
            .expect("heard after resuming new row");
        let later_error_ms = ms(later.index() as f64
            - (new_start.index() as f64 + resumed_instant.elapsed().as_secs_f64() * 16_000.0));
        assert!(
            later_error_ms.abs() <= 100.0,
            "{}: new row playback off by {later_error_ms:.1} ms",
            path.display()
        );
        println!(
            "REAL {} row_then_pause: pause_error_ms={pause_error_ms:.2} resume_error_ms={resume_error_ms:.2} later_error_ms={later_error_ms:.2}",
            path.display()
        );
    }

    fn check_end_and_replay(path: &Path) {
        let mut h = RealHarness::new(path.to_path_buf());
        let first = SamplePos::new(48_000);
        h.play_from(first);
        h.wait_for("opening for end check", Duration::from_secs(5), |h| {
            h.play_commands > 0 && !h.audio.clock().seeking
        });
        let duration = h
            .audio
            .player
            .as_ref()
            .and_then(|player| player.duration())
            .expect("player duration");
        let end_start = SamplePos::new(((duration - 0.5).max(1.0) * 16_000.0).round() as u64);
        h.play_from(end_start);
        h.wait_for("playback to end", Duration::from_secs(8), |h| {
            matches!(h.listening.transport(), Transport::Stopped)
        });
        assert!(!h.listening.is_playing());
        let plays_before = h.play_commands;
        h.play_from(first);
        h.wait_for("replay after end", Duration::from_secs(5), |h| {
            h.play_commands > plays_before && h.listening.is_playing() && !h.audio.clock().seeking
        });
        let (clock, read_delay) = h.last_play.expect("replay clock");
        let target = seek_time(first, Lead::MEASURED.from_stopped, ClockOffset(0));
        let error_ms = (clock.time.0 as i64 - target.0 as i64) as f64 / 1_000.0
            - read_delay.as_secs_f64() * 1_000.0;
        assert!(
            error_ms.abs() <= 100.0,
            "{}: replay after end started {error_ms:.1} ms from target",
            path.display()
        );
        println!(
            "REAL {} end_and_replay: duration_s={duration:.2} replay_error_ms={error_ms:.2}",
            path.display()
        );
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
