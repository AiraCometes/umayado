//! Audio that cannot be transcribed is refused before the engine and the
//! models load, so a user waits for nothing. These runs point at a DLL and
//! models that do not exist: reaching them would refuse with an engine error.

#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::panic,
    reason = "an integration test fails loudly, naming what refused"
)]

use std::fs;
use std::path::Path;

use umayado::app;
use umayado::refuse::Refusal;

fn transcribe(input: &Path, output: &Path) -> Refusal {
    let nowhere = input.with_file_name("no-such-model.gguf");
    app::transcribe(
        input,
        &nowhere,
        &nowhere,
        output,
        &input.with_file_name("no-such-speech.dll"),
        &mut |_, _| {},
    )
    .expect_err("通らないはずの入力が通りました")
}

fn empty_wav(path: &Path) {
    let mut bytes = Vec::new();
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&36_u32.to_le_bytes());
    bytes.extend_from_slice(b"WAVEfmt ");
    bytes.extend_from_slice(&16_u32.to_le_bytes());
    bytes.extend_from_slice(&1_u16.to_le_bytes());
    bytes.extend_from_slice(&1_u16.to_le_bytes());
    bytes.extend_from_slice(&16_000_u32.to_le_bytes());
    bytes.extend_from_slice(&32_000_u32.to_le_bytes());
    bytes.extend_from_slice(&2_u16.to_le_bytes());
    bytes.extend_from_slice(&16_u16.to_le_bytes());
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&0_u32.to_le_bytes());
    fs::write(path, bytes).expect("WAV を書けません");
}

#[test]
fn an_empty_file_is_refused_before_the_models_load() {
    let dir = tempfile::tempdir().expect("一時ディレクトリを作れません");
    let input = dir.path().join("empty.wav");
    empty_wav(&input);
    let refusal = transcribe(&input, &dir.path().join("empty.txt"));
    assert!(matches!(refusal, Refusal::EmptyAudio { .. }), "{refusal}");
    assert_eq!(refusal.exit_code(), 2);
}

#[test]
fn an_unreadable_file_is_refused_before_the_models_load() {
    let dir = tempfile::tempdir().expect("一時ディレクトリを作れません");
    let input = dir.path().join("junk.wav");
    fs::write(&input, b"this is not audio at all, only text").expect("write");
    let refusal = transcribe(&input, &dir.path().join("junk.txt"));
    assert!(matches!(refusal, Refusal::Unreadable { .. }), "{refusal}");
    assert_eq!(refusal.exit_code(), 2);
}

#[test]
fn a_missing_file_is_refused_before_the_models_load() {
    let dir = tempfile::tempdir().expect("一時ディレクトリを作れません");
    let refusal = transcribe(
        &dir.path().join("no-such-recording.wav"),
        &dir.path().join("missing.txt"),
    );
    assert!(matches!(refusal, Refusal::InputMissing { .. }), "{refusal}");
    assert!(!dir.path().join("missing.txt").exists());
}
