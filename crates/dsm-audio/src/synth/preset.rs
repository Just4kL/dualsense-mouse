//! Built-in synth presets, the 64-timbre factory library, the channel-10
//! drum kit hookup and the instrument bank used by the MIDI renderer (alpha.2).
//!
//! The factory library has **64 unique timbres** organised as 16 GM-inspired
//! families with 4 variants each. Two consecutive programs share one variant,
//! so all 128 program slots are populated while the honest unique count is 64
//! (`UNIQUE_PRESET_COUNT`). Names and family metadata are exposed through
//! [`PresetInfo`] / [`InstrumentBank::preset_info`].

use std::sync::Arc;

use crate::error::{AudioError, Result};
use crate::synth::drum_kit::{DrumKit, DrumPad};
use crate::synth::filter::{FilterMode, FilterSettings};
use crate::synth::sample_bank::{SampleBank, SampleInstrument};

/// Waveform of a built-in synth voice. Square, saw and triangle are rendered
/// band-limited (wavetable mipmaps) by the MIDI renderer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Waveform {
    /// Pure sine.
    Sine,
    /// 50% duty square.
    Square,
    /// Triangle starting at zero and rising.
    Triangle,
    /// Rising sawtooth.
    Saw,
    /// Deterministic white noise (used for percussion and effects).
    Noise,
}

impl Waveform {
    /// Human-readable waveform name.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Sine => "sine",
            Self::Square => "square",
            Self::Triangle => "triangle",
            Self::Saw => "saw",
            Self::Noise => "noise",
        }
    }
}

/// ADSR envelope shape.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum EnvelopeCurve {
    /// Linear ramps (v0.1.1 behavior; remains the default for custom presets).
    Linear,
    /// Exponential ease-out attack / ease-in decay and release.
    Exponential,
}

/// Velocity-to-gain response for one preset or sample instrument.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum VelocityCurve {
    /// `velocity / 127` (linear; default for custom presets).
    Linear,
    /// `(velocity / 127)^1.5` — quieter at soft/medium velocities.
    Soft,
    /// `(velocity / 127)^0.65` — louder at soft/medium velocities.
    Hard,
    /// Full level for every non-zero velocity.
    Fixed,
}

impl VelocityCurve {
    /// Applies the curve to a MIDI velocity (`0..=127`).
    pub fn gain(self, velocity: u8) -> f32 {
        if velocity == 0 {
            return 0.0;
        }
        let x = (velocity.min(127) as f32 / 127.0).clamp(0.0, 1.0);
        match self {
            Self::Linear => x,
            Self::Soft => x.powf(1.5),
            Self::Hard => x.powf(0.65),
            Self::Fixed => 1.0,
        }
    }

    /// Human-readable curve name.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Linear => "linear",
            Self::Soft => "soft",
            Self::Hard => "hard",
            Self::Fixed => "fixed",
        }
    }
}

/// Response curve for MIDI CC7 (volume) and CC11 (expression).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DynamicCurve {
    /// `x` (v0.1.1 behavior; default for compatibility).
    Linear,
    /// `x^1.5` — softer at mid controller values.
    Soft,
    /// `x^2` — much quieter at half controller travel.
    Square,
    /// `sqrt(x)` — louder at low controller values.
    SquareRoot,
    /// `x^3`.
    Cubic,
}

impl DynamicCurve {
    /// Applies the curve to a normalized controller value `0.0..=1.0`.
    pub fn apply(self, value: f32) -> f32 {
        let x = value.clamp(0.0, 1.0);
        match self {
            Self::Linear => x,
            Self::Soft => x.powf(1.5),
            Self::Square => x * x,
            Self::SquareRoot => x.sqrt(),
            Self::Cubic => x * x * x,
        }
    }

    /// Human-readable curve name.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Linear => "linear",
            Self::Soft => "soft",
            Self::Square => "square",
            Self::SquareRoot => "sqrt",
            Self::Cubic => "cubic",
        }
    }
}

/// LFO shape for per-voice vibrato.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LfoWaveform {
    /// Sine vibrato.
    Sine,
    /// Triangle vibrato.
    Triangle,
}

/// Vibrato LFO settings attached to a preset.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LfoSettings {
    /// LFO waveform (default Sine).
    pub waveform: LfoWaveform,
    /// Rate in Hz (`0.1..=20.0`, default 5.2).
    pub rate_hz: f32,
    /// Pitch modulation depth in semitones (`0.0..=2.0`, default 0.0 = off).
    pub depth_semitones: f32,
    /// Fade-in delay in seconds (`0.0..=5.0`, default 0.25).
    pub delay_seconds: f32,
}

impl Default for LfoSettings {
    fn default() -> Self {
        Self {
            waveform: LfoWaveform::Sine,
            rate_hz: 5.2,
            depth_semitones: 0.0,
            delay_seconds: 0.25,
        }
    }
}

impl LfoSettings {
    /// Creates validated LFO settings.
    pub fn new(
        waveform: LfoWaveform,
        rate_hz: f32,
        depth_semitones: f32,
        delay_seconds: f32,
    ) -> Result<Self> {
        let settings = Self {
            waveform,
            rate_hz,
            depth_semitones,
            delay_seconds,
        };
        settings.validate()?;
        Ok(settings)
    }

    /// Validates rate/depth/delay ranges and finiteness.
    pub fn validate(&self) -> Result<()> {
        if !self.rate_hz.is_finite() || !(0.1..=20.0).contains(&self.rate_hz) {
            return Err(AudioError::InvalidArgument(format!(
                "LFO rate must be in 0.1..=20 Hz, got {}",
                self.rate_hz
            )));
        }
        if !self.depth_semitones.is_finite() || !(0.0..=2.0).contains(&self.depth_semitones) {
            return Err(AudioError::InvalidArgument(format!(
                "LFO depth must be in 0.0..=2.0 semitones, got {}",
                self.depth_semitones
            )));
        }
        if !self.delay_seconds.is_finite() || !(0.0..=5.0).contains(&self.delay_seconds) {
            return Err(AudioError::InvalidArgument(format!(
                "LFO delay must be in 0.0..=5.0 seconds, got {}",
                self.delay_seconds
            )));
        }
        Ok(())
    }
}

/// ADSR envelope parameters (times in seconds, sustain in `0.0..=1.0`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Adsr {
    /// Attack time in seconds (`>= 0`).
    pub attack: f32,
    /// Decay time in seconds (`>= 0`).
    pub decay: f32,
    /// Sustain level (`0.0..=1.0`).
    pub sustain: f32,
    /// Release slope expressed as seconds for a 1.0 -> 0.0 fall.
    pub release: f32,
}

impl Default for Adsr {
    fn default() -> Self {
        Self {
            attack: 0.005,
            decay: 0.12,
            sustain: 0.6,
            release: 0.25,
        }
    }
}

impl Adsr {
    /// Creates validated envelope parameters.
    pub fn new(attack: f32, decay: f32, sustain: f32, release: f32) -> Result<Self> {
        let adsr = Self {
            attack,
            decay,
            sustain,
            release,
        };
        adsr.validate()?;
        Ok(adsr)
    }

    /// Validates all envelope fields.
    pub fn validate(&self) -> Result<()> {
        for (name, value) in [
            ("attack", self.attack),
            ("decay", self.decay),
            ("release", self.release),
        ] {
            if !value.is_finite() || value < 0.0 {
                return Err(AudioError::InvalidArgument(format!(
                    "ADSR {name} must be finite and non-negative, got {value}"
                )));
            }
        }
        if !self.sustain.is_finite() || !(0.0..=1.0).contains(&self.sustain) {
            return Err(AudioError::InvalidArgument(format!(
                "ADSR sustain must be in 0.0..=1.0, got {}",
                self.sustain
            )));
        }
        Ok(())
    }
}

/// A built-in synth patch.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SynthPreset {
    /// Oscillator waveform.
    pub waveform: Waveform,
    /// Amplitude envelope.
    pub adsr: Adsr,
    /// Patch gain applied after velocity/volume/expression.
    pub gain: f32,
    /// Patch pan offset in `[-1.0, 1.0]` added to channel pan.
    pub pan: f32,
    /// Per-voice filter (`FilterMode::Off` by default).
    pub filter: FilterSettings,
    /// Envelope shape (`Linear` by default).
    pub envelope_curve: EnvelopeCurve,
    /// Vibrato LFO (`depth = 0` by default: off, mod wheel still adds vibrato).
    pub lfo: LfoSettings,
    /// Reverb send `0.0..=1.0` (used when `RenderOptions.reverb.mix > 0`).
    pub reverb_send: f32,
    /// Velocity response curve (`Linear` by default).
    pub velocity_curve: VelocityCurve,
}

impl SynthPreset {
    /// Creates a validated preset with neutral alpha.2 features (filter off,
    /// linear envelope, vibrato off, no reverb send, linear velocity) so code
    /// written against v0.1.1 renders identically.
    pub fn new(waveform: Waveform, adsr: Adsr, gain: f32, pan: f32) -> Result<Self> {
        let preset = Self {
            waveform,
            adsr,
            gain,
            pan,
            filter: FilterSettings::default(),
            envelope_curve: EnvelopeCurve::Linear,
            lfo: LfoSettings::default(),
            reverb_send: 0.0,
            velocity_curve: VelocityCurve::Linear,
        };
        preset.validate()?;
        Ok(preset)
    }

    /// Validates preset fields.
    pub fn validate(&self) -> Result<()> {
        self.adsr.validate()?;
        self.filter.validate()?;
        self.lfo.validate()?;
        if !self.gain.is_finite() || self.gain < 0.0 {
            return Err(AudioError::InvalidArgument(format!(
                "preset gain must be finite and non-negative, got {}",
                self.gain
            )));
        }
        if !self.pan.is_finite() || !(-1.0..=1.0).contains(&self.pan) {
            return Err(AudioError::InvalidArgument(format!(
                "preset pan must be in -1.0..=1.0, got {}",
                self.pan
            )));
        }
        if !self.reverb_send.is_finite() || !(0.0..=1.0).contains(&self.reverb_send) {
            return Err(AudioError::InvalidArgument(format!(
                "preset reverb_send must be in 0.0..=1.0, got {}",
                self.reverb_send
            )));
        }
        Ok(())
    }

    /// Builder setter for the per-voice filter.
    pub fn with_filter(mut self, filter: FilterSettings) -> Result<Self> {
        self.filter = filter;
        self.validate()?;
        Ok(self)
    }

    /// Builder setter for the envelope curve.
    pub fn with_envelope_curve(mut self, curve: EnvelopeCurve) -> Result<Self> {
        self.envelope_curve = curve;
        self.validate()?;
        Ok(self)
    }

    /// Builder setter for the vibrato LFO.
    pub fn with_lfo(mut self, lfo: LfoSettings) -> Result<Self> {
        self.lfo = lfo;
        self.validate()?;
        Ok(self)
    }

    /// Builder setter for the reverb send.
    pub fn with_reverb_send(mut self, send: f32) -> Result<Self> {
        self.reverb_send = send;
        self.validate()?;
        Ok(self)
    }

    /// Builder setter for the velocity curve.
    pub fn with_velocity_curve(mut self, curve: VelocityCurve) -> Result<Self> {
        self.velocity_curve = curve;
        self.validate()?;
        Ok(self)
    }

    /// Default factory preset for a GM program number (`0..=127`).
    ///
    /// Program slots map to **64 unique timbres**: 16 families × 4 variants,
    /// two consecutive programs per variant (`program / 2` is the unique
    /// preset id). This is an original, GM-family-inspired library, not a
    /// faithful General MIDI sound set.
    pub fn for_program(program: u8) -> Self {
        let p = program & 0x7F;
        let family = (p / 8) as usize;
        let variant = ((p % 8) / 2) as usize;
        let base = family_base(family);
        apply_variant(base, variant)
    }

    /// Legacy channel-10 fallback patch used for percussion notes that are not
    /// mapped by the drum kit.
    pub fn percussion() -> Self {
        let mut preset = base_spec(
            Waveform::Noise,
            (0.001, 0.14, 0.0, 0.09),
            0.65,
            FilterMode::LowPass,
            7000.0,
            0.05,
            0.2,
            EnvelopeCurve::Linear,
            5.2,
            0.0,
            0.25,
            0.10,
            VelocityCurve::Linear,
        );
        preset.pan = 0.0;
        preset
    }
}

/// Number of genuinely unique factory timbres.
pub const UNIQUE_PRESET_COUNT: usize = 64;
/// Number of GM-inspired families.
pub const PRESET_FAMILY_COUNT: usize = 16;
/// Variants per family.
pub const PRESET_VARIANTS_PER_FAMILY: usize = 4;

const FAMILY_NAMES: [&str; PRESET_FAMILY_COUNT] = [
    "Piano",
    "Chromatic Percussion",
    "Organ",
    "Guitar",
    "Bass",
    "Strings",
    "Ensemble",
    "Brass",
    "Reed",
    "Pipe",
    "Synth Lead",
    "Synth Pad",
    "Synth Effects",
    "Ethnic",
    "Percussive",
    "Sound Effects",
];

const VARIANT_NAMES: [&str; PRESET_VARIANTS_PER_FAMILY] = ["Base", "Bright", "Soft", "Edge"];

/// 16 families × 4 variant names. Variant order: base, bright, soft, edge.
const PRESET_NAMES: [[&str; PRESET_VARIANTS_PER_FAMILY]; PRESET_FAMILY_COUNT] = [
    ["Felt Piano", "Bright Upright", "Soft Grand", "Honky Tonk"],
    ["Vibraphone", "Glockenspiel", "Music Box", "Tubular Bell"],
    ["Drawbar Organ", "Reed Organ", "Chapel Organ", "Rock Organ"],
    ["Nylon Guitar", "Steel Guitar", "Jazz Guitar", "Overdrive Guitar"],
    ["Finger Bass", "Pick Bass", "Upright Bass", "Synth Bass"],
    ["Violin", "Viola", "Cello", "Pizzicato Strings"],
    ["String Ensemble", "Choir Aahs", "Slow Choir", "Orchestra Hit"],
    ["Trumpet", "Trombone", "French Horn", "Brass Section"],
    ["Soprano Sax", "Alto Sax", "Clarinet", "Bassoon"],
    ["Piccolo", "Flute", "Pan Flute", "Bottle Blow"],
    ["Square Lead", "Bright Square", "Soft Square", "Resonant Square"],
    ["Warm Pad", "Polysynth Pad", "Choir Pad", "Halo Pad"],
    ["Rain FX", "Soundtrack FX", "Crystal FX", "Sci-Fi FX"],
    ["Sitar", "Banjo", "Shamisen", "Kalimba"],
    ["Noise Hit", "Woodblock", "Taiko", "Melodic Tom"],
    ["Noise Sweep", "White Sweep", "Metal Hit", "Reverse Cymbal"],
];

/// Static factory metadata for a program slot (`0..=127`, masked to 7 bits).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PresetInfo {
    /// Program slot (`0..=127`).
    pub program: u8,
    /// Unique factory preset id (`0..=63`, equal to `program / 2`).
    pub preset_id: u8,
    /// Family id (`0..=15`, equal to `program / 8`).
    pub family_id: u8,
    /// Human-readable factory preset name.
    pub name: &'static str,
    /// Human-readable family name.
    pub family: &'static str,
    /// Variant label (`Base`, `Bright`, `Soft`, `Edge`).
    pub variant: &'static str,
}

/// Returns factory metadata for a program slot.
pub fn factory_preset_info(program: u8) -> PresetInfo {
    let p = program & 0x7F;
    let family_id = (p / 8) as usize;
    let variant = ((p % 8) / 2) as usize;
    PresetInfo {
        program: p,
        preset_id: p / 2,
        family_id: family_id as u8,
        name: PRESET_NAMES[family_id][variant],
        family: FAMILY_NAMES[family_id],
        variant: VARIANT_NAMES[variant],
    }
}

#[allow(clippy::too_many_arguments)]
fn base_spec(
    waveform: Waveform,
    adsr: (f32, f32, f32, f32),
    gain: f32,
    filter_mode: FilterMode,
    cutoff_hz: f32,
    resonance: f32,
    env_amount: f32,
    envelope_curve: EnvelopeCurve,
    lfo_rate_hz: f32,
    lfo_depth_semitones: f32,
    lfo_delay_seconds: f32,
    reverb_send: f32,
    velocity_curve: VelocityCurve,
) -> SynthPreset {
    SynthPreset {
        waveform,
        adsr: Adsr {
            attack: adsr.0,
            decay: adsr.1,
            sustain: adsr.2,
            release: adsr.3,
        },
        gain,
        pan: 0.0,
        filter: FilterSettings {
            mode: filter_mode,
            cutoff_hz,
            resonance,
            env_amount,
        },
        envelope_curve,
        lfo: LfoSettings {
            waveform: LfoWaveform::Sine,
            rate_hz: lfo_rate_hz,
            depth_semitones: lfo_depth_semitones,
            delay_seconds: lfo_delay_seconds,
        },
        reverb_send,
        velocity_curve,
    }
}

fn family_base(family: usize) -> SynthPreset {
    use EnvelopeCurve::{Exponential, Linear};
    use FilterMode::{LowPass, Off};
    use VelocityCurve::{Hard, Linear as VLinear, Soft};
    use Waveform::{Noise, Saw, Sine, Square, Triangle};
    match family {
        // Piano: Triangle is already mellow; no filter is needed on this
        // family (other families exercise the resonant LP/HP filter).
        0 => base_spec(Triangle, (0.004, 0.45, 0.25, 0.35), 0.85, Off, 4_800.0, 0.08, 0.0, Linear, 5.2, 0.0, 0.25, 0.10, Soft),
        1 => base_spec(Sine, (0.002, 0.55, 0.0, 0.50), 0.80, Off, 8_000.0, 0.0, 0.0, Linear, 4.5, 0.08, 0.20, 0.16, Soft),
        2 => base_spec(Sine, (0.010, 0.10, 0.90, 0.08), 0.70, LowPass, 6_000.0, 0.05, 0.0, Linear, 5.2, 0.03, 0.30, 0.12, VLinear),
        3 => base_spec(Triangle, (0.003, 0.35, 0.15, 0.25), 0.85, LowPass, 4_200.0, 0.12, 0.30, Linear, 5.2, 0.0, 0.25, 0.08, Hard),
        4 => base_spec(Triangle, (0.004, 0.25, 0.65, 0.12), 0.95, LowPass, 900.0, 0.18, 0.35, Linear, 5.2, 0.0, 0.25, 0.03, VLinear),
        5 => base_spec(Saw, (0.120, 0.25, 0.80, 0.30), 0.55, LowPass, 3_200.0, 0.05, 0.10, Linear, 5.4, 0.12, 0.30, 0.16, Soft),
        6 => base_spec(Saw, (0.180, 0.30, 0.85, 0.40), 0.50, LowPass, 4_000.0, 0.04, 0.0, Linear, 4.8, 0.10, 0.35, 0.24, Soft),
        7 => base_spec(Saw, (0.060, 0.20, 0.82, 0.20), 0.62, LowPass, 2_600.0, 0.08, 0.45, Linear, 5.6, 0.06, 0.35, 0.12, Hard),
        8 => base_spec(Square, (0.030, 0.15, 0.85, 0.18), 0.48, LowPass, 3_000.0, 0.10, 0.20, Linear, 5.2, 0.08, 0.30, 0.10, VLinear),
        9 => base_spec(Sine, (0.050, 0.10, 0.90, 0.20), 0.65, Off, 7_000.0, 0.0, 0.0, Linear, 5.0, 0.10, 0.25, 0.18, Soft),
        10 => base_spec(Square, (0.010, 0.15, 0.80, 0.16), 0.50, LowPass, 5_200.0, 0.20, 0.20, Linear, 6.0, 0.10, 0.20, 0.08, Hard),
        11 => base_spec(Saw, (0.350, 0.40, 0.80, 0.55), 0.42, LowPass, 2_200.0, 0.08, 0.08, Linear, 4.6, 0.07, 0.40, 0.25, Soft),
        12 => base_spec(Triangle, (0.200, 0.50, 0.70, 0.50), 0.50, LowPass, 3_500.0, 0.30, 0.30, Exponential, 3.6, 0.18, 0.20, 0.28, VLinear),
        13 => base_spec(Saw, (0.004, 0.30, 0.20, 0.25), 0.75, LowPass, 4_500.0, 0.15, 0.30, Linear, 5.8, 0.12, 0.15, 0.14, Hard),
        14 => base_spec(Noise, (0.001, 0.18, 0.0, 0.10), 0.65, LowPass, 6_000.0, 0.10, 0.30, Linear, 5.2, 0.0, 0.25, 0.12, VLinear),
        _ => base_spec(Noise, (0.200, 0.50, 0.40, 0.40), 0.45, LowPass, 5_000.0, 0.25, 0.50, Exponential, 2.5, 0.05, 0.20, 0.30, Soft),
    }
}

fn apply_variant(base: SynthPreset, variant: usize) -> SynthPreset {
    if variant == 0 {
        return base;
    }
    // (attack, decay, sustain_delta, release, gain, cutoff, resonance_delta,
    //  env_delta, lfo_scale, reverb_delta, curve, velocity)
    let (attack_mul, decay_mul, sustain_delta, release_mul, gain_mul, cutoff_mul, res_delta,
        env_delta, lfo_mul, reverb_delta, curve, velocity) = match variant {
        1 => (
            0.55_f32, 0.80_f32, 0.0_f32, 0.85_f32, 0.92_f32, 1.90_f32, 0.05_f32, 0.10_f32,
            0.50_f32, -0.03_f32, EnvelopeCurve::Linear, VelocityCurve::Hard,
        ),
        2 => (
            1.50, 1.25, 0.05, 1.30, 0.82, 0.62, -0.05, -0.10, 1.20, 0.06,
            EnvelopeCurve::Exponential, VelocityCurve::Soft,
        ),
        _ => (
            0.80, 0.90, 0.0, 1.00, 0.88, 1.20, 0.25, 0.25, 1.60, 0.02,
            base.envelope_curve, VelocityCurve::Hard,
        ),
    };
    SynthPreset {
        waveform: base.waveform,
        adsr: Adsr {
            attack: base.adsr.attack * attack_mul,
            decay: base.adsr.decay * decay_mul,
            sustain: (base.adsr.sustain + sustain_delta).clamp(0.0, 1.0),
            release: base.adsr.release * release_mul,
        },
        gain: base.gain * gain_mul,
        pan: base.pan,
        filter: FilterSettings {
            mode: base.filter.mode,
            cutoff_hz: (base.filter.cutoff_hz * cutoff_mul).clamp(20.0, 20_000.0),
            resonance: (base.filter.resonance + res_delta).clamp(0.0, 0.90),
            env_amount: (base.filter.env_amount + env_delta).clamp(0.0, 1.0),
        },
        envelope_curve: curve,
        lfo: LfoSettings {
            depth_semitones: (base.lfo.depth_semitones * lfo_mul).clamp(0.0, 2.0),
            ..base.lfo
        },
        reverb_send: (base.reverb_send + reverb_delta).clamp(0.0, 1.0),
        velocity_curve: velocity,
    }
}

/// Complete instrument set for rendering MIDI: 64 factory timbres across 128
/// program slots, the channel-10 drum kit + legacy fallback, and optional
/// mono sample layers.
#[derive(Clone, Debug, PartialEq)]
pub struct InstrumentBank {
    programs: [SynthPreset; 128],
    custom_programs: [bool; 128],
    percussion: SynthPreset,
    drum_kit: Arc<DrumKit>,
    samples: SampleBank,
}

impl Default for InstrumentBank {
    fn default() -> Self {
        Self {
            programs: std::array::from_fn(|index| SynthPreset::for_program(index as u8)),
            custom_programs: [false; 128],
            percussion: SynthPreset::percussion(),
            drum_kit: DrumKit::shared_default(),
            samples: SampleBank::default(),
        }
    }
}

impl InstrumentBank {
    /// Creates the default bank (64 factory timbres in 128 slots, original
    /// 18-pad GM-style drum kit, no sample overrides).
    pub fn new() -> Self {
        Self::default()
    }

    /// Number of unique factory timbres (16 families × 4 variants = 64).
    pub fn unique_preset_count(&self) -> usize {
        UNIQUE_PRESET_COUNT
    }

    /// Metadata for a program slot. Programs replaced through
    /// [`InstrumentBank::set_program`] report the name `"Custom"`.
    pub fn preset_info(&self, program: u8) -> PresetInfo {
        let mut info = factory_preset_info(program);
        if self.custom_programs[(program & 0x7F) as usize] {
            info.name = "Custom";
        }
        info
    }

    /// Replaces the synth preset for a program number (`0..=127`).
    pub fn set_program(&mut self, program: u8, preset: SynthPreset) -> Result<()> {
        if program > 127 {
            return Err(AudioError::InvalidArgument(format!(
                "MIDI program {program} is outside 0..=127"
            )));
        }
        preset.validate()?;
        self.programs[program as usize] = preset;
        self.custom_programs[program as usize] = true;
        Ok(())
    }

    /// Builder variant of [`Self::set_program`].
    pub fn with_program(mut self, program: u8, preset: SynthPreset) -> Result<Self> {
        self.set_program(program, preset)?;
        Ok(self)
    }

    /// Synth preset for a program number (values above 127 are masked to 7 bits).
    pub fn program(&self, program: u8) -> SynthPreset {
        self.programs[(program & 0x7F) as usize]
    }

    /// Replaces the legacy channel-10 fallback percussion preset (used only
    /// for notes not mapped by the drum kit).
    pub fn set_percussion(&mut self, preset: SynthPreset) -> Result<()> {
        preset.validate()?;
        self.percussion = preset;
        Ok(())
    }

    /// Legacy channel-10 fallback percussion preset.
    pub fn percussion(&self) -> SynthPreset {
        self.percussion
    }

    /// Channel-10 drum kit (18 GM-style pads by default).
    pub fn drum_kit(&self) -> &DrumKit {
        &self.drum_kit
    }

    /// Mutable access to the drum kit (copy-on-write; the default kit is
    /// shared until modified).
    pub fn drum_kit_mut(&mut self) -> &mut DrumKit {
        Arc::make_mut(&mut self.drum_kit)
    }

    /// Replaces the channel-10 drum kit.
    pub fn set_drum_kit(&mut self, kit: DrumKit) {
        self.drum_kit = Arc::new(kit);
    }

    /// Builder variant of [`Self::set_drum_kit`].
    pub fn with_drum_kit(mut self, kit: DrumKit) -> Self {
        self.set_drum_kit(kit);
        self
    }

    /// Convenience: maps a custom pad into the channel-10 drum kit.
    pub fn set_drum_pad(&mut self, pad: DrumPad) -> Result<()> {
        self.drum_kit_mut().insert(pad)
    }

    /// Replaces the sample override for a program with one full-range layer.
    pub fn set_sample(&mut self, program: u8, instrument: SampleInstrument) -> Result<()> {
        if program > 127 {
            return Err(AudioError::InvalidArgument(format!(
                "MIDI program {program} is outside 0..=127"
            )));
        }
        self.samples.insert(program, instrument)
    }

    /// Appends a key/velocity layer to a program's sample override.
    pub fn add_sample_layer(&mut self, program: u8, instrument: SampleInstrument) -> Result<()> {
        if program > 127 {
            return Err(AudioError::InvalidArgument(format!(
                "MIDI program {program} is outside 0..=127"
            )));
        }
        self.samples.insert_layer(program, instrument)
    }

    /// Builder variant of [`Self::set_sample`].
    pub fn with_sample(mut self, program: u8, instrument: SampleInstrument) -> Result<Self> {
        self.set_sample(program, instrument)?;
        Ok(self)
    }

    /// Loads a sample bank manifest and replaces the current sample overrides.
    pub fn load_sample_manifest(&mut self, path: impl AsRef<std::path::Path>) -> Result<()> {
        self.samples = SampleBank::load_manifest(path)?;
        Ok(())
    }

    /// Sample overrides (empty by default).
    pub fn samples(&self) -> &SampleBank {
        &self.samples
    }

    /// Mutable access to the sample overrides.
    pub fn samples_mut(&mut self) -> &mut SampleBank {
        &mut self.samples
    }

    /// Replaces all sample overrides.
    pub fn set_sample_bank(&mut self, samples: SampleBank) {
        self.samples = samples;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_128_programs_are_valid_and_deterministic() {
        let bank = InstrumentBank::default();
        for program in 0..=127_u8 {
            let preset = bank.program(program);
            preset.validate().unwrap();
            assert!(preset.gain > 0.0);
            assert_eq!(preset, SynthPreset::for_program(program));
        }
        assert_eq!(bank.program(0), bank.program(128)); // masked to 7 bits
        assert_eq!(bank.program(0).waveform, Waveform::Triangle);
        assert_eq!(bank.program(33).waveform, Waveform::Triangle);
        assert_eq!(bank.program(81).waveform, Waveform::Square);
        assert_eq!(bank.program(112).waveform, Waveform::Noise);
        bank.percussion().validate().unwrap();
    }

    #[test]
    fn factory_library_has_64_unique_named_timbres() {
        let bank = InstrumentBank::default();
        assert_eq!(bank.unique_preset_count(), UNIQUE_PRESET_COUNT);
        let mut names = std::collections::BTreeSet::new();
        let mut unique_presets: Vec<SynthPreset> = Vec::new();
        let mut families = std::collections::BTreeSet::new();
        for program in 0..=127_u8 {
            let info = bank.preset_info(program);
            assert_eq!(info.program, program);
            assert_eq!(info.preset_id, program / 2);
            assert_eq!(info.family_id, program / 8);
            assert!(!info.name.is_empty() && !info.family.is_empty());
            names.insert(info.name);
            families.insert(info.family);
            let preset = bank.program(program);
            if !unique_presets.contains(&preset) {
                unique_presets.push(preset);
            }
            // Two slots per variant share parameters and name.
            if program % 2 == 0 {
                assert_eq!(bank.program(program), bank.program(program + 1));
                assert_eq!(info.name, bank.preset_info(program + 1).name);
            }
        }
        assert_eq!(names.len(), UNIQUE_PRESET_COUNT, "preset names must be unique");
        assert_eq!(unique_presets.len(), UNIQUE_PRESET_COUNT, "preset parameters must be unique");
        assert_eq!(families.len(), PRESET_FAMILY_COUNT);
        assert_eq!(bank.preset_info(0).name, "Felt Piano");
        assert_eq!(bank.preset_info(0).family, "Piano");
        assert_eq!(bank.preset_info(127).family, "Sound Effects");
        // Every factory preset uses at least one alpha.2 sound-design feature.
        let designed = (0..=127_u8)
            .filter(|&p| {
                let preset = bank.program(p);
                preset.filter.mode != FilterMode::Off
                    || preset.envelope_curve == EnvelopeCurve::Exponential
                    || preset.lfo.depth_semitones > 0.0
                    || preset.reverb_send > 0.0
                    || preset.velocity_curve != VelocityCurve::Linear
            })
            .count();
        assert!(designed >= 100, "only {designed} programs use alpha.2 features");
    }

    #[test]
    fn custom_program_and_validation() {
        let mut bank = InstrumentBank::new();
        let custom = SynthPreset::new(
            Waveform::Square,
            Adsr::new(0.01, 0.2, 0.5, 0.3).unwrap(),
            0.7,
            -0.25,
        )
        .unwrap();
        bank.set_program(5, custom).unwrap();
        assert_eq!(bank.program(5), custom);
        assert_eq!(bank.preset_info(5).name, "Custom");
        assert_eq!(bank.preset_info(5).preset_id, 2);
        assert_eq!(bank.preset_info(6).name, "Honky Tonk");
        assert!(matches!(
            bank.set_program(128, custom),
            Err(AudioError::InvalidArgument(_))
        ));

        let bad = SynthPreset {
            gain: f32::NAN,
            ..custom
        };
        assert!(matches!(
            bank.set_program(0, bad),
            Err(AudioError::InvalidArgument(_))
        ));
        let bad_pan = SynthPreset { pan: 1.5, ..custom };
        assert!(matches!(
            bank.set_percussion(bad_pan),
            Err(AudioError::InvalidArgument(_))
        ));
    }

    #[test]
    fn custom_program_info_is_per_slot() {
        let mut bank = InstrumentBank::new();
        let custom = SynthPreset::new(
            Waveform::Sine,
            Adsr::default(),
            0.5,
            0.0,
        )
        .unwrap();
        bank.set_program(5, custom).unwrap();
        assert_eq!(bank.preset_info(5).name, "Custom");
        assert_eq!(bank.preset_info(6).name, "Honky Tonk");
        assert_eq!(bank.preset_info(5).preset_id, 2);
    }

    #[test]
    fn new_sound_design_fields_validate_and_builders_work() {
        let base = SynthPreset::new(
            Waveform::Saw,
            Adsr::new(0.01, 0.2, 0.6, 0.3).unwrap(),
            0.6,
            0.0,
        )
        .unwrap();
        let designed = base
            .with_filter(FilterSettings::new(FilterMode::LowPass, 1_500.0, 0.4, 0.5).unwrap())
            .unwrap()
            .with_envelope_curve(EnvelopeCurve::Exponential)
            .unwrap()
            .with_lfo(LfoSettings::new(LfoWaveform::Triangle, 5.5, 0.25, 0.3).unwrap())
            .unwrap()
            .with_reverb_send(0.2)
            .unwrap()
            .with_velocity_curve(VelocityCurve::Hard)
            .unwrap();
        designed.validate().unwrap();
        assert_eq!(designed.filter.mode, FilterMode::LowPass);
        assert_eq!(designed.envelope_curve, EnvelopeCurve::Exponential);
        assert_eq!(designed.lfo.depth_semitones, 0.25);
        assert_eq!(designed.reverb_send, 0.2);
        assert_eq!(designed.velocity_curve, VelocityCurve::Hard);

        let bads = [
            base.with_filter(FilterSettings { cutoff_hz: 5.0, ..base.filter }),
            base.with_lfo(LfoSettings { rate_hz: 50.0, ..base.lfo }),
            base.with_lfo(LfoSettings { depth_semitones: 3.0, ..base.lfo }),
            base.with_lfo(LfoSettings { delay_seconds: -0.1, ..base.lfo }),
            base.with_reverb_send(1.5),
            base.with_reverb_send(f32::NAN),
        ];
        for result in bads {
            assert!(matches!(result, Err(AudioError::InvalidArgument(_))));
        }
    }

    #[test]
    fn velocity_and_dynamic_curves_are_monotonic_and_ordered() {
        assert_eq!(VelocityCurve::Linear.gain(0), 0.0);
        assert!((VelocityCurve::Linear.gain(127) - 1.0).abs() < 1e-6);
        assert_eq!(VelocityCurve::Fixed.gain(1), 1.0);
        assert_eq!(VelocityCurve::Fixed.gain(0), 0.0);
        let mid = 64_u8;
        let soft = VelocityCurve::Soft.gain(mid);
        let linear = VelocityCurve::Linear.gain(mid);
        let hard = VelocityCurve::Hard.gain(mid);
        assert!(soft < linear && linear < hard, "{soft} / {linear} / {hard}");
        for curve in [VelocityCurve::Linear, VelocityCurve::Soft, VelocityCurve::Hard] {
            let mut previous = 0.0;
            for velocity in 0..=127 {
                let value = curve.gain(velocity);
                assert!(value >= previous - 1e-6, "{curve:?} not monotonic at {velocity}");
                previous = value;
            }
        }
        for curve in [
            DynamicCurve::Linear,
            DynamicCurve::Soft,
            DynamicCurve::Square,
            DynamicCurve::SquareRoot,
            DynamicCurve::Cubic,
        ] {
            assert_eq!(curve.apply(0.0), 0.0);
            assert!((curve.apply(1.0) - 1.0).abs() < 1e-6);
            assert!(curve.apply(-1.0) == 0.0 && (curve.apply(2.0) - 1.0).abs() < 1e-6);
            let mut previous = -1.0;
            for step in 0..=20 {
                let x = step as f32 / 20.0;
                let y = curve.apply(x);
                assert!(y >= previous - 1e-6);
                previous = y;
            }
        }
        assert!(DynamicCurve::Square.apply(0.5) < DynamicCurve::Linear.apply(0.5));
        assert!(DynamicCurve::SquareRoot.apply(0.5) > DynamicCurve::Linear.apply(0.5));
    }

    #[test]
    fn adsr_validation() {
        assert!(Adsr::new(0.0, 0.0, 0.0, 0.0).is_ok());
        assert!(Adsr::new(0.0, 0.0, 1.0, 0.0).is_ok());
        for bad in [
            Adsr::new(-0.1, 0.0, 0.5, 0.1),
            Adsr::new(0.0, f32::NAN, 0.5, 0.1),
            Adsr::new(0.0, 0.0, 1.1, 0.1),
            Adsr::new(0.0, 0.0, 0.5, f32::INFINITY),
        ] {
            assert!(matches!(bad, Err(AudioError::InvalidArgument(_))));
        }
    }

    #[test]
    fn default_bank_has_drums_and_custom_kit_support() {
        let bank = InstrumentBank::default();
        assert!(bank.drum_kit().len() >= 16);
        assert_eq!(bank.drum_kit().pad(36).unwrap().name, "Bass Drum 1");
        assert!(bank.drum_kit().pad(60).is_none());
        let share = InstrumentBank::default();
        assert!(Arc::ptr_eq(&bank.drum_kit, &share.drum_kit));
        let mut custom = DrumKit::new();
        custom
            .insert(DrumPad::new(
                60,
                "Custom Hit",
                SampleInstrument::new(
                    crate::buffer::AudioBuffer::mono(44_100, vec![0.2; 100]).unwrap(),
                    60,
                )
                .unwrap(),
            ))
            .unwrap();
        let mut bank = bank.with_drum_kit(custom);
        assert_eq!(bank.drum_kit().len(), 1);
        assert_eq!(bank.drum_kit().get(60).unwrap().sample.frames(), 100);
        bank.set_drum_pad(DrumPad::new(
            61,
            "Second",
            SampleInstrument::new(
                crate::buffer::AudioBuffer::mono(44_100, vec![0.1; 50]).unwrap(),
                61,
            )
            .unwrap(),
        ))
        .unwrap();
        assert_eq!(bank.drum_kit().len(), 2);
    }
}
