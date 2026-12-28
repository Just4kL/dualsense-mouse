//! Voice extraction front-end: band-limited speech isolation, adaptive
//! STFT noise suppression and energy/SNR-based voice activity detection.
//!
//! This module is an original, dependency-free pure-Rust DSP front-end meant
//! to sit *before* speech recognition / voice-command parsing (for example the
//! Just4Sense STT extension with Silero VAD + tinyasr, or another ASR backend).
//! It does not perform speech recognition or command parsing itself.
//!
//! ## Pipeline
//!
//! 1. **Mono + 16 kHz** — stereo is averaged, other sample rates are converted
//!    with the engine's windowed-sinc resampler ([`crate::resample`]).
//! 2. **Voice band** — 2nd-order 80 Hz high-pass (rumble/DC) and 4th-order
//!    7.6 kHz low-pass (voice band, anti-alias for 16 kHz).
//! 3. **Adaptive spectral denoiser** — 512-point STFT (32 ms frames, 128-sample
//!    hop = 8 ms, periodic Hann analysis/synthesis, 75 % overlap, exact COLA).
//!    Noise power is tracked per bin with minimum statistics over ~0.77 s
//!    (Martin-style minimum tracking with a bias ramp).  Gains follow the
//!    classic decision-directed Wiener estimator (Ephraim–Malah a-priori SNR
//!    smoothing with α = 0.92), with gain smoothing and a configurable spectral
//!    floor (default −18 dB).  Ideas are taken from the published DSP
//!    literature and open-source practice (RNNoise's hybrid DSP/RNN framing,
//!    SpeexDSP/WebRTC NS-style spectral suppression); no third-party code or
//!    model weights are copied.
//! 4. **VAD and segments** — per-frame speech-band SNR with hysteresis,
//!    hangover, minimum-duration filtering, pre/post roll and gap merging.
//!    Speech segments are returned with 16 kHz sample positions and seconds.
//! 5. **Voice-only output** — the denoised signal gated to speech segments with
//!    short fade edges (suitable for cutting commands out of a noisy track or
//!    feeding an ASR/VAD backend).
//!
//! The module is deterministic, works offline or block-by-block via repeated
//! calls, and keeps memory bounded by the input length (plus a small fixed
//! STFT history).  Neural full-band enhancement (RNNoise, DeepFilterNet) and
//! source separation against loud music are deliberately left as optional
//! later backends — see `docs/VOICE-PIPELINE.md`.

use std::f64::consts::PI;

use crate::buffer::AudioBuffer;
use crate::error::{AudioError, Result};
use crate::fft::{fft_radix2, ifft_radix2};
use crate::resample::resample;

/// Working sample rate of the voice front-end (16 kHz, standard for ASR/VAD).
pub const VOICE_SAMPLE_RATE: u32 = 16_000;
/// STFT frame length in samples (32 ms at 16 kHz).
pub const VOICE_FRAME_SIZE: usize = 512;
/// STFT hop in samples (8 ms at 16 kHz; 75 % overlap with a 512-sample frame).
pub const VOICE_HOP_SIZE: usize = 128;
/// STFT bin count (`VOICE_FRAME_SIZE / 2 + 1`).
pub const VOICE_BINS: usize = VOICE_FRAME_SIZE / 2 + 1;

/// Voice-band high-pass cutoff (Hz): removes DC, rumble and mic handling noise.
pub const VOICE_HIGH_PASS_HZ: f32 = 80.0;
/// Voice-band low-pass cutoff (Hz): upper edge of the speech band below 8 kHz.
pub const VOICE_LOW_PASS_HZ: f32 = 7_600.0;
/// Number of STFT frames in the minimum-statistics noise history (~0.77 s).
pub const VOICE_NOISE_HISTORY_FRAMES: usize = 96;

/// Configuration of the voice front-end.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VoiceConfig {
    /// Maximum noise attenuation (spectral floor) in dB, `0.0..=30.0`.
    /// 0 disables spectral gating; the default is 18 dB.
    pub noise_reduction_db: f32,
    /// VAD threshold in dB above the estimated noise floor in the speech band,
    /// `0.0..=20.0` (default 4.0 dB).
    pub vad_threshold_db: f32,
    /// Minimum speech-segment duration in milliseconds, `10..=5000` (120 ms).
    pub min_speech_ms: u32,
    /// Hangover after speech drops below the threshold, `0..=5000` ms (240 ms).
    pub hangover_ms: u32,
    /// Extra context kept before a speech segment, `0..=1000` ms (60 ms).
    pub pre_roll_ms: u32,
    /// Extra context kept after a speech segment, `0..=2000` ms (120 ms).
    pub post_roll_ms: u32,
}

impl Default for VoiceConfig {
    fn default() -> Self {
        Self {
            noise_reduction_db: 18.0,
            vad_threshold_db: 4.0,
            min_speech_ms: 120,
            hangover_ms: 240,
            pre_roll_ms: 60,
            post_roll_ms: 120,
        }
    }
}

impl VoiceConfig {
    fn validate(&self) -> Result<()> {
        let finite = self.noise_reduction_db.is_finite()
            && self.vad_threshold_db.is_finite()
            && (0.0..=30.0).contains(&self.noise_reduction_db)
            && (0.0..=20.0).contains(&self.vad_threshold_db);
        if !finite {
            return Err(AudioError::InvalidArgument(format!(
                "voice: noise_reduction_db must be 0..=30 and vad_threshold_db 0..=20 (got {}, {})",
                self.noise_reduction_db, self.vad_threshold_db
            )));
        }
        let ranges = [
            ("min_speech_ms", self.min_speech_ms, 10, 5000),
            ("hangover_ms", self.hangover_ms, 0, 5000),
            ("pre_roll_ms", self.pre_roll_ms, 0, 1000),
            ("post_roll_ms", self.post_roll_ms, 0, 2000),
        ];
        for (name, value, lo, hi) in ranges {
            if value < lo || value > hi {
                return Err(AudioError::InvalidArgument(format!(
                    "voice: {name}={value} outside {lo}..={hi}"
                )));
            }
        }
        Ok(())
    }
}

/// Detected speech segment in the 16 kHz output timeline.
#[derive(Clone, Debug, PartialEq)]
pub struct SpeechSegment {
    /// Start time in seconds of the source recording.
    pub start_seconds: f64,
    /// End time in seconds of the source recording.
    pub end_seconds: f64,
    /// First 16 kHz sample (inclusive).
    pub start_sample: usize,
    /// One-past-last 16 kHz sample (exclusive).
    pub end_sample: usize,
    /// Peak speech-band SNR observed inside the segment (dB).
    pub peak_snr_db: f32,
    /// Mean speech-band SNR inside the segment (dB).
    pub mean_snr_db: f32,
}

impl SpeechSegment {
    /// Segment duration in seconds.
    pub fn duration_seconds(&self) -> f64 {
        self.end_seconds - self.start_seconds
    }
}

/// Objective summary of a voice extraction run.
#[derive(Clone, Debug, PartialEq)]
pub struct VoiceReport {
    /// Input sample rate.
    pub input_sample_rate: u32,
    /// Input channel count.
    pub input_channels: u16,
    /// Input duration in seconds.
    pub input_duration_seconds: f64,
    /// Output sample rate (always [`VOICE_SAMPLE_RATE`]).
    pub output_sample_rate: u32,
    /// Output frames per channel (16 kHz mono).
    pub output_frames: usize,
    /// RMS of the full input in dBFS.
    pub input_rms_dbfs: f32,
    /// RMS of the full denoised output in dBFS.
    pub output_rms_dbfs: f32,
    /// RMS of non-speech regions before denoising, in dBFS.
    pub noise_floor_before_dbfs: f32,
    /// RMS of non-speech regions after denoising, in dBFS.
    pub noise_floor_after_dbfs: f32,
    /// Noise attenuation in non-speech regions (`before - after`), in dB.
    pub noise_attenuation_db: f32,
    /// RMS inside speech segments before denoising, in dBFS.
    pub speech_rms_before_dbfs: f32,
    /// RMS inside speech segments after denoising, in dBFS.
    pub speech_rms_after_dbfs: f32,
    /// Total detected speech duration in seconds.
    pub speech_seconds: f64,
    /// Total non-speech duration in seconds.
    pub noise_seconds: f64,
    /// Fraction of the recording covered by speech segments (`0..=1`).
    pub speech_ratio: f32,
    /// Number of detected speech segments.
    pub segment_count: usize,
    /// Per-frame speech-band SNR in dB (one value per 8 ms hop).
    pub frame_snr_db: Vec<f32>,
}

/// Result of [`enhance_voice`].
#[derive(Clone, Debug, PartialEq)]
pub struct VoiceResult {
    /// Sample rate of all output buffers (16 kHz mono).
    pub sample_rate: u32,
    /// Full denoised 16 kHz mono signal (noise suppression + voice band).
    pub enhanced: AudioBuffer,
    /// Denoised signal gated to the detected speech segments (with pre/post
    /// roll and 5 ms fade edges).  This is the "voice only" extraction.
    pub voice_only: AudioBuffer,
    /// Speech segments in the 16 kHz timeline.
    pub segments: Vec<SpeechSegment>,
    /// Objective summary and diagnostics.
    pub report: VoiceReport,
}

#[inline]
fn smoothstep(x: f64) -> f64 {
    let x = x.clamp(0.0, 1.0);
    x * x * (3.0 - 2.0 * x)
}

#[inline]
fn db_from_rms(v: f64) -> f32 {
    (20.0 * v.max(1e-9).log10()) as f32
}

fn rms_slice(samples: &[f32]) -> f64 {
    if samples.is_empty() {
        return 0.0;
    }
    (samples.iter().map(|&v| (v as f64) * (v as f64)).sum::<f64>() / samples.len() as f64).sqrt()
}

fn biquad_highpass(samples: &mut [f32], sr: f64, cutoff_hz: f64, q: f64) {
    let w0 = 2.0 * PI * cutoff_hz / sr;
    let (sin_w0, cos_w0) = w0.sin_cos();
    let alpha = sin_w0 / (2.0 * q);
    let a0 = 1.0 + alpha;
    let b0 = (1.0 + cos_w0) * 0.5 / a0;
    let b1 = -(1.0 + cos_w0) / a0;
    let b2 = b0;
    let a1 = -2.0 * cos_w0 / a0;
    let a2 = (1.0 - alpha) / a0;
    let (mut x1, mut x2, mut y1, mut y2) = (0.0f64, 0.0f64, 0.0f64, 0.0f64);
    for sample in samples.iter_mut() {
        let x = *sample as f64;
        let y = b0 * x + b1 * x1 + b2 * x2 - a1 * y1 - a2 * y2;
        x2 = x1;
        x1 = x;
        y2 = y1;
        y1 = y;
        *sample = y as f32;
    }
}

fn biquad_lowpass(samples: &mut [f32], sr: f64, cutoff_hz: f64, q: f64) {
    let w0 = 2.0 * PI * cutoff_hz / sr;
    let (sin_w0, cos_w0) = w0.sin_cos();
    let alpha = sin_w0 / (2.0 * q);
    let a0 = 1.0 + alpha;
    let b0 = (1.0 - cos_w0) * 0.5 / a0;
    let b1 = (1.0 - cos_w0) / a0;
    let b2 = b0;
    let a1 = -2.0 * cos_w0 / a0;
    let a2 = (1.0 - alpha) / a0;
    let (mut x1, mut x2, mut y1, mut y2) = (0.0f64, 0.0f64, 0.0f64, 0.0f64);
    for sample in samples.iter_mut() {
        let x = *sample as f64;
        let y = b0 * x + b1 * x1 + b2 * x2 - a1 * y1 - a2 * y2;
        x2 = x1;
        x1 = x;
        y2 = y1;
        y1 = y;
        *sample = y as f32;
    }
}

fn to_voice_rate_mono(input: &AudioBuffer) -> Result<AudioBuffer> {
    let mono = if input.channels() == 1 {
        input.clone()
    } else {
        let frames = input.frames();
        let src = input.samples();
        let mut samples = Vec::with_capacity(frames);
        for i in 0..frames {
            samples.push(0.5 * (src[i * 2] + src[i * 2 + 1]));
        }
        AudioBuffer::mono(input.sample_rate(), samples)?
    };
    if mono.sample_rate() == VOICE_SAMPLE_RATE {
        Ok(mono)
    } else {
        resample(&mono, VOICE_SAMPLE_RATE)
    }
}

/// Extracts voice-band speech from `input`, suppresses noise adaptively and
/// returns the denoised signal, voice-only gated signal, speech segments and
/// an objective report.
///
/// The input can be mono or stereo at any supported sample rate; the output is
/// always 16 kHz mono in `[-1, 1]` (denoised output is soft-limited only if a
/// synthesis overshoot exceeds full scale; normal speech does not clip).
pub fn enhance_voice(input: &AudioBuffer, config: VoiceConfig) -> Result<VoiceResult> {
    config.validate()?;
    let source_rate = input.sample_rate();
    let source_channels = input.channels();
    let input_rms = rms_slice(input.samples());
    let input_duration = if source_rate > 0 {
        input.frames() as f64 / source_rate as f64
    } else {
        0.0
    };

    if input.frames() == 0 {
        let empty = AudioBuffer::mono(VOICE_SAMPLE_RATE, Vec::new())?;
        let report = VoiceReport {
            input_sample_rate: source_rate,
            input_channels: source_channels,
            input_duration_seconds: 0.0,
            output_sample_rate: VOICE_SAMPLE_RATE,
            output_frames: 0,
            input_rms_dbfs: f32::NEG_INFINITY,
            output_rms_dbfs: f32::NEG_INFINITY,
            noise_floor_before_dbfs: f32::NEG_INFINITY,
            noise_floor_after_dbfs: f32::NEG_INFINITY,
            noise_attenuation_db: 0.0,
            speech_rms_before_dbfs: f32::NEG_INFINITY,
            speech_rms_after_dbfs: f32::NEG_INFINITY,
            speech_seconds: 0.0,
            noise_seconds: 0.0,
            speech_ratio: 0.0,
            segment_count: 0,
            frame_snr_db: Vec::new(),
        };
        return Ok(VoiceResult {
            sample_rate: VOICE_SAMPLE_RATE,
            enhanced: empty.clone(),
            voice_only: empty,
            segments: Vec::new(),
            report,
        });
    }

    let mono = to_voice_rate_mono(input)?;
    let raw = mono.samples().to_vec();
    let n = raw.len();
    let sr = VOICE_SAMPLE_RATE as f64;

    // 2. Voice band: rumble/DC high-pass + 4th-order 7.6 kHz anti-alias low-pass.
    let mut filtered = raw.clone();
    let q = std::f64::consts::FRAC_1_SQRT_2;
    biquad_highpass(&mut filtered, sr, VOICE_HIGH_PASS_HZ as f64, q);
    biquad_lowpass(&mut filtered, sr, VOICE_LOW_PASS_HZ as f64, q);
    biquad_lowpass(&mut filtered, sr, VOICE_LOW_PASS_HZ as f64, q);

    let frames = (n + VOICE_HOP_SIZE - 1) / VOICE_HOP_SIZE + 1;
    let ola_len = (frames - 1) * VOICE_HOP_SIZE + VOICE_FRAME_SIZE;
    let mut ola = vec![0.0f64; ola_len];
    // Periodic Hann window: sum of w^2 over 75 % overlap equals 1.5.
    let window: Vec<f64> = (0..VOICE_FRAME_SIZE)
        .map(|i| 0.5 - 0.5 * (2.0 * PI * i as f64 / VOICE_FRAME_SIZE as f64).cos())
        .collect();
    let ola_scale = 1.0 / 1.5;

    let bins = VOICE_BINS;
    let bin_hz = sr / VOICE_FRAME_SIZE as f64;
    let speech_lo = (120.0 / bin_hz).ceil() as usize;
    let speech_hi = ((4_400.0 / bin_hz).floor() as usize).min(bins - 1);
    let floor_gain = 10.0_f64.powf(-(config.noise_reduction_db as f64) / 20.0);
    let history = VOICE_NOISE_HISTORY_FRAMES;
    let mut history_psd = vec![0.0f32; history * bins];
    let mut history_slot = 0usize;
    let mut history_filled = 0usize;
    let mut smooth_psd = vec![0.0f32; bins];
    let mut noise_psd = vec![0.0f32; bins];
    let mut prev_gain2_gamma = vec![0.0f64; bins];
    let mut smooth_gain = vec![1.0f64; bins];
    let mut frame_snr = vec![0.0f32; frames];

    // Voice-band spectral mask (smoothly limits to 80..7600 Hz; the pre-filter
    // already handles most of it, this keeps residual low/high bins quiet).
    let mut band_mask = vec![1.0f64; bins];
    for (k, mask) in band_mask.iter_mut().enumerate().take(bins) {
        let f = k as f64 * bin_hz;
        let low = ((f - 50.0) / 50.0).clamp(0.0, 1.0);
        let high = ((8_000.0 - f) / 600.0).clamp(0.0, 1.0);
        *mask = smoothstep(low) * smoothstep(high);
    }

    let mut re = vec![0.0f64; VOICE_FRAME_SIZE];
    let mut im = vec![0.0f64; VOICE_FRAME_SIZE];
    let mut power = vec![0.0f64; bins];
    let mut gain = vec![0.0f64; bins];

    for m in 0..frames {
        let start = m * VOICE_HOP_SIZE;
        for i in 0..VOICE_FRAME_SIZE {
            let idx = start + i;
            let sample = if idx < n { filtered[idx] as f64 } else { 0.0 };
            re[i] = sample * window[i];
            im[i] = 0.0;
        }
        fft_radix2(&mut re, &mut im);
        for k in 0..bins {
            power[k] = re[k] * re[k] + im[k] * im[k];
        }

        // 3a. Smoothed power history + minimum-statistics noise PSD estimate.
        for k in 0..bins {
            let p = power[k] as f32;
            smooth_psd[k] = if m == 0 { p } else { 0.72 * smooth_psd[k] + 0.28 * p };
            history_psd[history_slot * bins + k] = smooth_psd[k];
        }
        history_slot += 1;
        if history_slot == history {
            history_slot = 0;
            history_filled = history;
        } else {
            history_filled = history_filled.max(history_slot);
        }
        let warmup = history_filled.max(1);
        // Bias compensation for the minimum of temporally smoothed power over
        // ~0.77 s (effective independent samples ≈ 16): the minimum sits about
        // 2.5–2.7× below the mean noise PSD.
        let bias = 1.05 + 1.60 * (warmup as f64 / history as f64);
        for k in 0..bins {
            let mut min_val = f32::INFINITY;
            for j in 0..warmup {
                let v = history_psd[j * bins + k];
                if v < min_val {
                    min_val = v;
                }
            }
            let est = (min_val.max(1e-12) as f64) * bias;
            // Slight smoothing of the noise estimate itself avoids staircase jumps.
            noise_psd[k] = if m == 0 {
                est as f32
            } else {
                (0.75 * noise_psd[k] as f64 + 0.25 * est) as f32
            };
        }

        // 3b. Decision-directed a-priori SNR + Wiener gain.
        let dd_alpha = 0.92;
        let mut smooth_pow = 0.0f64;
        let mut smooth_noise = 0.0f64;
        for k in 0..bins {
            let p = power[k].max(1e-12);
            let noise = (noise_psd[k] as f64).max(1e-12);
            let gamma = (p / noise).clamp(0.0, 1.0e6);
            let xi = (dd_alpha * prev_gain2_gamma[k] + (1.0 - dd_alpha) * (gamma - 1.0).max(0.0))
                .clamp(0.0, 1.0e6);
            let wiener = xi / (1.0 + xi);
            let g = (wiener.max(floor_gain) * band_mask[k]).clamp(0.0, 1.0);
            smooth_gain[k] = if m == 0 {
                g
            } else {
                (0.55 * smooth_gain[k] + 0.45 * g).clamp(0.0, 1.0)
            };
            gain[k] = smooth_gain[k];
            prev_gain2_gamma[k] = (smooth_gain[k] * smooth_gain[k] * gamma).clamp(0.0, 1.0e6);
            if (speech_lo..=speech_hi).contains(&k) {
                smooth_pow += p;
                smooth_noise += noise;
            }
        }
        let snr_db = 10.0 * (smooth_pow / smooth_noise.max(1e-12)).log10();
        frame_snr[m] = snr_db.clamp(-60.0, 80.0) as f32;

        // Optional mild 3-tap frequency smoothing of the gain (reduces musical noise).
        let mut prev_g = gain[0];
        for k in 0..bins {
            let next_g = if k + 1 < bins { gain[k + 1] } else { gain[k] };
            let g = 0.25 * prev_g + 0.5 * gain[k] + 0.25 * next_g;
            prev_g = gain[k];
            re[k] *= g;
            im[k] *= g;
        }
        // Keep Hermitian symmetry for a real inverse transform.
        for k in 1..bins - 1 {
            let mirror = VOICE_FRAME_SIZE - k;
            re[mirror] = re[k];
            im[mirror] = -im[k];
        }
        im[0] = 0.0;
        im[VOICE_FRAME_SIZE / 2] = 0.0;
        ifft_radix2(&mut re, &mut im);
        for i in 0..VOICE_FRAME_SIZE {
            let idx = start + i;
            if idx < ola_len {
                ola[idx] += re[i] * window[i];
            }
        }
    }

    let mut enhanced_vec = vec![0.0f32; n];
    for i in 0..n {
        let v = ola[i] * ola_scale;
        enhanced_vec[i] = if v.is_finite() { (v.clamp(-1.0, 1.0)) as f32 } else { 0.0 };
    }

    // 4. VAD: hysteresis + hangover + minimum duration + pre/post roll + merge.
    let segments = detect_segments(
        &frame_snr,
        frames,
        n,
        &config,
    );

    // 5. Voice-only output: gate the enhanced signal to the final segments with
    // 5 ms raised-cosine fades (80 samples at 16 kHz).
    let mut voice_only = vec![0.0f32; n];
    let fade = ((0.005 * sr) as usize).max(1);
    for seg in &segments {
        let start = seg.start_sample.min(n);
        let end = seg.end_sample.min(n);
        if start >= end {
            continue;
        }
        for i in start..end {
            let left = ((i - start) as f64 / fade as f64).min(1.0);
            let right = ((end - i) as f64 / fade as f64).min(1.0);
            let g = smoothstep(left) * smoothstep(right);
            voice_only[i] = (enhanced_vec[i] as f64 * g) as f32;
        }
    }

    // Report: noise/speech RMS before and after over the final VAD masks.
    let mut speech_mask = vec![false; n];
    for seg in &segments {
        for flag in speech_mask
            .iter_mut()
            .take(seg.end_sample.min(n))
            .skip(seg.start_sample.min(n))
        {
            *flag = true;
        }
    }
    let mut before_speech = Vec::new();
    let mut after_speech = Vec::new();
    let mut before_noise = Vec::new();
    let mut after_noise = Vec::new();
    for i in 0..n {
        if speech_mask[i] {
            before_speech.push(raw[i]);
            after_speech.push(enhanced_vec[i]);
        } else {
            before_noise.push(raw[i]);
            after_noise.push(enhanced_vec[i]);
        }
    }
    let noise_before = rms_slice(&before_noise);
    let noise_after = rms_slice(&after_noise);
    let speech_before = rms_slice(&before_speech);
    let speech_after = rms_slice(&after_speech);
    let speech_seconds: f64 = segments.iter().map(|s| s.duration_seconds()).sum();
    let duration = n as f64 / sr;
    let report = VoiceReport {
        input_sample_rate: source_rate,
        input_channels: source_channels,
        input_duration_seconds: input_duration,
        output_sample_rate: VOICE_SAMPLE_RATE,
        output_frames: n,
        input_rms_dbfs: db_from_rms(input_rms),
        output_rms_dbfs: db_from_rms(rms_slice(&enhanced_vec)),
        noise_floor_before_dbfs: db_from_rms(noise_before),
        noise_floor_after_dbfs: db_from_rms(noise_after),
        noise_attenuation_db: db_from_rms(noise_before) - db_from_rms(noise_after),
        speech_rms_before_dbfs: db_from_rms(speech_before),
        speech_rms_after_dbfs: db_from_rms(speech_after),
        speech_seconds,
        noise_seconds: (duration - speech_seconds).max(0.0),
        speech_ratio: if duration > 0.0 {
            (speech_seconds / duration) as f32
        } else {
            0.0
        },
        segment_count: segments.len(),
        frame_snr_db: frame_snr,
    };

    let enhanced = AudioBuffer::mono(VOICE_SAMPLE_RATE, enhanced_vec)?;
    let voice_only = AudioBuffer::mono(VOICE_SAMPLE_RATE, voice_only)?;
    Ok(VoiceResult {
        sample_rate: VOICE_SAMPLE_RATE,
        enhanced,
        voice_only,
        segments,
        report,
    })
}

/// Builds final speech segments from per-frame speech-band SNR.
fn detect_segments(frame_snr: &[f32], frames: usize, n_samples: usize, config: &VoiceConfig) -> Vec<SpeechSegment> {
    let hop_seconds = VOICE_HOP_SIZE as f64 / VOICE_SAMPLE_RATE as f64;
    let threshold = config.vad_threshold_db;
    let release = (threshold - 2.0).max(0.5);
    let hang_frames = ((config.hangover_ms as f64 / 1000.0) / hop_seconds).ceil() as usize;
    let mut raw: Vec<(usize, usize)> = Vec::new(); // frame indices [start, end)
    let mut active = false;
    let mut start_frame = 0usize;
    let mut last_active = 0usize;
    for m in 0..frames {
        let snr = frame_snr[m];
        if !active {
            if snr >= threshold {
                active = true;
                start_frame = m;
                last_active = m;
            }
        } else if snr >= release {
            last_active = m;
        } else if m.saturating_sub(last_active) > hang_frames {
            raw.push((start_frame, last_active + 1));
            active = false;
        }
    }
    if active {
        raw.push((start_frame, last_active + 1));
    }

    // Convert frames to sample positions with pre/post roll and merge gaps.
    let pre_samples = (config.pre_roll_ms as f64 / 1000.0 * VOICE_SAMPLE_RATE as f64).round() as usize;
    let post_samples = (config.post_roll_ms as f64 / 1000.0 * VOICE_SAMPLE_RATE as f64).round() as usize;
    let mut spans: Vec<(usize, usize)> = raw
        .into_iter()
        .map(|(a, b)| {
            let start = (a * VOICE_HOP_SIZE).saturating_sub(pre_samples);
            let end = ((b - 1) * VOICE_HOP_SIZE + VOICE_HOP_SIZE).saturating_add(post_samples).min(n_samples);
            (start.min(n_samples), end.min(n_samples))
        })
        .filter(|(a, b)| b > a)
        .collect();
    spans.sort_by_key(|s| s.0);
    let mut merged: Vec<(usize, usize)> = Vec::new();
    for (a, b) in spans {
        if let Some(last) = merged.last_mut() {
            if a <= last.1 {
                last.1 = last.1.max(b);
                continue;
            }
        }
        merged.push((a, b));
    }
    let min_samples = (config.min_speech_ms as f64 / 1000.0 * VOICE_SAMPLE_RATE as f64).round() as usize;
    merged.retain(|(a, b)| b - a >= min_samples);

    let mut segments = Vec::new();
    for (start, end) in merged {
        let first_frame = (start / VOICE_HOP_SIZE).min(frames.saturating_sub(1));
        let last_frame = (end / VOICE_HOP_SIZE).min(frames.saturating_sub(1));
        let mut peak = f32::NEG_INFINITY;
        let mut sum = 0.0f32;
        let mut count = 0usize;
        for &v in &frame_snr[first_frame..=last_frame] {
            peak = peak.max(v);
            sum += v;
            count += 1;
        }
        let mean = if count > 0 { sum / count as f32 } else { 0.0 };
        segments.push(SpeechSegment {
            start_seconds: start as f64 / VOICE_SAMPLE_RATE as f64,
            end_seconds: end as f64 / VOICE_SAMPLE_RATE as f64,
            start_sample: start,
            end_sample: end,
            peak_snr_db: if peak.is_finite() { peak } else { 0.0 },
            mean_snr_db: mean,
        });
    }
    segments
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Rng(u64);
    impl Rng {
        fn next(&mut self) -> f32 {
            let mut x = self.0;
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            self.0 = x;
            ((x >> 11) as f64 / (1u64 << 53) as f64 * 2.0 - 1.0) as f32
        }
    }

    /// Synthetic voiced "speech": harmonic glottal-like sources through three
    /// fixed formant bands, with syllable modulation, two phrases and a pause.
    fn synth_voice(rate: u32, seconds: f64, amplitude: f32) -> Vec<f32> {
        let n = (seconds * rate as f64) as usize;
        let mut out = vec![0.0f32; n];
        let phrases = [(0.35, 1.15, 125.0f64), (1.50, 2.25, 180.0f64)];
        for i in 0..n {
            let t = i as f64 / rate as f64;
            let mut v = 0.0f64;
            for &(a, b, f0) in &phrases {
                if t >= a && t <= b {
                    let local = t - a;
                    let env = smoothstep(local / 0.04) * smoothstep((b - t) / 0.06)
                        * (0.75 + 0.25 * (2.0 * PI * 4.2 * local).sin());
                    let mut s = 0.0f64;
                    for h in 1..=28 {
                        let f = f0 * h as f64;
                        if f >= 7_000.0 {
                            break;
                        }
                        let formant = (-((f - 550.0) / 260.0).powi(2)).exp()
                            + 0.8 * (-((f - 1_500.0) / 350.0).powi(2)).exp()
                            + 0.45 * (-((f - 2_600.0) / 450.0).powi(2)).exp();
                        let weight = (formant + 0.02) / (h as f64).sqrt();
                        s += weight * (2.0 * PI * f * local + 0.11 * h as f64).sin();
                    }
                    v += env * s * 0.22;
                }
            }
            out[i] = (v as f32) * amplitude;
        }
        out
    }

    fn to_48k_stereo(mono: &[f32]) -> Vec<f32> {
        // Zero-order hold from 16 kHz to 48 kHz is enough for tests (3x).
        let mut out = Vec::with_capacity(mono.len() * 3 * 2);
        for &v in mono {
            for _ in 0..3 {
                out.push(v);
                out.push(v);
            }
        }
        out
    }

    fn snr_db(signal: &[f32], estimate: &[f32]) -> f64 {
        let mut sig = 0.0f64;
        let mut err = 0.0f64;
        for (&s, &e) in signal.iter().zip(estimate) {
            sig += (s as f64) * (s as f64);
            let d = s as f64 - e as f64;
            err += d * d;
        }
        10.0 * (sig / err.max(1e-18)).log10()
    }

    #[test]
    fn voice_enhancement_improves_snr_and_extracts_speech() {
        let duration = 2.8;
        let rate = 16_000u32;
        let clean = synth_voice(rate, duration, 0.55);
        let mut rng = Rng(0x1234_5678_9ABC_DEF0);
        // Noise at roughly 6–8 dB SNR (measured over the whole file incl. pauses).
        let mut noisy = clean.clone();
        for s in noisy.iter_mut() {
            *s += 0.075 * rng.next();
        }
        let clean_len = clean.len();
        let noisy_buf = AudioBuffer::mono(rate, noisy.clone()).unwrap();
        let result = enhance_voice(&noisy_buf, VoiceConfig::default()).unwrap();

        assert_eq!(result.sample_rate, VOICE_SAMPLE_RATE);
        assert_eq!(result.enhanced.frames(), clean_len);
        assert_eq!(result.voice_only.frames(), clean_len);
        let raw_snr = snr_db(&clean, noisy_buf.samples());
        let enhanced_snr = snr_db(&clean, result.enhanced.samples());
        assert!(
            enhanced_snr > raw_snr + 6.0,
            "denoiser should improve SNR clearly: raw {raw_snr:.2} dB -> enhanced {enhanced_snr:.2} dB"
        );
        assert!(result.enhanced.samples().iter().all(|v| v.is_finite() && v.abs() <= 1.0));

        // Two phrases should be found, with the pause between them not speech.
        assert_eq!(result.segments.len(), 2, "segments: {:?}", result.segments);
        let seg = &result.segments[0];
        assert!(seg.start_seconds <= 0.35 + 0.10, "first start {}", seg.start_seconds);
        assert!(seg.end_seconds >= 1.15 - 0.10, "first end {}", seg.end_seconds);
        assert!(seg.end_seconds < 1.50, "pause should stay open: {}", seg.end_seconds);
        let seg2 = &result.segments[1];
        assert!(seg2.start_seconds <= 1.50 + 0.10, "second start {}", seg2.start_seconds);
        assert!(seg2.end_seconds >= 2.25 - 0.10, "second end {}", seg2.end_seconds);
        assert!(seg2.end_seconds < duration - 0.15, "second end {}", seg2.end_seconds);

        // Voice-only gate: silence in the open pause between the segments,
        // speech kept inside the phrases.
        assert!(seg2.start_seconds > seg.end_seconds + 0.05, "segments should not touch: {:?}", result.segments);
        let pause = ((seg.end_seconds + 0.01) * rate as f64) as usize
            ..((seg2.start_seconds - 0.01) * rate as f64) as usize;
        let pause_rms = rms_slice(&result.voice_only.samples()[pause]);
        let speech_rms = rms_slice(&result.voice_only.samples()[(0.55 * rate as f64) as usize..(0.95 * rate as f64) as usize]);
        assert!(pause_rms < speech_rms * 0.01, "gate leak: pause {pause_rms} speech {speech_rms}");
        assert!(result.report.noise_attenuation_db > 6.0, "noise attenuation {}", result.report.noise_attenuation_db);
        assert!(result.report.speech_seconds > 1.4 && result.report.speech_seconds < 2.5);
        assert_eq!(result.report.segment_count, 2);
        assert_eq!(result.report.output_frames, clean.len());
        assert!(result.report.speech_rms_after_dbfs > result.report.noise_floor_after_dbfs + 12.0);
    }

    #[test]
    fn voice_frontend_accepts_stereo_48k_and_is_deterministic() {
        let rate = 16_000u32;
        let clean = synth_voice(rate, 2.6, 0.55);
        let mut rng = Rng(0xDEAD_BEEF_1234_5678);
        let noisy: Vec<f32> = clean.iter().map(|&v| v + 0.05 * rng.next()).collect();
        let stereo48 = to_48k_stereo(&noisy);
        let input = AudioBuffer::new(48_000, 2, stereo48).unwrap();
        let cfg = VoiceConfig::default();
        let a = enhance_voice(&input, cfg).unwrap();
        let b = enhance_voice(&input, cfg).unwrap();
        assert_eq!(a.enhanced.samples(), b.enhanced.samples());
        assert_eq!(a.voice_only.samples(), b.voice_only.samples());
        assert_eq!(a.segments, b.segments);
        assert_eq!(a.report.frame_snr_db, b.report.frame_snr_db);
        assert_eq!(a.report.input_sample_rate, 48_000);
        assert_eq!(a.report.input_channels, 2);
        assert_eq!(a.enhanced.sample_rate(), VOICE_SAMPLE_RATE);
        assert_eq!(a.enhanced.channels(), 1);
        assert!((a.enhanced.frames() as i64 - (2.6 * 16_000.0) as i64).abs() <= 2);
        assert_eq!(a.segments.len(), 2);
        assert!(a.enhanced.samples().iter().all(|v| v.is_finite()));
    }

    #[test]
    fn noise_only_input_yields_no_speech_and_validation_rejects_bad_config() {
        let rate = 16_000u32;
        let mut rng = Rng(0x0BAD_F00D_CAFE_BABE);
        let noise: Vec<f32> = (0..rate as usize * 2).map(|_| 0.08 * rng.next()).collect();
        let input = AudioBuffer::mono(rate, noise.clone()).unwrap();
        let result = enhance_voice(&input, VoiceConfig::default()).unwrap();
        assert!(result.segments.is_empty(), "noise only should not trigger VAD: {:?}", result.segments);
        assert!(result.report.speech_seconds == 0.0);
        let out_rms = rms_slice(result.enhanced.samples());
        let in_rms = rms_slice(&noise);
        assert!(out_rms < in_rms * 0.8, "noise should be attenuated: {in_rms} -> {out_rms}");
        assert!(result.voice_only.samples().iter().all(|&v| v == 0.0));

        // Empty input is handled without panic.
        let empty = AudioBuffer::mono(rate, Vec::new()).unwrap();
        let e = enhance_voice(&empty, VoiceConfig::default()).unwrap();
        assert_eq!(e.enhanced.frames(), 0);
        assert!(e.segments.is_empty());

        // Parameter validation.
        assert!(enhance_voice(&input, VoiceConfig { noise_reduction_db: 40.0, ..VoiceConfig::default() }).is_err());
        assert!(enhance_voice(&input, VoiceConfig { vad_threshold_db: f32::NAN, ..VoiceConfig::default() }).is_err());
        assert!(enhance_voice(&input, VoiceConfig { min_speech_ms: 0, ..VoiceConfig::default() }).is_err());
        assert!(enhance_voice(&input, VoiceConfig { hangover_ms: 9000, ..VoiceConfig::default() }).is_err());
        // Zero reduction is accepted (gate off, VAD still works).
        let off = enhance_voice(&input, VoiceConfig { noise_reduction_db: 0.0, ..VoiceConfig::default() }).unwrap();
        assert!(off.enhanced.samples().iter().all(|v| v.is_finite()));
    }
}
