//! Offline MIDI renderer: tempo map + timeline + 24-voice synth/sample engine.
//!
//! The renderer turns an [`Smf`] into a stereo `f32` buffer. It is deliberately
//! deterministic: the same file, instrument bank and options produce the same
//! samples (noise voices use a PRNG seeded from the note start order).
//!
//! Supported channel messages (alpha.2): Note On/Off, Program Change, CC1 (mod
//! wheel → vibrato), CC6/CC38/CC100/CC101 (RPN pitch-bend range, fine/coarse
//! tuning), CC7 (volume, curve-selectable), CC10 (pan), CC11 (expression,
//! curve-selectable), CC64 (sustain), CC121 (reset all controllers), CC123
//! (all notes off), Pitch Bend (default ±2 semitones, changeable via RPN 0).
//! Polyphonic and channel pressure are accepted in the MIDI model but ignored
//! by the synth. Channel 10 (zero-based channel 9) uses the bank's drum kit
//! (generated one-shot pads ignoring Note Off), falling back to the legacy
//! percussion preset for unmapped notes; other channels use a matching sample
//! layer if present, otherwise the program's synth preset.
//!
//! Each voice has an optional resonant LP/HP filter with envelope modulation,
//! linear or exponential ADSR, vibrato LFO, velocity curve, and a reverb send
//! into the global stereo return. Audio is rendered with headroom and is not
//! clipped; apply [`Limiter`] and encode with [`crate::encode_wav`] (or use
//! [`render_smf_to_wav`] / [`render_smf_to_wav_mastered`]).

use crate::buffer::AudioBuffer;
use crate::error::{AudioError, Result};
use crate::limiter::Limiter;
use crate::midi::smf::{ChannelMessage, Smf};
use crate::quality::LoudnessMeter;
use crate::sample::{Dither, SampleFormat};
use crate::synth::envelope::Envelope;
use crate::synth::filter::VoiceFilter;
use crate::synth::oscillator;
use crate::synth::reverb::StereoReverb;
use crate::synth::{
    DynamicCurve, EnvelopeCurve, FilterSettings, InstrumentBank, LfoSettings, LfoWaveform,
    ReverbOptions, SampleInstrument, VelocityCurve, Waveform,
};
use crate::wav::{encode_wav, WavWriteOptions};

/// Default and hard maximum number of simultaneous synth voices.
pub const DEFAULT_MAX_VOICES: usize = 24;
/// Hard maximum number of simultaneous synth voices (PS1-style limit from the brief).
pub const HARD_MAX_VOICES: usize = 24;
/// Default release tail appended after the last MIDI event, in seconds.
pub const DEFAULT_TAIL_SECONDS: f32 = 1.5;
/// Linear fade-out applied to a stolen voice (and to the end of one-shot
/// samples) so no waveform is ever cut at a non-zero amplitude.
pub const VOICE_STEAL_FADE_SECONDS: f32 = 0.003;
/// Extra vibrato depth added by the mod wheel (CC1) at full travel, in semitones.
pub const MOD_WHEEL_VIBRATO_SEMITONES: f32 = 0.5;

/// Options for offline MIDI rendering.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RenderOptions {
    /// Output sample rate in Hz (must be > 0).
    pub sample_rate: u32,
    /// Polyphony limit, `1..=24` (default 24).
    pub max_voices: usize,
    /// Extra seconds rendered after the last channel event so release/reverb
    /// tails are not cut off (0.0..=60.0; default 1.5).
    pub tail_seconds: f32,
    /// Master gain applied to the rendered buffer (finite, `>= 0`; default 1.0).
    pub gain: f32,
    /// Global stereo reverb return (`mix = 0` by default: exact dry bypass).
    pub reverb: ReverbOptions,
    /// Response curve for CC7 volume (`Linear` by default for compatibility).
    pub volume_curve: DynamicCurve,
    /// Response curve for CC11 expression (`Linear` by default).
    pub expression_curve: DynamicCurve,
}

impl Default for RenderOptions {
    fn default() -> Self {
        Self {
            sample_rate: 48_000,
            max_voices: DEFAULT_MAX_VOICES,
            tail_seconds: DEFAULT_TAIL_SECONDS,
            gain: 1.0,
            reverb: ReverbOptions::default(),
            volume_curve: DynamicCurve::Linear,
            expression_curve: DynamicCurve::Linear,
        }
    }
}

impl RenderOptions {
    /// Creates options for a sample rate with the other defaults.
    pub fn for_rate(sample_rate: u32) -> Self {
        Self {
            sample_rate,
            ..Self::default()
        }
    }

    /// Validates all option fields.
    pub fn validate(&self) -> Result<()> {
        if self.sample_rate == 0 {
            return Err(AudioError::InvalidArgument(
                "render sample rate must be greater than zero".into(),
            ));
        }
        if self.max_voices == 0 || self.max_voices > HARD_MAX_VOICES {
            return Err(AudioError::InvalidArgument(format!(
                "max_voices must be in 1..={HARD_MAX_VOICES}, got {}",
                self.max_voices
            )));
        }
        if !self.tail_seconds.is_finite() || !(0.0..=60.0).contains(&self.tail_seconds) {
            return Err(AudioError::InvalidArgument(format!(
                "tail_seconds must be finite and in 0.0..=60.0, got {}",
                self.tail_seconds
            )));
        }
        if !self.gain.is_finite() || self.gain < 0.0 {
            return Err(AudioError::InvalidArgument(format!(
                "master gain must be finite and non-negative, got {}",
                self.gain
            )));
        }
        self.reverb.validate()?;
        Ok(())
    }
}

/// Statistics collected while rendering.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct RenderStats {
    /// Number of audible Note On events that started a voice.
    pub notes_started: usize,
    /// Number of voices stolen because `max_voices` was reached.
    pub voices_stolen: usize,
    /// Largest number of simultaneously active voices (including releasing tails).
    pub peak_active_voices: usize,
    /// Peak absolute sample of the raw rendered buffer (after master gain,
    /// before the limiter).
    pub sample_peak: f32,
    /// Integrated loudness of the raw rendered buffer (BS.1770-style), when
    /// the buffer is at least 400 ms and non-silent.
    pub integrated_lufs: Option<f64>,
}

// ---------------------------------------------------------------------------
// Voice sources
// ---------------------------------------------------------------------------

struct NoiseRng {
    state: u64,
}

impl NoiseRng {
    fn new(seed: u64) -> Self {
        Self {
            state: seed.wrapping_add(0x9E37_79B9_7F4A_7C15),
        }
    }

    fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn next_sample(&mut self) -> f64 {
        let unit = (self.next_u64() >> 11) as f64 * (1.0 / (1u64 << 53) as f64);
        unit * 2.0 - 1.0
    }
}

enum VoiceSource<'a> {
    Oscillator {
        waveform: Waveform,
        phase: f64,
        base_freq: f64,
        /// Cached effective phase increment for the current frequency/pitch
        /// bend (no per-sample division).
        increment: f64,
        render_rate: f64,
        /// Band-limited wavetable selected for the current frequency; `None`
        /// for Sine and Noise.
        table: Option<&'static [f32; oscillator::TABLE_STRIDE]>,
        noise: NoiseRng,
    },
    Sample {
        instrument: &'a SampleInstrument,
        position: f64,
        base_rate: f64,
        rate: f64,
    },
}

/// Linear interpolation inside the sample bounds (used by the loop-crossfade
/// path; positions are clamped to the last frame).
#[inline]
fn read_sample_linear(instrument: &SampleInstrument, position: f64) -> f64 {
    let len = instrument.sample.frames();
    if len == 0 {
        return 0.0;
    }
    let position = position.clamp(0.0, (len - 1) as f64);
    let i0 = position as usize;
    let frac = position - i0 as f64;
    let samples = instrument.sample.samples();
    let i1 = if i0 + 1 < len { i0 + 1 } else { i0 };
    let s0 = samples[i0] as f64;
    let s1 = samples[i1] as f64;
    s0 + (s1 - s0) * frac
}

impl VoiceSource<'_> {
    fn set_pitch_multiplier(&mut self, multiplier: f64) {
        match self {
            Self::Oscillator {
                waveform,
                base_freq,
                increment,
                render_rate,
                table,
                ..
            } => {
                let frequency = *base_freq * multiplier;
                // Pitch bends can cross a wavetable band boundary, so refresh
                // both the cached increment and the band-limited table.
                *increment = oscillator::effective_increment(frequency / *render_rate);
                *table = oscillator::table(*waveform, frequency / *render_rate);
            }
            Self::Sample {
                base_rate, rate, ..
            } => *rate = *base_rate * multiplier,
        }
    }

    /// Returns the next source sample, or `None` when a non-looped sample ended.
    #[inline(always)]
    fn next_sample(&mut self, render_rate: f64) -> Option<f64> {
        match self {
            Self::Oscillator {
                waveform,
                phase,
                increment,
                table,
                noise,
                ..
            } => {
                let p = *phase;
                let value = match waveform {
                    Waveform::Noise => noise.next_sample(),
                    Waveform::Sine => (std::f64::consts::TAU * p).sin(),
                    Waveform::Square | Waveform::Saw | Waveform::Triangle => match table {
                        Some(data) => oscillator::lookup_unit(data, p),
                        None => 0.0,
                    },
                };
                *phase += *increment;
                if *phase >= 1.0 {
                    *phase -= (*phase).floor();
                }
                Some(value)
            }
            Self::Sample {
                instrument,
                position,
                rate,
                ..
            } => {
                let len = instrument.sample.frames();
                if len == 0 || *position >= len as f64 {
                    return None;
                }
                let i0 = *position as usize; // position is non-negative and < len
                let frac = *position - i0 as f64;
                let loop_points = match (instrument.loop_start, instrument.loop_end) {
                    (Some(start), Some(end)) if start < end && end <= len => Some((start, end)),
                    _ => None,
                };
                if let Some((loop_start, loop_end)) = loop_points {
                    let crossfade = instrument.loop_crossfade;
                    if crossfade > 0 {
                        // Loop crossfade (SD-05): the last `crossfade` frames before
                        // loop_end are blended with the first `crossfade` frames of
                        // the loop; playback then resumes at loop_start + crossfade.
                        let xf_start = (loop_end - crossfade) as f64;
                        let xf_len = crossfade as f64;
                        let end_f = loop_end as f64;
                        let cycle_start = loop_start as f64 + xf_len;
                        let cycle_len = (end_f - cycle_start).max(1.0);
                        let mut pos = *position;
                        if pos >= end_f {
                            pos = cycle_start + (pos - end_f) % cycle_len;
                        }
                        let value = if pos >= xf_start {
                            let u = ((pos - xf_start) / xf_len).clamp(0.0, 1.0);
                            let fade_out = read_sample_linear(instrument, pos);
                            let fade_in = read_sample_linear(
                                instrument,
                                loop_start as f64 + (pos - xf_start),
                            );
                            fade_out * (1.0 - u) + fade_in * u
                        } else {
                            read_sample_linear(instrument, pos)
                        };
                        let mut next = pos + *rate;
                        if next >= end_f {
                            next = cycle_start + (next - end_f) % cycle_len;
                            if next >= end_f {
                                next = cycle_start;
                            }
                        }
                        *position = next;
                        return Some(value);
                    }
                }
                let i1 = match loop_points {
                    Some((loop_start, loop_end)) if i0 + 1 >= loop_end => loop_start,
                    _ => {
                        if i0 + 1 < len {
                            i0 + 1
                        } else {
                            i0
                        }
                    }
                };
                let samples = instrument.sample.samples();
                let s0 = samples[i0] as f64;
                let s1 = samples[i1] as f64;
                let mut value = s0 + (s1 - s0) * frac;

                // One-shot samples fade over their last few milliseconds so a
                // non-zero final sample is never cut off abruptly. Looped
                // samples keep playing and are ended by their envelope.
                if loop_points.is_none() {
                    let remaining = len as f64 - *position;
                    let fade_frames =
                        (VOICE_STEAL_FADE_SECONDS as f64 * render_rate).max(1.0) * *rate;
                    let span = fade_frames.min(len as f64);
                    if span > 1.0 && remaining < span {
                        let gain = ((remaining - 1.0) / (span - 1.0)).clamp(0.0, 1.0);
                        value *= gain;
                    }
                }

                let mut next = *position + *rate;
                if let Some((loop_start, loop_end)) = loop_points {
                    let loop_start_f = loop_start as f64;
                    let loop_end_f = loop_end as f64;
                    if next >= loop_end_f {
                        let loop_len = loop_end_f - loop_start_f;
                        next = loop_start_f + (next - loop_end_f) % loop_len;
                        if next >= loop_end_f {
                            next = loop_start_f;
                        }
                    }
                }
                *position = next;
                Some(value)
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Voices and channel state
// ---------------------------------------------------------------------------

fn lfo_sample(waveform: LfoWaveform, phase: f64) -> f64 {
    let p = phase - phase.floor();
    match waveform {
        LfoWaveform::Sine => (std::f64::consts::TAU * p).sin(),
        LfoWaveform::Triangle => {
            if p < 0.25 {
                4.0 * p
            } else if p < 0.75 {
                2.0 - 4.0 * p
            } else {
                4.0 * p - 4.0
            }
        }
    }
}

struct Voice<'a> {
    channel: usize,
    key: u8,
    age: u64,
    base_gain: f32,
    pan_offset: f32,
    gain_left: f32,
    gain_right: f32,
    envelope: Envelope,
    sustained: bool,
    exhausted: bool,
    source: VoiceSource<'a>,
    filter: VoiceFilter,
    lfo: LfoSettings,
    lfo_phase: f64,
    lfo_elapsed: f32,
    /// Bend + RPN tuning multiplier, refreshed by [`Voice::apply_channel`].
    pitch_multiplier: f64,
    mod_wheel: f32,
    /// Total vibrato depth (preset depth + mod wheel) and whether it is active.
    vibrato_depth: f32,
    vibrato_active: bool,
    reverb_send: f32,
    /// Drum-kit pads ignore Note Off and ring out naturally.
    ignore_note_off: bool,
}

impl Voice<'_> {
    fn finished(&self) -> bool {
        self.exhausted || self.envelope.is_finished()
    }

    /// Recomputes equal-power channel gains, pitch bend/tuning and vibrato
    /// depth for this voice.
    fn apply_channel(&mut self, state: &ChannelState) {
        let gain = self.base_gain * state.volume * state.expression;
        let pan = (self.pan_offset + state.pan).clamp(-1.0, 1.0);
        let angle = (pan + 1.0) * std::f32::consts::FRAC_PI_4;
        self.gain_left = gain * angle.cos();
        self.gain_right = gain * angle.sin();
        self.pitch_multiplier = channel_pitch_multiplier(state);
        self.mod_wheel = state.mod_wheel;
        self.vibrato_depth =
            self.lfo.depth_semitones + state.mod_wheel * MOD_WHEEL_VIBRATO_SEMITONES;
        self.vibrato_active = self.vibrato_depth > 1.0e-5 && self.lfo.rate_hz > 0.0;
        if !self.vibrato_active {
            self.lfo_phase = 0.0;
            self.lfo_elapsed = 0.0;
            self.source.set_pitch_multiplier(self.pitch_multiplier);
        }
    }

    fn update_vibrato(&mut self, render_rate: f64) {
        let delay = self.lfo.delay_seconds;
        let ramp = if delay <= 0.0 {
            1.0_f64
        } else {
            (self.lfo_elapsed / delay).clamp(0.0, 1.0) as f64
        };
        let wave = lfo_sample(self.lfo.waveform, self.lfo_phase);
        let semitones = wave * self.vibrato_depth as f64 * ramp;
        let multiplier = self.pitch_multiplier * 2.0_f64.powf(semitones / 12.0);
        self.source.set_pitch_multiplier(multiplier);
        self.lfo_phase += self.lfo.rate_hz as f64 / render_rate;
        if self.lfo_phase >= 1.0 {
            self.lfo_phase -= self.lfo_phase.floor();
        }
        if self.lfo_elapsed < delay {
            self.lfo_elapsed = (self.lfo_elapsed + 1.0 / render_rate as f32).min(delay);
        }
    }

    /// Starts the release stage unless the voice is already releasing.
    fn release(&mut self) {
        if self.ignore_note_off {
            return;
        }
        if !self.envelope.is_releasing() {
            self.envelope.note_off();
        }
    }

    /// Renders one dry stereo frame (already panned and gain-weighted), or
    /// `None` when the source/envelope finished during this sample. Reverb
    /// send is derived by the caller as `dry * reverb_send` only when the
    /// reverb return is active.
    #[inline(always)]
    fn render(&mut self, render_rate: f64) -> Option<(f64, f64)> {
        if self.finished() {
            return None;
        }
        let env_level = self.envelope.next_value();
        if env_level > 0.0 {
            if self.vibrato_active {
                self.update_vibrato(render_rate);
            }
            match self.source.next_sample(render_rate) {
                Some(sample) => {
                    let filtered = if self.filter.is_off() {
                        sample
                    } else {
                        self.filter.process(sample, env_level, render_rate)
                    };
                    let value = filtered * env_level as f64;
                    Some((value * self.gain_left as f64, value * self.gain_right as f64))
                }
                None => {
                    self.exhausted = true;
                    None
                }
            }
        } else {
            Some((0.0, 0.0))
        }
    }
}

/// A stolen voice fading out over a few milliseconds. Tails are rendered and
/// summed with active voices but do not count toward the polyphony limit or
/// `peak_active_voices` statistics.
struct VoiceTail<'a> {
    voice: Voice<'a>,
    gain: f64,
    step: f64,
}

impl<'a> VoiceTail<'a> {
    fn new(voice: Voice<'a>, render_rate: f64) -> Self {
        let frames = (VOICE_STEAL_FADE_SECONDS as f64 * render_rate).max(1.0);
        Self {
            voice,
            gain: 1.0,
            step: 1.0 / frames,
        }
    }

    fn render(&mut self, render_rate: f64) -> Option<(f64, f64)> {
        let (left, right) = self.voice.render(render_rate)?;
        if self.voice.finished() {
            return None;
        }
        self.gain -= self.step;
        if self.gain <= 0.0 {
            return None;
        }
        Some((left * self.gain, right * self.gain))
    }
}

#[derive(Clone, Copy, Debug)]
struct ChannelState {
    program: u8,
    volume: f32,
    expression: f32,
    pan: f32,
    pitch_bend: u16,
    mod_wheel: f32,
    bend_range: f32,
    fine_tune: f32,
    coarse_tune: f32,
    rpn_msb: u8,
    rpn_lsb: u8,
    rpn_data_msb: u8,
    rpn_data_lsb: u8,
    sustain: bool,
}

impl Default for ChannelState {
    fn default() -> Self {
        Self {
            program: 0,
            volume: 1.0,
            expression: 1.0,
            pan: 0.0,
            pitch_bend: 8192,
            mod_wheel: 0.0,
            bend_range: 2.0,
            fine_tune: 0.0,
            coarse_tune: 0.0,
            rpn_msb: 127,
            rpn_lsb: 127,
            rpn_data_msb: 0,
            rpn_data_lsb: 0,
            sustain: false,
        }
    }
}

fn controller_pan(value: u8) -> f32 {
    if value == 64 {
        0.0
    } else {
        ((value as f32 - 64.0) / 63.0).clamp(-1.0, 1.0)
    }
}

/// Pitch multiplier from 14-bit bend (center 8192), RPN bend range (default
/// ±2 semitones), RPN fine tuning (±1 semitone) and coarse tuning (±64).
fn channel_pitch_multiplier(state: &ChannelState) -> f64 {
    let bend = ((state.pitch_bend.clamp(0, 16_383) as f64 - 8192.0) / 8192.0)
        * state.bend_range as f64;
    let semitones = bend + state.fine_tune as f64 + state.coarse_tune as f64;
    2.0_f64.powf(semitones / 12.0)
}

/// Applies the current RPN Data Entry value (CC6 MSB, CC38 LSB) to the
/// selected registered parameter:
/// - RPN 0 (pitch-bend sensitivity): MSB semitones + LSB cents, 0..=24;
/// - RPN 1 (fine tuning): 14-bit value, 8192 = center, ±1 semitone;
/// - RPN 2 (coarse tuning): MSB semitones, 64 = center, ±64 semitones.
fn apply_rpn(state: &mut ChannelState) {
    let data14 = ((state.rpn_data_msb as u16) << 7) | state.rpn_data_lsb as u16;
    match (state.rpn_msb, state.rpn_lsb) {
        (0, 0) => {
            state.bend_range =
                (state.rpn_data_msb as f32 + state.rpn_data_lsb as f32 / 100.0).clamp(0.0, 24.0);
        }
        (0, 1) => {
            state.fine_tune = ((data14 as f32 - 8192.0) / 8192.0).clamp(-1.0, 1.0);
        }
        (0, 2) => {
            state.coarse_tune = (state.rpn_data_msb as f32 - 64.0).clamp(-64.0, 63.0);
        }
        _ => {}
    }
}

fn steal_voice_index(voices: &[Voice<'_>]) -> Option<usize> {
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

struct VoiceSetup<'a> {
    adsr: crate::synth::Adsr,
    envelope_curve: EnvelopeCurve,
    gain: f32,
    pan: f32,
    filter: FilterSettings,
    lfo: LfoSettings,
    reverb_send: f32,
    velocity_curve: VelocityCurve,
    source: VoiceSource<'a>,
    ignore_note_off: bool,
}

#[allow(clippy::too_many_arguments)]
fn start_voice<'a>(
    channel: usize,
    key: u8,
    velocity: u8,
    state: &ChannelState,
    bank: &'a InstrumentBank,
    options: &RenderOptions,
    voices: &mut Vec<Voice<'a>>,
    tails: &mut Vec<VoiceTail<'a>>,
    stats: &mut RenderStats,
    next_age: &mut u64,
) {
    let sample_rate = options.sample_rate;
    let render_rate = sample_rate as f64;
    if voices.len() >= options.max_voices {
        if let Some(index) = steal_voice_index(voices) {
            let stolen = voices.remove(index);
            tails.push(VoiceTail::new(stolen, render_rate));
            stats.voices_stolen += 1;
        }
    }

    let age = *next_age;
    *next_age = next_age.wrapping_add(1);
    let seed = age
        .wrapping_mul(0x9E37_79B9_7F4A_7C15)
        ^ ((key as u64) << 32)
        ^ ((channel as u64) << 8)
        ^ 0x5EED_1234_5678_9ABC;

    let oscillator_setup = |preset: crate::synth::SynthPreset| -> VoiceSetup<'a> {
        let base_freq = 440.0_f64 * 2.0_f64.powf((key as f64 - 69.0) / 12.0);
        let increment = oscillator::effective_increment(base_freq / render_rate);
        let table = oscillator::table(preset.waveform, base_freq / render_rate);
        VoiceSetup {
            adsr: preset.adsr,
            envelope_curve: preset.envelope_curve,
            gain: preset.gain,
            pan: preset.pan,
            filter: preset.filter,
            lfo: preset.lfo,
            reverb_send: preset.reverb_send,
            velocity_curve: preset.velocity_curve,
            source: VoiceSource::Oscillator {
                waveform: preset.waveform,
                phase: 0.0,
                base_freq,
                increment,
                render_rate,
                table,
                noise: NoiseRng::new(seed),
            },
            ignore_note_off: false,
        }
    };

    let setup = if channel == 9 {
        if let Some(pad) = bank.drum_kit().pad(key) {
            let instrument = &pad.instrument;
            let base_rate = instrument.sample.sample_rate() as f64 / render_rate;
            VoiceSetup {
                adsr: instrument.adsr,
                envelope_curve: instrument.envelope_curve,
                gain: instrument.gain,
                pan: instrument.pan,
                filter: instrument.filter,
                lfo: LfoSettings {
                    depth_semitones: 0.0,
                    ..LfoSettings::default()
                },
                reverb_send: instrument.reverb_send,
                velocity_curve: instrument.velocity_curve,
                source: VoiceSource::Sample {
                    instrument,
                    position: 0.0,
                    base_rate,
                    rate: base_rate,
                },
                ignore_note_off: true,
            }
        } else {
            oscillator_setup(bank.percussion())
        }
    } else if let Some(instrument) = bank.samples().layer_for(state.program, key, velocity) {
        let base_rate = 2.0_f64.powf((key as f64 - instrument.root_key as f64) / 12.0)
            * (instrument.sample.sample_rate() as f64 / render_rate);
        VoiceSetup {
            adsr: instrument.adsr,
            envelope_curve: instrument.envelope_curve,
            gain: instrument.gain,
            pan: instrument.pan,
            filter: instrument.filter,
            lfo: LfoSettings {
                depth_semitones: 0.0,
                ..LfoSettings::default()
            },
            reverb_send: instrument.reverb_send,
            velocity_curve: instrument.velocity_curve,
            source: VoiceSource::Sample {
                instrument,
                position: 0.0,
                base_rate,
                rate: base_rate,
            },
            ignore_note_off: false,
        }
    } else {
        oscillator_setup(bank.program(state.program))
    };

    let velocity_gain = setup.velocity_curve.gain(velocity);
    let mut voice = Voice {
        channel,
        key,
        age,
        base_gain: velocity_gain * setup.gain,
        pan_offset: setup.pan,
        gain_left: 0.0,
        gain_right: 0.0,
        envelope: Envelope::new_with_curve(&setup.adsr, sample_rate, setup.envelope_curve),
        sustained: false,
        exhausted: false,
        source: setup.source,
        filter: VoiceFilter::new(setup.filter),
        lfo: setup.lfo,
        lfo_phase: 0.0,
        lfo_elapsed: 0.0,
        pitch_multiplier: 1.0,
        mod_wheel: 0.0,
        vibrato_depth: 0.0,
        vibrato_active: false,
        reverb_send: setup.reverb_send,
        ignore_note_off: setup.ignore_note_off,
    };
    voice.apply_channel(state);
    voices.push(voice);
    stats.notes_started += 1;
}

#[allow(clippy::too_many_arguments)]
fn handle_message<'a>(
    message: ChannelMessage,
    channels: &mut [ChannelState; 16],
    voices: &mut Vec<Voice<'a>>,
    tails: &mut Vec<VoiceTail<'a>>,
    bank: &'a InstrumentBank,
    options: &RenderOptions,
    stats: &mut RenderStats,
    next_age: &mut u64,
) {
    let channel = message.channel() as usize;
    let mut state = channels[channel];

    match message {
        ChannelMessage::NoteOn {
            key, velocity, ..
        } => {
            if velocity == 0 {
                // Defensive: manually constructed files may contain this.
                for voice in voices.iter_mut() {
                    if voice.channel == channel && voice.key == key {
                        release_voice(voice, &state);
                    }
                }
            } else {
                start_voice(
                    channel,
                    key,
                    velocity,
                    &state,
                    bank,
                    options,
                    voices,
                    tails,
                    stats,
                    next_age,
                );
            }
        }
        ChannelMessage::NoteOff { key, .. } => {
            for voice in voices.iter_mut() {
                if voice.channel == channel && voice.key == key {
                    release_voice(voice, &state);
                }
            }
        }
        ChannelMessage::ProgramChange { program, .. } => {
            state.program = program;
        }
        ChannelMessage::ControlChange {
            controller, value, ..
        } => match controller {
            1 => {
                state.mod_wheel = value as f32 / 127.0;
                for voice in voices.iter_mut().filter(|v| v.channel == channel) {
                    voice.apply_channel(&state);
                }
            }
            6 => {
                state.rpn_data_msb = value;
                apply_rpn(&mut state);
                for voice in voices.iter_mut().filter(|v| v.channel == channel) {
                    voice.apply_channel(&state);
                }
            }
            38 => {
                state.rpn_data_lsb = value;
                apply_rpn(&mut state);
                for voice in voices.iter_mut().filter(|v| v.channel == channel) {
                    voice.apply_channel(&state);
                }
            }
            7 => {
                state.volume = options.volume_curve.apply(value as f32 / 127.0);
                for voice in voices.iter_mut().filter(|v| v.channel == channel) {
                    voice.apply_channel(&state);
                }
            }
            10 => {
                state.pan = controller_pan(value);
                for voice in voices.iter_mut().filter(|v| v.channel == channel) {
                    voice.apply_channel(&state);
                }
            }
            11 => {
                state.expression = options.expression_curve.apply(value as f32 / 127.0);
                for voice in voices.iter_mut().filter(|v| v.channel == channel) {
                    voice.apply_channel(&state);
                }
            }
            64 => {
                state.sustain = value >= 64;
                if !state.sustain {
                    for voice in voices.iter_mut() {
                        if voice.channel == channel && voice.sustained {
                            voice.sustained = false;
                            voice.release();
                        }
                    }
                }
            }
            100 => {
                state.rpn_lsb = value;
            }
            101 => {
                state.rpn_msb = value;
            }
            121 => {
                // Reset All Controllers: expression, pitch bend, mod wheel,
                // sustain and RPN selection; volume, pan, tuning and bend range
                // are intentionally unchanged (GM behaviour).
                state.expression = options.expression_curve.apply(1.0);
                state.pitch_bend = 8192;
                state.mod_wheel = 0.0;
                state.rpn_msb = 127;
                state.rpn_lsb = 127;
                state.sustain = false;
                for voice in voices.iter_mut().filter(|v| v.channel == channel) {
                    if voice.sustained {
                        voice.sustained = false;
                        voice.release();
                    }
                    voice.apply_channel(&state);
                }
            }
            123 => {
                // All Notes Off; voices held by the sustain pedal are released
                // when the pedal goes up. One-shot drum pads ring out naturally.
                for voice in voices.iter_mut() {
                    if voice.channel == channel
                        && !voice.ignore_note_off
                        && !voice.envelope.is_releasing()
                    {
                        if state.sustain {
                            voice.sustained = true;
                        } else {
                            voice.release();
                        }
                    }
                }
            }
            _ => {}
        },
        ChannelMessage::PitchBend { value, .. } => {
            state.pitch_bend = value;
            for voice in voices.iter_mut().filter(|v| v.channel == channel) {
                voice.apply_channel(&state);
            }
        }
        ChannelMessage::PolyPressure { .. } | ChannelMessage::ChannelPressure { .. } => {}
    }

    channels[channel] = state;
}

fn release_voice(voice: &mut Voice<'_>, state: &ChannelState) {
    if voice.ignore_note_off || voice.envelope.is_releasing() || voice.sustained {
        return;
    }
    if state.sustain {
        voice.sustained = true;
    } else {
        voice.envelope.note_off();
    }
}

// ---------------------------------------------------------------------------
// Public rendering API
// ---------------------------------------------------------------------------

/// Renders an SMF to a stereo `f32` buffer (no limiter, no clipping).
///
/// The output length is `frame_at(last_channel_event) + round(tail_seconds ×
/// sample_rate)`. An SMF without channel events produces an empty stereo
/// buffer at the requested sample rate. Polyphony is capped by
/// `options.max_voices`.
pub fn render_smf(smf: &Smf, bank: &InstrumentBank, options: &RenderOptions) -> Result<AudioBuffer> {
    let (buffer, _) = render_smf_with_stats(smf, bank, options)?;
    Ok(buffer)
}

/// Like [`render_smf`], also returning note/voice statistics.
pub fn render_smf_with_stats(
    smf: &Smf,
    bank: &InstrumentBank,
    options: &RenderOptions,
) -> Result<(AudioBuffer, RenderStats)> {
    options.validate()?;
    let tempo = smf.tempo_map()?;
    let events = smf.channel_events();
    for event in &events {
        event.message.validate()?;
    }
    if events.is_empty() {
        return Ok((
            AudioBuffer::new(options.sample_rate, 2, Vec::new())?,
            RenderStats::default(),
        ));
    }

    let last_tick = events.last().expect("events is non-empty").tick;
    let end_frame = tempo.frame_at_tick(last_tick, options.sample_rate);
    let tail_wide = (options.tail_seconds as f64 * options.sample_rate as f64).round();
    if !tail_wide.is_finite() || tail_wide < 0.0 || tail_wide > u64::MAX as f64 {
        return Err(AudioError::TooLarge(
            "render tail length does not fit in memory".into(),
        ));
    }
    let total_frames_u64 = end_frame
        .checked_add(tail_wide as u64)
        .ok_or_else(|| AudioError::TooLarge("render length overflow".into()))?;
    let total_frames = usize::try_from(total_frames_u64)
        .map_err(|_| AudioError::TooLarge("render length does not fit in memory".into()))?;
    let sample_count = total_frames
        .checked_mul(2)
        .ok_or_else(|| AudioError::TooLarge("render sample count overflow".into()))?;
    let mut out: Vec<f32> = Vec::new();
    out.try_reserve_exact(sample_count).map_err(|_| {
        AudioError::TooLarge(format!(
            "cannot allocate {sample_count} f32 samples for the MIDI render"
        ))
    })?;
    out.resize(sample_count, 0.0);

    // Event frames are non-decreasing because tick order is sorted and the
    // tempo map is monotonic; equal frames keep the original event order.
    let mut timed: Vec<(u64, ChannelMessage)> = Vec::with_capacity(events.len());
    for event in &events {
        timed.push((
            tempo.frame_at_tick(event.tick, options.sample_rate),
            event.message,
        ));
    }

    let mut channels = [ChannelState::default(); 16];
    let mut voices: Vec<Voice<'_>> = Vec::with_capacity(options.max_voices);
    let mut tails: Vec<VoiceTail<'_>> = Vec::new();
    let mut stats = RenderStats::default();
    let mut next_age = 0_u64;
    let mut event_index = 0_usize;
    let render_rate = options.sample_rate as f64;
    let gain = options.gain as f64;
    let mut peak_active = 0_usize;
    let mut reverb = if options.reverb.mix > 0.0 {
        Some(StereoReverb::new(options.sample_rate, options.reverb))
    } else {
        None
    };
    let reverb_active = reverb.is_some();
    let mut loudness = LoudnessMeter::new(options.sample_rate, 2);
    let mut sample_peak = 0.0_f32;

    for frame in 0..total_frames {
        let frame_u64 = frame as u64;
        while event_index < timed.len() && timed[event_index].0 == frame_u64 {
            let message = timed[event_index].1;
            handle_message(
                message,
                &mut channels,
                &mut voices,
                &mut tails,
                bank,
                options,
                &mut stats,
                &mut next_age,
            );
            event_index += 1;
        }

        let mut left = 0.0_f64;
        let mut right = 0.0_f64;
        let mut send_left = 0.0_f64;
        let mut send_right = 0.0_f64;
        if reverb_active {
            for voice in voices.iter_mut() {
                if let Some((voice_left, voice_right)) = voice.render(render_rate) {
                    left += voice_left;
                    right += voice_right;
                    let send = voice.reverb_send as f64;
                    send_left += voice_left * send;
                    send_right += voice_right * send;
                }
            }
            voices.retain(|voice| !voice.finished());
            for tail in tails.iter_mut() {
                if let Some((tail_left, tail_right)) = tail.render(render_rate) {
                    left += tail_left;
                    right += tail_right;
                    let send = tail.voice.reverb_send as f64;
                    send_left += tail_left * send;
                    send_right += tail_right * send;
                }
            }
            tails.retain(|tail| !tail.voice.finished() && tail.gain > 0.0);
        } else {
            for voice in voices.iter_mut() {
                if let Some((voice_left, voice_right)) = voice.render(render_rate) {
                    left += voice_left;
                    right += voice_right;
                }
            }
            voices.retain(|voice| !voice.finished());
            if !tails.is_empty() {
                for tail in tails.iter_mut() {
                    if let Some((tail_left, tail_right)) = tail.render(render_rate) {
                        left += tail_left;
                        right += tail_right;
                    }
                }
                tails.retain(|tail| !tail.voice.finished() && tail.gain > 0.0);
            }
        }
        peak_active = peak_active.max(voices.len());

        if let Some(reverb) = reverb.as_mut() {
            let (wet_left, wet_right) = reverb.process(send_left, send_right);
            left += wet_left;
            right += wet_right;
        }

        let out_index = frame * 2;
        let out_left = (left * gain) as f32;
        let out_right = (right * gain) as f32;
        out[out_index] = out_left;
        out[out_index + 1] = out_right;
        sample_peak = sample_peak.max(out_left.abs()).max(out_right.abs());
        loudness.process_frame(out_left, out_right);
    }

    stats.peak_active_voices = peak_active;
    stats.sample_peak = sample_peak;
    stats.integrated_lufs = loudness.finish();
    let buffer = AudioBuffer::new(options.sample_rate, 2, out)?;
    Ok((buffer, stats))
}

/// Renders an SMF and returns a finished WAV byte vector.
///
/// Pipeline: [`render_smf`] → [`Limiter::process`] (gain 1.0, limiter ceiling
/// and timings from `limiter`) → [`encode_wav`] with `format` and `dither`.
pub fn render_smf_to_wav(
    smf: &Smf,
    bank: &InstrumentBank,
    options: &RenderOptions,
    format: SampleFormat,
    limiter: &Limiter,
    dither: Dither,
) -> Result<Vec<u8>> {
    let rendered = render_smf(smf, bank, options)?;
    let mastered = limiter.process(&rendered, 1.0)?;
    encode_wav(
        &mastered,
        format,
        WavWriteOptions {
            dither,
        },
    )
}

/// Renders an SMF to WAV using the recommended safe master chain
/// ([`Limiter::safe_master`]: ceiling 0.95, 5 ms look-ahead, 50 ms release,
/// 4x true-peak protection). Equivalent to [`render_smf_to_wav`] with that
/// limiter and `Dither::None`.
pub fn render_smf_to_wav_mastered(
    smf: &Smf,
    bank: &InstrumentBank,
    options: &RenderOptions,
    format: SampleFormat,
    dither: Dither,
) -> Result<Vec<u8>> {
    let limiter = Limiter::safe_master();
    render_smf_to_wav(smf, bank, options, format, &limiter, dither)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::midi::smf::{ChannelMessage, SmfEvent, SmfTrack};
    use crate::synth::{Adsr, SynthPreset};
    use crate::wav::read_wav;

    fn smf0(ppqn: u16, events: Vec<(u64, SmfEvent)>) -> Smf {
        let mut smf = Smf::new(0, ppqn).unwrap();
        smf.tracks.push(SmfTrack { events: events.into_iter().map(|(t, e)| crate::midi::smf::TrackEvent::new(t, e)).collect() });
        smf
    }

    fn note_on(tick: u64, channel: u8, key: u8, velocity: u8) -> (u64, SmfEvent) {
        (
            tick,
            SmfEvent::Channel(ChannelMessage::NoteOn {
                channel,
                key,
                velocity,
            }),
        )
    }

    fn note_off(tick: u64, channel: u8, key: u8) -> (u64, SmfEvent) {
        (
            tick,
            SmfEvent::Channel(ChannelMessage::NoteOff {
                channel,
                key,
                velocity: 0,
            }),
        )
    }

    fn cc(tick: u64, channel: u8, controller: u8, value: u8) -> (u64, SmfEvent) {
        (
            tick,
            SmfEvent::Channel(ChannelMessage::ControlChange {
                channel,
                controller,
                value,
            }),
        )
    }

    fn simple_bank() -> InstrumentBank {
        // A pure sine with instant attack/decay=0/sustain=1/release=0 makes
        // expected sample values easy to inspect.
        let preset = SynthPreset::new(
            Waveform::Sine,
            Adsr::new(0.0, 0.0, 1.0, 0.0).unwrap(),
            1.0,
            0.0,
        )
        .unwrap();
        InstrumentBank::new().with_program(0, preset).unwrap()
    }

    fn assert_close(a: f32, b: f32, tol: f32) {
        assert!((a - b).abs() <= tol, "expected {b}, got {a} (tol {tol})");
    }

    #[test]
    fn empty_smf_renders_empty_stereo_buffer() {
        let smf = Smf::new(0, 480).unwrap();
        let bank = InstrumentBank::default();
        let out = render_smf(&smf, &bank, &RenderOptions::default()).unwrap();
        assert!(out.is_empty());
        assert_eq!(out.channels(), 2);
        assert_eq!(out.sample_rate(), 48_000);
        let (_, stats) = render_smf_with_stats(&smf, &bank, &RenderOptions::default()).unwrap();
        assert_eq!(stats, RenderStats::default());
    }

    #[test]
    fn single_sine_note_has_expected_onset_and_pan() {
        // 1760 Hz render rate, PPQN 120, default 120 BPM: 240 ticks = two
        // quarters = 1.0 s = 1760 frames. 440 Hz has a 4-frame period at
        // 1760 Hz, so frame 1 is exactly the first sine peak.
        let smf = smf0(120, vec![note_on(0, 0, 69, 127), note_off(240, 0, 69)]); // 0..1760 frames
        let bank = simple_bank();
        let options = RenderOptions {
            sample_rate: 1760,
            tail_seconds: 0.25, // 440 frames
            ..RenderOptions::default()
        };
        let (out, stats) = render_smf_with_stats(&smf, &bank, &options).unwrap();
        assert_eq!(stats.notes_started, 1);
        assert_eq!(stats.voices_stolen, 0);
        assert_eq!(stats.peak_active_voices, 1);
        assert_eq!(out.frames(), 1760 + 440); // 1.0 s + 0.25 s tail
        assert_eq!(out.channels(), 2);

        // A4 = 440 Hz at 1760 Hz has a 4-frame period: frame 1 is the peak.
        // Attack=0, center pan => equal-power 1/sqrt(2) per channel.
        let expected = std::f32::consts::FRAC_1_SQRT_2;
        assert_close(out.samples()[2], expected, 1e-4);
        assert_close(out.samples()[3], expected, 1e-4);
        // Note off at tick 240 = frame 1760 begins right after the last sounding
        // sample (release=0), so the tail is silent.
        for &v in &out.samples()[1760 * 2..] {
            assert_eq!(v, 0.0);
        }
        assert!(out.peak() <= 1.0);
    }

    #[test]
    fn note_off_starts_release_at_the_right_frame() {
        // 1 kHz rate, PPQN 60, 60 BPM? Use tempo 250000 => 1 quarter=0.25 s;
        // PPQN 60 -> 1 tick = 1/240 s; at 1000 Hz -> 4.1667 frames not integer.
        // Choose PPQN 60, tempo 600000 => 1 quarter = 0.6 s => 1 tick = 0.01 s;
        // at 1000 Hz 1 tick = 10 frames.
        let mut smf = smf0(
            60,
            vec![
                (
                    0,
                    SmfEvent::Tempo {
                        microseconds_per_quarter: 600_000,
                    },
                ),
                note_on(0, 0, 69, 127),
                note_off(100, 0, 69), // frame 1000
            ],
        );
        let _ = &mut smf;
        let preset = SynthPreset::new(
            Waveform::Sine,
            Adsr::new(0.0, 0.0, 1.0, 0.01).unwrap(), // release slope: 1.0 -> 0 in 10 frames at 1 kHz
            1.0,
            0.0,
        )
        .unwrap();
        let bank = InstrumentBank::new().with_program(0, preset).unwrap();
        let options = RenderOptions {
            sample_rate: 1000,
            tail_seconds: 0.05,
            ..RenderOptions::default()
        };
        let out = render_smf(&smf, &bank, &options).unwrap();
        assert_eq!(out.frames(), 1000 + 50);
        // Before note off there is signal; after release completes (10 frames)
        // the output is silent. At frame 1000 the envelope decremented by 0.1
        // before rendering, and the sine is at phase 0 (440 Hz at 1000 Hz, 1000
        // frames = 440 cycles), so the frame at 1000 is zero anyway; inspect
        // the following frames for a decaying non-zero envelope and the final
        // silence after frame 1010.
        // Frame 400 happens to be a zero crossing of the 440 Hz sine at 1 kHz,
        // so check a window of frames instead of a single sample.
        let before_off = out.samples()[390 * 2..410 * 2]
            .iter()
            .fold(0.0_f32, |m, v| m.max(v.abs()));
        assert!(before_off > 0.5, "note should be sounding before release, peak {before_off}");
        let tail_energy: f32 = out.samples()[(1001 * 2)..(1010 * 2)]
            .iter()
            .map(|v| v.abs())
            .sum();
        assert!(tail_energy > 0.0, "release tail should contain signal");
        for &v in &out.samples()[(1010 * 2)..] {
            assert_eq!(v, 0.0, "release should finish by frame 1010");
        }
    }

    #[test]
    fn sustain_pedal_delays_release_until_pedal_up() {
        // 1 tick = 10 frames at 1 kHz with PPQN 60, tempo 600000 µs/quarter.
        let smf = smf0(
            60,
            vec![
                (
                    0,
                    SmfEvent::Tempo {
                        microseconds_per_quarter: 600_000,
                    },
                ),
                cc(0, 0, 64, 127),   // sustain on at frame 0
                note_on(0, 0, 69, 127),
                note_off(20, 0, 69), // frame 200, held by pedal
                cc(50, 0, 64, 0),    // pedal up at frame 500 -> release starts
            ],
        );
        let preset = SynthPreset::new(
            Waveform::Sine,
            Adsr::new(0.0, 0.0, 1.0, 0.01).unwrap(), // release 10 frames
            1.0,
            0.0,
        )
        .unwrap();
        let bank = InstrumentBank::new().with_program(0, preset).unwrap();
        let options = RenderOptions {
            sample_rate: 1000,
            tail_seconds: 0.02, // 20 frames
            ..RenderOptions::default()
        };
        let out = render_smf(&smf, &bank, &options).unwrap();
        assert_eq!(out.frames(), 500 + 20);
        // Still sounding after the Note Off because the pedal is down.
        let between = out.samples()[(205 * 2)..(495 * 2)]
            .iter()
            .fold(0.0_f32, |m, v| m.max(v.abs()));
        assert!(between > 0.5, "pedal should keep the note sounding, peak {between}");
        // After pedal up at frame 500 plus 10-frame release, silence.
        for &v in &out.samples()[(510 * 2)..] {
            assert_eq!(v, 0.0, "note should be released after pedal up + release");
        }
    }

    #[test]
    fn polyphony_is_capped_and_oldest_voice_is_stolen() {
        // 25 simultaneous notes at tick 0 with max_voices 24 -> 1 stolen.
        let mut events = Vec::new();
        for key in 40..65_u8 {
            events.push(note_on(0, 0, key, 100));
        }
        let smf = smf0(480, events);
        let bank = InstrumentBank::default();
        let options = RenderOptions {
            max_voices: 24,
            tail_seconds: 0.05,
            ..RenderOptions::default()
        };
        let (out, stats) = render_smf_with_stats(&smf, &bank, &options).unwrap();
        assert_eq!(stats.notes_started, 25);
        assert_eq!(stats.voices_stolen, 1);
        assert!(stats.peak_active_voices <= 24);
        assert_eq!(stats.peak_active_voices, 24);
        assert!(out.peak() > 0.0);
        // The raw mix keeps headroom and is not clipped; 24 coherent voices
        // can sum well above full scale, the limiter handles that later.
        assert!(out.peak() < 30.0);

        // Lower limit works too and gives deterministic stats.
        let small = RenderOptions {
            max_voices: 3,
            tail_seconds: 0.02,
            ..RenderOptions::default()
        };
        let (_, small_stats) = render_smf_with_stats(&smf, &bank, &small).unwrap();
        assert_eq!(small_stats.notes_started, 25);
        assert_eq!(small_stats.voices_stolen, 22);
        assert_eq!(small_stats.peak_active_voices, 3);
    }

    #[test]
    fn releasing_voices_are_stolen_before_held_voices() {
        // With max_voices=2: key 60 held, key 64 held, key 64 released, then
        // key 67 starts -> should steal the releasing key 64, not the held 60.
        let smf = smf0(
            480,
            vec![
                note_on(0, 0, 60, 120),
                note_on(0, 0, 64, 120),
                note_off(1, 0, 64),
                note_on(2, 0, 67, 120),
            ],
        );
        let preset = SynthPreset::new(
            Waveform::Sine,
            Adsr::new(0.0, 0.0, 1.0, 2.0).unwrap(), // very slow release so key 64 is releasing
            1.0,
            0.0,
        )
        .unwrap();
        let bank = InstrumentBank::new().with_program(0, preset).unwrap();
        let options = RenderOptions {
            sample_rate: 4800,
            max_voices: 2,
            tail_seconds: 0.01,
            ..RenderOptions::default()
        };
        let (_, stats) = render_smf_with_stats(&smf, &bank, &options).unwrap();
        assert_eq!(stats.notes_started, 3);
        assert_eq!(stats.voices_stolen, 1);
        assert_eq!(stats.peak_active_voices, 2);
    }

    #[test]
    fn stolen_voice_fades_out_over_three_milliseconds_without_a_click() {
        // 1 ms per tick at 48 kHz = 48 frames per tick (PPQN 60, 60 ms quarter).
        let tempo = SmfEvent::Tempo {
            microseconds_per_quarter: 60_000,
        };
        let preset = SynthPreset::new(
            Waveform::Sine,
            Adsr::new(0.0, 0.0, 1.0, 0.0).unwrap(),
            1.0,
            -1.0, // hard left: one channel to inspect
        )
        .unwrap();
        let bank = InstrumentBank::new().with_program(0, preset).unwrap();
        let options = RenderOptions {
            sample_rate: 48_000,
            max_voices: 1,
            tail_seconds: 0.05,
            ..RenderOptions::default()
        };
        let full = smf0(
            60,
            vec![
                (0, tempo),
                note_on(0, 0, 57, 127),  // A held
                note_on(10, 0, 69, 127), // B steals A at frame 480
                note_off(20, 0, 69),
                note_off(30, 0, 57),
            ],
        );
        let (out, stats) = render_smf_with_stats(&full, &bank, &options).unwrap();
        assert_eq!(stats.notes_started, 2);
        assert_eq!(stats.voices_stolen, 1);
        // The fading tail is not an active voice.
        assert_eq!(stats.peak_active_voices, 1);

        let only_a = smf0(60, vec![(0, tempo), note_on(0, 0, 57, 127), note_off(30, 0, 57)]);
        let only_b = smf0(60, vec![(0, tempo), note_on(10, 0, 69, 127), note_off(20, 0, 69)]);
        let ref_a = render_smf(&only_a, &bank, &options).unwrap();
        let ref_b = render_smf(&only_b, &bank, &options).unwrap();
        let steal_frame = 480_usize;
        let fade_frames = (VOICE_STEAL_FADE_SECONDS as f64 * 48_000.0).round() as usize;
        assert_eq!(fade_frames, 144);

        // Before the steal the output is exactly A.
        for frame in 0..steal_frame {
            assert_eq!(out.samples()[frame * 2], ref_a.samples()[frame * 2]);
        }
        // During the 3 ms fade, B plays normally while A continues with a
        // linearly decreasing gain (143/144 .. 1/144), then disappears.
        let mut had_tail = false;
        for offset in 0..fade_frames {
            let frame = steal_frame + offset;
            let fade = (fade_frames - 1 - offset) as f32 / fade_frames as f32;
            let expected = ref_a.samples()[frame * 2] * fade + ref_b.samples()[frame * 2];
            let actual = out.samples()[frame * 2];
            assert_close(actual, expected, 1e-5);
            if (actual - ref_b.samples()[frame * 2]).abs() > 0.05 {
                had_tail = true;
            }
        }
        assert!(had_tail, "the stolen voice must remain audible while fading");
        // After the fade only B remains, sample for sample.
        for frame in (steal_frame + fade_frames)..=960 {
            assert_eq!(
                out.samples()[frame * 2],
                ref_b.samples()[frame * 2],
                "tail should be gone at frame {frame}"
            );
        }
        // Right channel is silent (hard-left pan) for the whole render.
        assert!(out.samples().iter().skip(1).step_by(2).all(|&v| v == 0.0));
    }

    #[test]
    fn tempo_change_and_format1_tracks_affect_event_timing() {
        // Format 1: tempo track + channel track (channel events not sorted in memory).
        let mut smf = Smf::new(1, 60).unwrap();
        smf.tracks.push(SmfTrack {
            events: vec![
                crate::midi::smf::TrackEvent::new(
                    0,
                    SmfEvent::Tempo {
                        microseconds_per_quarter: 600_000, // 0.6 s / quarter = 10 ms / tick
                    },
                ),
                crate::midi::smf::TrackEvent::new(
                    50,
                    SmfEvent::Tempo {
                        microseconds_per_quarter: 1_200_000, // from tick 50: 20 ms / tick
                    },
                ),
            ],
        });
        smf.tracks.push(SmfTrack {
            events: vec![
                crate::midi::smf::TrackEvent::new(
                    100,
                    note_off(100, 0, 69).1,
                ),
                crate::midi::smf::TrackEvent::new(0, note_on(0, 0, 69, 127).1),
            ],
        });
        let preset = SynthPreset::new(
            Waveform::Sine,
            Adsr::new(0.0, 0.0, 1.0, 0.0).unwrap(),
            1.0,
            0.0,
        )
        .unwrap();
        let bank = InstrumentBank::new().with_program(0, preset).unwrap();
        let options = RenderOptions {
            sample_rate: 1000,
            tail_seconds: 0.05,
            ..RenderOptions::default()
        };
        let out = render_smf(&smf, &bank, &options).unwrap();
        // tick 0 = frame 0; tick 50 = 0.5 s = 500 frames; tick 100 = 0.5 + 1.0 = 1.5 s = 1500 frames.
        // With release=0, frames 0..1500 sound (last sounding frame 1499), tail silent.
        assert_eq!(out.frames(), 1500 + 50);
        assert!(out.samples()[1490 * 2].abs() > 0.1);
        for &v in &out.samples()[1500 * 2..] {
            assert_eq!(v, 0.0);
        }
    }

    #[test]
    fn program_change_cc_pitch_bend_and_reset_work() {
        // PPQN 60, tempo 60000 µs/quarter = 60 ms per quarter = 1 ms per tick;
        // at 1000 Hz one tick is exactly one frame.
        let tempo = SmfEvent::Tempo {
            microseconds_per_quarter: 60_000,
        };
        let square = SynthPreset::new(
            Waveform::Square,
            Adsr::new(0.0, 0.0, 1.0, 0.0).unwrap(),
            1.0,
            0.0,
        )
        .unwrap();
        let bank = InstrumentBank::new().with_program(1, square).unwrap();

        // Segment 1: program 1 (square), hard-left pan, volume 64, expression
        // 32 and a large pitch bend. Segment 2 starts after CC121 Reset All
        // Controllers: expression returns to 1.0 and pitch bend resets to
        // center, while volume and pan stay unchanged.
        let smf = smf0(
            60,
            vec![
                (0, tempo),
                (
                    0,
                    SmfEvent::Channel(ChannelMessage::ProgramChange {
                        channel: 0,
                        program: 1,
                    }),
                ),
                cc(0, 0, 10, 0),  // hard left
                cc(0, 0, 7, 64),  // volume 64/127
                cc(0, 0, 11, 32), // expression 32/127
                (
                    0,
                    SmfEvent::Channel(ChannelMessage::PitchBend {
                        channel: 0,
                        value: 16_383,
                    }),
                ),
                note_on(0, 0, 57, 127),
                note_off(100, 0, 57),
                cc(120, 0, 121, 0), // reset all controllers
                note_on(120, 0, 57, 127),
                note_off(160, 0, 57),
            ],
        );
        let options = RenderOptions {
            sample_rate: 1000,
            tail_seconds: 0.010, // 10 frames
            ..RenderOptions::default()
        };
        let out = render_smf(&smf, &bank, &options).unwrap();
        assert_eq!(out.frames(), 160 + 10);
        let left = |frame: usize| out.samples()[frame * 2];
        let right = |frame: usize| out.samples()[frame * 2 + 1];

        // Reference renders (same square preset, instant ADSR): one note with
        // explicit controller values. Comparing against these references checks
        // amplitude scaling and CC121 independently of the waveform shape.
        let render_ref = |volume: u8, expression: u8, bend: Option<u16>, pan: u8, ticks: u64| {
            let mut events = vec![
                (0, tempo),
                (
                    0,
                    SmfEvent::Channel(ChannelMessage::ProgramChange {
                        channel: 0,
                        program: 1,
                    }),
                ),
                cc(0, 0, 10, pan),
                cc(0, 0, 7, volume),
                cc(0, 0, 11, expression),
            ];
            if let Some(value) = bend {
                events.push((
                    0,
                    SmfEvent::Channel(ChannelMessage::PitchBend {
                        channel: 0,
                        value,
                    }),
                ));
            }
            events.push(note_on(0, 0, 57, 127));
            events.push(note_off(ticks, 0, 57));
            render_smf(&smf0(60, events), &bank, &options).unwrap()
        };
        let full_bend = render_ref(127, 127, Some(16_383), 0, 100);
        let full_plain = render_ref(127, 127, None, 0, 100);
        let scaled_bend = render_ref(64, 32, Some(16_383), 0, 100);
        let scaled_plain = render_ref(64, 127, None, 0, 40);
        let peak = |buffer: &AudioBuffer, frames: usize| {
            (0..frames)
                .map(|f| buffer.samples()[f * 2].abs())
                .fold(0.0_f32, f32::max)
        };
        let expected1 = (64.0 / 127.0) * (32.0 / 127.0);
        let expected2 = 64.0 / 127.0;
        assert_close(peak(&scaled_bend, 100) / peak(&full_bend, 100), expected1, 1e-5);
        assert_close(peak(&scaled_plain, 40) / peak(&full_plain, 40), expected2, 1e-5);

        // Segment 1 (bend + volume 64 + expression 32) matches its reference
        // sample-for-sample; right channel is silent (hard-left pan).
        for frame in 0..100 {
            assert_close(left(frame), scaled_bend.samples()[frame * 2], 1e-5);
            assert_eq!(right(frame), 0.0, "hard-left pan should silence R at {frame}");
        }
        // Segment 2 after CC121: expression 1.0 and pitch bend 8192 restored;
        // volume 64/127 and hard-left pan preserved -> matches scaled_plain.
        for frame in 0..40 {
            assert_close(left(120 + frame), scaled_plain.samples()[frame * 2], 1e-5);
            assert_eq!(right(120 + frame), 0.0);
        }
        // Frames 100..119 after Note Off (release=0) and before the next note
        // are silent; the tail after the second Note Off is silent as well.
        for frame in 100..120 {
            assert_eq!(left(frame), 0.0);
            assert_eq!(right(frame), 0.0);
        }
        for &v in &out.samples()[160 * 2..] {
            assert_eq!(v, 0.0);
        }

        // Pitch bend: +2 semitones raises a sine from 440 Hz to ~493.9 Hz. With
        // 0.8 s of sound this adds ~43 cycles; compare positive zero crossings.
        let sine = SynthPreset::new(
            Waveform::Sine,
            Adsr::new(0.0, 0.0, 1.0, 0.0).unwrap(),
            1.0,
            0.0,
        )
        .unwrap();
        let bank = InstrumentBank::new().with_program(0, sine).unwrap();
        let make_bend = |bend: Option<u16>| {
            let mut events = vec![(0, tempo)];
            if let Some(value) = bend {
                events.push((
                    0,
                    SmfEvent::Channel(ChannelMessage::PitchBend {
                        channel: 0,
                        value,
                    }),
                ));
            }
            events.push(note_on(0, 0, 69, 127));
            events.push(note_off(800, 0, 69));
            smf0(60, events)
        };
        let render_left = |smf: &Smf| -> Vec<f32> {
            render_smf(smf, &bank, &options)
                .unwrap()
                .samples()
                .iter()
                .step_by(2)
                .copied()
                .take(800)
                .collect()
        };
        let crossings = |samples: &[f32]| {
            samples
                .windows(2)
                .filter(|w| w[0] <= 0.0 && w[1] > 0.0)
                .count()
        };
        let plain = crossings(&render_left(&make_bend(None)));
        let bent = crossings(&render_left(&make_bend(Some(16_383))));
        assert!(plain >= 340 && plain <= 360, "plain crossings {plain}");
        assert!(bent > plain + 30, "plain {plain}, bent {bent}");
    }

    #[test]
    fn active_voice_follows_cc7_and_all_notes_off_releases() {
        // PPQN 60, tempo 60000 => 1 tick = 1 ms = 1 frame at 1 kHz.
        let tempo = SmfEvent::Tempo {
            microseconds_per_quarter: 60_000,
        };
        let square = SynthPreset::new(
            Waveform::Square,
            Adsr::new(0.0, 0.0, 1.0, 0.0).unwrap(),
            1.0,
            0.0,
        )
        .unwrap();
        let bank = InstrumentBank::new().with_program(0, square).unwrap();
        let smf = smf0(
            60,
            vec![
                (0, tempo),
                cc(0, 0, 10, 0),  // hard left for a simple visible amplitude
                cc(0, 0, 7, 127),
                note_on(0, 0, 57, 127),
                cc(100, 0, 7, 0),   // volume 0 mutes the active note
                cc(120, 0, 7, 64),  // restores 64/127 on the still-held note
                cc(150, 0, 123, 0), // All Notes Off -> release=0 stops it immediately
            ],
        );
        let options = RenderOptions {
            sample_rate: 1000,
            tail_seconds: 0.01,
            ..RenderOptions::default()
        };
        let out = render_smf(&smf, &bank, &options).unwrap();
        assert_eq!(out.frames(), 150 + 10);
        let left = |frame: usize| out.samples()[frame * 2];

        // Reference: the same square note at full volume, hard left, held for
        // the whole 150 frames (envelope sustain=1). Band-limited waveform
        // shape does not matter because the actual output must match it
        // sample-for-sample before volume changes, and scaled by 64/127 after.
        let reference = smf0(
            60,
            vec![
                (0, tempo),
                cc(0, 0, 10, 0),
                cc(0, 0, 7, 127),
                note_on(0, 0, 57, 127),
                cc(150, 0, 123, 0),
            ],
        );
        let reference = render_smf(&reference, &bank, &options).unwrap();
        for frame in 0..100 {
            assert_close(left(frame), reference.samples()[frame * 2], 1e-5);
        }
        assert!(reference.peak() > 0.5);
        for frame in 100..120 {
            assert_eq!(left(frame), 0.0, "volume 0 must mute frame {frame}");
        }
        for frame in 120..150 {
            let expected = reference.samples()[frame * 2] * (64.0 / 127.0);
            assert_close(left(frame), expected, 1e-5);
        }
        for frame in 150..160 {
            assert_eq!(left(frame), 0.0, "All Notes Off with release=0 at {frame}");
        }
        assert!(out.samples().iter().skip(1).step_by(2).all(|&v| v == 0.0));
    }

    #[test]
    fn percussion_channel_and_noise_are_deterministic() {
        let smf = smf0(
            480,
            vec![
                note_on(0, 9, 36, 120),
                note_on(10, 9, 38, 90),
                note_off(20, 9, 36),
            ],
        );
        let bank = InstrumentBank::default();
        let options = RenderOptions {
            sample_rate: 8000,
            tail_seconds: 0.1,
            ..RenderOptions::default()
        };
        let a = render_smf(&smf, &bank, &options).unwrap();
        let b = render_smf(&smf, &bank, &options).unwrap();
        assert_eq!(a, b);
        assert!(a.peak() > 0.01);
    }

    #[test]
    fn sample_instrument_plays_at_root_and_pitched_and_loops() {
        // 4-frame mono sample at 4 kHz: [0.25, 0.5, 0.75, 1.0].
        let buffer = AudioBuffer::mono(4000, vec![0.25, 0.5, 0.75, 1.0]).unwrap();
        // Loop over the whole 4 frames, envelope sustained (no decay, sustain 1,
        // release 0). Root key 69 (A4); at 4 kHz render rate the root key plays
        // one sample per frame.
        let instrument = SampleInstrument::new(buffer, 69)
            .unwrap()
            .with_loop(0, 4)
            .unwrap()
            .with_adsr(Adsr::new(0.0, 0.0, 1.0, 0.0).unwrap())
            .unwrap()
            .with_pan(0.0)
            .unwrap();
        let bank = InstrumentBank::new().with_sample(0, instrument).unwrap();
        let smf = smf0(60, vec![note_on(0, 0, 69, 127), note_off(20, 0, 69)]);
        let options = RenderOptions {
            sample_rate: 4000,
            tail_seconds: 0.001, // 4 frames
            ..RenderOptions::default()
        };
        let out = render_smf(&smf, &bank, &options).unwrap();
        // 20 ticks at 120 BPM / 60 PPQN = 20/120 s = 166.67 ms -> 667 frames.
        let single_channel = |frame: usize| out.samples()[frame * 2];
        let center = std::f32::consts::FRAC_1_SQRT_2;
        for (frame, &expected) in [0.25_f32, 0.5, 0.75, 1.0, 0.25, 0.5, 0.75, 1.0]
            .iter()
            .enumerate()
        {
            assert_close(single_channel(frame), expected * center, 1e-6);
            assert_close(out.samples()[frame * 2 + 1], expected * center, 1e-6);
        }

        // Rendering at 8 kHz halves the playback step (0.5 source frames per
        // output frame) because the sample itself is 4 kHz: frame 0 -> 0.25,
        // frame 1 -> interpolated 0.375, frame 2 -> 0.5.
        let options8k = RenderOptions {
            sample_rate: 8000,
            tail_seconds: 0.001,
            ..RenderOptions::default()
        };
        let out8k = render_smf(&smf, &bank, &options8k).unwrap();
        assert_close(out8k.samples()[0], 0.25 * center, 1e-6);
        assert_close(out8k.samples()[2], 0.375 * center, 1e-6);
        assert_close(out8k.samples()[4], 0.5 * center, 1e-6);

        // An octave above root (key 81) doubles the playback step to 2 source
        // frames per output frame at 4 kHz: frame 0 -> 0.25, frame 1 -> 0.75.
        let smf_octave = smf0(60, vec![note_on(0, 0, 81, 127), note_off(1, 0, 81)]);
        let out_oct = render_smf(&smf_octave, &bank, &options).unwrap();
        assert_close(out_oct.samples()[0], 0.25 * center, 1e-6);
        assert_close(out_oct.samples()[2], 0.75 * center, 1e-6);
    }

    #[test]
    fn non_looped_sample_ends_and_frees_the_voice() {
        let buffer = AudioBuffer::mono(1000, vec![0.5; 10]).unwrap();
        let instrument = SampleInstrument::new(buffer, 69)
            .unwrap()
            .with_adsr(Adsr::new(0.0, 0.0, 1.0, 0.0).unwrap())
            .unwrap();
        let bank = InstrumentBank::new().with_sample(0, instrument).unwrap();
        // 1 tick = 1 frame at 1 kHz/PPQN 60/tempo 60000.
        let smf = smf0(
            60,
            vec![
                (
                    0,
                    SmfEvent::Tempo {
                        microseconds_per_quarter: 60_000,
                    },
                ),
                note_on(0, 0, 69, 127),
            ],
        );
        let options = RenderOptions {
            sample_rate: 1000,
            tail_seconds: 0.05,
            ..RenderOptions::default()
        };
        let out = render_smf(&smf, &bank, &options).unwrap();
        assert_eq!(out.frames(), 50);
        let center = std::f32::consts::FRAC_1_SQRT_2;
        // 3 ms at 1 kHz = 3 source frames of end fade, capped to the 10-frame
        // sample: frames 0..7 are full level, frame 8 is half, frame 9 fades
        // to zero, then the voice is freed.
        for frame in 0..8 {
            assert_close(out.samples()[frame * 2], 0.5 * center, 1e-6);
        }
        assert_close(out.samples()[8 * 2], 0.25 * center, 1e-6);
        assert_eq!(out.samples()[9 * 2], 0.0);
        for &v in &out.samples()[10 * 2..] {
            assert_eq!(v, 0.0, "sample should stop after its 10 frames");
        }
        assert_eq!(out.samples()[8 * 2 + 1], 0.25 * center);
    }

    #[test]
    fn render_options_and_manual_messages_are_validated() {
        let smf = smf0(60, vec![note_on(0, 0, 60, 100), note_off(10, 0, 60)]);
        let bank = InstrumentBank::default();
        for bad in [
            RenderOptions { sample_rate: 0, ..RenderOptions::default() },
            RenderOptions { max_voices: 0, ..RenderOptions::default() },
            RenderOptions { max_voices: 25, ..RenderOptions::default() },
            RenderOptions { tail_seconds: -0.1, ..RenderOptions::default() },
            RenderOptions { tail_seconds: f32::NAN, ..RenderOptions::default() },
            RenderOptions { tail_seconds: 61.0, ..RenderOptions::default() },
            RenderOptions { gain: -1.0, ..RenderOptions::default() },
            RenderOptions { gain: f32::INFINITY, ..RenderOptions::default() },
        ] {
            assert!(
                matches!(render_smf(&smf, &bank, &bad), Err(AudioError::InvalidArgument(_))),
                "expected rejection for {bad:?}"
            );
        }

        // Manual SMF with out-of-range MIDI data fails cleanly instead of panicking.
        let bad_msg = smf0(
            60,
            vec![(
                0,
                SmfEvent::Channel(ChannelMessage::NoteOn {
                    channel: 16,
                    key: 60,
                    velocity: 100,
                }),
            )],
        );
        assert!(matches!(
            render_smf(&bad_msg, &bank, &RenderOptions::default()),
            Err(AudioError::InvalidArgument(_))
        ));

        // Bad PPQN in a manually built SMF is rejected by the tempo map.
        let mut bad_ppqn = Smf::new(0, 60).unwrap();
        bad_ppqn.ppqn = 0;
        assert!(matches!(
            render_smf(&bad_ppqn, &bank, &RenderOptions::default()),
            Err(AudioError::InvalidArgument(_))
        ));
    }

    #[test]
    fn render_to_wav_all_formats_is_bounded_and_deterministic() {
        let smf = smf0(
            120,
            vec![
                note_on(0, 0, 60, 110),
                note_on(0, 0, 64, 110),
                note_on(0, 0, 67, 110),
                note_off(120, 0, 60),
                note_off(120, 0, 64),
                note_off(120, 0, 67),
            ],
        );
        let bank = InstrumentBank::default();
        let options = RenderOptions {
            sample_rate: 8000,
            tail_seconds: 0.05,
            ..RenderOptions::default()
        };
        let limiter = Limiter::new(0.95, 5.0, 50.0).unwrap();
        for format in SampleFormat::ALL {
            let a = render_smf_to_wav(&smf, &bank, &options, format, &limiter, Dither::None).unwrap();
            let b = render_smf_to_wav(&smf, &bank, &options, format, &limiter, Dither::None).unwrap();
            assert_eq!(a, b, "{format:?} not deterministic");
            let decoded = read_wav(a.as_slice()).unwrap();
            assert_eq!(decoded.sample_rate(), 8000);
            assert_eq!(decoded.channels(), 2);
            // 240 ticks at 120 BPM / 120 PPQN = 0.5 s = 4000 frames + 400 tail.
            assert_eq!(decoded.frames(), 4400);
            assert!(decoded.peak() > 0.05);
            let leeway = match format {
                SampleFormat::U8 => 0.5 / 127.0 + 1e-5,
                SampleFormat::I16 => 0.5 / 32_767.0 + 1e-5,
                SampleFormat::I32 => 0.5 / 2_147_483_647.0 + 1e-5,
                SampleFormat::F32 => 1e-5,
            };
            assert!(decoded.peak() <= 0.95 + leeway);
        }

        // Dither is deterministic per seed and varies across seeds.
        let d1 = render_smf_to_wav(&smf, &bank, &options, SampleFormat::I16, &limiter, Dither::Tpdf { seed: 1 }).unwrap();
        let d2 = render_smf_to_wav(&smf, &bank, &options, SampleFormat::I16, &limiter, Dither::Tpdf { seed: 1 }).unwrap();
        let d3 = render_smf_to_wav(&smf, &bank, &options, SampleFormat::I16, &limiter, Dither::Tpdf { seed: 2 }).unwrap();
        assert_eq!(d1, d2);
        assert_ne!(d1, d3);
    }
}
