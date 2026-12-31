//! Adaptive music director, song sources and beat-synced transitions
//! (Step 5, 0.2.14-beta.4).
//!
//! This module is dependency-free and deterministic:
//!
//! - [`AdaptiveScore`] maps UI/game states (`Menu`, `Game`, `Idle`, `Loading`,
//!   `Notification`) to [`AdaptiveMask`] layer sets (`base`, `percussion`,
//!   `lead`, `fx`). [`AdaptiveScore::render_bank`] renders four aligned
//!   4-bar loops on an exact fractional-BPM grid; [`AdaptiveBank::mix`] sums
//!   the layers selected for a state through `Limiter::safe_master`.
//! - [`MusicDirector`] resolves ownership priorities
//!   `Electronika > ExternalTrack > ShellAmbient > Silence` from claims and
//!   optionally defers changes until [`MusicDirector::commit_pending`]
//!   (beat-synced swap).
//! - [`SongSource`] unifies `Descriptor`, `Buffer`, `File` and `Stream`
//!   inputs; [`PcmSource`] / [`PcmFormat`] describe host-provided streams.
//! - [`render_transition_stem`] synthesizes an original beat-synced transition
//!   stem (`BuildUp`/`Riser`/`Fill`/`Drop`/`Crossfade`) for a [`TransitionSpec`].

use crate::buffer::AudioBuffer;
use crate::error::{AudioError, Result};
use crate::learn::StyleMode;
use crate::limiter::Limiter;
use crate::music::{
    compose_tempo_layers, render_synced_layers, resolve_octave_bpm, LayerMask, OctaveLock,
    TempoGrid, TransitionKind, TransitionSpec,
};
use crate::song::{SongMode, SongStyleId};
use crate::tempo::{
    Groove, KeyReading, TempoCandidate, TempoLock, TempoReading,
};

/// Schema id for adaptive score summaries.
pub const ADAPTIVE_SCORE_SCHEMA: &str = "dsm.audio.adaptive_score.v1";
/// Schema id for director status summaries.
pub const MUSIC_DIRECTOR_SCHEMA: &str = "dsm.audio.music_director.v1";
/// Schema id for song source descriptors.
pub const SONG_SOURCE_SCHEMA: &str = "dsm.audio.song_source.v1";

// ---------------------------------------------------------------------------
// Synthetic reading for score rendering / scheduling
// ---------------------------------------------------------------------------

/// Builds a deterministic locked `TempoReading` for an explicit tempo/key.
/// Used to render adaptive scores without external audio and by hosts to
/// schedule transitions when no analysed reading is available.
pub fn synthetic_reading(
    tempo_bpm: f32,
    tonic: u8,
    mode: SongMode,
    sample_rate: u32,
) -> Result<TempoReading> {
    if !tempo_bpm.is_finite() || !(40.0..=240.0).contains(&tempo_bpm) {
        return Err(AudioError::InvalidArgument(format!(
            "synthetic tempo {tempo_bpm} must be in 40..=240"
        )));
    }
    if tonic >= 12 {
        return Err(AudioError::InvalidArgument(format!(
            "synthetic tonic {tonic} must be in 0..=11"
        )));
    }
    if !(8_000..=192_000).contains(&sample_rate) {
        return Err(AudioError::InvalidArgument(format!(
            "synthetic sample rate {sample_rate} must be in 8000..=192000"
        )));
    }
    let beat_ms = 60_000.0 / tempo_bpm;
    let style_mode = match mode {
        SongMode::Ionian | SongMode::Lydian => StyleMode::Major,
        SongMode::Dorian | SongMode::Phrygian | SongMode::Aeolian => StyleMode::Minor,
    };
    Ok(TempoReading {
        sample_rate,
        stamp_frames: 0,
        window_ms: 6000.0,
        latency_ms: 0.0,
        bpm: tempo_bpm,
        bpm_raw: tempo_bpm,
        candidates: [
            TempoCandidate { bpm: tempo_bpm, confidence: 1.0 },
            TempoCandidate { bpm: tempo_bpm * 0.5, confidence: 0.3 },
            TempoCandidate { bpm: tempo_bpm * 2.0, confidence: 0.3 },
        ],
        confidence: 1.0,
        lock: TempoLock::Locked,
        beat_period_ms: beat_ms,
        beat_phase: 0.0,
        bar_phase: 0.0,
        beat_index: 0,
        bar_index: 0,
        phase_confidence: 1.0,
        bar_confidence: 1.0,
        next_beat_ms: beat_ms,
        next_bar_ms: beat_ms * 4.0,
        key: KeyReading {
            tonic,
            mode: style_mode,
            mode_hint: Some(mode),
            confidence: 1.0,
            margin: 1.0,
        },
        chroma: [0.0; 12],
        energy: 0.62,
        brightness: 0.50,
        dynamic_range: 0.30,
        build_index: 0.20,
        onset_density: 3.0,
        groove: Groove {
            swing: 0.50,
            syncopation: 0.20,
            backbeat: 0.60,
            pulse_clarity: 0.90,
            density: 0.50,
            meter: 4,
        },
    })
}

// ---------------------------------------------------------------------------
// Adaptive score
// ---------------------------------------------------------------------------

/// One adaptive layer family (maps onto `music.rs` [`LayerMask`] roles).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AdaptiveLayer {
    /// Bass + harmony + arp foundation.
    Base,
    /// Drums/percussion.
    Percussion,
    /// Lead melody.
    Lead,
    /// Risers and impacts.
    Fx,
}

impl AdaptiveLayer {
    pub const ALL: [Self; 4] = [Self::Base, Self::Percussion, Self::Lead, Self::Fx];

    pub const fn id(self) -> &'static str {
        match self {
            Self::Base => "base",
            Self::Percussion => "percussion",
            Self::Lead => "lead",
            Self::Fx => "fx",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "base" => Some(Self::Base),
            "percussion" | "perc" | "drums" => Some(Self::Percussion),
            "lead" => Some(Self::Lead),
            "fx" | "effects" => Some(Self::Fx),
            _ => None,
        }
    }

    pub const fn bit(self) -> u8 {
        match self {
            Self::Base => 1,
            Self::Percussion => 2,
            Self::Lead => 4,
            Self::Fx => 8,
        }
    }

    pub const fn index(self) -> usize {
        match self {
            Self::Base => 0,
            Self::Percussion => 1,
            Self::Lead => 2,
            Self::Fx => 3,
        }
    }

    /// Layer mask understood by `compose_tempo_layers`.
    pub const fn layer_mask(self) -> LayerMask {
        match self {
            Self::Base => LayerMask(LayerMask::BASS | LayerMask::HARMONY | LayerMask::ARP),
            Self::Percussion => LayerMask(LayerMask::DRUMS),
            Self::Lead => LayerMask(LayerMask::LEAD),
            Self::Fx => LayerMask(LayerMask::FX),
        }
    }
}

/// Bit set of adaptive layers (bits: base=1, percussion=2, lead=4, fx=8).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct AdaptiveMask(pub u8);

impl AdaptiveMask {
    pub const BASE: u8 = 1;
    pub const PERCUSSION: u8 = 2;
    pub const LEAD: u8 = 4;
    pub const FX: u8 = 8;
    pub const ALL: u8 = Self::BASE | Self::PERCUSSION | Self::LEAD | Self::FX;

    pub const fn empty() -> Self {
        Self(0)
    }

    pub const fn base() -> Self {
        Self(Self::BASE)
    }

    pub const fn all() -> Self {
        Self(Self::ALL)
    }

    pub const fn contains(self, layer: AdaptiveLayer) -> bool {
        self.0 & layer.bit() != 0
    }

    pub const fn with(self, layer: AdaptiveLayer) -> Self {
        Self(self.0 | layer.bit())
    }

    pub const fn without(self, layer: AdaptiveLayer) -> Self {
        Self(self.0 & !layer.bit())
    }

    /// Layers in display order.
    pub fn layers(self) -> Vec<AdaptiveLayer> {
        AdaptiveLayer::ALL
            .iter()
            .copied()
            .filter(|layer| self.contains(*layer))
            .collect()
    }

    /// Parses a comma-separated list (`base,percussion,lead,fx`, `all`,
    /// `menu`, `game`, `idle`, `loading`, `notification`).
    pub fn parse(value: &str) -> Option<Self> {
        let mut mask = 0u8;
        for token in value.split(',') {
            let t = token.trim().to_ascii_lowercase();
            if t.is_empty() {
                continue;
            }
            match t.as_str() {
                "all" => mask |= Self::ALL,
                "none" | "silence" => {}
                _ => {
                    if let Some(layer) = AdaptiveLayer::parse(&t) {
                        mask |= layer.bit();
                    } else if let Some(state) = AdaptiveState::parse(&t) {
                        mask |= AdaptiveScore::default_mask(state).0;
                    } else {
                        return None;
                    }
                }
            }
        }
        Some(Self(mask))
    }
}

/// UI/game state driving adaptive layer selection.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AdaptiveState {
    Menu,
    Game,
    Idle,
    Loading,
    Notification,
}

impl AdaptiveState {
    pub const ALL: [Self; 5] = [
        Self::Menu,
        Self::Game,
        Self::Idle,
        Self::Loading,
        Self::Notification,
    ];

    pub const fn id(self) -> &'static str {
        match self {
            Self::Menu => "menu",
            Self::Game => "game",
            Self::Idle => "idle",
            Self::Loading => "loading",
            Self::Notification => "notification",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "menu" => Some(Self::Menu),
            "game" | "play" => Some(Self::Game),
            "idle" => Some(Self::Idle),
            "loading" | "wait" => Some(Self::Loading),
            "notification" | "notify" => Some(Self::Notification),
            _ => None,
        }
    }

    pub const fn index(self) -> usize {
        match self {
            Self::Menu => 0,
            Self::Game => 1,
            Self::Idle => 2,
            Self::Loading => 3,
            Self::Notification => 4,
        }
    }
}

/// Adaptive score definition: style, key, exact tempo and per-state masks.
#[derive(Clone, Debug, PartialEq)]
pub struct AdaptiveScore {
    pub style: SongStyleId,
    pub seed: u64,
    pub tempo_bpm: f32,
    pub tonic: u8,
    pub mode: SongMode,
    /// Loop length in beats (multiple of 4, 4..=64, default 16 = 4 bars).
    pub beats: u32,
    /// Masks indexed by [`AdaptiveState::index`].
    pub masks: [AdaptiveMask; 5],
}

impl AdaptiveScore {
    /// Default state → layer mapping:
    /// Menu = base, Game = base+percussion+lead, Idle = base+fx,
    /// Loading = base+percussion, Notification = all layers.
    pub const fn default_mask(state: AdaptiveState) -> AdaptiveMask {
        match state {
            AdaptiveState::Menu => AdaptiveMask(AdaptiveMask::BASE),
            AdaptiveState::Game => {
                AdaptiveMask(AdaptiveMask::BASE | AdaptiveMask::PERCUSSION | AdaptiveMask::LEAD)
            }
            AdaptiveState::Idle => AdaptiveMask(AdaptiveMask::BASE | AdaptiveMask::FX),
            AdaptiveState::Loading => AdaptiveMask(AdaptiveMask::BASE | AdaptiveMask::PERCUSSION),
            AdaptiveState::Notification => AdaptiveMask(AdaptiveMask::ALL),
        }
    }

    /// Creates a validated adaptive score with the default masks.
    pub fn new(
        style: SongStyleId,
        seed: u64,
        tempo_bpm: f32,
        tonic: u8,
        mode: SongMode,
    ) -> Result<Self> {
        if !tempo_bpm.is_finite() || !(40.0..=240.0).contains(&tempo_bpm) {
            return Err(AudioError::InvalidArgument(format!(
                "adaptive tempo {tempo_bpm} must be in 40..=240"
            )));
        }
        if tonic >= 12 {
            return Err(AudioError::InvalidArgument(format!(
                "adaptive tonic {tonic} must be in 0..=11"
            )));
        }
        Ok(Self {
            style,
            seed,
            tempo_bpm,
            tonic,
            mode,
            beats: 16,
            masks: [
                Self::default_mask(AdaptiveState::Menu),
                Self::default_mask(AdaptiveState::Game),
                Self::default_mask(AdaptiveState::Idle),
                Self::default_mask(AdaptiveState::Loading),
                Self::default_mask(AdaptiveState::Notification),
            ],
        })
    }

    /// Builds a score from an external tempo reading, honouring `octave`.
    pub fn from_reading(
        reading: &TempoReading,
        style: SongStyleId,
        seed: u64,
        octave: OctaveLock,
    ) -> Result<Self> {
        let tempo = resolve_octave_bpm(reading.bpm, &reading.candidates, octave);
        let mode = reading.key.mode_hint.unwrap_or(match reading.key.mode {
            StyleMode::Major => SongMode::Ionian,
            StyleMode::Minor => SongMode::Aeolian,
        });
        Self::new(style, seed, tempo, reading.key.tonic % 12, mode)
    }

    /// A neutral C major 120 BPM score for defaults/tests.
    pub fn neutral(style: SongStyleId, seed: u64) -> Result<Self> {
        Self::new(style, seed, 120.0, 0, SongMode::Ionian)
    }

    /// Sets the loop length in beats (multiple of 4, 4..=64).
    pub fn set_beats(&mut self, beats: u32) -> Result<()> {
        if !(4..=64).contains(&beats) || beats % 4 != 0 {
            return Err(AudioError::InvalidArgument(format!(
                "adaptive beats {beats} must be a multiple of 4 in 4..=64"
            )));
        }
        self.beats = beats;
        Ok(())
    }

    pub fn validate(&self) -> Result<()> {
        if !self.tempo_bpm.is_finite() || !(40.0..=240.0).contains(&self.tempo_bpm) {
            return Err(AudioError::InvalidArgument(format!(
                "adaptive tempo {} must be in 40..=240",
                self.tempo_bpm
            )));
        }
        if self.tonic >= 12 {
            return Err(AudioError::InvalidArgument(format!(
                "adaptive tonic {} must be in 0..=11",
                self.tonic
            )));
        }
        if !(4..=64).contains(&self.beats) || self.beats % 4 != 0 {
            return Err(AudioError::InvalidArgument(format!(
                "adaptive beats {} must be a multiple of 4 in 4..=64",
                self.beats
            )));
        }
        if self.masks.iter().any(|m| m.0 & !AdaptiveMask::ALL != 0) {
            return Err(AudioError::InvalidArgument(
                "adaptive mask has unknown layer bits".into(),
            ));
        }
        Ok(())
    }

    pub fn mask_for(&self, state: AdaptiveState) -> AdaptiveMask {
        self.masks[state.index()]
    }

    /// Overrides the layer mask for a state (must contain only known bits).
    pub fn set_mask(&mut self, state: AdaptiveState, mask: AdaptiveMask) -> Result<()> {
        if mask.0 & !AdaptiveMask::ALL != 0 {
            return Err(AudioError::InvalidArgument(
                "adaptive mask has unknown layer bits".into(),
            ));
        }
        self.masks[state.index()] = mask;
        Ok(())
    }

    /// Renders the four aligned layer loops (base, percussion, lead, fx).
    pub fn render_bank(&self, sample_rate: u32) -> Result<AdaptiveBank> {
        self.validate()?;
        if !(8_000..=192_000).contains(&sample_rate) {
            return Err(AudioError::InvalidArgument(format!(
                "adaptive sample rate {sample_rate} must be in 8000..=192000"
            )));
        }
        let reading = synthetic_reading(self.tempo_bpm, self.tonic, self.mode, sample_rate)?;
        let grid = TempoGrid::new(self.tempo_bpm as f64, sample_rate, 0)?;
        let mut buffers: Vec<AudioBuffer> = Vec::with_capacity(4);
        for layer in AdaptiveLayer::ALL {
            let plan = compose_tempo_layers(
                &reading,
                self.style,
                self.seed,
                self.beats,
                layer.layer_mask(),
                None,
            );
            let buffer = render_synced_layers(&plan, &grid)?;
            buffers.push(buffer);
        }
        let loop_frames = buffers.first().map(|b| b.frames()).unwrap_or(0);
        if loop_frames == 0 || buffers.iter().any(|b| b.frames() != loop_frames) {
            return Err(AudioError::Format(
                "adaptive layer loops have inconsistent lengths".into(),
            ));
        }
        let layers: [AudioBuffer; 4] = buffers
            .try_into()
            .map_err(|_| AudioError::Format("adaptive bank expects four layers".into()))?;
        Ok(AdaptiveBank {
            sample_rate,
            tempo_bpm: self.tempo_bpm,
            beats: self.beats,
            loop_frames,
            layers,
        })
    }
}

/// Four synchronized adaptive layer loops (base, percussion, lead, fx).
#[derive(Clone, Debug, PartialEq)]
pub struct AdaptiveBank {
    pub sample_rate: u32,
    pub tempo_bpm: f32,
    pub beats: u32,
    pub loop_frames: usize,
    pub layers: [AudioBuffer; 4],
}

impl AdaptiveBank {
    /// Layer gain used when mixing the adaptive bank.
    pub const fn layer_gain(layer: AdaptiveLayer) -> f32 {
        match layer {
            AdaptiveLayer::Base => 0.85,
            AdaptiveLayer::Percussion => 0.72,
            AdaptiveLayer::Lead => 0.58,
            AdaptiveLayer::Fx => 0.54,
        }
    }

    pub fn layer(&self, layer: AdaptiveLayer) -> &AudioBuffer {
        &self.layers[layer.index()]
    }

    pub fn layer_rms(&self, layer: AdaptiveLayer) -> f32 {
        self.layer(layer).rms()
    }

    /// Sums the layers selected by `mask` with per-layer gains and applies
    /// `Limiter::safe_master` (true-peak and sample-peak <= 0.95).
    pub fn mix(&self, mask: AdaptiveMask) -> Result<AudioBuffer> {
        if mask.0 & !AdaptiveMask::ALL != 0 {
            return Err(AudioError::InvalidArgument(
                "adaptive mask has unknown layer bits".into(),
            ));
        }
        let mut out = vec![0.0_f32; self.loop_frames * 2];
        for layer in mask.layers() {
            let gain = Self::layer_gain(layer);
            let src = self.layer(layer).samples();
            for (dst, &s) in out.iter_mut().zip(src.iter()) {
                *dst += s * gain;
            }
        }
        for v in out.iter_mut() {
            if !v.is_finite() {
                *v = 0.0;
            }
            *v = v.clamp(-4.0, 4.0);
        }
        let raw = AudioBuffer::stereo(self.sample_rate, out)?;
        Limiter::safe_master().process(&raw, 1.0)
    }

    /// Mix for a named state using the score's mask table.
    pub fn mix_for_state(&self, score: &AdaptiveScore, state: AdaptiveState) -> Result<AudioBuffer> {
        self.mix(score.mask_for(state))
    }
}

// ---------------------------------------------------------------------------
// MusicDirector: priority resolution
// ---------------------------------------------------------------------------

/// Ownership priority, ascending: Silence < ShellAmbient < ExternalTrack < Electronika.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum MusicPriority {
    Silence = 0,
    ShellAmbient = 1,
    ExternalTrack = 2,
    Electronika = 3,
}

impl MusicPriority {
    pub const ALL: [Self; 4] = [
        Self::Silence,
        Self::ShellAmbient,
        Self::ExternalTrack,
        Self::Electronika,
    ];

    pub const fn id(self) -> &'static str {
        match self {
            Self::Silence => "silence",
            Self::ShellAmbient => "shell-ambient",
            Self::ExternalTrack => "external-track",
            Self::Electronika => "electronika",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "silence" | "none" => Some(Self::Silence),
            "shell-ambient" | "shell" | "ambient" => Some(Self::ShellAmbient),
            "external-track" | "external" | "track" => Some(Self::ExternalTrack),
            "electronika" | "game" => Some(Self::Electronika),
            _ => None,
        }
    }

    const fn slot(self) -> usize {
        self as usize
    }
}

/// Single priority change event.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DirectorSwitch {
    pub from: MusicPriority,
    pub to: MusicPriority,
}

/// Priority arbiter for background music sources.
///
/// Each source owns a claim (`set_claim`). The resolved owner is the highest
/// active claim, or `Silence`. With `auto_transitions = true` (default) a
/// change is stored as `pending` until [`MusicDirector::commit_pending`] (the
/// host commits on the next beat/bar boundary); with `false` the `current`
/// owner switches immediately.
#[derive(Clone, Debug, PartialEq)]
pub struct MusicDirector {
    claims: [bool; 4],
    current: MusicPriority,
    pending: Option<MusicPriority>,
    auto_transitions: bool,
    switches: u64,
    last_switch: Option<DirectorSwitch>,
}

impl Default for MusicDirector {
    fn default() -> Self {
        Self::new()
    }
}

impl MusicDirector {
    pub fn new() -> Self {
        let mut claims = [false; 4];
        claims[MusicPriority::Silence.slot()] = true;
        Self {
            claims,
            current: MusicPriority::Silence,
            pending: None,
            auto_transitions: true,
            switches: 0,
            last_switch: None,
        }
    }

    pub fn auto_transitions(&self) -> bool {
        self.auto_transitions
    }

    pub fn set_auto_transitions(&mut self, enabled: bool) {
        self.auto_transitions = enabled;
        if !enabled {
            if let Some(target) = self.pending.take() {
                self.apply_switch(target);
            }
        }
    }

    pub fn has_claim(&self, priority: MusicPriority) -> bool {
        self.claims[priority.slot()]
    }

    /// Highest active claim (`Silence` when nothing else is active).
    pub fn resolve(&self) -> MusicPriority {
        for priority in [
            MusicPriority::Electronika,
            MusicPriority::ExternalTrack,
            MusicPriority::ShellAmbient,
        ] {
            if self.claims[priority.slot()] {
                return priority;
            }
        }
        MusicPriority::Silence
    }

    /// Currently active owner (may lag `resolve()` while a swap is pending).
    pub fn current(&self) -> MusicPriority {
        self.current
    }

    pub fn pending(&self) -> Option<MusicPriority> {
        self.pending
    }

    pub fn switches(&self) -> u64 {
        self.switches
    }

    pub fn last_switch(&self) -> Option<DirectorSwitch> {
        self.last_switch
    }

    /// Updates a claim and returns the active owner after this call. For
    /// `Silence`, `active = true` clears all claims and `active = false` is a
    /// no-op (silence is always the fallback).
    pub fn set_claim(&mut self, priority: MusicPriority, active: bool) -> MusicPriority {
        if priority == MusicPriority::Silence {
            if active {
                self.clear_claims();
            }
            return self.current;
        }
        self.claims[priority.slot()] = active;
        let target = self.resolve();
        if target == self.current {
            self.pending = None;
        } else if self.auto_transitions {
            self.pending = Some(target);
        } else {
            self.apply_switch(target);
        }
        self.current
    }

    /// Clears all non-silence claims.
    pub fn clear_claims(&mut self) {
        for priority in [
            MusicPriority::ShellAmbient,
            MusicPriority::ExternalTrack,
            MusicPriority::Electronika,
        ] {
            self.claims[priority.slot()] = false;
        }
        if self.current == MusicPriority::Silence {
            self.pending = None;
        } else if self.auto_transitions {
            self.pending = Some(MusicPriority::Silence);
        } else {
            self.apply_switch(MusicPriority::Silence);
        }
    }

    fn apply_switch(&mut self, target: MusicPriority) {
        if target != self.current {
            let event = DirectorSwitch {
                from: self.current,
                to: target,
            };
            self.current = target;
            self.last_switch = Some(event);
            self.switches = self.switches.saturating_add(1);
        }
        self.pending = None;
    }

    /// Commits a pending owner change (call on a beat/bar boundary). Returns
    /// `Some(switch)` when the current owner actually changed.
    pub fn commit_pending(&mut self) -> Option<DirectorSwitch> {
        let target = self.pending.take()?;
        if target == self.current {
            return None;
        }
        let event = DirectorSwitch {
            from: self.current,
            to: target,
        };
        self.current = target;
        self.last_switch = Some(event);
        self.switches = self.switches.saturating_add(1);
        Some(event)
    }

    /// Recomputes the pending target after claims changed externally.
    pub fn refresh(&mut self) -> Option<MusicPriority> {
        let target = self.resolve();
        if target == self.current {
            self.pending = None;
        } else if self.auto_transitions {
            self.pending = Some(target);
        } else {
            self.apply_switch(target);
        }
        self.pending
    }
}

// ---------------------------------------------------------------------------
// SongSource / PcmSource
// ---------------------------------------------------------------------------

/// PCM stream format.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PcmFormat {
    pub sample_rate: u32,
    pub channels: u16,
}

impl PcmFormat {
    pub fn new(sample_rate: u32, channels: u16) -> Result<Self> {
        if !(8_000..=192_000).contains(&sample_rate) {
            return Err(AudioError::InvalidArgument(format!(
                "PCM sample rate {sample_rate} must be in 8000..=192000"
            )));
        }
        if !(1..=2).contains(&channels) {
            return Err(AudioError::InvalidArgument(format!(
                "PCM channels {channels} must be 1 or 2"
            )));
        }
        Ok(Self {
            sample_rate,
            channels,
        })
    }
}

/// Host-provided streaming PCM chunk source.
pub trait PcmSource {
    fn format(&self) -> PcmFormat;
    /// Reads up to `max_frames` interleaved frames; an empty Vec means EOF.
    fn read(&mut self, max_frames: usize) -> Result<Vec<f32>>;
}

/// Descriptor of a source without PCM (game scene, Electronika theme, radio).
#[derive(Clone, Debug, PartialEq)]
pub struct SongDescriptor {
    pub id: String,
    pub kind: String,
    pub duration_seconds: Option<f32>,
    pub bpm: Option<f32>,
}

/// File reference; actual decoding is done by the host.
#[derive(Clone, Debug, PartialEq)]
pub struct SongFileRef {
    pub path: String,
    pub format: String,
    pub size_bytes: Option<u64>,
}

/// Stream reference; a host [`PcmSource`] supplies the PCM chunks.
#[derive(Clone, Debug, PartialEq)]
pub struct SongStreamRef {
    pub id: String,
    pub format: PcmFormat,
    pub estimated_frames: Option<u64>,
}

/// Unified song input for future providers.
#[derive(Clone, Debug, PartialEq)]
pub enum SongSource {
    Descriptor(SongDescriptor),
    Buffer { name: String, buffer: AudioBuffer },
    File(SongFileRef),
    Stream(SongStreamRef),
}

impl SongSource {
    pub fn descriptor(
        id: &str,
        kind: &str,
        duration_seconds: Option<f32>,
        bpm: Option<f32>,
    ) -> Result<Self> {
        let id = id.trim();
        let kind = kind.trim();
        if id.is_empty() || id.len() > 128 {
            return Err(AudioError::InvalidArgument(
                "descriptor id must be 1..=128 bytes".into(),
            ));
        }
        if kind.is_empty() || kind.len() > 64 {
            return Err(AudioError::InvalidArgument(
                "descriptor kind must be 1..=64 bytes".into(),
            ));
        }
        if let Some(d) = duration_seconds {
            if !d.is_finite() || d < 0.0 || d > 86_400.0 {
                return Err(AudioError::InvalidArgument(
                    "descriptor duration must be finite and in 0..=86400".into(),
                ));
            }
        }
        if let Some(b) = bpm {
            if !b.is_finite() || !(40.0..=240.0).contains(&b) {
                return Err(AudioError::InvalidArgument(
                    "descriptor bpm must be in 40..=240".into(),
                ));
            }
        }
        Ok(Self::Descriptor(SongDescriptor {
            id: id.to_string(),
            kind: kind.to_string(),
            duration_seconds,
            bpm,
        }))
    }

    pub fn buffer(name: &str, buffer: AudioBuffer) -> Result<Self> {
        if buffer.is_empty() {
            return Err(AudioError::InvalidArgument(
                "song buffer source is empty".into(),
            ));
        }
        let name = name.trim();
        if name.len() > 256 {
            return Err(AudioError::InvalidArgument(
                "song buffer name must be at most 256 bytes".into(),
            ));
        }
        Ok(Self::Buffer {
            name: if name.is_empty() { "buffer".into() } else { name.to_string() },
            buffer,
        })
    }

    pub fn file(path: &str, format: &str, size_bytes: Option<u64>) -> Result<Self> {
        let path = path.trim();
        if path.is_empty() || path.len() > 1024 || path.contains('\0') {
            return Err(AudioError::InvalidArgument(
                "song file path must be 1..=1024 bytes without NUL".into(),
            ));
        }
        let format = match format.trim().to_ascii_lowercase().as_str() {
            "" | "wav" => "wav",
            "flac" => "flac",
            "mp3" => "mp3",
            "mid" | "midi" => "midi",
            other => {
                return Err(AudioError::Unsupported(format!(
                    "song file format {other} is not wav/flac/mp3/midi"
                )))
            }
        };
        Ok(Self::File(SongFileRef {
            path: path.to_string(),
            format: format.to_string(),
            size_bytes,
        }))
    }

    pub fn stream(id: &str, format: PcmFormat, estimated_frames: Option<u64>) -> Result<Self> {
        let id = id.trim();
        if id.is_empty() || id.len() > 128 {
            return Err(AudioError::InvalidArgument(
                "stream id must be 1..=128 bytes".into(),
            ));
        }
        Ok(Self::Stream(SongStreamRef {
            id: id.to_string(),
            format,
            estimated_frames,
        }))
    }

    pub fn kind(&self) -> &'static str {
        match self {
            Self::Descriptor(_) => "descriptor",
            Self::Buffer { .. } => "buffer",
            Self::File(_) => "file",
            Self::Stream(_) => "stream",
        }
    }

    pub fn validate(&self) -> Result<()> {
        match self {
            Self::Descriptor(d) => {
                Self::descriptor(&d.id, &d.kind, d.duration_seconds, d.bpm).map(|_| ())
            }
            Self::Buffer { name, buffer } => {
                if name.len() > 256 {
                    return Err(AudioError::InvalidArgument(
                        "song buffer name must be at most 256 bytes".into(),
                    ));
                }
                if buffer.is_empty() {
                    return Err(AudioError::InvalidArgument(
                        "song buffer source is empty".into(),
                    ));
                }
                Ok(())
            }
            Self::File(f) => Self::file(&f.path, &f.format, f.size_bytes).map(|_| ()),
            Self::Stream(s) => {
                PcmFormat::new(s.format.sample_rate, s.format.channels)?;
                Self::stream(&s.id, s.format, s.estimated_frames).map(|_| ())
            }
        }
    }

    pub fn buffer_ref(&self) -> Option<&AudioBuffer> {
        match self {
            Self::Buffer { buffer, .. } => Some(buffer),
            _ => None,
        }
    }
}

// ---------------------------------------------------------------------------
// Beat-synced transition stems
// ---------------------------------------------------------------------------

/// Renders an original beat-synced transition stem for `spec` at `tempo_bpm`.
///
/// Duration is exactly `round(beats · 60 / tempo · sample_rate)` frames
/// (clamped to at least 64 frames), stereo 48 kHz-compatible, deterministic,
/// scaled by `spec.gain` and mastered with `Limiter::safe_master`.
pub fn render_transition_stem(
    spec: &TransitionSpec,
    tempo_bpm: f32,
    sample_rate: u32,
) -> Result<AudioBuffer> {
    if !spec.beats_is_valid() {
        return Err(AudioError::InvalidArgument(format!(
            "transition beats {} must be in 1..=32",
            spec.beats
        )));
    }
    if !tempo_bpm.is_finite() || !(40.0..=240.0).contains(&tempo_bpm) {
        return Err(AudioError::InvalidArgument(format!(
            "transition tempo {tempo_bpm} must be in 40..=240"
        )));
    }
    if !(8_000..=192_000).contains(&sample_rate) {
        return Err(AudioError::InvalidArgument(format!(
            "transition sample rate {sample_rate} must be in 8000..=192000"
        )));
    }
    if !spec.gain.is_finite() || !(0.0..=2.0).contains(&spec.gain) {
        return Err(AudioError::InvalidArgument(format!(
            "transition gain {} must be in 0..=2",
            spec.gain
        )));
    }
    let sr_f = sample_rate as f64;
    let dur_s = spec.beats as f64 * 60.0 / tempo_bpm as f64;
    let frames = ((dur_s * sr_f).round() as usize).max(64);
    let mut out = vec![0.0_f32; frames * 2];
    let seed = 0x5452_414E_5349_5449_u64
        ^ (spec.kind.id().len() as u64) << 24
        ^ (spec.beats as u64) << 8
        ^ (tempo_bpm.to_bits() as u64);
    let mut rng = StemRng(seed);
    let gain = spec.gain as f64;
    // Simple state-variable low-pass state for noise-based kinds.
    let mut lp_state = 0.0_f64;
    let mut lp2_state = 0.0_f64;
    for i in 0..frames {
        let t = i as f64 / sr_f;
        let u = i as f64 / frames as f64; // 0..1
        let (mut l, mut r) = (0.0_f64, 0.0_f64);
        let noise_l = rng.bipolar();
        let noise_r = rng.bipolar();
        match spec.kind {
            TransitionKind::BuildUp => {
                // Rising noise wash + pitch sweep (110 → 440 Hz) + ramped level.
                let cutoff = (0.02 + 0.35 * u * u).min(0.9);
                lp_state += cutoff * (noise_l - lp_state);
                lp2_state += cutoff * (noise_r - lp2_state);
                let freq = 110.0 * 2.0_f64.powf(2.0 * u);
                let phase = std::f64::consts::TAU * freq * t;
                let env = u.powf(2.2);
                l = (lp_state * 0.55 + phase.sin() * 0.45) * env;
                r = (lp2_state * 0.55 + (phase + 0.7).sin() * 0.45) * env;
            }
            TransitionKind::Riser => {
                // High-passed noise sweep + high sine, opening stereo image.
                let cutoff = (0.05 + 0.45 * u).min(0.95);
                lp_state += cutoff * (noise_l - lp_state);
                lp2_state += cutoff * (noise_r - lp2_state);
                let hp_l = noise_l - lp_state;
                let hp_r = noise_r - lp2_state;
                let freq = 220.0 * 2.0_f64.powf(1.5 * u);
                let phase = std::f64::consts::TAU * freq * t;
                let env = u.powf(1.5);
                l = (hp_l * 0.65 + phase.sin() * 0.30) * env;
                r = (hp_r * 0.65 + (phase + 0.9).sin() * 0.30) * env;
            }
            TransitionKind::Fill => {
                // Accelerating snare/tom roll: 8 hits over the stem, last 4 at 16ths.
                let hit_pos = u * 8.0;
                let hit_idx = hit_pos.floor() as u64;
                let local = (hit_pos - hit_idx as f64) * (dur_s / 8.0);
                let spacing = dur_s / 8.0;
                let atk = 0.002_f64;
                let decay = if hit_idx >= 4 { 0.035 } else { 0.065 };
                let env = if local < atk {
                    local / atk
                } else {
                    (-(local - atk) / decay).exp()
                } * if hit_idx >= 4 { 0.85 } else { 0.6 };
                let pan: f64 = if hit_idx % 2 == 0 { -0.35 } else { 0.35 };
                let (pl, pr) = (
                    ((pan + 1.0) * 0.5).sqrt(),
                    ((1.0 - pan) * 0.5).sqrt(),
                );
                let f = 170.0 + 40.0 * (hit_idx as f64);
                let body = (std::f64::consts::TAU * f * local).sin() * 0.55;
                let noise = noise_l * 0.55;
                let v = (body + noise) * env;
                l = v * pl * 0.9;
                r = v * pr * 0.9;
                let _ = spacing;
            }
            TransitionKind::Drop => {
                // Impact at downbeat: pitch-dropping sub + noise burst + tail.
                let env = (-t / 0.45).exp();
                let burst = (-t / 0.06).exp();
                let freq = 42.0 + 88.0 * (-t / 0.18).exp();
                let phase = std::f64::consts::TAU * freq * t;
                let sub = phase.sin() * 0.75 * env;
                let click = noise_l * 0.35 * burst;
                let tail_l = noise_l * 0.08 * (-t / 0.30).exp();
                let tail_r = noise_r * 0.08 * (-t / 0.30).exp();
                l = sub + click + tail_l;
                r = sub + click * 0.85 + tail_r;
            }
            TransitionKind::Crossfade => {
                // Equal-power whoosh: smoothed rising/falling noise swell.
                let env = (std::f64::consts::PI * u).sin().powf(1.2);
                let cutoff = 0.06 + 0.12 * env;
                lp_state += cutoff * (noise_l - lp_state);
                lp2_state += cutoff * (noise_r - lp2_state);
                l = lp_state * env * 0.9;
                r = lp2_state * env * 0.9;
            }
        }
        if !l.is_finite() {
            l = 0.0;
        }
        if !r.is_finite() {
            r = 0.0;
        }
        out[i * 2] = (l * gain).clamp(-4.0, 4.0) as f32;
        out[i * 2 + 1] = (r * gain).clamp(-4.0, 4.0) as f32;
    }
    let raw = AudioBuffer::stereo(sample_rate, out)?;
    Limiter::safe_master().process(&raw, 1.0)
}

impl TransitionSpec {
    /// True when `beats` is within the supported `1..=32` range.
    pub fn beats_is_valid(&self) -> bool {
        (1..=32).contains(&self.beats)
    }
}

#[derive(Clone, Copy)]
struct StemRng(u64);

impl StemRng {
    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        self.0 ^ (self.0 >> 29)
    }

    fn bipolar(&mut self) -> f64 {
        let u = (self.next() >> 40) as f64 / (1u64 << 24) as f64;
        u * 2.0 - 1.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::music::{Quantize, SyncSpec, TransitionSpec};
    use crate::tempo::TempoReaderConfig;

    #[test]
    fn adaptive_masks_and_validation_cover_all_states() {
        let score = AdaptiveScore::neutral(SongStyleId::Ocean, 42).unwrap();
        score.validate().unwrap();
        assert_eq!(score.beats, 16);
        assert!(!AdaptiveScore::new(SongStyleId::Ocean, 1, 10.0, 0, SongMode::Ionian).is_ok());
        assert!(AdaptiveScore::new(SongStyleId::Ocean, 1, 120.0, 12, SongMode::Ionian).is_err());
        let mut bad = score.clone();
        bad.beats = 6;
        assert!(bad.validate().is_err());
        bad.beats = 16;
        bad.set_beats(8).unwrap();
        assert_eq!(bad.beats, 8);
        assert!(bad.set_beats(3).is_err());
        assert!(bad.set_mask(AdaptiveState::Menu, AdaptiveMask(0x80)).is_err());

        // State masks: distinct mapping with base always present.
        let mut seen = std::collections::BTreeSet::new();
        for state in AdaptiveState::ALL {
            let mask = score.mask_for(state);
            assert!(mask.contains(AdaptiveLayer::Base), "{state:?} must keep base");
            assert!(seen.insert(mask.0), "masks must be distinct");
            assert_eq!(AdaptiveState::parse(state.id()), Some(state));
        }
        assert_eq!(score.mask_for(AdaptiveState::Menu), AdaptiveMask::base());
        assert_eq!(
            score.mask_for(AdaptiveState::Game),
            AdaptiveMask::base()
                .with(AdaptiveLayer::Percussion)
                .with(AdaptiveLayer::Lead)
        );
        assert_eq!(score.mask_for(AdaptiveState::Notification), AdaptiveMask::all());
        assert_eq!(AdaptiveMask::parse("base,lead").unwrap().0, 1 | 4);
        assert_eq!(AdaptiveMask::parse("game").unwrap().0, 1 | 2 | 4);
        assert_eq!(AdaptiveMask::parse("all").unwrap(), AdaptiveMask::all());
        assert!(AdaptiveMask::parse("bogus").is_none());
        assert_eq!(AdaptiveState::parse("loading"), Some(AdaptiveState::Loading));
    }

    #[test]
    fn adaptive_score_from_reading_and_octave_lock() {
        let reading = synthetic_reading(128.4, 9, SongMode::Aeolian, 48_000).unwrap();
        let score = AdaptiveScore::from_reading(&reading, SongStyleId::Racer, 7, OctaveLock::Auto).unwrap();
        assert!((score.tempo_bpm - 128.4).abs() < 1e-4);
        assert_eq!(score.tonic, 9);
        assert_eq!(score.mode, SongMode::Aeolian);
        let half = AdaptiveScore::from_reading(&reading, SongStyleId::Racer, 7, OctaveLock::Half).unwrap();
        assert!((half.tempo_bpm - 64.2).abs() < 1e-3);
        assert!(synthetic_reading(10.0, 0, SongMode::Ionian, 48_000).is_err());
        assert!(synthetic_reading(120.0, 12, SongMode::Ionian, 48_000).is_err());
    }

    #[test]
    fn adaptive_bank_renders_aligned_layers_and_state_mixes() {
        let mut score = AdaptiveScore::new(SongStyleId::Racer, 1234, 128.0, 9, SongMode::Aeolian).unwrap();
        score.set_beats(8).unwrap();
        let bank = score.render_bank(48_000).unwrap();
        assert_eq!(bank.layers.len(), 4);
        assert_eq!(bank.loop_frames, (8.0_f64 * 60.0 / 128.0 * 48_000.0).round() as usize);
        for layer in AdaptiveLayer::ALL {
            let buf = bank.layer(layer);
            assert_eq!(buf.frames(), bank.loop_frames, "{layer:?} length");
            assert_eq!(buf.channels(), 2);
            assert!(buf.samples().iter().all(|s| s.is_finite()));
            assert!(buf.rms() > 0.002, "{layer:?} silent: {}", buf.rms());
            assert!(buf.peak() <= 0.9501);
        }
        let menu = bank.mix_for_state(&score, AdaptiveState::Menu).unwrap();
        let game = bank.mix_for_state(&score, AdaptiveState::Game).unwrap();
        let idle = bank.mix_for_state(&score, AdaptiveState::Idle).unwrap();
        assert_eq!(menu.frames(), bank.loop_frames);
        for mix in [&menu, &game, &idle] {
            assert!(mix.samples().iter().all(|s| s.is_finite()));
            assert!(mix.peak() <= 0.9501, "mix peak {}", mix.peak());
            assert!(crate::quality::true_peak_4x(mix) <= 0.9501);
            assert!(mix.rms() > 0.005);
        }
        assert_ne!(menu.samples(), game.samples());
        assert_ne!(menu.samples(), idle.samples());
        assert!(game.rms() > menu.rms(), "game mix should be denser than menu");
        // Empty mask → silence; determinism.
        let silent = bank.mix(AdaptiveMask::empty()).unwrap();
        assert_eq!(silent.rms(), 0.0);
        let score2 = score.clone();
        let bank2 = score2.render_bank(48_000).unwrap();
        assert_eq!(bank, bank2);
        let mut other = score.clone();
        other.seed = 4321;
        let bank3 = other.render_bank(48_000).unwrap();
        assert_ne!(bank.layer(AdaptiveLayer::Base).samples(), bank3.layer(AdaptiveLayer::Base).samples());
        // 8 s at 48 kHz is still valid; bad rate rejected.
        assert!(score.render_bank(4_000).is_err());
    }

    #[test]
    fn director_priorities_and_pending_switches() {
        let mut d = MusicDirector::new();
        assert_eq!(d.current(), MusicPriority::Silence);
        assert_eq!(d.resolve(), MusicPriority::Silence);
        assert!(d.has_claim(MusicPriority::Silence));

        // With auto transitions (default) changes become pending until commit.
        d.set_claim(MusicPriority::ShellAmbient, true);
        assert_eq!(d.resolve(), MusicPriority::ShellAmbient);
        assert_eq!(d.current(), MusicPriority::Silence);
        assert_eq!(d.pending(), Some(MusicPriority::ShellAmbient));
        let sw = d.commit_pending().unwrap();
        assert_eq!((sw.from, sw.to), (MusicPriority::Silence, MusicPriority::ShellAmbient));
        assert_eq!(d.current(), MusicPriority::ShellAmbient);
        assert_eq!(d.switches(), 1);
        assert!(d.commit_pending().is_none());

        // Higher claims pre-empt; releasing falls back to the next claim.
        d.set_claim(MusicPriority::ExternalTrack, true);
        assert_eq!(d.resolve(), MusicPriority::ExternalTrack);
        d.commit_pending().unwrap();
        assert_eq!(d.current(), MusicPriority::ExternalTrack);
        d.set_claim(MusicPriority::Electronika, true);
        assert_eq!(d.resolve(), MusicPriority::Electronika);
        d.commit_pending().unwrap();
        assert_eq!(d.current(), MusicPriority::Electronika);
        d.set_claim(MusicPriority::Electronika, false);
        assert_eq!(d.resolve(), MusicPriority::ExternalTrack);
        d.commit_pending().unwrap();
        assert_eq!(d.current(), MusicPriority::ExternalTrack);
        d.set_claim(MusicPriority::ExternalTrack, false);
        d.commit_pending().unwrap();
        assert_eq!(d.current(), MusicPriority::ShellAmbient);
        d.set_claim(MusicPriority::ShellAmbient, false);
        d.commit_pending().unwrap();
        assert_eq!(d.current(), MusicPriority::Silence);
        assert_eq!(d.last_switch().unwrap().to, MusicPriority::Silence);

        // Priority ordering matches the documented chain.
        assert!(MusicPriority::Electronika > MusicPriority::ExternalTrack);
        assert!(MusicPriority::ExternalTrack > MusicPriority::ShellAmbient);
        assert!(MusicPriority::ShellAmbient > MusicPriority::Silence);
        assert_eq!(MusicPriority::parse("external"), Some(MusicPriority::ExternalTrack));
        assert_eq!(MusicPriority::parse("ambient"), Some(MusicPriority::ShellAmbient));
        assert_eq!(MusicPriority::parse("nope"), None);
    }

    #[test]
    fn director_immediate_mode_and_silence_claim() {
        let mut d = MusicDirector::new();
        d.set_auto_transitions(false);
        d.set_claim(MusicPriority::ExternalTrack, true);
        assert_eq!(d.current(), MusicPriority::ExternalTrack);
        assert_eq!(d.pending(), None);
        assert_eq!(d.switches(), 1);
        d.set_claim(MusicPriority::Electronika, true);
        assert_eq!(d.current(), MusicPriority::Electronika);
        d.set_claim(MusicPriority::Silence, true);
        assert_eq!(d.current(), MusicPriority::Silence);
        assert!(!d.has_claim(MusicPriority::Electronika));
        assert!(!d.has_claim(MusicPriority::ExternalTrack));
        assert_eq!(d.switches(), 3);
        // Turning auto transitions off commits a pending switch.
        let mut d = MusicDirector::new();
        d.set_claim(MusicPriority::ShellAmbient, true);
        assert!(d.pending().is_some());
        d.set_auto_transitions(false);
        assert_eq!(d.current(), MusicPriority::ShellAmbient);
        assert_eq!(d.pending(), None);
    }

    #[test]
    fn song_source_variants_validate() {
        let buf = AudioBuffer::mono(48_000, vec![0.1; 480]).unwrap();
        let d = SongSource::descriptor("song-ocean", "electronika-theme", Some(60.0), Some(88.0)).unwrap();
        assert_eq!(d.kind(), "descriptor");
        d.validate().unwrap();
        assert!(d.buffer_ref().is_none());
        let b = SongSource::buffer("loaded.wav", buf.clone()).unwrap();
        assert_eq!(b.kind(), "buffer");
        assert_eq!(b.buffer_ref(), Some(&buf));
        b.validate().unwrap();
        let f = SongSource::file(r"C:\Music\track.flac", "flac", Some(1234)).unwrap();
        assert_eq!(f.kind(), "file");
        f.validate().unwrap();
        let fmt = PcmFormat::new(48_000, 2).unwrap();
        let s = SongSource::stream("radio-1", fmt, Some(96_000)).unwrap();
        assert_eq!(s.kind(), "stream");
        s.validate().unwrap();
        assert_eq!(SONG_SOURCE_SCHEMA, "dsm.audio.song_source.v1");

        assert!(SongSource::descriptor("", "k", None, None).is_err());
        assert!(SongSource::descriptor("id", "k", Some(-1.0), None).is_err());
        assert!(SongSource::descriptor("id", "k", None, Some(10.0)).is_err());
        assert!(SongSource::buffer("x", AudioBuffer::mono(48_000, vec![]).unwrap()).is_err());
        assert!(SongSource::file("", "wav", None).is_err());
        assert!(SongSource::file("x.ogg", "ogg", None).is_err());
        assert!(PcmFormat::new(48_000, 3).is_err());
        assert!(PcmFormat::new(100, 1).is_err());
        assert!(SongSource::stream("", fmt, None).is_err());
        // Invalid stored variants fail validate().
        let bad = SongSource::Descriptor(SongDescriptor { id: "".into(), kind: "k".into(), duration_seconds: None, bpm: None });
        assert!(bad.validate().is_err());
    }

    struct TestStream {
        fmt: PcmFormat,
        frames: usize,
        pos: usize,
    }
    impl PcmSource for TestStream {
        fn format(&self) -> PcmFormat {
            self.fmt
        }
        fn read(&mut self, max_frames: usize) -> Result<Vec<f32>> {
            let take = max_frames.min(self.frames - self.pos);
            let mut out = vec![0.25; take * self.fmt.channels as usize];
            self.pos += take;
            if take == 0 {
                out.clear();
            }
            Ok(out)
        }
    }

    #[test]
    fn pcm_source_trait_reads_chunks_until_eof() {
        let fmt = PcmFormat::new(48_000, 2).unwrap();
        let mut src = TestStream { fmt, frames: 5, pos: 0 };
        assert_eq!(src.format(), fmt);
        let a = src.read(3).unwrap();
        assert_eq!(a.len(), 6);
        let b = src.read(3).unwrap();
        assert_eq!(b.len(), 4);
        assert!(src.read(3).unwrap().is_empty());
    }

    #[test]
    fn transition_stems_are_beat_exact_safe_and_distinct() {
        let tempo = 128.4_f32;
        let sr = 48_000_u32;
        let mut stems = Vec::new();
        for kind in [
            TransitionKind::BuildUp,
            TransitionKind::Riser,
            TransitionKind::Fill,
            TransitionKind::Drop,
            TransitionKind::Crossfade,
        ] {
            let spec = TransitionSpec { kind, beats: 4, quantize: Quantize::Bar, target: None, gain: 0.5 };
            let stem = render_transition_stem(&spec, tempo, sr).unwrap();
            let expected = (4.0_f32 * 60.0 / tempo * sr as f32).round() as usize;
            assert_eq!(stem.frames(), expected, "{kind:?} length");
            assert_eq!(stem.channels(), 2);
            assert!(stem.samples().iter().all(|s| s.is_finite()));
            assert!(stem.rms() > 0.002, "{kind:?} too quiet: {}", stem.rms());
            assert!(stem.peak() <= 0.9501, "{kind:?} peak {}", stem.peak());
            assert!(crate::quality::true_peak_4x(&stem) <= 0.9501);
            let again = render_transition_stem(&spec, tempo, sr).unwrap();
            assert_eq!(stem.samples(), again.samples());
            stems.push(stem);
        }
        for i in 0..stems.len() {
            for j in i + 1..stems.len() {
                assert_ne!(stems[i].samples(), stems[j].samples(), "transition kinds must differ");
            }
        }
        let bad_spec = TransitionSpec { kind: TransitionKind::Riser, beats: 0, quantize: Quantize::Bar, target: None, gain: 0.5 };
        assert!(render_transition_stem(&bad_spec, 120.0, sr).is_err());
        let too_loud = TransitionSpec { kind: TransitionKind::Drop, beats: 4, quantize: Quantize::Bar, target: None, gain: 5.0 };
        assert!(render_transition_stem(&too_loud, 120.0, sr).is_err());
        assert!(render_transition_stem(&TransitionSpec::new(TransitionKind::Fill), 10.0, sr).is_err());
    }

    #[test]
    fn transition_scheduling_against_reading_uses_quantize() {
        let reading = synthetic_reading(120.0, 0, SongMode::Ionian, 48_000).unwrap();
        let spec = TransitionSpec { kind: TransitionKind::Riser, beats: 4, quantize: Quantize::Bar, target: None, gain: 0.5 };
        let scheduled = crate::music::schedule_transition(&reading, &spec);
        assert_eq!(scheduled.kind, TransitionKind::Riser);
        assert_eq!(scheduled.beats, 4);
        assert_eq!(scheduled.wait_beats, 0.0);
        assert_eq!(scheduled.wait_ms, 0.0);
        let sync = SyncSpec::from_reading(&reading, crate::music::TempoLockMode::Follow, OctaveLock::Auto, crate::music::PhaseAlign::Downbeat, Quantize::Bar);
        assert!((sync.tempo - 120.0).abs() < 1e-4);
        let _ = TempoReaderConfig::for_rate(48_000);
    }
}
