//! Per-voice resonant low-pass / high-pass filter (alpha.2, SD-03).
//!
//! A topology-preserving state-variable filter (TPT SVF) in `f64`, driven by a
//! cutoff that can be opened by the voice envelope (`env_amount`, up to three
//! octaves). `FilterMode::Off` is an exact bypass, so presets that do not use a
//! filter render bit-identically to alpha.1.

use crate::error::{AudioError, Result};

/// Filter response.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FilterMode {
    /// No filtering (exact bypass).
    Off,
    /// 12 dB/octave low-pass.
    LowPass,
    /// 12 dB/octave high-pass.
    HighPass,
}

/// Filter settings attached to a synth preset or sample instrument.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FilterSettings {
    /// Filter type (`Off` by default).
    pub mode: FilterMode,
    /// Base cutoff frequency in Hz (`20.0..=20_000.0`, default 12 000).
    pub cutoff_hz: f32,
    /// Resonance in `0.0..=0.95` (default 0.0; 0.95 is strongly resonant).
    pub resonance: f32,
    /// Envelope-to-cutoff amount in `0.0..=1.0` (up to +3 octaves at full
    /// envelope level; default 0.0).
    pub env_amount: f32,
}

impl Default for FilterSettings {
    fn default() -> Self {
        Self {
            mode: FilterMode::Off,
            cutoff_hz: 12_000.0,
            resonance: 0.0,
            env_amount: 0.0,
        }
    }
}

impl FilterSettings {
    /// Creates validated filter settings.
    pub fn new(mode: FilterMode, cutoff_hz: f32, resonance: f32, env_amount: f32) -> Result<Self> {
        let settings = Self {
            mode,
            cutoff_hz,
            resonance,
            env_amount,
        };
        settings.validate()?;
        Ok(settings)
    }

    /// Validates cutoff/resonance/envelope amount.
    pub fn validate(&self) -> Result<()> {
        if !self.cutoff_hz.is_finite() || !(20.0..=20_000.0).contains(&self.cutoff_hz) {
            return Err(AudioError::InvalidArgument(format!(
                "filter cutoff must be in 20..=20000 Hz, got {}",
                self.cutoff_hz
            )));
        }
        if !self.resonance.is_finite() || !(0.0..=0.95).contains(&self.resonance) {
            return Err(AudioError::InvalidArgument(format!(
                "filter resonance must be in 0.0..=0.95, got {}",
                self.resonance
            )));
        }
        if !self.env_amount.is_finite() || !(0.0..=1.0).contains(&self.env_amount) {
            return Err(AudioError::InvalidArgument(format!(
                "filter env_amount must be in 0.0..=1.0, got {}",
                self.env_amount
            )));
        }
        Ok(())
    }
}

/// Control-rate interval (samples) for recomputing envelope-modulated filter
/// coefficients. 16 samples is ~0.33 ms at 48 kHz — smooth for cutoff sweeps
/// while avoiding a `tan`/`exp2` per sample per voice.
const MODULATION_INTERVAL: u8 = 16;

/// Runtime filter state for one voice (not shared). The audio path runs in
/// `f32` with coefficients cached from the control-rate update, which keeps
/// active filtered voices fast enough for the offline/real-time budgets.
#[derive(Clone, Debug)]
pub(crate) struct VoiceFilter {
    settings: FilterSettings,
    ic1eq: f32,
    ic2eq: f32,
    /// TPT coefficients cached from the last control-rate update.
    k: f32,
    a1: f32,
    a2: f32,
    a3: f32,
    update_in: u8,
    last_env: f32,
    coefficients_ready: bool,
}

impl VoiceFilter {
    pub(crate) fn new(settings: FilterSettings) -> Self {
        Self {
            settings,
            ic1eq: 0.0,
            ic2eq: 0.0,
            k: 0.0,
            a1: 0.0,
            a2: 0.0,
            a3: 0.0,
            update_in: 0,
            last_env: 0.0,
            coefficients_ready: false,
        }
    }

    fn update_coefficients(&mut self, env_level: f32, render_rate: f64) {
        let env = env_level.clamp(0.0, 1.0) as f64;
        let octaves = self.settings.env_amount as f64 * env * 3.0;
        let nyquist_limit = (render_rate * 0.45).min(20_000.0);
        let cutoff = ((self.settings.cutoff_hz as f64) * 2.0_f64.powf(octaves))
            .clamp(20.0, nyquist_limit.max(20.0));
        let rate = render_rate.max(1.0);
        let g = (std::f64::consts::PI * cutoff / rate).tan();
        let q = 0.5 + self.settings.resonance as f64 * 9.5;
        let k = 1.0 / q;
        let a1 = 1.0 / (1.0 + g * (g + k));
        let a2 = g * a1;
        let a3 = g * a2;
        self.k = k as f32;
        self.a1 = a1 as f32;
        self.a2 = a2 as f32;
        self.a3 = a3 as f32;
        self.last_env = env_level.clamp(0.0, 1.0);
        self.coefficients_ready = true;
    }

    /// True for the exact bypass mode.
    #[inline]
    pub(crate) fn is_off(&self) -> bool {
        self.settings.mode == FilterMode::Off
    }

    /// Processes one sample. `env_level` (0..=1) opens the cutoff by
    /// `env_amount * env_level * 3` octaves; coefficients are refreshed every
    /// [`MODULATION_INTERVAL`] samples when the envelope level changed, and
    /// once for static filters.
    #[inline]
    pub(crate) fn process(&mut self, input: f64, env_level: f32, render_rate: f64) -> f64 {
        if self.settings.mode == FilterMode::Off {
            return input;
        }
        if self.settings.env_amount > 0.0 {
            if self.update_in == 0 {
                let env = env_level.clamp(0.0, 1.0);
                // In sustain the envelope is constant: skip powf/tan entirely.
                if !self.coefficients_ready || (env - self.last_env).abs() > 0.000_5 {
                    self.update_coefficients(env, render_rate);
                }
            }
            self.update_in += 1;
            if self.update_in >= MODULATION_INTERVAL {
                self.update_in = 0;
            }
        } else if !self.coefficients_ready {
            self.update_coefficients(0.0, render_rate);
            self.update_in = 1;
        }
        let x = input as f32;
        let k = self.k;
        let a1 = self.a1;
        let a2 = self.a2;
        let a3 = self.a3;
        let v3 = x - self.ic2eq;
        let v1 = a1 * self.ic1eq + a2 * v3;
        let v2 = self.ic2eq + a2 * self.ic1eq + a3 * v3;
        self.ic1eq = 2.0 * v1 - self.ic1eq;
        self.ic2eq = 2.0 * v2 - self.ic2eq;
        match self.settings.mode {
            FilterMode::LowPass => v2 as f64,
            FilterMode::HighPass => (x - k * v1 - v2) as f64,
            FilterMode::Off => input,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine_rms(settings: FilterSettings, frequency: f64) -> f64 {
        let rate = 48_000.0;
        let mut filter = VoiceFilter::new(settings);
        // Skip the filter transient, then measure the steady-state RMS.
        let mut sum = 0.0;
        let start = 4_800;
        let count = 4_800;
        for n in 0..start + count {
            let x = (2.0 * std::f64::consts::PI * frequency * n as f64 / rate).sin();
            let y = filter.process(x, 1.0, rate);
            assert!(y.is_finite());
            if n >= start {
                sum += y * y;
            }
        }
        (sum / count as f64).sqrt()
    }

    #[test]
    fn defaults_validate_and_off_is_exact_bypass() {
        let defaults = FilterSettings::default();
        assert_eq!(defaults.mode, FilterMode::Off);
        defaults.validate().unwrap();
        let mut bypass = VoiceFilter::new(defaults);
        for n in 0..1000 {
            let x = ((n as f64) * 0.37).sin();
            assert_eq!(bypass.process(x, 0.7, 48_000.0).to_bits(), x.to_bits());
        }
        for bad in [
            FilterSettings { cutoff_hz: 10.0, ..defaults },
            FilterSettings { cutoff_hz: f32::NAN, ..defaults },
            FilterSettings { resonance: 1.0, ..defaults },
            FilterSettings { resonance: -0.1, ..defaults },
            FilterSettings { env_amount: 1.1, ..defaults },
        ] {
            assert!(bad.validate().is_err(), "expected rejection for {bad:?}");
        }
        assert!(FilterSettings::new(FilterMode::LowPass, 1200.0, 0.3, 0.5).is_ok());
    }

    #[test]
    fn low_pass_and_high_pass_attenuate_the_expected_band() {
        let lp = FilterSettings::new(FilterMode::LowPass, 1000.0, 0.0, 0.0).unwrap();
        let hp = FilterSettings::new(FilterMode::HighPass, 1000.0, 0.0, 0.0).unwrap();
        let low_lp = sine_rms(lp, 250.0);
        let high_lp = sine_rms(lp, 4000.0);
        assert!(low_lp > 0.6, "250 Hz low-pass RMS {low_lp}");
        assert!(high_lp < 0.08, "4 kHz low-pass RMS {high_lp}");
        assert!(low_lp > high_lp * 8.0);

        let low_hp = sine_rms(hp, 250.0);
        let high_hp = sine_rms(hp, 4000.0);
        assert!(low_hp < 0.12, "250 Hz high-pass RMS {low_hp}");
        assert!(high_hp > 0.6, "4 kHz high-pass RMS {high_hp}");
        assert!(high_hp > low_hp * 5.0);
    }

    #[test]
    fn resonance_boosts_the_cutoff_region_and_env_opens_the_filter() {
        let flat = FilterSettings::new(FilterMode::LowPass, 1000.0, 0.0, 0.0).unwrap();
        let resonant = FilterSettings::new(FilterMode::LowPass, 1000.0, 0.85, 0.0).unwrap();
        let flat_at_cutoff = sine_rms(flat, 1000.0);
        let resonant_at_cutoff = sine_rms(resonant, 1000.0);
        assert!(
            resonant_at_cutoff > flat_at_cutoff * 2.0,
            "resonance should boost cutoff: {flat_at_cutoff} -> {resonant_at_cutoff}"
        );

        // Envelope opening raises the cutoff, so a 2 kHz tone gets louder with env=1.
        let with_env = FilterSettings::new(FilterMode::LowPass, 500.0, 0.0, 1.0).unwrap();
        let env_closed = sine_rms(with_env, 2000.0);
        let mut open_filter = VoiceFilter::new(with_env);
        let rate = 48_000.0;
        let mut sum = 0.0;
        let start = 4_800;
        let count = 4_800;
        for n in 0..start + count {
            let x = (2.0 * std::f64::consts::PI * 2000.0 * n as f64 / rate).sin();
            let y = open_filter.process(x, 1.0, rate);
            if n >= start {
                sum += y * y;
            }
        }
        let env_open = (sum / count as f64).sqrt();
        // `sine_rms` passes env=1 too, so compare against a closed envelope directly.
        let mut closed_filter = VoiceFilter::new(with_env);
        let mut closed_sum = 0.0;
        for n in 0..start + count {
            let x = (2.0 * std::f64::consts::PI * 2000.0 * n as f64 / rate).sin();
            let y = closed_filter.process(x, 0.0, rate);
            if n >= start {
                closed_sum += y * y;
            }
        }
        let env_zero = (closed_sum / count as f64).sqrt();
        assert!(env_open > env_zero * 1.5, "env open {env_open} vs closed {env_zero}; base {env_closed}");
    }

    #[test]
    fn extreme_resonance_stays_finite() {
        let settings = FilterSettings::new(FilterMode::LowPass, 5000.0, 0.95, 1.0).unwrap();
        let mut filter = VoiceFilter::new(settings);
        let mut seed = 0x1234_5678_9ABC_DEF0_u64;
        for _ in 0..10_000 {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            let x = ((seed >> 33) as f64 / (1u64 << 30) as f64) - 1.0;
            let y = filter.process(x, 1.0, 48_000.0);
            assert!(y.is_finite() && y.abs() < 100.0);
        }
    }
}
