//! Original 8-bit console-style APU renderer ("Dendy/NES-like" 2A03 character).
//!
//! This module is a compact, from-scratch software synthesizer inspired by the
//! publicly documented architecture of 8-bit console sound chips (two pulse
//! channels, a 32-step triangle channel, a 15-bit LFSR noise channel), used
//! by the `audio_lab` **8-bit** mode:
//!
//! - MIDI files are arranged and rendered as chiptune: low channels go to the
//!   triangle bass, the busiest melodic channels to pulse 1/2, drum channel 10
//!   to the noise channel;
//! - the built-in PS1-boot reference has a hand-written 8-bit arrangement
//!   ([`render_ps1_boot_chip`]) preserving the opening G→C sweep, the bell
//!   motif/cascade, the rising swoosh, low hits and the quartal finale;
//! - WAV files have no note data, so the lab uses a separate 8-bit DAC
//!   sample-hold path in [`crate::recode`] instead.
//!
//! Waveforms are intentionally naive (not band-limited) and the output goes
//! through a NES-like RC low-pass/high-pass pair; quantization to 8-bit U8
//! without dither happens in `recode`.  No code, tables or samples from
//! emulators/ROMs are used.  This is an *homage in character*, not a
//! cycle-exact 2A03 emulator.

use crate::buffer::AudioBuffer;
use crate::error::{AudioError, Result};
use crate::midi::{ChannelMessage, Smf};

/// Output rate of the chip renderer (mono signal duplicated to stereo).
pub const CHIP_SAMPLE_RATE: u32 = 48_000;
/// Length of the 8-bit PS1-boot arrangement in seconds (extended from 8.4 s
/// to 15.0 s in v0.2.0-alpha.6 to match the reworked full reference, which now
/// includes a coda with post-effects, echo answers and a longer fade-out).
pub const CHIP_PS1_BOOT_DURATION_SECONDS: f32 = 15.0;
const CHIP_PS1_BOOT_FRAMES: usize = 720_000;

const CPU_HZ: f64 = 1_789_773.0;

/// NES-like noise period table in CPU cycles per LFSR shift.
const NOISE_PERIODS: [f64; 16] = [
    4.0, 8.0, 16.0, 32.0, 64.0, 96.0, 128.0, 160.0, 202.0, 254.0, 380.0, 508.0, 762.0, 1016.0,
    2034.0, 4068.0,
];

#[inline]
fn smoothstep(x: f64) -> f64 {
    let x = x.clamp(0.0, 1.0);
    x * x * (3.0 - 2.0 * x)
}

#[inline]
fn midi_to_hz(key: f64) -> f64 {
    440.0 * 2.0_f64.powf((key - 69.0) / 12.0)
}

/// A monophonic pulse-channel note with optional pitch glide, decay and
/// delayed vibrato.
#[derive(Clone, Debug)]
struct PulseNote {
    start: f64,
    end: f64,
    freq: f64,
    freq_end: Option<f64>,
    glide_time: f64,
    vol: f32,
    duty: f64,
    decay_tau: f32,
    decay_floor: f32,
    vib_cents: f32,
    vib_hz: f32,
    vib_delay: f32,
}

impl PulseNote {
    fn new(start: f64, end: f64, freq: f64, vol: f32, duty: f64) -> Self {
        Self {
            start,
            end,
            freq,
            freq_end: None,
            glide_time: 0.0,
            vol,
            duty,
            decay_tau: 0.0,
            decay_floor: 1.0,
            vib_cents: 0.0,
            vib_hz: 5.5,
            vib_delay: 0.15,
        }
    }

    fn glide(mut self, to: f64, seconds: f64) -> Self {
        self.freq_end = Some(to);
        self.glide_time = seconds;
        self
    }

    fn decay(mut self, tau: f32, floor: f32) -> Self {
        self.decay_tau = tau;
        self.decay_floor = floor.clamp(0.0, 1.0);
        self
    }

    fn vibrato(mut self, cents: f32, hz: f32, delay: f32) -> Self {
        self.vib_cents = cents;
        self.vib_hz = hz;
        self.vib_delay = delay.max(0.0);
        self
    }
}

/// Triangle-channel note (no volume envelope, but an optional internal gain
/// and pitch glide).
#[derive(Clone, Debug)]
struct TriangleNote {
    start: f64,
    end: f64,
    freq: f64,
    freq_end: Option<f64>,
    glide_time: f64,
    amp: f32,
}

impl TriangleNote {
    fn new(start: f64, end: f64, freq: f64, amp: f32) -> Self {
        Self {
            start,
            end,
            freq,
            freq_end: None,
            glide_time: 0.0,
            amp,
        }
    }

    fn glide(mut self, to: f64, seconds: f64) -> Self {
        self.freq_end = Some(to);
        self.glide_time = seconds;
        self
    }
}

#[derive(Clone, Copy, Debug)]
enum NoiseEnvelope {
    /// Exponential thump/hiss decay with time constant `tau` seconds.
    Decay { tau: f32 },
    /// Reverse-cymbal-style rise over the whole duration, then a fast cut.
    Rise,
}

#[derive(Clone, Debug)]
struct NoiseHit {
    start: f64,
    duration: f64,
    period_start: f32,
    period_end: f32,
    vol_start: f32,
    vol_end: f32,
    envelope: NoiseEnvelope,
}

impl NoiseHit {
    fn decay(start: f64, tau: f32, period: f32, volume: f32) -> Self {
        Self {
            start,
            duration: tau.max(0.005) as f64 * 5.0,
            period_start: period,
            period_end: period,
            vol_start: volume,
            vol_end: 0.0,
            envelope: NoiseEnvelope::Decay { tau: tau.max(0.005) },
        }
    }

    fn rise(start: f64, duration: f64, period_start: f32, period_end: f32, volume: f32) -> Self {
        Self {
            start,
            duration: duration.max(0.02),
            period_start,
            period_end,
            vol_start: 0.04 * volume,
            vol_end: volume,
            envelope: NoiseEnvelope::Rise,
        }
    }
}

// ---------------------------------------------------------------------------
// Channel renderers
// ---------------------------------------------------------------------------

fn truncate_overlaps_pulse(notes: &mut Vec<PulseNote>) {
    notes.sort_by(|a, b| a.start.partial_cmp(&b.start).unwrap_or(std::cmp::Ordering::Equal));
    for i in 0..notes.len().saturating_sub(1) {
        let next_start = notes[i + 1].start;
        if notes[i].end > next_start {
            notes[i].end = next_start.max(notes[i].start + 0.002);
        }
    }
}

fn truncate_overlaps_triangle(notes: &mut Vec<TriangleNote>) {
    notes.sort_by(|a, b| a.start.partial_cmp(&b.start).unwrap_or(std::cmp::Ordering::Equal));
    for i in 0..notes.len().saturating_sub(1) {
        let next_start = notes[i + 1].start;
        if notes[i].end > next_start {
            notes[i].end = next_start.max(notes[i].start + 0.002);
        }
    }
}

fn render_pulse_channel(frames: usize, notes: &[PulseNote]) -> Vec<f32> {
    let mut out = vec![0.0f32; frames];
    let sr = CHIP_SAMPLE_RATE as f64;
    for note in notes {
        let start = (note.start.max(0.0) * sr).round() as usize;
        let end = ((note.end.max(note.start + 0.001) * sr).round() as usize).min(frames);
        if start >= frames || end <= start {
            continue;
        }
        let len = end - start;
        let attack = (0.0015 * sr).max(1.0);
        let release = (0.003 * sr).max(1.0);
        let mut phase = 0.0f64;
        let vol = (note.vol / 15.0).clamp(0.0, 1.0) as f64;
        for i in 0..len {
            let t = i as f64 / sr;
            let pos = i as f64;
            let mut env = 1.0;
            if pos < attack {
                env *= smoothstep(pos / attack);
            }
            let from_end = (len - i) as f64;
            if from_end < release {
                env *= smoothstep(from_end / release);
            }
            if note.decay_tau > 0.0 {
                let floor = note.decay_floor.clamp(0.0, 1.0) as f64;
                env *= floor + (1.0 - floor) * (-t / note.decay_tau as f64).exp();
            }
            let mut freq = note.freq;
            if let Some(to) = note.freq_end {
                if note.glide_time > 0.0 && t < note.glide_time {
                    let k = smoothstep(t / note.glide_time);
                    freq = note.freq + (to - note.freq) * k;
                } else {
                    freq = to;
                }
            }
            if note.vib_cents > 0.0 {
                let depth = (note.vib_cents as f64 / 1200.0)
                    * smoothstep((t - note.vib_delay as f64) / 0.3);
                if depth != 0.0 {
                    freq *= 2.0_f64.powf(depth * (std::f64::consts::TAU * note.vib_hz as f64 * t).sin());
                }
            }
            let inc = (freq / sr).clamp(0.0, 0.45);
            phase += inc;
            if phase >= 1.0 {
                phase -= 1.0;
            }
            // Zero-mean pulse of peak-to-peak 1 (scaled x1.25 here; the master
            // mix/gain sets the final level).
            let raw = if phase < note.duty {
                2.0 * (1.0 - note.duty)
            } else {
                -2.0 * note.duty
            };
            out[start + i] += (raw * env * vol) as f32;
        }
    }
    out
}

fn render_triangle_channel(frames: usize, notes: &[TriangleNote]) -> Vec<f32> {
    let mut out = vec![0.0f32; frames];
    let sr = CHIP_SAMPLE_RATE as f64;
    for note in notes {
        let start = (note.start.max(0.0) * sr).round() as usize;
        let end = ((note.end.max(note.start + 0.001) * sr).round() as usize).min(frames);
        if start >= frames || end <= start {
            continue;
        }
        let len = end - start;
        let attack = (0.002 * sr).max(1.0);
        let release = (0.003 * sr).max(1.0);
        let mut phase = 0.0f64;
        let amp = note.amp.clamp(0.0, 1.0) as f64;
        for i in 0..len {
            let t = i as f64 / sr;
            let pos = i as f64;
            let mut env = 1.0;
            if pos < attack {
                env *= smoothstep(pos / attack);
            }
            let from_end = (len - i) as f64;
            if from_end < release {
                env *= smoothstep(from_end / release);
            }
            let mut freq = note.freq;
            if let Some(to) = note.freq_end {
                if note.glide_time > 0.0 && t < note.glide_time {
                    let k = smoothstep(t / note.glide_time);
                    freq = note.freq + (to - note.freq) * k;
                } else {
                    freq = to;
                }
            }
            let inc = (freq / sr).clamp(0.0, 0.45);
            phase += inc;
            if phase >= 1.0 {
                phase -= 1.0;
            }
            let step = ((phase * 32.0) as usize).min(31);
            let value = if step < 16 { 15 - step } else { step - 16 } as f64;
            let raw = (value / 15.0) * 2.0 - 1.0;
            out[start + i] += (raw * env * amp) as f32;
        }
    }
    out
}

#[inline]
fn noise_period_cycles(index: f32) -> f64 {
    let idx = index.clamp(0.0, 15.0) as f64;
    let lo = idx.floor() as usize;
    let hi = (lo + 1).min(15);
    let frac = idx - lo as f64;
    NOISE_PERIODS[lo] * (1.0 - frac) + NOISE_PERIODS[hi] * frac
}

fn truncate_overlaps_noise(hits: &mut Vec<NoiseHit>) {
    hits.sort_by(|a, b| a.start.partial_cmp(&b.start).unwrap_or(std::cmp::Ordering::Equal));
    // On the single noise channel a new hit retriggers the channel; cut the
    // previous hit at the new start for overlapping entries.
    for i in 0..hits.len().saturating_sub(1) {
        let next_start = hits[i + 1].start;
        if hits[i].start + hits[i].duration > next_start {
            hits[i].duration = (next_start - hits[i].start).max(0.004);
        }
    }
}

fn render_noise_channel(frames: usize, hits: &[NoiseHit]) -> Vec<f32> {
    let mut out = vec![0.0f32; frames];
    let sr = CHIP_SAMPLE_RATE as f64;
    for hit in hits {
        let start = (hit.start.max(0.0) * sr).round() as usize;
        let end = ((hit.start + hit.duration) * sr).round() as usize;
        let end = end.min(frames);
        if start >= frames || end <= start {
            continue;
        }
        let len = end - start;
        let mut lfsr: u16 = 1;
        let mut accumulator = 0.0f64;
        let attack = (0.0015 * sr).max(1.0);
        let cut = (0.006 * sr).max(1.0);
        for i in 0..len {
            let t = i as f64 / sr;
            let pos = i as f64;
            let frac = pos / len as f64;
            let period = noise_period_cycles(
                hit.period_start + (hit.period_end - hit.period_start) * frac as f32,
            );
            let per_sample = CPU_HZ / (period * sr);
            accumulator += per_sample;
            while accumulator >= 1.0 {
                let feedback = (lfsr ^ (lfsr >> 1)) & 1;
                lfsr = (lfsr >> 1) | (feedback << 14);
                accumulator -= 1.0;
            }
            let bit = if lfsr & 1 != 0 { 1.0 } else { -1.0 };
            let mut active = 1.0f64;
            let env = match hit.envelope {
                NoiseEnvelope::Decay { tau } => (-t / tau as f64).exp(),
                NoiseEnvelope::Rise => {
                    // The reversed-swoosh cut: a short fade at the very end.
                    let from_end = (len - i) as f64;
                    if from_end < cut {
                        active *= smoothstep(from_end / cut);
                    }
                    (frac as f64).powf(1.8)
                }
            };
            if pos < attack {
                active *= smoothstep(pos / attack);
            }
            let from_end = (len - i) as f64;
            if matches!(hit.envelope, NoiseEnvelope::Decay { .. }) && from_end < (0.003 * sr).max(1.0)
            {
                active *= smoothstep(from_end / (0.003 * sr).max(1.0));
            }
            let vol = hit.vol_start as f64 + (hit.vol_end - hit.vol_start) as f64 * frac;
            out[start + i] += (bit * env * active * vol) as f32;
        }
    }
    out
}

/// Mixes channels, applies an AC-coupling high-pass (~37 Hz) and a gentle
/// NES-like output low-pass (~12 kHz), then normalizes to `target_peak`.
fn mix_channels(
    frames: usize,
    pulse1: &[f32],
    pulse2: &[f32],
    triangle: &[f32],
    noise: &[f32],
    target_peak: f32,
    fade_in_seconds: f64,
    fade_out: Option<(f64, f64)>,
) -> Vec<f32> {
    let mut mono = vec![0.0f64; frames];
    let sr = CHIP_SAMPLE_RATE as f64;
    let hp_pole = 0.995;
    let lp_alpha = 1.0 - (-std::f64::consts::TAU * 12_000.0 / sr).exp();
    let mut hp_prev_x = 0.0f64;
    let mut hp_prev_y = 0.0f64;
    let mut lp_state = 0.0f64;
    let fade_in_frames = (fade_in_seconds * sr).max(0.0) as usize;
    for i in 0..frames {
        let x = pulse1[i] as f64 * 0.42
            + pulse2[i] as f64 * 0.42
            + triangle[i] as f64 * 0.60
            + noise[i] as f64 * 0.30;
        // AC coupling (37 Hz high-pass) then RC low-pass (12 kHz).
        let hp = x - hp_prev_x + hp_pole * hp_prev_y;
        hp_prev_x = x;
        hp_prev_y = hp;
        lp_state += lp_alpha * (hp - lp_state);
        let mut value = lp_state;
        if i < fade_in_frames {
            value *= smoothstep(i as f64 / fade_in_frames as f64);
        }
        if let Some((start_s, dur_s)) = fade_out {
            let start = (start_s * sr) as usize;
            let end = (start + (dur_s * sr) as usize).min(frames);
            if i >= start {
                let g = if i >= end {
                    0.0
                } else {
                    1.0 - smoothstep((i - start) as f64 / (end - start) as f64)
                };
                value *= g;
            }
        }
        mono[i] = value;
    }
    let peak = mono.iter().fold(0.0f64, |m, &v| m.max(v.abs())).max(1e-9);
    let scale = target_peak as f64 / peak;
    mono.iter().map(|&v| (v * scale) as f32).collect()
}

fn mono_to_stereo(mono: Vec<f32>) -> Result<AudioBuffer> {
    let mut stereo = Vec::with_capacity(mono.len() * 2);
    for sample in mono {
        stereo.push(sample);
        stereo.push(sample);
    }
    AudioBuffer::new(CHIP_SAMPLE_RATE, 2, stereo)
}

// ---------------------------------------------------------------------------
// MIDI → chiptune arranger
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct RawNote {
    channel: u8,
    key: u8,
    velocity: u8,
    start: f64,
    end: f64,
}

fn collect_midi_notes(smf: &Smf) -> Result<(Vec<RawNote>, Vec<(f64, f32, f32)>)> {
    let tempo = smf.tempo_map()?;
    let events = smf.channel_events();
    // Active notes: (channel, key, velocity, start_seconds).
    let mut active: Vec<(u8, u8, u8, f64)> = Vec::new();
    let mut notes: Vec<RawNote> = Vec::new();
    let mut drums: Vec<(f64, f32, f32)> = Vec::new(); // (start, key, velocity)
    for event in events {
        let t = tempo.seconds_at_tick(event.tick);
        match event.message {
            ChannelMessage::NoteOn { channel, key, velocity } if velocity > 0 => {
                if channel == 9 {
                    drums.push((t, key as f32, velocity as f32));
                } else {
                    active.push((channel, key, velocity, t));
                }
            }
            ChannelMessage::NoteOff { channel, key, .. } => {
                if let Some(pos) = active
                    .iter()
                    .rposition(|&(c, k, _, _)| c == channel && k == key)
                {
                    let (c, k, vel, start) = active.remove(pos);
                    if t > start {
                        notes.push(RawNote {
                            channel: c,
                            key: k,
                            velocity: vel,
                            start,
                            end: t,
                        });
                    }
                }
            }
            _ => {}
        }
    }
    // Unclosed notes are ignored (they have no known end).
    Ok((notes, drums))
}

#[derive(Clone, Copy, Debug)]
struct ChannelStat {
    channel: u8,
    average_key: f64,
    count: usize,
}

fn pulse_note_from_raw(note: &RawNote) -> PulseNote {
    let freq = midi_to_hz(note.key as f64);
    let vol = (5.0 + 10.0 * note.velocity as f32 / 127.0).clamp(5.0, 15.0);
    let mut p = PulseNote::new(note.start, note.end, freq, vol, 0.25);
    p.decay_tau = 0.0;
    p.decay_floor = 1.0;
    p
}

fn build_midi_tracks(
    notes: &[RawNote],
    drums: &[(f64, f32, f32)],
) -> (Vec<PulseNote>, Vec<PulseNote>, Vec<TriangleNote>, Vec<NoiseHit>) {
    use std::collections::BTreeMap;
    let mut by_channel: BTreeMap<u8, Vec<RawNote>> = BTreeMap::new();
    for note in notes {
        by_channel.entry(note.channel).or_default().push(note.clone());
    }
    let mut stats: Vec<ChannelStat> = by_channel
        .iter()
        .map(|(&channel, list)| {
            let sum: f64 = list.iter().map(|n| n.key as f64).sum();
            ChannelStat {
                channel,
                average_key: sum / list.len().max(1) as f64,
                count: list.len(),
            }
        })
        .collect();
    stats.sort_by(|a, b| a.average_key.partial_cmp(&b.average_key).unwrap_or(std::cmp::Ordering::Equal));

    // Lowest channel becomes the triangle bass if it is low enough or the only
    // melodic channel; otherwise the triangle doubles pulse 1 one octave down.
    let mut pulse1_raw: Vec<RawNote> = Vec::new();
    let mut pulse2_raw: Vec<RawNote> = Vec::new();
    let mut triangle_raw: Vec<RawNote> = Vec::new();

    if !stats.is_empty() {
        let take_triangle = (stats.len() == 1 && stats[0].average_key < 60.0)
            || (stats.len() >= 2 && stats[0].average_key < 56.0)
            || (stats.len() >= 3);
        if take_triangle {
            let tri = stats.remove(0);
            triangle_raw = by_channel.get(&tri.channel).cloned().unwrap_or_default();
        }
        // The busiest remaining channel is the lead (pulse 1), the second
        // busiest supplies pulse 2; any extra channels are folded into pulse 2.
        stats.sort_by(|a, b| b.count.cmp(&a.count).then(a.channel.cmp(&b.channel)));
        if let Some(first) = stats.first() {
            pulse1_raw = by_channel.get(&first.channel).cloned().unwrap_or_default();
        }
        for extra in stats.iter().skip(1) {
            pulse2_raw.extend(by_channel.get(&extra.channel).cloned().unwrap_or_default());
        }
        if triangle_raw.is_empty() && !pulse1_raw.is_empty() {
            // No dedicated bass channel: double the lead an octave lower.
            triangle_raw = pulse1_raw
                .iter()
                .map(|n| RawNote {
                    key: n.key.saturating_sub(12),
                    ..n.clone()
                })
                .collect();
        }
    }

    let mut pulse1: Vec<PulseNote> = pulse1_raw
        .iter()
        .map(|n| {
            let mut p = pulse_note_from_raw(n);
            p.duty = 0.25;
            p
        })
        .collect();
    let mut pulse2: Vec<PulseNote> = pulse2_raw
        .iter()
        .map(|n| {
            let mut p = pulse_note_from_raw(n);
            p.duty = 0.5;
            p.vol *= 0.85;
            p
        })
        .collect();
    let mut triangle: Vec<TriangleNote> = triangle_raw
        .iter()
        .map(|n| TriangleNote::new(n.start, n.end, midi_to_hz(n.key as f64), 0.85))
        .collect();
    truncate_overlaps_pulse(&mut pulse1);
    truncate_overlaps_pulse(&mut pulse2);
    truncate_overlaps_triangle(&mut triangle);

    // Drums → noise channel with GM-style pitch/envelope mapping.
    let mut noise: Vec<NoiseHit> = Vec::with_capacity(drums.len());
    for &(start, key, velocity) in drums {
        let key_i = key as u8;
        let vel = (velocity / 127.0).clamp(0.0, 1.0);
        let (period, tau, gain) = match key_i {
            35 | 36 => (14.5, 0.060, 1.0),          // kick: low rumble
            38 | 40 => (8.0, 0.100, 0.95),           // snare
            39 => (6.5, 0.060, 0.8),                 // clap
            41 | 43 | 45 | 47 | 48 | 50 => (11.5, 0.085, 0.9), // toms
            42 | 44 => (3.0, 0.022, 0.62),           // closed / pedal hi-hat
            46 => (2.6, 0.110, 0.70),                // open hi-hat
            49 | 57 | 55 => (1.6, 0.320, 0.85),      // crash / splash
            51 | 59 => (2.0, 0.250, 0.70),           // ride
            52 | 53 | 54 | 56 | 58 | 60 => (4.0, 0.120, 0.75), // china / percussion
            _ => (8.0, 0.085, 0.80),
        };
        let vol = (0.25 + 0.75 * vel) * gain;
        noise.push(NoiseHit::decay(start, tau, period, vol as f32));
    }
    truncate_overlaps_noise(&mut noise);
    (pulse1, pulse2, triangle, noise)
}

/// Renders Standard MIDI File data as an original 8-bit chiptune (two pulse
/// channels, triangle, LFSR noise) at 48 kHz stereo (mono signal duplicated).
pub fn render_smf_chip(smf: &Smf) -> Result<AudioBuffer> {
    let (notes, drums) = collect_midi_notes(smf)?;
    if notes.is_empty() && drums.is_empty() {
        return Err(AudioError::InvalidArgument(
            "MIDI file has no playable notes for 8-bit mode".into(),
        ));
    }
    let (pulse1, pulse2, triangle, noise) = build_midi_tracks(&notes, &drums);
    let mut max_end = 0.0f64;
    for n in pulse1.iter().map(|n| n.end).chain(pulse2.iter().map(|n| n.end)) {
        max_end = max_end.max(n);
    }
    for n in &triangle {
        max_end = max_end.max(n.end);
    }
    for n in &noise {
        max_end = max_end.max(n.start + n.duration);
    }
    // Keep a short tail after the last event, capped so long MIDI silences
    // don't produce minutes of empty output.
    let total = (max_end + 0.35).min(max_end + 2.0);
    let frames = ((total * CHIP_SAMPLE_RATE as f64).ceil() as usize).max(1);
    let p1 = render_pulse_channel(frames, &pulse1);
    let p2 = render_pulse_channel(frames, &pulse2);
    let tri = render_triangle_channel(frames, &triangle);
    let nse = render_noise_channel(frames, &noise);
    let mono = mix_channels(frames, &p1, &p2, &tri, &nse, 0.88, 0.003, None);
    mono_to_stereo(mono)
}

// ---------------------------------------------------------------------------
// PS1 boot → 8-bit chiptune arrangement
// ---------------------------------------------------------------------------

fn push_pulse(notes: &mut Vec<PulseNote>, note: PulseNote) {
    notes.push(note);
}

fn ps1_boot_pulse1() -> Vec<PulseNote> {
    let mut n = Vec::new();
    // Opening "Spacious Sweep"-like lead on G → C (octave-up glides).
    push_pulse(
        &mut n,
        PulseNote::new(0.12, 0.90, 98.0, 13.0, 0.25)
            .glide(196.0, 0.22)
            .decay(1.1, 0.55),
    );
    push_pulse(
        &mut n,
        PulseNote::new(0.93, 2.12, 130.81, 14.0, 0.25)
            .glide(261.63, 0.22)
            .decay(1.4, 0.5)
            .vibrato(11.0, 5.4, 0.35),
    );
    // Fast bell cascade with the swoosh cut.
    for &(start, end, freq, vol, tau, duty) in &[
        (3.06, 3.135, 1046.50, 12.0, 0.11, 0.125),
        (3.14, 3.215, 1760.00, 11.0, 0.10, 0.125),
        (3.22, 3.305, 1318.51, 12.0, 0.11, 0.125),
        (3.31, 3.40, 1567.98, 11.0, 0.10, 0.125),
        (3.41, 3.50, 2093.00, 11.0, 0.11, 0.125),
    ] {
        push_pulse(
            &mut n,
            PulseNote::new(start, end, freq, vol, duty).decay(tau, 0.0),
        );
    }
    // Finale: long pure-quartal melody notes with slow vibrato.
    for &(start, end, freq, vol, floor) in &[
        (3.62, 4.26, 783.99, 8.5, 0.45),    // G5
        (4.28, 4.96, 1046.50, 8.0, 0.45),   // C6
        (4.98, 5.63, 1396.91, 7.0, 0.45),   // F6 (pure fourth-ish)
        (5.65, 7.20, 1046.50, 7.0, 0.35),   // C6
    ] {
        push_pulse(
            &mut n,
            PulseNote::new(start, end, freq, vol, 0.25)
                .decay(1.6, floor)
                .vibrato(12.0, 5.2, 0.25),
        );
    }
    // Final sparkle.
    push_pulse(
        &mut n,
        PulseNote::new(7.42, 8.05, 2093.0, 5.5, 0.125).decay(0.35, 0.0),
    );
    // Afterglow coda: echo-answer melody, each reply softer and slower, like
    // the decaying repeats and post-effects of the full reference.
    for &(start, end, freq, vol, floor) in &[
        (8.55, 9.20, 783.99, 4.2, 0.30),   // G5
        (9.25, 9.90, 1046.50, 3.9, 0.30),  // C6
        (9.95, 10.65, 1318.51, 3.6, 0.28), // E6
        (10.75, 11.55, 1567.98, 3.1, 0.26), // G6
        (11.65, 12.50, 1046.50, 2.7, 0.24), // C6
        (12.65, 13.45, 1318.51, 2.1, 0.22), // E6
        (13.65, 14.35, 1046.50, 1.4, 0.18), // C6, final reply
    ] {
        push_pulse(
            &mut n,
            PulseNote::new(start, end, freq, vol, 0.25)
                .decay(1.3, floor)
                .vibrato(10.0, 5.0, 0.30),
        );
    }
    truncate_overlaps_pulse(&mut n);
    n
}

fn ps1_boot_pulse2() -> Vec<PulseNote> {
    let mut n = Vec::new();
    // Opening harmony (soft octave above the lead).
    push_pulse(
        &mut n,
        PulseNote::new(0.12, 0.90, 392.0, 6.5, 0.5).decay(0.95, 0.45),
    );
    push_pulse(
        &mut n,
        PulseNote::new(0.93, 2.08, 523.25, 7.5, 0.5).decay(1.3, 0.45),
    );
    // Twinkling bells motif: G5 → C6 → D6 → G6 → C6 → E6 → G6 → C7.
    for &(start, end, freq, vol, tau) in &[
        (1.52, 1.90, 783.99, 10.0, 0.13),
        (1.77, 2.10, 1046.50, 11.0, 0.13),
        (1.99, 2.32, 1174.66, 10.5, 0.12),
        (2.20, 2.66, 1567.98, 11.0, 0.15),
        (2.43, 2.75, 1046.50, 10.5, 0.13),
        (2.60, 2.88, 1318.51, 10.5, 0.11),
        (2.70, 2.96, 1567.98, 10.5, 0.11),
        (2.80, 3.04, 2093.00, 10.0, 0.10),
    ] {
        push_pulse(
            &mut n,
            PulseNote::new(start, end, freq, vol, 0.25).decay(tau, 0.0),
        );
    }
    // Second half of the cascade (interleaved with pulse 1).
    for &(start, end, freq, vol, tau) in &[
        (3.06, 3.135, 1567.98, 11.0, 0.11),
        (3.14, 3.215, 1396.91, 10.5, 0.10),
        (3.22, 3.305, 1567.98, 10.5, 0.11),
        (3.31, 3.40, 2637.02, 8.0, 0.09),
        (3.41, 3.50, 3135.96, 7.0, 0.09),
    ] {
        push_pulse(
            &mut n,
            PulseNote::new(start, end, freq, vol, 0.125).decay(tau, 0.0),
        );
    }
    // Finale arpeggios (quartal C–F–G colours, 16th-ish notes at ~150 ms).
    let arps: &[(f64, &[f64])] = &[
        (3.58, &[523.25, 659.25, 783.99, 1046.50, 1318.51, 1046.50, 783.99, 659.25]),
        (4.30, &[523.25, 698.46, 783.99, 1046.50, 1396.91, 1046.50, 783.99, 698.46]),
        (5.02, &[523.25, 698.46, 783.99, 1046.50, 1567.98, 1396.91, 1046.50, 783.99]),
        (5.74, &[523.25, 659.25, 783.99, 1046.50, 1396.91, 1567.98, 1046.50, 783.99]),
        (6.46, &[523.25, 698.46, 783.99, 1046.50, 1567.98, 1396.91, 1046.50, 783.99]),
    ];
    let step = 0.165;
    for (group_index, &(start, notes)) in arps.iter().enumerate() {
        let base_vol = 8.0 - group_index as f32 * 0.45;
        for (i, &freq) in notes.iter().enumerate() {
            let s = start + i as f64 * step;
            let e = (s + step * 0.92).min(7.95);
            if s >= 7.9 {
                break;
            }
            push_pulse(
                &mut n,
                PulseNote::new(s, e, freq, base_vol, 0.125).decay(0.32, 0.0),
            );
        }
    }
    // Final soft high echo.
    push_pulse(
        &mut n,
        PulseNote::new(7.62, 8.08, 1567.98, 4.5, 0.125).decay(0.30, 0.0),
    );
    // Coda harmony answers / small "post-effect" chimes under the echoes.
    for &(start, end, freq, vol, tau) in &[
        (8.30, 8.66, 783.99, 4.0, 0.34),
        (8.82, 9.18, 659.25, 3.6, 0.32),
        (9.50, 9.86, 698.46, 3.5, 0.32),
        (10.20, 10.58, 783.99, 3.3, 0.34),
        (11.10, 11.46, 698.46, 3.0, 0.32),
        (12.00, 12.40, 783.99, 2.6, 0.38),
        (12.95, 13.32, 659.25, 2.1, 0.34),
        (13.85, 14.20, 783.99, 1.4, 0.30),
    ] {
        push_pulse(
            &mut n,
            PulseNote::new(start, end, freq, vol, 0.5).decay(tau, 0.0),
        );
    }
    truncate_overlaps_pulse(&mut n);
    n
}

fn ps1_boot_triangle() -> Vec<TriangleNote> {
    let mut n = Vec::new();
    // The first bass note slides up from C2 to G2 together with the lead glide.
    n.push(TriangleNote::new(0.12, 0.90, 65.41, 0.85).glide(98.0, 0.22));
    for &(start, end, freq, amp) in &[
        (0.93, 1.54, 65.41, 0.85),
        (1.55, 2.18, 98.0, 0.85),
        (2.18, 2.80, 65.41, 0.85),
        (2.80, 3.05, 98.0, 0.80),
        (3.05, 3.65, 65.41, 0.90),
        (3.65, 4.27, 87.31, 0.90),
        (4.27, 4.95, 98.0, 0.90),
        (4.95, 5.63, 65.41, 0.90),
        (5.63, 6.30, 87.31, 0.88),
        (6.30, 7.05, 65.41, 0.85),
        (7.05, 7.42, 98.0, 0.55),
        (7.42, 8.02, 65.41, 0.32),
        // Coda bass: slower pulse of C2/G2/F2 under the echo post-effects.
        (8.02, 8.92, 65.41, 0.36),
        (8.92, 9.62, 98.0, 0.31),
        (9.62, 10.32, 65.41, 0.35),
        (10.32, 11.02, 87.31, 0.30),
        (11.02, 11.72, 98.0, 0.27),
        (11.72, 12.42, 65.41, 0.29),
        (12.42, 13.02, 87.31, 0.22),
        (13.02, 13.60, 65.41, 0.16),
        (13.60, 14.20, 65.41, 0.09),
    ] {
        n.push(TriangleNote::new(start, end, freq, amp));
    }
    truncate_overlaps_triangle(&mut n);
    n
}

fn ps1_boot_noise() -> Vec<NoiseHit> {
    let mut hits = Vec::new();
    // Reversed-glass style swoosh: rising hiss from low rumble to bright air,
    // peaking exactly at 3.12 s then cutting off.
    hits.push(NoiseHit::rise(1.72, 1.40, 13.5, 1.2, 0.95));
    // Low bell / gong thumps synchronized with the low hits of the reference.
    for &(start, vol) in &[(3.13, 0.95), (3.45, 0.75), (3.78, 0.70), (4.16, 0.55)] {
        hits.push(NoiseHit::decay(start, 0.075, 14.5, vol));
    }
    // Soft metronome-like hat ticks under the finale arpeggios.
    let mut t = 3.60;
    while t < 7.85 {
        let vol = if t < 6.4 { 0.26 } else { 0.18 };
        hits.push(NoiseHit::decay(t, 0.020, 3.0, vol));
        t += 0.33;
    }
    // A little rattle on the opening lead attacks for 8-bit percussion flavour.
    hits.push(NoiseHit::decay(0.12, 0.030, 5.0, 0.18));
    hits.push(NoiseHit::decay(0.93, 0.030, 5.0, 0.22));
    // Coda post-effects on the noise channel: three decaying micro-swooshes
    // (rise → sharp cut), soft thumps and sparse ticks, sequenced so the
    // monophonic noise channel never truncates the rising gesture.
    hits.push(NoiseHit::rise(8.20, 0.72, 12.0, 2.0, 0.34));
    hits.push(NoiseHit::decay(8.95, 0.060, 14.5, 0.30));
    for &t in &[9.15, 9.45, 9.70] {
        hits.push(NoiseHit::decay(t, 0.020, 3.0, 0.10));
    }
    hits.push(NoiseHit::rise(9.85, 0.72, 11.0, 2.1, 0.24));
    hits.push(NoiseHit::decay(10.60, 0.055, 14.5, 0.22));
    for &t in &[10.82, 11.12, 11.40] {
        hits.push(NoiseHit::decay(t, 0.020, 3.0, 0.085));
    }
    hits.push(NoiseHit::rise(11.70, 0.72, 10.0, 2.2, 0.17));
    hits.push(NoiseHit::decay(12.45, 0.050, 14.0, 0.16));
    for &t in &[12.68, 12.98, 13.28] {
        hits.push(NoiseHit::decay(t, 0.020, 3.0, 0.07));
    }
    hits.push(NoiseHit::decay(13.58, 0.045, 14.0, 0.075));
    hits.push(NoiseHit::decay(13.98, 0.040, 14.0, 0.040));
    truncate_overlaps_noise(&mut hits);
    hits
}

/// Renders the built-in PS1-boot-style sequence as an original 8-bit chiptune
/// (Dendy/NES-like 2A03 character) at 48 kHz stereo, exactly 15.0 s long.
pub fn render_ps1_boot_chip() -> AudioBuffer {
    let frames = CHIP_PS1_BOOT_FRAMES;
    let p1 = render_pulse_channel(frames, &ps1_boot_pulse1());
    let p2 = render_pulse_channel(frames, &ps1_boot_pulse2());
    let tri = render_triangle_channel(frames, &ps1_boot_triangle());
    let nse = render_noise_channel(frames, &ps1_boot_noise());
    let mono = mix_channels(
        frames,
        &p1,
        &p2,
        &tri,
        &nse,
        0.88,
        0.005,
        Some((13.55, 1.30)),
    );
    mono_to_stereo(mono).expect("valid fixed-size chip buffer")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::midi::{SmfEvent, SmfTrack};

    fn tiny_midi() -> Smf {
        let mut track = SmfTrack::new();
        track.push(0, SmfEvent::Channel(ChannelMessage::NoteOn { channel: 0, key: 48, velocity: 110 }));
        track.push(0, SmfEvent::Channel(ChannelMessage::NoteOn { channel: 1, key: 60, velocity: 100 }));
        track.push(0, SmfEvent::Channel(ChannelMessage::NoteOn { channel: 9, key: 36, velocity: 120 }));
        track.push(240, SmfEvent::Channel(ChannelMessage::NoteOff { channel: 9, key: 36, velocity: 0 }));
        track.push(240, SmfEvent::Channel(ChannelMessage::NoteOn { channel: 9, key: 42, velocity: 80 }));
        track.push(480, SmfEvent::Channel(ChannelMessage::NoteOff { channel: 0, key: 48, velocity: 0 }));
        track.push(480, SmfEvent::Channel(ChannelMessage::NoteOff { channel: 1, key: 60, velocity: 0 }));
        track.push(480, SmfEvent::Channel(ChannelMessage::NoteOff { channel: 9, key: 42, velocity: 0 }));
        let mut smf = Smf::new(1, 480).unwrap();
        smf.tracks.push(track);
        smf
    }

    #[test]
    fn midi_chip_render_is_deterministic_stereo_and_bounded() {
        let smf = tiny_midi();
        let a = render_smf_chip(&smf).unwrap();
        let b = render_smf_chip(&smf).unwrap();
        assert_eq!(a.sample_rate(), CHIP_SAMPLE_RATE);
        assert_eq!(a.channels(), 2);
        assert!(a.frames() > 24_000, "at least half a second: {}", a.frames());
        assert_eq!(a.samples(), b.samples());
        assert!(a.samples().iter().all(|v| v.is_finite()));
        assert!(a.peak() <= 0.881, "peak {}", a.peak());
        assert!(a.peak() > 0.5, "unexpectedly quiet: {}", a.peak());
        // 8-bit console signal is mono duplicated to both channels.
        assert!(a.samples().chunks_exact(2).all(|c| c[0] == c[1]));
        // Empty MIDI is rejected with a clear error.
        let empty = Smf::new(0, 480).unwrap();
        assert!(render_smf_chip(&empty).is_err());
    }

    #[test]
    fn ps1_boot_chip_arrangement_has_expected_shape() {
        let a = render_ps1_boot_chip();
        let b = render_ps1_boot_chip();
        assert_eq!(a.frames(), CHIP_PS1_BOOT_FRAMES);
        assert_eq!(a.samples(), b.samples());
        assert!(a.peak() <= 0.881 && a.peak() > 0.5);
        assert!(a.samples().chunks_exact(2).all(|c| c[0] == c[1]));
        let s = a.samples();
        let rms = |from: f32, to: f32| -> f32 {
            let start = (from * 48_000.0) as usize * 2;
            let end = ((to * 48_000.0) as usize * 2).min(s.len());
            let sum: f64 = s[start..end].iter().map(|&v| (v as f64) * (v as f64)).sum();
            (sum / (end - start) as f64).sqrt() as f32
        };
        let intro = rms(0.2, 1.0);
        let bells = rms(1.5, 2.9);
        let finale = rms(3.6, 6.5);
        let coda = rms(9.5, 12.0);
        let tail = rms(13.2, 14.2);
        assert!(intro > 0.02, "intro rms {intro}");
        assert!(bells > 0.02, "bells rms {bells}");
        assert!(finale > 0.02, "finale rms {finale}");
        // 15 s arrangement: there is a quiet afterglow coda with echo
        // answers (not silence after 8.4 s) and a clean final fade.
        assert!(coda > 0.01, "coda rms {coda}");
        assert!(tail < finale * 0.5, "tail {tail} should fade below finale {finale}");
        assert!(tail > 0.001, "coda should still be audible at 13–14 s: {tail}");
        let end = &s[s.len() - 2..];
        assert!(end.iter().all(|v| v.abs() < 1e-4), "end should be silent: {end:?}");
    }
}
