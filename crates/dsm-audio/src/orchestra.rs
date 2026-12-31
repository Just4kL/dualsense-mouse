//! Master Orchestra — a multi-section orchestral score, arrangement and
//! renderer ("личный оркестр").
//!
//! Unlike [`crate::composer::ComposerPlan`] (4 tracks, 4 bars) the orchestra
//! score addresses a full ensemble: strings, choir, brass, woodwinds,
//! keyboards, harp, percussion, drum kit and synth sections. Every section is
//! rendered through its own instrument/pan/reverb slot and mixed on a master
//! bus, so the total polyphony is not limited to the 24 voices of a single
//! MIDI render (24 voices per section).
//!
//! ```text
//! OrchestraScore { bpm, bars, parts: [ { section: "violins1", notes }, ... ] }
//!        │  render_orchestra()  — per-section render → stereo pan/gain/reverb mix → limiter
//!        ▼
//! AudioBuffer (stereo, validated sample rate) + OrchestraStats
//! ```
//!
//! Everything is deterministic, original and offline: no samples, no network,
//! no external model.

use crate::buffer::AudioBuffer;
use crate::conductor::{ConductorPlan, ConductorPreset};
use crate::error::{AudioError, Result};
use crate::limiter::Limiter;
use crate::midi::{ChannelMessage, Smf, SmfEvent, SmfTrack, TempoMap};
use crate::mixer::{mix_tracks, MixTrack};
use crate::pattern::PatternScale;
use crate::render::{render_smf_with_stats, RenderOptions, DEFAULT_MAX_VOICES};
use crate::synth::{InstrumentBank, ReverbOptions, SynthPreset};

/// Schema id of an orchestra score summary.
pub const ORCHESTRA_SCHEMA: &str = "dsm.orchestra.v1";
/// Ticks per quarter note used for orchestra SMF export.
pub const ORCHESTRA_PPQN: u16 = 480;
/// 16th-note grid: steps per beat.
pub const ORCHESTRA_STEPS_PER_BEAT: u16 = 4;
/// 16th-note grid: steps per 4/4 bar.
pub const ORCHESTRA_STEPS_PER_BAR: u16 = 16;
/// Maximum bars in one score.
pub const MAX_ORCHESTRA_BARS: u16 = 32;
/// Maximum parts in one score.
pub const MAX_ORCHESTRA_PARTS: usize = 24;
/// Maximum notes in one part.
pub const MAX_ORCHESTRA_NOTES_PER_PART: usize = 512;
/// Maximum notes across all parts.
pub const MAX_ORCHESTRA_NOTES: usize = 4096;
/// Minimum tempo.
pub const MIN_ORCHESTRA_BPM: u16 = 40;
/// Maximum tempo.
pub const MAX_ORCHESTRA_BPM: u16 = 240;
/// Release/reverb tail added after the last bar, seconds.
pub const ORCHESTRA_TAIL_SECONDS: f32 = 2.2;
/// Reverb return level used for section renders (per-voice send is in the
/// section catalog), decay/damping give a medium concert hall.
pub const ORCHESTRA_REVERB_MIX: f32 = 0.85;
/// Hall feedback.
pub const ORCHESTRA_REVERB_DECAY: f32 = 0.84;
/// Hall high-frequency damping.
pub const ORCHESTRA_REVERB_DAMPING: f32 = 0.30;

/// Timbre family of an orchestra section.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum OrchestraFamily {
    /// Bowed strings (violins, violas, celli, basses, pizzicato).
    Strings,
    /// Choir (soprano / alto / tenor / bass).
    Choir,
    /// Brass (horns, trumpets, trombones, brass section).
    Brass,
    /// Woodwinds (flutes, piccolo, clarinet, sax, bassoon).
    Woodwinds,
    /// Keyboards (piano, organ, celesta, tubular bells).
    Keyboards,
    /// Harp.
    Harp,
    /// Orchestral percussion (timpani, taiko, cymbals).
    Percussion,
    /// Drum kit (MIDI channel 10 pads).
    Drums,
    /// Synth sections (lead / pad / bass).
    Synth,
}

impl OrchestraFamily {
    /// All families in display order.
    pub const ALL: [Self; 9] = [
        Self::Strings,
        Self::Choir,
        Self::Brass,
        Self::Woodwinds,
        Self::Keyboards,
        Self::Harp,
        Self::Percussion,
        Self::Drums,
        Self::Synth,
    ];

    /// Stable lowercase identifier.
    pub const fn id(self) -> &'static str {
        match self {
            Self::Strings => "strings",
            Self::Choir => "choir",
            Self::Brass => "brass",
            Self::Woodwinds => "woodwinds",
            Self::Keyboards => "keyboards",
            Self::Harp => "harp",
            Self::Percussion => "percussion",
            Self::Drums => "drums",
            Self::Synth => "synth",
        }
    }

    /// Russian label for UI/docs.
    pub const fn label_ru(self) -> &'static str {
        match self {
            Self::Strings => "Струнные",
            Self::Choir => "Хор",
            Self::Brass => "Медные",
            Self::Woodwinds => "Духовые",
            Self::Keyboards => "Клавишные",
            Self::Harp => "Арфа",
            Self::Percussion => "Оркестровая перкуссия",
            Self::Drums => "Ударные",
            Self::Synth => "Синтезатор",
        }
    }

    /// English label.
    pub const fn label_en(self) -> &'static str {
        match self {
            Self::Strings => "Strings",
            Self::Choir => "Choir",
            Self::Brass => "Brass",
            Self::Woodwinds => "Woodwinds",
            Self::Keyboards => "Keyboards",
            Self::Harp => "Harp",
            Self::Percussion => "Orchestral percussion",
            Self::Drums => "Drums",
            Self::Synth => "Synth",
        }
    }

    /// Parses a family id.
    pub fn parse(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|family| family.id() == id)
    }
}

/// One fixed section of the master orchestra (catalog entry).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OrchestraSectionSpec {
    /// Stable id used in scores and API.
    pub id: &'static str,
    /// Russian display name.
    pub name_ru: &'static str,
    /// English display name.
    pub name_en: &'static str,
    /// Family.
    pub family: OrchestraFamily,
    /// Factory program slot (`0..=127`); ignored for drum-kit sections.
    pub program: u8,
    /// `true` routes the section to the MIDI channel-10 drum kit.
    pub drum: bool,
    /// Stereo position `-1.0` (left) .. `1.0` (right).
    pub pan: f32,
    /// Mix gain `0.0..=2.0`.
    pub gain: f32,
    /// Per-voice reverb send `0.0..=1.0` (hall).
    pub reverb_send: f32,
}

const fn sec(
    id: &'static str,
    name_ru: &'static str,
    name_en: &'static str,
    family: OrchestraFamily,
    program: u8,
    drum: bool,
    pan: f32,
    gain: f32,
    reverb_send: f32,
) -> OrchestraSectionSpec {
    OrchestraSectionSpec {
        id,
        name_ru,
        name_en,
        family,
        program,
        drum,
        pan,
        gain,
        reverb_send,
    }
}

/// The full master-orchestra catalog: 32 sections across 9 families.
///
/// Programs reference the engine's original factory timbres (see
/// [`crate::synth::factory_preset_info`]): e.g. `40` Violin, `42` Viola,
/// `44` Cello, `50` Choir Aahs, `52` Slow Choir, `60` French Horn,
/// `74` Flute, `20` Chapel Organ, `118` Melodic Tom (timpani).
pub const ORCHESTRA_SECTIONS: &[OrchestraSectionSpec] = &[
    // Strings
    sec("violins1", "Скрипки I", "Violins I", OrchestraFamily::Strings, 40, false, -0.42, 0.95, 0.34),
    sec("violins2", "Скрипки II", "Violins II", OrchestraFamily::Strings, 40, false, -0.18, 0.80, 0.34),
    sec("violas", "Альты", "Violas", OrchestraFamily::Strings, 42, false, 0.06, 0.80, 0.32),
    sec("celli", "Виолончели", "Celli", OrchestraFamily::Strings, 44, false, 0.28, 0.88, 0.32),
    sec("basses", "Контрабасы", "Contrabasses", OrchestraFamily::Strings, 36, false, 0.46, 0.95, 0.28),
    sec("pizzicato", "Пиццикато", "Pizzicato", OrchestraFamily::Strings, 46, false, -0.30, 0.78, 0.30),
    sec("strings_ensemble", "Струнный ансамбль", "String Ensemble", OrchestraFamily::Strings, 48, false, 0.0, 0.70, 0.36),
    // Harp
    sec("harp", "Арфа", "Harp", OrchestraFamily::Harp, 46, false, -0.36, 0.72, 0.38),
    // Choir
    sec("choir_soprano", "Хор: сопрано", "Choir Soprano", OrchestraFamily::Choir, 50, false, -0.32, 0.62, 0.46),
    sec("choir_alto", "Хор: альты", "Choir Alto", OrchestraFamily::Choir, 50, false, -0.08, 0.58, 0.46),
    sec("choir_tenor", "Хор: тенора", "Choir Tenor", OrchestraFamily::Choir, 52, false, 0.16, 0.58, 0.44),
    sec("choir_bass", "Хор: басы", "Choir Bass", OrchestraFamily::Choir, 52, false, 0.38, 0.62, 0.42),
    // Brass
    sec("horns", "Валторны", "French Horns", OrchestraFamily::Brass, 60, false, -0.36, 0.82, 0.34),
    sec("trumpets", "Трубы", "Trumpets", OrchestraFamily::Brass, 56, false, 0.22, 0.70, 0.30),
    sec("trombones", "Тромбоны", "Trombones", OrchestraFamily::Brass, 58, false, 0.38, 0.78, 0.30),
    sec("brass_section", "Медный оркестр", "Brass Section", OrchestraFamily::Brass, 62, false, 0.0, 0.80, 0.32),
    // Woodwinds
    sec("flutes", "Флейты", "Flutes", OrchestraFamily::Woodwinds, 74, false, -0.30, 0.58, 0.38),
    sec("piccolo", "Пикколо", "Piccolo", OrchestraFamily::Woodwinds, 72, false, -0.48, 0.45, 0.38),
    sec("clarinet", "Кларнет", "Clarinet", OrchestraFamily::Woodwinds, 68, false, 0.14, 0.58, 0.32),
    sec("sax", "Саксофон", "Saxophone", OrchestraFamily::Woodwinds, 66, false, 0.32, 0.55, 0.32),
    sec("bassoon", "Фагот", "Bassoon", OrchestraFamily::Woodwinds, 70, false, 0.40, 0.65, 0.28),
    // Keyboards
    sec("piano", "Фортепиано", "Piano", OrchestraFamily::Keyboards, 4, false, -0.14, 0.82, 0.24),
    sec("organ", "Орган", "Organ", OrchestraFamily::Keyboards, 20, false, 0.10, 0.62, 0.36),
    sec("celesta", "Челеста", "Celesta", OrchestraFamily::Keyboards, 10, false, 0.34, 0.48, 0.40),
    sec("bells", "Колокола", "Tubular Bells", OrchestraFamily::Keyboards, 14, false, -0.40, 0.42, 0.44),
    // Orchestral percussion
    sec("timpani", "Литавры", "Timpani", OrchestraFamily::Percussion, 118, false, 0.12, 0.85, 0.26),
    sec("taiko", "Тайко", "Taiko", OrchestraFamily::Percussion, 116, false, -0.10, 0.80, 0.24),
    sec("cymbal", "Тарелки", "Cymbals", OrchestraFamily::Percussion, 126, false, 0.28, 0.55, 0.30),
    // Drum kit (channel 10)
    sec("drums", "Ударные", "Drum Kit", OrchestraFamily::Drums, 0, true, 0.0, 0.90, 0.16),
    // Synth sections
    sec("synth_pad", "Синт-пэд", "Synth Pad", OrchestraFamily::Synth, 89, false, 0.0, 0.55, 0.34),
    sec("synth_bass", "Синт-бас", "Synth Bass", OrchestraFamily::Synth, 38, false, 0.0, 0.80, 0.12),
    sec("synth_lead", "Синт-лид", "Synth Lead", OrchestraFamily::Synth, 80, false, -0.10, 0.55, 0.22),
];

/// Looks up a section by id.
pub fn section_spec(id: &str) -> Option<&'static OrchestraSectionSpec> {
    ORCHESTRA_SECTIONS.iter().find(|spec| spec.id == id)
}

/// Well-formed section id.
pub fn is_section_id(id: &str) -> bool {
    section_spec(id).is_some()
}

/// One note on the 16th-note grid.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OrchestraNote {
    /// Start step (`0..bars*16`).
    pub start_step: u16,
    /// Length in steps (`>= 1`, within the score grid).
    pub length_steps: u16,
    /// MIDI key (melodic `0..=127`, drums `27..=87`).
    pub midi: u8,
    /// Velocity `1..=127`.
    pub velocity: u8,
}

/// One section part in a score.
#[derive(Clone, Debug, PartialEq)]
pub struct OrchestraPart {
    /// Section catalog id (`violins1`, `choir_alto`, `drums`, ...).
    pub section: String,
    /// Notes on the score timeline.
    pub notes: Vec<OrchestraNote>,
    /// Extra part gain `0.05..=2.0` (multiplied with the catalog gain).
    pub gain: f32,
}

impl OrchestraPart {
    /// Creates a part with neutral gain `1.0`.
    pub fn new(section: impl Into<String>, notes: Vec<OrchestraNote>, gain: f32) -> Self {
        Self {
            section: section.into(),
            notes,
            gain,
        }
    }
}

/// Multi-section orchestral score.
#[derive(Clone, Debug, PartialEq)]
pub struct OrchestraScore {
    /// Human-readable title.
    pub title: String,
    /// Tempo in quarter-note BPM (`40..=240`).
    pub bpm: u16,
    /// Length in 4/4 bars (`1..=32`).
    pub bars: u16,
    /// Parts (1..=24).
    pub parts: Vec<OrchestraPart>,
    /// Master gain (`0.0..=4.0`, default 1.0).
    pub master_gain: f32,
    /// Optional conductor plan (tempo maneuvers + dynamic envelope). When
    /// `None` the score plays at a steady `bpm`.
    pub conductor: Option<ConductorPlan>,
}

impl OrchestraScore {
    /// Validates tempo, length, section ids, note bounds/overlaps and counts.
    pub fn validate(&self) -> Result<()> {
        if !(MIN_ORCHESTRA_BPM..=MAX_ORCHESTRA_BPM).contains(&self.bpm) {
            return Err(AudioError::InvalidArgument(format!(
                "orchestra bpm {} must be in {MIN_ORCHESTRA_BPM}..={MAX_ORCHESTRA_BPM}",
                self.bpm
            )));
        }
        if !(1..=MAX_ORCHESTRA_BARS).contains(&self.bars) {
            return Err(AudioError::InvalidArgument(format!(
                "orchestra bars {} must be in 1..={MAX_ORCHESTRA_BARS}",
                self.bars
            )));
        }
        if !self.master_gain.is_finite() || !(0.0..=4.0).contains(&self.master_gain) {
            return Err(AudioError::InvalidArgument(format!(
                "orchestra master_gain must be finite and in 0.0..=4.0, got {}",
                self.master_gain
            )));
        }
        if self.parts.is_empty() || self.parts.len() > MAX_ORCHESTRA_PARTS {
            return Err(AudioError::InvalidArgument(format!(
                "orchestra score needs 1..={MAX_ORCHESTRA_PARTS} parts, got {}",
                self.parts.len()
            )));
        }
        if let Some(conductor) = &self.conductor {
            conductor.validate_moves()?;
            conductor.validate(self.bars)?;
        }
        let total_steps = self.bars as u32 * ORCHESTRA_STEPS_PER_BAR as u32;
        let mut total_notes = 0_usize;
        for (part_index, part) in self.parts.iter().enumerate() {
            let spec = section_spec(&part.section).ok_or_else(|| {
                AudioError::InvalidArgument(format!(
                    "orchestra part {part_index}: unknown section {:?}",
                    part.section
                ))
            })?;
            if !part.gain.is_finite() || !(0.05..=2.0).contains(&part.gain) {
                return Err(AudioError::InvalidArgument(format!(
                    "orchestra part {part_index} ({}) gain must be finite and in 0.05..=2.0, got {}",
                    spec.id, part.gain
                )));
            }
            if part.notes.is_empty() || part.notes.len() > MAX_ORCHESTRA_NOTES_PER_PART {
                return Err(AudioError::InvalidArgument(format!(
                    "orchestra part {part_index} ({}) needs 1..={MAX_ORCHESTRA_NOTES_PER_PART} notes, got {}",
                    spec.id,
                    part.notes.len()
                )));
            }
            total_notes += part.notes.len();
            if total_notes > MAX_ORCHESTRA_NOTES {
                return Err(AudioError::TooLarge(format!(
                    "orchestra score has more than {MAX_ORCHESTRA_NOTES} notes"
                )));
            }
            let mut sorted: Vec<(u32, u32, u8)> = Vec::with_capacity(part.notes.len());
            for (note_index, note) in part.notes.iter().enumerate() {
                if note.length_steps == 0 {
                    return Err(AudioError::InvalidArgument(format!(
                        "orchestra part {part_index} ({}) note {note_index}: length_steps must be >= 1",
                        spec.id
                    )));
                }
                let end = note.start_step as u32 + note.length_steps as u32;
                if end > total_steps {
                    return Err(AudioError::InvalidArgument(format!(
                        "orchestra part {part_index} ({}) note {note_index}: ends at step {end}, score has {total_steps}",
                        spec.id
                    )));
                }
                if note.velocity == 0 || note.velocity > 127 {
                    return Err(AudioError::InvalidArgument(format!(
                        "orchestra part {part_index} ({}) note {note_index}: velocity {} must be in 1..=127",
                        spec.id, note.velocity
                    )));
                }
                if spec.drum {
                    if !(27..=87).contains(&note.midi) {
                        return Err(AudioError::InvalidArgument(format!(
                            "orchestra drum part {part_index} ({}) note {note_index}: key {} must be in 27..=87",
                            spec.id, note.midi
                        )));
                    }
                }
                sorted.push((note.start_step as u32, end, note.midi));
            }
            // Same-pitch overlap inside one part is ambiguous: reject it.
            sorted.sort_unstable();
            let mut last_end_by_key = [0_u32; 128];
            for (start, end, key) in sorted {
                let last = last_end_by_key[key as usize];
                if start < last {
                    return Err(AudioError::InvalidArgument(format!(
                        "orchestra part {part_index} ({}) has overlapping notes on key {key} at step {start}",
                        spec.id
                    )));
                }
                last_end_by_key[key as usize] = end;
            }
        }
        Ok(())
    }

    /// Total number of notes across all parts.
    pub fn note_count(&self) -> usize {
        self.parts.iter().map(|part| part.notes.len()).sum()
    }

    /// Unique section ids in score order.
    pub fn section_ids(&self) -> Vec<&str> {
        self.parts.iter().map(|part| part.section.as_str()).collect()
    }
}

/// Renders a score: every part gets its own instrument bank, stereo pan,
/// gain and hall reverb, then the parts are mixed and limited.
pub fn render_orchestra(
    score: &OrchestraScore,
    sample_rate: u32,
) -> Result<(AudioBuffer, OrchestraStats)> {
    let (mixed, mut stats) = render_orchestra_raw(score, sample_rate)?;
    let buffer = Limiter::safe_master().process(&mixed, score.master_gain)?;
    stats.output_frames = buffer.frames();
    stats.output_peak = buffer.peak();
    stats.output_rms = buffer.rms();
    Ok((buffer, stats))
}

/// Raw orchestra render without the final `master_gain` / safe-master limiter
/// (same mix and hall reverb as [`render_orchestra`], default 2.2 s tail).
/// Used by the studio FX/master chain so audio is not limited twice.
pub fn render_orchestra_raw(
    score: &OrchestraScore,
    sample_rate: u32,
) -> Result<(AudioBuffer, OrchestraStats)> {
    render_orchestra_raw_with_tail(score, sample_rate, ORCHESTRA_TAIL_SECONDS)
}

/// Raw orchestra render with an explicit release/reverb tail in seconds
/// (`0.0..=15.0`). No limiter or `master_gain` is applied.
pub fn render_orchestra_raw_with_tail(
    score: &OrchestraScore,
    sample_rate: u32,
    tail_seconds: f32,
) -> Result<(AudioBuffer, OrchestraStats)> {
    score.validate()?;
    if !(8_000..=192_000).contains(&sample_rate) {
        return Err(AudioError::InvalidArgument(format!(
            "orchestra sample rate {sample_rate} must be in 8000..=192000 Hz"
        )));
    }
    if !tail_seconds.is_finite() || !(0.0..=15.0).contains(&tail_seconds) {
        return Err(AudioError::InvalidArgument(format!("orchestra tail_seconds {tail_seconds} must be in 0..=15")));
    }
    let plan_ticks = score.bars as u64 * 4 * ORCHESTRA_PPQN as u64;
    let steady_tempo = (60_000_000.0 / score.bpm as f64).round() as u32;
    let tempo_events: Vec<(u64, u32)> = match &score.conductor {
        Some(plan) => plan.tempo_events(ORCHESTRA_PPQN),
        None => vec![(0, steady_tempo)],
    };
    let expression_events: Vec<(u64, u8)> = match &score.conductor {
        Some(plan) => plan.expression_events(ORCHESTRA_PPQN),
        None => Vec::new(),
    };
    let reverb = ReverbOptions::new(
        ORCHESTRA_REVERB_MIX,
        ORCHESTRA_REVERB_DECAY,
        ORCHESTRA_REVERB_DAMPING,
    )?;
    let options = RenderOptions {
        sample_rate,
        max_voices: DEFAULT_MAX_VOICES,
        tail_seconds,
        gain: 1.0,
        reverb,
        ..RenderOptions::default()
    };

    let mut rendered: Vec<AudioBuffer> = Vec::with_capacity(score.parts.len());
    let mut meta: Vec<(&'static OrchestraSectionSpec, f32)> = Vec::with_capacity(score.parts.len());
    let mut stats = OrchestraStats::default();
    for part in &score.parts {
        let spec = section_spec(&part.section).ok_or_else(|| {
            AudioError::InvalidArgument(format!("unknown orchestra section {:?}", part.section))
        })?;
        let smf = build_part_smf(spec, part, &tempo_events, &expression_events, plan_ticks);
        let bank = build_section_bank(spec)?;
        let (buffer, part_stats) = render_smf_with_stats(&smf, &bank, &options)?;
        stats.voices_started += part_stats.notes_started;
        stats.voices_stolen += part_stats.voices_stolen;
        stats.max_part_active_voices = stats.max_part_active_voices.max(part_stats.peak_active_voices);
        rendered.push(buffer);
        meta.push((spec, part.gain));
    }

    let mix_input: Vec<MixTrack<'_>> = rendered
        .iter()
        .zip(meta.iter())
        .map(|(buffer, (spec, part_gain))| {
            MixTrack::new(buffer)
                .with_gain(spec.gain * *part_gain)
                .with_pan(spec.pan)
        })
        .collect();
    let mixed = mix_tracks(sample_rate, 2, &mix_input)?;
    stats.parts_rendered = score.parts.len();
    stats.output_frames = mixed.frames();
    stats.output_peak = mixed.peak();
    stats.output_rms = mixed.rms();
    Ok((mixed, stats))
}

/// Statistics of an orchestra render.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct OrchestraStats {
    /// Number of parts mixed.
    pub parts_rendered: usize,
    /// Note On events that started a voice (sum over parts).
    pub voices_started: usize,
    /// Voices stolen inside a single section render (0 in normal scores).
    pub voices_stolen: usize,
    /// Peak simultaneous voices within one section.
    pub max_part_active_voices: usize,
    /// Output length in frames (including the release/reverb tail).
    pub output_frames: usize,
    /// Output peak after the limiter.
    pub output_peak: f32,
    /// Output RMS after the limiter.
    pub output_rms: f32,
}

fn build_section_bank(spec: &OrchestraSectionSpec) -> Result<InstrumentBank> {
    let mut bank = InstrumentBank::new();
    if !spec.drum {
        let preset = SynthPreset::for_program(spec.program)
            .with_reverb_send(spec.reverb_send.clamp(0.0, 1.0))?;
        bank.set_program(spec.program, preset)?;
    }
    Ok(bank)
}

fn channel_for_drum(drum: bool, melodic_index: usize) -> u8 {
    if drum {
        9
    } else {
        // Melodic channels 0..8 and 10..15 (channel 9 is the drum channel).
        let slot = melodic_index % 15;
        if slot < 9 {
            slot as u8
        } else {
            (slot + 1) as u8
        }
    }
}

fn build_part_smf(
    spec: &OrchestraSectionSpec,
    part: &OrchestraPart,
    tempo_events: &[(u64, u32)],
    expression_events: &[(u64, u8)],
    plan_ticks: u64,
) -> Smf {
    let ticks_per_step = ORCHESTRA_PPQN / ORCHESTRA_STEPS_PER_BEAT;
    let mut conductor = SmfTrack::new();
    for &(tick, tempo) in tempo_events {
        conductor.push(
            tick,
            SmfEvent::Tempo {
                microseconds_per_quarter: tempo,
            },
        );
    }
    conductor.push(
        plan_ticks,
        SmfEvent::Channel(ChannelMessage::ControlChange {
            channel: 0,
            controller: 121,
            value: 0,
        }),
    );
    let channel = if spec.drum { 9 } else { 0 };
    let mut events = SmfTrack::new();
    events.push(
        0,
        SmfEvent::Channel(ChannelMessage::ProgramChange {
            channel,
            program: if spec.drum { 0 } else { spec.program },
        }),
    );
    for &(tick, value) in expression_events {
        events.push(
            tick,
            SmfEvent::Channel(ChannelMessage::ControlChange {
                channel,
                controller: 11,
                value,
            }),
        );
    }
    let mut notes = part.notes.clone();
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
    Smf {
        format: 1,
        ppqn: ORCHESTRA_PPQN,
        tracks: vec![conductor, events],
    }
}

/// Builds a multi-track SMF for the score (conductor + one track per part).
///
/// Melodic parts are assigned MIDI channels 0..8/10..15 per unique program;
/// drum parts use channel 9. A single SMF has 15 melodic channels, so scores
/// with more than 15 distinct melodic programs are rejected with
/// [`AudioError::TooLarge`]; [`render_orchestra`] has no such limit because it
/// renders each section on its own channel.
pub fn orchestra_to_smf(score: &OrchestraScore) -> Result<Smf> {
    score.validate()?;
    use std::collections::BTreeMap;
    let mut program_channel: BTreeMap<u8, u8> = BTreeMap::new();
    for part in &score.parts {
        let spec = section_spec(&part.section).expect("validated section");
        if spec.drum {
            continue;
        }
        let next = program_channel.len();
        if !program_channel.contains_key(&spec.program) {
            if next >= 15 {
                return Err(AudioError::TooLarge(
                    "orchestra_to_smf supports at most 15 distinct melodic programs".into(),
                ));
            }
            program_channel.insert(spec.program, channel_for_drum(false, next));
        }
    }
    let plan_ticks = score.bars as u64 * 4 * ORCHESTRA_PPQN as u64;
    let ticks_per_step = ORCHESTRA_PPQN / ORCHESTRA_STEPS_PER_BEAT;
    let tempo_events: Vec<(u64, u32)> = match &score.conductor {
        Some(plan) => plan.tempo_events(ORCHESTRA_PPQN),
        None => vec![(0, (60_000_000.0 / score.bpm as f64).round() as u32)],
    };
    let expression_events: Vec<(u64, u8)> = match &score.conductor {
        Some(plan) => plan.expression_events(ORCHESTRA_PPQN),
        None => Vec::new(),
    };
    let mut conductor = SmfTrack::new();
    for &(tick, microseconds_per_quarter) in &tempo_events {
        conductor.push(
            tick,
            SmfEvent::Tempo {
                microseconds_per_quarter,
            },
        );
    }
    conductor.push(
        plan_ticks,
        SmfEvent::Channel(ChannelMessage::ControlChange {
            channel: 0,
            controller: 121,
            value: 0,
        }),
    );
    let mut tracks = vec![conductor];
    for part in &score.parts {
        let spec = section_spec(&part.section).expect("validated section");
        let channel = if spec.drum {
            9
        } else {
            *program_channel.get(&spec.program).expect("assigned")
        };
        let mut events = SmfTrack::new();
        events.push(
            0,
            SmfEvent::Channel(ChannelMessage::ProgramChange {
                channel,
                program: if spec.drum { 0 } else { spec.program },
            }),
        );
        for &(tick, value) in &expression_events {
            events.push(
                tick,
                SmfEvent::Channel(ChannelMessage::ControlChange {
                    channel,
                    controller: 11,
                    value,
                }),
            );
        }
        let mut notes = part.notes.clone();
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
    Ok(Smf {
        format: 1,
        ppqn: ORCHESTRA_PPQN,
        tracks,
    })
}

/// Musical duration of the score without the release tail, seconds (steady
/// tempo or the conductor's quantized tempo map).
pub fn orchestra_duration_seconds(score: &OrchestraScore) -> Result<f64> {
    score.validate()?;
    match &score.conductor {
        Some(plan) => Ok(plan.duration_seconds()),
        None => Ok(score.bars as f64 * 4.0 * 60.0 / score.bpm as f64),
    }
}

/// Exact number of frames of the musical timeline (without the release tail)
/// at `sample_rate` — useful for seamless loop lengths.
pub fn orchestra_plan_frames(score: &OrchestraScore, sample_rate: u32) -> Result<u64> {
    score.validate()?;
    if !(8_000..=192_000).contains(&sample_rate) {
        return Err(AudioError::InvalidArgument(format!(
            "orchestra sample rate {sample_rate} must be in 8000..=192000 Hz"
        )));
    }
    let plan_ticks = score.bars as u64 * 4 * ORCHESTRA_PPQN as u64;
    let tempo_events: Vec<(u64, u32)> = match &score.conductor {
        Some(plan) => plan.tempo_events(ORCHESTRA_PPQN),
        None => vec![(0, (60_000_000.0 / score.bpm as f64).round() as u32)],
    };
    let map = TempoMap::new(ORCHESTRA_PPQN, &tempo_events)?;
    Ok(map.frame_at_tick(plan_ticks, sample_rate))
}

// ---------------------------------------------------------------------------
// Master Orchestra: deterministic composition
// ---------------------------------------------------------------------------

/// Arrangement style for [`compose_orchestra`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum OrchestraStyle {
    /// Big cinematic orchestra: full strings, four-part choir, brass, winds,
    /// piano, harp, timpani, cymbals and drum kit (18 sections).
    Epic,
    /// Chamber ensemble: strings, piano, clarinet, flute, harp, pizzicato (9).
    Chamber,
    /// Hybrid cinematic: strings/choir/horns + piano/organ + synth
    /// lead/bass/pad + percussion (14).
    Hybrid,
    /// Arcade orchestra: chiptune lead/pad/bass on top of strings, choir,
    /// brass, piano, harp and percussion (12).
    Arcade,
}

impl OrchestraStyle {
    /// All styles in display order.
    pub const ALL: [Self; 4] = [Self::Epic, Self::Chamber, Self::Hybrid, Self::Arcade];

    /// Stable identifier.
    pub const fn id(self) -> &'static str {
        match self {
            Self::Epic => "epic",
            Self::Chamber => "chamber",
            Self::Hybrid => "hybrid",
            Self::Arcade => "arcade",
        }
    }

    /// Russian label.
    pub const fn label_ru(self) -> &'static str {
        match self {
            Self::Epic => "Эпический оркестр",
            Self::Chamber => "Камерный ансамбль",
            Self::Hybrid => "Гибридный оркестр",
            Self::Arcade => "Аркадный оркестр",
        }
    }

    /// English label.
    pub const fn label_en(self) -> &'static str {
        match self {
            Self::Epic => "Epic orchestra",
            Self::Chamber => "Chamber ensemble",
            Self::Hybrid => "Hybrid orchestra",
            Self::Arcade => "Arcade orchestra",
        }
    }

    /// Parses a style id.
    pub fn parse(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|style| style.id() == id)
    }
}

/// Deterministic SplitMix64 generator (no external crates).
struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Self(seed ^ 0x9E37_79B9_7F4A_7C15)
    }

    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn below(&mut self, n: u64) -> u64 {
        if n == 0 {
            0
        } else {
            self.next() % n
        }
    }
}

fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut hash = 0xCBF2_9CE4_8422_2325_u64;
    for &byte in bytes {
        hash ^= byte as u64;
        hash = hash.wrapping_mul(0x0000_0100_0000_01B3);
    }
    hash
}

fn scale_note(root_midi: i32, scale: PatternScale, degree: i32) -> i32 {
    let intervals = scale.intervals();
    let n = intervals.len() as i32;
    let octave = degree.div_euclid(n);
    let index = degree.rem_euclid(n) as usize;
    root_midi + octave * 12 + intervals[index] as i32
}

fn clamp_note(step: u16, length: u16, midi: i32, velocity: u8) -> OrchestraNote {
    OrchestraNote {
        start_step: step,
        length_steps: length.max(1),
        midi: midi.clamp(0, 127) as u8,
        velocity: velocity.clamp(1, 127),
    }
}

/// Intensity phase 0 (suspense) .. 3 (climax) for a bar in a score.
pub fn orchestra_intensity_at(bar: u16, bars: u16) -> u8 {
    if bars <= 1 {
        return 2;
    }
    let quarter = ((bar as u32 * 4) / bars as u32).min(3) as u8;
    match quarter {
        0 => {
            if bar == 0 {
                0
            } else {
                1
            }
        }
        1 => 2,
        2 => 3,
        _ => {
            if bar + 1 >= bars {
                1
            } else {
                2
            }
        }
    }
}

/// Progression in scale degrees per bar for a style (4-bar cycle).
fn style_progression(style: OrchestraStyle) -> &'static [i32; 4] {
    match style {
        OrchestraStyle::Epic => &[0, 5, 3, 4],
        OrchestraStyle::Chamber => &[0, 3, 5, 4],
        OrchestraStyle::Hybrid => &[0, 5, 2, 6],
        OrchestraStyle::Arcade => &[0, 5, 3, 4],
    }
}

/// Chord voicing on the 16th grid: `[start_step, length_steps]`.
const MELODY_RHYTHMS: [&[(u16, u16)]; 6] = [
    &[(0, 4), (4, 2), (6, 2), (8, 4), (12, 4)],
    &[(0, 2), (2, 2), (4, 4), (8, 2), (10, 2), (12, 4)],
    &[(0, 3), (3, 3), (6, 2), (8, 4), (12, 2), (14, 2)],
    &[(0, 4), (4, 4), (8, 2), (10, 2), (12, 4)],
    &[(0, 6), (6, 2), (8, 4), (12, 2), (14, 2)],
    &[(0, 8), (8, 4), (12, 4)],
];

struct BarHarmony {
    root_degree: i32,
    triad: [i32; 3],
    bass: i32,
}

fn harmony_for_bar(style: OrchestraStyle, root_midi: u8, scale: PatternScale, bar: u16) -> BarHarmony {
    let degree = style_progression(style)[bar as usize % 4];
    let root = root_midi as i32;
    let triad = [
        scale_note(root - 12, scale, degree),
        scale_note(root - 12, scale, degree + 2),
        scale_note(root - 12, scale, degree + 4),
    ];
    let bass = scale_note(root - 24, scale, degree).max(28);
    BarHarmony {
        root_degree: degree,
        triad,
        bass,
    }
}

/// Deterministic melody notes for the whole score (absolute steps).
fn compose_melody(
    style: OrchestraStyle,
    root_midi: u8,
    scale: PatternScale,
    bars: u16,
    rng: &mut Rng,
) -> Vec<Vec<OrchestraNote>> {
    let base_degree = 7_i32; // one octave above the root
    let mut degree = base_degree;
    let mut out = Vec::with_capacity(bars as usize);
    let mut phrase = Vec::new();
    for bar in 0..bars {
        let intensity = orchestra_intensity_at(bar, bars);
        if phrase.is_empty() || bar % 4 == 0 {
            // A fresh 4-bar phrase: 3 contours, deterministic per seed.
            phrase.clear();
            for _ in 0..4 {
                let step = match rng.below(5) {
                    0 => -1,
                    1 => -2,
                    2 => 1,
                    3 => 2,
                    _ => 0,
                };
                phrase.push(step);
            }
        }
        let contour = phrase[bar as usize % 4];
        let harmony = harmony_for_bar(style, root_midi, scale, bar);
        let rhythm = if intensity == 0 {
            &MELODY_RHYTHMS[5]
        } else {
            MELODY_RHYTHMS[(bar as usize + rng.below(2) as usize) % 5]
        };
        let mut notes = Vec::new();
        for (start, len) in rhythm {
            degree = (degree + contour).clamp(4, 11);
            let mut midi = scale_note(root_midi as i32, scale, degree);
            // Resolve to a chord tone at phrase ends and on long notes.
            if (*len >= 4 && (bar + 1) % 2 == 0) || (bar + 1 == bars && *start >= 8) {
                let candidate = scale_note(root_midi as i32, scale, harmony.root_degree + 7);
                midi = if (degree - 7 - harmony.root_degree).rem_euclid(7) == 0 {
                    scale_note(root_midi as i32, scale, 7 + harmony.root_degree)
                } else {
                    candidate
                };
            }
            let velocity = match intensity {
                0 => 58,
                1 => 70,
                2 => 86,
                _ => 104,
            };
            notes.push(clamp_note(
                bar * ORCHESTRA_STEPS_PER_BAR + *start,
                *len,
                midi,
                velocity,
            ));
        }
        out.push(notes);
    }
    out
}

fn sustained_chord_part(
    harmony: &BarHarmony,
    bar: u16,
    bar_len: u16,
    voice: usize,
    octave_offset: i32,
    velocity: u8,
) -> Vec<OrchestraNote> {
    let base = harmony.triad[voice % 3] + octave_offset;
    let start = bar * ORCHESTRA_STEPS_PER_BAR;
    vec![clamp_note(start, bar_len, base, velocity)]
}

fn note_from_degree(
    step: u16,
    len: u16,
    root_midi: u8,
    scale: PatternScale,
    degree: i32,
    velocity: u8,
) -> OrchestraNote {
    clamp_note(step, len, scale_note(root_midi as i32, scale, degree), velocity)
}

struct ComposeCtx {
    style: OrchestraStyle,
    root_midi: u8,
    scale: PatternScale,
    bars: u16,
    rng: Rng,
    melody: Vec<Vec<OrchestraNote>>,
}

impl ComposeCtx {
    fn harmony(&self, bar: u16) -> BarHarmony {
        harmony_for_bar(self.style, self.root_midi, self.scale, bar)
    }
}

fn part_melody(ctx: &mut ComposeCtx, section: &str, octave_shift: i32, min_intensity: u8) -> OrchestraPart {
    let mut notes = Vec::new();
    for bar in 0..ctx.bars {
        if orchestra_intensity_at(bar, ctx.bars) < min_intensity {
            continue;
        }
        for note in &ctx.melody[bar as usize] {
            let midi = note.midi as i32 + octave_shift * 12;
            if octave_shift == 0 && ctx.rng.below(7) == 0 {
                // Light ornamentation: an upper-neighbour 16th echo.
                let echo = clamp_note(note.start_step + note.length_steps.saturating_sub(1).min(1), 1, midi + 2, note.velocity.saturating_sub(18).max(30));
                notes.push(echo);
            }
            notes.push(clamp_note(note.start_step, note.length_steps, midi, note.velocity));
        }
    }
    OrchestraPart::new(section, notes, 1.0)
}

fn part_harmony_line(ctx: &mut ComposeCtx, section: &str, degree_shift: i32, min_intensity: u8) -> OrchestraPart {
    let mut notes = Vec::new();
    for bar in 0..ctx.bars {
        let intensity = orchestra_intensity_at(bar, ctx.bars);
        if intensity < min_intensity {
            continue;
        }
        let harmony = ctx.harmony(bar);
        let start = bar * ORCHESTRA_STEPS_PER_BAR;
        let vel = 58 + intensity * 8;
        // Two half-bar notes: chord third and chord fifth.
        notes.push(note_from_degree(start, 8, ctx.root_midi, ctx.scale, harmony.root_degree + 2 + degree_shift, vel));
        notes.push(note_from_degree(start + 8, 8, ctx.root_midi, ctx.scale, harmony.root_degree + 4 + degree_shift, vel.saturating_sub(4)));
    }
    OrchestraPart::new(section, notes, 1.0)
}

fn part_sustain(ctx: &ComposeCtx, section: &str, voice: usize, octave_offset: i32, min_intensity: u8, base_vel: u8) -> OrchestraPart {
    let mut notes = Vec::new();
    for bar in 0..ctx.bars {
        let intensity = orchestra_intensity_at(bar, ctx.bars);
        if intensity < min_intensity {
            continue;
        }
        let harmony = ctx.harmony(bar);
        let vel = (base_vel + intensity * 9).min(120);
        notes.extend(sustained_chord_part(&harmony, bar, 16, voice, octave_offset, vel));
    }
    OrchestraPart::new(section, notes, 1.0)
}

fn part_bass(ctx: &ComposeCtx, section: &str, pattern: u8, min_intensity: u8, octave_up: i32) -> OrchestraPart {
    let mut notes = Vec::new();
    for bar in 0..ctx.bars {
        let intensity = orchestra_intensity_at(bar, ctx.bars);
        if intensity < min_intensity {
            continue;
        }
        let harmony = ctx.harmony(bar);
        let root = harmony.bass + octave_up * 12;
        let fifth = scale_note(ctx.root_midi as i32 - 24 + octave_up * 12, ctx.scale, harmony.root_degree + 4).max(28);
        let start = bar * ORCHESTRA_STEPS_PER_BAR;
        let vel = 70 + intensity * 8;
        match pattern {
            0 => {
                notes.push(clamp_note(start, 8, root, vel));
                notes.push(clamp_note(start + 8, 8, root, vel.saturating_sub(4)));
            }
            1 => {
                // Driving eighths with a fifth on the off-beat.
                for i in 0..4 {
                    let step = start + i * 4;
                    let midi = if i == 3 { fifth } else { root };
                    notes.push(clamp_note(step, 3, midi, vel));
                }
            }
            _ => {
                notes.push(clamp_note(start, 16, root, vel));
            }
        }
    }
    OrchestraPart::new(section, notes, 1.0)
}

fn part_arpeggio(ctx: &ComposeCtx, section: &str, step_len: u16, notes_per_bar: u16, octave: i32, min_intensity: u8, base_vel: u8) -> OrchestraPart {
    let mut notes = Vec::new();
    let order = [0_usize, 1, 2, 1, 2, 0, 1, 2, 0, 1, 2, 1, 2, 0, 1, 2];
    for bar in 0..ctx.bars {
        let intensity = orchestra_intensity_at(bar, ctx.bars);
        if intensity < min_intensity {
            continue;
        }
        let harmony = ctx.harmony(bar);
        let start = bar * ORCHESTRA_STEPS_PER_BAR;
        let count = notes_per_bar.min(ORCHESTRA_STEPS_PER_BAR / step_len);
        for i in 0..count {
            let voice = order[(i as usize + bar as usize) % order.len()];
            let midi = harmony.triad[voice] + octave * 12;
            let vel = (base_vel + intensity * 8 + if i % 4 == 0 { 6 } else { 0 }).min(118);
            notes.push(clamp_note(start + i * step_len, step_len, midi, vel));
        }
    }
    OrchestraPart::new(section, notes, 1.0)
}

fn part_harp(ctx: &mut ComposeCtx, section: &str) -> OrchestraPart {
    let mut notes = Vec::new();
    let order = [0_usize, 1, 2, 3, 4, 3, 2, 1];
    for bar in 0..ctx.bars {
        let intensity = orchestra_intensity_at(bar, ctx.bars);
        let harmony = ctx.harmony(bar);
        let start = bar * ORCHESTRA_STEPS_PER_BAR;
        let count = if intensity == 0 { 8 } else { 16 };
        let step_len = 16 / count;
        let extra = [
            harmony.triad[0] + 12,
            harmony.triad[1] + 12,
            harmony.triad[2] + 12,
            harmony.triad[0] + 24,
        ];
        let vel = 46 + intensity * 8;
        for i in 0..count {
            let idx = order[(i as usize + bar as usize) % order.len()];
            let midi = if idx < 3 { harmony.triad[idx] + 12 } else { extra[idx - 3] };
            notes.push(clamp_note(start + i * step_len, step_len, midi, vel + if i % 4 == 0 { 5 } else { 0 }));
        }
        // Occasional glissando into the next bar at the climax.
        if intensity >= 2 && bar + 1 < ctx.bars {
            let gliss = [0_i32, 2, 4, 5, 7, 9, 11];
            for (k, degree) in gliss.iter().enumerate() {
                notes.push(note_from_degree(start + 16 - (gliss.len() as u16 - k as u16), 1, ctx.root_midi, ctx.scale, harmony.root_degree + 12 + degree - 7, vel + 4));
            }
        }
    }
    OrchestraPart::new(section, notes, 1.0)
}

fn part_timpani(ctx: &ComposeCtx, section: &str, min_intensity: u8) -> OrchestraPart {
    let mut notes = Vec::new();
    for bar in 0..ctx.bars {
        let intensity = orchestra_intensity_at(bar, ctx.bars);
        if intensity < min_intensity {
            continue;
        }
        let harmony = ctx.harmony(bar);
        let root = (harmony.bass + 12).clamp(36, 55);
        let fifth = scale_note(ctx.root_midi as i32 - 12, ctx.scale, harmony.root_degree + 4).clamp(36, 55);
        let start = bar * ORCHESTRA_STEPS_PER_BAR;
        let vel = 78 + intensity * 10;
        notes.push(clamp_note(start, 2, root, vel));
        if intensity >= 2 {
            notes.push(clamp_note(start + 6, 2, root, vel - 14));
            notes.push(clamp_note(start + 8, 2, fifth, vel - 6));
            notes.push(clamp_note(start + 14, 2, fifth, vel - 18));
        }
        if intensity >= 3 {
            notes.push(clamp_note(start + 12, 2, root, vel - 4));
        }
    }
    OrchestraPart::new(section, notes, 1.0)
}

fn part_taiko(ctx: &ComposeCtx, section: &str, min_intensity: u8) -> OrchestraPart {
    let mut notes = Vec::new();
    for bar in 0..ctx.bars {
        let intensity = orchestra_intensity_at(bar, ctx.bars);
        if intensity < min_intensity {
            continue;
        }
        let start = bar * ORCHESTRA_STEPS_PER_BAR;
        let vel = 72 + intensity * 9;
        // Melodic taiko (factory "Taiko" patch): low root/fifth pulse.
        let midi = 36;
        notes.push(clamp_note(start, 4, midi, vel));
        if intensity >= 2 {
            notes.push(clamp_note(start + 4, 2, midi, vel - 12));
            notes.push(clamp_note(start + 8, 4, midi, vel - 4));
            notes.push(clamp_note(start + 12, 2, midi + 5, vel - 10));
            notes.push(clamp_note(start + 14, 2, midi, vel - 6));
        }
    }
    OrchestraPart::new(section, notes, 1.0)
}

fn part_cymbal(_ctx: &ComposeCtx, section: &str, bars_count: u16) -> OrchestraPart {
    let mut notes = Vec::new();
    // Reverse cymbal swell into the climax plus crashes on the last bar.
    let climax_bar = ((bars_count as u32 * 2) / 4) as u16;
    if climax_bar > 0 {
        let start = climax_bar * ORCHESTRA_STEPS_PER_BAR - 8;
        notes.push(clamp_note(start, 8, 60, 84));
    }
    for bar in 0..bars_count {
        let intensity = orchestra_intensity_at(bar, bars_count);
        if intensity >= 3 && bar % 2 == 0 {
            notes.push(clamp_note(bar * ORCHESTRA_STEPS_PER_BAR, 4, 64, 96));
        }
    }
    if notes.is_empty() {
        notes.push(clamp_note(0, 4, 60, 70));
    }
    OrchestraPart::new(section, notes, 1.0)
}

fn part_drums(ctx: &ComposeCtx, section: &str, style_hint: u8) -> OrchestraPart {
    let mut notes = Vec::new();
    for bar in 0..ctx.bars {
        let intensity = orchestra_intensity_at(bar, ctx.bars);
        let start = bar * ORCHESTRA_STEPS_PER_BAR;
        if intensity == 0 {
            if style_hint <= 1 {
                // Quiet suspense: soft heartbeat kick only.
                notes.push(clamp_note(start, 2, 36, 56));
                notes.push(clamp_note(start + 8, 2, 36, 48));
            }
            continue;
        }
        let vel = 78 + intensity * 9;
        // Kick on 1 and 3 (+ pickup at climax).
        notes.push(clamp_note(start, 2, 36, vel));
        notes.push(clamp_note(start + 8, 2, 35, vel - 6));
        if intensity >= 3 {
            notes.push(clamp_note(start + 14, 2, 36, vel - 16));
        }
        // Snare / clap on 2 and 4 from the build phase.
        if intensity >= 2 {
            notes.push(clamp_note(start + 4, 2, 38, vel - 10));
            notes.push(clamp_note(start + 12, 2, 38, vel - 4));
            if intensity >= 3 {
                notes.push(clamp_note(start + 15, 1, 40, vel - 20));
            }
        }
        // Hats / tambourine pulse.
        for i in 0..8 {
            let midi = if intensity >= 3 && i % 2 == 1 { 46 } else { 42 };
            let v = vel - 28 + if i % 2 == 0 { 6 } else { 0 };
            notes.push(clamp_note(start + i * 2, 1, midi, v.max(30)));
        }
        if intensity >= 3 {
            notes.push(clamp_note(start, 4, 49, vel + 6));
            notes.push(clamp_note(start + 4, 2, 54, vel - 20));
            // Fill into the next bar.
            if bar + 1 < ctx.bars {
                notes.push(clamp_note(start + 12, 1, 47, vel - 16));
                notes.push(clamp_note(start + 13, 1, 45, vel - 12));
                notes.push(clamp_note(start + 14, 1, 41, vel - 8));
                notes.push(clamp_note(start + 15, 1, 50, vel - 4));
            }
        }
    }
    OrchestraPart::new(section, notes, 1.0)
}

/// Default conductor preset for an orchestra style: `epic` follows the master
/// arc (suspense → build → climax → release), `chamber` holds the tempo,
/// `hybrid` manoeuvres and `arcade` builds up.
pub const fn default_conductor_preset(style: OrchestraStyle) -> ConductorPreset {
    match style {
        OrchestraStyle::Epic => ConductorPreset::MasterArc,
        OrchestraStyle::Chamber => ConductorPreset::Hold,
        OrchestraStyle::Hybrid => ConductorPreset::Maneuver,
        OrchestraStyle::Arcade => ConductorPreset::Build,
    }
}

/// Generates an original, deterministic master-orchestra score with the
/// style's default conductor preset (see [`default_conductor_preset`]).
///
/// The form follows a four-phase arc: quiet suspense intro → build → climax
/// → release. All notes come from the chosen scale, the seeded melody and the
/// style's harmonic progression; no external data is used.
pub fn compose_orchestra(
    style: OrchestraStyle,
    root_midi: u8,
    scale: PatternScale,
    bpm: u16,
    bars: u16,
    seed: u64,
) -> Result<OrchestraScore> {
    compose_orchestra_conducted(
        style,
        root_midi,
        scale,
        bpm,
        bars,
        seed,
        default_conductor_preset(style),
    )
}

/// Like [`compose_orchestra`] but with an explicit conductor preset: `hold`,
/// `build`, `slowdown`, `suspense`, `maneuver` or `master-arc`.
pub fn compose_orchestra_conducted(
    style: OrchestraStyle,
    root_midi: u8,
    scale: PatternScale,
    bpm: u16,
    bars: u16,
    seed: u64,
    preset: ConductorPreset,
) -> Result<OrchestraScore> {
    if !(36..=84).contains(&root_midi) {
        return Err(AudioError::InvalidArgument(format!(
            "orchestra root_midi {root_midi} must be in 36..=84"
        )));
    }
    if !(MIN_ORCHESTRA_BPM..=MAX_ORCHESTRA_BPM).contains(&bpm) {
        return Err(AudioError::InvalidArgument(format!(
            "orchestra bpm {bpm} must be in {MIN_ORCHESTRA_BPM}..={MAX_ORCHESTRA_BPM}"
        )));
    }
    if !(1..=MAX_ORCHESTRA_BARS).contains(&bars) {
        return Err(AudioError::InvalidArgument(format!(
            "orchestra bars {bars} must be in 1..={MAX_ORCHESTRA_BARS}"
        )));
    }
    let mut rng = Rng::new(seed ^ fnv1a64(style.id().as_bytes()));
    let melody = compose_melody(style, root_midi, scale, bars, &mut rng);
    let mut ctx = ComposeCtx {
        style,
        root_midi,
        scale,
        bars,
        rng,
        melody,
    };

    let parts: Vec<OrchestraPart> = match style {
        OrchestraStyle::Epic => vec![
            part_melody(&mut ctx, "violins1", 0, 1),
            part_harmony_line(&mut ctx, "violins2", 2, 1),
            part_sustain(&ctx, "violas", 1, 0, 1, 52),
            part_sustain(&ctx, "celli", 0, -1, 1, 56),
            part_bass(&ctx, "basses", 0, 1, 0),
            part_sustain(&ctx, "choir_soprano", 2, 12, 1, 50),
            part_sustain(&ctx, "choir_alto", 1, 12, 1, 48),
            part_sustain(&ctx, "choir_tenor", 0, 0, 2, 52),
            part_sustain(&ctx, "choir_bass", 0, -12, 2, 54),
            part_sustain(&ctx, "horns", 1, 0, 2, 60),
            part_melody(&mut ctx, "trumpets", 0, 3),
            part_sustain(&ctx, "trombones", 0, -12, 2, 56),
            part_melody(&mut ctx, "flutes", 1, 2),
            part_arpeggio(&ctx, "piano", 2, 8, 0, 1, 58),
            part_harp(&mut ctx, "harp"),
            part_timpani(&ctx, "timpani", 2),
            part_cymbal(&ctx, "cymbal", bars),
            part_drums(&ctx, "drums", 0),
        ],
        OrchestraStyle::Chamber => vec![
            part_melody(&mut ctx, "violins1", 0, 1),
            part_harmony_line(&mut ctx, "violins2", 2, 1),
            part_sustain(&ctx, "violas", 1, 0, 1, 52),
            part_sustain(&ctx, "celli", 0, -1, 1, 56),
            part_bass(&ctx, "celli", 2, 1, 1),
            part_arpeggio(&ctx, "piano", 2, 8, 0, 0, 54),
            part_harmony_line(&mut ctx, "clarinet", 4, 2),
            part_melody(&mut ctx, "flutes", 1, 3),
            part_harp(&mut ctx, "harp"),
            part_arpeggio(&ctx, "pizzicato", 4, 4, 0, 2, 56),
        ],
        OrchestraStyle::Hybrid => vec![
            part_sustain(&ctx, "strings_ensemble", 1, 12, 1, 54),
            part_melody(&mut ctx, "violins1", 0, 2),
            part_sustain(&ctx, "choir_alto", 1, 12, 1, 48),
            part_sustain(&ctx, "choir_bass", 0, -12, 2, 52),
            part_sustain(&ctx, "horns", 1, 0, 2, 60),
            part_arpeggio(&ctx, "piano", 2, 8, 0, 1, 56),
            part_sustain(&ctx, "organ", 2, 0, 3, 54),
            part_sustain(&ctx, "synth_pad", 1, 12, 1, 42),
            part_bass(&ctx, "synth_bass", 1, 1, 0),
            part_melody(&mut ctx, "synth_lead", 0, 3),
            part_arpeggio(&ctx, "celesta", 2, 8, 12, 2, 48),
            part_timpani(&ctx, "timpani", 2),
            part_taiko(&ctx, "taiko", 3),
            part_cymbal(&ctx, "cymbal", bars),
            part_drums(&ctx, "drums", 1),
        ],
        OrchestraStyle::Arcade => vec![
            part_melody(&mut ctx, "synth_lead", 0, 1),
            part_sustain(&ctx, "synth_pad", 1, 12, 1, 44),
            part_bass(&ctx, "synth_bass", 1, 1, 0),
            part_melody(&mut ctx, "violins1", 1, 2),
            part_sustain(&ctx, "choir_soprano", 2, 12, 2, 48),
            part_sustain(&ctx, "horns", 1, 0, 2, 56),
            part_arpeggio(&ctx, "celesta", 2, 8, 12, 0, 50),
            part_arpeggio(&ctx, "piano", 2, 8, 0, 1, 56),
            part_harp(&mut ctx, "harp"),
            part_timpani(&ctx, "timpani", 2),
            part_cymbal(&ctx, "cymbal", bars),
            part_drums(&ctx, "drums", 2),
        ],
    };

    // Short scores (e.g. 1 bar) may not reach every phase; drop silent parts
    // so the score stays valid and every listed section actually plays.
    let parts: Vec<OrchestraPart> = parts
        .into_iter()
        .filter(|part| !part.notes.is_empty())
        .collect();
    let conductor = ConductorPlan::from_preset(preset, bpm, bars)?;
    let score = OrchestraScore {
        title: format!(
            "Master Orchestra · {} · {} · seed {seed}",
            style.id(),
            preset.id()
        ),
        bpm,
        bars,
        parts,
        master_gain: 1.0,
        conductor: Some(conductor),
    };
    score.validate()?;
    Ok(score)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_covers_orchestra_families_with_valid_sections() {
        assert!(ORCHESTRA_SECTIONS.len() >= 30, "catalog has {}", ORCHESTRA_SECTIONS.len());
        let mut seen = std::collections::BTreeSet::new();
        for spec in ORCHESTRA_SECTIONS {
            assert!(seen.insert(spec.id), "duplicate section id {}", spec.id);
            assert!(!spec.name_ru.is_empty() && !spec.name_en.is_empty());
            assert!(spec.pan >= -1.0 && spec.pan <= 1.0, "{} pan", spec.id);
            assert!(spec.gain > 0.0 && spec.gain <= 2.0, "{} gain", spec.id);
            assert!((0.0..=1.0).contains(&spec.reverb_send), "{} send", spec.id);
            if !spec.drum {
                assert!(spec.program <= 127);
            }
            assert!(section_spec(spec.id).is_some());
        }
        for family in OrchestraFamily::ALL {
            assert!(
                ORCHESTRA_SECTIONS.iter().any(|s| s.family == family),
                "family {} has no sections",
                family.id()
            );
            assert_eq!(OrchestraFamily::parse(family.id()), Some(family));
            assert!(!family.label_ru().is_empty() && !family.label_en().is_empty());
        }
        assert_eq!(section_spec("violins1").unwrap().family, OrchestraFamily::Strings);
        assert_eq!(section_spec("choir_soprano").unwrap().family, OrchestraFamily::Choir);
        assert_eq!(section_spec("horns").unwrap().family, OrchestraFamily::Brass);
        assert_eq!(section_spec("flutes").unwrap().family, OrchestraFamily::Woodwinds);
        assert_eq!(section_spec("piano").unwrap().family, OrchestraFamily::Keyboards);
        assert_eq!(section_spec("harp").unwrap().family, OrchestraFamily::Harp);
        assert_eq!(section_spec("timpani").unwrap().family, OrchestraFamily::Percussion);
        assert_eq!(section_spec("drums").unwrap().family, OrchestraFamily::Drums);
        assert_eq!(section_spec("synth_lead").unwrap().family, OrchestraFamily::Synth);
        assert!(section_spec("nope").is_none());
        for style in OrchestraStyle::ALL {
            assert_eq!(OrchestraStyle::parse(style.id()), Some(style));
            assert!(!style.label_ru().is_empty() && !style.label_en().is_empty());
        }
    }

    #[test]
    fn validation_rejects_bad_scores() {
        let note = |start_step, length_steps, midi, velocity| OrchestraNote {
            start_step,
            length_steps,
            midi,
            velocity,
        };
        let base = OrchestraScore {
            title: "t".into(),
            bpm: 120,
            bars: 2,
            parts: vec![OrchestraPart::new("violins1", vec![note(0, 4, 72, 90)], 1.0)],
            master_gain: 1.0,
            conductor: None,
        };
        base.validate().unwrap();
        let mut bad = base.clone();
        bad.bpm = 10;
        assert!(bad.validate().is_err());
        let mut bad = base.clone();
        bad.bars = 0;
        assert!(bad.validate().is_err());
        let mut bad = base.clone();
        bad.parts.clear();
        assert!(bad.validate().is_err());
        let mut bad = base.clone();
        bad.parts[0].section = "unknown".into();
        assert!(bad.validate().is_err());
        let mut bad = base.clone();
        bad.parts[0].notes[0].length_steps = 0;
        assert!(bad.validate().is_err());
        let mut bad = base.clone();
        bad.parts[0].notes[0].start_step = 31;
        bad.parts[0].notes[0].length_steps = 2;
        assert!(bad.validate().is_err());
        let mut bad = base.clone();
        bad.parts[0].notes[0].velocity = 0;
        assert!(bad.validate().is_err());
        let mut bad = base.clone();
        bad.parts[0].notes = vec![note(0, 4, 72, 90), note(2, 4, 72, 80)];
        assert!(bad.validate().is_err(), "overlapping same pitch");
        let mut bad = base.clone();
        bad.parts = vec![OrchestraPart::new("drums", vec![note(0, 2, 20, 90)], 1.0)];
        assert!(bad.validate().is_err(), "drum key out of 27..=87");
        let mut bad = base.clone();
        bad.parts[0].gain = 0.0;
        assert!(bad.validate().is_err());
        let mut bad = base.clone();
        bad.master_gain = f32::NAN;
        assert!(bad.validate().is_err());
        // A conductor that does not span the score bars is rejected.
        let mut bad = base;
        bad.conductor = Some(ConductorPlan::from_preset(ConductorPreset::Hold, 120, 1).unwrap());
        assert!(bad.validate().is_err());
    }

    #[test]
    fn compose_orchestra_is_deterministic_and_uses_all_orchestra_families() {
        for style in OrchestraStyle::ALL {
            let a = compose_orchestra(style, 60, PatternScale::NaturalMinor, 120, 8, 7).unwrap();
            let b = compose_orchestra(style, 60, PatternScale::NaturalMinor, 120, 8, 7).unwrap();
            assert_eq!(a, b, "{} must be deterministic", style.id());
            let c = compose_orchestra(style, 60, PatternScale::NaturalMinor, 120, 8, 8).unwrap();
            assert_ne!(a.note_count() == 0, true);
            assert!(a.parts.len() >= 9 && a.parts.len() <= MAX_ORCHESTRA_PARTS, "{} parts {}", style.id(), a.parts.len());
            assert!(a.note_count() > c.note_count() / 100);
            let ids = a.section_ids();
            assert!(ids.contains(&"violins1"), "{}", style.id());
            // Epic must include every orchestral family (strings, choir, brass,
            // woodwinds, keyboards, harp, percussion, drums).
            if style == OrchestraStyle::Epic {
                for fam in [
                    OrchestraFamily::Strings,
                    OrchestraFamily::Choir,
                    OrchestraFamily::Brass,
                    OrchestraFamily::Woodwinds,
                    OrchestraFamily::Keyboards,
                    OrchestraFamily::Harp,
                    OrchestraFamily::Percussion,
                    OrchestraFamily::Drums,
                ] {
                    assert!(
                        a.parts.iter().any(|p| section_spec(&p.section).unwrap().family == fam),
                        "epic orchestra lacks {}",
                        fam.id()
                    );
                }
            }
            assert!(compose_orchestra(style, 10, PatternScale::Major, 120, 8, 1).is_err());
            assert!(compose_orchestra(style, 60, PatternScale::Major, 120, 0, 1).is_err());
            assert!(compose_orchestra(style, 60, PatternScale::Major, 60, 33, 1).is_err());
        }
    }

    #[test]
    fn render_orchestra_mixes_sections_stereo_and_is_deterministic() {
        // Small chamber score at a low rate keeps the debug test fast while
        // still exercising pan, reverb, limiter and the master bus.
        let score = compose_orchestra(OrchestraStyle::Chamber, 60, PatternScale::NaturalMinor, 240, 2, 3).unwrap();
        let (buffer, stats) = render_orchestra(&score, 8_000).unwrap();
        assert_eq!(buffer.channels(), 2);
        assert_eq!(buffer.sample_rate(), 8_000);
        assert!(buffer.frames() as f64 >= 2.0 * 8_000.0, "frames {}", buffer.frames());
        assert_eq!(stats.parts_rendered, score.parts.len());
        assert!(stats.voices_started > 0);
        assert!(stats.output_peak > 0.02 && stats.output_peak <= 1.0001, "peak {}", stats.output_peak);
        assert!(stats.output_rms > 0.002, "rms {}", stats.output_rms);
        assert!(buffer.samples().iter().all(|s| s.is_finite()));
        // Stereo: left and right differ because of panning.
        let (mut l, mut r) = (0.0_f64, 0.0_f64);
        for frame in buffer.samples().chunks(2) {
            l += (frame[0] as f64).powi(2);
            r += (frame[1] as f64).powi(2);
        }
        assert!(l > 0.0 && r > 0.0 && (l - r).abs() > 1e-6, "panning must matter ({l} vs {r})");
        let (again, _) = render_orchestra(&score, 8_000).unwrap();
        assert_eq!(buffer.samples(), again.samples(), "render must be deterministic");
        assert!(render_orchestra(&score, 4_000).is_err());
    }

    #[test]
    fn render_epic_orchestra_at_48k_is_non_silent_and_limited() {
        // One bar at 240 BPM (~1 s + tail) at the real 48 kHz rate: 18 parts.
        let score = compose_orchestra(OrchestraStyle::Epic, 62, PatternScale::NaturalMinor, 240, 1, 11).unwrap();
        let (buffer, stats) = render_orchestra(&score, 48_000).unwrap();
        assert_eq!(buffer.sample_rate(), 48_000);
        assert!(stats.parts_rendered >= 16, "bars=1 epic parts {}", stats.parts_rendered);
        assert!(stats.parts_rendered <= 18);
        assert!(stats.output_peak > 0.05 && stats.output_peak <= 1.0001);
        assert!(stats.output_rms > 0.005);
        assert!(buffer.frames() > 48_000);
    }

    #[test]
    fn conductor_changes_tempo_duration_and_dynamics_in_render_and_smf() {
        let hold =
            compose_orchestra_conducted(OrchestraStyle::Chamber, 60, PatternScale::NaturalMinor, 120, 2, 5, ConductorPreset::Hold)
                .unwrap();
        let build =
            compose_orchestra_conducted(OrchestraStyle::Chamber, 60, PatternScale::NaturalMinor, 120, 2, 5, ConductorPreset::Build)
                .unwrap();
        let hold_dur = orchestra_duration_seconds(&hold).unwrap();
        let build_dur = orchestra_duration_seconds(&build).unwrap();
        assert!((hold_dur - 4.0).abs() < 0.01, "hold {hold_dur}");
        assert!(build_dur > 4.3, "build starts slow: {build_dur}");
        let hold_frames = orchestra_plan_frames(&hold, 8_000).unwrap();
        let build_frames = orchestra_plan_frames(&build, 8_000).unwrap();
        assert_eq!(hold_frames, 32_000);
        assert!(build_frames > hold_frames);
        let (hold_buf, _) = render_orchestra(&hold, 8_000).unwrap();
        let (build_buf, _) = render_orchestra(&build, 8_000).unwrap();
        assert!(build_buf.frames() > hold_buf.frames());
        assert!(build_buf.peak() > 0.02);

        // The SMF carries the fine tempo map and CC11 dynamics on every part.
        let smf = orchestra_to_smf(&build).unwrap();
        let map = smf.tempo_map().unwrap();
        let first_us = map.tempo_at_tick(0);
        assert!((first_us as i64 - 581_395).abs() <= 2, "first tempo {first_us}");
        let last_tempo = map.tempo_at_tick(7 * 480 + 240);
        assert!(last_tempo < 450_000, "build ends fast: {last_tempo}");
        let mut cc11_values = std::collections::BTreeSet::new();
        for track in &smf.tracks[1..] {
            for ev in &track.events {
                if let SmfEvent::Channel(ChannelMessage::ControlChange {
                    controller: 11,
                    value,
                    ..
                }) = &ev.event
                {
                    cc11_values.insert(*value);
                }
            }
        }
        assert!(cc11_values.len() > 3, "dynamics must change over time: {cc11_values:?}");
        assert!(*cc11_values.iter().max().unwrap() > *cc11_values.iter().min().unwrap() + 30);
        // The tuned render uses the same plan as the SMF.
        let (min_bpm, max_bpm) = build.conductor.as_ref().unwrap().tempo_range();
        assert!(min_bpm < 110.0 && max_bpm > 145.0, "{min_bpm}..{max_bpm}");
    }

    #[test]
    fn orchestra_to_smf_has_conductor_parts_and_drum_channel() {
        let score = compose_orchestra_conducted(
            OrchestraStyle::Arcade,
            60,
            PatternScale::Major,
            120,
            2,
            5,
            ConductorPreset::Hold,
        )
        .unwrap();
        let smf = orchestra_to_smf(&score).unwrap();
        assert_eq!(smf.format, 1);
        assert_eq!(smf.tracks.len(), score.parts.len() + 1);
        let mut drum_notes = 0_usize;
        for track in &smf.tracks[1..] {
            for ev in &track.events {
                if let SmfEvent::Channel(ChannelMessage::NoteOn { channel, .. }) = &ev.event {
                    if *channel == 9 {
                        drum_notes += 1;
                    }
                }
            }
        }
        assert!(drum_notes > 0, "drum part must use channel 9");
        // Program rounding + MP3 renderer compatibility: writing and parsing
        // the SMF back yields the same tempo map.
        let bytes = crate::midi::write_smf(&smf).unwrap();
        let parsed = crate::midi::parse_smf(&bytes).unwrap();
        assert_eq!(parsed.tracks.len(), smf.tracks.len());
        assert_eq!(parsed.tempo_map().unwrap().tempo_at_tick(0), 500_000);
    }
}
