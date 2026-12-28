//! Small deterministic stereo reverb for the MIDI renderer (alpha.2, SD-03).
//!
//! Four damped comb filters and two all-pass diffusers per channel, fed by the
//! per-voice send signal. It is an original, compact Schroeder-style network
//! (not the PS1 SPU reverb, not a convolution or external algorithm). With
//! [`ReverbOptions::mix`] = 0 the reverb is bypassed exactly.

use crate::error::{AudioError, Result};

/// Reverb return settings for [`crate::RenderOptions`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ReverbOptions {
    /// Global wet return level `0.0..=1.0` (default `0.0`: bypass).
    pub mix: f32,
    /// Comb feedback `0.0..=0.95` (default `0.72`; larger = longer tail).
    pub decay: f32,
    /// High-frequency damping in the feedback path `0.0..=1.0` (default `0.35`).
    pub damping: f32,
}

impl Default for ReverbOptions {
    fn default() -> Self {
        Self {
            mix: 0.0,
            decay: 0.72,
            damping: 0.35,
        }
    }
}

impl ReverbOptions {
    /// Creates validated reverb settings.
    pub fn new(mix: f32, decay: f32, damping: f32) -> Result<Self> {
        let options = Self {
            mix,
            decay,
            damping,
        };
        options.validate()?;
        Ok(options)
    }

    /// Validates all fields.
    pub fn validate(&self) -> Result<()> {
        if !self.mix.is_finite() || !(0.0..=1.0).contains(&self.mix) {
            return Err(AudioError::InvalidArgument(format!(
                "reverb mix must be in 0.0..=1.0, got {}",
                self.mix
            )));
        }
        if !self.decay.is_finite() || !(0.0..=0.95).contains(&self.decay) {
            return Err(AudioError::InvalidArgument(format!(
                "reverb decay must be in 0.0..=0.95, got {}",
                self.decay
            )));
        }
        if !self.damping.is_finite() || !(0.0..=1.0).contains(&self.damping) {
            return Err(AudioError::InvalidArgument(format!(
                "reverb damping must be in 0.0..=1.0, got {}",
                self.damping
            )));
        }
        Ok(())
    }
}

/// Comb delay lengths in seconds (left channel; right adds a small offset).
const COMB_DELAYS: [f64; 4] = [0.0297, 0.0331, 0.0357, 0.0379];
const COMB_RIGHT_OFFSET: f64 = 0.0007;
/// All-pass delay lengths and fixed coefficient.
const ALLPASS_DELAYS: [f64; 2] = [0.0050, 0.0017];
const ALLPASS_FEEDBACK: f64 = 0.5;

struct Comb {
    buffer: Vec<f64>,
    index: usize,
    store: f64,
}

impl Comb {
    fn new(delay_samples: usize) -> Self {
        Self {
            buffer: vec![0.0; delay_samples.max(1)],
            index: 0,
            store: 0.0,
        }
    }

    #[inline]
    fn process(&mut self, input: f64, feedback: f64, damping: f64) -> f64 {
        let delayed = self.buffer[self.index];
        self.store = delayed * (1.0 - damping) + self.store * damping;
        self.buffer[self.index] = input + self.store * feedback;
        self.index += 1;
        if self.index >= self.buffer.len() {
            self.index = 0;
        }
        delayed
    }
}

struct AllPass {
    buffer: Vec<f64>,
    index: usize,
}

impl AllPass {
    fn new(delay_samples: usize) -> Self {
        Self {
            buffer: vec![0.0; delay_samples.max(1)],
            index: 0,
        }
    }

    #[inline]
    fn process(&mut self, input: f64) -> f64 {
        let delayed = self.buffer[self.index];
        let output = -input + delayed;
        self.buffer[self.index] = input + delayed * ALLPASS_FEEDBACK;
        self.index += 1;
        if self.index >= self.buffer.len() {
            self.index = 0;
        }
        output
    }
}

struct ChannelReverb {
    combs: [Comb; 4],
    allpasses: [AllPass; 2],
}

impl ChannelReverb {
    fn new(sample_rate: u32, offset_seconds: f64) -> Self {
        let rate = sample_rate.max(1) as f64;
        let combs = std::array::from_fn(|index| {
            let delay = ((COMB_DELAYS[index] + offset_seconds) * rate).round() as usize;
            Comb::new(delay)
        });
        let allpasses = std::array::from_fn(|index| {
            let delay = ((ALLPASS_DELAYS[index] + offset_seconds * 0.25) * rate).round() as usize;
            AllPass::new(delay)
        });
        Self { combs, allpasses }
    }

    #[inline]
    fn process(&mut self, input: f64, feedback: f64, damping: f64) -> f64 {
        let mut acc = 0.0;
        for comb in self.combs.iter_mut() {
            acc += comb.process(input, feedback, damping);
        }
        let mut out = acc * 0.25;
        for allpass in self.allpasses.iter_mut() {
            out = allpass.process(out);
        }
        out
    }
}

/// Streaming stereo reverb return.
pub(crate) struct StereoReverb {
    left: ChannelReverb,
    right: ChannelReverb,
    mix: f64,
    feedback: f64,
    damping: f64,
}

impl StereoReverb {
    pub(crate) fn new(sample_rate: u32, options: ReverbOptions) -> Self {
        Self {
            left: ChannelReverb::new(sample_rate, 0.0),
            right: ChannelReverb::new(sample_rate, COMB_RIGHT_OFFSET),
            mix: options.mix as f64,
            feedback: options.decay as f64,
            damping: options.damping as f64,
        }
    }

    /// Processes one frame of send signal and returns the stereo wet return
    /// (already multiplied by `mix`).
    #[inline]
    pub(crate) fn process(&mut self, send_left: f64, send_right: f64) -> (f64, f64) {
        if self.mix <= 0.0 {
            return (0.0, 0.0);
        }
        let left = self.left.process(send_left, self.feedback, self.damping) * self.mix;
        let right = self.right.process(send_right, self.feedback, self.damping) * self.mix;
        (left, right)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn options_validate_boundaries() {
        let defaults = ReverbOptions::default();
        assert_eq!(defaults.mix, 0.0);
        defaults.validate().unwrap();
        assert!(ReverbOptions::new(0.3, 0.8, 0.4).is_ok());
        for (mix, decay, damping) in [
            (-0.01_f32, 0.7_f32, 0.3_f32),
            (1.01, 0.7, 0.3),
            (0.5, -0.01, 0.3),
            (0.5, 0.96, 0.3),
            (0.5, 0.7, -0.01),
            (0.5, 0.7, 1.01),
            (f32::NAN, 0.7, 0.3),
            (0.5, f32::INFINITY, 0.3),
            (0.5, 0.7, f32::NAN),
        ] {
            assert!(
                ReverbOptions::new(mix, decay, damping).is_err(),
                "expected rejection for {mix}/{decay}/{damping}"
            );
        }
    }

    #[test]
    fn zero_mix_is_an_exact_bypass() {
        let mut reverb = StereoReverb::new(48_000, ReverbOptions::default());
        for n in 0..1000 {
            let (left, right) = reverb.process((n as f64 * 0.1).sin(), 0.3);
            assert_eq!(left, 0.0);
            assert_eq!(right, 0.0);
        }
    }

    #[test]
    fn impulse_produces_a_decaying_finite_stereo_tail() {
        let options = ReverbOptions::new(0.6, 0.8, 0.3).unwrap();
        let mut reverb = StereoReverb::new(8_000, options);
        let frames = 16_000_usize; // 2 s at 8 kHz
        let mut left = Vec::with_capacity(frames);
        let mut right = Vec::with_capacity(frames);
        for frame in 0..frames {
            let (l, r) = reverb.process(if frame == 0 { 1.0 } else { 0.0 }, 0.0);
            left.push(l);
            right.push(r);
            assert!(l.is_finite() && r.is_finite());
        }
        // First echo arrives only after the shortest comb delay (~29.7 ms).
        let first_delay = (COMB_DELAYS[0] * 8000.0).round() as usize;
        for &v in &left[..first_delay] {
            assert_eq!(v, 0.0);
        }
        let energy = |samples: &[f64], from: usize, to: usize| -> f64 {
            samples[from..to].iter().map(|v| v * v).sum()
        };
        let early = energy(&left, first_delay, 4_000) + energy(&right, first_delay, 4_000);
        let late = energy(&left, 12_000, 16_000) + energy(&right, 12_000, 16_000);
        assert!(early > 1e-5, "reverb should produce a tail");
        assert!(late < early, "tail should decay ({early} -> {late})");
        assert!(left.iter().chain(&right).all(|v| v.abs() < 2.0));
    }

    #[test]
    fn reverb_is_deterministic_and_channels_differ() {
        let run = || {
            let mut reverb = StereoReverb::new(44_100, ReverbOptions::new(0.4, 0.75, 0.5).unwrap());
            let mut out = Vec::new();
            for frame in 0..3000 {
                let input = if frame % 300 == 0 { 0.8 } else { 0.0 };
                out.push(reverb.process(input, input * 0.5));
            }
            out
        };
        let a = run();
        let b = run();
        assert_eq!(a, b);
        assert!(a.iter().any(|&(l, r)| (l - r).abs() > 1e-6));
    }
}
