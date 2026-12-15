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
    ] {
        let (code, _, stderr) = umayado(models.path(), args);
        assert_eq!(code, Some(2), "{stderr}");
        assert!(stderr.contains(expected), "{stderr}");
    }
}
