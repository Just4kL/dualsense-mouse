//! A small deterministic stereo reverb for the SPU-inspired mode.
//!
//! Four parallel feedback comb lines are fed with the mono sum `(L + R) / 2`;
//! left wet = combs 0+1, right wet = combs 2+3, mixed with `wet`. This is an
//! original, simple "space" effect — **not** a model of the PlayStation SPU
//! reverb unit. With `wet = 0` the reverb is bypassed bit-exactly.

use crate::error::{AudioError, Result};

/// Largest allowed wet mix.
pub const MAX_REVERB_WET: f32 = 1.0;
/// Largest allowed comb feedback (kept below 1.0 for guaranteed decay).
pub const MAX_REVERB_FEEDBACK: f32 = 0.95;

/// Reverb mix settings.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SpuReverbOptions {
    /// Wet mix in `0.0..=1.0`; `0.0` disables the reverb (default).
    pub wet: f32,
    /// Comb feedback in `0.0..=0.95` (default `0.80`).
    pub feedback: f32,
}

impl Default for SpuReverbOptions {
    fn default() -> Self {
        Self {
            wet: 0.0,
            feedback: 0.80,
        }
    }
}

impl SpuReverbOptions {
    /// Creates validated reverb settings.
    pub fn new(wet: f32, feedback: f32) -> Result<Self> {
        let options = Self { wet, feedback };
        options.validate()?;
        Ok(options)
    }

    /// Validates wet/feedback ranges and finiteness.
    pub fn validate(&self) -> Result<()> {
        if !self.wet.is_finite() || !(0.0..=MAX_REVERB_WET).contains(&self.wet) {
            return Err(AudioError::InvalidArgument(format!(
                "reverb wet must be in 0.0..={MAX_REVERB_WET}, got {}",
                self.wet
            )));
        }
        if !self.feedback.is_finite() || !(0.0..=MAX_REVERB_FEEDBACK).contains(&self.feedback) {
            return Err(AudioError::InvalidArgument(format!(
                "reverb feedback must be in 0.0..={MAX_REVERB_FEEDBACK}, got {}",
                self.feedback
            )));
        }
        Ok(())
    }
}

/// Comb delay lengths in seconds (incommensurate, scaled to the output rate).
const COMB_DELAY_SECONDS: [f32; 4] = [0.0297, 0.0371, 0.0411, 0.0437];

pub(crate) struct SpuReverb {
    lines: [Vec<f32>; 4],
    positions: [usize; 4],
    feedback: f32,
    wet: f32,
}

impl SpuReverb {
    pub(crate) fn new(sample_rate: u32, options: SpuReverbOptions) -> Self {
        let rate = sample_rate.max(1) as f32;
        let lines = std::array::from_fn(|index| {
            let length = ((COMB_DELAY_SECONDS[index] * rate).round() as usize).max(1);
            vec![0.0_f32; length]
        });
        Self {
            lines,
            positions: [0; 4],
            feedback: options.feedback.clamp(0.0, MAX_REVERB_FEEDBACK),
            wet: options.wet.clamp(0.0, MAX_REVERB_WET),
        }
    }

    /// Processes one stereo frame; returns the mixed `(left, right)`.
    pub(crate) fn process(&mut self, left: f32, right: f32) -> (f32, f32) {
        if self.wet <= 0.0 {
            return (left, right);
        }
        let input = (left + right) * 0.5;
        let mut tapped = [0.0_f32; 4];
        for index in 0..4 {
            let position = self.positions[index];
            let buffer = &mut self.lines[index];
            let delayed = buffer[position];
            tapped[index] = delayed;
            buffer[position] = input + delayed * self.feedback;
            let next = position + 1;
            self.positions[index] = if next >= buffer.len() { 0 } else { next };
        }
        let wet_left = (tapped[0] + tapped[1]) * 0.5 * self.wet;
        let wet_right = (tapped[2] + tapped[3]) * 0.5 * self.wet;
        (left + wet_left, right + wet_right)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn options_validation_and_defaults() {
        let defaults = SpuReverbOptions::default();
        assert_eq!(defaults.wet, 0.0);
        assert!(defaults.validate().is_ok());
        assert!(SpuReverbOptions::new(0.5, 0.7).is_ok());
        assert!(SpuReverbOptions::new(0.0, 0.0).is_ok());
        assert!(SpuReverbOptions::new(1.0, 0.95).is_ok());
        for (wet, feedback) in [
            (-0.01_f32, 0.5_f32),
            (1.01, 0.5),
            (f32::NAN, 0.5),
            (0.5, -0.01),
            (0.5, 0.96),
            (0.5, f32::INFINITY),
        ] {
            assert!(
                matches!(
                    SpuReverbOptions::new(wet, feedback),
                    Err(AudioError::InvalidArgument(_))
                ),
                "expected rejection for wet={wet}, feedback={feedback}"
            );
        }
    }

    #[test]
    fn zero_wet_is_bit_exact_bypass() {
        let mut reverb = SpuReverb::new(48_000, SpuReverbOptions::default());
        for index in 0..1000 {
            let left = (index as f32 * 0.001).sin();
            let right = (index as f32 * 0.002).cos();
            let (out_left, out_right) = reverb.process(left, right);
            assert_eq!(out_left.to_bits(), left.to_bits());
            assert_eq!(out_right.to_bits(), right.to_bits());
        }
    }

    #[test]
    fn impulse_creates_decaying_finite_stereo_tail() {
        let mut reverb = SpuReverb::new(8_000, SpuReverbOptions::new(0.6, 0.7).unwrap());
        let frames = 8_000; // 1 s at 8 kHz
        let mut out_left = Vec::with_capacity(frames);
        let mut out_right = Vec::with_capacity(frames);
        for frame in 0..frames {
            let input = if frame == 0 { 1.0 } else { 0.0 };
            let (left, right) = reverb.process(input, input);
            out_left.push(left);
            out_right.push(right);
        }
        // Dry impulse passes through at frame 0.
        assert_eq!(out_left[0], 1.0);
        assert_eq!(out_right[0], 1.0);
        // The first echo arrives only after the shortest comb delay (~30 ms).
        let first_delay = (0.0297_f32 * 8000.0).round() as usize;
        for &sample in &out_left[1..first_delay.min(frames)] {
            assert_eq!(sample, 0.0);
        }
        let tail_energy = |samples: &[f32], from: usize, to: usize| -> f64 {
            samples[from..to].iter().map(|&v| (v as f64) * (v as f64)).sum()
        };
        let early = tail_energy(&out_left, 200, 2000) + tail_energy(&out_right, 200, 2000);
        let late = tail_energy(&out_left, 6000, 8000) + tail_energy(&out_right, 6000, 8000);
        assert!(early > 1e-4, "reverb should add audible wet energy");
        assert!(late < early, "reverb tail should decay over time");
        assert!(out_left.iter().chain(&out_right).all(|v| v.is_finite()));
        assert!(out_left.iter().chain(&out_right).all(|v| v.abs() < 10.0));
    }

    #[test]
    fn reverb_is_deterministic() {
        let run = || {
            let mut reverb = SpuReverb::new(44_100, SpuReverbOptions::new(0.35, 0.8).unwrap());
            let mut out = Vec::new();
            for frame in 0..2000 {
                let input = if frame % 500 == 0 { 0.8 } else { 0.0 };
                out.push(reverb.process(input, -input));
            }
            out
        };
        assert_eq!(run(), run());
    }
}
