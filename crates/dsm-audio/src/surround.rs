//! ITU-R BS.775 5.1 surround (Step 4, 0.2.14-beta.3).
//!
//! Channel order is `FL, FR, FC, LFE, BL, BR` (WAVE channel mask `0x003F`).
//! The module is dependency-free and deterministic:
//!
//! - [`SurroundBuffer`]: six-channel `f32` buffer with validation, sample and
//!   4x true-peak measurement;
//! - [`upmix_stereo_to_51`] / [`upmix_mono_to_51`]: correlation-driven centre
//!   (20 ms window), decorrelated surround side (HP/LP, 12 ms delay, extra
//!   delay/allpass), coherent ambient bleed and an 80 Hz LFE low band;
//! - [`apply_bass_management`]: LR4 crossover with configurable routing,
//!   LFE low-pass <= 120 Hz and `Add`/`Replace`/`Keep` LFE modes;
//! - [`ObjectPanner`] / [`render_objects_51`]: constant-power object panning
//!   to the five main speakers, distance air LP, optional LFE send;
//! - [`downmix_51_to_stereo`]: ITU-style `-3.01 dB` centre/surround downmix
//!   with optional surround delay and LFE, mastered by `Limiter::safe_master`;
//! - [`Limiter::process_surround`]: one linked gain envelope across 6 channels;
//! - [`measure_51`] / [`validate_surround_51`]: BS.1770 loudness with surround
//!   weights (FL/FR/FC = 1.0, BL/BR = 1.41, LFE = 0), peaks, DC, clicks,
//!   L/R correlation and LFE > 180 Hz attenuation;
//! - [`encode_wav_51`] / [`write_wav_51_file`] / [`read_wav_51_file`]:
//!   `WAVE_FORMAT_EXTENSIBLE` 6-channel WAV (F32 or 24-bit TPDF PCM) with a
//!   40-byte `fmt `, `fact` chunk, 80-byte header and `dwChannelMask = 0x3F`;
//! - [`render_song_51`]: raw Song Engine loop → upmix → linked limiter →
//!   metrics/validation.

use std::fs;
use std::path::Path;

use crate::buffer::AudioBuffer;
use crate::error::{AudioError, Result};
use crate::interpolate;
use crate::limiter::Limiter;
use crate::song::Song;

/// Channel count of a 5.1 stream.
pub const SURROUND_51_CHANNELS: usize = 6;
/// WAVE channel mask: FL (bit 0) | FR (1) | FC (2) | LFE (3) | BL (4) | BR (5).
pub const WAVE_CHANNEL_MASK_51: u32 = 0x003F;
/// Maximum LFE bandwidth (Hz).
pub const LFE_MAX_BANDWIDTH_HZ: f32 = 120.0;
/// Upper limit for a validated 5.1 master (4x true peak and sample peak).
pub const SURROUND_MAX_TRUE_PEAK: f32 = 0.95;
/// Highest accepted LFE energy above 180 Hz, in dB relative to total LFE.
pub const LFE_HF_LIMIT_DB: f32 = -20.0;
/// RMS of LFE energy above 180 Hz below this level (-46 dBFS) is treated as
/// negligible by validation (e.g. a high-pitched source with no bass content).
pub const LFE_HF_MIN_RMS: f32 = 5.0e-3;
/// Largest WAV data payload accepted by [`read_wav_51`] (512 MiB).
pub const MAX_WAV51_DATA_BYTES: usize = 512 * 1024 * 1024;

/// ITU-R BS.775 5.1 channel indices (interleaved order).
#[repr(usize)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Channel51 {
    Fl = 0,
    Fr = 1,
    Fc = 2,
    Lfe = 3,
    Bl = 4,
    Br = 5,
}

impl Channel51 {
    pub const ALL: [Self; 6] = [
        Self::Fl,
        Self::Fr,
        Self::Fc,
        Self::Lfe,
        Self::Bl,
        Self::Br,
    ];

    pub const fn id(self) -> &'static str {
        match self {
            Self::Fl => "FL",
            Self::Fr => "FR",
            Self::Fc => "FC",
            Self::Lfe => "LFE",
            Self::Bl => "BL",
            Self::Br => "BR",
        }
    }
}

/// Layout label used in API/report JSON.
pub const SURROUND_51_LAYOUT: &str = "FL,FR,FC,LFE,BL,BR";

// ---------------------------------------------------------------------------
// SurroundBuffer
// ---------------------------------------------------------------------------

/// Six-channel interleaved `f32` buffer (`FL, FR, FC, LFE, BL, BR`).
#[derive(Clone, Debug, PartialEq)]
pub struct SurroundBuffer {
    sample_rate: u32,
    samples: Vec<f32>,
}

impl SurroundBuffer {
    /// Creates a validated buffer. Sample count must be a multiple of six and
    /// every sample must be finite; sample rate is `8..=192 kHz`.
    pub fn new(sample_rate: u32, samples: Vec<f32>) -> Result<Self> {
        if !(8_000..=192_000).contains(&sample_rate) {
            return Err(AudioError::InvalidArgument(format!(
                "surround sample rate {sample_rate} must be in 8000..=192000"
            )));
        }
        if samples.len() % SURROUND_51_CHANNELS != 0 {
            return Err(AudioError::InvalidArgument(format!(
                "interleaved sample count {} is not a multiple of {SURROUND_51_CHANNELS} channels",
                samples.len()
            )));
        }
        if let Some(index) = samples.iter().position(|s| !s.is_finite()) {
            return Err(AudioError::InvalidArgument(format!(
                "surround sample at index {index} is not finite"
            )));
        }
        Ok(Self {
            sample_rate,
            samples,
        })
    }

    /// Silent buffer with `frames` frames.
    pub fn silence(sample_rate: u32, frames: usize) -> Result<Self> {
        if !(8_000..=192_000).contains(&sample_rate) {
            return Err(AudioError::InvalidArgument(format!(
                "surround sample rate {sample_rate} must be in 8000..=192000"
            )));
        }
        let count = frames
            .checked_mul(SURROUND_51_CHANNELS)
            .ok_or_else(|| AudioError::TooLarge(format!("{frames} surround frames overflow")))?;
        let mut samples = Vec::new();
        samples
            .try_reserve_exact(count)
            .map_err(|_| AudioError::TooLarge(format!("cannot allocate {count} surround samples")))?;
        samples.resize(count, 0.0);
        Ok(Self {
            sample_rate,
            samples,
        })
    }

    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    pub fn channels(&self) -> usize {
        SURROUND_51_CHANNELS
    }

    pub fn samples(&self) -> &[f32] {
        &self.samples
    }

    pub fn into_samples(self) -> Vec<f32> {
        self.samples
    }

    pub fn frames(&self) -> usize {
        self.samples.len() / SURROUND_51_CHANNELS
    }

    pub fn is_empty(&self) -> bool {
        self.samples.is_empty()
    }

    pub fn duration_seconds(&self) -> f64 {
        self.frames() as f64 / self.sample_rate as f64
    }

    /// One frame as `[FL, FR, FC, LFE, BL, BR]`.
    pub fn frame(&self, index: usize) -> Option<[f32; 6]> {
        if index >= self.frames() {
            return None;
        }
        let base = index * SURROUND_51_CHANNELS;
        let mut out = [0.0_f32; 6];
        out.copy_from_slice(&self.samples[base..base + SURROUND_51_CHANNELS]);
        Some(out)
    }

    /// Largest absolute sample across all channels.
    pub fn peak(&self) -> f32 {
        self.samples.iter().fold(0.0_f32, |acc, s| acc.max(s.abs()))
    }

    /// 4x oversampled inter-sample true-peak estimate across all channels.
    pub fn true_peak_4x(&self) -> f32 {
        if self.frames() == 0 {
            return 0.0;
        }
        interpolate::true_peak(&self.samples, SURROUND_51_CHANNELS) as f32
    }

    /// RMS over all samples.
    pub fn rms(&self) -> f32 {
        if self.samples.is_empty() {
            return 0.0;
        }
        let sum: f64 = self
            .samples
            .iter()
            .map(|&s| (s as f64) * (s as f64))
            .sum();
        (sum / self.samples.len() as f64).sqrt() as f32
    }

    /// Peak of one channel.
    pub fn channel_peak(&self, channel: usize) -> f32 {
        self.samples
            .iter()
            .skip(channel)
            .step_by(SURROUND_51_CHANNELS)
            .fold(0.0_f32, |acc, s| acc.max(s.abs()))
    }

    /// RMS of one channel.
    pub fn channel_rms(&self, channel: usize) -> f32 {
        let frames = self.frames();
        if frames == 0 {
            return 0.0;
        }
        let sum: f64 = self
            .samples
            .iter()
            .skip(channel)
            .step_by(SURROUND_51_CHANNELS)
            .map(|&s| (s as f64) * (s as f64))
            .sum();
        (sum / frames as f64).sqrt() as f32
    }
}

// ---------------------------------------------------------------------------
// Small f64 biquads (LR4 crossovers, air LP, K-weighting)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug)]
struct Biquad {
    b0: f64,
    b1: f64,
    b2: f64,
    a1: f64,
    a2: f64,
}

impl Biquad {
    fn normalized(b0: f64, b1: f64, b2: f64, a0: f64, a1: f64, a2: f64) -> Self {
        Self {
            b0: b0 / a0,
            b1: b1 / a0,
            b2: b2 / a0,
            a1: a1 / a0,
            a2: a2 / a0,
        }
    }

    fn lowpass(sample_rate: f64, cutoff_hz: f64, q: f64) -> Self {
        let f0 = cutoff_hz.clamp(5.0, sample_rate * 0.45);
        let w0 = std::f64::consts::TAU * f0 / sample_rate;
        let (sn, cs) = w0.sin_cos();
        let alpha = sn / (2.0 * q);
        let b0 = (1.0 - cs) * 0.5;
        let b1 = 1.0 - cs;
        let b2 = b0;
        let a0 = 1.0 + alpha;
        let a1 = -2.0 * cs;
        let a2 = 1.0 - alpha;
        Self::normalized(b0, b1, b2, a0, a1, a2)
    }

    fn highpass(sample_rate: f64, cutoff_hz: f64, q: f64) -> Self {
        let f0 = cutoff_hz.clamp(5.0, sample_rate * 0.45);
        let w0 = std::f64::consts::TAU * f0 / sample_rate;
        let (sn, cs) = w0.sin_cos();
        let alpha = sn / (2.0 * q);
        let b0 = (1.0 + cs) * 0.5;
        let b1 = -(1.0 + cs);
        let b2 = b0;
        let a0 = 1.0 + alpha;
        let a1 = -2.0 * cs;
        let a2 = 1.0 - alpha;
        Self::normalized(b0, b1, b2, a0, a1, a2)
    }

    fn allpass(sample_rate: f64, center_hz: f64, q: f64) -> Self {
        let f0 = center_hz.clamp(5.0, sample_rate * 0.45);
        let w0 = std::f64::consts::TAU * f0 / sample_rate;
        let (sn, cs) = w0.sin_cos();
        let alpha = sn / (2.0 * q);
        Self::normalized(1.0 - alpha, -2.0 * cs, 1.0 + alpha, 1.0 + alpha, -2.0 * cs, 1.0 - alpha)
    }

    /// BS.1770 high-shelf stage (same prototype as `quality.rs`, f64).
    fn k_high_shelf(sample_rate: f64) -> Self {
        let f0 = 1681.974_450_955_533;
        let q = 0.707_175_236_955_419_6;
        let gain_db = 3.999_843_853_973_347;
        let k = (std::f64::consts::PI * f0 / sample_rate).tan();
        let vh = 10.0_f64.powf(gain_db / 20.0);
        let vb = vh.powf(0.499_666_774_154_541_6);
        let k2 = k * k;
        let a0 = 1.0 + k / q + k2;
        Self::normalized(
            vh + vb * k / q + k2,
            2.0 * (k2 - vh),
            vh - vb * k / q + k2,
            a0,
            2.0 * (k2 - 1.0),
            1.0 - k / q + k2,
        )
    }

    /// BS.1770 second high-pass stage; numerator stays `[1, -2, 1]`.
    fn k_high_pass(sample_rate: f64) -> Self {
        let f0 = 38.135_470_876_024_44;
        let q = 0.500_327_037_323_877_3;
        let k = (std::f64::consts::PI * f0 / sample_rate).tan();
        let k2 = k * k;
        let a0 = 1.0 + k / q + k2;
        Self::normalized(
            1.0,
            -2.0,
            1.0,
            a0,
            2.0 * (k2 - 1.0),
            1.0 - k / q + k2,
        )
    }

    #[inline]
    fn process(&self, x: f64, state: &mut [f64; 2]) -> f64 {
        let y = self.b0 * x + state[0];
        state[0] = self.b1 * x - self.a1 * y + state[1];
        state[1] = self.b2 * x - self.a2 * y;
        y
    }
}

fn q_lr() -> f64 {
    std::f64::consts::FRAC_1_SQRT_2
}

/// Cascaded LR4 low-pass applied to a mono array (returns a new vector).
fn lowpass4(input: &[f64], sample_rate: f64, cutoff_hz: f64) -> Vec<f64> {
    let b1 = Biquad::lowpass(sample_rate, cutoff_hz, q_lr());
    let b2 = Biquad::lowpass(sample_rate, cutoff_hz, q_lr());
    let mut s1 = [0.0; 2];
    let mut s2 = [0.0; 2];
    let mut out = Vec::with_capacity(input.len());
    for &x in input {
        let y = b1.process(x, &mut s1);
        out.push(b2.process(y, &mut s2));
    }
    out
}

fn highpass4(input: &[f64], sample_rate: f64, cutoff_hz: f64) -> Vec<f64> {
    let b1 = Biquad::highpass(sample_rate, cutoff_hz, q_lr());
    let b2 = Biquad::highpass(sample_rate, cutoff_hz, q_lr());
    let mut s1 = [0.0; 2];
    let mut s2 = [0.0; 2];
    let mut out = Vec::with_capacity(input.len());
    for &x in input {
        let y = b1.process(x, &mut s1);
        out.push(b2.process(y, &mut s2));
    }
    out
}

fn db_to_gain(db: f32) -> f64 {
    10.0_f64.powf(db as f64 / 20.0)
}

// ---------------------------------------------------------------------------
// Upmix
// ---------------------------------------------------------------------------

/// Rear-channel decorrelation strategy for the side signal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SurroundDecorr {
    /// `BL = +g_s·S_f`, `BR = -g_s·S_f` (opposite polarity, no extra delay).
    Off,
    /// `BR` uses a 9 ms delayed and polarity-inverted copy of the rear side.
    Delay,
    /// `BR` uses a polarity-inverted two-stage all-pass copy of the rear side.
    Allpass,
}

impl SurroundDecorr {
    pub const fn id(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Delay => "delay",
            Self::Allpass => "allpass",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "off" | "none" => Some(Self::Off),
            "delay" => Some(Self::Delay),
            "allpass" | "ap" => Some(Self::Allpass),
            _ => None,
        }
    }
}

impl Default for SurroundDecorr {
    fn default() -> Self {
        Self::Delay
    }
}

/// Parameters for stereo/mono → 5.1 upmixing.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SurroundUpmixSettings {
    /// Centre gain in dB (default `-3`).
    pub centre_gain_db: f32,
    /// Surround gain in dB (default `-3`).
    pub surround_gain_db: f32,
    /// Derive the centre amount from a sliding L/R correlation window.
    pub centre_from_correlation: bool,
    /// Correlation window length in ms (default `20`).
    pub correlation_window_ms: f32,
    /// Rear decorrelation mode (default [`SurroundDecorr::Delay`]).
    pub surround_mode: SurroundDecorr,
    /// Low-pass for the rear side signal (default `7000 Hz`).
    pub surround_lowpass_hz: f32,
    /// High-pass for the rear side signal (default `150 Hz`).
    pub surround_highpass_hz: f32,
    /// Coherent mid bleed into both rears, dB (default `-18`).
    pub ambient_bleed_db: f32,
    /// Fill LFE from the low band of `FL + FR + FC`.
    pub lfe_from_low_band: bool,
    /// LFE crossover in Hz (default `80`).
    pub lfe_crossover_hz: f32,
    /// LFE gain in dB (default `-6`).
    pub lfe_gain_db: f32,
}

impl Default for SurroundUpmixSettings {
    fn default() -> Self {
        Self {
            centre_gain_db: -3.0,
            surround_gain_db: -3.0,
            centre_from_correlation: true,
            correlation_window_ms: 20.0,
            surround_mode: SurroundDecorr::Delay,
            surround_lowpass_hz: 7000.0,
            surround_highpass_hz: 150.0,
            ambient_bleed_db: -18.0,
            lfe_from_low_band: true,
            lfe_crossover_hz: 80.0,
            lfe_gain_db: -6.0,
        }
    }
}

fn validate_upmix(s: &SurroundUpmixSettings) -> Result<()> {
    for (name, value, lo, hi) in [
        ("centre_gain_db", s.centre_gain_db, -60.0_f32, 12.0_f32),
        ("surround_gain_db", s.surround_gain_db, -60.0, 12.0),
        ("correlation_window_ms", s.correlation_window_ms, 1.0, 100.0),
        ("surround_lowpass_hz", s.surround_lowpass_hz, 1000.0, 20000.0),
        ("surround_highpass_hz", s.surround_highpass_hz, 20.0, 1000.0),
        ("ambient_bleed_db", s.ambient_bleed_db, -60.0, 0.0),
        ("lfe_crossover_hz", s.lfe_crossover_hz, 40.0, 200.0),
        ("lfe_gain_db", s.lfe_gain_db, -24.0, 6.0),
    ] {
        if !value.is_finite() || value < lo || value > hi {
            return Err(AudioError::InvalidArgument(format!(
                "surround upmix {name} {value} must be in {lo}..={hi}"
            )));
        }
    }
    if s.surround_highpass_hz >= s.surround_lowpass_hz {
        return Err(AudioError::InvalidArgument(
            "surround high-pass must be below the low-pass".into(),
        ));
    }
    Ok(())
}

/// Upmixes stereo to 5.1 (`FL, FR, FC, LFE, BL, BR`).
///
/// `M = 0.5(L+R)`, `S = 0.5(L-R)` and `c = clamp((r - 0.25)/0.75, 0, 1)` where
/// `r` is the sliding L/R correlation over `correlation_window_ms`; mono or
/// identical channels yield `r = 1` (`c = 1`). Centre/surround gains are
/// linear amplitude gains from dB. The side signal is band-limited
/// (`HPF → LPF`), delayed by 12 ms and distributed to the rears with coherent
/// mid bleed; LFE is `g_lfe · LP80(FL + FR + FC)` (which equals
/// `LP80(L + R)` before the centre split).
pub fn upmix_stereo_to_51(
    stereo: &AudioBuffer,
    settings: &SurroundUpmixSettings,
) -> Result<SurroundBuffer> {
    validate_upmix(settings)?;
    let sr = stereo.sample_rate();
    if !(8_000..=192_000).contains(&sr) {
        return Err(AudioError::InvalidArgument(format!(
            "surround sample rate {sr} must be in 8000..=192000"
        )));
    }
    if stereo.channels() != 2 {
        return Err(AudioError::InvalidArgument(format!(
            "upmix_stereo_to_51 expects stereo (2 channels), got {}",
            stereo.channels()
        )));
    }
    let frames = stereo.frames();
    if frames == 0 {
        return SurroundBuffer::silence(sr, 0);
    }
    let sr_f = sr as f64;
    let samples = stereo.samples();
    let mut left = Vec::with_capacity(frames);
    let mut right = Vec::with_capacity(frames);
    let mut mid = Vec::with_capacity(frames);
    let mut side = Vec::with_capacity(frames);
    for i in 0..frames {
        let l = samples[i * 2] as f64;
        let r = samples[i * 2 + 1] as f64;
        left.push(l);
        right.push(r);
        mid.push(0.5 * (l + r));
        side.push(0.5 * (l - r));
    }

    // Band-limit and delay the side signal (12 ms), then derive the second
    // rear path according to the decorrelation mode.
    let side_hp = highpass4(&side, sr_f, settings.surround_highpass_hz as f64);
    let side_lp = lowpass4(&side_hp, sr_f, settings.surround_lowpass_hz as f64);
    let base_delay = (0.012 * sr_f).round() as usize;
    let mut side_f = vec![0.0_f64; frames];
    if base_delay == 0 {
        side_f.copy_from_slice(&side_lp);
    } else {
        for i in base_delay..frames {
            side_f[i] = side_lp[i - base_delay];
        }
    }
    let side_dec = match settings.surround_mode {
        SurroundDecorr::Off => side_f.clone(),
        SurroundDecorr::Delay => {
            let extra = (0.009 * sr_f).round().max(1.0) as usize;
            let mut out = vec![0.0_f64; frames];
            for i in extra..frames {
                out[i] = side_f[i - extra];
            }
            out
        }
        SurroundDecorr::Allpass => {
            let ap1 = Biquad::allpass(sr_f, 700.0, 0.7);
            let ap2 = Biquad::allpass(sr_f, 1900.0, 0.7);
            let mut state1 = [0.0; 2];
            let mut state2 = [0.0; 2];
            let mut out = Vec::with_capacity(frames);
            for &x in &side_f {
                let y = ap1.process(x, &mut state1);
                out.push(ap2.process(y, &mut state2));
            }
            out
        }
    };

    let g_c = db_to_gain(settings.centre_gain_db);
    let g_s = db_to_gain(settings.surround_gain_db);
    let g_bleed = db_to_gain(settings.ambient_bleed_db);
    let g_lfe = db_to_gain(settings.lfe_gain_db);

    // Sliding L/R correlation window (centred on the current frame).
    let window = ((settings.correlation_window_ms as f64 * sr_f / 1000.0).round() as usize).max(1);
    let half = window / 2;
    let mut sum_lr = 0.0_f64;
    let mut sum_l2 = 0.0_f64;
    let mut sum_r2 = 0.0_f64;
    for j in 0..=half.min(frames - 1) {
        sum_lr += left[j] * right[j];
        sum_l2 += left[j] * left[j];
        sum_r2 += right[j] * right[j];
    }

    let lfe_lp1 = Biquad::lowpass(sr_f, settings.lfe_crossover_hz as f64, q_lr());
    let lfe_lp2 = Biquad::lowpass(sr_f, settings.lfe_crossover_hz as f64, q_lr());
    let mut lfe_state1 = [0.0; 2];
    let mut lfe_state2 = [0.0; 2];

    let mut out = vec![0.0_f32; frames * SURROUND_51_CHANNELS];
    for i in 0..frames {
        let center_weight = if settings.centre_from_correlation {
            let denom = (sum_l2 * sum_r2).sqrt();
            let corr = if denom <= 1.0e-18 {
                if sum_l2 <= 1.0e-18 && sum_r2 <= 1.0e-18 {
                    1.0
                } else {
                    0.0
                }
            } else {
                (sum_lr / denom).clamp(-1.0, 1.0)
            };
            ((corr - 0.25) / 0.75).clamp(0.0, 1.0)
        } else {
            1.0
        };
        let c = g_c * center_weight * mid[i];
        let fl = left[i] - 0.5 * c;
        let fr = right[i] - 0.5 * c;
        let fc = c;
        let bleed = g_bleed * mid[i];
        let bl = g_s * side_f[i] + bleed;
        let br = -g_s * side_dec[i] + bleed;
        let lfe = if settings.lfe_from_low_band {
            let y1 = lfe_lp1.process(2.0 * mid[i], &mut lfe_state1);
            g_lfe * lfe_lp2.process(y1, &mut lfe_state2)
        } else {
            0.0
        };
        let base = i * SURROUND_51_CHANNELS;
        out[base] = fl as f32;
        out[base + 1] = fr as f32;
        out[base + 2] = fc as f32;
        out[base + 3] = lfe as f32;
        out[base + 4] = bl as f32;
        out[base + 5] = br as f32;

        // Advance the sliding window to i + 1.
        if i >= half {
            let rem = i - half;
            sum_lr -= left[rem] * right[rem];
            sum_l2 -= left[rem] * left[rem];
            sum_r2 -= right[rem] * right[rem];
        }
        let add = i + half + 1;
        if add < frames {
            sum_lr += left[add] * right[add];
            sum_l2 += left[add] * left[add];
            sum_r2 += right[add] * right[add];
        }
    }
    for s in out.iter_mut() {
        if !s.is_finite() {
            *s = 0.0;
        }
    }
    SurroundBuffer::new(sr, out)
}

/// Mono upmix presentation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MonoUpmix {
    /// Duplicate to stereo and run the correlation upmix (centre dominant).
    Center,
    /// Constant-power front pair `FL = FR = mono · 0.707`, silent centre.
    FrontPair,
    /// Half-mono front pair plus centre and a filtered, decorrelated rear pair.
    Wide,
}

impl MonoUpmix {
    pub const fn id(self) -> &'static str {
        match self {
            Self::Center => "center",
            Self::FrontPair => "front-pair",
            Self::Wide => "wide",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "center" | "centre" => Some(Self::Center),
            "front-pair" | "front" | "pair" => Some(Self::FrontPair),
            "wide" => Some(Self::Wide),
            _ => None,
        }
    }
}

/// Upmixes a mono buffer to 5.1.
pub fn upmix_mono_to_51(
    mono: &AudioBuffer,
    settings: &SurroundUpmixSettings,
    mode: MonoUpmix,
) -> Result<SurroundBuffer> {
    validate_upmix(settings)?;
    if mono.channels() != 1 {
        return Err(AudioError::InvalidArgument(format!(
            "upmix_mono_to_51 expects a mono buffer, got {} channels",
            mono.channels()
        )));
    }
    let sr = mono.sample_rate();
    if mode == MonoUpmix::Center {
        let frames = mono.frames();
        let mut stereo = Vec::with_capacity(frames * 2);
        for &sample in mono.samples() {
            stereo.push(sample);
            stereo.push(sample);
        }
        return upmix_stereo_to_51(&AudioBuffer::stereo(sr, stereo)?, settings);
    }
    let frames = mono.frames();
    if frames == 0 {
        return SurroundBuffer::silence(sr, 0);
    }
    let sr_f = sr as f64;
    let samples = mono.samples();
    let mut x = Vec::with_capacity(frames);
    for &s in samples {
        x.push(s as f64);
    }
    let g_c = db_to_gain(settings.centre_gain_db);
    let g_s = db_to_gain(settings.surround_gain_db);
    let g_bleed = db_to_gain(settings.ambient_bleed_db);
    let g_lfe = db_to_gain(settings.lfe_gain_db);
    let lfe_lp1 = Biquad::lowpass(sr_f, settings.lfe_crossover_hz as f64, q_lr());
    let lfe_lp2 = Biquad::lowpass(sr_f, settings.lfe_crossover_hz as f64, q_lr());
    let mut lfe_state1 = [0.0; 2];
    let mut lfe_state2 = [0.0; 2];
    let mut out = vec![0.0_f32; frames * SURROUND_51_CHANNELS];

    match mode {
        MonoUpmix::Center => unreachable!("handled above"),
        MonoUpmix::FrontPair => {
            let gain = std::f64::consts::FRAC_1_SQRT_2;
            for i in 0..frames {
                let fl = x[i] * gain;
                let fr = fl;
                let bleed = g_bleed * x[i];
                let main = if settings.lfe_from_low_band { 2.0 * fl } else { 0.0 };
                let y1 = lfe_lp1.process(main, &mut lfe_state1);
                let lfe = g_lfe * lfe_lp2.process(y1, &mut lfe_state2);
                let base = i * SURROUND_51_CHANNELS;
                out[base] = fl as f32;
                out[base + 1] = fr as f32;
                out[base + 2] = 0.0;
                out[base + 3] = lfe as f32;
                out[base + 4] = bleed as f32;
                out[base + 5] = bleed as f32;
            }
        }
        MonoUpmix::Wide => {
            let hp = Biquad::highpass(sr_f, settings.surround_highpass_hz as f64, q_lr());
            let lp = Biquad::lowpass(sr_f, settings.surround_lowpass_hz as f64, q_lr());
            let ap1 = Biquad::allpass(sr_f, 700.0, 0.7);
            let ap2 = Biquad::allpass(sr_f, 1900.0, 0.7);
            let mut hp_state = [0.0; 2];
            let mut lp_state = [0.0; 2];
            let mut ap1_state = [0.0; 2];
            let mut ap2_state = [0.0; 2];
            let side_extra = (0.009 * sr_f).round().max(1.0) as usize;
            let mut side_ring = vec![0.0_f64; side_extra];
            let mut side_pos = 0_usize;
            for i in 0..frames {
                let m = x[i];
                let fc = g_c * 0.5 * m;
                let fl = 0.5 * m;
                let fr = 0.5 * m;
                let side = {
                    let h = hp.process(m, &mut hp_state);
                    let l = lp.process(h, &mut lp_state);
                    match settings.surround_mode {
                        SurroundDecorr::Off => l,
                        SurroundDecorr::Delay => {
                            let delayed = side_ring[side_pos];
                            side_ring[side_pos] = l;
                            side_pos = (side_pos + 1) % side_extra;
                            delayed
                        }
                        SurroundDecorr::Allpass => {
                            let y = ap1.process(l, &mut ap1_state);
                            ap2.process(y, &mut ap2_state)
                        }
                    }
                };
                let bleed = g_bleed * m;
                let bl = g_s * side + bleed;
                let br = -g_s * side + bleed;
                let y1 = lfe_lp1.process(fl + fr + fc, &mut lfe_state1);
                let lfe = g_lfe * lfe_lp2.process(y1, &mut lfe_state2);
                let base = i * SURROUND_51_CHANNELS;
                out[base] = fl as f32;
                out[base + 1] = fr as f32;
                out[base + 2] = fc as f32;
                out[base + 3] = lfe as f32;
                out[base + 4] = bl as f32;
                out[base + 5] = br as f32;
            }
        }
    }
    for s in out.iter_mut() {
        if !s.is_finite() {
            *s = 0.0;
        }
    }
    SurroundBuffer::new(sr, out)
}

// ---------------------------------------------------------------------------
// Bass management
// ---------------------------------------------------------------------------

/// Which main channels feed the bass-management low band.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BassRoute {
    /// FL + FR.
    Fronts,
    /// FL + FR + FC.
    FrontsAndCentre,
    /// FL + FR + FC + BL + BR.
    AllMain,
}

impl BassRoute {
    pub const fn id(self) -> &'static str {
        match self {
            Self::Fronts => "fronts",
            Self::FrontsAndCentre => "fronts-centre",
            Self::AllMain => "all-main",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "fronts" => Some(Self::Fronts),
            "fronts-centre" | "fronts_and_centre" | "fronts-center" => Some(Self::FrontsAndCentre),
            "all-main" | "all_main" | "all" => Some(Self::AllMain),
            _ => None,
        }
    }

    fn channels(self) -> &'static [usize] {
        match self {
            Self::Fronts => &[0, 1],
            Self::FrontsAndCentre => &[0, 1, 2],
            Self::AllMain => &[0, 1, 2, 4, 5],
        }
    }
}

/// How the derived bass signal is combined with the existing LFE channel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LfeMode {
    /// Keep existing LFE and add the derived low band.
    Add,
    /// Replace LFE with the derived low band.
    Replace,
    /// Leave LFE untouched (mains may still be high-passed).
    Keep,
}

impl LfeMode {
    pub const fn id(self) -> &'static str {
        match self {
            Self::Add => "add",
            Self::Replace => "replace",
            Self::Keep => "keep",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "add" => Some(Self::Add),
            "replace" => Some(Self::Replace),
            "keep" => Some(Self::Keep),
            _ => None,
        }
    }
}

/// Bass management configuration (LR4 crossover, LFE <= 120 Hz).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BassManagement {
    pub crossover_hz: f32,
    pub route: BassRoute,
    pub lfe_gain_db: f32,
    pub lfe_lowpass_hz: f32,
    pub remove_from_mains: bool,
    pub lfe_mode: LfeMode,
}

impl Default for BassManagement {
    fn default() -> Self {
        Self {
            crossover_hz: 80.0,
            route: BassRoute::Fronts,
            lfe_gain_db: 0.0,
            lfe_lowpass_hz: LFE_MAX_BANDWIDTH_HZ,
            remove_from_mains: true,
            lfe_mode: LfeMode::Add,
        }
    }
}

/// Applies bass management in place.
///
/// The low band of the routed main channels is extracted with a fourth-order
/// Linkwitz-Riley low-pass at `crossover_hz`; when `remove_from_mains` is set
/// a matching LR4 high-pass replaces each selected main.
/// The summed low band is additionally low-passed at `lfe_lowpass_hz` and
/// scaled by `lfe_gain_db`, then added/replaced/kept according to `lfe_mode`.
pub fn apply_bass_management(buffer: &mut SurroundBuffer, bm: &BassManagement) -> Result<()> {
    for (name, value, lo, hi) in [
        ("crossover_hz", bm.crossover_hz, 40.0_f32, 200.0_f32),
        ("lfe_gain_db", bm.lfe_gain_db, -24.0, 12.0),
        ("lfe_lowpass_hz", bm.lfe_lowpass_hz, 40.0, LFE_MAX_BANDWIDTH_HZ),
    ] {
        if !value.is_finite() || value < lo || value > hi {
            return Err(AudioError::InvalidArgument(format!(
                "bass management {name} {value} must be in {lo}..={hi}"
            )));
        }
    }
    let frames = buffer.frames();
    if frames == 0 {
        return Ok(());
    }
    let sr = buffer.sample_rate() as f64;
    let mut channels: [Vec<f64>; 6] = std::array::from_fn(|_| Vec::with_capacity(frames));
    for i in 0..frames {
        let base = i * SURROUND_51_CHANNELS;
        for ch in 0..6 {
            channels[ch].push(buffer.samples()[base + ch] as f64);
        }
    }
    let selected = bm.route.channels();
    let mut low_sum = vec![0.0_f64; frames];
    for &ch in selected {
        let lp1 = Biquad::lowpass(sr, bm.crossover_hz as f64, q_lr());
        let lp2 = Biquad::lowpass(sr, bm.crossover_hz as f64, q_lr());
        let mut s1 = [0.0; 2];
        let mut s2 = [0.0; 2];
        for i in 0..frames {
            let y = lp1.process(channels[ch][i], &mut s1);
            let z = lp2.process(y, &mut s2);
            low_sum[i] += z;
        }
    }
    // Extra LFE low-pass at lfe_lowpass_hz (guarantees <= 120 Hz band-limit).
    let lfe_lp1 = Biquad::lowpass(sr, bm.lfe_lowpass_hz as f64, q_lr());
    let lfe_lp2 = Biquad::lowpass(sr, bm.lfe_lowpass_hz as f64, q_lr());
    let mut s1 = [0.0; 2];
    let mut s2 = [0.0; 2];
    let g_lfe = db_to_gain(bm.lfe_gain_db);
    let mut derived = Vec::with_capacity(frames);
    for &v in &low_sum {
        let y = lfe_lp1.process(v, &mut s1);
        derived.push(g_lfe * lfe_lp2.process(y, &mut s2));
    }
    // High-pass the selected mains with the matching LR4 crossover when
    // requested (a dedicated HP4 avoids the resonant bump of `x - LP4(x)`).
    if bm.remove_from_mains {
        for &ch in selected {
            channels[ch] = highpass4(&channels[ch], sr, bm.crossover_hz as f64);
        }
    }
    match bm.lfe_mode {
        LfeMode::Add => {
            for i in 0..frames {
                channels[3][i] += derived[i];
            }
        }
        LfeMode::Replace => {
            channels[3] = derived;
        }
        LfeMode::Keep => {}
    }
    let mut out = vec![0.0_f32; frames * SURROUND_51_CHANNELS];
    for i in 0..frames {
        let base = i * SURROUND_51_CHANNELS;
        for ch in 0..6 {
            let v = channels[ch][i];
            out[base + ch] = if v.is_finite() { v.clamp(-8.0, 8.0) as f32 } else { 0.0 };
        }
    }
    *buffer = SurroundBuffer::new(buffer.sample_rate(), out)?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Object panner
// ---------------------------------------------------------------------------

/// A mono/stereo spatial object positioned on a 5.1 speaker ring.
#[derive(Clone, Debug, PartialEq)]
pub struct SpatialObject {
    pub audio: AudioBuffer,
    /// Azimuth in degrees: `-110` BL, `-30` FL, `0` FC, `+30` FR, `+110` BR.
    pub azimuth_deg: f32,
    /// Elevation in degrees (`-90..=90`); attenuates via `sqrt(cos(elev))`.
    pub elevation_deg: f32,
    /// Distance in metres (`0..=32`); attenuates and opens the air low-pass.
    pub distance: f32,
    /// Object gain in dB (`-60..=60`).
    pub gain_db: f32,
    /// Angular spread in degrees (`10..=120`).
    pub spread: f32,
    /// Linear LFE send (`0..=1`); LFE only receives this low-passed send.
    pub lfe_send: f32,
}

/// Constant-power object panner for the five main 5.1 speakers.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ObjectPanner {
    /// Air absorption low-pass at the reference distance, Hz.
    pub air_lp_hz: f32,
    /// Enable distance-dependent air low-pass.
    pub air_lp_enabled: bool,
    /// Distance at which no rolloff or air loss occurs.
    pub ref_distance: f32,
    /// Rolloff coefficient above the reference distance.
    pub rolloff: f32,
}

impl Default for ObjectPanner {
    fn default() -> Self {
        Self {
            air_lp_hz: 12_000.0,
            air_lp_enabled: true,
            ref_distance: 1.0,
            rolloff: 1.0,
        }
    }
}

fn validate_panner(p: &ObjectPanner) -> Result<()> {
    for (name, value, lo, hi) in [
        ("air_lp_hz", p.air_lp_hz, 200.0_f32, 20000.0_f32),
        ("ref_distance", p.ref_distance, 0.1, 10.0),
        ("rolloff", p.rolloff, 0.0, 4.0),
    ] {
        if !value.is_finite() || value < lo || value > hi {
            return Err(AudioError::InvalidArgument(format!(
                "object panner {name} {value} must be in {lo}..={hi}"
            )));
        }
    }
    Ok(())
}

impl ObjectPanner {
    /// Distance attenuation (`1` at/below `ref_distance`).
    pub fn distance_attenuation(&self, distance: f32) -> f32 {
        if !distance.is_finite() || distance <= self.ref_distance {
            1.0
        } else {
            1.0 / (1.0 + self.rolloff * (distance - self.ref_distance))
        }
    }

    /// Air low-pass cutoff for a distance.
    pub fn air_cutoff_hz(&self, distance: f32) -> f32 {
        if !self.air_lp_enabled {
            return 20_000.0;
        }
        let atten = self.distance_attenuation(distance);
        (self.air_lp_hz * atten).clamp(200.0, 20_000.0)
    }

    /// Constant-power gains for `[FL, FR, FC, LFE, BL, BR]` (LFE is always 0
    /// here; LFE energy is routed separately via `SpatialObject::lfe_send`).
    pub fn gains(
        &self,
        azimuth_deg: f32,
        elevation_deg: f32,
        distance: f32,
        spread: f32,
    ) -> Result<[f32; 6]> {
        validate_panner(self)?;
        if !azimuth_deg.is_finite() || !(-180.0..=180.0).contains(&azimuth_deg) {
            return Err(AudioError::InvalidArgument(
                "object azimuth_deg must be in -180..=180".into(),
            ));
        }
        if !elevation_deg.is_finite() || !(-90.0..=90.0).contains(&elevation_deg) {
            return Err(AudioError::InvalidArgument(
                "object elevation_deg must be in -90..=90".into(),
            ));
        }
        if !distance.is_finite() || !(0.0..=32.0).contains(&distance) {
            return Err(AudioError::InvalidArgument(
                "object distance must be in 0..=32".into(),
            ));
        }
        if !spread.is_finite() || !(10.0..=120.0).contains(&spread) {
            return Err(AudioError::InvalidArgument(
                "object spread must be in 10..=120".into(),
            ));
        }
        const SPEAKERS: [(usize, f32); 5] = [(0, -30.0), (1, 30.0), (2, 0.0), (4, -110.0), (5, 110.0)];
        let mut weights = [0.0_f64; 5];
        let mut energy = 0.0_f64;
        for (slot, (_, angle)) in SPEAKERS.iter().enumerate() {
            let delta = ((azimuth_deg - *angle + 180.0).rem_euclid(360.0)) - 180.0;
            let w = (-0.5 * (delta as f64 / spread as f64).powi(2)).exp();
            weights[slot] = w;
            energy += w * w;
        }
        let norm = energy.sqrt();
        let elev_gain = (elevation_deg as f64).to_radians().cos().clamp(0.0, 1.0).sqrt();
        let atten = self.distance_attenuation(distance) as f64;
        let scale = elev_gain * atten / norm.max(1.0e-12);
        let mut out = [0.0_f32; 6];
        for (slot, (channel, _)) in SPEAKERS.iter().enumerate() {
            out[*channel] = (weights[slot] * scale) as f32;
        }
        Ok(out)
    }
}

/// Renders spatial objects into a 5.1 buffer (summed, not limited).
pub fn render_objects_51(
    sample_rate: u32,
    objects: &[SpatialObject],
    panner: &ObjectPanner,
) -> Result<SurroundBuffer> {
    if !(8_000..=192_000).contains(&sample_rate) {
        return Err(AudioError::InvalidArgument(format!(
            "surround sample rate {sample_rate} must be in 8000..=192000"
        )));
    }
    validate_panner(panner)?;
    let frames = objects.iter().map(|o| o.audio.frames()).max().unwrap_or(0);
    if objects.is_empty() || frames == 0 {
        return SurroundBuffer::silence(sample_rate, if objects.is_empty() { 0 } else { frames });
    }
    let sr_f = sample_rate as f64;
    let mut out = vec![0.0_f64; frames * SURROUND_51_CHANNELS];
    for obj in objects {
        if !obj.gain_db.is_finite() || !(-60.0..=60.0).contains(&obj.gain_db) {
            return Err(AudioError::InvalidArgument(
                "object gain_db must be in -60..=60".into(),
            ));
        }
        if !obj.lfe_send.is_finite() || !(0.0..=1.0).contains(&obj.lfe_send) {
            return Err(AudioError::InvalidArgument(
                "object lfe_send must be in 0..=1".into(),
            ));
        }
        if obj.audio.sample_rate() != sample_rate {
            return Err(AudioError::InvalidArgument(format!(
                "object sample rate {} does not match bus {sample_rate}",
                obj.audio.sample_rate()
            )));
        }
        let gains = panner.gains(obj.azimuth_deg, obj.elevation_deg, obj.distance, obj.spread)?;
        let g = db_to_gain(obj.gain_db);
        let cutoff = panner.air_cutoff_hz(obj.distance) as f64;
        let air_lp = Biquad::lowpass(sr_f, cutoff, q_lr());
        let mut air_state = [0.0; 2];
        let lfe_lp1 = Biquad::lowpass(sr_f, 80.0, q_lr());
        let lfe_lp2 = Biquad::lowpass(sr_f, 80.0, q_lr());
        let mut lfe_state1 = [0.0; 2];
        let mut lfe_state2 = [0.0; 2];
        let ch = obj.audio.channels() as usize;
        let samples = obj.audio.samples();
        let obj_frames = obj.audio.frames();
        for i in 0..obj_frames {
            let mono = if ch == 1 {
                samples[i] as f64
            } else {
                0.5 * (samples[i * ch] as f64 + samples[i * ch + 1] as f64)
            };
            let filtered = air_lp.process(mono, &mut air_state);
            let base = i * SURROUND_51_CHANNELS;
            for (c, gain) in gains.iter().enumerate() {
                if *gain != 0.0 {
                    out[base + c] += filtered * *gain as f64 * g;
                }
            }
            if obj.lfe_send > 0.0 {
                let y = lfe_lp1.process(mono, &mut lfe_state1);
                let lfe = lfe_lp2.process(y, &mut lfe_state2);
                out[base + 3] += lfe * obj.lfe_send as f64 * g;
            }
        }
    }
    let mut result = vec![0.0_f32; frames * SURROUND_51_CHANNELS];
    for (dst, &src) in result.iter_mut().zip(out.iter()) {
        *dst = if src.is_finite() {
            (src as f32).clamp(-8.0, 8.0)
        } else {
            0.0
        };
    }
    SurroundBuffer::new(sample_rate, result)
}

// ---------------------------------------------------------------------------
// Downmix
// ---------------------------------------------------------------------------

/// LFE handling in the stereo downmix.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum LfeDownmix {
    /// Drop LFE (default, ITU-compatible).
    Mute,
    /// Add low-passed LFE to both channels with `gain_db`.
    Add { gain_db: f32 },
}

/// 5.1 → stereo downmix settings.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DownmixSettings {
    /// Centre gain in dB (default `-3.01`).
    pub centre_db: f32,
    /// Surround gain in dB (default `-3.01`).
    pub surround_db: f32,
    /// LFE handling (default [`LfeDownmix::Mute`]).
    pub lfe: LfeDownmix,
    /// Surround delay in ms (`0..=50`, default `0`).
    pub surround_delay_ms: f32,
}

impl Default for DownmixSettings {
    fn default() -> Self {
        Self {
            centre_db: -3.01,
            surround_db: -3.01,
            lfe: LfeDownmix::Mute,
            surround_delay_ms: 0.0,
        }
    }
}

fn validate_downmix(s: &DownmixSettings) -> Result<()> {
    for (name, value, lo, hi) in [
        ("centre_db", s.centre_db, -60.0_f32, 12.0_f32),
        ("surround_db", s.surround_db, -60.0, 12.0),
        ("surround_delay_ms", s.surround_delay_ms, 0.0, 50.0),
    ] {
        if !value.is_finite() || value < lo || value > hi {
            return Err(AudioError::InvalidArgument(format!(
                "downmix {name} {value} must be in {lo}..={hi}"
            )));
        }
    }
    if let LfeDownmix::Add { gain_db } = s.lfe {
        if !gain_db.is_finite() || !(-60.0..=12.0).contains(&gain_db) {
            return Err(AudioError::InvalidArgument(format!(
                "downmix lfe gain_db {gain_db} must be in -60..=12"
            )));
        }
    }
    Ok(())
}

/// Downmixes 5.1 to stereo (`L = FL + gc·FC + gs·BL`, `R = FR + gc·FC + gs·BR`)
/// and runs `Limiter::safe_master` on the result.
pub fn downmix_51_to_stereo(
    buffer: &SurroundBuffer,
    settings: &DownmixSettings,
) -> Result<AudioBuffer> {
    validate_downmix(settings)?;
    let sr = buffer.sample_rate();
    let frames = buffer.frames();
    if frames == 0 {
        let empty = Limiter::safe_master().process(&AudioBuffer::stereo(sr, Vec::new())?, 1.0)?;
        return Ok(empty);
    }
    let sr_f = sr as f64;
    let g_c = db_to_gain(settings.centre_db);
    let g_s = db_to_gain(settings.surround_db);
    let delay = ((settings.surround_delay_ms as f64 * sr_f / 1000.0).round() as usize).min(frames);
    let lfe_add = match settings.lfe {
        LfeDownmix::Mute => None,
        LfeDownmix::Add { gain_db } => Some(db_to_gain(gain_db)),
    };
    let (lfe_lp1, lfe_lp2) = (
        Biquad::lowpass(sr_f, LFE_MAX_BANDWIDTH_HZ as f64, q_lr()),
        Biquad::lowpass(sr_f, LFE_MAX_BANDWIDTH_HZ as f64, q_lr()),
    );
    let mut lfe_s1 = [0.0; 2];
    let mut lfe_s2 = [0.0; 2];
    let samples = buffer.samples();
    let mut out = vec![0.0_f32; frames * 2];
    for i in 0..frames {
        let base = i * SURROUND_51_CHANNELS;
        let fl = samples[base] as f64;
        let fr = samples[base + 1] as f64;
        let fc = samples[base + 2] as f64;
        let lfe = samples[base + 3] as f64;
        let (bl, br) = if delay == 0 {
            (samples[base + 4] as f64, samples[base + 5] as f64)
        } else if i >= delay {
            let src = (i - delay) * SURROUND_51_CHANNELS;
            (samples[src + 4] as f64, samples[src + 5] as f64)
        } else {
            (0.0, 0.0)
        };
        let mut l = fl + g_c * fc + g_s * bl;
        let mut r = fr + g_c * fc + g_s * br;
        if let Some(g_lfe) = lfe_add {
            let y = lfe_lp1.process(lfe, &mut lfe_s1);
            let sub = lfe_lp2.process(y, &mut lfe_s2) * g_lfe;
            l += sub;
            r += sub;
        }
        out[i * 2] = l as f32;
        out[i * 2 + 1] = r as f32;
    }
    for s in out.iter_mut() {
        if !s.is_finite() {
            *s = 0.0;
        }
    }
    let raw = AudioBuffer::stereo(sr, out)?;
    Limiter::safe_master().process(&raw, 1.0)
}

// ---------------------------------------------------------------------------
// Metrics and validation
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SurroundMetrics {
    pub frames: usize,
    pub sample_peak: f32,
    pub true_peak_4x: f32,
    pub integrated_lufs: Option<f64>,
    pub channel_peaks: [f32; 6],
    pub dc_offset: f32,
    pub click_count: usize,
    pub lr_correlation: f32,
    pub lfe_hf_ratio_db: f32,
}

fn gated_loudness(block_powers: &[f64]) -> Option<f64> {
    let mut above = Vec::new();
    for &energy in block_powers {
        if energy > 0.0 {
            let loudness = -0.691 + 10.0 * energy.log10();
            if loudness > -70.0 {
                above.push(energy);
            }
        }
    }
    if above.is_empty() {
        return None;
    }
    let mean_abs = above.iter().sum::<f64>() / above.len() as f64;
    let relative_gate = -0.691 + 10.0 * mean_abs.log10() - 10.0;
    let mut sum = 0.0;
    let mut count = 0_usize;
    for &energy in &above {
        if -0.691 + 10.0 * energy.log10() > relative_gate {
            sum += energy;
            count += 1;
        }
    }
    if count == 0 {
        None
    } else {
        Some(-0.691 + 10.0 * (sum / count as f64).log10())
    }
}

/// ITU-R BS.1770 loudness for 5.1 (FL/FR/FC weight 1.0, BL/BR 1.41, LFE 0).
fn loudness_51(buffer: &SurroundBuffer) -> Option<f64> {
    let sr = buffer.sample_rate();
    let frames = buffer.frames();
    if frames == 0 {
        return None;
    }
    let block = ((0.4 * sr as f64).round() as usize).max(1);
    let step = ((0.1 * sr as f64).round() as usize).max(1);
    if frames < block {
        return None;
    }
    let shelf = Biquad::k_high_shelf(sr as f64);
    let hp = Biquad::k_high_pass(sr as f64);
    let mut shelf_state = [[0.0_f64; 2]; 6];
    let mut hp_state = [[0.0_f64; 2]; 6];
    let weights = [1.0_f64, 1.0, 1.0, 0.0, 1.41, 1.41];
    let samples = buffer.samples();
    let mut prefix = vec![0.0_f64; frames + 1];
    for i in 0..frames {
        let base = i * SURROUND_51_CHANNELS;
        let mut energy = 0.0_f64;
        for ch in 0..6 {
            if weights[ch] == 0.0 {
                continue;
            }
            let y1 = shelf.process(samples[base + ch] as f64, &mut shelf_state[ch]);
            let y2 = hp.process(y1, &mut hp_state[ch]);
            energy += weights[ch] * y2 * y2;
        }
        prefix[i + 1] = prefix[i] + energy;
    }
    let mut powers = Vec::new();
    let mut start = 0_usize;
    while start + block <= frames {
        let energy = (prefix[start + block] - prefix[start]) / block as f64;
        powers.push(energy);
        start += step;
    }
    gated_loudness(&powers)
}

fn lfe_hf_energy(buffer: &SurroundBuffer, sample_rate: f64) -> (f64, f64) {
    let frames = buffer.frames();
    if frames == 0 {
        return (0.0, 0.0);
    }
    let hp1 = Biquad::highpass(sample_rate, 180.0, q_lr());
    let hp2 = Biquad::highpass(sample_rate, 180.0, q_lr());
    let mut s1 = [0.0_f64; 2];
    let mut s2 = [0.0_f64; 2];
    let mut total = 0.0_f64;
    let mut high = 0.0_f64;
    let samples = buffer.samples();
    for i in 0..frames {
        let x = samples[i * SURROUND_51_CHANNELS + 3] as f64;
        total += x * x;
        let y = hp1.process(x, &mut s1);
        let z = hp2.process(y, &mut s2);
        high += z * z;
    }
    (total, high)
}

fn lfe_hf_ratio_db(buffer: &SurroundBuffer, sample_rate: f64) -> f32 {
    let (total, high) = lfe_hf_energy(buffer, sample_rate);
    if total <= 1.0e-20 {
        return -120.0;
    }
    let ratio = (high / total).max(1.0e-12);
    (10.0 * ratio.log10()).max(-120.0) as f32
}

/// Measures a 5.1 buffer (peaks, BS.1770 loudness, channel peaks, DC, clicks,
/// L/R correlation and LFE energy above 180 Hz).
pub fn measure_51(buffer: &SurroundBuffer) -> SurroundMetrics {
    let frames = buffer.frames();
    let samples = buffer.samples();
    let sr = buffer.sample_rate();
    let mut channel_peaks = [0.0_f32; 6];
    let mut channel_sums = [0.0_f64; 6];
    let mut sample_peak = 0.0_f32;
    let mut fl_sum = 0.0_f64;
    let mut fr_sum = 0.0_f64;
    let mut lr_sum = 0.0_f64;
    for i in 0..frames {
        let base = i * SURROUND_51_CHANNELS;
        let fl = samples[base] as f64;
        let fr = samples[base + 1] as f64;
        fl_sum += fl * fl;
        fr_sum += fr * fr;
        lr_sum += fl * fr;
        for ch in 0..6 {
            let v = samples[base + ch];
            let a = v.abs();
            if a > channel_peaks[ch] {
                channel_peaks[ch] = a;
            }
            if a > sample_peak {
                sample_peak = a;
            }
            channel_sums[ch] += v as f64;
        }
    }
    let mut dc_offset = 0.0_f32;
    if frames > 0 {
        for ch in 0..6 {
            let dc = (channel_sums[ch] / frames as f64).abs() as f32;
            if dc > dc_offset {
                dc_offset = dc;
            }
        }
    }
    let lr_correlation = {
        let denom = (fl_sum * fr_sum).sqrt();
        if denom <= 1.0e-18 {
            0.0
        } else {
            (lr_sum / denom).clamp(-1.0, 1.0) as f32
        }
    };
    // Step-based click detector across all six channels.
    let mut click_count = 0_usize;
    if frames >= 3 {
        let mut steps = vec![0.0_f64; frames];
        let mut max_step = 0.0_f64;
        let mut max_frame = 0_usize;
        for i in 1..frames {
            let cur = i * SURROUND_51_CHANNELS;
            let prev = (i - 1) * SURROUND_51_CHANNELS;
            let mut step = 0.0_f64;
            for ch in 0..6 {
                let d = (samples[cur + ch] as f64 - samples[prev + ch] as f64).abs();
                if d > step {
                    step = d;
                }
            }
            steps[i] = step;
            if step > max_step {
                max_step = step;
                max_frame = i;
            }
        }
        let _ = max_frame;
        let mut prefix = vec![0.0_f64; frames + 1];
        for i in 0..frames {
            prefix[i + 1] = prefix[i] + steps[i];
        }
        for i in 1..frames {
            let step = steps[i];
            if step <= 0.25 {
                continue;
            }
            let start = i.saturating_sub(32).max(1);
            let end = (i + 32).min(frames - 1);
            if end <= start {
                continue;
            }
            let neighbors = (end - start) as f64;
            let mean = (prefix[end + 1] - prefix[start] - step) / neighbors;
            if step > 6.0 * mean + 0.02 {
                click_count += 1;
            }
        }
    }
    SurroundMetrics {
        frames,
        sample_peak,
        true_peak_4x: buffer.true_peak_4x(),
        integrated_lufs: loudness_51(buffer),
        channel_peaks,
        dc_offset,
        click_count,
        lr_correlation,
        lfe_hf_ratio_db: lfe_hf_ratio_db(buffer, sr as f64),
    }
}

/// Validates a 5.1 master: true peak and sample peak must be `<= 0.95` and the
/// LFE energy above 180 Hz must be at least 20 dB below the total LFE energy
/// whenever the LFE energy above 180 Hz has RMS >= `LFE_HF_MIN_RMS` (-46 dBFS).
pub fn validate_surround_51(buffer: &SurroundBuffer) -> Result<SurroundMetrics> {
    let metrics = measure_51(buffer);
    let eps = 1.0e-4_f32;
    if metrics.sample_peak > SURROUND_MAX_TRUE_PEAK + eps {
        return Err(AudioError::InvalidArgument(format!(
            "surround sample peak {:.4} exceeds {SURROUND_MAX_TRUE_PEAK}",
            metrics.sample_peak
        )));
    }
    if metrics.true_peak_4x > SURROUND_MAX_TRUE_PEAK + eps {
        return Err(AudioError::InvalidArgument(format!(
            "surround true peak {:.4} exceeds {SURROUND_MAX_TRUE_PEAK}",
            metrics.true_peak_4x
        )));
    }
    let frames = buffer.frames().max(1) as f64;
    let (_, lfe_hf_energy_sum) = lfe_hf_energy(buffer, buffer.sample_rate() as f64);
    let lfe_hf_rms = (lfe_hf_energy_sum / frames).sqrt() as f32;
    if lfe_hf_rms >= LFE_HF_MIN_RMS && metrics.lfe_hf_ratio_db > LFE_HF_LIMIT_DB + 0.05 {
        return Err(AudioError::InvalidArgument(format!(
            "surround LFE is not band-limited: >180 Hz energy {:.2} dB (limit {LFE_HF_LIMIT_DB} dB)",
            metrics.lfe_hf_ratio_db
        )));
    }
    Ok(metrics)
}

impl Limiter {
    /// Applies the limiter to a 5.1 buffer with a single linked gain envelope
    /// across all six channels (4x true-peak protection included).
    pub fn process_surround(&self, buffer: &SurroundBuffer, gain: f32) -> Result<SurroundBuffer> {
        let out = self.process_channels(
            buffer.sample_rate(),
            SURROUND_51_CHANNELS,
            buffer.samples(),
            gain,
        )?;
        SurroundBuffer::new(buffer.sample_rate(), out)
    }
}

// ---------------------------------------------------------------------------
// 5.1 WAV writer / reader (WAVE_FORMAT_EXTENSIBLE)
// ---------------------------------------------------------------------------

/// Sample format for 5.1 WAV export.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Wav51Format {
    /// 32-bit IEEE float (default).
    F32,
    /// 24-bit PCM with deterministic TPDF dither.
    I24,
}

impl Wav51Format {
    pub const fn id(self) -> &'static str {
        match self {
            Self::F32 => "f32",
            Self::I24 => "i24",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "" | "f32" | "float" | "32f" => Some(Self::F32),
            "i24" | "24" | "pcm24" | "24bit" => Some(Self::I24),
            _ => None,
        }
    }

    fn bytes_per_sample(self) -> usize {
        match self {
            Self::F32 => 4,
            Self::I24 => 3,
        }
    }

    fn bits(self) -> u16 {
        match self {
            Self::F32 => 32,
            Self::I24 => 24,
        }
    }
}

const WAVE_FORMAT_EXTENSIBLE: u16 = 0xFFFE;
const WAVE_FORMAT_PCM: u16 = 1;
const WAVE_FORMAT_IEEE_FLOAT: u16 = 3;
const SUBFORMAT_GUID_TAIL: [u8; 14] = [
    0x00, 0x00, 0x10, 0x00, 0x80, 0x00, 0x00, 0xAA, 0x00, 0x38, 0x9B, 0x71, 0x00, 0x00,
];

/// Encodes a 5.1 buffer as a `WAVE_FORMAT_EXTENSIBLE` WAV byte vector.
///
/// Layout: 12-byte RIFF header, 40-byte `fmt ` chunk (`cbSize = 22`, valid
/// bits, `dwChannelMask = 0x003F`, F32/PCM subformat GUID), 12-byte `fact`
/// chunk and 8-byte `data` header (80 bytes total before PCM data).
pub fn encode_wav_51(buffer: &SurroundBuffer, format: Wav51Format) -> Result<Vec<u8>> {
    let sr = buffer.sample_rate();
    let frames = buffer.frames();
    let bps = format.bytes_per_sample();
    let block_align = SURROUND_51_CHANNELS * bps;
    let data_bytes = frames
        .checked_mul(block_align)
        .ok_or_else(|| AudioError::TooLarge("5.1 WAV data size overflow".into()))?;
    if data_bytes > u32::MAX as usize - 72 || frames > u32::MAX as usize {
        return Err(AudioError::TooLarge(format!(
            "5.1 WAV payload of {data_bytes} bytes exceeds the RIFF limit"
        )));
    }
    let data_bytes_u32 = data_bytes as u32;
    let riff_size = 72_u32
        .checked_add(data_bytes_u32)
        .ok_or_else(|| AudioError::TooLarge("5.1 WAV RIFF size overflow".into()))?;
    let mut out = Vec::new();
    out.try_reserve_exact(80 + data_bytes)
        .map_err(|_| AudioError::TooLarge(format!("cannot allocate 5.1 WAV ({data_bytes} data bytes)")))?;
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&riff_size.to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&40_u32.to_le_bytes());
    out.extend_from_slice(&WAVE_FORMAT_EXTENSIBLE.to_le_bytes());
    out.extend_from_slice(&(SURROUND_51_CHANNELS as u16).to_le_bytes());
    out.extend_from_slice(&sr.to_le_bytes());
    let byte_rate = sr * block_align as u32;
    out.extend_from_slice(&byte_rate.to_le_bytes());
    out.extend_from_slice(&(block_align as u16).to_le_bytes());
    out.extend_from_slice(&format.bits().to_le_bytes());
    out.extend_from_slice(&22_u16.to_le_bytes());
    out.extend_from_slice(&format.bits().to_le_bytes());
    out.extend_from_slice(&WAVE_CHANNEL_MASK_51.to_le_bytes());
    let tag: u16 = match format {
        Wav51Format::F32 => WAVE_FORMAT_IEEE_FLOAT,
        Wav51Format::I24 => WAVE_FORMAT_PCM,
    };
    out.extend_from_slice(&tag.to_le_bytes());
    out.extend_from_slice(&SUBFORMAT_GUID_TAIL);
    // fact chunk
    out.extend_from_slice(b"fact");
    out.extend_from_slice(&4_u32.to_le_bytes());
    out.extend_from_slice(&(frames as u32).to_le_bytes());
    // data chunk
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_bytes_u32.to_le_bytes());
    let samples = buffer.samples();
    match format {
        Wav51Format::F32 => {
            for &sample in samples {
                out.extend_from_slice(&sample.to_le_bytes());
            }
        }
        Wav51Format::I24 => {
            let mut rng = 0x4453_4D35_3144_4954_u64; // "DSM51DIT"
            let mut next_unit = || -> f64 {
                rng ^= rng << 13;
                rng ^= rng >> 7;
                rng ^= rng << 17;
                (rng >> 11) as f64 / (1_u64 << 53) as f64
            };
            for &sample in samples {
                let scaled = sample.clamp(-1.0, 1.0) as f64 * 8_388_607.0;
                let dither = next_unit() - next_unit();
                let q = (scaled + dither).round().clamp(-8_388_608.0, 8_388_607.0) as i32;
                out.push((q & 0xFF) as u8);
                out.push(((q >> 8) & 0xFF) as u8);
                out.push(((q >> 16) & 0xFF) as u8);
            }
        }
    }
    Ok(out)
}

/// Writes a 5.1 WAV file to disk (non-atomic; callers handle atomic replace).
pub fn write_wav_51_file(
    path: impl AsRef<Path>,
    buffer: &SurroundBuffer,
    format: Wav51Format,
) -> Result<()> {
    let bytes = encode_wav_51(buffer, format)?;
    fs::write(path, bytes)?;
    Ok(())
}

fn le_u16(bytes: &[u8], offset: usize) -> Option<u16> {
    let slice = bytes.get(offset..offset + 2)?;
    Some(u16::from_le_bytes([slice[0], slice[1]]))
}

fn le_u32(bytes: &[u8], offset: usize) -> Option<u32> {
    let slice = bytes.get(offset..offset + 4)?;
    Some(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

/// Parses a 5.1 `WAVE_FORMAT_EXTENSIBLE` WAV byte slice (F32 or 24-bit PCM,
/// 6 channels, mask `0x003F`) into a [`SurroundBuffer`].
pub fn read_wav_51(bytes: &[u8]) -> Result<SurroundBuffer> {
    if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err(AudioError::Format(
            "not a RIFF/WAVE 5.1 stream (expected RIFF....WAVE)".into(),
        ));
    }
    let mut pos = 12_usize;
    let mut sample_rate: Option<u32> = None;
    let mut format_tag: Option<u16> = None;
    let mut block_align: Option<usize> = None;
    let mut data: Option<(usize, usize)> = None;
    while pos + 8 <= bytes.len() {
        let id = &bytes[pos..pos + 4];
        let size = le_u32(bytes, pos + 4).unwrap_or(0) as usize;
        pos += 8;
        let end = pos.checked_add(size).ok_or_else(|| AudioError::Format("chunk size overflow".into()))?;
        if end > bytes.len() {
            return Err(AudioError::Format(format!(
                "truncated 5.1 WAV chunk at offset {pos}"
            )));
        }
        match id {
            b"fmt " => {
                if size < 40 {
                    return Err(AudioError::Format(format!(
                        "5.1 fmt chunk is {size} bytes (expected WAVE_FORMAT_EXTENSIBLE, 40)"
                    )));
                }
                let chunk = &bytes[pos..end];
                let tag = le_u16(chunk, 0).unwrap_or(0);
                let channels = le_u16(chunk, 2).unwrap_or(0);
                let rate = le_u32(chunk, 4).unwrap_or(0);
                let align = le_u16(chunk, 12).unwrap_or(0) as usize;
                let bits = le_u16(chunk, 14).unwrap_or(0);
                let cb = le_u16(chunk, 16).unwrap_or(0);
                let mask = le_u32(chunk, 20).unwrap_or(0);
                let sub = le_u16(chunk, 24).unwrap_or(0);
                if tag != WAVE_FORMAT_EXTENSIBLE || cb < 22 {
                    return Err(AudioError::Format(
                        "5.1 WAV must use WAVE_FORMAT_EXTENSIBLE (cbSize >= 22)".into(),
                    ));
                }
                if channels != SURROUND_51_CHANNELS as u16 {
                    return Err(AudioError::Unsupported(format!(
                        "5.1 WAV needs 6 channels, got {channels}"
                    )));
                }
                if mask != WAVE_CHANNEL_MASK_51 {
                    return Err(AudioError::Format(format!(
                        "5.1 WAV channel mask is 0x{mask:04X}, expected 0x{WAVE_CHANNEL_MASK_51:04X}"
                    )));
                }
                if chunk[26..40] != SUBFORMAT_GUID_TAIL {
                    return Err(AudioError::Unsupported(
                        "unsupported WAVE_FORMAT_EXTENSIBLE subformat GUID".into(),
                    ));
                }
                let bps = match (sub, bits) {
                    (WAVE_FORMAT_IEEE_FLOAT, 32) => 4,
                    (WAVE_FORMAT_PCM, 24) => 3,
                    (other, bits) => {
                        return Err(AudioError::Unsupported(format!(
                            "5.1 WAV subformat {other} with {bits} bits is not supported (f32/i24 only)"
                        )))
                    }
                };
                if align != SURROUND_51_CHANNELS * bps {
                    return Err(AudioError::Format(format!(
                        "5.1 WAV block align {align} does not match 6 x {bps} bytes"
                    )));
                }
                if !(8_000..=192_000).contains(&rate) {
                    return Err(AudioError::Format(format!(
                        "5.1 WAV sample rate {rate} is out of range"
                    )));
                }
                sample_rate = Some(rate);
                format_tag = Some(sub);
                block_align = Some(align);
            }
            b"data" => {
                data = Some((pos, size));
            }
            _ => {}
        }
        pos = end + (size & 1);
    }
    let sample_rate = sample_rate.ok_or_else(|| AudioError::Format("5.1 WAV has no fmt chunk".into()))?;
    let align = block_align.ok_or_else(|| AudioError::Format("5.1 WAV has no block align".into()))?;
    let (data_start, data_size) = data.ok_or_else(|| AudioError::Format("5.1 WAV has no data chunk".into()))?;
    if data_size > MAX_WAV51_DATA_BYTES {
        return Err(AudioError::TooLarge(format!(
            "5.1 WAV data chunk {data_size} bytes exceeds {MAX_WAV51_DATA_BYTES}"
        )));
    }
    if data_size % align != 0 {
        return Err(AudioError::Format(
            "5.1 WAV data size is not a whole number of frames".into(),
        ));
    }
    let frames = data_size / align;
    let payload = &bytes[data_start..data_start + data_size];
    let mut samples = Vec::with_capacity(frames * SURROUND_51_CHANNELS);
    match format_tag {
        Some(WAVE_FORMAT_IEEE_FLOAT) => {
            for chunk in payload.chunks_exact(4) {
                samples.push(f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]));
            }
        }
        Some(WAVE_FORMAT_PCM) => {
            for chunk in payload.chunks_exact(3) {
                let raw = (chunk[0] as i32) | ((chunk[1] as i32) << 8) | ((chunk[2] as i32) << 16);
                let signed = if raw & 0x80_0000 != 0 { raw | !0xFF_FFFF } else { raw };
                samples.push((signed as f32 / 8_388_608.0).clamp(-1.0, 1.0));
            }
        }
        _ => {
            return Err(AudioError::Format(
                "5.1 WAV fmt chunk is missing or has no supported subformat".into(),
            ))
        }
    }
    SurroundBuffer::new(sample_rate, samples)
}

/// Reads a 5.1 WAV file from disk.
pub fn read_wav_51_file(path: impl AsRef<Path>) -> Result<SurroundBuffer> {
    let bytes = fs::read(path)?;
    read_wav_51(&bytes)
}

// ---------------------------------------------------------------------------
// Song Engine 5.1
// ---------------------------------------------------------------------------

/// Renders a Song Engine loop to 5.1: raw song loop → default stereo upmix →
/// linked `safe_master` limiter → metrics/validation.
pub fn render_song_51(song: &Song, sample_rate: u32) -> Result<(SurroundBuffer, SurroundMetrics)> {
    let (stereo, _stats) = crate::song::render_song_loop(song, sample_rate)?;
    let upmixed = upmix_stereo_to_51(&stereo, &SurroundUpmixSettings::default())?;
    let limited = Limiter::safe_master().process_surround(&upmixed, 1.0)?;
    let metrics = validate_surround_51(&limited)?;
    Ok((limited, metrics))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::song::{compose_song, SongBrief, SongStyleId};

    fn stereo_tone(sr: u32, seconds: f32, f: f32, l_gain: f32, r_gain: f32) -> AudioBuffer {
        let frames = (seconds * sr as f32).round() as usize;
        let mut samples = Vec::with_capacity(frames * 2);
        for i in 0..frames {
            let t = i as f32 / sr as f32;
            let s = (2.0 * std::f32::consts::PI * f * t).sin();
            samples.push(s * l_gain);
            samples.push(s * r_gain);
        }
        AudioBuffer::stereo(sr, samples).unwrap()
    }

    #[test]
    fn surround_buffer_validates_and_measures_peaks() {
        let mut samples = vec![0.0_f32; 6 * 4];
        samples[0] = 0.25;
        samples[1] = -0.5;
        let buf = SurroundBuffer::new(48_000, samples).unwrap();
        assert_eq!(buf.frames(), 4);
        assert_eq!(buf.channels(), 6);
        assert_eq!(buf.peak(), 0.5);
        assert_eq!(buf.frame(0).unwrap(), [0.25, -0.5, 0.0, 0.0, 0.0, 0.0]);
        assert!(buf.frame(4).is_none());
        assert_eq!(buf.channel_peak(0), 0.25);
        assert_eq!(buf.channel_peak(1), 0.5);
        assert!(SurroundBuffer::new(48_000, vec![0.0; 5]).is_err());
        assert!(SurroundBuffer::new(4_000, vec![0.0; 6]).is_err());
        assert!(SurroundBuffer::new(48_000, vec![f32::NAN; 6]).is_err());
        assert_eq!(WAVE_CHANNEL_MASK_51, 0x3F);
        assert_eq!(Channel51::Lfe as usize, 3);
        assert_eq!(Channel51::Br.id(), "BR");
    }

    #[test]
    fn upmix_centre_side_correlation_and_lfe_are_deterministic() {
        let sr = 48_000;
        let s = SurroundUpmixSettings::default();
        // Correlated stereo tone: energy goes to FC/FL/FR, side is silent, LFE low band.
        let corr = upmix_stereo_to_51(&stereo_tone(sr, 1.0, 60.0, 0.5, 0.5), &s).unwrap();
        assert_eq!(corr.frames(), sr as usize);
        let fc = corr.channel_rms(2);
        let bl = corr.channel_rms(4);
        let br = corr.channel_rms(5);
        assert!(fc > 0.05, "centre should carry correlated energy: {fc}");
        assert!((bl - br).abs() < 1e-4, "bleed should be symmetric: {bl} vs {br}");
        assert!(bl < fc * 0.35, "rears should stay mostly ambient bleed: {bl} vs {fc}");
        assert!(corr.channel_rms(3) > 0.01, "LFE should receive low band");
        let m = measure_51(&corr);
        assert!(m.lfe_hf_ratio_db < -20.0, "LFE ratio {}", m.lfe_hf_ratio_db);
        assert!(m.lr_correlation > 0.99);
        assert_eq!(m.channel_peaks.len(), 6);

        // Hard-panned left tone: zero correlation -> no centre, strong BL/BR side.
        let panned = upmix_stereo_to_51(&stereo_tone(sr, 1.0, 500.0, 0.5, 0.0), &s).unwrap();
        assert!(panned.channel_rms(2) < 0.01, "uncorrelated signal should not hit centre");
        assert!(panned.channel_rms(4) > 0.05 && panned.channel_rms(5) > 0.05);
        assert!((panned.channel_rms(4) - panned.channel_rms(5)).abs() < 0.02);
        let r0 = panned.channel_rms(0);
        assert!(r0 > panned.channel_rms(1), "FL must be louder than FR for left-panned input");

        // Off vs Delay decorrelation changes BR relative to BL.
        let mut s_off = s;
        s_off.surround_mode = SurroundDecorr::Off;
        let off = upmix_stereo_to_51(&stereo_tone(sr, 0.5, 500.0, 0.5, 0.0), &s_off).unwrap();
        let mut s_ap = s;
        s_ap.surround_mode = SurroundDecorr::Allpass;
        let ap = upmix_stereo_to_51(&stereo_tone(sr, 0.5, 500.0, 0.5, 0.0), &s_ap).unwrap();
        assert_ne!(panned.samples(), off.samples());
        assert_ne!(ap.samples(), off.samples());
        let s_delay = &panned;
        // Off still produces both rear channels (opposite-polarity side plus bleed).
        assert!(off.channel_rms(4) > 0.05 && off.channel_rms(5) > 0.05);
        assert!(off.samples() != panned.samples());
        let _ = s_delay;

        // LFE disabled -> zero LFE; bleed disabled -> silent rears for correlated input.
        let mut s_no_lfe = s;
        s_no_lfe.lfe_from_low_band = false;
        let no_lfe = upmix_stereo_to_51(&stereo_tone(sr, 0.5, 60.0, 0.5, 0.5), &s_no_lfe).unwrap();
        assert_eq!(no_lfe.channel_rms(3), 0.0);
        let mut s_no_bleed = s;
        s_no_bleed.ambient_bleed_db = -60.0;
        let quiet_rears = upmix_stereo_to_51(&stereo_tone(sr, 0.5, 60.0, 0.5, 0.5), &s_no_bleed).unwrap();
        assert!(quiet_rears.channel_rms(4) < 0.001);

        // Determinism and settings validation.
        let again = upmix_stereo_to_51(&stereo_tone(sr, 1.0, 60.0, 0.5, 0.5), &s).unwrap();
        assert_eq!(corr.samples(), again.samples());
        let mut bad = s;
        bad.centre_gain_db = 40.0;
        assert!(bad.validate_check_for_test().is_err());
        let mut bad = s;
        bad.surround_highpass_hz = 9000.0;
        assert!(upmix_stereo_to_51(&stereo_tone(sr, 0.2, 100.0, 0.1, 0.1), &bad).is_err());
        assert!(upmix_stereo_to_51(&AudioBuffer::mono(sr, vec![0.0; 10]).unwrap(), &s).is_err());
    }

    // Tiny helper so the test can exercise the private settings validator.
    impl SurroundUpmixSettings {
        fn validate_check_for_test(&self) -> Result<()> {
            validate_upmix(self)
        }
    }

    #[test]
    fn mono_upmix_modes_differ_and_preserve_energy_character() {
        let sr = 48_000;
        let mono = AudioBuffer::mono(sr, vec![0.3_f32; sr as usize]).unwrap();
        let s = SurroundUpmixSettings::default();
        let center = upmix_mono_to_51(&mono, &s, MonoUpmix::Center).unwrap();
        let pair = upmix_mono_to_51(&mono, &s, MonoUpmix::FrontPair).unwrap();
        let wide = upmix_mono_to_51(&mono, &s, MonoUpmix::Wide).unwrap();
        assert_eq!(center.frames(), sr as usize);
        assert!(center.channel_rms(2) > 0.1, "center mode uses FC");
        assert!(pair.channel_rms(2) < 1e-4, "front pair leaves FC silent");
        assert!(pair.channel_rms(0) > 0.15 && pair.channel_rms(1) > 0.15);
        assert!(wide.channel_rms(4) > pair.channel_rms(4));
        assert_ne!(center.samples(), pair.samples());
        assert_ne!(pair.samples(), wide.samples());
        assert!(upmix_mono_to_51(&stereo_tone(sr, 0.1, 100.0, 0.1, 0.1), &s, MonoUpmix::Center).is_err());
        assert_eq!(MonoUpmix::parse("wide"), Some(MonoUpmix::Wide));
        assert_eq!(SurroundDecorr::parse("allpass"), Some(SurroundDecorr::Allpass));
    }

    #[test]
    fn bass_management_moves_low_band_to_lfe_and_keeps_lfe_band_limited() {
        let sr = 48_000;
        // 50 Hz + 400 Hz + 3 kHz stereo mix.
        let frames = sr as usize;
        let mut samples = Vec::with_capacity(frames * 2);
        for i in 0..frames {
            let t = i as f32 / sr as f32;
            let s = 0.25 * (2.0 * std::f32::consts::PI * 50.0 * t).sin()
                + 0.15 * (2.0 * std::f32::consts::PI * 400.0 * t).sin()
                + 0.08 * (2.0 * std::f32::consts::PI * 3000.0 * t).sin();
            samples.push(s);
            samples.push(s * 0.8);
        }
        let stereo = AudioBuffer::stereo(sr, samples).unwrap();
        let mut up = upmix_stereo_to_51(&stereo, &SurroundUpmixSettings::default()).unwrap();
        let before_low = lowpass4(
            &(0..frames)
                .map(|i| up.samples()[i * 6] as f64 + up.samples()[i * 6 + 1] as f64)
                .collect::<Vec<_>>(),
            sr as f64,
            80.0,
        )
        .iter()
        .map(|v| v * v)
        .sum::<f64>();
        let bm = BassManagement::default();
        apply_bass_management(&mut up, &bm).unwrap();
        let after_low = lowpass4(
            &(0..frames)
                .map(|i| up.samples()[i * 6] as f64 + up.samples()[i * 6 + 1] as f64)
                .collect::<Vec<_>>(),
            sr as f64,
            80.0,
        )
        .iter()
        .map(|v| v * v)
        .sum::<f64>();
        assert!(after_low < before_low * 0.02, "mains should lose the low band: {after_low} vs {before_low}");
        assert!(up.channel_rms(3) > 0.02, "LFE should gain the low band");
        let m = measure_51(&up);
        assert!(m.lfe_hf_ratio_db < -20.0, "LFE ratio {}", m.lfe_hf_ratio_db);

        // Replace mode drops existing LFE; Keep mode leaves LFE untouched.
        let mut replaced = upmix_stereo_to_51(&stereo, &SurroundUpmixSettings::default()).unwrap();
        let mut rbm = bm;
        rbm.lfe_mode = LfeMode::Replace;
        rbm.remove_from_mains = false;
        let old_lfe: Vec<f32> = replaced.samples().iter().skip(3).step_by(6).copied().collect();
        apply_bass_management(&mut replaced, &rbm).unwrap();
        let new_lfe: Vec<f32> = replaced.samples().iter().skip(3).step_by(6).copied().collect();
        assert_ne!(old_lfe, new_lfe);
        assert!(replaced.channel_rms(3) > 0.02);

        let mut kept = upmix_stereo_to_51(&stereo, &SurroundUpmixSettings::default()).unwrap();
        let before: Vec<f32> = kept.samples().to_vec();
        let mut kbm = bm;
        kbm.lfe_mode = LfeMode::Keep;
        kbm.remove_from_mains = false;
        apply_bass_management(&mut kept, &kbm).unwrap();
        assert_eq!(kept.samples(), before.as_slice());

        // Validation and route checks.
        let mut bad = bm;
        bad.lfe_lowpass_hz = 500.0;
        assert!(apply_bass_management(&mut up, &bad).is_err());
        let mut bad = bm;
        bad.crossover_hz = 10.0;
        assert!(apply_bass_management(&mut up, &bad).is_err());
        assert_eq!(BassRoute::parse("all-main"), Some(BassRoute::AllMain));
        assert_eq!(LfeMode::parse("add"), Some(LfeMode::Add));
    }

    #[test]
    fn object_panner_routes_to_nearest_speakers_and_lfe_send() {
        let sr = 48_000;
        let mut samples = Vec::with_capacity(sr as usize * 2);
        for i in 0..sr as usize {
            let t = i as f32 / sr as f32;
            let s = 0.4 * (2.0 * std::f32::consts::PI * 55.0 * t).sin()
                + 0.2 * (2.0 * std::f32::consts::PI * 500.0 * t).sin();
            samples.push(s);
            samples.push(s);
        }
        let audio = AudioBuffer::stereo(sr, samples).unwrap();
        let panner = ObjectPanner::default();
        let center_g = panner.gains(0.0, 0.0, 1.0, 25.0).unwrap();
        assert!(center_g[2] > center_g[0] && center_g[2] > center_g[4]);
        let left_g = panner.gains(-30.0, 0.0, 1.0, 20.0).unwrap();
        assert!(left_g[0] > left_g[1] && left_g[0] > left_g[2]);
        let rear_g = panner.gains(-110.0, 0.0, 1.0, 20.0).unwrap();
        assert!(rear_g[4] > rear_g[0] && rear_g[4] > rear_g[2]);
        // Constant power across the five speakers.
        let power: f32 = center_g.iter().map(|g| g * g).sum();
        assert!((power - 1.0).abs() < 1e-4, "power {power}");
        let near = panner.distance_attenuation(1.0);
        let far = panner.distance_attenuation(4.0);
        assert!((near - 1.0).abs() < 1e-6 && far < near);
        assert!(panner.air_cutoff_hz(4.0) < panner.air_cutoff_hz(1.0));
        assert!(panner.gains(200.0, 0.0, 1.0, 20.0).is_err());
        assert!(panner.gains(0.0, 0.0, 1.0, 2.0).is_err());

        let center = SpatialObject {
            audio: audio.clone(),
            azimuth_deg: 0.0,
            elevation_deg: 0.0,
            distance: 1.0,
            gain_db: 0.0,
            spread: 20.0,
            lfe_send: 0.0,
        };
        let rear = SpatialObject {
            azimuth_deg: -110.0,
            lfe_send: 0.0,
            ..center.clone()
        };
        let lfe_obj = SpatialObject {
            azimuth_deg: 0.0,
            lfe_send: 0.8,
            ..center.clone()
        };
        let c = render_objects_51(sr, &[center.clone()], &panner).unwrap();
        assert!(c.channel_rms(2) > c.channel_rms(0), "center object should hit FC");
        assert_eq!(c.channel_rms(3), 0.0, "LFE only via lfe_send");
        let r = render_objects_51(sr, &[rear], &panner).unwrap();
        assert!(r.channel_rms(4) > r.channel_rms(2), "rear-left object should hit BL");
        let l = render_objects_51(sr, &[lfe_obj], &panner).unwrap();
        assert!(l.channel_rms(3) > 0.01, "LFE send should produce LFE");
        let metrics = measure_51(&l);
        assert!(metrics.lfe_hf_ratio_db < -20.0);
        assert!(render_objects_51(sr, &[center], &panner).unwrap().frames() == sr as usize);
    }

    #[test]
    fn downmix_is_itu_style_and_always_safe_mastered() {
        let sr = 48_000;
        let frames = sr as usize;
        let mut samples = vec![0.0_f32; frames * 6];
        for i in 0..frames {
            let t = i as f32 / sr as f32;
            let s = (2.0 * std::f32::consts::PI * 120.0 * t).sin();
            // Deliberately hot channels to exercise the limiter.
            samples[i * 6] = 0.8 * s;
            samples[i * 6 + 1] = 0.8 * s;
            samples[i * 6 + 2] = 0.4 * s;
            samples[i * 6 + 3] = 0.6 * s;
            samples[i * 6 + 4] = 0.5 * s;
            samples[i * 6 + 5] = -0.5 * s;
        }
        let buf = SurroundBuffer::new(sr, samples).unwrap();
        let stereo = downmix_51_to_stereo(&buf, &DownmixSettings::default()).unwrap();
        assert_eq!(stereo.channels(), 2);
        assert_eq!(stereo.frames(), frames);
        assert!(stereo.peak() <= 0.9501, "peak {}", stereo.peak());
        assert!(crate::quality::true_peak_4x(&stereo) <= 0.9501);
        let lufs = crate::quality::integrated_lufs(&stereo).unwrap();
        assert!(lufs.is_finite());

        // LFE mute must be independent of LFE content; Add must change the mix.
        let mut no_lfe = buf.clone();
        for i in 0..frames {
            no_lfe.samples[i * 6 + 3] = 0.0;
        }
        let muted_a = downmix_51_to_stereo(&buf, &DownmixSettings::default()).unwrap();
        let muted_b = downmix_51_to_stereo(&no_lfe, &DownmixSettings::default()).unwrap();
        assert_eq!(muted_a.samples(), muted_b.samples());
        // Quiet LFE-only buffer: Mute yields silence, Add yields bass below the limiter.
        let mut lfe_only = SurroundBuffer::silence(sr, frames).unwrap();
        for i in 0..frames {
            lfe_only.samples[i * 6 + 3] =
                0.3 * (2.0 * std::f32::consts::PI * 60.0 * i as f32 / sr as f32).sin();
        }
        let lfe_muted = downmix_51_to_stereo(&lfe_only, &DownmixSettings::default()).unwrap();
        assert_eq!(lfe_muted.rms(), 0.0);
        let lfe_added = downmix_51_to_stereo(
            &lfe_only,
            &DownmixSettings {
                lfe: LfeDownmix::Add { gain_db: -3.0 },
                ..DownmixSettings::default()
            },
        )
        .unwrap();
        assert!(lfe_added.rms() > 0.1, "LFE add rms {}", lfe_added.rms());
        // LFE Add on a silent-LFE buffer is identical to Mute.
        let no_lfe_add = downmix_51_to_stereo(
            &no_lfe,
            &DownmixSettings {
                lfe: LfeDownmix::Add { gain_db: -3.0 },
                ..DownmixSettings::default()
            },
        )
        .unwrap();
        assert_eq!(no_lfe_add.samples(), muted_b.samples());

        // Surround delay shifts rear contributions; downmix validation.
        let delayed = downmix_51_to_stereo(
            &buf,
            &DownmixSettings {
                surround_delay_ms: 5.0,
                ..DownmixSettings::default()
            },
        )
        .unwrap();
        assert_ne!(delayed.samples(), downmix_51_to_stereo(&buf, &DownmixSettings::default()).unwrap().samples());
        assert!(downmix_51_to_stereo(&buf, &DownmixSettings { centre_db: 50.0, ..DownmixSettings::default() }).is_err());
        assert!(downmix_51_to_stereo(&buf, &DownmixSettings { surround_delay_ms: 99.0, ..DownmixSettings::default() }).is_err());
    }

    #[test]
    fn wav51_extensible_roundtrip_f32_and_i24() {
        let sr = 48_000;
        let mut samples = Vec::with_capacity(sr as usize * 6);
        for i in 0..sr as usize {
            let t = i as f32 / sr as f32;
            for ch in 0..6 {
                samples.push(0.2 * (2.0 * std::f32::consts::PI * (80.0 + 40.0 * ch as f32) * t).sin());
            }
        }
        let buf = SurroundBuffer::new(sr, samples).unwrap();
        let f32_bytes = encode_wav_51(&buf, Wav51Format::F32).unwrap();
        assert_eq!(&f32_bytes[0..4], b"RIFF");
        assert_eq!(&f32_bytes[8..12], b"WAVE");
        assert_eq!(&f32_bytes[12..16], b"fmt ");
        assert_eq!(u32::from_le_bytes([f32_bytes[16], f32_bytes[17], f32_bytes[18], f32_bytes[19]]), 40);
        assert_eq!(u16::from_le_bytes([f32_bytes[20], f32_bytes[21]]), 0xFFFE);
        assert_eq!(u16::from_le_bytes([f32_bytes[22], f32_bytes[23]]), 6);
        assert_eq!(u16::from_le_bytes([f32_bytes[34], f32_bytes[35]]), 32);
        assert_eq!(u16::from_le_bytes([f32_bytes[36], f32_bytes[37]]), 22);
        assert_eq!(u32::from_le_bytes([f32_bytes[40], f32_bytes[41], f32_bytes[42], f32_bytes[43]]), 0x3F);
        assert_eq!(u16::from_le_bytes([f32_bytes[44], f32_bytes[45]]), 3);
        assert_eq!(&f32_bytes[60..64], b"fact");
        assert_eq!(&f32_bytes[72..76], b"data");
        assert_eq!(f32_bytes.len(), 80 + sr as usize * 6 * 4);
        let back = read_wav_51(&f32_bytes).unwrap();
        assert_eq!(back.samples(), buf.samples());

        let i24_bytes = encode_wav_51(&buf, Wav51Format::I24).unwrap();
        assert_eq!(u16::from_le_bytes([i24_bytes[34], i24_bytes[35]]), 24);
        assert_eq!(u16::from_le_bytes([i24_bytes[44], i24_bytes[45]]), 1);
        assert_eq!(i24_bytes.len(), 80 + sr as usize * 6 * 3);
        let back24 = read_wav_51(&i24_bytes).unwrap();
        assert_eq!(back24.frames(), buf.frames());
        for (a, b) in back24.samples().iter().zip(buf.samples()) {
            assert!((a - b).abs() < 1.0e-4, "i24 mismatch {a} vs {b}");
        }
        // Reader rejects truncated / wrong-mask data.
        assert!(read_wav_51(&f32_bytes[..40]).is_err());
        assert!(read_wav_51(b"not a wav").is_err());
        let mut bad_mask = f32_bytes.clone();
        bad_mask[40] = 0x00;
        assert!(read_wav_51(&bad_mask).is_err());
    }

    #[test]
    fn song_51_render_is_limited_measured_and_valid() {
        let mut brief = SongBrief::new(SongStyleId::Ocean, 0x3531_534F);
        brief.bars = Some(4);
        let song = compose_song(&brief).unwrap();
        let (surround, metrics) = render_song_51(&song, 48_000).unwrap();
        assert_eq!(surround.channels(), 6);
        assert!(surround.frames() > 48_000);
        assert!(metrics.sample_peak <= 0.9501, "sample peak {}", metrics.sample_peak);
        assert!(metrics.true_peak_4x <= 0.9501, "true peak {}", metrics.true_peak_4x);
        assert!(metrics.lfe_hf_ratio_db < -20.0, "LFE ratio {}", metrics.lfe_hf_ratio_db);
        assert!(metrics.channel_peaks.iter().all(|p| p.is_finite()));
        assert!(surround.samples().iter().all(|s| s.is_finite()));
        assert!(metrics.integrated_lufs.is_some());
        // Deterministic for the same song.
        let (surround2, metrics2) = render_song_51(&song, 48_000).unwrap();
        assert_eq!(surround.samples(), surround2.samples());
        assert_eq!(metrics, metrics2);
    }

    #[test]
    fn validation_rejects_oversized_peak_and_bright_lfe() {
        let sr = 48_000;
        let frames = sr as usize / 2;
        let mut samples = vec![0.0_f32; frames * 6];
        for i in 0..frames {
            let t = i as f32 / sr as f32;
            let s = 0.2 * (2.0 * std::f32::consts::PI * 60.0 * t).sin();
            samples[i * 6] = s;
            samples[i * 6 + 1] = s;
            samples[i * 6 + 2] = s;
        }
        let buf = SurroundBuffer::new(sr, samples).unwrap();
        let m = validate_surround_51(&buf).unwrap();
        assert!(m.integrated_lufs.is_some());
        assert!(m.click_count == 0, "clicks {}", m.click_count);
        assert!(m.lfe_hf_ratio_db < -20.0);

        let mut loud = buf.clone();
        for s in loud.samples.iter_mut() {
            *s *= 6.0;
        }
        assert!(validate_surround_51(&loud).is_err());

        let mut bright_samples = vec![0.0_f32; frames * 6];
        for i in 0..frames {
            let t = i as f32 / sr as f32;
            bright_samples[i * 6 + 3] = 0.2 * (2.0 * std::f32::consts::PI * 1200.0 * t).sin();
        }
        let bright = SurroundBuffer::new(sr, bright_samples).unwrap();
        let m = measure_51(&bright);
        assert!(m.lfe_hf_ratio_db > -20.0, "bright LFE ratio {}", m.lfe_hf_ratio_db);
        assert!(validate_surround_51(&bright).is_err());

        // Reflection/symmetry sanity for BS.1770 surround weights.
        let l = SurroundBuffer::new(sr, {
            let mut v = vec![0.0_f32; frames * 6];
            for i in 0..frames {
                v[i * 6] = 0.1 * (2.0 * std::f32::consts::PI * 1000.0 * i as f32 / sr as f32).sin();
            }
            v
        })
        .unwrap();
        let bl = SurroundBuffer::new(sr, {
            let mut v = vec![0.0_f32; frames * 6];
            for i in 0..frames {
                v[i * 6 + 4] = 0.1 * (2.0 * std::f32::consts::PI * 1000.0 * i as f32 / sr as f32).sin();
            }
            v
        })
        .unwrap();
        let fl_lufs = measure_51(&l).integrated_lufs.unwrap();
        let bl_lufs = measure_51(&bl).integrated_lufs.unwrap();
        let delta = bl_lufs - fl_lufs;
        assert!((delta - 10.0 * 1.41_f64.log10()).abs() < 0.05, "surround weight delta {delta}");
        // LFE is excluded from loudness.
        let lfe_only = SurroundBuffer::new(sr, {
            let mut v = vec![0.0_f32; frames * 6];
            for i in 0..frames {
                v[i * 6 + 3] = 0.2 * (2.0 * std::f32::consts::PI * 60.0 * i as f32 / sr as f32).sin();
            }
            v
        })
        .unwrap();
        assert!(measure_51(&lfe_only).integrated_lufs.is_none());
    }
}
