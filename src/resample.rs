//! The one place audio changes rate: the file's own rate in, 16 kHz out.
//!
//! The resampler only ever sees full fixed blocks taken from a pending buffer,
//! so its output is the same however the decoder cut its packets. Its delay is
//! dropped at the start and its tail is flushed at the end, then cut to the
//! file's length at 16 kHz, so a sample at 16 kHz index `n` is the audio the
//! file plays at `n / 16000` seconds.

use rubato::audioadapter_buffers::direct::InterleavedSlice;
use rubato::{Fft, FixedSync, Indexing, Resampler};

use crate::core::RATE;

/// Input frames the resampler takes per block.
const BLOCK: usize = 1024;

/// Mono audio at a file's rate, turned into mono audio at [`RATE`].
pub(crate) struct To16k {
    stage: Stage,
    rate: u32,
    taken: u64,
    given: u64,
}

enum Stage {
    /// The file is already at 16 kHz, so its samples pass untouched.
    Pass,
    Fft(Box<FftStage>),
}

struct FftStage {
    resampler: Fft<f32>,
    pending: Vec<f32>,
    block: Vec<f32>,
    out: Vec<f32>,
    /// Output frames still to drop before the first one that lines up with
    /// the input's first frame.
    delay_left: usize,
}

impl To16k {
    /// A stage for mono audio at `rate`.
    ///
    /// # Errors
    ///
    /// Returns the resampler's reason when it cannot convert from `rate`.
    pub(crate) fn new(rate: u32) -> Result<Self, String> {
        let stage = if rate == RATE {
            Stage::Pass
        } else {
            let resampler =
                Fft::<f32>::new(rate as usize, RATE as usize, BLOCK, 1, FixedSync::Input)
                    .map_err(|error| format!("{rate} Hz から 16 kHz に変換できません: {error}"))?;
            let delay_left = resampler.output_delay();
            let out = vec![0.0; resampler.output_frames_max()];
            Stage::Fft(Box::new(FftStage {
                resampler,
                pending: Vec::new(),
                block: Vec::new(),
                out,
                delay_left,
            }))
        };
        Ok(Self {
            stage,
            rate,
            taken: 0,
            given: 0,
        })
    }

    /// Takes the next frames at the file's rate and appends what is ready at
    /// 16 kHz to `out`.
    ///
    /// # Errors
    ///
    /// Returns the resampler's reason when it refuses a block.
    pub(crate) fn push(&mut self, native: &[f32], out: &mut Vec<f32>) -> Result<(), String> {
        self.taken += native.len() as u64;
        let before = out.len();
        match &mut self.stage {
            Stage::Pass => out.extend_from_slice(native),
            Stage::Fft(stage) => {
                stage.pending.extend_from_slice(native);
                let mut start = 0;
                loop {
                    let need = stage.resampler.input_frames_next();
                    if stage.pending.len() - start < need {
                        break;
                    }
                    stage.block.clear();
                    stage
                        .block
                        .extend_from_slice(&stage.pending[start..start + need]);
                    start += need;
                    stage.process(None, out, u64::MAX)?;
                }
                stage.pending.drain(..start);
            }
        }
        self.given += (out.len() - before) as u64;
        Ok(())
    }

    /// Ends the input: flushes what the resampler still holds and appends
    /// the 16 kHz samples that make the output exactly as long as the input.
    ///
    /// # Errors
    ///
    /// Returns the resampler's reason when it refuses a block.
    pub(crate) fn finish(&mut self, out: &mut Vec<f32>) -> Result<(), String> {
        let target = length_at_16k(self.taken, self.rate);
        let Stage::Fft(stage) = &mut self.stage else {
            return Ok(());
        };
        let mut partial = Some(stage.pending.len());
        stage.block.clear();
        stage.block.append(&mut stage.pending);
        while self.given < target {
            let need = stage.resampler.input_frames_next();
            stage.block.resize(need, 0.0);
            let before = out.len();
            stage.process(Some(partial.unwrap_or(0)), out, target - self.given)?;
            self.given += (out.len() - before) as u64;
            stage.block.clear();
            partial = None;
        }
        Ok(())
    }
}

impl FftStage {
    /// Runs one block, whose first `partial` frames are real when given, and
    /// appends at most `room` of its output after the delay.
    fn process(
        &mut self,
        partial: Option<usize>,
        out: &mut Vec<f32>,
        room: u64,
    ) -> Result<(), String> {
        let frames = self.block.len();
        let input = InterleavedSlice::new(&self.block[..], 1, frames)
            .map_err(|error| format!("{error}"))?;
        let capacity = self.out.len();
        let mut output = InterleavedSlice::new_mut(&mut self.out[..], 1, capacity)
            .map_err(|error| format!("{error}"))?;
        let mut indexing = Indexing::new();
        indexing.partial_len = partial;
        let (_, produced) = self
            .resampler
            .process_into_buffer(&input, &mut output, Some(&indexing))
            .map_err(|error| format!("{error}"))?;
        let skip = self.delay_left.min(produced);
        self.delay_left -= skip;
        let ready = &self.out[skip..produced];
        let keep = ready.len().min(usize::try_from(room).unwrap_or(usize::MAX));
        out.extend_from_slice(&ready[..keep]);
        Ok(())
    }
}

/// How many 16 kHz samples `frames` frames at `rate` last, to the nearest.
pub(crate) fn length_at_16k(frames: u64, rate: u32) -> u64 {
    let rate = u128::from(rate.max(1));
    let samples = (u128::from(frames) * u128::from(RATE) + rate / 2) / rate;
    u64::try_from(samples).unwrap_or(u64::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;
    use proptest::test_runner::Config;

    fn config() -> Config {
        Config {
            cases: if cfg!(miri) { 2 } else { 24 },
            failure_persistence: None,
            ..Config::default()
        }
    }

    fn convert(rate: u32, input: &[f32], piece: usize) -> Vec<f32> {
        let mut stage = To16k::new(rate).unwrap_or_else(|_| unreachable!());
        let mut out = Vec::new();
        for chunk in input.chunks(piece.max(1)) {
            stage
                .push(chunk, &mut out)
                .unwrap_or_else(|_| unreachable!());
        }
        stage.finish(&mut out).unwrap_or_else(|_| unreachable!());
        out
    }

    fn tone(rate: u32, frames: usize) -> Vec<f32> {
        (0..frames)
            .map(|index| (index as f32 * 440.0 * std::f32::consts::TAU / rate as f32).sin() * 0.5)
            .collect()
    }

    fn rates() -> impl Strategy<Value = u32> {
        prop::sample::select(vec![8_000_u32, 11_025, 22_050, 32_000, 44_100, 48_000])
    }

    #[test]
    fn sixteen_khz_passes_untouched() {
        let input = tone(RATE, 5_000);
        assert_eq!(convert(RATE, &input, 333), input);
    }

    #[test]
    fn a_length_rounds_to_the_nearest_sample() {
        assert_eq!(length_at_16k(48_000, 48_000), 16_000);
        assert_eq!(length_at_16k(1, 48_000), 0);
        assert_eq!(length_at_16k(2, 48_000), 1);
        assert_eq!(length_at_16k(44_100, 44_100), 16_000);
        assert_eq!(length_at_16k(1, 8_000), 2);
    }

    #[test]
    #[cfg_attr(miri, ignore = "an FFT per block is too slow under Miri")]
    fn a_click_stays_where_the_file_has_it() {
        // One impulse at one second in a 48 kHz file lands at 16 000 at
        // 16 kHz, so the resampler's delay is gone and nothing is late.
        let mut input = vec![0.0_f32; 96_000];
        input[48_000] = 1.0;
        let out = convert(48_000, &input, 1_152);
        let peak = out
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.abs().total_cmp(&b.1.abs()))
            .map(|(index, _)| index);
        assert_eq!(peak, Some(16_000));
    }

    proptest! {
        #![proptest_config(config())]

        #[test]
        #[cfg_attr(miri, ignore = "an FFT per block is too slow under Miri")]
        fn the_output_keeps_the_file_length(
            rate in rates(),
            frames in 0_usize..6_000,
            piece in 1_usize..5_000,
        ) {
            let out = convert(rate, &tone(rate, frames), piece);
            prop_assert_eq!(out.len() as u64, length_at_16k(frames as u64, rate));
        }

        #[test]
        #[cfg_attr(miri, ignore = "an FFT per block is too slow under Miri")]
        fn the_output_does_not_depend_on_how_packets_were_cut(
            rate in rates(),
            frames in 0_usize..6_000,
            first in 1_usize..5_000,
            second in 1_usize..5_000,
        ) {
            let input = tone(rate, frames);
            let a: Vec<u32> = convert(rate, &input, first).iter().map(|s| s.to_bits()).collect();
            let b: Vec<u32> = convert(rate, &input, second).iter().map(|s| s.to_bits()).collect();
            prop_assert_eq!(a, b);
        }
    }
}
