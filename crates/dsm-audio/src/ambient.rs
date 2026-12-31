//! Spatial ambient generative bed (Step 3, 0.2.14-beta.2).
//!
//! Original, deterministic, zero-dependency synthesis of a seamless ambient
//! loop: a detuned pad bed in a chosen mode, sparse inharmonic bell
//! "butterflies" on periodic orbits, periodic noise swells, a sub drone and
//! slow motion. The stereo P0 path runs through a dedicated FxBus preset
//! (hall reverb, chorus, tempo-free delay, width) and `MasterChain`
//! (`process_cyclic_with_report`) so the tail wraps modulo the loop length.
//! 5.1 rendering is planned for Step 4 (`surround.rs`).

use crate::buffer::AudioBuffer;
use crate::error::{AudioError, Result};
use crate::fx::{
    ChorusSettings, DelaySettings, EqBand, EqSettings, FxBus, FxPreset, ReverbKind,
    StudioReverbSettings, WidthSettings,
};
use crate::mastering::{MasterChain, MasterSettings};
use crate::quality::{integrated_lufs, true_peak_4x};
use crate::limiter::Limiter;

/// Output target (P0 implements stereo; Surround51 is reserved for Step 4).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpatialTarget {
    Stereo,
    Surround51,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AmbientMode {
    Lydian,
    Dorian,
    Aeolian,
    Pentatonic,
}

impl AmbientMode {
    pub const fn id(self) -> &'static str {
        match self {
            Self::Lydian => "lydian",
            Self::Dorian => "dorian",
            Self::Aeolian => "aeolian",
            Self::Pentatonic => "pentatonic",
        }
    }
    pub const fn intervals(self) -> &'static [u8] {
        match self {
            Self::Lydian => &[0, 2, 4, 6, 7, 9, 11],
            Self::Dorian => &[0, 2, 3, 5, 7, 9, 10],
            Self::Aeolian => &[0, 2, 3, 5, 7, 8, 10],
            Self::Pentatonic => &[0, 2, 4, 7, 9],
        }
    }
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "lydian" => Some(Self::Lydian),
            "dorian" => Some(Self::Dorian),
            "aeolian" | "minor" => Some(Self::Aeolian),
            "pentatonic" | "penta" => Some(Self::Pentatonic),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AmbientSpatialConfig {
    pub seed: u64,
    pub sample_rate: u32,
    pub duration_seconds: f32,
    pub root_midi: u8,
    pub mode: AmbientMode,
    pub density: f32,
    pub motion: f32,
    pub brightness: f32,
    pub width: f32,
    pub reverb_mix: f32,
    pub target: SpatialTarget,
    pub lufs_target: Option<f32>,
}

impl Default for AmbientSpatialConfig {
    fn default() -> Self {
        Self {
            seed: 1,
            sample_rate: 48_000,
            duration_seconds: 30.0,
            root_midi: 50,
            mode: AmbientMode::Lydian,
            density: 0.35,
            motion: 0.40,
            brightness: 0.45,
            width: 0.85,
            reverb_mix: 0.45,
            target: SpatialTarget::Stereo,
            lufs_target: Some(-20.0),
        }
    }
}

impl AmbientSpatialConfig {
    pub fn validate(&self) -> Result<()> {
        let _ = (self.seed, self.root_midi);
        if !(8_000..=192_000).contains(&self.sample_rate) {
            return Err(AudioError::InvalidArgument(format!("ambient sample rate {} invalid", self.sample_rate)));
        }
        if !self.duration_seconds.is_finite() || !(8.0..=300.0).contains(&self.duration_seconds) {
            return Err(AudioError::InvalidArgument(format!("ambient duration_seconds {} must be in 8..=300", self.duration_seconds)));
        }
        if !(24..=84).contains(&self.root_midi) {
            return Err(AudioError::InvalidArgument("ambient root_midi must be in 24..=84".into()));
        }
        for (n, v) in [("density", self.density), ("motion", self.motion), ("brightness", self.brightness), ("width", self.width), ("reverb_mix", self.reverb_mix)] {
            if !v.is_finite() || !(0.0..=1.0).contains(&v) {
                return Err(AudioError::InvalidArgument(format!("ambient {n} {v} must be in 0..=1")));
            }
        }
        if self.width > 1.0 {
            // width is used as a scale factor for the M/S widener (0..1 -> 0.8..1.4)
        }
        if let Some(l) = self.lufs_target {
            if !l.is_finite() || !(-40.0..=-10.0).contains(&l) {
                return Err(AudioError::InvalidArgument("ambient lufs_target must be in -40..=-10".into()));
            }
        }
        // SpatialTarget::Surround51 is rendered by `render_ambient_spatial_51`.
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AmbientSpatialReport {
    pub frames: usize,
    pub events: usize,
    pub layers: usize,
    pub true_peak_4x: f32,
    pub integrated_lufs: Option<f64>,
}

#[derive(Clone, Copy)]
struct Rng(u64);
impl Rng {
    fn new(seed: u64) -> Self { Self(seed ^ 0xA5A5_5A5A_1234_5678) }
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        self.0 ^ (self.0 >> 29)
    }
    fn unit(&mut self) -> f32 { (self.next() >> 40) as f32 / (1u64 << 24) as f32 }
    fn bipolar(&mut self) -> f32 { self.unit() * 2.0 - 1.0 }
}

fn midi_hz(midi: f32) -> f64 {
    440.0 * 2.0_f64.powf((midi as f64 - 69.0) / 12.0)
}

/// Quantizes a frequency to an integer number of cycles over `duration_s`, so
/// continuous oscillators wrap seamlessly at the loop boundary.
fn loop_hz(freq_hz: f64, duration_s: f64) -> f64 {
    (freq_hz * duration_s).round().max(1.0) / duration_s
}

fn ambient_fx_preset(cfg: &AmbientSpatialConfig) -> FxPreset {
    let bright = cfg.brightness;
    let hall_rt = 3.2 + 2.8 * (1.0 - cfg.motion) as f32;
    FxPreset {
        name: "ambient-spatial",
        eq: EqSettings {
            enabled: true,
            bands: vec![
                EqBand::HighPass { freq_hz: 22.0, q: 0.707 },
                EqBand::HighShelf { freq_hz: 7000.0, gain_db: -3.0 + 5.0 * bright },
            ],
            output_db: 0.0,
        },
        compressor: crate::fx::CompressorSettings::default(),
        saturator: crate::fx::SaturatorSettings::default(),
        chorus: ChorusSettings {
            enabled: true,
            rate_hz: 0.20,
            depth_ms: 4.0,
            centre_ms: 18.0,
            feedback: 0.10,
            mix: 0.22,
            voices: 4,
            spread: 0.85,
        },
        delay: DelaySettings {
            enabled: true,
            time_l_ms: 540.0,
            time_r_ms: 760.0,
            sync_beats: None,
            bpm: 90.0,
            feedback: 0.32,
            cross_feed: 0.75,
            tone_hz: 2800.0 + 3000.0 * bright,
            low_cut_hz: 180.0,
            mix: 0.16,
        },
        reverb: StudioReverbSettings {
            enabled: true,
            kind: ReverbKind::Hall,
            rt60_s: hall_rt.clamp(2.0, 9.0),
            damping: 0.40,
            predelay_ms: 30.0,
            size: 1.0,
            diffusion: 0.75,
            low_cut_hz: 120.0,
            high_cut_hz: 6000.0 + 6000.0 * bright,
            modulation: 0.2,
            width: 1.0,
            mix: cfg.reverb_mix.clamp(0.0, 0.9),
        },
        width: WidthSettings {
            enabled: true,
            width: (0.85 + 0.65 * cfg.width).clamp(0.5, 1.5),
            bass_mono: true,
            bass_mono_hz: 110.0,
            pan: 0.0,
            mid_gain_db: 0.0,
            side_gain_db: 0.0,
        },
        output_gain_db: 0.0,
    }
}

/// Renders a seamless stereo ambient loop (`dsm.ambient.v1`).
pub fn render_ambient_spatial(cfg: AmbientSpatialConfig) -> Result<(AudioBuffer, AmbientSpatialReport)> {
    cfg.validate()?;
    let sr = cfg.sample_rate;
    let sr_f = sr as f64;
    let dur = cfg.duration_seconds as f64;
    let loop_frames = (dur * sr_f).round().max(1.0) as usize;
    let tail_frames = (sr_f * 6.0).round() as usize;
    let total = loop_frames + tail_frames;
    let mut out = vec![0.0_f32; total * 2];
    let mut rng = Rng::new(cfg.seed);
    let intervals = cfg.mode.intervals();
    let root = cfg.root_midi as f64;

    // 1) Pad bed: 5..7 voices from the mode, each 3 slightly detuned partials.
    let voices = 5 + ((cfg.density * 2.99) as usize).min(2);
    let detunes = [-0.07_f64, 0.0, 0.08];
    for v in 0..voices {
        let deg = v % intervals.len();
        let octave = 12.0 * (v / intervals.len()) as f64;
        let midi = root + 12.0 + intervals[deg] as f64 + octave * 0.5;
        let base_hz = midi_hz(midi as f32);
        let pan_base = if voices > 1 { v as f64 / (voices - 1) as f64 * 2.0 - 1.0 } else { 0.0 } * 0.55;
        let k_amp = 1 + (v % 3);
        let phase_amp = rng.unit() as f64 * std::f64::consts::TAU;
        let gain = (0.055 / (1.0 + 0.18 * v as f64)) * (0.75 + 0.5 * cfg.brightness as f64);
        for (pi, cents) in detunes.iter().enumerate() {
            let f = loop_hz(base_hz * 2.0_f64.powf(*cents / 1200.0), dur);
            let pan = (pan_base + (pi as f64 - 1.0) * 0.18).clamp(-1.0, 1.0);
            let (pl, pr) = (((pan + 1.0) * 0.5).sqrt(), ((1.0 - pan) * 0.5).sqrt());
            let phase = rng.unit() as f64 * std::f64::consts::TAU;
            let partial_gain = if pi == 1 { 1.0 } else { 0.55 };
            for i in 0..total {
                let t = i as f64 / sr_f;
                let amp = 0.68 + 0.32 * (std::f64::consts::TAU * k_amp as f64 * t / dur + phase_amp).sin();
                // Slow periodic timbre motion: second harmonic breathes with the LFO.
                let th = std::f64::consts::TAU * f * t + phase;
                let s = (th.sin() + 0.16 * (2.0 * th).sin() * (0.5 + 0.5 * (cfg.brightness as f64))) * amp * gain * partial_gain;
                out[i * 2] += (s * pl) as f32;
                out[i * 2 + 1] += (s * pr) as f32;
            }
        }
    }

    // 2) Sub drone: root - octave, periodically breathing.
    {
        let sub_hz = loop_hz(midi_hz((root - 12.0) as f32), dur);
        let k = 1 + (cfg.motion * 2.0) as usize;
        let phase = rng.unit() as f64 * std::f64::consts::TAU;
        let gain = 0.075;
        for i in 0..total {
            let t = i as f64 / sr_f;
            let amp = 0.7 + 0.3 * (std::f64::consts::TAU * k as f64 * t / dur + phase).sin();
            let s = (std::f64::consts::TAU * sub_hz * t).sin() * amp * gain;
            out[i * 2] += s as f32;
            out[i * 2 + 1] += s as f32;
        }
    }

    // 3) Periodic noise "wind/ocean" swells: sum of many mode-quantized partials
    //    in the 350..1800 Hz band with periodic swell envelopes and stereo drift.
    {
        let partials = 18usize;
        let k_swell = 1 + (cfg.motion * 3.0) as usize;
        for p in 0..partials {
            let frac = (p as f64 + 0.5) / partials as f64;
            let freq = 350.0 + 1450.0 * frac * frac + rng.unit() as f64 * 40.0;
            let f = loop_hz(freq, dur);
            let phase = rng.unit() as f64 * std::f64::consts::TAU;
            let swell_phase = rng.unit() as f64 * std::f64::consts::TAU;
            let pan_phase = rng.unit() as f64 * std::f64::consts::TAU;
            let pan = pan_phase.sin() * 0.65;
            let (pl, pr) = (((pan + 1.0) * 0.5).sqrt(), ((1.0 - pan) * 0.5).sqrt());
            let gain = (0.010 + 0.012 * cfg.density as f64) / (1.0 + frac * 2.0);
            for i in 0..total {
                let t = i as f64 / sr_f;
                let sw = (std::f64::consts::TAU * (k_swell as f64) * t / dur + swell_phase).sin();
                let env = 0.25 + 0.75 * (0.5 + 0.5 * sw).powi(2);
                let s = (std::f64::consts::TAU * f * t + phase).sin() * env * gain;
                out[i * 2] += (s * pl) as f32;
                out[i * 2 + 1] += (s * pr) as f32;
            }
        }
    }

    // 4) Sparse inharmonic bell "butterflies" (1 / 2.76 / 5.40 / 8.93 partials)
    //    placed on deterministic periodic orbits; tails fold into the loop.
    let bell_count = ((cfg.density as f64 * 0.35 * dur).round() as usize).clamp(1, 64);
    let ratios = [1.0_f64, 2.76, 5.40, 8.93];
    let partial_amps = [1.0_f64, 0.42, 0.20, 0.10];
    for b in 0..bell_count {
        let frac = (b as f64 + 0.15 + 0.7 * rng.unit() as f64) / bell_count as f64;
        let t0 = (frac * dur).clamp(0.0, (dur - 0.05).max(0.0));
        let deg = (rng.next() as usize) % intervals.len();
        let octave = 12.0 * (1 + (rng.next() as usize % 2)) as f64;
        let midi = root + 24.0 + intervals[deg] as f64 + octave;
        let base = midi_hz(midi as f32);
        let tau = 1.5 + 2.5 * rng.unit() as f64;
        let pan: f64 = if cfg.motion > 0.02 {
            ((std::f64::consts::TAU * (t0 / dur) * (1 + b % 3) as f64 + rng.unit() as f64).sin()) * 0.75
        } else {
            rng.bipolar() as f64 * 0.5
        };
        let (pl, pr): (f64, f64) = (((pan + 1.0) * 0.5_f64).sqrt(), ((1.0 - pan) * 0.5_f64).sqrt());
        let start = (t0 * sr_f).round() as usize;
        let len = ((tau * 5.0) * sr_f).min((total - start) as f64) as usize;
        let gain = 0.055 * (0.65 + 0.5 * cfg.brightness as f64) / (1.0 + 0.15 * ratios.len() as f64);
        for i in 0..len {
            let t = i as f64 / sr_f;
            let env = (t / 0.004).min(1.0) * (-t / tau).exp();
            let mut s = 0.0_f64;
            for (ri, ratio) in ratios.iter().enumerate() {
                s += partial_amps[ri] * (std::f64::consts::TAU * base * ratio * t + ri as f64 * 0.7).sin();
            }
            let v = (s * env * gain) as f32;
            let idx = (start + i).min(total - 1);
            out[idx * 2] += v * pl as f32;
            out[idx * 2 + 1] += v * pr as f32;
        }
    }

    // 5) FxBus preset (hall/chorus/delay/width) over the buffer + tail, then
    //    fold the whole tail modulo the loop length and run cyclic mastering.
    let fx_preset = ambient_fx_preset(&cfg);
    fx_preset.validate()?;
    let raw = AudioBuffer::stereo(sr, out)?;
    let mut bus = FxBus::new(sr, &fx_preset)?;
    let processed = bus.process(&raw, None)?;
    let mut folded = vec![0.0_f32; loop_frames * 2];
    for frame in 0..processed.frames() {
        let src = frame * 2;
        let dst = (frame % loop_frames) * 2;
        let l = processed.samples()[src];
        let r = processed.samples()[src + 1];
        folded[dst] += l;
        folded[dst + 1] += r;
    }
    for v in folded.iter_mut() {
        *v = if v.is_finite() { v.clamp(-4.0, 4.0) } else { 0.0 };
    }
    let folded_buf = AudioBuffer::stereo(sr, folded)?;
    let master_settings = MasterSettings {
        tone: EqSettings::default(),
        glue: crate::fx::CompressorSettings {
            enabled: true,
            threshold_db: -22.0,
            ratio: 1.6,
            attack_ms: 35.0,
            release_ms: 350.0,
            knee_db: 10.0,
            makeup_db: 0.0,
            mix: 0.45,
            rms_ms: 0.0,
            sidechain: crate::fx::SidechainSource::SelfFull,
        },
        color: crate::fx::SaturatorSettings::default(),
        width: WidthSettings::default(),
        limiter: Limiter::safe_master(),
        drive_gain: 1.0,
        target_lufs: cfg.lufs_target,
    };
    master_settings.validate()?;
    let chain = MasterChain::new(sr, &master_settings)?;
    let (out_buf, report) = chain.process_cyclic_with_report(&folded_buf)?;
    let layers = 5usize;
    Ok((
        out_buf.clone(),
        AmbientSpatialReport {
            frames: out_buf.frames(),
            events: bell_count,
            layers,
            true_peak_4x: true_peak_4x(&out_buf),
            integrated_lufs: integrated_lufs(&out_buf).or(report.post.integrated_lufs),
        },
    ))
}

/// Renders the ambient bed as 5.1 (`dsm.ambient.v1`, Step 4): the stereo loop
/// is upmixed with wide rear bleed (`-24 dB`) and a conservative `-12 dB` LFE
/// low band, then limited with a linked 6-channel `safe_master` envelope and
/// validated (true peak <= 0.95, LFE > 180 Hz at least 20 dB down).
pub fn render_ambient_spatial_51(
    cfg: AmbientSpatialConfig,
) -> Result<(crate::surround::SurroundBuffer, AmbientSpatialReport)> {
    cfg.validate()?;
    let mut stereo_cfg = cfg;
    stereo_cfg.target = SpatialTarget::Stereo;
    let (stereo, base) = render_ambient_spatial(stereo_cfg)?;
    let upmix_settings = crate::surround::SurroundUpmixSettings {
        ambient_bleed_db: -24.0,
        lfe_gain_db: -12.0,
        ..crate::surround::SurroundUpmixSettings::default()
    };
    let upmixed = crate::surround::upmix_stereo_to_51(&stereo, &upmix_settings)?;
    let limited = Limiter::safe_master().process_surround(&upmixed, 1.0)?;
    let metrics = crate::surround::validate_surround_51(&limited)?;
    Ok((
        limited,
        AmbientSpatialReport {
            frames: base.frames,
            events: base.events,
            layers: base.layers,
            true_peak_4x: metrics.true_peak_4x,
            integrated_lufs: metrics.integrated_lufs.or(base.integrated_lufs),
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn small_ambient() -> AmbientSpatialConfig {
        AmbientSpatialConfig {
            seed: 42,
            sample_rate: 48_000,
            duration_seconds: 8.0,
            root_midi: 50,
            mode: AmbientMode::Lydian,
            density: 0.35,
            motion: 0.40,
            brightness: 0.45,
            width: 0.85,
            reverb_mix: 0.40,
            target: SpatialTarget::Stereo,
            lufs_target: Some(-20.0),
        }
    }

    #[test]
    fn config_and_mode_validation() {
        let cfg = small_ambient();
        cfg.validate().unwrap();
        let mut bad = cfg;
        bad.duration_seconds = 4.0;
        assert!(bad.validate().is_err());
        bad = cfg;
        bad.density = 2.0;
        assert!(bad.validate().is_err());
        bad = cfg;
        bad.reverb_mix = 2.0;
        assert!(bad.validate().is_err());
        let mut surround_cfg = cfg;
        surround_cfg.target = SpatialTarget::Surround51;
        surround_cfg.validate().unwrap();
        assert_eq!(AmbientMode::parse("lydian"), Some(AmbientMode::Lydian));
        assert_eq!(AmbientMode::parse("penta"), Some(AmbientMode::Pentatonic));
        assert_eq!(AmbientMode::Aeolian.intervals().len(), 7);
        assert_eq!(AmbientMode::Pentatonic.intervals().len(), 5);
    }

    #[test]
    fn ambient_loop_is_seamless_deterministic_and_mastered() {
        let cfg = small_ambient();
        let (a, rep) = render_ambient_spatial(cfg).unwrap();
        assert_eq!(a.frames(), 8 * 48_000);
        assert_eq!(a.channels(), 2);
        assert_eq!(rep.frames, a.frames());
        assert_eq!(rep.layers, 5);
        assert!(rep.events >= 1 && rep.events <= 64);
        assert!(a.samples().iter().all(|v| v.is_finite()));
        assert!(a.rms() > 0.005, "ambient loop too quiet: {}", a.rms());
        assert!(rep.true_peak_4x <= 0.96, "true peak {}", rep.true_peak_4x);
        assert!(a.peak() <= 0.950001, "sample peak {}", a.peak());
        let lufs = rep.integrated_lufs.expect("LUFS");
        assert!((lufs - (-20.0)).abs() < 3.0, "ambient LUFS {lufs}");
        // Loop boundary continuity: first and last samples close.
        let s = a.samples();
        let edge = (s[0] - s[s.len() - 2]).abs().max((s[1] - s[s.len() - 1]).abs());
        assert!(edge < 0.25, "loop boundary click {edge}");
        // Determinism.
        let (b, rep2) = render_ambient_spatial(cfg).unwrap();
        assert_eq!(a.samples(), b.samples());
        assert_eq!(rep, rep2);
        // Different seed/mode changes audio.
        let mut other = cfg;
        other.seed = 43;
        other.mode = AmbientMode::Aeolian;
        let (c, _) = render_ambient_spatial(other).unwrap();
        assert_ne!(a.samples(), c.samples());
    }

    #[test]
    fn ambient_density_and_lufs_options_work() {
        let mut cfg = small_ambient();
        cfg.density = 0.8;
        cfg.lufs_target = None;
        let (a, rep) = render_ambient_spatial(cfg).unwrap();
        assert!(rep.events > 1);
        assert!(a.peak() <= 0.950001);
        assert!(rep.true_peak_4x <= 0.96);
    }

    #[test]
    fn ambient_51_render_is_band_limited_measured_and_deterministic() {
        let mut cfg = small_ambient();
        cfg.target = SpatialTarget::Surround51;
        let (surround, rep) = render_ambient_spatial_51(cfg).unwrap();
        assert_eq!(surround.channels(), 6);
        assert_eq!(surround.frames(), 8 * 48_000);
        assert_eq!(rep.frames, surround.frames());
        assert_eq!(rep.layers, 5);
        assert!(rep.events >= 1);
        assert!(rep.true_peak_4x <= 0.96, "true peak {}", rep.true_peak_4x);
        assert!(surround.peak() <= 0.9501, "sample peak {}", surround.peak());
        let metrics = crate::surround::validate_surround_51(&surround).unwrap();
        assert!(metrics.lfe_hf_ratio_db < -20.0, "LFE ratio {}", metrics.lfe_hf_ratio_db);
        assert!(metrics.channel_peaks[3] > 0.0, "5.1 ambient should carry LFE sub");
        assert!(surround.channel_rms(4) > 0.001 || surround.channel_rms(5) > 0.001, "ambient rears");
        assert!(surround.samples().iter().all(|s| s.is_finite()));
        assert!(rep.integrated_lufs.is_some());
        let (again, rep2) = render_ambient_spatial_51(cfg).unwrap();
        assert_eq!(surround.samples(), again.samples());
        assert_eq!(rep, rep2);
    }
}
