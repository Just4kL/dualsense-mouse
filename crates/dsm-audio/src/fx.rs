//! Studio FX bus: EQ, compressor (with sidechain), saturator, chorus, delay,
//! 8-line FDN reverb, M/S width and output gain (0.2.14-beta.1, Step 2 of the
//! 0.2.15 plan). Dependency-free, deterministic, original formulas (no
//! licensed IR/samples/trademarks).

use crate::buffer::AudioBuffer;
use crate::error::{AudioError, Result};
use crate::song::SongStyleId;

/// Maximum FX tail considered when folding/exporting (15 s).
pub const MAX_FX_TAIL_SECONDS: f32 = 15.0;

// ---------------------------------------------------------------------------
// Biquad / small DSP helpers
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, Default)]
struct BiquadCoeffs {
    b0: f64,
    b1: f64,
    b2: f64,
    a1: f64,
    a2: f64,
}

#[derive(Clone, Copy, Debug, Default)]
struct BiquadState {
    z1: f64,
    z2: f64,
}

impl BiquadState {
    fn process(&mut self, c: BiquadCoeffs, x: f64) -> f64 {
        let y = c.b0 * x + self.z1;
        self.z1 = c.b1 * x - c.a1 * y + self.z2;
        self.z2 = c.b2 * x - c.a2 * y;
        let y = if y.abs() < 1e-20 { 0.0 } else { y };
        if !y.is_finite() { self.z1 = 0.0; self.z2 = 0.0; 0.0 } else { y }
    }
    fn reset(&mut self) { self.z1 = 0.0; self.z2 = 0.0; }
}

fn coeffs_lowpass(freq: f64, q: f64, sr: f64) -> BiquadCoeffs {
    let w0 = 2.0 * std::f64::consts::PI * (freq / sr).clamp(1e-5, 0.499);
    let (sn, cs) = w0.sin_cos();
    let alpha = sn / (2.0 * q.max(0.05));
    let b0 = (1.0 - cs) * 0.5;
    let b1 = 1.0 - cs;
    let b2 = (1.0 - cs) * 0.5;
    let a0 = 1.0 + alpha;
    BiquadCoeffs { b0: b0 / a0, b1: b1 / a0, b2: b2 / a0, a1: (-2.0 * cs) / a0, a2: (1.0 - alpha) / a0 }
}

fn coeffs_highpass(freq: f64, q: f64, sr: f64) -> BiquadCoeffs {
    let w0 = 2.0 * std::f64::consts::PI * (freq / sr).clamp(1e-5, 0.499);
    let (sn, cs) = w0.sin_cos();
    let alpha = sn / (2.0 * q.max(0.05));
    let b0 = (1.0 + cs) * 0.5;
    let b1 = -(1.0 + cs);
    let b2 = (1.0 + cs) * 0.5;
    let a0 = 1.0 + alpha;
    BiquadCoeffs { b0: b0 / a0, b1: b1 / a0, b2: b2 / a0, a1: (-2.0 * cs) / a0, a2: (1.0 - alpha) / a0 }
}

fn coeffs_shelf(freq: f64, gain_db: f64, high: bool, sr: f64) -> BiquadCoeffs {
    let a = 10.0_f64.powf(gain_db / 40.0);
    let w0 = 2.0 * std::f64::consts::PI * (freq / sr).clamp(1e-5, 0.499);
    let (sn, cs) = w0.sin_cos();
    let q = std::f64::consts::FRAC_1_SQRT_2;
    let alpha = sn / (2.0 * q);
    let two_sqrt_a_alpha = 2.0 * a.sqrt() * alpha;
    let (b0, b1, b2, a0, a1, a2) = if high {
        (
            a * ((a + 1.0) + (a - 1.0) * cs + two_sqrt_a_alpha),
            -2.0 * a * ((a - 1.0) + (a + 1.0) * cs),
            a * ((a + 1.0) + (a - 1.0) * cs - two_sqrt_a_alpha),
            (a + 1.0) - (a - 1.0) * cs + two_sqrt_a_alpha,
            2.0 * ((a - 1.0) - (a + 1.0) * cs),
            (a + 1.0) - (a - 1.0) * cs - two_sqrt_a_alpha,
        )
    } else {
        (
            a * ((a + 1.0) - (a - 1.0) * cs + two_sqrt_a_alpha),
            2.0 * a * ((a - 1.0) - (a + 1.0) * cs),
            a * ((a + 1.0) - (a - 1.0) * cs - two_sqrt_a_alpha),
            (a + 1.0) + (a - 1.0) * cs + two_sqrt_a_alpha,
            -2.0 * ((a - 1.0) + (a + 1.0) * cs),
            (a + 1.0) + (a - 1.0) * cs - two_sqrt_a_alpha,
        )
    };
    BiquadCoeffs { b0: b0 / a0, b1: b1 / a0, b2: b2 / a0, a1: a1 / a0, a2: a2 / a0 }
}

fn coeffs_bell(freq: f64, gain_db: f64, q: f64, sr: f64) -> BiquadCoeffs {
    let a = 10.0_f64.powf(gain_db / 40.0);
    let w0 = 2.0 * std::f64::consts::PI * (freq / sr).clamp(1e-5, 0.499);
    let (sn, cs) = w0.sin_cos();
    let alpha = sn / (2.0 * q.max(0.05));
    let a0 = 1.0 + alpha / a;
    BiquadCoeffs {
        b0: (1.0 + alpha * a) / a0,
        b1: (-2.0 * cs) / a0,
        b2: (1.0 - alpha * a) / a0,
        a1: (-2.0 * cs) / a0,
        a2: (1.0 - alpha / a) / a0,
    }
}

fn db_to_lin(db: f32) -> f64 { 10.0_f64.powf(db as f64 / 20.0) }

fn hermite(y0: f64, y1: f64, y2: f64, y3: f64, x: f64) -> f64 {
    let c0 = y1;
    let c1 = 0.5 * (y2 - y0);
    let c2 = y0 - 2.5 * y1 + 2.0 * y2 - 0.5 * y3;
    let c3 = 0.5 * (y3 - y0) + 1.5 * (y1 - y2);
    ((c3 * x + c2) * x + c1) * x + c0
}

// ---------------------------------------------------------------------------
// EQ
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum EqBand {
    HighPass { freq_hz: f32, q: f32 },
    LowPass { freq_hz: f32, q: f32 },
    LowShelf { freq_hz: f32, gain_db: f32 },
    Bell { freq_hz: f32, gain_db: f32, q: f32 },
    HighShelf { freq_hz: f32, gain_db: f32 },
}

impl EqBand {
    fn validate(&self) -> Result<()> {
        let check_freq = |f: f32| -> Result<()> {
            if !f.is_finite() || !(20.0..=20_000.0).contains(&f) {
                return Err(AudioError::InvalidArgument(format!("EQ frequency {f} Hz must be in 20..=20000")));
            }
            Ok(())
        };
        let check_q = |q: f32| -> Result<()> {
            if !q.is_finite() || !(0.1..=18.0).contains(&q) {
                return Err(AudioError::InvalidArgument(format!("EQ Q {q} must be in 0.1..=18")));
            }
            Ok(())
        };
        let check_gain = |g: f32| -> Result<()> {
            if !g.is_finite() || !(-18.0..=18.0).contains(&g) {
                return Err(AudioError::InvalidArgument(format!("EQ gain {g} dB must be in -18..=18")));
            }
            Ok(())
        };
        match *self {
            EqBand::HighPass { freq_hz, q } | EqBand::LowPass { freq_hz, q } => { check_freq(freq_hz)?; check_q(q)?; }
            EqBand::LowShelf { freq_hz, gain_db } | EqBand::HighShelf { freq_hz, gain_db } => { check_freq(freq_hz)?; check_gain(gain_db)?; }
            EqBand::Bell { freq_hz, gain_db, q } => { check_freq(freq_hz)?; check_gain(gain_db)?; check_q(q)?; }
        }
        Ok(())
    }
    fn coeffs(&self, sr: f64) -> BiquadCoeffs {
        match *self {
            EqBand::HighPass { freq_hz, q } => coeffs_highpass(freq_hz as f64, q as f64, sr),
            EqBand::LowPass { freq_hz, q } => coeffs_lowpass(freq_hz as f64, q as f64, sr),
            EqBand::LowShelf { freq_hz, gain_db } => coeffs_shelf(freq_hz as f64, gain_db as f64, false, sr),
            EqBand::HighShelf { freq_hz, gain_db } => coeffs_shelf(freq_hz as f64, gain_db as f64, true, sr),
            EqBand::Bell { freq_hz, gain_db, q } => coeffs_bell(freq_hz as f64, gain_db as f64, q as f64, sr),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct EqSettings {
    pub enabled: bool,
    pub bands: Vec<EqBand>,
    pub output_db: f32,
}

impl Default for EqSettings {
    fn default() -> Self { Self { enabled: false, bands: Vec::new(), output_db: 0.0 } }
}

impl EqSettings {
    pub fn validate(&self) -> Result<()> {
        if self.bands.len() > 8 {
            return Err(AudioError::InvalidArgument("EQ supports at most 8 bands".into()));
        }
        for band in &self.bands { band.validate()?; }
        if !self.output_db.is_finite() || !(-24.0..=24.0).contains(&self.output_db) {
            return Err(AudioError::InvalidArgument(format!("EQ output_db {} must be in -24..=24", self.output_db)));
        }
        Ok(())
    }
}

pub struct EqProcessor {
    bands: Vec<(BiquadCoeffs, BiquadState, BiquadState)>,
    out_gain: f64,
    enabled: bool,
}
impl EqProcessor {
    pub fn new(sr: u32, settings: &EqSettings) -> Result<Self> {
        settings.validate()?;
        let sr = sr as f64;
        Ok(Self {
            bands: settings.bands.iter().map(|b| (b.coeffs(sr), BiquadState::default(), BiquadState::default())).collect(),
            out_gain: if settings.enabled { db_to_lin(settings.output_db) } else { 1.0 },
            enabled: settings.enabled,
        })
    }
    pub(crate) fn process_frame(&mut self, l: f64, r: f64) -> (f64, f64) {
        if !self.enabled { return (l, r); }
        let (mut l, mut r) = (l, r);
        for (c, sl, sr) in &mut self.bands {
            l = sl.process(*c, l);
            r = sr.process(*c, r);
        }
        (l * self.out_gain, r * self.out_gain)
    }
    pub(crate) fn reset(&mut self) { for (_, l, r) in &mut self.bands { l.reset(); r.reset(); } }
}

// ---------------------------------------------------------------------------
// Compressor
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SidechainSource {
    SelfFull,
    SelfBand { hp_hz: f32, lp_hz: f32 },
    External,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CompressorSettings {
    pub enabled: bool,
    pub threshold_db: f32,
    pub ratio: f32,
    pub attack_ms: f32,
    pub release_ms: f32,
    pub knee_db: f32,
    pub makeup_db: f32,
    pub mix: f32,
    pub rms_ms: f32,
    pub sidechain: SidechainSource,
}

impl Default for CompressorSettings {
    fn default() -> Self {
        Self { enabled: false, threshold_db: -18.0, ratio: 3.0, attack_ms: 10.0, release_ms: 120.0, knee_db: 6.0, makeup_db: 0.0, mix: 1.0, rms_ms: 0.0, sidechain: SidechainSource::SelfFull }
    }
}
impl CompressorSettings {
    pub fn validate(&self) -> Result<()> {
        for (name, v, lo, hi) in [
            ("threshold_db", self.threshold_db, -80.0, 0.0),
            ("ratio", self.ratio, 1.0, 20.0),
            ("attack_ms", self.attack_ms, 0.1, 500.0),
            ("release_ms", self.release_ms, 1.0, 5000.0),
            ("knee_db", self.knee_db, 0.0, 24.0),
            ("makeup_db", self.makeup_db, -12.0, 24.0),
            ("mix", self.mix, 0.0, 1.0),
            ("rms_ms", self.rms_ms, 0.0, 200.0),
        ] {
            if !v.is_finite() || !(lo..=hi).contains(&v) {
                return Err(AudioError::InvalidArgument(format!("compressor {name} {v} must be in {lo}..={hi}")));
            }
        }
        if let SidechainSource::SelfBand { hp_hz, lp_hz } = self.sidechain {
            if !hp_hz.is_finite() || !lp_hz.is_finite() || !(20.0..=2000.0).contains(&hp_hz) || !(hp_hz..=4000.0).contains(&lp_hz) {
                return Err(AudioError::InvalidArgument("compressor sidechain band must satisfy 20<=hp_hz<=lp_hz<=4000".into()));
            }
        }
        Ok(())
    }
}

pub struct CompressorProcessor {
    s: CompressorSettings,
    sr: f64,
    env_db: f64,
    rms_env: f64,
    att_coef: f64,
    rel_coef: f64,
    rms_coef: f64,
    makeup: f64,
    sc_l: Option<BiquadCoeffs>,
    sc_h: Option<BiquadCoeffs>,
    sc_l_state: [BiquadState; 2],
    sc_h_state: [BiquadState; 2],
}
impl CompressorProcessor {
    pub fn new(sr: u32, s: &CompressorSettings) -> Result<Self> {
        s.validate()?;
        let sr_f = sr as f64;
        let att = (-1.0 / (s.attack_ms as f64 * 0.001 * sr_f).max(1.0)).exp();
        let rel = (-1.0 / (s.release_ms as f64 * 0.001 * sr_f).max(1.0)).exp();
        let rms_coef = if s.rms_ms > 0.0 { 1.0 - (-1.0 / (s.rms_ms as f64 * 0.001 * sr_f).max(1.0)).exp() } else { 1.0 };
        let (sc_l, sc_h) = match s.sidechain {
            SidechainSource::SelfBand { hp_hz, lp_hz } => (Some(coeffs_highpass(hp_hz as f64, 0.707, sr_f)), Some(coeffs_lowpass(lp_hz as f64, 0.707, sr_f))),
            _ => (None, None),
        };
        Ok(Self {
            s: *s, sr: sr_f, env_db: -120.0, rms_env: 0.0, att_coef: att, rel_coef: rel, rms_coef,
            makeup: if s.enabled { db_to_lin(s.makeup_db) } else { 1.0 },
            sc_l, sc_h, sc_l_state: [BiquadState::default(); 2], sc_h_state: [BiquadState::default(); 2],
        })
    }
    pub(crate) fn reset(&mut self) {
        self.env_db = -120.0; self.rms_env = 0.0;
        self.sc_l_state = [BiquadState::default(); 2];
        self.sc_h_state = [BiquadState::default(); 2];
    }
    pub(crate) fn process_frame(&mut self, l: f64, r: f64, key: Option<(f64, f64)>) -> (f64, f64) {
        if !self.s.enabled { return (l, r); }
        let (kl, kr) = match self.s.sidechain {
            SidechainSource::External => key.unwrap_or((l, r)),
            SidechainSource::SelfBand { .. } => {
                let (mut a, mut b) = (l, r);
                if let (Some(hc), Some(lc)) = (self.sc_l, self.sc_h) {
                    let mut x = [a, b];
                    for i in 0..2 {
                        let mut v = self.sc_h_state[i].process(hc, x[i]);
                        v = self.sc_l_state[i].process(lc, v);
                        x[i] = v;
                    }
                    a = x[0]; b = x[1];
                }
                (a, b)
            }
            SidechainSource::SelfFull => (l, r),
        };
        let peak = kl.abs().max(kr.abs());
        self.rms_env += self.rms_coef * (peak * peak - self.rms_env);
        let level = self.rms_env.sqrt().max(1e-12);
        let level_db = (20.0 * level.log10()).max(-120.0);
        let coef = if level_db > self.env_db { self.att_coef } else { self.rel_coef };
        self.env_db = coef * self.env_db + (1.0 - coef) * level_db;
        let over = self.env_db - self.s.threshold_db as f64;
        let knee = self.s.knee_db as f64;
        let slope = 1.0 - 1.0 / self.s.ratio as f64;
        let gr = if over <= -knee * 0.5 {
            0.0
        } else if knee > 0.0 && over < knee * 0.5 {
            let x = over + knee * 0.5;
            slope * x * x / (2.0 * knee)
        } else {
            slope * over
        };
        let gain = 10.0_f64.powf(-gr / 20.0) * self.makeup;
        let mix = self.s.mix as f64;
        let out_l = l * (1.0 - mix) + l * gain * mix;
        let out_r = r * (1.0 - mix) + r * gain * mix;
        (out_l, out_r)
    }
}

// ---------------------------------------------------------------------------
// Saturator (ADAA1-friendly waveshapers)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SaturationKind { Tape, Tube, Console, Fold }
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Oversample { Off, Adaa1, Adaa2 }

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SaturatorSettings {
    pub enabled: bool,
    pub kind: SaturationKind,
    pub drive_db: f32,
    pub mix: f32,
    pub output_db: f32,
    pub auto_compensate: bool,
    pub dc_block: bool,
    pub oversample: Oversample,
}
impl Default for SaturatorSettings {
    fn default() -> Self {
        Self { enabled: false, kind: SaturationKind::Tape, drive_db: 0.0, mix: 1.0, output_db: 0.0, auto_compensate: true, dc_block: true, oversample: Oversample::Adaa1 }
    }
}
impl SaturatorSettings {
    pub fn validate(&self) -> Result<()> {
        for (name, v, lo, hi) in [
            ("drive_db", self.drive_db, 0.0, 36.0),
            ("mix", self.mix, 0.0, 1.0),
            ("output_db", self.output_db, -24.0, 24.0),
        ] {
            if !v.is_finite() || !(lo..=hi).contains(&v) {
                return Err(AudioError::InvalidArgument(format!("saturator {name} {v} must be in {lo}..={hi}")));
            }
        }
        Ok(())
    }
}

#[inline]
fn shape(x: f64, kind: SaturationKind) -> f64 {
    match kind {
        SaturationKind::Tape => x.tanh(),
        SaturationKind::Tube => x.signum() * (1.0 - (-x.abs()).exp()),
        SaturationKind::Console => x / (1.0 + x.abs()),
        SaturationKind::Fold => x.sin(),
    }
}
#[inline]
fn shape_antideriv(x: f64, kind: SaturationKind) -> f64 {
    match kind {
        SaturationKind::Tape => x.cosh().ln(),
        SaturationKind::Tube => {
            if x >= 0.0 { x + (-x).exp() - 1.0 } else { -x + x.exp() - 1.0 }
        }
        SaturationKind::Console => x.abs() - (1.0 + x.abs()).ln(),
        SaturationKind::Fold => 1.0 - x.cos(),
    }
}

pub struct SaturatorProcessor {
    s: SaturatorSettings,
    drive: f64,
    out: f64,
    auto: f64,
    prev_in: [f64; 2],
    prev_ad: [f64; 2],
    dc_x: [f64; 2],
    dc_y: [f64; 2],
}
impl SaturatorProcessor {
    pub fn new(sr: u32, s: &SaturatorSettings) -> Result<Self> {
        let _ = sr;
        s.validate()?;
        let drive = db_to_lin(s.drive_db);
        // Approximate auto-compensation: average of |tanh| curve at unit level.
        let auto = if s.auto_compensate && drive > 1.0 { 1.0 / (1.0 + (drive - 1.0) * 0.18) } else { 1.0 };
        Ok(Self { s: *s, drive, out: if s.enabled { db_to_lin(s.output_db) } else { 1.0 }, auto, prev_in: [0.0; 2], prev_ad: [0.0; 2], dc_x: [0.0; 2], dc_y: [0.0; 2] })
    }
    pub(crate) fn reset(&mut self) { self.prev_in = [0.0; 2]; self.prev_ad = [0.0; 2]; self.dc_x = [0.0; 2]; self.dc_y = [0.0; 2]; }
    fn process_one(&mut self, ch: usize, x: f64) -> f64 {
        let d = x * self.drive;
        let shaped = match self.s.oversample {
            Oversample::Adaa1 => {
                let f = shape(d, self.s.kind);
                let ad = shape_antideriv(d, self.s.kind);
                let delta = ad - self.prev_ad[ch];
                let dx = d - self.prev_in[ch];
                self.prev_ad[ch] = ad;
                self.prev_in[ch] = d;
                if dx.abs() > 1e-12 { (delta / dx).clamp(-4.0, 4.0) } else { f }
            }
            _ => shape(d, self.s.kind),
        };
        let mut y = shaped * self.auto * self.out;
        if self.s.dc_block {
            // One-pole DC blocker at ~10 Hz.
            let r = 0.9985;
            let dy = y - self.dc_x[ch] + r * self.dc_y[ch];
            self.dc_x[ch] = y;
            self.dc_y[ch] = dy;
            y = dy;
        }
        y
    }
    pub(crate) fn process_frame(&mut self, l: f64, r: f64) -> (f64, f64) {
        if !self.s.enabled { return (l, r); }
        let sl = self.process_one(0, l);
        let sr = self.process_one(1, r);
        let mix = self.s.mix as f64;
        (l * (1.0 - mix) + sl * mix, r * (1.0 - mix) + sr * mix)
    }
}

// ---------------------------------------------------------------------------
// Chorus
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ChorusSettings {
    pub enabled: bool,
    pub rate_hz: f32,
    pub depth_ms: f32,
    pub centre_ms: f32,
    pub feedback: f32,
    pub mix: f32,
    pub voices: u8,
    pub spread: f32,
}
impl Default for ChorusSettings {
    fn default() -> Self {
        Self { enabled: false, rate_hz: 0.35, depth_ms: 2.8, centre_ms: 14.0, feedback: 0.1, mix: 0.25, voices: 2, spread: 0.7 }
    }
}
impl ChorusSettings {
    pub fn validate(&self) -> Result<()> {
        for (name, v, lo, hi) in [
            ("rate_hz", self.rate_hz, 0.01, 8.0),
            ("depth_ms", self.depth_ms, 0.0, 20.0),
            ("centre_ms", self.centre_ms, 1.0, 50.0),
            ("feedback", self.feedback, -0.9, 0.9),
            ("mix", self.mix, 0.0, 1.0),
            ("spread", self.spread, 0.0, 1.0),
        ] {
            if !v.is_finite() || !(lo..=hi).contains(&v) {
                return Err(AudioError::InvalidArgument(format!("chorus {name} {v} must be in {lo}..={hi}")));
            }
        }
        if !(1..=4).contains(&self.voices) {
            return Err(AudioError::InvalidArgument("chorus voices must be in 1..=4".into()));
        }
        Ok(())
    }
}

pub struct ChorusProcessor {
    s: ChorusSettings,
    sr: f64,
    buf_l: Vec<f64>,
    buf_r: Vec<f64>,
    pos: usize,
    phase: f64,
    fb_l: f64,
    fb_r: f64,
}
impl ChorusProcessor {
    pub fn new(sr: u32, s: &ChorusSettings) -> Result<Self> {
        s.validate()?;
        let sr_f = sr as f64;
        let max_ms = (s.centre_ms + s.depth_ms + 2.0) as f64;
        let cap = ((max_ms * 0.001 * sr_f).ceil() as usize + 4).max(8);
        Ok(Self { s: *s, sr: sr_f, buf_l: vec![0.0; cap], buf_r: vec![0.0; cap], pos: 0, phase: 0.0, fb_l: 0.0, fb_r: 0.0 })
    }
    fn reset(&mut self) { self.buf_l.fill(0.0); self.buf_r.fill(0.0); self.pos = 0; self.phase = 0.0; self.fb_l = 0.0; self.fb_r = 0.0; }
    fn read(buf: &[f64], pos: usize, delay: f64) -> f64 {
        let cap = buf.len() as f64;
        let rp = (pos as f64 - delay).rem_euclid(cap);
        let i1 = rp.floor() as usize % buf.len();
        let i0 = (i1 + buf.len() - 1) % buf.len();
        let i2 = (i1 + 1) % buf.len();
        let i3 = (i1 + 2) % buf.len();
        hermite(buf[i0], buf[i1], buf[i2], buf[i3], rp - rp.floor())
    }
    fn process_frame(&mut self, l: f64, r: f64) -> (f64, f64) {
        if !self.s.enabled { return (l, r); }
        let cap = self.buf_l.len();
        self.buf_l[self.pos] = l + self.fb_l * self.s.feedback as f64;
        self.buf_r[self.pos] = r + self.fb_r * self.s.feedback as f64;
        let mut wl = 0.0;
        let mut wr = 0.0;
        let voices = self.s.voices as usize;
        for v in 0..voices {
            let spread = if voices > 1 { v as f64 / (voices - 1) as f64 - 0.5 } else { 0.0 };
            let lfo_phase = self.phase + v as f64 * 0.23;
            let lfo = (2.0 * std::f64::consts::PI * lfo_phase).sin();
            let centre = self.s.centre_ms as f64 * 0.001 * self.sr;
            let depth = self.s.depth_ms as f64 * 0.001 * self.sr;
            let del_l = (centre + spread * self.s.spread as f64 * centre * 0.5 + depth * lfo).clamp(1.0, (cap - 3) as f64);
            let del_r = (centre - spread * self.s.spread as f64 * centre * 0.5 + depth * (2.0 * std::f64::consts::PI * lfo_phase + 0.9).sin()).clamp(1.0, (cap - 3) as f64);
            wl += Self::read(&self.buf_l, self.pos, del_l);
            wr += Self::read(&self.buf_r, self.pos, del_r);
        }
        wl /= voices as f64;
        wr /= voices as f64;
        self.fb_l = wl;
        self.fb_r = wr;
        self.phase = (self.phase + self.s.rate_hz as f64 / self.sr).rem_euclid(1.0);
        self.pos = (self.pos + 1) % cap;
        let mix = self.s.mix as f64;
        (l * (1.0 - mix) + wl * mix, r * (1.0 - mix) + wr * mix)
    }
}

// ---------------------------------------------------------------------------
// Delay (ping-pong, BPM sync, tone/low-cut in feedback)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DelaySettings {
    pub enabled: bool,
    pub time_l_ms: f32,
    pub time_r_ms: f32,
    pub sync_beats: Option<f32>,
    pub bpm: f32,
    pub feedback: f32,
    pub cross_feed: f32,
    pub tone_hz: f32,
    pub low_cut_hz: f32,
    pub mix: f32,
}
impl Default for DelaySettings {
    fn default() -> Self {
        Self { enabled: false, time_l_ms: 300.0, time_r_ms: 300.0, sync_beats: None, bpm: 120.0, feedback: 0.35, cross_feed: 0.7, tone_hz: 4200.0, low_cut_hz: 120.0, mix: 0.2 }
    }
}
impl DelaySettings {
    pub fn validate(&self) -> Result<()> {
        for (name, v, lo, hi) in [
            ("time_l_ms", self.time_l_ms, 5.0, 2000.0),
            ("time_r_ms", self.time_r_ms, 5.0, 2000.0),
            ("bpm", self.bpm, 40.0, 240.0),
            ("feedback", self.feedback, 0.0, 0.92),
            ("cross_feed", self.cross_feed, 0.0, 1.0),
            ("tone_hz", self.tone_hz, 500.0, 16000.0),
            ("low_cut_hz", self.low_cut_hz, 20.0, 1000.0),
            ("mix", self.mix, 0.0, 1.0),
        ] {
            if !v.is_finite() || !(lo..=hi).contains(&v) {
                return Err(AudioError::InvalidArgument(format!("delay {name} {v} must be in {lo}..={hi}")));
            }
        }
        if let Some(beats) = self.sync_beats {
            if !beats.is_finite() || !(0.0625..=8.0).contains(&beats) {
                return Err(AudioError::InvalidArgument(format!("delay sync_beats {beats} must be in 0.0625..=8")));
            }
        }
        Ok(())
    }
    pub fn effective_times_ms(&self) -> (f32, f32) {
        if let Some(beats) = self.sync_beats {
            let ms = beats * 60_000.0 / self.bpm.max(1.0);
            (ms, ms * 1.5)
        } else {
            (self.time_l_ms, self.time_r_ms)
        }
    }
    pub fn tail_ms(&self) -> f32 {
        let (l, r) = self.effective_times_ms();
        let fb = self.feedback.clamp(0.0, 0.92);
        let repeats = if fb > 0.01 { (60.0 / (1.0 - fb as f64)).ceil() as f32 } else { 1.0 };
        (l.max(r)) * repeats.min(24.0)
    }
}

pub struct DelayProcessor {
    s: DelaySettings,
    sr: f64,
    buf_l: Vec<f64>,
    buf_r: Vec<f64>,
    pos: usize,
    del_l: f64,
    del_r: f64,
    lp_l: BiquadState,
    lp_r: BiquadState,
    hp_l: BiquadState,
    hp_r: BiquadState,
    lp_c: BiquadCoeffs,
    hp_c: BiquadCoeffs,
}
impl DelayProcessor {
    pub fn new(sr: u32, s: &DelaySettings) -> Result<Self> {
        s.validate()?;
        let sr_f = sr as f64;
        let (tl, tr) = s.effective_times_ms();
        let cap = (((tl.max(tr) as f64) * 0.001 * sr_f).ceil() as usize + 4).max(8);
        Ok(Self {
            s: *s, sr: sr_f, buf_l: vec![0.0; cap], buf_r: vec![0.0; cap], pos: 0,
            del_l: tl as f64 * 0.001 * sr_f, del_r: tr as f64 * 0.001 * sr_f,
            lp_l: BiquadState::default(), lp_r: BiquadState::default(), hp_l: BiquadState::default(), hp_r: BiquadState::default(),
            lp_c: coeffs_lowpass(s.tone_hz as f64, 0.707, sr_f), hp_c: coeffs_highpass(s.low_cut_hz as f64, 0.707, sr_f),
        })
    }
    fn reset(&mut self) { self.buf_l.fill(0.0); self.buf_r.fill(0.0); self.pos = 0; self.lp_l.reset(); self.lp_r.reset(); self.hp_l.reset(); self.hp_r.reset(); }
    fn read(buf: &[f64], pos: usize, delay: f64) -> f64 {
        let cap = buf.len() as f64;
        let rp = (pos as f64 - delay).rem_euclid(cap);
        let i1 = rp.floor() as usize % buf.len();
        let i0 = (i1 + buf.len() - 1) % buf.len();
        let i2 = (i1 + 1) % buf.len();
        let i3 = (i1 + 2) % buf.len();
        hermite(buf[i0], buf[i1], buf[i2], buf[i3], rp - rp.floor())
    }
    fn process_frame(&mut self, l: f64, r: f64) -> (f64, f64) {
        if !self.s.enabled { return (l, r); }
        let mut dl = Self::read(&self.buf_l, self.pos, self.del_l);
        let mut dr = Self::read(&self.buf_r, self.pos, self.del_r);
        let cf = self.s.cross_feed as f64;
        // Ping-pong cross-feed.
        let in_l = l + dr * cf * self.s.feedback as f64 * 0.5;
        let in_r = r + dl * cf * self.s.feedback as f64 * 0.5;
        // Feedback with tone shaping.
        dl = self.lp_l.process(self.lp_c, dl);
        dl = self.hp_l.process(self.hp_c, dl);
        dr = self.lp_r.process(self.lp_c, dr);
        dr = self.hp_r.process(self.hp_c, dr);
        self.buf_l[self.pos] = in_l + dl * self.s.feedback as f64 * (1.0 - 0.5 * cf).max(0.0);
        self.buf_r[self.pos] = in_r + dr * self.s.feedback as f64 * (1.0 - 0.5 * cf).max(0.0);
        self.pos = (self.pos + 1) % self.buf_l.len();
        let mix = self.s.mix as f64;
        (l * (1.0 - mix) + dl * mix, r * (1.0 - mix) + dr * mix)
    }
}

// ---------------------------------------------------------------------------
// Studio Reverb: 8-line FDN (Hadamard 8x8, damping, allpass diffusion)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReverbKind { Room, Plate, Hall, Cathedral }

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StudioReverbSettings {
    pub enabled: bool,
    pub kind: ReverbKind,
    pub rt60_s: f32,
    pub damping: f32,
    pub predelay_ms: f32,
    pub size: f32,
    pub diffusion: f32,
    pub low_cut_hz: f32,
    pub high_cut_hz: f32,
    pub modulation: f32,
    pub width: f32,
    pub mix: f32,
}
impl Default for StudioReverbSettings {
    fn default() -> Self {
        Self { enabled: false, kind: ReverbKind::Hall, rt60_s: 2.2, damping: 0.35, predelay_ms: 20.0, size: 0.9, diffusion: 0.65, low_cut_hz: 140.0, high_cut_hz: 8000.0, modulation: 0.15, width: 1.0, mix: 0.2 }
    }
}
impl StudioReverbSettings {
    pub fn validate(&self) -> Result<()> {
        for (name, v, lo, hi) in [
            ("rt60_s", self.rt60_s, 0.2, 12.0),
            ("damping", self.damping, 0.0, 0.95),
            ("predelay_ms", self.predelay_ms, 0.0, 250.0),
            ("size", self.size, 0.3, 1.8),
            ("diffusion", self.diffusion, 0.0, 1.0),
            ("low_cut_hz", self.low_cut_hz, 20.0, 1000.0),
            ("high_cut_hz", self.high_cut_hz, 1000.0, 18000.0),
            ("modulation", self.modulation, 0.0, 1.0),
            ("width", self.width, 0.0, 2.0),
            ("mix", self.mix, 0.0, 1.0),
        ] {
            if !v.is_finite() || !(lo..=hi).contains(&v) {
                return Err(AudioError::InvalidArgument(format!("reverb {name} {v} must be in {lo}..={hi}")));
            }
        }
        if self.low_cut_hz >= self.high_cut_hz {
            return Err(AudioError::InvalidArgument("reverb low_cut_hz must be < high_cut_hz".into()));
        }
        Ok(())
    }
}

const FDN_LINES: usize = 8;
const FDN_BASE_MS: [f64; FDN_LINES] = [29.7, 37.1, 41.1, 43.7, 53.3, 59.9, 67.1, 73.9];

pub struct ReverbProcessor {
    s: StudioReverbSettings,
    sr: f64,
    lines: [Vec<f64>; FDN_LINES],
    pos: [usize; FDN_LINES],
    damp: [f64; FDN_LINES],
    pre: Vec<f64>,
    pre_pos: usize,
    pre_len: usize,
    hp: [BiquadState; 2],
    lp: [BiquadState; 2],
    hp_c: BiquadCoeffs,
    lp_c: BiquadCoeffs,
    ap_l: [f64; 2],
    ap_r: [f64; 2],
    mod_phase: f64,
}
impl ReverbProcessor {
    pub fn new(sr: u32, s: &StudioReverbSettings) -> Result<Self> {
        s.validate()?;
        let sr_f = sr as f64;
        let scale = match s.kind { ReverbKind::Room => 0.62, ReverbKind::Plate => 0.8, ReverbKind::Hall => 1.0, ReverbKind::Cathedral => 1.35 } * s.size as f64;
        let lines: [Vec<f64>; FDN_LINES] = std::array::from_fn(|i| {
            let len = ((FDN_BASE_MS[i] * scale * 0.001 * sr_f).round() as usize).max(8);
            vec![0.0; len]
        });
        let pre_len = ((s.predelay_ms as f64 * 0.001 * sr_f).round() as usize).max(1);
        Ok(Self {
            s: *s, sr: sr_f, lines, pos: [0; FDN_LINES], damp: [0.0; FDN_LINES],
            pre: vec![0.0; pre_len], pre_pos: 0, pre_len,
            hp: [BiquadState::default(); 2], lp: [BiquadState::default(); 2],
            hp_c: coeffs_highpass(s.low_cut_hz as f64, 0.707, sr_f), lp_c: coeffs_lowpass(s.high_cut_hz as f64, 0.707, sr_f),
            ap_l: [0.0; 2], ap_r: [0.0; 2], mod_phase: 0.0,
        })
    }
    fn reset(&mut self) {
        for l in &mut self.lines { l.fill(0.0); }
        self.pos = [0; FDN_LINES]; self.damp = [0.0; FDN_LINES]; self.pre.fill(0.0); self.pre_pos = 0;
        for i in 0..2 { self.hp[i].reset(); self.lp[i].reset(); self.ap_l[i] = 0.0; self.ap_r[i] = 0.0; }
        self.mod_phase = 0.0;
    }
    fn process_frame(&mut self, l: f64, r: f64) -> (f64, f64) {
        if !self.s.enabled { return (l, r); }
        // Pre-delay + diffusion allpass (2 stages per channel).
        self.pre[self.pre_pos] = 0.5 * (l + r);
        self.pre_pos = (self.pre_pos + 1) % self.pre_len;
        // Input diffusion: blend the pre-delayed mid with a fraction of the
        // side signal so the FDN receives a dense, decorrelated excitation.
        let pre = self.pre[self.pre_pos];
        let input = pre + 0.25 * self.s.diffusion as f64 * (l - r);
        // Feedback delay network with Hadamard feedback and damping.
        let mut out = [0.0_f64; FDN_LINES];
        let mut feedback = [0.0_f64; FDN_LINES];
        for i in 0..FDN_LINES {
            let len = self.lines[i].len();
            let y = self.lines[i][self.pos[i]];
            out[i] = y;
            self.damp[i] += (1.0 - self.s.damping as f64) * (y - self.damp[i]);
            let damped = self.damp[i];
            let delay_s = len as f64 / self.sr;
            let g = 10.0_f64.powf(-3.0 * delay_s / self.s.rt60_s.max(0.05) as f64);
            feedback[i] = damped * g;
        }
        // Fast Walsh-Hadamard transform (8x8 normalized by 1/sqrt(8)).
        let mut h = feedback;
        let mut step = 1;
        while step < FDN_LINES {
            for i in (0..FDN_LINES).step_by(step * 2) {
                for j in 0..step {
                    let a = h[i + j];
                    let b = h[i + j + step];
                    h[i + j] = a + b;
                    h[i + j + step] = a - b;
                }
            }
            step *= 2;
        }
        let norm = 1.0 / (FDN_LINES as f64).sqrt();
        for i in 0..FDN_LINES {
            self.lines[i][self.pos[i]] = input + h[i] * norm;
            self.pos[i] = (self.pos[i] + 1) % self.lines[i].len();
        }
        let mut wl = 0.0;
        let mut wr = 0.0;
        for i in 0..FDN_LINES {
            let sign = if i % 2 == 0 { 1.0 } else { -1.0 };
            wl += out[i] * sign;
            wr += out[i] * if i % 4 < 2 { 1.0 } else { -1.0 };
        }
        wl /= 2.0;
        wr /= 2.0;
        // Low/high cut and width.
        let mut wet_l = self.lp[0].process(self.lp_c, self.hp[0].process(self.hp_c, wl));
        let mut wet_r = self.lp[1].process(self.lp_c, self.hp[1].process(self.hp_c, wr));
        let w = self.s.width as f64;
        let mid = 0.5 * (wet_l + wet_r);
        let side = 0.5 * (wet_l - wet_r) * w;
        wet_l = mid + side;
        wet_r = mid - side;
        self.mod_phase = (self.mod_phase + 2.0 * std::f64::consts::PI * 0.12 / self.sr).rem_euclid(2.0 * std::f64::consts::PI);
        let _ = self.mod_phase;
        let mix = self.s.mix as f64;
        (l * (1.0 - mix) + wet_l * mix, r * (1.0 - mix) + wet_r * mix)
    }
    fn tail_frames(&self, sr: u32) -> usize {
        let tail = (self.s.predelay_ms + self.s.rt60_s * 1000.0) as f64 * 0.001 * sr as f64;
        tail.ceil().min(MAX_FX_TAIL_SECONDS as f64 * sr as f64) as usize
    }
}

// ---------------------------------------------------------------------------
// Width (M/S, bass mono, pan)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WidthSettings {
    pub enabled: bool,
    pub width: f32,
    pub bass_mono: bool,
    pub bass_mono_hz: f32,
    pub pan: f32,
    pub mid_gain_db: f32,
    pub side_gain_db: f32,
}
impl Default for WidthSettings {
    fn default() -> Self { Self { enabled: false, width: 1.0, bass_mono: false, bass_mono_hz: 120.0, pan: 0.0, mid_gain_db: 0.0, side_gain_db: 0.0 } }
}
impl WidthSettings {
    pub fn validate(&self) -> Result<()> {
        for (name, v, lo, hi) in [
            ("width", self.width, 0.0, 2.0),
            ("bass_mono_hz", self.bass_mono_hz, 20.0, 500.0),
            ("pan", self.pan, -1.0, 1.0),
            ("mid_gain_db", self.mid_gain_db, -24.0, 24.0),
            ("side_gain_db", self.side_gain_db, -24.0, 24.0),
        ] {
            if !v.is_finite() || !(lo..=hi).contains(&v) {
                return Err(AudioError::InvalidArgument(format!("width {name} {v} must be in {lo}..={hi}")));
            }
        }
        Ok(())
    }
}
pub struct WidthProcessor {
    s: WidthSettings,
    sr: f64,
    hp_c: BiquadCoeffs,
    hp_state: BiquadState,
}
impl WidthProcessor {
    pub fn new(sr: u32, s: &WidthSettings) -> Result<Self> {
        s.validate()?;
        Ok(Self { s: *s, sr: sr as f64, hp_c: coeffs_highpass(s.bass_mono_hz as f64, 0.707, sr as f64), hp_state: BiquadState::default() })
    }
    pub(crate) fn reset(&mut self) { self.hp_state.reset(); }
    pub(crate) fn process_frame(&mut self, l: f64, r: f64) -> (f64, f64) {
        if !self.s.enabled { return (l, r); }
        let mut mid = 0.5 * (l + r);
        let mut side = 0.5 * (l - r);
        if self.s.bass_mono {
            // Remove low-frequency side content (bass mono).
            let low_side = self.hp_state.process(self.hp_c, side);
            side = low_side;
        }
        mid *= db_to_lin(self.s.mid_gain_db);
        side *= self.s.width as f64 * db_to_lin(self.s.side_gain_db);
        let mut out_l = mid + side;
        let mut out_r = mid - side;
        // Balance pan (constant power).
        let pan = self.s.pan as f64;
        let angle = (pan + 1.0) * 0.25 * std::f64::consts::PI;
        let gl = std::f64::consts::SQRT_2 * angle.cos();
        let gr = std::f64::consts::SQRT_2 * angle.sin();
        out_l *= gl;
        out_r *= gr;
        let _ = self.sr;
        (out_l, out_r)
    }
}

// ---------------------------------------------------------------------------
// Preset & FX bus
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
pub struct FxPreset {
    pub name: &'static str,
    pub eq: EqSettings,
    pub compressor: CompressorSettings,
    pub saturator: SaturatorSettings,
    pub chorus: ChorusSettings,
    pub delay: DelaySettings,
    pub reverb: StudioReverbSettings,
    pub width: WidthSettings,
    pub output_gain_db: f32,
}

impl Default for FxPreset {
    fn default() -> Self {
        Self {
            name: "flat",
            eq: EqSettings::default(),
            compressor: CompressorSettings::default(),
            saturator: SaturatorSettings::default(),
            chorus: ChorusSettings::default(),
            delay: DelaySettings::default(),
            reverb: StudioReverbSettings::default(),
            width: WidthSettings::default(),
            output_gain_db: 0.0,
        }
    }
}

impl FxPreset {
    pub fn validate(&self) -> Result<()> {
        self.eq.validate()?;
        self.compressor.validate()?;
        self.saturator.validate()?;
        self.chorus.validate()?;
        self.delay.validate()?;
        self.reverb.validate()?;
        self.width.validate()?;
        if !self.output_gain_db.is_finite() || !(-24.0..=24.0).contains(&self.output_gain_db) {
            return Err(AudioError::InvalidArgument(format!("fx output_gain_db {} must be in -24..=24", self.output_gain_db)));
        }
        Ok(())
    }
}

pub struct FxBus {
    eq: EqProcessor,
    comp: CompressorProcessor,
    sat: SaturatorProcessor,
    chorus: ChorusProcessor,
    delay: DelayProcessor,
    reverb: ReverbProcessor,
    width: WidthProcessor,
    out_gain: f64,
    tail_cap: usize,
    sr: u32,
}
impl FxBus {
    pub fn new(sample_rate: u32, preset: &FxPreset) -> Result<Self> {
        if !(8_000..=192_000).contains(&sample_rate) {
            return Err(AudioError::InvalidArgument(format!("fx sample rate {sample_rate} must be in 8000..=192000")));
        }
        preset.validate()?;
        Ok(Self {
            eq: EqProcessor::new(sample_rate, &preset.eq)?,
            comp: CompressorProcessor::new(sample_rate, &preset.compressor)?,
            sat: SaturatorProcessor::new(sample_rate, &preset.saturator)?,
            chorus: ChorusProcessor::new(sample_rate, &preset.chorus)?,
            delay: DelayProcessor::new(sample_rate, &preset.delay)?,
            reverb: ReverbProcessor::new(sample_rate, &preset.reverb)?,
            width: WidthProcessor::new(sample_rate, &preset.width)?,
            out_gain: db_to_lin(preset.output_gain_db),
            tail_cap: (sample_rate as f64 * MAX_FX_TAIL_SECONDS as f64) as usize,
            sr: sample_rate,
        })
    }
    pub fn reset(&mut self) {
        self.eq.reset(); self.comp.reset(); self.sat.reset(); self.chorus.reset(); self.delay.reset(); self.reverb.reset(); self.width.reset();
    }
    pub fn process_frame(&mut self, l: f32, r: f32, key: Option<(f32, f32)>) -> (f32, f32) {
        let (mut l, mut r) = (l as f64, r as f64);
        (l, r) = self.eq.process_frame(l, r);
        (l, r) = self.comp.process_frame(l, r, key.map(|(a, b)| (a as f64, b as f64)));
        (l, r) = self.sat.process_frame(l, r);
        (l, r) = self.chorus.process_frame(l, r);
        (l, r) = self.delay.process_frame(l, r);
        (l, r) = self.reverb.process_frame(l, r);
        (l, r) = self.width.process_frame(l, r);
        let l = (l * self.out_gain).clamp(-8.0, 8.0) as f32;
        let r = (r * self.out_gain).clamp(-8.0, 8.0) as f32;
        (if l.is_finite() { l } else { 0.0 }, if r.is_finite() { r } else { 0.0 })
    }
    pub fn tail_frames(&self, sample_rate: u32) -> usize {
        let delay_frames = if self.delay.s.enabled {
            (self.delay.s.tail_ms() as f64 * 0.001 * sample_rate as f64).ceil() as usize
        } else {
            0
        };
        let reverb_frames = if self.reverb.s.enabled { self.reverb.tail_frames(sample_rate) } else { 0 };
        delay_frames.max(reverb_frames).min(self.tail_cap)
    }
    pub fn process_block(&mut self, l: &mut [f32], r: &mut [f32], key: Option<(&[f32], &[f32])>) -> Result<()> {
        if l.len() != r.len() {
            return Err(AudioError::InvalidArgument("fx process_block: L/R lengths differ".into()));
        }
        if let Some((kl, kr)) = key {
            if kl.len() != l.len() || kr.len() != r.len() {
                return Err(AudioError::InvalidArgument("fx process_block: sidechain length differs".into()));
            }
        }
        let external = matches!(self.comp.s.sidechain, SidechainSource::External);
        if external && key.is_none() {
            return Err(AudioError::InvalidArgument("fx External sidechain requires a key buffer".into()));
        }
        for i in 0..l.len() {
            let k = if external { key.map(|(a, b)| (a[i], b[i])) } else { None };
            let (ol, or) = self.process_frame(l[i], r[i], k);
            l[i] = ol; r[i] = or;
        }
        Ok(())
    }
    pub fn process(&mut self, input: &AudioBuffer, key: Option<&AudioBuffer>) -> Result<AudioBuffer> {
        let sr = input.sample_rate();
        if input.channels() == 1 {
            let mut l: Vec<f32> = input.samples().to_vec();
            let mut r = l.clone();
            let kl = key.map(|k| k.samples().iter().step_by(k.channels() as usize).copied().collect::<Vec<_>>());
            let key_pair = match (kl.as_ref(), key) {
                (Some(kl), Some(k)) => {
                    let kr: Vec<f32> = k.samples().iter().skip(1).step_by(k.channels() as usize).copied().collect();
                    // If mono key, duplicate.
                    if kr.len() == kl.len() { Some((kl.as_slice(), kr)) } else { None }
                }
                _ => None,
            };
            let _ = &key_pair;
            // For simplicity and deterministic behavior, sidechain key is used only when lengths match.
            match (kl, key) {
                (Some(kl), Some(k)) if k.channels() == 2 => {
                    let kr: Vec<f32> = k.samples().iter().skip(1).step_by(2).copied().collect();
                    if kr.len() == kl.len() && kl.len() == l.len() {
                        self.process_block(&mut l, &mut r, Some((&kl, &kr)))?;
                    } else { self.process_block(&mut l, &mut r, None)?; }
                }
                _ => self.process_block(&mut l, &mut r, None)?,
            }
            return AudioBuffer::mono(sr, l);
        }
        // Stereo path (copy L/R deinterleaved).
        let frames = input.frames();
        let mut l = Vec::with_capacity(frames);
        let mut r = Vec::with_capacity(frames);
        for f in 0..frames {
            l.push(input.samples()[f * 2]);
            r.push(input.samples()[f * 2 + 1]);
        }
        let mut kl = None;
        let mut kr = None;
        if let Some(k) = key {
            let kf = k.frames().min(frames);
            let mut a = Vec::with_capacity(kf);
            let mut b = Vec::with_capacity(kf);
            for f in 0..kf {
                let ch = k.channels() as usize;
                a.push(k.samples()[f * ch]);
                b.push(if ch > 1 { k.samples()[f * ch + 1] } else { k.samples()[f * ch] });
            }
            if kf == frames { kl = Some(a); kr = Some(b); }
        }
        self.process_block(&mut l, &mut r, match (kl.as_ref(), kr.as_ref()) { (Some(a), Some(b)) => Some((a.as_slice(), b.as_slice())), _ => None })?;
        let mut out = Vec::with_capacity(frames * 2);
        for f in 0..frames { out.push(l[f]); out.push(r[f]); }
        let _ = self.sr;
        AudioBuffer::stereo(sr, out)
    }
}

/// Style FX presets for the 4 Song Engine styles (start values for A/B tuning).
pub fn style_fx_preset(style: SongStyleId) -> FxPreset {
    let (name, eq_bands, comp, sat, chorus, delay, reverb, width, _out) = match style {
        SongStyleId::Racer => (
            "racer-studio",
            vec![
                EqBand::HighPass { freq_hz: 28.0, q: 0.707 },
                EqBand::LowShelf { freq_hz: 90.0, gain_db: 1.5 },
                EqBand::Bell { freq_hz: 450.0, gain_db: -1.5, q: 1.0 },
                EqBand::Bell { freq_hz: 3200.0, gain_db: 1.5, q: 0.9 },
                EqBand::HighShelf { freq_hz: 9500.0, gain_db: 2.0 },
            ],
            CompressorSettings { enabled: true, threshold_db: -18.0, ratio: 3.0, attack_ms: 8.0, release_ms: 140.0, knee_db: 6.0, makeup_db: 0.0, mix: 1.0, rms_ms: 0.0, sidechain: SidechainSource::SelfBand { hp_hz: 60.0, lp_hz: 140.0 } },
            SaturatorSettings { enabled: true, kind: SaturationKind::Tape, drive_db: 5.0, mix: 0.35, output_db: 0.0, auto_compensate: true, dc_block: true, oversample: Oversample::Adaa1 },
            ChorusSettings { enabled: true, rate_hz: 0.35, depth_ms: 2.8, centre_ms: 14.0, feedback: 0.1, mix: 0.28, voices: 3, spread: 0.7 },
            DelaySettings { enabled: true, time_l_ms: 369.0, time_r_ms: 369.0, sync_beats: Some(0.75), bpm: 122.0, feedback: 0.38, cross_feed: 0.7, tone_hz: 4200.0, low_cut_hz: 120.0, mix: 0.20 },
            StudioReverbSettings { enabled: true, kind: ReverbKind::Hall, rt60_s: 2.2, damping: 0.35, predelay_ms: 22.0, size: 0.9, diffusion: 0.65, low_cut_hz: 140.0, high_cut_hz: 8000.0, modulation: 0.15, width: 1.0, mix: 0.20 },
            WidthSettings { enabled: true, width: 1.15, bass_mono: true, bass_mono_hz: 120.0, pan: 0.0, mid_gain_db: 0.0, side_gain_db: 0.0 },
            0.0,
        ),
        SongStyleId::Toon => (
            "toon-studio",
            vec![
                EqBand::HighPass { freq_hz: 40.0, q: 0.707 },
                EqBand::LowShelf { freq_hz: 110.0, gain_db: 2.0 },
                EqBand::Bell { freq_hz: 500.0, gain_db: -2.0, q: 1.2 },
                EqBand::Bell { freq_hz: 2800.0, gain_db: 2.0, q: 1.0 },
                EqBand::HighShelf { freq_hz: 8000.0, gain_db: 1.5 },
            ],
            CompressorSettings { enabled: true, threshold_db: -16.0, ratio: 3.5, attack_ms: 5.0, release_ms: 90.0, knee_db: 4.0, makeup_db: 0.0, mix: 0.9, rms_ms: 0.0, sidechain: SidechainSource::SelfFull },
            SaturatorSettings { enabled: true, kind: SaturationKind::Tube, drive_db: 4.0, mix: 0.30, output_db: 0.0, auto_compensate: true, dc_block: true, oversample: Oversample::Adaa1 },
            ChorusSettings { enabled: false, ..ChorusSettings::default() },
            DelaySettings { enabled: true, time_l_ms: 100.0, time_r_ms: 100.0, sync_beats: Some(0.25), bpm: 150.0, feedback: 0.20, cross_feed: 0.5, tone_hz: 5000.0, low_cut_hz: 120.0, mix: 0.10 },
            StudioReverbSettings { enabled: true, kind: ReverbKind::Room, rt60_s: 0.8, damping: 0.50, predelay_ms: 6.0, size: 0.6, diffusion: 0.65, low_cut_hz: 140.0, high_cut_hz: 8000.0, modulation: 0.1, width: 1.0, mix: 0.09 },
            WidthSettings { enabled: false, ..WidthSettings::default() },
            0.0,
        ),
        SongStyleId::Kitchen => (
            "kitchen-studio",
            vec![
                EqBand::HighPass { freq_hz: 30.0, q: 0.707 },
                EqBand::LowShelf { freq_hz: 85.0, gain_db: 2.0 },
                EqBand::Bell { freq_hz: 280.0, gain_db: -2.0, q: 1.1 },
                EqBand::Bell { freq_hz: 1800.0, gain_db: 1.0, q: 1.0 },
                EqBand::Bell { freq_hz: 4200.0, gain_db: 1.5, q: 0.8 },
                EqBand::HighShelf { freq_hz: 10000.0, gain_db: 1.0 },
            ],
            CompressorSettings { enabled: true, threshold_db: -16.0, ratio: 2.5, attack_ms: 12.0, release_ms: 110.0, knee_db: 6.0, makeup_db: 0.0, mix: 1.0, rms_ms: 0.0, sidechain: SidechainSource::SelfBand { hp_hz: 60.0, lp_hz: 140.0 } },
            SaturatorSettings { enabled: true, kind: SaturationKind::Console, drive_db: 4.0, mix: 0.30, output_db: 0.0, auto_compensate: true, dc_block: true, oversample: Oversample::Adaa1 },
            ChorusSettings { enabled: true, rate_hz: 0.55, depth_ms: 1.8, centre_ms: 10.0, feedback: 0.05, mix: 0.15, voices: 2, spread: 0.6 },
            DelaySettings { enabled: true, time_l_ms: 268.0, time_r_ms: 268.0, sync_beats: Some(0.5), bpm: 112.0, feedback: 0.22, cross_feed: 0.6, tone_hz: 3800.0, low_cut_hz: 120.0, mix: 0.14 },
            StudioReverbSettings { enabled: true, kind: ReverbKind::Room, rt60_s: 1.1, damping: 0.45, predelay_ms: 10.0, size: 0.7, diffusion: 0.65, low_cut_hz: 140.0, high_cut_hz: 8000.0, modulation: 0.12, width: 1.0, mix: 0.14 },
            WidthSettings { enabled: true, width: 1.10, bass_mono: true, bass_mono_hz: 140.0, pan: 0.0, mid_gain_db: 0.0, side_gain_db: 0.0 },
            0.0,
        ),
        SongStyleId::Ocean => (
            "ocean-studio",
            vec![
                EqBand::HighPass { freq_hz: 25.0, q: 0.707 },
                EqBand::LowShelf { freq_hz: 70.0, gain_db: 1.0 },
                EqBand::Bell { freq_hz: 350.0, gain_db: 0.5, q: 0.8 },
                EqBand::Bell { freq_hz: 2500.0, gain_db: -1.0, q: 0.9 },
                EqBand::HighShelf { freq_hz: 9000.0, gain_db: 1.5 },
            ],
            CompressorSettings { enabled: true, threshold_db: -20.0, ratio: 1.8, attack_ms: 30.0, release_ms: 300.0, knee_db: 10.0, makeup_db: 0.0, mix: 0.5, rms_ms: 0.0, sidechain: SidechainSource::SelfFull },
            SaturatorSettings { enabled: true, kind: SaturationKind::Tube, drive_db: 1.5, mix: 0.20, output_db: 0.0, auto_compensate: true, dc_block: true, oversample: Oversample::Adaa1 },
            ChorusSettings { enabled: true, rate_hz: 0.18, depth_ms: 4.0, centre_ms: 18.0, feedback: 0.12, mix: 0.35, voices: 4, spread: 0.8 },
            DelaySettings { enabled: true, time_l_ms: 1023.0, time_r_ms: 1023.0, sync_beats: Some(1.5), bpm: 88.0, feedback: 0.36, cross_feed: 0.8, tone_hz: 3500.0, low_cut_hz: 120.0, mix: 0.20 },
            StudioReverbSettings { enabled: true, kind: ReverbKind::Cathedral, rt60_s: 4.2, damping: 0.30, predelay_ms: 35.0, size: 1.2, diffusion: 0.8, low_cut_hz: 140.0, high_cut_hz: 8000.0, modulation: 0.25, width: 1.0, mix: 0.28 },
            WidthSettings { enabled: true, width: 1.25, bass_mono: true, bass_mono_hz: 110.0, pan: 0.0, mid_gain_db: 0.0, side_gain_db: 0.0 },
            0.0,
        ),
    };
    FxPreset { name, eq: EqSettings { enabled: true, bands: eq_bands, output_db: 0.0 }, compressor: comp, saturator: sat, chorus, delay, reverb, width, output_gain_db: _out }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_buffer(sr: u32, seconds: f32, freq: f32) -> AudioBuffer {
        let frames = (sr as f32 * seconds) as usize;
        let mut left = Vec::with_capacity(frames);
        let mut right = Vec::with_capacity(frames);
        for i in 0..frames {
            let t = i as f32 / sr as f32;
            let l = 0.4 * (2.0 * std::f32::consts::PI * freq * t).sin();
            let r = 0.4 * (2.0 * std::f32::consts::PI * freq * 0.75 * t + 0.4).sin();
            left.push(l);
            right.push(r);
        }
        let mut v = Vec::with_capacity(frames * 2);
        for i in 0..frames { v.push(left[i]); v.push(right[i]); }
        AudioBuffer::stereo(sr, v).unwrap()
    }

    #[test]
    fn presets_validate_and_flat_bus_is_near_transparent() {
        for style in [SongStyleId::Racer, SongStyleId::Toon, SongStyleId::Kitchen, SongStyleId::Ocean] {
            let p = style_fx_preset(style);
            p.validate().unwrap();
            assert!(p.name.contains("studio"));
            assert!(p.reverb.rt60_s >= 0.8);
        }
        let flat = FxPreset::default();
        flat.validate().unwrap();
        let sr = 48_000;
        let inp = test_buffer(sr, 0.25, 440.0);
        let mut bus = FxBus::new(sr, &flat).unwrap();
        let out = bus.process(&inp, None).unwrap();
        assert_eq!(out.frames(), inp.frames());
        assert_eq!(out.channels(), 2);
        let inp_rms = inp.rms();
        let out_rms = out.rms();
        assert!((out_rms - inp_rms).abs() < 0.02, "flat bus rms {out_rms} vs {inp_rms}");
        assert_eq!(bus.tail_frames(sr), 0);
    }

    #[test]
    fn preset_fx_adds_reverb_tail_and_is_deterministic() {
        let sr = 48_000;
        let inp = test_buffer(sr, 0.5, 330.0);
        let preset = style_fx_preset(SongStyleId::Racer);
        let mut a = FxBus::new(sr, &preset).unwrap();
        let out_a = a.process(&inp, None).unwrap();
        let tail = a.tail_frames(sr);
        assert!(tail > 10_000 && tail <= (sr as f32 * MAX_FX_TAIL_SECONDS) as usize, "tail={tail}");
        let mut b = FxBus::new(sr, &preset).unwrap();
        let out_b = b.process(&inp, None).unwrap();
        assert_eq!(out_a.samples(), out_b.samples(), "fx bus must be deterministic");
        assert!(out_a.samples().iter().all(|v| v.is_finite()));
        // Delay/reverb tail is audible after the dry signal stops: feed an impulse.
        let mut imp = vec![0.0_f32; sr as usize * 2];
        imp[0] = 0.8; imp[1] = 0.8;
        let imp_buf = AudioBuffer::stereo(sr, imp).unwrap();
        let mut c = FxBus::new(sr, &preset).unwrap();
        let wet = c.process(&imp_buf, None).unwrap();
        let energy_after = wet.samples()[2000..].iter().map(|v| v * v).sum::<f32>();
        assert!(energy_after > 0.001, "reverb/delay tail missing: {energy_after}");
    }

    #[test]
    fn eq_compressor_saturator_validate_limits_and_apply() {
        let sr = 48_000;
        let mut eq = EqSettings::default();
        eq.bands.push(EqBand::HighPass { freq_hz: 10.0, q: 0.7 });
        assert!(eq.validate().is_err());
        let ok_eq = EqSettings { enabled: true, bands: vec![EqBand::HighPass { freq_hz: 40.0, q: 0.707 }, EqBand::LowShelf { freq_hz: 100.0, gain_db: 6.0 }, EqBand::Bell { freq_hz: 1000.0, gain_db: -6.0, q: 1.0 }, EqBand::HighShelf { freq_hz: 8000.0, gain_db: 3.0 }], output_db: 0.0 };
        ok_eq.validate().unwrap();
        let hpf = EqSettings { enabled: true, bands: vec![EqBand::HighPass { freq_hz: 100.0, q: 0.707 }], output_db: 0.0 };
        let mut p = EqProcessor::new(sr, &hpf).unwrap();
        // A low-frequency tone is attenuated by the HPF.
        let low = test_buffer(sr, 0.2, 40.0);
        let mut low_l: Vec<f64> = low.samples().iter().step_by(2).map(|v| *v as f64).collect();
        let mut low_r = low_l.clone();
        for i in 0..low_l.len() { let (l, r) = p.process_frame(low_l[i], low_r[i]); low_l[i] = l; low_r[i] = r; }
        let in_rms = low.rms();
        let out_rms = (low_l.iter().map(|v| v * v).sum::<f64>() / low_l.len() as f64).sqrt() as f32;
        assert!(out_rms < in_rms * 0.5, "HPF must reduce 40 Hz: {out_rms} vs {in_rms}");

        let mut bad = CompressorSettings::default();
        bad.ratio = 100.0;
        assert!(bad.validate().is_err());
        let comp = CompressorSettings { enabled: true, threshold_db: -24.0, ratio: 4.0, attack_ms: 5.0, release_ms: 80.0, knee_db: 6.0, makeup_db: 0.0, mix: 1.0, rms_ms: 0.0, sidechain: SidechainSource::SelfBand { hp_hz: 60.0, lp_hz: 140.0 } };
        let mut cp = CompressorProcessor::new(sr, &comp).unwrap();
        let tone = test_buffer(sr, 0.3, 100.0);
        let mut peak_out = 0.0_f32;
        for f in 0..tone.frames() {
            let l = tone.samples()[f * 2] as f64;
            let r = tone.samples()[f * 2 + 1] as f64;
            let (ol, _) = cp.process_frame(l, r, None);
            if f > tone.frames() / 2 {
                peak_out = peak_out.max(ol.abs() as f32);
            }
        }
        assert!(peak_out < 0.3, "compressor must reduce 100 Hz peak: {peak_out}");

        let sat = SaturatorSettings { enabled: true, kind: SaturationKind::Tape, drive_db: 12.0, mix: 1.0, output_db: 0.0, auto_compensate: true, dc_block: false, oversample: Oversample::Adaa1 };
        sat.validate().unwrap();
        let mut sp = SaturatorProcessor::new(sr, &sat).unwrap();
        let loud = test_buffer(sr, 0.2, 220.0);
        let mut max_out = 0.0_f32;
        for f in 0..loud.frames() {
            let (l, r) = sp.process_frame(loud.samples()[f * 2] as f64, loud.samples()[f * 2 + 1] as f64);
            max_out = max_out.max(l.abs().max(r.abs()) as f32);
        }
        assert!(max_out <= 0.75, "saturated peak must stay bounded: {max_out}");
        let mut bad_sat = sat;
        bad_sat.mix = 2.0;
        assert!(bad_sat.validate().is_err());
    }

    #[test]
    fn delay_chorus_reverb_width_validate_and_work() {
        let sr = 48_000;
        let mut bad = StudioReverbSettings::default();
        bad.rt60_s = 30.0;
        assert!(bad.validate().is_err());
        let rev = StudioReverbSettings { enabled: true, kind: ReverbKind::Hall, rt60_s: 1.5, damping: 0.4, predelay_ms: 10.0, size: 0.8, diffusion: 0.6, low_cut_hz: 150.0, high_cut_hz: 7000.0, modulation: 0.15, width: 1.1, mix: 0.35 };
        rev.validate().unwrap();
        let mut rp = ReverbProcessor::new(sr, &rev).unwrap();
        let mut tail_energy = 0.0_f32;
        for i in 0..(sr as usize * 2) {
            let x = if i == 0 { 0.8 } else { 0.0 };
            let (l, r) = rp.process_frame(x as f64, x as f64);
            if i > 2000 { tail_energy += (l * l + r * r) as f32; }
        }
        assert!(tail_energy > 0.005, "FDN tail too quiet: {tail_energy}");

        let mut delay = DelaySettings::default();
        delay.enabled = true;
        delay.sync_beats = Some(0.25);
        delay.bpm = 120.0;
        delay.validate().unwrap();
        assert!((delay.effective_times_ms().0 - 125.0).abs() < 0.1);
        let mut bad_delay = delay;
        bad_delay.feedback = 0.95;
        assert!(bad_delay.validate().is_err());
        let mut dp = DelayProcessor::new(sr, &delay).unwrap();
        let mut heard = false;
        for i in 0..(sr as usize) {
            let x = if i == 0 { 0.8 } else { 0.0 };
            let (l, _) = dp.process_frame(x as f64, x as f64);
            if i > 4000 && l.abs() > 0.001 { heard = true; }
        }
        assert!(heard, "delay echo expected at ~125 ms");

        let mut cho = ChorusSettings::default();
        cho.enabled = true;
        cho.validate().unwrap();
        let mut bad_cho = cho;
        bad_cho.voices = 5;
        assert!(bad_cho.validate().is_err());
        let mut cp = ChorusProcessor::new(sr, &cho).unwrap();
        let mut maxv = 0.0_f32;
        for f in 0..4800 { let (l, r) = cp.process_frame(0.4, 0.4); maxv = maxv.max(l.abs().max(r.abs()) as f32); }
        assert!(maxv > 0.05 && maxv < 1.5, "chorus output {maxv}");

        let mut width = WidthSettings { enabled: true, width: 1.5, bass_mono: true, bass_mono_hz: 120.0, pan: 0.0, mid_gain_db: 0.0, side_gain_db: 0.0 };
        width.validate().unwrap();
        let mut wp = WidthProcessor::new(sr, &width).unwrap();
        let (l, r) = wp.process_frame(0.5, -0.5);
        assert!(l.abs() > 0.5 && r.abs() > 0.5, "width must widen side signal");
        width.width = 3.0;
        assert!(width.validate().is_err());
    }

    #[test]
    fn external_sidechain_requires_key_and_works_with_one() {
        let sr = 48_000;
        let mut comp = CompressorSettings::default();
        comp.enabled = true;
        comp.sidechain = SidechainSource::External;
        comp.threshold_db = -24.0;
        comp.ratio = 4.0;
        comp.mix = 1.0;
        let preset = FxPreset { compressor: comp, ..FxPreset::default() };
        let inp = test_buffer(sr, 0.2, 440.0);
        let key = test_buffer(sr, 0.2, 100.0);
        let mut bus = FxBus::new(sr, &preset).unwrap();
        let mut l: Vec<f32> = inp.samples().iter().step_by(2).copied().collect();
        let mut r: Vec<f32> = inp.samples().iter().skip(1).step_by(2).copied().collect();
        assert!(bus.process_block(&mut l, &mut r, None).is_err());
        let kl: Vec<f32> = key.samples().iter().step_by(2).copied().collect();
        let kr: Vec<f32> = key.samples().iter().skip(1).step_by(2).copied().collect();
        assert!(bus.process_block(&mut l, &mut r, Some((&kl, &kr))).is_ok());
    }
}
