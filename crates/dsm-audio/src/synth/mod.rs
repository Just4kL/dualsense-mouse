//! Synth presets, filters, LFO settings, reverb, drum kit, sample layers and
//! the instrument bank.

pub mod drum_kit;
pub(crate) mod envelope;
pub mod filter;
pub(crate) mod oscillator;
pub mod preset;
pub mod reverb;
pub mod sample_bank;

pub use drum_kit::{DrumKit, DrumPad, DRUM_SAMPLE_RATE};
pub use filter::{FilterMode, FilterSettings};
pub use preset::{
    factory_preset_info, Adsr, DynamicCurve, EnvelopeCurve, InstrumentBank, LfoSettings,
    LfoWaveform, PresetInfo, SynthPreset, VelocityCurve, Waveform, PRESET_FAMILY_COUNT,
    PRESET_VARIANTS_PER_FAMILY, UNIQUE_PRESET_COUNT,
};
pub use reverb::ReverbOptions;
pub use sample_bank::{SampleBank, SampleInstrument, MAX_SAMPLE_MANIFEST_BYTES};
