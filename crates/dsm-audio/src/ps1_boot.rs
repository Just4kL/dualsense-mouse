//! Original synthesized reference approximating the *character* of the
//! original PlayStation boot/intro sound sequence (1994/1995).
//!
//! **Important:** this is NOT a recording, dump or sample of Sony's BIOS or
//! of any PlayStation asset.  It is an original, code-only composition built
//! from public descriptions of the sequence (an opening synth sweep on G→C,
//! twinkling bells, a reversed-glass style swoosh and an ethereal finale in
//! pure/quartal harmony) for internal A/B tuning of the engine's sound
//! quality.  Do not ship it as the Sony startup sound; it is a laboratory
//! reference only (`docs/AUDIO-LAB.md`).
//!
//! Everything here is synthesized at 48 kHz stereo using the engine's own
//! band-limited wavetables ([`crate::synth::oscillator`]), a local sine table,
//! TPT state-variable filters ([`crate::synth::filter::VoiceFilter`]), an
//! original 8-comb/4-allpass hall network and deterministic noise.  The
//! function is deterministic: two calls produce bit-identical buffers.

use std::sync::OnceLock;

use crate::buffer::AudioBuffer;
// Local TPT state-variable filter (24 dB via two cascaded stages).  Coefficients
// are refreshed every 32 samples, which keeps long pads and sweep leads fast
// while preserving smooth filter sweeps.
use crate::synth::oscillator::{lookup_unit, table, TABLE_STRIDE};
use crate::synth::Waveform;
use crate::Limiter;

/// Native sample rate of the reference render.
pub const PS1_BOOT_REFERENCE_SAMPLE_RATE: u32 = 48_000;
/// Total length of the reference render in seconds.
///
/// v0.2.0-alpha.6: extended from 8.4 s to 15.0 s after mastering review — the
/// piece now has a full afterglow coda with post-effects, echo swells and a
/// natural hall tail (macro dynamics modelled on the owner's reference).
pub const PS1_BOOT_REFERENCE_DURATION_SECONDS: f32 = 15.0;

const SR: f64 = PS1_BOOT_REFERENCE_SAMPLE_RATE as f64;
const FRAMES: usize = 720_000; // 15.0 s at 48 kHz

// ---------------------------------------------------------------------------
// Small DSP helpers
// ---------------------------------------------------------------------------

#[inline]
fn smoothstep(x: f64) -> f64 {
    let x = x.clamp(0.0, 1.0);
    x * x * (3.0 - 2.0 * x)
}

#[inline]
fn note_hz(midi: f64) -> f64 {
    440.0 * 2.0_f64.powf((midi - 69.0) / 12.0)
}

#[inline]
fn pan_gains(pan: f32) -> (f64, f64) {
    let p = (pan as f64).clamp(-1.0, 1.0);
    let angle = (p + 1.0) * std::f64::consts::FRAC_PI_4;
    (angle.cos(), angle.sin())
}

/// Stereo-linked RBJ peaking EQ used by the master bus.
fn peaking_eq(samples: &mut [f64], channels: usize, freq_hz: f64, gain_db: f64, q: f64) {
    let a = 10.0_f64.powf(gain_db / 40.0);
    let w0 = 2.0 * std::f64::consts::PI * freq_hz / SR;
    let (sin_w0, cos_w0) = w0.sin_cos();
    let alpha = sin_w0 / (2.0 * q.max(1e-6));
    let b0 = 1.0 + alpha * a;
    let b1 = -2.0 * cos_w0;
    let b2 = 1.0 - alpha * a;
    let a0 = 1.0 + alpha / a;
    let a1 = -2.0 * cos_w0;
    let a2 = 1.0 - alpha / a;
    let ch = channels.max(1);
    for c in 0..ch.min(samples.len()) {
        let (mut x1, mut x2, mut y1, mut y2) = (0.0f64, 0.0f64, 0.0f64, 0.0f64);
        let mut i = c;
        while i < samples.len() {
            let x = samples[i];
            let y = (b0 * x + b1 * x1 + b2 * x2 - a1 * y1 - a2 * y2) / a0;
            samples[i] = y;
            x2 = x1;
            x1 = x;
            y2 = y1;
            y1 = y;
            i += ch;
        }
    }
}

/// RBJ high-shelf EQ for the presence/air range.
fn high_shelf_eq(samples: &mut [f64], channels: usize, freq_hz: f64, gain_db: f64, slope: f64) {
    let a = 10.0_f64.powf(gain_db / 40.0);
    let w0 = 2.0 * std::f64::consts::PI * freq_hz / SR;
    let (sin_w0, cos_w0) = w0.sin_cos();
    let slope = slope.max(1.0e-6);
    let alpha = sin_w0
        * 0.5
        * (((a + 1.0 / a) * (1.0 / slope - 1.0) + 2.0).max(0.0)).sqrt();
    let two_sqrt_a_alpha = 2.0 * a.sqrt() * alpha;

    let b0 = a * ((a + 1.0) + (a - 1.0) * cos_w0 + two_sqrt_a_alpha);
    let b1 = -2.0 * a * ((a - 1.0) + (a + 1.0) * cos_w0);
    let b2 = a * ((a + 1.0) + (a - 1.0) * cos_w0 - two_sqrt_a_alpha);
    let a0 = (a + 1.0) - (a - 1.0) * cos_w0 + two_sqrt_a_alpha;
    let a1 = 2.0 * ((a - 1.0) - (a + 1.0) * cos_w0);
    let a2 = (a + 1.0) - (a - 1.0) * cos_w0 - two_sqrt_a_alpha;

    let ch = channels.max(1);
    for channel in 0..ch.min(samples.len()) {
        let (mut x1, mut x2, mut y1, mut y2) = (0.0f64, 0.0f64, 0.0f64, 0.0f64);
        let mut i = channel;
        while i < samples.len() {
            let x = samples[i];
            let y = (b0 * x + b1 * x1 + b2 * x2 - a1 * y1 - a2 * y2) / a0;
            samples[i] = y;
            x2 = x1;
            x1 = x;
            y2 = y1;
            y1 = y;
            i += ch;
        }
    }
}

/// Scales the stereo side signal of an interleaved stereo buffer.
fn scale_side(samples: &mut [f64], gain: f64) {
    for frame in samples.chunks_exact_mut(2) {
        let mid = 0.5 * (frame[0] + frame[1]);
        let side = 0.5 * (frame[0] - frame[1]) * gain;
        frame[0] = mid + side;
        frame[1] = mid - side;
    }
}

/// Narrows a stereo pair toward the center.  The alpha.5 reference was almost
/// fully decorrelated (L/R correlation ~0.04); mastering review asked for a
/// solid centered low-end/mid image with the hall providing the width.
#[inline]
fn stereo_blend(left: f64, right: f64, width: f64) -> (f64, f64) {
    let mid = 0.5 * (left + right);
    let side = 0.5 * (left - right) * width.clamp(0.0, 1.0);
    (mid + side, mid - side)
}

struct Rng {
    state: u64,
}

impl Rng {
    fn new(seed: u64) -> Self {
        Self {
            state: seed ^ 0x9E37_79B9_7F4A_7C15,
        }
    }

    #[inline]
    fn next_u64(&mut self) -> u64 {
        let mut x = self.state;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.state = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    #[inline]
    fn unit(&mut self) -> f64 {
        (self.next_u64() >> 11) as f64 / (1u64 << 53) as f64
    }

    #[inline]
    fn signed(&mut self) -> f64 {
        self.unit() * 2.0 - 1.0
    }
}

// ---------------------------------------------------------------------------
// Sine table (for fast additive bells / partials)
// ---------------------------------------------------------------------------

const SINE_SIZE: usize = 4096;

fn sine_table() -> &'static [f32; SINE_SIZE + 1] {
    static TABLE: OnceLock<[f32; SINE_SIZE + 1]> = OnceLock::new();
    TABLE.get_or_init(|| {
        let mut t = [0.0f32; SINE_SIZE + 1];
        for (i, slot) in t.iter_mut().enumerate().take(SINE_SIZE) {
            *slot = (2.0 * std::f64::consts::PI * i as f64 / SINE_SIZE as f64).sin() as f32;
        }
        t[SINE_SIZE] = t[0];
        t
    })
}

/// Fast sine lookup for a phase already normalized to `[0, 1)`.
#[inline]
fn sine_phase(phase: f64) -> f64 {
    debug_assert!((0.0..1.0).contains(&phase));
    let pos = phase * SINE_SIZE as f64;
    let index = (pos as usize).min(SINE_SIZE - 1);
    let frac = pos - index as f64;
    let t = sine_table();
    t[index] as f64 + (t[index + 1] as f64 - t[index] as f64) * frac
}

#[inline]
fn wrap_phase(phase: &mut f64, increment: f64) {
    *phase += increment;
    if *phase >= 1.0 {
        *phase -= 1.0;
    }
}

// ---------------------------------------------------------------------------
// Band-limited wavetable oscillator (reuses the MIDI synth's IFFT tables)
// ---------------------------------------------------------------------------

struct TableOsc {
    wavetable: &'static [f32; TABLE_STRIDE],
    phase: f64,
    increment: f64,
}

impl TableOsc {
    fn new(waveform: Waveform, freq: f64, phase: f64) -> Self {
        let increment = (freq / SR).clamp(0.0, 0.49);
        let fallback = table(waveform, 0.001).expect("band-limited wavetable bank");
        let wavetable = table(waveform, increment).unwrap_or(fallback);
        Self {
            wavetable,
            phase: phase - phase.floor(),
            increment,
        }
    }

    #[inline]
    fn next(&mut self, rate_scale: f64) -> f64 {
        let value = lookup_unit(self.wavetable, self.phase);
        self.phase += self.increment * rate_scale;
        if self.phase >= 1.0 {
            self.phase -= 1.0;
        }
        value
    }
}

/// Two-pole TPT state-variable low-pass with a control-rate envelope sweep.
/// `env_amount` is in the same units as `FilterSettings::env_amount`: the
/// cutoff opens by `env_amount * 3` octaves as the envelope goes 0 → 1.
struct Svf {
    ic1: f64,
    ic2: f64,
    a1: f64,
    a2: f64,
    a3: f64,
    k: f64,
    cutoff: f64,
    env_octaves: f64,
    control: u8,
    last_env: f64,
    ready: bool,
}

impl Svf {
    fn new(cutoff: f32, resonance: f32, env_amount: f32) -> Self {
        let k = 1.0 / (0.5 + resonance as f64 * 9.5);
        Self {
            ic1: 0.0,
            ic2: 0.0,
            a1: 0.0,
            a2: 0.0,
            a3: 0.0,
            k,
            cutoff: cutoff as f64,
            env_octaves: env_amount as f64 * 3.0,
            control: 0,
            last_env: -1.0,
            ready: false,
        }
    }

    #[inline]
    fn update(&mut self, env: f64) {
        let cutoff = (self.cutoff * 2.0_f64.powf(self.env_octaves * env.clamp(0.0, 1.0)))
            .clamp(20.0, 20_000.0);
        let g = (std::f64::consts::PI * cutoff / SR).tan();
        let a1 = 1.0 / (1.0 + g * (g + self.k));
        self.a1 = a1;
        self.a2 = g * a1;
        self.a3 = g * self.a2;
        self.last_env = env;
        self.ready = true;
    }

    #[inline]
    fn process(&mut self, input: f64, env: f64) -> f64 {
        if !self.ready || (self.control == 0 && (env - self.last_env).abs() > 0.003) {
            self.update(env);
        }
        self.control = self.control.wrapping_add(1) & 31;
        let v3 = input - self.ic2;
        let v1 = self.a1 * self.ic1 + self.a2 * v3;
        let v2 = self.ic2 + self.a2 * self.ic1 + self.a3 * v3;
        self.ic1 = 2.0 * v1 - self.ic1;
        self.ic2 = 2.0 * v2 - self.ic2;
        v2
    }
}

// ---------------------------------------------------------------------------
// Mix buses
// ---------------------------------------------------------------------------

struct Mix {
    frames: usize,
    dry_l: Vec<f64>,
    dry_r: Vec<f64>,
    send_l: Vec<f64>,
    send_r: Vec<f64>,
    echo_l: Vec<f64>,
    echo_r: Vec<f64>,
}

impl Mix {
    fn new(frames: usize) -> Self {
        Self {
            frames,
            dry_l: vec![0.0; frames],
            dry_r: vec![0.0; frames],
            send_l: vec![0.0; frames],
            send_r: vec![0.0; frames],
            echo_l: vec![0.0; frames],
            echo_r: vec![0.0; frames],
        }
    }

    #[inline]
    fn add(&mut self, index: usize, left: f64, right: f64, reverb: f64, echo: f64) {
        if index >= self.frames {
            return;
        }
        self.dry_l[index] += left;
        self.dry_r[index] += right;
        self.send_l[index] += left * reverb;
        self.send_r[index] += right * reverb;
        self.echo_l[index] += left * echo;
        self.echo_r[index] += right * echo;
    }

}

// ---------------------------------------------------------------------------
// Layer 1: "Spacious Sweep"-like opening lead (filtered detuned saw stack)
// ---------------------------------------------------------------------------

struct SweepSpec {
    freq: f64,
    start: f64,
    hold: f64,
    attack: f64,
    release: f64,
    amp: f64,
    pan: f32,
    cutoff: f32,
    env_amount: f32,
    resonance: f32,
    detune_cents: f64,
    octave_mix: f64,
    sub_mix: f64,
    reverb: f64,
    echo: f64,
}

fn render_sweep(mix: &mut Mix, spec: &SweepSpec) {
    let n = ((spec.hold + spec.release) * SR) as usize;
    let start = (spec.start * SR) as usize;
    if start >= mix.frames {
        return;
    }
    let detune = 2.0_f64.powf(spec.detune_cents / 1200.0);
    let mut saw_l = TableOsc::new(Waveform::Saw, spec.freq / detune, 0.11);
    let mut saw_r = TableOsc::new(Waveform::Saw, spec.freq * detune, 0.37);
    let mut oct_l = TableOsc::new(Waveform::Saw, 2.0 * spec.freq / detune, 0.23);
    let mut oct_r = TableOsc::new(Waveform::Saw, 2.0 * spec.freq * detune, 0.53);
    let mut sub_l = TableOsc::new(Waveform::Triangle, 0.5 * spec.freq, 0.19);
    let mut sub_r = TableOsc::new(Waveform::Triangle, 0.5 * spec.freq * 1.001, 0.29);

    let mut flt_a_l = Svf::new(spec.cutoff, spec.resonance, spec.env_amount);
    let mut flt_b_l = Svf::new(spec.cutoff, spec.resonance, spec.env_amount);
    let mut flt_a_r = Svf::new(spec.cutoff, spec.resonance, spec.env_amount);
    let mut flt_b_r = Svf::new(spec.cutoff, spec.resonance, spec.env_amount);
    let (gain_l, gain_r) = pan_gains(spec.pan * 0.45);

    for i in 0..n {
        let t = i as f64 / SR;
        let attack = smoothstep(t / spec.attack);
        let release = if t <= spec.hold {
            1.0
        } else {
            1.0 - smoothstep((t - spec.hold) / spec.release)
        };
        let env = attack * release;
        if env <= 0.0 {
            continue;
        }
        // The filter opens with the attack, overshoots slightly, then settles.
        let sweep_env = smoothstep(t / (spec.attack * 0.85))
            * (0.66 + 0.34 * (-((t - spec.attack * 0.85).max(0.0)) * 0.8).exp());
        let filter_env = sweep_env.clamp(0.0, 1.0);

        let vibrato = 1.0
            + 0.0022
                * (2.0 * std::f64::consts::PI * 4.6 * t).sin()
                * smoothstep((t - 0.18) / 0.65);
        let l_raw = 0.72 * saw_l.next(vibrato)
            + spec.octave_mix * oct_l.next(vibrato)
            + spec.sub_mix * sub_l.next(vibrato);
        let r_raw = 0.72 * saw_r.next(vibrato)
            + spec.octave_mix * oct_r.next(vibrato)
            + spec.sub_mix * sub_r.next(vibrato);
        let l = flt_b_l.process(flt_a_l.process(l_raw, filter_env), filter_env);
        let r = flt_b_r.process(flt_a_r.process(r_raw, filter_env), filter_env);
        let (l, r) = stereo_blend(l, r, 0.40);
        let level = env * spec.amp;
        mix.add(
            start + i,
            l * level * gain_l,
            r * level * gain_r,
            spec.reverb,
            spec.echo,
        );
    }
}

// ---------------------------------------------------------------------------
// Layer 2: lush string/choir-like pads (three detuned saws per side + LP)
// ---------------------------------------------------------------------------

struct PadSpec {
    freq: f64,
    start: f64,
    hold: f64,
    attack: f64,
    release: f64,
    amp: f64,
    pan: f32,
    cutoff: f32,
    env_amount: f32,
    resonance: f32,
    detune_cents: f64,
    vibrato: f64,
    reverb: f64,
    echo: f64,
}

fn render_pad(mix: &mut Mix, spec: &PadSpec) {
    let n = ((spec.hold + spec.release) * SR) as usize;
    let start = (spec.start * SR) as usize;
    if start >= mix.frames {
        return;
    }
    let d = 2.0_f64.powf(spec.detune_cents / 1200.0);
    let d_small = 2.0_f64.powf(spec.detune_cents * 0.35 / 1200.0);
    // Three oscillators per channel, with slightly different detune patterns
    // left/right for wide, slowly moving chorus.
    let mut l_osc = [
        TableOsc::new(Waveform::Saw, spec.freq / d, 0.07),
        TableOsc::new(Waveform::Saw, spec.freq * d_small, 0.22),
        TableOsc::new(Waveform::Saw, spec.freq * 1.0011, 0.43),
    ];
    let mut r_osc = [
        TableOsc::new(Waveform::Saw, spec.freq / 1.0011, 0.13),
        TableOsc::new(Waveform::Saw, spec.freq / d_small, 0.31),
        TableOsc::new(Waveform::Saw, spec.freq * d, 0.57),
    ];
    let mut flt_a_l = Svf::new(spec.cutoff, spec.resonance, spec.env_amount);
    let mut flt_b_l = Svf::new(spec.cutoff, spec.resonance, spec.env_amount);
    let mut flt_a_r = Svf::new(spec.cutoff, spec.resonance, spec.env_amount);
    let mut flt_b_r = Svf::new(spec.cutoff, spec.resonance, spec.env_amount);
    let (gain_l, gain_r) = pan_gains(spec.pan * 0.45);

    for i in 0..n {
        let t = i as f64 / SR;
        let attack = smoothstep(t / spec.attack);
        let release = if t <= spec.hold {
            1.0
        } else {
            1.0 - smoothstep((t - spec.hold) / spec.release)
        };
        let env = attack * release;
        if env <= 0.0 {
            continue;
        }
        let filter_env = (attack * (0.72 + 0.28 * (-(t / 2.2)).exp())).clamp(0.0, 1.0);
        let vibrato = 1.0
            + spec.vibrato * (2.0 * std::f64::consts::PI * 4.9 * t).sin() * smoothstep((t - 0.35) / 0.8);
        let slow_lfo_l = 1.0 + 0.035 * (2.0 * std::f64::consts::PI * 0.17 * t + 0.4).sin();
        let slow_lfo_r = 1.0 + 0.035 * (2.0 * std::f64::consts::PI * 0.19 * t + 1.7).sin();

        let l_raw = (l_osc[0].next(vibrato) + l_osc[1].next(vibrato) + l_osc[2].next(vibrato)) / 3.0;
        let r_raw = (r_osc[0].next(vibrato) + r_osc[1].next(vibrato) + r_osc[2].next(vibrato)) / 3.0;
        let l = flt_b_l.process(flt_a_l.process(l_raw, filter_env), filter_env);
        let r = flt_b_r.process(flt_a_r.process(r_raw, filter_env), filter_env);
        let (l, r) = stereo_blend(l, r, 0.35);
        let level = env * spec.amp;
        mix.add(
            start + i,
            l * level * gain_l * slow_lfo_l,
            r * level * gain_r * slow_lfo_r,
            spec.reverb,
            spec.echo,
        );
    }
}

// ---------------------------------------------------------------------------
// Layer 3: twinkling and low bells (inharmonic additive synthesis)
// ---------------------------------------------------------------------------

struct BellSpec {
    freq: f64,
    start: f64,
    amp: f64,
    pan: f32,
    decay: f64,
    /// Maximum render duration in seconds (tail is also covered by reverb).
    max_seconds: f64,
    detune_cents: f64,
    low: bool,
    reverb: f64,
    echo: f64,
}

const TWINKLE_RATIOS: [f64; 6] = [1.0, 2.0, 2.76, 4.07, 5.40, 6.80];
// Warmer bell spectrum after mastering review: the upper partials were
// dominating the 2–6 kHz band and made the old reference sound glassy/thin.
const TWINKLE_AMPS: [f64; 6] = [1.0, 0.46, 0.37, 0.34, 0.26, 0.18];
const TWINKLE_RATES: [f64; 6] = [1.0, 1.45, 1.85, 2.4, 3.0, 3.8];

const LOW_RATIOS: [f64; 6] = [0.5, 1.0, 1.5, 2.0, 2.76, 3.93];
const LOW_AMPS: [f64; 6] = [0.62, 1.0, 0.34, 0.30, 0.18, 0.11];
const LOW_RATES: [f64; 6] = [0.8, 1.0, 1.5, 1.8, 2.5, 3.2];

fn render_bell(mix: &mut Mix, spec: &BellSpec) {
    let (ratios, amps, rates) = if spec.low {
        (&LOW_RATIOS, &LOW_AMPS, &LOW_RATES)
    } else {
        (&TWINKLE_RATIOS, &TWINKLE_AMPS, &TWINKLE_RATES)
    };
    let span_seconds = (spec.decay * 2.8).min(spec.max_seconds).max(0.15);
    let n = (span_seconds * SR) as usize;
    let start = (spec.start * SR) as usize;
    if start >= mix.frames {
        return;
    }
    let detune = 2.0_f64.powf(spec.detune_cents / 1200.0);
    let mut phase_l = [0.0f64; 6];
    let mut phase_r = [0.0f64; 6];
    let mut inc_l = [0.0f64; 6];
    let mut inc_r = [0.0f64; 6];
    let mut env_l = [1.0f64; 6];
    let mut env_r = [1.0f64; 6];
    let mut step_l = [0.0f64; 6];
    let mut step_r = [0.0f64; 6];
    for p in 0..6 {
        let f_l = spec.freq * ratios[p] / detune;
        let f_r = spec.freq * ratios[p] * detune;
        inc_l[p] = (f_l / SR).clamp(0.0, 0.499);
        inc_r[p] = (f_r / SR).clamp(0.0, 0.499);
        let decay = (spec.decay / rates[p]).max(0.02);
        step_l[p] = (-1.0 / (decay * SR)).exp();
        step_r[p] = (-1.0 / (decay * SR)).exp();
        phase_l[p] = (0.13 * p as f64) % 1.0;
        phase_r[p] = (0.21 * p as f64 + 0.07) % 1.0;
    }
    let (gain_l, gain_r) = pan_gains(spec.pan * 0.65);
    let attack_frames = (0.0035 * SR).max(1.0);
    let mut tick_env = 1.0f64;
    let tick_step = (-1.0 / (0.006 * SR)).exp();
    let tick_inc = (spec.freq * 4.17 / SR).min(0.49);
    let mut tick_phase = 0.0f64;
    let tick_amount = if spec.low { 0.035 } else { 0.10 };

    for i in 0..n {
        let attack = smoothstep(i as f64 / attack_frames);
        let mut left = 0.0;
        let mut right = 0.0;
        for p in 0..6 {
            left += env_l[p] * amps[p] * sine_phase(phase_l[p]);
            right += env_r[p] * amps[p] * sine_phase(phase_r[p]);
            env_l[p] *= step_l[p];
            env_r[p] *= step_r[p];
            wrap_phase(&mut phase_l[p], inc_l[p]);
            wrap_phase(&mut phase_r[p], inc_r[p]);
        }
        let tick = tick_amount * tick_env * sine_phase(tick_phase);
        tick_env *= tick_step;
        wrap_phase(&mut tick_phase, tick_inc);
        let level = attack * spec.amp;
        let (l, r) = stereo_blend((left + tick) * gain_l, (right + tick) * gain_r, 0.45);
        mix.add(start + i, l * level, r * level, spec.reverb, spec.echo);
    }
}

// ---------------------------------------------------------------------------
// Layer 4: reversed-glass style swoosh
// ---------------------------------------------------------------------------

fn render_glass_swoosh(mix: &mut Mix, start_seconds: f64, duration_seconds: f64, amp: f64, seed: u64) {
    let n = (duration_seconds * SR) as usize;
    let mut forward_l = vec![0.0f64; n];
    let mut forward_r = vec![0.0f64; n];

    // Stereo decaying high-passed noise cloud (shatter-like).
    let mut rng_l = Rng::new(seed ^ 0x1111_2222_3333_4444);
    let mut rng_r = Rng::new(seed ^ 0x5555_6666_7777_8888);
    let mut hp_l = 0.0f64;
    let mut hp_r = 0.0f64;
    let mut prev_l = 0.0f64;
    let mut prev_r = 0.0f64;
    for i in 0..n {
        let t = i as f64 / SR;
        let env = (-t * 6.5).exp();
        let xl = rng_l.signed();
        let xr = rng_r.signed();
        // One-pole high-pass (~2.2 kHz at 48 kHz) keeps the shatter airy.
        hp_l = 0.88 * (hp_l + xl - prev_l);
        hp_r = 0.88 * (hp_r + xr - prev_r);
        prev_l = xl;
        prev_r = xr;
        forward_l[i] += hp_l * env * 0.32;
        forward_r[i] += hp_r * env * 0.32;
    }

    // Many tiny glassy pings whose density falls off over the forward time:
    // after reversal this becomes a rising, sparkling swell that peaks sharply.
    let mut rng = Rng::new(seed ^ 0xA5A5_5A5A_1234_5678);
    for _ in 0..150 {
        let u = rng.unit();
        let t0 = u * u * 0.42 * duration_seconds;
        let t0_index = (t0 * SR) as usize;
        if t0_index >= n {
            continue;
        }
        let freq = 1700.0 * (5.6_f64.powf(rng.unit())); // ~1.7..9.5 kHz
        let decay = 0.008 + rng.unit() * 0.07;
        let ping_amp = 0.06 + rng.unit() * 0.28;
        let pan = rng.signed() as f32;
        let (gl, gr) = pan_gains(pan);
        let ping_frames = ((decay * 4.0) * SR) as usize;
        let inc1 = freq / SR;
        let inc2 = (freq * 2.76 / SR).min(0.49);
        let inc3 = (freq * 4.07 / SR).min(0.49);
        let step = (-1.0 / (decay * SR)).exp();
        let mut env = 1.0f64;
        let mut p1 = rng.unit();
        let mut p2 = rng.unit();
        let mut p3 = rng.unit();
        for j in 0..ping_frames {
            let idx = t0_index + j;
            if idx >= n {
                break;
            }
            let s = env
                * (sine_phase(p1) + 0.45 * sine_phase(p2) + 0.25 * sine_phase(p3))
                * ping_amp
                * 0.55;
            forward_l[idx] += s * gl;
            forward_r[idx] += s * gr;
            env *= step;
            wrap_phase(&mut p1, inc1);
            wrap_phase(&mut p2, inc2);
            wrap_phase(&mut p3, inc3);
        }
    }

    let peak = forward_l
        .iter()
        .chain(forward_r.iter())
        .fold(0.0f64, |m, &v| m.max(v.abs()))
        .max(1e-9);
    let scale = amp / peak;
    let start = (start_seconds * SR) as usize;
    let fade_in = (0.06 * SR) as usize;
    let fade_out = (0.006 * SR) as usize;
    for i in 0..n {
        let reversed = n - 1 - i;
        let mut window = 1.0;
        if i < fade_in {
            window *= smoothstep(i as f64 / fade_in as f64);
        }
        if i + fade_out >= n {
            window *= smoothstep((n - i) as f64 / fade_out as f64);
        }
        let l = forward_l[reversed] * scale * window;
        let r = forward_r[reversed] * scale * window;
        mix.add(start + i, l, r, 1.15, 0.25);
    }
}

// ---------------------------------------------------------------------------
// Layer 5: airy noise bed for space and "air"
// ---------------------------------------------------------------------------

fn render_air_bed(mix: &mut Mix) {
    let mut rng_l = Rng::new(0x0B0A_1D00_2026_0001);
    let mut rng_r = Rng::new(0x0B0A_1D00_2026_0002);
    let mut lp_l = 0.0f64;
    let mut lp_r = 0.0f64;
    let mut prev_l = 0.0f64;
    let mut prev_r = 0.0f64;
    let lp_coef = 1.0 - (-2.0 * std::f64::consts::PI * 3600.0 / SR).exp();
    let hp_coef = 0.93;
    for i in 0..mix.frames {
        let t = i as f64 / SR;
        // Slow swell: present from the start, opens up at the finale moment,
        // stays as air through the body, then breathes in three soft washes
        // through the afterglow coda before closing with the piece.
        let rise = smoothstep(t / 0.8);
        let middle = 0.55 + 0.45 * smoothstep((t - 1.7) / 1.2);
        let finale = 0.75 + 0.25 * smoothstep((t - 3.1) / 0.8);
        let fall = 1.0 - 0.78 * smoothstep((t - 8.6) / 5.4);
        let breath1 = 0.60 * (-((t - 10.35) / 0.75).powi(2)).exp();
        let breath2 = 0.48 * (-((t - 12.25) / 0.85).powi(2)).exp();
        let breath3 = 0.18 * (-((t - 13.55) / 0.70).powi(2)).exp();
        let coda_breath = 1.0 + breath1 + breath2 + breath3;
        let end = 1.0 - smoothstep((t - 13.0) / 1.5);
        let env = rise * middle * finale * fall * coda_breath * end;
        let xl = rng_l.signed();
        let xr = rng_r.signed();
        let hl = hp_coef * (lp_l + xl - prev_l);
        let hr = hp_coef * (lp_r + xr - prev_r);
        prev_l = xl;
        prev_r = xr;
        lp_l += lp_coef * (hl - lp_l);
        lp_r += lp_coef * (hr - lp_r);
        let level = env * 0.058;
        let (l, r) = stereo_blend(lp_l, lp_r, 0.55);
        mix.add(i, l * level, r * level, 0.9, 0.0);
    }
}

// ---------------------------------------------------------------------------
// Layer 6: deep sub/low drone (centered foundation)
// ---------------------------------------------------------------------------

struct SubEvent {
    start: f64,
    hold: f64,
    attack: f64,
    release: f64,
    amp: f64,
}

impl SubEvent {
    #[inline]
    fn env(&self, t: f64) -> f64 {
        let dt = t - self.start;
        if dt <= 0.0 || dt >= self.hold + self.release {
            return 0.0;
        }
        let attack = smoothstep(dt / self.attack.max(1e-6));
        let release = if dt <= self.hold {
            1.0
        } else {
            1.0 - smoothstep((dt - self.hold) / self.release.max(1e-6))
        };
        attack * release * self.amp
    }
}

/// A soft, mono-centered sub/low layer: sine fundamental + octave + a low-passed
/// saw pair for 100–500 Hz body.  Mastering review found the alpha.5 reference
/// was thin in the sub band (sub120 −6.9 dB relative) and almost fully
/// decorrelated; this layer gives the piece its warm, grounded foundation.
///
/// Unlike independent note events, every pitch runs on one continuous-phase
/// oscillator.  Several amplitude envelopes may overlap on the same pitch and
/// simply add constructively — arbitrary-phase sine/saw restarts cancelled and
/// caused ±7 dB holes in the earlier draft.
fn render_sub_pitch(
    mix: &mut Mix,
    freq: f64,
    cutoff: f32,
    reverb: f64,
    echo: f64,
    events: &[SubEvent],
) {
    let mut phase = 0.0f64;
    let inc = freq / SR;
    let mut saw_l = TableOsc::new(Waveform::Saw, freq * 0.9965, 0.07);
    let mut saw_r = TableOsc::new(Waveform::Saw, freq * 1.0035, 0.31);
    let mut flt_l = Svf::new(cutoff, 0.10, 0.25);
    let mut flt_r = Svf::new(cutoff, 0.10, 0.25);
    for i in 0..mix.frames {
        let t = i as f64 / SR;
        let mut env = 0.0;
        for ev in events {
            env += ev.env(t);
        }
        // Oscillators and filters run continuously; only the mix send is gated.
        let drift = 1.0 + 0.05 * (2.0 * std::f64::consts::PI * 0.11 * t + 0.7).sin();
        let fundamental = sine_phase(phase);
        wrap_phase(&mut phase, inc);
        let p2 = if phase * 2.0 >= 1.0 { phase * 2.0 - 1.0 } else { phase * 2.0 };
        let octave = 0.16 * sine_phase(p2);
        let sl = flt_l.process(saw_l.next(1.0), 0.62);
        let sr = flt_r.process(saw_r.next(1.0), 0.62);
        if env <= 1e-9 {
            continue;
        }
        let level = env * drift;
        // 0.72 sub fundamental + 0.16 octave + 0.46 low-passed saw body
        // (harmonics up to ~500 Hz) → strong sub AND 120–500 Hz warmth.
        let center = (0.72 * fundamental + octave + 0.46 * 0.5 * (sl + sr)) * level;
        let side = (sl - sr) * 0.10 * level;
        mix.add(i, center + side, center - side, reverb, echo);
    }
}

fn schedule_sub_drone(mix: &mut Mix) {
    const C2: f64 = 65.41;
    const C1: f64 = 32.70;
    const G1: f64 = 49.00;
    const F1: f64 = 43.65;
    let ev = |start, hold, attack, release, amp| SubEvent {
        start,
        hold,
        attack,
        release,
        amp,
    };

    // C2 (65.4 Hz): opening → sustained finale/body → three coda swells.
    render_sub_pitch(
        mix,
        C2,
        450.0,
        0.50,
        0.10,
        &[
            ev(0.38, 1.98, 0.18, 0.70, 1.02),   // opening, ends 3.06
            ev(2.82, 4.95, 0.20, 1.45, 0.90),   // finale 3.02 → body, ends 9.22
            ev(3.18, 1.25, 0.25, 0.80, 0.34),   // gong-like arrival push 3.43–5.23
            ev(10.65, 0.55, 0.40, 0.90, 0.70),  // coda swell 1, ends 12.10
            ev(12.25, 0.40, 0.40, 0.80, 0.27),  // coda swell 2, ends 13.45
            ev(13.85, 0.20, 0.40, 0.70, 0.022), // final tail, ends 14.75
        ],
    );
    // C1 (32.7 Hz) sub-octave: opening and grand arrival.
    render_sub_pitch(
        mix,
        C1,
        380.0,
        0.40,
        0.00,
        &[
            ev(0.65, 1.45, 0.25, 0.50, 0.58), // opening, ends 2.60
            ev(2.86, 2.30, 0.20, 0.85, 0.52), // grand arrival, ends 6.01
        ],
    );
    // G1 (49 Hz): opening dominant, body bridge, coda swell.
    render_sub_pitch(
        mix,
        G1,
        430.0,
        0.55,
        0.14,
        &[
            ev(0.02, 0.66, 0.10, 0.55, 1.00),  // opening, ends 1.23
            ev(4.85, 2.15, 0.80, 1.75, 0.58),  // body, ends 8.75
            ev(11.50, 0.55, 0.42, 0.90, 0.60), // coda, ends 12.95
        ],
    );
    // F1 (43.65 Hz): afterglow swells.
    render_sub_pitch(
        mix,
        F1,
        425.0,
        0.65,
        0.20,
        &[
            ev(8.20, 1.40, 0.75, 0.50, 0.68), // ends 10.10
            ev(10.10, 0.55, 0.40, 0.90, 0.58), // ends 11.55
            ev(13.10, 0.30, 0.40, 0.70, 0.018), // ends 14.10
        ],
    );
}

// ---------------------------------------------------------------------------
// Layer 7: soft band-limited noise washes (coda "post-effects")
// ---------------------------------------------------------------------------

fn render_soft_noise_swell(
    mix: &mut Mix,
    start_seconds: f64,
    duration_seconds: f64,
    amp: f64,
    cutoff_hz: f64,
    seed: u64,
) {
    let n = (duration_seconds * SR) as usize;
    let start = (start_seconds * SR) as usize;
    if start >= mix.frames {
        return;
    }
    let mut rng_l = Rng::new(seed ^ 0x1357_9BDF_2468_ACE0);
    let mut rng_r = Rng::new(seed ^ 0x0ECA_8642_FDB9_7531);
    let alpha = 1.0 - (-2.0 * std::f64::consts::PI * cutoff_hz / SR).exp();
    let (mut lp_l, mut lp_r) = (0.0f64, 0.0f64);
    let (mut lp2_l, mut lp2_r) = (0.0f64, 0.0f64);
    let rise = duration_seconds * 0.55;
    let fall = duration_seconds * 0.45;
    for i in 0..n {
        let t = i as f64 / SR;
        let env = smoothstep(t / rise) * (1.0 - smoothstep((t - rise) / fall.max(1e-6)));
        let xl = rng_l.signed();
        let xr = rng_r.signed();
        lp_l += alpha * (xl - lp_l);
        lp_r += alpha * (xr - lp_r);
        lp2_l += alpha * (lp_l - lp2_l);
        lp2_r += alpha * (lp_r - lp2_r);
        let (l, r) = stereo_blend(lp2_l, lp2_r, 0.65);
        let level = env * amp;
        mix.add(start + i, l * level, r * level, 1.45, 0.30);
    }
}

fn schedule_coda_effects(mix: &mut Mix) {
    // Reversed-glass micro-swooshes: smaller echoes of the main 1.7–3.1 s
    // gesture, rising through the afterglow.  Peak times: start + duration.
    render_glass_swoosh(mix, 8.24, 0.92, 0.150, 0x5053_3139_0001);
    render_glass_swoosh(mix, 10.10, 0.78, 0.090, 0x5053_3139_0002);
    render_glass_swoosh(mix, 11.90, 0.86, 0.055, 0x5053_3139_0003);
    render_glass_swoosh(mix, 13.05, 0.66, 0.014, 0x5053_3139_0004);

    // Soft "wind" / hall-air washes between the swells.
    render_soft_noise_swell(mix, 8.45, 0.95, 0.050, 1600.0, 0xC0DA_0001);
    render_soft_noise_swell(mix, 10.10, 1.05, 0.036, 1400.0, 0xC0DA_0002);
    render_soft_noise_swell(mix, 11.55, 1.15, 0.026, 1300.0, 0xC0DA_0003);
    render_soft_noise_swell(mix, 12.80, 1.10, 0.017, 1500.0, 0xC0DA_0004);
    render_soft_noise_swell(mix, 13.70, 1.05, 0.004, 1200.0, 0xC0DA_0005);
}

// ---------------------------------------------------------------------------
// Ping-pong echo + 8-comb/4-allpass hall reverb (original, f64)
// ---------------------------------------------------------------------------

fn ping_pong(input_l: &[f64], input_r: &[f64], delay_seconds: f64, feedback: f64) -> (Vec<f64>, Vec<f64>) {
    let n = input_l.len();
    let delay = (delay_seconds * SR).round().max(1.0) as usize;
    let mut buf_l = vec![0.0f64; delay];
    let mut buf_r = vec![0.0f64; delay];
    let mut out_l = vec![0.0f64; n];
    let mut out_r = vec![0.0f64; n];
    let mut index = 0usize;
    for i in 0..n {
        let dl = buf_l[index];
        let dr = buf_r[index];
        out_l[i] = dl;
        out_r[i] = dr;
        // Cross-feedback produces alternating left/right repeats.
        buf_l[index] = input_l[i] * 0.70 + input_r[i] * 0.20 + dr * feedback;
        buf_r[index] = input_r[i] * 0.70 + input_l[i] * 0.20 + dl * feedback;
        index += 1;
        if index == delay {
            index = 0;
        }
    }
    (out_l, out_r)
}

struct Comb {
    buffer: Vec<f64>,
    index: usize,
    filter_store: f64,
    feedback: f64,
    damping: f64,
}

impl Comb {
    fn new(length: usize, feedback: f64, damping: f64) -> Self {
        Self {
            buffer: vec![0.0; length.max(1)],
            index: 0,
            filter_store: 0.0,
            feedback,
            damping,
        }
    }

    #[inline]
    fn process(&mut self, input: f64) -> f64 {
        let output = self.buffer[self.index];
        self.filter_store = output * (1.0 - self.damping) + self.filter_store * self.damping;
        self.buffer[self.index] = input + self.filter_store * self.feedback;
        self.index += 1;
        if self.index == self.buffer.len() {
            self.index = 0;
        }
        output
    }
}

struct AllPass {
    buffer: Vec<f64>,
    index: usize,
}

impl AllPass {
    fn new(length: usize) -> Self {
        Self {
            buffer: vec![0.0; length.max(1)],
            index: 0,
        }
    }

    #[inline]
    fn process(&mut self, input: f64) -> f64 {
        let buffered = self.buffer[self.index];
        let output = -input + buffered;
        self.buffer[self.index] = input + buffered * 0.5;
        self.index += 1;
        if self.index == self.buffer.len() {
            self.index = 0;
        }
        output
    }
}

struct HallReverb {
    combs_l: Vec<Comb>,
    combs_r: Vec<Comb>,
    aps_l: Vec<AllPass>,
    aps_r: Vec<AllPass>,
    predelay_l: Vec<f64>,
    predelay_r: Vec<f64>,
    predelay_index: usize,
    input_gain: f64,
    wet_gain: f64,
}

impl HallReverb {
    fn new(feedback: f64, damping: f64, input_gain: f64, wet_gain: f64) -> Self {
        // Freeverb-style mutually prime delay lengths, rescaled from 44.1 to
        // 48 kHz, with a 25-sample stereo offset on the right.
        let scale = 48_000.0 / 44_100.0;
        let comb_delays = [1116usize, 1188, 1277, 1356, 1422, 1491, 1557, 1617];
        let ap_delays = [556usize, 441, 341, 225];
        let mut combs_l = Vec::with_capacity(8);
        let mut combs_r = Vec::with_capacity(8);
        for &d in &comb_delays {
            let len = (d as f64 * scale).round() as usize;
            combs_l.push(Comb::new(len, feedback, damping));
            combs_r.push(Comb::new(len + 25, feedback, damping));
        }
        let mut aps_l = Vec::with_capacity(4);
        let mut aps_r = Vec::with_capacity(4);
        for &d in &ap_delays {
            let len = (d as f64 * scale).round() as usize;
            aps_l.push(AllPass::new(len));
            aps_r.push(AllPass::new(len + 25));
        }
        let pre = (0.022 * SR) as usize;
        Self {
            combs_l,
            combs_r,
            aps_l,
            aps_r,
            predelay_l: vec![0.0; pre],
            predelay_r: vec![0.0; pre],
            predelay_index: 0,
            input_gain,
            wet_gain,
        }
    }

    fn process(&mut self, input_l: &[f64], input_r: &[f64]) -> (Vec<f64>, Vec<f64>) {
        let n = input_l.len();
        let mut out_l = vec![0.0f64; n];
        let mut out_r = vec![0.0f64; n];
        let pre_len = self.predelay_l.len();
        for i in 0..n {
            let delayed_l = self.predelay_l[self.predelay_index];
            let delayed_r = self.predelay_r[self.predelay_index];
            self.predelay_l[self.predelay_index] = input_l[i];
            self.predelay_r[self.predelay_index] = input_r[i];
            self.predelay_index += 1;
            if self.predelay_index == pre_len {
                self.predelay_index = 0;
            }
            let in_l = (delayed_l + 0.12 * delayed_r) * self.input_gain;
            let in_r = (delayed_r + 0.12 * delayed_l) * self.input_gain;
            let mut l = 0.0;
            for comb in &mut self.combs_l {
                l += comb.process(in_l);
            }
            for ap in &mut self.aps_l {
                l = ap.process(l);
            }
            let mut r = 0.0;
            for comb in &mut self.combs_r {
                r += comb.process(in_r);
            }
            for ap in &mut self.aps_r {
                r = ap.process(r);
            }
            out_l[i] = l * self.wet_gain;
            out_r[i] = r * self.wet_gain;
        }
        (out_l, out_r)
    }
}

// ---------------------------------------------------------------------------
// Composition
// ---------------------------------------------------------------------------

fn schedule_sweep_lead(mix: &mut Mix) {
    // Opening: G (dominant) → C (tonic), warm and centered.  After mastering
    // review the sweeps are darker (cutoff 320–460 Hz), carry more sub and
    // feed a longer echo/hall so the opening reads as a deep, spacious swell
    // rather than a bright lead in front of the mix.
    let specs = [
        SweepSpec {
            freq: note_hz(43.0), // G2, 98.0 Hz
            start: 0.08,
            hold: 0.74,
            attack: 0.22,
            release: 0.60,
            amp: 0.54,
            pan: -0.18,
            cutoff: 320.0,
            env_amount: 0.86,
            resonance: 0.50,
            detune_cents: 6.0,
            octave_mix: 0.16,
            sub_mix: 0.40,
            reverb: 1.25,
            echo: 0.16,
        },
        SweepSpec {
            freq: note_hz(55.0), // G3, 196.0 Hz
            start: 0.11,
            hold: 0.66,
            attack: 0.20,
            release: 0.55,
            amp: 0.23,
            pan: 0.22,
            cutoff: 430.0,
            env_amount: 0.84,
            resonance: 0.44,
            detune_cents: -5.0,
            octave_mix: 0.12,
            sub_mix: 0.24,
            reverb: 1.30,
            echo: 0.20,
        },
        SweepSpec {
            freq: note_hz(48.0), // C3, 130.81 Hz
            start: 0.90,
            hold: 1.28,
            attack: 0.24,
            release: 1.10,
            amp: 0.58,
            pan: 0.16,
            cutoff: 330.0,
            env_amount: 0.86,
            resonance: 0.48,
            detune_cents: 6.0,
            octave_mix: 0.18,
            sub_mix: 0.40,
            reverb: 1.25,
            echo: 0.16,
        },
        SweepSpec {
            freq: note_hz(60.0), // C4, 261.63 Hz
            start: 0.93,
            hold: 1.18,
            attack: 0.22,
            release: 1.00,
            amp: 0.25,
            pan: -0.22,
            cutoff: 460.0,
            env_amount: 0.84,
            resonance: 0.42,
            detune_cents: -5.0,
            octave_mix: 0.15,
            sub_mix: 0.20,
            reverb: 1.30,
            echo: 0.20,
        },
    ];
    for spec in &specs {
        render_sweep(mix, spec);
    }
}

fn schedule_pads(mix: &mut Mix) {
    let c4 = note_hz(60.0);

    // Phase I/II: warm, darker string pad on C major carrying under the bells
    // and the swoosh.  Its release now bridges into the finale body.
    for &(note, amp, pan, cutoff, detune) in &[
        (48.0, 0.210, -0.35, 430.0, 8.0), // C3
        (55.0, 0.170, 0.35, 470.0, 8.0),  // G3
        (60.0, 0.140, -0.20, 520.0, 8.0), // C4
        (64.0, 0.080, 0.22, 580.0, 7.0),  // E4
        (67.0, 0.055, -0.08, 640.0, 6.0), // G4
    ] {
        render_pad(
            mix,
            &PadSpec {
                freq: note_hz(note),
                start: 0.82,
                hold: 3.33,
                attack: 0.34,
                release: 2.0,
                amp,
                pan,
                cutoff,
                env_amount: 0.50,
                resonance: 0.10,
                detune_cents: detune,
                vibrato: 0.0014,
                reverb: 1.25,
                echo: 0.14,
            },
        );
    }

    // Low strings / cello body (from 0.9 s): dedicated 120–500 Hz warmth.
    // Mastering analysis showed alpha.5 was sub-heavy but hollow in the low
    // mids (low band −13.5 dB vs −8.8 dB in the reference).
    for &(note, amp, pan, cutoff, detune) in &[
        (36.0, 0.18, -0.15, 430.0, 5.0), // C2
        (43.0, 0.15, 0.15, 460.0, 5.0),  // G2
        (48.0, 0.25, -0.20, 500.0, 6.0), // C3
        (55.0, 0.17, 0.20, 520.0, 6.0),  // G3
        (60.0, 0.11, -0.10, 540.0, 6.0), // C4
    ] {
        render_pad(
            mix,
            &PadSpec {
                freq: note_hz(note),
                start: 0.90,
                hold: 3.50,
                attack: 0.48,
                release: 2.00,
                amp,
                pan,
                cutoff,
                env_amount: 0.45,
                resonance: 0.06,
                detune_cents: detune,
                vibrato: 0.0011,
                reverb: 1.00,
                echo: 0.12,
            },
        );
    }

    // Finale: ethereal strings/choir in just intonation, built on perfect
    // fourths / quartal open harmony (C–F–G) with a soft major third above.
    // Held from 3.0 s through the 8–9 s transition, then releasing into the
    // afterglow coda.  C2/C3 cello anchors sit underneath the open voicing.
    let finale_notes: [(f64, f64, f32, f32, f64); 8] = [
        (c4 / 2.0, 0.220, -0.28, 410.0, 7.0),             // C3
        (c4, 0.165, 0.26, 520.0, 7.0),                    // C4
        (c4 * 4.0 / 3.0, 0.118, -0.34, 550.0, 7.0),       // F4 (pure 4th)
        (c4 * 3.0 / 2.0, 0.112, 0.34, 590.0, 7.0),        // G4 (pure 5th)
        (c4 * 2.0, 0.078, -0.14, 650.0, 8.0),             // C5
        (c4 * 5.0 / 4.0, 0.032, 0.16, 700.0, 6.0),        // E5 (soft 3rd)
        (c4 * 8.0 / 3.0, 0.036, -0.28, 760.0, 6.0),       // F5 (pure 4th above C5)
        (c4 * 3.0, 0.032, 0.28, 800.0, 6.0),              // G5
    ];
    for &(freq, amp, pan, cutoff, detune) in &finale_notes {
        render_pad(
            mix,
            &PadSpec {
                freq,
                start: 3.00,
                hold: 4.60,
                attack: 0.62,
                release: 2.40,
                amp,
                pan,
                cutoff,
                env_amount: 0.55,
                resonance: 0.08,
                detune_cents: detune,
                vibrato: 0.0018,
                reverb: 1.38,
                echo: 0.17,
            },
        );
    }

    // Airy high "choir/strings" halo for the finale (kept well behind the mix).
    for &(freq, amp, pan) in &[
        (c4 * 3.0, 0.026, -0.22),        // G5
        (c4 * 4.0, 0.021, 0.22),         // C6
        (c4 * 16.0 / 3.0, 0.015, 0.0),   // F6-ish (pure fourth)
    ] {
        render_pad(
            mix,
            &PadSpec {
                freq,
                start: 3.15,
                hold: 3.10,
                attack: 1.00,
                release: 2.70,
                amp,
                pan,
                cutoff: 900.0,
                env_amount: 0.42,
                resonance: 0.06,
                detune_cents: 6.0,
                vibrato: 0.0022,
                reverb: 1.55,
                echo: 0.20,
            },
        );
    }

    // Finale cello/low-string foundation (3.0–9.7 s) in 120–500 Hz.
    for &(note, amp, pan, cutoff, detune) in &[
        (36.0, 0.25, -0.12, 450.0, 5.0), // C2
        (48.0, 0.28, 0.12, 490.0, 6.0),  // C3
        (53.0, 0.17, -0.20, 500.0, 6.0), // F3
        (55.0, 0.19, 0.20, 520.0, 6.0),  // G3
        (60.0, 0.12, -0.08, 540.0, 6.0), // C4
        (65.0, 0.055, 0.14, 560.0, 6.0), // F4
    ] {
        render_pad(
            mix,
            &PadSpec {
                freq: note_hz(note),
                start: 3.00,
                hold: 4.50,
                attack: 0.45,
                release: 2.20,
                amp,
                pan,
                cutoff,
                env_amount: 0.48,
                resonance: 0.06,
                detune_cents: detune,
                vibrato: 0.0012,
                reverb: 1.05,
                echo: 0.12,
            },
        );
    }

    // Body bridge (5.2–10.4 s): a slow quartal colour shift under the sustained
    // finale, giving the middle of the piece a harmonic arc rather than a
    // static pad.  Low/mid voicing keeps the 2–6 kHz band open.
    for &(freq, amp, pan, cutoff, detune) in &[
        (c4 / 2.0, 0.130, -0.24, 410.0, 7.0),             // C3
        (c4 * 4.0 / 3.0 / 2.0, 0.105, 0.26, 430.0, 7.0),  // F3 (4th below C4)
        (c4 * 3.0 / 4.0, 0.110, -0.32, 460.0, 7.0),       // G3 (5th below C4)
        (c4, 0.095, 0.22, 520.0, 8.0),                    // C4
        (c4 * 4.0 / 3.0, 0.055, -0.28, 560.0, 7.0),       // F4
        (c4 * 3.0 / 2.0, 0.050, 0.30, 600.0, 7.0),        // G4
    ] {
        render_pad(
            mix,
            &PadSpec {
                freq,
                start: 5.20,
                hold: 2.60,
                attack: 0.90,
                release: 1.80,
                amp,
                pan,
                cutoff,
                env_amount: 0.50,
                resonance: 0.08,
                detune_cents: detune,
                vibrato: 0.0016,
                reverb: 1.35,
                echo: 0.16,
            },
        );
    }

    // Afterglow coda cello (8.30–13.4 s): low-mid warmth under the post-effects.
    for &(note, amp, pan, cutoff, detune) in &[
        (36.0, 0.24, -0.10, 420.0, 5.0),  // C2
        (48.0, 0.28, 0.10, 460.0, 6.0),   // C3
        (55.0, 0.13, -0.16, 480.0, 6.0),  // G3
        (60.0, 0.078, 0.14, 500.0, 6.0),  // C4
    ] {
        render_pad(
            mix,
            &PadSpec {
                freq: note_hz(note),
                start: 8.30,
                hold: 2.45,
                attack: 0.46,
                release: 1.55,
                amp,
                pan,
                cutoff,
                env_amount: 0.46,
                resonance: 0.06,
                detune_cents: detune,
                vibrato: 0.0014,
                reverb: 1.25,
                echo: 0.18,
            },
        );
    }

    // Afterglow coda pads (8.45–13.65 s): warm bed under the post-effects,
    // swelling gently with the echo and carrying the final fade.
    for &(freq, amp, pan, cutoff, detune) in &[
        (c4 / 2.0, 0.135, -0.20, 390.0, 7.0),             // C3
        (c4 * 3.0 / 4.0, 0.096, 0.24, 410.0, 7.0),        // G3
        (c4, 0.086, -0.16, 480.0, 8.0),                   // C4
        (c4 * 4.0 / 3.0, 0.060, 0.20, 530.0, 7.0),        // F4
        (c4 * 3.0 / 2.0, 0.050, -0.22, 570.0, 7.0),       // G4
        (c4 * 2.0, 0.028, 0.18, 610.0, 8.0),              // C5
    ] {
        render_pad(
            mix,
            &PadSpec {
                freq,
                start: 8.45,
                hold: 2.65,
                attack: 0.52,
                release: 1.70,
                amp,
                pan,
                cutoff,
                env_amount: 0.48,
                resonance: 0.06,
                detune_cents: detune,
                vibrato: 0.0020,
                reverb: 1.60,
                echo: 0.24,
            },
        );
    }
}

fn schedule_bells(mix: &mut Mix) {
    // Twinkling motif: G → C → D → G(oct) → C → E–G–C arpeggio, then a
    // cascade at the swoosh cut, sparse glints through the finale and a coda
    // of echo answers / small glassy post-effects in the afterglow.
    let twinkles: &[(f64, f64, f64, f32, f64)] = &[
        // (start, midi, amp, pan, decay_s)
        (1.52, 79.0, 0.26, -0.30, 0.62), // G5
        (1.52, 91.0, 0.13, 0.38, 0.48),  // G6
        (1.77, 84.0, 0.27, 0.22, 0.62),  // C6
        (1.99, 86.0, 0.25, -0.26, 0.58), // D6
        (2.20, 79.0, 0.19, -0.24, 0.64), // G5
        (2.20, 91.0, 0.27, 0.15, 0.55),  // G6
        (2.43, 84.0, 0.25, -0.12, 0.62), // C6
        (2.60, 88.0, 0.24, 0.36, 0.56),  // E6
        (2.70, 91.0, 0.24, -0.36, 0.52), // G6
        (2.80, 96.0, 0.19, 0.08, 0.45),  // C7
        // Fast bell cascade synchronized with the end of the swoosh.
        (3.06, 84.0, 0.26, -0.40, 0.50),
        (3.06, 91.0, 0.21, 0.42, 0.46),
        (3.06, 100.0, 0.10, 0.05, 0.30), // E7
        (3.14, 86.0, 0.23, 0.28, 0.46),
        (3.14, 93.0, 0.19, -0.30, 0.42), // A6
        (3.14, 96.0, 0.19, 0.10, 0.44),
        (3.22, 88.0, 0.23, -0.18, 0.48),
        (3.22, 91.0, 0.21, 0.26, 0.46),
        (3.22, 98.0, 0.14, -0.34, 0.36), // D7
        (3.31, 91.0, 0.22, 0.30, 0.55),
        (3.31, 96.0, 0.19, -0.26, 0.52),
        (3.31, 100.0, 0.12, 0.16, 0.38),
        (3.41, 96.0, 0.20, -0.20, 0.65),
        (3.41, 100.0, 0.15, 0.32, 0.46),
        (3.41, 103.0, 0.08, -0.05, 0.36), // G7
        // Sparse shimmering twinkles through the ethereal finale.
        (3.78, 79.0, 0.11, 0.34, 0.90),
        (4.08, 84.0, 0.12, -0.28, 0.95),
        (4.42, 91.0, 0.11, 0.22, 0.85),
        (4.78, 84.0, 0.11, -0.12, 0.95),
        (5.16, 89.0, 0.095, 0.28, 0.90), // F6
        (5.56, 91.0, 0.085, -0.32, 0.90),
        (5.98, 84.0, 0.07, 0.10, 0.95),
        // Sustained body glints (6.3–8.6 s).
        (6.36, 86.0, 0.080, -0.22, 0.90), // D6
        (6.80, 79.0, 0.085, 0.26, 0.95),  // G5
        (7.24, 84.0, 0.080, -0.18, 0.95), // C6
        (7.72, 88.0, 0.070, 0.24, 0.90),  // E6
        (8.18, 91.0, 0.055, -0.20, 0.95), // G6
        (8.62, 84.0, 0.050, 0.16, 1.00),  // C6
        // Afterglow coda: echo-answer glints, each softer and longer than the
        // last, like small residual sparkles of the finale.
        (9.55, 79.0, 0.080, 0.28, 1.10),  // G5
        (9.88, 84.0, 0.085, -0.24, 1.15), // C6
        (10.25, 88.0, 0.075, 0.22, 1.10), // E6
        (10.65, 91.0, 0.070, -0.28, 1.15), // G6
        (11.05, 84.0, 0.066, 0.20, 1.15), // C6
        (11.50, 79.0, 0.062, -0.22, 1.20), // G5
        (11.95, 88.0, 0.055, 0.18, 1.20), // E6
        (12.40, 84.0, 0.040, -0.20, 1.25), // C6
        (12.90, 91.0, 0.028, 0.24, 1.25), // G6
        (13.45, 84.0, 0.018, -0.16, 1.30), // C6
        (13.95, 79.0, 0.010, 0.12, 1.30), // G5, final tiny sparkle
    ];
    // Warmer bell balance: the whole twinkle family is pulled back so the
    // low/mid foundation leads, while the hall and echo keep it audible.
    let tw_scale = 0.66;
    for &(start, midi, amp, pan, decay) in twinkles {
        render_bell(
            mix,
            &BellSpec {
                freq: note_hz(midi),
                start,
                amp: amp * tw_scale,
                pan,
                decay,
                max_seconds: 2.4,
                detune_cents: 3.0,
                low: false,
                reverb: 1.45,
                echo: 0.62,
            },
        );
        // Soft stereo partner a few cents away for width; kept very low.
        if amp >= 0.19 {
            render_bell(
                mix,
                &BellSpec {
                    freq: note_hz(midi) * 1.0025,
                    start: start + 0.004,
                    amp: amp * tw_scale * 0.22,
                    pan: -pan,
                    decay: decay * 1.15,
                    max_seconds: 2.0,
                    detune_cents: -3.0,
                    low: false,
                    reverb: 1.55,
                    echo: 0.55,
                },
            );
        }
    }

    // Low bells / soft gong-like hits anchoring the structure and the coda.
    // Richer, longer and more frequent than in alpha.5: they carry the warm
    // low-mid body and the heartbeat-like post-swells through 14 s.
    let low_bells: &[(f64, f64, f64, f32, f64)] = &[
        (3.02, 36.0, 0.62, 0.00, 2.30),   // C2
        (3.33, 43.0, 0.42, -0.16, 2.10),  // G2
        (3.66, 41.0, 0.38, 0.16, 2.20),   // F2
        (4.12, 36.0, 0.34, 0.00, 2.50),   // C2
        (5.10, 43.0, 0.22, -0.12, 2.20),  // G2
        (6.35, 36.0, 0.26, 0.00, 2.60),   // C2
        (7.20, 43.0, 0.20, 0.12, 2.40),   // G2
        (8.05, 36.0, 0.22, 0.00, 2.60),   // C2
        (8.78, 43.0, 0.22, -0.12, 2.50),  // G2
        // Afterglow coda low bells (post-effects).
        (9.40, 36.0, 0.34, 0.00, 2.80),   // C2
        (10.02, 41.0, 0.25, 0.12, 2.70),  // F2
        (10.62, 36.0, 0.24, 0.00, 2.80),  // C2
        (11.30, 43.0, 0.20, -0.12, 2.80), // G2
        (12.00, 36.0, 0.15, 0.00, 2.80),  // C2
        (12.75, 41.0, 0.048, 0.10, 2.60), // F2
        (13.42, 36.0, 0.022, 0.00, 2.60), // C2
        (14.05, 36.0, 0.004, 0.00, 2.60), // C2
        (14.38, 24.0, 0.002, 0.00, 2.60), // C1, deepest tail
    ];
    for &(start, midi, amp, pan, decay) in low_bells {
        render_bell(
            mix,
            &BellSpec {
                freq: note_hz(midi),
                start,
                amp,
                pan,
                decay,
                max_seconds: 4.2,
                detune_cents: 2.0,
                low: true,
                reverb: 1.45,
                echo: 0.28,
            },
        );
    }
}

/// Renders the original PS1-boot-style reference mix at 48 kHz stereo.
///
/// Deterministic, dependency-free, all synthesized in code.  The result is
/// normalized and gently mastered (`Limiter::safe_master`, true-peak ceiling
/// 0.95) and fades out cleanly at [`PS1_BOOT_REFERENCE_DURATION_SECONDS`].
pub fn render_ps1_boot_reference() -> AudioBuffer {
    let mut mix = Mix::new(FRAMES);

    schedule_sweep_lead(&mut mix);
    schedule_sub_drone(&mut mix);
    schedule_pads(&mut mix);
    render_glass_swoosh(&mut mix, 1.72, 1.40, 0.50, 0x5053_3139);
    schedule_bells(&mut mix);
    schedule_coda_effects(&mut mix);
    render_air_bed(&mut mix);

    // Longer ping-pong echo and a lusher, darker hall tail.  The echo feeds
    // the hall so repeats bloom into the room instead of sitting dry.
    let (echo_l, echo_r) = ping_pong(&mix.echo_l, &mix.echo_r, 0.337, 0.48);
    let mut rev_in_l = vec![0.0f64; FRAMES];
    let mut rev_in_r = vec![0.0f64; FRAMES];
    for i in 0..FRAMES {
        rev_in_l[i] = mix.send_l[i] + echo_l[i] * 0.55;
        rev_in_r[i] = mix.send_r[i] + echo_r[i] * 0.55;
    }
    let mut hall = HallReverb::new(0.875, 0.24, 0.036, 0.82);
    let (wet_l, wet_r) = hall.process(&rev_in_l, &rev_in_r);

    let echo_gain = 0.95;
    let fade_in = (0.015 * SR) as usize;
    // The coda's own envelopes end by ~14.9 s; the master fade starts at 13.9 s
    // and guarantees clean silence at 15.0 s without truncating the swells.
    let fade_out = (1.10 * SR) as usize;
    let mut samples = Vec::with_capacity(FRAMES * 2);
    let mut raw_peak = 0.0f64;
    let mut buffer = vec![0.0f64; FRAMES * 2];
    for i in 0..FRAMES {
        let mut l = mix.dry_l[i] + echo_l[i] * echo_gain + wet_l[i];
        let mut r = mix.dry_r[i] + echo_r[i] * echo_gain + wet_r[i];
        if i < fade_in {
            let g = smoothstep(i as f64 / fade_in as f64);
            l *= g;
            r *= g;
        }
        if i + fade_out >= FRAMES {
            let g = smoothstep((FRAMES - i) as f64 / fade_out as f64);
            l *= g;
            r *= g;
        }
        raw_peak = raw_peak.max(l.abs()).max(r.abs());
        buffer[i * 2] = l;
        buffer[i * 2 + 1] = r;
    }
    let _ = raw_peak;
    // Master tone stage (stereo-linked RBJ peaking filters): adds low-mid
    // 240 Hz body/warmth and gently scoops 1 kHz glare.  Targets come from the
    // mastering roundtable: reference low band −8.8 dB, mid −10.5 dB relative.
    peaking_eq(&mut buffer, 2, 250.0, 6.5, 0.60);
    peaking_eq(&mut buffer, 2, 1000.0, -3.8, 0.80);
    // The local reference's documented high/air bands were about 2 dB more
    // open than the previous render. This gentle shelf restores some presence
    // without borrowing the reference's notes, timing, samples or arrangement.
    high_shelf_eq(&mut buffer, 2, 2_500.0, 1.8, 0.8);
    // Side balance puts correlation/width at the reference's range
    // (target corr ≈ 0.57, side/mid ≈ −5.5 dB).
    scale_side(&mut buffer, 1.22);
    let raw_peak = buffer.iter().fold(0.0f64, |m, &v| m.max(v.abs()));
    // Master drive: normalize to 1.04 raw and let the look-ahead safe master
    // control peaks to its 0.95 true-peak ceiling.  Peak-only normalization of
    // a sub-heavy mix is dominated by low-frequency sine peaks (the reason the
    // coda/intro swung by ±6 dB in earlier drafts); modest limiting restores
    // the density of the reference master (target LUFS ≈ −13.8, RMS ≈ −15.8).
    let normalize = if raw_peak > 1e-9 { 0.94 / raw_peak } else { 1.0 };
    for &v in &buffer {
        samples.push((v * normalize) as f32);
    }
    let buffer = AudioBuffer::new(PS1_BOOT_REFERENCE_SAMPLE_RATE, 2, samples).expect("valid reference buffer");
    // Gentle true-peak safe master; gain 1.0 (normalized just below ceiling).
    let limiter = Limiter::safe_master();
    limiter.process(&buffer, 1.0).unwrap_or(buffer)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::quality::integrated_lufs;

    fn reference() -> &'static AudioBuffer {
        static REFERENCE: OnceLock<AudioBuffer> = OnceLock::new();
        REFERENCE.get_or_init(render_ps1_boot_reference)
    }

    #[test]
    fn reference_is_deterministic_stereo_and_bounded() {
        let a = reference();
        // A fresh second render must be bit-identical to the cached one.
        let b = render_ps1_boot_reference();
        assert_eq!(a.sample_rate(), PS1_BOOT_REFERENCE_SAMPLE_RATE);
        assert_eq!(a.channels(), 2);
        assert_eq!(a.frames(), FRAMES);
        assert_eq!(a.samples(), b.samples());
        assert!(a.samples().iter().all(|v| v.is_finite()));
        let peak = a.peak();
        assert!(peak <= 0.951, "mastered peak too high: {peak}");
        assert!(peak > 0.40, "reference is unexpectedly quiet: {peak}");
        // Both channels must carry distinct stereo information.
        let left: Vec<f32> = a.samples().iter().step_by(2).copied().collect();
        let right: Vec<f32> = a.samples().iter().skip(1).step_by(2).copied().collect();
        let diff: f64 = left
            .iter()
            .zip(&right)
            .map(|(&l, &r)| (l - r) as f64 * (l - r) as f64)
            .sum::<f64>()
            / left.len() as f64;
        assert!(diff > 1e-6, "reference must have stereo width, diff={diff}");
        // Mastering target (alpha.6): centered foundation with hall width —
        // alpha.5 was almost fully decorrelated (correlation ≈ 0.04).
        let lsum: f64 = left.iter().map(|&v| (v as f64).powi(2)).sum();
        let rsum: f64 = right.iter().map(|&v| (v as f64).powi(2)).sum();
        let cross: f64 = left
            .iter()
            .zip(&right)
            .map(|(&l, &r)| l as f64 * r as f64)
            .sum();
        let corr = cross / (lsum * rsum).sqrt();
        assert!(
            (0.35..=0.80).contains(&corr),
            "stereo correlation should sit in the centered-but-spacious range: {corr}"
        );
        let lufs = integrated_lufs(&a).expect("reference is longer than 400 ms");
        assert!((-16.0..=-11.5).contains(&lufs), "unexpected loudness: {lufs} LUFS");
    }

    #[test]
    fn reference_has_energy_in_each_phase_and_clean_edges() {
        let a = reference();
        let s = a.samples();
        let rms_window = |start_s: f32, end_s: f32| -> f32 {
            let a = (start_s * SR as f32) as usize * 2;
            let b = ((end_s * SR as f32) as usize * 2).min(s.len());
            (s[a..b].iter().map(|&x| (x as f64) * (x as f64)).sum::<f64>() / (b - a) as f64).sqrt() as f32
        };
        let intro = rms_window(0.25, 1.0);
        let twinkles = rms_window(1.7, 2.9);
        let swoosh = rms_window(2.75, 3.12);
        let finale = rms_window(3.4, 6.0);
        let body = rms_window(6.5, 8.5);
        let coda_a = rms_window(9.5, 11.5);
        let coda_b = rms_window(11.5, 13.0);
        let tail = rms_window(13.2, 14.2);
        let end_tail = rms_window(14.6, 15.0);
        // All musical phases should be clearly audible; levels are relative.
        assert!(intro > 0.02, "intro rms {intro}");
        assert!(twinkles > 0.02, "twinkle rms {twinkles}");
        assert!(finale > 0.03, "finale rms {finale}");
        assert!(swoosh > 0.005, "swoosh rms {swoosh}");
        // 15 s structure: sustained body, then an afterglow coda with
        // post-effects that decays smoothly into clean silence.
        assert!(body > finale * 0.45, "body {body} should stay connected to finale {finale}");
        assert!(coda_a > 0.015, "coda_a rms {coda_a}");
        assert!(coda_b > 0.008, "coda_b rms {coda_b}");
        assert!(tail > 0.003, "coda tail should carry audible post-effects: {tail}");
        assert!(tail < finale * 0.35, "tail {tail} should be well below finale {finale}");
        assert!(end_tail < 0.006, "end tail must fade to silence: {end_tail}");
        // The piece must fade in and end in clean silence.
        assert!(s[0].abs() < 1e-4 && s[1].abs() < 1e-4);
        let end = s.len();
        assert!(s[end - 1].abs() < 1e-4 && s[end - 2].abs() < 1e-4);
    }

    #[test]
    fn presence_shelf_opens_highs_without_boosting_low_foundation() {
        let frames = PS1_BOOT_REFERENCE_SAMPLE_RATE as usize;
        let mut samples = Vec::with_capacity(frames * 2);
        for frame in 0..frames {
            let t = frame as f64 / SR;
            samples.push(0.25 * (2.0 * std::f64::consts::PI * 180.0 * t).sin());
            samples.push(0.25 * (2.0 * std::f64::consts::PI * 8_000.0 * t).sin());
        }
        let before = samples.clone();
        high_shelf_eq(&mut samples, 2, 2_500.0, 1.8, 0.8);

        let channel_rms = |signal: &[f64], channel: usize| {
            let start_frame = frames / 2;
            let values = signal
                .iter()
                .skip(start_frame * 2 + channel)
                .step_by(2);
            (values.map(|value| value * value).sum::<f64>() / (frames - start_frame) as f64).sqrt()
        };
        let gain_db = |channel| {
            20.0 * (channel_rms(&samples, channel) / channel_rms(&before, channel)).log10()
        };
        let low_gain = gain_db(0);
        let high_gain = gain_db(1);
        assert!(low_gain.abs() < 0.1, "low-band shelf gain was {low_gain:.3} dB");
        assert!(
            (1.5..=2.1).contains(&high_gain),
            "high-band shelf gain was {high_gain:.3} dB"
        );
    }
}
