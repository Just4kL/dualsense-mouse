//! Learning from music: PCM analysis → style card → original 8/16/32-bit
//! compositions.
//!
//! The engine does not copy recordings. [`analyze_style`] listens to a decoded
//! buffer (any rate, mono/stereo), extracts the musical DNA — tempo and
//! confidence, key/chroma, brightness, energy, dynamic range, build-up slope,
//! onset density and an 8-step intensity curve — and returns a [`StyleCard`].
//! [`compose_from_style_card`] then writes an original score in the card's
//! key/mode/tempo/form/conducting arc, voiced for one of three bit characters:
//!
//! - [`BitCharacter::Eight`] — 8-bit NES/APU chiptune (2 pulse + triangle +
//!   noise, rendered by [`crate::nes_apu::render_smf_chip`], exported `u8`);
//! - [`BitCharacter::Sixteen`] — 16-bit console ensemble (lead/piano/organ/pad/
//!   bass/celesta/drums, rendered by the orchestra engine, exported `i16`);
//! - [`BitCharacter::ThirtyTwo`] — 32-bit studio Master Orchestra (full
//!   sections + conductor, rendered by [`crate::orchestra::render_orchestra`],
//!   exported `f32`).
//!
//! Everything is deterministic and offline; no network, model or external
//! sample is involved.

use crate::buffer::AudioBuffer;
use crate::conductor::ConductorPreset;
use crate::error::{AudioError, Result};
use crate::fft::fft_radix2;
use crate::nes_apu::{render_smf_chip, CHIP_SAMPLE_RATE};
use crate::orchestra::{
    compose_orchestra_conducted, orchestra_plan_frames, orchestra_to_smf, render_orchestra,
    OrchestraScore, OrchestraStyle, MAX_ORCHESTRA_BARS, MAX_ORCHESTRA_BPM, MIN_ORCHESTRA_BPM,
};
use crate::pattern::PatternScale;
use crate::resample::resample;
use crate::sample::SampleFormat;
use crate::wav::{encode_wav, WavWriteOptions};

/// Schema id of a style card summary.
pub const STYLE_CARD_SCHEMA: &str = "dsm.audio.stylecard.v1";
/// Maximum audio duration analysed (seconds); longer buffers are truncated.
pub const MAX_ANALYSIS_SECONDS: f32 = 300.0;
/// Minimum input sample rate accepted for analysis.
pub const MIN_ANALYSIS_SAMPLE_RATE: u32 = 8_000;
/// Maximum input sample rate accepted for analysis.
pub const MAX_ANALYSIS_SAMPLE_RATE: u32 = 192_000;
/// Minimum estimated tempo.
pub const MIN_LEARNED_BPM: u16 = 50;
/// Maximum estimated tempo.
pub const MAX_LEARNED_BPM: u16 = 200;

/// Musical mode inferred from the chroma profile.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum StyleMode {
    /// Major / Ionian.
    Major,
    /// Natural minor / Aeolian.
    Minor,
}

impl StyleMode {
    /// Parses a mode id.
    pub fn parse(id: &str) -> Option<Self> {
        match id {
            "major" => Some(Self::Major),
            "minor" => Some(Self::Minor),
            _ => None,
        }
    }

    /// Stable id.
    pub const fn id(self) -> &'static str {
        match self {
            Self::Major => "major",
            Self::Minor => "minor",
        }
    }

    /// Russian label.
    pub const fn label_ru(self) -> &'static str {
        match self {
            Self::Major => "мажор",
            Self::Minor => "минор",
        }
    }
}

/// Pitch-class names (C = 0).
pub const PITCH_CLASS_NAMES: [&str; 12] = [
    "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
];

/// What the engine learned from one piece of music.
#[derive(Clone, Debug, PartialEq)]
pub struct StyleCard {
    /// Stable slug (`endfield`, `shirabe`, ...).
    pub id: String,
    /// Human-readable title.
    pub title: String,
    /// Analysed duration in seconds.
    pub duration_seconds: f32,
    /// Best tempo estimate (BPM, 50..=200).
    pub bpm: u16,
    /// Autocorrelation confidence `0..=1`.
    pub tempo_confidence: f32,
    /// Top tempo candidates (BPM, best first).
    pub tempo_candidates: Vec<u16>,
    /// Tonic pitch class `0..=11` (C = 0).
    pub tonic: u8,
    /// Inferred mode.
    pub mode: StyleMode,
    /// Key name, e.g. `"C# minor"`.
    pub key_name: String,
    /// Normalised chroma profile `[f32; 12]` (max = 1).
    pub chroma: [f32; 12],
    /// Brightness `0..=1` (log spectral centroid 100 Hz..6 kHz).
    pub brightness: f32,
    /// Overall energy `0..=1` (RMS × 2.5, clamped).
    pub energy: f32,
    /// Dynamic range `0..=1` (`(p95 - p10) / p95` of block RMS).
    pub dynamic_range: f32,
    /// Loudness trend `-1..=1` (positive = builds up toward the end).
    pub build_index: f32,
    /// Onsets per second.
    pub onset_density: f32,
    /// Eight-step loudness curve normalised to `0..=1`.
    pub intensity_curve: [f32; 8],
}

impl StyleCard {
    /// Validates card fields before composing.
    pub fn validate(&self) -> Result<()> {
        if self.id.is_empty() || self.id.len() > 32 {
            return Err(AudioError::InvalidArgument(
                "style card id must be 1..=32 bytes".into(),
            ));
        }
        if !(MIN_LEARNED_BPM..=MAX_LEARNED_BPM).contains(&self.bpm) {
            return Err(AudioError::InvalidArgument(format!(
                "style card bpm {} must be in {MIN_LEARNED_BPM}..={MAX_LEARNED_BPM}",
                self.bpm
            )));
        }
        if self.tonic >= 12 {
            return Err(AudioError::InvalidArgument(format!(
                "style card tonic {} must be in 0..=11",
                self.tonic
            )));
        }
        for (name, value, lo, hi) in [
            ("brightness", self.brightness, 0.0, 1.0),
            ("energy", self.energy, 0.0, 1.0),
            ("dynamic_range", self.dynamic_range, 0.0, 1.0),
            ("build_index", self.build_index, -1.0, 1.0),
            ("tempo_confidence", self.tempo_confidence, 0.0, 1.0),
        ] {
            if !value.is_finite() || !(lo..=hi).contains(&value) {
                return Err(AudioError::InvalidArgument(format!(
                    "style card {name} {value} must be in {lo}..={hi}"
                )));
            }
        }
        if !self.onset_density.is_finite() || !(0.0..=64.0).contains(&self.onset_density) {
            return Err(AudioError::InvalidArgument(format!(
                "style card onset_density {} must be in 0..=64",
                self.onset_density
            )));
        }
        for &v in self.chroma.iter().chain(self.intensity_curve.iter()) {
            if !v.is_finite() || !(0.0..=1.0).contains(&v) {
                return Err(AudioError::InvalidArgument(
                    "style card curves must be finite and in 0..=1".into(),
                ));
            }
        }
        Ok(())
    }

    /// Suggested conducting preset from the learned dynamics.
    pub fn conductor_preset(&self) -> ConductorPreset {
        if self.build_index > 0.12 {
            ConductorPreset::MasterArc
        } else if self.build_index < -0.12 {
            ConductorPreset::Slowdown
        } else if self.dynamic_range > 0.55 {
            ConductorPreset::Maneuver
        } else {
            ConductorPreset::Hold
        }
    }

    /// Suggested full-orchestra style for the 32-bit character.
    pub fn orchestra_style(&self) -> OrchestraStyle {
        if self.energy > 0.55 && self.brightness > 0.45 {
            OrchestraStyle::Epic
        } else {
            OrchestraStyle::Hybrid
        }
    }

    /// Manual JSON (stable key order, no external crates).
    pub fn to_json(&self) -> String {
        let num = |v: f32, digits: usize| -> String {
            let factor = 10_f32.powi(digits as i32);
            let r = (v * factor).round() / factor;
            format!("{r}")
        };
        let chroma = self
            .chroma
            .iter()
            .map(|v| num(*v, 4))
            .collect::<Vec<_>>()
            .join(", ");
        let curve = self
            .intensity_curve
            .iter()
            .map(|v| num(*v, 4))
            .collect::<Vec<_>>()
            .join(", ");
        let candidates = self
            .tempo_candidates
            .iter()
            .map(|b| b.to_string())
            .collect::<Vec<_>>()
            .join(", ");
        format!(
            "{{\"schema\":\"{STYLE_CARD_SCHEMA}\",\"id\":\"{}\",\"title\":\"{}\",\"duration_seconds\":{},\"bpm\":{},\"tempo_confidence\":{},\"tempo_candidates\":[{}],\"tonic\":{},\"mode\":\"{}\",\"key_name\":\"{}\",\"chroma\":[{}],\"brightness\":{},\"energy\":{},\"dynamic_range\":{},\"build_index\":{},\"onset_density\":{},\"intensity_curve\":[{}]}}",
            self.id,
            self.title.replace('"', "'"),
            num(self.duration_seconds, 2),
            self.bpm,
            num(self.tempo_confidence, 4),
            candidates,
            self.tonic,
            self.mode.id(),
            self.key_name,
            chroma,
            num(self.brightness, 4),
            num(self.energy, 4),
            num(self.dynamic_range, 4),
            num(self.build_index, 4),
            num(self.onset_density, 3),
            curve
        )
    }
}

/// Bit character of an original composition.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BitCharacter {
    /// 8-bit NES/APU chiptune (2 pulse + triangle + noise), `u8` PCM.
    Eight,
    /// 16-bit console ensemble, `i16` PCM.
    Sixteen,
    /// 32-bit studio Master Orchestra, `f32` PCM.
    ThirtyTwo,
}

impl BitCharacter {
    /// All characters, 8 → 16 → 32.
    pub const ALL: [Self; 3] = [Self::Eight, Self::Sixteen, Self::ThirtyTwo];

    /// Bit depth.
    pub const fn bits(self) -> u8 {
        match self {
            Self::Eight => 8,
            Self::Sixteen => 16,
            Self::ThirtyTwo => 32,
        }
    }

    /// Stable id.
    pub const fn id(self) -> &'static str {
        match self {
            Self::Eight => "8",
            Self::Sixteen => "16",
            Self::ThirtyTwo => "32",
        }
    }

    /// Russian label.
    pub const fn label_ru(self) -> &'static str {
        match self {
            Self::Eight => "8 бит · NES/APU",
            Self::Sixteen => "16 бит · консольный ансамбль",
            Self::ThirtyTwo => "32 бит · мастер-оркестр",
        }
    }

    /// English label.
    pub const fn label_en(self) -> &'static str {
        match self {
            Self::Eight => "8-bit · NES/APU",
            Self::Sixteen => "16-bit · console ensemble",
            Self::ThirtyTwo => "32-bit · master orchestra",
        }
    }

    /// Renderer used for the character.
    pub const fn renderer(self) -> &'static str {
        match self {
            Self::Eight => "nes_apu",
            Self::Sixteen | Self::ThirtyTwo => "orchestra",
        }
    }

    /// WAV sample format for export.
    pub const fn sample_format(self) -> SampleFormat {
        match self {
            Self::Eight => SampleFormat::U8,
            Self::Sixteen => SampleFormat::I16,
            Self::ThirtyTwo => SampleFormat::F32,
        }
    }

    /// Sample format id (`u8`, `i16`, `f32`).
    pub const fn format_id(self) -> &'static str {
        match self {
            Self::Eight => "u8",
            Self::Sixteen => "i16",
            Self::ThirtyTwo => "f32",
        }
    }

    /// Parses `8`, `16` or `32`.
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim() {
            "8" => Some(Self::Eight),
            "16" => Some(Self::Sixteen),
            "32" => Some(Self::ThirtyTwo),
            _ => None,
        }
    }
}

/// Result info of a bit-character render.
#[derive(Clone, Debug, PartialEq)]
pub struct BitRenderInfo {
    /// Character used.
    pub character: BitCharacter,
    /// Renderer id (`nes_apu` or `orchestra`).
    pub renderer: &'static str,
    /// Output sample rate.
    pub sample_rate: u32,
    /// Output frames.
    pub frames: usize,
    /// Output peak.
    pub peak: f32,
    /// Output RMS.
    pub rms: f32,
    /// Output duration in seconds.
    pub duration_seconds: f64,
}

fn next_power_of_two(n: usize) -> usize {
    let mut p = 1_usize;
    while p < n {
        p <<= 1;
    }
    p
}

fn mono_samples(buffer: &AudioBuffer) -> Vec<f32> {
    let channels = buffer.channels() as usize;
    let samples = buffer.samples();
    if channels <= 1 {
        return samples.to_vec();
    }
    samples
        .chunks(channels)
        .map(|frame| frame.iter().copied().sum::<f32>() / channels as f32)
        .collect()
}

/// Analyses a decoded buffer and extracts a [`StyleCard`].
pub fn analyze_style(id: &str, title: &str, buffer: &AudioBuffer) -> Result<StyleCard> {
    let sample_rate = buffer.sample_rate();
    if !(MIN_ANALYSIS_SAMPLE_RATE..=MAX_ANALYSIS_SAMPLE_RATE).contains(&sample_rate) {
        return Err(AudioError::InvalidArgument(format!(
            "style analysis sample rate {sample_rate} must be in {MIN_ANALYSIS_SAMPLE_RATE}..={MAX_ANALYSIS_SAMPLE_RATE}"
        )));
    }
    if buffer.is_empty() {
        return Err(AudioError::InvalidArgument(
            "style analysis needs a non-empty buffer".into(),
        ));
    }
    let slug = id.trim();
    let slug_ok = !slug.is_empty()
        && slug.len() <= 32
        && slug
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        && slug.chars().next().map(|c| c.is_ascii_alphanumeric()).unwrap_or(false);
    if !slug_ok {
        return Err(AudioError::InvalidArgument(
            "style card id must be 1..=32 chars of a-z, 0-9 or '-' and start alphanumeric".into(),
        ));
    }
    let slug = slug.to_string();
    let mono = mono_samples(buffer);
    let sr = sample_rate as f64;
    let max_samples = ((MAX_ANALYSIS_SECONDS as f64) * sr).round() as usize;
    let mono = if mono.len() > max_samples {
        &mono[..max_samples]
    } else {
        &mono[..]
    };
    let duration = mono.len() as f64 / sr;
    if duration < 1.0 {
        return Err(AudioError::InvalidArgument(
            "style analysis needs at least 1 second of audio".into(),
        ));
    }

    // Frame setup: ~90 ms window, 75% overlap.
    let nfft = next_power_of_two((sr * 0.09) as usize).clamp(1024, 8192);
    let hop = nfft / 4;
    let window: Vec<f64> = (0..nfft)
        .map(|i| 0.5 - 0.5 * ((2.0 * std::f64::consts::PI * i as f64) / nfft as f64).cos())
        .collect();
    let bin_hz = sr / nfft as f64;

    let mut chroma_acc = [0.0_f64; 12];
    let mut centroid_sum = 0.0_f64;
    let mut centroid_weight = 0.0_f64;
    let mut flux: Vec<f64> = Vec::new();
    let mut prev_mag: Vec<f64> = Vec::new();
    let mut energy_sum = 0.0_f64;

    // Block RMS envelope (up to 64 equal blocks) for dynamics/build.
    let block_count = 64_usize.min(mono.len().max(1));
    let block_len = mono.len() / block_count;
    let mut block_rms = vec![0.0_f64; block_count.max(1)];
    for (b, slot) in block_rms.iter_mut().enumerate() {
        let start = b * block_len;
        let end = if b + 1 == block_count { mono.len() } else { start + block_len };
        if end > start {
            let sum: f64 = mono[start..end].iter().map(|&s| (s as f64) * (s as f64)).sum();
            *slot = (sum / (end - start) as f64).sqrt();
        }
    }

    let mut re = vec![0.0_f64; nfft];
    let mut im = vec![0.0_f64; nfft];
    let mut frame_index = 0_usize;
    while frame_index + nfft <= mono.len() {
        let start = frame_index;
        for i in 0..nfft {
            re[i] = mono[start + i] as f64 * window[i];
            im[i] = 0.0;
        }
        fft_radix2(&mut re, &mut im);
        let half = nfft / 2;
        let mut mag = vec![0.0_f64; half];
        let mut frame_energy = 0.0_f64;
        let mut weighted_sum = 0.0_f64;
        let mut freq_sum = 0.0_f64;
        let mut flux_frame = 0.0_f64;
        for k in 0..half {
            let m = (re[k] * re[k] + im[k] * im[k]).sqrt();
            mag[k] = m;
            frame_energy += m * m;
            let f = k as f64 * bin_hz;
            if k > 0 {
                weighted_sum += f * m;
                freq_sum += m;
            }
            if k < prev_mag.len() {
                let d = m - prev_mag[k];
                if d > 0.0 {
                    flux_frame += d;
                }
            }
            if (55.0..=2000.0).contains(&f) {
                let midi = 69.0 + 12.0 * (f / 440.0).log2();
                let class = (midi.round() as i64).rem_euclid(12) as usize;
                chroma_acc[class] += m * m;
            }
        }
        if freq_sum > 1e-9 {
            let centroid = weighted_sum / freq_sum;
            centroid_sum += centroid * frame_energy;
            centroid_weight += frame_energy;
        }
        energy_sum += frame_energy;
        if !prev_mag.is_empty() {
            flux.push(flux_frame);
        }
        prev_mag = mag;
        frame_index += hop;
    }
    let frame_rate = sr / hop as f64;

    // ---- tempo via autocorrelation of the onset (spectral flux) envelope ----
    let (bpm, confidence, candidates) = if flux.len() >= 32 {
        let mean = flux.iter().sum::<f64>() / flux.len() as f64;
        let centered: Vec<f64> = flux.iter().map(|v| v - mean).collect();
        let ac0: f64 = centered.iter().map(|v| v * v).sum::<f64>();
        let autocorr = |lag: usize| -> f64 {
            if lag == 0 || lag >= centered.len() || ac0 <= 1e-12 {
                return 0.0;
            }
            let sum: f64 = centered[..centered.len() - lag]
                .iter()
                .zip(centered[lag..].iter())
                .map(|(a, b)| a * b)
                .sum();
            sum / ac0
        };
        let score_for = |bpm_u: u16| -> f64 {
            let lag1 = 60.0 / bpm_u as f64 * frame_rate;
            let l1 = lag1.round() as usize;
            let l2 = (lag1 * 2.0).round() as usize;
            let l4 = (lag1 * 4.0).round() as usize;
            let mut score = autocorr(l1);
            if l2 < centered.len() {
                score += 0.5 * autocorr(l2);
            }
            if l4 < centered.len() {
                score += 0.25 * autocorr(l4);
            }
            // A small half-beat bonus helps fast tempi but must not let a
            // 16th-note ostinato masquerade as a ~200 BPM beat.
            let half = (lag1 * 0.5).round() as usize;
            if half > 0 {
                score += 0.10 * autocorr(half);
            }
            score
        };
        let mut scored: Vec<(f64, u16)> = (MIN_LEARNED_BPM..=MAX_LEARNED_BPM)
            .map(|bpm_u| (score_for(bpm_u), bpm_u))
            .collect();
        scored.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
        let mut best_score = scored[0].0;
        let mut best_bpm = scored[0].1;
        // Fold very fast estimates (~>180 BPM) to half-time when the half
        // tempo explains the pulse almost as well (common for dense mixes).
        if best_bpm > 180 {
            let half_bpm = best_bpm / 2;
            if half_bpm >= MIN_LEARNED_BPM {
                if let Some(&(half_score, _)) = scored.iter().find(|(_, bpm_u)| *bpm_u == half_bpm) {
                    if half_score >= best_score * 0.8 {
                        best_bpm = half_bpm;
                        best_score = half_score;
                    }
                }
            }
        }
        let mean_score = scored.iter().map(|(s, _)| *s).sum::<f64>() / scored.len() as f64;
        let mut candidates: Vec<u16> = vec![best_bpm];
        for &(_, bpm_u) in &scored {
            if candidates.iter().all(|c| (*c as i32 - bpm_u as i32).abs() >= 4) {
                candidates.push(bpm_u);
                if candidates.len() >= 3 {
                    break;
                }
            }
        }
        let conf = if best_score > 1e-9 {
            ((best_score - mean_score.max(0.0)) / best_score).clamp(0.0, 1.0)
        } else {
            0.0
        };
        (best_bpm, conf as f32, candidates)
    } else {
        (120, 0.0, vec![120])
    };

    // ---- key: Krumhansl-style major/minor template correlation ----
    const MAJOR: [f64; 12] = [6.35, 2.23, 3.48, 2.33, 4.38, 4.09, 2.52, 5.19, 2.39, 3.66, 2.29, 2.88];
    const MINOR: [f64; 12] = [6.33, 2.68, 3.52, 5.38, 2.60, 3.53, 2.54, 4.75, 3.98, 2.69, 3.34, 3.17];
    let chroma_max = chroma_acc.iter().copied().fold(0.0_f64, f64::max).max(1e-12);
    let chroma_norm: [f32; 12] = std::array::from_fn(|i| (chroma_acc[i] / chroma_max) as f32);
    let chroma_centered: [f64; 12] = std::array::from_fn(|i| chroma_acc[i] / chroma_max - 0.5);
    let corr = |template: &[f64; 12], shift: usize| -> f64 {
        let tm = template.iter().sum::<f64>() / 12.0;
        let mut num = 0.0;
        let mut den_t = 0.0;
        let mut den_c = 0.0;
        for i in 0..12 {
            let t = template[(i + 12 - shift) % 12] - tm;
            let c = chroma_centered[i];
            num += t * c;
            den_t += t * t;
            den_c += c * c;
        }
        if den_t <= 1e-12 || den_c <= 1e-12 {
            0.0
        } else {
            num / (den_t * den_c).sqrt()
        }
    };
    let mut best_key = (0_usize, StyleMode::Major, f64::NEG_INFINITY);
    for tonic in 0..12 {
        for (mode, template) in [(StyleMode::Major, &MAJOR), (StyleMode::Minor, &MINOR)] {
            let c = corr(template, tonic);
            if c > best_key.2 {
                best_key = (tonic, mode, c);
            }
        }
    }
    let (tonic, mode, _) = best_key;
    let key_name = format!("{} {}", PITCH_CLASS_NAMES[tonic], mode.label_ru());

    // ---- brightness / energy / dynamics ----
    let mean_centroid = if centroid_weight > 1e-12 {
        centroid_sum / centroid_weight
    } else {
        0.0
    };
    let brightness = ((mean_centroid.max(100.0) / 100.0).log2() / (6000.0_f64 / 100.0).log2())
        .clamp(0.0, 1.0) as f32;
    let rms = (block_rms.iter().map(|v| v * v).sum::<f64>() / block_rms.len().max(1) as f64).sqrt();
    let _ = energy_sum;
    let energy = (rms * 2.5).clamp(0.0, 1.0) as f32;
    let mut sorted_rms = block_rms.clone();
    sorted_rms.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let p10 = sorted_rms[(sorted_rms.len() as f64 * 0.10) as usize % sorted_rms.len()];
    let p95 = sorted_rms[((sorted_rms.len() as f64 * 0.95) as usize).min(sorted_rms.len() - 1)];
    let dynamic_range = if p95 > 1e-9 {
        ((p95 - p10) / p95).clamp(0.0, 1.0)
    } else {
        0.0
    };
    // Intensity curve: 8 octiles of the block RMS, normalised to p95.
    let mut intensity_curve = [0.0_f32; 8];
    for (slot_index, slot) in intensity_curve.iter_mut().enumerate() {
        let from = slot_index * block_rms.len() / 8;
        let to = ((slot_index + 1) * block_rms.len() / 8).max(from + 1).min(block_rms.len());
        let part = &block_rms[from..to];
        let avg = part.iter().sum::<f64>() / part.len().max(1) as f64;
        *slot = if p95 > 1e-9 { (avg / p95).clamp(0.0, 1.0) as f32 } else { 0.0 };
    }
    let max_slot = intensity_curve.iter().cloned().fold(0.0_f32, f32::max);
    if max_slot > 1e-6 {
        for v in &mut intensity_curve {
            *v = (*v / max_slot).clamp(0.0, 1.0);
        }
    }
    // Build index: linear regression slope of block RMS over normalised time.
    let n = block_rms.len();
    let mean_y = block_rms.iter().sum::<f64>() / n as f64;
    let mut cov = 0.0;
    let mut var = 0.0;
    for (i, &y) in block_rms.iter().enumerate() {
        let x = if n > 1 { i as f64 / (n - 1) as f64 - 0.5 } else { 0.0 };
        cov += x * (y - mean_y);
        var += x * x;
    }
    let raw_slope = if var > 1e-12 { cov / var } else { 0.0 };
    let build_index = if p95 > 1e-9 {
        (raw_slope / p95).clamp(-1.0, 1.0)
    } else {
        0.0
    };
    // Onset density: flux peaks above mean + 0.5 std, per second.
    let onset_density = if flux.len() >= 8 {
        let mean = flux.iter().sum::<f64>() / flux.len() as f64;
        let var = flux.iter().map(|v| (v - mean) * (v - mean)).sum::<f64>() / flux.len() as f64;
        let threshold = mean + 0.5 * var.sqrt();
        let count = (1..flux.len() - 1)
            .filter(|&i| flux[i] > threshold && flux[i] >= flux[i - 1] && flux[i] >= flux[i + 1])
            .count();
        (count as f64 / duration).clamp(0.0, 64.0)
    } else {
        0.0
    };

    let card = StyleCard {
        id: slug,
        title: title.chars().take(120).collect(),
        duration_seconds: duration as f32,
        bpm,
        tempo_confidence: confidence.clamp(0.0, 1.0),
        tempo_candidates: candidates,
        tonic: tonic as u8,
        mode,
        key_name,
        chroma: chroma_norm,
        brightness,
        energy,
        dynamic_range: dynamic_range as f32,
        build_index: build_index as f32,
        onset_density: onset_density as f32,
        intensity_curve,
    };
    card.validate()?;
    Ok(card)
}

/// Practical tempo for composing from a card: very slow estimates (< 70 BPM,
/// e.g. a ballad half-tempo) are doubled so 8-bar loops stay lively; a
/// half-time estimate below 90 BPM is also doubled when its exact double is
/// one of the card's tempo candidates (e.g. 77 → 154).
pub fn learned_bpm(card: &StyleCard) -> u16 {
    let bpm = card.bpm as u32;
    let double_candidate = bpm < 90
        && card
            .tempo_candidates
            .iter()
            .any(|&candidate| candidate as u32 == bpm * 2);
    let doubled = if bpm < 70 || double_candidate {
        (bpm * 2).min(MAX_ORCHESTRA_BPM as u32)
    } else {
        bpm
    };
    doubled.clamp(MIN_ORCHESTRA_BPM as u32, MAX_ORCHESTRA_BPM as u32) as u16
}

/// Composes an original score from a learned card for the given bit character.
///
/// The card's tonic/mode/tempo/form drive an original composition (no notes or
/// samples of the analysed recording are copied). 8-bit filters the score to
/// the four NES/APU channels (lead, pad, bass, drums); 16-bit to a console
/// ensemble; 32-bit keeps the full master orchestra.
pub fn compose_from_style_card(
    card: &StyleCard,
    bit: BitCharacter,
    bars: u16,
    seed: u64,
) -> Result<OrchestraScore> {
    card.validate()?;
    if !(1..=MAX_ORCHESTRA_BARS).contains(&bars) {
        return Err(AudioError::InvalidArgument(format!(
            "learned composition bars {bars} must be in 1..={MAX_ORCHESTRA_BARS}"
        )));
    }
    let root_midi = 60 + card.tonic % 12;
    let scale = match card.mode {
        StyleMode::Major => PatternScale::Major,
        StyleMode::Minor => PatternScale::NaturalMinor,
    };
    let bpm = learned_bpm(card);
    let preset = card.conductor_preset();
    let base_style = match bit {
        BitCharacter::Eight => OrchestraStyle::Arcade,
        BitCharacter::Sixteen => OrchestraStyle::Hybrid,
        BitCharacter::ThirtyTwo => card.orchestra_style(),
    };
    let card_hash = {
        let mut h = 0xCBF2_9CE4_8422_2325_u64;
        for &b in card.id.as_bytes() {
            h ^= b as u64;
            h = h.wrapping_mul(0x0000_0100_0000_01B3);
        }
        h
    };
    let mut score = compose_orchestra_conducted(base_style, root_midi, scale, bpm, bars, seed ^ card_hash, preset)?;
    match bit {
        BitCharacter::Eight => {
            let keep = ["synth_lead", "synth_pad", "synth_bass", "drums"];
            score.parts.retain(|p| keep.contains(&p.section.as_str()));
            if score.parts.len() < 3 {
                return Err(AudioError::TooLarge(
                    "8-bit composition could not keep the NES channels".into(),
                ));
            }
        }
        BitCharacter::Sixteen => {
            let keep = ["synth_lead", "piano", "organ", "synth_pad", "synth_bass", "celesta", "drums"];
            let filtered: Vec<_> = score
                .parts
                .iter()
                .filter(|p| keep.contains(&p.section.as_str()))
                .cloned()
                .collect();
            if filtered.len() >= 4 {
                score.parts = filtered;
            }
        }
        BitCharacter::ThirtyTwo => {}
    }
    score.title = format!("Learned · {} · {}-bit", card.id, bit.bits());
    score.validate()?;
    Ok(score)
}

/// Renders a score with the bit character's engine and returns stats.
pub fn render_bit_score(
    score: &OrchestraScore,
    bit: BitCharacter,
    sample_rate: u32,
) -> Result<(AudioBuffer, BitRenderInfo)> {
    let buffer = match bit {
        BitCharacter::Eight => {
            let smf = orchestra_to_smf(score)?;
            let chip = render_smf_chip(&smf)?;
            if chip.sample_rate() == sample_rate {
                chip
            } else {
                resample(&chip, sample_rate)?
            }
        }
        BitCharacter::Sixteen | BitCharacter::ThirtyTwo => render_orchestra(score, sample_rate)?.0,
    };
    let info = BitRenderInfo {
        character: bit,
        renderer: bit.renderer(),
        sample_rate: buffer.sample_rate(),
        frames: buffer.frames(),
        peak: buffer.peak(),
        rms: buffer.rms(),
        duration_seconds: buffer.duration_seconds(),
    };
    Ok((buffer, info))
}

/// Encodes a rendered buffer as a WAV in the character's sample format
/// (`u8` for 8-bit, `i16` for 16-bit, `f32` for 32-bit), deterministic.
pub fn encode_bit_wav(buffer: &AudioBuffer, bit: BitCharacter) -> Result<Vec<u8>> {
    encode_wav(buffer, bit.sample_format(), WavWriteOptions::default())
}

/// Exact loop length in frames of a learned composition (without tail).
pub fn learned_loop_frames(score: &OrchestraScore, sample_rate: u32) -> Result<u64> {
    orchestra_plan_frames(score, sample_rate)
}

/// Chip sample rate re-exported for callers checking 8-bit output rates.
pub const LEARNED_CHIP_SAMPLE_RATE: u32 = CHIP_SAMPLE_RATE;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::orchestra::orchestra_duration_seconds;

    fn synth_click_track(sample_rate: u32, seconds: u32, bpm: u32) -> AudioBuffer {
        let frames = (sample_rate * seconds) as usize;
        let mut samples = vec![0.0_f32; frames];
        let beat_frames = (60.0 / bpm as f64 * sample_rate as f64).round() as usize;
        // A minor arpeggio bed (A3-C4-E4) with a click on every beat.
        let notes = [220.0_f32, 261.63, 329.63];
        for (i, slot) in samples.iter_mut().enumerate() {
            let t = i as f32 / sample_rate as f32;
            let note = notes[(i / (beat_frames / 2).max(1)) % notes.len()];
            let mut v = 0.16 * (2.0 * std::f32::consts::PI * note * t).sin();
            if i % beat_frames < (sample_rate as usize / 40).max(8) {
                let n = (i % beat_frames) as f32 / sample_rate as f32;
                v += 0.55 * (-n * 90.0).exp() * (2.0 * std::f32::consts::PI * 1800.0 * n).sin();
            }
            *slot = v.clamp(-1.0, 1.0);
        }
        AudioBuffer::mono(sample_rate, samples).unwrap()
    }

    #[test]
    fn analyze_style_extracts_tempo_key_and_dynamics() {
        let buffer = synth_click_track(22_050, 12, 120);
        let card = analyze_style("test-click", "Test clicks", &buffer).unwrap();
        card.validate().unwrap();
        assert!((card.bpm as i32 - 120).abs() <= 2 || card.tempo_candidates.iter().any(|b| (*b as i32 - 120).abs() <= 2), "bpm {} candidates {:?}", card.bpm, card.tempo_candidates);
        assert!(card.tempo_candidates.len() <= 3 && !card.tempo_candidates.is_empty());
        assert!(card.tempo_confidence >= 0.0 && card.tempo_confidence <= 1.0);
        assert_eq!(card.tonic, 9, "A minor bed: {}", card.key_name);
        assert_eq!(card.mode, StyleMode::Minor);
        assert!(card.key_name.starts_with("A "));
        assert!(card.chroma[9] > 0.5 && card.chroma[0] > 0.3 && card.chroma[4] > 0.3, "chroma {:?}", card.chroma);
        assert!((card.duration_seconds - 12.0).abs() < 0.01);
        assert!(card.energy > 0.05 && card.brightness > 0.1, "energy {} brightness {}", card.energy, card.brightness);
        assert!(card.intensity_curve.len() == 8);
        assert!(card.intensity_curve.iter().any(|&v| v > 0.5));
        assert!(card.onset_density > 0.5, "onsets {}", card.onset_density);
        let json = card.to_json();
        assert!(json.contains("\"schema\":\"dsm.audio.stylecard.v1\""));
        assert!(json.contains("\"mode\":\"minor\""));
        // Invalid inputs are rejected.
        assert!(analyze_style("Bad Id", "x", &buffer).is_err());
        assert!(analyze_style("ok", "x", &AudioBuffer::mono(8000, vec![0.0; 8000]).unwrap()).is_ok());
        assert!(analyze_style("ok", "x", &AudioBuffer::silence(8000, 2, 10).unwrap()).is_err());
        assert!(StyleMode::parse("minor") == Some(StyleMode::Minor));
        assert!(StyleMode::parse("dorian").is_none());
    }

    #[test]
    fn build_slope_is_positive_for_crescendo_and_negative_for_diminuendo() {
        let sr = 8_000_u32;
        let n = sr as usize * 8;
        let mut up = Vec::with_capacity(n);
        let mut down = Vec::with_capacity(n);
        for i in 0..n {
            let t = i as f32 / sr as f32;
            let tone = (2.0 * std::f32::consts::PI * 330.0 * t).sin();
            let x = i as f32 / n as f32;
            up.push(0.05 + 0.5 * x * tone);
            down.push((0.05 + 0.5 * (1.0 - x)) * tone);
        }
        let a = analyze_style("up", "Up", &AudioBuffer::mono(sr, up).unwrap()).unwrap();
        let b = analyze_style("down", "Down", &AudioBuffer::mono(sr, down).unwrap()).unwrap();
        assert!(a.build_index > 0.2, "build {}", a.build_index);
        assert!(b.build_index < -0.2, "build {}", b.build_index);
        assert!(a.dynamic_range > 0.5 && b.dynamic_range > 0.5);
        assert_eq!(a.conductor_preset(), ConductorPreset::MasterArc);
        assert_eq!(b.conductor_preset(), ConductorPreset::Slowdown);
    }

    #[test]
    fn bit_characters_parse_and_export_formats() {
        assert_eq!(BitCharacter::parse("8"), Some(BitCharacter::Eight));
        assert_eq!(BitCharacter::parse("16"), Some(BitCharacter::Sixteen));
        assert_eq!(BitCharacter::parse("32"), Some(BitCharacter::ThirtyTwo));
        assert!(BitCharacter::parse("24").is_none());
        for bit in BitCharacter::ALL {
            assert!(!bit.label_ru().is_empty() && !bit.label_en().is_empty());
            assert_eq!(bit.format_id(), match bit {
                BitCharacter::Eight => "u8",
                BitCharacter::Sixteen => "i16",
                BitCharacter::ThirtyTwo => "f32",
            });
            assert_eq!(bit.bits(), match bit { BitCharacter::Eight => 8, BitCharacter::Sixteen => 16, BitCharacter::ThirtyTwo => 32 });
        }
        assert_eq!(BitCharacter::Eight.sample_format(), SampleFormat::U8);
        assert_eq!(BitCharacter::Sixteen.sample_format(), SampleFormat::I16);
        assert_eq!(BitCharacter::ThirtyTwo.sample_format(), SampleFormat::F32);
    }

    fn sample_card() -> StyleCard {
        StyleCard {
            id: "endfield".into(),
            title: "Endfield".into(),
            duration_seconds: 120.0,
            bpm: 120,
            tempo_confidence: 0.6,
            tempo_candidates: vec![120, 156, 60],
            tonic: 2,
            mode: StyleMode::Minor,
            key_name: "D minor".into(),
            chroma: [0.4, 0.1, 1.0, 0.2, 0.5, 0.3, 0.1, 0.2, 0.1, 0.2, 0.1, 0.1],
            brightness: 0.72,
            energy: 0.61,
            dynamic_range: 0.55,
            build_index: 0.40,
            onset_density: 3.2,
            intensity_curve: [0.3, 0.35, 0.5, 0.65, 0.8, 0.95, 1.0, 0.6],
        }
    }

    #[test]
    fn learned_cards_compose_and_render_8_16_32_bit_compositions() {
        let card = sample_card();
        card.validate().unwrap();
        assert_eq!(card.conductor_preset(), ConductorPreset::MasterArc);
        assert_eq!(card.orchestra_style(), OrchestraStyle::Epic);
        // 8-bit: NES/APU renderer, mono-ish chiptune, exported u8.
        let eight = compose_from_style_card(&card, BitCharacter::Eight, 2, 5).unwrap();
        assert_eq!(eight.parts.len(), 4, "8-bit keeps 4 NES channels: {:?}", eight.section_ids());
        assert!(eight.section_ids().contains(&"synth_lead") && eight.section_ids().contains(&"drums"));
        assert!(eight.conductor.is_some());
        let (buf8, info8) = render_bit_score(&eight, BitCharacter::Eight, 8_000).unwrap();
        assert_eq!(info8.renderer, "nes_apu");
        assert_eq!(buf8.sample_rate(), 8_000);
        assert_eq!(buf8.channels(), 2);
        assert!(buf8.frames() > 4_000, "8-bit frames {} (dur {})", buf8.frames(), orchestra_duration_seconds(&eight).unwrap());
        assert!(buf8.peak() > 0.02 && buf8.peak() <= 1.0, "8-bit peak {}", buf8.peak());
        let wav8 = encode_bit_wav(&buf8, BitCharacter::Eight).unwrap();
        assert_eq!(&wav8[0..4], b"RIFF");
        assert_eq!(u16::from_le_bytes([wav8[20], wav8[21]]), 1); // PCM
        assert_eq!(u16::from_le_bytes([wav8[34], wav8[35]]), 8); // U8

        // 16-bit: console ensemble (organ/piano/celesta/synth), exported i16.
        let sixteen = compose_from_style_card(&card, BitCharacter::Sixteen, 2, 5).unwrap();
        assert!(sixteen.parts.len() >= 4 && sixteen.parts.len() <= 7, "16-bit parts {:?}", sixteen.section_ids());
        let (buf16, info16) = render_bit_score(&sixteen, BitCharacter::Sixteen, 8_000).unwrap();
        assert_eq!(info16.renderer, "orchestra");
        assert!(buf16.peak() > 0.02 && buf16.frames() > 4_000);
        let wav16 = encode_bit_wav(&buf16, BitCharacter::Sixteen).unwrap();
        assert_eq!(u16::from_le_bytes([wav16[20], wav16[21]]), 1);
        assert_eq!(u16::from_le_bytes([wav16[34], wav16[35]]), 16);

        // 32-bit: full master orchestra in float32.
        let thirtytwo = compose_from_style_card(&card, BitCharacter::ThirtyTwo, 2, 5).unwrap();
        assert_eq!(thirtytwo.section_ids().len(), 18);
        let (buf32, info32) = render_bit_score(&thirtytwo, BitCharacter::ThirtyTwo, 8_000).unwrap();
        assert_eq!(info32.renderer, "orchestra");
        assert!(buf32.peak() > 0.02);
        let wav32 = encode_bit_wav(&buf32, BitCharacter::ThirtyTwo).unwrap();
        assert_eq!(u16::from_le_bytes([wav32[20], wav32[21]]), 3); // IEEE float
        assert_eq!(u16::from_le_bytes([wav32[34], wav32[35]]), 32);
        assert_eq!(learned_loop_frames(&thirtytwo, 8_000).unwrap() > 0, true);
        // Determinism and validation.
        let again = compose_from_style_card(&card, BitCharacter::Eight, 2, 5).unwrap();
        assert_eq!(eight, again);
        assert!(compose_from_style_card(&card, BitCharacter::Eight, 0, 5).is_err());
        let mut bad = card.clone();
        bad.bpm = 300;
        assert!(bad.validate().is_err());
        let mut bad = card;
        bad.tonic = 12;
        assert!(bad.validate().is_err());
    }
}
