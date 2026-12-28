//! Offline sample-rate conversion (band-limited windowed-sinc resampler).
//!
//! Stage 1 provides a deterministic offline resampler for whole buffers. It is
//! used when mixing sources with different sample rates and when exporting at
//! 44.1 or 48 kHz. Real-time streaming resampling will be added with the
//! playback output stage; the kernel and cutoff rules here are the reference
//! behavior for it.
//!
//! Design:
//! - internal Blackman-windowed sinc kernel with 16 lobes per side;
//! - when downsampling, the cutoff is scaled by `target / source × 0.96` so
//!   content above the target Nyquist frequency is filtered out instead of
//!   aliasing;
//! - edge frames are normalized by the sum of in-range kernel weights, so a
//!   constant signal stays constant up to the first and last frame;
//! - output length is `ceil(in_frames × target_rate / source_rate)`.

use crate::buffer::AudioBuffer;
use crate::error::{AudioError, Result};

const KERNEL_RADIUS: f64 = 16.0;
const DOWNSAMPLE_CUTOFF: f64 = 0.96;

#[inline]
fn sinc(x: f64) -> f64 {
    if x.abs() < 1e-12 {
        1.0
    } else {
        let pi_x = std::f64::consts::PI * x;
        pi_x.sin() / pi_x
    }
}

#[inline]
fn blackman_window(u: f64) -> f64 {
    // u is normalized to [-1, 1]; outside that range the window is zero.
    if !(-1.0..1.0).contains(&u) {
        return 0.0;
    }
    let pi_u = std::f64::consts::PI * u;
    0.42 + 0.5 * pi_u.cos() + 0.08 * (2.0 * pi_u).cos()
}

/// Resamples a whole buffer to `target_rate`.
///
/// Returns a copy when the rate already matches. The channel count and the
/// nominal level are preserved; edge frames never fade because in-range kernel
/// weights are renormalized.
pub fn resample(buffer: &AudioBuffer, target_rate: u32) -> Result<AudioBuffer> {
    if target_rate == 0 {
        return Err(AudioError::InvalidArgument(
            "target sample rate must be greater than zero".into(),
        ));
    }
    let source_rate = buffer.sample_rate();
    if target_rate == source_rate {
        return Ok(buffer.clone());
    }
    let channels = buffer.channels() as usize;
    let in_frames = buffer.frames();
    if in_frames == 0 {
        return AudioBuffer::new(target_rate, buffer.channels(), Vec::new());
    }

    let out_frames_u128 = ((in_frames as u128) * (target_rate as u128)
        + (source_rate as u128)
        - 1)
        / (source_rate as u128);
    let out_frames = usize::try_from(out_frames_u128).map_err(|_| {
        AudioError::TooLarge(format!(
            "resampled output of {out_frames_u128} frames does not fit in memory"
        ))
    })?;
    let out_len = out_frames.checked_mul(channels).ok_or_else(|| {
        AudioError::TooLarge(format!(
            "{out_frames} resampled frames x {channels} channels does not fit in memory"
        ))
    })?;

    let cutoff = if target_rate < source_rate {
        (target_rate as f64 / source_rate as f64) * DOWNSAMPLE_CUTOFF
    } else {
        1.0
    };
    let step = source_rate as f64 / target_rate as f64; // source frames per output frame
    let radius = KERNEL_RADIUS / cutoff; // kernel support in source frames
    let src = buffer.samples();
    let in_frames_i64 = in_frames as i64;

    let mut out: Vec<f32> = Vec::new();
    out.try_reserve_exact(out_len).map_err(|_| {
        AudioError::TooLarge(format!(
            "cannot allocate {out_len} f32 samples for resampling"
        ))
    })?;
    out.resize(out_len, 0.0);

    for n in 0..out_frames {
        let pos = n as f64 * step;
        let k_start = (pos - radius).ceil() as i64;
        let k_end = (pos + radius).floor() as i64;

        let mut weight_sum = 0.0_f64;
        let mut acc_left = 0.0_f64;
        let mut acc_right = 0.0_f64;

        let first = k_start.max(0);
        let last = k_end.min(in_frames_i64 - 1);
        for k in first..=last {
            let t = pos - k as f64;
            let u = t * cutoff / KERNEL_RADIUS;
            let window = blackman_window(u);
            if window == 0.0 {
                continue;
            }
            let weight = cutoff * sinc(cutoff * t) * window;
            if weight == 0.0 {
                continue;
            }
            weight_sum += weight;
            let index = k as usize * channels;
            acc_left += weight * src[index] as f64;
            if channels == 2 {
                acc_right += weight * src[index + 1] as f64;
            }
        }

        if weight_sum != 0.0 {
            let inv = 1.0 / weight_sum;
            let out_index = n * channels;
            out[out_index] = (acc_left * inv) as f32;
            if channels == 2 {
                out[out_index + 1] = (acc_right * inv) as f32;
            }
        }
    }

    AudioBuffer::new(target_rate, buffer.channels(), out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine_buffer(freq: f64, rate: u32, frames: usize, amplitude: f64) -> AudioBuffer {
        let samples: Vec<f32> = (0..frames)
            .map(|i| {
                (amplitude
                    * (2.0 * std::f64::consts::PI * freq * i as f64 / rate as f64).sin())
                    as f32
            })
            .collect();
        AudioBuffer::mono(rate, samples).unwrap()
    }

    fn interior_snr_db(input: &AudioBuffer, output: &AudioBuffer, freq: f64, margin: usize) -> f64 {
        assert_eq!(output.channels(), 1);
        let n_out = output.frames();
        assert!(n_out > margin * 2);
        let mut signal = 0.0_f64;
        let mut noise = 0.0_f64;
        for n in margin..n_out - margin {
            let ideal = 0.7
                * (2.0 * std::f64::consts::PI * freq * n as f64 / output.sample_rate() as f64)
                    .sin();
            let actual = output.samples()[n] as f64;
            let err = ideal - actual;
            signal += ideal * ideal;
            noise += err * err;
        }
        let _ = input;
        10.0 * (signal / noise.max(1e-30)).log10()
    }

    #[test]
    fn same_rate_is_identity_clone() {
        let input = AudioBuffer::stereo(48_000, vec![0.1, -0.2, 0.3, -0.4]).unwrap();
        let output = resample(&input, 48_000).unwrap();
        assert_eq!(input, output);
    }

    #[test]
    fn output_length_is_ceiling_of_ratio() {
        // 0.1 s at 44.1 kHz -> exactly 4800 frames at 48 kHz.
        let b441 = AudioBuffer::silence(44_100, 1, 4410).unwrap();
        assert_eq!(resample(&b441, 48_000).unwrap().frames(), 4800);
        // 1000 frames at 48 kHz -> 918.75 -> 919 frames at 44.1 kHz.
        let b48 = AudioBuffer::silence(48_000, 2, 1000).unwrap();
        let down = resample(&b48, 44_100).unwrap();
        assert_eq!(down.frames(), 919);
        assert_eq!(down.channels(), 2);
        assert_eq!(down.sample_rate(), 44_100);
        // Empty stays empty but adopts the target rate.
        let empty = AudioBuffer::silence(44_100, 2, 0).unwrap();
        let out = resample(&empty, 48_000).unwrap();
        assert!(out.is_empty());
        assert_eq!(out.sample_rate(), 48_000);
    }

    #[test]
    fn invalid_target_rate_is_rejected() {
        let input = AudioBuffer::silence(48_000, 1, 16).unwrap();
        assert!(matches!(
            resample(&input, 0),
            Err(AudioError::InvalidArgument(_))
        ));
    }

    #[test]
    fn dc_and_silence_are_preserved_at_edges_and_interior() {
        let frames = 1001;
        let dc = AudioBuffer::stereo(
            44_100,
            (0..frames).flat_map(|_| [0.5_f32, -0.25]).collect(),
        )
        .unwrap();
        let up = resample(&dc, 48_000).unwrap();
        for frame in 0..up.frames() {
            let l = up.samples()[frame * 2];
            let r = up.samples()[frame * 2 + 1];
            assert!((l - 0.5).abs() < 1e-4, "L {l} at frame {frame}");
            assert!((r + 0.25).abs() < 1e-4, "R {r} at frame {frame}");
        }

        let down = resample(&dc, 22_050).unwrap();
        for frame in 0..down.frames() {
            let l = down.samples()[frame * 2];
            let r = down.samples()[frame * 2 + 1];
            assert!((l - 0.5).abs() < 1e-4, "L {l} at frame {frame}");
            assert!((r + 0.25).abs() < 1e-4, "R {r} at frame {frame}");
        }

        let silence = AudioBuffer::silence(48_000, 2, 256).unwrap();
        let out = resample(&silence, 44_100).unwrap();
        assert!(out.samples().iter().all(|&v| v == 0.0));
    }

    #[test]
    fn upsampling_preserves_sine_with_high_snr() {
        let input = sine_buffer(440.0, 44_100, 11_025, 0.7); // 0.25 s
        let output = resample(&input, 48_000).unwrap();
        let snr = interior_snr_db(&input, &output, 440.0, 96);
        assert!(snr > 65.0, "44.1k->48k SNR too low: {snr:.1} dB");
    }

    #[test]
    fn downsampling_preserves_passband_and_suppresses_aliases() {
        // Passband: 1 kHz at 96 kHz -> 48 kHz.
        let pass = sine_buffer(1_000.0, 96_000, 9_600, 0.8); // 0.1 s
        let out_pass = resample(&pass, 48_000).unwrap();
        assert_eq!(out_pass.frames(), 4_800);
        let margin = 128;
        let expected_rms = 0.8 / 2.0_f64.sqrt();
        let rms = (out_pass.samples()[margin..out_pass.frames() - margin]
            .iter()
            .map(|&v| (v as f64) * (v as f64))
            .sum::<f64>()
            / (out_pass.frames() - margin * 2) as f64)
            .sqrt();
        assert!(
            (rms - expected_rms).abs() < 0.005,
            "passband RMS {rms} vs {expected_rms}"
        );

        // Stopband: 30 kHz is above the 24 kHz Nyquist of the 48 kHz target and
        // must not fold back as an 18 kHz alias.
        let stop = sine_buffer(30_000.0, 96_000, 9_600, 0.8);
        let out_stop = resample(&stop, 48_000).unwrap();
        let alias_rms = (out_stop.samples()[margin..out_stop.frames() - margin]
            .iter()
            .map(|&v| (v as f64) * (v as f64))
            .sum::<f64>()
            / (out_stop.frames() - margin * 2) as f64)
            .sqrt();
        assert!(
            alias_rms < 0.001,
            "above-Nyquist tone was not suppressed: RMS {alias_rms}"
        );
    }

    #[test]
    fn roundtrip_44k_48k_44k_has_high_snr() {
        let input = sine_buffer(440.0, 44_100, 8_820, 0.7); // 0.2 s
        let up = resample(&input, 48_000).unwrap();
        let back = resample(&up, 44_100).unwrap();
        assert_eq!(back.frames(), input.frames());
        let margin = 96;
        let mut signal = 0.0_f64;
        let mut noise = 0.0_f64;
        for n in margin..back.frames() - margin {
            let ideal = input.samples()[n] as f64;
            let err = ideal - back.samples()[n] as f64;
            signal += ideal * ideal;
            noise += err * err;
        }
        let snr = 10.0 * (signal / noise.max(1e-30)).log10();
        assert!(snr > 50.0, "44.1->48->44.1 SNR too low: {snr:.1} dB");
    }

    #[test]
    fn result_is_deterministic_and_channels_are_independent() {
        let input = AudioBuffer::stereo(
            44_100,
            (0..511)
                .flat_map(|i| {
                    let t = i as f32 / 44_100.0;
                    [
                        (0.6 * (2.0 * std::f32::consts::PI * 220.0 * t).sin()) as f32,
                        (-0.3 * (2.0 * std::f32::consts::PI * 660.0 * t).sin()) as f32,
                    ]
                })
                .collect(),
        )
        .unwrap();
        let a = resample(&input, 48_000).unwrap();
        let b = resample(&input, 48_000).unwrap();
        assert_eq!(a, b);

        // Mixing left and right before resampling must equal mixing after.
        let left = AudioBuffer::mono(
            44_100,
            input.samples().iter().step_by(2).copied().collect(),
        )
        .unwrap();
        let right = AudioBuffer::mono(
            44_100,
            input.samples().iter().skip(1).step_by(2).copied().collect(),
        )
        .unwrap();
        let left_up = resample(&left, 48_000).unwrap();
        let right_up = resample(&right, 48_000).unwrap();
        assert_eq!(a.frames(), left_up.frames());
        for (frame, &interleaved) in a.samples().iter().enumerate() {
            let expected = if frame % 2 == 0 {
                left_up.samples()[frame / 2]
            } else {
                right_up.samples()[frame / 2]
            };
            assert_eq!(interleaved, expected);
        }
    }
}
