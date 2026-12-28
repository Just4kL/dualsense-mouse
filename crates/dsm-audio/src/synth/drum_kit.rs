//! Generated GM-style drum kit for MIDI channel 10 (alpha.2, SD-02).
//!
//! All drum sounds are original, deterministic, code-synthesized mono samples
//! at 44.1 kHz (no external recordings or sample libraries). The default kit
//! maps 18 standard GM percussion notes (kick, snare, rim, clap, hats, toms,
//! crash, ride, tambourine, cowbell) to `SampleInstrument`s. The kit is built
//! once per process behind an `Arc` and shared by every `InstrumentBank`.

use std::sync::{Arc, OnceLock};

use crate::buffer::AudioBuffer;
use crate::error::{AudioError, Result};
use crate::synth::filter::FilterSettings;
use crate::synth::preset::{Adsr, EnvelopeCurve, VelocityCurve};
use crate::synth::sample_bank::SampleInstrument;

/// Sample rate of generated drum samples.
pub const DRUM_SAMPLE_RATE: u32 = 44_100;
const TAU: f32 = std::f32::consts::TAU;

struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Self(seed ^ 0xA076_1D64_78BD_642F)
    }

    fn next_f32(&mut self) -> f32 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^= z >> 31;
        let unit = (z >> 40) as f32 / (1u32 << 24) as f32;
        unit * 2.0 - 1.0
    }
}

fn frames_for(seconds: f32) -> usize {
    ((seconds * DRUM_SAMPLE_RATE as f32).round() as usize).max(1)
}

fn normalize(samples: &mut [f32], peak: f32) {
    let max = samples.iter().fold(0.0_f32, |m, v| m.max(v.abs()));
    if max > 1.0e-9 {
        let scale = peak / max;
        for sample in samples.iter_mut() {
            *sample *= scale;
        }
    }
}

fn soft_finish(mut samples: Vec<f32>, drive: f32, peak: f32) -> Vec<f32> {
    for sample in samples.iter_mut() {
        *sample = (*sample * drive).tanh();
    }
    normalize(&mut samples, peak);
    samples
}

/// Kick-style body: sine with a fast downward pitch sweep and a short click.
fn kick_body(base_hz: f32, duration_s: f32, seed: u64, click_amount: f32) -> Vec<f32> {
    let frames = frames_for(duration_s);
    let mut rng = Rng::new(seed);
    let mut phase = 0.0_f32;
    let mut out = Vec::with_capacity(frames);
    let amp_tau = (duration_s * 0.30).max(0.015);
    for frame in 0..frames {
        let t = frame as f32 / DRUM_SAMPLE_RATE as f32;
        let pitch = base_hz * (1.0 + 2.6 * (-t / 0.022).exp() + 0.55 * (-t / 0.006).exp());
        phase += TAU * pitch / DRUM_SAMPLE_RATE as f32;
        let amp = (-t / amp_tau).exp();
        let click = rng.next_f32() * (-t / 0.0025).exp() * click_amount;
        let body = phase.sin() * amp + 0.35 * (2.0 * phase).sin() * (-t / (amp_tau * 0.5)).exp();
        out.push(body + click);
    }
    out
}

pub(crate) fn kick_sample(base_hz: f32, duration_s: f32, seed: u64) -> Vec<f32> {
    soft_finish(kick_body(base_hz, duration_s, seed, 0.55), 1.45, 0.86)
}

pub(crate) fn snare_sample(base_hz: f32, duration_s: f32, seed: u64) -> Vec<f32> {
    let frames = frames_for(duration_s);
    let mut rng = Rng::new(seed);
    let mut out = Vec::with_capacity(frames);
    let mut prev_noise = 0.0_f32;
    for frame in 0..frames {
        let t = frame as f32 / DRUM_SAMPLE_RATE as f32;
        let body = (0.62 * (TAU * base_hz * t).sin() + 0.22 * (TAU * base_hz * 1.6 * t).sin())
            * (-t / (duration_s * 0.20)).exp();
        let noise = rng.next_f32();
        let high = noise - prev_noise;
        prev_noise = noise;
        let rattle = (0.75 * high + 0.25 * noise) * (-t / (duration_s * 0.42)).exp();
        out.push(body + rattle * 0.95);
    }
    soft_finish(out, 1.25, 0.82)
}

pub(crate) fn hat_sample(duration_s: f32, seed: u64, metallic: f32) -> Vec<f32> {
    let frames = frames_for(duration_s);
    let mut rng = Rng::new(seed);
    let mut out = Vec::with_capacity(frames);
    let mut prev_noise = 0.0_f32;
    let tau = (duration_s * 0.26).max(0.006);
    for frame in 0..frames {
        let t = frame as f32 / DRUM_SAMPLE_RATE as f32;
        let noise = rng.next_f32();
        let high = noise - prev_noise;
        prev_noise = noise;
        let metal = (TAU * 6_130.0 * t).sin()
            * 0.28
            + (TAU * 8_170.0 * t).sin() * 0.20
            + (TAU * 10_400.0 * t).sin() * 0.12;
        let env = (-t / tau).exp();
        out.push((high * 0.85 + metal * metallic) * env);
    }
    soft_finish(out, 1.1, 0.55)
}

fn tom_sample(base_hz: f32, duration_s: f32, seed: u64) -> Vec<f32> {
    soft_finish(kick_body(base_hz, duration_s, seed, 0.16), 1.25, 0.80)
}

fn rim_sample() -> Vec<f32> {
    let frames = frames_for(0.05);
    let mut rng = Rng::new(0x5249_4D31);
    let mut out = Vec::with_capacity(frames);
    for frame in 0..frames {
        let t = frame as f32 / DRUM_SAMPLE_RATE as f32;
        let tone = (TAU * 1_720.0 * t).sin() * (-t / 0.006).exp()
            + 0.6 * (TAU * 2_580.0 * t).sin() * (-t / 0.004).exp();
        let click = rng.next_f32() * (-t / 0.0015).exp() * 0.9;
        out.push(tone * 0.55 + click);
    }
    soft_finish(out, 1.1, 0.62)
}

fn clap_sample() -> Vec<f32> {
    let frames = frames_for(0.28);
    let mut rng = Rng::new(0x434C_4150);
    let bursts = [0.0_f32, 0.011, 0.022, 0.034];
    let mut out = Vec::with_capacity(frames);
    let mut lp_prev = 0.0_f32;
    let mut hp_prev_in = 0.0_f32;
    let mut hp_prev_out = 0.0_f32;
    for frame in 0..frames {
        let t = frame as f32 / DRUM_SAMPLE_RATE as f32;
        let noise = rng.next_f32();
        // Simple band-pass-ish noise (one-pole high-pass into one-pole low-pass).
        let hp = 0.90 * (hp_prev_out + noise - hp_prev_in);
        hp_prev_in = noise;
        hp_prev_out = hp;
        let lp = lp_prev + 0.38 * (hp - lp_prev);
        lp_prev = lp;
        let mut env = 0.0_f32;
        for &center in &bursts {
            if t >= center {
                env += (-(t - center) / 0.0045).exp();
            }
        }
        if t >= 0.034 {
            env += 0.45 * (-(t - 0.034) / 0.055).exp();
        }
        out.push(lp * env);
    }
    soft_finish(out, 1.2, 0.74)
}

fn crash_sample(duration_s: f32, seed: u64) -> Vec<f32> {
    let frames = frames_for(duration_s);
    let mut rng = Rng::new(seed);
    let partials = [3_120.0_f32, 4_180.0, 5_230.0, 6_470.0, 7_710.0, 9_130.0];
    let weights = [0.85_f32, 0.7, 0.6, 0.5, 0.4, 0.3];
    let mut out = Vec::with_capacity(frames);
    let mut prev_noise = 0.0_f32;
    for frame in 0..frames {
        let t = frame as f32 / DRUM_SAMPLE_RATE as f32;
        let mut metal = 0.0_f32;
        for (frequency, weight) in partials.iter().zip(weights) {
            metal += weight * (TAU * frequency * t + 0.15 * frequency).sin();
        }
        let noise = rng.next_f32();
        let high = noise - prev_noise;
        prev_noise = noise;
        let shimmer = 0.75 + 0.25 * (TAU * 7.0 * t).sin();
        let env = (-t / (duration_s * 0.30)).exp();
        out.push((metal * 0.22 + high * 0.55 * shimmer) * env);
    }
    soft_finish(out, 1.15, 0.55)
}

fn ride_sample(duration_s: f32, seed: u64) -> Vec<f32> {
    let frames = frames_for(duration_s);
    let mut rng = Rng::new(seed);
    let partials = [2_840.0_f32, 3_610.0, 4_680.0, 6_150.0, 7_940.0];
    let weights = [0.9_f32, 0.65, 0.5, 0.35, 0.25];
    let mut out = Vec::with_capacity(frames);
    let mut prev_noise = 0.0_f32;
    for frame in 0..frames {
        let t = frame as f32 / DRUM_SAMPLE_RATE as f32;
        let mut metal = 0.0_f32;
        for (frequency, weight) in partials.iter().zip(weights) {
            metal += weight * (TAU * frequency * t).sin() * (-t / (duration_s * 0.55)).exp();
        }
        let bell = (TAU * 4_360.0 * t).sin() * (-t / 0.045).exp() * 0.45;
        let noise = rng.next_f32();
        let high = noise - prev_noise;
        prev_noise = noise;
        let env = (-t / (duration_s * 0.32)).exp();
        out.push((metal * 0.26 + bell + high * 0.16) * (0.35 + 0.65 * env.min(1.0)));
    }
    soft_finish(out, 1.1, 0.50)
}

fn tambourine_sample() -> Vec<f32> {
    let frames = frames_for(0.20);
    let mut rng = Rng::new(0x5441_4D42);
    let mut out = Vec::with_capacity(frames);
    let mut prev = 0.0_f32;
    for frame in 0..frames {
        let t = frame as f32 / DRUM_SAMPLE_RATE as f32;
        let noise = rng.next_f32();
        let high = noise - prev;
        prev = noise;
        let jingle = (TAU * 5_900.0 * t).sin().abs() * 0.35 + 0.65;
        let env = (-t / 0.032).exp() + 0.35 * (-t / 0.09).exp();
        out.push(high * jingle * env);
    }
    soft_finish(out, 1.1, 0.55)
}

fn cowbell_sample() -> Vec<f32> {
    let frames = frames_for(0.30);
    let mut out = Vec::with_capacity(frames);
    for frame in 0..frames {
        let t = frame as f32 / DRUM_SAMPLE_RATE as f32;
        let env = (-t / 0.070).exp();
        let tone = (TAU * 562.0 * t).sin() + 0.8 * (TAU * 845.0 * t).sin()
            + 0.25 * (TAU * 1_686.0 * t).sin();
        out.push(tone * env);
    }
    soft_finish(out, 1.2, 0.62)
}

fn make_sample(buffer: AudioBuffer, adsr: Adsr, gain: f32, pan: f32, reverb_send: f32) -> SampleInstrument {
    let mut instrument = SampleInstrument::new(buffer, 60).expect("generated drum buffer is valid");
    instrument.adsr = adsr;
    instrument.gain = gain;
    instrument.pan = pan;
    instrument.reverb_send = reverb_send;
    instrument.filter = FilterSettings::default();
    instrument.envelope_curve = EnvelopeCurve::Linear;
    instrument.velocity_curve = VelocityCurve::Linear;
    instrument
}

/// One mapped drum pad.
#[derive(Clone, Debug, PartialEq)]
pub struct DrumPad {
    /// GM percussion note that triggers this pad (`0..=127`).
    pub note: u8,
    /// Human-readable pad name.
    pub name: String,
    /// Underlying sample instrument (mono, sample rate [`DRUM_SAMPLE_RATE`]).
    pub instrument: SampleInstrument,
}

impl DrumPad {
    /// Creates a named pad; the note is validated later by [`DrumKit::insert`].
    pub fn new(note: u8, name: impl Into<String>, instrument: SampleInstrument) -> Self {
        Self {
            note,
            name: name.into(),
            instrument,
        }
    }
}

/// Sparse map of percussion note → drum pad.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DrumKit {
    pads: std::collections::BTreeMap<u8, DrumPad>,
}

impl DrumKit {
    /// Creates an empty kit (all channel-10 notes fall back to the legacy
    /// percussion preset).
    pub fn new() -> Self {
        Self::default()
    }

    /// Number of mapped pads.
    pub fn len(&self) -> usize {
        self.pads.len()
    }

    /// True when no pads are mapped.
    pub fn is_empty(&self) -> bool {
        self.pads.is_empty()
    }

    /// Looks up a pad by its GM note.
    pub fn pad(&self, note: u8) -> Option<&DrumPad> {
        self.pads.get(&note)
    }

    /// Looks up the instrument for a GM note.
    pub fn get(&self, note: u8) -> Option<&SampleInstrument> {
        self.pads.get(&note).map(|pad| &pad.instrument)
    }

    /// Iterates over pads in ascending note order.
    pub fn iter(&self) -> impl Iterator<Item = &DrumPad> {
        self.pads.values()
    }

    /// Inserts or replaces a pad.
    pub fn insert(&mut self, pad: DrumPad) -> Result<()> {
        if pad.note > 127 {
            return Err(AudioError::InvalidArgument(format!(
                "drum note {} is outside 0..=127",
                pad.note
            )));
        }
        if pad.name.trim().is_empty() {
            return Err(AudioError::InvalidArgument(
                "drum pad name must not be empty".into(),
            ));
        }
        pad.instrument.validate()?;
        self.pads.insert(pad.note, pad);
        Ok(())
    }

    /// Builder variant of [`DrumKit::insert`].
    pub fn with_pad(mut self, pad: DrumPad) -> Result<Self> {
        self.insert(pad)?;
        Ok(self)
    }

    /// Removes a pad, returning it when present.
    pub fn remove(&mut self, note: u8) -> Option<DrumPad> {
        self.pads.remove(&note)
    }

    /// Shared default GM-style kit, generated once per process.
    pub fn shared_default() -> Arc<Self> {
        static DEFAULT: OnceLock<Arc<DrumKit>> = OnceLock::new();
        Arc::clone(DEFAULT.get_or_init(|| Arc::new(Self::gm_default().expect("default drum kit is valid"))))
    }

    /// Generates the original 18-pad GM-style kit. Every waveform is synthesized
    /// in code; no external samples are used.
    pub fn gm_default() -> Result<Self> {
        let mono = |samples: Vec<f32>| -> Result<AudioBuffer> {
            AudioBuffer::mono(DRUM_SAMPLE_RATE, samples)
        };
        // Short attack + full sustain: pads ignore Note Off and end with the
        // sample's own decay / 3 ms end fade.
        let adsr = Adsr::new(0.0005, 0.0, 1.0, 0.02)?;
        let mut kit = Self::new();
        let mut add = |note: u8, name: &str, samples: Vec<f32>, gain: f32, pan: f32, send: f32| -> Result<()> {
            let instrument = make_sample(mono(samples)?, adsr, gain, pan, send);
            kit.insert(DrumPad::new(note, name, instrument))
        };
        add(35, "Acoustic Bass Drum", kick_sample(43.0, 0.50, 0x4B49_434B), 0.92, 0.0, 0.04)?;
        add(36, "Bass Drum 1", kick_sample(50.0, 0.40, 0x4B49_4341), 0.96, 0.0, 0.03)?;
        add(37, "Side Stick", rim_sample(), 0.78, -0.12, 0.10)?;
        add(38, "Acoustic Snare", snare_sample(185.0, 0.24, 0x534E_4152), 0.88, 0.0, 0.10)?;
        add(39, "Hand Clap", clap_sample(), 0.82, 0.06, 0.12)?;
        add(40, "Electric Snare", snare_sample(215.0, 0.18, 0x534E_4145), 0.86, 0.04, 0.08)?;
        add(41, "Low Floor Tom", tom_sample(78.0, 0.42, 0x544F_4D31), 0.82, -0.30, 0.07)?;
        add(42, "Closed Hi-Hat", hat_sample(0.065, 0x4841_5431, 1.0), 0.68, 0.16, 0.02)?;
        add(44, "Pedal Hi-Hat", hat_sample(0.095, 0x4841_5432, 0.8), 0.62, 0.16, 0.02)?;
        add(45, "Low Tom", tom_sample(104.0, 0.38, 0x544F_4D32), 0.82, -0.18, 0.07)?;
        add(46, "Open Hi-Hat", hat_sample(0.32, 0x4841_5433, 1.0), 0.66, 0.16, 0.06)?;
        add(47, "Low-Mid Tom", tom_sample(126.0, 0.34, 0x544F_4D33), 0.82, -0.06, 0.07)?;
        add(48, "Hi-Mid Tom", tom_sample(150.0, 0.30, 0x544F_4D34), 0.82, 0.08, 0.07)?;
        add(49, "Crash Cymbal 1", crash_sample(0.85, 0x4352_4153), 0.70, -0.22, 0.10)?;
        add(50, "High Tom", tom_sample(180.0, 0.26, 0x544F_4D35), 0.82, 0.22, 0.07)?;
        add(51, "Ride Cymbal 1", ride_sample(0.75, 0x5249_4445), 0.68, 0.24, 0.08)?;
        add(54, "Tambourine", tambourine_sample(), 0.62, 0.28, 0.06)?;
        add(56, "Cowbell", cowbell_sample(), 0.66, -0.16, 0.05)?;
        Ok(kit)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::quality::{detect_clicks, true_peak_4x};

    #[test]
    fn default_kit_has_required_pads_and_valid_instruments() {
        let kit = DrumKit::gm_default().unwrap();
        assert!(kit.len() >= 16, "kit has {} pads", kit.len());
        for (note, name) in [
            (35, "kick"),
            (36, "kick"),
            (38, "snare"),
            (40, "snare"),
            (39, "clap"),
            (37, "stick"),
            (42, "hat"),
            (46, "open hat"),
            (41, "tom"),
            (50, "tom"),
            (49, "crash"),
            (51, "ride"),
            (54, "tambourine"),
            (56, "cowbell"),
        ] {
            let pad = kit.pad(note).unwrap_or_else(|| panic!("missing {name} pad {note}"));
            pad.instrument.validate().unwrap();
            assert!(!pad.name.is_empty());
            assert!(pad.instrument.sample.frames() > 500);
            assert!(pad.instrument.loop_start.is_none());
        }
        assert!(kit.pad(60).is_none());
        // All pads are deterministic.
        let again = DrumKit::gm_default().unwrap();
        assert_eq!(kit, again);
    }

    #[test]
    fn drum_samples_are_finite_normalized_and_click_free() {
        let kit = DrumKit::gm_default().unwrap();
        for pad in kit.iter() {
            let sample = &pad.instrument.sample;
            let peak = sample.peak();
            assert!(peak > 0.3 && peak <= 0.95, "{} peak {peak}", pad.name);
            assert!(sample.samples().iter().all(|v| v.is_finite()));
            assert!(sample.samples().iter().all(|v| v.abs() <= 1.0));
            let report = detect_clicks(sample);
            // Start transient is a single click by design; nothing later.
            assert!(
                report.click_count <= 1,
                "{} has {} isolated steps (max at frame {})",
                pad.name,
                report.click_count,
                report.max_step_frame
            );
            // High-frequency noise bursts can reconstruct above the sample
            // peak; the 4x estimate stays well below 1.3 for every pad.
            let tp = true_peak_4x(sample);
            assert!(tp <= 1.3, "{} true peak {tp}", pad.name);
            // Last sample must be silent or tiny (end fade) and first sample
            // has no NaN/inf.
            let last = sample.samples()[sample.frames() - 1].abs();
            assert!(last < 0.2, "{} ends at {last}", pad.name);
        }
    }

    #[test]
    fn insert_validates_note_and_name() {
        let instrument = SampleInstrument::new(
            AudioBuffer::mono(DRUM_SAMPLE_RATE, vec![0.1; 100]).unwrap(),
            60,
        )
        .unwrap();
        let mut kit = DrumKit::new();
        assert!(kit.insert(DrumPad::new(128, "bad", instrument.clone())).is_err());
        assert!(kit.insert(DrumPad::new(36, "  ", instrument.clone())).is_err());
        kit.insert(DrumPad::new(36, "Custom", instrument)).unwrap();
        assert_eq!(kit.len(), 1);
        assert_eq!(kit.pad(36).unwrap().name, "Custom");
        assert!(kit.remove(36).is_some());
        assert!(kit.is_empty());
    }
}
