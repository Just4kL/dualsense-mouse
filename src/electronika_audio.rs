//! «Электроника» game-audio planner (0.2.11).
//!
//! The game screen sends the active cartridge descriptor (`id`, `title`,
//! `tick_ms`, `controls`, `sounds[]`, optional `theme`) to the host audio
//! engine. From that data alone — offline, deterministically, without any
//! network or third-party recordings — the planner builds:
//!
//! - a set of **instruments** (handheld piezo beeper for cues + factory synth
//!   timbres: Square Lead, Synth Bass, Warm Pad and arcade drums);
//! - a looping **music theme** (8 bars = two 4-bar [`ComposerPlan`]s, rendered
//!   and cross-faded into a seamless loop so the score plays for the whole
//!   game). Themes are original reworks of the owner-provided reference ideas:
//!   `tokyo-drift` for «Автослалом» (B♭ minor / 128 BPM, the
//!   `B–D♯–A♯–A♯–A♯` hook over a driving bass/drum groove) and five distinct
//!   variants for the other cartridges / future games;
//! - **effects** — one rendered beeper cue per declared game sound;
//! - a **preview** buffer (theme loop + every cue) used for local listening
//!   and WAV/FLAC export.
//!
//! Playback/lifecycle lives in `AudioService` (`src/audio_service.rs`, using
//! `dsm_audio::LivePlayer`); HTTP routes in `src/web.rs`.

use crate::learned_cards;
use dsm_audio::{
    compose_from_style_card, compose_orchestra_conducted, compose_pattern, compose_song,
    default_conductor_preset, factory_preset_info, learned_bpm, learned_loop_frames,
    orchestra_plan_frames, render_beeps, render_bit_score, render_composer_plan, render_orchestra,
    render_song_loop, section_spec, AudioBuffer, BeeperPattern, BeeperSpeaker, BeeperStep,
    BitCharacter, ComposerNote, ComposerPlan, ComposerTrack, ConductorPlan, ConductorPreset,
    EdgeMode, ElectronikaOptions, Limiter, OrchestraSectionSpec, OrchestraStyle, PatternRequest,
    PatternScale, SongBrief, SongMode, SongStyleId, StyleMode, COMPOSER_STEPS_PER_BAR,
    CONDUCTOR_SCHEMA, SONG_SCHEMA,
};
use serde_json::{json, Value};

/// Schema id of the plan returned to the UI and stored in `/api/electronika/audio/*`.
pub const ELECTRONIKA_AUDIO_SCHEMA: &str = "dsm.electronika.audio.v1";
/// Output sample rate for the prepared theme/cues/preview.
pub const PLANNER_RATE: u32 = 48_000;
/// Maximum number of sounds accepted from the cartridge descriptor.
pub const MAX_GAME_SOUNDS: usize = 16;
const PREVIEW_GAP_MS: f64 = 140.0;
/// Bars in one loop: two 4-bar composer plans (A and B) joined seamlessly.
pub const THEME_LOOP_BARS: u8 = 8;

const LEAD_PROGRAM: u8 = 80; // Square Lead (factory preset family 10, Base)
const BASS_PROGRAM: u8 = 38; // Synth Bass (family 4, Edge)
const PAD_PROGRAM: u8 = 89; // Warm Pad (family 11, Base)

/// Master Orchestra theme ids (full orchestral arrangements with conductor).
pub const MASTER_THEME_IDS: [&str; 4] = [
    "master-epic",
    "master-hybrid",
    "master-chamber",
    "master-arcade",
];

/// Generative song theme ids (SUNO-inspired song engine, one per default
/// cartridge): distinct genre, tempo, mode, form, harmony, motifs and mix.
pub const SONG_THEME_IDS: [&str; 4] = ["song-racer", "song-toon", "song-kitchen", "song-ocean"];

/// All theme ids known to the audio planner (4 generative songs + 6 chiptune +
/// 4 Master Orchestra + 11 learned 8/16/32-bit compositions from style cards).
pub const THEME_IDS: [&str; 25] = [
    "song-racer",
    "song-toon",
    "song-kitchen",
    "song-ocean",
    "tokyo-drift",
    "variant-1",
    "variant-2",
    "variant-3",
    "variant-4",
    "variant-5",
    "master-epic",
    "master-hybrid",
    "master-chamber",
    "master-arcade",
    "learned-endfield",
    "learned-shirabe",
    "learned-winter",
    "learned-threelaps",
    "learned-renegade",
    "learned-radcat",
    "learned-interstellar",
    "learned-theline",
    "learned-popstars",
    "learned-knowmyname",
    "learned-firestarter",
];

/// Maps a Master Orchestra theme id to its arrangement style.
pub fn master_style(theme_id: &str) -> Option<OrchestraStyle> {
    match theme_id {
        "master-epic" => Some(OrchestraStyle::Epic),
        "master-hybrid" => Some(OrchestraStyle::Hybrid),
        "master-chamber" => Some(OrchestraStyle::Chamber),
        "master-arcade" => Some(OrchestraStyle::Arcade),
        _ => None,
    }
}

/// Display title of a Master Orchestra style.
pub fn master_theme_title(style: OrchestraStyle) -> &'static str {
    match style {
        OrchestraStyle::Epic => "Мастер-оркестр · Эпический",
        OrchestraStyle::Hybrid => "Мастер-оркестр · Гибридный",
        OrchestraStyle::Chamber => "Мастер-оркестр · Камерный",
        OrchestraStyle::Arcade => "Мастер-оркестр · Аркадный",
    }
}

/// Validated game descriptor sent by the Electronika screen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GameDescriptor {
    pub id: String,
    pub title: String,
    pub tag: String,
    pub tick_ms: u32,
    pub controls: Vec<String>,
    pub sounds: Vec<String>,
    /// Optional theme override (`tokyo-drift`, `variant-1`..`variant-5`,
    /// `master-epic`/`master-hybrid`/`master-chamber`/`master-arcade`).
    pub theme: Option<String>,
    /// Optional conductor maneuver for Master Orchestra themes (`hold`, `build`,
    /// `slowdown`, `suspense`, `maneuver`, `master-arc`).
    pub conductor: Option<String>,
    /// Optional bit character override for learned themes: 8, 16 or 32.
    pub bit: Option<u8>,
}

impl GameDescriptor {
    /// Parses and validates the untrusted JSON descriptor.
    pub fn parse(value: &Value) -> Result<Self, String> {
        let obj = value
            .as_object()
            .ok_or_else(|| "Описание игры должно быть JSON-объектом".to_string())?;
        let id = clean_token(obj.get("id").and_then(Value::as_str), 32)
            .ok_or_else(|| "Некорректный id игры".to_string())?;
        if !id
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
            || !id.chars().next().map(|c| c.is_ascii_alphanumeric()).unwrap_or(false)
        {
            return Err("id игры: допустимы a-z, 0-9 и дефис".into());
        }
        let title = clean_text(obj.get("title").and_then(Value::as_str), 80)
            .ok_or_else(|| "Некорректное название игры".to_string())?;
        let tag = clean_text(obj.get("tag").and_then(Value::as_str), 80).unwrap_or_default();
        let tick_ms = obj.get("tick_ms").and_then(Value::as_u64).unwrap_or(50);
        if !(20..=200).contains(&tick_ms) {
            return Err("tick_ms игры должен быть в 20..=200".into());
        }
        let mut controls = Vec::new();
        if let Some(arr) = obj.get("controls").and_then(Value::as_array) {
            if arr.len() > 8 {
                return Err("Слишком много элементов управления".into());
            }
            for item in arr {
                let c = item.as_str().unwrap_or("").trim();
                if matches!(c, "left" | "right" | "up" | "down" | "action") {
                    let s = c.to_string();
                    if !controls.contains(&s) {
                        controls.push(s);
                    }
                } else {
                    return Err(format!("Неизвестный элемент управления: {c:?}"));
                }
            }
        }
        let mut sounds = Vec::new();
        if let Some(arr) = obj.get("sounds").and_then(Value::as_array) {
            if arr.len() > MAX_GAME_SOUNDS {
                return Err(format!(
                    "Слишком много звуковых событий (максимум {MAX_GAME_SOUNDS})"
                ));
            }
            for item in arr {
                let raw = item.as_str().unwrap_or("");
                let name = clean_token(Some(raw), 24)
                    .ok_or_else(|| "Некорректное имя звукового события".to_string())?;
                if !name
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-')
                {
                    return Err(format!(
                        "Имя звукового события {name:?}: допустимы a-z, 0-9, _ и -"
                    ));
                }
                if !sounds.contains(&name) {
                    sounds.push(name);
                }
            }
        }
        let theme = match obj.get("theme").and_then(Value::as_str) {
            Some(raw) if !raw.trim().is_empty() => {
                let id = raw.trim();
                if !THEME_IDS.contains(&id) {
                    return Err(format!(
                        "Неизвестная тема {id:?} (доступны: {})",
                        THEME_IDS.join(", ")
                    ));
                }
                Some(id.to_string())
            }
            _ => None,
        };
        let conductor = match obj.get("conductor").and_then(Value::as_str) {
            Some(raw) if !raw.trim().is_empty() => {
                let id = raw.trim();
                match ConductorPreset::parse(id) {
                    Some(preset) => Some(preset.id().to_string()),
                    None => {
                        return Err(format!(
                            "Неизвестный темповый манёвр {id:?} (доступны: {})",
                            ConductorPreset::ALL
                                .iter()
                                .map(|p| p.id())
                                .collect::<Vec<_>>()
                                .join(", ")
                        ))
                    }
                }
            }
            _ => None,
        };
        let bit = match obj.get("bit") {
            None | Some(Value::Null) => None,
            Some(Value::Number(n)) => match n.as_u64() {
                Some(8) => Some(8),
                Some(16) => Some(16),
                Some(32) => Some(32),
                _ => return Err("Битность композиции должна быть 8, 16 или 32".into()),
            },
            Some(Value::String(raw)) => match BitCharacter::parse(raw) {
                Some(bit) => Some(bit.bits()),
                None => return Err("Битность композиции должна быть 8, 16 или 32".into()),
            },
            Some(_) => return Err("Битность композиции должна быть 8, 16 или 32".into()),
        };
        Ok(Self {
            id,
            title,
            tag,
            tick_ms: tick_ms as u32,
            controls,
            sounds,
            theme,
            conductor,
            bit,
        })
    }

    pub fn to_json(&self) -> Value {
        let mut value = json!({
            "id": self.id,
            "title": self.title,
            "tag": self.tag,
            "tick_ms": self.tick_ms,
            "controls": self.controls,
            "sounds": self.sounds,
        });
        if let Some(theme) = &self.theme {
            value["theme"] = json!(theme);
        }
        if let Some(conductor) = &self.conductor {
            value["conductor"] = json!(conductor);
        }
        if let Some(bit) = self.bit {
            value["bit"] = json!(bit);
        }
        value
    }
}

/// One rendered sound effect (cue) created for a declared game sound.
#[derive(Clone, Debug)]
pub struct Cue {
    pub name: String,
    pub kind: &'static str,
    pub pattern_name: String,
    pub notes: Vec<String>,
    pub duration_ms: f64,
    pub audio: AudioBuffer,
}

/// Instrument created for the game (for the plan UI).
#[derive(Clone, Debug)]
pub struct Instrument {
    pub id: &'static str,
    pub name: String,
    /// English display name when it differs from `name` (orchestra sections).
    pub name_en: Option<String>,
    pub role: &'static str,
    pub source: &'static str,
    pub program: Option<u8>,
}

/// Complete prepared audio package for one cartridge.
#[allow(dead_code)] // speaker/root_midi/scale/beep_theme are also read by tests and future UI
pub struct GameAudioBundle {
    pub descriptor: GameDescriptor,
    pub speaker: BeeperSpeaker,
    pub root_midi: u8,
    pub scale: PatternScale,
    pub bpm: u16,
    pub theme_id: &'static str,
    pub theme_title: String,
    pub theme_loop_seconds: f64,
    pub instruments: Vec<Instrument>,
    /// Chiptune composer plan (A part); `None` for Master Orchestra themes.
    pub score: Option<ComposerPlan>,
    pub theme: AudioBuffer,
    pub beep_theme: AudioBuffer,
    pub cues: Vec<Cue>,
    pub preview: AudioBuffer,
    pub plan: Value,
}

/// Deterministic 64-bit FNV-1a (no external crates, stable across platforms).
fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    for &b in bytes {
        hash ^= b as u64;
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

fn clean_token(value: Option<&str>, max: usize) -> Option<String> {
    let s = value?.trim();
    if s.is_empty() || s.len() > max {
        return None;
    }
    if s.chars().any(|c| c.is_control()) {
        return None;
    }
    Some(s.to_string())
}

fn clean_text(value: Option<&str>, max_chars: usize) -> Option<String> {
    let s = value?.trim();
    if s.is_empty() {
        return None;
    }
    let cleaned: String = s.chars().filter(|c| !c.is_control()).take(max_chars).collect();
    if cleaned.is_empty() {
        None
    } else {
        Some(cleaned)
    }
}

fn midi_to_hz(midi: i32) -> f32 {
    440.0 * 2.0_f32.powf((midi as f32 - 69.0) / 12.0)
}

fn note_name(midi: i32) -> String {
    const NAMES: [&str; 12] = [
        "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
    ];
    let m = midi.clamp(0, 127);
    format!("{}{}", NAMES[(m % 12) as usize], m / 12 - 1)
}

/// Maps a scale degree (can be negative or > scale length, wrapping octaves)
/// to a MIDI note and frequency.
fn degree_to_note(root_midi: u8, scale: PatternScale, degree: i32) -> (i32, f32) {
    let ivs = scale.intervals();
    let len = ivs.len() as i32;
    let oct = degree.div_euclid(len);
    let idx = degree.rem_euclid(len) as usize;
    let midi = (root_midi as i32 + ivs[idx] as i32 + 12 * oct).clamp(12, 120);
    (midi, midi_to_hz(midi))
}

/// Classifies a game sound name into an effect family.
pub fn effect_kind(name: &str) -> &'static str {
    match name.to_ascii_lowercase().as_str() {
        "start" | "begin" => "start",
        "over" | "game_over" | "gameover" | "end" => "over",
        "bonus" | "chest" | "pearl" | "treasure" | "gold" => "reward",
        "pass" | "catch" | "point" | "score" | "coin" | "ok" => "positive",
        "crash" | "miss" | "burn" | "hit" | "hurt" | "fail" | "error" => "negative",
        "alarm" | "warn" | "warning" => "alarm",
        _ => "blip",
    }
}

/// Short Russian kind label shown in the plan JSON/UI (the UI can localize by `kind`).
pub fn effect_kind_label(kind: &str) -> &'static str {
    match kind {
        "start" => "Джингл старта",
        "over" => "Джингл финала",
        "reward" => "Награда",
        "positive" => "Удачное действие",
        "negative" => "Ошибка / урон",
        "alarm" => "Тревога",
        _ => "Короткий сигнал",
    }
}

/// Builds the beeper cue for one game sound. Deterministic in the game seed.
fn build_cue(
    descriptor: &GameDescriptor,
    name: &str,
    seed: u64,
    root_midi: u8,
    scale: PatternScale,
) -> Result<Cue, String> {
    let kind = effect_kind(name);
    let variance = (seed ^ fnv1a64(name.as_bytes())) % 5;
    let lift = (variance % 2) as i32;
    let mut notes: Vec<i32> = Vec::new();
    let degree = |deg: i32| -> i32 { degree_to_note(root_midi, scale, deg + lift).0 };
    match kind {
        "start" => notes.extend([degree(0), degree(2), degree(4), degree(5)]),
        "over" => notes.extend([degree(7), degree(4), degree(2), degree(0)]),
        "reward" => notes.extend([degree(2), degree(4), degree(5), degree(7)]),
        "positive" => notes.extend([degree(2), degree(4)]),
        "negative" => {
            // Low dissonant buzz (minor second) in the lower register.
            let low = (root_midi as i32 - 12).clamp(36, 60);
            notes.extend([low, low + 1, low - 2]);
        }
        "alarm" => notes.extend([degree(4), degree(7), degree(4), degree(7)]),
        _ => notes.extend([degree(0), degree(4)]),
    }
    let steps = build_cue_steps(kind, &notes);
    let pattern_name = format!("{}-{}-{}", descriptor.id, name, kind);
    let pattern = BeeperPattern::new(pattern_name.clone(), steps, 1)
        .map_err(|e| format!("Эффект {name}: {e}"))?;
    let options = ElectronikaOptions {
        sample_rate: PLANNER_RATE,
        speaker: BeeperSpeaker::Piezo,
        edge_mode: EdgeMode::Clean,
        gain: 0.72,
        tail_ms: 70.0,
    };
    let audio = render_beeps(&pattern, &options).map_err(|e| format!("Эффект {name}: {e}"))?;
    if audio.is_empty() {
        return Err(format!("Эффект {name} отрендерился пустым"));
    }
    let duration_ms = audio.duration_seconds() * 1000.0;
    Ok(Cue {
        name: name.to_string(),
        kind,
        pattern_name,
        notes: notes.into_iter().map(note_name).collect(),
        duration_ms,
        audio,
    })
}

/// Exact durations and gaps for each effect family (one source of truth).
fn build_cue_steps(kind: &str, notes: &[i32]) -> Vec<BeeperStep> {
    let shape: &[(f32, f32)] = match kind {
        "start" => &[(90.0, 18.0), (90.0, 18.0), (110.0, 18.0), (200.0, 0.0)],
        "over" => &[(110.0, 20.0), (110.0, 20.0), (130.0, 20.0), (260.0, 0.0)],
        "reward" => &[(55.0, 14.0), (55.0, 14.0), (55.0, 14.0), (170.0, 0.0)],
        "positive" => &[(55.0, 18.0), (95.0, 0.0)],
        "negative" => &[(130.0, 16.0), (150.0, 16.0), (170.0, 0.0)],
        "alarm" => &[(80.0, 12.0), (80.0, 12.0), (120.0, 0.0)],
        _ => &[(55.0, 16.0), (80.0, 0.0)],
    };
    notes
        .iter()
        .zip(shape.iter())
        .map(|(&midi, &(dur, gap))| BeeperStep::tone(midi_to_hz(midi), dur, gap))
        .collect()
}

// ---------------------------------------------------------------------------
// Themes: original chiptune reworks for the game loops.
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct ThemeSpec {
    id: &'static str,
    title: &'static str,
    source: &'static str,
    bpm: u16,
    root_midi: u8,
    root_label: &'static str,
    scale_label: &'static str,
    scale: PatternScale,
    /// Bass root MIDI per bar (4 bars).
    bass_roots: [u8; 4],
    /// Warm Pad chord triad per bar.
    triads: [[u8; 3]; 4],
    drum_style: u8,
}

const THEME_TOKYO: ThemeSpec = ThemeSpec {
    id: "tokyo-drift",
    title: "Токийский дрифт · ремикс для «Автослалома»",
    source: "owner reference «Токийский дрифт» → оригинальная chiptune-переработка",
    bpm: 128,
    root_midi: 58,
    root_label: "A#3",
    scale_label: "phrygian-minor",
    scale: PatternScale::NaturalMinor,
    bass_roots: [34, 34, 39, 34], // Bb, Bb, Eb, Bb
    triads: [[58, 61, 65], [58, 61, 65], [51, 54, 58], [58, 61, 65]],
    drum_style: 0,
};

const THEME_VARIANTS: [ThemeSpec; 5] = [
    ThemeSpec {
        id: "variant-1",
        title: "Вариант 1 · лёгкий бег",
        source: "owner reference «5 музыкальных вариантов» → оригинальная переработка",
        bpm: 128,
        root_midi: 64,
        root_label: "E4",
        scale_label: "natural-minor",
        scale: PatternScale::NaturalMinor,
        bass_roots: [40, 36, 43, 38], // Em, C, G, D
        triads: [[52, 55, 59], [48, 52, 55], [55, 59, 62], [50, 54, 57]],
        drum_style: 1,
    },
    ThemeSpec {
        id: "variant-2",
        title: "Вариант 2 · весёлая кухня",
        source: "owner reference «5 музыкальных вариантов» → оригинальная переработка",
        bpm: 144,
        root_midi: 67,
        root_label: "G4",
        scale_label: "major",
        scale: PatternScale::Major,
        bass_roots: [43, 36, 38, 43], // G, C, D, G
        triads: [[55, 59, 62], [48, 52, 55], [50, 54, 57], [55, 59, 62]],
        drum_style: 1,
    },
    ThemeSpec {
        id: "variant-3",
        title: "Вариант 3 · ночной заезд",
        source: "owner reference «5 музыкальных вариантов» → оригинальная переработка",
        bpm: 120,
        root_midi: 61,
        root_label: "C#4",
        scale_label: "natural-minor",
        scale: PatternScale::NaturalMinor,
        bass_roots: [37, 45, 42, 44], // C#, A, F#, G#
        triads: [[49, 52, 56], [45, 49, 52], [42, 45, 49], [44, 47, 51]],
        drum_style: 2,
    },
    ThemeSpec {
        id: "variant-4",
        title: "Вариант 4 · тайны океана",
        source: "owner reference «5 музыкальных вариантов» → оригинальная переработка",
        bpm: 125,
        root_midi: 61,
        root_label: "C#4",
        scale_label: "natural-minor",
        scale: PatternScale::NaturalMinor,
        bass_roots: [37, 45, 40, 44], // C#, A, E, G#
        triads: [[49, 52, 56], [45, 49, 52], [52, 56, 59], [44, 47, 51]],
        drum_style: 3,
    },
    ThemeSpec {
        id: "variant-5",
        title: "Вариант 5 · быстрый разгон",
        source: "owner reference «5 музыкальных вариантов» → оригинальная переработка",
        bpm: 150,
        root_midi: 60,
        root_label: "C4",
        scale_label: "natural-minor",
        scale: PatternScale::NaturalMinor,
        bass_roots: [36, 44, 41, 43], // Cm, Ab, Fm, G
        triads: [[48, 51, 55], [44, 48, 51], [41, 44, 48], [43, 47, 50]],
        drum_style: 1,
    },
];

fn theme_spec(id: &str) -> Option<&'static ThemeSpec> {
    if id == THEME_TOKYO.id {
        return Some(&THEME_TOKYO);
    }
    THEME_VARIANTS.iter().find(|spec| spec.id == id)
}

/// Maps a cartridge to its default theme: each built-in cartridge gets its own
/// generative song style (racer / toon / kitchen / ocean). Legacy chiptune
/// themes (`tokyo-drift`, `variant-1`..`variant-5`) stay reachable via
/// `descriptor.theme`; unknown games fall back to a chiptune variant by hash.
pub fn default_theme_for_game(game_id: &str) -> &'static str {
    match game_id {
        "avtoslalom" => "song-racer",
        "nu-pogodi" => "song-toon",
        "vesely-povar" => "song-kitchen",
        "tainy-okeana" => "song-ocean",
        other => {
            let hash = fnv1a64(other.as_bytes());
            if hash % 2 == 0 {
                "variant-3"
            } else {
                "variant-5"
            }
        }
    }
}

/// Legacy chiptune spec of a cartridge (used by Master Orchestra themes so
/// their historical keys/tempos stay unchanged after the default themes became
/// generative songs; unknown games keep the hash fallback).
fn legacy_theme_spec_for_game(game_id: &str) -> &'static ThemeSpec {
    match game_id {
        "avtoslalom" => &THEME_TOKYO,
        "nu-pogodi" => &THEME_VARIANTS[0],
        "vesely-povar" => &THEME_VARIANTS[1],
        "tainy-okeana" => &THEME_VARIANTS[3],
        other => {
            let hash = fnv1a64(other.as_bytes());
            if hash % 2 == 0 {
                &THEME_VARIANTS[2]
            } else {
                &THEME_VARIANTS[4]
            }
        }
    }
}

/// Maps a theme id to a generative song style, if it is one.
pub fn song_style_for_theme(theme_id: &str) -> Option<SongStyleId> {
    if SONG_THEME_IDS.contains(&theme_id) {
        SongStyleId::parse(theme_id)
    } else {
        None
    }
}

fn cn(step: u16, length: u16, midi: u8, velocity: u8) -> ComposerNote {
    ComposerNote {
        start_step: step,
        length_steps: length,
        midi,
        velocity,
    }
}

fn lead_notes_for_theme(theme_id: &str, part: u8) -> Vec<ComposerNote> {
    let bar = |b: u16, notes: &[(u16, u16, u8, u8)]| -> Vec<ComposerNote> {
        notes
            .iter()
            .map(|&(step, len, midi, vel)| cn(b * 16 + step, len, midi, vel))
            .collect()
    };
    let mut out = Vec::new();
    match theme_id {
        "tokyo-drift" => {
            // The iconic B–D#–A#–A#–A# hook (Bb minor / Phrygian), 16th grid.
            let hook: &[(u16, u16, u8, u8)] = &[
                (0, 2, 71, 112), // B4
                (2, 2, 75, 108), // D#5
                (4, 4, 70, 104), // A#4
                (8, 4, 70, 100),
                (12, 4, 70, 106),
            ];
            let hook_turn: &[(u16, u16, u8, u8)] = &[
                (0, 2, 71, 112),
                (2, 2, 75, 108),
                (4, 4, 70, 104),
                (8, 2, 70, 100),
                (10, 2, 71, 98),
                (12, 2, 75, 102),
                (14, 2, 70, 106),
            ];
            out.extend(bar(0, hook));
            out.extend(bar(1, hook));
            out.extend(bar(2, hook));
            out.extend(bar(3, hook_turn));
            if part == 1 {
                // Second 4-bar pass: octave-below doubling for a thicker arcade lead.
                let mut doubled = Vec::new();
                for n in &out {
                    doubled.push(cn(
                        n.start_step,
                        n.length_steps,
                        n.midi.saturating_sub(12),
                        n.velocity.saturating_sub(36).max(60),
                    ));
                }
                out.extend(doubled);
            }
        }
        "variant-1" => {
            let b1: &[(u16, u16, u8, u8)] = &[
                (0, 2, 64, 104), (2, 2, 67, 98), (4, 2, 71, 106), (6, 2, 69, 96),
                (8, 4, 67, 102), (12, 4, 64, 98),
            ];
            let b2: &[(u16, u16, u8, u8)] = &[
                (0, 2, 62, 100), (2, 2, 67, 98), (4, 2, 71, 106), (6, 2, 74, 100),
                (8, 4, 71, 102), (12, 4, 67, 96),
            ];
            let b3: &[(u16, u16, u8, u8)] = &[
                (0, 2, 72, 104), (2, 2, 71, 98), (4, 2, 67, 96), (6, 2, 64, 94),
                (8, 4, 67, 100), (12, 4, 72, 104),
            ];
            let b4: &[(u16, u16, u8, u8)] = &[
                (0, 2, 74, 106), (2, 2, 71, 98), (4, 2, 69, 96), (6, 2, 66, 94),
                (8, 2, 64, 96), (10, 2, 62, 92), (12, 4, 64, 102),
            ];
            for (i, b) in [b1, b2, b3, b4].iter().enumerate() {
                out.extend(bar(i as u16, b));
            }
            if part == 1 {
                let mut up = Vec::new();
                for n in &out {
                    if n.midi + 12 <= 88 {
                        up.push(cn(n.start_step, n.length_steps, n.midi + 12, n.velocity.saturating_sub(22)));
                    }
                }
                out.extend(up);
            }
        }
        "variant-2" => {
            let b1: &[(u16, u16, u8, u8)] = &[
                (0, 2, 67, 104), (2, 2, 71, 100), (4, 2, 74, 106), (6, 2, 71, 98),
                (8, 2, 72, 102), (10, 2, 74, 100), (12, 4, 76, 106),
            ];
            let b2: &[(u16, u16, u8, u8)] = &[
                (0, 2, 74, 104), (2, 2, 71, 98), (4, 2, 67, 96), (6, 2, 69, 96),
                (8, 4, 71, 102), (12, 4, 67, 98),
            ];
            let b3: &[(u16, u16, u8, u8)] = &[
                (0, 2, 72, 104), (2, 2, 76, 104), (4, 2, 74, 100), (6, 2, 72, 98),
                (8, 2, 71, 98), (10, 2, 69, 96), (12, 4, 67, 100),
            ];
            let b4: &[(u16, u16, u8, u8)] = &[
                (0, 2, 69, 100), (2, 2, 71, 100), (4, 2, 72, 102), (6, 2, 74, 104),
                (8, 2, 67, 98), (10, 2, 71, 98), (12, 4, 74, 106),
            ];
            for (i, b) in [b1, b2, b3, b4].iter().enumerate() {
                out.extend(bar(i as u16, b));
            }
            if part == 1 {
                let mut up = Vec::new();
                for n in &out {
                    if n.midi + 12 <= 88 {
                        up.push(cn(n.start_step, n.length_steps, n.midi + 12, n.velocity.saturating_sub(22)));
                    }
                }
                out.extend(up);
            }
        }
        "variant-3" => {
            let b1: &[(u16, u16, u8, u8)] = &[
                (0, 2, 61, 102), (2, 2, 64, 98), (4, 2, 68, 104), (6, 2, 73, 104),
                (8, 4, 71, 100), (12, 4, 68, 98),
            ];
            let b2: &[(u16, u16, u8, u8)] = &[
                (0, 2, 69, 102), (2, 2, 68, 96), (4, 2, 66, 96), (6, 2, 64, 94),
                (8, 4, 66, 100), (12, 4, 68, 98),
            ];
            let b3: &[(u16, u16, u8, u8)] = &[
                (0, 2, 61, 100), (2, 2, 63, 96), (4, 2, 64, 98), (6, 2, 68, 98),
                (8, 2, 69, 100), (10, 2, 71, 100), (12, 4, 73, 106),
            ];
            let b4: &[(u16, u16, u8, u8)] = &[
                (0, 2, 68, 102), (2, 2, 66, 96), (4, 2, 64, 96), (6, 2, 63, 94),
                (8, 4, 61, 100), (12, 4, 61, 94),
            ];
            for (i, b) in [b1, b2, b3, b4].iter().enumerate() {
                out.extend(bar(i as u16, b));
            }
            if part == 1 {
                let mut up = Vec::new();
                for n in &out {
                    if n.midi + 12 <= 88 {
                        up.push(cn(n.start_step, n.length_steps, n.midi + 12, n.velocity.saturating_sub(24)));
                    }
                }
                out.extend(up);
            }
        }
        "variant-4" => {
            let b1: &[(u16, u16, u8, u8)] = &[
                (0, 4, 66, 100), (4, 2, 68, 96), (6, 2, 69, 96), (8, 4, 68, 98),
                (12, 4, 66, 98),
            ];
            let b2: &[(u16, u16, u8, u8)] = &[
                (0, 2, 64, 96), (2, 2, 66, 96), (4, 4, 68, 100), (8, 4, 73, 104),
                (12, 4, 71, 100),
            ];
            let b3: &[(u16, u16, u8, u8)] = &[
                (0, 2, 69, 100), (2, 2, 68, 96), (4, 2, 66, 96), (6, 2, 64, 94),
                (8, 4, 63, 96), (12, 4, 64, 98),
            ];
            let b4: &[(u16, u16, u8, u8)] = &[
                (0, 2, 66, 98), (2, 2, 68, 98), (4, 2, 71, 100), (6, 2, 69, 98),
                (8, 4, 68, 100), (12, 4, 61, 96),
            ];
            for (i, b) in [b1, b2, b3, b4].iter().enumerate() {
                out.extend(bar(i as u16, b));
            }
            if part == 1 {
                let mut up = Vec::new();
                for n in &out {
                    if n.midi + 12 <= 88 {
                        up.push(cn(n.start_step, n.length_steps, n.midi + 12, n.velocity.saturating_sub(26)));
                    }
                }
                out.extend(up);
            }
        }
        _ => {
            // variant-5
            let b1: &[(u16, u16, u8, u8)] = &[
                (0, 2, 60, 104), (2, 2, 63, 100), (4, 2, 67, 104), (6, 2, 72, 104),
                (8, 4, 70, 102), (12, 4, 67, 100),
            ];
            let b2: &[(u16, u16, u8, u8)] = &[
                (0, 2, 68, 102), (2, 2, 67, 98), (4, 2, 65, 98), (6, 2, 63, 96),
                (8, 4, 65, 100), (12, 4, 67, 100),
            ];
            let b3: &[(u16, u16, u8, u8)] = &[
                (0, 2, 60, 100), (2, 2, 62, 98), (4, 2, 63, 98), (6, 2, 65, 98),
                (8, 2, 67, 100), (10, 2, 68, 100), (12, 4, 70, 104),
            ];
            let b4: &[(u16, u16, u8, u8)] = &[
                (0, 2, 67, 100), (2, 2, 65, 98), (4, 2, 63, 98), (6, 2, 62, 96),
                (8, 4, 60, 102), (12, 4, 60, 96),
            ];
            for (i, b) in [b1, b2, b3, b4].iter().enumerate() {
                out.extend(bar(i as u16, b));
            }
            if part == 1 {
                let mut up = Vec::new();
                for n in &out {
                    if n.midi + 12 <= 88 {
                        up.push(cn(n.start_step, n.length_steps, n.midi + 12, n.velocity.saturating_sub(24)));
                    }
                }
                out.extend(up);
            }
        }
    }
    out
}

fn bass_track(roots: &[u8; 4], part: u8) -> ComposerTrack {
    let mut notes = Vec::new();
    let pattern: &[(u16, u16, i16, u8)] = &[
        (0, 2, 0, 108),
        (3, 2, 0, 92),
        (6, 2, 0, 98),
        (8, 2, 12, 96),
        (11, 2, 0, 92),
        (14, 2, 0, 102),
    ];
    for bar in 0..4u16 {
        let root = roots[bar as usize] as i16;
        for &(off, len, delta, vel) in pattern {
            let midi = (root + delta).clamp(24, 60) as u8;
            notes.push(cn(bar * 16 + off, len, midi, vel));
        }
        if part == 1 {
            // Syncopated pickup note at the end of each bar.
            let pickup = (root + if bar % 2 == 0 { 7 } else { 12 }).clamp(24, 60) as u8;
            notes.push(cn(bar * 16 + 15, 1, pickup, 84));
        }
    }
    ComposerTrack {
        program: BASS_PROGRAM,
        drum: false,
        notes,
    }
}

fn pad_track(triads: &[[u8; 3]; 4]) -> ComposerTrack {
    let mut notes = Vec::new();
    for bar in 0..4u16 {
        for (i, &midi) in triads[bar as usize].iter().enumerate() {
            let vel = if bar == 0 { 58 } else if i == 0 { 56 } else { 52 };
            notes.push(cn(bar * 16, 16, midi, vel));
        }
    }
    ComposerTrack {
        program: PAD_PROGRAM,
        drum: false,
        notes,
    }
}

fn drum_track(style: u8, fill: bool, busy: bool) -> ComposerTrack {
    let mut notes = Vec::new();
    for bar in 0..4u16 {
        let base = bar * 16;
        let mut push = |step: u16, key: u8, vel: u8| {
            notes.push(cn(base + step, 1, key, vel));
        };
        match style {
            0 => {
                // Driving racing beat: four-on-the-floor kick, snare/clap, hats.
                for &step in &[0u16, 4, 8, 12] {
                    push(step, 36, if step == 0 || step == 8 { 108 } else { 100 });
                }
                for &step in &[4u16, 12] {
                    push(step, 38, 94);
                }
                push(12, 39, 82);
                for step in (0u16..16).step_by(2) {
                    push(step, 42, if step % 4 == 0 { 82 } else { 68 });
                }
                push(14, 46, 86);
            }
            1 => {
                // Bouncy arcade groove.
                for &step in &[0u16, 6, 8, 12] {
                    push(step, 36, if step == 0 || step == 8 { 106 } else { 96 });
                }
                push(4, 38, 92);
                push(12, 38, 96);
                push(12, 39, 82);
                for step in (0u16..16).step_by(2) {
                    push(step, 42, if step == 2 || step == 10 { 82 } else { 68 });
                }
                push(14, 46, 84);
            }
            2 => {
                // Night drive: sparse kick, rim, closed hats.
                push(0, 36, 108);
                push(8, 36, 98);
                push(12, 38, 94);
                push(4, 37, 84);
                for &step in &[2u16, 6, 10, 14] {
                    push(step, 42, 76);
                }
                push(10, 39, 74);
            }
            _ => {
                // Ocean: gentle electronic pulse with rim/toms.
                push(0, 36, 102);
                push(10, 36, 94);
                push(8, 38, 88);
                push(4, 37, 80);
                push(12, 37, 82);
                for &step in &[2u16, 6, 10, 14] {
                    push(step, 42, 70);
                }
            }
        }
        if fill && bar == 3 {
            // Tom fill on the final bar (before the loop wraps to bar 1).
            push(13, 47, 88);
            push(14, 45, 94);
            push(15, 41, 100);
            if busy {
                push(12, 50, 90);
                push(15, 43, 86);
            }
        }
    }
    ComposerTrack {
        program: 0,
        drum: true,
        notes,
    }
}

fn build_theme_plan(spec: &ThemeSpec, part: u8) -> Result<ComposerPlan, String> {
    let lead = ComposerTrack {
        program: LEAD_PROGRAM,
        drum: false,
        notes: lead_notes_for_theme(spec.id, part),
    };
    let plan = ComposerPlan {
        bpm: spec.bpm,
        bars: 4,
        tracks: vec![
            lead,
            bass_track(&spec.bass_roots, part),
            pad_track(&spec.triads),
            drum_track(spec.drum_style, true, part == 1),
        ],
    };
    plan.validate().map_err(|e| format!("Партитура {}: {e}", spec.id))?;
    Ok(plan)
}

/// Joins two rendered 4-bar plans into one seamless 8-bar loop: the release
/// tail of plan A is mixed into B's start, and B's tail wraps into A's start.
fn render_theme_loop(plan_a: &ComposerPlan, plan_b: &ComposerPlan, bpm: u16) -> Result<AudioBuffer, String> {
    let a = render_composer_plan(plan_a, PLANNER_RATE)
        .map_err(|e| format!("Рендер темы A: {e}"))?;
    let b = render_composer_plan(plan_b, PLANNER_RATE)
        .map_err(|e| format!("Рендер темы B: {e}"))?;
    if a.channels() != 2 || b.channels() != 2 || a.sample_rate() != PLANNER_RATE || b.sample_rate() != PLANNER_RATE {
        return Err("Рендер темы: ожидался стерео 48 кГц".into());
    }
    let frames_per_bar = (4.0 * 60.0 / bpm as f64 * PLANNER_RATE as f64).round() as usize;
    let part_frames = frames_per_bar * 4;
    if a.frames() < part_frames || b.frames() < part_frames {
        return Err("Рендер темы короче четырёх тактов".into());
    }
    let cross = (PLANNER_RATE as usize / 2)
        .min(a.frames() - part_frames)
        .min(b.frames() - part_frames);
    let total = part_frames * 2;
    let mut out = vec![0.0_f32; total * 2];
    out[..part_frames * 2].copy_from_slice(&a.samples()[..part_frames * 2]);
    out[part_frames * 2..].copy_from_slice(&b.samples()[..part_frames * 2]);
    for k in 0..cross {
        let idx = k * 2;
        // A tail continues into B's first beats.
        out[part_frames * 2 + idx] += a.samples()[part_frames * 2 + idx];
        out[part_frames * 2 + idx + 1] += a.samples()[part_frames * 2 + idx + 1];
        // B tail wraps into A's first beats (seamless loop boundary).
        out[idx] += b.samples()[part_frames * 2 + idx];
        out[idx + 1] += b.samples()[part_frames * 2 + idx + 1];
    }
    for sample in &mut out {
        *sample = sample.clamp(-1.0, 1.0);
    }
    AudioBuffer::stereo(PLANNER_RATE, out).map_err(|e| format!("Тема-луп: {e}"))
}

fn append_with_gap(dst: &mut Vec<f32>, src: &AudioBuffer, gap_ms: f64) {
    if src.sample_rate() == PLANNER_RATE && src.channels() == 2 {
        dst.extend_from_slice(src.samples());
    } else {
        let frames = src.frames();
        let ch = src.channels() as usize;
        let samples = src.samples();
        for f in 0..frames {
            let left = samples[f * ch];
            let right = if ch > 1 { samples[f * ch + 1] } else { left };
            dst.push(left);
            dst.push(right);
        }
    }
    let gap_frames = ((gap_ms.max(0.0) / 1000.0) * PLANNER_RATE as f64).round() as usize;
    dst.extend(std::iter::repeat(0.0).take(gap_frames * 2));
}

fn round_bpm(value: f32) -> f64 {
    ((value as f64) * 10.0).round() / 10.0
}

/// JSON summary of a conductor plan (moves, tempo range, duration).
pub fn conductor_json(plan: &ConductorPlan) -> Value {
    let (min_bpm, max_bpm) = plan.tempo_range();
    json!({
        "schema": CONDUCTOR_SCHEMA,
        "moves": plan.moves.iter().map(|m| json!({
            "kind": m.kind.id(),
            "label": m.kind.label_ru(),
            "label_en": m.kind.label_en(),
            "beats": m.beats,
            "from_bpm": round_bpm(m.from_bpm),
            "to_bpm": round_bpm(m.to_bpm),
            "start_dynamic": ((m.start_dynamic as f64) * 100.0).round() / 100.0,
            "end_dynamic": ((m.end_dynamic as f64) * 100.0).round() / 100.0,
            "curve": m.curve.id(),
        })).collect::<Vec<_>>(),
        "min_bpm": round_bpm(min_bpm),
        "max_bpm": round_bpm(max_bpm),
        "duration_seconds": plan.duration_seconds(),
    })
}

fn build_descriptor_seed(descriptor: &GameDescriptor) -> u64 {
    fnv1a64(
        format!(
            "{}|{}|{}|{}",
            descriptor.id,
            descriptor.title,
            descriptor.tick_ms,
            descriptor.sounds.join(",")
        )
        .as_bytes(),
    )
}

/// Builds the complete audio package for a validated descriptor.
pub fn build_game_audio(descriptor: &GameDescriptor) -> Result<GameAudioBundle, String> {
    let seed = build_descriptor_seed(descriptor);
    let theme_id: &'static str = match descriptor.theme.as_deref() {
        Some(requested) => match THEME_IDS.iter().copied().find(|id| *id == requested) {
            Some(id) => id,
            None => {
                return Err(format!(
                    "Неизвестная тема {requested:?} (доступны: {})",
                    THEME_IDS.join(", ")
                ));
            }
        },
        None => default_theme_for_game(&descriptor.id),
    };
    if let Some(style) = song_style_for_theme(theme_id) {
        return build_song_audio(descriptor, theme_id, style, seed);
    }
    if let Some(style) = master_style(theme_id) {
        return build_master_orchestra_audio(descriptor, theme_id, style, seed);
    }
    if learned_cards::learned_card(theme_id).is_some() {
        return build_learned_audio(descriptor, theme_id, seed);
    }
    let spec = theme_spec(theme_id).ok_or_else(|| format!("Тема {theme_id:?} не найдена"))?;
    let speaker = BeeperSpeaker::Piezo;
    let root_midi = spec.root_midi;
    let scale = spec.scale;
    let bpm = spec.bpm;

    // Original monophonic beeper motif (kept as a secondary chip variant) and
    // the 8-bar looping theme arrangement (two 4-bar plans, seamless join).
    let request = PatternRequest {
        seed: seed ^ 0x9E37_79B9_7F4A_7C15,
        bpm,
        bars: 2,
        root_midi,
        scale,
        repeats: 1,
    };
    let beep_pattern = compose_pattern(&request).map_err(|e| format!("Партитура: {e}"))?;
    let plan_a = build_theme_plan(spec, 0)?;
    let plan_b = build_theme_plan(spec, 1)?;
    let theme = render_theme_loop(&plan_a, &plan_b, bpm)?;
    let theme_loop_seconds = theme.duration_seconds();

    let beep_options = ElectronikaOptions {
        sample_rate: PLANNER_RATE,
        speaker,
        edge_mode: EdgeMode::Clean,
        gain: 0.68,
        tail_ms: 90.0,
    };
    let beep_theme = render_beeps(&beep_pattern, &beep_options)
        .map_err(|e| format!("Рендер темы-пищалки: {e}"))?;

    // Effects in the cartridge's declared order. A cartridge without declared
    // sounds still gets the standard start/over jingles.
    let sound_names: Vec<String> = if descriptor.sounds.is_empty() {
        vec!["start".to_string(), "over".to_string()]
    } else {
        descriptor.sounds.clone()
    };
    let mut cues = Vec::with_capacity(sound_names.len());
    for name in &sound_names {
        cues.push(build_cue(descriptor, name, seed, root_midi, scale)?);
    }

    // Preview: one full theme loop + every cue separated by a short silence.
    let mut preview_samples = Vec::new();
    append_with_gap(&mut preview_samples, &theme, PREVIEW_GAP_MS);
    for cue in &cues {
        append_with_gap(&mut preview_samples, &cue.audio, PREVIEW_GAP_MS);
    }
    let raw_preview = AudioBuffer::stereo(PLANNER_RATE, preview_samples)
        .map_err(|e| format!("Превью: {e}"))?;
    let preview = Limiter::safe_master()
        .process(&raw_preview, 1.0)
        .map_err(|e| format!("Превью: {e}"))?;

    let lead = factory_preset_info(LEAD_PROGRAM);
    let bass = factory_preset_info(BASS_PROGRAM);
    let pad = factory_preset_info(PAD_PROGRAM);
    let instruments = vec![
        Instrument {
            id: "piezo",
            name: "Пьезо-пищалка ИМ".to_string(),
            name_en: None,
            role: "effects",
            source: "electronika_beeper",
            program: None,
        },
        Instrument {
            id: "lead",
            name: lead.name.to_string(),
            name_en: None,
            role: "melody",
            source: "synth",
            program: Some(LEAD_PROGRAM),
        },
        Instrument {
            id: "bass",
            name: bass.name.to_string(),
            name_en: None,
            role: "bass",
            source: "synth",
            program: Some(BASS_PROGRAM),
        },
        Instrument {
            id: "pad",
            name: pad.name.to_string(),
            name_en: None,
            role: "harmony",
            source: "synth",
            program: Some(PAD_PROGRAM),
        },
        Instrument {
            id: "drums",
            name: "Аркадные ударные".to_string(),
            name_en: None,
            role: "rhythm",
            source: "drum_kit",
            program: None,
        },
    ];

    let track_summary = |plan: &ComposerPlan| -> Vec<Value> {
        plan.tracks
            .iter()
            .enumerate()
            .map(|(i, track)| {
                let instrument = match i {
                    0 => json!({"id": "lead", "name": lead.name, "program": track.program}),
                    1 => json!({"id": "bass", "name": bass.name, "program": track.program}),
                    2 => json!({"id": "pad", "name": pad.name, "program": track.program}),
                    _ => json!({"id": "drums", "name": "Аркадные ударные", "program": "drum"}),
                };
                json!({
                    "instrument": instrument,
                    "notes": track.notes.len(),
                    "drum": track.drum,
                })
            })
            .collect()
    };
    let mut track_totals = vec![0usize; 4];
    for (i, track) in plan_a.tracks.iter().enumerate() {
        track_totals[i] += track.notes.len();
    }
    for (i, track) in plan_b.tracks.iter().enumerate() {
        track_totals[i] += track.notes.len();
    }
    let mut tracks_json = track_summary(&plan_a);
    for (i, item) in tracks_json.iter_mut().enumerate() {
        item["notes"] = json!(track_totals[i]);
    }
    let score_json = json!({
        "name": spec.title,
        "theme_id": spec.id,
        "bpm": bpm,
        "bars": THEME_LOOP_BARS,
        "parts": 2,
        "steps_per_bar": COMPOSER_STEPS_PER_BAR,
        "loop_seconds": theme_loop_seconds,
        "tracks": tracks_json,
        "beep_steps": beep_pattern.steps.len(),
        "duration_ms": theme_loop_seconds * 1000.0,
    });

    let plan = json!({
        "schema": ELECTRONIKA_AUDIO_SCHEMA,
        "game": descriptor.to_json(),
        "theme": {
            "id": spec.id,
            "title": spec.title,
            "kind": "chiptune",
            "source": spec.source,
            "bpm": bpm,
            "root": spec.root_label,
            "scale": spec.scale_label,
            "bars": THEME_LOOP_BARS,
            "loop_seconds": theme_loop_seconds,
            "continuous": true,
            "available": THEME_IDS,
            "conductor": null,
        },
        "speaker": {
            "id": speaker.label(),
            "name": "Пьезо-пищалка ИМ",
            "hardware": speaker.hardware_note(),
        },
        "key": {
            "root": spec.root_label,
            "root_midi": root_midi,
            "scale": spec.scale_label,
            "scale_id": scale.label(),
            "bpm": bpm,
        },
        "instruments": instruments.iter().map(|inst| json!({
            "id": inst.id,
            "name": inst.name,
            "name_en": inst.name_en,
            "role": inst.role,
            "source": inst.source,
            "program": inst.program,
        })).collect::<Vec<_>>(),
        "score": score_json,
        "effects": cues.iter().map(|cue| json!({
            "name": cue.name,
            "kind": cue.kind,
            "label": effect_kind_label(cue.kind),
            "pattern": cue.pattern_name,
            "notes": cue.notes,
            "duration_ms": cue.duration_ms,
        })).collect::<Vec<_>>(),
        "music": {
            "loop_seconds": theme_loop_seconds,
            "base_gain": dsm_audio::DEFAULT_MUSIC_GAIN,
            "duck_gain": dsm_audio::LIVE_DUCK_GAIN,
            "duck_hold_ms": 120,
            "duck_release_ms": 300,
            "continuous": true,
            "conductor": null,
        },
        "orchestra": null,
        "events": {
            "max_per_second": dsm_audio::LIVE_MAX_EVENTS_PER_SECOND,
            "batch_max": 256,
            "voices": dsm_audio::LIVE_MAX_VOICES,
        },
        "beep_theme_ms": beep_theme.duration_seconds() * 1000.0,
        "theme_ms": theme_loop_seconds * 1000.0,
        "preview_ms": preview.duration_seconds() * 1000.0,
        "preview_bytes_f32": preview.samples().len() * 4,
    });

    Ok(GameAudioBundle {
        descriptor: descriptor.clone(),
        speaker,
        root_midi,
        scale,
        bpm,
        theme_id: spec.id,
        theme_title: spec.title.to_string(),
        theme_loop_seconds,
        instruments,
        score: Some(plan_a),
        theme,
        beep_theme,
        cues,
        preview,
        plan,
    })
}

/// Builds a generative song theme for a cartridge: the SUNO-inspired engine in
/// `dsm_audio::song` samples an original song (form, harmony, motifs, bass,
/// drums, orchestration, FX) conditioned on the style profile and the game seed.
fn build_song_audio(
    descriptor: &GameDescriptor,
    theme_id: &'static str,
    style: SongStyleId,
    seed: u64,
) -> Result<GameAudioBundle, String> {
    let song_seed = fnv1a64(format!("{theme_id}|{seed}").as_bytes());
    let brief = SongBrief::new(style, song_seed);
    let song = compose_song(&brief).map_err(|e| format!("Песня {theme_id}: {e}"))?;
    let info = &song.info;
    let (theme, stats) =
        render_song_loop(&song, PLANNER_RATE).map_err(|e| format!("Рендер песни {theme_id}: {e}"))?;
    let theme_loop_seconds = theme.duration_seconds();
    let root_midi = info.root_midi;
    let mode = info.mode;
    let scale = match mode {
        SongMode::Ionian | SongMode::Lydian => PatternScale::Major,
        _ => PatternScale::NaturalMinor,
    };
    let bpm = info.bpm;
    let speaker = BeeperSpeaker::Piezo;

    let request = PatternRequest {
        seed: seed ^ 0x9E37_79B9_7F4A_7C15,
        bpm,
        bars: 2,
        root_midi,
        scale,
        repeats: 1,
    };
    let beep_pattern = compose_pattern(&request).map_err(|e| format!("Партитура: {e}"))?;
    let beep_options = ElectronikaOptions {
        sample_rate: PLANNER_RATE,
        speaker,
        edge_mode: EdgeMode::Clean,
        gain: 0.68,
        tail_ms: 90.0,
    };
    let beep_theme = render_beeps(&beep_pattern, &beep_options)
        .map_err(|e| format!("Рендер темы-пищалки: {e}"))?;

    let sound_names: Vec<String> = if descriptor.sounds.is_empty() {
        vec!["start".to_string(), "over".to_string()]
    } else {
        descriptor.sounds.clone()
    };
    let mut cues = Vec::with_capacity(sound_names.len());
    for name in &sound_names {
        cues.push(build_cue(descriptor, name, seed, root_midi, scale)?);
    }
    let mut preview_samples = Vec::new();
    append_with_gap(&mut preview_samples, &theme, PREVIEW_GAP_MS);
    for cue in &cues {
        append_with_gap(&mut preview_samples, &cue.audio, PREVIEW_GAP_MS);
    }
    let raw_preview = AudioBuffer::stereo(PLANNER_RATE, preview_samples)
        .map_err(|e| format!("Превью: {e}"))?;
    let preview = Limiter::safe_master()
        .process(&raw_preview, 1.0)
        .map_err(|e| format!("Превью: {e}"))?;

    let mut instruments = vec![Instrument {
        id: "piezo",
        name: "Пьезо-пищалка ИМ".to_string(),
        name_en: None,
        role: "effects",
        source: "electronika_beeper",
        program: None,
    }];
    let mut seen = std::collections::BTreeSet::new();
    let mut section_specs: Vec<&'static OrchestraSectionSpec> = Vec::new();
    for part in &song.score.parts {
        let spec = section_spec(&part.section)
            .ok_or_else(|| format!("Секция песни {:?} не найдена", part.section))?;
        if seen.insert(spec.id) {
            section_specs.push(spec);
            instruments.push(Instrument {
                id: spec.id,
                name: spec.name_ru.to_string(),
                name_en: Some(spec.name_en.to_string()),
                role: spec.family.id(),
                source: if spec.drum { "drum_kit" } else { "synth" },
                program: if spec.drum { None } else { Some(spec.program) },
            });
        }
    }
    let tracks_json: Vec<Value> = song
        .score
        .parts
        .iter()
        .map(|part| {
            let spec = section_spec(&part.section).expect("song section spec");
            json!({
                "instrument": {
                    "id": spec.id,
                    "name": spec.name_ru,
                    "name_en": spec.name_en,
                    "family": spec.family.id(),
                    "family_label": spec.family.label_ru(),
                    "program": if spec.drum { Value::Null } else { json!(spec.program) },
                    "drum": spec.drum,
                    "pan": spec.pan,
                    "gain": spec.gain,
                },
                "notes": part.notes.len(),
                "drum": spec.drum,
                "part_gain": part.gain,
            })
        })
        .collect();
    let families: Vec<Value> = dsm_audio::OrchestraFamily::ALL
        .iter()
        .filter_map(|family| {
            let members: Vec<&'static OrchestraSectionSpec> = section_specs
                .iter()
                .copied()
                .filter(|spec| spec.family == *family)
                .collect();
            if members.is_empty() {
                return None;
            }
            Some(json!({
                "id": family.id(),
                "label": family.label_ru(),
                "label_en": family.label_en(),
                "sections": members
                    .iter()
                    .map(|s| json!({"id": s.id, "name": s.name_ru, "name_en": s.name_en}))
                    .collect::<Vec<_>>(),
            }))
        })
        .collect();
    let round3 = |v: f32| ((v * 1000.0).round()) / 1000.0;
    let form_json: Vec<Value> = info
        .form
        .iter()
        .map(|s| {
            json!({
                "role": s.role.id(),
                "label": s.label_ru,
                "label_en": s.label_en,
                "start_bar": s.start_bar,
                "bars": s.bars,
                "energy": round3(s.energy),
                "chords": s.chords,
            })
        })
        .collect();
    let motifs_json: Vec<Value> = info
        .motifs
        .iter()
        .map(|m| {
            json!({
                "name": m.name,
                "role": m.role,
                "bars": m.bars,
                "notes": m.notes,
                "degrees": m.degrees,
                "transforms": m.transforms,
            })
        })
        .collect();
    let conditioning = json!({
        "model": "dsm.song.style-vector.v1",
        "learned": info.learned,
        "energy": round3(info.model.energy),
        "brightness": round3(info.model.brightness),
        "density": round3(info.model.density),
        "drama": round3(info.model.drama),
        "build": round3(info.model.build),
        "summary": info.model.summary(),
    });
    let song_json = json!({
        "schema": SONG_SCHEMA,
        "style": style.key(),
        "style_label": style.title_ru(),
        "style_label_en": style.title_en(),
        "genre": style.genre_ru(),
        "tags": style.tags(),
        "mode": mode.id(),
        "mode_label": mode.label_ru(),
        "form": form_json,
        "motifs": motifs_json,
        "conditioning": conditioning,
    });
    let root_label = note_name(root_midi as i32);
    let score_json = json!({
        "name": info.title,
        "theme_id": theme_id,
        "kind": "song",
        "bpm": bpm,
        "bars": info.bars,
        "parts": song.score.parts.len(),
        "steps_per_bar": COMPOSER_STEPS_PER_BAR,
        "loop_seconds": theme_loop_seconds,
        "tracks": tracks_json,
        "beep_steps": beep_pattern.steps.len(),
        "duration_ms": theme_loop_seconds * 1000.0,
        "conductor": null,
        "song": song_json,
    });
    let orchestra_json = json!({
        "style": "song",
        "style_label": info.title,
        "families": families,
        "parts": song.score.parts.len(),
        "notes": info.notes,
        "conductor": null,
        "stats": {
            "voices_started": stats.voices_started,
            "voices_stolen": stats.voices_stolen,
            "max_part_active_voices": stats.max_part_active_voices,
            "output_peak": stats.output_peak,
            "output_rms": stats.output_rms,
        },
    });
    let plan = json!({
        "schema": ELECTRONIKA_AUDIO_SCHEMA,
        "game": descriptor.to_json(),
        "theme": {
            "id": theme_id,
            "title": info.title,
            "kind": "song",
            "style": style.key(),
            "genre": style.genre_ru(),
            "tags": style.tags(),
            "bpm": bpm,
            "root": root_label,
            "scale": mode.label_ru(),
            "mode": mode.id(),
            "bars": info.bars,
            "loop_seconds": theme_loop_seconds,
            "continuous": true,
            "available": THEME_IDS,
            "conductor": null,
            "song": song_json,
        },
        "speaker": {
            "id": speaker.label(),
            "name": "Пьезо-пищалка ИМ",
            "hardware": speaker.hardware_note(),
        },
        "key": {
            "root": root_label,
            "root_midi": root_midi,
            "scale": mode.label_ru(),
            "scale_id": mode.id(),
            "bpm": bpm,
        },
        "instruments": instruments.iter().map(|inst| json!({
            "id": inst.id,
            "name": inst.name,
            "name_en": inst.name_en,
            "role": inst.role,
            "source": inst.source,
            "program": inst.program,
        })).collect::<Vec<_>>(),
        "score": score_json,
        "orchestra": orchestra_json,
        "effects": cues.iter().map(|cue| json!({
            "name": cue.name,
            "kind": cue.kind,
            "label": effect_kind_label(cue.kind),
            "pattern": cue.pattern_name,
            "notes": cue.notes,
            "duration_ms": cue.duration_ms,
        })).collect::<Vec<_>>(),
        "music": {
            "loop_seconds": theme_loop_seconds,
            "base_gain": dsm_audio::DEFAULT_MUSIC_GAIN,
            "duck_gain": dsm_audio::LIVE_DUCK_GAIN,
            "duck_hold_ms": 120,
            "duck_release_ms": 300,
            "continuous": true,
            "conductor": null,
        },
        "events": {
            "max_per_second": dsm_audio::LIVE_MAX_EVENTS_PER_SECOND,
            "batch_max": 256,
            "voices": dsm_audio::LIVE_MAX_VOICES,
        },
        "beep_theme_ms": beep_theme.duration_seconds() * 1000.0,
        "theme_ms": theme_loop_seconds * 1000.0,
        "preview_ms": preview.duration_seconds() * 1000.0,
        "preview_bytes_f32": preview.samples().len() * 4,
    });

    Ok(GameAudioBundle {
        descriptor: descriptor.clone(),
        speaker,
        root_midi,
        scale,
        bpm,
        theme_id,
        theme_title: info.title.clone(),
        theme_loop_seconds,
        instruments,
        score: None,
        theme,
        beep_theme,
        cues,
        preview,
        plan,
    })
}

fn build_master_orchestra_audio(
    descriptor: &GameDescriptor,
    theme_id: &'static str,
    style: OrchestraStyle,
    seed: u64,
) -> Result<GameAudioBundle, String> {
    if !MASTER_THEME_IDS.contains(&theme_id) {
        return Err(format!("Тема {theme_id:?} не относится к Master Orchestra"));
    }
    let base_spec = legacy_theme_spec_for_game(&descriptor.id);
    let root_midi = base_spec.root_midi;
    let scale = base_spec.scale;
    let bpm = base_spec.bpm;
    let speaker = BeeperSpeaker::Piezo;
    let preset = match descriptor.conductor.as_deref() {
        Some(raw) => ConductorPreset::parse(raw.trim())
            .ok_or_else(|| format!("Неизвестный темповый манёвр {raw:?}"))?,
        None => default_conductor_preset(style),
    };
    let score = compose_orchestra_conducted(
        style,
        root_midi,
        scale,
        bpm,
        THEME_LOOP_BARS as u16,
        seed,
        preset,
    )
    .map_err(|e| format!("Оркестр: {e}"))?;
    let (rendered, stats) = render_orchestra(&score, PLANNER_RATE)
        .map_err(|e| format!("Рендер оркестра: {e}"))?;
    let loop_frames = orchestra_plan_frames(&score, PLANNER_RATE)
        .map_err(|e| format!("Длина оркестра: {e}"))? as usize;
    if loop_frames == 0 || rendered.frames() < loop_frames || rendered.channels() != 2 {
        return Err("Рендер оркестра короче музыкального цикла".into());
    }
    // Seamless loop: fold the release/reverb tail after the last bar onto the
    // start of the loop (same idea as the chiptune theme crossfade).
    let samples = rendered.samples();
    let mut out = vec![0.0_f32; loop_frames * 2];
    out.copy_from_slice(&samples[..loop_frames * 2]);
    let tail = (rendered.frames() - loop_frames).min(loop_frames);
    for frame in 0..tail {
        out[frame * 2] += samples[(loop_frames + frame) * 2];
        out[frame * 2 + 1] += samples[(loop_frames + frame) * 2 + 1];
    }
    for sample in &mut out {
        *sample = sample.clamp(-1.0, 1.0);
    }
    let theme = AudioBuffer::stereo(PLANNER_RATE, out).map_err(|e| format!("Тема-оркестр: {e}"))?;
    let theme_loop_seconds = theme.duration_seconds();
    let conductor = score
        .conductor
        .as_ref()
        .ok_or_else(|| "Оркестр без дирижёра".to_string())?;
    let conductor_value = conductor_json(conductor);

    // Chip motif is kept as a secondary beeper variant for consistency.
    let request = PatternRequest {
        seed: seed ^ 0x9E37_79B9_7F4A_7C15,
        bpm,
        bars: 2,
        root_midi,
        scale,
        repeats: 1,
    };
    let beep_pattern = compose_pattern(&request).map_err(|e| format!("Партитура: {e}"))?;
    let beep_options = ElectronikaOptions {
        sample_rate: PLANNER_RATE,
        speaker,
        edge_mode: EdgeMode::Clean,
        gain: 0.68,
        tail_ms: 90.0,
    };
    let beep_theme = render_beeps(&beep_pattern, &beep_options)
        .map_err(|e| format!("Рендер темы-пищалки: {e}"))?;

    let sound_names: Vec<String> = if descriptor.sounds.is_empty() {
        vec!["start".to_string(), "over".to_string()]
    } else {
        descriptor.sounds.clone()
    };
    let mut cues = Vec::with_capacity(sound_names.len());
    for name in &sound_names {
        cues.push(build_cue(descriptor, name, seed, root_midi, scale)?);
    }
    let mut preview_samples = Vec::new();
    append_with_gap(&mut preview_samples, &theme, PREVIEW_GAP_MS);
    for cue in &cues {
        append_with_gap(&mut preview_samples, &cue.audio, PREVIEW_GAP_MS);
    }
    let raw_preview = AudioBuffer::stereo(PLANNER_RATE, preview_samples)
        .map_err(|e| format!("Превью: {e}"))?;
    let preview = Limiter::safe_master()
        .process(&raw_preview, 1.0)
        .map_err(|e| format!("Превью: {e}"))?;

    let mut instruments = vec![Instrument {
        id: "piezo",
        name: "Пьезо-пищалка ИМ".to_string(),
        name_en: None,
        role: "effects",
        source: "electronika_beeper",
        program: None,
    }];
    let mut section_specs: Vec<&'static OrchestraSectionSpec> = Vec::new();
    for part in &score.parts {
        let spec = section_spec(&part.section)
            .ok_or_else(|| format!("Секция оркестра {:?} не найдена", part.section))?;
        section_specs.push(spec);
        instruments.push(Instrument {
            id: spec.id,
            name: spec.name_ru.to_string(),
            name_en: Some(spec.name_en.to_string()),
            role: spec.family.id(),
            source: if spec.drum { "drum_kit" } else { "synth" },
            program: if spec.drum { None } else { Some(spec.program) },
        });
    }
    let tracks_json: Vec<Value> = score
        .parts
        .iter()
        .zip(section_specs.iter())
        .map(|(part, spec)| {
            json!({
                "instrument": {
                    "id": spec.id,
                    "name": spec.name_ru,
                    "name_en": spec.name_en,
                    "family": spec.family.id(),
                    "family_label": spec.family.label_ru(),
                    "program": if spec.drum { Value::Null } else { json!(spec.program) },
                    "drum": spec.drum,
                    "pan": spec.pan,
                    "gain": spec.gain,
                },
                "notes": part.notes.len(),
                "drum": spec.drum,
            })
        })
        .collect();
    let families: Vec<Value> = dsm_audio::OrchestraFamily::ALL
        .iter()
        .filter_map(|family| {
            let members: Vec<&'static OrchestraSectionSpec> = section_specs
                .iter()
                .copied()
                .filter(|spec| spec.family == *family)
                .collect();
            if members.is_empty() {
                return None;
            }
            Some(json!({
                "id": family.id(),
                "label": family.label_ru(),
                "label_en": family.label_en(),
                "sections": members.iter().map(|s| json!({
                    "id": s.id, "name": s.name_ru, "name_en": s.name_en,
                })).collect::<Vec<_>>(),
            }))
        })
        .collect();
    let title = master_theme_title(style);
    let score_json = json!({
        "name": title,
        "theme_id": theme_id,
        "style": style.id(),
        "bpm": bpm,
        "bars": THEME_LOOP_BARS,
        "parts": score.parts.len(),
        "steps_per_bar": COMPOSER_STEPS_PER_BAR,
        "loop_seconds": theme_loop_seconds,
        "tracks": tracks_json,
        "beep_steps": beep_pattern.steps.len(),
        "duration_ms": theme_loop_seconds * 1000.0,
        "conductor": conductor_value,
    });
    let orchestra_json = json!({
        "style": style.id(),
        "style_label": style.label_ru(),
        "style_label_en": style.label_en(),
        "families": families,
        "parts": score.parts.len(),
        "notes": score.note_count(),
        "conductor": conductor_value,
        "stats": {
            "voices_started": stats.voices_started,
            "voices_stolen": stats.voices_stolen,
            "max_part_active_voices": stats.max_part_active_voices,
            "output_peak": stats.output_peak,
            "output_rms": stats.output_rms,
        },
    });
    let plan = json!({
        "schema": ELECTRONIKA_AUDIO_SCHEMA,
        "game": descriptor.to_json(),
        "theme": {
            "id": theme_id,
            "title": title,
            "kind": "orchestra",
            "source": "Master Orchestra: оригинальная оркестровая аранжировка по ключу, ладу и темпу игры",
            "style": style.id(),
            "style_label": style.label_ru(),
            "bpm": bpm,
            "root": base_spec.root_label,
            "scale": base_spec.scale_label,
            "bars": THEME_LOOP_BARS,
            "loop_seconds": theme_loop_seconds,
            "continuous": true,
            "available": THEME_IDS,
            "conductor": conductor_value,
        },
        "speaker": {
            "id": speaker.label(),
            "name": "Пьезо-пищалка ИМ",
            "hardware": speaker.hardware_note(),
        },
        "key": {
            "root": base_spec.root_label,
            "root_midi": root_midi,
            "scale": base_spec.scale_label,
            "scale_id": scale.label(),
            "bpm": bpm,
        },
        "instruments": instruments.iter().map(|inst| json!({
            "id": inst.id,
            "name": inst.name,
            "name_en": inst.name_en,
            "role": inst.role,
            "source": inst.source,
            "program": inst.program,
        })).collect::<Vec<_>>(),
        "score": score_json,
        "orchestra": orchestra_json,
        "effects": cues.iter().map(|cue| json!({
            "name": cue.name,
            "kind": cue.kind,
            "label": effect_kind_label(cue.kind),
            "pattern": cue.pattern_name,
            "notes": cue.notes,
            "duration_ms": cue.duration_ms,
        })).collect::<Vec<_>>(),
        "music": {
            "loop_seconds": theme_loop_seconds,
            "base_gain": dsm_audio::DEFAULT_MUSIC_GAIN,
            "duck_gain": dsm_audio::LIVE_DUCK_GAIN,
            "duck_hold_ms": 120,
            "duck_release_ms": 300,
            "continuous": true,
            "conductor": conductor_value,
        },
        "events": {
            "max_per_second": dsm_audio::LIVE_MAX_EVENTS_PER_SECOND,
            "batch_max": 256,
            "voices": dsm_audio::LIVE_MAX_VOICES,
        },
        "beep_theme_ms": beep_theme.duration_seconds() * 1000.0,
        "theme_ms": theme_loop_seconds * 1000.0,
        "preview_ms": preview.duration_seconds() * 1000.0,
        "preview_bytes_f32": preview.samples().len() * 4,
    });

    Ok(GameAudioBundle {
        descriptor: descriptor.clone(),
        speaker,
        root_midi,
        scale,
        bpm,
        theme_id,
        theme_title: title.to_string(),
        theme_loop_seconds,
        instruments,
        score: None,
        theme,
        beep_theme,
        cues,
        preview,
        plan,
    })
}

fn learned_theme_title(theme_id: &str, card_title: &str) -> String {
    let short = match theme_id {
        "learned-endfield" => "Arknights Endfield",
        "learned-shirabe" => "Shirabe",
        "learned-winter" => "Winter",
        "learned-threelaps" => "Three Laps",
        "learned-renegade" => "Renegade",
        "learned-radcat" => "Rad Cat",
        "learned-interstellar" => "Interstellar",
        "learned-theline" => "The Line",
        "learned-popstars" => "POP/STARS",
        "learned-knowmyname" => "Know My Name",
        "learned-firestarter" => "Firestarter",
        _ => card_title,
    };
    format!("Выучено: {short}")
}

fn card_json(card: &dsm_audio::StyleCard) -> Value {
    json!({
        "id": card.id,
        "title": card.title,
        "duration_seconds": card.duration_seconds,
        "bpm": card.bpm,
        "composition_bpm": learned_bpm(card),
        "tempo_confidence": card.tempo_confidence,
        "tempo_candidates": card.tempo_candidates,
        "tonic": card.tonic,
        "mode": card.mode.id(),
        "mode_label": card.mode.label_ru(),
        "key_name": card.key_name,
        "chroma": card.chroma,
        "brightness": card.brightness,
        "energy": card.energy,
        "dynamic_range": card.dynamic_range,
        "build_index": card.build_index,
        "onset_density": card.onset_density,
        "intensity_curve": card.intensity_curve,
    })
}

/// Builds a learned composition: a style card (tempo, key, dynamics, …)
/// drives an original score rendered in the 8/16/32-bit character.
fn build_learned_audio(
    descriptor: &GameDescriptor,
    theme_id: &'static str,
    seed: u64,
) -> Result<GameAudioBundle, String> {
    let card = learned_cards::learned_card(theme_id)
        .ok_or_else(|| format!("Выученная карта для {theme_id:?} не найдена"))?;
    let default_bits = learned_cards::learned_default_bit(theme_id).unwrap_or(32);
    let bits = descriptor.bit.unwrap_or(default_bits);
    let bit = BitCharacter::parse(&bits.to_string())
        .ok_or_else(|| format!("Битность {bits} не поддерживается (8, 16 или 32)"))?;
    let score = compose_from_style_card(&card, bit, THEME_LOOP_BARS as u16, seed)
        .map_err(|e| format!("Композиция по карте: {e}"))?;
    let plan_frames = learned_loop_frames(&score, PLANNER_RATE)
        .map_err(|e| format!("Длина композиции: {e}"))? as usize;
    let (rendered, info) = render_bit_score(&score, bit, PLANNER_RATE)
        .map_err(|e| format!("Рендер {}-бит композиции: {e}", bit.bits()))?;
    if plan_frames == 0 || rendered.channels() != 2 || rendered.sample_rate() != PLANNER_RATE {
        return Err("Рендер композиции: ожидался стерео 48 кГц".into());
    }
    let mut out = vec![0.0_f32; plan_frames * 2];
    let samples = rendered.samples();
    let copy_frames = rendered.frames().min(plan_frames);
    out[..copy_frames * 2].copy_from_slice(&samples[..copy_frames * 2]);
    let tail = rendered.frames().saturating_sub(plan_frames).min(plan_frames);
    for frame in 0..tail {
        out[frame * 2] += samples[(plan_frames + frame) * 2];
        out[frame * 2 + 1] += samples[(plan_frames + frame) * 2 + 1];
    }
    for sample in &mut out {
        *sample = sample.clamp(-1.0, 1.0);
    }
    let theme = AudioBuffer::stereo(PLANNER_RATE, out).map_err(|e| format!("Тема-карта: {e}"))?;
    let theme_loop_seconds = theme.duration_seconds();

    let root_midi = 60 + card.tonic % 12;
    let scale = match card.mode {
        StyleMode::Major => PatternScale::Major,
        StyleMode::Minor => PatternScale::NaturalMinor,
    };
    let bpm = learned_bpm(&card);
    let speaker = BeeperSpeaker::Piezo;
    let request = PatternRequest {
        seed: seed ^ 0x9E37_79B9_7F4A_7C15,
        bpm,
        bars: 2,
        root_midi,
        scale,
        repeats: 1,
    };
    let beep_pattern = compose_pattern(&request).map_err(|e| format!("Партитура: {e}"))?;
    let beep_options = ElectronikaOptions {
        sample_rate: PLANNER_RATE,
        speaker,
        edge_mode: EdgeMode::Clean,
        gain: 0.68,
        tail_ms: 90.0,
    };
    let beep_theme = render_beeps(&beep_pattern, &beep_options)
        .map_err(|e| format!("Рендер темы-пищалки: {e}"))?;
    let sound_names: Vec<String> = if descriptor.sounds.is_empty() {
        vec!["start".to_string(), "over".to_string()]
    } else {
        descriptor.sounds.clone()
    };
    let mut cues = Vec::with_capacity(sound_names.len());
    for name in &sound_names {
        cues.push(build_cue(descriptor, name, seed, root_midi, scale)?);
    }
    let mut preview_samples = Vec::new();
    append_with_gap(&mut preview_samples, &theme, PREVIEW_GAP_MS);
    for cue in &cues {
        append_with_gap(&mut preview_samples, &cue.audio, PREVIEW_GAP_MS);
    }
    let raw_preview = AudioBuffer::stereo(PLANNER_RATE, preview_samples)
        .map_err(|e| format!("Превью: {e}"))?;
    let preview = Limiter::safe_master()
        .process(&raw_preview, 1.0)
        .map_err(|e| format!("Превью: {e}"))?;

    let conductor = score
        .conductor
        .as_ref()
        .ok_or_else(|| "Композиция без дирижёра".to_string())?;
    let conductor_value = conductor_json(conductor);
    let bit_value = json!({
        "bits": bit.bits(),
        "id": bit.id(),
        "label": bit.label_ru(),
        "label_en": bit.label_en(),
        "renderer": info.renderer,
        "format": bit.format_id(),
        "default": bits == default_bits,
        "default_bits": default_bits,
        "override": descriptor.bit.is_some(),
    });

    let mut instruments = vec![Instrument {
        id: "piezo",
        name: "Пьезо-пищалка ИМ".to_string(),
        name_en: None,
        role: "effects",
        source: "electronika_beeper",
        program: None,
    }];
    let tracks_json: Vec<Value>;
    let families: Vec<Value>;
    let renderer_label_ru;
    let renderer_label_en;
    if bit == BitCharacter::Eight {
        let chip_parts: [(&'static str, &'static str, &'static str, &'static str); 4] = [
            ("pulse1", "Пульс 1 (ведущий)", "Pulse 1 (lead)", "melody"),
            ("pulse2", "Пульс 2 (гармония)", "Pulse 2 (harmony)", "harmony"),
            ("triangle", "Треугольник (бас)", "Triangle (bass)", "bass"),
            ("noise", "Шум (ударные)", "Noise (drums)", "rhythm"),
        ];
        for (id, name, name_en, role) in chip_parts {
            instruments.push(Instrument {
                id,
                name: name.to_string(),
                name_en: Some(name_en.to_string()),
                role,
                source: "nes_apu",
                program: None,
            });
        }
        tracks_json = score
            .parts
            .iter()
            .enumerate()
            .map(|(index, part)| {
                let (id, name, name_en, role) = chip_parts[index.min(3)];
                json!({
                    "instrument": {
                        "id": id, "name": name, "name_en": name_en, "family": role,
                        "program": Value::Null, "drum": part.section == "drums",
                    },
                    "notes": part.notes.len(),
                    "drum": part.section == "drums",
                })
            })
            .collect();
        families = vec![json!({
            "id": "nes_apu",
            "label": "8-бит NES/APU",
            "label_en": "8-bit NES/APU",
            "sections": [
                {"id": "pulse1", "name": "Пульс 1", "name_en": "Pulse 1"},
                {"id": "pulse2", "name": "Пульс 2", "name_en": "Pulse 2"},
                {"id": "triangle", "name": "Треугольник", "name_en": "Triangle"},
                {"id": "noise", "name": "Шум", "name_en": "Noise"},
            ],
        })];
        renderer_label_ru = "8-бит NES/APU (2 пульса + треугольник + шум)";
        renderer_label_en = "8-bit NES/APU (2 pulse + triangle + noise)";
    } else {
        let mut section_specs: Vec<&'static OrchestraSectionSpec> = Vec::new();
        for part in &score.parts {
            let spec = section_spec(&part.section)
                .ok_or_else(|| format!("Секция оркестра {:?} не найдена", part.section))?;
            section_specs.push(spec);
            instruments.push(Instrument {
                id: spec.id,
                name: spec.name_ru.to_string(),
                name_en: Some(spec.name_en.to_string()),
                role: spec.family.id(),
                source: if spec.drum { "drum_kit" } else { "synth" },
                program: if spec.drum { None } else { Some(spec.program) },
            });
        }
        tracks_json = score
            .parts
            .iter()
            .zip(section_specs.iter())
            .map(|(part, spec)| {
                json!({
                    "instrument": {
                        "id": spec.id, "name": spec.name_ru, "name_en": spec.name_en,
                        "family": spec.family.id(), "family_label": spec.family.label_ru(),
                        "program": if spec.drum { Value::Null } else { json!(spec.program) },
                        "drum": spec.drum, "pan": spec.pan, "gain": spec.gain,
                    },
                    "notes": part.notes.len(),
                    "drum": spec.drum,
                })
            })
            .collect();
        families = dsm_audio::OrchestraFamily::ALL
            .iter()
            .filter_map(|family| {
                let members: Vec<&'static OrchestraSectionSpec> = section_specs
                    .iter()
                    .copied()
                    .filter(|spec| spec.family == *family)
                    .collect();
                if members.is_empty() {
                    return None;
                }
                Some(json!({
                    "id": family.id(), "label": family.label_ru(), "label_en": family.label_en(),
                    "sections": members.iter().map(|s| json!({
                        "id": s.id, "name": s.name_ru, "name_en": s.name_en,
                    })).collect::<Vec<_>>(),
                }))
            })
            .collect();
        if bit == BitCharacter::Sixteen {
            renderer_label_ru = "16-бит консольный ансамбль";
            renderer_label_en = "16-bit console ensemble";
        } else {
            renderer_label_ru = "32-бит мастер-оркестр";
            renderer_label_en = "32-bit master orchestra";
        }
    }
    let title = learned_theme_title(theme_id, &card.title);
    let root_label = format!("{}4", dsm_audio::PITCH_CLASS_NAMES[card.tonic as usize]);
    let score_json = json!({
        "name": title,
        "theme_id": theme_id,
        "style": format!("learned-{}-bit", bit.bits()),
        "bpm": bpm,
        "bars": THEME_LOOP_BARS,
        "parts": score.parts.len(),
        "steps_per_bar": COMPOSER_STEPS_PER_BAR,
        "loop_seconds": theme_loop_seconds,
        "tracks": tracks_json,
        "beep_steps": beep_pattern.steps.len(),
        "duration_ms": theme_loop_seconds * 1000.0,
        "conductor": conductor_value,
        "bit": bit_value,
    });
    let orchestra_json = json!({
        "style": format!("learned-{}-bit", bit.bits()),
        "style_label": format!("{} · {}", title, renderer_label_ru),
        "style_label_en": format!("{} · {}", title, renderer_label_en),
        "families": families,
        "parts": score.parts.len(),
        "notes": score.note_count(),
        "conductor": conductor_value,
        "bit": bit_value,
        "stats": {
            "renderer": info.renderer,
            "sample_rate": info.sample_rate,
            "frames": info.frames,
            "duration_seconds": info.duration_seconds,
            "output_peak": info.peak,
            "output_rms": info.rms,
        },
    });
    let plan = json!({
        "schema": ELECTRONIKA_AUDIO_SCHEMA,
        "game": descriptor.to_json(),
        "theme": {
            "id": theme_id,
            "title": title,
            "kind": "learned",
            "source": "Style card, выученная движком из референса владельца → оригинальная 8/16/32-битная композиция",
            "bpm": bpm,
            "root": root_label,
            "scale": scale.label(),
            "key_name": card.key_name,
            "bars": THEME_LOOP_BARS,
            "loop_seconds": theme_loop_seconds,
            "continuous": true,
            "available": THEME_IDS,
            "conductor": conductor_value,
            "bit": bit_value,
            "card": card_json(&card),
        },
        "speaker": {
            "id": speaker.label(),
            "name": "Пьезо-пищалка ИМ",
            "hardware": speaker.hardware_note(),
        },
        "key": {
            "root": root_label,
            "root_midi": root_midi,
            "scale": scale.label(),
            "key_name": card.key_name,
            "scale_id": scale.label(),
            "bpm": bpm,
        },
        "instruments": instruments.iter().map(|inst| json!({
            "id": inst.id,
            "name": inst.name,
            "name_en": inst.name_en,
            "role": inst.role,
            "source": inst.source,
            "program": inst.program,
        })).collect::<Vec<_>>(),
        "score": score_json,
        "orchestra": orchestra_json,
        "effects": cues.iter().map(|cue| json!({
            "name": cue.name,
            "kind": cue.kind,
            "label": effect_kind_label(cue.kind),
            "pattern": cue.pattern_name,
            "notes": cue.notes,
            "duration_ms": cue.duration_ms,
        })).collect::<Vec<_>>(),
        "music": {
            "loop_seconds": theme_loop_seconds,
            "base_gain": dsm_audio::DEFAULT_MUSIC_GAIN,
            "duck_gain": dsm_audio::LIVE_DUCK_GAIN,
            "duck_hold_ms": 120,
            "duck_release_ms": 300,
            "continuous": true,
            "conductor": conductor_value,
        },
        "events": {
            "max_per_second": dsm_audio::LIVE_MAX_EVENTS_PER_SECOND,
            "batch_max": 256,
            "voices": dsm_audio::LIVE_MAX_VOICES,
        },
        "beep_theme_ms": beep_theme.duration_seconds() * 1000.0,
        "theme_ms": theme_loop_seconds * 1000.0,
        "preview_ms": preview.duration_seconds() * 1000.0,
        "preview_bytes_f32": preview.samples().len() * 4,
    });

    Ok(GameAudioBundle {
        descriptor: descriptor.clone(),
        speaker,
        root_midi,
        scale,
        bpm,
        theme_id,
        theme_title: title,
        theme_loop_seconds,
        instruments,
        score: None,
        theme,
        beep_theme,
        cues,
        preview,
        plan,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn descriptor(id: &str, title: &str, sounds: &[&str]) -> GameDescriptor {
        GameDescriptor::parse(&json!({
            "id": id,
            "title": title,
            "tag": "ИМ-23 · 1985",
            "tick_ms": 50,
            "controls": ["left", "right"],
            "sounds": sounds,
        }))
        .unwrap()
    }

    #[test]
    fn descriptor_validation_is_strict() {
        assert!(GameDescriptor::parse(&json!(null)).is_err());
        assert!(GameDescriptor::parse(&json!({"id": "Bad Id", "title": "X"})).is_err());
        assert!(GameDescriptor::parse(&json!({"id": "ok", "title": ""})).is_err());
        assert!(GameDescriptor::parse(&json!({"id": "ok", "title": "X", "tick_ms": 5})).is_err());
        assert!(GameDescriptor::parse(&json!({"id": "ok", "title": "X", "controls": ["jump"]})).is_err());
        assert!(GameDescriptor::parse(&json!({"id": "ok", "title": "X", "sounds": ["Bad Sound"]})).is_err());
        assert!(GameDescriptor::parse(&json!({"id": "ok", "title": "X", "theme": "nope"})).is_err());
        assert!(GameDescriptor::parse(&json!({"id": "ok", "title": "X", "theme": "master-epic", "conductor": "nope"})).is_err());
        let mastered = GameDescriptor::parse(&json!({"id": "ok", "title": "X", "theme": "master-epic", "conductor": "manoeuvre"})).unwrap();
        assert_eq!(mastered.conductor.as_deref(), Some("maneuver"));
        assert_eq!(mastered.to_json()["conductor"], "maneuver");
        assert!(GameDescriptor::parse(&json!({"id": "ok", "title": "X", "theme": "learned-winter", "bit": 24})).is_err());
        assert!(GameDescriptor::parse(&json!({"id": "ok", "title": "X", "bit": "7"})).is_err());
        let bit8 = GameDescriptor::parse(&json!({"id": "ok", "title": "X", "theme": "learned-winter", "bit": 8})).unwrap();
        assert_eq!(bit8.bit, Some(8));
        assert_eq!(bit8.to_json()["bit"], 8);
        let bit_str = GameDescriptor::parse(&json!({"id": "ok", "title": "X", "bit": "32"})).unwrap();
        assert_eq!(bit_str.bit, Some(32));
        let many: Vec<String> = (0..=MAX_GAME_SOUNDS).map(|i| format!("s{i}")).collect();
        assert!(GameDescriptor::parse(&json!({"id": "ok", "title": "X", "sounds": many})).is_err());
        let parsed = GameDescriptor::parse(&json!({
            "id": "nu-pogodi", "title": "Ну, погоди!", "tick_ms": 50,
            "controls": ["left", "right"], "sounds": ["start", "catch", "start"],
            "theme": "variant-3"
        }))
        .unwrap();
        assert_eq!(parsed.sounds, vec!["start", "catch"]);
        assert_eq!(parsed.theme.as_deref(), Some("variant-3"));
    }

    #[test]
    fn planner_creates_distinct_generative_songs_and_effects_for_every_cartridge() {
        let cases: [(&str, &str, &str, &[&str]); 4] = [
            ("avtoslalom", "Автослалом", "song-racer", &["start", "pass", "crash", "over"]),
            ("nu-pogodi", "Ну, погоди!", "song-toon", &["start", "catch", "bonus", "miss", "over"]),
            ("vesely-povar", "Весёлый повар", "song-kitchen", &["start", "catch", "burn", "over"]),
            ("tainy-okeana", "Тайны океана", "song-ocean", &["start", "pearl", "chest", "hit", "over"]),
        ];
        let mut signatures = std::collections::BTreeSet::new();
        for (id, title, expected_theme, sounds) in cases {
            let d = descriptor(id, title, sounds);
            let bundle = build_game_audio(&d).unwrap();
            assert_eq!(bundle.plan["schema"], ELECTRONIKA_AUDIO_SCHEMA);
            assert_eq!(bundle.plan["game"]["id"], id);
            assert_eq!(bundle.plan["speaker"]["id"], "piezo");
            assert_eq!(bundle.theme_id, expected_theme);
            assert_eq!(bundle.plan["theme"]["id"], expected_theme);
            assert_eq!(bundle.plan["theme"]["kind"], "song");
            assert_eq!(bundle.plan["theme"]["continuous"], true);
            assert!(bundle.plan["theme"]["conductor"].is_null());
            assert!(bundle.score.is_none());
            assert!(bundle.plan["orchestra"]["conductor"].is_null());
            assert_eq!(bundle.plan["orchestra"]["style"], "song");
            let song = &bundle.plan["theme"]["song"];
            assert_eq!(song["schema"], SONG_SCHEMA);
            assert_eq!(song["style"], expected_theme.trim_start_matches("song-"));
            assert!(song["tags"].as_array().unwrap().len() >= 3);
            let form = song["form"].as_array().unwrap();
            assert!(form.len() >= 6, "{id}: {} sections", form.len());
            assert!(form.iter().any(|s| s["role"] == "chorus"), "{id}: no chorus");
            assert!(form.iter().any(|s| s["chords"].as_array().map(|c| !c.is_empty()).unwrap_or(false)), "{id}: no chords");
            let motifs = song["motifs"].as_array().unwrap();
            assert!(motifs.len() >= 6, "{id}: {} motifs", motifs.len());
            assert!(motifs.iter().all(|m| !m["degrees"].as_array().unwrap().is_empty()));
            assert!(motifs.iter().any(|m| m["transforms"].as_array().unwrap().iter().any(|x| x == "ornament" || x == "octave+1")));
            assert_eq!(song["conditioning"]["model"], "dsm.song.style-vector.v1");
            assert!(song["conditioning"]["learned"] == false);
            assert!(song["conditioning"]["energy"].as_f64().unwrap() > 0.2);
            assert!(!song["conditioning"]["summary"].as_str().unwrap().is_empty());
            let parts = bundle.plan["score"]["tracks"].as_array().unwrap();
            assert!(parts.len() >= 8, "{id}: {} parts", parts.len());
            assert_eq!(parts.len(), bundle.plan["score"]["parts"].as_u64().unwrap() as usize);
            assert!(bundle.instruments.len() >= 8, "{id}: {} instruments", bundle.instruments.len());
            let families: Vec<&str> = bundle.plan["orchestra"]["families"]
                .as_array()
                .unwrap()
                .iter()
                .map(|f| f["id"].as_str().unwrap())
                .collect();
            assert!(families.contains(&"drums"), "{id}: {families:?}");
            assert!(families.len() >= 3, "{id}: {families:?}");
            assert!(bundle.plan["orchestra"]["notes"].as_u64().unwrap() >= 500);
            let bars = bundle.plan["score"]["bars"].as_u64().unwrap() as f64;
            assert!((20.0..=26.0).contains(&bars), "{id}: {bars} bars");
            assert!((bundle.theme_loop_seconds - bars * 4.0 * 60.0 / bundle.bpm as f64).abs() < 0.01);
            assert!((bundle.theme.duration_seconds() - bundle.theme_loop_seconds).abs() < 0.001);
            assert!(bundle.theme.peak() > 0.05 && bundle.theme.peak() <= 1.0);
            assert!(bundle.theme.samples().iter().all(|s| s.is_finite() && s.abs() <= 1.0));
            assert!(bundle.beep_theme.duration_seconds() > 0.5);
            assert_eq!(bundle.cues.len(), sounds.len());
            assert_eq!(bundle.plan["effects"].as_array().unwrap().len(), sounds.len());
            for (cue, expected) in bundle.cues.iter().zip(sounds.iter()) {
                assert_eq!(&cue.name, expected);
                assert_eq!(cue.kind, effect_kind(expected));
                assert!(!cue.notes.is_empty());
                assert!(cue.duration_ms > 30.0 && cue.duration_ms < 2000.0);
                assert!(cue.audio.peak() > 0.02, "cue {} is silent", cue.name);
            }
            assert_eq!(bundle.plan["events"]["max_per_second"], 128);
            assert_eq!(bundle.plan["music"]["continuous"], true);
            assert!(bundle.preview.duration_seconds() > bundle.theme.duration_seconds());
            signatures.insert((
                expected_theme,
                bundle.bpm,
                bundle.plan["theme"]["mode"].as_str().unwrap().to_string(),
                parts.len(),
                bundle.plan["orchestra"]["notes"].as_u64().unwrap(),
            ));
        }
        assert_eq!(signatures.len(), 4, "all four cartridges get distinct songs: {signatures:?}");
        assert_eq!(default_theme_for_game("avtoslalom"), "song-racer");
        assert_eq!(default_theme_for_game("nu-pogodi"), "song-toon");
        assert_eq!(default_theme_for_game("vesely-povar"), "song-kitchen");
        assert_eq!(default_theme_for_game("tainy-okeana"), "song-ocean");
        assert_eq!(song_style_for_theme("song-racer"), Some(SongStyleId::Racer));
        assert_eq!(song_style_for_theme("tokyo-drift"), None);
        // Deterministic in the descriptor: same input renders identical samples.
        let d = descriptor("avtoslalom", "Автослалом", &["start", "over"]);
        let a = build_game_audio(&d).unwrap();
        let b = build_game_audio(&d).unwrap();
        assert_eq!(a.plan, b.plan);
        assert_eq!(a.theme.samples(), b.theme.samples());
    }

    #[test]
    fn explicit_song_theme_override_and_legacy_chiptune_still_work() {
        // Any cartridge can request a song style explicitly.
        let mut d = descriptor("nu-pogodi", "Ну, погоди!", &["start", "over"]);
        d.theme = Some("song-ocean".into());
        let bundle = build_game_audio(&d).unwrap();
        assert_eq!(bundle.theme_id, "song-ocean");
        assert_eq!(bundle.plan["theme"]["kind"], "song");
        assert_eq!(bundle.plan["theme"]["song"]["style"], "ocean");
        assert_eq!(bundle.bpm, 88);
        // Legacy chiptune themes stay reachable explicitly.
        let mut legacy = descriptor("avtoslalom", "Автослалом", &["start", "over"]);
        legacy.theme = Some("variant-3".into());
        let old = build_game_audio(&legacy).unwrap();
        assert_eq!(old.theme_id, "variant-3");
        assert_eq!(old.plan["theme"]["kind"], "chiptune");
        assert_eq!(old.plan["theme"]["bpm"], 120);
        assert_eq!(old.score.as_ref().unwrap().tracks.len(), 4);
        assert_eq!(old.instruments.len(), 5);
        // Unknown game ids keep the chiptune hash fallback.
        let unknown = descriptor("brand-new-game", "Новая игра", &["start"]);
        let u = build_game_audio(&unknown).unwrap();
        assert!(u.theme_id.starts_with("variant-"));
        assert_eq!(u.plan["theme"]["kind"], "chiptune");
        assert_eq!(THEME_IDS.len(), 25);
        assert_eq!(SONG_THEME_IDS.len(), 4);
    }

    #[test]
    fn tokyo_drift_rework_has_the_recognisable_hook_and_available_variants() {
        let mut d = descriptor("avtoslalom", "Автослалом", &["start", "pass", "crash", "over"]);
        d.theme = Some("tokyo-drift".into());
        let bundle = build_game_audio(&d).unwrap();
        assert_eq!(bundle.theme_id, "tokyo-drift");
        assert_eq!(bundle.bpm, 128);
        assert_eq!(bundle.plan["theme"]["id"], "tokyo-drift");
        assert!(bundle.plan["theme"]["title"].as_str().unwrap().contains("дрифт"));
        // Hook: B4 -> D#5 -> A#4 -> A#4 -> A#4 in the first bar (lead track).
        let lead = &bundle.score.as_ref().unwrap().tracks[0];
        let first_notes: Vec<(u16, u8)> = lead.notes.iter().take(5).map(|n| (n.start_step, n.midi)).collect();
        assert_eq!(
            first_notes,
            vec![(0, 71), (2, 75), (4, 70), (8, 70), (12, 70)],
            "Tokyo Drift hook notes"
        );
        // All five variants are available as explicit overrides and distinct.
        let mut ids = std::collections::BTreeSet::new();
        for theme in ["variant-1", "variant-2", "variant-3", "variant-4", "variant-5"] {
            let mut parsed = descriptor("test-game", "Тест", &["start"]);
            parsed.theme = Some(theme.to_string());
            let b = build_game_audio(&parsed).unwrap();
            assert_eq!(b.theme_id, theme);
            assert!(b.theme.duration_seconds() > 4.0);
            ids.insert((theme, b.bpm));
        }
        assert_eq!(ids.len(), 5);
    }

    #[test]
    fn planner_is_deterministic_and_fallback_cues_exist() {
        let mut d = descriptor("avtoslalom", "Автослалом", &["start", "pass", "crash", "over"]);
        d.theme = Some("variant-1".into());
        let a = build_game_audio(&d).unwrap();
        let b = build_game_audio(&d).unwrap();
        assert_eq!(a.plan, b.plan);
        assert_eq!(a.theme.samples(), b.theme.samples());
        for (ca, cb) in a.cues.iter().zip(b.cues.iter()) {
            assert_eq!(ca.audio.samples(), cb.audio.samples());
        }
        let empty = descriptor("empty", "Пустая", &[]);
        let bundle = build_game_audio(&empty).unwrap();
        assert_eq!(bundle.cues.len(), 2);
        assert_eq!(bundle.cues[0].kind, "start");
        assert_eq!(bundle.cues[1].kind, "over");
        let odd = descriptor("odd", "Странная", &["mystery"]);
        let odd_bundle = build_game_audio(&odd).unwrap();
        assert_eq!(odd_bundle.cues[0].kind, "blip");
        assert!(odd_bundle.cues[0].audio.peak() > 0.02);
        assert_eq!(effect_kind("catch"), "positive");
        assert_eq!(effect_kind("bonus"), "reward");
        assert_eq!(effect_kind("burn"), "negative");
        assert_eq!(effect_kind("game_over"), "over");
    }

    #[test]
    fn master_orchestra_themes_render_orchestral_loops_with_conductor() {
        // Epic: all families, master-arc conductor (slow suspense → build →
        // fast hold → release back to the start).
        let mut d = descriptor("avtoslalom", "Автослалом", &["start", "pass", "crash", "over"]);
        d.theme = Some("master-epic".into());
        let epic = build_game_audio(&d).unwrap();
        assert_eq!(epic.theme_id, "master-epic");
        assert!(epic.score.is_none());
        assert_eq!(epic.plan["theme"]["kind"], "orchestra");
        assert_eq!(epic.plan["theme"]["style"], "epic");
        assert!(epic.plan["theme"]["title"].as_str().unwrap().contains("Мастер-оркестр"));
        assert_eq!(epic.plan["orchestra"]["style"], "epic");
        assert_eq!(epic.plan["orchestra"]["parts"], 18);
        assert_eq!(epic.plan["instruments"].as_array().unwrap().len(), 19);
        assert_eq!(epic.plan["score"]["tracks"].as_array().unwrap().len(), 18);
        assert_eq!(epic.plan["score"]["bars"], THEME_LOOP_BARS);
        let families: Vec<&str> = epic.plan["orchestra"]["families"]
            .as_array()
            .unwrap()
            .iter()
            .map(|f| f["id"].as_str().unwrap())
            .collect();
        for expected in ["strings", "choir", "brass", "woodwinds", "keyboards", "harp", "percussion", "drums"] {
            assert!(families.contains(&expected), "epic orchestra lacks {expected}: {families:?}");
        }
        let cond = &epic.plan["theme"]["conductor"];
        assert_eq!(cond["schema"], CONDUCTOR_SCHEMA);
        let moves = cond["moves"].as_array().unwrap();
        assert_eq!(moves.len(), 4);
        assert_eq!(moves[0]["kind"], "hold");
        assert_eq!(moves[1]["kind"], "tension");
        assert_eq!(moves[3]["kind"], "ritardando");
        let min_bpm = cond["min_bpm"].as_f64().unwrap();
        let max_bpm = cond["max_bpm"].as_f64().unwrap();
        assert!(min_bpm < epic.bpm as f64 * 0.8, "master arc starts slow: {min_bpm}");
        assert!(max_bpm > epic.bpm as f64 * 1.05, "master arc climax is fast: {max_bpm}");
        assert!(epic.theme_loop_seconds > 8.0 * 4.0 * 60.0 / epic.bpm as f64 - 0.5);
        assert!((epic.theme.duration_seconds() - epic.theme_loop_seconds).abs() < 0.001);
        assert!(epic.theme.peak() > 0.05 && epic.theme.peak() <= 1.0);
        assert!(epic.theme.samples().iter().all(|s| s.is_finite() && s.abs() <= 1.0));
        assert!(epic.cues.len() == 4);
        assert!(epic.preview.duration_seconds() > epic.theme.duration_seconds());
        // (The full planner determinism check for chiptune themes lives in
        // `planner_is_deterministic_and_fallback_cues_exist`; the orchestra
        // renderer itself is verified deterministic in dsm-audio unit tests.)

        // Hybrid with "hold": steady tempo, no accelerando.
        let mut h = descriptor("nu-pogodi", "Ну, погоди!", &["start", "catch", "over"]);
        h.theme = Some("master-hybrid".into());
        h.conductor = Some("hold".into());
        let hybrid = build_game_audio(&h).unwrap();
        assert_eq!(hybrid.theme_id, "master-hybrid");
        assert_eq!(hybrid.plan["orchestra"]["style"], "hybrid");
        // Master Orchestra keeps the cartridge's legacy chiptune key/tempo.
        assert_eq!(hybrid.bpm, 128);
        assert_eq!(hybrid.root_midi, 64);
        assert_eq!(hybrid.plan["key"]["root"], "E4");
        assert!(hybrid.plan["orchestra"]["parts"].as_u64().unwrap() >= 12);
        let hcond = &hybrid.plan["theme"]["conductor"];
        assert_eq!(hcond["moves"].as_array().unwrap().len(), 1);
        assert_eq!(hcond["moves"][0]["kind"], "hold");
        assert!((hcond["min_bpm"].as_f64().unwrap() - hybrid.bpm as f64).abs() < 0.01);
        assert!((hcond["max_bpm"].as_f64().unwrap() - hybrid.bpm as f64).abs() < 0.01);
        assert!((hybrid.theme_loop_seconds - 8.0 * 4.0 * 60.0 / hybrid.bpm as f64).abs() < 0.02);

        // Chamber with "maneuver": fast → slow → rubato → fast; "suspense" holds
        // a slow quiet pulse (max tempo at or below base).
        let mut c = descriptor("tainy-okeana", "Тайны океана", &["start", "pearl", "over"]);
        c.theme = Some("master-chamber".into());
        c.conductor = Some("maneuver".into());
        let chamber = build_game_audio(&c).unwrap();
        assert_eq!(chamber.bpm, 125, "tainy-okeana legacy variant-4 tempo");
        assert_eq!(chamber.root_midi, 61, "tainy-okeana legacy variant-4 key");
        assert_eq!(chamber.plan["key"]["root"], "C#4");
        let ccond = &chamber.plan["theme"]["conductor"];
        let kinds: Vec<&str> = ccond["moves"].as_array().unwrap().iter().map(|m| m["kind"].as_str().unwrap()).collect();
        assert!(kinds.contains(&"rubato") && kinds.contains(&"ritardando") && kinds.contains(&"accelerando"), "{kinds:?}");
        assert!(ccond["min_bpm"].as_f64().unwrap() < chamber.bpm as f64 * 0.85);
        assert!(ccond["max_bpm"].as_f64().unwrap() > chamber.bpm as f64 * 1.05);
        assert!(chamber.plan["orchestra"]["families"].as_array().unwrap().len() >= 4);
        assert!(chamber.plan["orchestra"]["parts"].as_u64().unwrap() >= 9);
        // Chamber "suspense" is covered by the conductor unit tests; the
        // planner override path is already exercised by hold/maneuver/build.

        // Every master theme id maps to a style (arcade/build path is covered
        // by the dsm-audio conductor + orchestra unit tests).
        for id in MASTER_THEME_IDS {
            assert!(master_style(id).is_some(), "master style for {id}");
        }
        // Unknown theme / conductor override are rejected.
        let mut bad = descriptor("x", "X", &["start"]);
        bad.theme = Some("master-nope".into());
        assert!(build_game_audio(&bad).is_err());
        let mut badc = descriptor("x", "X", &["start"]);
        badc.theme = Some("master-epic".into());
        badc.conductor = Some("warp".into());
        assert!(build_game_audio(&badc).is_err());
        // Every theme id is reachable (4 songs + 6 chiptune + 4 orchestra + 11 learned).
        assert_eq!(THEME_IDS.len(), 25);
        assert_eq!(master_style("master-epic"), Some(OrchestraStyle::Epic));
        assert_eq!(master_style("nope"), None);
    }

    #[test]
    fn learned_style_cards_compose_8_16_32_bit_themes() {
        // Default 32-bit master orchestra from the Endfield card (F minor,
        // 156 BPM, builds up → master-arc conductor, 18 sections).
        let mut d = descriptor("avtoslalom", "Автослалом", &["start", "pass", "over"]);
        d.theme = Some("learned-endfield".into());
        let e32 = build_game_audio(&d).unwrap();
        assert_eq!(e32.theme_id, "learned-endfield");
        assert_eq!(e32.plan["theme"]["kind"], "learned");
        assert_eq!(e32.plan["theme"]["bit"]["bits"], 32);
        assert_eq!(e32.plan["theme"]["bit"]["renderer"], "orchestra");
        assert_eq!(e32.plan["theme"]["bit"]["format"], "f32");
        assert_eq!(e32.plan["theme"]["bit"]["default"], true);
        assert_eq!(e32.plan["theme"]["card"]["id"], "endfield");
        assert_eq!(e32.plan["theme"]["card"]["key_name"], "F минор");
        assert_eq!(e32.plan["theme"]["card"]["bpm"], 156);
        assert_eq!(e32.plan["theme"]["card"]["mode"], "minor");
        assert!(e32.plan["theme"]["card"]["build_index"].as_f64().unwrap() > 0.1);
        assert_eq!(e32.bpm, 156);
        assert!(e32.score.is_none());
        assert!(e32.plan["orchestra"]["parts"].as_u64().unwrap() >= 14);
        let fam: Vec<&str> = e32.plan["orchestra"]["families"]
            .as_array()
            .unwrap()
            .iter()
            .map(|f| f["id"].as_str().unwrap())
            .collect();
        assert!(fam.contains(&"strings") && fam.contains(&"choir") && fam.contains(&"drums"), "{fam:?}");
        let cond = &e32.plan["theme"]["conductor"];
        assert_eq!(cond["moves"].as_array().unwrap().len(), 4);
        assert_eq!(cond["moves"][0]["kind"], "hold");
        assert_eq!(cond["moves"][1]["kind"], "tension");
        assert!(cond["min_bpm"].as_f64().unwrap() < 156.0 * 0.8);
        assert!(cond["max_bpm"].as_f64().unwrap() > 156.0);
        assert!((e32.theme.duration_seconds() - e32.theme_loop_seconds).abs() < 0.001);
        assert!(e32.theme.peak() > 0.05 && e32.theme.peak() <= 1.0);
        assert_eq!(e32.cues.len(), 3);

        // Default 16-bit console ensemble from the Shirabe card (F major,
        // half-time 60 → composition 120 BPM, 7 sections, i16 export).
        let mut s = descriptor("tainy-okeana", "Тайны океана", &["start", "pearl", "over"]);
        s.theme = Some("learned-shirabe".into());
        let s16 = build_game_audio(&s).unwrap();
        assert_eq!(s16.plan["theme"]["bit"]["bits"], 16);
        assert_eq!(s16.plan["theme"]["bit"]["renderer"], "orchestra");
        assert_eq!(s16.plan["theme"]["bit"]["format"], "i16");
        assert_eq!(s16.plan["theme"]["card"]["key_name"], "F мажор");
        assert_eq!(s16.plan["theme"]["card"]["bpm"], 60);
        assert_eq!(s16.bpm, 120);
        assert_eq!(s16.plan["orchestra"]["parts"], 7);
        let parts16: Vec<&str> = s16.plan["score"]["tracks"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["instrument"]["id"].as_str().unwrap())
            .collect();
        assert!(parts16.contains(&"organ") && parts16.contains(&"piano") && parts16.contains(&"synth_bass") && parts16.contains(&"drums"), "{parts16:?}");
        assert!(s16.theme.peak() > 0.05);

        // Default 8-bit NES/APU from the Winter card (F major, 81 BPM, builds
        // up strongly → 4 chip channels, u8 export, still conducted).
        let mut w = descriptor("vesely-povar", "Весёлый повар", &["start", "catch", "over"]);
        w.theme = Some("learned-winter".into());
        let w8 = build_game_audio(&w).unwrap();
        assert_eq!(w8.plan["theme"]["bit"]["bits"], 8);
        assert_eq!(w8.plan["theme"]["bit"]["renderer"], "nes_apu");
        assert_eq!(w8.plan["theme"]["bit"]["format"], "u8");
        assert_eq!(w8.plan["theme"]["card"]["id"], "winter");
        assert_eq!(w8.bpm, 161);
        assert_eq!(w8.plan["orchestra"]["parts"], 4);
        assert_eq!(w8.plan["orchestra"]["families"].as_array().unwrap().len(), 1);
        assert_eq!(w8.plan["orchestra"]["families"][0]["id"], "nes_apu");
        assert_eq!(w8.plan["instruments"].as_array().unwrap().len(), 5);
        assert_eq!(w8.plan["instruments"][1]["id"], "pulse1");
        let tracks8: Vec<&str> = w8.plan["score"]["tracks"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["instrument"]["id"].as_str().unwrap())
            .collect();
        assert_eq!(tracks8, vec!["pulse1", "pulse2", "triangle", "noise"]);
        assert_eq!(w8.plan["theme"]["conductor"]["moves"].as_array().unwrap().len(), 4);
        assert!(w8.theme_loop_seconds > 8.0 && w8.theme_loop_seconds < 20.0, "winter loop {}", w8.theme_loop_seconds);
        assert!((w8.theme.duration_seconds() - w8.theme_loop_seconds).abs() < 0.001);
        assert!(w8.theme.peak() > 0.02 && w8.theme.samples().iter().all(|s| s.is_finite() && s.abs() <= 1.0));

        // Explicit bit override: the same learned card rendered as 8-bit.
        let mut o = d.clone();
        o.bit = Some(8);
        let e8 = build_game_audio(&o).unwrap();
        assert_eq!(e8.plan["theme"]["bit"]["bits"], 8);
        assert_eq!(e8.plan["theme"]["bit"]["renderer"], "nes_apu");
        assert_eq!(e8.plan["theme"]["bit"]["override"], true);
        assert_eq!(e8.plan["theme"]["bit"]["default"], false);
        assert_eq!(e8.plan["orchestra"]["parts"], 4);
        assert!(e8.theme.peak() > 0.02);
        // Unknown bit value is rejected before composing.
        let mut bad = d.clone();
        bad.bit = Some(24);
        assert!(build_game_audio(&bad).is_err());

        // Two more references added by the owner: Renegade (16-bit default,
        // C major, 77→154 BPM, high energy/build) and Rad Cat (8-bit default,
        // D minor, 61→122 BPM, dense onsets).
        let mut r = descriptor("avtoslalom", "Автослалом", &["start", "over"]);
        r.theme = Some("learned-renegade".into());
        let rg = build_game_audio(&r).unwrap();
        assert_eq!(rg.plan["theme"]["bit"]["bits"], 16);
        assert_eq!(rg.plan["theme"]["bit"]["renderer"], "orchestra");
        assert_eq!(rg.plan["theme"]["card"]["id"], "renegade");
        assert_eq!(rg.plan["theme"]["card"]["key_name"], "C мажор");
        assert_eq!(rg.plan["theme"]["card"]["bpm"], 77);
        assert_eq!(rg.bpm, 154);
        assert!(rg.plan["theme"]["card"]["energy"].as_f64().unwrap() > 0.7);
        assert!(rg.plan["theme"]["card"]["build_index"].as_f64().unwrap() > 0.3);
        assert_eq!(rg.plan["orchestra"]["parts"], 7);
        assert_eq!(rg.plan["theme"]["conductor"]["moves"].as_array().unwrap().len(), 4);
        assert!(rg.theme.peak() > 0.05);
        let mut rc = descriptor("nu-pogodi", "Ну, погоди!", &["start", "over"]);
        rc.theme = Some("learned-radcat".into());
        let rd = build_game_audio(&rc).unwrap();
        assert_eq!(rd.plan["theme"]["bit"]["bits"], 8);
        assert_eq!(rd.plan["theme"]["bit"]["renderer"], "nes_apu");
        assert_eq!(rd.plan["theme"]["bit"]["format"], "u8");
        assert_eq!(rd.plan["theme"]["card"]["id"], "radcat");
        assert_eq!(rd.plan["theme"]["card"]["key_name"], "D минор");
        assert_eq!(rd.plan["theme"]["card"]["bpm"], 61);
        assert_eq!(rd.bpm, 122);
        assert_eq!(rd.plan["orchestra"]["parts"], 4);
        assert!(rd.theme.peak() > 0.02);

        // Five more references added by the owner (Interstellar, The Line,
        // POP/STARS, Know My Name, Firestarter): cards and defaults are
        // wired into the planner; Firestarter is rendered as default 8-bit.
        let inter = learned_cards::learned_card("learned-interstellar").expect("interstellar card");
        assert_eq!(inter.bpm, 99);
        assert_eq!(inter.key_name, "C мажор");
        assert_eq!(learned_bpm(&inter), 99);
        assert_eq!(inter.conductor_preset(), ConductorPreset::Maneuver);
        assert_eq!(inter.orchestra_style(), OrchestraStyle::Hybrid);
        assert!(inter.energy < 0.3 && inter.dynamic_range > 0.8);
        let line = learned_cards::learned_card("learned-theline").expect("theline card");
        assert_eq!(line.bpm, 71);
        assert_eq!(learned_bpm(&line), 142);
        assert_eq!(line.conductor_preset(), ConductorPreset::Maneuver);
        let pop = learned_cards::learned_card("learned-popstars").expect("popstars card");
        assert_eq!(pop.bpm, 170);
        assert_eq!(learned_bpm(&pop), 170);
        assert_eq!(pop.orchestra_style(), OrchestraStyle::Epic);
        assert!(pop.energy > 0.7);
        let know = learned_cards::learned_card("learned-knowmyname").expect("knowmyname card");
        assert_eq!(know.bpm, 138);
        assert_eq!(learned_bpm(&know), 138);
        assert!(know.brightness > 0.79 && know.onset_density > 5.0);
        let fire = learned_cards::learned_card("learned-firestarter").expect("firestarter card");
        assert_eq!(fire.bpm, 131);
        assert_eq!(fire.key_name, "F мажор");
        assert_eq!(learned_bpm(&fire), 131);
        assert_eq!(fire.conductor_preset(), ConductorPreset::Maneuver);
        assert_eq!(learned_cards::LEARNED_THEME_IDS.len(), 11);
        let mut f = descriptor("avtoslalom", "Автослалом", &["start", "over"]);
        f.theme = Some("learned-firestarter".into());
        let fb = build_game_audio(&f).unwrap();
        assert_eq!(fb.plan["theme"]["bit"]["bits"], 8);
        assert_eq!(fb.plan["theme"]["bit"]["renderer"], "nes_apu");
        assert_eq!(fb.plan["theme"]["card"]["id"], "firestarter");
        assert_eq!(fb.bpm, 131);
        assert_eq!(fb.plan["orchestra"]["parts"], 4);
        assert_eq!(fb.plan["theme"]["conductor"]["moves"].as_array().unwrap().len(), 4);
        assert_eq!(fb.plan["theme"]["conductor"]["moves"][0]["kind"], "hold");
        assert_eq!(fb.plan["theme"]["conductor"]["moves"][1]["kind"], "ritardando");
        assert!(fb.theme.peak() > 0.02);
    }
}
