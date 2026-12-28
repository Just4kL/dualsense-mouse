//! SPU-inspired instrument bank: PS1-style ADPCM samples, a 512 KiB "SPU RAM"
//! budget and a small generated retro default bank (no external samples).

use std::collections::BTreeMap;

use crate::buffer::AudioBuffer;
use crate::error::{AudioError, Result};
use crate::resample::resample;
use crate::spu::adpcm::{encode_adpcm, encode_adpcm_looped, BLOCK_BYTES, SAMPLES_PER_BLOCK};
use crate::synth::Adsr;

/// Total "SPU RAM" budget for all ADPCM sample data in a bank (512 KiB, the
/// documented size of PlayStation SPU RAM).
pub const SPU_RAM_BYTES: usize = 512 * 1024;
/// Native sample rate of SPU-style samples (44.1 kHz; pitch `0x1000` = 1×).
pub const SPU_BASE_RATE: u32 = 44_100;

/// ADPCM sample with metadata needed to map MIDI-style keys to pitch.
#[derive(Clone, Debug, PartialEq)]
pub struct SpuSample {
    data: Vec<u8>,
    /// MIDI key at which the sample plays at its native rate (`0..=127`).
    pub root_key: u8,
}

impl SpuSample {
    /// Wraps raw ADPCM blocks (length must be a non-empty multiple of 16 bytes,
    /// at most [`SPU_RAM_BYTES`]).
    pub fn from_adpcm(data: Vec<u8>, root_key: u8) -> Result<Self> {
        if data.is_empty() {
            return Err(AudioError::InvalidArgument(
                "SPU sample has no ADPCM data".into(),
            ));
        }
        if data.len() % BLOCK_BYTES != 0 {
            return Err(AudioError::InvalidArgument(format!(
                "SPU sample length {} is not a multiple of {BLOCK_BYTES} bytes",
                data.len()
            )));
        }
        if data.len() > SPU_RAM_BYTES {
            return Err(AudioError::TooLarge(format!(
                "SPU sample is {} bytes, exceeding the {SPU_RAM_BYTES}-byte SPU RAM budget",
                data.len()
            )));
        }
        if root_key > 127 {
            return Err(AudioError::InvalidArgument(format!(
                "SPU sample root key {root_key} is outside 0..=127"
            )));
        }
        Ok(Self { data, root_key })
    }

    /// Encodes PCM `i16` samples (44.1 kHz native rate) into ADPCM blocks.
    ///
    /// `looped = false` marks only the last block with END; `looped = true`
    /// marks the first block LOOP_START and the last block END | REPEAT.
    pub fn from_i16(samples: &[i16], root_key: u8, looped: bool) -> Result<Self> {
        if samples.is_empty() {
            return Err(AudioError::InvalidArgument(
                "cannot encode an empty SPU sample".into(),
            ));
        }
        let data = if looped {
            encode_adpcm_looped(samples)
        } else {
            encode_adpcm(samples)
        };
        Self::from_adpcm(data, root_key)
    }

    /// Converts a mono/stereo [`AudioBuffer`] to 44.1 kHz mono (stereo is
    /// downmixed as `0.5 × (L + R)`, other rates are resampled) and encodes it.
    pub fn from_audio_buffer(buffer: &AudioBuffer, root_key: u8, looped: bool) -> Result<Self> {
        let mono = if buffer.channels() == 1 {
            buffer.clone()
        } else {
            let frames = buffer.frames();
            let samples = buffer.samples();
            let mut mono_samples = Vec::new();
            mono_samples
                .try_reserve_exact(frames)
                .map_err(|_| AudioError::TooLarge("cannot allocate mono downmix".into()))?;
            for frame in 0..frames {
                mono_samples.push((samples[frame * 2] + samples[frame * 2 + 1]) * 0.5);
            }
            AudioBuffer::new(buffer.sample_rate(), 1, mono_samples)?
        };
        let at_base = if mono.sample_rate() == SPU_BASE_RATE {
            mono
        } else {
            resample(&mono, SPU_BASE_RATE)?
        };
        if at_base.is_empty() {
            return Err(AudioError::InvalidArgument(
                "cannot encode an empty SPU sample".into(),
            ));
        }
        let pcm: Vec<i16> = at_base
            .samples()
            .iter()
            .map(|&s| (s.clamp(-1.0, 1.0) * 32_767.0).round() as i16)
            .collect();
        Self::from_i16(&pcm, root_key, looped)
    }

    /// Raw ADPCM block bytes.
    pub fn data(&self) -> &[u8] {
        &self.data
    }

    /// Number of 16-byte ADPCM blocks.
    pub fn blocks(&self) -> usize {
        self.data.len() / BLOCK_BYTES
    }

    /// Decoded sample slots (`blocks × 28`, including zero padding of the last block).
    pub fn decoded_frames(&self) -> usize {
        self.blocks() * SAMPLES_PER_BLOCK
    }

    /// Bytes occupied in the SPU RAM budget.
    pub fn ram_bytes(&self) -> usize {
        self.data.len()
    }
}

/// SPU-inspired instrument: an ADPCM sample plus original linear ADSR, gain
/// and pan offset. This is **not** a hardware SPU register/envelope model.
#[derive(Clone, Debug, PartialEq)]
pub struct SpuInstrument {
    /// ADPCM sample data and root key.
    pub sample: SpuSample,
    /// Envelope (reuses the engine's linear ADSR).
    pub adsr: Adsr,
    /// Instrument gain (applied after velocity).
    pub gain: f32,
    /// Pan offset in `-1.0..=1.0` added to the per-note pan.
    pub pan: f32,
}

impl SpuInstrument {
    /// Creates and validates an instrument.
    pub fn new(sample: SpuSample, adsr: Adsr, gain: f32, pan: f32) -> Result<Self> {
        let instrument = Self {
            sample,
            adsr,
            gain,
            pan,
        };
        instrument.validate()?;
        Ok(instrument)
    }

    /// Validates ADSR, gain and pan.
    pub fn validate(&self) -> Result<()> {
        self.adsr.validate()?;
        if !self.gain.is_finite() || self.gain < 0.0 {
            return Err(AudioError::InvalidArgument(format!(
                "SPU instrument gain must be finite and non-negative, got {}",
                self.gain
            )));
        }
        if !self.pan.is_finite() || !(-1.0..=1.0).contains(&self.pan) {
            return Err(AudioError::InvalidArgument(format!(
                "SPU instrument pan must be in -1.0..=1.0, got {}",
                self.pan
            )));
        }
        Ok(())
    }
}

/// Sparse map of instruments (program/instrument index `0..=127`) sharing a
/// single [`SPU_RAM_BYTES`] ADPCM data budget. Optional names give the curated
/// instruments human-readable metadata (alpha.2, SD-06).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SpuBank {
    instruments: BTreeMap<u8, SpuInstrument>,
    names: BTreeMap<u8, String>,
}

impl SpuBank {
    /// Creates an empty bank.
    pub fn new() -> Self {
        Self::default()
    }

    /// Number of instruments.
    pub fn len(&self) -> usize {
        self.instruments.len()
    }

    /// True when no instruments are loaded.
    pub fn is_empty(&self) -> bool {
        self.instruments.is_empty()
    }

    /// Total ADPCM bytes currently occupied in the 512 KiB budget.
    pub fn total_ram_bytes(&self) -> usize {
        self.instruments
            .values()
            .map(|instrument| instrument.sample.ram_bytes())
            .sum()
    }

    /// Looks up an instrument by program number.
    pub fn get(&self, program: u8) -> Option<&SpuInstrument> {
        self.instruments.get(&program)
    }

    /// Iterates over `(program, instrument)` in ascending program order.
    pub fn iter(&self) -> impl Iterator<Item = (u8, &SpuInstrument)> {
        self.instruments
            .iter()
            .map(|(&program, instrument)| (program, instrument))
    }

    /// Iterates over `(program, name, instrument)` in ascending program order.
    pub fn iter_named(&self) -> impl Iterator<Item = (u8, Option<&str>, &SpuInstrument)> {
        self.instruments.iter().map(|(&program, instrument)| {
            (
                program,
                self.names.get(&program).map(String::as_str),
                instrument,
            )
        })
    }

    /// Optional human-readable name for a program.
    pub fn name(&self, program: u8) -> Option<&str> {
        self.names.get(&program).map(String::as_str)
    }

    /// Inserts or replaces an instrument without a name.
    pub fn insert(&mut self, program: u8, instrument: SpuInstrument) -> Result<()> {
        self.insert_internal(program, instrument)?;
        self.names.remove(&program);
        Ok(())
    }

    /// Inserts or replaces a named instrument (name must not be empty).
    pub fn insert_named(
        &mut self,
        program: u8,
        name: impl Into<String>,
        instrument: SpuInstrument,
    ) -> Result<()> {
        let name = name.into();
        if name.trim().is_empty() {
            return Err(AudioError::InvalidArgument(
                "SPU instrument name must not be empty".into(),
            ));
        }
        self.insert_internal(program, instrument)?;
        self.names.insert(program, name);
        Ok(())
    }

    fn insert_internal(&mut self, program: u8, instrument: SpuInstrument) -> Result<()> {
        if program > 127 {
            return Err(AudioError::InvalidArgument(format!(
                "SPU program {program} is outside 0..=127"
            )));
        }
        instrument.validate()?;
        let other_bytes: usize = self
            .instruments
            .iter()
            .filter(|(&existing, _)| existing != program)
            .map(|(_, existing)| existing.sample.ram_bytes())
            .sum();
        let new_total = other_bytes
            .checked_add(instrument.sample.ram_bytes())
            .ok_or_else(|| AudioError::TooLarge("SPU RAM accounting overflow".into()))?;
        if new_total > SPU_RAM_BYTES {
            return Err(AudioError::TooLarge(format!(
                "SPU RAM budget exceeded: {new_total} bytes > {SPU_RAM_BYTES} bytes"
            )));
        }
        self.instruments.insert(program, instrument);
        Ok(())
    }

    /// Generated retro bank made from original synthesized waveforms encoded
    /// to ADPCM (no external samples, no Sony melodies/timbres):
    /// - program 0: pluck (triangle + harmonic), looped;
    /// - program 14: noise hit, one-shot;
    /// - program 33: bass (triangle + sine), looped;
    /// - program 48: pad (saw + sine), looped;
    /// - program 80: lead (square), looped.
    ///
    /// Waveforms use a 100-sample period at 44.1 kHz (441 Hz, ~A4) and loop
    /// over a whole number of periods, so the loops are seamless.
    pub fn retro_default() -> Result<Self> {
        let mut bank = Self::new();
        let mut add = |program: u8, name: &str, instrument: SpuInstrument| -> Result<()> {
            bank.insert_named(program, name, instrument)
        };
        // Looped, pitched instruments (original synthesized waves).
        add(0, "Pluck", SpuInstrument::new(
            SpuSample::from_i16(&wave_triangle_harmonic(8), 69, true)?,
            Adsr::new(0.002, 0.25, 0.30, 0.20)?,
            0.80,
            0.0,
        )?)?;
        add(4, "Bell", SpuInstrument::new(
            SpuSample::from_i16(&wave_bell(8), 69, true)?,
            Adsr::new(0.001, 0.30, 0.25, 0.35)?,
            0.55,
            0.0,
        )?)?;
        add(24, "Brass", SpuInstrument::new(
            SpuSample::from_i16(&wave_brass(8), 69, true)?,
            Adsr::new(0.040, 0.20, 0.80, 0.18)?,
            0.50,
            0.0,
        )?)?;
        add(33, "Bass", SpuInstrument::new(
            SpuSample::from_i16(&wave_triangle_sine(8), 69, true)?,
            Adsr::new(0.004, 0.20, 0.55, 0.12)?,
            0.90,
            0.0,
        )?)?;
        add(48, "Pad", SpuInstrument::new(
            SpuSample::from_i16(&wave_saw_sine(8), 69, true)?,
            Adsr::new(0.15, 0.30, 0.75, 0.35)?,
            0.45,
            0.0,
        )?)?;
        add(52, "Choir", SpuInstrument::new(
            SpuSample::from_i16(&wave_choir(8), 69, true)?,
            Adsr::new(0.20, 0.25, 0.85, 0.35)?,
            0.42,
            0.0,
        )?)?;
        add(70, "Organ", SpuInstrument::new(
            SpuSample::from_i16(&wave_organ(8), 69, true)?,
            Adsr::new(0.010, 0.08, 0.90, 0.08)?,
            0.55,
            0.0,
        )?)?;
        add(73, "Flute", SpuInstrument::new(
            SpuSample::from_i16(&wave_flute(8), 69, true)?,
            Adsr::new(0.040, 0.10, 0.85, 0.20)?,
            0.55,
            0.0,
        )?)?;
        add(80, "Lead", SpuInstrument::new(
            SpuSample::from_i16(&wave_square(8), 69, true)?,
            Adsr::new(0.003, 0.12, 0.70, 0.18)?,
            0.40,
            0.0,
        )?)?;
        // One-shot percussion instruments (original code-synthesized samples).
        let drum_adsr = || Adsr::new(0.0005, 0.0, 1.0, 0.03).expect("constant ADSR is valid");
        add(14, "Noise Hit", SpuInstrument::new(
            SpuSample::from_i16(&noise_hit(0.15), 69, false)?,
            Adsr::new(0.001, 0.005, 1.0, 0.05)?,
            0.65,
            0.0,
        )?)?;
        add(61, "Kick", SpuInstrument::new(
            SpuSample::from_i16(&pcm_to_i16(&crate::synth::drum_kit::kick_sample(48.0, 0.32, 0x5350_554B)), 60, false)?,
            drum_adsr(),
            0.95,
            0.0,
        )?)?;
        add(62, "Snare", SpuInstrument::new(
            SpuSample::from_i16(&pcm_to_i16(&crate::synth::drum_kit::snare_sample(190.0, 0.20, 0x5350_554E)), 60, false)?,
            drum_adsr(),
            0.85,
            0.0,
        )?)?;
        add(63, "Hi-Hat", SpuInstrument::new(
            SpuSample::from_i16(&pcm_to_i16(&crate::synth::drum_kit::hat_sample(0.075, 0x5350_5548, 0.9)), 60, false)?,
            Adsr::new(0.0005, 0.0, 1.0, 0.02)?,
            0.65,
            0.0,
        )?)?;
        Ok(bank)
    }
}

/// Converts normalized `f32` drum samples (already at 44.1 kHz) to `i16` PCM.
fn pcm_to_i16(samples: &[f32]) -> Vec<i16> {
    samples
        .iter()
        .map(|&v| (v.clamp(-1.0, 1.0) * 32_767.0).round() as i16)
        .collect()
}

const WAVE_PERIOD: usize = 100;

fn samples_to_i16(frames: usize, f: impl Fn(f32) -> f32) -> Vec<i16> {
    (0..frames)
        .map(|i| {
            let phase = (i % WAVE_PERIOD) as f32 / WAVE_PERIOD as f32;
            (f(phase).clamp(-1.0, 1.0) * 30_000.0) as i16
        })
        .collect()
}

fn wave_triangle_harmonic(cycles: usize) -> Vec<i16> {
    samples_to_i16(cycles * WAVE_PERIOD, |p| {
        let tri = if p < 0.25 {
            4.0 * p
        } else if p < 0.75 {
            2.0 - 4.0 * p
        } else {
            4.0 * p - 4.0
        };
        let harmonic = (std::f32::consts::TAU * 2.0 * p).sin();
        0.72 * tri + 0.22 * harmonic
    })
}

fn wave_triangle_sine(cycles: usize) -> Vec<i16> {
    samples_to_i16(cycles * WAVE_PERIOD, |p| {
        let tri = if p < 0.25 {
            4.0 * p
        } else if p < 0.75 {
            2.0 - 4.0 * p
        } else {
            4.0 * p - 4.0
        };
        0.55 * tri + 0.45 * (std::f32::consts::TAU * p).sin()
    })
}

fn wave_saw_sine(cycles: usize) -> Vec<i16> {
    samples_to_i16(cycles * WAVE_PERIOD, |p| {
        let saw = 2.0 * p - 1.0;
        0.55 * saw + 0.40 * (std::f32::consts::TAU * p).sin()
    })
}

fn wave_square(cycles: usize) -> Vec<i16> {
    samples_to_i16(cycles * WAVE_PERIOD, |p| {
        if p < 0.5 {
            0.8
        } else {
            -0.8
        }
    })
}

fn wave_bell(cycles: usize) -> Vec<i16> {
    samples_to_i16(cycles * WAVE_PERIOD, |p| {
        let t = std::f32::consts::TAU * p;
        0.55 * t.sin() + 0.30 * (2.0 * t).sin() + 0.20 * (3.0 * t).sin() + 0.12 * (5.0 * t).sin()
    })
}

fn wave_brass(cycles: usize) -> Vec<i16> {
    samples_to_i16(cycles * WAVE_PERIOD, |p| {
        let saw = 2.0 * p - 1.0;
        let t = std::f32::consts::TAU * p;
        0.45 * saw + 0.35 * t.sin() + 0.20 * (2.0 * t).sin()
    })
}

fn wave_choir(cycles: usize) -> Vec<i16> {
    samples_to_i16(cycles * WAVE_PERIOD, |p| {
        let t = std::f32::consts::TAU * p;
        let swell = 0.82 + 0.18 * (t).sin();
        swell * (0.55 * t.sin() + 0.22 * (2.0 * t).sin() + 0.15 * (3.0 * t).sin() + 0.08 * (4.0 * t).sin())
    })
}

fn wave_organ(cycles: usize) -> Vec<i16> {
    samples_to_i16(cycles * WAVE_PERIOD, |p| {
        let t = std::f32::consts::TAU * p;
        0.55 * t.sin() + 0.28 * (2.0 * t).sin() + 0.18 * (3.0 * t).sin() + 0.12 * (4.0 * t).sin()
    })
}

fn wave_flute(cycles: usize) -> Vec<i16> {
    samples_to_i16(cycles * WAVE_PERIOD, |p| {
        let t = std::f32::consts::TAU * p;
        0.78 * t.sin() + 0.16 * (2.0 * t).sin() + 0.07 * (3.0 * t).sin()
    })
}

fn noise_hit(seconds: f32) -> Vec<i16> {
    let frames = ((SPU_BASE_RATE as f32) * seconds).round() as usize;
    let mut state = 0x5350_552D_4E4F_4953_u64;
    let mut next = || {
        state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    };
    (0..frames)
        .map(|i| {
            let t = i as f32 / SPU_BASE_RATE as f32;
            let unit = (next() >> 11) as f32 / (1u64 << 53) as f32;
            let noise = unit * 2.0 - 1.0;
            (noise * (-t * 22.0).exp() * 0.7 * 30_000.0) as i16
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spu::adpcm::{decode_block, AdpcmState, FLAG_END, FLAG_LOOP_START, FLAG_REPEAT};

    fn tiny_instrument(blocks: usize) -> SpuInstrument {
        let data = vec![0_u8; blocks * BLOCK_BYTES];
        let sample = SpuSample::from_adpcm(data, 60).unwrap();
        SpuInstrument::new(sample, Adsr::default(), 1.0, 0.0).unwrap()
    }

    #[test]
    fn sample_validation_rejects_bad_data() {
        assert!(matches!(
            SpuSample::from_adpcm(vec![], 60),
            Err(AudioError::InvalidArgument(_))
        ));
        assert!(matches!(
            SpuSample::from_adpcm(vec![0; 17], 60),
            Err(AudioError::InvalidArgument(_))
        ));
        assert!(matches!(
            SpuSample::from_adpcm(vec![0; BLOCK_BYTES], 128),
            Err(AudioError::InvalidArgument(_))
        ));
        assert!(matches!(
            SpuSample::from_adpcm(vec![0; SPU_RAM_BYTES + BLOCK_BYTES], 60),
            Err(AudioError::TooLarge(_))
        ));
        assert!(matches!(
            SpuSample::from_i16(&[], 60, false),
            Err(AudioError::InvalidArgument(_))
        ));
        let sample = SpuSample::from_adpcm(vec![0; 2 * BLOCK_BYTES], 60).unwrap();
        assert_eq!(sample.blocks(), 2);
        assert_eq!(sample.decoded_frames(), 2 * SAMPLES_PER_BLOCK);
        assert_eq!(sample.ram_bytes(), 2 * BLOCK_BYTES);
    }

    #[test]
    fn insert_enforces_the_512kib_ram_budget_and_replacement_frees_data() {
        // A 512 KiB sample alone fits.
        let max_blocks = SPU_RAM_BYTES / BLOCK_BYTES;
        let full = tiny_instrument(max_blocks);
        let mut bank = SpuBank::new();
        bank.insert(0, full.clone()).unwrap();
        assert_eq!(bank.total_ram_bytes(), SPU_RAM_BYTES);

        // Any additional instrument exceeds the budget.
        assert!(matches!(
            bank.insert(1, tiny_instrument(1)),
            Err(AudioError::TooLarge(_))
        ));
        assert_eq!(bank.len(), 1);

        // Replacing program 0 with a smaller sample frees memory for program 1.
        bank.insert(0, tiny_instrument(2)).unwrap();
        assert_eq!(bank.total_ram_bytes(), 2 * BLOCK_BYTES);
        bank.insert(1, tiny_instrument(4)).unwrap();
        assert_eq!(bank.total_ram_bytes(), 6 * BLOCK_BYTES);
        assert_eq!(bank.len(), 2);
        assert!(bank.get(0).is_some() && bank.get(1).is_some());

        // Validation errors.
        assert!(matches!(
            bank.insert(128, tiny_instrument(1)),
            Err(AudioError::InvalidArgument(_))
        ));
        let bad = SpuInstrument {
            gain: f32::NAN,
            ..tiny_instrument(1)
        };
        assert!(matches!(
            bank.insert(2, bad),
            Err(AudioError::InvalidArgument(_))
        ));
        let bad_pan = SpuInstrument {
            pan: 2.0,
            ..tiny_instrument(1)
        };
        assert!(matches!(
            bank.insert(2, bad_pan),
            Err(AudioError::InvalidArgument(_))
        ));
    }

    #[test]
    fn audio_buffer_conversion_resamples_and_downmixes_stereo() {
        // 0.05 s stereo at 48 kHz -> 44.1 kHz mono, looped.
        let frames = 2400;
        let mut samples = Vec::with_capacity(frames * 2);
        for _ in 0..frames {
            samples.push(0.5_f32);
            samples.push(0.25_f32);
        }
        let buffer = AudioBuffer::stereo(48_000, samples).unwrap();
        let sample = SpuSample::from_audio_buffer(&buffer, 69, true).unwrap();
        assert!(sample.ram_bytes() > 0);
        assert!(sample.blocks() >= 2400 * 44_100 / 48_000 / SAMPLES_PER_BLOCK);
        // First block looped flag and last block flags.
        assert_eq!(sample.data()[1] & FLAG_LOOP_START, FLAG_LOOP_START);
        let last = sample.blocks() - 1;
        let last_flags = sample.data()[last * BLOCK_BYTES + 1];
        assert_eq!(last_flags & (FLAG_END | FLAG_REPEAT), FLAG_END | FLAG_REPEAT);

        // The downmixed DC level (0.375) survives the ADPCM encoder roughly.
        let mut state = AdpcmState::default();
        let mut out = [0_i16; SAMPLES_PER_BLOCK];
        let block: &[u8; BLOCK_BYTES] = sample.data()[..BLOCK_BYTES].try_into().unwrap();
        let _ = decode_block(block, &mut state, &mut out);
        let mean = out.iter().map(|&s| s as f64).sum::<f64>() / out.len() as f64;
        assert!((mean - 0.375 * 32_767.0).abs() < 800.0, "mean {mean}");

        let empty = AudioBuffer::stereo(44_100, vec![]).unwrap();
        assert!(matches!(
            SpuSample::from_audio_buffer(&empty, 69, false),
            Err(AudioError::InvalidArgument(_))
        ));
    }

    #[test]
    fn retro_default_bank_is_valid_deterministic_and_fits_in_ram() {
        let bank = SpuBank::retro_default().unwrap();
        assert_eq!(bank.len(), 13);
        let looped_programs = [0_u8, 4, 24, 33, 48, 52, 70, 73, 80];
        let one_shot_programs = [14_u8, 61, 62, 63];
        for program in looped_programs.iter().chain(&one_shot_programs) {
            assert!(bank.get(*program).is_some(), "program {program} missing");
            assert!(bank.name(*program).is_some(), "program {program} has no name");
        }
        assert_eq!(bank.name(0), Some("Pluck"));
        assert_eq!(bank.name(4), Some("Bell"));
        assert_eq!(bank.name(33), Some("Bass"));
        assert_eq!(bank.name(61), Some("Kick"));
        assert_eq!(bank.name(63), Some("Hi-Hat"));
        assert!(bank.total_ram_bytes() > 20_000);
        assert!(
            bank.total_ram_bytes() < SPU_RAM_BYTES,
            "default bank should leave room in the 512 KiB budget: {} bytes",
            bank.total_ram_bytes()
        );
        let named: Vec<_> = bank.iter_named().collect();
        assert_eq!(named.len(), 13);
        assert!(named.iter().all(|(_, name, _)| name.is_some()));
        for (_, instrument) in bank.iter() {
            instrument.validate().unwrap();
            assert!(!instrument.sample.data().is_empty());
        }
        assert_eq!(bank, SpuBank::retro_default().unwrap());

        // The looped wave instruments are marked looped; drums/noise are one-shot.
        for program in looped_programs {
            let instrument = bank.get(program).unwrap();
            let blocks = instrument.sample.blocks();
            assert_eq!(instrument.sample.data()[1] & FLAG_LOOP_START, FLAG_LOOP_START);
            let last_flags = instrument.sample.data()[(blocks - 1) * BLOCK_BYTES + 1];
            assert_eq!(last_flags & (FLAG_END | FLAG_REPEAT), FLAG_END | FLAG_REPEAT);
        }
        for program in one_shot_programs {
            let instrument = bank.get(program).unwrap();
            let last = instrument.sample.data()[(instrument.sample.blocks() - 1) * BLOCK_BYTES + 1];
            assert_eq!(last & FLAG_END, FLAG_END);
            assert_eq!(last & FLAG_REPEAT, 0);
        }
    }

    #[test]
    fn insert_named_validates_and_insert_clears_the_name() {
        let mut bank = SpuBank::new();
        let instrument = tiny_instrument(2);
        assert!(bank.insert_named(1, "  ", instrument.clone()).is_err());
        bank.insert_named(1, "Test Tone", instrument.clone()).unwrap();
        assert_eq!(bank.name(1), Some("Test Tone"));
        bank.insert(1, instrument.clone()).unwrap();
        assert_eq!(bank.name(1), None);
        bank.insert_named(2, "Drop", instrument).unwrap();
        assert_eq!(bank.name(2), Some("Drop"));
    }
}
