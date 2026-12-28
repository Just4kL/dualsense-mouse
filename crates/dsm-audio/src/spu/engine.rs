//! Offline renderer for the "SPU-inspired" mode.
//!
//! This is an original retro synth inspired by documented PlayStation SPU
//! *characteristics* (24 voices, 512 KiB ADPCM sample budget, 16-byte ADPCM
//! blocks with 28 samples, 44.1 kHz native samples, pitch stepping, ADSR, pan,
//! optional simple reverb). It is **not** a cycle/register-accurate PS1 SPU
//! emulator, does not use emulator code, and does not claim hardware-exact
//! behaviour. Notes are plain start/duration events; MIDI routing / A-B
//! listening against a confirmed SPU path remain future work.

use crate::buffer::AudioBuffer;
use crate::error::{AudioError, Result};
use crate::limiter::Limiter;
use crate::quality::LoudnessMeter;
use crate::render::VOICE_STEAL_FADE_SECONDS;
use crate::sample::{Dither, SampleFormat};
use crate::spu::adpcm::{
    decode_block, AdpcmState, BLOCK_BYTES, FLAG_END, FLAG_REPEAT, SAMPLES_PER_BLOCK,
};
#[cfg(test)]
use crate::spu::adpcm::FLAG_LOOP_START;
use crate::spu::bank::{SpuBank, SpuInstrument, SPU_BASE_RATE};
use crate::spu::reverb::{SpuReverb, SpuReverbOptions};
use crate::synth::envelope::Envelope;
use crate::wav::{encode_wav, WavWriteOptions};

/// Hard maximum number of simultaneous SPU-inspired voices (matches the
/// documented 24 PS1 SPU voices).
pub const SPU_MAX_VOICES: usize = 24;
/// Pitch value `0x1000` plays the sample at its native 44.1 kHz rate.
pub const SPU_PITCH_UNITY: u16 = 0x1000;
/// Largest pitch value accepted (14-bit SPU-style pitch, ~4× native rate).
pub const SPU_PITCH_MAX: u16 = 0x3FFF;

/// One SPU-inspired note event on the output timeline (in output frames).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SpuNote {
    /// Start frame at the output sample rate.
    pub start_frame: u64,
    /// Note length in frames (`>= 1`); release starts at `start_frame + duration_frames`.
    pub duration_frames: u64,
    /// Instrument/program index in the [`SpuBank`] (`0..=127`).
    pub program: u8,
    /// MIDI-style note key `0..=127`; pitch = `2^((key - root_key)/12)` clamped to [`SPU_PITCH_MAX`].
    pub key: u8,
    /// Velocity `1..=127` (linear gain `velocity / 127`).
    pub velocity: u8,
    /// Additional pan in `-1.0..=1.0` added to the instrument pan.
    pub pan: f32,
}

impl SpuNote {
    /// Creates a centered note with the given timing, instrument, key and velocity.
    pub fn new(
        start_frame: u64,
        duration_frames: u64,
        program: u8,
        key: u8,
        velocity: u8,
    ) -> Self {
        Self {
            start_frame,
            duration_frames,
            program,
            key,
            velocity,
            pan: 0.0,
        }
    }

    /// Builder setter for the per-note pan offset.
    pub fn with_pan(mut self, pan: f32) -> Self {
        self.pan = pan;
        self
    }

    fn validate(&self) -> Result<()> {
        if self.duration_frames == 0 {
            return Err(AudioError::InvalidArgument(
                "SPU note duration_frames must be at least 1".into(),
            ));
        }
        if self.program > 127 {
            return Err(AudioError::InvalidArgument(format!(
                "SPU program {} is outside 0..=127",
                self.program
            )));
        }
        if self.key > 127 {
            return Err(AudioError::InvalidArgument(format!(
                "SPU key {} is outside 0..=127",
                self.key
            )));
        }
        if self.velocity == 0 || self.velocity > 127 {
            return Err(AudioError::InvalidArgument(format!(
                "SPU velocity {} is outside 1..=127",
                self.velocity
            )));
        }
        if !self.pan.is_finite() || !(-1.0..=1.0).contains(&self.pan) {
            return Err(AudioError::InvalidArgument(format!(
                "SPU note pan must be in -1.0..=1.0, got {}",
                self.pan
            )));
        }
        Ok(())
    }
}

/// Options for SPU-inspired rendering.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SpuRenderOptions {
    /// Output sample rate in Hz (must be > 0; typical 44.1/48 kHz).
    pub sample_rate: u32,
    /// Polyphony limit `1..=24` (default 24).
    pub max_voices: usize,
    /// Extra seconds rendered after the last note end (0.0..=60.0; default 1.5).
    pub tail_seconds: f32,
    /// Master gain (finite, `>= 0`; default 1.0).
    pub gain: f32,
    /// Optional simple stereo reverb (default `wet = 0`, disabled).
    pub reverb: SpuReverbOptions,
}

impl Default for SpuRenderOptions {
    fn default() -> Self {
        Self {
            sample_rate: 48_000,
            max_voices: SPU_MAX_VOICES,
            tail_seconds: 1.5,
            gain: 1.0,
            reverb: SpuReverbOptions::default(),
        }
    }
}

impl SpuRenderOptions {
    /// Default options with a specific output sample rate.
    pub fn for_rate(sample_rate: u32) -> Self {
        Self {
            sample_rate,
            ..Self::default()
        }
    }

    /// Validates all fields.
    pub fn validate(&self) -> Result<()> {
        if self.sample_rate == 0 {
            return Err(AudioError::InvalidArgument(
                "SPU render sample rate must be greater than zero".into(),
            ));
        }
        if self.max_voices == 0 || self.max_voices > SPU_MAX_VOICES {
            return Err(AudioError::InvalidArgument(format!(
                "SPU max_voices must be in 1..={SPU_MAX_VOICES}, got {}",
                self.max_voices
            )));
        }
        if !self.tail_seconds.is_finite() || !(0.0..=60.0).contains(&self.tail_seconds) {
            return Err(AudioError::InvalidArgument(format!(
                "SPU tail_seconds must be finite and in 0.0..=60.0, got {}",
                self.tail_seconds
            )));
        }
        if !self.gain.is_finite() || self.gain < 0.0 {
            return Err(AudioError::InvalidArgument(format!(
                "SPU master gain must be finite and non-negative, got {}",
                self.gain
            )));
        }
        self.reverb.validate()
    }
}

/// Statistics collected while rendering.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SpuRenderStats {
    /// Note events that started a voice.
    pub notes_started: usize,
    /// Voices stolen because `max_voices` was reached.
    pub voices_stolen: usize,
    /// Largest number of simultaneously active voices.
    pub peak_active_voices: usize,
    /// ADPCM blocks decoded on demand while rendering.
    pub blocks_decoded: u64,
    /// Peak absolute sample of the raw rendered buffer (after master gain,
    /// before the limiter).
    pub sample_peak: f32,
    /// Integrated loudness of the raw rendered buffer (BS.1770-style), when
    /// the buffer is at least 400 ms and non-silent.
    pub integrated_lufs: Option<f64>,
}

/// Maps a MIDI-style key to the SPU-style 12-bit-fraction pitch register
/// (`0x1000` = native rate), clamped to `0..=0x3FFF`.
pub fn pitch_q12_for_key(key: u8, root_key: u8) -> u16 {
    let semitones = key as f64 - root_key as f64;
    let ratio = 2.0_f64.powf(semitones / 12.0);
    (ratio * SPU_PITCH_UNITY as f64)
        .round()
        .clamp(0.0, SPU_PITCH_MAX as f64) as u16
}

struct SpuVoice<'a> {
    note_id: usize,
    age: u64,
    gain_left: f32,
    gain_right: f32,
    envelope: Envelope,
    adpcm_state: AdpcmState,
    data: &'a [u8],
    blocks: usize,
    block_index: usize,
    block_loaded: bool,
    block_samples: [f32; SAMPLES_PER_BLOCK],
    block_flags: u8,
    sample_in_block: usize,
    step: f64,
    accumulator: f64,
    loop_start_block: Option<usize>,
    sample_finished: bool,
    /// Source-sample length of the end fade for the final one-shot block.
    fade_source_span: f64,
    /// Set once the final non-repeating block is decoded.
    end_fade_span: Option<f64>,
}

impl<'a> SpuVoice<'a> {
    fn new(
        note_id: usize,
        age: u64,
        note: &SpuNote,
        instrument: &'a SpuInstrument,
        sample_rate: u32,
    ) -> Self {
        let base_gain = (note.velocity as f32 / 127.0) * instrument.gain;
        let pan = (instrument.pan + note.pan).clamp(-1.0, 1.0);
        let angle = (pan + 1.0) * std::f32::consts::FRAC_PI_4;
        let pitch = pitch_q12_for_key(note.key, instrument.sample.root_key);
        let step = pitch as f64 / SPU_PITCH_UNITY as f64
            * (SPU_BASE_RATE as f64 / sample_rate as f64);
        let data = instrument.sample.data();
        Self {
            note_id,
            age,
            gain_left: base_gain * angle.cos(),
            gain_right: base_gain * angle.sin(),
            envelope: Envelope::new(&instrument.adsr, sample_rate),
            adpcm_state: AdpcmState::default(),
            data,
            blocks: instrument.sample.blocks(),
            block_index: 0,
            block_loaded: false,
            block_samples: [0.0; SAMPLES_PER_BLOCK],
            block_flags: 0,
            sample_in_block: 0,
            step,
            accumulator: 0.0,
            loop_start_block: None,
            sample_finished: false,
            fade_source_span: ((VOICE_STEAL_FADE_SECONDS as f64 * sample_rate as f64).max(1.0)
                * step)
                .min(SAMPLES_PER_BLOCK as f64),
            end_fade_span: None,
        }
    }

    fn is_finished(&self) -> bool {
        self.sample_finished || self.envelope.is_finished()
    }

    fn decode_current_block(&mut self, blocks_decoded: &mut u64) {
        let start = self.block_index * BLOCK_BYTES;
        let mut bytes = [0_u8; BLOCK_BYTES];
        bytes.copy_from_slice(&self.data[start..start + BLOCK_BYTES]);
        let mut pcm = [0_i16; SAMPLES_PER_BLOCK];
        let header = decode_block(&bytes, &mut self.adpcm_state, &mut pcm);
        for (slot, &sample) in self.block_samples.iter_mut().zip(&pcm) {
            *slot = sample as f32 / 32768.0;
        }
        self.block_flags = header.flags;
        if header.is_loop_start() {
            self.loop_start_block = Some(self.block_index);
        }
        if header.flags & FLAG_REPEAT == 0
            && (header.is_end() || self.block_index + 1 >= self.blocks)
        {
            // Final block of a one-shot sample: fade the tail so this sample
            // is never cut at a non-zero amplitude.
            self.end_fade_span = Some(self.fade_source_span);
        }
        self.block_loaded = true;
        self.sample_in_block = 0;
        *blocks_decoded += 1;
    }

    fn advance_one_sample(&mut self) {
        self.sample_in_block += 1;
        if self.sample_in_block < SAMPLES_PER_BLOCK {
            return;
        }
        let flags = self.block_flags;
        if flags & FLAG_REPEAT != 0 {
            // Loop back to the last LOOP_START block (or block 0). Keep the
            // ADPCM predictor history continuous across the wrap: resetting it
            // to zero here would inject a discontinuity for mid-sample loops
            // (and whenever the loop start is not block 0).
            self.block_index = self.loop_start_block.unwrap_or(0);
            self.block_loaded = false;
            self.sample_in_block = 0;
        } else if flags & FLAG_END != 0 || self.block_index + 1 >= self.blocks {
            self.sample_finished = true;
            self.sample_in_block = 0;
        } else {
            self.block_index += 1;
            self.block_loaded = false;
            self.sample_in_block = 0;
        }
    }

    /// Renders one output sample (already gain/pan weighted).
    fn render(&mut self, blocks_decoded: &mut u64) -> f32 {
        if self.is_finished() {
            return 0.0;
        }
        let env = self.envelope.next_value();
        if self.envelope.is_finished() {
            return 0.0;
        }
        if !self.block_loaded {
            self.decode_current_block(blocks_decoded);
        }
        let mut source = self.block_samples[self.sample_in_block];
        if let Some(span) = self.end_fade_span {
            let remaining = (SAMPLES_PER_BLOCK - self.sample_in_block) as f64;
            if span > 1.0 && remaining < span {
                let gain = ((remaining - 1.0) / (span - 1.0)).clamp(0.0, 1.0);
                source *= gain as f32;
            }
        }
        self.accumulator += self.step;
        while self.accumulator >= 1.0 {
            self.accumulator -= 1.0;
            self.advance_one_sample();
            if self.sample_finished {
                break;
            }
        }
        source * env
    }

    fn release(&mut self) {
        self.envelope.note_off();
    }
}

/// A stolen SPU-inspired voice fading out over a few milliseconds. Tails are
/// mixed with active voices but do not count toward the voice limit.
struct SpuVoiceTail<'a> {
    voice: SpuVoice<'a>,
    gain: f64,
    step: f64,
}

impl<'a> SpuVoiceTail<'a> {
    fn new(voice: SpuVoice<'a>, render_rate: f64) -> Self {
        let frames = (VOICE_STEAL_FADE_SECONDS as f64 * render_rate).max(1.0);
        Self {
            voice,
            gain: 1.0,
            step: 1.0 / frames,
        }
    }

    fn render(&mut self, blocks_decoded: &mut u64) -> Option<f32> {
        if self.voice.is_finished() {
            return None;
        }
        let value = self.voice.render(blocks_decoded);
        if self.voice.is_finished() {
            return None;
        }
        self.gain -= self.step;
        if self.gain <= 0.0 {
            return None;
        }
        Some((value as f64 * self.gain) as f32)
    }
}

fn steal_index(voices: &[SpuVoice<'_>]) -> Option<usize> {
    let mut best_released: Option<(u64, usize)> = None;
    let mut best_any: Option<(u64, usize)> = None;
    for (index, voice) in voices.iter().enumerate() {
        if voice.envelope.is_releasing()
            && best_released.map_or(true, |(age, _)| voice.age < age)
        {
            best_released = Some((voice.age, index));
        }
        if best_any.map_or(true, |(age, _)| voice.age < age) {
            best_any = Some((voice.age, index));
        }
    }
    best_released.or(best_any).map(|(_, index)| index)
}

fn validate_inputs(
    notes: &[SpuNote],
    bank: &SpuBank,
    options: &SpuRenderOptions,
) -> Result<Vec<(u64, bool, usize)>> {
    options.validate()?;
    let mut events = Vec::with_capacity(notes.len().saturating_mul(2));
    for (index, note) in notes.iter().enumerate() {
        note.validate()?;
        let end = note.start_frame.checked_add(note.duration_frames).ok_or_else(|| {
            AudioError::TooLarge(format!("SPU note {index} end frame overflows u64"))
        })?;
        let instrument = bank.get(note.program).ok_or_else(|| {
            AudioError::InvalidArgument(format!(
                "SPU bank has no instrument for program {}",
                note.program
            ))
        })?;
        instrument.validate()?;
        events.push((note.start_frame, false, index));
        events.push((end, true, index));
    }
    events.sort_by_key(|&(frame, is_end, index)| (frame, is_end, index));
    Ok(events)
}

/// Renders SPU-inspired notes to a stereo `f32` buffer (raw headroom, no limiter).
pub fn render_spu_notes(
    notes: &[SpuNote],
    bank: &SpuBank,
    options: &SpuRenderOptions,
) -> Result<AudioBuffer> {
    let (buffer, _) = render_spu_notes_with_stats(notes, bank, options)?;
    Ok(buffer)
}

/// Like [`render_spu_notes`], also returning ADPCM/voice statistics.
pub fn render_spu_notes_with_stats(
    notes: &[SpuNote],
    bank: &SpuBank,
    options: &SpuRenderOptions,
) -> Result<(AudioBuffer, SpuRenderStats)> {
    let events = validate_inputs(notes, bank, options)?;
    let mut stats = SpuRenderStats::default();
    if notes.is_empty() {
        return Ok((
            AudioBuffer::new(options.sample_rate, 2, Vec::new())?,
            stats,
        ));
    }

    let last_end_frame = events
        .iter()
        .rev()
        .find(|(_, is_end, _)| *is_end)
        .map(|(frame, _, _)| *frame)
        .unwrap_or(0);
    let tail_wide = (options.tail_seconds as f64 * options.sample_rate as f64).round();
    if !tail_wide.is_finite() || tail_wide < 0.0 || tail_wide > u64::MAX as f64 {
        return Err(AudioError::TooLarge(
            "SPU render tail length does not fit in memory".into(),
        ));
    }
    let total_frames_u64 = last_end_frame
        .checked_add(tail_wide as u64)
        .ok_or_else(|| AudioError::TooLarge("SPU render length overflow".into()))?;
    let total_frames = usize::try_from(total_frames_u64)
        .map_err(|_| AudioError::TooLarge("SPU render length does not fit in memory".into()))?;
    let sample_count = total_frames
        .checked_mul(2)
        .ok_or_else(|| AudioError::TooLarge("SPU render sample count overflow".into()))?;
    let mut out: Vec<f32> = Vec::new();
    out.try_reserve_exact(sample_count).map_err(|_| {
        AudioError::TooLarge(format!(
            "cannot allocate {sample_count} f32 samples for the SPU render"
        ))
    })?;
    out.resize(sample_count, 0.0);

    let mut reverb = if options.reverb.wet > 0.0 {
        Some(SpuReverb::new(options.sample_rate, options.reverb))
    } else {
        None
    };
    let mut voices: Vec<SpuVoice<'_>> = Vec::with_capacity(options.max_voices);
    let mut tails: Vec<SpuVoiceTail<'_>> = Vec::new();
    let mut event_index = 0_usize;
    let mut next_age = 0_u64;
    let mut blocks_decoded = 0_u64;
    let gain = options.gain as f64;
    let mut loudness = LoudnessMeter::new(options.sample_rate, 2);
    let mut sample_peak = 0.0_f32;

    for frame in 0..total_frames {
        let frame_u64 = frame as u64;
        while event_index < events.len() && events[event_index].0 == frame_u64 {
            let (_, is_end, note_index) = events[event_index];
            let note = &notes[note_index];
            if is_end {
                for voice in voices
                    .iter_mut()
                    .filter(|voice| voice.note_id == note_index)
                {
                    voice.release();
                }
            } else if let Some(instrument) = bank.get(note.program) {
                if voices.len() >= options.max_voices {
                    if let Some(index) = steal_index(&voices) {
                        let stolen = voices.remove(index);
                        tails.push(SpuVoiceTail::new(stolen, options.sample_rate as f64));
                        stats.voices_stolen += 1;
                    }
                }
                voices.push(SpuVoice::new(
                    note_index,
                    next_age,
                    note,
                    instrument,
                    options.sample_rate,
                ));
                next_age = next_age.wrapping_add(1);
                stats.notes_started += 1;
            }
            event_index += 1;
        }
        stats.peak_active_voices = stats.peak_active_voices.max(voices.len());

        let mut left = 0.0_f64;
        let mut right = 0.0_f64;
        for voice in voices.iter_mut() {
            if voice.is_finished() {
                continue;
            }
            let value = voice.render(&mut blocks_decoded) as f64;
            left += value * voice.gain_left as f64;
            right += value * voice.gain_right as f64;
        }
        voices.retain(|voice| !voice.is_finished());
        for tail in tails.iter_mut() {
            let gain_left = tail.voice.gain_left as f64;
            let gain_right = tail.voice.gain_right as f64;
            if let Some(value) = tail.render(&mut blocks_decoded) {
                let value = value as f64;
                left += value * gain_left;
                right += value * gain_right;
            }
        }
        tails.retain(|tail| !tail.voice.is_finished() && tail.gain > 0.0);

        let out_index = frame * 2;
        let (out_left, out_right) = if let Some(reverb) = reverb.as_mut() {
            let (wet_left, wet_right) = reverb.process(left as f32, right as f32);
            ((wet_left as f64 * gain) as f32, (wet_right as f64 * gain) as f32)
        } else {
            ((left * gain) as f32, (right * gain) as f32)
        };
        out[out_index] = out_left;
        out[out_index + 1] = out_right;
        sample_peak = sample_peak.max(out_left.abs()).max(out_right.abs());
        loudness.process_frame(out_left, out_right);
    }

    stats.blocks_decoded = blocks_decoded;
    stats.sample_peak = sample_peak;
    stats.integrated_lufs = loudness.finish();
    let buffer = AudioBuffer::new(options.sample_rate, 2, out)?;
    Ok((buffer, stats))
}

/// Renders SPU-inspired notes and encodes the result as WAV: render → limiter
/// (gain 1.0) → [`encode_wav`] with the chosen format and dither.
pub fn render_spu_notes_to_wav(
    notes: &[SpuNote],
    bank: &SpuBank,
    options: &SpuRenderOptions,
    format: SampleFormat,
    limiter: &Limiter,
    dither: Dither,
) -> Result<Vec<u8>> {
    let rendered = render_spu_notes(notes, bank, options)?;
    let mastered = limiter.process(&rendered, 1.0)?;
    encode_wav(
        &mastered,
        format,
        WavWriteOptions {
            dither,
        },
    )
}

/// Renders SPU-inspired notes to WAV using the recommended safe master chain
/// ([`Limiter::safe_master`]: ceiling 0.95, 5 ms look-ahead, 50 ms release,
/// 4x true-peak protection).
pub fn render_spu_notes_to_wav_mastered(
    notes: &[SpuNote],
    bank: &SpuBank,
    options: &SpuRenderOptions,
    format: SampleFormat,
    dither: Dither,
) -> Result<Vec<u8>> {
    let limiter = Limiter::safe_master();
    render_spu_notes_to_wav(notes, bank, options, format, &limiter, dither)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spu::bank::{SpuInstrument, SpuSample};
    use crate::synth::Adsr;
    use crate::wav::read_wav;

    fn raw_block(shift: u8, filter: u8, flags: u8, nibbles: &[u8; 28]) -> [u8; BLOCK_BYTES] {
        let mut block = [0_u8; BLOCK_BYTES];
        block[0] = (filter << 4) | (shift & 0x0F);
        block[1] = flags;
        for (i, &nibble) in nibbles.iter().enumerate() {
            let bits = nibble & 0x0F;
            if i % 2 == 0 {
                block[2 + i / 2] = bits;
            } else {
                block[2 + i / 2] |= bits << 4;
            }
        }
        block
    }

    /// One-block constant sample: nibble `n` with filter 0, shift 12 produces
    /// the i16 value `sign_extend(n)`.
    fn constant_block(value: i8, flags: u8) -> [u8; BLOCK_BYTES] {
        let mut nibbles = [0u8; 28];
        for slot in &mut nibbles {
            *slot = (value as u8) & 0x0F;
        }
        raw_block(12, 0, flags, &nibbles)
    }

    fn test_instrument(blocks: Vec<u8>, adsr: Adsr, gain: f32, pan: f32) -> SpuInstrument {
        let sample = SpuSample::from_adpcm(blocks, 69).unwrap();
        SpuInstrument::new(sample, adsr, gain, pan).unwrap()
    }

    fn one_bank(program: u8, instrument: SpuInstrument) -> SpuBank {
        let mut bank = SpuBank::new();
        bank.insert(program, instrument).unwrap();
        bank
    }

    const INSTANT: Adsr = Adsr {
        attack: 0.0,
        decay: 0.0,
        sustain: 1.0,
        release: 0.0,
    };

    fn assert_close(actual: f32, expected: f32, tol: f32) {
        assert!(
            (actual - expected).abs() <= tol,
            "expected {expected}, got {actual} (tol {tol})"
        );
    }

    #[test]
    fn one_shot_sample_plays_decoded_samples_then_silence() {
        // 28 samples of value 1 (nibble 1, filter 0, shift 12), END flag.
        let block = constant_block(1, FLAG_END);
        let bank = one_bank(0, test_instrument(block.to_vec(), INSTANT, 1.0, -1.0));
        let notes = [SpuNote::new(0, 40, 0, 69, 127)];
        let options = SpuRenderOptions {
            sample_rate: 44_100,
            tail_seconds: 0.0,
            ..SpuRenderOptions::default()
        };
        let (out, stats) = render_spu_notes_with_stats(&notes, &bank, &options).unwrap();
        assert_eq!(out.frames(), 40);
        assert_eq!(out.channels(), 2);
        assert_eq!(stats.notes_started, 1);
        assert_eq!(stats.blocks_decoded, 1);
        let unit = 1.0_f32 / 32768.0;
        // The final block fades over its 28 samples (the 3 ms fade span is
        // capped to the block length), so frame `i` has gain (27 - i) / 27 and
        // the last sample reaches zero instead of being cut off.
        for frame in 0..28 {
            let expected = unit * (27 - frame) as f32 / 27.0;
            assert_close(out.samples()[frame * 2], expected, 1e-7);
            assert_eq!(out.samples()[frame * 2 + 1], 0.0); // hard left
        }
        assert_eq!(out.samples()[27 * 2], 0.0);
        for frame in 28..40 {
            assert_eq!(out.samples()[frame * 2], 0.0);
            assert_eq!(out.samples()[frame * 2 + 1], 0.0);
        }
        assert_eq!(stats.peak_active_voices, 1);
    }

    #[test]
    fn looped_sample_wraps_blocks_and_restarts_adpcm_history() {
        // Block 0: 28 samples of 1, LOOP_START. Block 1: 28 samples of 2, END|REPEAT.
        let mut data = Vec::new();
        data.extend_from_slice(&constant_block(1, FLAG_LOOP_START));
        data.extend_from_slice(&constant_block(2, FLAG_END | FLAG_REPEAT));
        let bank = one_bank(0, test_instrument(data, INSTANT, 1.0, -1.0));
        let notes = [SpuNote::new(0, 100, 0, 69, 127)];
        let options = SpuRenderOptions {
            sample_rate: 44_100,
            tail_seconds: 0.0,
            ..SpuRenderOptions::default()
        };
        let (out, stats) = render_spu_notes_with_stats(&notes, &bank, &options).unwrap();
        assert_eq!(out.frames(), 100);
        let first = out.samples()[0];
        let second = out.samples()[28 * 2];
        assert_close(first, 1.0 / 32768.0, 1e-7);
        assert_close(second, 2.0 / 32768.0, 1e-7);
        for frame in 0..28 {
            assert_eq!(out.samples()[frame * 2], first);
        }
        for frame in 28..56 {
            assert_eq!(out.samples()[frame * 2], second);
        }
        // After block 1 (END|REPEAT) the voice jumps back to block 0; the
        // ADPCM state was reset, so block 0 decodes to the same value 1.
        for frame in 56..84 {
            assert_eq!(out.samples()[frame * 2], first, "loop wrap at frame {frame}");
        }
        for frame in 84..100 {
            assert_eq!(out.samples()[frame * 2], second);
        }
        assert_eq!(stats.blocks_decoded, 4); // 0,1,0,1
    }

    #[test]
    fn loop_wrap_preserves_adpcm_predictor_history() {
        // Block 0 (LOOP_START): filter 1 (uses prev1), shift 12, all nibbles
        // zero -> first pass (state 0) is silent; later passes decode the
        // decaying prediction of the previous block's final sample (112).
        let block0 = raw_block(12, 1, FLAG_LOOP_START, &[0_u8; 28]);
        // Block 1 (END | REPEAT): filter 0, shift 8, nibbles 7 -> 7 * 16 = 112.
        let block1 = raw_block(8, 0, FLAG_END | FLAG_REPEAT, &[7_u8; 28]);
        let bank = one_bank(0, test_instrument([&block0[..], &block1[..]].concat(), INSTANT, 1.0, -1.0));
        let notes = [SpuNote::new(0, 100, 0, 69, 127)];
        let options = SpuRenderOptions {
            sample_rate: 44_100,
            tail_seconds: 0.0,
            ..SpuRenderOptions::default()
        };
        let (out, stats) = render_spu_notes_with_stats(&notes, &bank, &options).unwrap();
        let unit = 1.0_f32 / 32768.0;
        // First pass: block 0 silent, block 1 = 112.
        for frame in 0..28 {
            assert_eq!(out.samples()[frame * 2], 0.0, "first block0 pass frame {frame}");
        }
        for frame in 28..56 {
            assert_close(out.samples()[frame * 2], 112.0 * unit, 1e-7);
        }
        // Loop wraps to block 0 with prev1=prev2=112. The filter-1 prediction
        // for the first zero nibble is (112 * 60) >> 6 = 105, then (105 * 60) >> 6 = 98.
        // Resetting the history would give 0 here, so these values prove the
        // predictor state is carried across the loop boundary.
        assert_close(out.samples()[56 * 2], 105.0 * unit, 1e-7);
        assert_close(out.samples()[57 * 2], 98.0 * unit, 1e-7);
        assert!(out.samples()[58 * 2] < out.samples()[57 * 2]);
        // Second pass of block 1 is still 112.
        assert_close(out.samples()[84 * 2], 112.0 * unit, 1e-7);
        assert_eq!(stats.blocks_decoded, 4);
    }

    #[test]
    fn stolen_voice_fades_out_over_three_milliseconds() {
        let data = [
            constant_block(1, FLAG_LOOP_START),
            constant_block(1, FLAG_END | FLAG_REPEAT),
        ]
        .concat();
        let bank = one_bank(0, test_instrument(data, INSTANT, 1.0, -1.0));
        let notes = [
            SpuNote::new(0, 3_000, 0, 69, 127),    // A starts at 0
            SpuNote::new(1_000, 1_050, 0, 69, 127), // B steals A at frame 1000
        ];
        let options = SpuRenderOptions {
            sample_rate: 48_000,
            max_voices: 1,
            tail_seconds: 0.01,
            ..SpuRenderOptions::default()
        };
        let (out, stats) = render_spu_notes_with_stats(&notes, &bank, &options).unwrap();
        assert_eq!(stats.notes_started, 2);
        assert_eq!(stats.voices_stolen, 1);
        assert_eq!(stats.peak_active_voices, 1);
        let unit = 1.0_f32 / 32768.0;
        let fade_frames = (VOICE_STEAL_FADE_SECONDS as f64 * 48_000.0).round() as usize;
        assert_eq!(fade_frames, 144);
        // Before the steal: one constant voice.
        for frame in [0_usize, 500, 999] {
            assert_close(out.samples()[frame * 2], unit, 1e-7);
        }
        // During the fade: new voice (1.0) + old voice fading 143/144 .. 1/144.
        for offset in 0..fade_frames - 1 {
            let frame = 1_000 + offset;
            let fade = (fade_frames - 1 - offset) as f32 / fade_frames as f32;
            assert_close(out.samples()[frame * 2], unit * (1.0 + fade), 1e-6);
        }
        // Tail is gone afterwards; B alone remains at unit level.
        for frame in [1_000 + fade_frames - 1, 1_500, 2_049] {
            assert_close(out.samples()[frame * 2], unit, 1e-7);
        }
        // B ends at frame 2050 with release=0.
        assert_eq!(out.samples()[2_050 * 2], 0.0);
        assert!(out.samples().iter().skip(1).step_by(2).all(|&v| v == 0.0));
    }

    #[test]
    fn octave_up_doubles_the_playback_step() {
        let mut data = Vec::new();
        data.extend_from_slice(&constant_block(1, FLAG_LOOP_START));
        data.extend_from_slice(&constant_block(2, FLAG_END | FLAG_REPEAT));
        let bank = one_bank(0, test_instrument(data, INSTANT, 1.0, -1.0));
        assert_eq!(pitch_q12_for_key(69, 69), 0x1000);
        assert_eq!(pitch_q12_for_key(81, 69), 0x2000);
        assert_eq!(pitch_q12_for_key(57, 69), 0x0800);
        assert_eq!(pitch_q12_for_key(127, 0), SPU_PITCH_MAX);
        assert!(pitch_q12_for_key(0, 127) <= 3);

        let options = SpuRenderOptions {
            sample_rate: 44_100,
            tail_seconds: 0.0,
            ..SpuRenderOptions::default()
        };
        // Key 81 = +12 semitones -> step 2 source frames per output frame.
        let (out, _) =
            render_spu_notes_with_stats(&[SpuNote::new(0, 40, 0, 81, 127)], &bank, &options)
                .unwrap();
        let v1 = out.samples()[0];
        let v2 = out.samples()[14 * 2];
        assert_close(v1, 1.0 / 32768.0, 1e-7);
        assert_close(v2, 2.0 / 32768.0, 1e-7);
        for frame in 0..14 {
            assert_eq!(out.samples()[frame * 2], v1, "frame {frame}");
        }
        // At step 2 each 28-sample block lasts 14 output frames, so the 2-block
        // loop wraps back to block 0 at frame 28.
        for frame in 14..28 {
            assert_eq!(out.samples()[frame * 2], v2, "frame {frame}");
        }
        for frame in 28..40 {
            assert_eq!(out.samples()[frame * 2], v1, "frame {frame}");
        }
    }

    #[test]
    fn adsr_envelope_shapes_attack_and_release() {
        // Looped constant sample; step at 1 kHz output rate = 44.1 source
        // frames/frame, so blocks are skipped/handled continuously.
        let mut data = Vec::new();
        data.extend_from_slice(&constant_block(1, FLAG_LOOP_START));
        data.extend_from_slice(&constant_block(1, FLAG_END | FLAG_REPEAT));
        let adsr = Adsr::new(0.010, 0.0, 1.0, 0.010).unwrap(); // 10 frames at 1 kHz
        let bank = one_bank(0, test_instrument(data, adsr, 1.0, -1.0));
        let notes = [SpuNote::new(0, 30, 0, 69, 127)];
        let options = SpuRenderOptions {
            sample_rate: 1000,
            tail_seconds: 0.020, // 20 frames
            ..SpuRenderOptions::default()
        };
        let (out, _) = render_spu_notes_with_stats(&notes, &bank, &options).unwrap();
        assert_eq!(out.frames(), 50);
        let unit = 1.0_f32 / 32768.0;
        // Attack: level = (n+1)/10 for the first 10 frames.
        for frame in 0..10 {
            let expected = unit * (frame + 1) as f32 / 10.0;
            assert_close(out.samples()[frame * 2], expected, 2e-4);
        }
        // Sustain at 1.0.
        for frame in 10..30 {
            assert_close(out.samples()[frame * 2], unit, 2e-4);
        }
        // Release: level 1.0 -> 0.0 over 10 frames after note end at frame 30.
        for frame in 30..40 {
            let expected = unit * (1.0 - (frame - 30 + 1) as f32 / 10.0);
            assert_close(out.samples()[frame * 2], expected, 2e-4);
        }
        for frame in 40..50 {
            assert_eq!(out.samples()[frame * 2], 0.0, "frame {frame}");
        }
    }

    #[test]
    fn voice_limit_steals_oldest_and_prefers_releasing_voices() {
        let bank = SpuBank::retro_default().unwrap();
        let mut notes = Vec::new();
        for key in 52..77_u8 {
            notes.push(SpuNote::new(0, 2_000, 0, key, 100));
        }
        let options = SpuRenderOptions {
            sample_rate: 8_000,
            tail_seconds: 0.01,
            ..SpuRenderOptions::default()
        };
        let (out, stats) = render_spu_notes_with_stats(&notes, &bank, &options).unwrap();
        assert_eq!(stats.notes_started, 25);
        assert_eq!(stats.voices_stolen, 1);
        assert_eq!(stats.peak_active_voices, 24);
        assert!(out.peak() > 0.0);
        assert!(stats.blocks_decoded > 0);

        let small = SpuRenderOptions {
            max_voices: 3,
            ..options
        };
        let (_, stats) = render_spu_notes_with_stats(&notes, &bank, &small).unwrap();
        assert_eq!(stats.notes_started, 25);
        assert_eq!(stats.voices_stolen, 22);
        assert_eq!(stats.peak_active_voices, 3);

        // With max_voices = 2: note A held, note B ends before note C starts;
        // the releasing voice B must be stolen first.
        let bank2 = one_bank(
            0,
            test_instrument(
                [constant_block(1, FLAG_LOOP_START), constant_block(1, FLAG_END | FLAG_REPEAT)]
                    .concat(),
                Adsr::new(0.0, 0.0, 1.0, 2.0).unwrap(), // long release
                1.0,
                0.0,
            ),
        );
        let notes = [
            SpuNote::new(0, 1000, 0, 69, 100),   // A held
            SpuNote::new(0, 100, 0, 72, 100),    // B releases at 100
            SpuNote::new(200, 50, 0, 76, 100),   // C steals B (releasing)
        ];
        let (_, stats) = render_spu_notes_with_stats(
            &notes,
            &bank2,
            &SpuRenderOptions {
                sample_rate: 44_100,
                max_voices: 2,
                tail_seconds: 0.01,
                ..SpuRenderOptions::default()
            },
        )
        .unwrap();
        assert_eq!(stats.notes_started, 3);
        assert_eq!(stats.voices_stolen, 1);
        assert_eq!(stats.peak_active_voices, 2);
    }

    #[test]
    fn pan_law_and_master_gain_work() {
        let data = [constant_block(1, FLAG_LOOP_START), constant_block(1, FLAG_END | FLAG_REPEAT)].concat();
        let bank = one_bank(0, test_instrument(data.clone(), INSTANT, 1.0, 0.0));
        let unit = 1.0_f32 / 32768.0;
        let options = SpuRenderOptions {
            sample_rate: 8_000,
            tail_seconds: 0.0,
            ..SpuRenderOptions::default()
        };
        for (pan, expected_l, expected_r) in [
            (0.0_f32, unit * std::f32::consts::FRAC_1_SQRT_2, unit * std::f32::consts::FRAC_1_SQRT_2),
            (-1.0, unit, 0.0),
            (1.0, 0.0, unit),
        ] {
            let notes = [SpuNote::new(0, 10, 0, 69, 127).with_pan(pan)];
            let (out, _) = render_spu_notes_with_stats(&notes, &bank, &options).unwrap();
            assert_close(out.samples()[0], expected_l, 1e-7);
            assert_close(out.samples()[1], expected_r, 1e-7);
        }

        // Instrument pan -1 + note pan +1 => center.
        let bank_pan = one_bank(0, test_instrument(data, INSTANT, 1.0, -1.0));
        let notes = [SpuNote::new(0, 10, 0, 69, 127).with_pan(1.0)];
        let (out, _) = render_spu_notes_with_stats(&notes, &bank_pan, &options).unwrap();
        assert_close(out.samples()[0], unit * std::f32::consts::FRAC_1_SQRT_2, 1e-7);
        assert_close(out.samples()[1], unit * std::f32::consts::FRAC_1_SQRT_2, 1e-7);

        // Master gain 0.5 halves the output; gain 0 gives silence.
        let (out_half, _) = render_spu_notes_with_stats(
            &[SpuNote::new(0, 10, 0, 69, 127)],
            &one_bank(0, test_instrument(vec![constant_block(1, FLAG_LOOP_START), constant_block(1, FLAG_END | FLAG_REPEAT)].concat(), INSTANT, 1.0, -1.0)),
            &SpuRenderOptions { gain: 0.5, ..options },
        ).unwrap();
        assert_close(out_half.samples()[0], unit * 0.5, 1e-7);
        let (out_zero, _) = render_spu_notes_with_stats(
            &[SpuNote::new(0, 10, 0, 69, 127)],
            &bank,
            &SpuRenderOptions { gain: 0.0, ..options },
        ).unwrap();
        assert!(out_zero.samples().iter().all(|&v| v == 0.0));
    }

    #[test]
    fn reverb_wet_zero_is_dry_and_wet_adds_decaying_tail() {
        // Instant-envelope looped constant sample so the dry signal stops
        // exactly at the note end and only the reverb can create a tail.
        let data = [
            constant_block(1, FLAG_LOOP_START),
            constant_block(1, FLAG_END | FLAG_REPEAT),
        ]
        .concat();
        let bank = one_bank(0, test_instrument(data, INSTANT, 0.8, 0.0));
        let notes = [SpuNote::new(0, 2_000, 0, 69, 110)]; // 8 kHz output, 0.25 s note
        let base = SpuRenderOptions {
            sample_rate: 8_000,
            tail_seconds: 0.3,
            ..SpuRenderOptions::default()
        };
        let dry = render_spu_notes(&notes, &bank, &base).unwrap();
        let explicit_dry = render_spu_notes(
            &notes,
            &bank,
            &SpuRenderOptions {
                reverb: SpuReverbOptions::new(0.0, 0.8).unwrap(),
                ..base
            },
        )
        .unwrap();
        assert_eq!(dry, explicit_dry);
        let wet = render_spu_notes(
            &notes,
            &bank,
            &SpuRenderOptions {
                reverb: SpuReverbOptions::new(0.5, 0.75).unwrap(),
                ..base
            },
        )
        .unwrap();
        let wet_again = render_spu_notes(
            &notes,
            &bank,
            &SpuRenderOptions {
                reverb: SpuReverbOptions::new(0.5, 0.75).unwrap(),
                ..base
            },
        )
        .unwrap();
        assert_eq!(wet, wet_again);
        assert_ne!(wet, dry);
        // Dry tail after note end is silent; wet still has delayed energy.
        let tail_start = (2_000usize).min(dry.frames());
        let dry_tail: f32 = dry.samples()[tail_start * 2..].iter().map(|v| v.abs()).sum();
        let wet_tail: f32 = wet.samples()[tail_start * 2..].iter().map(|v| v.abs()).sum();
        assert_eq!(dry_tail, 0.0);
        assert!(wet_tail > 1e-3, "wet tail should contain reverb energy");
        assert!(wet.samples().iter().all(|v| v.is_finite()));
    }

    #[test]
    fn validation_and_empty_input() {
        let bank = SpuBank::retro_default().unwrap();
        let mut options = SpuRenderOptions::default();
        assert!(render_spu_notes(&[], &bank, &options).unwrap().is_empty());

        let valid = [SpuNote::new(0, 10, 0, 69, 100)];
        for bad in [
            SpuRenderOptions { sample_rate: 0, ..options },
            SpuRenderOptions { max_voices: 0, ..options },
            SpuRenderOptions { max_voices: 25, ..options },
            SpuRenderOptions { tail_seconds: -0.1, ..options },
            SpuRenderOptions { tail_seconds: 61.0, ..options },
            SpuRenderOptions { gain: f32::NAN, ..options },
            SpuRenderOptions { gain: -1.0, ..options },
            SpuRenderOptions { reverb: SpuReverbOptions { wet: 2.0, feedback: 0.5 }, ..options },
        ] {
            assert!(
                matches!(render_spu_notes(&valid, &bank, &bad), Err(AudioError::InvalidArgument(_))),
                "expected rejection for {bad:?}"
            );
        }
        for bad_note in [
            SpuNote::new(0, 0, 0, 69, 100),          // zero duration
            SpuNote::new(0, 10, 0, 69, 0),           // zero velocity
            SpuNote::new(0, 10, 0, 128, 100),        // key range
            SpuNote::new(0, 10, 128, 69, 100),       // program range
            SpuNote::new(0, 10, 0, 69, 100).with_pan(2.0),
            SpuNote::new(0, 10, 0, 69, 100).with_pan(f32::NAN),
            SpuNote::new(0, 10, 5, 69, 100),         // missing program
            SpuNote::new(u64::MAX, 1, 0, 69, 100),   // end overflow
        ] {
            assert!(
                matches!(render_spu_notes(&[bad_note], &bank, &options), Err(AudioError::InvalidArgument(_) | AudioError::TooLarge(_))),
                "expected rejection for {bad_note:?}"
            );
        }
        options.gain = 1.0;
        assert!(render_spu_notes(&valid, &bank, &options).is_ok());
    }

    #[test]
    fn notes_at_same_frame_start_in_input_order_and_end_releases_own_voice() {
        // Same key twice with overlapping times: the end of note 0 must not
        // release note 1.
        let data = [constant_block(1, FLAG_LOOP_START), constant_block(1, FLAG_END | FLAG_REPEAT)].concat();
        let bank = one_bank(0, test_instrument(data, INSTANT, 1.0, 0.0));
        let notes = [
            SpuNote::new(0, 20, 0, 69, 127),
            SpuNote::new(10, 20, 0, 69, 127),
        ];
        let options = SpuRenderOptions { sample_rate: 44_100, tail_seconds: 0.0, ..SpuRenderOptions::default() };
        let (out, stats) = render_spu_notes_with_stats(&notes, &bank, &options).unwrap();
        assert_eq!(out.frames(), 30);
        assert_eq!(stats.notes_started, 2);
        assert_eq!(stats.peak_active_voices, 2);
        let unit = 1.0_f32 / 32768.0;
        let center = std::f32::consts::FRAC_1_SQRT_2;
        // Frames 0..10: one voice; 10..20: two voices (double amplitude);
        // 20..30: only note 1 remains (note 0 ended at 20).
        assert_close(out.samples()[5 * 2], unit * center, 1e-6);
        assert_close(out.samples()[15 * 2], 2.0 * unit * center, 1e-6);
        assert_close(out.samples()[25 * 2], unit * center, 1e-6);
    }

    #[test]
    fn render_to_wav_all_formats_is_deterministic_and_bounded() {
        let bank = SpuBank::retro_default().unwrap();
        let notes = [
            SpuNote::new(0, 4_000, 0, 69, 110),
            SpuNote::new(0, 4_000, 48, 57, 90).with_pan(-0.3),
            SpuNote::new(2_000, 2_000, 14, 60, 100),
            SpuNote::new(1_000, 3_000, 80, 76, 100).with_pan(0.3),
        ];
        let options = SpuRenderOptions {
            sample_rate: 8_000,
            tail_seconds: 0.1,
            reverb: SpuReverbOptions::new(0.25, 0.8).unwrap(),
            ..SpuRenderOptions::default()
        };
        let limiter = Limiter::new(0.95, 5.0, 50.0).unwrap();
        for format in SampleFormat::ALL {
            let a = render_spu_notes_to_wav(&notes, &bank, &options, format, &limiter, Dither::None).unwrap();
            let b = render_spu_notes_to_wav(&notes, &bank, &options, format, &limiter, Dither::None).unwrap();
            assert_eq!(a, b, "{format:?} not deterministic");
            let decoded = read_wav(a.as_slice()).unwrap();
            assert_eq!(decoded.sample_rate(), 8_000);
            assert_eq!(decoded.channels(), 2);
            assert_eq!(decoded.frames(), 4_000 + 800); // last end 4000 + 0.1 s tail
            assert!(decoded.peak() > 0.05);
            let leeway = match format {
                SampleFormat::U8 => 0.5 / 127.0 + 1e-5,
                SampleFormat::I16 => 0.5 / 32_767.0 + 1e-5,
                SampleFormat::I32 => 0.5 / 2_147_483_647.0 + 1e-5,
                SampleFormat::F32 => 1e-5,
            };
            assert!(decoded.peak() <= 0.95 + leeway, "{format:?} peak {}", decoded.peak());
        }
    }
}
