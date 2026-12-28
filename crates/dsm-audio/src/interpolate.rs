//! 4x band-limited interpolation used for true-peak detection (TSD-05).
//!
//! The detector reconstructs the waveform between base-rate samples with a
//! short windowed-sinc FIR (16 taps, Blackman-windowed, normalized per phase)
//! and evaluates the three intermediate 4x positions of every sample interval.
//! It is an estimate: it catches inter-sample peaks that sample-peak metering
//! misses, without needing external dependencies or large lookup tables.

use std::sync::OnceLock;

/// Oversampling factor of the true-peak detector.
pub(crate) const TRUE_PEAK_FACTOR: usize = 4;
/// Taps on each side of the interpolation point.
const HALF_TAPS: usize = 8;
/// Total base-rate samples contributing to one interpolated value.
const TAPS: usize = HALF_TAPS * 2;
/// First base-rate offset (`frame - HALF_TAPS + 1` ..= `frame + HALF_TAPS`).
const FIRST_OFFSET: isize = -(HALF_TAPS as isize) + 1;

fn build_coefficients() -> [[f64; TAPS]; TRUE_PEAK_FACTOR - 1] {
    let mut table = [[0.0_f64; TAPS]; TRUE_PEAK_FACTOR - 1];
    for (phase_index, row) in table.iter_mut().enumerate() {
        let frac = (phase_index + 1) as f64 / TRUE_PEAK_FACTOR as f64;
        let mut sum = 0.0_f64;
        for (tap, slot) in row.iter_mut().enumerate() {
            let offset = FIRST_OFFSET + tap as isize;
            // Distance from the interpolation instant t = frame + frac to the
            // contributing base sample m = frame + offset.
            let u = frac - offset as f64;
            let x = u / HALF_TAPS as f64;
            let window = if x.abs() >= 1.0 {
                0.0
            } else {
                let pi_x = std::f64::consts::PI * x;
                0.42 + 0.5 * pi_x.cos() + 0.08 * (2.0 * pi_x).cos()
            };
            let sinc = if u.abs() < 1.0e-12 {
                1.0
            } else {
                let pi_u = std::f64::consts::PI * u;
                pi_u.sin() / pi_u
            };
            *slot = sinc * window;
            sum += *slot;
        }
        // Normalize each phase to unity DC gain.
        for slot in row.iter_mut() {
            *slot /= sum;
        }
    }
    table
}

#[inline]
fn coefficients() -> &'static [[f64; TAPS]; TRUE_PEAK_FACTOR - 1] {
    static TABLE: OnceLock<[[f64; TAPS]; TRUE_PEAK_FACTOR - 1]> = OnceLock::new();
    TABLE.get_or_init(build_coefficients)
}

/// Largest reconstructed magnitude strictly inside the interval
/// `[frame, frame + 1)` across all channels (the three intermediate 4x
/// positions). Base-rate sample peaks are not included; callers combine both.
///
/// `frame + 1` must be a valid frame. Out-of-range taps at the buffer edges
/// are clamped to the first/last frame, which keeps constant signals exact.
pub(crate) fn interval_peak(samples: &[f32], channels: usize, frame: usize) -> f64 {
    debug_assert!(channels > 0);
    let frames = samples.len() / channels;
    debug_assert!(frames > 0 && frame + 1 < frames);
    let coeffs = coefficients();
    let last_index = frames as isize - 1;
    let base = frame as isize;
    let mut peak = 0.0_f64;

    for row in coeffs {
        for channel in 0..channels {
            let mut value = 0.0_f64;
            for (tap, &coefficient) in row.iter().enumerate() {
                let index = (base + FIRST_OFFSET + tap as isize).clamp(0, last_index) as usize;
                value += samples[index * channels + channel] as f64 * coefficient;
            }
            let magnitude = value.abs();
            if magnitude > peak {
                peak = magnitude;
            }
        }
    }
    peak
}

/// 4x true-peak estimate of an interleaved buffer: the maximum of the
/// base-rate sample peaks and every [`interval_peak`]. Returns `0.0` for
/// fewer than one frame.
pub(crate) fn true_peak(samples: &[f32], channels: usize) -> f64 {
    debug_assert!(channels > 0);
    let frames = samples.len() / channels;
    if frames == 0 {
        return 0.0;
    }
    let mut peak = samples.iter().fold(0.0_f64, |m, v| m.max((*v as f64).abs()));
    for frame in 0..frames - 1 {
        let inter = interval_peak(samples, channels, frame);
        if inter > peak {
            peak = inter;
        }
    }
    peak
}

#[cfg(test)]
mod tests {
    use super::*;

    fn inter_sample_sine(rate: f64, frequency: f64, phase: f64, amplitude: f64, frames: usize) -> Vec<f32> {
        (0..frames)
            .map(|n| {
                let t = n as f64 / rate;
                (amplitude * (2.0 * std::f64::consts::PI * frequency * t + phase).sin()) as f32
            })
            .collect()
    }

    #[test]
    fn coefficients_have_unity_dc_gain() {
        for row in build_coefficients() {
            let sum: f64 = row.iter().sum();
            assert!((sum - 1.0).abs() < 1e-12, "sum {sum}");
        }
        assert!(coefficients()[0].iter().any(|c| *c < 0.0));
        assert!(coefficients()[0].iter().any(|c| *c > 0.0));
    }

    #[test]
    fn reconstructs_the_quarter_sample_peak_of_a_quarter_rate_sine() {
        // 12 kHz at 48 kHz with a 45-degree phase: every sample is ±0.7071,
        // while the continuous waveform peaks at 1.0 halfway between samples.
        let rate = 48_000.0;
        let samples = inter_sample_sine(rate, 12_000.0, std::f64::consts::FRAC_PI_4, 1.0, 64);
        let sample_peak = samples.iter().fold(0.0_f64, |m, v| m.max(v.abs() as f64));
        assert!((sample_peak - std::f64::consts::FRAC_1_SQRT_2).abs() < 1e-4);
        let mut peak = sample_peak;
        for frame in 8..40 {
            peak = peak.max(interval_peak(&samples, 1, frame));
        }
        assert!((peak - 1.0).abs() < 0.01, "reconstructed peak {peak}");
    }

    #[test]
    fn constant_and_empty_like_buffers_do_not_overshoot() {
        let constant = vec![0.7_f32; 64];
        for frame in 0..63 {
            let peak = interval_peak(&constant, 1, frame);
            assert!((peak - 0.7).abs() < 1e-6, "frame {frame}: {peak}");
        }
        let stereo: Vec<f32> = (0..64).flat_map(|_| [0.7_f32, -0.3]).collect();
        for frame in 0..63 {
            let peak = interval_peak(&stereo, 2, frame);
            assert!((peak - 0.7).abs() < 1e-6, "frame {frame}: {peak}");
        }
    }

    #[test]
    fn noise_never_produces_non_finite_values() {
        let mut state = 0x1234_5678_9ABC_DEF0_u64;
        let mut samples = Vec::new();
        for _ in 0..80 {
            state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
            let v = ((state >> 33) as f32 / (1u32 << 30) as f32) - 2.0;
            samples.push(v);
        }
        for frame in 0..79 {
            let peak = interval_peak(&samples, 1, frame);
            assert!(peak.is_finite() && peak < 4.0, "frame {frame}: {peak}");
        }
    }
}
