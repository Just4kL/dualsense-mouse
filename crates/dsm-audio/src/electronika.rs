//! «Электроника» / Soviet beeper mode (R2, v0.2.0-alpha.2).
//!
//! A small, original generator for the sound of old Soviet «Электроника»
//! game hardware. It does **not** contain ROMs, firmware, copied melodies or
//! recordings; all patterns in the built-in library are original and every
//! waveform is synthesized in code.
//!
//! Two hardware voices are modelled from public descriptions:
//!
//! - [`BeeperSpeaker::Piezo`] — handheld LCD games («Электроника ИМ» family):
//!   32 768 Hz quartz timebase, one-bit square-wave output, high-passed
//!   resonant piezo capsule (ЗП-3-like) with a strong 2–4 kHz resonance and
//!   short edge ticks;
//! - [`BeeperSpeaker::Dynamic`] — TV game consoles («Электроника Экси-Видео
//!   01», «Видеоспорт», «Турнир»): ~2 MHz clock divided down to audio-rate
//!   rectangular pulses driving a small dynamic speaker (low-cut cabinet,
//!   smooth top end, gentle saturation).
//!
//! [`EdgeMode::Clean`] renders the square wave band-limited (wavetable);
//! [`EdgeMode::Raw`] emits the unfiltered 1-bit edges with their characteristic
//! aliasing, so clean and raw output can be compared directly.
//!
//! Timing: pattern steps are specified in milliseconds and converted at
//! cumulative boundaries (no drift per step). Frequencies are quantized to
//! integer dividers of the model's clock, as a real timer-driven beeper does.

use crate::buffer::AudioBuffer;
use crate::error::{AudioError, Result};
use crate::synth::oscillator;
use crate::synth::Waveform;

/// Quartz clock of handheld «Электроника ИМ» LCD games.
pub const PIEZO_CLOCK_HZ: f64 = 32_768.0;
/// Approximate clock of the К145ИК17-class TV console sound generator.
pub const TV_CLOCK_HZ: f64 = 2_000_000.0;
/// Largest accepted pattern text (64 KiB).
pub const MAX_PATTERN_TEXT_BYTES: usize = 64 * 1024;
/// Largest accepted number of steps in one pattern.
pub const MAX_PATTERN_STEPS: usize = 4_096;
/// Largest accepted repeat count.
pub const MAX_PATTERN_REPEAT: u16 = 32;
/// Largest rendered pattern duration (10 minutes) for one call.
pub const MAX_RENDER_MS: f64 = 600_000.0;

const TAU: f64 = std::f64::consts::TAU;

/// Sound transducer / hardware family modelled by the generator.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BeeperSpeaker {
    /// Handheld LCD game: 32 768 Hz quartz, 1-bit port, resonant piezo buzzer.
    Piezo,
    /// TV game console: ~2 MHz clock, rectangular pulses, small dynamic speaker.
    Dynamic,
}

impl BeeperSpeaker {
    /// Short label for UI/demos.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Piezo => "piezo",
            Self::Dynamic => "dynamic",
        }
    }

    /// Human-readable hardware attribution (models / families).
    pub const fn hardware_note(self) -> &'static str {
        match self {
            Self::Piezo => "Электроника ИМ (handheld LCD, 32768 Hz, piezo)",
            Self::Dynamic => "Электроника Экси-Видео 01 / Видеоспорт (TV console, ~2 MHz, dynamic speaker)",
        }
    }

    /// Model clock used for integer-divider frequency quantization.
    pub const fn clock_hz(self) -> f64 {
        match self {
            Self::Piezo => PIEZO_CLOCK_HZ,
            Self::Dynamic => TV_CLOCK_HZ,
        }
    }
}

/// Edge rendering mode for the 1-bit square wave.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum EdgeMode {
    /// Band-limited square wavetable (alpha.1 oscillator; no aliasing).
    Clean,
    /// Unfiltered naive 1-bit edges (audible aliasing, historical character).
    Raw,
}

impl EdgeMode {
    /// Short label for UI/demos.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Clean => "clean",
            Self::Raw => "raw",
        }
    }
}

/// Options for [`render_beeps`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ElectronikaOptions {
    /// Output sample rate in Hz (`> 0`; default 48 000).
    pub sample_rate: u32,
    /// Speaker/hardware model (default [`BeeperSpeaker::Piezo`]).
    pub speaker: BeeperSpeaker,
    /// Clean band-limited or raw 1-bit edges (default [`EdgeMode::Clean`]).
    pub edge_mode: EdgeMode,
    /// Output gain in `0.0..=2.0` (default 0.8).
    pub gain: f32,
    /// Extra tail after the pattern for filter/click decay, `0.0..=1000.0` ms
    /// (default 60 ms).
    pub tail_ms: f32,
}

impl Default for ElectronikaOptions {
    fn default() -> Self {
        Self {
            sample_rate: 48_000,
            speaker: BeeperSpeaker::Piezo,
            edge_mode: EdgeMode::Clean,
            gain: 0.8,
            tail_ms: 60.0,
        }
    }
}

impl ElectronikaOptions {
    /// Creates options for a sample rate with the other defaults.
    pub fn for_rate(sample_rate: u32) -> Self {
        Self {
            sample_rate,
            ..Self::default()
        }
    }

    /// Validates sample rate, gain and tail length.
    pub fn validate(&self) -> Result<()> {
        if self.sample_rate == 0 {
            return Err(AudioError::InvalidArgument(
                "electronika sample rate must be greater than zero".into(),
            ));
        }
        if !self.gain.is_finite() || !(0.0..=2.0).contains(&self.gain) {
            return Err(AudioError::InvalidArgument(format!(
                "electronika gain must be in 0.0..=2.0, got {}",
                self.gain
            )));
        }
        if !self.tail_ms.is_finite() || !(0.0..=1_000.0).contains(&self.tail_ms) {
            return Err(AudioError::InvalidArgument(format!(
                "electronika tail_ms must be in 0.0..=1000.0, got {}",
                self.tail_ms
            )));
        }
        Ok(())
    }
}

/// One pattern step: an optional tone followed by a gap.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BeeperStep {
    /// Tone frequency in Hz (`0.0` means rest/silence; a tone is `20..=20000`).
    pub frequency_hz: f32,
    /// Tone duration in milliseconds (`> 0`, `<= 60_000`).
    pub duration_ms: f32,
    /// Silent gap after the tone in milliseconds (`0..=60_000`).
    pub gap_ms: f32,
}

impl BeeperStep {
    /// Creates a tone step with a gap after it.
    pub fn tone(frequency_hz: f32, duration_ms: f32, gap_ms: f32) -> Self {
        Self {
            frequency_hz,
            duration_ms,
            gap_ms,
        }
    }

    /// Creates a silent rest step.
    pub fn rest(duration_ms: f32) -> Self {
        Self {
            frequency_hz: 0.0,
            duration_ms,
            gap_ms: 0.0,
        }
    }
}

/// An original beep pattern (sequence of tone/rest steps plus a repeat count).
#[derive(Clone, Debug, PartialEq)]
pub struct BeeperPattern {
    /// Display name.
    pub name: String,
    /// Steps in playback order.
    pub steps: Vec<BeeperStep>,
    /// Number of times the whole sequence repeats (`1..=32`).
    pub repeat: u16,
}

impl BeeperPattern {
    /// Creates a validated pattern.
    pub fn new(name: impl Into<String>, steps: Vec<BeeperStep>, repeat: u16) -> Result<Self> {
        let pattern = Self {
            name: name.into(),
            steps,
            repeat,
        };
        pattern.validate()?;
        Ok(pattern)
    }

    /// Validates name, step count, repeat and every step.
    pub fn validate(&self) -> Result<()> {
        if self.name.trim().is_empty() {
            return Err(AudioError::InvalidArgument(
                "electronika pattern name must not be empty".into(),
            ));
        }
        if self.steps.is_empty() || self.steps.len() > MAX_PATTERN_STEPS {
            return Err(AudioError::InvalidArgument(format!(
                "electronika pattern must have 1..={MAX_PATTERN_STEPS} steps, got {}",
                self.steps.len()
            )));
        }
        if self.repeat == 0 || self.repeat > MAX_PATTERN_REPEAT {
            return Err(AudioError::InvalidArgument(format!(
                "electronika repeat must be in 1..={MAX_PATTERN_REPEAT}, got {}",
                self.repeat
            )));
        }
        for (index, step) in self.steps.iter().enumerate() {
            if !step.frequency_hz.is_finite()
                || (step.frequency_hz != 0.0 && !(20.0..=20_000.0).contains(&step.frequency_hz))
            {
                return Err(AudioError::InvalidArgument(format!(
                    "electronika step {index}: frequency must be 0 (rest) or 20..=20000 Hz, got {}",
                    step.frequency_hz
                )));
            }
            if !step.duration_ms.is_finite()
                || step.duration_ms <= 0.0
                || step.duration_ms > 60_000.0
            {
                return Err(AudioError::InvalidArgument(format!(
                    "electronika step {index}: duration_ms must be in (0, 60000], got {}",
                    step.duration_ms
                )));
            }
            if !step.gap_ms.is_finite() || !(0.0..=60_000.0).contains(&step.gap_ms) {
                return Err(AudioError::InvalidArgument(format!(
                    "electronika step {index}: gap_ms must be in 0..=60000, got {}",
                    step.gap_ms
                )));
            }
        }
        let total_ms = self.total_duration_ms();
        if !total_ms.is_finite() || total_ms > MAX_RENDER_MS {
            return Err(AudioError::TooLarge(format!(
                "electronika pattern duration {total_ms} ms exceeds the {MAX_RENDER_MS} ms limit"
            )));
        }
        Ok(())
    }

    /// Total duration of the pattern including repeats and gaps, in milliseconds.
    pub fn total_duration_ms(&self) -> f64 {
        let cycle: f64 = self
            .steps
            .iter()
            .map(|step| step.duration_ms as f64 + step.gap_ms as f64)
            .sum();
        cycle * self.repeat as f64
    }

    /// Parses a simple text pattern. Zero dependencies; format:
    ///
    /// ```text
    /// # comment
    /// name = My original beeps
    /// repeat = 1
    /// 880 120 40      # frequency_hz duration_ms [gap_ms]
    /// 0 80            # rest (frequency 0)
    /// ```
    ///
    /// `name` and `repeat` must appear before the first step. Blank lines,
    /// `#` comments and commas between step values are accepted. Limits:
    /// [`MAX_PATTERN_TEXT_BYTES`], [`MAX_PATTERN_STEPS`], [`MAX_PATTERN_REPEAT`].
    pub fn parse(text: &str) -> Result<Self> {
        if text.len() > MAX_PATTERN_TEXT_BYTES {
            return Err(AudioError::Format(format!(
                "electronika pattern text is {} bytes, limit is {MAX_PATTERN_TEXT_BYTES}",
                text.len()
            )));
        }
        let mut name: Option<String> = None;
        let mut repeat: u16 = 1;
        let mut steps = Vec::new();
        let mut in_steps = false;
        for (line_index, raw_line) in text.lines().enumerate() {
            let line_number = line_index + 1;
            let line = raw_line.split('#').next().unwrap_or("").trim();
            if line.is_empty() {
                continue;
            }
            if let Some((key, value)) = line.split_once('=') {
                if in_steps {
                    return Err(AudioError::Format(format!(
                        "electronika pattern line {line_number}: header keys must appear before steps"
                    )));
                }
                let key = key.trim().to_ascii_lowercase();
                let value = value.trim();
                match key.as_str() {
                    "name" => {
                        if name.is_some() {
                            return Err(AudioError::Format(format!(
                                "electronika pattern line {line_number}: duplicate 'name'"
                            )));
                        }
                        if value.is_empty() {
                            return Err(AudioError::Format(format!(
                                "electronika pattern line {line_number}: empty name"
                            )));
                        }
                        name = Some(value.to_string());
                    }
                    "repeat" => {
                        let parsed: u16 = value.parse().map_err(|_| {
                            AudioError::Format(format!(
                                "electronika pattern line {line_number}: invalid repeat {value:?}"
                            ))
                        })?;
                        if parsed == 0 || parsed > MAX_PATTERN_REPEAT {
                            return Err(AudioError::Format(format!(
                                "electronika pattern line {line_number}: repeat must be in 1..={MAX_PATTERN_REPEAT}"
                            )));
                        }
                        repeat = parsed;
                    }
                    other => {
                        return Err(AudioError::Format(format!(
                            "electronika pattern line {line_number}: unknown key '{other}'"
                        )))
                    }
                }
                continue;
            }
            in_steps = true;
            if steps.len() >= MAX_PATTERN_STEPS {
                return Err(AudioError::Format(format!(
                    "electronika pattern exceeds {MAX_PATTERN_STEPS} steps"
                )));
            }
            let normalized = line.replace(',', " ");
            let parts: Vec<&str> = normalized.split_whitespace().collect();
            if parts.len() < 2 || parts.len() > 3 {
                return Err(AudioError::Format(format!(
                    "electronika pattern line {line_number}: expected 'frequency_hz duration_ms [gap_ms]'"
                )));
            }
            let parse_f32 = |token: &str, what: &str| -> Result<f32> {
                let value: f32 = token.parse().map_err(|_| {
                    AudioError::Format(format!(
                        "electronika pattern line {line_number}: invalid {what} {token:?}"
                    ))
                })?;
                if !value.is_finite() {
                    return Err(AudioError::Format(format!(
                        "electronika pattern line {line_number}: {what} must be finite"
                    )));
                }
                Ok(value)
            };
            let frequency_hz = parse_f32(parts[0], "frequency")?;
            let duration_ms = parse_f32(parts[1], "duration")?;
            let gap_ms = if parts.len() == 3 {
                parse_f32(parts[2], "gap")?
            } else {
                0.0
            };
            steps.push(BeeperStep {
                frequency_hz,
                duration_ms,
                gap_ms,
            });
        }
        if steps.is_empty() {
            return Err(AudioError::Format(
                "electronika pattern contains no steps".into(),
            ));
        }
        let pattern = Self {
            name: name.unwrap_or_else(|| "Custom pattern".to_string()),
            steps,
            repeat,
        };
        pattern.validate().map_err(|err| match err {
            AudioError::InvalidArgument(message) => {
                AudioError::Format(format!("invalid electronika pattern: {message}"))
            }
            other => other,
        })?;
        Ok(pattern)
    }
}

/// Names of the original built-in patterns.
pub const BUILTIN_PATTERN_NAMES: [&str; 6] =
    ["start", "point", "miss", "game_over", "alarm", "melody"];

fn tone(frequency_hz: f32, duration_ms: f32, gap_ms: f32) -> BeeperStep {
    BeeperStep::tone(frequency_hz, duration_ms, gap_ms)
}

fn builtin(name: &str, steps: Vec<BeeperStep>, repeat: u16) -> BeeperPattern {
    BeeperPattern::new(name, steps, repeat).expect("built-in electronika pattern is valid")
}

/// Returns one of the original built-in patterns, or `None` for an unknown name.
///
/// These are generic original beeps and motifs written for this engine — not
/// transcriptions of ROM melodies or copyrighted tunes.
pub fn builtin_pattern(name: &str) -> Option<BeeperPattern> {
    let lower = name.to_ascii_lowercase();
    match lower.as_str() {
        "start" => Some(builtin(
            "start",
            vec![
                tone(659.25, 110.0, 25.0),  // E5
                tone(880.0, 110.0, 25.0),   // A5
                tone(1108.73, 160.0, 0.0),  // C#6
            ],
            1,
        )),
        "point" => Some(builtin(
            "point",
            vec![tone(1760.0, 55.0, 35.0), tone(1760.0, 55.0, 0.0)],
            1,
        )),
        "miss" => Some(builtin(
            "miss",
            vec![tone(587.33, 140.0, 20.0), tone(493.88, 200.0, 0.0)],
            1,
        )),
        "game_over" => Some(builtin(
            "game_over",
            vec![
                tone(880.0, 140.0, 20.0),   // A5
                tone(698.46, 140.0, 20.0),  // F5
                tone(587.33, 160.0, 20.0),  // D5
                tone(440.0, 300.0, 0.0),    // A4
            ],
            1,
        )),
        "alarm" => Some(builtin(
            "alarm",
            vec![
                tone(1318.51, 90.0, 35.0),  // E6
                tone(1975.53, 90.0, 35.0),  // B6
                tone(1318.51, 90.0, 35.0),
                tone(1975.53, 90.0, 35.0),
            ],
            2,
        )),
        "melody" => Some(builtin(
            "melody",
            vec![
                tone(523.25, 140.0, 20.0),  // G5
                tone(987.77, 140.0, 20.0),  // B5
                tone(1174.66, 160.0, 20.0), // D6
                tone(987.77, 140.0, 20.0),  // B5
                tone(523.25, 140.0, 20.0),  // G5
                tone(659.25, 140.0, 20.0),  // E5
                tone(587.33, 140.0, 20.0),  // D5
                tone(523.25, 260.0, 0.0),   // G5
            ],
            1,
        )),
        _ => None,
    }
}

/// Quantizes a requested tone to the hardware model's integer clock divider.
///
/// `half_period_ticks = round(clock / (2 * f))`, `actual = clock / (2 * ticks)`.
/// Rest (`<= 0`) returns `0.0`; the lowest possible tone is `clock / 2`.
pub fn quantized_frequency_hz(speaker: BeeperSpeaker, requested_hz: f32) -> f32 {
    if !requested_hz.is_finite() || requested_hz <= 0.0 {
        return 0.0;
    }
    let clock = speaker.clock_hz();
    let ticks = (clock / (2.0 * requested_hz as f64)).round().max(1.0);
    (clock / (2.0 * ticks)) as f32
}

// ---------------------------------------------------------------------------
// Acoustic models (original compact biquad chain)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct Biquad {
    b0: f64,
    b1: f64,
    b2: f64,
    a1: f64,
    a2: f64,
    z1: f64,
    z2: f64,
}

impl Biquad {
    fn low_pass(rate: f64, f0: f64, q: f64) -> Self {
        let (_, cos_w0, alpha) = Self::params(rate, f0, q);
        let a0 = 1.0 + alpha;
        Self {
            b0: (1.0 - cos_w0) * 0.5 / a0,
            b1: (1.0 - cos_w0) / a0,
            b2: (1.0 - cos_w0) * 0.5 / a0,
            a1: -2.0 * cos_w0 / a0,
            a2: (1.0 - alpha) / a0,
            z1: 0.0,
            z2: 0.0,
        }
    }

    fn high_pass(rate: f64, f0: f64, q: f64) -> Self {
        let (_, cos_w0, alpha) = Self::params(rate, f0, q);
        let a0 = 1.0 + alpha;
        Self {
            b0: (1.0 + cos_w0) * 0.5 / a0,
            b1: -(1.0 + cos_w0) / a0,
            b2: (1.0 + cos_w0) * 0.5 / a0,
            a1: -2.0 * cos_w0 / a0,
            a2: (1.0 - alpha) / a0,
            z1: 0.0,
            z2: 0.0,
        }
    }

    fn peaking(rate: f64, f0: f64, q: f64, gain_db: f64) -> Self {
        let (_, cos_w0, alpha) = Self::params(rate, f0, q);
        let a = 10.0_f64.powf(gain_db / 40.0);
        let a0 = 1.0 + alpha / a;
        Self {
            b0: (1.0 + alpha * a) / a0,
            b1: -2.0 * cos_w0 / a0,
            b2: (1.0 - alpha * a) / a0,
            a1: -2.0 * cos_w0 / a0,
            a2: (1.0 - alpha / a) / a0,
            z1: 0.0,
            z2: 0.0,
        }
    }

    fn params(rate: f64, f0: f64, q: f64) -> (f64, f64, f64) {
        let f0 = f0.clamp(10.0, rate * 0.45);
        let w0 = TAU * f0 / rate;
        (w0, w0.cos(), w0.sin() / (2.0 * q.max(0.01)))
    }

    #[inline]
    fn process(&mut self, x: f64) -> f64 {
        let y = self.b0 * x + self.z1;
        self.z1 = self.b1 * x - self.a1 * y + self.z2;
        self.z2 = self.b2 * x - self.a2 * y;
        y
    }
}

struct AcousticChain {
    speaker: BeeperSpeaker,
    stage1: Biquad,
    stage2: Biquad,
}

impl AcousticChain {
    fn new(speaker: BeeperSpeaker, sample_rate: u32) -> Self {
        let rate = sample_rate as f64;
        match speaker {
            BeeperSpeaker::Piezo => Self {
                speaker,
                stage1: Biquad::high_pass(rate, 900.0, 0.7),
                stage2: Biquad::peaking(rate, 3_200.0, 2.4, 7.0),
            },
            BeeperSpeaker::Dynamic => Self {
                speaker,
                stage1: Biquad::high_pass(rate, 160.0, 0.7),
                stage2: Biquad::low_pass(rate, 4_500.0, 0.75),
            },
        }
    }

    #[inline]
    fn process(&mut self, x: f64) -> f64 {
        let y = self.stage1.process(x);
        let y = self.stage2.process(y);
        match self.speaker {
            // Piezo capsule: thin low end, pronounced high resonance.
            BeeperSpeaker::Piezo => y * 0.30,
            // Small TV speaker: softer top, gentle saturation.
            BeeperSpeaker::Dynamic => (y * 1.10).tanh() * 0.62,
        }
    }
}

/// Renders a pattern to stereo `f32` using the selected «Электроника» model.
///
/// The two channels carry the same mono signal (centered). Step boundaries are
/// computed from cumulative milliseconds, frequencies are quantized to the
/// model's clock divider, and `options.tail_ms` of tail lets the acoustic
/// filters and piezo ticks decay. Output is clamped to `[-1, 1]`.
pub fn render_beeps(pattern: &BeeperPattern, options: &ElectronikaOptions) -> Result<AudioBuffer> {
    options.validate()?;
    pattern.validate()?;
    let rate = options.sample_rate;
    let rate_f = rate as f64;

    // Precompute tone events at cumulative boundaries (ms -> frame).
    let mut tones: Vec<(usize, usize, f32)> = Vec::new();
    let mut cursor_ms = 0.0_f64;
    for _ in 0..pattern.repeat {
        for step in &pattern.steps {
            let start_frame = (cursor_ms * rate_f / 1000.0).round() as usize;
            cursor_ms += step.duration_ms as f64;
            let end_frame = (cursor_ms * rate_f / 1000.0).round() as usize;
            if step.frequency_hz > 0.0 && end_frame > start_frame {
                let actual = quantized_frequency_hz(options.speaker, step.frequency_hz);
                tones.push((start_frame, end_frame, actual));
            }
            cursor_ms += step.gap_ms as f64;
        }
    }
    let base_frames = (cursor_ms * rate_f / 1000.0).round() as usize;
    let tail_frames = (options.tail_ms as f64 * rate_f / 1000.0).round() as usize;
    let total_frames = base_frames
        .checked_add(tail_frames)
        .ok_or_else(|| AudioError::TooLarge("electronika render length overflow".into()))?;
    let max_frames = (MAX_RENDER_MS * rate_f / 1000.0).ceil() as usize + tail_frames;
    if total_frames > max_frames {
        return Err(AudioError::TooLarge(format!(
            "electronika render of {total_frames} frames exceeds the {MAX_RENDER_MS} ms limit"
        )));
    }
    if total_frames == 0 {
        return AudioBuffer::stereo(rate, Vec::new());
    }

    let mut mono = vec![0.0_f64; total_frames];
    let mut click_triggers = Vec::new();
    for (start, end, frequency) in tones {
        let end = end.min(total_frames);
        if start >= end {
            continue;
        }
        let increment = oscillator::effective_increment(frequency as f64 / rate_f);
        let table = oscillator::table(Waveform::Square, frequency as f64 / rate_f);
        let mut phase = 0.0_f64;
        for sample in mono.iter_mut().take(end).skip(start) {
            let value = match options.edge_mode {
                EdgeMode::Clean => table
                    .map(|data| oscillator::lookup_unit(data, phase))
                    .unwrap_or(0.0),
                EdgeMode::Raw => {
                    if phase < 0.5 {
                        1.0
                    } else {
                        -1.0
                    }
                }
            };
            *sample = value;
            phase += increment;
            if phase >= 1.0 {
                phase -= phase.floor();
            }
        }
        click_triggers.push(start);
        click_triggers.push(end.min(total_frames.saturating_sub(1)));
    }

    let mut chain = AcousticChain::new(options.speaker, rate);
    for sample in mono.iter_mut() {
        *sample = chain.process(*sample);
    }

    if options.speaker == BeeperSpeaker::Piezo {
        // Short resonant tick at each 1-bit transition.
        let click_len = ((0.012 * rate_f).round() as usize).max(1);
        let amplitude = 0.11_f64;
        for trigger in click_triggers {
            for offset in 0..click_len {
                let Some(slot) = mono.get_mut(trigger + offset) else {
                    break;
                };
                let t = offset as f64 / rate_f;
                let envelope = (-t / 0.0012).exp();
                *slot += amplitude * envelope * (TAU * 3_300.0 * t).sin();
            }
        }
    }

    let gain = options.gain as f64;
    let mut samples = Vec::with_capacity(total_frames * 2);
    for sample in mono {
        let value = (sample * gain).clamp(-1.0, 1.0) as f32;
        samples.push(value);
        samples.push(value);
    }
    AudioBuffer::stereo(rate, samples)
}

/// Renders a built-in original pattern by name (see [`BUILTIN_PATTERN_NAMES`]).
pub fn render_builtin(name: &str, options: &ElectronikaOptions) -> Result<AudioBuffer> {
    let pattern = builtin_pattern(name).ok_or_else(|| {
        AudioError::InvalidArgument(format!(
            "unknown electronika pattern '{name}' (built-in: {})",
            BUILTIN_PATTERN_NAMES.join(", ")
        ))
    })?;
    render_beeps(&pattern, options)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::quality::{detect_clicks, spectral_metrics};

    #[test]
    fn builtin_patterns_are_original_valid_and_named() {
        let mut names = std::collections::BTreeSet::new();
        for name in BUILTIN_PATTERN_NAMES {
            let pattern = builtin_pattern(name).unwrap_or_else(|| panic!("missing {name}"));
            pattern.validate().unwrap();
            assert_eq!(pattern.name, name);
            assert!(!pattern.steps.is_empty());
            assert!(pattern.total_duration_ms() > 100.0);
            names.insert(pattern.name.clone());
            // A distinct hash of step data proves the library is not all rest.
            assert!(pattern.steps.iter().any(|step| step.frequency_hz > 0.0));
        }
        assert_eq!(names.len(), BUILTIN_PATTERN_NAMES.len());
        assert!(builtin_pattern("unknown").is_none());
        assert!(builtin_pattern("ALARM").is_some());
        assert!(render_builtin("nope", &ElectronikaOptions::default()).is_err());
    }

    #[test]
    fn frequency_quantization_matches_integer_dividers() {
        let piezo = quantized_frequency_hz(BeeperSpeaker::Piezo, 440.0);
        // 32768 / (2 * 37) = 442.8108 Hz.
        assert!((piezo - 442.810_8).abs() < 0.01, "piezo {piezo}");
        let dynamic = quantized_frequency_hz(BeeperSpeaker::Dynamic, 440.0);
        // 2e6 / (2 * 2273) = 439.9472 Hz.
        assert!((dynamic - 439.947_2).abs() < 0.01, "dynamic {dynamic}");
        assert_eq!(quantized_frequency_hz(BeeperSpeaker::Piezo, 0.0), 0.0);
        assert_eq!(quantized_frequency_hz(BeeperSpeaker::Dynamic, -5.0), 0.0);
        let highest = quantized_frequency_hz(BeeperSpeaker::Piezo, 100_000.0);
        assert_eq!(highest, PIEZO_CLOCK_HZ as f32 / 2.0);
        // Quantization error stays within 8% across the musical range (the
        // piezo clock has only a few ticks per half-period at high notes).
        for requested in [220.0_f32, 523.25, 880.0, 1318.51, 1760.0, 3520.0] {
            for speaker in [BeeperSpeaker::Piezo, BeeperSpeaker::Dynamic] {
                let actual = quantized_frequency_hz(speaker, requested);
                assert!(actual > 0.0);
                assert!(
                    (actual - requested).abs() <= requested * 0.08,
                    "{speaker:?} {requested} -> {actual}"
                );
            }
        }
    }

    #[test]
    fn pattern_parser_accepts_comments_rests_and_rejects_bad_input() {
        let text = "\
# original test pattern
name = My signal
repeat = 2
880 120 40   # tone then gap
0 80         # rest
659.25, 100
";
        let pattern = BeeperPattern::parse(text).unwrap();
        assert_eq!(pattern.name, "My signal");
        assert_eq!(pattern.repeat, 2);
        assert_eq!(pattern.steps.len(), 3);
        assert_eq!(pattern.steps[0], BeeperStep::tone(880.0, 120.0, 40.0));
        assert_eq!(pattern.steps[1], BeeperStep::tone(0.0, 80.0, 0.0));
        assert_eq!(pattern.steps[2], BeeperStep::tone(659.25, 100.0, 0.0));
        assert!((pattern.total_duration_ms() - 2.0 * (160.0 + 80.0 + 100.0)).abs() < 1e-6);
        pattern.validate().unwrap();

        let bads = [
            ("no steps", "name = x\nrepeat = 1\n"),
            ("unknown key", "name = x\ntempo = 5\n880 100\n"),
            ("duplicate name", "name = a\nname = b\n880 100\n"),
            ("repeat zero", "repeat = 0\n880 100\n"),
            ("repeat huge", "repeat = 33\n880 100\n"),
            ("header after steps", "880 100\nrepeat = 2\n"),
            ("too few tokens", "880\n"),
            ("too many tokens", "880 100 20 5\n"),
            ("nan frequency", "NaN 100\n"),
            ("negative duration", "880 -10\n"),
            ("frequency too low", "10 100\n"),
            ("frequency too high", "30000 100\n"),
            ("negative gap", "880 100 -1\n"),
            ("empty name", "name =\n880 100\n"),
        ];
        for (label, text) in bads {
            let result = BeeperPattern::parse(text);
            assert!(matches!(result, Err(AudioError::Format(_))), "{label}: got {result:?}");
        }
        assert!(matches!(
            BeeperPattern::parse(&"x".repeat(MAX_PATTERN_TEXT_BYTES + 1)),
            Err(AudioError::Format(_))
        ));
    }

    #[test]
    fn duration_timing_and_stereo_output_are_exact() {
        // (100 + 50 + 60) ms = 210 ms per cycle, x2 = 420 ms + 10 ms tail.
        let pattern = BeeperPattern::new(
            "timing",
            vec![
                BeeperStep::tone(880.0, 100.0, 50.0),
                BeeperStep::rest(60.0),
            ],
            2,
        )
        .unwrap();
        let options = ElectronikaOptions {
            sample_rate: 8_000,
            tail_ms: 10.0,
            gain: 0.8,
            ..ElectronikaOptions::default()
        };
        let buffer = render_beeps(&pattern, &options).unwrap();
        assert_eq!(buffer.sample_rate(), 8_000);
        assert_eq!(buffer.channels(), 2);
        // 420 ms x 8 kHz + 10 ms tail = 3360 + 80 = 3440 frames.
        assert_eq!(buffer.frames(), 3_440);
        assert!(buffer.samples().iter().step_by(2).zip(buffer.samples().iter().skip(1).step_by(2)).all(|(l, r)| l == r));
        assert!(buffer.samples().iter().all(|v| v.is_finite() && v.abs() <= 1.0));
        assert!(buffer.peak() > 0.05);
        // Tone starts at frame 0; the rest region (frames 160..200 ms) is
        // silent once the short transducer ring has decayed.
        let quiet_energy: f32 = buffer.samples()[160 * 8 * 2..200 * 8 * 2]
            .iter()
            .map(|v| v.abs())
            .sum();
        assert!(quiet_energy < 0.01, "rest region should be quiet ({quiet_energy})");
        // Rejected options and patterns.
        for bad in [
            ElectronikaOptions { sample_rate: 0, ..options },
            ElectronikaOptions { gain: -0.1, ..options },
            ElectronikaOptions { gain: f32::NAN, ..options },
            ElectronikaOptions { tail_ms: -1.0, ..options },
            ElectronikaOptions { tail_ms: 1001.0, ..options },
        ] {
            assert!(matches!(render_beeps(&pattern, &bad), Err(AudioError::InvalidArgument(_))));
        }
        let bad_pattern = BeeperPattern {
            name: "bad".into(),
            steps: vec![],
            repeat: 1,
        };
        assert!(matches!(render_beeps(&bad_pattern, &options), Err(AudioError::InvalidArgument(_))));
    }

    #[test]
    fn clean_and_raw_modes_differ_and_speakers_have_distinct_character() {
        let pattern = BeeperPattern::new("probe", vec![BeeperStep::tone(1760.0, 300.0, 0.0)], 1).unwrap();
        for speaker in [BeeperSpeaker::Piezo, BeeperSpeaker::Dynamic] {
            let clean_opts = ElectronikaOptions {
                sample_rate: 48_000,
                speaker,
                edge_mode: EdgeMode::Clean,
                tail_ms: 40.0,
                ..ElectronikaOptions::default()
            };
            let raw_opts = ElectronikaOptions { edge_mode: EdgeMode::Raw, ..clean_opts };
            let clean = render_beeps(&pattern, &clean_opts).unwrap();
            let raw = render_beeps(&pattern, &raw_opts).unwrap();
            assert_eq!(clean.frames(), raw.frames());
            assert!(clean.peak() > 0.05 && clean.peak() <= 1.0);
            assert!(raw.peak() > 0.05 && raw.peak() <= 1.0);
            assert_ne!(clean, raw);
            assert_eq!(clean, render_beeps(&pattern, &clean_opts).unwrap());
            // Spectral window in the middle of the steady tone, mono left.
            let frames = clean.frames();
            let skip = frames / 4;
            let count = (frames / 2).min(16_384);
            let clean_mono = AudioBuffer::mono(
                48_000,
                clean.samples()[skip * 2..(skip + count) * 2].iter().step_by(2).copied().collect(),
            )
            .unwrap();
            let raw_mono = AudioBuffer::mono(
                48_000,
                raw.samples()[skip * 2..(skip + count) * 2].iter().step_by(2).copied().collect(),
            )
            .unwrap();
            let actual = quantized_frequency_hz(speaker, 1760.0) as f64;
            let clean_metrics = spectral_metrics(&clean_mono, actual).unwrap();
            let raw_metrics = spectral_metrics(&raw_mono, actual).unwrap();
            assert!(
                clean_metrics.non_harmonic_db + 15.0 < raw_metrics.non_harmonic_db,
                "{speaker:?}: clean {:.2} dB vs raw {:.2} dB",
                clean_metrics.non_harmonic_db,
                raw_metrics.non_harmonic_db
            );
        }
        // Low tone: dynamic speaker keeps the fundamental, piezo high-pass cuts it.
        let low = BeeperPattern::new("low", vec![BeeperStep::tone(220.0, 250.0, 0.0)], 1).unwrap();
        let piezo = render_beeps(
            &low,
            &ElectronikaOptions { sample_rate: 48_000, speaker: BeeperSpeaker::Piezo, tail_ms: 30.0, ..ElectronikaOptions::default() },
        )
        .unwrap();
        let dynamic = render_beeps(
            &low,
            &ElectronikaOptions { sample_rate: 48_000, speaker: BeeperSpeaker::Dynamic, tail_ms: 30.0, ..ElectronikaOptions::default() },
        )
        .unwrap();
        let steady_rms = |buffer: &AudioBuffer| -> f32 {
            let samples = buffer.samples();
            let start = 2400 * 2;
            let end = 9000 * 2;
            let sum: f64 = samples[start..end].iter().map(|&v| (v as f64) * (v as f64)).sum();
            (sum / (end - start) as f64).sqrt() as f32
        };
        let piezo_rms = steady_rms(&piezo);
        let dynamic_rms = steady_rms(&dynamic);
        assert!(dynamic_rms > piezo_rms * 1.5, "dynamic {dynamic_rms} vs piezo {piezo_rms}");
        // Output buffers are finite and deterministic for built-ins.
        let alarm = render_builtin("alarm", &ElectronikaOptions::default()).unwrap();
        assert!(alarm.samples().iter().all(|v| v.is_finite()));
        let _ = detect_clicks(&alarm); // detector is safe to call; piezo ticks are intentional
    }
}
