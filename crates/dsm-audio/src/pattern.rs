//! Deterministic miniature pattern composer for original beeper motifs.
//!
//! This is the first offline-only building block for game/UI pattern requests.
//! It generates a short, monophonic, original [`BeeperPattern`] from a seed,
//! tempo, key, scale, length and repeat count. It uses no recordings, ROM
//! melodies, game tables, network or external data. The result is ready for
//! [`crate::electronika::render_beeps`] with a chosen hardware model.
//!
//! This is deliberately **not** a general multi-instrument music model: it is
//! a deterministic procedural motif generator that gives the host a stable
//! `PatternRequest` -> pattern path. A later multi-voice composer can add
//! richer orchestration without changing this contract.

use crate::electronika::{BeeperPattern, BeeperStep};
use crate::error::{AudioError, Result};

/// Fixed number of steps per bar (eighth-note grid).
pub const PATTERN_STEPS_PER_BAR: usize = 8;
/// Smallest accepted bar count.
pub const MIN_PATTERN_BARS: u8 = 1;
/// Largest accepted bar count (32 steps total).
pub const MAX_PATTERN_BARS: u8 = 4;
/// Smallest accepted tempo.
pub const MIN_PATTERN_BPM: u16 = 60;
/// Largest accepted tempo.
pub const MAX_PATTERN_BPM: u16 = 240;
/// Smallest accepted root MIDI note (C3).
pub const MIN_PATTERN_ROOT_MIDI: u8 = 48;
/// Largest accepted root MIDI note (C5).
pub const MAX_PATTERN_ROOT_MIDI: u8 = 72;
/// Largest accepted repeat count.
pub const MAX_PATTERN_REPEATS: u16 = 8;

/// Scale used to constrain generated pitches.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PatternScale {
    /// Major scale: 1 2 3 4 5 6 7.
    Major,
    /// Natural minor scale: 1 2 b3 4 5 b6 b7.
    NaturalMinor,
    /// Major pentatonic scale: 1 2 3 5 6.
    MajorPentatonic,
    /// Minor pentatonic scale: 1 b3 4 5 b7.
    MinorPentatonic,
}

impl PatternScale {
    /// Semitone intervals from the root, in ascending order.
    pub const fn intervals(self) -> &'static [u8] {
        match self {
            Self::Major => &[0, 2, 4, 5, 7, 9, 11],
            Self::NaturalMinor => &[0, 2, 3, 5, 7, 8, 10],
            Self::MajorPentatonic => &[0, 2, 4, 7, 9],
            Self::MinorPentatonic => &[0, 3, 5, 7, 10],
        }
    }

    /// Human-readable label for logs/UI.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Major => "major",
            Self::NaturalMinor => "natural-minor",
            Self::MajorPentatonic => "major-pentatonic",
            Self::MinorPentatonic => "minor-pentatonic",
        }
    }
}

/// Parameters for one deterministic mini-game motif request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PatternRequest {
    /// Seed for the deterministic note/rest decisions and contour.
    pub seed: u64,
    /// Tempo in quarter-note beats per minute (`60..=240`, default 120).
    pub bpm: u16,
    /// Number of bars (`1..=4`, default 1; eight steps per bar).
    pub bars: u8,
    /// MIDI note of the root (`48..=72`, default 60 = C4).
    pub root_midi: u8,
    /// Scale constraining every generated pitch.
    pub scale: PatternScale,
    /// Number of times the whole pattern repeats (`1..=8`, default 1).
    pub repeats: u16,
}

impl Default for PatternRequest {
    fn default() -> Self {
        Self {
            seed: 1,
            bpm: 120,
            bars: 1,
            root_midi: 60,
            scale: PatternScale::MajorPentatonic,
            repeats: 1,
        }
    }
}

impl PatternRequest {
    /// Creates a one-bar default request with the given seed.
    pub fn new(seed: u64) -> Self {
        Self {
            seed,
            ..Self::default()
        }
    }

    /// Validates all request fields before generation.
    pub fn validate(&self) -> Result<()> {
        if !(MIN_PATTERN_BPM..=MAX_PATTERN_BPM).contains(&self.bpm) {
            return Err(AudioError::InvalidArgument(format!(
                "pattern bpm {} must be in {MIN_PATTERN_BPM}..={MAX_PATTERN_BPM}",
                self.bpm
            )));
        }
        if !(MIN_PATTERN_BARS..=MAX_PATTERN_BARS).contains(&self.bars) {
            return Err(AudioError::InvalidArgument(format!(
                "pattern bars {} must be in {MIN_PATTERN_BARS}..={MAX_PATTERN_BARS}",
                self.bars
            )));
        }
        if !(MIN_PATTERN_ROOT_MIDI..=MAX_PATTERN_ROOT_MIDI).contains(&self.root_midi) {
            return Err(AudioError::InvalidArgument(format!(
                "pattern root_midi {} must be in {MIN_PATTERN_ROOT_MIDI}..={MAX_PATTERN_ROOT_MIDI}",
                self.root_midi
            )));
        }
        if self.repeats == 0 || self.repeats > MAX_PATTERN_REPEATS {
            return Err(AudioError::InvalidArgument(format!(
                "pattern repeats {} must be in 1..={MAX_PATTERN_REPEATS}",
                self.repeats
            )));
        }
        Ok(())
    }
}

/// Composes an original, deterministic, monophonic beeper motif.
///
/// The pattern has exactly `bars * 8` steps at an eighth-note grid. Bar starts
/// are always anchored to consonant scale degrees, the first and final steps
/// are the root, and middle steps use a seeded stepwise contour with occasional
/// rests. Every tone is in the requested scale between `root_midi` and
/// `root_midi + 24`; no notes are copied from an external work.
pub fn compose_pattern(request: &PatternRequest) -> Result<BeeperPattern> {
    request.validate()?;
    let scale = request.scale.intervals();
    let max_degree = scale.len() * 2;
    let step_ms = 30_000.0_f64 / request.bpm as f64;
    let tone_ms = step_ms * 0.82;
    let gap_ms = step_ms - tone_ms;
    let total_steps = request.bars as usize * PATTERN_STEPS_PER_BAR;
    let mut rng = SplitMix64::new(request.seed);
    let mut steps = Vec::with_capacity(total_steps);
    let mut degree = 0_usize;

    let anchors = [0_usize, 2, if scale.len() == 7 { 4 } else { 3 }, scale.len()];
    for step_index in 0..total_steps {
        let bar = step_index / PATTERN_STEPS_PER_BAR;
        let slot = step_index % PATTERN_STEPS_PER_BAR;
        let is_first = step_index == 0;
        let is_last = step_index + 1 == total_steps;
        let is_bar_start = slot == 0;

        if is_first || is_last {
            degree = 0;
        } else if is_bar_start {
            degree = anchors[rng.next_below(anchors.len())];
        } else if rng.next_below(8) == 0 {
            steps.push(BeeperStep::rest(step_ms as f32));
            continue;
        } else {
            // Weighted stepwise contour: mostly adjacent degrees, with some
            // repeated notes and small skips, clamped to two octaves.
            let offset: i32 = match rng.next_below(8) {
                0 => -2,
                1 | 2 => -1,
                3 | 4 => 0,
                5 | 6 => 1,
                _ => 2,
            };
            degree = (degree as i32 + offset).clamp(0, max_degree as i32) as usize;
        }

        // Keep bar endings (except the final cadence) poised for the next bar.
        if slot == PATTERN_STEPS_PER_BAR - 1 && bar + 1 < request.bars as usize && !is_last {
            let nearest = anchors
                .iter()
                .copied()
                .min_by_key(|anchor| anchor.abs_diff(degree))
                .unwrap_or(0);
            degree = nearest;
        }

        let midi = degree_to_midi(request.root_midi, scale, degree);
        let frequency_hz = midi_to_hz(midi) as f32;
        steps.push(BeeperStep::tone(frequency_hz, tone_ms as f32, gap_ms as f32));
    }

    BeeperPattern::new(
        format!("mini-game-{:016x}", request.seed),
        steps,
        request.repeats,
    )
}

fn degree_to_midi(root_midi: u8, scale: &[u8], degree: usize) -> u8 {
    let octave = degree / scale.len();
    let interval = scale[degree % scale.len()] as usize;
    (root_midi as usize)
        .saturating_add(octave * 12)
        .saturating_add(interval)
        .min(127) as u8
}

fn midi_to_hz(midi: u8) -> f64 {
    440.0 * 2.0_f64.powf((midi as f64 - 69.0) / 12.0)
}

struct SplitMix64 {
    state: u64,
}

impl SplitMix64 {
    fn new(seed: u64) -> Self {
        Self {
            state: seed.wrapping_add(0x9E37_79B9_7F4A_7C15),
        }
    }

    fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut value = self.state;
        value = (value ^ (value >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        value = (value ^ (value >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        value ^ (value >> 31)
    }

    fn next_below(&mut self, bound: usize) -> usize {
        debug_assert!(bound > 0);
        (self.next_u64() % bound as u64) as usize
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::electronika::{render_beeps, ElectronikaOptions};

    fn midi_of(frequency_hz: f32) -> i32 {
        (69.0 + 12.0 * (frequency_hz as f64 / 440.0).log2()).round() as i32
    }

    #[test]
    fn same_request_is_deterministic_and_seeds_diverge() {
        let request = PatternRequest {
            seed: 42,
            bars: 2,
            bpm: 132,
            scale: PatternScale::MinorPentatonic,
            root_midi: 57,
            repeats: 2,
        };
        let first = compose_pattern(&request).unwrap();
        let second = compose_pattern(&request).unwrap();
        assert_eq!(first, second);
        assert_eq!(first.steps.len(), 16);
        assert_eq!(first.repeat, 2);

        let other = compose_pattern(&PatternRequest {
            seed: 43,
            ..request
        })
        .unwrap();
        assert_ne!(first.steps, other.steps);
    }

    #[test]
    fn notes_stay_in_scale_range_and_anchor_edges() {
        for seed in [0_u64, 1, 7, 99, 12345] {
            for scale in [
                PatternScale::Major,
                PatternScale::NaturalMinor,
                PatternScale::MajorPentatonic,
                PatternScale::MinorPentatonic,
            ] {
                let request = PatternRequest {
                    seed,
                    bpm: 120,
                    bars: 3,
                    root_midi: 60,
                    scale,
                    repeats: 1,
                };
                let pattern = compose_pattern(&request).unwrap();
                assert_eq!(pattern.steps.len(), 24);
                assert_eq!(midi_of(pattern.steps[0].frequency_hz), 60);
                assert_eq!(midi_of(pattern.steps[23].frequency_hz), 60);
                let allowed: Vec<i32> = scale
                    .intervals()
                    .iter()
                    .map(|&interval| (60 + interval as i32) % 12)
                    .collect();
                for (index, step) in pattern.steps.iter().enumerate() {
                    let midi = midi_of(step.frequency_hz);
                    if step.frequency_hz == 0.0 {
                        continue;
                    }
                    assert!(
                        (60..=84).contains(&midi),
                        "seed {seed} step {index}: midi {midi} outside root range"
                    );
                    assert!(
                        allowed.contains(&(midi % 12)),
                        "seed {seed} step {index}: midi {midi} outside {scale:?}"
                    );
                    assert!(step.duration_ms > 0.0 && step.duration_ms < 500.0);
                }
                for bar in 0..3 {
                    assert!(
                        pattern.steps[bar * PATTERN_STEPS_PER_BAR].frequency_hz > 0.0,
                        "bar {bar} must start with an anchor note"
                    );
                }
                assert!((pattern.total_duration_ms() - 6_000.0).abs() < 1.0);
            }
        }
    }

    #[test]
    fn tempo_scales_step_timing_without_changing_pitches() {
        let slow = compose_pattern(&PatternRequest {
            seed: 314,
            bpm: 90,
            bars: 2,
            ..PatternRequest::default()
        })
        .unwrap();
        let fast = compose_pattern(&PatternRequest {
            seed: 314,
            bpm: 180,
            bars: 2,
            ..PatternRequest::default()
        })
        .unwrap();
        assert_eq!(slow.steps.len(), fast.steps.len());
        for (late, early) in slow.steps.iter().zip(&fast.steps) {
            assert_eq!(late.frequency_hz, early.frequency_hz);
            assert!((late.duration_ms - early.duration_ms * 2.0).abs() < 0.01);
            assert!((late.gap_ms - early.gap_ms * 2.0).abs() < 0.01);
        }
        assert!((slow.total_duration_ms() - fast.total_duration_ms() * 2.0).abs() < 1.0);
    }

    #[test]
    fn generated_patterns_render_cleanly_and_requests_are_bounded() {
        let pattern = compose_pattern(&PatternRequest {
            seed: 2026,
            bars: 1,
            bpm: 144,
            root_midi: 60,
            scale: PatternScale::Major,
            repeats: 1,
        })
        .unwrap();
        let buffer = render_beeps(&pattern, &ElectronikaOptions::default()).unwrap();
        assert_eq!(buffer.sample_rate(), 48_000);
        assert_eq!(buffer.channels(), 2);
        assert!(buffer.frames() > 48_000);
        assert!(buffer.peak() > 0.01);
        assert!(buffer.samples().iter().all(|value| value.is_finite()));

        let base = PatternRequest::default();
        for bad in [
            PatternRequest {
                bpm: MIN_PATTERN_BPM - 1,
                ..base
            },
            PatternRequest {
                bpm: MAX_PATTERN_BPM + 1,
                ..base
            },
            PatternRequest { bars: 0, ..base },
            PatternRequest {
                bars: MAX_PATTERN_BARS + 1,
                ..base
            },
            PatternRequest {
                root_midi: MIN_PATTERN_ROOT_MIDI - 1,
                ..base
            },
            PatternRequest {
                root_midi: MAX_PATTERN_ROOT_MIDI + 1,
                ..base
            },
            PatternRequest {
                repeats: 0,
                ..base
            },
            PatternRequest {
                repeats: MAX_PATTERN_REPEATS + 1,
                ..base
            },
        ] {
            assert!(matches!(
                compose_pattern(&bad),
                Err(AudioError::InvalidArgument(_))
            ));
        }
    }
}
