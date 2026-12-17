#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    reason = "an integration test fails loudly, naming what refused"
)]

use std::fs;
use std::path::Path;
use std::process::Command;

use tempfile::TempDir;

fn umayado(models: &Path, args: &[&str]) -> (Option<i32>, String, String) {
    let run = Command::new(env!("CARGO_BIN_EXE_umayado"))
        .env("UMAYADO_MODELS", models)
        .args(args)
        .output()
        .expect("umayado");
    let text = |bytes| String::from_utf8(bytes).expect("UTF-8");
    (run.status.code(), text(run.stdout), text(run.stderr))
}

fn temp() -> TempDir {
    tempfile::tempdir().expect("一時ディレクトリを作れません")
}

fn wav(path: &Path) {
    let mut bytes = b"RIFF\x24\x7d\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0".to_vec();
    bytes.extend(16_000_u32.to_le_bytes());
    bytes.extend(32_000_u32.to_le_bytes());
    bytes.extend(b"\x02\0\x10\0data\0\x7d\0\0");
    bytes.resize(44 + 32_000, 0);
    fs::write(path, bytes).expect("WAV を書けません");
}

fn gguf(name: &str, version: &str, file_type: u32, task: &str, weights: u8) -> Vec<u8> {
    fn text(out: &mut Vec<u8>, value: &str) {
        out.extend((value.len() as u64).to_le_bytes());
        out.extend(value.as_bytes());
    }
    let mut out = b"GGUF\x03\0\0\0".to_vec();
    out.extend(1_u64.to_le_bytes());
    out.extend(6_u64.to_le_bytes());
    for (key, value) in [
        ("general.organization", "org"),
        ("general.name", name),
        ("general.version", version),
        ("speech.task", task),
    ] {
        text(&mut out, key);
        out.extend(8_u32.to_le_bytes());
        text(&mut out, value);
    }
    text(&mut out, "general.file_type");
    out.extend(4_u32.to_le_bytes());
    out.extend(file_type.to_le_bytes());
    text(&mut out, "general.alignment");
    out.extend(4_u32.to_le_bytes());
    out.extend(32_u32.to_le_bytes());
    text(&mut out, "");
    out.extend(1_u32.to_le_bytes());
    out.extend(1_u64.to_le_bytes());
    out.extend(0_u32.to_le_bytes());
    out.extend(0_u64.to_le_bytes());
    out.resize(out.len().next_multiple_of(32), 0);
    out.extend([weights; 64]);
    out
}

#[test]
fn first_launch_lists_an_empty_default_folder_without_creating_it() {
    let dir = temp();
    let exe = dir
        .path()
        .join(format!("umayado{}", std::env::consts::EXE_SUFFIX));
    fs::copy(env!("CARGO_BIN_EXE_umayado"), &exe).unwrap();
    let output = Command::new(exe)
        .env_remove("UMAYADO_MODELS")
        .args(["--list-models", "--with-sha256"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(String::from_utf8_lossy(&output.stdout).contains("使えるモデルはありません"));
    assert!(!dir.path().join("models").exists());
}

#[test]
fn the_list_names_the_folder_and_what_is_wrong_in_it() {
    let models = temp();
    let (code, stdout, _) = umayado(models.path(), &["--list-models"]);
    assert_eq!(code, Some(0));
    assert!(stdout.contains("使えるモデルはありません"), "{stdout}");

    fs::write(models.path().join("broken.gguf"), b"GGUF").unwrap();
    let (code, stdout, _) = umayado(models.path(), &["--list-models"]);
    assert_eq!(code, Some(0));
    assert!(stdout.contains("broken.gguf"), "{stdout}");
    assert!(stdout.contains("途中で切れています"), "{stdout}");

    let none = models.path().join("none");
    let (code, _, stderr) = umayado(
        models.path(),
        &["--list-models", "--models", none.to_str().unwrap()],
    );
    assert_eq!(code, Some(2), "{stderr}");
    assert!(stderr.contains("フォルダーを読めません"), "{stderr}");
}

#[test]
fn an_unknown_id_is_refused_after_the_input_and_the_output() {
    let models = temp();
    let dir = temp();
    let input = dir.path().join("a.wav");
    let output = dir.path().join("a.txt");
    let args = [input.to_str().unwrap(), "--model-id", "x", "--vad-id", "y"];

    fs::write(&output, b"kept").unwrap();
    let (code, _, stderr) = umayado(models.path(), &args);
    assert_eq!(code, Some(2));
    assert!(stderr.contains("出力先が既に存在します"), "{stderr}");
    fs::remove_file(&output).unwrap();

    let (code, _, stderr) = umayado(models.path(), &args);
    assert_eq!(code, Some(2));
    assert!(stderr.contains("入力ファイルが見つかりません"), "{stderr}");

    wav(&input);
    let (code, _, stderr) = umayado(models.path(), &args);
    assert_eq!(code, Some(2));
    assert!(stderr.contains("モデル x が見つかりません"), "{stderr}");
    assert!(!output.exists());
    assert!(!dir.path().join("a.txt.rsm").exists());
}

#[test]
fn help_states_that_windows_refuses_writes_to_a_held_model() {
    let output = Command::new(env!("CARGO_BIN_EXE_umayado"))
        .args(["--help"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("Windows"), "{stdout}");
    assert!(stdout.contains("書き込み"), "{stdout}");
    assert!(stdout.contains("移動"), "{stdout}");
}

#[test]
fn a_short_id_offers_hash_only_where_needed_and_every_choice_selects_again() {
    let models = temp();
    fs::write(
        models.path().join("v1.gguf"),
        gguf("asr", "v1", 7, "recognition", 1),
    )
    .unwrap();
    let mut other = gguf("asr", "v1", 7, "recognition", 1);
    other.push(b'x');
    fs::write(models.path().join("other.gguf"), other).unwrap();
    fs::write(
        models.path().join("v2.gguf"),
        gguf("asr", "v2", 7, "recognition", 2),
    )
    .unwrap();
    let vad = models.path().join("vad.gguf");
    fs::write(&vad, gguf("vad", "v1", 0, "detection", 1)).unwrap();
    let dir = temp();
    let input = dir.path().join("a.wav");
    wav(&input);
    let output = dir.path().join("a.txt");
    let (input, vad, models_path, output) = (
        input.to_str().unwrap(),
        vad.to_str().unwrap(),
        models.path().to_str().unwrap(),
        output.to_str().unwrap(),
    );
    let run = |id: &str| {
        umayado(
            models.path(),
            &[
                input,
                "--model-id",
                id,
                "--vad",
                vad,
                "--models",
                models_path,
                "-o",
                output,
            ],
        )
    };

    let (code, _, stderr) = run("org/asr");
    assert_eq!(code, Some(2), "{stderr}");
    let choices: Vec<&str> = stderr
        .lines()
        .filter_map(|line| {
            let rest = line.strip_prefix("  ")?;
            rest.split_once('（').map(|(selector, _)| selector)
        })
        .collect();
    assert_eq!(choices.len(), 3, "{stderr}");
    assert_eq!(
        choices.iter().filter(|choice| choice.contains('#')).count(),
        2,
        "{stderr}"
    );
    assert!(choices.contains(&"org/asr@v2:Q8_0"), "{stderr}");

    for choice in choices {
        let (code, _, stderr) = run(choice);
        assert_eq!(code, Some(1), "{choice}: {stderr}");
        assert!(!stderr.contains("複数あります"), "{choice}: {stderr}");
        assert!(!stderr.contains("使えません"), "{choice}: {stderr}");
    }
}

#[cfg(windows)]
#[test]
fn hash_listing_keeps_other_models_and_reports_a_locked_file_as_unusable() {
    let models = temp();
    let asr = models.path().join("asr.gguf");
    fs::write(&asr, gguf("asr", "v1", 7, "recognition", 1)).unwrap();
    let locked = models.path().join("a.gguf");
    fs::write(&locked, gguf("vad", "v1", 0, "detection", 1)).unwrap();
    let other = models.path().join("b.gguf");
    fs::write(&other, gguf("vad", "v1", 0, "detection", 1)).unwrap();
    let _held = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&locked)
        .unwrap();

    let (code, stdout, stderr) = umayado(models.path(), &["--list-models", "--with-sha256"]);
    assert_eq!(code, Some(0), "{stderr}");
    assert!(stdout.contains("org/asr@v1:Q8_0#"), "{stdout}");
    assert!(stdout.contains("org/vad@v1:F32#"), "{stdout}");
    assert!(stdout.contains(other.to_str().unwrap()), "{stdout}");
    assert!(stdout.contains("使えないファイル"), "{stdout}");
    assert!(stdout.contains(locked.to_str().unwrap()), "{stdout}");
    assert!(stdout.contains("os error 32"), "{stdout}");
    assert!(!stderr.contains("エラー"), "{stderr}");
}

#[test]
fn a_diarization_model_is_listed_and_chosen_for_that_task_only() {
    let models = temp();
    for (name, task) in [
        ("asr", "recognition"),
        ("vad", "detection"),
        ("who", "diarization"),
    ] {
        fs::write(
            models.path().join(format!("{name}.gguf")),
            gguf(name, "v1", 7, task, 1),
        )
        .unwrap();
    }
    let (code, stdout, _) = umayado(models.path(), &["--list-models"]);
    assert_eq!(code, Some(0));
    let (_, speakers) = stdout.split_once("話者分離（--diarize-id）").unwrap();
    assert!(speakers.contains("org/who@v1:Q8_0"), "{stdout}");
    assert!(!speakers.contains("org/vad@v1:Q8_0"), "{stdout}");
    assert!(!stdout.contains("使わないモデル"), "{stdout}");

    let dir = temp();
    let input = dir.path().join("a.wav");
    wav(&input);
    let who = models.path().join("who.gguf");
    let run = |speakers: &[&str]| {
        let input = input.to_str().unwrap();
        let args = [&[input, "--model-id", "asr", "--vad-id", "vad"], speakers].concat();
        let (code, _, stderr) = umayado(models.path(), &args);
        (code, stderr)
    };
    let (code, stderr) = run(&["--diarize-id", "vad"]);
    assert_eq!(code, Some(2), "{stderr}");
    assert!(stderr.contains("話者分離モデルが必要ですが"), "{stderr}");
    let (code, stderr) = run(&["--diarize-id", "nobody"]);
    assert_eq!(code, Some(2), "{stderr}");
    assert!(
        stderr.contains("モデル nobody が見つかりません"),
        "{stderr}"
    );

    // Past the choice of models, only speech.dll is missing here.
    for speakers in [
        ["--diarize-id", "who"],
        ["--diarize", who.to_str().unwrap()],
    ] {
        let (code, stderr) = run(&speakers);
        assert_eq!(code, Some(1), "{stderr}");
        assert!(stderr.contains("speech.dll"), "{stderr}");
    }
}

#[test]
fn a_model_is_named_by_one_flag() {
    let models = temp();
    for (args, expected) in [
        (&["a.wav", "--vad", "v"][..], "--model か --model-id"),
        (&["a.wav", "--model-id", "x"], "--vad か --vad-id"),
        (
            &["a.wav", "--model", "m", "--model-id", "x", "--vad", "v"],
            "同時に指定できません",
        ),
        (
            &["a.wav", "--model-id", "x#12", "--vad", "v"],
            "--model-id の値が不正です",
        ),
        (
            &[
                "a.wav",
                "--model",
                "m",
                "--vad",
                "v",
                "--diarize",
                "d",
                "--diarize-id",
                "x",
            ],
            "--diarize と --diarize-id は同時に指定できません",
        ),
        (
            &["a.wav", "--model", "m", "--vad", "v", "--diarize-id", "x#1"],
            "--diarize-id の値が不正です",
        ),
        (
            &["--list-models", "--diarize", "d"],
            "--list-models と文字起こしの指定は併用できません",
        ),
    ] {
        let (code, _, stderr) = umayado(models.path(), args);
        assert_eq!(code, Some(2), "{stderr}");
        assert!(stderr.contains(expected), "{stderr}");
    }
}
