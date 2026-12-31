//! Look-ahead peak / true-peak limiter for the master bus.
//!
//! The limiter is linked across channels (one gain envelope for the whole
//! frame), boosts nothing, and guarantees that the output sample magnitude
//! never exceeds `ceiling`. With `true_peak` enabled (the default) it also
//! detects 4x oversampled inter-sample peaks and keeps the output true-peak
//! estimate at or below the same ceiling.
//!
//! It works in four allocation-bounded passes over the buffer:
//!
//! 1. compute the gain required at every frame to bring sample peaks (and,
//!    with `true_peak`, inter-sample peaks attributed to both neighbouring
//!    frames) under the ceiling;
//! 2. apply a sliding minimum over the current frame plus `lookahead_ms` of
//!    future frames, so reduction is prepared *before* a loud transient;
//! 3. smooth the attack with a causal moving average over the look-ahead
//!    window (a linear ramp that reaches the required reduction exactly at the
//!    peak instead of a step), then apply a linear release limited by
//!    `release_ms`;
//! 4. apply gain and envelope with a final clamp against floating-point noise;
//! 5. in true-peak mode, re-measure the limited output and apply one common
//!    trim factor if per-frame gain changes left a residual inter-sample
//!    overshoot (global scaling commutes with interpolation).
//!
//! With `lookahead_ms = 0` and `release_ms = 0` the limiter degrades to an
//! instant per-frame peak limiter (plus true-peak reduction when enabled).
//! Audio is not delayed: look-ahead only pre-ducks the gain envelope.

use std::collections::VecDeque;

use crate::buffer::AudioBuffer;
use crate::error::{AudioError, Result};
use crate::interpolate;

/// Master limiter settings.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Limiter {
    /// Maximum output magnitude (sample peak and, when enabled, 4x true-peak
    /// estimate), in `(0.0, 1.0]`.
    pub ceiling: f32,
    /// How far ahead (milliseconds) gain reduction starts and how long the
    /// linear attack ramp is; `0` disables look-ahead and smoothing.
    pub lookahead_ms: f32,
    /// Time (milliseconds) for a linear recovery from full reduction to unity
    /// gain once a peak has passed; `0` releases instantly.
    pub release_ms: f32,
    /// Enables the 4x oversampled inter-sample peak detector (default `true`).
    pub true_peak: bool,
}

impl Default for Limiter {
    /// `ceiling = 1.0`, `lookahead = 5 ms`, `release = 50 ms`, `true_peak = true`.
    fn default() -> Self {
        Self {
            ceiling: 1.0,
            lookahead_ms: 5.0,
            release_ms: 50.0,
            true_peak: true,
        }
    }
}

impl Limiter {
    /// Creates a validated limiter configuration with 4x true-peak detection
    /// enabled. Use [`Limiter::with_true_peak`] to disable it.
    pub fn new(ceiling: f32, lookahead_ms: f32, release_ms: f32) -> Result<Self> {
        let limiter = Self {
            ceiling,
            lookahead_ms,
            release_ms,
            true_peak: true,
        };
        limiter.validate()?;
        Ok(limiter)
    }

    /// Recommended safe master chain for exports: ceiling 0.95, 5 ms
    /// look-ahead, 50 ms release and 4x true-peak protection enabled.
    pub fn safe_master() -> Self {
        Self {
            ceiling: 0.95,
            lookahead_ms: 5.0,
            release_ms: 50.0,
            true_peak: true,
        }
    }

    /// Builder setter for the 4x true-peak detector.
    pub fn with_true_peak(mut self, enabled: bool) -> Self {
        self.true_peak = enabled;
        self
    }

    /// Builder setter for the ceiling (validated by [`Limiter::process`]).
    pub fn with_ceiling(mut self, ceiling: f32) -> Self {
        self.ceiling = ceiling;
        self
    }

    fn validate(&self) -> Result<()> {
        if !self.ceiling.is_finite() || self.ceiling <= 0.0 || self.ceiling > 1.0 {
            return Err(AudioError::InvalidArgument(format!(
                "limiter ceiling must be in (0.0, 1.0], got {}",
                self.ceiling
            )));
        }
        if !self.lookahead_ms.is_finite() || self.lookahead_ms < 0.0 {
            return Err(AudioError::InvalidArgument(format!(
                "limiter lookahead_ms must be finite and non-negative, got {}",
                self.lookahead_ms
            )));
        }
        if !self.release_ms.is_finite() || self.release_ms < 0.0 {
            return Err(AudioError::InvalidArgument(format!(
                "limiter release_ms must be finite and non-negative, got {}",
                self.release_ms
            )));
        }
        Ok(())
    }

    /// Applies `gain` and the limiter to a whole buffer, returning a new buffer
    /// with the same sample rate and channel count.
    pub fn process(&self, buffer: &AudioBuffer, gain: f32) -> Result<AudioBuffer> {
        let out = self.process_channels(
            buffer.sample_rate(),
            buffer.channels() as usize,
            buffer.samples(),
            gain,
        )?;
        AudioBuffer::new(buffer.sample_rate(), buffer.channels(), out)
    }

    /// Channel-agnostic variant of [`Limiter::process`]: the single gain
    /// envelope is linked across `channels` interleaved channels (mono/stereo
    /// as well as 5.1). `samples.len()` must be a multiple of `channels` and
    /// every sample must be finite.
    pub fn process_channels(
        &self,
        sample_rate: u32,
        channels: usize,
        input: &[f32],
        gain: f32,
    ) -> Result<Vec<f32>> {
        self.validate()?;
        if sample_rate == 0 {
            return Err(AudioError::InvalidArgument(
                "limiter sample rate must be greater than zero".into(),
            ));
        }
        if channels == 0 {
            return Err(AudioError::InvalidArgument(
                "limiter channel count must be greater than zero".into(),
            ));
        }
        if input.len() % channels != 0 {
            return Err(AudioError::InvalidArgument(format!(
                "interleaved sample count {} is not a multiple of {} channel(s)",
                input.len(),
                channels
            )));
        }
        if !gain.is_finite() {
            return Err(AudioError::InvalidArgument(format!(
                "limiter gain must be finite, got {gain}"
            )));
        }
        if let Some(index) = input.iter().position(|s| !s.is_finite()) {
            return Err(AudioError::InvalidArgument(format!(
                "limiter sample at index {index} is not finite"
            )));
        }
        let frames = input.len() / channels;
        if frames == 0 {
            return Ok(Vec::new());
        }

        let ceiling = self.ceiling as f64;
        let gain64 = gain as f64;
        let abs_gain = gain64.abs();
        let rate = sample_rate as f64;

        let lookahead_frames_wide = (self.lookahead_ms as f64 * rate / 1000.0).round();
        let lookahead = if lookahead_frames_wide <= 0.0 {
            0
        } else if lookahead_frames_wide >= (frames - 1) as f64 {
            frames - 1
        } else {
            lookahead_frames_wide as usize
        };
        let release_frames = (self.release_ms as f64 * rate / 1000.0).round();
        let release_step = if release_frames >= 1.0 {
            1.0 / release_frames
        } else {
            1.0
        };

        // 1. Gain required to keep each frame (and, with true_peak, each
        //    neighbouring inter-sample interval) at or below the ceiling.
        //    `required` starts at unity and is only ever lowered.
        let mut required = vec![1.0_f64; frames];
        if self.true_peak && frames > 1 {
            for frame in 0..frames - 1 {
                let interval = interpolate::interval_peak(input, channels, frame) * abs_gain;
                if interval > ceiling {
                    let ratio = (ceiling / interval).min(1.0);
                    if ratio < required[frame] {
                        required[frame] = ratio;
                    }
                    if ratio < required[frame + 1] {
                        required[frame + 1] = ratio;
                    }
                }
            }
        }
        for (frame, slot) in required.iter_mut().enumerate() {
            let base = frame * channels;
            let mut peak = 0.0_f64;
            for channel in 0..channels {
                let value = (input[base + channel] as f64 * gain64).abs();
                if value > peak {
                    peak = value;
                }
            }
            if peak > ceiling {
                let ratio = (ceiling / peak).min(1.0);
                if ratio < *slot {
                    *slot = ratio;
                }
            }
        }

        // 2. Sliding minimum over [frame, frame + lookahead] (monotonic deque).
        let mut envelope = vec![1.0_f64; frames];
        let mut deque: VecDeque<usize> = VecDeque::new();
        let mut next_to_push = 0_usize;
        for (frame, slot) in envelope.iter_mut().enumerate() {
            let window_end = frame.saturating_add(lookahead).min(frames - 1);
            while next_to_push <= window_end {
                while let Some(&back) = deque.back() {
                    if required[back] >= required[next_to_push] {
                        deque.pop_back();
                    } else {
                        break;
                    }
                }
                deque.push_back(next_to_push);
                next_to_push += 1;
            }
            while let Some(&front) = deque.front() {
                if front < frame {
                    deque.pop_front();
                } else {
                    break;
                }
            }
            let &minimum = deque.front().expect("sliding window is never empty");
            *slot = required[minimum];
        }

        // 3a. Smooth attack: causal moving average of the look-ahead minimum
        //     over up to `lookahead + 1` frames. Every averaged value includes
        //     the current frame's requirement, so the smoothed gain never
        //     exceeds `required[frame]`, while a step in the look-ahead minimum
        //     becomes a linear ramp that reaches full reduction at the peak.
        //     Write the result back into `required` to reuse its allocation.
        let attack_window = lookahead + 1;
        let mut rolling_sum = 0.0_f64;
        for frame in 0..frames {
            rolling_sum += envelope[frame];
            if frame >= attack_window {
                rolling_sum -= envelope[frame - attack_window];
            }
            let count = (frame + 1).min(attack_window) as f64;
            required[frame] = rolling_sum / count;
        }

        // 3b. Release-limited gain envelope (never above the smoothed target).
        let mut previous = 1.0_f64;
        for slot in required.iter_mut() {
            let value = slot.min(previous + release_step);
            *slot = value;
            previous = value;
        }

        // 4. Apply gain + envelope with a final clamp against floating-point noise.
        let reduced = required.iter().any(|&env| env < 1.0 - 1.0e-12);
        let mut out: Vec<f32> = Vec::new();
        out.try_reserve_exact(input.len()).map_err(|_| {
            AudioError::TooLarge(format!(
                "cannot allocate {} f32 samples for limiter output",
                input.len()
            ))
        })?;
        for (frame, &env) in required.iter().enumerate() {
            let base = frame * channels;
            let scale = gain64 * env;
            for channel in 0..channels {
                let value = (input[base + channel] as f64 * scale).clamp(-ceiling, ceiling) as f32;
                out.push(value);
            }
        }

        // 5. True-peak safety trim. When different frames receive different
        //    gains, the reconstructed inter-sample waveform can exceed the
        //    estimate made before the gain envelope was applied. Re-measure
        //    the limited output and apply one common factor if needed; scaling
        //    every sample commutes with linear interpolation, so this closes
        //    the gap without introducing new distortion or extra latency.
        if self.true_peak && reduced {
            let output_peak = interpolate::true_peak(&out, channels);
            if output_peak > ceiling {
                let trim = ceiling / output_peak;
                for value in out.iter_mut() {
                    *value = (*value as f64 * trim) as f32;
                }
            }
        }

        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::quality::{true_peak_4x, TRUE_PEAK_OVERSAMPLE};

    fn assert_close(actual: f32, expected: f32, tol: f32) {
        assert!(
            (actual - expected).abs() <= tol,
            "expected {expected}, got {actual} (tolerance {tol})"
        );
    }

    #[test]
    fn default_and_new_validate_parameters() {
        let default = Limiter::default();
        assert_eq!(default.ceiling, 1.0);
        assert!(default.true_peak);
        assert!(default.process(&AudioBuffer::silence(48_000, 2, 8).unwrap(), 1.0).is_ok());

        for bad in [
            (0.0, 5.0, 50.0),
            (1.5, 5.0, 50.0),
            (-0.5, 5.0, 50.0),
            (f32::NAN, 5.0, 50.0),
            (1.0, -1.0, 50.0),
            (1.0, 5.0, -1.0),
            (1.0, f32::INFINITY, 50.0),
            (1.0, 5.0, f32::NAN),
        ] {
            assert!(
                matches!(Limiter::new(bad.0, bad.1, bad.2), Err(AudioError::InvalidArgument(_))),
                "expected rejection for {bad:?}"
            );
        }
        let good = Limiter::new(0.98, 0.0, 0.0).unwrap();
        assert!(good.true_peak);
        assert!(!good.with_true_peak(false).true_peak);
        assert!(matches!(
            good.process(&AudioBuffer::silence(48_000, 1, 1).unwrap(), f32::NAN),
            Err(AudioError::InvalidArgument(_))
        ));
        assert!(matches!(
            good.with_ceiling(2.0).process(&AudioBuffer::silence(48_000, 1, 1).unwrap(), 1.0),
            Err(AudioError::InvalidArgument(_))
        ));
    }

    #[test]
    fn empty_buffer_stays_empty() {
        let out = Limiter::default()
            .process(&AudioBuffer::silence(48_000, 2, 0).unwrap(), 1.0)
            .unwrap();
        assert!(out.is_empty());
        assert_eq!(out.channels(), 2);
        assert_eq!(out.sample_rate(), 48_000);
    }

    #[test]
    fn signals_under_the_ceiling_are_transparent_at_unity_gain() {
        let samples: Vec<f32> = (0..512)
            .flat_map(|i| {
                let t = i as f32 / 48_000.0;
                [
                    0.8 * (2.0 * std::f32::consts::PI * 440.0 * t).sin(),
                    -0.7 * (2.0 * std::f32::consts::PI * 660.0 * t).cos(),
                ]
            })
            .collect();
        let buffer = AudioBuffer::stereo(48_000, samples).unwrap();
        let limiter = Limiter::new(0.85, 5.0, 50.0).unwrap();
        let out = limiter.process(&buffer, 1.0).unwrap();
        assert_eq!(out, buffer);
    }

    #[test]
    fn gain_is_applied_before_the_ceiling_check() {
        let buffer = AudioBuffer::stereo(48_000, vec![0.5, -0.25, 0.125, -0.0625]).unwrap();
        let limiter = Limiter::new(0.8, 5.0, 50.0).unwrap();
        let quiet = limiter.process(&buffer, 0.5).unwrap();
        assert_close(quiet.samples()[0], 0.25, 1e-7);
        assert_close(quiet.samples()[1], -0.125, 1e-7);
        assert_close(quiet.samples()[2], 0.0625, 1e-7);
        assert_close(quiet.samples()[3], -0.03125, 1e-7);

        // Gain 2.0 would push 0.5 to 1.0, so ceiling 0.8 reduces everything.
        // With a zero look-ahead the reduction is immediate, so the very first
        // frame already lands on the ceiling.
        let immediate = limiter.with_true_peak(false);
        let loud = immediate.process(&buffer, 2.0).unwrap();
        assert!(loud.peak() <= 0.8 + 1e-7);
        assert_close(loud.samples()[0], 0.8, 1e-6);
        assert_close(loud.samples()[1], -0.4, 1e-6);
    }

    #[test]
    fn steady_loud_signal_is_held_at_the_ceiling_without_overshoot() {
        let buffer = AudioBuffer::stereo(48_000, vec![2.0, -3.0].repeat(64)).unwrap();
        let limiter = Limiter::new(0.5, 2.0, 20.0).unwrap();
        let out = limiter.process(&buffer, 1.0).unwrap();
        assert!(out.samples().iter().all(|v| v.abs() <= 0.5 + 1e-7));
        // The frame peak is 3.0, so the linked gain is 0.5 / 3.0 = 1/6:
        // 2.0 * 1/6 = 1/3 (left) and -3.0 * 1/6 = -0.5 (right).
        // A constant signal needs the same reduction everywhere, so the
        // ramp is at full reduction from the first frame.
        assert_close(out.samples()[0], 1.0 / 3.0, 1e-6);
        assert_close(out.samples()[1], -0.5, 1e-6);
        // Linked stereo: the L/R ratio is preserved.
        assert_close(out.samples()[1] / out.samples()[0], -1.5, 1e-6);
    }

    #[test]
    fn lookahead_attack_ramps_smoothly_and_release_recovers_linearly() {
        // 1 kHz sample rate: 10 ms look-ahead = 10 frames, 10 ms release = 10 frames.
        let mut samples = vec![0.5_f32; 121];
        samples[100] = 4.0;
        let buffer = AudioBuffer::mono(1_000, samples).unwrap();
        // Sample-peak-only mode isolates the attack/release envelope shape from
        // the separate true-peak safety trim.
        let limiter = Limiter::new(1.0, 10.0, 10.0).unwrap().with_true_peak(false);
        let out = limiter.process(&buffer, 1.0).unwrap();
        let s = out.samples();

        // Unaffected before the look-ahead window reaches the transient.
        for &v in &s[..80] {
            assert_close(v, 0.5, 1e-7);
        }
        // Required gain is 0.25 at frame 100. The sliding minimum is 0.25 on
        // frames 90..=100; the causal 11-frame moving average turns that into
        // a linear 10-frame attack ramp: at frame 90 it is (10 + 0.25)/11.
        for offset in 0..10 {
            let frame = 90 + offset;
            let envelope = (10.0 - offset as f64 + (offset + 1) as f64 * 0.25) / 11.0;
            assert_close(s[frame], 0.5 * envelope as f32, 1e-5);
        }
        // The transient itself lands exactly on the ceiling with gain 0.25.
        assert_close(s[100], 1.0, 1e-6);
        assert!(out.samples().iter().all(|v| v.is_finite()));
        // The pre-duck is a smooth ramp: on the constant 0.5 probe the largest
        // adjacent step during the attack is 0.5 * 0.75 / 11 ~= 0.034.
        for frame in 91..100 {
            assert!(
                (s[frame] - s[frame - 1]).abs() <= 0.035,
                "attack step at frame {frame}: {} -> {}",
                s[frame - 1],
                s[frame]
            );
        }
        // Release: after frame 100 the smoothed target rises linearly over the
        // 10-frame attack window, so the release limiter follows it.
        for offset in 0..12 {
            let frame = 101 + offset;
            let expected_env = if frame <= 110 {
                // Window h[frame-10..=frame]: (111 - frame) frames of 0.25
                // followed by (frame - 100) frames of 1.0.
                ((111 - frame) as f64 * 0.25 + (frame - 100) as f64) / 11.0
            } else {
                1.0
            };
            let expected = 0.5 * expected_env.min(1.0) as f32;
            assert_close(s[frame], expected, 1e-5);
        }
        assert!(out.peak() <= 1.0 + 1e-7);
    }

    #[test]
    fn zero_lookahead_and_zero_release_become_instant_peak_limiting() {
        let buffer = AudioBuffer::mono(1_000, vec![0.25, 1.0, 2.0, -4.0, 0.5]).unwrap();
        // Sample-peak-only mode: instant sample protection is bit-exact.
        let limiter = Limiter::new(1.0, 0.0, 0.0).unwrap().with_true_peak(false);
        let out = limiter.process(&buffer, 1.0).unwrap();
        assert_eq!(out.samples(), &[0.25, 1.0, 1.0, -1.0, 0.5]);
        assert_eq!(out.peak(), 1.0);
    }

    #[test]
    fn true_peak_detection_catches_inter_sample_peaks() {
        // 12 kHz at 48 kHz, 45 degrees: every sample is ±0.7071, while the
        // continuous waveform reaches 1.0 between samples. Ceiling 0.8 is above
        // the sample peak but below the inter-sample peak.
        let rate = 48_000_u32;
        let frames = 1024_usize;
        let samples: Vec<f32> = (0..frames)
            .map(|n| {
                let t = n as f64 / rate as f64;
                (std::f64::consts::FRAC_PI_4
                    + 2.0 * std::f64::consts::PI * 12_000.0 * t)
                    .sin() as f32
            })
            .collect();
        let buffer = AudioBuffer::mono(rate, samples).unwrap();
        assert!(buffer.peak() < 0.72);
        assert!(true_peak_4x(&buffer) > 0.98);

        let sample_only = Limiter::new(0.8, 2.0, 20.0)
            .unwrap()
            .with_true_peak(false)
            .process(&buffer, 1.0)
            .unwrap();
        // Sample-peak-only mode sees 0.707 < 0.8 and leaves the signal alone.
        assert_eq!(sample_only, buffer);
        assert!(true_peak_4x(&sample_only) > 0.95);

        let true_peak = Limiter::new(0.8, 2.0, 20.0)
            .unwrap()
            .process(&buffer, 1.0)
            .unwrap();
        assert!(true_peak.peak() <= 0.8 + 1e-6);
        let tp = true_peak_4x(&true_peak);
        assert!(tp <= 0.8 + 0.01, "true peak after limiting {tp}");
        assert!(true_peak.peak() < 0.8);
        assert_eq!(TRUE_PEAK_OVERSAMPLE, 4);
    }

    #[test]
    fn true_peak_mode_holds_the_ceiling_on_dense_material() {
        // Mix of loud sines near Nyquist and random phase; verifies that both
        // the sample peak and the 4x estimate stay bounded for many settings.
        let rate = 48_000_u32;
        let frames = 4096_usize;
        let mut samples = Vec::with_capacity(frames * 2);
        let mut state = 0x1234_5678_9ABC_DEF0_u64;
        for n in 0..frames {
            state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
            let phase = (state >> 40) as f64;
            let t = n as f64 / rate as f64;
            let base = 0.9 * (2.0 * std::f64::consts::PI * 997.0 * t).sin();
            let high = 1.4
                * (2.0 * std::f64::consts::PI * 11_700.0 * t
                    + phase * 0.01 * std::f64::consts::TAU)
                    .sin();
            samples.push((base * 2.5 + high) as f32);
            samples.push((base * 2.5 - high) as f32);
        }
        let buffer = AudioBuffer::stereo(rate, samples).unwrap();
        for ceiling in [0.5_f32, 0.8, 0.95] {
            for lookahead in [0.0_f32, 0.5, 5.0] {
                for release in [0.0_f32, 10.0, 50.0] {
                    let limiter = Limiter::new(ceiling, lookahead, release).unwrap();
                    let out = limiter.process(&buffer, 1.3).unwrap();
                    assert!(out.samples().iter().all(|v| v.is_finite()));
                    assert!(
                        out.peak() <= ceiling + 1e-6,
                        "sample peak {} > ceiling {ceiling}",
                        out.peak()
                    );
                    let tp = true_peak_4x(&out);
                    assert!(
                        tp <= ceiling + 0.015,
                        "true peak {tp} > ceiling {ceiling} (look {lookahead}, rel {release})"
                    );
                }
            }
        }
    }

    #[test]
    fn limiter_is_deterministic_and_does_not_modify_input() {
        let samples: Vec<f32> = (0..300)
            .map(|i| {
                let t = i as f32 / 48_000.0;
                1.5 * (2.0 * std::f32::consts::PI * 220.0 * t).sin()
            })
            .collect();
        let buffer = AudioBuffer::mono(48_000, samples.clone()).unwrap();
        let limiter = Limiter::default();
        let a = limiter.process(&buffer, 1.0).unwrap();
        let b = limiter.process(&buffer, 1.0).unwrap();
        assert_eq!(a, b);
        assert_eq!(buffer.samples(), samples.as_slice());
        assert!(a.peak() <= 1.0 + 1e-7);
    }
}
