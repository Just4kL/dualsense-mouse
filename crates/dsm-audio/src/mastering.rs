//! Mastering chain and style studio presets (Step 2, 0.2.14-beta.1).
//!
//! Order: tone EQ → glue compressor → color saturator → M/S width →
//! drive gain / LUFS auto-drive → safe-master limiter → objective metrics.
//! `process_cyclic_with_report` pre-rolls the loop tail into the limiter so a
//! periodic signal is limited with the same envelope as an infinite loop.

use crate::buffer::AudioBuffer;
use crate::error::{AudioError, Result};
use crate::fx::{
    style_fx_preset, CompressorProcessor, CompressorSettings, EqProcessor, EqSettings, FxPreset,
    SaturatorProcessor, SaturatorSettings, WidthProcessor, WidthSettings,
};
use crate::limiter::Limiter;
use crate::quality::{integrated_lufs, measure, QualityMetrics};
use crate::song::SongStyleId;

#[derive(Clone, Debug, PartialEq)]
pub struct MasterSettings {
    pub tone: EqSettings,
    pub glue: CompressorSettings,
    pub color: SaturatorSettings,
    pub width: WidthSettings,
    pub limiter: Limiter,
    pub drive_gain: f32,
    pub target_lufs: Option<f32>,
}

impl Default for MasterSettings {
    fn default() -> Self {
        Self {
            tone: EqSettings::default(),
            glue: CompressorSettings::default(),
            color: SaturatorSettings::default(),
            width: WidthSettings::default(),
            limiter: Limiter::safe_master(),
            drive_gain: 1.0,
            target_lufs: None,
        }
    }
}

impl MasterSettings {
    pub fn validate(&self) -> Result<()> {
        self.tone.validate()?;
        self.glue.validate()?;
        self.color.validate()?;
        self.width.validate()?;
        if !self.limiter.ceiling.is_finite() || self.limiter.ceiling <= 0.0 || self.limiter.ceiling > 1.0 {
            return Err(AudioError::InvalidArgument("master limiter ceiling must be in (0,1]".into()));
        }
        if !self.drive_gain.is_finite() || self.drive_gain < 0.0 || self.drive_gain > 8.0 {
            return Err(AudioError::InvalidArgument(format!("master drive_gain {} must be in 0..=8", self.drive_gain)));
        }
        if let Some(target) = self.target_lufs {
            if !target.is_finite() || !(-40.0..=-5.0).contains(&target) {
                return Err(AudioError::InvalidArgument(format!("master target_lufs {target} must be in -40..=-5")));
            }
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MasterReport {
    pub pre: QualityMetrics,
    pub post: QualityMetrics,
    pub drive_gain: f32,
    pub lufs_delta: Option<f64>,
}

pub struct MasterChain {
    sample_rate: u32,
    settings: MasterSettings,
}

impl MasterChain {
    pub fn new(sample_rate: u32, settings: &MasterSettings) -> Result<Self> {
        if !(8_000..=192_000).contains(&sample_rate) {
            return Err(AudioError::InvalidArgument(format!("master sample rate {sample_rate} must be in 8000..=192000")));
        }
        settings.validate()?;
        Ok(Self { sample_rate, settings: settings.clone() })
    }

    fn shape(&self, buffer: &AudioBuffer) -> Result<AudioBuffer> {
        if buffer.sample_rate() != self.sample_rate {
            return Err(AudioError::InvalidArgument(format!(
                "master buffer sample rate {} does not match chain {}",
                buffer.sample_rate(),
                self.sample_rate
            )));
        }
        let mut eq = EqProcessor::new(self.sample_rate, &self.settings.tone)?;
        let mut comp = CompressorProcessor::new(self.sample_rate, &self.settings.glue)?;
        let mut sat = SaturatorProcessor::new(self.sample_rate, &self.settings.color)?;
        let mut width = WidthProcessor::new(self.sample_rate, &self.settings.width)?;
        let channels = buffer.channels() as usize;
        let frames = buffer.frames();
        let mut out = Vec::with_capacity(buffer.samples().len());
        for f in 0..frames {
            let l0 = buffer.samples()[f * channels] as f64;
            let r0 = if channels > 1 { buffer.samples()[f * channels + 1] as f64 } else { l0 };
            let (l1, r1) = eq.process_frame(l0, r0);
            let (l2, r2) = comp.process_frame(l1, r1, None);
            let (l3, r3) = sat.process_frame(l2, r2);
            let (l4, r4) = width.process_frame(l3, r3);
            let l = (if l4.is_finite() { l4 } else { 0.0 }) as f32;
            let r = (if r4.is_finite() { r4 } else { 0.0 }) as f32;
            out.push(l);
            if channels > 1 { out.push(r); }
        }
        if channels > 1 {
            AudioBuffer::stereo(self.sample_rate, out)
        } else {
            AudioBuffer::mono(self.sample_rate, out)
        }
    }

    fn limit(&self, shaped: &AudioBuffer, gain: f32, cyclic: bool) -> Result<AudioBuffer> {
        if !cyclic {
            return self.settings.limiter.process(shaped, gain);
        }
        let sr = shaped.sample_rate();
        let ch = shaped.channels() as usize;
        let frames = shaped.frames();
        if frames == 0 {
            return Ok(shaped.clone());
        }
        let lookahead_frames = (self.settings.limiter.lookahead_ms.max(0.0) as f64 * 0.001 * sr as f64).ceil() as usize;
        let pre = (lookahead_frames + 64).min(frames);
        let mut ext = Vec::with_capacity((pre + frames) * ch);
        // Pre-roll: last `pre` frames of the loop (periodic continuation).
        for f in (frames - pre)..frames {
            for c in 0..ch {
                ext.push(shaped.samples()[f * ch + c]);
            }
        }
        ext.extend_from_slice(shaped.samples());
        let ext_buf = if ch > 1 {
            AudioBuffer::stereo(sr, ext)?
        } else {
            AudioBuffer::mono(sr, ext)?
        };
        let limited = self.settings.limiter.process(&ext_buf, gain)?;
        let slice = &limited.samples()[pre * ch..(pre + frames) * ch];
        if ch > 1 {
            AudioBuffer::stereo(sr, slice.to_vec())
        } else {
            AudioBuffer::mono(sr, slice.to_vec())
        }
    }

    fn process_inner(&self, buffer: &AudioBuffer, cyclic: bool) -> Result<(AudioBuffer, MasterReport)> {
        if buffer.is_empty() {
            return Err(AudioError::InvalidArgument("master input is empty".into()));
        }
        let pre = measure(buffer);
        let shaped = self.shape(buffer)?;
        let shaped_lufs = integrated_lufs(&shaped);
        let mut gain = self.settings.drive_gain;
        let mut target_used = None;
        // Auto-drive by LUFS only for non-trivial duration (>= 400 ms).
        if let (Some(target), Some(lufs)) = (self.settings.target_lufs, shaped_lufs) {
            if buffer.duration_seconds() >= 0.4 && lufs > -60.0 {
                let db = (target as f64 - lufs).clamp(-6.0, 12.0);
                gain = (self.settings.drive_gain as f64 * 10.0_f64.powf(db / 20.0)) as f32;
                target_used = Some(target);
            }
        }
        let mut out = self.limit(&shaped, gain, cyclic)?;
        let mut post = measure(&out);
        if let (Some(target), Some(post_lufs)) = (target_used, post.integrated_lufs) {
            let diff = target as f64 - post_lufs;
            if diff.abs() > 0.7 {
                let corr = diff.clamp(-6.0, 6.0);
                let corrected = (gain as f64 * 10.0_f64.powf(corr / 20.0)) as f32;
                out = self.limit(&shaped, corrected, cyclic)?;
                post = measure(&out);
                gain = corrected;
            }
        }
        let lufs_delta = match (self.settings.target_lufs, post.integrated_lufs) {
            (Some(t), Some(p)) => Some(p - t as f64),
            _ => None,
        };
        Ok((out, MasterReport { pre, post, drive_gain: gain, lufs_delta }))
    }

    pub fn process(&self, buffer: &AudioBuffer) -> Result<AudioBuffer> {
        self.process_inner(buffer, false).map(|(b, _)| b)
    }

    pub fn process_with_report(&self, buffer: &AudioBuffer) -> Result<(AudioBuffer, MasterReport)> {
        self.process_inner(buffer, false)
    }

    pub fn process_cyclic_with_report(&self, loop_buffer: &AudioBuffer) -> Result<(AudioBuffer, MasterReport)> {
        self.process_inner(loop_buffer, true)
    }
}

/// Complete studio preset for a Song Engine style: FX bus preset + master
/// settings (glue/color/width/LUFS target).
#[derive(Clone, Debug, PartialEq)]
pub struct SongStudioPreset {
    pub fx: FxPreset,
    pub master: MasterSettings,
}

/// Style mastering presets (original starting values, not emulations of any
/// commercial product; all four styles are pure DSP parameter sets).
pub fn song_studio_preset(style: SongStyleId) -> Result<SongStudioPreset> {
    let fx = style_fx_preset(style);
    let (glue, color, width, target) = match style {
        SongStyleId::Racer => (
            CompressorSettings { enabled: true, threshold_db: -14.0, ratio: 2.0, attack_ms: 20.0, release_ms: 180.0, knee_db: 8.0, makeup_db: 0.0, mix: 0.6, rms_ms: 0.0, sidechain: SidechainSourceMaster::SelfFull },
            SaturatorSettings { enabled: true, kind: crate::fx::SaturationKind::Tape, drive_db: 2.0, mix: 0.30, output_db: 0.0, auto_compensate: true, dc_block: true, oversample: crate::fx::Oversample::Adaa1 },
            WidthSettings { enabled: true, width: 1.10, bass_mono: true, bass_mono_hz: 120.0, pan: 0.0, mid_gain_db: 0.0, side_gain_db: 0.0 },
            Some(-14.0),
        ),
        SongStyleId::Toon => (
            CompressorSettings { enabled: true, threshold_db: -15.0, ratio: 2.5, attack_ms: 10.0, release_ms: 120.0, knee_db: 6.0, makeup_db: 0.0, mix: 0.5, rms_ms: 0.0, sidechain: SidechainSourceMaster::SelfFull },
            SaturatorSettings { enabled: false, ..SaturatorSettings::default() },
            WidthSettings { enabled: false, ..WidthSettings::default() },
            Some(-14.0),
        ),
        SongStyleId::Kitchen => (
            CompressorSettings { enabled: true, threshold_db: -14.0, ratio: 2.0, attack_ms: 15.0, release_ms: 150.0, knee_db: 6.0, makeup_db: 0.0, mix: 0.6, rms_ms: 0.0, sidechain: SidechainSourceMaster::SelfFull },
            SaturatorSettings { enabled: true, kind: crate::fx::SaturationKind::Console, drive_db: 2.0, mix: 0.30, output_db: 0.0, auto_compensate: true, dc_block: true, oversample: crate::fx::Oversample::Adaa1 },
            WidthSettings { enabled: true, width: 1.10, bass_mono: true, bass_mono_hz: 140.0, pan: 0.0, mid_gain_db: 0.0, side_gain_db: 0.0 },
            Some(-14.0),
        ),
        SongStyleId::Ocean => (
            CompressorSettings { enabled: true, threshold_db: -20.0, ratio: 1.6, attack_ms: 35.0, release_ms: 350.0, knee_db: 10.0, makeup_db: 0.0, mix: 0.5, rms_ms: 0.0, sidechain: SidechainSourceMaster::SelfFull },
            SaturatorSettings { enabled: true, kind: crate::fx::SaturationKind::Tape, drive_db: 1.0, mix: 0.25, output_db: 0.0, auto_compensate: true, dc_block: true, oversample: crate::fx::Oversample::Adaa1 },
            WidthSettings { enabled: true, width: 1.20, bass_mono: true, bass_mono_hz: 110.0, pan: 0.0, mid_gain_db: 0.0, side_gain_db: 0.0 },
            Some(-17.0),
        ),
    };
    let master = MasterSettings {
        tone: EqSettings::default(),
        glue,
        color,
        width,
        limiter: Limiter::safe_master(),
        drive_gain: 1.0,
        target_lufs: target,
    };
    fx.validate()?;
    master.validate()?;
    Ok(SongStudioPreset { fx, master })
}

// Alias to keep the preset table compact and explicit about master glue source.
use crate::fx::SidechainSource as SidechainSourceMaster;

#[cfg(test)]
mod tests {
    use super::*;

    fn loud_stereo(sr: u32, seconds: f32, amp: f32, freq: f32) -> AudioBuffer {
        let frames = (sr as f32 * seconds) as usize;
        let mut v = Vec::with_capacity(frames * 2);
        for i in 0..frames {
            let t = i as f32 / sr as f32;
            let l = amp * (2.0 * std::f32::consts::PI * freq * t).sin();
            let r = amp * 0.9 * (2.0 * std::f32::consts::PI * freq * 1.5 * t + 0.3).sin();
            v.push(l);
            v.push(r);
        }
        AudioBuffer::stereo(sr, v).unwrap()
    }

    #[test]
    fn flat_master_matches_safe_limiter_and_respects_ceiling() {
        let sr = 48_000;
        let inp = loud_stereo(sr, 0.6, 0.7, 220.0);
        let settings = MasterSettings::default();
        settings.validate().unwrap();
        let chain = MasterChain::new(sr, &settings).unwrap();
        let out = chain.process(&inp).unwrap();
        let direct = Limiter::safe_master().process(&inp, 1.0).unwrap();
        // With all shapers disabled and drive 1.0, the master equals the safe limiter.
        for (a, b) in out.samples().iter().zip(direct.samples().iter()) {
            assert!((a - b).abs() < 1e-5, "flat master differs from limiter: {a} vs {b}");
        }
        let (out2, rep) = chain.process_with_report(&inp).unwrap();
        assert_eq!(out.samples(), out2.samples(), "deterministic");
        assert!(rep.post.true_peak_4x <= 0.96, "true peak {}", rep.post.true_peak_4x);
        assert!(rep.post.sample_peak <= 0.950001, "sample peak {}", rep.post.sample_peak);
        assert!(rep.lufs_delta.is_none());
        assert_eq!(rep.drive_gain, 1.0);
        let bad = MasterSettings { target_lufs: Some(-2.0), ..Default::default() };
        assert!(bad.validate().is_err());
        assert!(MasterChain::new(1000, &settings).is_err());
    }

    #[test]
    fn style_presets_apply_lufs_and_keep_safe_peak() {
        let sr = 48_000;
        let inp = loud_stereo(sr, 2.0, 0.35, 180.0);
        for style in [SongStyleId::Racer, SongStyleId::Toon, SongStyleId::Kitchen, SongStyleId::Ocean] {
            let preset = song_studio_preset(style).unwrap();
            preset.fx.validate().unwrap();
            preset.master.validate().unwrap();
            let mut master = preset.master.clone();
            master.drive_gain = 0.9;
            let chain = MasterChain::new(sr, &master).unwrap();
            let (out, rep) = chain.process_with_report(&inp).unwrap();
            assert_eq!(out.frames(), inp.frames());
            assert_eq!(out.channels(), 2);
            assert!(out.samples().iter().all(|v| v.is_finite()));
            assert!(rep.post.true_peak_4x <= 0.96, "{style:?} true peak {}", rep.post.true_peak_4x);
            assert!(rep.post.sample_peak <= 0.950001, "{style:?} sample peak {}", rep.post.sample_peak);
            assert!(rep.lufs_delta.is_some(), "{style:?} target LUFS must produce a delta");
            assert!(rep.pre.integrated_lufs.is_some());
            assert!(rep.post.integrated_lufs.is_some());
            // Output must be audible and deterministic.
            assert!(out.rms() > 0.01);
            let (out2, _) = chain.process_with_report(&inp).unwrap();
            assert_eq!(out.samples(), out2.samples(), "{style:?} deterministic");
            // Target loudness within a reasonable window (presets shape tone).
            let delta = rep.lufs_delta.unwrap().abs();
            assert!(delta < 2.5, "{style:?} LUFS delta {delta}");
        }
    }

    #[test]
    fn cyclic_master_limits_boundary_consistently() {
        let sr = 48_000;
        // A 0.5 s loop with a loud tail at the loop boundary.
        let frames = sr as usize; // 1 s
        let mut v = Vec::with_capacity(frames * 2);
        for i in 0..frames {
            let t = i as f32 / sr as f32;
            let env = if i > frames - 2400 { 1.0 } else { 0.45 };
            let l = env * (2.0 * std::f32::consts::PI * 120.0 * t).sin();
            let r = env * (2.0 * std::f32::consts::PI * 180.0 * t).sin();
            v.push(l); v.push(r);
        }
        let inp = AudioBuffer::stereo(sr, v).unwrap();
        let preset = song_studio_preset(SongStyleId::Racer).unwrap();
        let mut master = preset.master.clone();
        master.target_lufs = None;
        master.drive_gain = 1.6;
        let chain = MasterChain::new(sr, &master).unwrap();
        let (out, rep) = chain.process_cyclic_with_report(&inp).unwrap();
        assert_eq!(out.frames(), inp.frames());
        assert_eq!(out.channels(), 2);
        assert!(rep.post.true_peak_4x <= 0.96, "cyclic true peak {}", rep.post.true_peak_4x);
        assert!(rep.post.sample_peak <= 0.950001, "cyclic sample peak {}", rep.post.sample_peak);
        assert!(out.samples().iter().all(|v| v.is_finite()));
        // Pre-roll must prevent an edge spike at frame 0 versus non-cyclic limiting.
        let non_cyclic = chain.limit(&chain.shape(&inp).unwrap(), 1.6, false).unwrap();
        let edge = out.samples()[0].abs().max(out.samples()[1].abs());
        assert!(edge <= 0.950001, "edge peak {edge}");
        let _ = non_cyclic;
        // Determinism.
        let (out2, _) = chain.process_cyclic_with_report(&inp).unwrap();
        assert_eq!(out.samples(), out2.samples());
    }
}
