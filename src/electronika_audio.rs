//! «Электроника» game-audio planner (0.2.11).
//!
//! The game screen sends the active cartridge descriptor (`id`, `title`,
//! `tick_ms`, `controls`, `sounds[]`) to the host audio engine. From that data
//! alone — offline, deterministically, without any third-party recordings or
//! melodies — the planner builds:
//!
//! - a set of **instruments** suited to the game (handheld piezo beeper for
//!   cues + factory synth timbres for a multi-track theme: square lead, synth
//!   bass, warm pad and noise drums);
//! - a **theme score** (`ComposerPlan`, 2 bars) derived from the original
//!   seeded beeper composer ([`dsm_audio::pattern`]) plus a 4-track
//!   arrangement (lead / bass / pad / drums);
//! - **effects** — one rendered beeper cue per declared game sound
//!   (`start`, `over`, `pass`, `crash`, `catch`, `bonus`, `miss`, `burn`,
//!   `pearl`, `chest`, `hit`, …) with wording/contour chosen by event kind;
//! - a **preview** buffer (theme + silence + every cue in order) used for
//!   local listening and WAV/FLAC export.
//!
//! The planner never touches the network, the filesystem, WASAPI or the UI: it
//! is a pure function of the validated descriptor. Playback/lifecycle lives in
//! `AudioService` (`src/audio_service.rs`), HTTP routes in `src/web.rs`.

use dsm_audio::{
    compose_pattern, factory_preset_info, render_beeps, render_composer_plan, AudioBuffer,
    BeeperPattern, BeeperSpeaker, BeeperStep, ComposerNote, ComposerPlan, ComposerTrack,
    EdgeMode, ElectronikaOptions, Limiter, PatternRequest, PatternScale, COMPOSER_STEPS_PER_BAR,
};
use serde_json::{json, Value};

/// Schema id of the plan returned to the UI and stored in `/api/electronika/audio/*`.
pub const ELECTRONIKA_AUDIO_SCHEMA: &str = "dsm.electronika.audio.v1";

/// Output sample rate for the prepared theme/cues/preview.
pub const PLANNER_RATE: u32 = 48_000;
/// Maximum number of sounds accepted from the cartridge descriptor.
pub const MAX_GAME_SOUNDS: usize = 16;
const PREVIEW_GAP_MS: f64 = 140.0;

const LEAD_PROGRAM: u8 = 80; // Square Lead (factory preset family 10, Base)
const BASS_PROGRAM: u8 = 38; // Synth Bass (family 4, Edge)
const PAD_PROGRAM: u8 = 89; // Warm Pad (family 11, Base)

/// Validated game descriptor sent by the Electronika screen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GameDescriptor {
    pub id: String,
    pub title: String,
    pub tag: String,
    pub tick_ms: u32,
    pub controls: Vec<String>,
    pub sounds: Vec<String>,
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
                return Err(format!("Слишком много звуковых событий (максимум {MAX_GAME_SOUNDS})"));
            }
            for item in arr {
                let raw = item.as_str().unwrap_or("");
                let name = clean_token(Some(raw), 24)
                    .ok_or_else(|| "Некорректное имя звукового события".to_string())?;
                if !name
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-')
                {
                    return Err(format!("Имя звукового события {name:?}: допустимы a-z, 0-9, _ и -"));
                }
                if !sounds.contains(&name) {
                    sounds.push(name);
                }
            }
        }
        Ok(Self {
            id,
            title,
            tag,
            tick_ms: tick_ms as u32,
            controls,
            sounds,
        })
    }

    pub fn to_json(&self) -> Value {
        json!({
            "id": self.id,
            "title": self.title,
            "tag": self.tag,
            "tick_ms": self.tick_ms,
            "controls": self.controls,
            "sounds": self.sounds,
        })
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
    pub instruments: Vec<Instrument>,
    pub score: ComposerPlan,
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
        "alarm" => &[(80.0, 12.0), (80.0, 12.0), (80.0, 12.0), (120.0, 0.0)],
        _ => &[(55.0, 16.0), (80.0, 0.0)],
    };
    notes
        .iter()
        .zip(shape.iter())
        .map(|(&midi, &(dur, gap))| BeeperStep::tone(midi_to_hz(midi), dur, gap))
        .collect()
}

fn append_with_gap(dst: &mut Vec<f32>, src: &AudioBuffer, gap_ms: f64) {
    if src.sample_rate() == PLANNER_RATE && src.channels() == 2 {
        dst.extend_from_slice(src.samples());
    } else {
        // Should not happen for our own buffers; fall back to a safe stereo copy.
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

/// Builds the complete audio package for a validated descriptor.
pub fn build_game_audio(descriptor: &GameDescriptor) -> Result<GameAudioBundle, String> {
    let seed = fnv1a64(
        format!(
            "{}|{}|{}|{}",
            descriptor.id, descriptor.title, descriptor.tick_ms, descriptor.sounds.join(",")
        )
        .as_bytes(),
    );
    let speaker = BeeperSpeaker::Piezo;
    let root_midi = 57u8 + (seed % 8) as u8; // A3..E4
    let scale = match (seed >> 9) % 4 {
        0 => PatternScale::MajorPentatonic,
        1 => PatternScale::MinorPentatonic,
        2 => PatternScale::NaturalMinor,
        _ => PatternScale::Major,
    };
    let mut bpm = 108u16 + ((seed >> 17) % 9) as u16 * 4; // 108..140
    if descriptor.tick_ms <= 35 {
        bpm = (bpm + 8).min(168);
    }
    bpm = bpm.clamp(90, 168);

    // Original monophonic beeper motif and the 4-track arrangement.
    let request = PatternRequest {
        seed: seed ^ 0x9E37_79B9_7F4A_7C15,
        bpm,
        bars: 2,
        root_midi,
        scale,
        repeats: 1,
    };
    let beep_pattern = compose_pattern(&request).map_err(|e| format!("Партитура: {e}"))?;
    let mut score = ComposerPlan::from_pattern_request(&request)
        .map_err(|e| format!("Партитура: {e}"))?;
    if score.tracks.len() < 3 {
        return Err("Партитура: ожидались 3 трека от композитора".into());
    }
    score.tracks[0].program = LEAD_PROGRAM;
    score.tracks[1].program = BASS_PROGRAM;
    score.tracks[2].program = PAD_PROGRAM;
    // Arcade rhythm track: kick on beats 1/3, snare on 2/4, hats on eighths.
    let mut drums = Vec::new();
    for bar in 0..score.bars as u16 {
        let base = bar * COMPOSER_STEPS_PER_BAR;
        for &(off, key, vel) in &[
            (0u16, 36u8, 104u8),
            (4, 38, 92),
            (8, 36, 100),
            (12, 38, 96),
        ] {
            drums.push(ComposerNote {
                start_step: base + off,
                length_steps: 1,
                midi: key,
                velocity: vel,
            });
        }
        for off in (0u16..16).step_by(2) {
            let vel = if off % 4 == 0 { 84 } else { 68 };
            drums.push(ComposerNote {
                start_step: base + off,
                length_steps: 1,
                midi: 42,
                velocity: vel,
            });
        }
    }
    score.tracks.push(ComposerTrack {
        program: 0,
        drum: true,
        notes: drums,
    });
    score.validate().map_err(|e| format!("Партитура: {e}"))?;
    let theme = render_composer_plan(&score, PLANNER_RATE)
        .map_err(|e| format!("Рендер партитуры: {e}"))?;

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

    // Preview: theme + every cue separated by a short silence.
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
            role: "effects",
            source: "electronika_beeper",
            program: None,
        },
        Instrument {
            id: "lead",
            name: lead.name.to_string(),
            role: "melody",
            source: "synth",
            program: Some(LEAD_PROGRAM),
        },
        Instrument {
            id: "bass",
            name: bass.name.to_string(),
            role: "bass",
            source: "synth",
            program: Some(BASS_PROGRAM),
        },
        Instrument {
            id: "pad",
            name: pad.name.to_string(),
            role: "harmony",
            source: "synth",
            program: Some(PAD_PROGRAM),
        },
        Instrument {
            id: "drums",
            name: "Аркадные ударные".to_string(),
            role: "rhythm",
            source: "drum_kit",
            program: None,
        },
    ];

    let score_json = json!({
        "name": format!("Тема «{}»", descriptor.title),
        "bpm": score.bpm,
        "bars": score.bars,
        "steps_per_bar": COMPOSER_STEPS_PER_BAR,
        "tracks": score.tracks.iter().enumerate().map(|(i, track)| {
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
        }).collect::<Vec<_>>(),
        "beep_steps": beep_pattern.steps.len(),
        "duration_ms": theme.duration_seconds() * 1000.0,
    });

    let plan = json!({
        "schema": ELECTRONIKA_AUDIO_SCHEMA,
        "game": descriptor.to_json(),
        "speaker": {
            "id": speaker.label(),
            "name": "Пьезо-пищалка ИМ",
            "hardware": speaker.hardware_note(),
        },
        "key": {
            "root": note_name(root_midi as i32),
            "root_midi": root_midi,
            "scale": scale.label(),
            "bpm": bpm,
        },
        "instruments": instruments.iter().map(|inst| json!({
            "id": inst.id,
            "name": inst.name,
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
        "beep_theme_ms": beep_theme.duration_seconds() * 1000.0,
        "theme_ms": theme.duration_seconds() * 1000.0,
        "preview_ms": preview.duration_seconds() * 1000.0,
        "preview_bytes_f32": preview.samples().len() * 4,
    });

    Ok(GameAudioBundle {
        descriptor: descriptor.clone(),
        speaker,
        root_midi,
        scale,
        bpm,
        instruments,
        score,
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
        let many: Vec<String> = (0..=MAX_GAME_SOUNDS).map(|i| format!("s{i}")).collect();
        assert!(GameDescriptor::parse(&json!({"id": "ok", "title": "X", "sounds": many})).is_err());
        let parsed = GameDescriptor::parse(&json!({
            "id": "nu-pogodi", "title": "Ну, погоди!", "tick_ms": 50,
            "controls": ["left", "right"], "sounds": ["start", "catch", "start"]
        }))
        .unwrap();
        assert_eq!(parsed.sounds, vec!["start", "catch"]);
    }

    #[test]
    fn planner_creates_instruments_score_and_effects_for_every_cartridge() {
        let cases: [(&str, &str, &[&str]); 4] = [
            ("avtoslalom", "Автослалом", &["start", "pass", "crash", "over"]),
            ("nu-pogodi", "Ну, погоди!", &["start", "catch", "bonus", "miss", "over"]),
            ("vesely-povar", "Весёлый повар", &["start", "catch", "burn", "over"]),
            ("tainy-okeana", "Тайны океана", &["start", "pearl", "chest", "hit", "over"]),
        ];
        let mut roots_or_themes = std::collections::BTreeSet::new();
        for (id, title, sounds) in cases {
            let d = descriptor(id, title, sounds);
            let bundle = build_game_audio(&d).unwrap();
            assert_eq!(bundle.plan["schema"], ELECTRONIKA_AUDIO_SCHEMA);
            assert_eq!(bundle.plan["game"]["id"], id);
            assert_eq!(bundle.plan["speaker"]["id"], "piezo");
            assert!(bundle.plan["speaker"]["hardware"].as_str().unwrap().contains("32768"));
            assert_eq!(bundle.instruments.len(), 5);
            assert_eq!(bundle.plan["instruments"].as_array().unwrap().len(), 5);
            // Score: 4 tracks (lead/bass/pad/drums), 2 bars, BPM in range.
            assert_eq!(bundle.score.tracks.len(), 4);
            assert_eq!(bundle.score.bars, 2);
            assert!(bundle.score.tracks[3].drum);
            assert!(!bundle.score.tracks[0].notes.is_empty());
            assert!(!bundle.score.tracks[3].notes.is_empty());
            assert!((90..=168).contains(&bundle.bpm));
            assert!(bundle.theme.duration_seconds() > 1.0);
            assert!(bundle.theme.peak() > 0.05 && bundle.theme.peak() <= 1.0);
            assert!(bundle.beep_theme.duration_seconds() > 0.5);
            // One cue per declared sound, non-silent, with expected kinds.
            assert_eq!(bundle.cues.len(), sounds.len());
            let plan_effects = bundle.plan["effects"].as_array().unwrap();
            assert_eq!(plan_effects.len(), sounds.len());
            for (cue, expected) in bundle.cues.iter().zip(sounds.iter()) {
                assert_eq!(&cue.name, expected);
                assert_eq!(cue.kind, effect_kind(expected));
                assert!(!cue.notes.is_empty());
                assert!(cue.duration_ms > 30.0 && cue.duration_ms < 2000.0, "{} {}", cue.name, cue.duration_ms);
                assert!(cue.audio.peak() > 0.02, "cue {} is silent", cue.name);
                assert!(!cue.pattern_name.is_empty());
            }
            assert_eq!(bundle.plan["effects"][0]["kind"], "start");
            assert_eq!(bundle.cues.last().unwrap().kind, "over");
            // Preview contains theme and every cue.
            assert!(bundle.preview.duration_seconds() > bundle.theme.duration_seconds());
            assert!(bundle.preview.samples().iter().all(|s| s.is_finite() && s.abs() <= 1.0));
            roots_or_themes.insert(bundle.plan["key"]["root"].as_str().unwrap().to_string() + &bundle.bpm.to_string());
        }
        // Different games produce different musical parameters.
        assert!(roots_or_themes.len() >= 2, "all games shared the same key/bpm: {roots_or_themes:?}");
    }

    #[test]
    fn planner_is_deterministic_and_fallback_cues_exist() {
        let d = descriptor("avtoslalom", "Автослалом", &["start", "pass", "crash", "over"]);
        let a = build_game_audio(&d).unwrap();
        let b = build_game_audio(&d).unwrap();
        assert_eq!(a.plan, b.plan);
        assert_eq!(a.theme.samples(), b.theme.samples());
        assert_eq!(a.cues.len(), b.cues.len());
        for (ca, cb) in a.cues.iter().zip(b.cues.iter()) {
            assert_eq!(ca.audio.samples(), cb.audio.samples());
        }
        // Fallback cues when a cartridge declares no sounds.
        let empty = descriptor("empty", "Пустая", &[]);
        let bundle = build_game_audio(&empty).unwrap();
        assert_eq!(bundle.cues.len(), 2);
        assert_eq!(bundle.cues[0].kind, "start");
        assert_eq!(bundle.cues[1].kind, "over");
        // Unknown future sound names still get a usable blip cue.
        let odd = descriptor("odd", "Странная", &["mystery"]);
        let odd_bundle = build_game_audio(&odd).unwrap();
        assert_eq!(odd_bundle.cues[0].kind, "blip");
        assert!(odd_bundle.cues[0].audio.peak() > 0.02);
        // Effect kinds are classified predictably.
        assert_eq!(effect_kind("catch"), "positive");
        assert_eq!(effect_kind("bonus"), "reward");
        assert_eq!(effect_kind("burn"), "negative");
        assert_eq!(effect_kind("game_over"), "over");
    }
}
