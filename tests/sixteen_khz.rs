//! Every input rate reaches the pipeline as 16 kHz on the file's own clock.

#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::panic,
    reason = "an integration test fails loudly, naming what refused"
)]

use std::fs;
use std::path::Path;

use umayado::decode::AudioSource;

/// A mono 16-bit WAV of a 440 Hz tone, `frames` long at `rate`.
fn write_wav(path: &Path, frames: u32, rate: u32) -> Vec<i16> {
    let samples: Vec<i16> = (0..frames)
        .map(|index| {
            let phase = f64::from(index) * 440.0 * std::f64::consts::TAU / f64::from(rate);
            (phase.sin() * 12_000.0) as i16
        })
        .collect();
    let data_bytes = frames * 2;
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
    for sample in &samples {
        bytes.extend_from_slice(&sample.to_le_bytes());
    }
    fs::write(path, bytes).expect("WAV を書けません");
    samples
}

fn read_all(path: &Path) -> Vec<f32> {
    let mut source = AudioSource::open(path).expect("audio");
    let mut all = Vec::new();
    while source.read(&mut all).expect("read") {}
    assert_eq!(source.damage(), None);
    all
}

#[test]
fn every_rate_becomes_16_khz_of_the_same_length() {
    let dir = tempfile::tempdir().expect("一時ディレクトリを作れません");
    for rate in [8_000_u32, 11_025, 22_050, 32_000, 44_100, 48_000] {
        let frames = rate * 3 + 7;
        let path = dir.path().join(format!("{rate}.wav"));
        write_wav(&path, frames, rate);
        let samples = read_all(&path);
        let expected = (u64::from(frames) * 16_000 + u64::from(rate) / 2) / u64::from(rate);
        assert_eq!(samples.len() as u64, expected, "{rate} Hz");
        // The tone survives: its level at 16 kHz is the level the file has.
        let middle = &samples[8_000..40_000];
        let peak = middle
            .iter()
            .fold(0.0_f32, |peak, sample| peak.max(sample.abs()));
        assert!((0.33..0.40).contains(&peak), "{rate} Hz: {peak}");
    }
}

#[test]
fn a_16_khz_file_passes_untouched() {
    let dir = tempfile::tempdir().expect("一時ディレクトリを作れません");
    let path = dir.path().join("16k.wav");
    let written = write_wav(&path, 16_000 * 2 + 3, 16_000);
    let samples = read_all(&path);
    let expected: Vec<f32> = written
        .iter()
        .map(|sample| f32::from(*sample) / 32_768.0)
        .collect();
    assert_eq!(samples, expected);
}
