//! End-to-end tests against the real `speech.dll` and GGUF models.
//!
//! Every test here is `#[ignore]` because it loads a 650 MB model. Run them
//! with the three paths in the environment:
//!
//! ```text
//! set UMAYADO_DLL=...\speech.dll
//! set UMAYADO_ASR=...\Haas-616M-ja-dialogue-v1.0-Q8_0.gguf
//! set UMAYADO_VAD=...\silero-vad-309K-v6.2-F32.gguf
//! set UMAYADO_MEDIA=...\mf\in
//! cargo test --release --test real_models -- --ignored --nocapture
//! ```
//!
//! `UMAYADO_LONG` optionally names a one-hour recording for the memory test,
//! which then also checks that the window never grew beyond one region.

#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::panic,
    reason = "an integration test fails loudly, naming what refused"
)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use umayado::app;
use umayado::core::Utterance;
use umayado::decode::AudioSource;
use umayado::engine::{Engine, Model, Task};
use umayado::pipeline;
use umayado::refuse::Refusal;

struct Fixtures {
    dll: PathBuf,
    asr: PathBuf,
    vad: PathBuf,
    media: PathBuf,
}

impl Fixtures {
    fn from_env() -> Self {
        let var = |name: &str| {
            let message = format!("環境変数 {name} を設定してください");
            PathBuf::from(std::env::var_os(name).expect(&message))
        };
        Self {
            dll: var("UMAYADO_DLL"),
            asr: var("UMAYADO_ASR"),
            vad: var("UMAYADO_VAD"),
            media: var("UMAYADO_MEDIA"),
        }
    }

    fn transcribe(&self, input: &Path, output: &Path) -> Result<app::Summary, Refusal> {
        app::transcribe(
            input,
            &self.asr,
            &self.vad,
            output,
            &self.dll,
            &mut |_, _| {},
        )
    }

    fn utterances(&self, input: &Path) -> Vec<Utterance> {
        let engine = Engine::load_from(&self.dll).expect("speech.dll");
        let threads = Engine::worker_threads();
        let asr = Model::load(&engine, &self.asr, Task::Recognition, threads).expect("ASR");
        let vad = Model::load(&engine, &self.vad, Task::Detection, threads).expect("VAD");
        let mut source = AudioSource::open(input).expect("audio");
        let mut heard = Vec::new();
        pipeline::run(&mut source, &asr, &vad, &mut heard, &mut |_, _| {}).expect("transcript");
        heard
    }
}

/// A refusal leaves neither the transcript nor its `.part` behind.
fn assert_clean(output: &Path) {
    assert!(
        !output.exists(),
        "出力ファイルが残っています: {}",
        output.display()
    );
    assert_no_part(output);
}

/// A refusal leaves no `.part` next to the transcript.
fn assert_no_part(output: &Path) {
    let mut part = output.as_os_str().to_os_string();
    part.push(".part");
    let part = PathBuf::from(part);
    assert!(
        !part.exists(),
        "作業ファイルが残っています: {}",
        part.display()
    );
}

fn write_wav(path: &Path, seconds: f64, rate: u32) {
    let samples = (seconds * f64::from(rate)) as u32;
    let data_bytes = samples.saturating_mul(2);
    let mut bytes = Vec::with_capacity(44 + data_bytes as usize);
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&(36 + data_bytes).to_le_bytes());
    bytes.extend_from_slice(b"WAVEfmt ");
    bytes.extend_from_slice(&16_u32.to_le_bytes());
    bytes.extend_from_slice(&1_u16.to_le_bytes());
    bytes.extend_from_slice(&1_u16.to_le_bytes());
    bytes.extend_from_slice(&rate.to_le_bytes());
    bytes.extend_from_slice(&(rate * 2).to_le_bytes());
    bytes.extend_from_slice(&2_u16.to_le_bytes());
    bytes.extend_from_slice(&16_u16.to_le_bytes());
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&data_bytes.to_le_bytes());
    bytes.resize(44 + data_bytes as usize, 0);
    fs::write(path, bytes).expect("WAV を書けません");
}

#[test]
#[ignore = "loads the real models"]
fn the_same_audio_gives_the_same_spans_and_text() {
    let fixtures = Fixtures::from_env();
    let input = fixtures.media.join("a.opus");
    let first = fixtures.utterances(&input);
    let second = fixtures.utterances(&input);

    assert!(first.len() >= 5, "発話が少なすぎます: {}", first.len());
    assert_eq!(first, second, "2 回の実行で発話が変わりました");
    for (index, utterance) in first.iter().enumerate() {
        assert_eq!(utterance.index, index);
        assert!(utterance.span.start < utterance.span.end);
        assert!(!utterance.text.trim().is_empty());
        if let Some(previous) = index.checked_sub(1).map(|previous| &first[previous]) {
            assert!(
                previous.span.end <= utterance.span.start,
                "区間が重なっています: {:?} と {:?}",
                previous.span,
                utterance.span
            );
        }
    }
}

#[test]
#[ignore = "loads the real models"]
fn a_transcript_is_one_utterance_per_lf_line() {
    let fixtures = Fixtures::from_env();
    let media = &fixtures.media;
    for name in ["a.opus", "a.wma", "two.mp4"] {
        let input = media.join(name);
        if !input.is_file() {
            continue;
        }
        let output = std::env::temp_dir().join(format!("umayado-{name}.txt"));
        fs::remove_file(&output).ok();
        let summary = fixtures
            .transcribe(&input, &output)
            .unwrap_or_else(|refusal| panic!("{name}: {refusal}"));
        let text = fs::read_to_string(&output).expect("transcript");
        assert_eq!(text.matches('\n').count(), summary.count, "{name}");
        assert!(!text.contains('\r'), "{name}");
        assert!(text.ends_with('\n'), "{name}");
        assert!(summary.count > 0, "{name}");
        fs::remove_file(&output).ok();
    }
}

#[test]
#[ignore = "loads the real models"]
fn a_file_it_cannot_read_is_refused() {
    let fixtures = Fixtures::from_env();
    let input = fixtures.media.join("junk.mp4");
    let output = std::env::temp_dir().join("umayado-junk.txt");
    fs::remove_file(&output).ok();
    let refusal = fixtures
        .transcribe(&input, &output)
        .expect_err("junk.mp4 が通りました");
    assert!(matches!(refusal, Refusal::Unreadable { .. }), "{refusal}");
    assert_eq!(refusal.exit_code(), 2);
    assert_clean(&output);
}

#[test]
#[ignore = "loads the real models"]
fn a_file_with_no_audio_track_is_refused() {
    let fixtures = Fixtures::from_env();
    let directory = std::env::temp_dir().join("umayado-no-audio");
    fs::create_dir_all(&directory).expect("temp dir");
    let input = directory.join("video_only.mp4");
    let made = Command::new("ffmpeg")
        .args(["-hide_banner", "-loglevel", "error", "-y", "-f", "lavfi"])
        .args(["-i", "color=black:s=64x64:d=1", "-an", "-c:v", "libx264"])
        .arg(&input)
        .status();
    if !made.is_ok_and(|status| status.success()) {
        eprintln!("ffmpeg がないため、音声トラックのないファイルを作れず、この検査を飛ばします");
        return;
    }
    let output = directory.join("video_only.txt");
    fs::remove_file(&output).ok();
    let refusal = fixtures
        .transcribe(&input, &output)
        .expect_err("音声トラックのないファイルが通りました");
    assert!(matches!(refusal, Refusal::NoAudioTrack { .. }), "{refusal}");
    assert_eq!(refusal.exit_code(), 2);
    assert_clean(&output);
}

#[test]
#[ignore = "loads the real models"]
fn silence_is_refused_as_having_no_speech() {
    let fixtures = Fixtures::from_env();
    let directory = std::env::temp_dir().join("umayado-silence");
    fs::create_dir_all(&directory).expect("temp dir");
    let input = directory.join("silent.wav");
    write_wav(&input, 4.0, 16_000);
    let output = directory.join("silent.txt");
    fs::remove_file(&output).ok();
    let refusal = fixtures
        .transcribe(&input, &output)
        .expect_err("無音が通りました");
    assert!(matches!(refusal, Refusal::NoSpeech { .. }), "{refusal}");
    assert_eq!(refusal.exit_code(), 2);
    assert_clean(&output);
}

#[test]
#[ignore = "loads the real models"]
fn an_empty_audio_track_is_refused() {
    let fixtures = Fixtures::from_env();
    let directory = std::env::temp_dir().join("umayado-empty");
    fs::create_dir_all(&directory).expect("temp dir");
    let input = directory.join("empty.wav");
    write_wav(&input, 0.0, 16_000);
    let output = directory.join("empty.txt");
    fs::remove_file(&output).ok();
    let refusal = fixtures
        .transcribe(&input, &output)
        .expect_err("空の音声が通りました");
    assert!(matches!(refusal, Refusal::EmptyAudio { .. }), "{refusal}");
    assert_eq!(refusal.exit_code(), 2);
    assert_clean(&output);
}

#[test]
#[ignore = "loads the real models"]
fn a_transcript_is_never_overwritten() {
    let fixtures = Fixtures::from_env();
    let input = fixtures.media.join("a.opus");
    let output = std::env::temp_dir().join("umayado-kept.txt");
    fs::write(&output, "利用者が直した文\n").expect("既存の出力を置けません");
    let refusal = fixtures
        .transcribe(&input, &output)
        .expect_err("既存の出力が上書きされました");
    assert!(matches!(refusal, Refusal::OutputExists { .. }), "{refusal}");
    assert_eq!(refusal.exit_code(), 2);
    assert_eq!(
        fs::read_to_string(&output).expect("既存の出力"),
        "利用者が直した文\n"
    );
    assert_no_part(&output);
}

#[test]
#[ignore = "loads the real models"]
fn a_missing_input_is_refused() {
    let fixtures = Fixtures::from_env();
    let input = fixtures.media.join("no-such-recording.wav");
    let output = std::env::temp_dir().join("umayado-missing.txt");
    fs::remove_file(&output).ok();
    let refusal = fixtures
        .transcribe(&input, &output)
        .expect_err("ない入力が通りました");
    assert!(matches!(refusal, Refusal::InputMissing { .. }), "{refusal}");
    assert_eq!(refusal.exit_code(), 2);
    assert_clean(&output);
}

#[test]
#[ignore = "loads the real models"]
fn a_model_of_the_wrong_task_is_refused() {
    let fixtures = Fixtures::from_env();
    let input = fixtures.media.join("a.opus");
    let output = std::env::temp_dir().join("umayado-wrong-task.txt");
    fs::remove_file(&output).ok();
    let refusal = app::transcribe(
        &input,
        &fixtures.vad,
        &fixtures.vad,
        &output,
        &fixtures.dll,
        &mut |_, _| {},
    )
    .expect_err("VAD モデルが音声認識モデルとして通りました");
    assert!(matches!(refusal, Refusal::Engine { .. }), "{refusal}");
    assert_eq!(refusal.exit_code(), 1);
    assert_clean(&output);
}

#[test]
#[ignore = "loads the real models, takes about five minutes"]
fn one_hour_of_audio_stays_inside_the_window() {
    let Some(long) = std::env::var_os("UMAYADO_LONG").map(PathBuf::from) else {
        eprintln!("UMAYADO_LONG が未設定のため、この検査を飛ばします");
        return;
    };
    let fixtures = Fixtures::from_env();
    let output = std::env::temp_dir().join("umayado-long.txt");
    fs::remove_file(&output).ok();
    let started = std::time::Instant::now();
    let summary = fixtures
        .transcribe(&long, &output)
        .unwrap_or_else(|refusal| panic!("{refusal}"));
    let elapsed = started.elapsed().as_secs_f64();

    let rate = 16_000_u64;
    let bound = ((pipeline::MAX_SPEECH_S + 3.0) * rate as f64) as u64;
    assert!(
        summary.max_window_samples <= bound,
        "窓が {} サンプルまで育ちました（上限 {bound}）",
        summary.max_window_samples
    );
    assert!(summary.count > 0);
    assert!(
        elapsed < summary.seconds * 4.0,
        "{elapsed:.0} 秒は実時間の 4 倍を超えています"
    );
    eprintln!(
        "1 時間: {} 発話, 窓の最大 {} サンプル, {elapsed:.0} 秒",
        summary.count, summary.max_window_samples
    );
    fs::remove_file(&output).ok();
}
