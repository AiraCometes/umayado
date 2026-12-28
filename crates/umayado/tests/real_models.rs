//! End-to-end tests against the real `speech.dll` and GGUF models.

#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::panic,
    reason = "an integration test fails loudly, naming what refused"
)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use tempfile::TempDir;
use umayado::app::{self, Models};
use umayado::core::{SamplePos, Utterance};
use umayado::decode::AudioSource;
use umayado::engine::{Diarization, Engine, Model, Task};
use umayado::models::{ModelSource, Selector};
use umayado::pipeline;
use umayado::refuse::Refusal;
use umayado_core::speakers::{Labels, Recognition, SpeakerLabel, Turn};
use umayado_ui_model::protocol::{JobPath, JournalPlace, WorkerEvent};
use umayado_ui_model::vocabulary::Vocabulary;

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

fn temp() -> TempDir {
    tempfile::tempdir().expect("一時ディレクトリを作れません")
}

fn assert_clean(output: &Path) {
    assert!(
        !output.exists(),
        "出力ファイルが残っています: {}",
        output.display()
    );
    assert_no_part(output);
}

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

fn write_mp3(wav: &Path, output: &Path, xing: bool) -> Option<PathBuf> {
    let mut command = Command::new("ffmpeg");
    command
        .args(["-hide_banner", "-loglevel", "error", "-y", "-i"])
        .arg(wav);
    if !xing {
        command.args(["-write_xing", "0"]);
    }
    command
        .args(["-c:a", "libmp3lame", "-b:a", "32k", "-ar", "24000"])
        .arg(output);
    command
        .status()
        .is_ok_and(|status| status.success())
        .then(|| output.to_path_buf())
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
        assert!(utterance.span.start() < utterance.span.end());
        assert!(!utterance.text.trim().is_empty());
        if let Some(previous) = index.checked_sub(1).map(|previous| &first[previous]) {
            assert!(
                previous.span.end() <= utterance.span.start(),
                "区間が重なっています: {:?} と {:?}",
                previous.span,
                utterance.span
            );
        }
    }
}

#[test]
#[ignore = "loads a real diarization model"]
fn chunk_boundaries_do_not_change_the_diarization_segments() {
    let var = |name: &str| {
        let message = format!("環境変数 {name} を設定してください");
        PathBuf::from(std::env::var_os(name).expect(&message))
    };
    let dll = var("UMAYADO_DLL");
    let model_path = var("UMAYADO_DIARIZATION");
    let media = var("UMAYADO_MEDIA");

    let samples = samples_of(&media.join("a.opus"));
    let engine = Engine::load_from(&dll).expect("speech.dll");
    let threads = Engine::worker_threads();
    let model =
        Model::load(&engine, &model_path, Task::Diarization, threads).expect("話者分離モデル");
    let segments = |chunk_size: usize| {
        let mut diarization = Diarization::start(&model).expect("話者分離");
        for chunk in samples.chunks(chunk_size) {
            diarization.push(chunk).expect("音声の追加");
        }
        diarization.end().expect("話者分離の終了");
        let count = diarization.segment_count().expect("区間数");
        (0..count)
            .map(|index| diarization.segment(index).expect("区間"))
            .collect::<Vec<_>>()
    };

    let fine = segments(8_000);
    let coarse = segments(50_000);
    assert!(!fine.is_empty(), "話者の区間がありません");
    assert_eq!(fine, coarse, "分割サイズで話者の区間が変わりました");
}

#[test]
#[ignore = "loads the real models and runs the command line twice"]
fn the_command_killed_midway_resumes_to_the_same_transcript() {
    let fixtures = Fixtures::from_env();
    let input = fixtures.media.join("a.opus");
    check_cli_recovery(&fixtures, &input, None);
}

#[test]
#[ignore = "also needs UMAYADO_DIARIZATION, a diarization model"]
fn the_command_killed_midway_resumes_to_the_same_speakers() {
    let fixtures = Fixtures::from_env();
    let input = fixtures.media.join("a.opus");
    let model = PathBuf::from(std::env::var_os("UMAYADO_DIARIZATION").expect("モデル"));
    let transcript = check_cli_recovery(&fixtures, &input, Some(&model));
    let labelled = |line: &str| {
        ["[話者", "[重複: 話者", "[不明] "]
            .iter()
            .any(|l| line.starts_with(l))
    };
    assert!(transcript.lines().all(labelled), "{transcript}");
    assert!(transcript.contains("[話者1] "), "{transcript}");
}

#[test]
#[ignore = "requires ffmpeg and real models, replays an hour of audio"]
fn the_command_resumes_after_58_minutes_of_silence() {
    let fixtures = Fixtures::from_env();
    let dir = temp();
    let input = dir.path().join("late.wav");
    let status = Command::new("ffmpeg")
        .args(["-nostdin", "-v", "error", "-i"])
        .arg(fixtures.media.join("a.wav"))
        .args(["-af", "adelay=3480000:all=1", "-ar", "16000", "-ac", "1"])
        .arg(&input)
        .status()
        .expect("ffmpeg");
    assert!(status.success());
    check_cli_recovery(&fixtures, &input, None);
}

fn check_cli_recovery(fixtures: &Fixtures, input: &Path, diarization: Option<&Path>) -> String {
    let enough = if diarization.is_some() { 3_000 } else { 500 };
    check_cli_recovery_with(fixtures, input, diarization, None, enough)
}

fn stage_cli(fixtures: &Fixtures, dir: &Path) -> PathBuf {
    let bin = dir.join("bin");
    fs::create_dir(&bin).expect("bin");
    let built = Path::new(env!("CARGO_BIN_EXE_umayado"));
    let exe = bin.join(built.file_name().expect("name"));
    fs::copy(built, &exe).expect("copy");
    fs::copy(&fixtures.dll, bin.join("speech.dll")).expect("copy");
    if let Some(folder) = fixtures.dll.parent() {
        for entry in fs::read_dir(folder).expect("dll folder").flatten() {
            let name = entry.file_name();
            if name != "speech.dll"
                && Path::new(&name)
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("dll"))
            {
                fs::copy(entry.path(), bin.join(name)).expect("copy dll");
            }
        }
    }
    exe
}

fn check_cli_recovery_with(
    fixtures: &Fixtures,
    input: &Path,
    diarization: Option<&Path>,
    vocabulary: Option<(&Vocabulary, &Path)>,
    enough: u64,
) -> String {
    let dir = temp();
    let reference = dir.path().join("reference.txt");
    let started = Instant::now();
    let models = Models {
        asr: ModelSource::from(&fixtures.asr),
        vad: ModelSource::from(&fixtures.vad),
        diarization: diarization.map(ModelSource::from),
        vocabulary: vocabulary
            .map(|(vocabulary, _)| vocabulary.clone())
            .unwrap_or_default(),
    };
    app::transcribe_with(input, models, &reference, &fixtures.dll, &mut |_, _| {})
        .expect("reference");
    let uninterrupted = started.elapsed().as_secs_f64();

    let exe = stage_cli(fixtures, dir.path());
    let output = dir.path().join("resumed.txt");
    let state = app::state_path(&output);
    let command = || {
        let mut command = Command::new(&exe);
        command
            .arg(input)
            .arg("--model")
            .arg(&fixtures.asr)
            .arg("--vad")
            .arg(&fixtures.vad)
            .arg("-o")
            .arg(&output)
            .stdout(Stdio::null());
        if let Some(model) = diarization {
            command.arg("--diarize").arg(model);
        }
        if let Some((_, path)) = vocabulary {
            command.arg("--vocabulary").arg(path);
        }
        command
    };

    let mut child = command().stderr(Stdio::null()).spawn().expect("command");
    let started = Instant::now();
    while fs::metadata(&state).map_or(0, |metadata| metadata.len()) < enough {
        assert!(
            child.try_wait().expect("wait").is_none(),
            "記録が溜まる前に終わりました"
        );
        assert!(
            started.elapsed() < Duration::from_secs(600),
            "記録が溜まりません"
        );
        std::thread::sleep(Duration::from_millis(2));
    }
    child.kill().expect("kill");
    child.wait().expect("wait");
    let kept = fs::metadata(&state).expect("state").len();

    let started = Instant::now();
    let stderr = loop {
        let run = command().output().expect("command");
        let stderr = String::from_utf8_lossy(&run.stderr).into_owned();
        if run.status.success() {
            break stderr;
        }
        // Windows can report process exit before its locks are released.
        if stderr.contains("使用中") && started.elapsed() < Duration::from_secs(10) {
            std::thread::sleep(Duration::from_millis(200));
            continue;
        }
        panic!("再開した実行が失敗しました: {stderr}");
    };
    let elapsed = started.elapsed().as_secs_f64();
    assert!(stderr.contains("前回の続きから再開しました"), "{stderr}");
    assert_eq!(
        fs::read(&output).expect("resumed"),
        fs::read(&reference).expect("reference")
    );
    assert!(!state.exists(), "再開用ファイルが残っています");
    eprintln!("通し {uninterrupted:.1} 秒、記録 {kept} B から再開 {elapsed:.1} 秒");
    fs::read_to_string(&reference).expect("reference")
}

#[test]
#[ignore = "loads the real models"]
fn a_transcript_is_one_utterance_per_lf_line() {
    let fixtures = Fixtures::from_env();
    let media = &fixtures.media;
    let dir = temp();
    for name in ["a.opus", "a.wma", "two.mp4"] {
        let input = media.join(name);
        if !input.is_file() {
            continue;
        }
        let output = dir.path().join(format!("{name}.txt"));
        let summary = fixtures
            .transcribe(&input, &output)
            .unwrap_or_else(|refusal| panic!("{name}: {refusal}"));
        let text = fs::read_to_string(&output).expect("transcript");
        assert_eq!(text.matches('\n').count(), summary.count, "{name}");
        assert!(!text.contains('\r'), "{name}");
        assert!(text.ends_with('\n'), "{name}");
        assert!(summary.count > 0, "{name}");
    }
}

#[test]
#[ignore = "loads the real models"]
fn a_file_it_cannot_read_is_refused() {
    let fixtures = Fixtures::from_env();
    let input = fixtures.media.join("junk.mp4");
    let dir = temp();
    let output = dir.path().join("junk.txt");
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
    let dir = temp();
    let input = dir.path().join("video_only.mp4");
    let made = Command::new("ffmpeg")
        .args(["-hide_banner", "-loglevel", "error", "-y", "-f", "lavfi"])
        .args(["-i", "color=black:s=64x64:d=1", "-an", "-c:v", "libx264"])
        .arg(&input)
        .status();
    if !made.is_ok_and(|status| status.success()) {
        eprintln!("ffmpeg がないため、音声トラックのないファイルを作れず、この検査を飛ばします");
        return;
    }
    let output = dir.path().join("video_only.txt");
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
    let dir = temp();
    let input = dir.path().join("silent.wav");
    write_wav(&input, 4.0, 16_000);
    let output = dir.path().join("silent.txt");
    let refusal = fixtures
        .transcribe(&input, &output)
        .expect_err("無音が通りました");
    assert!(matches!(refusal, Refusal::NoSpeech { .. }), "{refusal}");
    assert_eq!(refusal.exit_code(), 2);
    assert_clean(&output);
    assert!(
        !app::state_path(&output).exists(),
        "発話のない入力の再開用ファイルが残っています"
    );
}

#[test]
#[ignore = "loads the real models"]
fn an_empty_audio_track_is_refused() {
    let fixtures = Fixtures::from_env();
    let dir = temp();
    let input = dir.path().join("empty.wav");
    write_wav(&input, 0.0, 16_000);
    let output = dir.path().join("empty.txt");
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
    let dir = temp();
    let output = dir.path().join("kept.txt");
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
    let dir = temp();
    let input = fixtures.media.join("no-such-recording.wav");
    let output = dir.path().join("missing.txt");
    let refusal = fixtures
        .transcribe(&input, &output)
        .expect_err("ない入力が通りました");
    assert!(matches!(refusal, Refusal::InputMissing { .. }), "{refusal}");
    assert_eq!(refusal.exit_code(), 2);
    assert_clean(&output);
}

#[test]
#[ignore = "loads the real models"]
fn a_foreign_state_file_is_refused_and_left_untouched() {
    let fixtures = Fixtures::from_env();
    let input = fixtures.media.join("a.opus");
    let dir = temp();
    let output = dir.path().join("foreign.txt");
    let state = app::state_path(&output);
    fs::write(&state, b"not a journal").expect("state");
    let refusal = fixtures
        .transcribe(&input, &output)
        .expect_err("壊れた再開用ファイルが通りました");
    assert!(
        matches!(refusal, Refusal::StateUnusable { .. }),
        "{refusal}"
    );
    assert_eq!(refusal.exit_code(), 2);
    let message = refusal.to_string();
    assert!(message.contains("foreign.txt.rsm"), "{message}");
    assert!(message.contains("移動"), "{message}");
    assert!(!output.exists());
    assert_eq!(fs::read(&state).expect("state"), b"not a journal");
}

#[test]
#[ignore = "loads the real models"]
fn a_model_of_the_wrong_task_is_refused() {
    let fixtures = Fixtures::from_env();
    let input = fixtures.media.join("a.opus");
    let dir = temp();
    let output = dir.path().join("wrong-task.txt");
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
#[ignore = "loads two real recognition models from UMAYADO_MODELS"]
fn switching_models_and_back_gives_the_first_transcript_again() {
    let fixtures = Fixtures::from_env();
    let var =
        |name: &str| std::env::var(name).unwrap_or_else(|_| panic!("{name} を設定してください"));
    let folder = PathBuf::from(var("UMAYADO_MODELS"));
    let (a, b, vad) = (
        var("UMAYADO_ASR_ID"),
        var("UMAYADO_ASR_ID_B"),
        var("UMAYADO_VAD_ID"),
    );
    let managed = |id: &str| ModelSource::Managed {
        folder: folder.clone(),
        selector: Selector::parse(id).expect("ID"),
    };
    let input = fixtures.media.join("a.opus");
    let dir = temp();
    let texts = [&a, &b, &a].map(|id| {
        let output = dir.path().join("out.txt");
        let summary = app::transcribe(
            &input,
            managed(id),
            managed(&vad),
            &output,
            &fixtures.dll,
            &mut |_, _| {},
        )
        .unwrap_or_else(|refusal| panic!("{id}: {refusal}"));
        assert!(summary.count > 0, "{id}");
        let text = fs::read_to_string(&output).expect("transcript");
        fs::remove_file(&output).expect("remove");
        text
    });
    assert_eq!(texts[0], texts[2]);
    assert_ne!(texts[0], texts[1], "2 つのモデルの結果が同じです");
}

#[test]
#[ignore = "loads the real models, takes about five minutes"]
fn one_hour_of_audio_stays_inside_the_window() {
    let Some(long) = std::env::var_os("UMAYADO_LONG").map(PathBuf::from) else {
        eprintln!("UMAYADO_LONG が未設定のため、この検査を飛ばします");
        return;
    };
    let fixtures = Fixtures::from_env();
    let dir = temp();
    let output = dir.path().join("long.txt");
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
        elapsed <= summary.length.seconds() / 4.0,
        "{elapsed:.0} 秒は実時間の 4 倍速を下回っています（音声 {:.0} 秒）",
        summary.length.seconds()
    );
    eprintln!(
        "1 時間: {} 発話, 窓の最大 {} サンプル, {elapsed:.0} 秒",
        summary.count, summary.max_window_samples
    );
}

fn read_all(path: &Path) -> (f64, Option<umayado::decode::Damage>) {
    let mut source = AudioSource::open(path).expect("audio");
    let rate = f64::from(umayado::core::RATE);
    let (mut chunk, mut samples) = (Vec::new(), 0_usize);
    loop {
        chunk.clear();
        if !source.read(&mut chunk).expect("read") {
            break;
        }
        samples += chunk.len();
    }
    (samples as f64 / rate, source.damage())
}

#[test]
#[ignore = "reads the test media"]
fn a_damaged_stretch_is_reported_and_keeps_the_file_clock() {
    let fixtures = Fixtures::from_env();
    let mut bytes = fs::read(fixtures.media.join("a.ogg")).expect("a.ogg");
    let third = bytes.len() / 3;
    for at in (third..third + 20_000).step_by(7) {
        bytes[at] ^= 0x5A;
    }
    let dir = temp();
    let damaged = dir.path().join("damaged.ogg");
    fs::write(&damaged, &bytes).expect("write");
    let (seconds, damage) = read_all(&damaged);
    let damage = damage.expect("壊れた箇所が報告されません");
    assert!(
        (35.0..45.0).contains(&damage.first_at.seconds()),
        "{damage:?}"
    );
    assert!(
        (119.9..120.1).contains(&seconds),
        "長さが変わりました: {seconds}"
    );
}

#[test]
#[ignore = "reads the test media"]
fn a_cut_tail_is_reported() {
    let fixtures = Fixtures::from_env();
    let bytes = fs::read(fixtures.media.join("a.mp3")).expect("a.mp3");
    let dir = temp();
    let cut = dir.path().join("cut.mp3");
    fs::write(&cut, &bytes[..300_000]).expect("write");
    let (_, damage) = read_all(&cut);
    assert!(damage.is_some(), "末尾が切れたことが報告されません");
}

#[test]
#[ignore = "reads the test media"]
fn intact_media_reports_no_damage() {
    let fixtures = Fixtures::from_env();
    for name in [
        "a.flac", "a.m4a", "a.mkv", "a.mp3", "a.ogg", "a.opus", "a.webm", "a.wma",
    ] {
        let (_, damage) = read_all(&fixtures.media.join(name));
        assert_eq!(damage, None, "{name}");
    }
}

#[test]
#[ignore = "reads the test media"]
fn a_tail_cut_inside_the_last_half_second_is_reported() {
    let fixtures = Fixtures::from_env();
    let bytes = fs::read(fixtures.media.join("a.mp3")).expect("a.mp3");
    let dir = temp();
    let cut = dir.path().join("cut-near-end.mp3");
    fs::write(&cut, &bytes[..bytes.len() - 3_000]).expect("write");
    let (_, damage) = read_all(&cut);
    assert!(damage.is_some(), "末尾が切れたことが報告されません");
}

#[test]
#[ignore = "reads the test media"]
fn an_intact_mp3_without_a_xing_header_reports_no_damage() {
    let fixtures = Fixtures::from_env();
    let dir = temp();
    let path = dir.path().join("no-xing.mp3");
    let Some(input) = write_mp3(&fixtures.media.join("a.wav"), &path, false) else {
        eprintln!("ffmpeg がないため、この検査を飛ばします");
        return;
    };
    // An ID3v1 tag sits in the last 128 bytes, where a reader that guesses the
    // length from the file's size counts it as audio that never came.
    let mut bytes = fs::read(&input).expect("no-xing.mp3");
    bytes.extend_from_slice(b"TAG");
    bytes.resize(bytes.len() + 125, 0);
    fs::write(&input, &bytes).expect("write");

    let (seconds, damage) = read_all(&input);
    assert_eq!(
        damage, None,
        "Xing ヘッダのない無傷の MP3 が損傷と報告されました"
    );
    assert!(
        (119.9..120.1).contains(&seconds),
        "長さが変わりました: {seconds}"
    );
}

#[test]
#[ignore = "reads the test media"]
fn an_mp3_with_a_xing_header_cut_short_reports_damage() {
    let fixtures = Fixtures::from_env();
    let dir = temp();
    let path = dir.path().join("xing.mp3");
    let Some(input) = write_mp3(&fixtures.media.join("a.wav"), &path, true) else {
        eprintln!("ffmpeg がないため、この検査を飛ばします");
        return;
    };
    let mut bytes = fs::read(&input).expect("xing.mp3");
    assert!(bytes.len() > 3_000, "MP3 が短すぎます: {}", bytes.len());
    bytes.truncate(bytes.len() - 3_000);
    fs::write(&input, &bytes).expect("write");

    let (_, damage) = read_all(&input);
    assert!(
        damage.is_some(),
        "Xing ヘッダ付きで 3000 バイト切れた MP3 が報告されませんでした"
    );
}

#[test]
#[ignore = "loads the real models"]
fn an_input_named_like_the_work_file_is_never_touched() {
    let fixtures = Fixtures::from_env();
    let dir = temp();
    let input = dir.path().join("rec.txt.part");
    let output = dir.path().join("rec.txt");
    fs::copy(fixtures.media.join("a.wav"), &input).expect("copy");
    let before = fs::read(&input).expect("read");
    let refusal = fixtures
        .transcribe(&input, &output)
        .expect_err("作業ファイルと同名の入力が通りました");
    assert!(matches!(refusal, Refusal::PartExists { .. }), "{refusal}");
    assert_eq!(
        fs::read(&input).expect("read"),
        before,
        "入力が変わりました"
    );
    assert!(!output.exists());
}

#[test]
#[ignore = "loads the real models"]
fn a_long_output_path_transcribes_in_place() {
    let fixtures = Fixtures::from_env();
    let dir = temp();
    let mut nested = dir.path().to_path_buf();
    for _ in 0..12 {
        nested.push("0123456789abcdef0123456789abcdef");
    }
    fs::create_dir_all(&nested).expect("深いディレクトリを作れません");
    let output = nested.join("録音.txt");
    assert!(
        output.as_os_str().to_string_lossy().len() > 260,
        "出力先が 260 文字に届いていません: {}",
        output.display()
    );

    let summary = fixtures
        .transcribe(&fixtures.media.join("a.opus"), &output)
        .unwrap_or_else(|refusal| panic!("長い出力先が通りません: {refusal}"));
    assert!(summary.count > 0);
    assert!(output.is_file(), "出力先にファイルがありません");
    assert_no_part(&output);
    let text = fs::read_to_string(&output).expect("transcript");
    assert!(text.ends_with('\n'), "書き起こしが LF で終わっていません");
}

fn samples_of(path: &Path) -> Vec<f32> {
    let mut source = AudioSource::open(path).expect("audio");
    let mut all = Vec::new();
    while source.read(&mut all).expect("read") {}
    all
}

/// The shift that lines `other` up with `reference`, in samples: positive
/// when `other` starts late, negative when it starts early.
fn samples_late(reference: &[f32], other: &[f32]) -> i64 {
    let (from, to) = (16_000 * 10, 16_000 * 20);
    let score = |shift: i64| -> f64 {
        (from..to)
            .map(|index| {
                let moved = usize::try_from(index as i64 + shift).expect("inside");
                f64::from(reference[index]) * f64::from(other[moved])
            })
            .sum()
    };
    (-400_i64..=400)
        .max_by(|a, b| score(*a).total_cmp(&score(*b)))
        .expect("a shift")
}

#[test]
#[ignore = "reads the test media"]
fn compressed_audio_starts_where_the_file_starts() {
    let fixtures = Fixtures::from_env();
    let reference = samples_of(&fixtures.media.join("a.wav"));
    let mut misplaced = Vec::new();
    for name in [
        "a.flac", "a.m4a", "a.mkv", "a.mov", "a.mp3", "a.ogg", "a.opus", "a.webm", "a.wma",
    ] {
        let late = samples_late(&reference, &samples_of(&fixtures.media.join(name)));
        eprintln!("{name}: {late}");
        if late.abs() > 2 {
            misplaced.push(format!("{name} {late}"));
        }
    }
    assert!(
        misplaced.is_empty(),
        "ずれている形式があります: {misplaced:?}"
    );
}

fn write_mp4_opus(wav: &Path, output: &Path) -> Option<PathBuf> {
    Command::new("ffmpeg")
        .args(["-hide_banner", "-loglevel", "error", "-y", "-i"])
        .arg(wav)
        .args(["-c:a", "libopus", "-f", "mp4"])
        .arg(output)
        .status()
        .is_ok_and(|status| status.success())
        .then(|| output.to_path_buf())
}

#[test]
#[ignore = "reads the test media"]
fn opus_inside_mp4_starts_where_the_file_starts() {
    let fixtures = Fixtures::from_env();
    let dir = temp();
    let wav = fixtures.media.join("a.wav");
    let input = dir.path().join("a-opus.mp4");
    let Some(input) = write_mp4_opus(&wav, &input) else {
        eprintln!("ffmpeg がないため、Opus の MP4 を作れず、この検査を飛ばします");
        return;
    };
    let reference = samples_of(&wav);
    let samples = samples_of(&input);
    let late = samples_late(&reference, &samples);
    eprintln!(
        "a-opus.mp4: {late} サンプル、{} サンプル（原本 {}）",
        samples.len(),
        reference.len()
    );
    assert!(
        late.abs() <= 2,
        "Opus の MP4 が {late} サンプルずれています"
    );
    let missing = reference.len().abs_diff(samples.len());
    assert!(
        missing <= 1_600,
        "Opus の MP4 が原本より {missing} サンプル短い"
    );
}

fn write_delayed_mp4(wav: &Path, output: &Path) -> Option<PathBuf> {
    Command::new("ffmpeg")
        .args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-y",
            "-itsoffset",
            "2",
            "-i",
        ])
        .arg(wav)
        .args(["-c:a", "aac", "-f", "mp4"])
        .arg(output)
        .status()
        .is_ok_and(|status| status.success())
        .then(|| output.to_path_buf())
}

#[test]
#[ignore = "reads the test media"]
fn an_edit_list_that_starts_late_keeps_its_silence() {
    let fixtures = Fixtures::from_env();
    let dir = temp();
    let input = dir.path().join("delayed.mp4");
    let Some(input) = write_delayed_mp4(&fixtures.media.join("a.wav"), &input) else {
        eprintln!("ffmpeg がないため、遅れて始まる MP4 を作れず、この検査を飛ばします");
        return;
    };
    let samples = samples_of(&input);
    let reference = samples_of(&fixtures.media.join("a.wav"));
    let lead = |samples: &[f32]| {
        samples
            .iter()
            .position(|sample| sample.abs() > 0.01)
            .expect("音声がありません")
    };
    let delay = lead(&samples).saturating_sub(lead(&reference));
    assert!(
        (16_000 * 19 / 10..=16_000 * 2).contains(&delay),
        "2 秒遅れて始まる音声が {delay} サンプル分しか遅れていません"
    );
    let tail = samples.len().abs_diff(reference.len() + delay);
    assert!(tail <= 1_600, "末尾が {tail} サンプルずれています");
    // The progress bar runs to the length the output has, and the silence the
    // edit list plays is part of it.
    let stated = AudioSource::open(&input)
        .expect("audio")
        .duration()
        .expect("MP4 の長さが分かりません");
    let read = SamplePos::new(samples.len() as u64);
    let error = stated.seconds() - read.seconds();
    assert!(
        error.abs() < 0.1,
        "進捗の長さが {:.3} 秒で、読めた長さ {:.3} 秒と {error:.3} 秒違います",
        stated.seconds(),
        read.seconds()
    );
}

/// An AAC-in-MP4 of 1.92 s, which is 30 AAC frames at 16 kHz, so the decoder
/// hands out exactly the audio the file declares and no padding. A late one
/// starts half a second in, which an MP4 writes as an empty leading edit.
fn write_aac_mp4(dir: &TempDir, name: &str, late: bool) -> Option<PathBuf> {
    let path = dir.path().join(name);
    let mut command = Command::new("ffmpeg");
    command.args(["-hide_banner", "-loglevel", "error", "-y"]);
    if late {
        command.args(["-itsoffset", "0.5"]);
    }
    let made = command
        .args(["-f", "lavfi", "-i"])
        .arg("sine=frequency=440:sample_rate=16000:duration=1.92")
        .args(["-c:a", "aac", "-b:a", "96k", "-ar", "16000"])
        .arg(&path)
        .status()
        .is_ok_and(|status| status.success());
    made.then_some(path)
}

#[test]
#[ignore = "runs ffmpeg"]
fn the_progress_length_is_the_audio_the_mp4_source_yields() {
    // The file's own count includes its encoder priming, and the edit list
    // either skips that priming or plays silence in front of the audio. The
    // progress bar runs to the audio and the silence, which is what the source
    // reads, so the priming comes off the count exactly once.
    let dir = temp();
    for (name, late) in [("plain.m4a", false), ("late.m4a", true)] {
        let Some(path) = write_aac_mp4(&dir, name, late) else {
            eprintln!("ffmpeg がないため、AAC の MP4 を作れず、この検査を飛ばします");
            return;
        };
        let mut source = AudioSource::open(&path).expect("audio");
        let stated = source.duration().expect("MP4 の長さが分かりません");
        let mut chunk = Vec::new();
        let mut samples = 0_u64;
        loop {
            chunk.clear();
            if !source.read(&mut chunk).expect("read") {
                break;
            }
            samples += chunk.len() as u64;
        }
        assert_eq!(
            stated,
            SamplePos::new(samples),
            "{name} の進捗の長さが、読めた長さと違います"
        );
    }
}

fn write_short_audio_wmv(output: &Path) -> Option<PathBuf> {
    Command::new("ffmpeg")
        .args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-y",
            "-f",
            "lavfi",
            "-i",
            "color=c=black:s=64x64:d=5",
            "-f",
            "lavfi",
            "-i",
            "sine=d=2",
            "-c:v",
            "wmv2",
            "-c:a",
            "wmav2",
        ])
        .arg(output)
        .status()
        .is_ok_and(|status| status.success())
        .then(|| output.to_path_buf())
}

#[test]
#[ignore = "writes a WMV that only Media Foundation reads"]
fn audio_shorter_than_its_video_is_not_damage() {
    let dir = temp();
    let path = dir.path().join("short-audio.wmv");
    let Some(path) = write_short_audio_wmv(&path) else {
        eprintln!("ffmpeg がないため、映像より音声が短い WMV を作れず、この検査を飛ばします");
        return;
    };
    let (seconds, damage) = read_all(&path);
    assert!(seconds > 1.5, "音声が {seconds} 秒しか読めません");
    assert_eq!(damage, None, "映像より短い音声が損傷と報告されました");
}

#[test]
#[ignore = "reads the test media"]
fn a_media_foundation_file_cut_short_reports_damage() {
    let fixtures = Fixtures::from_env();
    let bytes = fs::read(fixtures.media.join("a.wma")).expect("a.wma");
    let dir = temp();
    let cut = dir.path().join("cut.wma");
    fs::write(&cut, &bytes[..bytes.len() * 3 / 5]).expect("write");
    let (seconds, damage) = read_all(&cut);
    assert!(seconds < 100.0, "切れた WMA が全部読めました: {seconds}");
    assert!(damage.is_some(), "末尾が切れた WMA が報告されません");
}

fn required_asset(name: &str) -> PathBuf {
    let value = std::env::var_os(name)
        .unwrap_or_else(|| panic!("B9 の実機検査には環境変数 {name} が必要です"));
    let path = PathBuf::from(value);
    assert!(
        path.is_file(),
        "{name} のファイルがありません: {}",
        path.display()
    );
    path
}

#[test]
#[ignore = "loads real models and runs the verified B9 switch2 regression fixture"]
fn b9_switch2_keywords_keep_four_speaker_rows_and_timed_spans() {
    let fixtures = Fixtures::from_env();
    let switch2 = required_asset("UMAYADO_SWITCH2");
    let diarization = required_asset("UMAYADO_DIARIZATION");
    let vocabulary = Vocabulary::decode("Wi-Fi").expect("Wi-Fi vocabulary");

    let engine = Engine::load_from(&fixtures.dll).expect("speech.dll");
    let threads = Engine::worker_threads();
    let asr = Model::load(&engine, &fixtures.asr, Task::Recognition, threads).expect("ASR");
    assert!(asr.takes_keywords(), "Haas-ja-v1.5 must take keywords");
    let vad = Model::load(&engine, &fixtures.vad, Task::Detection, threads).expect("VAD");
    assert!(!vad.takes_keywords(), "VAD must not take keywords");
    drop(vad);
    drop(asr);

    let dir = temp();
    let output = dir.path().join("switch2.txt");
    let journal_path = dir.path().join("switch2.rsm");
    let journal = JournalPlace::Kept(JobPath::try_from(journal_path).expect("journal path"));
    let models = Models {
        asr: ModelSource::from(&fixtures.asr),
        vad: ModelSource::from(&fixtures.vad),
        diarization: Some(ModelSource::from(&diarization)),
        vocabulary,
    };
    let control = app::JobControl::new();
    let mut heard_regions: Vec<(umayado::core::Span, Recognition)> = Vec::new();
    let mut turns: Vec<Turn> = Vec::new();
    let outcome = app::transcribe_streaming(
        &switch2,
        models,
        &output,
        &journal,
        &fixtures.dll,
        &control,
        &mut |event| match event {
            WorkerEvent::RegionHeard(region) => {
                heard_regions.push((region.span, region.heard));
            }
            WorkerEvent::TurnsSettled(settled) => turns.extend(settled.turns),
            _ => {}
        },
    )
    .unwrap_or_else(|refusal| panic!("switch2 transcription refused: {refusal}"));
    assert!(
        matches!(outcome, app::StreamOutcome::Finished(_)),
        "{outcome:?}"
    );

    let text = fs::read_to_string(&output).expect("switch2 transcript");
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(
        lines.len(),
        4,
        "switch2 must make four speaker rows: {text}"
    );
    assert!(lines[0].starts_with("[話者1] "), "{}", lines[0]);
    assert!(lines[1].starts_with("[話者2] "), "{}", lines[1]);
    assert!(lines[2].starts_with("[話者1] "), "{}", lines[2]);
    assert!(lines[3].starts_with("[話者2] "), "{}", lines[3]);
    assert_eq!(text.matches("Wi-Fi").count(), 2, "{text}");
    assert!(!text.contains("wi-fi"), "{text}");

    assert_eq!(heard_regions.len(), 1, "switch2 must be one VAD region");
    let (region_span, heard) = heard_regions.remove(0);
    let mut labels = Labels::new(&turns);
    let attributed = labels.attribute(region_span, &heard);
    assert_eq!(attributed.len(), 4, "{attributed:?}");
    let expected = [
        (0.0, SpeakerLabel::Single(1)),
        (6.16, SpeakerLabel::Single(2)),
        (10.80, SpeakerLabel::Single(1)),
        (16.72, SpeakerLabel::Single(2)),
    ];
    for (line, (start, speaker)) in attributed.iter().zip(expected) {
        let actual = line.span.start().seconds();
        assert!(
            (actual - start).abs() <= 0.05,
            "sentence start {actual:.3}s, expected {start:.2}s ({line:?})"
        );
        assert_eq!(line.speaker, speaker, "{line:?}");
        assert!(!line.text.trim().is_empty(), "{line:?}");
    }
    assert!(attributed[1].text.contains("Wi-Fi"), "{attributed:?}");
    assert!(attributed[3].text.contains("Wi-Fi"), "{attributed:?}");
    eprintln!(
        "B9 switch2: 4 rows, starts {:.2}/{:.2}/{:.2}/{:.2}s, Wi-Fi x{}",
        attributed[0].span.start().seconds(),
        attributed[1].span.start().seconds(),
        attributed[2].span.start().seconds(),
        attributed[3].span.start().seconds(),
        text.matches("Wi-Fi").count()
    );
    check_switch2_empty_vocabulary_matches_no_vocabulary_and_keeps_word_tokens(&fixtures, &switch2);
}

fn check_switch2_empty_vocabulary_matches_no_vocabulary_and_keeps_word_tokens(
    fixtures: &Fixtures,
    switch2: &Path,
) {
    let cli_dir = temp();
    let exe = stage_cli(fixtures, cli_dir.path());
    let run_cli = |cli_output: &Path, vocabulary_path: Option<&Path>| {
        let mut command = Command::new(&exe);
        command
            .arg(switch2)
            .arg("--model")
            .arg(&fixtures.asr)
            .arg("--vad")
            .arg(&fixtures.vad)
            .arg("-o")
            .arg(cli_output);
        if let Some(path) = vocabulary_path {
            command.arg("--vocabulary").arg(path);
        }
        let result = command.output().expect("command");
        assert!(
            result.status.success(),
            "CLI failed: {}",
            String::from_utf8_lossy(&result.stderr)
        );
    };
    let no_vocabulary = cli_dir.path().join("no-vocabulary.txt");
    let blank_vocabulary = cli_dir.path().join("blank-vocabulary.txt");
    let blank_file = cli_dir.path().join("blank.txt");
    fs::write(&blank_file, "\n\n").expect("blank vocabulary file");
    run_cli(&no_vocabulary, None);
    run_cli(&blank_vocabulary, Some(&blank_file));
    let without_list = fs::read(&no_vocabulary).expect("no vocabulary txt");
    let with_blank_list = fs::read(&blank_vocabulary).expect("blank vocabulary txt");
    assert!(!without_list.is_empty(), "empty transcript");
    assert_eq!(with_blank_list, without_list);
    let without_list_text = String::from_utf8(without_list).expect("utf-8 transcript");
    assert!(without_list_text.contains("wi-fi"), "{without_list_text}");
    assert!(!without_list_text.contains("Wi-Fi"), "{without_list_text}");

    let journal_path = cli_dir.path().join("tokens-empty.rsm");
    let journal = JournalPlace::Kept(JobPath::try_from(journal_path).expect("journal path"));
    let models = Models {
        asr: ModelSource::from(&fixtures.asr),
        vad: ModelSource::from(&fixtures.vad),
        diarization: None,
        vocabulary: Vocabulary::new(),
    };
    let mut heard = Vec::new();
    let outcome = app::transcribe_streaming(
        switch2,
        models,
        &cli_dir.path().join("tokens-empty.txt"),
        &journal,
        &fixtures.dll,
        &app::JobControl::new(),
        &mut |event| {
            if let WorkerEvent::RegionHeard(region) = event {
                heard.push(region.heard);
            }
        },
    )
    .unwrap_or_else(|refusal| panic!("transcription refused: {refusal}"));
    assert!(
        matches!(outcome, app::StreamOutcome::Finished(_)),
        "{outcome:?}"
    );
    assert!(!heard.is_empty(), "no heard regions");
    for region in &heard {
        assert!(
            !region.tokens().is_empty(),
            "empty vocabulary dropped word timings: {region:?}"
        );
    }
}

#[test]
#[ignore = "opt-in B9 release run: needs UMAYADO_LONG, UMAYADO_DIARIZATION, UMAYADO_B9_VOCAB and real models"]
fn b9_release_full_pipeline_with_speakers_and_vocabulary_meets_four_times_speed() {
    let fixtures = Fixtures::from_env();
    let long = required_asset("UMAYADO_LONG");
    let diarization = required_asset("UMAYADO_DIARIZATION");
    let vocab_path = required_asset("UMAYADO_B9_VOCAB");
    let vocab_text = fs::read_to_string(&vocab_path)
        .unwrap_or_else(|error| panic!("read vocabulary {}: {error}", vocab_path.display()));
    let vocabulary = Vocabulary::decode(&vocab_text)
        .unwrap_or_else(|error| panic!("parse vocabulary {}: {error}", vocab_path.display()));
    assert!(
        !vocabulary.is_empty(),
        "B9 release vocabulary must not be empty"
    );

    let dir = temp();
    let output = dir.path().join("b9-release.txt");
    let models = Models {
        asr: ModelSource::from(&fixtures.asr),
        vad: ModelSource::from(&fixtures.vad),
        diarization: Some(ModelSource::from(&diarization)),
        vocabulary,
    };
    let started = Instant::now();
    let summary = app::transcribe_with(&long, models, &output, &fixtures.dll, &mut |_, _| {})
        .unwrap_or_else(|refusal| panic!("B9 release transcription refused: {refusal}"));
    let elapsed = started.elapsed().as_secs_f64();
    let seconds = summary.length.seconds();
    assert!(summary.count > 0, "B9 release produced no lines");
    assert!(seconds > 0.0, "B9 release audio has no duration");
    let text = fs::read_to_string(&output).expect("B9 release transcript");
    assert!(
        text.lines().all(|line| line.starts_with("[話者")
            || line.starts_with("[重複: ")
            || line.starts_with("[不明] ")),
        "B9 release must label every line with a speaker"
    );
    let rtf = elapsed / seconds;
    eprintln!(
        "B9 release: {} lines, audio {seconds:.1}s, elapsed {elapsed:.1}s, RTF {rtf:.4}",
        summary.count
    );
    assert!(
        rtf <= 0.25,
        "B9 release RTF {rtf:.4} exceeds 0.25 ({elapsed:.1}s for {seconds:.1}s audio)"
    );
}

#[test]
#[ignore = "loads real models and runs the CLI twice on the B9 switch2 fixture"]
fn b9_switch2_cli_resume_keeps_vocabulary_and_speakers() {
    let fixtures = Fixtures::from_env();
    let switch2 = required_asset("UMAYADO_SWITCH2");
    let diarization = required_asset("UMAYADO_DIARIZATION");
    let dir = temp();
    let vocab_path = dir.path().join("vocab.txt");
    fs::write(&vocab_path, "Wi-Fi\n").expect("write vocabulary");
    let vocabulary = Vocabulary::decode("Wi-Fi").expect("vocabulary");
    let transcript = check_cli_recovery_with(
        &fixtures,
        &switch2,
        Some(&diarization),
        Some((&vocabulary, &vocab_path)),
        1_000,
    );
    assert_eq!(transcript.lines().count(), 4, "{transcript}");
    assert_eq!(transcript.matches("Wi-Fi").count(), 2, "{transcript}");
    assert!(transcript.lines().all(|line| line.starts_with("[話者")));
}
