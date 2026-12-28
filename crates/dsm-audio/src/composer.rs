//! Symbolic multi-track composer plans and deterministic synth rendering.
//!
//! A [`ComposerPlan`] is a bounded, serializable note plan (16th-note grid,
//! 1–4 bars, 1–4 tracks, original factory synth instruments or channel-10
//! drums). It is the validation/rendering boundary for optional external LLM
//! composers: an adapter may propose JSON/MIDI/ABC notes, but only a parsed
//! and validated [`ComposerPlan`] can be rendered. Core code never contacts a
//! model, launches a process or opens a network connection.
//!
//! JSON schema (`dsm.composer.v1`):
//!
//! ```json
//! {
//!   "schema": "dsm.composer.v1",
//!   "bpm": 120,
//!   "bars": 2,
//!   "tracks": [
//!     {"program": 8, "drum": false,
//!      "notes": [{"start_step": 0, "length_steps": 4, "midi": 72, "velocity": 96}]}
//!   ]
//! }
//! ```
//!
//! `start_step` and `length_steps` are 16th-note steps (16 per bar). Melodic
//! tracks use whole-bar timeout bounds and any factory program `0..=127`;
//! drum tracks use MIDI channel 10 and GM-style drum keys `35..=81`.
//! [`ComposerPlan::from_pattern_request`] provides a deterministic local
//! fallback derived from the original seeded beeper composer.

use std::collections::BTreeMap;

use crate::buffer::AudioBuffer;
use crate::error::{AudioError, Result};
use crate::limiter::Limiter;
use crate::midi::{ChannelMessage, Smf, SmfEvent, SmfTrack};
use crate::pattern::{compose_pattern, PatternRequest};
use crate::render::{render_smf, RenderOptions};
use crate::synth::InstrumentBank;

/// Schema identifier emitted by [`ComposerPlan::to_json`].
pub const COMPOSER_PLAN_SCHEMA: &str = "dsm.composer.v1";
/// Ticks per quarter note used when rendering a plan.
pub const COMPOSER_PPQN: u16 = 480;
/// Grid resolution: four 16th-note steps per beat.
pub const COMPOSER_STEPS_PER_BEAT: u8 = 4;
/// Four beats per bar in this plan format.
pub const COMPOSER_BEATS_PER_BAR: u8 = 4;
/// Steps (16th notes) per bar.
pub const COMPOSER_STEPS_PER_BAR: u16 = 16;
/// Maximum bars in one plan.
pub const MAX_COMPOSER_BARS: u8 = 4;
/// Maximum tracks in one plan.
pub const MAX_COMPOSER_TRACKS: usize = 4;
/// Maximum notes in one track.
pub const MAX_COMPOSER_NOTES_PER_TRACK: usize = 128;
/// Maximum notes across all tracks.
pub const MAX_COMPOSER_NOTES: usize = 256;
/// Minimum accepted tempo.
pub const MIN_COMPOSER_BPM: u16 = 60;
/// Maximum accepted tempo.
pub const MAX_COMPOSER_BPM: u16 = 240;
/// Maximum JSON document size accepted by [`ComposerPlan::from_json`].
pub const MAX_COMPOSER_JSON_BYTES: usize = 32 * 1024;
/// Maximum LLM response text size accepted by [`ComposerPlan::from_llm_text`].
pub const MAX_COMPOSER_LLM_TEXT_BYTES: usize = 64 * 1024;

const MAX_JSON_DEPTH: usize = 16;
const MAX_JSON_ITEMS: usize = 2048;

/// One note on the 16th-note grid.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ComposerNote {
    /// Grid step where the note starts (`0..total_steps`).
    pub start_step: u16,
    /// Length in grid steps (`>= 1`, within the bar grid).
    pub length_steps: u16,
    /// MIDI key (`0..=127`; drums use `35..=81`).
    pub midi: u8,
    /// Note-on velocity (`1..=127`).
    pub velocity: u8,
}

/// One instrument track in a plan.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ComposerTrack {
    /// Factory synth program `0..=127` (ignored for drum tracks).
    pub program: u8,
    /// `true` routes the track to MIDI channel 10 drums.
    pub drum: bool,
    /// Notes on the plan timeline.
    pub notes: Vec<ComposerNote>,
}

/// Bounded symbolic plan accepted by the deterministic renderer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ComposerPlan {
    /// Tempo in quarter-note BPM (`60..=240`).
    pub bpm: u16,
    /// Length in 4/4 bars (`1..=4`).
    pub bars: u8,
    /// Up to four tracks.
    pub tracks: Vec<ComposerTrack>,
}

impl ComposerPlan {
    /// Validates tempo, bars, track/note counts, ranges and same-pitch overlap.
    pub fn validate(&self) -> Result<()> {
        if !(MIN_COMPOSER_BPM..=MAX_COMPOSER_BPM).contains(&self.bpm) {
            return Err(AudioError::InvalidArgument(format!(
                "composer bpm {} must be in {MIN_COMPOSER_BPM}..={MAX_COMPOSER_BPM}",
                self.bpm
            )));
        }
        if !(1..=MAX_COMPOSER_BARS).contains(&self.bars) {
            return Err(AudioError::InvalidArgument(format!(
                "composer bars {} must be in 1..={MAX_COMPOSER_BARS}",
                self.bars
            )));
        }
        if self.tracks.is_empty() || self.tracks.len() > MAX_COMPOSER_TRACKS {
            return Err(AudioError::InvalidArgument(format!(
                "composer plan needs 1..={MAX_COMPOSER_TRACKS} tracks, got {}",
                self.tracks.len()
            )));
        }
        let total_steps = self.bars as u16 * COMPOSER_STEPS_PER_BAR;
        let mut total_notes = 0_usize;
        for (track_index, track) in self.tracks.iter().enumerate() {
            if track.notes.is_empty() || track.notes.len() > MAX_COMPOSER_NOTES_PER_TRACK {
                return Err(AudioError::InvalidArgument(format!(
                    "composer track {track_index} needs 1..={MAX_COMPOSER_NOTES_PER_TRACK} notes, got {}",
                    track.notes.len()
                )));
            }
            if track.program > 127 {
                return Err(AudioError::InvalidArgument(format!(
                    "composer track {track_index} program {} is outside 0..=127",
                    track.program
                )));
            }
            total_notes += track.notes.len();
            if total_notes > MAX_COMPOSER_NOTES {
                return Err(AudioError::TooLarge(format!(
                    "composer plan has more than {MAX_COMPOSER_NOTES} notes"
                )));
            }
            for (note_index, note) in track.notes.iter().enumerate() {
                if note.start_step >= total_steps {
                    return Err(AudioError::InvalidArgument(format!(
                        "composer track {track_index} note {note_index}: start_step {} outside 0..{total_steps}",
                        note.start_step
                    )));
                }
                if note.length_steps == 0
                    || note.start_step.saturating_add(note.length_steps) > total_steps
                {
                    return Err(AudioError::InvalidArgument(format!(
                        "composer track {track_index} note {note_index}: length_steps {} does not fit the plan",
                        note.length_steps
                    )));
                }
                if track.drum {
                    if !(35..=81).contains(&note.midi) {
                        return Err(AudioError::InvalidArgument(format!(
                            "composer drum track {track_index} note {note_index}: midi {} outside 35..=81",
                            note.midi
                        )));
                    }
                } else if note.midi > 127 {
                    return Err(AudioError::InvalidArgument(format!(
                        "composer track {track_index} note {note_index}: midi {} outside 0..=127",
                        note.midi
                    )));
                }
                if note.velocity == 0 {
                    return Err(AudioError::InvalidArgument(format!(
                        "composer track {track_index} note {note_index}: velocity must be 1..=127"
                    )));
                }
                let note_end = note.start_step + note.length_steps;
                for (previous_index, previous) in track.notes[..note_index].iter().enumerate() {
                    if previous.midi == note.midi
                        && previous.start_step < note_end
                        && note.start_step < previous.start_step + previous.length_steps
                    {
                        return Err(AudioError::InvalidArgument(format!(
                            "composer track {track_index}: notes {previous_index} and {note_index} overlap on midi {}",
                            note.midi
                        )));
                    }
                }
            }
        }
        Ok(())
    }

    /// Parses a strict `dsm.composer.v1` JSON object.
    pub fn from_json(text: &str) -> Result<Self> {
        if text.len() > MAX_COMPOSER_JSON_BYTES {
            return Err(AudioError::TooLarge(format!(
                "composer JSON is {} bytes, limit is {MAX_COMPOSER_JSON_BYTES}",
                text.len()
            )));
        }
        let value = JsonParser::new(text).parse()?;
        let root = json_object(&value, "plan")?;
        if let Some(schema) = root.get("schema") {
            let schema = json_string(schema, "plan.schema")?;
            if schema != COMPOSER_PLAN_SCHEMA {
                return Err(AudioError::Format(format!(
                    "unsupported composer schema {schema:?} (expected {COMPOSER_PLAN_SCHEMA:?})"
                )));
            }
        }
        let bpm = to_u16(
            json_int_required(root, "bpm", "plan")?,
            "plan.bpm",
        )?;
        let bars = to_u8(
            json_int_required(root, "bars", "plan")?,
            "plan.bars",
        )?;
        let tracks_value = root
            .get("tracks")
            .ok_or_else(|| AudioError::Format("plan is missing 'tracks'".into()))?;
        let tracks_array = json_array(tracks_value, "plan.tracks")?;
        let mut tracks = Vec::with_capacity(tracks_array.len());
        for (track_index, track_value) in tracks_array.iter().enumerate() {
            let path = format!("plan.tracks[{track_index}]");
            let track_object = json_object(track_value, &path)?;
            let program = to_u8(
                json_int_required(track_object, "program", &path)?,
                &format!("{path}.program"),
            )?;
            let drum = json_bool_required(track_object, "drum", &path)?;
            let notes_value = track_object
                .get("notes")
                .ok_or_else(|| AudioError::Format(format!("{path} is missing 'notes'")))?;
            let notes_array = json_array(notes_value, &format!("{path}.notes"))?;
            let mut notes = Vec::with_capacity(notes_array.len());
            for (note_index, note_value) in notes_array.iter().enumerate() {
                let note_path = format!("{path}.notes[{note_index}]");
                let note_object = json_object(note_value, &note_path)?;
                notes.push(ComposerNote {
                    start_step: to_u16(
                        json_int_required(note_object, "start_step", &note_path)?,
                        &format!("{note_path}.start_step"),
                    )?,
                    length_steps: to_u16(
                        json_int_required(note_object, "length_steps", &note_path)?,
                        &format!("{note_path}.length_steps"),
                    )?,
                    midi: to_u8(
                        json_int_required(note_object, "midi", &note_path)?,
                        &format!("{note_path}.midi"),
                    )?,
                    velocity: to_u8(
                        json_int_required(note_object, "velocity", &note_path)?,
                        &format!("{note_path}.velocity"),
                    )?,
                });
            }
            tracks.push(ComposerTrack {
                program,
                drum,
                notes,
            });
        }
        let plan = Self { bpm, bars, tracks };
        plan.validate()?;
        Ok(plan)
    }

    /// Extracts the first complete JSON object from model prose/fences and
    /// parses it with [`ComposerPlan::from_json`]. Trailing text is ignored;
    /// the JSON object itself must be strict and valid.
    pub fn from_llm_text(text: &str) -> Result<Self> {
        if text.len() > MAX_COMPOSER_LLM_TEXT_BYTES {
            return Err(AudioError::TooLarge(format!(
                "LLM response is {} bytes, limit is {MAX_COMPOSER_LLM_TEXT_BYTES}",
                text.len()
            )));
        }
        let mut start = None;
        let mut depth = 0_usize;
        let mut in_string = false;
        let mut escaped = false;
        for (index, ch) in text.char_indices() {
            if in_string {
                if escaped {
                    escaped = false;
                } else if ch == '\\' {
                    escaped = true;
                } else if ch == '"' {
                    in_string = false;
                }
                continue;
            }
            if start.is_none() {
                if ch == '{' {
                    start = Some(index);
                    depth = 1;
                }
                continue;
            }
            match ch {
                '"' => in_string = true,
                '{' => depth += 1,
                '}' => {
                    depth -= 1;
                    if depth == 0 {
                        let start = start.expect("start is set");
                        return Self::from_json(&text[start..index + 1]);
                    }
                }
                _ => {}
            }
        }
        Err(AudioError::Format(
            "no complete JSON object found in LLM response".into(),
        ))
    }

    /// Serializes the plan as deterministic strict JSON.
    pub fn to_json(&self) -> String {
        let mut out = format!(
            "{{\"schema\":\"{}\",\"bpm\":{},\"bars\":{},\"tracks\":[",
            COMPOSER_PLAN_SCHEMA, self.bpm, self.bars
        );
        for (track_index, track) in self.tracks.iter().enumerate() {
            if track_index > 0 {
                out.push(',');
            }
            out.push_str(&format!(
                "{{\"program\":{},\"drum\":{},\"notes\":[",
                track.program, track.drum
            ));
            for (note_index, note) in track.notes.iter().enumerate() {
                if note_index > 0 {
                    out.push(',');
                }
                out.push_str(&format!(
                    "{{\"start_step\":{},\"length_steps\":{},\"midi\":{},\"velocity\":{}}}",
                    note.start_step, note.length_steps, note.midi, note.velocity
                ));
            }
            out.push_str("]}");
        }
        out.push_str("]}");
        out
    }

    /// Builds a deterministic 3-track fallback plan (melody, bass, pad) from a
    /// [`PatternRequest`]. The melody comes from the original seeded beeper
    /// composer; no external model is involved.
    pub fn from_pattern_request(request: &PatternRequest) -> Result<Self> {
        request.validate()?;
        let total_bars = request.bars as usize * request.repeats as usize;
        if total_bars > MAX_COMPOSER_BARS as usize {
            return Err(AudioError::TooLarge(format!(
                "pattern repeats produce {total_bars} bars, composer plan limit is {MAX_COMPOSER_BARS}"
            )));
        }
        let pattern = compose_pattern(request)?;
        let mut melody = Vec::new();
        let steps_per_cycle = pattern.steps.len();
        for cycle in 0..request.repeats as usize {
            for (step_index, step) in pattern.steps.iter().enumerate() {
                if step.frequency_hz <= 0.0 {
                    continue;
                }
                let start_step = (cycle * steps_per_cycle + step_index) as u16 * 2;
                melody.push(ComposerNote {
                    start_step,
                    length_steps: 2,
                    midi: hz_to_midi(step.frequency_hz),
                    velocity: 96,
                });
            }
        }
        let bars = total_bars as u8;
        let root = request.root_midi;
        let bass_root = root.saturating_sub(12).clamp(24, 60);
        let mut bass = Vec::new();
        for bar in 0..bars {
            for offset in [0_u16, 8] {
                bass.push(ComposerNote {
                    start_step: bar as u16 * COMPOSER_STEPS_PER_BAR + offset,
                    length_steps: 6,
                    midi: bass_root,
                    velocity: 82,
                });
            }
        }
        let intervals = request.scale.intervals();
        let third = intervals[2];
        let fifth = intervals[4];
        let mut pad = Vec::new();
        for bar in 0..bars {
            let start_step = bar as u16 * COMPOSER_STEPS_PER_BAR;
            for interval in [0_u8, third, fifth] {
                pad.push(ComposerNote {
                    start_step,
                    length_steps: COMPOSER_STEPS_PER_BAR,
                    midi: root.saturating_add(interval).min(127),
                    velocity: 55,
                });
            }
        }
        let plan = Self {
            bpm: request.bpm,
            bars,
            tracks: vec![
                ComposerTrack {
                    program: 8,
                    drum: false,
                    notes: melody,
                },
                ComposerTrack {
                    program: 32,
                    drum: false,
                    notes: bass,
                },
                ComposerTrack {
                    program: 88,
                    drum: false,
                    notes: pad,
                },
            ],
        };
        plan.validate()?;
        Ok(plan)
    }
}

/// Renders a validated [`ComposerPlan`] through the engine's existing 24-voice
/// synth and applies [`Limiter::safe_master`]. Valid output rates are
/// `8_000..=192_000` Hz; the result is deterministic for a given plan.
pub fn render_composer_plan(plan: &ComposerPlan, sample_rate: u32) -> Result<AudioBuffer> {
    plan.validate()?;
    if !(8_000..=192_000).contains(&sample_rate) {
        return Err(AudioError::InvalidArgument(format!(
            "composer sample rate {sample_rate} must be in 8000..=192000 Hz"
        )));
    }
    let ticks_per_step = COMPOSER_PPQN / COMPOSER_STEPS_PER_BEAT as u16;
    let tempo = (60_000_000.0 / plan.bpm as f64).round() as u32;
    let mut conductor = SmfTrack::new();
    let plan_ticks =
        plan.bars as u64 * COMPOSER_BEATS_PER_BAR as u64 * COMPOSER_PPQN as u64;
    conductor.push(
        0,
        SmfEvent::Tempo {
            microseconds_per_quarter: tempo,
        },
    );
    // Keep a harmless channel event at the end of the final bar so the MIDI
    // renderer always emits the full plan length plus its release tail even
    // when the last note ends earlier.
    conductor.push(
        plan_ticks,
        SmfEvent::Channel(ChannelMessage::ControlChange {
            channel: 0,
            controller: 121,
            value: 0,
        }),
    );
    let mut tracks = vec![conductor];
    let mut next_melodic_channel = 0_u8;
    for track in &plan.tracks {
        let channel = if track.drum {
            9
        } else {
            let channel = next_melodic_channel;
            next_melodic_channel += 1;
            channel
        };
        let mut events = SmfTrack::new();
        events.push(
            0,
            SmfEvent::Channel(ChannelMessage::ProgramChange {
                channel,
                program: if track.drum { 0 } else { track.program },
            }),
        );
        let mut notes = track.notes.clone();
        notes.sort_unstable_by_key(|note| (note.start_step, note.midi, note.length_steps));
        for note in notes {
            let on_tick = note.start_step as u64 * ticks_per_step as u64;
            let off_tick = (note.start_step + note.length_steps) as u64 * ticks_per_step as u64;
            events.push(
                on_tick,
                SmfEvent::Channel(ChannelMessage::NoteOn {
                    channel,
                    key: note.midi,
                    velocity: note.velocity,
                }),
            );
            events.push(
                off_tick,
                SmfEvent::Channel(ChannelMessage::NoteOff {
                    channel,
                    key: note.midi,
                    velocity: 0,
                }),
            );
        }
        tracks.push(events);
    }
    let smf = Smf {
        format: 1,
        ppqn: COMPOSER_PPQN,
        tracks,
    };
    let bank = InstrumentBank::new();
    let options = RenderOptions {
        sample_rate,
        tail_seconds: 1.0,
        ..RenderOptions::default()
    };
    let raw = render_smf(&smf, &bank, &options)?;
    Limiter::safe_master().process(&raw, 1.0)
}

fn hz_to_midi(frequency_hz: f32) -> u8 {
    let midi = 69.0 + 12.0 * (frequency_hz as f64 / 440.0).log2();
    midi.round().clamp(0.0, 127.0) as u8
}

// ---------------------------------------------------------------------------
// Small strict JSON parser (plan schema + envelope-free LLM text)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
enum JsonValue {
    Null,
    Bool(bool),
    Number(f64),
    String(String),
    Array(Vec<JsonValue>),
    Object(BTreeMap<String, JsonValue>),
}

struct JsonParser<'a> {
    text: &'a str,
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> JsonParser<'a> {
    fn new(text: &'a str) -> Self {
        Self {
            text,
            bytes: text.as_bytes(),
            pos: 0,
        }
    }

    fn parse(mut self) -> Result<JsonValue> {
        self.skip_whitespace();
        let value = self.parse_value(0)?;
        self.skip_whitespace();
        if self.pos != self.bytes.len() {
            return Err(AudioError::Format(format!(
                "unexpected trailing JSON content at byte {}",
                self.pos
            )));
        }
        Ok(value)
    }

    fn skip_whitespace(&mut self) {
        while self.pos < self.bytes.len()
            && matches!(self.bytes[self.pos], b' ' | b'\n' | b'\r' | b'\t')
        {
            self.pos += 1;
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn parse_value(&mut self, depth: usize) -> Result<JsonValue> {
        if depth > MAX_JSON_DEPTH {
            return Err(AudioError::Format(
                "JSON nesting exceeds the supported depth".into(),
            ));
        }
        self.skip_whitespace();
        match self.peek() {
            Some(b'{') => self.parse_object(depth),
            Some(b'[') => self.parse_array(depth),
            Some(b'"') => Ok(JsonValue::String(self.parse_string()?)),
            Some(b't') => {
                self.expect_literal("true")?;
                Ok(JsonValue::Bool(true))
            }
            Some(b'f') => {
                self.expect_literal("false")?;
                Ok(JsonValue::Bool(false))
            }
            Some(b'n') => {
                self.expect_literal("null")?;
                Ok(JsonValue::Null)
            }
            Some(b'-' | b'0'..=b'9') => self.parse_number(),
            Some(other) => Err(AudioError::Format(format!(
                "unexpected JSON token 0x{other:02x} at byte {}",
                self.pos
            ))),
            None => Err(AudioError::Format("unexpected end of JSON".into())),
        }
    }

    fn expect_literal(&mut self, literal: &str) -> Result<()> {
        if self.text[self.pos..].starts_with(literal) {
            self.pos += literal.len();
            Ok(())
        } else {
            Err(AudioError::Format(format!(
                "expected JSON literal {literal:?} at byte {}",
                self.pos
            )))
        }
    }

    fn parse_array(&mut self, depth: usize) -> Result<JsonValue> {
        self.pos += 1; // [
        self.skip_whitespace();
        let mut items = Vec::new();
        if self.peek() == Some(b']') {
            self.pos += 1;
            return Ok(JsonValue::Array(items));
        }
        loop {
            if items.len() >= MAX_JSON_ITEMS {
                return Err(AudioError::TooLarge(
                    "JSON array exceeds the item limit".into(),
                ));
            }
            items.push(self.parse_value(depth + 1)?);
            self.skip_whitespace();
            match self.peek() {
                Some(b',') => {
                    self.pos += 1;
                    self.skip_whitespace();
                }
                Some(b']') => {
                    self.pos += 1;
                    return Ok(JsonValue::Array(items));
                }
                _ => {
                    return Err(AudioError::Format(format!(
                        "expected ',' or ']' in JSON array at byte {}",
                        self.pos
                    )))
                }
            }
        }
    }

    fn parse_object(&mut self, depth: usize) -> Result<JsonValue> {
        self.pos += 1; // {
        self.skip_whitespace();
        let mut fields = BTreeMap::new();
        if self.peek() == Some(b'}') {
            self.pos += 1;
            return Ok(JsonValue::Object(fields));
        }
        loop {
            if fields.len() >= MAX_JSON_ITEMS {
                return Err(AudioError::TooLarge(
                    "JSON object exceeds the field limit".into(),
                ));
            }
            self.skip_whitespace();
            if self.peek() != Some(b'"') {
                return Err(AudioError::Format(format!(
                    "expected JSON object key at byte {}",
                    self.pos
                )));
            }
            let key = self.parse_string()?;
            self.skip_whitespace();
            if self.peek() != Some(b':') {
                return Err(AudioError::Format(format!(
                    "expected ':' after JSON key at byte {}",
                    self.pos
                )));
            }
            self.pos += 1;
            let value = self.parse_value(depth + 1)?;
            if fields.insert(key.clone(), value).is_some() {
                return Err(AudioError::Format(format!(
                    "duplicate JSON key {key:?}"
                )));
            }
            self.skip_whitespace();
            match self.peek() {
                Some(b',') => {
                    self.pos += 1;
                    self.skip_whitespace();
                }
                Some(b'}') => {
                    self.pos += 1;
                    return Ok(JsonValue::Object(fields));
                }
                _ => {
                    return Err(AudioError::Format(format!(
                        "expected ',' or '}}' in JSON object at byte {}",
                        self.pos
                    )))
                }
            }
        }
    }

    fn parse_string(&mut self) -> Result<String> {
        if self.peek() != Some(b'"') {
            return Err(AudioError::Format(format!(
                "expected JSON string at byte {}",
                self.pos
            )));
        }
        self.pos += 1;
        let mut out = String::new();
        loop {
            let ch = self.text[self.pos..]
                .chars()
                .next()
                .ok_or_else(|| AudioError::Format("unterminated JSON string".into()))?;
            self.pos += ch.len_utf8();
            match ch {
                '"' => return Ok(out),
                '\\' => {
                    let escape = self.next_byte()?;
                    match escape {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'b' => out.push('\u{0008}'),
                        b'f' => out.push('\u{000c}'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'u' => self.push_unicode_escape(&mut out)?,
                        other => {
                            return Err(AudioError::Format(format!(
                                "invalid JSON escape 0x{other:02x} at byte {}",
                                self.pos
                            )))
                        }
                    }
                }
                ch if ch.is_control() => {
                    return Err(AudioError::Format(format!(
                        "unescaped control character in JSON string at byte {}",
                        self.pos
                    )));
                }
                other => out.push(other),
            }
        }
    }

    fn next_byte(&mut self) -> Result<u8> {
        let byte = self
            .bytes
            .get(self.pos)
            .copied()
            .ok_or_else(|| AudioError::Format("unexpected end of JSON escape".into()))?;
        self.pos += 1;
        Ok(byte)
    }

    fn parse_hex4(&mut self) -> Result<u16> {
        let mut value = 0_u16;
        for _ in 0..4 {
            let byte = self.next_byte()?;
            let digit = match byte {
                b'0'..=b'9' => (byte - b'0') as u16,
                b'a'..=b'f' => (byte - b'a' + 10) as u16,
                b'A'..=b'F' => (byte - b'A' + 10) as u16,
                _ => {
                    return Err(AudioError::Format(format!(
                        "invalid hex digit in JSON unicode escape at byte {}",
                        self.pos
                    )))
                }
            };
            value = (value << 4) | digit;
        }
        Ok(value)
    }

    fn push_unicode_escape(&mut self, out: &mut String) -> Result<()> {
        let first = self.parse_hex4()?;
        let code = if (0xD800..=0xDBFF).contains(&first) {
            if self.next_byte()? != b'\\' || self.next_byte()? != b'u' {
                return Err(AudioError::Format(
                    "unpaired high surrogate in JSON string".into(),
                ));
            }
            let second = self.parse_hex4()?;
            if !(0xDC00..=0xDFFF).contains(&second) {
                return Err(AudioError::Format(
                    "invalid low surrogate in JSON string".into(),
                ));
            }
            0x10000 + (((first as u32 - 0xD800) << 10) | (second as u32 - 0xDC00))
        } else if (0xDC00..=0xDFFF).contains(&first) {
            return Err(AudioError::Format(
                "unpaired low surrogate in JSON string".into(),
            ));
        } else {
            first as u32
        };
        let ch = char::from_u32(code)
            .ok_or_else(|| AudioError::Format("invalid unicode scalar in JSON".into()))?;
        out.push(ch);
        Ok(())
    }

    fn parse_number(&mut self) -> Result<JsonValue> {
        let start = self.pos;
        if self.peek() == Some(b'-') {
            self.pos += 1;
        }
        let digit_start = self.pos;
        while matches!(self.peek(), Some(b'0'..=b'9')) {
            self.pos += 1;
        }
        if self.pos == digit_start {
            return Err(AudioError::Format(format!(
                "invalid JSON number at byte {start}"
            )));
        }
        if self.peek() == Some(b'.') {
            self.pos += 1;
            let fraction_start = self.pos;
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.pos += 1;
            }
            if self.pos == fraction_start {
                return Err(AudioError::Format(format!(
                    "invalid JSON fraction at byte {start}"
                )));
            }
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            self.pos += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.pos += 1;
            }
            let exponent_start = self.pos;
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.pos += 1;
            }
            if self.pos == exponent_start {
                return Err(AudioError::Format(format!(
                    "invalid JSON exponent at byte {start}"
                )));
            }
        }
        let number: f64 = self.text[start..self.pos].parse().map_err(|_| {
            AudioError::Format(format!("invalid JSON number at byte {start}"))
        })?;
        if !number.is_finite() {
            return Err(AudioError::Format(format!(
                "non-finite JSON number at byte {start}"
            )));
        }
        Ok(JsonValue::Number(number))
    }
}

fn json_object<'a>(value: &'a JsonValue, path: &str) -> Result<&'a BTreeMap<String, JsonValue>> {
    match value {
        JsonValue::Object(fields) => Ok(fields),
        _ => Err(AudioError::Format(format!("{path} must be a JSON object"))),
    }
}

fn json_array<'a>(value: &'a JsonValue, path: &str) -> Result<&'a [JsonValue]> {
    match value {
        JsonValue::Array(items) => Ok(items),
        _ => Err(AudioError::Format(format!("{path} must be a JSON array"))),
    }
}

fn json_string<'a>(value: &'a JsonValue, path: &str) -> Result<&'a str> {
    match value {
        JsonValue::String(text) => Ok(text),
        _ => Err(AudioError::Format(format!("{path} must be a JSON string"))),
    }
}

fn json_bool_required(
    object: &BTreeMap<String, JsonValue>,
    key: &str,
    path: &str,
) -> Result<bool> {
    let value = object
        .get(key)
        .ok_or_else(|| AudioError::Format(format!("{path} is missing '{key}'")))?;
    match value {
        JsonValue::Bool(flag) => Ok(*flag),
        _ => Err(AudioError::Format(format!(
            "{path}.{key} must be a JSON boolean"
        ))),
    }
}

fn json_int_required(
    object: &BTreeMap<String, JsonValue>,
    key: &str,
    path: &str,
) -> Result<i64> {
    let value = object
        .get(key)
        .ok_or_else(|| AudioError::Format(format!("{path} is missing '{key}'")))?;
    match value {
        JsonValue::Number(number)
            if number.is_finite()
                && number.fract() == 0.0
                && *number >= i64::MIN as f64
                && *number <= i64::MAX as f64 =>
        {
            Ok(*number as i64)
        }
        JsonValue::Number(_) => Err(AudioError::Format(format!(
            "{path}.{key} must be an integer JSON number"
        ))),
        _ => Err(AudioError::Format(format!(
            "{path}.{key} must be a JSON number"
        ))),
    }
}

fn to_u8(value: i64, path: &str) -> Result<u8> {
    u8::try_from(value).map_err(|_| {
        AudioError::InvalidArgument(format!("{path} value {value} is outside 0..=255"))
    })
}

fn to_u16(value: i64, path: &str) -> Result<u16> {
    u16::try_from(value).map_err(|_| {
        AudioError::InvalidArgument(format!("{path} value {value} is outside 0..=65535"))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pattern::PatternScale;

    fn sample_plan() -> ComposerPlan {
        ComposerPlan {
            bpm: 120,
            bars: 2,
            tracks: vec![
                ComposerTrack {
                    program: 8,
                    drum: false,
                    notes: vec![
                        ComposerNote {
                            start_step: 0,
                            length_steps: 2,
                            midi: 72,
                            velocity: 96,
                        },
                        ComposerNote {
                            start_step: 4,
                            length_steps: 4,
                            midi: 76,
                            velocity: 90,
                        },
                    ],
                },
                ComposerTrack {
                    program: 0,
                    drum: true,
                    notes: vec![
                        ComposerNote {
                            start_step: 0,
                            length_steps: 1,
                            midi: 36,
                            velocity: 110,
                        },
                        ComposerNote {
                            start_step: 8,
                            length_steps: 1,
                            midi: 38,
                            velocity: 100,
                        },
                    ],
                },
            ],
        }
    }

    #[test]
    fn json_and_llm_text_roundtrip_and_reject_malformed_plans() {
        let plan = sample_plan();
        plan.validate().unwrap();
        let json = plan.to_json();
        assert!(json.starts_with("{\"schema\":\"dsm.composer.v1\""));
        assert_eq!(ComposerPlan::from_json(&json).unwrap(), plan);
        let fenced = format!(
            "Here is the pattern:\n```json\n{json}\n```\nUse it carefully.",
            json = json
        );
        assert_eq!(ComposerPlan::from_llm_text(&fenced).unwrap(), plan);
        let with_metadata = json.replacen(
            "{\"schema\":\"dsm.composer.v1\"",
            "{\"schema\":\"dsm.composer.v1\",\"title\":\"intro\"",
            1,
        );
        assert_eq!(ComposerPlan::from_json(&with_metadata).unwrap(), plan);

        for bad in [
            "",
            "{",
            "{\"bpm\":120,\"bars\":1,\"tracks\":[}",
            "{\"bpm\":\"120\",\"bars\":1,\"tracks\":[]}",
            "{\"bpm\":120,\"bars\":1}",
            "{\"schema\":\"other\",\"bpm\":120,\"bars\":1,\"tracks\":[]}",
            "{\"bpm\":120,\"bars\":1,\"tracks\":[]} trailing",
        ] {
            assert!(ComposerPlan::from_json(bad).is_err(), "accepted {bad:?}");
        }
        assert!(ComposerPlan::from_llm_text("no json here").is_err());
    }

    #[test]
    fn validation_rejects_bad_ranges_overlaps_and_bounds() {
        let base = sample_plan();
        base.validate().unwrap();

        let mut bad_bpm = base.clone();
        bad_bpm.bpm = 59;
        assert!(matches!(bad_bpm.validate(), Err(AudioError::InvalidArgument(_))));
        let mut bad_bars = base.clone();
        bad_bars.bars = 5;
        assert!(bad_bars.validate().is_err());
        let mut bad_program = base.clone();
        bad_program.tracks[0].program = 128;
        assert!(bad_program.validate().is_err());
        let mut empty = base.clone();
        empty.tracks.clear();
        assert!(empty.validate().is_err());
        let mut bad_note = base.clone();
        bad_note.tracks[0].notes[0].length_steps = 0;
        assert!(bad_note.validate().is_err());
        let mut past_end = base.clone();
        past_end.tracks[0].notes[1].length_steps = 100;
        assert!(past_end.validate().is_err());
        let mut bad_drum = base.clone();
        bad_drum.tracks[1].notes[0].midi = 82;
        assert!(bad_drum.validate().is_err());
        let mut overlap = base.clone();
        overlap.tracks[0].notes.push(ComposerNote {
            start_step: 1,
            length_steps: 2,
            midi: 72,
            velocity: 80,
        });
        assert!(overlap.validate().is_err());
        let mut zero_velocity = base.clone();
        zero_velocity.tracks[0].notes[0].velocity = 0;
        assert!(zero_velocity.validate().is_err());
    }

    #[test]
    fn renders_deterministic_multitrack_audio_with_safe_master() {
        let plan = sample_plan();
        let first = render_composer_plan(&plan, 48_000).unwrap();
        let second = render_composer_plan(&plan, 48_000).unwrap();
        assert_eq!(first, second);
        assert_eq!(first.sample_rate(), 48_000);
        assert_eq!(first.channels(), 2);
        // 2 bars at 120 BPM = 4 s plus a 1 s release/reverb tail.
        assert!(first.frames() > 4 * 48_000);
        assert!(first.peak() > 0.05);
        assert!(first.peak() <= 0.9501, "peak {}", first.peak());
        assert!(first.samples().iter().all(|sample| sample.is_finite()));
        assert!(render_composer_plan(&plan, 0).is_err());
    }

    #[test]
    fn pattern_request_fallback_is_bounded_and_renderable() {
        let plan = ComposerPlan::from_pattern_request(&PatternRequest {
            seed: 42,
            bpm: 120,
            bars: 2,
            root_midi: 57,
            scale: PatternScale::MinorPentatonic,
            repeats: 1,
        })
        .unwrap();
        assert_eq!(plan.bars, 2);
        assert_eq!(plan.tracks.len(), 3);
        assert!(plan.tracks.iter().all(|track| !track.notes.is_empty()));
        assert!(plan.tracks[0].notes.iter().any(|note| note.start_step > 0));
        let rendered = render_composer_plan(&plan, 48_000).unwrap();
        assert!(rendered.peak() > 0.05);
        assert!(rendered.peak() <= 0.9501);
        assert!(ComposerPlan::from_pattern_request(&PatternRequest {
            bars: 4,
            repeats: 2,
            ..PatternRequest::default()
        })
        .is_err());
    }
}
