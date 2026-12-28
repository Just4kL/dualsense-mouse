//! Mono sample instruments and a simple text-manifest sample bank.
//!
//! Manifest format (UTF-8 text, one or more instrument blocks separated by a
//! blank line; `#` starts a comment):
//!
//! ```text
//! program = 0              # MIDI program 0..=127 (required)
//! sample = piano_c4.wav    # plain file name in the manifest folder (required)
//! root = 60                # MIDI key at which the sample plays at its own rate (required)
//! loop_start = 1234        # optional, in sample frames
//! loop_end = 5678          # optional, both loop keys must be present
//! attack = 0.005           # optional ADSR overrides, seconds
//! decay = 0.120
//! sustain = 0.60
//! release = 0.250
//! gain = 0.90              # optional, default 1.0
//! pan = -0.25              # optional in -1.0..=1.0, default 0.0
//! ```
//!
//! Samples must be mono WAV files readable by [`crate::read_wav_file`]
//! (8/16/32-bit PCM or 32-bit float). Sample paths may not contain directories
//! or `..`, so a manifest cannot read outside its own folder.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Component, Path};

use crate::buffer::AudioBuffer;
use crate::error::{AudioError, Result};
use crate::synth::filter::{FilterMode, FilterSettings};
use crate::synth::preset::{Adsr, EnvelopeCurve, VelocityCurve};
use crate::wav::read_wav_file;

/// Largest manifest accepted by [`SampleBank::load_manifest`] (1 MiB).
pub const MAX_SAMPLE_MANIFEST_BYTES: u64 = 1024 * 1024;

/// A single mono sample mapped to a MIDI program, with optional key/velocity
/// zone, loop crossfade, filter and envelope curve (alpha.2, SD-05).
///
/// The bank stays explicitly **mono**: stereo samples are rejected. Multiple
/// `SampleInstrument`s for one program form velocity/key layers; the first
/// matching layer (in insertion order) wins.
#[derive(Clone, Debug, PartialEq)]
pub struct SampleInstrument {
    /// Mono sample buffer; its own sample rate is honoured during playback.
    pub sample: AudioBuffer,
    /// MIDI key at which the sample plays at its native rate (`0..=127`).
    pub root_key: u8,
    /// Inclusive lowest key that selects this layer (default 0).
    pub key_low: u8,
    /// Inclusive highest key that selects this layer (default 127).
    pub key_high: u8,
    /// Inclusive lowest MIDI velocity that selects this layer (default 1).
    pub velocity_low: u8,
    /// Inclusive highest MIDI velocity that selects this layer (default 127).
    pub velocity_high: u8,
    /// Forward loop start in sample frames (must be `Some` together with `loop_end`).
    pub loop_start: Option<usize>,
    /// Forward loop end in sample frames (exclusive, `<= sample.frames()`).
    pub loop_end: Option<usize>,
    /// Loop crossfade length in source frames (`0` = hard loop jump; must be
    /// `<= (loop_end - loop_start) / 2`).
    pub loop_crossfade: usize,
    /// Amplitude envelope.
    pub adsr: Adsr,
    /// Envelope shape (`Linear` keeps the v0.1.1 ramp).
    pub envelope_curve: EnvelopeCurve,
    /// Velocity response curve used by the renderer.
    pub velocity_curve: VelocityCurve,
    /// Per-voice filter settings (`Off` by default).
    pub filter: FilterSettings,
    /// Reverb send in `0.0..=1.0` (used when the renderer's reverb mix > 0).
    pub reverb_send: f32,
    /// Sample gain applied after velocity/volume/expression.
    pub gain: f32,
    /// Sample pan offset in `[-1.0, 1.0]` added to channel pan.
    pub pan: f32,
}

impl SampleInstrument {
    /// Creates a non-looped, full-range sample instrument with default ADSR
    /// (`gain = 1`, `pan = 0`, filter off, reverb send 0) and validates it.
    pub fn new(sample: AudioBuffer, root_key: u8) -> Result<Self> {
        let instrument = Self {
            sample,
            root_key,
            key_low: 0,
            key_high: 127,
            velocity_low: 1,
            velocity_high: 127,
            loop_start: None,
            loop_end: None,
            loop_crossfade: 0,
            adsr: Adsr::default(),
            envelope_curve: EnvelopeCurve::Linear,
            velocity_curve: VelocityCurve::Linear,
            filter: FilterSettings::default(),
            reverb_send: 0.0,
            gain: 1.0,
            pan: 0.0,
        };
        instrument.validate()?;
        Ok(instrument)
    }

    /// Validates sample format, loop range, ADSR and gain/pan.
    pub fn validate(&self) -> Result<()> {
        if self.sample.channels() != 1 {
            return Err(AudioError::InvalidArgument(format!(
                "sample instrument must be mono, got {} channels",
                self.sample.channels()
            )));
        }
        if self.sample.is_empty() {
            return Err(AudioError::InvalidArgument(
                "sample instrument has an empty sample".into(),
            ));
        }
        if self.root_key > 127 {
            return Err(AudioError::InvalidArgument(format!(
                "sample root key {} is outside 0..=127",
                self.root_key
            )));
        }
        if self.key_low > self.key_high || self.key_high > 127 {
            return Err(AudioError::InvalidArgument(format!(
                "invalid sample key range {}..={} (must be 0..=127 with low <= high)",
                self.key_low, self.key_high
            )));
        }
        if self.velocity_low == 0
            || self.velocity_low > self.velocity_high
            || self.velocity_high > 127
        {
            return Err(AudioError::InvalidArgument(format!(
                "invalid sample velocity range {}..={} (must be 1..=127 with low <= high)",
                self.velocity_low, self.velocity_high
            )));
        }
        match (self.loop_start, self.loop_end) {
            (None, None) => {
                if self.loop_crossfade != 0 {
                    return Err(AudioError::InvalidArgument(
                        "loop_crossfade requires loop_start and loop_end".into(),
                    ));
                }
            }
            (Some(start), Some(end)) => {
                if start >= end || end > self.sample.frames() {
                    return Err(AudioError::InvalidArgument(format!(
                        "invalid loop range {start}..{end} for a {}-frame sample",
                        self.sample.frames()
                    )));
                }
                let max_crossfade = (end - start) / 2;
                if self.loop_crossfade > max_crossfade {
                    return Err(AudioError::InvalidArgument(format!(
                        "loop_crossfade {} exceeds half the loop length ({max_crossfade})",
                        self.loop_crossfade
                    )));
                }
            }
            _ => {
                return Err(AudioError::InvalidArgument(
                    "loop_start and loop_end must be set together".into(),
                ))
            }
        }
        self.adsr.validate()?;
        self.filter.validate()?;
        if !self.reverb_send.is_finite() || !(0.0..=1.0).contains(&self.reverb_send) {
            return Err(AudioError::InvalidArgument(format!(
                "sample reverb_send must be in 0.0..=1.0, got {}",
                self.reverb_send
            )));
        }
        if !self.gain.is_finite() || self.gain < 0.0 {
            return Err(AudioError::InvalidArgument(format!(
                "sample gain must be finite and non-negative, got {}",
                self.gain
            )));
        }
        if !self.pan.is_finite() || !(-1.0..=1.0).contains(&self.pan) {
            return Err(AudioError::InvalidArgument(format!(
                "sample pan must be in -1.0..=1.0, got {}",
                self.pan
            )));
        }
        Ok(())
    }

    /// True when this layer covers `key` and MIDI `velocity`.
    pub fn matches(&self, key: u8, velocity: u8) -> bool {
        (self.key_low..=self.key_high).contains(&key)
            && (self.velocity_low..=self.velocity_high).contains(&velocity)
    }

    /// Sets the inclusive key zone `[low, high]` and validates it.
    pub fn with_key_range(mut self, low: u8, high: u8) -> Result<Self> {
        self.key_low = low;
        self.key_high = high;
        self.validate()?;
        Ok(self)
    }

    /// Sets the inclusive velocity zone `[low, high]` (1..=127) and validates it.
    pub fn with_velocity_range(mut self, low: u8, high: u8) -> Result<Self> {
        self.velocity_low = low;
        self.velocity_high = high;
        self.validate()?;
        Ok(self)
    }

    /// Sets the loop crossfade length in source frames and validates it.
    pub fn with_loop_crossfade(mut self, frames: usize) -> Result<Self> {
        self.loop_crossfade = frames;
        self.validate()?;
        Ok(self)
    }

    /// Sets the per-voice filter and validates it.
    pub fn with_filter(mut self, filter: FilterSettings) -> Result<Self> {
        self.filter = filter;
        self.validate()?;
        Ok(self)
    }

    /// Sets the envelope curve.
    pub fn with_envelope_curve(mut self, curve: EnvelopeCurve) -> Result<Self> {
        self.envelope_curve = curve;
        self.validate()?;
        Ok(self)
    }

    /// Sets the velocity response curve.
    pub fn with_velocity_curve(mut self, curve: VelocityCurve) -> Result<Self> {
        self.velocity_curve = curve;
        self.validate()?;
        Ok(self)
    }

    /// Sets the reverb send `0.0..=1.0` and validates it.
    pub fn with_reverb_send(mut self, send: f32) -> Result<Self> {
        self.reverb_send = send;
        self.validate()?;
        Ok(self)
    }

    /// Sets a forward loop `[start_frame, end_frame)` and validates it.
    pub fn with_loop(mut self, start_frame: usize, end_frame: usize) -> Result<Self> {
        self.loop_start = Some(start_frame);
        self.loop_end = Some(end_frame);
        self.validate()?;
        Ok(self)
    }

    /// Sets the envelope and validates it.
    pub fn with_adsr(mut self, adsr: Adsr) -> Result<Self> {
        self.adsr = adsr;
        self.validate()?;
        Ok(self)
    }

    /// Sets the gain and validates it.
    pub fn with_gain(mut self, gain: f32) -> Result<Self> {
        self.gain = gain;
        self.validate()?;
        Ok(self)
    }

    /// Sets the pan offset and validates it.
    pub fn with_pan(mut self, pan: f32) -> Result<Self> {
        self.pan = pan;
        self.validate()?;
        Ok(self)
    }
}

/// Collection of sample overrides keyed by MIDI program number. A program may
/// have several key/velocity layers; [`SampleBank::insert`] replaces all of
/// them with one full-range layer, [`SampleBank::insert_layer`] appends.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SampleBank {
    instruments: BTreeMap<u8, Vec<SampleInstrument>>,
}

impl SampleBank {
    /// Creates an empty sample bank.
    pub fn new() -> Self {
        Self::default()
    }

    /// Number of programs with at least one sample override.
    pub fn len(&self) -> usize {
        self.instruments.len()
    }

    /// True when no sample overrides are defined.
    pub fn is_empty(&self) -> bool {
        self.instruments.is_empty()
    }

    /// Total number of sample layers across all programs.
    pub fn total_layers(&self) -> usize {
        self.instruments.values().map(Vec::len).sum()
    }

    /// First (legacy) sample instrument for a MIDI program, if overridden.
    pub fn get(&self, program: u8) -> Option<&SampleInstrument> {
        self.instruments.get(&program).and_then(|layers| layers.first())
    }

    /// All layers of a program in insertion order (empty slice when none).
    pub fn layers(&self, program: u8) -> &[SampleInstrument] {
        self.instruments
            .get(&program)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    /// Selects the first layer of `program` whose key and velocity ranges
    /// contain `key` / `velocity`.
    pub fn layer_for(&self, program: u8, key: u8, velocity: u8) -> Option<&SampleInstrument> {
        self.layers(program)
            .iter()
            .find(|layer| layer.matches(key, velocity))
    }

    /// Inserts or replaces a program's sample override with one full-range
    /// layer after validation.
    pub fn insert(&mut self, program: u8, instrument: SampleInstrument) -> Result<()> {
        if program > 127 {
            return Err(AudioError::InvalidArgument(format!(
                "MIDI program {program} is outside 0..=127"
            )));
        }
        instrument.validate()?;
        self.instruments.insert(program, vec![instrument]);
        Ok(())
    }

    /// Appends a key/velocity layer to a program (creating the program when
    /// absent). Earlier layers win when ranges overlap.
    pub fn insert_layer(&mut self, program: u8, instrument: SampleInstrument) -> Result<()> {
        if program > 127 {
            return Err(AudioError::InvalidArgument(format!(
                "MIDI program {program} is outside 0..=127"
            )));
        }
        instrument.validate()?;
        self.instruments.entry(program).or_default().push(instrument);
        Ok(())
    }

    /// Iterates over `(program, first layer)` in ascending program order.
    pub fn iter(&self) -> impl Iterator<Item = (u8, &SampleInstrument)> {
        self.instruments
            .iter()
            .filter_map(|(&program, layers)| layers.first().map(|instrument| (program, instrument)))
    }

    /// Iterates over every `(program, layer_index, layer)`.
    pub fn iter_layers(&self) -> impl Iterator<Item = (u8, usize, &SampleInstrument)> {
        self.instruments.iter().flat_map(|(&program, layers)| {
            layers
                .iter()
                .enumerate()
                .map(move |(index, instrument)| (program, index, instrument))
        })
    }

    /// Loads a sample bank from a text manifest (see the module docs).
    ///
    /// Relative sample file names are resolved against the manifest's folder;
    /// only plain file names are accepted. Manifest and sample parse errors are
    /// returned explicitly; a manifest must define at least one instrument.
    pub fn load_manifest(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref();
        let metadata = fs::metadata(path)?;
        if metadata.len() > MAX_SAMPLE_MANIFEST_BYTES {
            return Err(AudioError::TooLarge(format!(
                "sample manifest is {} bytes, limit is {MAX_SAMPLE_MANIFEST_BYTES}",
                metadata.len()
            )));
        }
        let text = fs::read_to_string(path).map_err(|err| {
            AudioError::Format(format!(
                "cannot read sample manifest {}: {err}",
                path.display()
            ))
        })?;
        let dir = path.parent().unwrap_or_else(|| Path::new("."));
        let mut bank = Self::new();
        let mut pending: Option<PendingInstrument> = None;

        for (line_index, raw_line) in text.lines().enumerate() {
            let line_number = line_index + 1;
            let line = raw_line.split('#').next().unwrap_or("").trim();
            if line.is_empty() {
                if let Some(block) = pending.take() {
                    finish_block(block, dir, &mut bank)?;
                }
                continue;
            }
            let (key, value) = line.split_once('=').ok_or_else(|| {
                AudioError::Format(format!(
                    "sample manifest line {line_number}: expected 'key = value'"
                ))
            })?;
            let key = key.trim().to_ascii_lowercase();
            let value = value.trim();
            if value.is_empty() {
                return Err(AudioError::Format(format!(
                    "sample manifest line {line_number}: empty value for '{key}'"
                )));
            }
            if key.is_empty() {
                return Err(AudioError::Format(format!(
                    "sample manifest line {line_number}: empty key"
                )));
            }
            pending
                .get_or_insert_with(PendingInstrument::default)
                .set(&key, value, line_number)?;
        }
        if let Some(block) = pending.take() {
            finish_block(block, dir, &mut bank)?;
        }
        if bank.is_empty() {
            return Err(AudioError::Format(
                "sample bank manifest defines no instruments".into(),
            ));
        }
        Ok(bank)
    }
}

fn set_f32_once(slot: &mut Option<f32>, key: &str, value: &str, line: usize) -> Result<()> {
    if slot.is_some() {
        return Err(AudioError::Format(format!(
            "sample manifest line {line}: duplicate key '{key}' in one instrument block"
        )));
    }
    let parsed: f32 = parse_number(key, value, line)?;
    if !parsed.is_finite() {
        return Err(AudioError::Format(format!(
            "sample manifest line {line}: '{key}' must be a finite number"
        )));
    }
    *slot = Some(parsed);
    Ok(())
}

fn finish_block(block: PendingInstrument, dir: &Path, bank: &mut SampleBank) -> Result<()> {
    let (program, instrument) = block.build(dir)?;
    if let Some(existing) = bank.instruments.get(&program) {
        // Identical/overlapping key-velocity zones are ambiguous and keep the
        // legacy "duplicate program" error; disjoint zones form layers.
        let overlaps = existing.iter().any(|layer| {
            layer.key_low <= instrument.key_high
                && instrument.key_low <= layer.key_high
                && layer.velocity_low <= instrument.velocity_high
                && instrument.velocity_low <= layer.velocity_high
        });
        if overlaps {
            return Err(AudioError::Format(format!(
                "sample manifest defines program {program} more than once (overlapping key/velocity layer)"
            )));
        }
    }
    bank.insert_layer(program, instrument)
}

#[derive(Default)]
struct PendingInstrument {
    line: usize,
    program: Option<u8>,
    sample: Option<String>,
    root: Option<u8>,
    key_low: Option<u8>,
    key_high: Option<u8>,
    velocity_low: Option<u8>,
    velocity_high: Option<u8>,
    loop_start: Option<usize>,
    loop_end: Option<usize>,
    loop_crossfade: Option<usize>,
    attack: Option<f32>,
    decay: Option<f32>,
    sustain: Option<f32>,
    release: Option<f32>,
    envelope: Option<String>,
    velocity_curve: Option<String>,
    filter_mode: Option<String>,
    filter_cutoff: Option<f32>,
    filter_resonance: Option<f32>,
    filter_env: Option<f32>,
    reverb_send: Option<f32>,
    gain: Option<f32>,
    pan: Option<f32>,
}

fn parse_byte_key(key: &str, value: &str, line: usize) -> Result<u8> {
    let parsed: u16 = parse_number(key, value, line)?;
    if parsed > 127 {
        return Err(AudioError::Format(format!(
            "sample manifest line {line}: {key} {parsed} is outside 0..=127"
        )));
    }
    Ok(parsed as u8)
}

fn parse_number<T>(key: &str, value: &str, line: usize) -> Result<T>
where
    T: std::str::FromStr,
{
    value.parse::<T>().map_err(|_| {
        AudioError::Format(format!(
            "sample manifest line {line}: invalid value {value:?} for '{key}'"
        ))
    })
}

impl PendingInstrument {
    fn duplicate(&self, key: &str, line: usize) -> AudioError {
        AudioError::Format(format!(
            "sample manifest line {line}: duplicate key '{key}' in one instrument block"
        ))
    }

    fn set(&mut self, key: &str, value: &str, line: usize) -> Result<()> {
        if self.line == 0 {
            self.line = line;
        }
        match key {
            "program" => {
                if self.program.is_some() {
                    return Err(self.duplicate(key, line));
                }
                let v: u16 = parse_number(key, value, line)?;
                if v > 127 {
                    return Err(AudioError::Format(format!(
                        "sample manifest line {line}: program {v} is outside 0..=127"
                    )));
                }
                self.program = Some(v as u8);
            }
            "sample" => {
                if self.sample.is_some() {
                    return Err(self.duplicate(key, line));
                }
                self.sample = Some(value.to_string());
            }
            "root" => {
                if self.root.is_some() {
                    return Err(self.duplicate(key, line));
                }
                let v: u16 = parse_number(key, value, line)?;
                if v > 127 {
                    return Err(AudioError::Format(format!(
                        "sample manifest line {line}: root {v} is outside 0..=127"
                    )));
                }
                self.root = Some(v as u8);
            }
            "key_low" => {
                if self.key_low.is_some() {
                    return Err(self.duplicate(key, line));
                }
                self.key_low = Some(parse_byte_key(key, value, line)?);
            }
            "key_high" => {
                if self.key_high.is_some() {
                    return Err(self.duplicate(key, line));
                }
                self.key_high = Some(parse_byte_key(key, value, line)?);
            }
            "velocity_low" => {
                if self.velocity_low.is_some() {
                    return Err(self.duplicate(key, line));
                }
                let parsed = parse_byte_key(key, value, line)?;
                if parsed == 0 {
                    return Err(AudioError::Format(format!(
                        "sample manifest line {line}: velocity_low must be at least 1"
                    )));
                }
                self.velocity_low = Some(parsed);
            }
            "velocity_high" => {
                if self.velocity_high.is_some() {
                    return Err(self.duplicate(key, line));
                }
                self.velocity_high = Some(parse_byte_key(key, value, line)?);
            }
            "loop_start" => {
                if self.loop_start.is_some() {
                    return Err(self.duplicate(key, line));
                }
                self.loop_start = Some(parse_number(key, value, line)?);
            }
            "loop_end" => {
                if self.loop_end.is_some() {
                    return Err(self.duplicate(key, line));
                }
                self.loop_end = Some(parse_number(key, value, line)?);
            }
            "loop_crossfade" => {
                if self.loop_crossfade.is_some() {
                    return Err(self.duplicate(key, line));
                }
                self.loop_crossfade = Some(parse_number(key, value, line)?);
            }
            "attack" => set_f32_once(&mut self.attack, key, value, line)?,
            "decay" => set_f32_once(&mut self.decay, key, value, line)?,
            "sustain" => set_f32_once(&mut self.sustain, key, value, line)?,
            "release" => set_f32_once(&mut self.release, key, value, line)?,
            "envelope" => {
                if self.envelope.is_some() {
                    return Err(self.duplicate(key, line));
                }
                let normalized = value.to_ascii_lowercase();
                if normalized != "linear" && normalized != "exponential" {
                    return Err(AudioError::Format(format!(
                        "sample manifest line {line}: envelope must be 'linear' or 'exponential', got {value:?}"
                    )));
                }
                self.envelope = Some(normalized);
            }
            "velocity_curve" => {
                if self.velocity_curve.is_some() {
                    return Err(self.duplicate(key, line));
                }
                let normalized = value.to_ascii_lowercase();
                if !matches!(normalized.as_str(), "linear" | "soft" | "hard" | "fixed") {
                    return Err(AudioError::Format(format!(
                        "sample manifest line {line}: velocity_curve must be linear/soft/hard/fixed, got {value:?}"
                    )));
                }
                self.velocity_curve = Some(normalized);
            }
            "filter_mode" => {
                if self.filter_mode.is_some() {
                    return Err(self.duplicate(key, line));
                }
                let normalized = value.to_ascii_lowercase();
                if !matches!(
                    normalized.as_str(),
                    "off" | "low_pass" | "lowpass" | "lp" | "high_pass" | "highpass" | "hp"
                ) {
                    return Err(AudioError::Format(format!(
                        "sample manifest line {line}: filter_mode must be off/low_pass/high_pass, got {value:?}"
                    )));
                }
                self.filter_mode = Some(normalized);
            }
            "filter_cutoff" => set_f32_once(&mut self.filter_cutoff, key, value, line)?,
            "filter_resonance" => set_f32_once(&mut self.filter_resonance, key, value, line)?,
            "filter_env" => set_f32_once(&mut self.filter_env, key, value, line)?,
            "reverb_send" => set_f32_once(&mut self.reverb_send, key, value, line)?,
            "gain" => set_f32_once(&mut self.gain, key, value, line)?,
            "pan" => set_f32_once(&mut self.pan, key, value, line)?,
            _ => {
                return Err(AudioError::Format(format!(
                    "sample manifest line {line}: unknown key '{key}'"
                )))
            }
        }
        Ok(())
    }

    fn build(self, dir: &Path) -> Result<(u8, SampleInstrument)> {
        let line = self.line;
        let program = self.program.ok_or_else(|| {
            AudioError::Format(format!(
                "sample manifest block starting at line {line}: missing 'program'"
            ))
        })?;
        let sample_name = self.sample.ok_or_else(|| {
            AudioError::Format(format!(
                "sample manifest block for program {program}: missing 'sample'"
            ))
        })?;
        let root = self.root.ok_or_else(|| {
            AudioError::Format(format!(
                "sample manifest block for program {program}: missing 'root'"
            ))
        })?;
        if self.loop_start.is_some() != self.loop_end.is_some() {
            return Err(AudioError::Format(format!(
                "sample manifest block for program {program}: loop_start and loop_end must be set together"
            )));
        }

        // Only a single plain file name inside the manifest's directory.
        let mut components = Path::new(&sample_name).components();
        match (components.next(), components.next()) {
            (Some(Component::Normal(_)), None) => {}
            _ => {
                return Err(AudioError::Format(format!(
                    "sample manifest block for program {program}: sample '{sample_name}' must be a plain file name inside the manifest folder"
                )))
            }
        }

        let sample_path = dir.join(&sample_name);
        let sample = read_wav_file(&sample_path).map_err(|err| match err {
            AudioError::Io(io) => AudioError::Format(format!(
                "sample manifest block for program {program}: cannot read '{sample_name}': {io}"
            )),
            other => other,
        })?;

        let defaults = Adsr::default();
        let adsr = Adsr {
            attack: self.attack.unwrap_or(defaults.attack),
            decay: self.decay.unwrap_or(defaults.decay),
            sustain: self.sustain.unwrap_or(defaults.sustain),
            release: self.release.unwrap_or(defaults.release),
        };
        let mut instrument = SampleInstrument::new(sample, root)?;
        instrument.adsr = adsr;
        instrument.gain = self.gain.unwrap_or(1.0);
        instrument.pan = self.pan.unwrap_or(0.0);
        instrument.key_low = self.key_low.unwrap_or(0);
        instrument.key_high = self.key_high.unwrap_or(127);
        instrument.velocity_low = self.velocity_low.unwrap_or(1);
        instrument.velocity_high = self.velocity_high.unwrap_or(127);
        if let (Some(start), Some(end)) = (self.loop_start, self.loop_end) {
            instrument.loop_start = Some(start);
            instrument.loop_end = Some(end);
        }
        instrument.loop_crossfade = self.loop_crossfade.unwrap_or(0);
        instrument.reverb_send = self.reverb_send.unwrap_or(0.0);
        let default_filter = FilterSettings::default();
        let mode = match self.filter_mode.as_deref().unwrap_or("off") {
            "off" => FilterMode::Off,
            "low_pass" | "lowpass" | "lp" => FilterMode::LowPass,
            "high_pass" | "highpass" | "hp" => FilterMode::HighPass,
            other => {
                return Err(AudioError::Format(format!(
                    "sample manifest block for program {program}: unknown filter_mode {other:?}"
                )))
            }
        };
        instrument.filter = FilterSettings::new(
            mode,
            self.filter_cutoff.unwrap_or(default_filter.cutoff_hz),
            self.filter_resonance.unwrap_or(default_filter.resonance),
            self.filter_env.unwrap_or(default_filter.env_amount),
        )?;
        instrument.envelope_curve = match self.envelope.as_deref().unwrap_or("linear") {
            "exponential" => EnvelopeCurve::Exponential,
            _ => EnvelopeCurve::Linear,
        };
        instrument.velocity_curve = match self.velocity_curve.as_deref().unwrap_or("linear") {
            "soft" => VelocityCurve::Soft,
            "hard" => VelocityCurve::Hard,
            "fixed" => VelocityCurve::Fixed,
            _ => VelocityCurve::Linear,
        };
        instrument.validate()?;
        Ok((program, instrument))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sample::SampleFormat;
    use crate::wav::{encode_wav, WavWriteOptions};
    use std::path::PathBuf;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            let path = std::env::temp_dir().join(format!(
                "dsm-audio-bank-{tag}-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn mono_sample(rate: u32, frames: usize) -> AudioBuffer {
        let samples = (0..frames)
            .map(|i| ((i as f32) / frames as f32) * 0.8 - 0.4)
            .collect();
        AudioBuffer::mono(rate, samples).unwrap()
    }

    fn write_sample(dir: &Path, name: &str, buffer: &AudioBuffer) {
        let wav = encode_wav(buffer, SampleFormat::I16, WavWriteOptions::default()).unwrap();
        fs::write(dir.join(name), wav).unwrap();
    }

    #[test]
    fn builders_validate_loop_and_fields() {
        let inst = SampleInstrument::new(mono_sample(44_100, 100), 60).unwrap();
        assert_eq!(inst.sample.frames(), 100);
        assert_eq!(inst.adsr, Adsr::default());

        let looped = inst.clone().with_loop(10, 90).unwrap();
        assert_eq!(looped.loop_start, Some(10));
        assert_eq!(looped.loop_end, Some(90));
        assert!(inst.clone().with_loop(10, 101).is_err());
        assert!(inst.clone().with_loop(50, 50).is_err());
        assert!(inst.clone().with_loop(60, 40).is_err());

        let tweaked = inst
            .clone()
            .with_adsr(Adsr::new(0.01, 0.1, 0.5, 0.2).unwrap())
            .unwrap()
            .with_gain(0.7)
            .unwrap()
            .with_pan(-0.5)
            .unwrap();
        assert_eq!(tweaked.gain, 0.7);
        assert_eq!(tweaked.pan, -0.5);

        assert!(inst.clone().with_gain(f32::NAN).is_err());
        assert!(inst.clone().with_gain(-0.1).is_err());
        assert!(inst.clone().with_pan(1.1).is_err());

        // Stereo / empty / bad root are rejected.
        let stereo = AudioBuffer::stereo(44_100, vec![0.1, 0.2]).unwrap();
        assert!(matches!(
            SampleInstrument::new(stereo, 60),
            Err(AudioError::InvalidArgument(_))
        ));
        let empty = AudioBuffer::mono(44_100, vec![]).unwrap();
        assert!(matches!(
            SampleInstrument::new(empty, 60),
            Err(AudioError::InvalidArgument(_))
        ));
        assert!(matches!(
            SampleInstrument::new(mono_sample(44_100, 10), 128),
            Err(AudioError::InvalidArgument(_))
        ));

        // Inconsistent loop fields are rejected by validate().
        let mut inconsistent = inst.clone();
        inconsistent.loop_start = Some(5);
        assert!(matches!(inconsistent.validate(), Err(AudioError::InvalidArgument(_))));
    }

    #[test]
    fn bank_insert_get_and_iter_are_ordered() {
        let mut bank = SampleBank::new();
        assert!(bank.is_empty());
        bank.insert(2, SampleInstrument::new(mono_sample(48_000, 10), 60).unwrap())
            .unwrap();
        bank.insert(0, SampleInstrument::new(mono_sample(44_100, 10), 69).unwrap())
            .unwrap();
        assert_eq!(bank.len(), 2);
        assert!(bank.get(0).is_some());
        assert!(bank.get(1).is_none());
        let programs: Vec<u8> = bank.iter().map(|(program, _)| program).collect();
        assert_eq!(programs, vec![0, 2]);
        assert!(matches!(
            bank.insert(128, SampleInstrument::new(mono_sample(44_100, 10), 60).unwrap()),
            Err(AudioError::InvalidArgument(_))
        ));
    }

    #[test]
    fn manifest_loads_samples_loops_and_adsr_overrides() {
        let dir = TempDir::new("manifest");
        write_sample(dir.path(), "piano.wav", &mono_sample(44_100, 200));
        write_sample(dir.path(), "bass.wav", &mono_sample(48_000, 300));
        let manifest = "\
# original test bank
program = 0
sample = piano.wav
root = 60
loop_start = 20
loop_end = 180
attack = 0.01
decay = 0.2
sustain = 0.4
release = 0.3
gain = 0.8
pan = -0.25   # trailing comment

program = 33
sample = bass.wav
root = 36
# ADSR defaults, gain 1.0, pan 0.0
";
        let manifest_path = dir.path().join("bank.txt");
        fs::write(&manifest_path, manifest).unwrap();
        let bank = SampleBank::load_manifest(&manifest_path).unwrap();
        assert_eq!(bank.len(), 2);

        let piano = bank.get(0).unwrap();
        assert_eq!(piano.sample.frames(), 200);
        assert_eq!(piano.sample.sample_rate(), 44_100);
        assert_eq!(piano.root_key, 60);
        assert_eq!((piano.loop_start, piano.loop_end), (Some(20), Some(180)));
        assert_eq!(piano.adsr, Adsr::new(0.01, 0.2, 0.4, 0.3).unwrap());
        assert_eq!(piano.gain, 0.8);
        assert_eq!(piano.pan, -0.25);

        let bass = bank.get(33).unwrap();
        assert_eq!(bass.sample.sample_rate(), 48_000);
        assert_eq!(bass.root_key, 36);
        assert_eq!((bass.loop_start, bass.loop_end), (None, None));
        assert_eq!(bass.adsr, Adsr::default());
        assert_eq!(bass.gain, 1.0);
        assert_eq!(bass.pan, 0.0);

        // Manifest with CRLF line endings and tabs/spaces around '=' works too.
        let crlf = "program=7\r\nsample = piano.wav\r\nroot=60\r\n";
        fs::write(&manifest_path, crlf).unwrap();
        let bank = SampleBank::load_manifest(&manifest_path).unwrap();
        assert_eq!(bank.get(7).unwrap().root_key, 60);
    }

    #[test]
    fn manifest_supports_layers_crossfade_filter_and_curves() {
        let dir = TempDir::new("layers");
        write_sample(dir.path(), "soft.wav", &mono_sample(44_100, 120));
        write_sample(dir.path(), "hard.wav", &mono_sample(44_100, 140));
        let manifest = "\
# layered instrument: soft and hard velocity layers for program 0
program = 0
sample = soft.wav
root = 60
velocity_low = 1
velocity_high = 63
loop_start = 10
loop_end = 110
loop_crossfade = 8
envelope = exponential
velocity_curve = soft
filter_mode = low_pass
filter_cutoff = 1200
filter_resonance = 0.3
filter_env = 0.5
reverb_send = 0.2

program = 0
sample = hard.wav
root = 60
key_low = 48
key_high = 84
velocity_low = 64
velocity_high = 127
envelope = linear
velocity_curve = hard
filter_mode = high_pass
filter_cutoff = 500
";
        let manifest_path = dir.path().join("bank.txt");
        fs::write(&manifest_path, manifest).unwrap();
        let bank = SampleBank::load_manifest(&manifest_path).unwrap();
        assert_eq!(bank.len(), 1);
        assert_eq!(bank.layers(0).len(), 2);
        assert_eq!(bank.total_layers(), 2);
        let soft = bank.layer_for(0, 60, 40).unwrap();
        assert_eq!(soft.sample.frames(), 120);
        assert_eq!(soft.velocity_low, 1);
        assert_eq!(soft.velocity_high, 63);
        assert_eq!(soft.loop_crossfade, 8);
        assert_eq!(soft.envelope_curve, EnvelopeCurve::Exponential);
        assert_eq!(soft.velocity_curve, VelocityCurve::Soft);
        assert_eq!(soft.filter.mode, FilterMode::LowPass);
        assert_eq!(soft.filter.cutoff_hz, 1200.0);
        assert_eq!(soft.filter.resonance, 0.3);
        assert_eq!(soft.filter.env_amount, 0.5);
        assert_eq!(soft.reverb_send, 0.2);

        let hard = bank.layer_for(0, 72, 100).unwrap();
        assert_eq!(hard.sample.frames(), 140);
        assert_eq!((hard.key_low, hard.key_high), (48, 84));
        assert_eq!(hard.velocity_curve, VelocityCurve::Hard);
        assert_eq!(hard.filter.mode, FilterMode::HighPass);
        // Key outside the hard layer's range and velocity below 64 select the
        // first (soft, full-key) layer; key 30 + velocity 100 matches no layer.
        assert_eq!(bank.layer_for(0, 30, 40).unwrap().sample.frames(), 120);
        assert_eq!(bank.layer_for(0, 72, 40).unwrap().sample.frames(), 120);
        assert!(bank.layer_for(0, 30, 100).is_none());
        assert!(bank.layer_for(0, 60, 0).is_none());

        // An overlapping duplicate layer is rejected as a manifest Format error.
        let overlap = "\
program = 0
sample = soft.wav
root = 60
velocity_low = 1
velocity_high = 63

program = 0
sample = hard.wav
root = 60
velocity_low = 32
velocity_high = 127
";
        fs::write(&manifest_path, overlap).unwrap();
        assert!(matches!(
            SampleBank::load_manifest(&manifest_path),
            Err(AudioError::Format(_))
        ));

        // Crossfade without a loop, or longer than half the loop, is invalid.
        for bad_extra in [
            "loop_crossfade = 4\n",
            "loop_start = 10\nloop_end = 20\nloop_crossfade = 6\n",
            "filter_mode = notch\n",
            "filter_cutoff = 10\n",
            "envelope = fancy\n",
            "velocity_curve = weird\n",
            "velocity_low = 0\n",
            "key_low = 100\nkey_high = 50\n",
        ] {
            let text = format!("program=0\nsample=soft.wav\nroot=60\n{bad_extra}");
            fs::write(&manifest_path, &text).unwrap();
            let result = SampleBank::load_manifest(&manifest_path);
            assert!(
                result.is_err(),
                "{bad_extra:?}: expected rejection, got {result:?}"
            );
        }
    }

    #[test]
    fn manifest_rejections_are_explicit() {
        let dir = TempDir::new("bad");
        write_sample(dir.path(), "mono.wav", &mono_sample(44_100, 50));
        let stereo = AudioBuffer::stereo(44_100, vec![0.1, 0.2, 0.3, 0.4]).unwrap();
        write_sample(dir.path(), "stereo.wav", &stereo);
        let empty = AudioBuffer::mono(44_100, vec![]).unwrap();
        write_sample(dir.path(), "empty.wav", &empty);
        let manifest_path = dir.path().join("bank.txt");

        let cases: [(&str, &str); 15] = [
            ("empty manifest", "# only comments\n\n"),
            ("nan gain", "program=0\nsample=mono.wav\nroot=60\ngain=NaN\n"),
            ("not key=value", "program 0\n"),
            ("unknown key", "program=0\nsample=mono.wav\nroot=60\nvolume=2\n"),
            ("duplicate key", "program=0\nprogram=1\nsample=mono.wav\nroot=60\n"),
            ("missing program", "sample=mono.wav\nroot=60\n"),
            ("missing sample", "program=0\nroot=60\n"),
            ("missing root", "program=0\nsample=mono.wav\n"),
            ("program range", "program=128\nsample=mono.wav\nroot=60\n"),
            ("root range", "program=0\nsample=mono.wav\nroot=200\n"),
            ("path traversal", "program=0\nsample=../mono.wav\nroot=60\n"),
            ("subdirectory path", "program=0\nsample=sub/mono.wav\nroot=60\n"),
            ("absolute path", "program=0\nsample=C:/x.wav\nroot=60\n"),
            ("one loop key", "program=0\nsample=mono.wav\nroot=60\nloop_start=5\n"),
            ("duplicate program", "program=0\nsample=mono.wav\nroot=60\n\nprogram=0\nsample=mono.wav\nroot=60\n"),
        ];
        for (name, text) in cases {
            fs::write(&manifest_path, text).unwrap();
            let result = SampleBank::load_manifest(&manifest_path);
            assert!(
                matches!(result, Err(AudioError::Format(_))),
                "{name}: expected Format error, got {result:?}"
            );
        }

        // Loop range beyond the sample, stereo and empty samples fail with a clear error.
        for (name, text) in [
            ("loop out of range", "program=0\nsample=mono.wav\nroot=60\nloop_start=0\nloop_end=51\n"),
            ("stereo sample", "program=0\nsample=stereo.wav\nroot=60\n"),
            ("empty sample", "program=0\nsample=empty.wav\nroot=60\n"),
            ("missing sample file", "program=0\nsample=absent.wav\nroot=60\n"),
        ] {
            fs::write(&manifest_path, text).unwrap();
            let result = SampleBank::load_manifest(&manifest_path);
            if name == "missing sample file" {
                assert!(matches!(result, Err(AudioError::Format(_))), "{name}: {result:?}");
            } else {
                assert!(matches!(result, Err(AudioError::InvalidArgument(_))), "{name}: {result:?}");
            }
        }

        // Invalid ADSR / gain / pan values come from SampleInstrument::validate.
        for (name, extra) in [
            ("negative attack", "attack=-0.1\n"),
            ("sustain > 1", "sustain=1.5\n"),
            ("negative gain", "gain=-0.1\n"),
            ("pan > 1", "pan=2\n"),
        ] {
            fs::write(
                &manifest_path,
                format!("program=0\nsample=mono.wav\nroot=60\n{extra}"),
            )
            .unwrap();
            let result = SampleBank::load_manifest(&manifest_path);
            assert!(matches!(result, Err(AudioError::InvalidArgument(_))), "{name}: {result:?}");
        }
    }
}
