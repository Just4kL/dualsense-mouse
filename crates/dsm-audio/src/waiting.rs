//! Adaptive waiting / loading music (Step 3, 0.2.14-beta.2).
//!
//! `plan_waiting` builds a four-phase plan (Arrival → Pulse → Drift →
//! Patience) with non-increasing entropy, tempo 60..72 BPM driven by urgency,
//! and loopability for open-ended waits. `render_waiting_plan` synthesizes a
//! calm, non-fatiguing bed (soft pad, sparse mallet cells with ≥30% rests,
//! gentle swells), runs it through the waiting FxPreset + MasterChain and
//! returns a stereo `AudioBuffer` + report. Finite waits get fade-in/out;
//! open-ended waits are cyclic-mastered and tail-folded for seamless looping.

use crate::buffer::AudioBuffer;
use crate::error::{AudioError, Result};
use crate::fx::{
    ChorusSettings, CompressorSettings, DelaySettings, EqBand, EqSettings, FxBus, FxPreset,
    ReverbKind, SidechainSource, StudioReverbSettings, WidthSettings,
};
use crate::limiter::Limiter;
use crate::mastering::{MasterChain, MasterSettings};
use crate::quality::{integrated_lufs, true_peak_4x};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WaitingPhaseKind {
    Arrival,
    Pulse,
    Drift,
    Patience,
}

impl WaitingPhaseKind {
    pub const fn id(self) -> &'static str {
        match self {
            Self::Arrival => "arrival",
            Self::Pulse => "pulse",
            Self::Drift => "drift",
            Self::Patience => "patience",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WaitingPhase {
    pub kind: WaitingPhaseKind,
    pub start_s: f32,
    pub end_s: f32,
    pub entropy: f32,
    pub event_density: f32,
    pub brightness: f32,
    pub pulse: f32,
    pub width: f32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct WaitingPlan {
    pub phases: Vec<WaitingPhase>,
    pub bpm: f32,
    pub total_seconds: f32,
    pub loopable: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WaitingConfig {
    pub seed: u64,
    pub sample_rate: u32,
    pub expected_seconds: Option<f32>,
    pub max_seconds: f32,
    pub urgency: f32,
    pub target: crate::ambient::SpatialTarget,
    pub lufs_target: Option<f32>,
    pub fade_ms: u32,
}

impl Default for WaitingConfig {
    fn default() -> Self {
        Self {
            seed: 1,
            sample_rate: 48_000,
            expected_seconds: Some(20.0),
            max_seconds: 300.0,
            urgency: 0.30,
            target: crate::ambient::SpatialTarget::Stereo,
            lufs_target: Some(-21.0),
            fade_ms: 350,
        }
    }
}

impl WaitingConfig {
    pub fn validate(&self) -> Result<()> {
        let _ = self.seed;
        if !(8_000..=192_000).contains(&self.sample_rate) {
            return Err(AudioError::InvalidArgument(format!("waiting sample rate {} invalid", self.sample_rate)));
        }
        if !self.max_seconds.is_finite() || !(30.0..=300.0).contains(&self.max_seconds) {
            return Err(AudioError::InvalidArgument("waiting max_seconds must be in 30..=300".into()));
        }
        if let Some(e) = self.expected_seconds {
            if !e.is_finite() || e < 1.0 || e > self.max_seconds {
                return Err(AudioError::InvalidArgument(format!("waiting expected_seconds {e} must be in 1..=max_seconds")));
            }
        }
        if !self.urgency.is_finite() || !(0.0..=1.0).contains(&self.urgency) {
            return Err(AudioError::InvalidArgument("waiting urgency must be in 0..=1".into()));
        }
        if self.fade_ms > 2_000 {
            return Err(AudioError::InvalidArgument("waiting fade_ms must be <= 2000".into()));
        }
        if let Some(l) = self.lufs_target {
            if !l.is_finite() || !(-40.0..=-10.0).contains(&l) {
                return Err(AudioError::InvalidArgument("waiting lufs_target must be in -40..=-10".into()));
            }
        }
        // SpatialTarget::Surround51 is rendered by `render_waiting_51`.
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WaitingReport {
    pub frames: usize,
    pub phases: usize,
    pub loopable: bool,
    pub events: usize,
    pub true_peak_4x: f32,
    pub integrated_lufs: Option<f64>,
}

/// Builds the waiting plan. Entropy per phase is strictly non-increasing;
/// `urgency` (0..1) raises Pulse/Drift density slightly and tempo 60..72 BPM.
pub fn plan_waiting(expected_seconds: Option<f32>, urgency: f32, max_seconds: f32) -> Result<WaitingPlan> {
    if !max_seconds.is_finite() || !(30.0..=300.0).contains(&max_seconds) {
        return Err(AudioError::InvalidArgument("waiting max_seconds must be in 30..=300".into()));
    }
    if !urgency.is_finite() || !(0.0..=1.0).contains(&urgency) {
        return Err(AudioError::InvalidArgument("waiting urgency must be in 0..=1".into()));
    }
    let bpm = (60.0 + 12.0 * urgency).clamp(60.0, 72.0);
    let ent_some = [0.45_f32, 0.43, 0.34, 0.18];
    let ent_none = [0.50_f32, 0.46, 0.32, 0.16];
    let dens = |kind: WaitingPhaseKind, urgency: f32| -> f32 {
        match kind {
            WaitingPhaseKind::Arrival => 0.05,
            WaitingPhaseKind::Pulse => 1.2 + 0.8 * urgency,
            WaitingPhaseKind::Drift => 0.35 + 0.1 * urgency,
            WaitingPhaseKind::Patience => 0.10,
        }
    };
    let bright = |kind: WaitingPhaseKind| -> f32 {
        match kind {
            WaitingPhaseKind::Arrival => 0.32,
            WaitingPhaseKind::Pulse => 0.52,
            WaitingPhaseKind::Drift => 0.40,
            WaitingPhaseKind::Patience => 0.20,
        }
    };
    let pulse = |kind: WaitingPhaseKind| -> f32 {
        match kind {
            WaitingPhaseKind::Arrival => 0.10,
            WaitingPhaseKind::Pulse => 0.80,
            WaitingPhaseKind::Drift => 0.30,
            WaitingPhaseKind::Patience => 0.05,
        }
    };
    let width = |kind: WaitingPhaseKind| -> f32 {
        match kind {
            WaitingPhaseKind::Arrival => 0.60,
            WaitingPhaseKind::Pulse => 0.55,
            WaitingPhaseKind::Drift => 0.80,
            WaitingPhaseKind::Patience => 0.90,
        }
    };
    let mut phases = Vec::new();
    let mut add = |kind, start: f32, end: f32, entropy: f32| {
        if end > start + 0.01 {
            phases.push(WaitingPhase {
                kind,
                start_s: start,
                end_s: end,
                entropy,
                event_density: dens(kind, urgency),
                brightness: bright(kind),
                pulse: pulse(kind),
                width: width(kind),
            });
        }
    };
    match expected_seconds {
        Some(e) => {
            if !e.is_finite() || e < 1.0 || e > max_seconds {
                return Err(AudioError::InvalidArgument(format!("waiting expected_seconds {e} must be in 1..=max_seconds")));
            }
            if e < 8.0 {
                let a = e * 0.45;
                add(WaitingPhaseKind::Arrival, 0.0, a, ent_some[0]);
                add(WaitingPhaseKind::Patience, a, e, ent_some[3]);
            } else {
                let b1 = (e * 0.15).min(5.0);
                let b2 = e * 0.50;
                let b3 = e * 0.82;
                add(WaitingPhaseKind::Arrival, 0.0, b1, ent_some[0]);
                add(WaitingPhaseKind::Pulse, b1, b2, ent_some[1]);
                add(WaitingPhaseKind::Drift, b2, b3, ent_some[2]);
                add(WaitingPhaseKind::Patience, b3, e, ent_some[3]);
            }
            Ok(WaitingPlan { phases, bpm, total_seconds: e, loopable: false })
        }
        None => {
            let bounds: [f32; 4] = if max_seconds >= 90.0 {
                [6.0, 36.0, 90.0, max_seconds]
            } else {
                [max_seconds * 0.2, max_seconds * 0.4, max_seconds * 0.65, max_seconds]
            };
            add(WaitingPhaseKind::Arrival, 0.0, bounds[0], ent_none[0]);
            add(WaitingPhaseKind::Pulse, bounds[0], bounds[1], ent_none[1]);
            add(WaitingPhaseKind::Drift, bounds[1], bounds[2], ent_none[2]);
            add(WaitingPhaseKind::Patience, bounds[2], bounds[3], ent_none[3]);
            // Guarantee entropy never rises, even if a very short max_seconds collapses a phase.
            let mut prev = 1.0_f32;
            for ph in &mut phases {
                if ph.entropy > prev { ph.entropy = prev; }
                prev = ph.entropy;
            }
            Ok(WaitingPlan { phases, bpm, total_seconds: max_seconds, loopable: true })
        }
    }
}

#[derive(Clone, Copy)]
struct Rng(u64);
impl Rng {
    fn new(seed: u64) -> Self { Self(seed ^ 0x5741_4954_494E_47) }
    fn next(&mut self) -> u64 { self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407); self.0 ^ (self.0 >> 29) }
    fn unit(&mut self) -> f32 { (self.next() >> 40) as f32 / (1u64 << 24) as f32 }
}

fn midi_hz(m: f32) -> f64 { 440.0 * 2.0_f64.powf((m as f64 - 69.0) / 12.0) }

#[derive(Clone, Copy, PartialEq, Eq)]
enum WaitVoiceKind { Pad, Mallet, Swell }

#[derive(Clone, Copy)]
struct WaitEvent {
    start_s: f32,
    dur_s: f32,
    midi: u8,
    amp: f32,
    pan: f32,
    kind: WaitVoiceKind,
}

fn waiting_fx_preset(bpm: f32) -> Result<FxPreset> {
    let beat_ms = 60_000.0 / bpm.max(1.0);
    let preset = FxPreset {
        name: "waiting-ambient",
        eq: EqSettings {
            enabled: true,
            bands: vec![EqBand::HighPass { freq_hz: 25.0, q: 0.707 }, EqBand::HighShelf { freq_hz: 6500.0, gain_db: -4.0 }],
            output_db: 0.0,
        },
        compressor: CompressorSettings::default(),
        saturator: crate::fx::SaturatorSettings::default(),
        chorus: ChorusSettings { enabled: true, rate_hz: 0.20, depth_ms: 3.2, centre_ms: 16.0, feedback: 0.08, mix: 0.20, voices: 3, spread: 0.8 },
        delay: DelaySettings { enabled: true, time_l_ms: (beat_ms * 0.25).clamp(60.0, 1500.0), time_r_ms: (beat_ms * 0.375).clamp(80.0, 2000.0), sync_beats: None, bpm, feedback: 0.28, cross_feed: 0.7, tone_hz: 3200.0, low_cut_hz: 200.0, mix: 0.12 },
        reverb: StudioReverbSettings { enabled: true, kind: ReverbKind::Hall, rt60_s: 3.2, damping: 0.45, predelay_ms: 24.0, size: 0.95, diffusion: 0.7, low_cut_hz: 140.0, high_cut_hz: 6500.0, modulation: 0.16, width: 1.0, mix: 0.35 },
        width: WidthSettings { enabled: true, width: 1.10, bass_mono: true, bass_mono_hz: 110.0, pan: 0.0, mid_gain_db: 0.0, side_gain_db: 0.0 },
        output_gain_db: 0.0,
    };
    preset.validate()?;
    Ok(preset)
}

/// Convenience: plan from `cfg.expected_seconds/urgency/max_seconds` and render.
pub fn render_waiting(cfg: WaitingConfig) -> Result<(AudioBuffer, WaitingReport)> {
    let plan = plan_waiting(cfg.expected_seconds, cfg.urgency, cfg.max_seconds)?;
    render_waiting_plan(cfg, &plan)
}

/// Renders a waiting-music buffer for a precomputed plan.
pub fn render_waiting_plan(cfg: WaitingConfig, plan: &WaitingPlan) -> Result<(AudioBuffer, WaitingReport)> {
    cfg.validate()?;
    if plan.phases.is_empty() || !plan.total_seconds.is_finite() || plan.total_seconds <= 0.0 {
        return Err(AudioError::InvalidArgument("waiting plan is empty or invalid".into()));
    }
    let sr = cfg.sample_rate;
    let sr_f = sr as f64;
    let loop_frames = (plan.total_seconds as f64 * sr_f).round().max(1.0) as usize;
    let tail_frames = (sr_f * 4.0).round() as usize;
    let total = loop_frames + tail_frames;
    let mut events: Vec<WaitEvent> = Vec::new();
    let mut rng = Rng::new(cfg.seed ^ (plan.bpm.to_bits() as u64) << 16);
    // D Dorian pitch set for calm, unresolved harmony.
    let scale = [0i16, 2, 3, 5, 7, 9, 10];
    let root_midi: i16 = 50;
    let beat_s = 60.0 / plan.bpm.max(1.0);

    for ph in &plan.phases {
        let start = ph.start_s.max(0.0);
        let end = ph.end_s.min(plan.total_seconds).max(start + 0.01);
        match ph.kind {
            WaitingPhaseKind::Arrival => {
                // Sustained open fifth + slow octave shimmer, no rhythm.
                for (i, semi) in [0i16, 7, 12].iter().enumerate() {
                    events.push(WaitEvent { start_s: start + 0.15 * i as f32, dur_s: (end - start - 0.15 * i as f32).max(0.5), midi: (root_midi + semi) as u8, amp: 0.11 / (1.0 + i as f32 * 0.35), pan: -0.25 + 0.25 * i as f32, kind: WaitVoiceKind::Pad });
                }
                events.push(WaitEvent { start_s: start + 0.4, dur_s: (end - start - 0.4).max(0.5), midi: (root_midi + 19) as u8, amp: 0.04, pan: 0.3, kind: WaitVoiceKind::Swell });
            }
            WaitingPhaseKind::Pulse => {
                // Soft mallet/pizz cells: 1–2 notes per beat, ≥30% rests, pitch ≤ 2 octaves,
                // no drums or recognisable lead; cells of 3–5 notes, repeated at most once.
                let pulse_end = end.min(start + 25.0).max(start + 0.5);
                let mut cells: Vec<Vec<Option<i16>>> = Vec::new();
                let cell_count = 3;
                for c in 0..cell_count {
                    let len = 3 + ((rng.next() as usize) % 3); // 3..5 notes
                    let mut cell = Vec::with_capacity(len);
                    for n in 0..len {
                        let rest = rng.unit() < 0.36 || (c == 1 && n == 0);
                        if rest {
                            cell.push(None);
                        } else {
                            let deg = scale[(rng.next() as usize) % scale.len()];
                            let oct = if rng.unit() < 0.25 { 12 } else { 0 };
                            cell.push(Some(root_midi + 12 + deg + oct));
                        }
                    }
                    cells.push(cell);
                }
                let cell_notes = 4usize; // one cell = 4 beats; each beat can carry 1 note (or soft 8th pair below)
                let start_beat = (start / beat_s).ceil() as usize;
                let end_beat = (pulse_end / beat_s).floor() as usize;
                let mut b = start_beat;
                let mut cell_idx = 0usize;
                let mut used_cells: Vec<usize> = Vec::new();
                while b < end_beat {
                    let pick = if cells.is_empty() { 0 } else {
                        // Repeat a cell at most once, then rotate.
                        let mut idx = cell_idx % cells.len();
                        if used_cells.iter().filter(|&&u| u == idx).count() >= 1 {
                            idx = (idx + 1) % cells.len();
                        }
                        used_cells.push(idx);
                        idx
                    };
                    let cell = &cells[pick];
                    for n in 0..cell_notes.min(cell.len()) {
                        let beat = b + n;
                        if beat >= end_beat { break; }
                        if let Some(m) = cell[n] {
                            let t = beat as f32 * beat_s + 0.012;
                            events.push(WaitEvent { start_s: t, dur_s: 0.55, midi: m as u8, amp: 0.085 + 0.02 * ph.pulse * rng.unit(), pan: if n % 2 == 0 { -0.25 } else { 0.25 }, kind: WaitVoiceKind::Mallet });
                            if rng.unit() < 0.16 && t + beat_s * 0.5 < pulse_end {
                                events.push(WaitEvent { start_s: t + beat_s * 0.5, dur_s: 0.35, midi: m as u8, amp: 0.045, pan: 0.1, kind: WaitVoiceKind::Mallet });
                            }
                        }
                    }
                    b += cell_notes;
                    cell_idx += 1;
                }
                // Soft bed under the pulse.
                events.push(WaitEvent { start_s: start, dur_s: (pulse_end - start).max(0.5), midi: (root_midi + 7) as u8, amp: 0.055, pan: -0.15, kind: WaitVoiceKind::Pad });
                events.push(WaitEvent { start_s: start, dur_s: (pulse_end - start).max(0.5), midi: (root_midi + 12) as u8, amp: 0.05, pan: 0.15, kind: WaitVoiceKind::Pad });
            }
            WaitingPhaseKind::Drift => {
                // Slow harmonic shift: two pads with a mid-phase chord change.
                let mid = start + (end - start) * 0.5;
                for (i, semi) in [0i16, 3, 7].iter().enumerate() {
                    events.push(WaitEvent { start_s: start, dur_s: (mid - start).max(0.5), midi: (root_midi + 7 + semi) as u8, amp: 0.095 / (1.0 + i as f32 * 0.3), pan: -0.3 + 0.3 * i as f32, kind: WaitVoiceKind::Pad });
                    events.push(WaitEvent { start_s: mid, dur_s: (end - mid).max(0.5), midi: (root_midi + 12 + scale[(i + 2) % scale.len()]) as u8, amp: 0.085 / (1.0 + i as f32 * 0.3), pan: 0.3 - 0.3 * i as f32, kind: WaitVoiceKind::Pad });
                }
                let swells = ((end - start) * 0.08).clamp(1.0, 3.0) as usize;
                for s in 0..swells {
                    let t = start + (s as f32 + 0.5) / swells as f32 * (end - start);
                    events.push(WaitEvent { start_s: t.min(end - 0.5), dur_s: ((end - t).max(0.5)).min(4.0), midi: (root_midi + 19) as u8, amp: 0.038, pan: -0.4 + 0.8 * rng.unit(), kind: WaitVoiceKind::Swell });
                }
            }
            WaitingPhaseKind::Patience => {
                // Long soft pad and ≤0.2 swells/s, dark (≤5 kHz via FX shelf).
                let mid = start + (end - start) * 0.5;
                events.push(WaitEvent { start_s: start, dur_s: (end - start).max(0.5), midi: (root_midi - 12) as u8, amp: 0.10, pan: 0.0, kind: WaitVoiceKind::Pad });
                events.push(WaitEvent { start_s: start, dur_s: (end - start).max(0.5), midi: (root_midi + 7) as u8, amp: 0.065, pan: -0.22, kind: WaitVoiceKind::Pad });
                events.push(WaitEvent { start_s: mid, dur_s: (end - mid).max(0.5), midi: (root_midi + 15) as u8, amp: 0.045, pan: 0.22, kind: WaitVoiceKind::Pad });
                let swells = (((end - start) * 0.16).floor() as usize).min(6);
                for s in 0..swells {
                    let t = start + (s as f32 + 0.5) / swells.max(1) as f32 * (end - start) * 0.9;
                    events.push(WaitEvent { start_s: t, dur_s: (end - t).clamp(0.8, 5.0), midi: (root_midi + 12) as u8, amp: 0.03, pan: -0.35 + 0.7 * rng.unit(), kind: WaitVoiceKind::Swell });
                }
            }
        }
    }
    let event_count = events.len();
    let mut out = vec![0.0_f32; total * 2];
    for ev in &events {
        let start = (ev.start_s as f64 * sr_f).round().max(0.0) as usize;
        if start >= total { continue; }
        let f = midi_hz(ev.midi as f32);
        let p = (ev.pan.clamp(-1.0, 1.0) as f64 + 1.0) * 0.5;
        let (pl, pr) = (p.sqrt(), (1.0 - p).sqrt());
        let (len_s, attack, release, decay_tau, partials): (f64, f64, f64, f64, &[f64]) = match ev.kind {
            WaitVoiceKind::Pad => (ev.dur_s as f64 + 0.35, 0.30_f64.min(ev.dur_s as f64 * 0.3), 0.35, 0.0, &[1.0, 0.22]),
            WaitVoiceKind::Mallet => (ev.dur_s as f64 + 0.25, 0.025, 0.08, 0.22, &[1.0, 0.28, 0.08]),
            WaitVoiceKind::Swell => (ev.dur_s as f64 + 0.2, 0.25_f64.min(ev.dur_s as f64 * 0.4), 0.25, 0.0, &[1.0, 0.35]),
        };
        let n = ((len_s * sr_f).round() as usize).min(total - start);
        let dur_s = ev.dur_s as f64;
        for i in 0..n {
            let t = i as f64 / sr_f;
            let att = if attack > 0.0 { (t / attack).min(1.0) } else { 1.0 };
            let rel = ((dur_s + release - t) / release.max(0.001)).clamp(0.0, 1.0);
            let mut env = att * rel;
            if decay_tau > 0.0 { env *= (-t / decay_tau).exp(); }
            let mut s = 0.0_f64;
            for (pi, p) in partials.iter().enumerate() {
                let ph = 2.0 * std::f64::consts::PI * f * (*p) * t + pi as f64 * 0.5;
                s += p * ph.sin();
            }
            let v = (s * env * ev.amp as f64) as f32;
            out[(start + i) * 2] += v * pl as f32;
            out[(start + i) * 2 + 1] += v * pr as f32;
        }
    }
    // FX bus (with tail) → fold for loopable waits / truncate for finite ones.
    let fx_preset = waiting_fx_preset(plan.bpm)?;
    let raw = AudioBuffer::stereo(sr, out)?;
    let mut bus = FxBus::new(sr, &fx_preset)?;
    let processed = bus.process(&raw, None)?;
    let mut body = vec![0.0_f32; loop_frames * 2];
    if plan.loopable {
        for frame in 0..processed.frames() {
            let dst = (frame % loop_frames) * 2;
            body[dst] += processed.samples()[frame * 2];
            body[dst + 1] += processed.samples()[frame * 2 + 1];
        }
    } else {
        let n = processed.frames().min(loop_frames);
        body[..n * 2].copy_from_slice(&processed.samples()[..n * 2]);
        // Fade-in/out for finite waits (before mastering).
        let fade_in = ((cfg.fade_ms as f64 * 0.001 * sr_f).round() as usize).min(loop_frames / 2);
        let fade_out_target = if plan.total_seconds >= 20.0 { 2.5 } else { 1.5 };
        let fade_out = ((fade_out_target * sr_f).round() as usize).min(loop_frames / 2);
        for i in 0..fade_in {
            let g = i as f32 / fade_in.max(1) as f32;
            body[i * 2] *= g;
            body[i * 2 + 1] *= g;
        }
        for i in 0..fade_out {
            let g = i as f32 / fade_out.max(1) as f32;
            let idx = loop_frames - 1 - i;
            body[idx * 2] *= g;
            body[idx * 2 + 1] *= g;
        }
    }
    for v in body.iter_mut() {
        *v = if v.is_finite() { v.clamp(-4.0, 4.0) } else { 0.0 };
    }
    let body_buf = AudioBuffer::stereo(sr, body)?;
    let master = MasterSettings {
        tone: EqSettings::default(),
        glue: CompressorSettings { enabled: true, threshold_db: -22.0, ratio: 1.5, attack_ms: 40.0, release_ms: 350.0, knee_db: 10.0, makeup_db: 0.0, mix: 0.4, rms_ms: 0.0, sidechain: SidechainSource::SelfFull },
        color: crate::fx::SaturatorSettings::default(),
        width: WidthSettings::default(),
        limiter: Limiter::safe_master(),
        drive_gain: 1.0,
        target_lufs: cfg.lufs_target,
    };
    master.validate()?;
    let chain = MasterChain::new(sr, &master)?;
    let (out_buf, report) = if plan.loopable {
        chain.process_cyclic_with_report(&body_buf)?
    } else {
        chain.process_with_report(&body_buf)?
    };
    Ok((
        out_buf.clone(),
        WaitingReport {
            frames: out_buf.frames(),
            phases: plan.phases.len(),
            loopable: plan.loopable,
            events: event_count,
            true_peak_4x: true_peak_4x(&out_buf),
            integrated_lufs: integrated_lufs(&out_buf).or(report.post.integrated_lufs),
        },
    ))
}

/// Renders waiting music as 5.1 (`dsm.waiting.v1`, Step 4): builds the plan,
/// renders the stereo bed, upmixes it with wide rear bleed and `-10 dB` LFE,
/// applies the linked 6-channel `safe_master` limiter and validates the
/// result. Finite waits keep their fade-in/out; open-ended waits stay loopable.
pub fn render_waiting_51(
    cfg: WaitingConfig,
) -> Result<(crate::surround::SurroundBuffer, WaitingReport)> {
    cfg.validate()?;
    let plan = plan_waiting(cfg.expected_seconds, cfg.urgency, cfg.max_seconds)?;
    let mut stereo_cfg = cfg;
    stereo_cfg.target = crate::ambient::SpatialTarget::Stereo;
    let (stereo, base) = render_waiting_plan(stereo_cfg, &plan)?;
    let upmix_settings = crate::surround::SurroundUpmixSettings {
        ambient_bleed_db: -24.0,
        lfe_gain_db: -10.0,
        ..crate::surround::SurroundUpmixSettings::default()
    };
    let upmixed = crate::surround::upmix_stereo_to_51(&stereo, &upmix_settings)?;
    let limited = Limiter::safe_master().process_surround(&upmixed, 1.0)?;
    let metrics = crate::surround::validate_surround_51(&limited)?;
    Ok((
        limited,
        WaitingReport {
            frames: base.frames,
            phases: base.phases,
            loopable: base.loopable,
            events: base.events,
            true_peak_4x: metrics.true_peak_4x,
            integrated_lufs: metrics.integrated_lufs.or(base.integrated_lufs),
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plans_cover_time_with_non_increasing_entropy_and_urgency_bpm() {
        let open = plan_waiting(None, 0.3, 300.0).unwrap();
        assert!(open.loopable);
        assert_eq!(open.phases.len(), 4);
        assert!((open.total_seconds - 300.0).abs() < 1e-4);
        assert!((open.phases[0].start_s - 0.0).abs() < 1e-4);
        assert!((open.phases.last().unwrap().end_s - 300.0).abs() < 1e-3);
        for w in open.phases.windows(2) {
            assert!((w[0].end_s - w[1].start_s).abs() < 1e-3, "phases must be contiguous");
            assert!(w[1].entropy <= w[0].entropy + 1e-6, "entropy must not grow: {:?}", open.phases);
        }
        let kinds: Vec<_> = open.phases.iter().map(|p| p.kind).collect();
        assert_eq!(kinds, vec![WaitingPhaseKind::Arrival, WaitingPhaseKind::Pulse, WaitingPhaseKind::Drift, WaitingPhaseKind::Patience]);
        assert!((open.bpm - 63.6).abs() < 0.01);
        let fast = plan_waiting(None, 1.0, 300.0).unwrap();
        assert!((fast.bpm - 72.0).abs() < 0.01);
        let slow = plan_waiting(None, 0.0, 300.0).unwrap();
        assert!((slow.bpm - 60.0).abs() < 0.01);
        assert!(fast.phases[1].event_density > slow.phases[1].event_density);
        assert!(fast.phases[2].event_density > slow.phases[2].event_density);

        let short = plan_waiting(Some(6.0), 0.3, 300.0).unwrap();
        assert!(!short.loopable);
        assert_eq!(short.phases.len(), 2);
        assert_eq!(short.phases[1].kind, WaitingPhaseKind::Patience);
        let finite = plan_waiting(Some(60.0), 0.5, 300.0).unwrap();
        assert!(!finite.loopable);
        assert_eq!(finite.phases.len(), 4);
        assert!((finite.phases.last().unwrap().end_s - 60.0).abs() < 1e-3);
        assert!(plan_waiting(Some(0.5), 0.3, 300.0).is_err());
        assert!(plan_waiting(Some(301.0), 0.3, 300.0).is_err());
        assert!(plan_waiting(None, 0.3, 10.0).is_err());
        assert!(plan_waiting(None, 1.5, 300.0).is_err());
    }

    #[test]
    fn folds_short_config_durations_into_two_phases() {
        let short = plan_waiting(Some(4.0), 0.3, 30.0).unwrap();
        assert_eq!(short.phases.len(), 2);
        assert!(short.phases[0].end_s > 0.0 && short.phases[1].start_s == short.phases[0].end_s);
        let tight = plan_waiting(None, 0.3, 30.0).unwrap();
        assert_eq!(tight.phases.len(), 4);
        assert!(tight.phases.iter().all(|p| p.end_s > p.start_s));
        for w in tight.phases.windows(2) {
            assert!(w[1].entropy <= w[0].entropy + 1e-6);
        }
    }

    #[test]
    fn renders_finite_wait_with_fades_and_safe_master() {
        let cfg = WaitingConfig { seed: 7, expected_seconds: Some(12.0), urgency: 0.35, lufs_target: Some(-21.0), ..WaitingConfig::default() };
        cfg.validate().unwrap();
        let (buf, rep) = render_waiting(cfg).unwrap();
        let frames = (12.0 * 48_000.0) as usize;
        assert_eq!(buf.frames(), frames);
        assert_eq!(buf.channels(), 2);
        assert_eq!(rep.frames, frames);
        assert!(!rep.loopable);
        assert!(rep.phases >= 2 && rep.events > 10, "events={}", rep.events);
        assert!(buf.samples().iter().all(|v| v.is_finite()));
        assert!(buf.rms() > 0.002, "waiting audio too quiet: {}", buf.rms());
        assert!(rep.true_peak_4x <= 0.96, "true peak {}", rep.true_peak_4x);
        assert!(buf.peak() <= 0.950001, "sample peak {}", buf.peak());
        // Fade-in/out: first/last samples near zero.
        assert!(buf.samples()[0].abs() < 0.02 && buf.samples()[1].abs() < 0.02, "fade-in");
        let last = buf.samples().len();
        assert!(buf.samples()[last - 2].abs() < 0.02 && buf.samples()[last - 1].abs() < 0.02, "fade-out");
        let lufs = rep.integrated_lufs.expect("LUFS");
        assert!((lufs - (-21.0)).abs() < 3.0, "waiting LUFS {lufs}");
        // Determinism.
        let (buf2, rep2) = render_waiting(cfg).unwrap();
        assert_eq!(buf.samples(), buf2.samples());
        assert_eq!(rep, rep2);
    }

    #[test]
    fn open_ended_plan_is_loopable_and_validates_target() {
        // Render a short open-ended plan by scaling max_seconds=30 (minimum allowed).
        let cfg = WaitingConfig { seed: 11, expected_seconds: None, max_seconds: 30.0, urgency: 0.3, lufs_target: None, ..WaitingConfig::default() };
        cfg.validate().unwrap();
        let (buf, rep) = render_waiting(cfg).unwrap();
        assert_eq!(buf.frames(), 30 * 48_000);
        assert!(rep.loopable);
        assert_eq!(rep.phases, 4);
        assert!(buf.samples().iter().all(|v| v.is_finite()));
        assert!(rep.true_peak_4x <= 0.96);
        assert!(buf.peak() <= 0.950001);
        let mut surround_cfg = cfg;
        surround_cfg.target = crate::ambient::SpatialTarget::Surround51;
        surround_cfg.validate().unwrap();
        let mut bad = cfg;
        bad.lufs_target = Some(5.0);
        assert!(bad.validate().is_err());
        assert!(render_waiting(bad).is_err());
    }

    #[test]
    fn waiting_51_finite_and_loopable_are_valid() {
        let mut cfg = WaitingConfig {
            seed: 13,
            expected_seconds: Some(6.0),
            urgency: 0.35,
            lufs_target: Some(-21.0),
            target: crate::ambient::SpatialTarget::Surround51,
            ..WaitingConfig::default()
        };
        let (surround, rep) = render_waiting_51(cfg).unwrap();
        assert_eq!(surround.channels(), 6);
        assert_eq!(surround.frames(), 6 * 48_000);
        assert!(!rep.loopable);
        assert_eq!(rep.phases, 2);
        assert!(surround.peak() <= 0.9501, "peak {}", surround.peak());
        assert!(rep.true_peak_4x <= 0.96);
        let metrics = crate::surround::validate_surround_51(&surround).unwrap();
        assert!(metrics.lfe_hf_ratio_db < -20.0);
        assert!(metrics.integrated_lufs.is_some());
        let first = surround.frame(0).unwrap();
        let last = surround.frame(surround.frames() - 1).unwrap();
        assert!(first.iter().all(|v| v.abs() < 0.03), "fade-in {first:?}");
        assert!(last.iter().all(|v| v.abs() < 0.03), "fade-out {last:?}");

        cfg.expected_seconds = None;
        cfg.max_seconds = 30.0;
        cfg.target = crate::ambient::SpatialTarget::Surround51;
        let (open, open_rep) = render_waiting_51(cfg).unwrap();
        assert_eq!(open.frames(), 30 * 48_000);
        assert!(open_rep.loopable);
        assert_eq!(open_rep.phases, 4);
        assert!(open.peak() <= 0.9501);
        let om = crate::surround::validate_surround_51(&open).unwrap();
        assert!(om.lfe_hf_ratio_db < -20.0);
    }
}
