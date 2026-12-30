//! Conductor — tempo maneuvers and dynamics for the Master Orchestra.
//!
//! A [`ConductorPlan`] is a sequence of [`TempoMove`]s over quarter-note beats:
//! hold the tempo, accelerate (build-up / tension), slow down (ritardando),
//! keep the listener in suspense, or manoeuvre between fast and slow tempo
//! (rubato wave / alternating segments). Every move also carries a dynamic
//! envelope (`start_dynamic` → `end_dynamic`), rendered as CC11 expression.
//!
//! The plan converts to a fine-grained tempo map ([`ConductorPlan::tempo_events`],
//! two events per beat) and CC11 events; the orchestra renderer uses both, so
//! rendered scores breathe and accelerate exactly like a conducted ensemble.

use crate::error::{AudioError, Result};

/// Schema id of a conductor plan summary.
pub const CONDUCTOR_SCHEMA: &str = "dsm.conductor.v1";
/// Beats per 4/4 bar.
pub const CONDUCTOR_BEATS_PER_BAR: u16 = 4;
/// Tempo grid resolution: tempo events per beat (half-beat).
pub const CONDUCTOR_TEMPO_GRID_PER_BEAT: u16 = 2;
/// Minimum tempo accepted in a move.
pub const MIN_CONDUCTOR_BPM: f32 = 30.0;
/// Maximum tempo accepted in a move.
pub const MAX_CONDUCTOR_BPM: f32 = 260.0;
/// Maximum number of moves in one plan.
pub const MAX_CONDUCTOR_MOVES: usize = 24;
/// Maximum beats per move.
pub const MAX_MOVE_BEATS: u16 = 256;
/// Maximum total beats.
pub const MAX_CONDUCTOR_BEATS: u16 = 512;

/// Semantic kind of a tempo move.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TempoMoveKind {
    /// Keep the tempo steady.
    Hold,
    /// Accelerate (general).
    Accelerando,
    /// Slow down (ritardando).
    Ritardando,
    /// Build-up: accelerate while the dynamics grow.
    Tension,
    /// Hold in suspense: slow down to a quiet, tense pulse.
    Suspense,
    /// Manoeuvre: swing from `from_bpm` to `to_bpm` and back within the move.
    Rubato,
    /// Let go: slow down and fade the dynamics.
    Release,
}

impl TempoMoveKind {
    /// All kinds in display order.
    pub const ALL: [Self; 7] = [
        Self::Hold,
        Self::Accelerando,
        Self::Ritardando,
        Self::Tension,
        Self::Suspense,
        Self::Rubato,
        Self::Release,
    ];

    /// Stable lowercase id.
    pub const fn id(self) -> &'static str {
        match self {
            Self::Hold => "hold",
            Self::Accelerando => "accelerando",
            Self::Ritardando => "ritardando",
            Self::Tension => "tension",
            Self::Suspense => "suspense",
            Self::Rubato => "rubato",
            Self::Release => "release",
        }
    }

    /// Russian label.
    pub const fn label_ru(self) -> &'static str {
        match self {
            Self::Hold => "держать темп",
            Self::Accelerando => "ускорение",
            Self::Ritardando => "замедление",
            Self::Tension => "нагнетание",
            Self::Suspense => "напряжение",
            Self::Rubato => "лавирование",
            Self::Release => "спад",
        }
    }

    /// English label.
    pub const fn label_en(self) -> &'static str {
        match self {
            Self::Hold => "hold",
            Self::Accelerando => "accelerando",
            Self::Ritardando => "ritardando",
            Self::Tension => "tension",
            Self::Suspense => "suspense",
            Self::Rubato => "rubato",
            Self::Release => "release",
        }
    }

    /// Parses a kind id.
    pub fn parse(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.id() == id)
    }
}

/// Interpolation curve between `from_bpm` and `to_bpm`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TempoCurve {
    /// Constant speed of change.
    Linear,
    /// Starts slowly, accelerates the change (good for build-ups).
    EaseIn,
    /// Starts fast, eases out (good for ritardando).
    EaseOut,
    /// Smooth both ends.
    EaseInOut,
}

impl TempoCurve {
    /// All curves.
    pub const ALL: [Self; 4] = [Self::Linear, Self::EaseIn, Self::EaseOut, Self::EaseInOut];

    /// Stable id.
    pub const fn id(self) -> &'static str {
        match self {
            Self::Linear => "linear",
            Self::EaseIn => "ease-in",
            Self::EaseOut => "ease-out",
            Self::EaseInOut => "ease-in-out",
        }
    }

    /// Parses a curve id.
    pub fn parse(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|curve| curve.id() == id)
    }

    /// Maps `t` in `0..=1` to the curve value in `0..=1`.
    pub fn apply(self, t: f32) -> f32 {
        let t = if t.is_nan() { 0.0 } else { t.clamp(0.0, 1.0) };
        match self {
            Self::Linear => t,
            Self::EaseIn => t * t,
            Self::EaseOut => 1.0 - (1.0 - t) * (1.0 - t),
            Self::EaseInOut => t * t * (3.0 - 2.0 * t),
        }
    }
}

/// One conductor move over a number of beats.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TempoMove {
    /// Semantic kind.
    pub kind: TempoMoveKind,
    /// Duration in quarter-note beats (`1..=256`).
    pub beats: u16,
    /// Tempo at the start of the move, BPM.
    pub from_bpm: f32,
    /// Tempo at the end of the move (for `Rubato`: the peak/trough at mid-move).
    pub to_bpm: f32,
    /// Dynamic level at the start (`0.0..=1.0`, maps to CC11).
    pub start_dynamic: f32,
    /// Dynamic level at the end (`0.0..=1.0`).
    pub end_dynamic: f32,
    /// Tempo interpolation curve (ignored for `Rubato`).
    pub curve: TempoCurve,
}

impl TempoMove {
    /// Validates BPM, dynamics, beats and curve.
    pub fn validate(&self) -> Result<()> {
        if self.beats == 0 || self.beats > MAX_MOVE_BEATS {
            return Err(AudioError::InvalidArgument(format!(
                "conductor move beats {} must be in 1..={MAX_MOVE_BEATS}",
                self.beats
            )));
        }
        for (name, bpm) in [("from_bpm", self.from_bpm), ("to_bpm", self.to_bpm)] {
            if !bpm.is_finite() || !(MIN_CONDUCTOR_BPM..=MAX_CONDUCTOR_BPM).contains(&bpm) {
                return Err(AudioError::InvalidArgument(format!(
                    "conductor {name} {bpm} must be in {MIN_CONDUCTOR_BPM}..={MAX_CONDUCTOR_BPM}"
                )));
            }
        }
        for (name, dyn_value) in [
            ("start_dynamic", self.start_dynamic),
            ("end_dynamic", self.end_dynamic),
        ] {
            if !dyn_value.is_finite() || !(0.0..=1.0).contains(&dyn_value) {
                return Err(AudioError::InvalidArgument(format!(
                    "conductor {name} {dyn_value} must be in 0.0..=1.0"
                )));
            }
        }
        Ok(())
    }

    /// Tempo at normalized position `t` (`0.0..=1.0`) inside the move.
    pub fn bpm_at(&self, t: f32) -> f32 {
        let t = t.clamp(0.0, 1.0);
        if self.kind == TempoMoveKind::Rubato {
            // Slow → fast → slow (or fast → slow → fast) wave.
            let wave = (std::f32::consts::PI * t).sin();
            return (self.from_bpm + (self.to_bpm - self.from_bpm) * wave)
                .clamp(MIN_CONDUCTOR_BPM, MAX_CONDUCTOR_BPM);
        }
        let curved = self.curve.apply(t);
        (self.from_bpm + (self.to_bpm - self.from_bpm) * curved)
            .clamp(MIN_CONDUCTOR_BPM, MAX_CONDUCTOR_BPM)
    }

    /// Dynamic level at normalized position `t` (`0.0..=1.0`).
    pub fn dynamic_at(&self, t: f32) -> f32 {
        let t = t.clamp(0.0, 1.0);
        self.start_dynamic + (self.end_dynamic - self.start_dynamic) * t
    }
}

/// Ordered sequence of moves covering a whole score.
#[derive(Clone, Debug, PartialEq)]
pub struct ConductorPlan {
    /// Moves in timeline order (1..=24).
    pub moves: Vec<TempoMove>,
}

impl ConductorPlan {
    /// Creates a validated plan (not yet tied to a bar count).
    pub fn new(moves: Vec<TempoMove>) -> Result<Self> {
        let plan = Self { moves };
        plan.validate_moves()?;
        Ok(plan)
    }

    /// Validates the move list itself (counts, tempo/dynamic bounds, beats).
    pub fn validate_moves(&self) -> Result<()> {
        if self.moves.is_empty() || self.moves.len() > MAX_CONDUCTOR_MOVES {
            return Err(AudioError::InvalidArgument(format!(
                "conductor plan needs 1..={MAX_CONDUCTOR_MOVES} moves, got {}",
                self.moves.len()
            )));
        }
        let mut total = 0_u32;
        for (index, tempo_move) in self.moves.iter().enumerate() {
            tempo_move.validate().map_err(|error| match error {
                AudioError::InvalidArgument(message) => {
                    AudioError::InvalidArgument(format!("conductor move {index}: {message}"))
                }
                other => other,
            })?;
            total += tempo_move.beats as u32;
        }
        if total > MAX_CONDUCTOR_BEATS as u32 {
            return Err(AudioError::InvalidArgument(format!(
                "conductor plan has {total} beats, limit is {MAX_CONDUCTOR_BEATS}"
            )));
        }
        Ok(())
    }

    /// Validates that the plan spans exactly `bars` 4/4 bars.
    pub fn validate(&self, bars: u16) -> Result<()> {
        let expected = bars as u32 * CONDUCTOR_BEATS_PER_BAR as u32;
        let actual = self.total_beats() as u32;
        if actual != expected {
            return Err(AudioError::InvalidArgument(format!(
                "conductor plan spans {actual} beats, score bars={bars} needs {expected}"
            )));
        }
        Ok(())
    }

    /// Total beats covered.
    pub fn total_beats(&self) -> u16 {
        self.moves.iter().map(|m| m.beats).sum()
    }

    fn locate(&self, beat: f32) -> (usize, f32) {
        let mut cursor = 0.0_f32;
        for (index, tempo_move) in self.moves.iter().enumerate() {
            let next = cursor + tempo_move.beats as f32;
            if beat < next || index + 1 == self.moves.len() {
                let t = ((beat - cursor) / tempo_move.beats as f32).clamp(0.0, 1.0);
                return (index, t);
            }
            cursor = next;
        }
        (self.moves.len().saturating_sub(1), 1.0)
    }

    /// Tempo at a fractional beat position (BPM).
    pub fn tempo_at_beat(&self, beat: f32) -> f32 {
        let (index, t) = self.locate(beat.max(0.0));
        self.moves[index].bpm_at(t)
    }

    /// Dynamic level `0..=1` at a fractional beat position.
    pub fn dynamic_at_beat(&self, beat: f32) -> f32 {
        let (index, t) = self.locate(beat.max(0.0));
        self.moves[index].dynamic_at(t)
    }

    /// Half-beat tempo grid: `(beat, bpm)` for every grid point.
    pub fn tempo_grid(&self) -> Vec<(f32, f32)> {
        let slots = self.total_beats() as usize * CONDUCTOR_TEMPO_GRID_PER_BEAT as usize;
        let mut grid = Vec::with_capacity(slots + 1);
        for i in 0..=slots {
            let beat = i as f32 / CONDUCTOR_TEMPO_GRID_PER_BEAT as f32;
            // The final point uses the last move's end tempo.
            let bpm = if i == slots {
                let last = self.moves[self.moves.len() - 1];
                last.bpm_at(1.0)
            } else {
                self.tempo_at_beat(beat)
            };
            grid.push((beat, bpm));
        }
        grid
    }

    /// MIDI tempo events `(tick, microseconds_per_quarter)` on the half-beat grid.
    pub fn tempo_events(&self, ppqn: u16) -> Vec<(u64, u32)> {
        let slots = self.total_beats() as u64 * CONDUCTOR_TEMPO_GRID_PER_BEAT as u64;
        let mut events = Vec::with_capacity(slots as usize);
        for i in 0..slots {
            let beat = i as f32 / CONDUCTOR_TEMPO_GRID_PER_BEAT as f32;
            let bpm = self.tempo_at_beat(beat);
            let tick = (i * ppqn as u64) / CONDUCTOR_TEMPO_GRID_PER_BEAT as u64;
            let micros = (60_000_000.0 / bpm as f64).round().clamp(1.0, 0x00FF_FFFF as f64) as u32;
            events.push((tick, micros));
        }
        events
    }

    /// CC11 expression events `(tick, value)` on every beat (including beat 0).
    pub fn expression_events(&self, ppqn: u16) -> Vec<(u64, u8)> {
        let beats = self.total_beats() as u64;
        let mut events = Vec::with_capacity(beats as usize + 1);
        for beat in 0..=beats {
            let tick = beat * ppqn as u64;
            let dynamic = if beat == beats {
                let last = self.moves[self.moves.len() - 1];
                last.dynamic_at(1.0)
            } else {
                self.dynamic_at_beat(beat as f32)
            };
            let value = (dynamic * 127.0).round().clamp(1.0, 127.0) as u8;
            events.push((tick, value));
        }
        events
    }

    /// Exact duration in seconds of the quantized tempo map used by the renderer.
    pub fn duration_seconds(&self) -> f64 {
        let slots = self.total_beats() as u64 * CONDUCTOR_TEMPO_GRID_PER_BEAT as u64;
        let slot_beats = 1.0 / CONDUCTOR_TEMPO_GRID_PER_BEAT as f64;
        let mut seconds = 0.0_f64;
        for i in 0..slots {
            let beat = i as f32 / CONDUCTOR_TEMPO_GRID_PER_BEAT as f32;
            let bpm = self.tempo_at_beat(beat) as f64;
            let micros = (60_000_000.0 / bpm).round().clamp(1.0, 0x00FF_FFFF as f64);
            seconds += slot_beats * micros / 1_000_000.0;
        }
        seconds
    }

    /// Minimum and maximum tempo across the half-beat grid.
    pub fn tempo_range(&self) -> (f32, f32) {
        let mut min = f32::INFINITY;
        let mut max = f32::NEG_INFINITY;
        for (_, bpm) in self.tempo_grid() {
            min = min.min(bpm);
            max = max.max(bpm);
        }
        (min, max)
    }

    /// Builds one of the ready-made conductor presets for `bars` 4/4 bars at
    /// the score's base tempo.
    pub fn from_preset(preset: ConductorPreset, base_bpm: u16, bars: u16) -> Result<Self> {
        if !(1..=32).contains(&bars) {
            return Err(AudioError::InvalidArgument(format!(
                "conductor preset bars {bars} must be in 1..=32"
            )));
        }
        if !(MIN_CONDUCTOR_BPM as u16..=MAX_CONDUCTOR_BPM as u16).contains(&base_bpm) {
            return Err(AudioError::InvalidArgument(format!(
                "conductor base_bpm {base_bpm} must be in {}..={}",
                MIN_CONDUCTOR_BPM as u16, MAX_CONDUCTOR_BPM as u16
            )));
        }
        let base = base_bpm as f32;
        // (kind, share, from_mul, to_mul, start_dyn, end_dyn, curve)
        let segments: &[(TempoMoveKind, f32, f32, f32, f32, f32, TempoCurve)] = match preset {
            ConductorPreset::Hold => &[(TempoMoveKind::Hold, 1.0, 1.0, 1.0, 0.78, 0.78, TempoCurve::Linear)],
            ConductorPreset::Build => &[
                (TempoMoveKind::Hold, 1.0, 0.86, 0.86, 0.45, 0.55, TempoCurve::Linear),
                (TempoMoveKind::Tension, 2.0, 0.86, 1.25, 0.55, 1.0, TempoCurve::EaseIn),
            ],
            ConductorPreset::Slowdown => &[
                (TempoMoveKind::Hold, 1.0, 1.0, 1.0, 0.85, 0.80, TempoCurve::Linear),
                (TempoMoveKind::Ritardando, 2.0, 1.0, 0.66, 0.80, 0.40, TempoCurve::EaseOut),
            ],
            ConductorPreset::Suspense => &[
                (TempoMoveKind::Suspense, 1.0, 0.86, 0.68, 0.50, 0.30, TempoCurve::EaseOut),
                (TempoMoveKind::Hold, 1.0, 0.68, 0.70, 0.30, 0.44, TempoCurve::Linear),
            ],
            ConductorPreset::Maneuver => &[
                (TempoMoveKind::Hold, 1.0, 1.05, 1.05, 0.80, 0.80, TempoCurve::Linear),
                (TempoMoveKind::Ritardando, 1.0, 1.05, 0.72, 0.80, 0.45, TempoCurve::EaseOut),
                (TempoMoveKind::Rubato, 1.0, 0.74, 1.10, 0.45, 0.75, TempoCurve::EaseInOut),
                (TempoMoveKind::Accelerando, 1.0, 0.90, 1.18, 0.70, 1.0, TempoCurve::EaseIn),
            ],
            ConductorPreset::MasterArc => &[
                (TempoMoveKind::Hold, 1.0, 0.75, 0.75, 0.45, 0.52, TempoCurve::Linear),
                (TempoMoveKind::Tension, 1.0, 0.86, 1.10, 0.52, 1.0, TempoCurve::EaseIn),
                (TempoMoveKind::Hold, 1.0, 1.10, 1.10, 0.95, 1.0, TempoCurve::Linear),
                (TempoMoveKind::Ritardando, 1.0, 1.10, 0.75, 0.90, 0.45, TempoCurve::EaseOut),
            ],
        };
        let total_beats = bars * CONDUCTOR_BEATS_PER_BAR;
        let allocated = allocate_beats(total_beats, segments.iter().map(|s| s.1).collect::<Vec<_>>().as_slice())?;
        let mut moves = Vec::new();
        for ((kind, _, from_mul, to_mul, d0, d1, curve), beats) in segments.iter().zip(allocated) {
            let from_bpm = (base * from_mul).clamp(MIN_CONDUCTOR_BPM, MAX_CONDUCTOR_BPM);
            let to_bpm = (base * to_mul).clamp(MIN_CONDUCTOR_BPM, MAX_CONDUCTOR_BPM);
            moves.push(TempoMove {
                kind: *kind,
                beats,
                from_bpm,
                to_bpm,
                start_dynamic: *d0,
                end_dynamic: *d1,
                curve: *curve,
            });
        }
        let plan = Self::new(moves)?;
        plan.validate(bars)?;
        Ok(plan)
    }
}

/// Distributes `total` beats across segments proportionally to `shares`.
/// If `total` is smaller than the number of segments, the first `total`
/// segments get one beat each (the rest are dropped).
fn allocate_beats(total: u16, shares: &[f32]) -> Result<Vec<u16>> {
    if shares.is_empty() {
        return Err(AudioError::InvalidArgument("conductor preset has no segments".into()));
    }
    let total = total as usize;
    let active = shares.len().min(total.max(1));
    let active_shares = &shares[..active];
    let sum: f32 = active_shares.iter().sum();
    let mut beats: Vec<usize> = active_shares
        .iter()
        .map(|&share| ((total as f32) * share / sum).round().max(1.0) as usize)
        .collect();
    let mut current: usize = beats.iter().sum();
    // Adjust by largest fractional remainder.
    while current > total {
        let index = beats
            .iter()
            .enumerate()
            .filter(|(_, &b)| b > 1)
            .max_by(|(i, _), (j, _)| {
                active_shares[*i]
                    .partial_cmp(&active_shares[*j])
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
            .map(|(i, _)| i)
            .unwrap_or(0);
        if beats[index] > 1 {
            beats[index] -= 1;
            current -= 1;
        } else {
            break;
        }
    }
    while current < total {
        let index = active_shares
            .iter()
            .enumerate()
            .max_by(|(i, &a), (j, &b)| {
                let ra = a * total as f32 / sum - beats[*i] as f32;
                let rb = b * total as f32 / sum - beats[*j] as f32;
                ra.partial_cmp(&rb).unwrap_or(std::cmp::Ordering::Equal)
            })
            .map(|(i, _)| i)
            .unwrap_or(0);
        beats[index] += 1;
        current += 1;
    }
    Ok(beats.into_iter().map(|b| b as u16).collect())
}

/// Ready-made conductor presets ("маневры").
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ConductorPreset {
    /// Keep the base tempo steady.
    Hold,
    /// Build-up: slow start, accelerando + crescendo.
    Build,
    /// Slow down with a diminuendo.
    Slowdown,
    /// Hold in suspense: ritardando into a quiet, tense pulse.
    Suspense,
    /// Manoeuvre: fast → slow → rubato wave → fast.
    Maneuver,
    /// Four-phase arc for loops: slow suspense → build → fast hold → release.
    MasterArc,
}

impl ConductorPreset {
    /// All presets in display order.
    pub const ALL: [Self; 6] = [
        Self::Hold,
        Self::Build,
        Self::Slowdown,
        Self::Suspense,
        Self::Maneuver,
        Self::MasterArc,
    ];

    /// Stable id.
    pub const fn id(self) -> &'static str {
        match self {
            Self::Hold => "hold",
            Self::Build => "build",
            Self::Slowdown => "slowdown",
            Self::Suspense => "suspense",
            Self::Maneuver => "maneuver",
            Self::MasterArc => "master-arc",
        }
    }

    /// Russian label.
    pub const fn label_ru(self) -> &'static str {
        match self {
            Self::Hold => "Держать темп",
            Self::Build => "Нагнетать",
            Self::Slowdown => "Сбавлять темп",
            Self::Suspense => "Держать в напряжении",
            Self::Maneuver => "Лавировать",
            Self::MasterArc => "Мастер-дуга (напряжение → разгон → кульминация → спад)",
        }
    }

    /// English label.
    pub const fn label_en(self) -> &'static str {
        match self {
            Self::Hold => "Hold tempo",
            Self::Build => "Build up",
            Self::Slowdown => "Slow down",
            Self::Suspense => "Hold in suspense",
            Self::Maneuver => "Manoeuvre",
            Self::MasterArc => "Master arc (suspense → build → climax → release)",
        }
    }

    /// Parses a preset id.
    pub fn parse(id: &str) -> Option<Self> {
        match id {
            "hold" => Some(Self::Hold),
            "build" => Some(Self::Build),
            "slowdown" => Some(Self::Slowdown),
            "suspense" => Some(Self::Suspense),
            "maneuver" | "manoeuvre" => Some(Self::Maneuver),
            "master-arc" | "arc" => Some(Self::MasterArc),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::midi::TempoMap;

    #[test]
    fn kinds_curves_and_presets_parse_and_label() {
        for kind in TempoMoveKind::ALL {
            assert_eq!(TempoMoveKind::parse(kind.id()), Some(kind));
            assert!(!kind.label_ru().is_empty() && !kind.label_en().is_empty());
        }
        for curve in TempoCurve::ALL {
            assert_eq!(TempoCurve::parse(curve.id()), Some(curve));
            assert_eq!(curve.apply(0.0), 0.0);
            assert!((curve.apply(1.0) - 1.0).abs() < 1e-6);
            assert!(!curve.apply(f32::NAN).is_nan());
        }
        assert_eq!(TempoCurve::EaseIn.apply(0.5), 0.25);
        assert!((TempoCurve::EaseOut.apply(0.5) - 0.75).abs() < 1e-6);
        for preset in ConductorPreset::ALL {
            assert_eq!(ConductorPreset::parse(preset.id()), Some(preset));
            assert!(!preset.label_ru().is_empty() && !preset.label_en().is_empty());
        }
        assert_eq!(ConductorPreset::parse("manoeuvre"), Some(ConductorPreset::Maneuver));
        assert!(ConductorPreset::parse("nope").is_none());
    }

    #[test]
    fn validation_rejects_bad_moves_and_wrong_bar_count() {
        let ok = TempoMove {
            kind: TempoMoveKind::Hold,
            beats: 4,
            from_bpm: 120.0,
            to_bpm: 120.0,
            start_dynamic: 0.7,
            end_dynamic: 0.7,
            curve: TempoCurve::Linear,
        };
        ok.validate().unwrap();
        let plan = ConductorPlan::new(vec![ok]).unwrap();
        plan.validate(1).unwrap();
        assert!(plan.validate(2).is_err());

        for mut bad in [ok] {
            bad.beats = 0;
            assert!(bad.validate().is_err());
            let mut bad = ok;
            bad.from_bpm = 20.0;
            assert!(bad.validate().is_err());
            let mut bad = ok;
            bad.to_bpm = f32::NAN;
            assert!(bad.validate().is_err());
            let mut bad = ok;
            bad.start_dynamic = 1.2;
            assert!(bad.validate().is_err());
            let mut bad = ok;
            bad.end_dynamic = -0.1;
            assert!(bad.validate().is_err());
        }
        assert!(ConductorPlan::new(Vec::new()).is_err());
        // Total beats over the limit.
        let big = TempoMove {
            beats: MAX_MOVE_BEATS,
            ..ok
        };
        assert!(ConductorPlan::new(vec![big; 3]).is_err());
        assert!(ConductorPlan::from_preset(ConductorPreset::Hold, 120, 0).is_err());
        assert!(ConductorPlan::from_preset(ConductorPreset::Hold, 10, 4).is_err());
    }

    #[test]
    fn hold_keeps_tempo_and_build_accelerates_with_crescendo() {
        let hold = ConductorPlan::from_preset(ConductorPreset::Hold, 120, 4).unwrap();
        hold.validate(4).unwrap();
        assert_eq!(hold.total_beats(), 16);
        assert_eq!(hold.moves.len(), 1);
        let (min, max) = hold.tempo_range();
        assert!((min - 120.0).abs() < 0.01 && (max - 120.0).abs() < 0.01);
        assert!((hold.duration_seconds() - 8.0).abs() < 0.01, "{}", hold.duration_seconds());
        let events = hold.tempo_events(480);
        assert_eq!(events.len(), 32);
        assert!(events.iter().all(|&(_, us)| us == 500_000));
        let map = TempoMap::new(480, &events).unwrap();
        assert!((map.duration_seconds(16 * 480) - hold.duration_seconds()).abs() < 0.01);

        let build = ConductorPlan::from_preset(ConductorPreset::Build, 120, 4).unwrap();
        build.validate(4).unwrap();
        assert_eq!(build.total_beats(), 16);
        let start = build.tempo_at_beat(0.0);
        let end = build.tempo_at_beat(15.99);
        assert!((start - 120.0 * 0.86).abs() < 0.1, "start {start}");
        assert!(end > 140.0, "build must accelerate: end {end}");
        assert!(build.dynamic_at_beat(15.9) > build.dynamic_at_beat(0.0) + 0.3);
        let (min, max) = build.tempo_range();
        assert!(min < 110.0 && max > 140.0, "range {min}..{max}");
        // Slower start + fast end => longer than steady base tempo.
        assert!(build.duration_seconds() > 8.0, "{}", build.duration_seconds());
    }

    #[test]
    fn presets_cover_all_maneuvers_and_durations_match_tempo_map() {
        for preset in ConductorPreset::ALL {
            for bars in [1_u16, 2, 8, 16] {
                let plan = ConductorPlan::from_preset(preset, 120, bars).unwrap();
                plan.validate(bars).unwrap();
                let events = plan.tempo_events(480);
                assert!(!events.is_empty());
                // Ticks strictly increasing, tempo within range.
                for pair in events.windows(2) {
                    assert!(pair[1].0 > pair[0].0);
                }
                let map = TempoMap::new(480, &events).unwrap();
                let from_map = map.duration_seconds(bars as u64 * 4 * 480);
                let from_plan = plan.duration_seconds();
                assert!(
                    (from_map - from_plan).abs() < 0.02,
                    "{} bars={bars}: map {from_map} vs plan {from_plan}",
                    preset.id()
                );
                let expr = plan.expression_events(480);
                assert_eq!(expr.len(), bars as usize * 4 + 1);
                assert!(expr.iter().all(|&(_, v)| (1..=127).contains(&v)));
            }
        }
        // Slowdown really slows down and fades.
        let slow = ConductorPlan::from_preset(ConductorPreset::Slowdown, 120, 8).unwrap();
        assert!(slow.tempo_at_beat(31.9) < 90.0);
        assert!(slow.dynamic_at_beat(31.9) < slow.dynamic_at_beat(0.0));
        // Suspense is slow and quiet, then slightly lifts.
        let susp = ConductorPlan::from_preset(ConductorPreset::Suspense, 120, 8).unwrap();
        let (smin, smax) = susp.tempo_range();
        assert!(smin < 85.0 && smax <= 120.0, "suspense {smin}..{smax}");
        assert!(susp.dynamic_at_beat(15.0) < 0.35);
        // Maneuver visits both a fast and a slow tempo (fast→slow→fast).
        let man = ConductorPlan::from_preset(ConductorPreset::Maneuver, 120, 8).unwrap();
        let (mmin, mmax) = man.tempo_range();
        assert!(mmin < 95.0 && mmax > 130.0, "maneuver {mmin}..{mmax}");
        // Rubato move rises and returns.
        let rubato = ConductorPlan::new(vec![TempoMove {
            kind: TempoMoveKind::Rubato,
            beats: 4,
            from_bpm: 90.0,
            to_bpm: 130.0,
            start_dynamic: 0.5,
            end_dynamic: 0.5,
            curve: TempoCurve::Linear,
        }])
        .unwrap();
        assert!((rubato.tempo_at_beat(0.0) - 90.0).abs() < 0.01);
        assert!((rubato.tempo_at_beat(2.0) - 130.0).abs() < 0.01);
        assert!((rubato.tempo_at_beat(3.999) - 90.0).abs() < 0.05);
        // Master arc: slow intro, fast middle, slow return.
        let arc = ConductorPlan::from_preset(ConductorPreset::MasterArc, 120, 8).unwrap();
        assert!(arc.tempo_at_beat(0.0) < 95.0);
        assert!(arc.tempo_at_beat(20.0) > 125.0);
        assert!(arc.tempo_at_beat(31.0) < 100.0);
    }

    #[test]
    fn allocate_beats_handles_small_and_odd_totals() {
        assert_eq!(allocate_beats(32, &[1.0, 1.0, 1.0, 1.0]).unwrap(), vec![8, 8, 8, 8]);
        assert_eq!(allocate_beats(4, &[1.0, 2.0]).unwrap(), vec![1, 3]);
        assert_eq!(allocate_beats(1, &[1.0, 1.0]).unwrap(), vec![1]);
        let sum: u16 = allocate_beats(17, &[1.0, 2.0, 3.0]).unwrap().iter().sum();
        assert_eq!(sum, 17);
        assert!(allocate_beats(4, &[]).is_err());
    }
}
