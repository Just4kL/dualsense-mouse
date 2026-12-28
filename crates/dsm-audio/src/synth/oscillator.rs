//! Band-limited oscillator waveforms for the MIDI synth (alpha.1, TSD-04).
//!
//! Saw, square and triangle are read from a lazily built bank of mipmapped
//! single-cycle wavetables. Each table contains only the harmonics that fit
//! below Nyquist for its frequency band, with Fourier coefficients of the ideal
//! waveform (no inherited samples, no external data):
//!
//! - saw: `-(2/pi) * sum sin(2*pi*n*p) / n`;
//! - square (50%): `(4/pi) * sum_{n odd} sin(2*pi*n*p) / n`;
//! - triangle: `(8/pi^2) * sum_{n odd} (-1)^((n-1)/2) sin(2*pi*n*p) / n^2`.
//!
//! The bank is independent of the sample rate: bands are indexed by harmonic
//! count (four bands per octave from 1 to 1023 harmonics, 2048-frame tables
//! with linear interpolation and a guard sample). For a requested increment
//! `dt = frequency / sample_rate`, the oscillator picks the brightest table
//! whose highest harmonic stays below Nyquist with a 2% safety margin, so the
//! waveform cannot fold harmonics back into the audible band. Tables are
//! synthesized once with an inverse FFT (about 1 MiB total) and are read-only
//! afterwards; sine is computed directly and noise comes from the caller's
//! deterministic PRNG.

use std::sync::OnceLock;

use crate::fft::ifft_radix2;
use crate::synth::preset::Waveform;

/// Frames per single-cycle table (plus one guard value).
pub(crate) const TABLE_SIZE: usize = 2048;
/// Highest harmonic stored in any table (Nyquist of the table is 1024).
pub(crate) const MAX_HARMONICS: usize = TABLE_SIZE / 2 - 1;
/// Geometric band ratio: four bands per octave.
const LEVEL_RATIO: f64 = 1.189_207_115_002_721;
/// Highest harmonic of the selected band is at most 98% of Nyquist.
const HARMONIC_SAFETY: f64 = 0.98;
/// Largest phase increment accepted (just below Nyquist).
const MAX_INCREMENT: f64 = 0.49;
/// Number of band-limited waveform families: saw, square, triangle.
const WAVEFORM_FAMILIES: usize = 3;
/// Stored frames per table including the wrap guard value.
pub(crate) const TABLE_STRIDE: usize = TABLE_SIZE + 1;

fn family_index(waveform: Waveform) -> Option<usize> {
    match waveform {
        Waveform::Saw => Some(0),
        Waveform::Square => Some(1),
        Waveform::Triangle => Some(2),
        Waveform::Sine | Waveform::Noise => None,
    }
}

fn harmonic_coefficient(family: usize, harmonic: usize) -> f64 {
    let n = harmonic as f64;
    let pi = std::f64::consts::PI;
    match family {
        0 => -2.0 / (pi * n),
        1 => {
            if harmonic % 2 == 1 {
                4.0 / (pi * n)
            } else {
                0.0
            }
        }
        2 => {
            if harmonic % 2 == 1 {
                let sign = if ((harmonic - 1) / 2) % 2 == 0 { 1.0 } else { -1.0 };
                8.0 * sign / (pi * pi * n * n)
            } else {
                0.0
            }
        }
        _ => 0.0,
    }
}

struct WavetableBank {
    levels: Vec<usize>,
    /// `levels.len() * WAVEFORM_FAMILIES` tables of `TABLE_STRIDE` frames.
    tables: Vec<[f32; TABLE_STRIDE]>,
}

impl WavetableBank {
    fn table(&self, level_index: usize, family: usize) -> &[f32; TABLE_STRIDE] {
        &self.tables[level_index * WAVEFORM_FAMILIES + family]
    }
}

fn build_levels() -> Vec<usize> {
    let mut levels = Vec::new();
    let mut harmonics = 1_usize;
    loop {
        levels.push(harmonics);
        if harmonics >= MAX_HARMONICS {
            break;
        }
        let next = ((harmonics as f64 * LEVEL_RATIO).floor() as usize)
            .max(harmonics + 1)
            .min(MAX_HARMONICS);
        harmonics = next;
    }
    levels
}

fn build_table(harmonics: usize, family: usize) -> [f32; TABLE_STRIDE] {
    let mut re = vec![0.0_f64; TABLE_SIZE];
    let mut im = vec![0.0_f64; TABLE_SIZE];
    let half_n = TABLE_SIZE as f64 / 2.0;
    for harmonic in 1..=harmonics {
        let coefficient = harmonic_coefficient(family, harmonic);
        if coefficient == 0.0 {
            continue;
        }
        // X[h] = -j*N/2*b_h, X[N-h] = +j*N/2*b_h -> b_h * sin(2*pi*h*k/N).
        let value = half_n * coefficient;
        im[harmonic] = -value;
        im[TABLE_SIZE - harmonic] = value;
    }
    ifft_radix2(&mut re, &mut im);
    let mut table = [0.0_f32; TABLE_STRIDE];
    for (slot, &value) in table.iter_mut().take(TABLE_SIZE).zip(re.iter()) {
        *slot = value as f32;
    }
    table[TABLE_SIZE] = table[0]; // wrap guard for linear interpolation
    table
}

fn bank() -> &'static WavetableBank {
    static BANK: OnceLock<WavetableBank> = OnceLock::new();
    BANK.get_or_init(|| {
        let levels = build_levels();
        let mut tables = Vec::with_capacity(levels.len() * WAVEFORM_FAMILIES);
        for &harmonics in &levels {
            for family in 0..WAVEFORM_FAMILIES {
                tables.push(build_table(harmonics, family));
            }
        }
        WavetableBank { levels, tables }
    })
}

/// Effective phase increment: finite, non-negative and capped just below
/// Nyquist so even extreme notes or pitch bends cannot alias the fundamental.
#[inline]
pub(crate) fn effective_increment(increment: f64) -> f64 {
    if !increment.is_finite() || increment <= 0.0 {
        0.0
    } else {
        increment.min(MAX_INCREMENT)
    }
}

fn harmonic_limit(increment: f64) -> usize {
    let dt = effective_increment(increment);
    if dt <= 0.0 {
        return MAX_HARMONICS;
    }
    let limit = ((0.5 / dt) * HARMONIC_SAFETY).floor() as usize;
    limit.clamp(1, MAX_HARMONICS)
}

fn level_for_increment(levels: &[usize], increment: f64) -> usize {
    let limit = harmonic_limit(increment);
    levels.partition_point(|&h| h <= limit).saturating_sub(1)
}

/// Returns the band-limited wavetable for `waveform` at `increment`
/// (`frequency / sample_rate`), or `None` for Sine/Noise (which do not use
/// tables). The returned table has [`TABLE_SIZE`] frames plus one wrap guard.
pub(crate) fn table(
    waveform: Waveform,
    increment: f64,
) -> Option<&'static [f32; TABLE_STRIDE]> {
    let family = family_index(waveform)?;
    let bank = bank();
    let level = level_for_increment(&bank.levels, increment);
    Some(bank.table(level, family))
}

/// Number of band tables and total stored frames (diagnostics/tests).
#[cfg(test)]
fn bank_shape() -> (usize, usize) {
    let bank = bank();
    (bank.levels.len(), bank.tables.len() * TABLE_STRIDE)
}

/// Reads one sample from a table at `phase` in `[0, 1)` with linear
/// interpolation. The guard sample at index `TABLE_SIZE` makes the wrap
/// branch-free. Callers keep `phase` normalized; [`lookup`] wraps arbitrary
/// phases before calling this fast path.
#[inline]
pub(crate) fn lookup_unit(table: &[f32; TABLE_STRIDE], phase: f64) -> f64 {
    let position = phase * TABLE_SIZE as f64;
    // The clamp also proves the index range to the optimizer (no panic path).
    let index = (position as usize).min(TABLE_SIZE - 1);
    let frac = position - index as f64;
    let a = table[index] as f64;
    let b = table[index + 1] as f64;
    a + (b - a) * frac
}

/// Wrapping variant of [`lookup_unit`] for arbitrary finite phases (used by
/// the oscillator tests; the renderer keeps phases normalized itself).
#[cfg(test)]
#[inline]
pub(crate) fn lookup(table: &[f32; TABLE_STRIDE], phase: f64) -> f64 {
    let p = phase - phase.floor();
    let p = if p >= 1.0 { 0.0 } else { p };
    lookup_unit(table, p)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn levels_are_strictly_increasing_from_one_to_max() {
        let levels = build_levels();
        assert_eq!(levels.first(), Some(&1));
        assert_eq!(levels.last(), Some(&MAX_HARMONICS));
        for pair in levels.windows(2) {
            assert!(pair[1] > pair[0], "levels not increasing: {pair:?}");
            // Four bands per octave. At very small harmonic counts integer
            // steps dominate (1, 2, 3, ...); from 8 harmonics upward the ratio
            // never exceeds 2^(1/4).
            if pair[0] >= 8 {
                assert!(
                    pair[1] as f64 <= pair[0] as f64 * 1.190,
                    "level gap too large: {pair:?}"
                );
            }
        }
        // Last step is allowed to be smaller but must not exceed the ratio.
        assert!(levels.len() >= 35 && levels.len() <= 48, "levels {}", levels.len());
    }

    #[test]
    fn first_level_tables_match_fourier_coefficients() {
        let bank = bank();
        let pi = std::f64::consts::PI;
        // At level 0 (one harmonic) each waveform is a pure sine. The saw's
        // first Fourier coefficient is -2/pi, so it starts by falling.
        for (family, quarter) in [(0, -2.0 / pi), (1, 4.0 / pi), (2, 8.0 / (pi * pi))] {
            let table = bank.table(0, family);
            let value = lookup(table, 0.25);
            assert!((value - quarter).abs() < 2e-4, "family {family}: {value} vs {quarter}");
            assert!(lookup(table, 0.0).abs() < 1e-6);
            assert!((lookup(table, 0.75) + quarter).abs() < 2e-4);
        }
    }

    #[test]
    fn tables_are_finite_and_peak_bounded() {
        let bank = bank();
        for level in 0..bank.levels.len() {
            for family in 0..WAVEFORM_FAMILIES {
                let table = bank.table(level, family);
                let mut peak = 0.0_f32;
                for &v in table {
                    assert!(v.is_finite(), "level {level} family {family}");
                    peak = peak.max(v.abs());
                }
                // A single-harmonic square is a sine of amplitude 4/pi
                // (~1.273); with many harmonics Gibbs ringing stays near 1.09
                // for square and saw, and near 1.0 for triangle.
                assert!(peak <= 1.28, "level {level} family {family} peak {peak}");
                assert!(peak > 0.5, "level {level} family {family} peak too low: {peak}");
                // Wrap guard equals frame 0.
                assert_eq!(table[TABLE_SIZE], table[0]);
            }
        }
    }

    #[test]
    fn table_selection_respects_nyquist() {
        let bank = bank();
        for &increment in &[0.0_f64, 0.001, 0.0044, 0.009_166, 0.02, 0.036_667, 0.1, 0.25, 0.49, 2.0] {
            let level = level_for_increment(&bank.levels, increment);
            let harmonics = bank.levels[level];
            let dt = effective_increment(increment);
            if dt > 0.0 {
                assert!(
                    harmonics as f64 * dt <= 0.5,
                    "increment {increment}: {harmonics} harmonics reach {} Hz",
                    harmonics as f64 * dt
                );
            }
            // And it is the brightest such band in the bank.
            if let Some(&brighter) = bank.levels.get(level + 1) {
                assert!(brighter as f64 * dt > 0.5 * HARMONIC_SAFETY - 1.0e-9);
            }
        }
        assert!(table(Waveform::Sine, 0.01).is_none());
        assert!(table(Waveform::Noise, 0.01).is_none());
        assert!(table(Waveform::Saw, 0.01).is_some());
    }

    #[test]
    fn lookup_wraps_smoothly_and_interpolates() {
        let table = table(Waveform::Triangle, 0.001).unwrap();
        let a = lookup(table, 0.000_1);
        let b = lookup(table, 0.999_9);
        // Triangle is continuous at the wrap: values are close and near zero.
        assert!((a - b).abs() < 0.01, "{a} vs {b}");
        assert!(a.abs() < 0.05);
        // Values outside [0, 1) are wrapped, not rejected.
        assert!((lookup(table, 1.25) - lookup(table, 0.25)).abs() < 1e-9);
        assert!((lookup(table, -0.75) - lookup(table, 0.25)).abs() < 1e-9);
    }

    #[test]
    fn bank_memory_is_bounded() {
        let (levels, floats) = bank_shape();
        assert_eq!(floats, levels * WAVEFORM_FAMILIES * TABLE_STRIDE);
        let bytes = floats * std::mem::size_of::<f32>();
        assert!(bytes <= 1_200_000, "wavetable bank uses {bytes} bytes");
    }
}
