//! Generative Song Engine (SUNO-inspired) — original, distinct game songs.
//!
//! Earlier «Электроника» themes were short hand-written chiptune loops that
//! shared one lead/bass/pad timbre and one drum style, so all four cartridges
//! sounded alike. This module adds a small, deterministic **song generator**
//! modelled on the pipeline of text-to-music systems (SUNO-like), reduced to
//! what a zero-dependency Rust core can do offline:
//!
//! 1. **Style prompt / conditioning** — a [`SongStyleId`] genre profile (BPM,
//!    key, mode, energy/brightness/density, tags, form, orchestration) plus
//!    optional [`StyleCard`] statistics learned from a reference recording
//!    (tempo, chroma, brightness, onset density, intensity curve, build
//!    index). [`StyleModel::train`] blends both into a numeric style vector
//!    (the analogue of a text embedding) that conditions every later step.
//! 2. **Song form planner** — Intro / Verse / Chorus / Bridge / Break / Outro
//!    sections with an energy arc; every section activates a different subset
//!    of the orchestra and a different groove.
//! 3. **Harmony model** — per-section chord progressions sampled from a
//!    style/mode-specific progression corpus (sevenths, ninths, sus/add9
//!    colours; e.g. Dorian funk i7–IV7, Lydian maj9 dream progressions).
//! 4. **Melody model** — motifs are *sampled*, not tabulated: rhythm cells
//!    (per style and role) + a weighted Markov walk over scale degrees whose
//!    step-transition prior, chord-tone landing rules, range and chroma
//!    weights come from the trained [`StyleModel`]; motifs are then developed
//!    with transforms (transpose, invert, retrograde, ornament, thin, octave).
//! 5. **Arranger & mix** — each style has its own orchestration from the 32
//!    factory sections, its own bass engine, arpeggio/groove/drum engine and
//!    FX layers (reverse-cymbal swells, taiko/timpani impacts, bells).
//!
//! Everything is deterministic in the brief seed and rendered through the
//! existing [`crate::orchestra`] synth (64 factory timbres + synthesized drum
//! kit + hall reverb + safe-master limiter). No samples, no network, no
//! third-party material; learned cards contribute only statistics.

use crate::buffer::AudioBuffer;
use crate::error::{AudioError, Result};
use crate::learn::StyleCard;
use crate::limiter::Limiter;
use crate::orchestra::{
    orchestra_plan_frames, render_orchestra, OrchestraNote, OrchestraPart, OrchestraScore,
    OrchestraStats,
};

/// Schema id of the song metadata.
pub const SONG_SCHEMA: &str = "dsm.song.v1";
/// Maximum length of a generated song (matches the orchestra grid).
pub const SONG_MAX_BARS: u16 = 32;

// ---------------------------------------------------------------------------
// Style ids, modes and section roles
// ---------------------------------------------------------------------------

/// The four built-in generative song styles (one per default cartridge).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SongStyleId {
    /// Synthwave / outrun racer.
    Racer,
    /// Cartoon polka / comedy chase.
    Toon,
    /// Disco-funk kitchen groove.
    Kitchen,
    /// Cinematic ocean ambient.
    Ocean,
}

impl SongStyleId {
    /// All styles in display order.
    pub const ALL: [Self; 4] = [Self::Racer, Self::Toon, Self::Kitchen, Self::Ocean];

    /// Stable theme id used by the Electronika planner.
    pub const fn id(self) -> &'static str {
        match self {
            Self::Racer => "song-racer",
            Self::Toon => "song-toon",
            Self::Kitchen => "song-kitchen",
            Self::Ocean => "song-ocean",
        }
    }

    /// Short key (`racer`, `toon`, `kitchen`, `ocean`).
    pub const fn key(self) -> &'static str {
        match self {
            Self::Racer => "racer",
            Self::Toon => "toon",
            Self::Kitchen => "kitchen",
            Self::Ocean => "ocean",
        }
    }

    /// Parses `song-<key>` or `<key>`.
    pub fn parse(value: &str) -> Option<Self> {
        let v = value.trim().to_ascii_lowercase();
        let key = v.strip_prefix("song-").unwrap_or(&v);
        match key {
            "racer" => Some(Self::Racer),
            "toon" => Some(Self::Toon),
            "kitchen" => Some(Self::Kitchen),
            "ocean" => Some(Self::Ocean),
            _ => None,
        }
    }

    /// Russian title shown in the planner/UI.
    pub const fn title_ru(self) -> &'static str {
        match self {
            Self::Racer => "Неоновый рейсер · Synthwave",
            Self::Toon => "Погоня в мультике · Toon-Polka",
            Self::Kitchen => "Фанк-кухня · Disco-Funk",
            Self::Ocean => "Шёпот океана · Cinematic Ambient",
        }
    }

    /// English title.
    pub const fn title_en(self) -> &'static str {
        match self {
            Self::Racer => "Neon Racer · Synthwave",
            Self::Toon => "Toon Chase · Cartoon Polka",
            Self::Kitchen => "Funky Kitchen · Disco-Funk",
            Self::Ocean => "Ocean Whisper · Cinematic Ambient",
        }
    }

    /// Genre label (Russian).
    pub const fn genre_ru(self) -> &'static str {
        match self {
            Self::Racer => "synthwave / outrun",
            Self::Toon => "cartoon polka / comedy",
            Self::Kitchen => "disco-funk",
            Self::Ocean => "cinematic ambient",
        }
    }

    /// English style-prompt tags (the analogue of a SUNO style prompt).
    pub const fn tags(self) -> &'static [&'static str] {
        match self {
            Self::Racer => &["synthwave", "outrun", "neon", "driving", "analog-pad", "square-lead"],
            Self::Toon => &["cartoon-polka", "bouncy", "clarinet", "tuba-bass", "playful", "chase"],
            Self::Kitchen => &["disco-funk", "dorian", "brass-stabs", "slap-bass", "four-on-floor"],
            Self::Ocean => &["cinematic-ambient", "lydian", "warm-pad", "choir", "dreamy", "slow"],
        }
    }
}

/// Heptatonic modes used by the song engine.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SongMode {
    /// Major (Ionian).
    Ionian,
    /// Dorian (minor with a raised sixth).
    Dorian,
    /// Phrygian (minor with a lowered second).
    Phrygian,
    /// Lydian (major with a raised fourth).
    Lydian,
    /// Natural minor (Aeolian).
    Aeolian,
}

impl SongMode {
    /// All modes.
    pub const ALL: [Self; 5] = [Self::Ionian, Self::Dorian, Self::Phrygian, Self::Lydian, Self::Aeolian];

    /// Stable id.
    pub const fn id(self) -> &'static str {
        match self {
            Self::Ionian => "ionian",
            Self::Dorian => "dorian",
            Self::Phrygian => "phrygian",
            Self::Lydian => "lydian",
            Self::Aeolian => "aeolian",
        }
    }

    /// Russian scale label.
    pub const fn label_ru(self) -> &'static str {
        match self {
            Self::Ionian => "мажор (ионийский)",
            Self::Dorian => "дорийский",
            Self::Phrygian => "фригийский",
            Self::Lydian => "лидийский",
            Self::Aeolian => "натуральный минор",
        }
    }

    /// Semitone intervals of the seven scale degrees.
    pub const fn intervals(self) -> [u8; 7] {
        match self {
            Self::Ionian => [0, 2, 4, 5, 7, 9, 11],
            Self::Dorian => [0, 2, 3, 5, 7, 9, 10],
            Self::Phrygian => [0, 1, 3, 5, 7, 8, 10],
            Self::Lydian => [0, 2, 4, 6, 7, 9, 11],
            Self::Aeolian => [0, 2, 3, 5, 7, 8, 10],
        }
    }

    /// Parses a mode id.
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "ionian" | "major" => Some(Self::Ionian),
            "dorian" => Some(Self::Dorian),
            "phrygian" => Some(Self::Phrygian),
            "lydian" => Some(Self::Lydian),
            "aeolian" | "minor" | "natural-minor" => Some(Self::Aeolian),
            _ => None,
        }
    }
}

/// Role of a song section in the form.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SectionRole {
    Intro,
    Verse,
    Chorus,
    Bridge,
    Break,
    Outro,
}

impl SectionRole {
    /// Stable id.
    pub const fn id(self) -> &'static str {
        match self {
            Self::Intro => "intro",
            Self::Verse => "verse",
            Self::Chorus => "chorus",
            Self::Bridge => "bridge",
            Self::Break => "break",
            Self::Outro => "outro",
        }
    }

    /// Russian label.
    pub const fn label_ru(self) -> &'static str {
        match self {
            Self::Intro => "Интро",
            Self::Verse => "Куплет",
            Self::Chorus => "Припев",
            Self::Bridge => "Бридж",
            Self::Break => "Брейк",
            Self::Outro => "Аутро",
        }
    }

    /// English label.
    pub const fn label_en(self) -> &'static str {
        match self {
            Self::Intro => "Intro",
            Self::Verse => "Verse",
            Self::Chorus => "Chorus",
            Self::Bridge => "Bridge",
            Self::Break => "Break",
            Self::Outro => "Outro",
        }
    }
}

/// One section slot of a style's default form.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SectionTpl {
    pub role: SectionRole,
    pub bars: u16,
}

const FORM_RACER: &[SectionTpl] = &[
    SectionTpl { role: SectionRole::Intro, bars: 2 },
    SectionTpl { role: SectionRole::Verse, bars: 4 },
    SectionTpl { role: SectionRole::Chorus, bars: 4 },
    SectionTpl { role: SectionRole::Verse, bars: 4 },
    SectionTpl { role: SectionRole::Bridge, bars: 2 },
    SectionTpl { role: SectionRole::Chorus, bars: 4 },
    SectionTpl { role: SectionRole::Outro, bars: 2 },
];

const FORM_TOON: &[SectionTpl] = &[
    SectionTpl { role: SectionRole::Intro, bars: 2 },
    SectionTpl { role: SectionRole::Verse, bars: 4 },
    SectionTpl { role: SectionRole::Chorus, bars: 4 },
    SectionTpl { role: SectionRole::Verse, bars: 4 },
    SectionTpl { role: SectionRole::Break, bars: 2 },
    SectionTpl { role: SectionRole::Chorus, bars: 4 },
    SectionTpl { role: SectionRole::Outro, bars: 2 },
];

const FORM_KITCHEN: &[SectionTpl] = &[
    SectionTpl { role: SectionRole::Intro, bars: 2 },
    SectionTpl { role: SectionRole::Verse, bars: 4 },
    SectionTpl { role: SectionRole::Chorus, bars: 4 },
    SectionTpl { role: SectionRole::Verse, bars: 4 },
    SectionTpl { role: SectionRole::Chorus, bars: 4 },
    SectionTpl { role: SectionRole::Bridge, bars: 2 },
    SectionTpl { role: SectionRole::Outro, bars: 2 },
];

const FORM_OCEAN: &[SectionTpl] = &[
    SectionTpl { role: SectionRole::Intro, bars: 4 },
    SectionTpl { role: SectionRole::Verse, bars: 4 },
    SectionTpl { role: SectionRole::Chorus, bars: 4 },
    SectionTpl { role: SectionRole::Verse, bars: 4 },
    SectionTpl { role: SectionRole::Bridge, bars: 4 },
    SectionTpl { role: SectionRole::Outro, bars: 2 },
];

/// Default form of a style (before an optional `brief.bars` override).
pub fn style_form(style: SongStyleId) -> &'static [SectionTpl] {
    match style {
        SongStyleId::Racer => FORM_RACER,
        SongStyleId::Toon => FORM_TOON,
        SongStyleId::Kitchen => FORM_KITCHEN,
        SongStyleId::Ocean => FORM_OCEAN,
    }
}

// ---------------------------------------------------------------------------
// Style profile (the "prompt")
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug)]
struct Profile {
    bpm: u16,
    root_midi: u8,
    mode: SongMode,
    energy: f32,
    brightness: f32,
    density: f32,
    drama: f32,
    build: f32,
    master_gain: f32,
}

fn profile(style: SongStyleId) -> Profile {
    match style {
        SongStyleId::Racer => Profile {
            bpm: 122,
            root_midi: 57, // A3, Aeolian
            mode: SongMode::Aeolian,
            energy: 0.82,
            brightness: 0.72,
            density: 0.72,
            drama: 0.55,
            build: 0.25,
            master_gain: 1.0,
        },
        SongStyleId::Toon => Profile {
            bpm: 150,
            root_midi: 55, // G3, Ionian
            mode: SongMode::Ionian,
            energy: 0.90,
            brightness: 0.84,
            density: 0.84,
            drama: 0.50,
            build: 0.10,
            master_gain: 0.95,
        },
        SongStyleId::Kitchen => Profile {
            bpm: 112,
            root_midi: 52, // E3, Dorian
            mode: SongMode::Dorian,
            energy: 0.78,
            brightness: 0.62,
            density: 0.78,
            drama: 0.50,
            build: 0.15,
            master_gain: 0.95,
        },
        SongStyleId::Ocean => Profile {
            bpm: 88,
            root_midi: 50, // D3, Lydian
            mode: SongMode::Lydian,
            energy: 0.42,
            brightness: 0.50,
            density: 0.36,
            drama: 0.82,
            build: 0.30,
            master_gain: 0.92,
        },
    }
}

// ---------------------------------------------------------------------------
// Brief, style model and style card conditioning
// ---------------------------------------------------------------------------

/// Input to the generator: a style, a seed and optional conditioning overrides.
#[derive(Clone, Debug, PartialEq)]
pub struct SongBrief {
    /// Which style profile to use.
    pub style: SongStyleId,
    /// Deterministic seed (song identity).
    pub seed: u64,
    /// Override tempo (40..=240).
    pub bpm: Option<u16>,
    /// Override tonic MIDI (36..=72).
    pub root_midi: Option<u8>,
    /// Override mode.
    pub mode: Option<SongMode>,
    /// Override energy 0..1.
    pub energy: Option<f32>,
    /// Override brightness 0..1.
    pub brightness: Option<f32>,
    /// Override density 0..1.
    pub density: Option<f32>,
    /// Optional exact length in bars (4..=32); default is the style form.
    pub bars: Option<u16>,
}

impl SongBrief {
    /// Brief with style defaults and a seed.
    pub fn new(style: SongStyleId, seed: u64) -> Self {
        Self {
            style,
            seed,
            bpm: None,
            root_midi: None,
            mode: None,
            energy: None,
            brightness: None,
            density: None,
            bars: None,
        }
    }

    /// Builds a brief conditioned on an external audio reading
    /// ([`crate::tempo::TempoReading`]): style (explicit, card or heuristic),
    /// octave-resolved BPM, key/root, mode, energy/brightness/density.
    pub fn from_audio_analysis(
        reading: &crate::tempo::TempoReading,
        card: Option<&StyleCard>,
        style: Option<SongStyleId>,
        seed: u64,
    ) -> Self {
        let style = style
            .or_else(|| card.map(suggest_style_for_card))
            .unwrap_or_else(|| {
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
        let bpm_exact = crate::music::resolve_octave_bpm(
            reading.bpm,
            &reading.candidates,
            crate::music::OctaveLock::Auto,
        );
        let bpm = (bpm_exact.round() as i32).clamp(40, 240) as u16;
        let root_midi = (60 + reading.key.tonic % 12).clamp(36, 72);
        let mode = reading.key.mode_hint.unwrap_or(match reading.key.mode {
            crate::learn::StyleMode::Major => SongMode::Ionian,
            crate::learn::StyleMode::Minor => SongMode::Aeolian,
        });
        let density = ((reading.onset_density / 6.0).clamp(0.0, 1.0) * 0.6
            + reading.groove.density.clamp(0.0, 1.0) * 0.4)
            .clamp(0.0, 1.0);
        Self {
            style,
            seed,
            bpm: Some(bpm),
            root_midi: Some(root_midi),
            mode: Some(mode),
            energy: Some(reading.energy.clamp(0.0, 1.0)),
            brightness: Some(reading.brightness.clamp(0.0, 1.0)),
            density: Some(density),
            bars: None,
        }
    }
}

/// Numeric style vector produced by [`StyleModel::train`] — the engine's
/// miniature analogue of a generative model's conditioning embedding.
#[derive(Clone, Debug, PartialEq)]
pub struct StyleModel {
    pub style: SongStyleId,
    /// Overall energy 0..1.
    pub energy: f32,
    /// Spectral brightness 0..1.
    pub brightness: f32,
    /// Note/onset density 0..1.
    pub density: f32,
    /// Dynamic drama 0..1.
    pub drama: f32,
    /// Build-up tendency -1..1.
    pub build: f32,
    /// Pitch-class affinity weights 0..1 (12).
    pub pitch_weights: [f32; 12],
    /// Degree-step transition prior for deltas -4..=+4 (9 weights).
    pub step_weights: [f32; 9],
    /// Section energy arc (8 samples).
    pub arc: [f32; 8],
    /// True when a learned reference card was blended in.
    pub learned: bool,
}

impl StyleModel {
    /// Trains the style vector from the style's built-in profile and,
    /// optionally, statistics of a reference recording ([`StyleCard`]).
    pub fn train(style: SongStyleId, card: Option<&StyleCard>) -> Self {
        let p = profile(style);
        let mut model = Self {
            style,
            energy: p.energy,
            brightness: p.brightness,
            density: p.density,
            drama: p.drama,
            build: p.build,
            pitch_weights: [0.3; 12],
            step_weights: step_prior(style),
            arc: [0.35, 0.55, 0.78, 0.92, 0.50, 0.80, 1.0, 0.40],
            learned: false,
        };
        for (i, w) in model.pitch_weights.iter_mut().enumerate() {
            let ivs = p.mode.intervals();
            let pc = (p.root_midi as usize + i) % 12;
            let in_scale = ivs.iter().any(|&iv| ((p.root_midi as usize + iv as usize) % 12) == pc);
            *w = if in_scale { 1.0 } else { 0.3 };
        }
        if let Some(card) = card {
            let clamp01 = |v: f32| v.clamp(0.0, 1.0);
            model.energy = 0.5 * p.energy + 0.5 * clamp01(card.energy);
            model.brightness = 0.5 * p.brightness + 0.5 * clamp01(card.brightness);
            model.density = clamp01(card.onset_density / 8.0);
            model.drama = clamp01(card.dynamic_range);
            model.build = card.build_index.clamp(-1.0, 1.0);
            let max_chroma = card.chroma.iter().cloned().fold(0.0_f32, f32::max).max(1e-6);
            for (i, w) in model.pitch_weights.iter_mut().enumerate() {
                let learned = (card.chroma[i] / max_chroma).clamp(0.0, 1.0);
                *w = 0.5 * *w + 0.5 * learned;
            }
            for (i, a) in model.arc.iter_mut().enumerate() {
                let learned = clamp01(card.intensity_curve[i]);
                *a = 0.45 * *a + 0.55 * learned;
            }
            model.learned = true;
        }
        model
    }

    /// Applies explicit brief overrides on top of the trained vector.
    pub fn apply_overrides(&mut self, brief: &SongBrief) {
        if let Some(e) = brief.energy {
            self.energy = e.clamp(0.0, 1.0);
        }
        if let Some(b) = brief.brightness {
            self.brightness = b.clamp(0.0, 1.0);
        }
        if let Some(d) = brief.density {
            self.density = d.clamp(0.0, 1.0);
        }
    }

    /// Human-readable conditioning summary.
    pub fn summary(&self) -> String {
        format!(
            "{} · energy {:.2} · brightness {:.2} · density {:.2} · drama {:.2} · build {:+.2}{}",
            self.style.key(),
            self.energy,
            self.brightness,
            self.density,
            self.drama,
            self.build,
            if self.learned { " · card-conditioned" } else { "" }
        )
    }
}

fn step_prior(style: SongStyleId) -> [f32; 9] {
    // Index 0..8 = degree step delta -4..=+4 (index 4 is "no move", unused).
    match style {
        // Synthwave: strong 4th/5th leaps and stepwise turns.
        SongStyleId::Racer => [0.10, 0.18, 0.26, 0.42, 0.0, 0.42, 0.30, 0.16, 0.12],
        // Cartoon polka: wide playful leaps in both directions.
        SongStyleId::Toon => [0.14, 0.24, 0.28, 0.36, 0.0, 0.42, 0.34, 0.26, 0.20],
        // Funk: compact syncopated steps with occasional 6th/7th colour leaps.
        SongStyleId::Kitchen => [0.08, 0.14, 0.30, 0.48, 0.0, 0.44, 0.30, 0.14, 0.08],
        // Ambient: gentle steps, thirds/fourths, few big jumps.
        SongStyleId::Ocean => [0.06, 0.10, 0.22, 0.40, 0.0, 0.38, 0.26, 0.12, 0.06],
    }
}

// ---------------------------------------------------------------------------
// Deterministic RNG
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Self(seed ^ 0x9E37_79B9_7F4A_7C15)
    }

    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn unit(&mut self) -> f32 {
        ((self.next_u64() >> 40) as f32) / ((1u64 << 24) as f32)
    }

    fn below(&mut self, n: usize) -> usize {
        if n == 0 {
            0
        } else {
            (self.next_u64() % n as u64) as usize
        }
    }

    fn chance(&mut self, p: f32) -> bool {
        self.unit() < p
    }

    fn weighted<T: Copy>(&mut self, items: &[(T, f32)]) -> Option<T> {
        let total: f32 = items.iter().map(|&(_, w)| w.max(0.0)).sum();
        if total <= 0.0 {
            return None;
        }
        let mut pick = self.unit() * total;
        for &(item, w) in items {
            let w = w.max(0.0);
            if pick < w {
                return Some(item);
            }
            pick -= w;
        }
        items.last().map(|&(item, _)| item)
    }
}

fn mix_seed(seed: u64, tag: &str) -> u64 {
    let mut h = seed ^ 0xcbf2_9ce4_8422_2325;
    for &b in tag.as_bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

// ---------------------------------------------------------------------------
// Music theory helpers
// ---------------------------------------------------------------------------

fn degree_midi(root_midi: u8, mode: SongMode, degree: i32) -> i32 {
    let ivs = mode.intervals();
    let oct = degree.div_euclid(7);
    let idx = degree.rem_euclid(7) as usize;
    root_midi as i32 + ivs[idx] as i32 + 12 * oct
}

fn degree_pc(root_midi: u8, mode: SongMode, degree: i32) -> usize {
    degree_midi(root_midi, mode, degree).rem_euclid(12) as usize
}

fn fold_degree(mut degree: i32, lo: i32, hi: i32) -> i32 {
    let mut guard = 0;
    while degree < lo && guard < 8 {
        degree += 7;
        guard += 1;
    }
    guard = 0;
    while degree > hi && guard < 8 {
        degree -= 7;
        guard += 1;
    }
    degree.clamp(lo, hi)
}

fn pitch_class_name(pc: usize) -> &'static str {
    const NAMES: [&str; 12] = ["C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B"];
    NAMES[pc % 12]
}

fn midi_name(midi: i32) -> String {
    let m = midi.clamp(0, 127);
    format!("{}{}", pitch_class_name((m % 12) as usize), m / 12 - 1)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ChordKind {
    Power,
    Triad,
    Seventh,
    Ninth,
    Sus4,
    Add9,
}

impl ChordKind {
    /// Scale-degree offsets stacked in thirds (0 = chord root).
    fn degree_offsets(self) -> &'static [i32] {
        match self {
            Self::Power => &[0, 4, 7],
            Self::Triad => &[0, 2, 4],
            Self::Seventh => &[0, 2, 4, 6],
            Self::Ninth => &[0, 2, 4, 6, 8],
            Self::Sus4 => &[0, 3, 4],
            Self::Add9 => &[0, 2, 4, 8],
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Chord {
    degree: i8,
    kind: ChordKind,
}

impl Chord {
    fn new(degree: i8, kind: ChordKind) -> Self {
        Self { degree, kind }
    }

    /// Scale-degree residue set (mod 7) used for chord-tone landing rules.
    fn degree_set(self) -> [bool; 7] {
        let mut set = [false; 7];
        for &off in self.kind.degree_offsets() {
            set[((self.degree as i32 + off).rem_euclid(7)) as usize] = true;
        }
        set
    }

    /// Chord tones as MIDI pitches around a register (lowest >= lo).
    fn voicing(self, root_midi: u8, mode: SongMode, lo: i32, hi: i32) -> Vec<i32> {
        let base = self.degree as i32;
        let mut midis: Vec<i32> = self
            .kind
            .degree_offsets()
            .iter()
            .map(|&off| degree_midi(root_midi, mode, base + off))
            .collect();
        let mut guard = 0;
        while !midis.is_empty() && midis.iter().copied().min().unwrap_or(0) < lo && guard < 6 {
            for m in midis.iter_mut() {
                *m += 12;
            }
            guard += 1;
        }
        guard = 0;
        while !midis.is_empty() && midis.iter().copied().max().unwrap_or(0) > hi && guard < 6 {
            for m in midis.iter_mut() {
                *m -= 12;
            }
            guard += 1;
        }
        midis.retain(|m| (12..=108).contains(m));
        midis
    }

    /// Root in a target register (lowest >= lo, <= hi).
    fn root_midi(self, root_midi: u8, mode: SongMode, lo: i32, hi: i32) -> i32 {
        let mut m = degree_midi(root_midi, mode, self.degree as i32);
        let mut guard = 0;
        while m < lo && guard < 8 {
            m += 12;
            guard += 1;
        }
        guard = 0;
        while m > hi && guard < 8 {
            m -= 12;
            guard += 1;
        }
        m.clamp(lo, hi)
    }

    /// Chord symbol like `Am7`, `Fmaj7`, `D9`, `Gsus4`.
    fn name(self, root_midi: u8, mode: SongMode) -> String {
        let root_pc = degree_pc(root_midi, mode, self.degree as i32);
        let mut rels: Vec<usize> = self
            .kind
            .degree_offsets()
            .iter()
            .map(|&off| (degree_pc(root_midi, mode, self.degree as i32 + off) + 12 - root_pc) % 12)
            .collect();
        rels.sort_unstable();
        rels.dedup();
        let has = |iv: usize| rels.contains(&iv);
        let third = if has(4) { Some("") } else if has(3) { Some("m") } else { None };
        let sixth = if has(9) && has(10) { Some(9usize) } else if has(10) { Some(10) } else if has(11) { Some(11) } else if has(9) { Some(9) } else { None };
        let _ = sixth;
        let suffix = match (third, has(10), has(11), has(2), has(5)) {
            (Some("m"), true, _, true, _) => "m9",
            (Some("m"), true, _, false, _) => "m7",
            (Some("m"), _, _, _, _) => "m",
            (Some(_), _, true, true, _) => "maj9",
            (Some(_), _, true, false, _) => "maj7",
            (Some(_), true, _, true, _) => "9",
            (Some(_), true, _, false, _) => "7",
            (Some(_), _, _, true, _) => "add9",
            (Some(_), _, _, false, _) => "",
            (None, _, _, _, true) => "sus4",
            _ => "",
        };
        format!("{}{}", pitch_class_name(root_pc), suffix)
    }
}

// ---------------------------------------------------------------------------
// Progressions per style and section role
// ---------------------------------------------------------------------------

use ChordKind::{Add9, Ninth, Power, Seventh, Sus4, Triad};

fn progressions(style: SongStyleId, role: SectionRole) -> &'static [&'static [(i8, ChordKind)]] {
    match (style, role) {
        (SongStyleId::Racer, SectionRole::Intro) => &[
            &[(0, Seventh), (0, Seventh), (5, Seventh), (5, Seventh)],
            &[(0, Add9), (0, Seventh), (3, Seventh), (3, Seventh)],
        ],
        (SongStyleId::Racer, SectionRole::Verse) => &[
            &[(0, Seventh), (5, Seventh), (2, Seventh), (6, Seventh)],
            &[(0, Seventh), (3, Seventh), (5, Seventh), (6, Seventh)],
            &[(0, Triad), (5, Seventh), (2, Seventh), (6, Seventh)],
        ],
        (SongStyleId::Racer, SectionRole::Chorus) => &[
            &[(5, Seventh), (6, Seventh), (0, Seventh), (0, Seventh)],
            &[(3, Seventh), (5, Seventh), (6, Seventh), (0, Add9)],
            &[(5, Seventh), (2, Seventh), (6, Seventh), (0, Seventh)],
        ],
        (SongStyleId::Racer, SectionRole::Bridge) => &[
            &[(3, Add9), (5, Seventh), (2, Seventh), (6, Seventh)],
            &[(6, Power), (5, Seventh), (3, Seventh), (3, Seventh)],
        ],
        (SongStyleId::Racer, SectionRole::Outro) => &[
            &[(0, Seventh), (5, Seventh), (0, Add9), (0, Seventh)],
            &[(5, Seventh), (3, Seventh), (0, Seventh), (0, Seventh)],
        ],

        (SongStyleId::Toon, SectionRole::Intro) => &[
            &[(0, Triad), (3, Triad), (4, Triad), (0, Triad)],
            &[(0, Triad), (0, Triad), (4, Seventh), (4, Seventh)],
        ],
        (SongStyleId::Toon, SectionRole::Verse) => &[
            &[(0, Triad), (3, Triad), (4, Triad), (0, Triad)],
            &[(0, Triad), (5, Triad), (1, Triad), (4, Seventh)],
            &[(0, Triad), (3, Triad), (0, Triad), (4, Triad)],
        ],
        (SongStyleId::Toon, SectionRole::Chorus) => &[
            &[(3, Triad), (0, Triad), (4, Triad), (0, Triad)],
            &[(0, Triad), (4, Triad), (5, Triad), (3, Triad)],
            &[(5, Triad), (1, Triad), (4, Seventh), (0, Triad)],
        ],
        (SongStyleId::Toon, SectionRole::Break) => &[
            &[(1, Triad), (4, Seventh), (0, Triad), (0, Triad)],
            &[(0, Triad), (0, Triad), (4, Seventh), (4, Seventh)],
        ],
        (SongStyleId::Toon, SectionRole::Outro) => &[
            &[(0, Triad), (3, Triad), (4, Seventh), (0, Triad)],
            &[(0, Triad), (4, Triad), (0, Triad), (0, Triad)],
        ],

        (SongStyleId::Kitchen, SectionRole::Intro) => &[
            &[(0, Seventh), (3, Seventh), (0, Seventh), (3, Seventh)],
            &[(0, Ninth), (3, Seventh), (0, Seventh), (3, Seventh)],
        ],
        (SongStyleId::Kitchen, SectionRole::Verse) => &[
            &[(0, Seventh), (3, Seventh), (0, Seventh), (3, Seventh)],
            &[(0, Seventh), (3, Seventh), (6, Seventh), (3, Seventh)],
            &[(0, Ninth), (4, Seventh), (3, Seventh), (0, Seventh)],
        ],
        (SongStyleId::Kitchen, SectionRole::Chorus) => &[
            &[(3, Seventh), (6, Seventh), (0, Seventh), (0, Seventh)],
            &[(3, Seventh), (4, Seventh), (0, Seventh), (3, Seventh)],
            &[(0, Seventh), (3, Seventh), (6, Seventh), (4, Seventh)],
        ],
        (SongStyleId::Kitchen, SectionRole::Bridge) => &[
            &[(2, Seventh), (3, Seventh), (0, Seventh), (0, Seventh)],
            &[(5, Seventh), (3, Seventh), (4, Seventh), (0, Seventh)],
        ],
        (SongStyleId::Kitchen, SectionRole::Outro) => &[
            &[(0, Seventh), (3, Seventh), (0, Seventh), (0, Seventh)],
            &[(3, Seventh), (0, Seventh), (0, Ninth), (0, Seventh)],
        ],

        (SongStyleId::Ocean, SectionRole::Intro) => &[
            &[(0, Ninth), (0, Ninth), (4, Sus4), (4, Sus4)],
            &[(0, Add9), (0, Add9), (5, Seventh), (5, Seventh)],
        ],
        (SongStyleId::Ocean, SectionRole::Verse) => &[
            &[(0, Ninth), (4, Seventh), (5, Seventh), (4, Seventh)],
            &[(0, Add9), (1, Seventh), (0, Add9), (5, Seventh)],
            &[(0, Ninth), (5, Seventh), (3, Seventh), (4, Seventh)],
        ],
        (SongStyleId::Ocean, SectionRole::Chorus) => &[
            &[(3, Seventh), (0, Add9), (4, Seventh), (5, Seventh)],
            &[(5, Seventh), (3, Seventh), (0, Ninth), (4, Seventh)],
            &[(0, Ninth), (4, Seventh), (1, Seventh), (0, Add9)],
        ],
        (SongStyleId::Ocean, SectionRole::Bridge) => &[
            &[(1, Seventh), (5, Seventh), (3, Seventh), (0, Ninth)],
            &[(5, Seventh), (4, Seventh), (3, Seventh), (0, Add9)],
        ],
        (SongStyleId::Ocean, SectionRole::Outro) => &[
            &[(0, Ninth), (4, Seventh), (0, Add9), (0, Add9)],
            &[(0, Add9), (5, Seventh), (0, Ninth), (0, Add9)],
        ],

        (SongStyleId::Toon, SectionRole::Bridge) => progressions(SongStyleId::Toon, SectionRole::Break),
        // Break for non-Toon styles behaves like a bridge/outro.
        (style, SectionRole::Break) => progressions(style, SectionRole::Bridge),
    }
}

// ---------------------------------------------------------------------------
// Motifs: rhythm cells, sampling, transforms
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MelodyRole {
    Hook,
    Verse,
    Bridge,
    Calm,
}

fn lead_cells(style: SongStyleId, role: MelodyRole) -> &'static [&'static [(u8, u8)]] {
    match (style, role) {
        (SongStyleId::Racer, MelodyRole::Hook) => &[
            &[(0, 2), (2, 2), (4, 4), (8, 4), (12, 4)],
            &[(0, 3), (3, 1), (4, 4), (8, 2), (10, 2), (12, 4)],
            &[(0, 2), (2, 2), (4, 2), (6, 2), (8, 6), (14, 2)],
            &[(0, 6), (6, 2), (8, 4), (10, 2), (12, 2), (14, 2)],
        ],
        (SongStyleId::Racer, MelodyRole::Verse) => &[
            &[(0, 4), (4, 4), (8, 4), (12, 4)],
            &[(2, 2), (4, 2), (6, 4), (10, 2), (12, 4)],
            &[(0, 2), (2, 2), (4, 6), (10, 6)],
            &[(0, 3), (3, 3), (6, 2), (8, 4), (12, 4)],
        ],
        (SongStyleId::Racer, MelodyRole::Bridge) => &[
            &[(0, 8), (8, 8)],
            &[(0, 4), (4, 6), (10, 6)],
            &[(2, 6), (8, 4), (12, 4)],
        ],
        (SongStyleId::Racer, MelodyRole::Calm) => &[
            &[(0, 8), (8, 8)],
            &[(0, 6), (6, 2), (8, 8)],
            &[(0, 4), (4, 4), (8, 8)],
        ],

        (SongStyleId::Toon, MelodyRole::Hook) => &[
            &[(0, 2), (2, 1), (3, 1), (4, 2), (6, 2), (8, 2), (10, 1), (11, 1), (12, 4)],
            &[(0, 1), (1, 1), (2, 2), (4, 2), (6, 2), (8, 4), (12, 2), (14, 2)],
            &[(0, 3), (3, 1), (4, 2), (6, 2), (8, 2), (10, 2), (12, 4)],
            &[(0, 2), (2, 2), (4, 1), (5, 1), (6, 2), (8, 2), (10, 2), (12, 2), (14, 2)],
        ],
        (SongStyleId::Toon, MelodyRole::Verse) => &[
            &[(0, 2), (2, 2), (4, 2), (6, 2), (8, 2), (10, 2), (12, 4)],
            &[(0, 1), (1, 1), (2, 2), (4, 4), (8, 2), (10, 2), (12, 4)],
            &[(0, 2), (2, 2), (4, 4), (8, 3), (11, 1), (12, 4)],
        ],
        (SongStyleId::Toon, MelodyRole::Bridge) => &[
            &[(0, 4), (4, 4), (8, 4), (12, 4)],
            &[(0, 6), (6, 2), (8, 4), (12, 4)],
        ],
        (SongStyleId::Toon, MelodyRole::Calm) => &[
            &[(0, 4), (4, 4), (8, 4), (12, 4)],
            &[(0, 6), (6, 2), (8, 8)],
        ],

        (SongStyleId::Kitchen, MelodyRole::Hook) => &[
            &[(0, 2), (2, 1), (3, 1), (6, 2), (8, 2), (10, 1), (11, 1), (12, 2), (14, 2)],
            &[(0, 3), (3, 3), (6, 2), (8, 2), (10, 4), (14, 2)],
            &[(1, 2), (3, 1), (4, 2), (6, 2), (8, 3), (11, 1), (12, 4)],
            &[(0, 2), (2, 2), (4, 3), (7, 1), (8, 2), (10, 2), (12, 3), (15, 1)],
        ],
        (SongStyleId::Kitchen, MelodyRole::Verse) => &[
            &[(0, 3), (3, 3), (6, 2), (8, 4), (12, 4)],
            &[(0, 2), (2, 2), (4, 2), (6, 2), (8, 2), (10, 2), (12, 4)],
            &[(2, 2), (4, 2), (6, 4), (10, 2), (12, 4)],
        ],
        (SongStyleId::Kitchen, MelodyRole::Bridge) => &[
            &[(0, 4), (4, 4), (8, 4), (12, 4)],
            &[(0, 6), (6, 2), (8, 4), (12, 4)],
        ],
        (SongStyleId::Kitchen, MelodyRole::Calm) => &[
            &[(0, 8), (8, 8)],
            &[(0, 4), (4, 4), (8, 8)],
        ],

        (SongStyleId::Ocean, _) => &[
            &[(0, 8), (8, 8)],
            &[(0, 6), (6, 2), (8, 8)],
            &[(0, 4), (4, 4), (8, 8)],
            &[(0, 4), (4, 2), (6, 2), (8, 8)],
            &[(2, 6), (8, 4), (12, 4)],
            &[(0, 12), (12, 4)],
        ],
    }
}

#[derive(Clone, Debug, PartialEq)]
struct MotifNote {
    start: u16,
    len: u16,
    degree: i32,
    velocity: u8,
}

#[derive(Clone, Debug, PartialEq)]
struct Motif {
    bars: u16,
    notes: Vec<MotifNote>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MotifTransform {
    Identity,
    Transpose(i32),
    Invert,
    Retrograde,
    Ornament,
    Thin,
    Octave(i32),
}

impl MotifTransform {
    fn id(self) -> String {
        match self {
            Self::Identity => "identity".into(),
            Self::Transpose(k) => format!("transpose{k:+}"),
            Self::Invert => "invert".into(),
            Self::Retrograde => "retrograde".into(),
            Self::Ornament => "ornament".into(),
            Self::Thin => "thin".into(),
            Self::Octave(k) => format!("octave{k:+}"),
        }
    }
}

fn pick_chord_tone(
    rng: &mut Rng,
    model: &StyleModel,
    root_midi: u8,
    mode: SongMode,
    chord: Chord,
    center: i32,
    range: (i32, i32),
) -> i32 {
    let set = chord.degree_set();
    let mut cands: Vec<(i32, f32)> = Vec::new();
    for d in (center - 7)..=(center + 7) {
        if d < range.0 || d > range.1 {
            continue;
        }
        if set[(d.rem_euclid(7)) as usize] {
            let pc = degree_pc(root_midi, mode, d);
            let dist = (d - center).abs() as f32;
            let w = 1.0 / (1.0 + dist) + 0.5 * model.pitch_weights[pc];
            cands.push((d, w));
        }
    }
    rng.weighted(&cands).unwrap_or(center.clamp(range.0, range.1))
}

#[allow(clippy::too_many_arguments)]
fn next_degree(
    rng: &mut Rng,
    model: &StyleModel,
    style: SongStyleId,
    root_midi: u8,
    mode: SongMode,
    chord: Chord,
    last: i32,
    step: u16,
    len: u16,
    dir_bias: i32,
    range: (i32, i32),
) -> i32 {
    let set = chord.degree_set();
    let center = (range.0 + range.1) as f32 / 2.0;
    let half = ((range.1 - range.0) as f32 / 2.0).max(1.0);
    let strong = step % 8 == 0 || (step % 4 == 0 && len >= 3) || len >= 6;
    let mut cands: Vec<(i32, f32)> = Vec::new();
    for delta in -5..=5i32 {
        if delta == 0 {
            continue;
        }
        let d = last + delta;
        if d < range.0 || d > range.1 {
            continue;
        }
        let mut w = if delta.abs() <= 4 {
            model.step_weights[(delta + 4) as usize]
        } else {
            0.30 * model.step_weights[if delta > 0 { 8 } else { 0 }]
        };
        if w <= 0.0 {
            continue;
        }
        let on_chord = set[(d.rem_euclid(7)) as usize];
        if on_chord {
            w *= if strong { 3.0 } else { 1.3 };
        } else if strong {
            w *= 0.42;
        }
        let pc = degree_pc(root_midi, mode, d);
        w *= 0.5 + model.pitch_weights[pc];
        let off = (d as f32 - center) / half;
        w *= (1.0 - 0.45 * off * off).max(0.12);
        // Style contour: Toon loves wide leaps, Ocean stays stepwise.
        let leap = delta.abs();
        match style {
            SongStyleId::Toon => {
                if leap >= 4 {
                    w *= 1.35;
                }
            }
            SongStyleId::Kitchen => {
                if leap == 1 || leap == 2 {
                    w *= 1.12;
                }
            }
            SongStyleId::Ocean => {
                if leap >= 4 {
                    w *= 0.65;
                }
            }
            SongStyleId::Racer => {
                if leap == 3 || leap == 4 {
                    w *= 1.15;
                }
            }
        }
        if dir_bias != 0 {
            if delta.signum() == dir_bias {
                w *= 1.12;
            } else {
                w *= 0.92;
            }
        }
        cands.push((d, w));
    }
    if cands.is_empty() {
        return last.clamp(range.0, range.1);
    }
    rng.weighted(&cands).unwrap_or(last)
}

fn velocity_accent(step: u16) -> i32 {
    if step % 16 == 0 {
        8
    } else if step % 8 == 0 {
        6
    } else if step % 4 == 0 {
        3
    } else if step % 2 == 0 {
        0
    } else {
        -4
    }
}

#[allow(clippy::too_many_arguments)]
fn generate_motif(
    style: SongStyleId,
    model: &StyleModel,
    rng: &mut Rng,
    root_midi: u8,
    mode: SongMode,
    chords: &[Chord],
    bars: u16,
    center: i32,
    range: (i32, i32),
    role: MelodyRole,
    vel_base: u8,
) -> Motif {
    let cells = lead_cells(style, role);
    let first_idx = rng.below(cells.len());
    let first = cells[first_idx];
    let mut per_bar: Vec<&'static [(u8, u8)]> = Vec::with_capacity(bars as usize);
    per_bar.push(first);
    for _ in 1..bars {
        if rng.chance(0.55) {
            per_bar.push(first);
        } else {
            per_bar.push(cells[rng.below(cells.len())]);
        }
    }
    let mut events: Vec<(u16, u16)> = Vec::new();
    for (b, cell) in per_bar.iter().enumerate() {
        for &(off, len) in cell.iter() {
            let start = b as u16 * 16 + off as u16;
            let max_len = (b as u16 + 1) * 16 - start;
            if max_len == 0 {
                continue;
            }
            events.push((start, (len as u16).min(max_len).max(1)));
        }
    }
    let mut notes: Vec<MotifNote> = Vec::with_capacity(events.len());
    let mut last = center;
    let mut dir_bias = 0i32;
    for (i, &(step, len)) in events.iter().enumerate() {
        let chord = if chords.is_empty() {
            Chord::new(0, Seventh)
        } else {
            chords[((step / 16) as usize) % chords.len()]
        };
        let degree = if i == 0 {
            pick_chord_tone(rng, model, root_midi, mode, chord, center, range)
        } else {
            let d = next_degree(rng, model, style, root_midi, mode, chord, last, step, len, dir_bias, range);
            dir_bias = (d - last).signum();
            d
        };
        let mut vel = vel_base as i32 + velocity_accent(step) + (rng.unit() * 7.0) as i32 - 3;
        if style == SongStyleId::Toon && len <= 2 {
            vel += 4;
        }
        notes.push(MotifNote {
            start: step,
            len,
            degree,
            velocity: vel.clamp(36, 124) as u8,
        });
        last = degree;
    }
    Motif { bars, notes }
}

fn apply_transform(motif: &Motif, t: MotifTransform, range: (i32, i32)) -> Motif {
    let mut out = motif.clone();
    match t {
        MotifTransform::Identity => {}
        MotifTransform::Transpose(k) => {
            for n in out.notes.iter_mut() {
                n.degree = fold_degree(n.degree + k, range.0, range.1);
            }
        }
        MotifTransform::Octave(k) => {
            for n in out.notes.iter_mut() {
                n.degree = fold_degree(n.degree + 7 * k, range.0, range.1);
            }
        }
        MotifTransform::Invert => {
            let anchor = out.notes.first().map(|n| n.degree).unwrap_or(0);
            for n in out.notes.iter_mut() {
                n.degree = fold_degree(2 * anchor - n.degree, range.0, range.1);
            }
        }
        MotifTransform::Retrograde => {
            let degrees: Vec<i32> = out.notes.iter().rev().map(|n| n.degree).collect();
            let first = degrees.first().copied().unwrap_or(0);
            let _ = first;
            for (n, &deg) in out.notes.iter_mut().zip(degrees.iter()) {
                n.degree = fold_degree(deg, range.0, range.1);
            }
        }
        MotifTransform::Ornament => {
            let mut notes = Vec::with_capacity(out.notes.len() + 4);
            for (i, n) in out.notes.iter().enumerate() {
                if n.len >= 4 && notes.len() < 40 {
                    let next = out.notes.get(i + 1).map(|x| x.degree).unwrap_or(n.degree);
                    let dir = if next >= n.degree { 1 } else { -1 };
                    let mut neighbor = n.degree + dir;
                    if neighbor < range.0 || neighbor > range.1 {
                        neighbor = n.degree - dir;
                    }
                    notes.push(MotifNote { start: n.start, len: n.len - 2, degree: n.degree, velocity: n.velocity });
                    notes.push(MotifNote {
                        start: n.start + n.len - 2,
                        len: 2,
                        degree: fold_degree(neighbor, range.0, range.1),
                        velocity: n.velocity.saturating_sub(14).max(44),
                    });
                } else {
                    notes.push(n.clone());
                }
            }
            out.notes = notes;
        }
        MotifTransform::Thin => {
            let keep: Vec<MotifNote> = out
                .notes
                .iter()
                .enumerate()
                .filter(|(i, n)| *i == 0 || *i + 1 == out.notes.len() || n.len >= 4)
                .map(|(_, n)| n.clone())
                .collect();
            if keep.len() >= 2 {
                out.notes = keep;
            }
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Form planning, arrangement accumulator, shared writers
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct PlannedSection {
    role: SectionRole,
    start_bar: u16,
    bars: u16,
    energy: f32,
    chords: Vec<Chord>,
}

impl PlannedSection {
    fn chord_at(&self, local_step: u16) -> Chord {
        let bar = (local_step / 16) as usize;
        self.chords[bar % self.chords.len()]
    }
}

fn role_base_energy(role: SectionRole) -> f32 {
    match role {
        SectionRole::Intro => 0.34,
        SectionRole::Verse => 0.58,
        SectionRole::Chorus => 0.94,
        SectionRole::Bridge => 0.48,
        SectionRole::Break => 0.62,
        SectionRole::Outro => 0.36,
    }
}

fn plan_sections(
    style: SongStyleId,
    model: &StyleModel,
    rng: &mut Rng,
    bars_override: Option<u16>,
) -> Vec<PlannedSection> {
    let form = style_form(style);
    let mut templates: Vec<SectionTpl> = form.to_vec();
    if let Some(target) = bars_override {
        let target = target.clamp(4, SONG_MAX_BARS);
        let mut acc = 0u16;
        let mut out: Vec<SectionTpl> = Vec::new();
        let mut idx = 0usize;
        while acc < target && idx < 48 {
            let t = form[idx % form.len()];
            let remain = target - acc;
            let bars = t.bars.min(remain);
            out.push(SectionTpl { role: t.role, bars });
            acc += bars;
            idx += 1;
        }
        templates = out;
    }
    let total: u16 = templates.iter().map(|t| t.bars).sum();
    let mut sections = Vec::new();
    let mut start = 0u16;
    for tpl in &templates {
        let progs = progressions(style, tpl.role);
        let choice = progs[rng.below(progs.len())];
        let chords: Vec<Chord> = (0..tpl.bars as usize)
            .map(|b| {
                let (deg, kind) = choice[b % choice.len()];
                Chord::new(deg, kind)
            })
            .collect();
        let base = role_base_energy(tpl.role);
        let arc_pos = if total > 0 {
            ((start as f32 + tpl.bars as f32 * 0.5) / total as f32 * 7.0).round() as usize
        } else {
            0
        };
        let arc = model.arc[arc_pos.min(7)];
        let mut energy = base * 0.65 + arc * 0.55 + (model.energy - 0.65) * 0.25;
        if tpl.role == SectionRole::Chorus {
            energy += model.build.max(-0.3) * 0.10;
        }
        if tpl.role == SectionRole::Outro {
            energy *= 0.9;
        }
        sections.push(PlannedSection {
            role: tpl.role,
            start_bar: start,
            bars: tpl.bars,
            energy: energy.clamp(0.18, 1.0),
            chords,
        });
        start += tpl.bars;
    }
    sections
}

/// Section list for the plan JSON / UI.
#[derive(Clone, Debug, PartialEq)]
pub struct SongSectionInfo {
    pub role: SectionRole,
    pub label_ru: &'static str,
    pub label_en: &'static str,
    pub start_bar: u16,
    pub bars: u16,
    pub energy: f32,
    pub chords: Vec<String>,
}

/// Summary of a generated motif (for the plan JSON / UI).
#[derive(Clone, Debug, PartialEq)]
pub struct SongMotifInfo {
    pub name: String,
    pub role: String,
    pub bars: u16,
    pub notes: usize,
    pub degrees: Vec<i32>,
    pub transforms: Vec<String>,
}

#[derive(Clone, Debug)]
struct Track {
    section: &'static str,
    gain: f32,
    notes: Vec<OrchestraNote>,
}

#[derive(Clone, Debug)]
struct Arr {
    tracks: Vec<Track>,
    form: Vec<SongSectionInfo>,
    motifs: Vec<SongMotifInfo>,
    total_steps: u16,
}

impl Arr {
    fn new(form: Vec<SongSectionInfo>, total_bars: u16) -> Self {
        Self { tracks: Vec::new(), form, motifs: Vec::new(), total_steps: total_bars * 16 }
    }

    fn track(&mut self, section: &'static str, gain: f32) -> usize {
        self.tracks.push(Track { section, gain, notes: Vec::new() });
        self.tracks.len() - 1
    }

    fn add(&mut self, track: usize, start: u16, len: u16, midi: i32, vel: u8) -> bool {
        if len == 0 || start >= self.total_steps {
            return false;
        }
        let Some(t) = self.tracks.get_mut(track) else { return false };
        let len = len.min(self.total_steps - start);
        t.notes.push(OrchestraNote {
            start_step: start,
            length_steps: len,
            midi: midi.clamp(12, 108) as u8,
            velocity: vel.clamp(1, 127),
        });
        true
    }

    fn into_parts(mut self) -> Result<(Vec<OrchestraPart>, Vec<SongSectionInfo>, Vec<SongMotifInfo>)> {
        let mut parts = Vec::new();
        for track in self.tracks.drain(..) {
            let mut notes = track.notes;
            notes.sort_unstable_by_key(|n| (n.start_step, n.midi, n.length_steps));
            let mut last_end = [0u32; 128];
            let mut clean: Vec<OrchestraNote> = Vec::with_capacity(notes.len());
            for n in notes {
                let end = n.start_step as u32 + n.length_steps as u32;
                let key = n.midi as usize;
                if (n.start_step as u32) < last_end[key] {
                    continue;
                }
                last_end[key] = end;
                clean.push(n);
            }
            if clean.is_empty() {
                continue;
            }
            if clean.len() > 512 {
                return Err(AudioError::TooLarge(format!(
                    "song part {} has {} notes (> 512)",
                    track.section,
                    clean.len()
                )));
            }
            parts.push(OrchestraPart::new(track.section, clean, track.gain.clamp(0.05, 2.0)));
        }
        if parts.len() > 24 {
            return Err(AudioError::TooLarge(format!("song has {} parts (> 24)", parts.len())));
        }
        Ok((parts, self.form, self.motifs))
    }
}

fn shift_motif(motif: &Motif, delta: i32) -> Motif {
    let mut m = motif.clone();
    for n in m.notes.iter_mut() {
        n.degree += delta;
    }
    m
}

fn write_motif_part(
    arr: &mut Arr,
    track: usize,
    motif: &Motif,
    sec: &PlannedSection,
    local_bar: u16,
    span_bars: u16,
    root_midi: u8,
    mode: SongMode,
    vel_scale: f32,
) {
    let base = sec.start_bar * 16 + local_bar * 16;
    let limit = ((local_bar + span_bars) * 16).min(motif.bars.max(span_bars) * 16);
    for n in &motif.notes {
        if n.start >= limit {
            continue;
        }
        let len = n.len.min(limit - n.start).max(1);
        let midi = degree_midi(root_midi, mode, n.degree);
        let vel = ((n.velocity as f32) * vel_scale).round().clamp(30.0, 124.0) as u8;
        arr.add(track, base + n.start, len, midi, vel);
    }
}

#[allow(clippy::too_many_arguments)]
fn write_chords_voiced(
    arr: &mut Arr,
    track: usize,
    sec: &PlannedSection,
    root_midi: u8,
    mode: SongMode,
    lo: i32,
    hi: i32,
    note_len: u16,
    vel: u8,
    vel_mul: f32,
    max_notes: usize,
) {
    for bar in 0..sec.bars {
        let chord = sec.chords[bar as usize % sec.chords.len()];
        let mut voicing = chord.voicing(root_midi, mode, lo, hi);
        voicing.truncate(max_notes.max(1));
        let start = (sec.start_bar + bar) * 16;
        for (i, midi) in voicing.iter().enumerate() {
            let v = (vel as f32 * vel_mul * if i == 0 { 1.0 } else { 0.93 }).round().clamp(22.0, 124.0) as u8;
            arr.add(track, start, note_len.min(16), *midi, v);
        }
    }
}

/// Writes a chord-tone arpeggio for one bar.
#[allow(clippy::too_many_arguments)]
fn write_arp_bar(
    arr: &mut Arr,
    track: usize,
    start: u16,
    chord: Chord,
    root_midi: u8,
    mode: SongMode,
    octave_shift: i32,
    order: &[usize],
    onsets: &[u8],
    note_len: u16,
    vel_base: u8,
    vel_scale: f32,
) {
    let base_root = (root_midi as i32 + 12 * octave_shift).clamp(12, 84) as u8;
    let tone_deg = [0i32, 2, 4, 7];
    for (i, &ton) in onsets.iter().enumerate() {
        let idx = order.get(i % order.len().max(1)).copied().unwrap_or(0) % tone_deg.len();
        let deg = chord.degree as i32 + tone_deg[idx];
        let midi = degree_midi(base_root, mode, deg).clamp(12, 108);
        let accent = if ton % 4 == 0 { 8 } else if ton % 2 == 0 { 3 } else { 0 };
        let vel = ((vel_base as f32 + accent as f32) * vel_scale).round().clamp(22.0, 124.0) as u8;
        arr.add(track, start + ton as u16, note_len, midi, vel);
    }
}

/// Writes one bar of a bass pattern. Pattern entries are
/// `(step, length, scale-degree offset from the chord root, velocity)`.
#[allow(clippy::too_many_arguments)]
fn write_bass_bar(
    arr: &mut Arr,
    track: usize,
    base_step: u16,
    chord: Chord,
    root_midi: u8,
    mode: SongMode,
    lo: i32,
    hi: i32,
    pattern: &[(u8, u8, i32, u8)],
    vel_scale: f32,
) {
    let root = chord.root_midi(root_midi, mode, lo, hi);
    for &(step, len, deg_off, vel) in pattern {
        let midi = root + degree_midi(0, mode, deg_off);
        let v = ((vel as f32) * vel_scale).round().clamp(20.0, 124.0) as u8;
        arr.add(track, base_step + step as u16, len as u16, midi.clamp(22, 66), v);
    }
}

/// Arpeggio order presets (indices into root/third/fifth/octave).
const ARP_ORDERS: [[usize; 4]; 4] = [[0, 1, 2, 3], [0, 2, 1, 3], [0, 1, 2, 1], [3, 2, 1, 0]];

fn push_form(arr: &mut Arr, sections: &[PlannedSection], root_midi: u8, mode: SongMode) {
    arr.form = sections
        .iter()
        .map(|s| SongSectionInfo {
            role: s.role,
            label_ru: s.role.label_ru(),
            label_en: s.role.label_en(),
            start_bar: s.start_bar,
            bars: s.bars,
            energy: s.energy,
            chords: s.chords.iter().map(|c| c.name(root_midi, mode)).collect(),
        })
        .collect();
}

fn motif_info(name: &str, role: &str, motif: &Motif, transforms: &[MotifTransform]) -> SongMotifInfo {
    SongMotifInfo {
        name: name.to_string(),
        role: role.to_string(),
        bars: motif.bars,
        notes: motif.notes.len(),
        degrees: motif.notes.iter().map(|n| n.degree).collect(),
        transforms: transforms.iter().map(|t| t.id()).collect(),
    }
}

fn scale_vel(base: f32, energy: f32) -> f32 {
    (base * (0.86 + 0.20 * energy)).clamp(0.4, 1.15)
}

// ---------------------------------------------------------------------------
// Style 1: Racer — synthwave / outrun
// ---------------------------------------------------------------------------

const RACER_BASS_INTRO: &[(u8, u8, i32, u8)] = &[(0, 3, 0, 94), (4, 3, 0, 84), (8, 3, 0, 94), (12, 3, 0, 84)];
const RACER_BASS_VERSE: &[(u8, u8, i32, u8)] = &[
    (0, 2, 0, 104), (2, 2, 0, 86), (4, 2, 7, 98), (6, 2, 0, 86),
    (8, 2, 0, 104), (10, 2, 0, 86), (12, 2, 7, 96), (14, 2, 4, 90),
];
const RACER_BASS_CHORUS: &[(u8, u8, i32, u8)] = &[
    (0, 1, 0, 108), (1, 1, 0, 78), (2, 1, 7, 92), (3, 1, 0, 80),
    (4, 1, 0, 104), (5, 1, 0, 78), (6, 1, 7, 92), (7, 1, 0, 80),
    (8, 1, 0, 108), (9, 1, 0, 78), (10, 1, 7, 92), (11, 1, 0, 80),
    (12, 1, 0, 104), (13, 1, 0, 80), (14, 1, 7, 94), (15, 1, 4, 86),
];
const RACER_BASS_BRIDGE: &[(u8, u8, i32, u8)] = &[(0, 6, 0, 100), (6, 2, 0, 84), (8, 6, 7, 96), (14, 2, 4, 86)];

fn compose_racer(
    brief: &SongBrief,
    model: &StyleModel,
    sections: &[PlannedSection],
    root_midi: u8,
    mode: SongMode,
    total_bars: u16,
) -> Result<Arr> {
    let style = SongStyleId::Racer;
    let mut arr = Arr::new(Vec::new(), total_bars);
    push_form(&mut arr, sections, root_midi, mode);

    let t_lead = arr.track("synth_lead", 0.95);
    let t_lead2 = arr.track("synth_lead", 0.56);
    let t_arp = arr.track("synth_lead", 0.68);
    let t_pad = arr.track("synth_pad", 0.95);
    let t_strings = arr.track("strings_ensemble", 0.78);
    let t_bass = arr.track("synth_bass", 1.0);
    let t_drums_low = arr.track("drums", 0.98);
    let t_drums_high = arr.track("drums", 0.82);
    let t_bell = arr.track("celesta", 0.62);
    let t_cym = arr.track("cymbal", 0.55);
    let t_taiko = arr.track("taiko", 0.72);

    let mut mr = Rng::new(mix_seed(brief.seed, "racer-motifs"));
    let verse_harm = [Chord::new(0, Seventh), Chord::new(5, Seventh), Chord::new(2, Seventh), Chord::new(6, Seventh)];
    let hook_harm = [Chord::new(5, Seventh), Chord::new(6, Seventh), Chord::new(0, Seventh), Chord::new(0, Seventh)];
    let bridge_harm = [Chord::new(3, Add9), Chord::new(5, Seventh), Chord::new(2, Seventh), Chord::new(6, Seventh)];
    let hook_a = generate_motif(style, model, &mut mr, root_midi, mode, &hook_harm, 2, 8, (2, 14), MelodyRole::Hook, 106);
    let hook_b = generate_motif(style, model, &mut mr, root_midi, mode, &hook_harm, 2, 8, (3, 15), MelodyRole::Hook, 104);
    let verse_a = generate_motif(style, model, &mut mr, root_midi, mode, &verse_harm, 2, 5, (0, 12), MelodyRole::Verse, 96);
    let verse_b = generate_motif(style, model, &mut mr, root_midi, mode, &verse_harm, 2, 6, (0, 12), MelodyRole::Verse, 94);
    let bridge_a = generate_motif(style, model, &mut mr, root_midi, mode, &bridge_harm, 2, 4, (-1, 10), MelodyRole::Bridge, 92);
    let intro_m = apply_transform(&apply_transform(&hook_a, MotifTransform::Thin, (-1, 10)), MotifTransform::Octave(-1), (-1, 10));
    let outro_m = apply_transform(&apply_transform(&verse_a, MotifTransform::Thin, (0, 12)), MotifTransform::Octave(-1), (-2, 10));

    arr.motifs.push(motif_info("hook", "hook", &hook_a, &[MotifTransform::Identity, MotifTransform::Octave(1)]));
    arr.motifs.push(motif_info("hook-answer", "hook", &hook_b, &[MotifTransform::Identity]));
    arr.motifs.push(motif_info("verse", "verse", &verse_a, &[MotifTransform::Identity, MotifTransform::Ornament]));
    arr.motifs.push(motif_info("verse-answer", "verse", &verse_b, &[MotifTransform::Identity]));
    arr.motifs.push(motif_info("bridge", "bridge", &bridge_a, &[MotifTransform::Identity]));
    arr.motifs.push(motif_info("intro", "hook", &intro_m, &[MotifTransform::Thin, MotifTransform::Octave(-1)]));
    arr.motifs.push(motif_info("outro", "verse", &outro_m, &[MotifTransform::Thin, MotifTransform::Octave(-1)]));

    let mut ar = Rng::new(mix_seed(brief.seed, "racer-arp"));
    let mut verse_n = 0usize;
    let mut chorus_n = 0usize;
    let mut bridge_n = 0usize;

    for sec in sections {
        let base = sec.start_bar * 16;
        let last_bar = sec.start_bar + sec.bars - 1;
        // --- pad (all sections)
        let pad_mul = scale_vel(0.94, sec.energy);
        write_chords_voiced(&mut arr, t_pad, sec, root_midi, mode, 52, 76, 16, 62, pad_mul, 4);

        match sec.role {
            SectionRole::Intro => {
                write_motif_part(&mut arr, t_lead, &intro_m, sec, 0, sec.bars.min(2), root_midi, mode, 0.92);
                for bar in 0..sec.bars {
                    let start = (sec.start_bar + bar) * 16;
                    let chord = sec.chord_at(bar * 16);
                    write_bass_bar(&mut arr, t_bass, start, chord, root_midi, mode, 30, 50, RACER_BASS_INTRO, 0.95);
                    // soft drums
                    for &s in &[0u8, 8] { arr.add(t_drums_low, start + s as u16, 1, 36, 92); }
                    for s in (0u8..16).step_by(2) {
                        arr.add(t_drums_high, start + s as u16, 1, 42, if s % 4 == 0 { 60 } else { 50 });
                    }
                    if bar + 1 == sec.bars {
                        for &s in &[10u8, 14] { arr.add(t_drums_high, start + s as u16, 1, 46, 64); }
                    }
                    // arp from bar 2 (or the last bar of a short intro)
                    if bar + 1 >= sec.bars.min(2) {
                        let order = ARP_ORDERS[ar.below(ARP_ORDERS.len())];
                        write_arp_bar(&mut arr, t_arp, start, chord, root_midi, mode, 2, &order, &[0, 2, 4, 6, 8, 10, 12, 14], 2, 64, 0.95);
                    }
                    // bell ping on the last intro bar
                    if bar + 1 == sec.bars {
                        let v = chord.voicing(root_midi, mode, 72, 96);
                        if let Some(&m) = v.first() {
                            arr.add(t_bell, start, 4, m + 12, 64);
                            arr.add(t_bell, start + 8, 4, m + 19, 58);
                        }
                    }
                }
                arr.add(t_taiko, base, 2, sec.chord_at(0).root_midi(root_midi, mode, 38, 50), 92);
            }
            SectionRole::Verse => {
                let mut a = verse_a.clone();
                let mut b = verse_b.clone();
                let mut transforms = Vec::new();
                if verse_n > 0 {
                    a = apply_transform(&a, MotifTransform::Ornament, (0, 12));
                    transforms.push(MotifTransform::Ornament);
                }
                transforms.insert(0, MotifTransform::Identity);
                write_motif_part(&mut arr, t_lead, &a, sec, 0, 2, root_midi, mode, 1.0);
                write_motif_part(&mut arr, t_lead, &b, sec, 2, 2, root_midi, mode, 1.0);
                if verse_n == 1 {
                    let _ = &mut b;
                }
                if verse_n > 0 {
                    arr.motifs.push(motif_info("verse-variation", "verse", &a, &transforms));
                }
                for bar in 0..sec.bars {
                    let start = (sec.start_bar + bar) * 16;
                    let chord = sec.chord_at(bar * 16);
                    let vmu = scale_vel(1.0, sec.energy);
                    write_bass_bar(&mut arr, t_bass, start, chord, root_midi, mode, 30, 50, RACER_BASS_VERSE, vmu);
                    let order = ARP_ORDERS[ar.below(ARP_ORDERS.len())];
                    write_arp_bar(&mut arr, t_arp, start, chord, root_midi, mode, 2, &order, &[0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15], 1, 72, vmu);
                    // drums
                    for &s in &[0u8, 4, 8, 12] {
                        arr.add(t_drums_low, start + s as u16, 1, 36, if s == 0 || s == 8 { 104 } else { 94 });
                    }
                    for &s in &[4u8, 12] { arr.add(t_drums_low, start + s as u16, 1, 38, 92); }
                    if bar % 2 == 1 { arr.add(t_drums_low, start + 12, 1, 39, 78); }
                    for s in (0u8..16).step_by(2) {
                        arr.add(t_drums_high, start + s as u16, 1, 42, if s % 4 == 0 { 78 } else { 58 });
                    }
                    for &s in &[6u8, 14] { arr.add(t_drums_high, start + s as u16, 1, 46, 68); }
                    if bar + 1 == sec.bars && sec.bars >= 4 {
                        for &(s, k, v) in &[(12u8, 47u8, 86u8), (13, 47, 78), (14, 45, 92), (15, 41, 100)] {
                            arr.add(t_drums_low, start + s as u16, 1, k as i32, v);
                        }
                    }
                }
                verse_n += 1;
            }
            SectionRole::Chorus => {
                let mut a = hook_a.clone();
                let mut transforms = vec![MotifTransform::Identity];
                if chorus_n > 0 {
                    a = apply_transform(&a, MotifTransform::Ornament, (2, 14));
                    transforms.push(MotifTransform::Ornament);
                }
                let a_up = shift_motif(&a, 7);
                write_motif_part(&mut arr, t_lead, &a, sec, 0, 2, root_midi, mode, 1.0);
                write_motif_part(&mut arr, t_lead, &hook_b, sec, 2, 2, root_midi, mode, 1.0);
                write_motif_part(&mut arr, t_lead2, &a_up, sec, 0, 2, root_midi, mode, 0.9);
                write_motif_part(&mut arr, t_lead2, &shift_motif(&hook_b, 7), sec, 2, 2, root_midi, mode, 0.9);
                arr.motifs.push(motif_info(
                    if chorus_n == 0 { "chorus-lead" } else { "chorus-variation" },
                    "hook",
                    &a,
                    &transforms,
                ));
                // high strings
                write_chords_voiced(&mut arr, t_strings, sec, root_midi, mode, 72, 92, 16, 64, scale_vel(1.0, sec.energy), 3);
                for bar in 0..sec.bars {
                    let start = (sec.start_bar + bar) * 16;
                    let chord = sec.chord_at(bar * 16);
                    let vmu = scale_vel(1.0, sec.energy);
                    write_bass_bar(&mut arr, t_bass, start, chord, root_midi, mode, 30, 50, RACER_BASS_CHORUS, vmu);
                    let order = ARP_ORDERS[ar.below(ARP_ORDERS.len())];
                    write_arp_bar(&mut arr, t_arp, start, chord, root_midi, mode, 2, &order, &[0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15], 1, 84, vmu);
                    // sparkle bell arpeggio
                    write_arp_bar(&mut arr, t_bell, start, chord, root_midi, mode, 3, &[2, 1, 3, 1], &[2, 6, 10, 14], 1, 72, vmu);
                    // drums
                    for &s in &[0u8, 4, 8, 12] {
                        arr.add(t_drums_low, start + s as u16, 1, 36, if s == 0 { 112 } else if s == 8 { 108 } else { 100 });
                    }
                    if bar % 2 == 1 { arr.add(t_drums_low, start + 14, 1, 36, 84); }
                    for &s in &[4u8, 12] { arr.add(t_drums_low, start + s as u16, 1, 38, 102); }
                    arr.add(t_drums_low, start + 12, 1, 39, 86);
                    if bar == 0 { arr.add(t_drums_high, start, 1, 49, 96); }
                    for s in (0u8..16).step_by(2) {
                        arr.add(t_drums_high, start + s as u16, 1, 42, if s % 4 == 0 { 84 } else { 64 });
                    }
                    for &s in &[2u8, 6, 10, 14] { arr.add(t_drums_high, start + s as u16, 1, 46, 78); }
                    for &s in &[0u8, 4, 8, 12] { arr.add(t_drums_high, start + s as u16, 1, 54, 66); }
                    if ar.chance(0.4) { arr.add(t_drums_low, start + 15, 1, 38, 34); }
                    if bar + 1 == sec.bars {
                        for &(s, k, v) in &[(13u8, 50u8, 90u8), (14, 48, 96), (15, 47, 104)] {
                            arr.add(t_drums_low, start + s as u16, 1, k as i32, v);
                        }
                    }
                }
                // impact + swell into the chorus
                arr.add(t_taiko, base, 2, sec.chord_at(0).root_midi(root_midi, mode, 38, 50), 110);
                arr.add(t_taiko, base + 10, 1, sec.chord_at(0).root_midi(root_midi, mode, 38, 50), 82);
                if sec.start_bar > 0 {
                    arr.add(t_cym, (sec.start_bar - 1) * 16, 16, 60, 94);
                } else {
                    arr.add(t_cym, 0, 8, 60, 86);
                }
                chorus_n += 1;
            }
            SectionRole::Bridge | SectionRole::Break => {
                let m = apply_transform(&bridge_a, if bridge_n == 0 { MotifTransform::Identity } else { MotifTransform::Invert }, (-1, 10));
                write_motif_part(&mut arr, t_lead, &m, sec, 0, sec.bars.min(2), root_midi, mode, 0.95);
                arr.motifs.push(motif_info(
                    if bridge_n == 0 { "bridge" } else { "bridge-invert" },
                    "bridge",
                    &m,
                    &[if bridge_n == 0 { MotifTransform::Identity } else { MotifTransform::Invert }],
                ));
                for bar in 0..sec.bars {
                    let start = (sec.start_bar + bar) * 16;
                    let chord = sec.chord_at(bar * 16);
                    write_bass_bar(&mut arr, t_bass, start, chord, root_midi, mode, 30, 50, RACER_BASS_BRIDGE, 0.95);
                    // half-time drums
                    arr.add(t_drums_low, start, 1, 36, 104);
                    arr.add(t_drums_low, start + 10, 1, 36, 90);
                    arr.add(t_drums_low, start + 8, 1, 38, 84);
                    arr.add(t_drums_low, start + 4, 1, 37, 76);
                    for s in (0u8..16).step_by(2) {
                        arr.add(t_drums_high, start + s as u16, 1, 42, if s % 4 == 2 { 66 } else { 48 });
                    }
                    if bar == 0 { arr.add(t_drums_high, start, 1, 51, 74); }
                    // 8th-note arp
                    let order = ARP_ORDERS[ar.below(ARP_ORDERS.len())];
                    write_arp_bar(&mut arr, t_arp, start, chord, root_midi, mode, 2, &order, &[0, 2, 4, 6, 8, 10, 12, 14], 2, 64, 0.95);
                    if bar + 1 == sec.bars {
                        for (i, s) in [8u8, 10, 12, 13, 14, 15].iter().enumerate() {
                            arr.add(t_drums_low, start + *s as u16, 1, 38, 58 + (i as u8) * 9);
                        }
                        arr.add(t_cym, start, 16, 60, 88);
                        arr.add(t_taiko, start + 8, 1, chord.root_midi(root_midi, mode, 38, 50), 84);
                        arr.add(t_taiko, start + 14, 1, chord.root_midi(root_midi, mode, 38, 50), 92);
                    }
                }
                if sec.role == SectionRole::Bridge {
                    bridge_n += 1;
                }
            }
            _ => {
                // Outro
                write_motif_part(&mut arr, t_lead, &outro_m, sec, 0, sec.bars.min(2), root_midi, mode, 0.9);
                for bar in 0..sec.bars {
                    let start = (sec.start_bar + bar) * 16;
                    let chord = sec.chord_at(bar * 16);
                    write_bass_bar(&mut arr, t_bass, start, chord, root_midi, mode, 30, 50, RACER_BASS_INTRO, 0.9);
                    for &s in &[0u8, 8] { arr.add(t_drums_low, start + s as u16, 1, 36, 92); }
                    for &s in &[4u8, 12] { arr.add(t_drums_low, start + s as u16, 1, 38, 78); }
                    for s in (0u8..16).step_by(2) {
                        arr.add(t_drums_high, start + s as u16, 1, 42, if s % 4 == 0 { 66 } else { 52 });
                    }
                    let order = ARP_ORDERS[bar as usize % ARP_ORDERS.len()];
                    write_arp_bar(&mut arr, t_arp, start, chord, root_midi, mode, 2, &order, &[0, 2, 4, 6, 8, 10, 12, 14], 2, 60, 0.95);
                    if bar + 1 == sec.bars {
                        let v = chord.voicing(root_midi, mode, 72, 92);
                        if let Some(&m) = v.first() {
                            arr.add(t_bell, start, 4, m + 12, 62);
                        }
                        arr.add(t_cym, start, 16, 60, 82);
                        arr.add(t_drums_high, start, 1, 49, 84);
                    }
                }
                write_chords_voiced(&mut arr, t_strings, &PlannedSection { role: sec.role, start_bar: last_bar, bars: 1, energy: sec.energy, chords: vec![sec.chord_at((sec.bars - 1) * 16)] }, root_midi, mode, 72, 90, 16, 56, 0.95, 3);
            }
        }
    }
    let _ = rng_unused(brief);
    Ok(arr)
}

fn rng_unused(_brief: &SongBrief) {}

fn vclamp(v: f32) -> u8 {
    v.round().clamp(18.0, 125.0) as u8
}

// ---------------------------------------------------------------------------
// Style 2: Toon — cartoon polka / comedy chase
// ---------------------------------------------------------------------------

const TOON_BASS_INTRO: &[(u8, u8, i32, u8)] = &[(0, 3, 0, 100), (4, 2, 4, 86), (8, 3, 0, 100), (12, 2, 4, 86)];
const TOON_BASS_VERSE: &[(u8, u8, i32, u8)] = &[
    (0, 3, 0, 102), (4, 2, 4, 86), (8, 3, 0, 102), (12, 2, 4, 88), (14, 2, 5, 84),
];
const TOON_BASS_CHORUS: &[(u8, u8, i32, u8)] = &[
    (0, 2, 0, 106), (2, 2, 4, 90), (4, 2, 0, 98), (6, 2, 4, 90),
    (8, 2, 0, 106), (10, 2, 4, 90), (12, 2, 0, 98), (14, 2, 5, 92),
];
const TOON_BASS_BREAK: &[(u8, u8, i32, u8)] = &[(0, 6, 0, 100), (6, 2, 0, 86), (8, 6, 4, 94), (14, 2, 0, 88)];

fn compose_toon(
    brief: &SongBrief,
    model: &StyleModel,
    sections: &[PlannedSection],
    root_midi: u8,
    mode: SongMode,
    total_bars: u16,
) -> Result<Arr> {
    let style = SongStyleId::Toon;
    let mut arr = Arr::new(Vec::new(), total_bars);
    push_form(&mut arr, sections, root_midi, mode);

    let t_lead = arr.track("clarinet", 0.95);
    let t_picc = arr.track("piccolo", 0.70);
    let t_bass = arr.track("bassoon", 0.96);
    let t_piano = arr.track("piano", 0.82);
    let t_pizz = arr.track("pizzicato", 0.72);
    let t_bells = arr.track("bells", 0.55);
    let t_tbn = arr.track("trombones", 0.72);
    let t_drums_low = arr.track("drums", 0.98);
    let t_drums_high = arr.track("drums", 0.85);

    let mut mr = Rng::new(mix_seed(brief.seed, "toon-motifs"));
    let verse_harm = [Chord::new(0, Triad), Chord::new(3, Triad), Chord::new(4, Triad), Chord::new(0, Triad)];
    let hook_harm = [Chord::new(3, Triad), Chord::new(0, Triad), Chord::new(4, Triad), Chord::new(0, Triad)];
    let break_harm = [Chord::new(1, Triad), Chord::new(4, Seventh), Chord::new(0, Triad), Chord::new(0, Triad)];
    let hook_a = generate_motif(style, model, &mut mr, root_midi, mode, &hook_harm, 2, 8, (2, 15), MelodyRole::Hook, 104);
    let hook_b = generate_motif(style, model, &mut mr, root_midi, mode, &hook_harm, 2, 8, (3, 15), MelodyRole::Hook, 102);
    let verse_a = generate_motif(style, model, &mut mr, root_midi, mode, &verse_harm, 2, 5, (0, 12), MelodyRole::Verse, 98);
    let verse_b = generate_motif(style, model, &mut mr, root_midi, mode, &verse_harm, 2, 6, (0, 12), MelodyRole::Verse, 96);
    let break_a = generate_motif(style, model, &mut mr, root_midi, mode, &break_harm, 2, 4, (-2, 10), MelodyRole::Bridge, 90);
    let intro_m = apply_transform(&apply_transform(&hook_a, MotifTransform::Thin, (-1, 11)), MotifTransform::Octave(-1), (-1, 11));
    let outro_m = apply_transform(&apply_transform(&hook_b, MotifTransform::Thin, (-1, 11)), MotifTransform::Octave(-1), (-1, 11));

    arr.motifs.push(motif_info("hook", "hook", &hook_a, &[MotifTransform::Identity, MotifTransform::Octave(1)]));
    arr.motifs.push(motif_info("hook-answer", "hook", &hook_b, &[MotifTransform::Identity, MotifTransform::Octave(1)]));
    arr.motifs.push(motif_info("verse", "verse", &verse_a, &[MotifTransform::Identity, MotifTransform::Ornament]));
    arr.motifs.push(motif_info("verse-answer", "verse", &verse_b, &[MotifTransform::Identity]));
    arr.motifs.push(motif_info("break", "bridge", &break_a, &[MotifTransform::Identity]));
    arr.motifs.push(motif_info("intro", "hook", &intro_m, &[MotifTransform::Thin, MotifTransform::Octave(-1)]));
    arr.motifs.push(motif_info("outro", "hook", &outro_m, &[MotifTransform::Thin, MotifTransform::Octave(-1)]));

    let mut ar = Rng::new(mix_seed(brief.seed, "toon-arp"));
    let mut verse_n = 0usize;
    let mut chorus_n = 0usize;

    for sec in sections {
        let base = sec.start_bar * 16;
        let last_bar = sec.start_bar + sec.bars - 1;
        match sec.role {
            SectionRole::Intro => {
                write_motif_part(&mut arr, t_lead, &intro_m, sec, 0, sec.bars.min(2), root_midi, mode, 0.92);
                for bar in 0..sec.bars {
                    let start = (sec.start_bar + bar) * 16;
                    let chord = sec.chord_at(bar * 16);
                    write_bass_bar(&mut arr, t_bass, start, chord, root_midi, mode, 36, 50, TOON_BASS_INTRO, 0.96);
                    // piano oom-pah stabs
                    let mut v = chord.voicing(root_midi, mode, 55, 74);
                    v.truncate(3);
                    for &s in &[2u8, 6, 10, 14] {
                        for m in &v {
                            arr.add(t_piano, start + s as u16, 2, *m, 70);
                        }
                    }
                    // bouncy intro drums
                    arr.add(t_drums_low, start, 1, 36, 96);
                    arr.add(t_drums_low, start + 8, 1, 36, 88);
                    arr.add(t_drums_low, start + 4, 1, 38, 78);
                    arr.add(t_drums_low, start + 12, 1, 38, 82);
                    for &s in &[2u8, 6, 10, 14] { arr.add(t_drums_high, start + s as u16, 1, 42, 62); }
                    for &s in &[4u8, 12] { arr.add(t_drums_high, start + s as u16, 1, 56, 76); }
                    if bar == 0 {
                        let vv = chord.voicing(root_midi, mode, 72, 94);
                        if let Some(&m) = vv.first() { arr.add(t_bells, start + 4, 4, m + 12, 66); }
                    }
                    if bar + 1 == sec.bars {
                        for &(s, k, vv) in &[(12u8, 47u8, 84u8), (13, 47, 78), (14, 45, 92), (15, 41, 98)] {
                            arr.add(t_drums_low, start + s as u16, 1, k as i32, vv);
                        }
                    }
                }
            }
            SectionRole::Verse => {
                let mut a = verse_a.clone();
                let mut transforms = vec![MotifTransform::Identity];
                if verse_n > 0 {
                    a = apply_transform(&a, MotifTransform::Ornament, (0, 12));
                    transforms.push(MotifTransform::Ornament);
                }
                write_motif_part(&mut arr, t_lead, &a, sec, 0, 2, root_midi, mode, 1.0);
                write_motif_part(&mut arr, t_lead, &verse_b, sec, 2, 2, root_midi, mode, 1.0);
                // piccolo echoes the answer an octave up in the second half
                write_motif_part(&mut arr, t_picc, &shift_motif(&verse_b, 7), sec, 2, 2, root_midi, mode, 0.78);
                arr.motifs.push(motif_info(
                    if verse_n == 0 { "verse-lead" } else { "verse-variation" },
                    "verse",
                    &a,
                    &transforms,
                ));
                for bar in 0..sec.bars {
                    let start = (sec.start_bar + bar) * 16;
                    let chord = sec.chord_at(bar * 16);
                    let vmu = scale_vel(1.0, sec.energy);
                    write_bass_bar(&mut arr, t_bass, start, chord, root_midi, mode, 36, 50, TOON_BASS_VERSE, vmu);
                    // piano off-beat chords
                    let mut v = chord.voicing(root_midi, mode, 55, 74);
                    v.truncate(3);
                    for &s in &[2u8, 6, 10, 14] {
                        for m in &v { arr.add(t_piano, start + s as u16, 2, *m, vclamp(72.0 * vmu)); }
                    }
                    // pizzicato 8th-note tick-tock arpeggio
                    let order = ARP_ORDERS[ar.below(ARP_ORDERS.len())];
                    write_arp_bar(&mut arr, t_pizz, start, chord, root_midi, mode, 1, &order, &[0, 2, 4, 6, 8, 10, 12, 14], 2, 68, vmu);
                    // drums
                    arr.add(t_drums_low, start, 1, 36, 106);
                    arr.add(t_drums_low, start + 6, 1, 36, 88);
                    arr.add(t_drums_low, start + 8, 1, 36, 100);
                    arr.add(t_drums_low, start + 14, 1, 36, 86);
                    arr.add(t_drums_low, start + 4, 1, 38, 92);
                    arr.add(t_drums_low, start + 12, 1, 38, 96);
                    for &s in &[2u8, 6, 10, 14] { arr.add(t_drums_high, start + s as u16, 1, 42, 68); }
                    for &s in &[0u8, 4, 8, 12] { arr.add(t_drums_high, start + s as u16, 1, 54, 58); }
                    if bar + 1 == sec.bars {
                        for &(s, k, vv) in &[(12u8, 50u8, 88u8), (13, 48, 92), (14, 45, 96), (15, 41, 102)] {
                            arr.add(t_drums_low, start + s as u16, 1, k as i32, vv);
                        }
                    }
                }
                verse_n += 1;
            }
            SectionRole::Chorus => {
                let mut a = hook_a.clone();
                let mut transforms = vec![MotifTransform::Identity];
                if chorus_n > 0 {
                    a = apply_transform(&a, MotifTransform::Ornament, (2, 15));
                    transforms.push(MotifTransform::Ornament);
                }
                write_motif_part(&mut arr, t_lead, &a, sec, 0, 2, root_midi, mode, 1.0);
                write_motif_part(&mut arr, t_lead, &hook_b, sec, 2, 2, root_midi, mode, 1.0);
                write_motif_part(&mut arr, t_picc, &shift_motif(&hook_b, 7), sec, 2, 2, root_midi, mode, 0.82);
                arr.motifs.push(motif_info(
                    if chorus_n == 0 { "chorus-lead" } else { "chorus-variation" },
                    "hook",
                    &a,
                    &transforms,
                ));
                for bar in 0..sec.bars {
                    let start = (sec.start_bar + bar) * 16;
                    let chord = sec.chord_at(bar * 16);
                    let vmu = scale_vel(1.0, sec.energy);
                    write_bass_bar(&mut arr, t_bass, start, chord, root_midi, mode, 36, 50, TOON_BASS_CHORUS, vmu);
                    // piano chords + low on-beat root
                    let mut v = chord.voicing(root_midi, mode, 55, 74);
                    v.truncate(3);
                    for &s in &[2u8, 6, 10, 14] {
                        for m in &v { arr.add(t_piano, start + s as u16, 2, *m, vclamp(74.0 * vmu)); }
                    }
                    for &s in &[0u8, 4, 8, 12] {
                        arr.add(t_piano, start + s as u16, 1, chord.root_midi(root_midi, mode, 43, 55), vclamp(78.0 * vmu));
                    }
                    // pizzicato 16th sparkle
                    let order = ARP_ORDERS[ar.below(ARP_ORDERS.len())];
                    write_arp_bar(&mut arr, t_pizz, start, chord, root_midi, mode, 1, &order, &[0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15], 1, 72, vmu);
                    // piccolo chirps in the first two bars
                    if bar < 2 {
                        write_arp_bar(&mut arr, t_picc, start, chord, root_midi, mode, 3, &[3, 1], &[6, 14], 1, 70, vmu);
                    }
                    // trombone comic stabs
                    let stab_root = chord.root_midi(root_midi, mode, 45, 57);
                    let stab_fifth = stab_root + degree_midi(0, mode, 4);
                    for &s in &[4u8, 12] {
                        arr.add(t_tbn, start + s as u16, 2, stab_root, vclamp(86.0 * vmu));
                        arr.add(t_tbn, start + s as u16, 2, stab_fifth, vclamp(82.0 * vmu));
                    }
                    if ar.chance(0.4) {
                        arr.add(t_tbn, start + 14, 1, stab_root, vclamp(76.0 * vmu));
                    }
                    // bells
                    if bar == 0 || bar == 2 {
                        let vv = chord.voicing(root_midi, mode, 72, 94);
                        if let Some(&m) = vv.first() { arr.add(t_bells, start, 4, m + 12, vclamp(68.0 * vmu)); }
                    }
                    // drums
                    arr.add(t_drums_low, start, 1, 36, 108);
                    arr.add(t_drums_low, start + 8, 1, 36, 102);
                    if bar % 2 == 1 { arr.add(t_drums_low, start + 14, 1, 36, 86); }
                    arr.add(t_drums_low, start + 4, 1, 38, 96);
                    arr.add(t_drums_low, start + 12, 1, 38, 100);
                    arr.add(t_drums_low, start + 12, 1, 39, 80);
                    if bar == 0 { arr.add(t_drums_high, start, 1, 49, 94); }
                    for s in (0u8..16).step_by(2) {
                        arr.add(t_drums_high, start + s as u16, 1, 42, if s % 4 == 0 { 78 } else { 66 });
                    }
                    for &s in &[6u8, 14] { arr.add(t_drums_high, start + s as u16, 1, 46, 70); }
                    for &s in &[0u8, 4, 8, 12] { arr.add(t_drums_high, start + s as u16, 1, 54, 66); }
                    if bar + 1 == sec.bars {
                        for &(s, k, vv) in &[(12u8, 50u8, 90u8), (13, 48, 94), (14, 45, 98), (15, 41, 104)] {
                            arr.add(t_drums_low, start + s as u16, 1, k as i32, vv);
                        }
                    }
                }
                chorus_n += 1;
            }
            SectionRole::Break | SectionRole::Bridge => {
                // Stop-time comic break: trombone "wah-wah" line, sparse lead.
                let m = apply_transform(&break_a, MotifTransform::Thin, (-2, 10));
                write_motif_part(&mut arr, t_lead, &m, sec, 0, sec.bars.min(2), root_midi, mode, 0.86);
                arr.motifs.push(motif_info("break-lead", "bridge", &m, &[MotifTransform::Thin]));
                for bar in 0..sec.bars {
                    let start = (sec.start_bar + bar) * 16;
                    let chord = sec.chord_at(bar * 16);
                    write_bass_bar(&mut arr, t_bass, start, chord, root_midi, mode, 36, 50, TOON_BASS_BREAK, 0.96);
                    // sustained piano chords
                    let mut v = chord.voicing(root_midi, mode, 55, 74);
                    v.truncate(3);
                    for &s in &[0u8, 8] {
                        for m in &v { arr.add(t_piano, start + s as u16, 8, *m, 60); }
                    }
                    // stop-time hits
                    arr.add(t_drums_low, start, 1, 36, 104);
                    arr.add(t_drums_low, start + 8, 1, 36, 96);
                    arr.add(t_drums_low, start + 4, 1, 38, 96);
                    arr.add(t_drums_low, start + 12, 1, 38, 92);
                    for &s in &[0u8, 4, 8, 12] { arr.add(t_drums_high, start + s as u16, 1, 56, 78); }
                    if bar == 0 {
                        let vv = chord.voicing(root_midi, mode, 72, 94);
                        if let Some(&mm) = vv.first() { arr.add(t_bells, start, 4, mm + 12, 68); }
                    }
                    if bar + 1 == sec.bars {
                        for (i, s) in [8u8, 9, 10, 11, 12, 13, 14, 15].iter().enumerate() {
                            let key = [50u8, 50, 48, 48, 47, 47, 45, 41][i];
                            arr.add(t_drums_low, start + *s as u16, 1, key as i32, 62 + (i as u8) * 7);
                        }
                        arr.add(t_drums_high, start, 1, 49, 90);
                    }
                }
                // comic trombone line: "wah-wah-wah-waaah"
                let root_hi = (root_midi as i32 + 12).clamp(48, 68) as u8;
                let line: &[(u8, u8, i32, u8)] = &[
                    (0, 2, 4, 106), (6, 2, 4, 100), (10, 4, 3, 92),
                    (16, 2, 2, 100), (20, 2, 1, 92), (24, 8, 0, 84),
                ];
                let limit = sec.bars * 16;
                for &(step, len, deg, vel) in line {
                    if (step as u16) + (len as u16) <= limit {
                        arr.add(t_tbn, base + step as u16, len as u16, degree_midi(root_hi, mode, deg), vclamp(vel as f32 * (0.85 + 0.2 * sec.energy)));
                    }
                }
            }
            _ => {
                // Outro
                write_motif_part(&mut arr, t_lead, &outro_m, sec, 0, sec.bars.min(2), root_midi, mode, 0.9);
                for bar in 0..sec.bars {
                    let start = (sec.start_bar + bar) * 16;
                    let chord = sec.chord_at(bar * 16);
                    write_bass_bar(&mut arr, t_bass, start, chord, root_midi, mode, 36, 50, TOON_BASS_INTRO, 0.92);
                    let mut v = chord.voicing(root_midi, mode, 55, 74);
                    v.truncate(3);
                    for &s in &[2u8, 6, 10, 14] {
                        for m in &v { arr.add(t_piano, start + s as u16, 2, *m, 64); }
                    }
                    arr.add(t_drums_low, start, 1, 36, 96);
                    arr.add(t_drums_low, start + 8, 1, 36, 90);
                    arr.add(t_drums_low, start + 4, 1, 38, 82);
                    arr.add(t_drums_low, start + 12, 1, 38, 84);
                    for &s in &[2u8, 6, 10, 14] { arr.add(t_drums_high, start + s as u16, 1, 42, 60); }
                    for &s in &[4u8, 12] { arr.add(t_drums_high, start + s as u16, 1, 56, 72); }
                    if bar + 1 == sec.bars {
                        let vv = chord.voicing(root_midi, mode, 72, 94);
                        if let Some(&mm) = vv.first() { arr.add(t_bells, start, 8, mm + 12, 66); }
                        arr.add(t_drums_high, start, 1, 49, 84);
                    }
                }
                let _ = last_bar;
            }
        }
    }
    let _ = (&t_pizz, &t_tbn);
    Ok(arr)
}

// ---------------------------------------------------------------------------
// Style 3: Kitchen — disco-funk
// ---------------------------------------------------------------------------

const KITCHEN_BASS_INTRO: &[(u8, u8, i32, u8)] = &[
    (0, 2, 0, 98), (4, 2, 0, 84), (6, 2, 7, 88), (8, 2, 0, 98), (12, 2, 0, 84), (14, 2, 4, 86),
];
const KITCHEN_BASS_VERSE: &[(u8, u8, i32, u8)] = &[
    (0, 1, 0, 108), (2, 1, 7, 88), (3, 1, 0, 84), (6, 1, 4, 94), (7, 1, 0, 86),
    (8, 1, 0, 106), (10, 1, 7, 90), (11, 1, 0, 84), (13, 1, 4, 88), (14, 1, 5, 92), (15, 1, 4, 84),
];
const KITCHEN_BASS_CHORUS: &[(u8, u8, i32, u8)] = &[
    (0, 2, 0, 108), (2, 2, 7, 92), (4, 2, 0, 100), (6, 2, 7, 92),
    (8, 2, 0, 108), (10, 2, 7, 92), (12, 2, 0, 100), (14, 1, 7, 94), (15, 1, 4, 88),
];
const KITCHEN_BASS_BRIDGE: &[(u8, u8, i32, u8)] = &[(0, 6, 0, 100), (6, 2, 7, 86), (8, 6, 0, 96), (14, 2, 4, 88)];

fn compose_kitchen(
    brief: &SongBrief,
    model: &StyleModel,
    sections: &[PlannedSection],
    root_midi: u8,
    mode: SongMode,
    total_bars: u16,
) -> Result<Arr> {
    let style = SongStyleId::Kitchen;
    let mut arr = Arr::new(Vec::new(), total_bars);
    push_form(&mut arr, sections, root_midi, mode);

    let t_lead = arr.track("sax", 0.95);
    let t_trp = arr.track("trumpets", 0.70);
    let t_brass = arr.track("brass_section", 0.82);
    let t_bass = arr.track("synth_bass", 1.0);
    let t_organ = arr.track("organ", 0.76);
    let t_piano = arr.track("piano", 0.82);
    let t_strings = arr.track("strings_ensemble", 0.72);
    let t_drums_low = arr.track("drums", 0.98);
    let t_drums_high = arr.track("drums", 0.85);

    let mut mr = Rng::new(mix_seed(brief.seed, "kitchen-motifs"));
    let verse_harm = [Chord::new(0, Seventh), Chord::new(3, Seventh), Chord::new(0, Seventh), Chord::new(3, Seventh)];
    let hook_harm = [Chord::new(3, Seventh), Chord::new(6, Seventh), Chord::new(0, Seventh), Chord::new(0, Seventh)];
    let bridge_harm = [Chord::new(2, Seventh), Chord::new(3, Seventh), Chord::new(0, Seventh), Chord::new(0, Seventh)];
    let hook_a = generate_motif(style, model, &mut mr, root_midi, mode, &hook_harm, 2, 8, (2, 14), MelodyRole::Hook, 104);
    let hook_b = generate_motif(style, model, &mut mr, root_midi, mode, &hook_harm, 2, 8, (2, 14), MelodyRole::Hook, 102);
    let verse_a = generate_motif(style, model, &mut mr, root_midi, mode, &verse_harm, 2, 5, (0, 11), MelodyRole::Verse, 96);
    let verse_b = generate_motif(style, model, &mut mr, root_midi, mode, &verse_harm, 2, 5, (0, 11), MelodyRole::Verse, 94);
    let bridge_a = generate_motif(style, model, &mut mr, root_midi, mode, &bridge_harm, 2, 6, (0, 12), MelodyRole::Bridge, 92);
    let intro_m = apply_transform(&hook_a, MotifTransform::Thin, (0, 12));
    let outro_m = apply_transform(&verse_a, MotifTransform::Thin, (0, 11));

    arr.motifs.push(motif_info("hook", "hook", &hook_a, &[MotifTransform::Identity, MotifTransform::Octave(1)]));
    arr.motifs.push(motif_info("hook-answer", "hook", &hook_b, &[MotifTransform::Identity, MotifTransform::Octave(1)]));
    arr.motifs.push(motif_info("verse", "verse", &verse_a, &[MotifTransform::Identity, MotifTransform::Ornament]));
    arr.motifs.push(motif_info("verse-answer", "verse", &verse_b, &[MotifTransform::Identity]));
    arr.motifs.push(motif_info("bridge", "bridge", &bridge_a, &[MotifTransform::Identity]));
    arr.motifs.push(motif_info("intro", "hook", &intro_m, &[MotifTransform::Thin]));
    arr.motifs.push(motif_info("outro", "verse", &outro_m, &[MotifTransform::Thin]));

    let mut ar = Rng::new(mix_seed(brief.seed, "kitchen-groove"));
    let mut verse_n = 0usize;
    let mut chorus_n = 0usize;

    for sec in sections {
        let _base = sec.start_bar * 16;
        let last_bar = sec.start_bar + sec.bars - 1;
        let vmu = scale_vel(1.0, sec.energy);
        match sec.role {
            SectionRole::Intro => {
                write_motif_part(&mut arr, t_lead, &intro_m, sec, 0, sec.bars.min(2), root_midi, mode, 0.92);
                for bar in 0..sec.bars {
                    let start = (sec.start_bar + bar) * 16;
                    let chord = sec.chord_at(bar * 16);
                    write_bass_bar(&mut arr, t_bass, start, chord, root_midi, mode, 30, 46, KITCHEN_BASS_INTRO, vmu);
                    // organ sustained chord
                    let mut v = chord.voicing(root_midi, mode, 52, 72);
                    v.truncate(4);
                    for m in &v { arr.add(t_organ, start, 16, *m, 56); }
                    // light funk drums
                    arr.add(t_drums_low, start, 1, 36, 88);
                    arr.add(t_drums_low, start + 8, 1, 36, 84);
                    arr.add(t_drums_low, start + 4, 1, 37, 76);
                    arr.add(t_drums_low, start + 12, 1, 37, 80);
                    for s in (0u8..16).step_by(2) {
                        arr.add(t_drums_high, start + s as u16, 1, 42, if s % 4 == 0 { 68 } else { 56 });
                    }
                    if bar + 1 == sec.bars {
                        let sb = chord.root_midi(root_midi, mode, 48, 60);
                        arr.add(t_brass, start + 8, 2, sb, 84);
                        arr.add(t_brass, start + 8, 2, sb + degree_midi(0, mode, 4), 80);
                        arr.add(t_brass, start + 12, 2, sb, 88);
                        arr.add(t_brass, start + 12, 2, sb + degree_midi(0, mode, 4), 84);
                    }
                }
            }
            SectionRole::Verse => {
                let mut a = verse_a.clone();
                let mut transforms = vec![MotifTransform::Identity];
                if verse_n > 0 {
                    a = apply_transform(&a, MotifTransform::Ornament, (0, 11));
                    transforms.push(MotifTransform::Ornament);
                }
                write_motif_part(&mut arr, t_lead, &a, sec, 0, 2, root_midi, mode, 1.0);
                write_motif_part(&mut arr, t_lead, &verse_b, sec, 2, 2, root_midi, mode, 1.0);
                arr.motifs.push(motif_info(
                    if verse_n == 0 { "verse-lead" } else { "verse-variation" },
                    "verse",
                    &a,
                    &transforms,
                ));
                for bar in 0..sec.bars {
                    let start = (sec.start_bar + bar) * 16;
                    let chord = sec.chord_at(bar * 16);
                    write_bass_bar(&mut arr, t_bass, start, chord, root_midi, mode, 30, 46, KITCHEN_BASS_VERSE, vmu);
                    // organ comp
                    let mut v = chord.voicing(root_midi, mode, 52, 72);
                    v.truncate(4);
                    for m in &v { arr.add(t_organ, start, 12, *m, 54); }
                    // piano syncopated chords
                    let mut pv = chord.voicing(root_midi, mode, 57, 76);
                    pv.truncate(3);
                    for &s in &[2u8, 6, 10, 14] {
                        for m in &pv { arr.add(t_piano, start + s as u16, 2, *m, vclamp(74.0 * vmu)); }
                    }
                    // brass soft answers at bar end
                    if bar % 2 == 1 {
                        let sb = chord.root_midi(root_midi, mode, 48, 60);
                        arr.add(t_brass, start + 6, 2, sb, 76);
                        arr.add(t_brass, start + 6, 2, sb + degree_midi(0, mode, 4), 72);
                        arr.add(t_brass, start + 14, 2, sb + degree_midi(0, mode, 4), 78);
                    }
                    // trumpet fill on the final beat of the verse
                    if bar + 1 == sec.bars {
                        let fill_root = chord.root_midi(root_midi, mode, 50, 62);
                        for (i, off) in [0i32, 2, 4, 7].iter().enumerate() {
                            arr.add(t_trp, start + 12 + i as u16, 1, fill_root + degree_midi(0, mode, *off) + 12, vclamp(74.0 + i as f32 * 6.0));
                        }
                    }
                    // funk drums
                    for &(s, vv) in &[(0u8, 108u8), (3, 90), (6, 100), (10, 94)] {
                        arr.add(t_drums_low, start + s as u16, 1, 36, vv);
                    }
                    arr.add(t_drums_low, start + 4, 1, 38, 96);
                    arr.add(t_drums_low, start + 12, 1, 38, 98);
                    if ar.chance(0.7) { arr.add(t_drums_low, start + 9, 1, 38, 34); }
                    if ar.chance(0.6) { arr.add(t_drums_low, start + 15, 1, 38, 38); }
                    for s in 0u8..16 {
                        let vv = if s % 4 == 0 { 78 } else if s % 2 == 0 { 62 } else { 48 };
                        arr.add(t_drums_high, start + s as u16, 1, 42, vv);
                    }
                    arr.add(t_drums_high, start + 14, 1, 46, 74);
                    if bar + 1 == sec.bars {
                        for &(s, k, vv) in &[(13u8, 47u8, 84u8), (14, 45, 90), (15, 41, 98)] {
                            arr.add(t_drums_low, start + s as u16, 1, k as i32, vv);
                        }
                    }
                }
                verse_n += 1;
            }
            SectionRole::Chorus => {
                let mut a = hook_a.clone();
                let mut transforms = vec![MotifTransform::Identity];
                if chorus_n > 0 {
                    a = apply_transform(&a, MotifTransform::Ornament, (2, 14));
                    transforms.push(MotifTransform::Ornament);
                }
                write_motif_part(&mut arr, t_lead, &a, sec, 0, 2, root_midi, mode, 1.0);
                write_motif_part(&mut arr, t_lead, &hook_b, sec, 2, 2, root_midi, mode, 1.0);
                write_motif_part(&mut arr, t_trp, &shift_motif(&a, 7), sec, 0, 2, root_midi, mode, 0.82);
                write_motif_part(&mut arr, t_trp, &shift_motif(&hook_b, 7), sec, 2, 2, root_midi, mode, 0.82);
                arr.motifs.push(motif_info(
                    if chorus_n == 0 { "chorus-lead" } else { "chorus-variation" },
                    "hook",
                    &a,
                    &transforms,
                ));
                // disco strings
                write_chords_voiced(&mut arr, t_strings, sec, root_midi, mode, 64, 86, 16, 66, vmu, 3);
                for bar in 0..sec.bars {
                    let start = (sec.start_bar + bar) * 16;
                    let chord = sec.chord_at(bar * 16);
                    write_bass_bar(&mut arr, t_bass, start, chord, root_midi, mode, 30, 46, KITCHEN_BASS_CHORUS, vmu);
                    // organ stabs on the off-beats
                    let mut v = chord.voicing(root_midi, mode, 52, 72);
                    v.truncate(4);
                    for &s in &[6u8, 14] {
                        for m in &v { arr.add(t_organ, start + s as u16, 2, *m, vclamp(68.0 * vmu)); }
                    }
                    // piano comping
                    let mut pv = chord.voicing(root_midi, mode, 57, 76);
                    pv.truncate(3);
                    for &s in &[2u8, 6, 10, 14] {
                        for m in &pv { arr.add(t_piano, start + s as u16, 2, *m, vclamp(78.0 * vmu)); }
                    }
                    for &s in &[0u8, 8] {
                        arr.add(t_piano, start + s as u16, 1, chord.root_midi(root_midi, mode, 46, 58), vclamp(80.0 * vmu));
                    }
                    // brass stabs
                    let sb = chord.root_midi(root_midi, mode, 48, 60);
                    let sf = sb + degree_midi(0, mode, 4);
                    for &s in &[4u8, 12] {
                        arr.add(t_brass, start + s as u16, 2, sb, vclamp(94.0 * vmu));
                        arr.add(t_brass, start + s as u16, 2, sf, vclamp(90.0 * vmu));
                    }
                    if bar % 2 == 1 {
                        arr.add(t_brass, start + 14, 1, sb, vclamp(84.0 * vmu));
                        arr.add(t_brass, start + 14, 1, sf, vclamp(80.0 * vmu));
                    }
                    // disco drums
                    for &s in &[0u8, 4, 8, 12] {
                        arr.add(t_drums_low, start + s as u16, 1, 36, if s == 0 || s == 8 { 110 } else { 100 });
                    }
                    arr.add(t_drums_low, start + 4, 1, 38, 102);
                    arr.add(t_drums_low, start + 12, 1, 38, 104);
                    arr.add(t_drums_low, start + 12, 1, 39, 86);
                    if bar == 0 { arr.add(t_drums_high, start, 1, 49, 96); }
                    for &s in &[2u8, 6, 10, 14] { arr.add(t_drums_high, start + s as u16, 1, 46, 80); }
                    for s in 0u8..16 {
                        let vv = if s % 4 == 0 { 70 } else if s % 2 == 0 { 56 } else { 44 };
                        arr.add(t_drums_high, start + s as u16, 1, 42, vv);
                    }
                    for s in (0u8..16).step_by(2) { arr.add(t_drums_high, start + s as u16, 1, 54, 64); }
                    if bar + 1 == sec.bars {
                        for &(s, k, vv) in &[(13u8, 47u8, 88u8), (14, 45, 94), (15, 41, 102)] {
                            arr.add(t_drums_low, start + s as u16, 1, k as i32, vv);
                        }
                    }
                }
                chorus_n += 1;
            }
            SectionRole::Bridge | SectionRole::Break => {
                write_motif_part(&mut arr, t_lead, &bridge_a, sec, 0, sec.bars.min(2), root_midi, mode, 0.95);
                arr.motifs.push(motif_info("bridge-lead", "bridge", &bridge_a, &[MotifTransform::Identity]));
                for bar in 0..sec.bars {
                    let start = (sec.start_bar + bar) * 16;
                    let chord = sec.chord_at(bar * 16);
                    write_bass_bar(&mut arr, t_bass, start, chord, root_midi, mode, 30, 46, KITCHEN_BASS_BRIDGE, 0.96);
                    let mut v = chord.voicing(root_midi, mode, 52, 72);
                    v.truncate(4);
                    for m in &v { arr.add(t_organ, start, 16, *m, 56); }
                    let mut sv = chord.voicing(root_midi, mode, 64, 86);
                    sv.truncate(3);
                    for m in &sv { arr.add(t_strings, start, 16, *m, 54); }
                    // breakbeat drums
                    for &(s, vv) in &[(0u8, 104u8), (6, 92), (10, 96)] {
                        arr.add(t_drums_low, start + s as u16, 1, 36, vv);
                    }
                    arr.add(t_drums_low, start + 4, 1, 38, 94);
                    arr.add(t_drums_low, start + 12, 1, 38, 96);
                    for &s in &[6u8, 14] { arr.add(t_drums_high, start + s as u16, 1, 46, 76); }
                    for s in (0u8..16).step_by(2) { arr.add(t_drums_high, start + s as u16, 1, 42, if s % 4 == 0 { 64 } else { 52 }); }
                    if bar + 1 == sec.bars {
                        arr.add(t_brass, start + 8, 4, chord.root_midi(root_midi, mode, 48, 60), 84);
                        arr.add(t_brass, start + 8, 4, chord.root_midi(root_midi, mode, 48, 60) + degree_midi(0, mode, 4), 80);
                        for &(s, k, vv) in &[(13u8, 47u8, 86u8), (14, 45, 92), (15, 41, 100)] {
                            arr.add(t_drums_low, start + s as u16, 1, k as i32, vv);
                        }
                    }
                }
            }
            _ => {
                // Outro
                write_motif_part(&mut arr, t_lead, &outro_m, sec, 0, sec.bars.min(2), root_midi, mode, 0.9);
                for bar in 0..sec.bars {
                    let start = (sec.start_bar + bar) * 16;
                    let chord = sec.chord_at(bar * 16);
                    write_bass_bar(&mut arr, t_bass, start, chord, root_midi, mode, 30, 46, KITCHEN_BASS_INTRO, 0.92);
                    let mut v = chord.voicing(root_midi, mode, 52, 72);
                    v.truncate(4);
                    for m in &v { arr.add(t_organ, start, 16, *m, 54); }
                    let mut pv = chord.voicing(root_midi, mode, 57, 76);
                    pv.truncate(3);
                    for &s in &[2u8, 6, 10, 14] {
                        for m in &pv { arr.add(t_piano, start + s as u16, 2, *m, 64); }
                    }
                    arr.add(t_drums_low, start, 1, 36, 98);
                    arr.add(t_drums_low, start + 8, 1, 36, 92);
                    arr.add(t_drums_low, start + 4, 1, 38, 86);
                    arr.add(t_drums_low, start + 12, 1, 38, 88);
                    for s in (0u8..16).step_by(2) {
                        arr.add(t_drums_high, start + s as u16, 1, 42, if s % 4 == 0 { 68 } else { 54 });
                    }
                    if bar + 1 == sec.bars {
                        let sb = chord.root_midi(root_midi, mode, 48, 60);
                        arr.add(t_brass, start, 4, sb, 92);
                        arr.add(t_brass, start, 4, sb + degree_midi(0, mode, 4), 88);
                        arr.add(t_drums_high, start, 1, 49, 86);
                        let mut sv = chord.voicing(root_midi, mode, 64, 86);
                        sv.truncate(3);
                        for m in &sv { arr.add(t_strings, start, 16, *m, 58); }
                    }
                }
                let _ = last_bar;
            }
        }
    }
    Ok(arr)
}


// ---------------------------------------------------------------------------
// Style 4: Ocean — cinematic ambient
// ---------------------------------------------------------------------------

fn compose_ocean(
    brief: &SongBrief,
    model: &StyleModel,
    sections: &[PlannedSection],
    root_midi: u8,
    mode: SongMode,
    total_bars: u16,
) -> Result<Arr> {
    let style = SongStyleId::Ocean;
    let mut arr = Arr::new(Vec::new(), total_bars);
    push_form(&mut arr, sections, root_midi, mode);

    let t_lead = arr.track("flutes", 0.92);
    let t_pad = arr.track("synth_pad", 0.9);
    let t_choir = arr.track("choir_alto", 0.78);
    let t_strings = arr.track("strings_ensemble", 0.68);
    let t_celesta = arr.track("celesta", 0.68);
    let t_harp = arr.track("harp", 0.7);
    let t_bass = arr.track("synth_bass", 0.95);
    let t_celli = arr.track("celli", 0.66);
    let t_drums_low = arr.track("drums", 0.82);
    let t_drums_high = arr.track("drums", 0.6);
    let t_timp = arr.track("timpani", 0.62);
    let t_cym = arr.track("cymbal", 0.55);
    let t_bells = arr.track("bells", 0.55);

    let mut mr = Rng::new(mix_seed(brief.seed, "ocean-motifs"));
    let verse_harm = [Chord::new(0, Ninth), Chord::new(4, Seventh), Chord::new(5, Seventh), Chord::new(4, Seventh)];
    let hook_harm = [Chord::new(3, Seventh), Chord::new(0, Add9), Chord::new(4, Seventh), Chord::new(5, Seventh)];
    let bridge_harm = [Chord::new(1, Seventh), Chord::new(5, Seventh), Chord::new(3, Seventh), Chord::new(0, Ninth)];
    let hook_a = generate_motif(style, model, &mut mr, root_midi, mode, &hook_harm, 2, 9, (2, 14), MelodyRole::Hook, 94);
    let hook_b = generate_motif(style, model, &mut mr, root_midi, mode, &hook_harm, 2, 9, (3, 14), MelodyRole::Hook, 92);
    let verse_a = generate_motif(style, model, &mut mr, root_midi, mode, &verse_harm, 2, 6, (-1, 11), MelodyRole::Verse, 88);
    let verse_b = generate_motif(style, model, &mut mr, root_midi, mode, &verse_harm, 2, 6, (0, 12), MelodyRole::Verse, 86);
    let bridge_a = generate_motif(style, model, &mut mr, root_midi, mode, &bridge_harm, 2, 4, (-2, 10), MelodyRole::Bridge, 84);
    let calm_a = generate_motif(style, model, &mut mr, root_midi, mode, &verse_harm, 2, 6, (0, 11), MelodyRole::Calm, 82);
    let intro_m = apply_transform(&calm_a, MotifTransform::Thin, (0, 11));
    let outro_m = apply_transform(&apply_transform(&hook_a, MotifTransform::Thin, (-1, 11)), MotifTransform::Octave(-1), (-1, 11));

    arr.motifs.push(motif_info("hook", "hook", &hook_a, &[MotifTransform::Identity]));
    arr.motifs.push(motif_info("hook-answer", "hook", &hook_b, &[MotifTransform::Identity]));
    arr.motifs.push(motif_info("verse", "verse", &verse_a, &[MotifTransform::Identity, MotifTransform::Ornament]));
    arr.motifs.push(motif_info("verse-answer", "verse", &verse_b, &[MotifTransform::Identity]));
    arr.motifs.push(motif_info("bridge", "bridge", &bridge_a, &[MotifTransform::Identity, MotifTransform::Invert]));
    arr.motifs.push(motif_info("intro", "calm", &intro_m, &[MotifTransform::Thin]));
    arr.motifs.push(motif_info("outro", "hook", &outro_m, &[MotifTransform::Thin, MotifTransform::Octave(-1)]));

    let mut ar = Rng::new(mix_seed(brief.seed, "ocean-twinkle"));
    let mut verse_n = 0usize;

    for sec in sections {
        let base = sec.start_bar * 16;
        let last_bar = sec.start_bar + sec.bars - 1;
        let vmu = scale_vel(1.0, sec.energy);
        // Pad: every section, full-bar warm chords.
        write_chords_voiced(&mut arr, t_pad, sec, root_midi, mode, 48, 70, 16, 58, 0.9 + 0.15 * sec.energy, 5);

        match sec.role {
            SectionRole::Intro => {
                write_motif_part(&mut arr, t_lead, &intro_m, sec, sec.bars.saturating_sub(2).min(2), 2, root_midi, mode, 0.9);
                // strings enter softly in the second half
                let half = sec.bars / 2;
                let soft = PlannedSection { role: sec.role, start_bar: sec.start_bar + half, bars: sec.bars - half, energy: sec.energy, chords: sec.chords[half as usize..].to_vec() };
                write_chords_voiced(&mut arr, t_strings, &soft, root_midi, mode, 69, 86, 16, 52, 0.95, 3);
                for bar in 0..sec.bars {
                    let start = (sec.start_bar + bar) * 16;
                    let chord = sec.chord_at(bar * 16);
                    // sub bass long note
                    write_bass_bar(&mut arr, t_bass, start, chord, root_midi, mode, 30, 42, &[(0, 15, 0, 90)], 0.95);
                    // harp arpeggio
                    let order = [0usize, 1, 2, 3, 4 % 4, 3, 2, 1];
                    write_arp_bar(&mut arr, t_harp, start, chord, root_midi, mode, 1, &order, &[0, 2, 4, 6, 8, 10, 12, 14], 2, 66, vmu);
                    // celesta twinkles
                    let order2 = ARP_ORDERS[ar.below(ARP_ORDERS.len())];
                    write_arp_bar(&mut arr, t_celesta, start, chord, root_midi, mode, 3, &order2, &[2, 6, 10, 14], 2, 60, vmu);
                    if bar == 0 {
                        arr.add(t_timp, start, 4, chord.root_midi(root_midi, mode, 38, 50), 72);
                    }
                    if bar + 1 == sec.bars {
                        // swell into the verse
                        arr.add(t_cym, start, 16, 60, 82);
                    }
                }
                let _ = (base, last_bar);
            }
            SectionRole::Verse => {
                let mut a = verse_a.clone();
                let mut transforms = vec![MotifTransform::Identity];
                if verse_n > 0 {
                    a = apply_transform(&a, MotifTransform::Ornament, (-1, 11));
                    transforms.push(MotifTransform::Ornament);
                }
                write_motif_part(&mut arr, t_lead, &a, sec, 0, 2, root_midi, mode, 1.0);
                write_motif_part(&mut arr, t_lead, &verse_b, sec, 2, 2, root_midi, mode, 1.0);
                arr.motifs.push(motif_info(
                    if verse_n == 0 { "verse-lead" } else { "verse-variation" },
                    "verse",
                    &a,
                    &transforms,
                ));
                // choir + strings in the second half
                if sec.bars >= 4 {
                    let second = PlannedSection { role: sec.role, start_bar: sec.start_bar + 2, bars: sec.bars - 2, energy: sec.energy, chords: sec.chords[2..].to_vec() };
                    write_chords_voiced(&mut arr, t_choir, &second, root_midi, mode, 60, 78, 16, 52, vmu, 3);
                    write_chords_voiced(&mut arr, t_strings, &second, root_midi, mode, 69, 86, 16, 50, vmu, 3);
                }
                for bar in 0..sec.bars {
                    let start = (sec.start_bar + bar) * 16;
                    let chord = sec.chord_at(bar * 16);
                    write_bass_bar(&mut arr, t_bass, start, chord, root_midi, mode, 30, 42, &[(0, 15, 0, 92)], vmu);
                    let order = [0usize, 1, 2, 3, 1, 3, 2, 1];
                    write_arp_bar(&mut arr, t_harp, start, chord, root_midi, mode, 1, &order, &[0, 2, 4, 6, 8, 10, 12, 14], 2, 70, vmu);
                    let order2 = ARP_ORDERS[ar.below(ARP_ORDERS.len())];
                    write_arp_bar(&mut arr, t_celesta, start, chord, root_midi, mode, 3, &order2, &[2, 6, 10, 14], 2, 64, vmu);
                    // soft half-time drums
                    arr.add(t_drums_low, start, 1, 36, 84);
                    arr.add(t_drums_low, start + 8, 1, 36, 70);
                    arr.add(t_drums_low, start + 12, 1, 37, 64);
                    for s in (0u8..16).step_by(2) {
                        arr.add(t_drums_high, start + s as u16, 1, 42, if s % 4 == 0 { 50 } else { 42 });
                    }
                    for s in (0u8..16).step_by(2) {
                        arr.add(t_drums_high, start + s as u16, 1, 54, 40);
                    }
                    if bar + 1 == sec.bars {
                        arr.add(t_cym, start, 16, 60, 88);
                    }
                }
                verse_n += 1;
            }
            SectionRole::Chorus => {
                write_motif_part(&mut arr, t_lead, &hook_a, sec, 0, 2, root_midi, mode, 1.0);
                write_motif_part(&mut arr, t_lead, &hook_b, sec, 2, 2, root_midi, mode, 1.0);
                arr.motifs.push(motif_info("chorus-lead", "hook", &hook_a, &[MotifTransform::Identity]));
                write_chords_voiced(&mut arr, t_choir, sec, root_midi, mode, 60, 78, 16, 62, vmu, 4);
                write_chords_voiced(&mut arr, t_strings, sec, root_midi, mode, 69, 86, 16, 60, vmu, 3);
                arr.add(t_bells, base, 16, sec.chord_at(0).root_midi(root_midi, mode, 60, 74) + 12, 70);
                arr.add(t_cym, (sec.start_bar - 1).max(0) * 16, 16, 60, 92);
                arr.add(t_timp, base, 4, sec.chord_at(0).root_midi(root_midi, mode, 38, 50), 104);
                if sec.bars >= 4 {
                    let c2 = sec.chord_at(32);
                    arr.add(t_timp, base + 32, 4, c2.root_midi(root_midi, mode, 38, 50), 92);
                }
                for bar in 0..sec.bars {
                    let start = (sec.start_bar + bar) * 16;
                    let chord = sec.chord_at(bar * 16);
                    write_bass_bar(&mut arr, t_bass, start, chord, root_midi, mode, 30, 42, &[(0, 8, 0, 98), (8, 8, 4, 86)], vmu);
                    // cello counter line
                    let cello_base = root_midi.saturating_sub(12).max(36);
                    for (i, off) in [0i32, 4, 2, 4].iter().enumerate() {
                        let deg = chord.degree as i32 + off;
                        arr.add(t_celli, start + (i as u16) * 4, 4, degree_midi(cello_base, mode, deg), vclamp(70.0 * vmu));
                    }
                    let order = [0usize, 2, 1, 3, 2, 1, 3, 2];
                    write_arp_bar(&mut arr, t_harp, start, chord, root_midi, mode, 1, &order, &[0, 2, 4, 6, 8, 10, 12, 14], 2, 76, vmu);
                    let order2 = ARP_ORDERS[ar.below(ARP_ORDERS.len())];
                    write_arp_bar(&mut arr, t_celesta, start, chord, root_midi, mode, 3, &order2, &[2, 6, 10, 14], 2, 70, vmu);
                    // drums: half-time with gentle build
                    arr.add(t_drums_low, start, 1, 36, 96);
                    arr.add(t_drums_low, start + 6, 1, 36, 84);
                    arr.add(t_drums_low, start + 8, 1, 36, 90);
                    arr.add(t_drums_low, start + 8, 1, 38, 80);
                    arr.add(t_drums_low, start + 8, 1, 39, 66);
                    if bar == 0 { arr.add(t_drums_high, start, 1, 49, 88); }
                    for s in (0u8..16).step_by(2) {
                        arr.add(t_drums_high, start + s as u16, 1, 42, if s % 4 == 0 { 58 } else { 48 });
                    }
                    for &s in &[0u8, 4, 8, 12] { arr.add(t_drums_high, start + s as u16, 1, 51, 72); }
                    if bar + 1 == sec.bars {
                        for &(s, k, vv) in &[(13u8, 47u8, 74u8), (14, 45, 82), (15, 41, 90)] {
                            arr.add(t_drums_low, start + s as u16, 1, k as i32, vv);
                        }
                    }
                }
            }
            SectionRole::Bridge | SectionRole::Break => {
                let m1 = bridge_a.clone();
                let m2 = apply_transform(&bridge_a, MotifTransform::Invert, (-2, 10));
                write_motif_part(&mut arr, t_lead, &m1, sec, 0, 2, root_midi, mode, 0.95);
                if sec.bars >= 4 {
                    write_motif_part(&mut arr, t_lead, &m2, sec, 2, 2, root_midi, mode, 0.92);
                }
                arr.motifs.push(motif_info("bridge-lead", "bridge", &m1, &[MotifTransform::Identity]));
                arr.motifs.push(motif_info("bridge-invert", "bridge", &m2, &[MotifTransform::Invert]));
                write_chords_voiced(&mut arr, t_choir, sec, root_midi, mode, 57, 76, 16, 66, vmu, 4);
                if sec.bars >= 4 {
                    let second = PlannedSection { role: sec.role, start_bar: sec.start_bar + 2, bars: sec.bars - 2, energy: sec.energy, chords: sec.chords[2..].to_vec() };
                    write_chords_voiced(&mut arr, t_strings, &second, root_midi, mode, 69, 86, 16, 56, vmu, 3);
                }
                for bar in 0..sec.bars {
                    let start = (sec.start_bar + bar) * 16;
                    let chord = sec.chord_at(bar * 16);
                    write_bass_bar(&mut arr, t_bass, start, chord, root_midi, mode, 30, 42, &[(0, 15, 0, 94)], vmu);
                    // cello long counter notes
                    let cello_base = root_midi.saturating_sub(12).max(36);
                    for (i, off) in [0i32, 4].iter().enumerate() {
                        arr.add(t_celli, start + (i as u16) * 8, 8, degree_midi(cello_base, mode, chord.degree as i32 + off), vclamp(68.0 * vmu));
                    }
                    let order = [0usize, 1, 2, 3];
                    write_arp_bar(&mut arr, t_harp, start, chord, root_midi, mode, 1, &order, &[0, 4, 8, 12], 4, 64, vmu);
                    write_arp_bar(&mut arr, t_celesta, start, chord, root_midi, mode, 3, &[3, 1], &[4, 12], 2, 60, vmu);
                    if bar % 2 == 0 {
                        arr.add(t_timp, start, 4, chord.root_midi(root_midi, mode, 38, 50), 82);
                    }
                    if bar % 2 == 1 {
                        arr.add(t_drums_low, start, 1, 36, 78);
                        arr.add(t_drums_low, start + 10, 1, 36, 70);
                        arr.add(t_drums_low, start + 12, 1, 37, 64);
                    }
                    for s in (0u8..16).step_by(2) {
                        arr.add(t_drums_high, start + s as u16, 1, 42, if s % 4 == 0 { 52 } else { 42 });
                    }
                    if bar + 1 == sec.bars {
                        arr.add(t_cym, start, 16, 60, 86);
                        arr.add(t_bells, start, 8, chord.root_midi(root_midi, mode, 60, 74) + 12, 64);
                    }
                }
                let _ = last_bar;
            }
            _ => {
                // Outro
                write_motif_part(&mut arr, t_lead, &outro_m, sec, 0, sec.bars.min(2), root_midi, mode, 0.92);
                for bar in 0..sec.bars {
                    let start = (sec.start_bar + bar) * 16;
                    let chord = sec.chord_at(bar * 16);
                    write_bass_bar(&mut arr, t_bass, start, chord, root_midi, mode, 30, 42, &[(0, 15, 0, 90)], 0.95);
                    if bar == 0 {
                        arr.add(t_bells, start, 16, chord.root_midi(root_midi, mode, 60, 74) + 12, 66);
                        let order = [0usize, 1, 2, 3, 2, 1, 2, 1];
                        write_arp_bar(&mut arr, t_harp, start, chord, root_midi, mode, 1, &order, &[0, 2, 4, 6, 8, 10, 12, 14], 2, 62, 0.95);
                    } else {
                        let order = [0usize, 1, 2, 3];
                        write_arp_bar(&mut arr, t_harp, start, chord, root_midi, mode, 1, &order, &[0, 4, 8, 12], 4, 58, 0.95);
                    }
                    let order2 = ARP_ORDERS[ar.below(ARP_ORDERS.len())];
                    write_arp_bar(&mut arr, t_celesta, start, chord, root_midi, mode, 3, &order2, &[2, 6, 10, 14], 2, 60, 0.95);
                }
                let last_chord = sec.chord_at((sec.bars - 1) * 16);
                let tail = PlannedSection { role: sec.role, start_bar: last_bar, bars: 1, energy: sec.energy, chords: vec![last_chord] };
                write_chords_voiced(&mut arr, t_strings, &tail, root_midi, mode, 69, 86, 16, 54, 0.95, 3);
                let _ = last_bar;
            }
        }
    }
    Ok(arr)
}

// ---------------------------------------------------------------------------
// Public API: compose, render, metadata
// ---------------------------------------------------------------------------

/// Metadata of a generated song (JSON is assembled by the host).
#[derive(Clone, Debug, PartialEq)]
pub struct SongInfo {
    pub style: SongStyleId,
    pub title: String,
    pub genre_ru: &'static str,
    pub tags: Vec<&'static str>,
    pub bpm: u16,
    pub root_midi: u8,
    pub mode: SongMode,
    pub bars: u16,
    pub form: Vec<SongSectionInfo>,
    pub motifs: Vec<SongMotifInfo>,
    pub model: StyleModel,
    pub learned: bool,
    pub parts: usize,
    pub notes: usize,
    pub loop_seconds: f64,
}

/// A fully composed song: validated orchestra score plus generator metadata.
#[derive(Clone, Debug)]
pub struct Song {
    pub score: OrchestraScore,
    pub info: SongInfo,
}

impl Song {
    /// Summary of the song for UI/plans.
    pub fn summary(&self) -> String {
        format!(
            "{} · {} BPM · {} bars · {} sections · {} parts · {} notes · {}",
            self.info.title,
            self.info.bpm,
            self.info.bars,
            self.info.form.len(),
            self.info.parts,
            self.info.notes,
            self.info.model.summary()
        )
    }
}

/// Suggests the closest song style for a learned reference card.
pub fn suggest_style_for_card(card: &StyleCard) -> SongStyleId {
    if card.energy < 0.45 && card.brightness < 0.64 {
        SongStyleId::Ocean
    } else if card.brightness > 0.72 && card.energy > 0.5 {
        SongStyleId::Toon
    } else if card.energy > 0.68 {
        SongStyleId::Racer
    } else {
        SongStyleId::Kitchen
    }
}

fn validate_brief(brief: &SongBrief) -> Result<()> {
    if let Some(bpm) = brief.bpm {
        if !(40..=240).contains(&bpm) {
            return Err(AudioError::InvalidArgument(format!("song bpm {bpm} must be in 40..=240")));
        }
    }
    if let Some(root) = brief.root_midi {
        if !(36..=72).contains(&root) {
            return Err(AudioError::InvalidArgument(format!(
                "song root_midi {root} must be in 36..=72"
            )));
        }
    }
    if let Some(bars) = brief.bars {
        if !(4..=SONG_MAX_BARS).contains(&bars) {
            return Err(AudioError::InvalidArgument(format!(
                "song bars {bars} must be in 4..={SONG_MAX_BARS}"
            )));
        }
    }
    for (name, v) in [("energy", brief.energy), ("brightness", brief.brightness), ("density", brief.density)] {
        if let Some(v) = v {
            if !v.is_finite() || !(0.0..=1.0).contains(&v) {
                return Err(AudioError::InvalidArgument(format!(
                    "song {name} must be finite and in 0..=1, got {v}"
                )));
            }
        }
    }
    Ok(())
}

/// Composes a song from a brief with no reference card.
pub fn compose_song(brief: &SongBrief) -> Result<Song> {
    compose_song_conditioned(brief, None)
}

/// Composes a song from a brief, optionally conditioned on learned reference
/// statistics ([`StyleCard`]) — the engine's miniature "style transfer" input.
pub fn compose_song_conditioned(brief: &SongBrief, card: Option<&StyleCard>) -> Result<Song> {
    validate_brief(brief)?;
    if let Some(card) = card {
        card.validate()?;
    }
    let p = profile(brief.style);
    let mut model = StyleModel::train(brief.style, card);
    model.apply_overrides(brief);
    let bpm = brief.bpm.unwrap_or(p.bpm).clamp(40, 240);
    let root_midi = brief.root_midi.unwrap_or(p.root_midi).clamp(36, 72);
    let mode = brief.mode.unwrap_or(p.mode);

    let mut rng = Rng::new(mix_seed(brief.seed, "song-form"));
    let sections = plan_sections(brief.style, &model, &mut rng, brief.bars);
    let total_bars: u16 = sections.last().map(|s| s.start_bar + s.bars).unwrap_or(0);
    if total_bars == 0 || total_bars > SONG_MAX_BARS {
        return Err(AudioError::InvalidArgument(format!(
            "song length {total_bars} bars is out of range"
        )));
    }

    let arr = match brief.style {
        SongStyleId::Racer => compose_racer(brief, &model, &sections, root_midi, mode, total_bars)?,
        SongStyleId::Toon => compose_toon(brief, &model, &sections, root_midi, mode, total_bars)?,
        SongStyleId::Kitchen => compose_kitchen(brief, &model, &sections, root_midi, mode, total_bars)?,
        SongStyleId::Ocean => compose_ocean(brief, &model, &sections, root_midi, mode, total_bars)?,
    };
    let (parts, form, motifs) = arr.into_parts()?;
    let title = format!("{} — {}", brief.style.title_ru(), brief.style.genre_ru());
    let score = OrchestraScore {
        title: title.clone(),
        bpm,
        bars: total_bars,
        parts,
        master_gain: p.master_gain,
        conductor: None,
    };
    score.validate()?;
    let notes = score.note_count();
    let parts_count = score.parts.len();
    let loop_seconds = total_bars as f64 * 4.0 * 60.0 / bpm as f64;
    let info = SongInfo {
        style: brief.style,
        title,
        genre_ru: brief.style.genre_ru(),
        tags: brief.style.tags().to_vec(),
        bpm,
        root_midi,
        mode,
        bars: total_bars,
        form,
        motifs,
        learned: model.learned,
        model,
        parts: parts_count,
        notes,
        loop_seconds,
    };
    Ok(Song { score, info })
}

/// Renders a song into a seamless stereo loop at `sample_rate`: the release/
/// reverb tail after the last bar is folded onto the start, then the result is
/// safely mastered. Returns the loop buffer and the renderer statistics.
pub fn render_song_loop(song: &Song, sample_rate: u32) -> Result<(AudioBuffer, OrchestraStats)> {
    let (rendered, stats) = render_orchestra(&song.score, sample_rate)?;
    let loop_frames = orchestra_plan_frames(&song.score, sample_rate)? as usize;
    if loop_frames == 0 || rendered.frames() < loop_frames || rendered.channels() != 2 {
        return Err(AudioError::Format(
            "song render is shorter than its musical loop".into(),
        ));
    }
    let samples = rendered.samples();
    let mut out = vec![0.0_f32; loop_frames * 2];
    out.copy_from_slice(&samples[..loop_frames * 2]);
    let tail = (rendered.frames() - loop_frames).min(loop_frames);
    for frame in 0..tail {
        out[frame * 2] += samples[(loop_frames + frame) * 2];
        out[frame * 2 + 1] += samples[(loop_frames + frame) * 2 + 1];
    }
    for s in out.iter_mut() {
        *s = s.clamp(-2.0, 2.0);
    }
    let raw = AudioBuffer::stereo(sample_rate, out)?;
    let buffer = Limiter::safe_master().process(&raw, 1.0)?;
    Ok((buffer, stats))
}

/// Report of the studio (FX + mastering) song render.
#[derive(Clone, Debug, PartialEq)]
pub struct StudioLoopReport {
    pub orchestra: OrchestraStats,
    pub master: crate::mastering::MasterReport,
    pub loop_frames: usize,
    pub fx_tail_frames: usize,
}

/// Studio song loop: style FX bus + cyclic mastering (0.2.14-beta.1).
///
/// Pipeline: style preset → raw orchestra render with an extended reverb/FX
/// tail (cap 15 s) → FxBus over the whole buffer including tail → fold the
/// whole tail modulo `loop_frames` → MasterChain cyclic limiter/LUFS/master
/// report with `drive_gain = song.score.master_gain`. The original
/// [`render_song_loop`] path is untouched.
pub fn render_song_loop_studio(song: &Song, sample_rate: u32) -> Result<(AudioBuffer, StudioLoopReport)> {
    let preset = crate::mastering::song_studio_preset(song.info.style)?;
    let fx_tail_frames = {
        let bus = crate::fx::FxBus::new(sample_rate, &preset.fx)?;
        bus.tail_frames(sample_rate)
    };
    let max_tail = crate::fx::MAX_FX_TAIL_SECONDS as f64;
    let tail_seconds = (crate::orchestra::ORCHESTRA_TAIL_SECONDS as f64
        + fx_tail_frames as f64 / sample_rate as f64)
        .min(max_tail) as f32;
    let (raw, orchestra) =
        crate::orchestra::render_orchestra_raw_with_tail(&song.score, sample_rate, tail_seconds)?;
    let loop_frames = orchestra_plan_frames(&song.score, sample_rate)? as usize;
    if loop_frames == 0 || raw.frames() < loop_frames || raw.channels() != 2 {
        return Err(AudioError::Format("song raw render is shorter than its musical loop".into()));
    }
    let mut fx = crate::fx::FxBus::new(sample_rate, &preset.fx)?;
    let processed = fx.process(&raw, None)?;
    // Fold the whole tail (FX/reverb/delay) modulo the loop length.
    let mut folded = vec![0.0_f32; loop_frames * 2];
    for frame in 0..processed.frames() {
        let src = frame * 2;
        let dst = (frame % loop_frames) * 2;
        folded[dst] += processed.samples()[src];
        folded[dst + 1] += processed.samples()[src + 1];
    }
    for s in folded.iter_mut() {
        *s = if s.is_finite() { s.clamp(-4.0, 4.0) } else { 0.0 };
    }
    let folded_buf = AudioBuffer::stereo(sample_rate, folded)?;
    let mut master_settings = preset.master.clone();
    master_settings.drive_gain = song.score.master_gain;
    let chain = crate::mastering::MasterChain::new(sample_rate, &master_settings)?;
    let (mastered, report) = chain.process_cyclic_with_report(&folded_buf)?;
    Ok((
        mastered,
        StudioLoopReport {
            orchestra,
            master: report,
            loop_frames,
            fx_tail_frames,
        },
    ))
}

/// Note name helper exposed for host plan JSON (`A3`, `C#5`, ...).
pub fn song_note_name(midi: i32) -> String {
    midi_name(midi)
}

#[cfg(test)]
mod studio_tests {
    use super::*;
    use crate::quality::true_peak_4x;

    #[test]
    fn studio_song_loop_keeps_length_fx_tail_and_safe_master() {
        let sr = 48_000;
        for style in [SongStyleId::Racer, SongStyleId::Toon, SongStyleId::Kitchen, SongStyleId::Ocean] {
            let mut brief = SongBrief::new(style, 0x51D10);
            brief.bars = Some(4);
            let song = compose_song(&brief).unwrap();
            let plan_frames = orchestra_plan_frames(&song.score, sr).unwrap() as usize;
            let started = std::time::Instant::now();
            let (studio, rep) = render_song_loop_studio(&song, sr).unwrap();
            let _ = started;
            assert_eq!(studio.frames(), plan_frames, "{style:?} studio loop length");
            assert_eq!(studio.frames(), rep.loop_frames);
            assert_eq!(studio.channels(), 2);
            assert!(rep.fx_tail_frames > 0, "{style:?} fx tail");
            assert!(rep.orchestra.output_frames > 0);
            assert!(studio.samples().iter().all(|v| v.is_finite()));
            assert!(!studio.is_empty() && studio.rms() > 0.01, "{style:?} silent studio loop");
            assert!(rep.master.pre.integrated_lufs.is_some(), "{style:?} pre LUFS");
            assert!(rep.master.post.integrated_lufs.is_some(), "{style:?} post LUFS");
            assert!(rep.master.post.sample_peak <= 0.950001, "{style:?} sample peak {}", rep.master.post.sample_peak);
            assert!(rep.master.post.true_peak_4x <= 0.96, "{style:?} true peak {}", rep.master.post.true_peak_4x);
            let tp = true_peak_4x(&studio);
            assert!(tp <= 0.96, "{style:?} post true peak 4x {tp}");
            assert!(rep.master.lufs_delta.is_some(), "{style:?} LUFS delta");
            assert!(rep.master.lufs_delta.unwrap().abs() < 3.0, "{style:?} LUFS delta {:?}", rep.master.lufs_delta);
        }
    }

    #[test]
    fn studio_render_does_not_change_legacy_song_loop() {
        let sr = 48_000;
        let mut brief = SongBrief::new(SongStyleId::Racer, 7);
        brief.bars = Some(4);
        let song = compose_song(&brief).unwrap();
        let (legacy, legacy_stats) = render_song_loop(&song, sr).unwrap();
        let plan_frames = orchestra_plan_frames(&song.score, sr).unwrap() as usize;
        assert_eq!(legacy.frames(), plan_frames);
        assert!(legacy_stats.output_peak <= 0.950001);
        // The studio path adds FX/master on top of the raw render but keeps the loop length.
        let (studio, rep) = render_song_loop_studio(&song, sr).unwrap();
        assert_eq!(studio.frames(), legacy.frames());
        assert!(rep.fx_tail_frames > 0);
        assert_ne!(studio.samples(), legacy.samples(), "studio FX/master must be audible");
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chord_names_follow_mode_and_extensions() {
        // Aeolian on A: i7 = Am7, VI7 = Fmaj7, VII7 = G7, IIImaj7 = Cmaj7.
        assert_eq!(Chord::new(0, Seventh).name(57, SongMode::Aeolian), "Am7");
        assert_eq!(Chord::new(5, Seventh).name(57, SongMode::Aeolian), "Fmaj7");
        assert_eq!(Chord::new(6, Seventh).name(57, SongMode::Aeolian), "G7");
        assert_eq!(Chord::new(2, Seventh).name(57, SongMode::Aeolian), "Cmaj7");
        // Dorian on E: i7 = Em7, IV7 = A7 (the funk dorian dominant).
        assert_eq!(Chord::new(0, Seventh).name(52, SongMode::Dorian), "Em7");
        assert_eq!(Chord::new(3, Seventh).name(52, SongMode::Dorian), "A7");
        // Lydian on D: Imaj9 = Dmaj9, II7 = E7 (lydian bright major third + b7).
        assert_eq!(Chord::new(0, Ninth).name(50, SongMode::Lydian), "Dmaj9");
        assert_eq!(Chord::new(1, Seventh).name(50, SongMode::Lydian), "E7");
        assert_eq!(Chord::new(1, Triad).name(50, SongMode::Lydian), "E");
        // Ionian on G triads: G, C, D; seventh on V = D7.
        assert_eq!(Chord::new(0, Triad).name(55, SongMode::Ionian), "G");
        assert_eq!(Chord::new(4, Seventh).name(55, SongMode::Ionian), "D7");
        assert_eq!(Chord::new(3, Triad).name(55, SongMode::Ionian), "C");
    }

    #[test]
    fn style_model_trains_from_profile_and_card() {
        let base = StyleModel::train(SongStyleId::Racer, None);
        assert!(!base.learned);
        assert_eq!(base.style, SongStyleId::Racer);
        assert_eq!(base.step_weights.len(), 9);
        let card = StyleCard {
            id: "test".into(),
            title: "Test".into(),
            duration_seconds: 60.0,
            bpm: 140,
            tempo_confidence: 0.9,
            tempo_candidates: vec![140],
            tonic: 0,
            mode: crate::learn::StyleMode::Major,
            key_name: "C мажор".into(),
            chroma: [1.0; 12],
            brightness: 0.95,
            energy: 0.95,
            dynamic_range: 0.9,
            build_index: 0.5,
            onset_density: 7.0,
            intensity_curve: [0.1, 0.2, 0.4, 0.6, 0.8, 0.9, 1.0, 0.7],
        };
        let tuned = StyleModel::train(SongStyleId::Ocean, Some(&card));
        let ocean_base = StyleModel::train(SongStyleId::Ocean, None);
        assert!(tuned.learned);
        assert!(tuned.energy > ocean_base.energy, "card energy lifts the model");
        assert!(tuned.density > base.density);
        assert!(tuned.brightness > 0.5);
        assert!(tuned.pitch_weights.iter().all(|&w| w > 0.6));
        assert!((tuned.arc[6] - 1.0).abs() < 0.2);
        assert_eq!(suggest_style_for_card(&card), SongStyleId::Toon);
        let mut low = card.clone();
        low.energy = 0.2;
        low.brightness = 0.4;
        assert_eq!(suggest_style_for_card(&low), SongStyleId::Ocean);
    }

    #[test]
    fn motifs_are_deterministic_and_land_on_chord_tones() {
        let model = StyleModel::train(SongStyleId::Racer, None);
        let chords = [Chord::new(0, Seventh), Chord::new(5, Seventh), Chord::new(2, Seventh), Chord::new(6, Seventh)];
        let mut a = Rng::new(77);
        let mut b = Rng::new(77);
        let m1 = generate_motif(SongStyleId::Racer, &model, &mut a, 57, SongMode::Aeolian, &chords, 2, 8, (2, 14), MelodyRole::Hook, 104);
        let m2 = generate_motif(SongStyleId::Racer, &model, &mut b, 57, SongMode::Aeolian, &chords, 2, 8, (2, 14), MelodyRole::Hook, 104);
        assert_eq!(m1, m2);
        assert!(m1.notes.len() >= 5);
        // Long/strong notes should mostly be chord tones.
        let mut strong = 0;
        let mut strong_chord = 0;
        for n in &m1.notes {
            let chord = chords[((n.start / 16) as usize) % chords.len()];
            let set = chord.degree_set();
            if n.start % 8 == 0 || n.len >= 6 {
                strong += 1;
                if set[(n.degree.rem_euclid(7)) as usize] {
                    strong_chord += 1;
                }
            }
        }
        assert!(strong >= 2 && strong_chord * 2 >= strong, "strong={strong} chord={strong_chord}");
        // Transforms keep notes in range and are deterministic.
        for t in [MotifTransform::Transpose(2), MotifTransform::Invert, MotifTransform::Retrograde, MotifTransform::Ornament, MotifTransform::Thin, MotifTransform::Octave(-1)] {
            let x = apply_transform(&m1, t, (2, 14));
            let y = apply_transform(&m1, t, (2, 14));
            assert_eq!(x, y, "{t:?}");
            assert!(x.notes.iter().all(|n| n.degree >= 2 && n.degree <= 14), "{t:?} out of range");
        }
        let orn = apply_transform(&m1, MotifTransform::Ornament, (2, 14));
        assert!(orn.notes.len() >= m1.notes.len());
    }

    #[test]
    fn songs_compose_deterministically_with_distinct_styles() {
        let mut signatures = std::collections::BTreeSet::new();
        for style in SongStyleId::ALL {
            assert_eq!(SongStyleId::parse(style.id()), Some(style));
            let brief = SongBrief::new(style, 0x5EED_0000 + style as u64);
            let a = compose_song(&brief).unwrap();
            let b = compose_song(&brief).unwrap();
            assert_eq!(a.info, b.info, "{style:?} info deterministic");
            assert_eq!(a.score, b.score, "{style:?} score deterministic");
            a.score.validate().unwrap();
            let roles: Vec<SectionRole> = a.info.form.iter().map(|s| s.role).collect();
            assert!(roles.contains(&SectionRole::Intro), "{style:?} intro");
            assert!(roles.contains(&SectionRole::Chorus), "{style:?} chorus");
            assert!(roles.contains(&SectionRole::Outro), "{style:?} outro");
            assert!(a.info.form.iter().any(|s| !s.chords.is_empty()));
            assert!(a.info.parts >= 6 && a.info.parts <= 24, "{style:?} parts {}", a.info.parts);
            assert!(a.info.notes >= 150 && a.info.notes <= 4096, "{style:?} notes {}", a.info.notes);
            assert!(a.info.motifs.len() >= 4, "{style:?} motifs");
            for m in &a.info.motifs {
                assert!(!m.degrees.is_empty(), "{style:?} motif {} empty", m.name);
                assert!(!m.transforms.is_empty());
            }
            let expected_loop = a.info.bars as f64 * 4.0 * 60.0 / a.info.bpm as f64;
            assert!((a.info.loop_seconds - expected_loop).abs() < 1e-9);
            // Style signature: bpm / mode / sections / parts / notes.
            signatures.insert((a.info.bpm, a.info.mode.id(), a.info.parts, a.info.notes));
            // Different seed gives a different song (generative, not tabulated).
            let mut other = brief.clone();
            other.seed ^= 0xDEAD_BEEF;
            let c = compose_song(&other).unwrap();
            assert_ne!(a.score, c.score, "{style:?} seed changes the song");
        }
        assert_eq!(signatures.len(), 4, "all four styles are distinct: {signatures:?}");
    }

    #[test]
    fn song_renders_to_seamless_limited_loop() {
        let brief = SongBrief::new(SongStyleId::Toon, 7).with_bars(4);
        let song = compose_song(&brief).unwrap();
        assert_eq!(song.info.bars, 4);
        let (buf, stats) = render_song_loop(&song, 16_000).unwrap();
        let expected_frames = (4.0 * 4.0 * 60.0 / song.info.bpm as f64 * 16_000.0).round() as usize;
        assert!((buf.frames() as i64 - expected_frames as i64).abs() <= 2, "frames {} vs {expected_frames}", buf.frames());
        assert_eq!(buf.channels(), 2);
        assert!(stats.parts_rendered >= 6);
        assert!(buf.peak() > 0.05 && buf.peak() <= 1.0, "peak {}", buf.peak());
        assert!(buf.samples().iter().all(|s| s.is_finite() && s.abs() <= 1.0));
        // Deterministic render.
        let (buf2, _) = render_song_loop(&song, 16_000).unwrap();
        assert_eq!(buf.samples(), buf2.samples());
        // Invalid briefs fail closed.
        let mut bad = SongBrief::new(SongStyleId::Racer, 1);
        bad.bars = Some(3);
        assert!(compose_song(&bad).is_err());
        bad.bars = Some(4);
        bad.bpm = Some(10);
        assert!(compose_song(&bad).is_err());
        bad.bpm = None;
        bad.energy = Some(1.5);
        assert!(compose_song(&bad).is_err());
    }

    #[test]
    fn card_conditioning_and_overrides_reach_the_song() {
        let card = StyleCard {
            id: "card".into(),
            title: "Card".into(),
            duration_seconds: 90.0,
            bpm: 100,
            tempo_confidence: 0.8,
            tempo_candidates: vec![100],
            tonic: 9,
            mode: crate::learn::StyleMode::Minor,
            key_name: "A минор".into(),
            chroma: [0.2, 0.1, 0.4, 0.1, 0.3, 0.9, 0.2, 0.1, 0.5, 0.8, 0.2, 0.1],
            brightness: 0.4,
            energy: 0.5,
            dynamic_range: 0.7,
            build_index: 0.3,
            onset_density: 3.5,
            intensity_curve: [0.2, 0.3, 0.4, 0.5, 0.6, 0.7, 0.8, 0.5],
        };
        let mut brief = SongBrief::new(SongStyleId::Ocean, 99);
        brief.bpm = Some(96);
        brief.mode = Some(SongMode::Dorian);
        brief.root_midi = Some(52);
        let song = compose_song_conditioned(&brief, Some(&card)).unwrap();
        assert!(song.info.learned);
        assert_eq!(song.info.bpm, 96);
        assert_eq!(song.info.mode, SongMode::Dorian);
        assert_eq!(song.info.root_midi, 52);
        assert!(song.info.model.learned);
        assert_eq!(song.score.bars, 22);
        // Learned info is serialisable via SongInfo equality; different card changes the model.
        let plain = compose_song(&brief).unwrap();
        assert!(!plain.info.learned);
        assert_ne!(song.info.model.pitch_weights, plain.info.model.pitch_weights);
    }
}

impl SongBrief {
    /// Builder helper: sets an exact length in bars.
    pub fn with_bars(mut self, bars: u16) -> Self {
        self.bars = Some(bars);
        self
    }
}
