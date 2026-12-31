//! Tempo-locked layer generation and beat-grid utilities (0.2.13-beta.3).
//!
//! This module sits on top of [`crate::tempo::TempoReading`] and
//! [`crate::song`]: it maps an external reading to a [`SongBrief`], describes
//! the sync/quantize contract, builds a 4-bar (16-beat) beat-indexed layer
//! plan in the detected key, and renders it on an exact fractional-BPM grid
//! ([`TempoGrid`]) — no integer BPM drift.
//!
//! Rendering is self-contained and deterministic (synthesized drums, bass,
//! pad, arp, optional lead/riser), folds the release/reverb tail onto the loop
//! start and applies [`Limiter::safe_master`]. The Electronic/Orchestra path is
//! untouched.

use crate::buffer::AudioBuffer;
use crate::error::{AudioError, Result};
use crate::learn::{StyleCard, StyleMode};
use crate::limiter::Limiter;
use crate::song::{suggest_style_for_card, SongBrief, SongMode, SongStyleId};
use crate::tempo::TempoReading;

/// Layer selection mask (u8 bits).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LayerMask(pub u8);

impl LayerMask {
    pub const DRUMS: u8 = 1;
    pub const BASS: u8 = 2;
    pub const HARMONY: u8 = 4;
    pub const ARP: u8 = 8;
    pub const LEAD: u8 = 16;
    pub const FX: u8 = 32;

    /// P0 accompaniment: drums + bass + harmony + arp.
    pub const fn accompaniment() -> Self {
        Self(Self::DRUMS | Self::BASS | Self::HARMONY | Self::ARP)
    }

    /// All six layer roles.
    pub const fn all() -> Self {
        Self(Self::DRUMS | Self::BASS | Self::HARMONY | Self::ARP | Self::LEAD | Self::FX)
    }

    pub fn contains(self, role: LayerRole) -> bool {
        self.0 & (1 << role.index()) != 0
    }

    pub fn with(self, role: LayerRole) -> Self {
        Self(self.0 | (1 << role.index()))
    }

    pub fn without(self, role: LayerRole) -> Self {
        Self(self.0 & !(1 << role.index()))
    }
}

/// Musical role of one generated layer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LayerRole {
    Drums,
    Bass,
    Harmony,
    Arp,
    Lead,
    Fx,
}

impl LayerRole {
    pub const ALL: [Self; 6] = [Self::Drums, Self::Bass, Self::Harmony, Self::Arp, Self::Lead, Self::Fx];

    pub const fn id(self) -> &'static str {
        match self {
            Self::Drums => "drums",
            Self::Bass => "bass",
            Self::Harmony => "harmony",
            Self::Arp => "arp",
            Self::Lead => "lead",
            Self::Fx => "fx",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "drums" | "drum" => Some(Self::Drums),
            "bass" => Some(Self::Bass),
            "harmony" | "pad" | "chords" => Some(Self::Harmony),
            "arp" | "arpeggio" => Some(Self::Arp),
            "lead" | "melody" => Some(Self::Lead),
            "fx" | "riser" => Some(Self::Fx),
            _ => None,
        }
    }

    const fn index(self) -> u8 {
        match self {
            Self::Drums => 0,
            Self::Bass => 1,
            Self::Harmony => 2,
            Self::Arp => 3,
            Self::Lead => 4,
            Self::Fx => 5,
        }
    }
}

/// How the generated layer follows the external tempo.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TempoLockMode {
    /// Measure once, generate one loop, do not re-render on tempo changes.
    LockOnce,
    /// Follow stable tempo changes (re-render on a bar boundary).
    Follow,
    /// Ignore external tempo (use the explicit tempo).
    NoLock,
}

impl TempoLockMode {
    pub const fn id(self) -> &'static str {
        match self {
            Self::LockOnce => "lock-once",
            Self::Follow => "follow",
            Self::NoLock => "no-lock",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "lock-once" | "once" | "lockonce" => Some(Self::LockOnce),
            "follow" => Some(Self::Follow),
            "no-lock" | "nolock" | "off" => Some(Self::NoLock),
            _ => None,
        }
    }
}

/// Resolution of the octave ambiguity (half/double BPM).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OctaveLock {
    Auto,
    Half,
    Double,
    Exact,
}

impl OctaveLock {
    pub const fn id(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Half => "half",
            Self::Double => "double",
            Self::Exact => "exact",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "auto" => Some(Self::Auto),
            "half" => Some(Self::Half),
            "double" => Some(Self::Double),
            "exact" => Some(Self::Exact),
            _ => None,
        }
    }
}

/// Phase alignment of the generated loop to the source beat grid.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PhaseAlign {
    Downbeat,
    Beat,
    None,
}

impl PhaseAlign {
    pub const fn id(self) -> &'static str {
        match self {
            Self::Downbeat => "downbeat",
            Self::Beat => "beat",
            Self::None => "none",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "downbeat" | "bar" => Some(Self::Downbeat),
            "beat" => Some(Self::Beat),
            "none" | "off" => Some(Self::None),
            _ => None,
        }
    }
}

/// Quantization of layer/transition changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Quantize {
    Off,
    Beat,
    Bar,
    TwoBars,
}

impl Quantize {
    pub const fn id(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Beat => "beat",
            Self::Bar => "bar",
            Self::TwoBars => "two-bars",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "off" | "none" => Some(Self::Off),
            "beat" => Some(Self::Beat),
            "bar" => Some(Self::Bar),
            "two-bars" | "2bars" | "two_bars" => Some(Self::TwoBars),
            _ => None,
        }
    }

    /// Beats until the next quantization boundary, from `(beat_phase,
    /// bar_phase)` in `0..1` for a 4/4 bar. `Off` returns 0.
    pub fn beats_until_next(self, beat_phase: f32, bar_phase: f32, beats_per_bar: u8) -> f32 {
        let bpb = beats_per_bar.max(1) as f32;
        let bp = beat_phase.rem_euclid(1.0);
        let bar_pos = bar_phase.rem_euclid(1.0) * bpb; // beats since downbeat
        match self {
            Self::Off => 0.0,
            Self::Beat => (1.0 - bp).rem_euclid(1.0),
            Self::Bar => (bpb - bar_pos).rem_euclid(bpb),
            Self::TwoBars => {
                // Treat the current bar as the first bar of a two-bar block:
                // wait out the rest of this bar plus the whole next bar.
                let two = bpb * 2.0;
                (two - bar_pos).rem_euclid(two)
            }
        }
    }
}

/// Kind of beat-synced transition.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TransitionKind {
    BuildUp,
    Riser,
    Fill,
    Drop,
    Crossfade,
}

impl TransitionKind {
    pub const fn id(self) -> &'static str {
        match self {
            Self::BuildUp => "build-up",
            Self::Riser => "riser",
            Self::Fill => "fill",
            Self::Drop => "drop",
            Self::Crossfade => "crossfade",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "build-up" | "build_up" | "buildup" => Some(Self::BuildUp),
            "riser" => Some(Self::Riser),
            "fill" => Some(Self::Fill),
            "drop" | "impact" => Some(Self::Drop),
            "crossfade" => Some(Self::Crossfade),
            _ => None,
        }
    }
}

/// A transition scheduled in musical time.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TransitionSpec {
    pub kind: TransitionKind,
    /// Duration in beats (1..=32).
    pub beats: u8,
    pub quantize: Quantize,
    /// Optional target layer role.
    pub target: Option<LayerRole>,
    /// FX gain (default 0.5 = -6 dB).
    pub gain: f32,
}

impl TransitionSpec {
    pub fn new(kind: TransitionKind) -> Self {
        Self { kind, beats: 4, quantize: Quantize::Bar, target: None, gain: 0.5 }
    }
}

/// Result of scheduling a transition against a reading.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScheduledTransition {
    pub kind: TransitionKind,
    pub beats: u8,
    /// Wait in beats until the transition should start (from the reading stamp).
    pub wait_beats: f32,
    /// Wait in milliseconds until the transition should start.
    pub wait_ms: f32,
}

/// Tempo/phase sync contract for a tempo-locked layer.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SyncSpec {
    pub lock: TempoLockMode,
    /// Exact fractional BPM (40..=240).
    pub tempo: f32,
    pub tonic: u8,
    pub mode: SongMode,
    pub beats_per_bar: u8,
    pub anchor_source_time_s: f64,
    pub align: PhaseAlign,
    pub quantize: Quantize,
    pub octave: OctaveLock,
    pub max_bpm_error_pct: f32,
    /// Crossfade length on layer swap, 20..=500 ms.
    pub crossfade_ms: u16,
}

impl SyncSpec {
    /// Builds a sync spec from a reading and user preferences.
    pub fn from_reading(reading: &TempoReading, lock: TempoLockMode, octave: OctaveLock, align: PhaseAlign, quantize: Quantize) -> Self {
        let tempo = resolve_octave_bpm(reading.bpm, &reading.candidates, octave);
        let mode = reading.key.mode_hint.unwrap_or(match reading.key.mode {
            StyleMode::Major => SongMode::Ionian,
            StyleMode::Minor => SongMode::Aeolian,
        });
        Self {
            lock,
            tempo,
            tonic: reading.key.tonic % 12,
            mode,
            beats_per_bar: 4,
            anchor_source_time_s: reading.stamp_frames as f64 / reading.sample_rate as f64,
            align,
            quantize,
            octave,
            max_bpm_error_pct: 2.0,
            crossfade_ms: 120,
        }
    }

    /// True when a new reading deviates more than `max_bpm_error_pct` and the
    /// system is allowed to follow it.
    pub fn should_retune(&self, reading: &TempoReading) -> bool {
        if self.lock != TempoLockMode::Follow {
            return false;
        }
        if reading.lock != crate::tempo::TempoLock::Locked {
            return false;
        }
        let next = resolve_octave_bpm(reading.bpm, &reading.candidates, self.octave);
        ((next - self.tempo).abs() / self.tempo.max(1.0) * 100.0) > self.max_bpm_error_pct
    }
}

/// Resolves the half/double ambiguity for a reading.
pub fn resolve_octave_bpm(bpm: f32, candidates: &[crate::tempo::TempoCandidate; 3], lock: OctaveLock) -> f32 {
    let clamp = |v: f32| v.clamp(40.0, 240.0);
    match lock {
        OctaveLock::Exact => clamp(bpm),
        OctaveLock::Half => clamp(bpm * 0.5),
        OctaveLock::Double => clamp(bpm * 2.0),
        OctaveLock::Auto => {
            let double_candidate = candidates.iter().any(|c| (c.bpm - bpm * 2.0).abs() <= 3.0);
            if bpm < 70.0 || (bpm < 90.0 && double_candidate) {
                clamp(bpm * 2.0)
            } else {
                clamp(bpm)
            }
        }
    }
}

/// What to render: a full loop, selected layers or a transition stem.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Arrangement {
    FullSong,
    Layers(LayerMask),
    Transition(TransitionSpec),
}

/// Beat-indexed layer plan, independent of any integer-BPM score type.
#[derive(Clone, Debug, PartialEq)]
pub struct SyncedLayerPlan {
    pub style: SongStyleId,
    pub seed: u64,
    pub tonic: u8,
    pub mode: SongMode,
    pub beats: u32,
    pub beats_per_bar: u8,
    /// BPM rounded for display/legacy fields (exact value lives in TempoGrid).
    pub bpm_display: u16,
    pub layers: Vec<LayerPlan>,
}

impl SyncedLayerPlan {
    pub fn note_count(&self) -> usize {
        self.layers.iter().map(|l| l.notes.len()).sum()
    }

    pub fn layer_notes(&self, role: LayerRole) -> usize {
        self.layers.iter().filter(|l| l.role == role).map(|l| l.notes.len()).sum()
    }

    pub fn summary_json(&self, grid: &TempoGrid, loop_frames: usize) -> String {
        let layers = self.layers.iter().map(|l| format!("{{\"role\":\"{}\",\"notes\":{}}}", l.role.id(), l.notes.len())).collect::<Vec<_>>().join(",");
        format!(
            "{{\"schema\":\"dsm.music.layerplan.v1\",\"style\":\"{}\",\"seed\":{},\"tonic\":{},\"mode\":\"{}\",\"beats\":{},\"beats_per_bar\":{},\"bpm\":{:.3},\"bpm_display\":{},\"sample_rate\":{},\"loop_frames\":{},\"loop_seconds\":{:.4},\"layers\":[{}],\"notes\":{}}}",
            self.style.key(),
            self.seed,
            self.tonic,
            self.mode.id(),
            self.beats,
            self.beats_per_bar,
            grid.tempo_bpm,
            self.bpm_display,
            grid.sample_rate,
            loop_frames,
            grid.loop_seconds(self.beats as f64),
            layers,
            self.note_count()
        )
    }
}

/// One note in the beat-indexed plan.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LayerNote {
    pub beat: f64,
    pub dur_beats: f64,
    /// MIDI note, or a drum/FX code for [`LayerRole::Drums`]/[`LayerRole::Fx`].
    pub midi: u8,
    pub velocity: f32,
    pub pan: f32,
}

/// One layer in the beat-indexed plan.
#[derive(Clone, Debug, PartialEq)]
pub struct LayerPlan {
    pub role: LayerRole,
    pub notes: Vec<LayerNote>,
}

/// Complete request for a tempo-locked layer.
#[derive(Clone, Debug, PartialEq)]
pub struct SongRequest {
    pub style: Option<SongStyleId>,
    pub seed: u64,
    pub brief: SongBrief,
    pub sync: SyncSpec,
    pub arrangement: Arrangement,
    pub card: Option<StyleCard>,
    pub transition: Option<TransitionSpec>,
    pub bars: u16,
}

/// Exact beat↔frame mapping for fractional BPM.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TempoGrid {
    pub tempo_bpm: f64,
    pub sample_rate: u32,
    pub anchor_frame: i64,
}

impl TempoGrid {
    pub fn new(tempo_bpm: f64, sample_rate: u32, anchor_frame: i64) -> Result<Self> {
        if !tempo_bpm.is_finite() || !(40.0..=240.0).contains(&tempo_bpm) {
            return Err(AudioError::InvalidArgument(format!("tempo {tempo_bpm} BPM must be in 40..=240")));
        }
        if !(8_000..=192_000).contains(&sample_rate) {
            return Err(AudioError::InvalidArgument(format!("sample rate {sample_rate} must be in 8000..=192000")));
        }
        if anchor_frame.abs() > 1_000_000_000 {
            return Err(AudioError::InvalidArgument("anchor_frame is out of range".into()));
        }
        Ok(Self { tempo_bpm, sample_rate, anchor_frame })
    }

    /// Frames per beat (fractional).
    pub fn frames_per_beat(&self) -> f64 {
        60.0 / self.tempo_bpm * self.sample_rate as f64
    }

    /// Fractional frame position of a beat (may be non-integer).
    pub fn beat_to_frame(&self, beat: f64) -> f64 {
        self.anchor_frame as f64 + beat * self.frames_per_beat()
    }

    /// Rounded non-negative frame of a beat.
    pub fn frame_of_beat(&self, beat: f64) -> Result<usize> {
        let f = self.beat_to_frame(beat);
        if !f.is_finite() || f < 0.0 || f > 9.0e15 {
            return Err(AudioError::InvalidArgument(format!("beat {beat} maps outside the valid frame range")));
        }
        Ok(f.round() as usize)
    }

    /// Exact loop length in frames for `beats` beats (rounded once).
    pub fn loop_frames(&self, beats: f64) -> Result<usize> {
        if !beats.is_finite() || beats <= 0.0 || beats > 4096.0 {
            return Err(AudioError::InvalidArgument("loop beats must be finite and in (0, 4096]".into()));
        }
        Ok((beats * self.frames_per_beat()).round() as usize)
    }

    pub fn loop_seconds(&self, beats: f64) -> f64 {
        beats * 60.0 / self.tempo_bpm
    }

    /// Beat position (fractional) at a frame.
    pub fn beat_at_frame(&self, frame: i64) -> f64 {
        (frame - self.anchor_frame) as f64 / self.frames_per_beat()
    }
}

/// Schedules a transition against the reading with the spec's quantization.
pub fn schedule_transition(reading: &TempoReading, spec: &TransitionSpec) -> ScheduledTransition {
    let wait_beats = spec.quantize.beats_until_next(reading.beat_phase, reading.bar_phase, 4);
    ScheduledTransition {
        kind: spec.kind,
        beats: spec.beats.clamp(1, 32),
        wait_beats,
        wait_ms: wait_beats * reading.beat_period_ms,
    }
}

/// Wait (in beats) until the next bar boundary given `bar_phase`.
pub fn beat_synced_transition(bar_phase: f32, kind: TransitionKind, beats_per_bar: u8) -> f32 {
    let bpb = beats_per_bar.max(1) as f32;
    let _ = kind;
    ((1.0 - bar_phase.rem_euclid(1.0)).rem_euclid(1.0)) * bpb
}

#[derive(Clone, Copy)]
struct Rng(u64);
impl Rng {
    fn new(seed: u64) -> Self {
        Self(seed ^ 0x9E37_79B9_7F4A_7C15)
    }
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        self.0 ^ (self.0 >> 29)
    }
    fn unit(&mut self) -> f32 {
        (self.next() >> 40) as f32 / (1u64 << 24) as f32
    }
}

const DRUM_KICK: u8 = 36;
const DRUM_SNARE: u8 = 38;
const DRUM_HAT: u8 = 42;
const DRUM_OPEN_HAT: u8 = 46;
const DRUM_TOM: u8 = 45;
const DRUM_CRASH: u8 = 49;
const FX_RISER: u8 = 120;
const FX_IMPACT: u8 = 121;

fn scale_pc(tonic: u8, mode: SongMode, degree: usize) -> u8 {
    let iv = mode.intervals();
    let d = degree % 7;
    let oct = (degree / 7) as u8 * 12;
    (tonic % 12 + iv[d] + oct) % 12
}

fn chord_pcs(tonic: u8, mode: SongMode, degree: usize) -> [u8; 3] {
    [scale_pc(tonic, mode, degree), scale_pc(tonic, mode, degree + 2), scale_pc(tonic, mode, degree + 4)]
}

/// Lowest MIDI note >= `low` with pitch class `pc`.
fn midi_in_range(pc: u8, low: u8) -> u8 {
    let base = low % 12;
    low + ((pc % 12 + 12 - base) % 12)
}

fn progression(style: SongStyleId) -> [usize; 4] {
    match style {
        SongStyleId::Racer => [0, 5, 3, 4],
        SongStyleId::Toon => [0, 3, 4, 0],
        SongStyleId::Kitchen => [0, 3, 5, 4],
        SongStyleId::Ocean => [0, 5, 2, 4],
    }
}

/// Builds a beat-indexed layer plan for a reading/style. `beats` is rounded
/// up to a multiple of 4 (4/4 bars, 4..=64).
pub fn compose_tempo_layers(
    reading: &TempoReading,
    style: SongStyleId,
    seed: u64,
    beats: u32,
    mask: LayerMask,
    card: Option<&StyleCard>,
) -> SyncedLayerPlan {
    let bars = ((beats.max(4) + 3) / 4).clamp(1, 16);
    let total_beats = bars * 4;
    let bpm = resolve_octave_bpm(reading.bpm, &reading.candidates, OctaveLock::Auto);
    let mode = reading.key.mode_hint.unwrap_or(match reading.key.mode {
        StyleMode::Major => SongMode::Ionian,
        StyleMode::Minor => SongMode::Aeolian,
    });
    let tonic = reading.key.tonic % 12;
    let energy = reading.energy.clamp(0.0, 1.0);
    let bright = reading.brightness.clamp(0.0, 1.0);
    let density = (reading.onset_density / 6.0).clamp(0.0, 1.0);
    let _ = card;
    let mut rng = Rng::new(seed ^ (style.key().len() as u64) << 32);
    let prog = progression(style);
    let mut layers: Vec<LayerPlan> = Vec::new();

    if mask.contains(LayerRole::Drums) {
        let mut notes = Vec::new();
        let hats_16 = density > 0.55 || matches!(style, SongStyleId::Toon | SongStyleId::Kitchen);
        for bar in 0..bars {
            for beat in 0..4u32 {
                let b = (bar * 4 + beat) as f64;
                // Kick: four-on-floor for racer/kitchen, syncopated for toon/ocean.
                let kick = match style {
                    SongStyleId::Racer | SongStyleId::Kitchen => beat == 0 || beat == 2 || (beat == 3 && bar % 2 == 1 && energy > 0.45),
                    SongStyleId::Toon => beat == 0 || beat == 2 || (beat == 1 && bar % 2 == 1),
                    SongStyleId::Ocean => beat == 0 || (beat == 2 && bar % 2 == 0),
                };
                if kick {
                    notes.push(LayerNote { beat: b, dur_beats: 0.5, midi: DRUM_KICK, velocity: 0.82 + 0.15 * energy, pan: 0.0 });
                }
                // Snare/clap on 2 and 4 (ocean: sparse rim).
                if beat == 1 || beat == 3 {
                    if !(style == SongStyleId::Ocean && bar % 2 == 1) {
                        notes.push(LayerNote { beat: b, dur_beats: 0.5, midi: DRUM_SNARE, velocity: 0.55 + 0.25 * energy, pan: 0.05 });
                    }
                }
                // Hats: 8ths, optionally 16ths in the second half / dense styles.
                let subs: u32 = if hats_16 && (bar % 2 == 1 || density > 0.7) { 4 } else { 2 };
                for s in 0..subs {
                    let off = beat as f64 + s as f64 / subs as f64;
                    let vel = (0.22 + 0.2 * (1.0 - bright) * if s == 0 { 1.0 } else { 0.65 }).clamp(0.05, 0.6);
                    notes.push(LayerNote { beat: off, dur_beats: 0.25, midi: DRUM_HAT, velocity: vel, pan: 0.25 });
                }
                // Occasional tom fill at the last beat of every 4th bar.
                if bar % 4 == 3 && beat == 3 && energy > 0.35 {
                    notes.push(LayerNote { beat: b + 0.5, dur_beats: 0.25, midi: DRUM_TOM, velocity: 0.55, pan: -0.2 });
                }
            }
            if bar == 0 {
                notes.push(LayerNote { beat: 0.0, dur_beats: 0.5, midi: DRUM_CRASH, velocity: 0.35 + 0.25 * energy, pan: -0.15 });
            }
        }
        layers.push(LayerPlan { role: LayerRole::Drums, notes });
    }

    if mask.contains(LayerRole::Bass) {
        let mut notes = Vec::new();
        for bar in 0..bars {
            let deg = prog[(bar % 4) as usize];
            let root_pc = scale_pc(tonic, mode, deg);
            let root = 36 + (root_pc % 12);
            let bar_start = (bar * 4) as f64;
            // Syncopated 8th-note bass pattern: root, root, fifth, octave...
            let pattern: &[(f64, f64, i8)] = match style {
                SongStyleId::Racer => &[(0.0, 0.75, 0), (1.5, 0.5, 0), (2.0, 0.75, 7), (3.5, 0.5, 12)],
                SongStyleId::Toon => &[(0.0, 1.0, 0), (1.0, 0.5, 7), (2.0, 1.0, 0), (3.0, 0.5, 12)],
                SongStyleId::Kitchen => &[(0.0, 0.75, 0), (1.0, 0.5, 0), (2.0, 0.75, 7), (3.0, 0.5, 12)],
                SongStyleId::Ocean => &[(0.0, 1.75, 0), (2.0, 1.5, 7)],
            };
            for &(off, dur, semi) in pattern {
                let m = (root as i16 + semi as i16).clamp(24, 60) as u8;
                notes.push(LayerNote { beat: bar_start + off, dur_beats: dur, midi: m, velocity: 0.62 + 0.2 * energy, pan: 0.0 });
            }
        }
        layers.push(LayerPlan { role: LayerRole::Bass, notes });
    }

    if mask.contains(LayerRole::Harmony) {
        let mut notes = Vec::new();
        for bar in 0..bars {
            let deg = prog[(bar % 4) as usize];
            let pcs = chord_pcs(tonic, mode, deg);
            let bar_start = (bar * 4) as f64;
            for (i, pc) in pcs.iter().enumerate() {
                let midi = midi_in_range(*pc, 55);
                notes.push(LayerNote {
                    beat: bar_start,
                    dur_beats: 3.75,
                    midi,
                    velocity: 0.34 + 0.12 * energy,
                    pan: -0.2 + 0.2 * i as f32,
                });
            }
        }
        layers.push(LayerPlan { role: LayerRole::Harmony, notes });
    }

    if mask.contains(LayerRole::Arp) {
        let mut notes = Vec::new();
        let step: f32 = if bright > 0.6 || density > 0.5 { 0.25 } else { 0.5 };
        let steps = (4.0_f32 / step).round() as u32;
        for bar in 0..bars {
            let deg = prog[(bar % 4) as usize];
            let pcs = chord_pcs(tonic, mode, deg);
            let tones: Vec<u8> = pcs.iter().map(|pc| midi_in_range(*pc, 67)).collect();
            for s in 0..steps {
                let idx = (s as usize + bar as usize) % (tones.len() * 2);
                let octave: i16 = if idx >= tones.len() { 12 } else { 0 };
                let base = tones[idx % tones.len()] as i16 + octave;
                let beat = (bar * 4) as f64 + s as f64 * step as f64;
                let acc: f32 = if s % 4 == 0 { 0.24 } else { 0.16 + 0.06 * rng.unit() };
                notes.push(LayerNote { beat, dur_beats: step as f64 * 0.9, midi: base.clamp(55, 96) as u8, velocity: acc, pan: if s % 2 == 0 { -0.3 } else { 0.3 } });
            }
        }
        layers.push(LayerPlan { role: LayerRole::Arp, notes });
    }

    if mask.contains(LayerRole::Lead) {
        let mut notes = Vec::new();
        let scale_deg = mode.intervals();
        for bar in 0..bars {
            let deg = prog[(bar % 4) as usize];
            let chord = chord_pcs(tonic, mode, deg);
            let bar_start = (bar * 4) as f64;
            // Sparse call-and-response motif in the second half of every bar.
            let count: u32 = if energy > 0.55 { 3 } else { 2 };
            for k in 0..count {
                let pos_beat = 2.0 + k as f64 * 0.75 + if rng.unit() > 0.7 { 0.25 } else { 0.0 };
                let choice = (rng.next() as usize) % (scale_deg.len() * 2);
                let pc_base = scale_pc(tonic, mode, (choice / 2) * 2 + (if k == 0 { 1 } else { 0 }));
                let mut midi = midi_in_range(pc_base, 72) as i16;
                if midi > 88 { midi -= 12; }
                // Resolve the last note of the bar onto a chord tone.
                let midi = if k + 1 == count { midi_in_range(chord[2], 72) as i16 } else { midi };
                notes.push(LayerNote { beat: bar_start + pos_beat.min(3.5), dur_beats: 0.6, midi: midi.clamp(60, 96) as u8, velocity: 0.42 + 0.15 * energy, pan: 0.15 });
            }
        }
        layers.push(LayerPlan { role: LayerRole::Lead, notes });
    }

    if mask.contains(LayerRole::Fx) {
        let mut notes = Vec::new();
        // Pre-downbeat riser at the end of the 4-bar loop + impact on bar 1.
        if bars >= 2 {
            notes.push(LayerNote { beat: total_beats as f64 - 2.0, dur_beats: 2.0, midi: FX_RISER, velocity: 0.55, pan: 0.0 });
        }
        notes.push(LayerNote { beat: 0.0, dur_beats: 1.0, midi: FX_IMPACT, velocity: 0.45 + 0.2 * energy, pan: 0.0 });
        layers.push(LayerPlan { role: LayerRole::Fx, notes });
    }

    SyncedLayerPlan {
        style,
        seed,
        tonic,
        mode,
        beats: total_beats,
        beats_per_bar: 4,
        bpm_display: bpm.round().clamp(40.0, 240.0) as u16,
        layers,
    }
}

/// Renders a beat-indexed layer plan on an exact fractional-BPM grid into a
/// seamless stereo loop: the tail is folded onto the start and the result is
/// safely mastered. Deterministic for the same plan/grid.
pub fn render_synced_layers(plan: &SyncedLayerPlan, grid: &TempoGrid) -> Result<AudioBuffer> {
    if plan.beats == 0 || plan.beats > 256 {
        return Err(AudioError::InvalidArgument("layer plan beats must be in 1..=256".into()));
    }
    let sr = grid.sample_rate;
    let loop_frames = grid.loop_frames(plan.beats as f64)?;
    if loop_frames < 64 {
        return Err(AudioError::InvalidArgument("layer loop is too short".into()));
    }
    let tail_frames = (sr as f64 * 1.4).round() as usize;
    let total = loop_frames + tail_frames;
    let mut out = vec![0.0_f32; total * 2];
    for layer in &plan.layers {
        for note in &layer.notes {
            if !note.beat.is_finite() || !note.dur_beats.is_finite() || note.dur_beats <= 0.0 {
                return Err(AudioError::InvalidArgument("invalid note timing in layer plan".into()));
            }
            let start_f = grid.beat_to_frame(note.beat);
            let dur_f = note.dur_beats * grid.frames_per_beat();
            render_note(&mut out, total, sr, start_f, dur_f, layer.role, *note, loop_frames);
        }
    }
    // Fold the tail onto the start (seamless loop).
    let tail = (total - loop_frames).min(loop_frames);
    for f in 0..tail {
        out[f * 2] += out[(loop_frames + f) * 2];
        out[f * 2 + 1] += out[(loop_frames + f) * 2 + 1];
    }
    out.truncate(loop_frames * 2);
    for v in out.iter_mut() {
        if !v.is_finite() {
            *v = 0.0;
        }
        *v = v.clamp(-2.0, 2.0);
    }
    let raw = AudioBuffer::stereo(sr, out)?;
    Limiter::safe_master().process(&raw, 1.0).map_err(|e| AudioError::Format(format!("safe master: {e}")))
}

fn add_sample(out: &mut [f32], idx: usize, l: f32, r: f32) {
    if idx * 2 + 1 < out.len() {
        out[idx * 2] += l;
        out[idx * 2 + 1] += r;
    }
}

fn noise(rng: &mut Rng) -> f32 {
    rng.unit() * 2.0 - 1.0
}

fn pan_gains(pan: f32) -> (f32, f32) {
    let p = (pan.clamp(-1.0, 1.0) + 1.0) * 0.5;
    ((1.0 - p).sqrt(), p.sqrt())
}

#[allow(clippy::too_many_arguments)]
fn render_note(out: &mut [f32], total: usize, sr: u32, start_f: f64, dur_f: f64, role: LayerRole, note: LayerNote, loop_frames: usize) {
    let start = start_f.round();
    if !start.is_finite() {
        return;
    }
    // Events at/after the loop boundary wrap to the loop start (beat == beats).
    let start = (start as i64).rem_euclid(loop_frames.max(1) as i64) as usize;
    let sr_f = sr as f32;
    let dur_s = (dur_f / sr as f64) as f32;
    let (pl, pr) = pan_gains(note.pan);
    let vel = note.velocity.clamp(0.0, 1.5);
    let mut rng = Rng::new((note.midi as u64) << 32 ^ (note.beat.to_bits() as u64) ^ (note.dur_beats.to_bits() as u64));
    match role {
        LayerRole::Drums => {
            let (dur_s, freq0, freq1, decay, noise_amt) = match note.midi {
                DRUM_KICK => (0.32, 150.0, 44.0, 15.0, 0.05),
                DRUM_SNARE => (0.22, 190.0, 170.0, 22.0, 0.85),
                DRUM_HAT => (0.09, 0.0, 0.0, 70.0, 1.0),
                DRUM_OPEN_HAT => (0.28, 0.0, 0.0, 18.0, 1.0),
                DRUM_TOM => (0.25, 130.0, 85.0, 20.0, 0.08),
                DRUM_CRASH => (1.1, 0.0, 0.0, 5.0, 1.0),
                _ => (0.2, 180.0, 120.0, 22.0, 0.3),
            };
            let n = ((dur_s * sr_f) as usize).min(total);
            let mut hp_prev = 0.0_f32;
            for i in 0..n {
                let t = i as f32 / sr_f;
                let env = (-t * decay).exp();
                let mut s = 0.0_f32;
                if freq0 > 0.0 {
                    let f = freq1 + (freq0 - freq1) * (-t * 35.0).exp();
                    s += (2.0 * std::f32::consts::PI * f * t).sin() * (1.0 - noise_amt);
                }
                if noise_amt > 0.0 {
                    let nz = noise(&mut rng);
                    // One-pole high-pass for hats/snare; crash mixes raw noise.
                    let hp = nz - hp_prev * 0.92;
                    hp_prev = nz;
                    let nz2 = if note.midi == DRUM_CRASH { nz } else { hp };
                    s += nz2 * noise_amt * 0.7;
                }
                // Short attack ramp avoids clicks.
                let attack = (t * 800.0).min(1.0);
                let v = s * env * attack * vel * 0.8;
                // Allow tail beyond loop_frames into `total`.
                let idx = start + i;
                if idx < total {
                    add_sample(out, idx, v * pl, v * pr);
                }
            }
        }
        LayerRole::Bass => {
            let f = 440.0 * 2_f32.powf((note.midi as f32 - 69.0) / 12.0);
            let n = (((dur_s * 0.98 + 0.04) * sr_f) as usize).min(total);
            for i in 0..n {
                let t = i as f32 / sr_f;
                let att = (t / 0.008).min(1.0);
                let rel = ((dur_s + 0.03 - t) / 0.03).clamp(0.0, 1.0);
                let env = att * rel * (0.75 + 0.25 * (-t * 4.0).exp());
                let ph = 2.0 * std::f32::consts::PI * f * t;
                let s = ph.sin() * 0.8 + (ph * 2.0).sin() * 0.15;
                let v = s * env * vel * 0.42;
                let idx = start + i;
                if idx < total { add_sample(out, idx, v * pl, v * pr); }
            }
        }
        LayerRole::Harmony => {
            let f = 440.0 * 2_f32.powf((note.midi as f32 - 69.0) / 12.0);
            let n = (((dur_s + 0.25) * sr_f) as usize).min(total);
            for i in 0..n {
                let t = i as f32 / sr_f;
                let att = (t / 0.12).min(1.0);
                let rel = ((dur_s + 0.22 - t) / 0.22).clamp(0.0, 1.0);
                let env = att * rel;
                // Pad: soft detuned triangle-ish partials.
                let lfo = 1.0 + 0.003 * (2.0 * std::f32::consts::PI * 0.25 * t).sin();
                let ph_l = 2.0 * std::f32::consts::PI * f * lfo * t;
                let ph_r = 2.0 * std::f32::consts::PI * f * 0.998 * t;
                let wl = ph_l.sin() + 0.18 * (ph_l * 2.0).sin();
                let wr = ph_r.sin() + 0.18 * (ph_r * 2.0).sin();
                let v = vel * 0.16 * env;
                let idx = start + i;
                if idx < total { add_sample(out, idx, wl * v * (pl * 0.8 + 0.2), wr * v * (pr * 0.8 + 0.2)); }
            }
        }
        LayerRole::Arp | LayerRole::Lead => {
            let f = 440.0 * 2_f32.powf((note.midi as f32 - 69.0) / 12.0);
            let base_dur: f32 = if role == LayerRole::Arp { 0.22 } else { 0.35 };
            let note_dur = dur_s.min(base_dur * 1.5).max(0.06);
            let n = (((note_dur + 0.08) * sr_f) as usize).min(total);
            for i in 0..n {
                let t = i as f32 / sr_f;
                let att = (t / 0.004).min(1.0);
                let rel = ((note_dur + 0.07 - t) / 0.07).clamp(0.0, 1.0);
                let env = att * rel * (-t * if role == LayerRole::Arp { 9.0 } else { 5.0 }).exp();
                let vib = if role == LayerRole::Lead { 1.0 + 0.004 * (2.0 * std::f32::consts::PI * 5.5 * t).sin() } else { 1.0 };
                let ph = 2.0 * std::f32::consts::PI * f * vib * t;
                let s = ph.sin() * 0.8 + (ph * 2.0).sin() * 0.16 + (ph * 3.0).sin() * 0.05;
                let v = s * env * vel * if role == LayerRole::Arp { 0.5 } else { 0.42 };
                let idx = start + i;
                if idx < total { add_sample(out, idx, v * pl, v * pr); }
            }
        }
        LayerRole::Fx => {
            if note.midi == FX_RISER {
                let n = ((dur_s * sr_f) as usize).min(total);
                let mut lp = 0.0_f32;
                for i in 0..n {
                    let t = i as f32 / sr_f;
                    let x = t / dur_s.max(0.01);
                    let nz = noise(&mut rng);
                    let alpha = 0.02 + 0.5 * x * x;
                    lp += alpha * (nz - lp);
                    let env = x * x * (1.0 - ((x - 0.96).max(0.0) / 0.04));
                    let tone = (2.0 * std::f32::consts::PI * (200.0 + 1800.0 * x * x) * t).sin() * 0.2;
                    let v = (lp * 0.6 + tone) * env * vel * 0.45;
                    let idx = start + i;
                    if idx < total { add_sample(out, idx, v, v); }
                }
            } else {
                // Impact: low boom + noise burst at the downbeat.
                let n = ((1.2 * sr_f) as usize).min(total);
                for i in 0..n {
                    let t = i as f32 / sr_f;
                    let env = (-t * 4.5).exp();
                    let boom = (2.0 * std::f32::consts::PI * (70.0 - 25.0 * t.min(1.0)) * t).sin();
                    let nz = noise(&mut rng) * 0.5 * (-t * 10.0).exp();
                    let v = (boom + nz) * env * vel * 0.5;
                    let idx = start + i;
                    if idx < total { add_sample(out, idx, v, v); }
                }
            }
        }
    }
}

/// Convenience: from a reading build the default tempo-locked request and
/// render its 4-bar accompaniment loop.
pub fn render_reading_loop(reading: &TempoReading, seed: u64, card: Option<&StyleCard>) -> Result<(SyncedLayerPlan, TempoGrid, AudioBuffer)> {
    let style = card.map(suggest_style_for_card).unwrap_or_else(|| {
        if reading.energy < 0.45 && reading.brightness < 0.64 {
            SongStyleId::Ocean
        } else if reading.brightness > 0.72 && reading.energy > 0.5 {
            SongStyleId::Toon
        } else if reading.energy > 0.68 {
            SongStyleId::Racer
        } else {
            SongStyleId::Kitchen
        }
    });
    let sync = SyncSpec::from_reading(reading, TempoLockMode::Follow, OctaveLock::Auto, PhaseAlign::Downbeat, Quantize::Bar);
    let grid = TempoGrid::new(sync.tempo as f64, reading.sample_rate, 0)?;
    let plan = compose_tempo_layers(reading, style, seed, 16, LayerMask::accompaniment(), card);
    let buffer = render_synced_layers(&plan, &grid)?;
    Ok((plan, grid, buffer))
}

/// Maps a reading to a [`SongBrief`] (delegates to `SongBrief::from_audio_analysis`).
pub fn brief_from_reading(reading: &TempoReading, card: Option<&StyleCard>, style: Option<SongStyleId>, seed: u64) -> SongBrief {
    SongBrief::from_audio_analysis(reading, card, style, seed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tempo::{analyze_music, TempoCandidate, TempoLock, TempoReaderConfig, KeyReading, Groove};

    fn fake_reading(bpm: f32, tonic: u8, mode: StyleMode) -> TempoReading {
        let mode_hint = Some(match mode {
            StyleMode::Major => SongMode::Ionian,
            StyleMode::Minor => SongMode::Aeolian,
        });
        TempoReading {
            sample_rate: 48_000,
            stamp_frames: 48_000,
            window_ms: 6000.0,
            latency_ms: 0.0,
            bpm,
            bpm_raw: bpm,
            candidates: [
                TempoCandidate { bpm, confidence: 0.9 },
                TempoCandidate { bpm: bpm * 0.5, confidence: 0.4 },
                TempoCandidate { bpm: bpm * 2.0, confidence: 0.3 },
            ],
            confidence: 0.9,
            lock: TempoLock::Locked,
            beat_period_ms: 60_000.0 / bpm,
            beat_phase: 0.25,
            bar_phase: 0.0625,
            beat_index: 4,
            bar_index: 1,
            phase_confidence: 0.8,
            bar_confidence: 0.7,
            next_beat_ms: 60_000.0 / bpm * 0.75,
            next_bar_ms: 60_000.0 / bpm * 3.75,
            key: KeyReading { tonic, mode, mode_hint, confidence: 0.8, margin: 0.3 },
            chroma: [0.1; 12],
            energy: 0.6,
            brightness: 0.5,
            dynamic_range: 0.4,
            build_index: 0.1,
            onset_density: 4.0,
            groove: Groove { swing: 0.5, syncopation: 0.2, backbeat: 0.5, pulse_clarity: 0.8, density: 0.5, meter: 4 },
        }
    }

    #[test]
    fn grid_uses_exact_fractional_tempo() {
        let grid = TempoGrid::new(128.4, 48_000, 0).unwrap();
        let fpb = 60.0 / 128.4 * 48_000.0;
        assert!((grid.frames_per_beat() - fpb).abs() < 1e-9);
        assert!((grid.beat_to_frame(4.0) - 4.0 * fpb).abs() < 1e-6);
        let loop_len = grid.loop_frames(16.0).unwrap();
        assert_eq!(loop_len, (16.0 * fpb).round() as usize);
        // A 16-beat loop is NOT 16 * integer(60/BPM) frames (no integer drift).
        let naive = (16.0 * 60.0 / 128.0 * 48_000.0) as usize;
        assert_ne!(loop_len, naive);
        assert!((grid.beat_at_frame(grid.frame_of_beat(8.0).unwrap() as i64) - 8.0).abs() < 1e-3);
        assert!(TempoGrid::new(300.0, 48_000, 0).is_err());
        assert!(TempoGrid::new(120.0, 1000, 0).is_err());
    }

    #[test]
    fn octave_lock_and_brief_from_reading() {
        let r120 = fake_reading(120.0, 9, StyleMode::Minor);
        let sw = |bpm: f32, cands: [f32; 3]| {
            [TempoCandidate { bpm: cands[0], confidence: 0.9 }, TempoCandidate { bpm: cands[1], confidence: 0.5 }, TempoCandidate { bpm: cands[2], confidence: 0.3 }]
        };
        assert!((resolve_octave_bpm(120.0, &sw(120.0, [120.0, 60.0, 240.0]), OctaveLock::Auto) - 120.0).abs() < 1e-6);
        assert!((resolve_octave_bpm(65.0, &sw(65.0, [65.0, 32.5, 130.0]), OctaveLock::Auto) - 130.0).abs() < 1e-6);
        assert!((resolve_octave_bpm(128.4, &sw(128.4, [128.4, 64.2, 256.8]), OctaveLock::Auto) - 128.4).abs() < 1e-6);
        assert!((resolve_octave_bpm(120.0, &sw(120.0, [120.0, 60.0, 240.0]), OctaveLock::Half) - 60.0).abs() < 1e-6);
        assert!((resolve_octave_bpm(120.0, &sw(120.0, [120.0, 60.0, 240.0]), OctaveLock::Double) - 240.0).abs() < 1e-6);
        assert!((resolve_octave_bpm(175.0, &sw(175.0, [175.0, 87.5, 350.0]), OctaveLock::Exact) - 175.0).abs() < 1e-6);

        let brief = SongBrief::from_audio_analysis(&r120, None, None, 7);
        assert_eq!(brief.bpm, Some(120));
        assert_eq!(brief.root_midi, Some(60 + 9));
        assert_eq!(brief.mode, Some(SongMode::Aeolian));
        assert_eq!(brief.seed, 7);
        assert!(brief.energy.is_some() && brief.brightness.is_some() && brief.density.is_some());

        let sync = SyncSpec::from_reading(&r120, TempoLockMode::Follow, OctaveLock::Exact, PhaseAlign::Downbeat, Quantize::Bar);
        assert_eq!(sync.tempo, 120.0);
        assert_eq!(sync.tonic, 9);
        assert_eq!(sync.mode, SongMode::Aeolian);
        assert_eq!(sync.beats_per_bar, 4);
        assert!(!sync.should_retune(&r120)); // same tempo
        let mut r124 = r120.clone();
        r124.bpm = 124.0;
        assert!(sync.should_retune(&r124));
        let once = SyncSpec { lock: TempoLockMode::LockOnce, ..sync };
        assert!(!once.should_retune(&r124));
    }

    #[test]
    fn quantize_and_transitions_schedule_on_grid() {
        assert_eq!(Quantize::Off.beats_until_next(0.3, 0.2, 4), 0.0);
        assert!((Quantize::Beat.beats_until_next(0.25, 0.2, 4) - 0.75).abs() < 1e-5);
        assert!((Quantize::Bar.beats_until_next(0.5, 0.25, 4) - 3.0).abs() < 1e-5);
        assert!((Quantize::Bar.beats_until_next(0.0, 0.0, 4) - 4.0).abs() < 1e-5 || Quantize::Bar.beats_until_next(0.0, 0.0, 4) < 1e-5);
        assert!((Quantize::TwoBars.beats_until_next(0.0, 0.25, 4) - 7.0).abs() < 1e-5);
        assert!((Quantize::TwoBars.beats_until_next(0.0, 0.75, 4) - 5.0).abs() < 1e-5);
        assert!((beat_synced_transition(0.25, TransitionKind::Drop, 4) - 3.0).abs() < 1e-5);
        let r = fake_reading(120.0, 0, StyleMode::Major);
        let spec = TransitionSpec { kind: TransitionKind::Fill, beats: 2, quantize: Quantize::Bar, target: Some(LayerRole::Drums), gain: 0.5 };
        let sch = schedule_transition(&r, &spec);
        assert_eq!(sch.kind, TransitionKind::Fill);
        assert_eq!(sch.beats, 2);
        assert!((sch.wait_beats - 3.75).abs() < 1e-5);
        assert!((sch.wait_ms - 3.75 * 500.0).abs() < 1e-3);
    }

    #[test]
    fn compose_layers_respects_mask_key_and_bounds() {
        let r = fake_reading(128.4, 9, StyleMode::Minor);
        for style in [SongStyleId::Racer, SongStyleId::Toon, SongStyleId::Kitchen, SongStyleId::Ocean] {
            let plan = compose_tempo_layers(&r, style, 42, 16, LayerMask::accompaniment(), None);
            assert_eq!(plan.beats, 16);
            assert_eq!(plan.layers.len(), 4);
            for role in [LayerRole::Drums, LayerRole::Bass, LayerRole::Harmony, LayerRole::Arp] {
                assert!(plan.layer_notes(role) > 0, "style {style:?} role {role:?} must have notes");
            }
            assert_eq!(plan.layer_notes(LayerRole::Lead), 0);
            for layer in &plan.layers {
                for n in &layer.notes {
                    assert!(n.beat >= 0.0 && n.beat < plan.beats as f64, "note beat {} out of loop", n.beat);
                    assert!(n.dur_beats > 0.0 && n.dur_beats <= 8.0);
                    assert!(n.velocity.is_finite() && n.velocity >= 0.0);
                    assert!(n.pan >= -1.0 && n.pan <= 1.0);
                }
            }
            let plan2 = compose_tempo_layers(&r, style, 42, 16, LayerMask::accompaniment(), None);
            assert_eq!(plan, plan2, "deterministic for same seed");
        }
        let full = compose_tempo_layers(&r, SongStyleId::Racer, 7, 20, LayerMask::all(), None);
        assert_eq!(full.beats, 20); // rounded up to 5 bars
        assert!(full.layer_notes(LayerRole::Lead) > 0);
        assert!(full.layer_notes(LayerRole::Fx) > 0);
        let lead_only = compose_tempo_layers(&r, SongStyleId::Racer, 7, 16, LayerMask(1 << 4), None);
        assert_eq!(lead_only.layers.len(), 1);
        assert_eq!(lead_only.layers[0].role, LayerRole::Lead);
    }

    #[test]
    fn render_is_deterministic_seamless_and_fractionally_aligned() {
        let r = fake_reading(128.4, 2, StyleMode::Minor);
        let (plan, grid, buf) = render_reading_loop(&r, 99, None).unwrap();
        let expected_frames = grid.loop_frames(plan.beats as f64).unwrap();
        assert!((grid.tempo_bpm - 128.4).abs() < 1e-4);
        assert_eq!(buf.frames(), expected_frames);
        assert_eq!(buf.channels(), 2);
        assert!(buf.peak() <= 1.0 + 1e-4, "peak={}", buf.peak());
        assert!(buf.samples().iter().all(|v| v.is_finite()));
        assert!(buf.rms() > 0.01, "loop must not be silent");
        // Determinism.
        let (_, _, buf2) = render_reading_loop(&r, 99, None).unwrap();
        assert_eq!(buf.samples(), buf2.samples());
        // Loop boundary continuity: last and first samples are close.
        let s = buf.samples();
        let boundary = (s[0] - s[s.len() - 2]).abs().max((s[1] - s[s.len() - 1]).abs());
        assert!(boundary < 0.25, "loop boundary click {boundary}");
        // Different layer masks produce different audio.
        let drums = compose_tempo_layers(&r, SongStyleId::Racer, 99, 16, LayerMask(1), None);
        let drums_buf = render_synced_layers(&drums, &grid).unwrap();
        assert_ne!(drums_buf.samples(), buf.samples());
        // JSON summary includes exact tempo and loop frames.
        let j = plan.summary_json(&grid, expected_frames);
        assert!(j.contains("\"bpm\":128.400"));
        assert!(j.contains("\"schema\":\"dsm.music.layerplan.v1\""));
        assert!(j.contains("\"loop_frames\""));
    }

    #[test]
    fn real_reading_to_loop_roundtrip() {
        // A real tempo analysis feeds composition and rendering end-to-end.
        let sr = 48_000u32;
        let frames = sr as usize * 6;
        let mut samples = vec![0.0_f32; frames * 2];
        let bpm = 128.4_f32;
        let period = 60.0 / bpm;
        let mut t = 0.0_f32;
        while t < 6.0 {
            let start = (t * sr as f32) as usize;
            for i in 0..(sr as f32 * 0.025) as usize {
                if start + i >= frames { break; }
                let x = i as f32 / sr as f32;
                let v = (2.0 * std::f32::consts::PI * 130.0 * x).sin() * (-x * 110.0).exp() * 0.7;
                samples[(start + i) * 2] += v;
                samples[(start + i) * 2 + 1] += v;
            }
            t += period;
        }
        let buf = AudioBuffer::stereo(sr, samples).unwrap();
        let a = analyze_music(&buf, TempoReaderConfig::for_rate(sr)).unwrap();
        assert!((a.reading.bpm - bpm).abs() <= 0.5, "bpm={}", a.reading.bpm);
        let (plan, grid, loop_buf) = render_reading_loop(&a.reading, 5, Some(&a.card)).unwrap();
        assert_eq!(grid.tempo_bpm as f32, resolve_octave_bpm(a.reading.bpm, &a.reading.candidates, OctaveLock::Auto));
        assert_eq!(plan.beats, 16);
        assert_eq!(loop_buf.frames(), grid.loop_frames(16.0).unwrap());
        assert!(loop_buf.peak() <= 1.0 + 1e-4);
        // SongBrief mapping from the same reading is valid for compose_song.
        let brief = SongBrief::from_audio_analysis(&a.reading, Some(&a.card), None, 11);
        assert!(brief.bpm.is_some() && brief.root_midi.is_some() && brief.mode.is_some());
    }
}
