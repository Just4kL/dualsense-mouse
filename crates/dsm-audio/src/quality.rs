//! Audio quality measurements for QA and integration gates (v0.2.0-alpha.1).
//!
//! This module is dependency-free and deterministic. It provides:
//!
//! - [`true_peak_4x`]: 4x oversampled inter-sample peak estimate;
//! - [`integrated_lufs`]: ITU-R BS.1770-style K-weighted, gated integrated
//!   loudness (400 ms blocks, 75% overlap, -70 LUFS absolute gate and -10 LU
//!   relative gate);
//! - [`detect_clicks`]: transport/loop discontinuity detector (large isolated
//!   sample-to-sample steps);
//! - [`spectral_metrics`]: FFT-based fundamental/THD/non-harmonic (aliasing)
//!   analysis of a steady periodic tone;
//! - [`snr_db`]: signal-to-noise ratio between a reference and a test signal;
//! - [`measure`]: a summary of peak, true-peak, RMS, DC, loudness and clicks.
//!
//! These are engineering probes, not a replacement for listening tests.

use crate::buffer::AudioBuffer;
use crate::error::{AudioError, Result};
use crate::fft::fft_radix2;
use crate::interpolate;

/// Factor by which the true-peak detector oversamples the signal.
pub const TRUE_PEAK_OVERSAMPLE: usize = interpolate::TRUE_PEAK_FACTOR;
/// Block length for integrated loudness (ITU-R BS.1770, 400 ms).
const LOUDNESS_BLOCK_SECONDS: f64 = 0.4;
/// Block overlap step (100 ms, i.e. 75% overlap).
const LOUDNESS_STEP_SECONDS: f64 = 0.1;
/// Absolute gate in LUFS.
const LOUDNESS_ABSOLUTE_GATE: f64 = -70.0;
/// Relative gate offset in LU below the absolute-gated mean.
const LOUDNESS_RELATIVE_GATE: f64 = -10.0;
/// Window radius for the local step baseline in the click detector.
const CLICK_WINDOW: usize = 32;
/// A step below this absolute magnitude is never counted as a click.
const CLICK_MIN_STEP: f64 = 0.25;
/// A click must exceed the local mean step by this factor...
const CLICK_RATIO: f64 = 6.0;
/// ...plus this absolute margin (protects quiet/noisy material).
const CLICK_FLOOR: f64 = 0.02;

/// 4x oversampled true-peak estimate of a buffer (maximum reconstructed
/// magnitude across channels, including the base-rate samples). Returns `0.0`
/// for an empty buffer.
pub fn true_peak_4x(buffer: &AudioBuffer) -> f32 {
    if buffer.frames() == 0 {
        return 0.0;
    }
    interpolate::true_peak(buffer.samples(), buffer.channels() as usize) as f32
}

// ---------------------------------------------------------------------------
// Click / discontinuity detector
// ---------------------------------------------------------------------------

/// Result of [`detect_clicks`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ClickReport {
    /// Number of isolated large steps detected.
    pub click_count: usize,
    /// Largest sample-to-sample step in the buffer.
    pub max_step: f32,
    /// Frame index where `max_step` occurs (`0` for buffers with < 2 frames).
    pub max_step_frame: usize,
    /// Largest `step / (local mean step + floor)` ratio among detected clicks.
    pub max_click_ratio: f32,
}

/// Detects isolated large sample-to-sample steps (hard cuts, abrupt seeks,
/// un-faded loop boundaries) in a buffer.
///
/// A frame is counted as a click when its maximum channel-to-channel step
/// exceeds `0.25` and is more than `6x` the mean step in a ±32-frame window
/// plus `0.02`. This deliberately simple detector is meant for transport and
/// splice tests on sustained signals; it is not a general musical transient
/// classifier. Smooth envelopes of a few milliseconds never trigger it.
pub fn detect_clicks(buffer: &AudioBuffer) -> ClickReport {
    let frames = buffer.frames();
    if frames < 2 {
        return ClickReport {
            click_count: 0,
            max_step: 0.0,
            max_step_frame: 0,
            max_click_ratio: 0.0,
        };
    }
    let channels = buffer.channels() as usize;
    let samples = buffer.samples();
    let mut steps = vec![0.0_f64; frames];
    let mut max_step = 0.0_f64;
    let mut max_step_frame = 0_usize;
    for frame in 1..frames {
        let mut step = 0.0_f64;
        for channel in 0..channels {
            let current = samples[frame * channels + channel] as f64;
            let previous = samples[(frame - 1) * channels + channel] as f64;
            step = step.max((current - previous).abs());
        }
        steps[frame] = step;
        if step > max_step {
            max_step = step;
            max_step_frame = frame;
        }
    }

    let mut prefix = vec![0.0_f64; frames + 1];
    for frame in 0..frames {
        prefix[frame + 1] = prefix[frame] + steps[frame];
    }
    let mut click_count = 0_usize;
    let mut max_click_ratio = 0.0_f64;
    for frame in 1..frames {
        let step = steps[frame];
        if step <= CLICK_MIN_STEP {
            continue;
        }
        let start = frame.saturating_sub(CLICK_WINDOW).max(1);
        let end = (frame + CLICK_WINDOW).min(frames - 1);
        if end <= start {
            continue;
        }
        let neighbors = (end - start) as f64; // count excluding `frame` itself
        let mean = (prefix[end + 1] - prefix[start] - step) / neighbors;
        let threshold = CLICK_RATIO * mean + CLICK_FLOOR;
        if step > threshold {
            click_count += 1;
            let ratio = step / (mean + 1.0e-12);
            if ratio > max_click_ratio {
                max_click_ratio = ratio;
            }
        }
    }

    ClickReport {
        click_count,
        max_step: max_step as f32,
        max_step_frame,
        max_click_ratio: max_click_ratio as f32,
    }
}

// ---------------------------------------------------------------------------
// Integrated loudness (ITU-R BS.1770-style)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct Biquad {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
}

impl Biquad {
    /// High-shelf stage of the BS.1770 K-weighting filter (de Man parameter
    /// form; coefficients match the published 48 kHz values to f32 precision).
    fn high_shelf(sample_rate: f64, f0: f64, q: f64, gain_db: f64) -> Self {
        let k = (std::f64::consts::PI * f0 / sample_rate).tan();
        let vh = 10.0_f64.powf(gain_db / 20.0);
        // 0.4996667741545416 ~= 1/2; kept explicit to match the published
        // K-weighting parameterization.
        let vb = vh.powf(0.499_666_774_154_541_6);
        let k2 = k * k;
        let a0 = 1.0 + k / q + k2;
        Self {
            b0: ((vh + vb * k / q + k2) / a0) as f32,
            b1: (2.0 * (k2 - vh) / a0) as f32,
            b2: ((vh - vb * k / q + k2) / a0) as f32,
            a1: (2.0 * (k2 - 1.0) / a0) as f32,
            a2: ((1.0 - k / q + k2) / a0) as f32,
        }
    }

    /// Second-order high-pass stage of the BS.1770 K-weighting filter. The
    /// published 48 kHz coefficients use numerator `[1, -2, 1]` while the
    /// denominator is normalized by `a0`, so the numerator is intentionally
    /// left unnormalized here to match the standard.
    fn high_pass(sample_rate: f64, f0: f64, q: f64) -> Self {
        let w0 = 2.0 * std::f64::consts::PI * f0 / sample_rate;
        let k = (w0 / 2.0).tan();
        let k2 = k * k;
        let a0 = 1.0 + k / q + k2;
        Self {
            b0: 1.0,
            b1: -2.0,
            b2: 1.0,
            a1: (2.0 * (k2 - 1.0) / a0) as f32,
            a2: ((1.0 - k / q + k2) / a0) as f32,
        }
    }

    /// Transposed direct-form II step; `state` holds `[z1, z2]`.
    #[inline]
    fn process(&self, x: f32, state: &mut [f32; 2]) -> f32 {
        let y = self.b0 * x + state[0];
        state[0] = self.b1 * x - self.a1 * y + state[1];
        state[1] = self.b2 * x - self.a2 * y;
        y
    }
}

/// K-weighting filters for a sample rate (ITU-R BS.1770 coefficients at
/// 48 kHz, generalized to other rates with the same analog prototypes).
fn k_weighting_filters(sample_rate: u32) -> [Biquad; 2] {
    let rate = sample_rate as f64;
    [
        Biquad::high_shelf(rate, 1681.974_450_955_533, 0.707_175_236_955_419_6, 3.999_843_853_973_347),
        Biquad::high_pass(rate, 38.135_470_876_024_44, 0.500_327_037_323_877_3),
    ]
}

fn gated_loudness(block_powers: &[f64]) -> Option<f64> {
    let mut above_absolute = Vec::new();
    for &energy in block_powers {
        if energy > 0.0 {
            let loudness = -0.691 + 10.0 * energy.log10();
            if loudness > LOUDNESS_ABSOLUTE_GATE {
                above_absolute.push(energy);
            }
        }
    }
    if above_absolute.is_empty() {
        return None;
    }
    let mean_abs = above_absolute.iter().sum::<f64>() / above_absolute.len() as f64;
    let relative_gate = -0.691 + 10.0 * mean_abs.log10() + LOUDNESS_RELATIVE_GATE;
    let mut gated_sum = 0.0_f64;
    let mut gated_count = 0_usize;
    for &energy in &above_absolute {
        let loudness = -0.691 + 10.0 * energy.log10();
        if loudness > relative_gate {
            gated_sum += energy;
            gated_count += 1;
        }
    }
    if gated_count == 0 {
        return None;
    }
    let mean_gated = gated_sum / gated_count as f64;
    Some(-0.691 + 10.0 * mean_gated.log10())
}

/// Streaming BS.1770-style loudness meter used by [`integrated_lufs`] and by
/// the MIDI/SPU renderers' statistics. Memory is one ring buffer of
/// `400 ms` energies (about 150 KiB at 48 kHz), independent of track length.
pub(crate) struct LoudnessMeter {
    filters: [Biquad; 2],
    channels: usize,
    states: [[[f32; 2]; 2]; 2],
    block_frames: usize,
    step_frames: usize,
    ring: Vec<f64>,
    ring_pos: usize,
    filled: usize,
    rolling_sum: f64,
    frames_since_block: usize,
    block_powers: Vec<f64>,
    // Fast path for rates where the 400 ms block is exactly four 100 ms hops
    // (44.1 kHz, 48 kHz, 8 kHz, 96 kHz, ...): accumulate hop energies instead
    // of maintaining a per-sample ring buffer.
    fast_hops: bool,
    hop_frames: usize,
    hop_sum: f64,
    hop_ring: [f64; 4],
    hop_pos: usize,
    hop_count: usize,
}

impl LoudnessMeter {
    pub(crate) fn new(sample_rate: u32, channels: usize) -> Self {
        let rate = sample_rate.max(1);
        let block_frames = ((LOUDNESS_BLOCK_SECONDS * rate as f64).round() as usize).max(1);
        let step_frames = ((LOUDNESS_STEP_SECONDS * rate as f64).round() as usize).max(1);
        let channels = channels.clamp(1, 2);
        let fast_hops = block_frames == step_frames.saturating_mul(4);
        Self {
            filters: k_weighting_filters(rate),
            channels,
            states: [[[0.0; 2]; 2]; 2],
            block_frames,
            step_frames,
            ring: if fast_hops { Vec::new() } else { vec![0.0; block_frames] },
            ring_pos: 0,
            filled: 0,
            rolling_sum: 0.0,
            frames_since_block: 0,
            block_powers: Vec::new(),
            fast_hops,
            hop_frames: 0,
            hop_sum: 0.0,
            hop_ring: [0.0; 4],
            hop_pos: 0,
            hop_count: 0,
        }
    }

    #[inline]
    pub(crate) fn process_frame(&mut self, left: f32, right: f32) {
        let filters = self.filters;
        let z0 = {
            let y0 = filters[0].process(left, &mut self.states[0][0]);
            filters[1].process(y0, &mut self.states[0][1])
        };
        let weighted = if self.channels > 1 {
            let y1 = filters[0].process(right, &mut self.states[1][0]);
            let z1 = filters[1].process(y1, &mut self.states[1][1]);
            (z0 as f64) * (z0 as f64) + (z1 as f64) * (z1 as f64)
        } else {
            (z0 as f64) * (z0 as f64)
        };
        if self.fast_hops {
            self.hop_sum += weighted;
            self.hop_frames += 1;
            if self.hop_frames >= self.step_frames {
                self.hop_frames = 0;
                self.hop_ring[self.hop_pos] = self.hop_sum;
                self.hop_sum = 0.0;
                self.hop_pos = if self.hop_pos == 3 { 0 } else { self.hop_pos + 1 };
                if self.hop_count < 4 {
                    self.hop_count += 1;
                }
                if self.hop_count == 4 {
                    let total = self.hop_ring[0]
                        + self.hop_ring[1]
                        + self.hop_ring[2]
                        + self.hop_ring[3];
                    self.block_powers
                        .push(total / self.block_frames as f64);
                }
            }
        } else {
            let slot = self.ring_pos;
            self.rolling_sum += weighted - self.ring[slot];
            self.ring[slot] = weighted;
            let next = slot + 1;
            self.ring_pos = if next >= self.block_frames { 0 } else { next };
            if self.filled < self.block_frames {
                self.filled += 1;
            }
            self.frames_since_block += 1;
            if self.filled == self.block_frames && self.frames_since_block >= self.step_frames {
                self.block_powers
                    .push(self.rolling_sum / self.block_frames as f64);
                self.frames_since_block = 0;
            }
        }
    }

    pub(crate) fn finish(self) -> Option<f64> {
        gated_loudness(&self.block_powers)
    }
}

/// Integrated loudness in LUFS (ITU-R BS.1770-style: K-weighting, 400 ms
/// blocks with 75% overlap, -70 LUFS absolute gate, -10 LU relative gate).
///
/// Mono and stereo buffers are supported (both channels have weight 1.0).
/// Returns `None` when the buffer is shorter than 400 ms or when every block
/// falls below the absolute gate (e.g. silence).
pub fn integrated_lufs(buffer: &AudioBuffer) -> Option<f64> {
    let frames = buffer.frames();
    let channels = buffer.channels() as usize;
    let mut meter = LoudnessMeter::new(buffer.sample_rate(), channels);
    let samples = buffer.samples();
    for frame in 0..frames {
        let left = samples[frame * channels];
        let right = if channels > 1 {
            samples[frame * channels + 1]
        } else {
            0.0
        };
        meter.process_frame(left, right);
    }
    meter.finish()
}

// ---------------------------------------------------------------------------
// FFT and spectral analysis
// ---------------------------------------------------------------------------

/// Spectral analysis result of a steady periodic tone.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SpectralMetrics {
    /// FFT size used for the analysis (power of two, up to 65536 frames).
    pub fft_size: usize,
    /// Requested fundamental frequency in Hz (harmonics are tracked at exact
    /// multiples of it, not at rounded-bin multiples).
    pub fundamental_hz: f64,
    /// Estimated fundamental peak amplitude in dBFS (Hann-window coherent
    /// gain compensated; approximate for off-bin frequencies).
    pub fundamental_dbfs: f64,
    /// Total harmonic distortion: RMS of harmonics 2..N relative to the
    /// fundamental, in percent.
    pub thd_percent: f64,
    /// Non-harmonic energy relative to total AC energy, in dB (the aliasing
    /// metric for synthesized tones; lower is better).
    pub non_harmonic_db: f64,
}

/// Analyzes a steady periodic tone: fundamental level, THD and the fraction of
/// energy that falls outside integer harmonics of `fundamental_hz`.
///
/// The first `fft_size` frames (largest power of two `<= min(frames, 65536)`,
/// at least 256) of channel 0 are Blackman-Harris-windowed and transformed.
/// Energy within ±6 bins of exact multiples of `fundamental_hz` counts as
/// harmonic; everything else above DC counts as non-harmonic (aliasing for a
/// clean synthesized tone).
pub fn spectral_metrics(buffer: &AudioBuffer, fundamental_hz: f64) -> Result<SpectralMetrics> {
    let rate = buffer.sample_rate() as f64;
    if !fundamental_hz.is_finite() || fundamental_hz <= 0.0 {
        return Err(AudioError::InvalidArgument(format!(
            "fundamental frequency must be finite and positive, got {fundamental_hz}"
        )));
    }
    if fundamental_hz >= rate / 2.0 {
        return Err(AudioError::InvalidArgument(format!(
            "fundamental {fundamental_hz} Hz must be below Nyquist ({} Hz)",
            rate / 2.0
        )));
    }
    let frames = buffer.frames();
    let limit = frames.min(65_536);
    let mut fft_size = 1_usize;
    while fft_size * 2 <= limit {
        fft_size *= 2;
    }
    if fft_size < 256 {
        return Err(AudioError::InvalidArgument(format!(
            "spectral analysis needs at least 256 frames, got {frames}"
        )));
    }
    let central_bin = (fundamental_hz * fft_size as f64 / rate).round() as usize;
    if central_bin == 0 || central_bin >= fft_size / 2 {
        return Err(AudioError::InvalidArgument(format!(
            "fundamental {fundamental_hz} Hz is not resolvable with FFT size {fft_size}"
        )));
    }

    let channels = buffer.channels() as usize;
    let samples = buffer.samples();
    let mut re = vec![0.0_f64; fft_size];
    let mut im = vec![0.0_f64; fft_size];
    // 4-term Blackman-Harris window: sidelobes below -92 dB, main lobe ±4
    // bins. Its low leakage is what makes a meaningful aliasing metric.
    const BH_A0: f64 = 0.358_75;
    const BH_A1: f64 = 0.488_29;
    const BH_A2: f64 = 0.141_28;
    const BH_A3: f64 = 0.011_68;
    let mut window_sq_sum = 0.0_f64;
    for (n, slot) in re.iter_mut().enumerate() {
        let angle = 2.0 * std::f64::consts::PI * n as f64 / (fft_size - 1) as f64;
        let window = BH_A0 - BH_A1 * angle.cos() + BH_A2 * (2.0 * angle).cos()
            - BH_A3 * (3.0 * angle).cos();
        window_sq_sum += window * window;
        *slot = samples[n * channels] as f64 * window;
    }
    fft_radix2(&mut re, &mut im);

    let half = fft_size / 2;
    let power: Vec<f64> = (0..=half).map(|bin| re[bin] * re[bin] + im[bin] * im[bin]).collect();
    let total_ac: f64 = power[1..=half].iter().sum();
    if total_ac <= 1.0e-30 {
        return Err(AudioError::InvalidArgument(
            "spectral analysis requires a non-silent signal".into(),
        ));
    }

    // ±6 bins covers the whole 8-bin-wide Blackman-Harris main lobe even for
    // off-bin fundamentals.
    const GROUP_RADIUS: usize = 6;
    let mut harmonic_mask = vec![false; half + 1];
    let mut fundamental_power = 0.0_f64;
    let mut harmonics_power = 0.0_f64;
    let fundamental_bins = fundamental_hz * fft_size as f64 / rate;
    let mut harmonic = 1_usize;
    loop {
        // Track the exact harmonic frequency, not the rounded fundamental
        // bin times the harmonic number: a small rounding error would drift
        // out of the ±6-bin group at high harmonics.
        let center = (fundamental_bins * harmonic as f64).round() as usize;
        if center > half + GROUP_RADIUS {
            break;
        }
        let start = center.saturating_sub(GROUP_RADIUS).max(1);
        let end = (center + GROUP_RADIUS).min(half);
        let mut group = 0.0_f64;
        for bin in start..=end {
            if !harmonic_mask[bin] {
                harmonic_mask[bin] = true;
                group += power[bin];
            }
        }
        if harmonic == 1 {
            fundamental_power = group;
        } else {
            harmonics_power += group;
        }
        harmonic += 1;
        // Avoid unbounded loops for degenerate fundamentals; harmonics above
        // 24 are inaudible/harmless for this metric.
        if harmonic > 64 {
            break;
        }
    }
    if fundamental_power <= 0.0 {
        return Err(AudioError::InvalidArgument(
            "fundamental has no measurable energy".into(),
        ));
    }
    let harmonic_total = fundamental_power + harmonics_power;
    let alias_power = (total_ac - harmonic_total).max(0.0);
    let non_harmonic_db = if alias_power <= 0.0 {
        -120.0
    } else {
        10.0 * (alias_power / total_ac).log10()
    };
    let thd_percent = (harmonics_power / fundamental_power).sqrt() * 100.0;

    // Parseval for the windowed fundamental group:
    // group_power = N * A^2 / 4 * sum(w^2), so A = sqrt(4 * group_power / (N * sum(w^2))).
    let amplitude =
        (4.0 * fundamental_power / (fft_size as f64 * window_sq_sum)).sqrt();
    let fundamental_dbfs = if amplitude > 0.0 {
        20.0 * amplitude.log10()
    } else {
        -120.0
    };

    Ok(SpectralMetrics {
        fft_size,
        fundamental_hz,
        fundamental_dbfs,
        thd_percent,
        non_harmonic_db,
    })
}

/// Signal-to-noise ratio in dB between a reference and a test signal:
/// `10 log10(sum(ref^2) / sum((ref - test)^2))`. Returns `None` when the
/// lengths differ, are empty, or the reference is silent; a noiseless match
/// returns `Some(120.0)` (capped).
pub fn snr_db(reference: &[f32], test: &[f32]) -> Option<f64> {
    if reference.is_empty() || reference.len() != test.len() {
        return None;
    }
    let mut signal = 0.0_f64;
    let mut noise = 0.0_f64;
    for (&r, &t) in reference.iter().zip(test) {
        let r = r as f64;
        let d = r - t as f64;
        signal += r * r;
        noise += d * d;
    }
    if signal <= 1.0e-30 {
        return None;
    }
    if noise <= 1.0e-30 {
        return Some(120.0);
    }
    Some((10.0 * (signal / noise).log10()).min(120.0))
}

/// Summary of objective signal quality metrics for a buffer.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct QualityMetrics {
    /// Number of frames analyzed.
    pub frames: usize,
    /// Sample peak magnitude (linear).
    pub sample_peak: f32,
    /// 4x oversampled true-peak estimate (linear).
    pub true_peak_4x: f32,
    /// RMS level in dBFS (`-120.0` for silence).
    pub rms_dbfs: f64,
    /// ITU-R BS.1770-style integrated loudness, when the buffer is long enough.
    pub integrated_lufs: Option<f64>,
    /// DC offset of the left channel (or mono channel).
    pub dc_offset_left: f32,
    /// DC offset of the right channel (`0.0` for mono).
    pub dc_offset_right: f32,
    /// Number of isolated hard steps from [`detect_clicks`].
    pub click_count: usize,
    /// Largest sample-to-sample step.
    pub max_step: f32,
}

/// Computes [`QualityMetrics`] for a buffer.
pub fn measure(buffer: &AudioBuffer) -> QualityMetrics {
    let frames = buffer.frames();
    let channels = buffer.channels() as usize;
    let samples = buffer.samples();
    let mut dc_left = 0.0_f64;
    let mut dc_right = 0.0_f64;
    if frames > 0 {
        for frame in 0..frames {
            dc_left += samples[frame * channels] as f64;
            dc_right += if channels > 1 {
                samples[frame * channels + 1] as f64
            } else {
                0.0
            };
        }
        dc_left /= frames as f64;
        dc_right /= frames as f64;
    }
    let rms = buffer.rms() as f64;
    let rms_dbfs = if rms > 0.0 {
        20.0 * rms.log10()
    } else {
        -120.0
    };
    let clicks = detect_clicks(buffer);
    QualityMetrics {
        frames,
        sample_peak: buffer.peak(),
        true_peak_4x: true_peak_4x(buffer),
        rms_dbfs,
        integrated_lufs: integrated_lufs(buffer),
        dc_offset_left: dc_left as f32,
        dc_offset_right: dc_right as f32,
        click_count: clicks.click_count,
        max_step: clicks.max_step,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine_buffer(rate: u32, frequency: f64, amplitude: f64, seconds: f64) -> AudioBuffer {
        let frames = (rate as f64 * seconds).round() as usize;
        let mut samples = Vec::with_capacity(frames * 2);
        for n in 0..frames {
            let t = n as f64 / rate as f64;
            let value = (amplitude * (2.0 * std::f64::consts::PI * frequency * t).sin()) as f32;
            samples.push(value);
            samples.push(value);
        }
        AudioBuffer::stereo(rate, samples).unwrap()
    }

    #[test]
    fn true_peak_finds_quarter_rate_inter_sample_peak() {
        // 12 kHz at 48 kHz, 45 degrees, under a smooth sin^2 envelope so the
        // buffer starts and ends at zero: samples peak at ~0.7071 while the
        // waveform between samples reaches ~1.0 around the center.
        let rate = 48_000_u32;
        let frames = 480_usize;
        let mut samples = Vec::with_capacity(frames);
        for n in 0..frames {
            let t = n as f64 / rate as f64;
            let envelope = (std::f64::consts::PI * n as f64 / (frames - 1) as f64)
                .sin()
                .powi(2);
            let v = envelope
                * (std::f64::consts::FRAC_PI_4
                    + 2.0 * std::f64::consts::PI * 12_000.0 * t)
                    .sin();
            samples.push(v as f32);
        }
        let buffer = AudioBuffer::mono(rate, samples).unwrap();
        assert!((buffer.peak() - std::f32::consts::FRAC_1_SQRT_2).abs() < 1e-4);
        let tp = true_peak_4x(&buffer);
        assert!((tp - 1.0).abs() < 0.01, "true peak {tp}");
        assert!(tp > buffer.peak() + 0.25);
        assert_eq!(true_peak_4x(&AudioBuffer::silence(rate, 2, 0).unwrap()), 0.0);
    }

    #[test]
    fn k_weighting_matches_itu_coefficients_at_48k() {
        let filters = k_weighting_filters(48_000);
        let shelf = filters[0];
        assert!((shelf.b0 as f64 - 1.535_124_859_586_97).abs() < 1e-5, "b0 {}", shelf.b0);
        assert!((shelf.b1 as f64 + 2.691_696_189_406_38).abs() < 1e-5, "b1 {}", shelf.b1);
        assert!((shelf.b2 as f64 - 1.198_392_810_852_85).abs() < 1e-5, "b2 {}", shelf.b2);
        assert!((shelf.a1 as f64 + 1.690_659_293_182_41).abs() < 1e-5, "a1 {}", shelf.a1);
        assert!((shelf.a2 as f64 - 0.732_480_774_215_85).abs() < 1e-5, "a2 {}", shelf.a2);
        let hp = filters[1];
        assert_eq!(hp.b0, 1.0);
        assert_eq!(hp.b1, -2.0);
        assert_eq!(hp.b2, 1.0);
        assert!((hp.a1 as f64 + 1.990_047_454_833_98).abs() < 1e-5, "hp a1 {}", hp.a1);
        assert!((hp.a2 as f64 - 0.990_072_250_366_21).abs() < 1e-5, "hp a2 {}", hp.a2);
    }

    #[test]
    fn lufs_calibrates_to_minus_23_for_stereo_997hz_at_minus_23_dbfs() {
        let amplitude = 10.0_f64.powf(-23.0 / 20.0);
        let buffer = sine_buffer(48_000, 997.0, amplitude, 2.0);
        let lufs = integrated_lufs(&buffer).expect("2 s tone has loudness");
        assert!((lufs + 23.0).abs() < 0.1, "expected -23 LUFS, got {lufs}");
        // Too short and silent buffers have no gated loudness.
        assert_eq!(integrated_lufs(&sine_buffer(48_000, 997.0, amplitude, 0.2)), None);
        assert_eq!(integrated_lufs(&AudioBuffer::silence(48_000, 2, 48_000).unwrap()), None);
    }

    #[test]
    fn click_detector_separates_hard_cuts_from_short_fades() {
        let rate = 48_000_u32;
        // Hard cut: 0.5 for 2400 frames, then zero -> one click.
        let mut hard = vec![0.5_f32; 2400];
        hard.extend(std::iter::repeat_n(0.0_f32, 2400));
        let hard = AudioBuffer::mono(rate, hard).unwrap();
        let report = detect_clicks(&hard);
        assert_eq!(report.click_count, 1, "{report:?}");
        assert!((report.max_step - 0.5).abs() < 1e-6);

        // 5 ms linear fade-out (240 frames) -> no click.
        let mut faded = vec![0.5_f32; 2400];
        for i in 0..240 {
            faded.push((0.5 * (1.0 - (i + 1) as f32 / 240.0)).max(0.0));
        }
        faded.extend(std::iter::repeat_n(0.0_f32, 2400));
        let faded = AudioBuffer::mono(rate, faded).unwrap();
        let report = detect_clicks(&faded);
        assert_eq!(report.click_count, 0, "{report:?}");
        assert!(report.max_step < 0.01);
    }

    #[test]
    fn spectral_metrics_confirms_clean_sine_and_measures_tiny_noise() {
        let buffer = sine_buffer(48_000, 1000.0, 0.8, 1.0);
        let metrics = spectral_metrics(&buffer, 1000.0).unwrap();
        assert_eq!(metrics.fft_size, 32_768);
        // 1000 Hz falls between bins 682 and 683 at 48 kHz / 32768; harmonics
        // are still tracked at exact multiples of the requested frequency.
        assert_eq!(metrics.fft_size, 32_768);
        assert!((metrics.fundamental_hz - 1000.0).abs() < 1e-9);
        assert!((metrics.fundamental_dbfs + 1.94).abs() < 0.1, "{metrics:?}");
        assert!(metrics.thd_percent < 0.05, "{metrics:?}");
        assert!(metrics.non_harmonic_db < -80.0, "{metrics:?}");

        // A full-scale sine at 1000 Hz has 0.8 amplitude (-1.94 dBFS); with a
        // 3 kHz harmonic at -40 dB the THD should read about 1%.
        let rate = 48_000_u32;
        let frames = 48_000_usize;
        let mut samples = Vec::with_capacity(frames * 2);
        for n in 0..frames {
            let t = n as f64 / rate as f64;
            let v = (0.8 * (2.0 * std::f64::consts::PI * 1000.0 * t).sin()
                + 0.008 * (2.0 * std::f64::consts::PI * 3000.0 * t).sin()) as f32;
            samples.push(v);
            samples.push(v);
        }
        let with_h3 = AudioBuffer::stereo(rate, samples).unwrap();
        let metrics = spectral_metrics(&with_h3, 1000.0).unwrap();
        assert!((metrics.thd_percent - 1.0).abs() < 0.05, "{metrics:?}");
    }

    #[test]
    fn snr_db_and_measure_summary() {
        let reference = [0.5_f32, -0.5, 0.25, -0.25];
        let identical = snr_db(&reference, &reference);
        assert_eq!(identical, Some(120.0));
        let noisy = [0.6_f32, -0.5, 0.25, -0.25];
        let snr = snr_db(&reference, &noisy).unwrap();
        let expected = 10.0 * ((0.25 + 0.25 + 0.0625 + 0.0625_f32) / 0.01).log10() as f64;
        assert!((snr - expected).abs() < 1e-3, "{snr} vs {expected}");
        // Comparing against all zeros makes noise == signal, i.e. 0 dB SNR.
        assert_eq!(snr_db(&reference, &[0.0; 4]), Some(0.0));
        assert_eq!(snr_db(&reference, &[0.0; 3]), None);
        assert_eq!(snr_db(&[], &[]), None);

        let buffer = sine_buffer(48_000, 1000.0, 0.5, 1.0);
        let summary = measure(&buffer);
        assert_eq!(summary.frames, 48_000);
        assert!((summary.sample_peak - 0.5).abs() < 1e-3);
        assert!(summary.true_peak_4x >= summary.sample_peak - 1e-6);
        assert!(summary.integrated_lufs.is_some());
        assert_eq!(summary.click_count, 0);
        assert!(summary.dc_offset_left.abs() < 1e-3);
    }
}
