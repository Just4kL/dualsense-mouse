//! Lazy in-process Audio Engine service for the Just4Sense shell (0.2.11 stages 1–2).
//!
//! Loading and offline export never open the WASAPI device. `Player` is created
//! only on Play; Stop/drop closes the stream. The service owns the single
//! loaded source and exposes JSON snapshots + bounded WAV exports used by the
//! loopback `/api/audio/*` endpoints.

use dsm_audio::{
    decode_flac_with_options, encode_flac_with_options, encode_wav, integrated_lufs, parse_smf,
    read_wav_with_options, render_smf_with_stats, resample, true_peak_4x, AudioBuffer,
    Dither, FlacDecodeOptions, FlacEncodeOptions, InstrumentBank, Limiter, LiveEventOutcome,
    LivePlayer, PlaybackState, Player, RenderOptions, SampleFormat, Smf, SurroundPlayer,
    WavReadOptions, WavWriteOptions, DEFAULT_MUSIC_GAIN, LIVE_MAX_EVENTS_PER_SECOND,
    LIVE_MAX_VOICES, LIVE_QUEUE_CAPACITY,
};
use dsm_audio::learn::StyleCard;
use dsm_audio::music::{
    compose_tempo_layers, render_synced_layers, resolve_octave_bpm, schedule_transition, LayerMask,
    LayerRole, OctaveLock, PhaseAlign, Quantize, SyncSpec, SyncedLayerPlan, TempoGrid,
    TempoLockMode, TransitionKind, TransitionSpec,
};
use dsm_audio::director::{
    render_transition_stem, synthetic_reading, AdaptiveBank, AdaptiveMask, AdaptiveScore,
    AdaptiveState, MusicDirector, MusicPriority, ADAPTIVE_SCORE_SCHEMA, MUSIC_DIRECTOR_SCHEMA,
};
use dsm_audio::ambient::{
    render_ambient_spatial as render_ambient_core, AmbientMode, AmbientSpatialConfig, SpatialTarget,
};
use dsm_audio::mastering::song_studio_preset;
use dsm_audio::quality::QualityMetrics;
use dsm_audio::song::{
    compose_song, render_song_loop, render_song_loop_studio, suggest_style_for_card, SongBrief,
    SongMode, SongStyleId,
};
use dsm_audio::surround::{
    apply_bass_management, downmix_51_to_stereo, encode_wav_51, upmix_stereo_to_51,
    validate_surround_51, BassManagement, BassRoute, DownmixSettings, SurroundBuffer,
    SurroundMetrics, SurroundUpmixSettings, Wav51Format, SURROUND_51_CHANNELS,
    SURROUND_51_LAYOUT, WAVE_CHANNEL_MASK_51,
};
use dsm_audio::waiting::{render_waiting as render_waiting_core, WaitingConfig};
use dsm_audio::tempo::{analyze_music as analyze_tempo, TempoReaderConfig, TempoReading};
use serde_json::{json, Value};

/// Largest uploaded WAV/FLAC/MP3/MIDI payload accepted by the HTTP layer (32 MiB).
pub const MAX_AUDIO_SOURCE_BYTES: usize = 32 * 1024 * 1024;
/// Largest source duration accepted for playback/export (5 min).
pub const MAX_AUDIO_DURATION_SECONDS: f64 = 300.0;
/// Decoded PCM samples cap (interleaved): 30 Mi samples = 120 MiB as f32,
/// enough for 5 min of 48 kHz stereo audio inside the duration limit.
const MAX_DECODED_SAMPLES: usize = 30 * 1024 * 1024;
const RENDER_RATE: u32 = 48_000;
const DITHER_SEED: u64 = 0x4453_4D41_5544_494F;
const MIN_SOURCE_RATE: u32 = 8_000;
const MAX_SOURCE_RATE: u32 = 192_000;

/// Output container for conversion/export (local, offline).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AudioExportContainer {
    Wav,
    Flac,
}

impl AudioExportContainer {
    pub fn parse(value: &str) -> Result<Self, String> {
        match value.trim().to_ascii_lowercase().as_str() {
            "" | "wav" | "wave" => Ok(Self::Wav),
            "flac" => Ok(Self::Flac),
            _ => Err(format!(
                "контейнер экспорта {value:?} не поддерживается (wav/flac)"
            )),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AudioExportFormat {
    U8,
    I16,
    I32,
    F32,
}

impl AudioExportFormat {
    pub fn parse(value: &str) -> Result<Self, String> {
        match value.to_ascii_lowercase().as_str() {
            "u8" | "8" | "8bit" => Ok(Self::U8),
            "i16" | "16" | "16bit" => Ok(Self::I16),
            "i32" | "32" | "32bit" | "32int" => Ok(Self::I32),
            "f32" | "float" | "32float" => Ok(Self::F32),
            _ => Err(format!("формат экспорта {value:?} не поддерживается (u8/i16/i32/f32)")),
        }
    }

    pub fn id(self) -> &'static str {
        match self {
            Self::U8 => "u8",
            Self::I16 => "i16",
            Self::I32 => "i32",
            Self::F32 => "f32",
        }
    }

    fn sample_format(self) -> SampleFormat {
        match self {
            Self::U8 => SampleFormat::U8,
            Self::I16 => SampleFormat::I16,
            Self::I32 => SampleFormat::I32,
            Self::F32 => SampleFormat::F32,
        }
    }
}

enum SourceKind {
    Wav(AudioBuffer),
    Midi(Smf),
}

struct LoadedSource {
    name: String,
    kind: &'static str,
    source_bytes: usize,
    duration_seconds: f64,
    sample_rate: u32,
    channels: u16,
    peak: Option<f32>,
    lufs: Option<f64>,
    source: SourceKind,
    rendered: Option<AudioBuffer>,
    render_stats: Option<dsm_audio::RenderStats>,
    midi_bytes: Option<Vec<u8>>,
}

/// Batches larger than this are rejected by the batch endpoint.
pub const MAX_ELECTRONIKA_EVENT_BATCH: usize = 256;

/// Prepared «Электроника» game-audio session (instruments, looping theme,
/// rendered cues and a preview buffer). Game playback uses the continuous
/// [`LivePlayer`] (looping music + mixed event cues, up to 128 events/s);
/// theme/preview listening uses a separate lazy [`Player`], so game audio never
/// disturbs the loaded Audio-screen source.
struct ElectronikaSession {
    bundle: crate::electronika_audio::GameAudioBundle,
    cue_index: std::collections::BTreeMap<String, usize>,
    cue_buffers: Vec<AudioBuffer>,
    live: Option<LivePlayer>,
    last_event: Option<String>,
    played_events: u64,
    last_outcome: Option<String>,
    last_batch: Option<(u32, u32, u32)>,
}

/// Offline Tempo Reader result for the currently loaded Audio source
/// (0.2.13-beta.3, `docs/TEMPO-READER.md`).
struct MusicAnalysisState {
    source_name: String,
    reading: TempoReading,
    card: StyleCard,
    duration_seconds: f32,
    analyze_ms: u64,
}

/// Prepared tempo-locked layer (4-bar loop rendered on an exact fractional
/// BPM grid; no integer tempo drift). Playback/export stay lazy.
struct MusicLayerSession {
    style: SongStyleId,
    seed: u64,
    mask: LayerMask,
    sync: SyncSpec,
    grid: TempoGrid,
    plan: SyncedLayerPlan,
    buffer: AudioBuffer,
    loop_frames: usize,
    render_ms: u64,
}

/// Adaptive score session (Step 5): four aligned loops + current state mix.
struct AdaptiveSession {
    score: AdaptiveScore,
    bank: AdaptiveBank,
    state: AdaptiveState,
    mask: AdaptiveMask,
    buffer: AudioBuffer,
    loop_frames: usize,
    render_ms: u64,
}

/// Active looped music playback (`LivePlayer`, one continuous WASAPI stream).
struct MusicPlayback {
    live: LivePlayer,
    target: String,
    label: String,
    loop_frames: usize,
    volume: f32,
    gain: f32,
}

/// Music sync preferences shared by tempo-lock / adaptive / transitions.
#[derive(Clone, Debug)]
struct MusicSyncState {
    lock: TempoLockMode,
    octave: OctaveLock,
    align: PhaseAlign,
    quantize: Quantize,
    max_bpm_error_pct: f32,
    crossfade_ms: u16,
    tempo: f32,
    auto_transitions: bool,
    last_retuned: bool,
    last_retune_reason: Option<String>,
}

impl Default for MusicSyncState {
    fn default() -> Self {
        Self {
            lock: TempoLockMode::Follow,
            octave: OctaveLock::Auto,
            align: PhaseAlign::Downbeat,
            quantize: Quantize::Bar,
            max_bpm_error_pct: 2.0,
            crossfade_ms: 120,
            tempo: 120.0,
            auto_transitions: true,
            last_retuned: false,
            last_retune_reason: None,
        }
    }
}

/// Cached beat-synced transition stem and its JSON report.
struct MusicTransitionSession {
    report: Value,
    _stem: AudioBuffer,
}

fn music_sync_spec(reading: &TempoReading, state: &MusicSyncState) -> SyncSpec {
    let mut spec = SyncSpec::from_reading(
        reading,
        state.lock,
        state.octave,
        state.align,
        state.quantize,
    );
    spec.max_bpm_error_pct = state.max_bpm_error_pct;
    spec.crossfade_ms = state.crossfade_ms;
    spec
}

/// Studio FX + master render session (0.2.14-beta.1 Step 2).
struct StudioSession {
    style: SongStyleId,
    buffer: AudioBuffer,
    report: Value,
}

fn quality_metrics_json(m: &QualityMetrics) -> Value {
    json!({
        "frames": m.frames,
        "sample_peak": m.sample_peak,
        "true_peak_4x": m.true_peak_4x,
        "rms_dbfs": m.rms_dbfs,
        "integrated_lufs": m.integrated_lufs,
        "dc_offset_left": m.dc_offset_left,
        "dc_offset_right": m.dc_offset_right,
        "click_count": m.click_count,
        "max_step": m.max_step,
    })
}

/// Cached generative bed (ambient or waiting) for status/export.
struct GenerativeSession {
    buffer: AudioBuffer,
    report: Value,
}

/// Cached 5.1 render + stereo downmix (Step 4, `/api/audio/surround/*`).
struct SurroundSession {
    surround: SurroundBuffer,
    downmix: AudioBuffer,
    report: Value,
    source: String,
}

/// Request options for a 5.1 surround render.
#[derive(Clone, Debug, Default)]
pub struct SurroundRenderOptions {
    /// `song` (default), `ambient`, `waiting` or `loaded`.
    pub source: String,
    /// Song style (`racer`/`toon`/`kitchen`/`ocean`, default `ocean`).
    pub style: Option<String>,
    /// Deterministic seed (source default when absent).
    pub seed: Option<u64>,
    /// Ambient mode (`lydian`/`dorian`/`aeolian`/`pentatonic`).
    pub mode: Option<String>,
    /// Song length in bars (`4..=8`, default 4).
    pub bars: Option<u16>,
    /// Ambient length (`8..=30 s`, default 8), waiting expected length
    /// (`6..=30 s`; absent = open-ended 30 s loop).
    pub duration_seconds: Option<f32>,
    /// Waiting urgency (`0..=1`).
    pub urgency: Option<f32>,
    /// Upmix overrides.
    pub centre_gain_db: Option<f32>,
    pub surround_gain_db: Option<f32>,
    pub lfe_gain_db: Option<f32>,
    pub ambient_bleed_db: Option<f32>,
    /// Apply bass management after the upmix (crossover 80 Hz, default off).
    pub bass_management: bool,
    pub bass_crossover_hz: Option<f32>,
    /// `fronts` (default), `fronts-centre` or `all-main`.
    pub bass_route: Option<String>,
}

pub struct AudioService {
    player: Option<Player>,
    volume: f32,
    source: Option<LoadedSource>,
    last_error: Option<String>,
    electronika: Option<ElectronikaSession>,
    electronika_player: Option<Player>,
    electronika_volume: f32,
    electronika_music_gain: f32,
    electronika_last_error: Option<String>,
    skin_player: Option<Player>,
    skin_ambient: Option<LivePlayer>,
    skin_last_sound: Option<String>,
    skin_last_error: Option<String>,
    music_analysis: Option<MusicAnalysisState>,
    music_layer: Option<MusicLayerSession>,
    music_last_error: Option<String>,
    music_director: MusicDirector,
    music_playback: Option<MusicPlayback>,
    music_adaptive: Option<AdaptiveSession>,
    music_sync: MusicSyncState,
    music_transition: Option<MusicTransitionSession>,
    studio_session: Option<StudioSession>,
    studio_last_error: Option<String>,
    ambient_session: Option<GenerativeSession>,
    waiting_session: Option<GenerativeSession>,
    ambient_last_error: Option<String>,
    waiting_last_error: Option<String>,
    surround_session: Option<SurroundSession>,
    surround_player: SurroundPlayer,
    surround_last_error: Option<String>,
}

impl Default for AudioService {
    fn default() -> Self {
        Self::new()
    }
}

impl AudioService {
    /// Creates an idle service without any audio device or thread.
    pub fn new() -> Self {
        Self {
            player: None,
            volume: 0.8,
            source: None,
            last_error: None,
            electronika: None,
            electronika_player: None,
            electronika_volume: 0.85,
            electronika_music_gain: DEFAULT_MUSIC_GAIN,
            electronika_last_error: None,
            skin_player: None,
            skin_ambient: None,
            skin_last_sound: None,
            skin_last_error: None,
            music_analysis: None,
            music_layer: None,
            music_last_error: None,
            music_director: MusicDirector::new(),
            music_playback: None,
            music_adaptive: None,
            music_sync: MusicSyncState::default(),
            music_transition: None,
            studio_session: None,
            studio_last_error: None,
            ambient_session: None,
            waiting_session: None,
            ambient_last_error: None,
            waiting_last_error: None,
            surround_session: None,
            surround_player: SurroundPlayer::new(),
            surround_last_error: None,
        }
    }

    /// Renders and plays a skin soundscape event (original procedural sounds).
    /// Offline failures (no WASAPI device) degrade gracefully into the status.
    pub fn play_skin_sound(
        &mut self,
        kind: &str,
        pan: f32,
        volume_percent: u8,
        style: Option<&str>,
    ) -> Result<Value, String> {
        let parsed = crate::skins::SkinSoundKind::parse(kind)
            .ok_or_else(|| format!("Неизвестный звук шкурки {kind:?}"))?;
        self.skin_last_sound = Some(parsed.id().to_string());
        self.skin_last_error = None;
        let volume_percent = volume_percent.min(100);
        let factor = (volume_percent as f32 / 60.0).clamp(0.0, 1.6);
        match parsed {
            crate::skins::SkinSoundKind::AmbientStop => {
                self.stop_skin_audio();
                return Ok(self.skin_audio_status_json());
            }
            crate::skins::SkinSoundKind::Ambient => {
                if let Some(mut old) = self.skin_ambient.take() {
                    old.stop();
                }
                let buffer = crate::skins::render_skin_sound_styled(parsed, 0.0, style)?;
                let ambient_volume = (0.32 * factor).clamp(0.0, 1.0);
                let mut live = LivePlayer::new(buffer, Vec::new(), ambient_volume, 0.85)
                    .map_err(|e| format!("Skin ambient: {e}"))?;
                let outcome = live.start();
                let (state, error) = match outcome {
                    Ok(()) => ("playing", None),
                    Err(e) => {
                        let message = format!("WASAPI: {e}");
                        self.skin_last_error = Some(message.clone());
                        ("unavailable", Some(message))
                    }
                };
                self.skin_ambient = Some(live);
                let mut status = self.skin_audio_status_json();
                status["state"] = json!(state);
                if let Some(error) = error {
                    status["error"] = json!(error);
                }
                return Ok(status);
            }
            _ => {
                let buffer = crate::skins::render_skin_sound_styled(parsed, pan, style)?;
                if self.skin_player.is_none() {
                    self.skin_player = Some(Player::new());
                }
                let player = self.skin_player.as_mut().expect("skin player");
                let _ = player.set_volume((0.55 * factor).clamp(0.0, 1.0));
                match player.play_buffer(buffer) {
                    Ok(()) => {
                        self.skin_last_error = None;
                        Ok(self.skin_audio_status_json())
                    }
                    Err(error) => {
                        let message = format!("WASAPI: {error}");
                        self.skin_last_error = Some(message.clone());
                        let mut status = self.skin_audio_status_json();
                        status["state"] = json!("unavailable");
                        status["error"] = json!(message);
                        Ok(status)
                    }
                }
            }
        }
    }

    pub fn stop_skin_audio(&mut self) {
        if let Some(mut player) = self.skin_player.take() {
            player.stop();
        }
        if let Some(mut live) = self.skin_ambient.take() {
            live.stop();
        }
    }

    pub fn skin_audio_status_json(&mut self) -> Value {
        let playback = self.skin_player.as_mut().map(|player| {
            let status = player.status();
            json!({
                "state": playback_state_id(status.state),
                "position_seconds": status.position_seconds,
                "duration_seconds": status.duration_seconds,
            })
        });
        let ambient_playing = self.skin_ambient.as_mut().map(|live| {
            let st = live.status();
            json!({
                "state": playback_state_id(st.state),
                "position_seconds": st.position_seconds,
                "loop_seconds": st.loop_seconds,
                "music_gain": st.music_gain,
            })
        });
        json!({
            "last_sound": self.skin_last_sound,
            "last_error": self.skin_last_error,
            "playback": playback,
            "ambient": ambient_playing,
            "volume_step": if let Some(player) = self.skin_player.as_mut() { player.volume() } else { 0.0 },
        })
    }

    /// Builds (offline, lazily — no WASAPI device is opened) the audio package
    /// for a game cartridge descriptor: suitable instruments, an 8-bar looping
    /// theme and one beeper cue per declared game sound. Replaces any previous
    /// session.
    pub fn prepare_electronika(&mut self, descriptor: &Value) -> Result<Value, String> {
        let parsed = crate::electronika_audio::GameDescriptor::parse(descriptor)?;
        let bundle = crate::electronika_audio::build_game_audio(&parsed)?;
        self.stop_electronika_live();
        self.stop_electronika_player();
        let mut cue_index = std::collections::BTreeMap::new();
        let mut cue_buffers = Vec::with_capacity(bundle.cues.len());
        for (index, cue) in bundle.cues.iter().enumerate() {
            cue_index.insert(cue.name.clone(), index);
            cue_buffers.push(cue.audio.clone());
        }
        self.electronika_last_error = None;
        self.electronika = Some(ElectronikaSession {
            bundle,
            cue_index,
            cue_buffers,
            live: None,
            last_event: None,
            played_events: 0,
            last_outcome: None,
            last_batch: None,
        });
        Ok(self.electronika_status_json())
    }

    /// Lazily creates the continuous live mixer (no device is opened until the
    /// first event starts the WASAPI stream).
    fn ensure_electronika_live(&mut self) -> Result<(), String> {
        let volume = self.electronika_volume;
        let music_gain = self.electronika_music_gain;
        let need = match &self.electronika {
            Some(session) => session.live.is_none(),
            None => return Err("Звук игры не подготовлен".into()),
        };
        if !need {
            return Ok(());
        }
        // A one-shot theme preview and the live game mix must not open two
        // devices at the same time.
        self.stop_electronika_player();
        let (theme, cues) = {
            let session = self
                .electronika
                .as_ref()
                .ok_or_else(|| "Звук игры не подготовлен".to_string())?;
            (session.bundle.theme.clone(), session.cue_buffers.clone())
        };
        let live = LivePlayer::new(theme, cues, volume, music_gain)
            .map_err(|e| format!("Live mixer: {e}"))?;
        if let Some(session) = self.electronika.as_mut() {
            session.live = Some(live);
        }
        Ok(())
    }

    /// Plays one prepared game cue through the continuous live mixer (starts
    /// the looping theme on the first event; opens WASAPI lazily).
    pub fn play_electronika_event(&mut self, name: &str) -> Result<Value, String> {
        let index = {
            let session = self
                .electronika
                .as_ref()
                .ok_or_else(|| "Звук игры не подготовлен".to_string())?;
            *session
                .cue_index
                .get(name)
                .ok_or_else(|| format!("Звуковое событие {name:?} не подготовлено"))?
        };
        self.ensure_electronika_live()?;
        let outcome: Result<LiveEventOutcome, String> = {
            let session = self
                .electronika
                .as_mut()
                .ok_or_else(|| "Звук игры не подготовлен".to_string())?;
            let live = session.live.as_mut().expect("live mixer was ensured");
            match live.play_event(index) {
                Ok(outcome) => Ok(outcome),
                Err(error) => {
                    let message = format!("WASAPI: {error}");
                    session.last_outcome = Some("error".into());
                    session.last_batch = None;
                    self.electronika_last_error = Some(message.clone());
                    Err(message)
                }
            }
        };
        let outcome = outcome?;
        let session = self.electronika.as_mut().expect("session exists");
        session.last_outcome = Some(outcome.id().to_string());
        session.last_batch = None;
        if outcome.accepted() {
            session.last_event = Some(name.to_string());
            session.played_events = session.played_events.saturating_add(1);
            self.electronika_last_error = None;
        }
        Ok(self.electronika_status_json())
    }

    /// Submits a batch of cue events (one HTTP round-trip per UI tick). The
    /// live mixer enforces the rolling 128 events/s window and returns counts.
    pub fn play_electronika_events(&mut self, names: &[String]) -> Result<Value, String> {
        if names.len() > MAX_ELECTRONIKA_EVENT_BATCH {
            return Err(format!(
                "Слишком большая пачка событий ({} > {})",
                names.len(),
                MAX_ELECTRONIKA_EVENT_BATCH
            ));
        }
        let mut indices = Vec::with_capacity(names.len());
        {
            let session = self
                .electronika
                .as_ref()
                .ok_or_else(|| "Звук игры не подготовлен".to_string())?;
            for name in names {
                let index = *session
                    .cue_index
                    .get(name)
                    .ok_or_else(|| format!("Звуковое событие {name:?} не подготовлено"))?;
                indices.push((index, name.as_str()));
            }
        }
        if names.is_empty() {
            return Ok(self.electronika_status_json());
        }
        self.ensure_electronika_live()?;
        let mut accepted: u32 = 0;
        let mut rate_limited: u32 = 0;
        let mut queue_full: u32 = 0;
        let mut last_accepted: Option<String> = None;
        {
            let session = self
                .electronika
                .as_mut()
                .ok_or_else(|| "Звук игры не подготовлен".to_string())?;
            let live = session.live.as_mut().expect("live mixer was ensured");
            for (index, name) in &indices {
                match live.play_event(*index) {
                    Ok(LiveEventOutcome::Accepted) => {
                        accepted = accepted.saturating_add(1);
                        last_accepted = Some((*name).to_string());
                    }
                    Ok(LiveEventOutcome::RateLimited) => rate_limited = rate_limited.saturating_add(1),
                    Ok(LiveEventOutcome::QueueFull) => queue_full = queue_full.saturating_add(1),
                    Err(error) => {
                        let message = format!("WASAPI: {error}");
                        session.last_outcome = Some("error".into());
                        self.electronika_last_error = Some(message.clone());
                        return Err(message);
                    }
                }
            }
            session.played_events = session.played_events.saturating_add(accepted as u64);
            if let Some(name) = last_accepted {
                session.last_event = Some(name);
            }
            session.last_batch = Some((accepted, rate_limited, queue_full));
            session.last_outcome = Some(if rate_limited > 0 || queue_full > 0 {
                "batch_limited".into()
            } else {
                "batch".into()
            });
        }
        if rate_limited == 0 && queue_full == 0 {
            self.electronika_last_error = None;
        }
        Ok(self.electronika_status_json())
    }

    /// Pauses the live mix (music and voices freeze, output fades to silence).
    pub fn pause_electronika(&mut self) -> Result<Value, String> {
        if let Some(session) = self.electronika.as_mut() {
            if let Some(live) = session.live.as_mut() {
                live.set_paused(true);
            }
            return Ok(self.electronika_status_json());
        }
        Err("Звук игры не подготовлен".into())
    }

    /// Resumes the paused live mix.
    pub fn resume_electronika(&mut self) -> Result<Value, String> {
        if let Some(session) = self.electronika.as_mut() {
            if let Some(live) = session.live.as_mut() {
                live.set_paused(false);
            }
            return Ok(self.electronika_status_json());
        }
        Err("Звук игры не подготовлен".into())
    }

    /// Plays the prepared theme score once (listening preview; stops the live
    /// game mix so two WASAPI streams never overlap).
    pub fn play_electronika_theme(&mut self) -> Result<Value, String> {
        let buffer = self
            .electronika
            .as_ref()
            .ok_or_else(|| "Звук игры не подготовлен".to_string())?
            .bundle
            .theme
            .clone();
        self.stop_electronika_live();
        self.play_electronika_buffer(buffer)?;
        Ok(self.electronika_status_json())
    }

    /// Plays the full preview (theme loop followed by every effect cue).
    pub fn play_electronika_preview(&mut self) -> Result<Value, String> {
        let buffer = self
            .electronika
            .as_ref()
            .ok_or_else(|| "Звук игры не подготовлен".to_string())?
            .bundle
            .preview
            .clone();
        self.stop_electronika_live();
        self.play_electronika_buffer(buffer)?;
        Ok(self.electronika_status_json())
    }

    fn play_electronika_buffer(&mut self, buffer: AudioBuffer) -> Result<(), String> {
        let volume = self.electronika_volume;
        let player = self
            .electronika_player
            .get_or_insert_with(Player::new);
        if let Err(error) = player.set_volume(volume) {
            let message = format!("WASAPI: {error}");
            self.electronika_last_error = Some(message.clone());
            return Err(message);
        }
        match player.play_buffer(buffer) {
            Ok(()) => {
                self.electronika_last_error = None;
                Ok(())
            }
            Err(error) => {
                let message = format!("WASAPI: {error}");
                self.electronika_last_error = Some(message.clone());
                Err(message)
            }
        }
    }

    /// Sets the «Электроника» player volume (0.0..=2.0, linear gain).
    pub fn set_electronika_volume(&mut self, volume: f32) -> Result<(), String> {
        if !volume.is_finite() || !(0.0..=2.0).contains(&volume) {
            return Err("Громкость должна быть в 0.0..=2.0".into());
        }
        self.electronika_volume = volume;
        if let Some(player) = &mut self.electronika_player {
            player.set_volume(volume).map_err(|e| e.to_string())?;
        }
        if let Some(session) = self.electronika.as_mut() {
            if let Some(live) = session.live.as_mut() {
                live.set_volume(volume).map_err(|e| e.to_string())?;
            }
        }
        Ok(())
    }

    /// Sets the base music gain of the live mix (0.0..=1.0; default 0.52).
    pub fn set_electronika_music_gain(&mut self, gain: f32) -> Result<(), String> {
        if !gain.is_finite() || !(0.0..=1.0).contains(&gain) {
            return Err("Громкость музыки должна быть в 0.0..=1.0".into());
        }
        self.electronika_music_gain = gain;
        if let Some(session) = self.electronika.as_mut() {
            if let Some(live) = session.live.as_mut() {
                live.set_music_gain(gain).map_err(|e| e.to_string())?;
            }
        }
        Ok(())
    }

    /// Stops game playback and releases the WASAPI stream; the prepared
    /// instruments/score/effects stay available for export until the next
    /// prepare or app exit.
    pub fn stop_electronika(&mut self) {
        self.stop_electronika_live();
        self.stop_electronika_player();
    }

    fn stop_electronika_player(&mut self) {
        if let Some(mut player) = self.electronika_player.take() {
            player.stop();
        }
    }

    fn stop_electronika_live(&mut self) {
        if let Some(session) = self.electronika.as_mut() {
            if let Some(mut live) = session.live.take() {
                live.stop();
            }
        }
    }

    /// Exports the prepared game preview (theme loop + cues) as WAV or FLAC offline.
    pub fn export_electronika(
        &mut self,
        container: AudioExportContainer,
        bits: u8,
    ) -> Result<(Vec<u8>, Value), String> {
        let session = self
            .electronika
            .as_ref()
            .ok_or_else(|| "Звук игры не подготовлен".to_string())?;
        let id = session.bundle.descriptor.id.clone();
        let title = session.bundle.descriptor.title.clone();
        let theme_id = session.bundle.theme_id;
        let buffer = session.bundle.preview.clone();
        let rate = buffer.sample_rate();
        let channels = buffer.channels();
        let stem = format!("electronika-{id}");
        match container {
            AudioExportContainer::Wav => {
                // 0.2.11-beta.2: 8/16/32-bit WAV (8 => u8, 16 => i16 + TPDF, 32 => f32).
                let (format, format_id, dither) = match bits {
                    8 => (SampleFormat::U8, "u8", Dither::None),
                    16 => (SampleFormat::I16, "i16", Dither::Tpdf { seed: DITHER_SEED }),
                    32 => (SampleFormat::F32, "f32", Dither::None),
                    _ => return Err("Разрядность WAV должна быть 8, 16 или 32 бит".into()),
                };
                let bytes = encode_wav(&buffer, format, WavWriteOptions::with_dither(dither))
                    .map_err(|e| format!("WAV encode: {e}"))?;
                let filename = if bits == 16 {
                    format!("{stem}-preview.wav")
                } else {
                    format!("{stem}-preview-{format_id}.wav")
                };
                let meta = json!({
                    "container": "wav",
                    "format": format_id,
                    "bits": bits,
                    "rate": rate,
                    "channels": channels,
                    "frames": buffer.frames(),
                    "duration_seconds": buffer.duration_seconds(),
                    "bytes": bytes.len(),
                    "peak": buffer.peak(),
                    "lufs": integrated_lufs(&buffer),
                    "filename": filename,
                    "game": {"id": id, "title": title},
                    "theme": theme_id,
                });
                Ok((bytes, meta))
            }
            AudioExportContainer::Flac => {
                if !matches!(bits, 8 | 16 | 24) {
                    return Err("Разрядность FLAC должна быть 8, 16 или 24 бит".into());
                }
                let bytes = encode_flac_with_options(
                    &buffer,
                    FlacEncodeOptions {
                        bits_per_sample: bits,
                        ..FlacEncodeOptions::default()
                    },
                )
                .map_err(|e| format!("FLAC encode: {e}"))?;
                let meta = json!({
                    "container": "flac",
                    "format": format!("flac{bits}"),
                    "bits": bits,
                    "rate": rate,
                    "channels": channels,
                    "frames": buffer.frames(),
                    "duration_seconds": buffer.duration_seconds(),
                    "bytes": bytes.len(),
                    "peak": buffer.peak(),
                    "lufs": integrated_lufs(&buffer),
                    "filename": format!("{stem}-preview-flac{bits}.flac"),
                    "game": {"id": id, "title": title},
                    "theme": theme_id,
                });
                Ok((bytes, meta))
            }
        }
    }

    /// JSON snapshot for the Electronika game-audio session/player.
    pub fn electronika_status_json(&mut self) -> Value {
        let volume = self.electronika_volume;
        let music_gain = self.electronika_music_gain;
        let mut live_info: Option<Value> = None;
        let mut live_error: Option<String> = None;
        let mut playback = json!({
            "state": "idle",
            "position_seconds": 0.0,
            "duration_seconds": 0.0,
            "volume": volume,
            "recent_peak": 0.0,
            "underruns": 0,
            "last_error": null,
        });
        let has_live = self
            .electronika
            .as_ref()
            .map_or(false, |session| session.live.is_some());
        if has_live {
            if let Some(session) = self.electronika.as_mut() {
                if let Some(live) = session.live.as_mut() {
                    let status = live.status();
                    live_error = status.last_error.clone();
                    playback = json!({
                        "state": playback_state_id(status.state),
                        "position_seconds": status.position_seconds,
                        "duration_seconds": status.loop_seconds,
                        "volume": status.volume,
                        "recent_peak": status.recent_peak,
                        "underruns": status.underruns,
                        "last_error": status.last_error.clone(),
                    });
                    live_info = Some(json!({
                        "music_position_seconds": status.position_seconds,
                        "loop_seconds": status.loop_seconds,
                        "music_gain": status.music_gain,
                        "duck_gain": status.duck_gain,
                        "ducked": status.duck_gain < 0.999,
                        "active_voices": status.active_voices,
                        "accepted_events": status.accepted_events,
                        "played_events": status.played_events,
                        "rate_limited_events": status.rate_limited_events,
                        "dropped_events": status.dropped_events,
                        "voice_steals": status.voice_steals,
                        "events_last_second": status.events_last_second,
                        "max_events_per_second": status.max_events_per_second,
                        "max_voices": status.max_voices,
                        "recent_peak": status.recent_peak,
                        "underruns": status.underruns,
                        "last_error": status.last_error.clone(),
                    }));
                }
            }
        } else if let Some(player) = self.electronika_player.as_mut() {
            let status = player.status();
            playback = json!({
                "state": playback_state_id(status.state),
                "position_seconds": status.position_seconds,
                "duration_seconds": status.duration_seconds,
                "volume": status.volume,
                "recent_peak": status.recent_peak,
                "underruns": status.underruns,
                "last_error": status.last_error.clone(),
            });
        }
        let stream_open = matches!(
            playback.get("state").and_then(Value::as_str),
            Some("playing" | "paused")
        );
        let last_error = live_error
            .clone()
            .or_else(|| self.electronika_last_error.clone());
        let limits = json!({
            "max_events_per_second": LIVE_MAX_EVENTS_PER_SECOND,
            "max_batch": MAX_ELECTRONIKA_EVENT_BATCH,
            "voices": LIVE_MAX_VOICES,
            "queue": LIVE_QUEUE_CAPACITY,
        });
        match &self.electronika {
            Some(session) => json!({
                "schema": "dsm.electronika.audio.v1",
                "prepared": true,
                "lazy": !stream_open,
                "plan": session.bundle.plan,
                "last_event": session.last_event,
                "played_events": session.played_events,
                "last_outcome": session.last_outcome,
                "last_batch": session.last_batch.map(|(a, r, q)| json!({
                    "accepted": a, "rate_limited": r, "queue_full": q
                })),
                "last_error": last_error,
                "playback": playback,
                "live": live_info,
                "music_gain": music_gain,
                "limits": limits,
            }),
            None => json!({
                "schema": "dsm.electronika.audio.v1",
                "prepared": false,
                "lazy": !stream_open,
                "plan": null,
                "last_event": null,
                "played_events": 0,
                "last_outcome": null,
                "last_batch": null,
                "last_error": last_error,
                "playback": playback,
                "live": null,
                "music_gain": music_gain,
                "limits": limits,
            }),
        }
    }

    fn sync_music_director_claims(&mut self) {
        let electronika_active = self.electronika_player.is_some()
            || self
                .electronika
                .as_ref()
                .map_or(false, |session| session.live.is_some());
        if electronika_active && self.music_playback.is_some() {
            self.halt_music_live();
        }
        let external_active = self.music_playback.is_some();
        let shell_active = self.skin_ambient.is_some();
        self.music_director
            .set_auto_transitions(self.music_sync.auto_transitions);
        self.music_director
            .set_claim(MusicPriority::ShellAmbient, shell_active);
        self.music_director
            .set_claim(MusicPriority::ExternalTrack, external_active);
        self.music_director
            .set_claim(MusicPriority::Electronika, electronika_active);
        while self.music_director.commit_pending().is_some() {}
    }

    fn halt_music_live(&mut self) {
        if let Some(mut playback) = self.music_playback.take() {
            playback.live.stop();
        }
    }

    fn director_json(&self) -> Value {
        let last = self.music_director.last_switch().map(|sw| {
            json!({"from": sw.from.id(), "to": sw.to.id()})
        });
        json!({
            "schema": MUSIC_DIRECTOR_SCHEMA,
            "current": self.music_director.current().id(),
            "resolved": self.music_director.resolve().id(),
            "pending": self.music_director.pending().map(|p| p.id()),
            "auto_transitions": self.music_director.auto_transitions(),
            "switches": self.music_director.switches(),
            "last_switch": last,
            "claims": {
                "electronika": self.music_director.has_claim(MusicPriority::Electronika),
                "external_track": self.music_director.has_claim(MusicPriority::ExternalTrack),
                "shell_ambient": self.music_director.has_claim(MusicPriority::ShellAmbient),
            },
            "priorities": ["electronika", "external-track", "shell-ambient", "silence"],
        })
    }

    fn music_sync_json(&self) -> Value {
        json!({
            "lock": self.music_sync.lock.id(),
            "octave": self.music_sync.octave.id(),
            "align": self.music_sync.align.id(),
            "quantize": self.music_sync.quantize.id(),
            "max_bpm_error_pct": self.music_sync.max_bpm_error_pct,
            "crossfade_ms": self.music_sync.crossfade_ms,
            "tempo": self.music_sync.tempo,
            "auto_transitions": self.music_sync.auto_transitions,
            "last_retuned": self.music_sync.last_retuned,
            "last_retune_reason": self.music_sync.last_retune_reason,
        })
    }

    /// Music status for `/api/music/status`: Tempo Reader reading/card,
    /// prepared tempo-locked layer, adaptive score, MusicDirector, playback,
    /// sync preferences and last beat-synced transition (no PCM in JSON).
    pub fn music_status_json(&mut self) -> Value {
        self.sync_music_director_claims();
        let reading_v = self
            .music_analysis
            .as_ref()
            .and_then(|a| serde_json::from_str::<Value>(&a.reading.to_json()).ok());
        let card_v = self
            .music_analysis
            .as_ref()
            .and_then(|a| serde_json::from_str::<Value>(&a.card.to_json()).ok());
        let layer_v = self.music_layer.as_ref().map(|s| {
            let base = serde_json::from_str::<Value>(&s.plan.summary_json(&s.grid, s.loop_frames))
                .unwrap_or(Value::Null);
            let mut obj = match base {
                Value::Object(m) => m,
                _ => serde_json::Map::new(),
            };
            obj.insert("style".into(), json!(s.style.key()));
            obj.insert("seed".into(), json!(s.seed));
            obj.insert("mask".into(), json!(s.mask.0));
            obj.insert(
                "grid".into(),
                json!({
                    "tempo_bpm": s.grid.tempo_bpm,
                    "sample_rate": s.grid.sample_rate,
                    "anchor_frame": s.grid.anchor_frame,
                    "frames_per_beat": s.grid.frames_per_beat(),
                    "beats": s.plan.beats,
                    "beats_per_bar": s.plan.beats_per_bar,
                }),
            );
            obj.insert(
                "sync".into(),
                json!({
                    "lock": s.sync.lock.id(),
                    "tempo": s.sync.tempo,
                    "tonic": s.sync.tonic,
                    "mode": s.sync.mode.id(),
                    "beats_per_bar": s.sync.beats_per_bar,
                    "anchor_source_time_s": s.sync.anchor_source_time_s,
                    "align": s.sync.align.id(),
                    "quantize": s.sync.quantize.id(),
                    "octave": s.sync.octave.id(),
                    "max_bpm_error_pct": s.sync.max_bpm_error_pct,
                    "crossfade_ms": s.sync.crossfade_ms,
                }),
            );
            obj.insert(
                "audio".into(),
                json!({
                    "loop_frames": s.loop_frames,
                    "loop_seconds": s.grid.loop_seconds(s.plan.beats as f64),
                    "rms": s.buffer.rms(),
                    "peak": s.buffer.peak(),
                    "lufs": integrated_lufs(&s.buffer),
                    "true_peak": true_peak_4x(&s.buffer),
                }),
            );
            obj.insert("render_ms".into(), json!(s.render_ms));
            Value::Object(obj)
        });
        let mode = if layer_v.is_some() {
            "tempo_lock"
        } else if reading_v.is_some() {
            "tempo_analyzed"
        } else {
            "off"
        };
        let playback_v = if let Some(playback) = self.music_playback.as_mut() {
            let st = playback.live.status();
            json!({
                "schema": "dsm.music.playback.v1",
                "active": matches!(st.state, PlaybackState::Playing | PlaybackState::Paused),
                "target": playback.target,
                "label": playback.label,
                "state": playback_state_id(st.state),
                "position_seconds": st.position_seconds,
                "loop_seconds": st.loop_seconds,
                "loop_frames": playback.loop_frames,
                "volume": st.volume,
                "music_gain": st.music_gain,
                "recent_peak": st.recent_peak,
                "underruns": st.underruns,
                "last_error": st.last_error,
            })
        } else {
            json!({
                "schema": "dsm.music.playback.v1",
                "active": false,
                "target": null,
                "label": null,
                "state": "idle",
                "position_seconds": 0.0,
                "loop_seconds": 0.0,
                "loop_frames": 0,
                "volume": 0.0,
                "music_gain": 0.0,
                "recent_peak": 0.0,
                "underruns": 0,
                "last_error": null,
            })
        };
        let adaptive_v = self.music_adaptive.as_ref().map(|a| {
            let mut masks = serde_json::Map::new();
            for state in AdaptiveState::ALL {
                masks.insert(state.id().into(), json!(a.score.mask_for(state).0));
            }
            let layers: Vec<Value> = a
                .mask
                .layers()
                .iter()
                .map(|layer| json!(layer.id()))
                .collect();
            let mut layer_rms = serde_json::Map::new();
            for layer in dsm_audio::director::AdaptiveLayer::ALL {
                layer_rms.insert(layer.id().into(), json!(a.bank.layer_rms(layer)));
            }
            json!({
                "schema": ADAPTIVE_SCORE_SCHEMA,
                "style": a.score.style.key(),
                "seed": a.score.seed,
                "state": a.state.id(),
                "tempo_bpm": a.score.tempo_bpm,
                "tonic": a.score.tonic,
                "mode": a.score.mode.id(),
                "beats": a.score.beats,
                "loop_frames": a.loop_frames,
                "loop_seconds": a.loop_frames as f64 / 48000.0,
                "mask": a.mask.0,
                "layers": layers,
                "masks": Value::Object(masks),
                "layer_rms": Value::Object(layer_rms),
                "render_ms": a.render_ms,
                "audio": {
                    "rms": a.buffer.rms(),
                    "peak": a.buffer.peak(),
                    "lufs": integrated_lufs(&a.buffer),
                    "true_peak": true_peak_4x(&a.buffer),
                },
            })
        });
        let transition_v = self
            .music_transition
            .as_ref()
            .map(|session| session.report.clone())
            .unwrap_or(Value::Null);
        let sources_v = json!({
            "layer": self.music_layer.is_some(),
            "adaptive": self.music_adaptive.is_some(),
            "external": self.source.is_some(),
            "external_name": self.source.as_ref().map(|s| s.name.clone()),
            "external_kind": self.source.as_ref().map(|s| s.kind),
        });
        let director_v = self.director_json();
        let sync_v = self.music_sync_json();
        json!({
            "schema": "dsm.music.status.v1",
            "mode": mode,
            "source": self.music_analysis.as_ref().map(|a| a.source_name.clone()),
            "duration_seconds": self.music_analysis.as_ref().map(|a| a.duration_seconds),
            "analyze_ms": self.music_analysis.as_ref().map(|a| a.analyze_ms),
            "reading": reading_v.unwrap_or(Value::Null),
            "card": card_v.unwrap_or(Value::Null),
            "layer": layer_v.unwrap_or(Value::Null),
            "director": director_v,
            "playback": playback_v,
            "sync": sync_v,
            "adaptive": adaptive_v.unwrap_or(Value::Null),
            "transition": transition_v,
            "sources": sources_v,
            "last_error": self.music_last_error,
        })
    }

    /// Runs the Tempo Reader on the currently loaded source (WAV/FLAC/MP3 or
    /// rendered MIDI) and caches the reading + style card. Does not open WASAPI.
    pub fn analyze_loaded_tempo(&mut self) -> Result<(), String> {
        let result = (|| -> Result<(), String> {
            let buffer = self.playback_buffer()?;
            let source_name = self
                .source
                .as_ref()
                .map(|s| s.name.clone())
                .unwrap_or_else(|| "audio".to_string());
            let started = std::time::Instant::now();
            let cfg = TempoReaderConfig::for_rate(buffer.sample_rate());
            let analysis = analyze_tempo(&buffer, cfg).map_err(|e| format!("Tempo Reader: {e}"))?;
            let resolved_tempo = resolve_octave_bpm(
                analysis.reading.bpm,
                &analysis.reading.candidates,
                self.music_sync.octave,
            );
            self.music_analysis = Some(MusicAnalysisState {
                source_name,
                reading: analysis.reading,
                card: analysis.card,
                duration_seconds: analysis.duration_seconds,
                analyze_ms: started.elapsed().as_millis().min(u64::MAX as u128) as u64,
            });
            self.music_layer = None;
            self.music_adaptive = None;
            self.music_transition = None;
            self.music_sync.tempo = resolved_tempo;
            self.music_sync.last_retuned = false;
            self.music_sync.last_retune_reason = None;
            if self.music_playback.is_some() {
                self.halt_music_live();
                self.sync_music_director_claims();
            }
            Ok(())
        })();
        if let Err(e) = &result {
            self.music_last_error = Some(e.clone());
        } else {
            self.music_last_error = None;
        }
        result
    }

    /// Prepares a 4-bar tempo-locked layer from the last analysis:
    /// exact fractional-BPM grid, detected key/mode, 4/4 downbeat alignment.
    pub fn prepare_music_layer(
        &mut self,
        style: Option<&str>,
        seed: Option<u64>,
        layers: Option<&[String]>,
        beats: Option<u32>,
    ) -> Result<(), String> {
        let result = (|| -> Result<(), String> {
            let analysis = self
                .music_analysis
                .as_ref()
                .ok_or_else(|| "Сначала проанализируйте загруженный трек (POST /api/music/analyze)".to_string())?;
            let reading = analysis.reading.clone();
            let card = analysis.card.clone();
            let style = match style.map(str::trim).filter(|s| !s.is_empty()) {
                Some(raw) => SongStyleId::parse(raw)
                    .ok_or_else(|| format!("Неизвестный стиль слоя: {raw} (racer/toon/kitchen/ocean)"))?,
                None => suggest_style_for_card(&card),
            };
            let mut mask = LayerMask::accompaniment();
            let mut mask_custom = false;
            if let Some(requested) = layers {
                let mut parsed = 0u8;
                for raw in requested {
                    for token in raw.split(',') {
                        let t = token.trim().to_ascii_lowercase();
                        if t.is_empty() {
                            continue;
                        }
                        if t == "all" {
                            parsed |= LayerMask::all().0;
                        } else if t == "accompaniment" || t == "default" || t == "p0" {
                            parsed |= LayerMask::accompaniment().0;
                        } else if let Some(role) = LayerRole::parse(&t) {
                            parsed |= 1u8 << match role {
                                LayerRole::Drums => 0,
                                LayerRole::Bass => 1,
                                LayerRole::Harmony => 2,
                                LayerRole::Arp => 3,
                                LayerRole::Lead => 4,
                                LayerRole::Fx => 5,
                            };
                        } else {
                            return Err(format!("Неизвестный слой: {t} (drums/bass/harmony/arp/lead/fx)"));
                        }
                    }
                }
                if parsed != 0 {
                    mask = LayerMask(parsed);
                    mask_custom = true;
                }
            }
            let _ = mask_custom;
            let beats = beats.unwrap_or(16).clamp(4, 64);
            let seed = seed.unwrap_or(0x5445_4D50_4F);
            let sync = music_sync_spec(&reading, &self.music_sync);
            let grid = TempoGrid::new(sync.tempo as f64, reading.sample_rate, 0)
                .map_err(|e| format!("TempoGrid: {e}"))?;
            let plan = compose_tempo_layers(&reading, style, seed, beats, mask, Some(&card));
            let started = std::time::Instant::now();
            let buffer = render_synced_layers(&plan, &grid).map_err(|e| format!("Рендер слоя: {e}"))?;
            let render_ms = started.elapsed().as_millis().min(u64::MAX as u128) as u64;
            let loop_frames = buffer.frames();
            self.music_sync.tempo = sync.tempo;
            self.music_sync.last_retuned = false;
            self.music_sync.last_retune_reason = None;
            self.music_layer = Some(MusicLayerSession {
                style,
                seed,
                mask,
                sync,
                grid,
                plan,
                buffer,
                loop_frames,
                render_ms,
            });
            Ok(())
        })();
        if let Err(e) = &result {
            self.music_last_error = Some(e.clone());
        } else {
            self.music_last_error = None;
        }
        result
    }

    fn prepare_music_adaptive_internal(
        &mut self,
        style: Option<&str>,
        seed: Option<u64>,
        state: AdaptiveState,
    ) -> Result<(), String> {
        let style_id = match style.map(str::trim).filter(|s| !s.is_empty()) {
            Some(raw) => SongStyleId::parse(raw)
                .ok_or_else(|| format!("Неизвестный стиль AdaptiveScore: {raw} (racer/toon/kitchen/ocean)"))?,
            None => self
                .music_analysis
                .as_ref()
                .map(|a| suggest_style_for_card(&a.card))
                .unwrap_or(SongStyleId::Racer),
        };
        let seed = seed.unwrap_or(0x4144_4150_5456);
        let score = match &self.music_analysis {
            Some(analysis) => AdaptiveScore::from_reading(
                &analysis.reading,
                style_id,
                seed,
                self.music_sync.octave,
            ),
            None => AdaptiveScore::new(
                style_id,
                seed,
                self.music_sync.tempo,
                0,
                SongMode::Ionian,
            ),
        }
        .map_err(|e| format!("AdaptiveScore: {e}"))?;
        let started = std::time::Instant::now();
        let bank = score.render_bank(RENDER_RATE).map_err(|e| format!("AdaptiveScore: {e}"))?;
        let mask = score.mask_for(state);
        let buffer = bank.mix(mask).map_err(|e| format!("Adaptive mix: {e}"))?;
        let loop_frames = buffer.frames();
        let render_ms = started.elapsed().as_millis().min(u64::MAX as u128) as u64;
        self.music_adaptive = Some(AdaptiveSession {
            score,
            bank,
            state,
            mask,
            buffer,
            loop_frames,
            render_ms,
        });
        Ok(())
    }

    /// Prepares an `AdaptiveScore` bank (base/percussion/lead/fx) from the
    /// current analysis (or a neutral 120 BPM score when no track is loaded)
    /// and mixes the requested state. Offline; does not open WASAPI.
    pub fn prepare_music_adaptive(
        &mut self,
        style: Option<&str>,
        seed: Option<u64>,
        state: Option<&str>,
    ) -> Result<Value, String> {
        let result = (|| -> Result<(), String> {
            let st = match state.map(str::trim).filter(|s| !s.is_empty()) {
                Some(raw) => AdaptiveState::parse(raw)
                    .ok_or_else(|| format!("Неизвестное состояние AdaptiveScore: {raw} (menu/game/idle/loading/notification)"))?,
                None => AdaptiveState::Game,
            };
            self.prepare_music_adaptive_internal(style, seed, st)
        })();
        match &result {
            Ok(_) => self.music_last_error = None,
            Err(e) => self.music_last_error = Some(e.clone()),
        }
        result?;
        if self
            .music_playback
            .as_ref()
            .map_or(false, |p| p.target == "adaptive")
        {
            self.halt_music_live();
            self.sync_music_director_claims();
        }
        Ok(self.music_status_json())
    }

    /// Switches the adaptive score state (menu/game/idle/loading/notification)
    /// and restarts active adaptive playback with the new layer mix.
    pub fn set_music_adaptive_state(&mut self, state: &str) -> Result<Value, String> {
        let result = (|| -> Result<(), String> {
            let st = AdaptiveState::parse(state)
                .ok_or_else(|| format!("Неизвестное состояние AdaptiveScore: {state} (menu/game/idle/loading/notification)"))?;
            let session = self
                .music_adaptive
                .as_mut()
                .ok_or_else(|| "AdaptiveScore ещё не подготовлен (POST /api/music/prepare с adaptive=true)".to_string())?;
            if session.state == st {
                return Ok(());
            }
            let mask = session.score.mask_for(st);
            let buffer = session.bank.mix(mask).map_err(|e| format!("Adaptive mix: {e}"))?;
            session.state = st;
            session.mask = mask;
            session.loop_frames = buffer.frames();
            session.buffer = buffer;
            Ok(())
        })();
        match &result {
            Ok(_) => self.music_last_error = None,
            Err(e) => self.music_last_error = Some(e.clone()),
        }
        result?;
        let restart = self.music_playback.as_ref().and_then(|p| {
            if p.target == "adaptive" {
                Some((p.volume, p.gain))
            } else {
                None
            }
        });
        if let Some((volume, gain)) = restart {
            let buffer = self
                .music_adaptive
                .as_ref()
                .ok_or_else(|| "AdaptiveScore не подготовлен".to_string())?
                .buffer
                .clone();
            self.start_music_playback_internal(buffer, "adaptive", "adaptive-score", volume, gain)?;
        }
        Ok(self.music_status_json())
    }

    fn start_music_playback_internal(
        &mut self,
        buffer: AudioBuffer,
        target: &str,
        label: &str,
        volume: f32,
        gain: f32,
    ) -> Result<(), String> {
        self.halt_music_live();
        let loop_frames = buffer.frames();
        let mut live = LivePlayer::new(buffer, Vec::new(), volume, gain)
            .map_err(|e| format!("LivePlayer: {e}"))?;
        if let Err(error) = live.start() {
            let message = format!("WASAPI: {error}");
            self.music_last_error = Some(message.clone());
            self.sync_music_director_claims();
            return Err(message);
        }
        self.music_playback = Some(MusicPlayback {
            live,
            target: target.to_string(),
            label: label.to_string(),
            loop_frames,
            volume,
            gain,
        });
        self.music_director
            .set_claim(MusicPriority::ShellAmbient, self.skin_ambient.is_some());
        self.music_director
            .set_claim(MusicPriority::ExternalTrack, true);
        while self.music_director.commit_pending().is_some() {}
        self.music_last_error = None;
        Ok(())
    }

    /// Starts looped playback of a prepared tempo-locked layer, adaptive score
    /// or the loaded external source. The MusicDirector priority gate blocks
    /// external playback while Electronika owns the music.
    pub fn music_play(
        &mut self,
        target: Option<&str>,
        state: Option<&str>,
        volume: Option<f32>,
        layer_gain: Option<f32>,
    ) -> Result<Value, String> {
        let result = (|| -> Result<(), String> {
            self.sync_music_director_claims();
            if self.music_director.resolve() == MusicPriority::Electronika {
                return Err("Приоритет Electronika: внешняя музыка не запускается, пока активна игра/тема Electronika".into());
            }
            let volume = volume.unwrap_or(0.8);
            if !volume.is_finite() || !(0.0..=2.0).contains(&volume) {
                return Err(format!("Громкость музыки {volume} должна быть в 0.0..=2.0"));
            }
            let gain = layer_gain.unwrap_or(0.8);
            if !gain.is_finite() || !(0.0..=1.0).contains(&gain) {
                return Err(format!("Громкость слоя {gain} должна быть в 0.0..=1.0"));
            }
            let requested = target.unwrap_or("auto").trim().to_ascii_lowercase();
            let target = match requested.as_str() {
                "auto" => {
                    if self.music_layer.is_some() {
                        "layer"
                    } else if self.music_adaptive.is_some() {
                        "adaptive"
                    } else if self.source.is_some() {
                        "external"
                    } else {
                        return Err("Нет подготовленной музыки: проанализируйте трек и вызовите /api/music/prepare (или /api/music/play target=adaptive)".into());
                    }
                }
                "layer" => "layer",
                "adaptive" => "adaptive",
                "external" => "external",
                other => {
                    return Err(format!(
                        "Неизвестный источник музыки: {other} (auto/layer/adaptive/external)"
                    ))
                }
            };
            let parsed_state = match state.map(str::trim).filter(|s| !s.is_empty()) {
                Some(raw) => Some(AdaptiveState::parse(raw).ok_or_else(|| {
                    format!("Неизвестное состояние AdaptiveScore: {raw} (menu/game/idle/loading/notification)")
                })?),
                None => None,
            };
            let (buffer, label) = match target {
                "layer" => {
                    let layer = self
                        .music_layer
                        .as_ref()
                        .ok_or_else(|| "Слой в темпе ещё не подготовлен (POST /api/music/prepare)".to_string())?;
                    (layer.buffer.clone(), "tempo-layer".to_string())
                }
                "adaptive" => {
                    if self.music_adaptive.is_none() {
                        self.prepare_music_adaptive_internal(
                            None,
                            None,
                            parsed_state.unwrap_or(AdaptiveState::Game),
                        )?;
                    }
                    let session = self
                        .music_adaptive
                        .as_mut()
                        .ok_or_else(|| "AdaptiveScore не подготовлен".to_string())?;
                    if let Some(st) = parsed_state {
                        if session.state != st {
                            let mask = session.score.mask_for(st);
                            let buffer = session.bank.mix(mask).map_err(|e| format!("Adaptive mix: {e}"))?;
                            session.state = st;
                            session.mask = mask;
                            session.loop_frames = buffer.frames();
                            session.buffer = buffer;
                        }
                    }
                    (session.buffer.clone(), "adaptive-score".to_string())
                }
                "external" => {
                    let buffer = self.playback_buffer()?;
                    let label = self
                        .source
                        .as_ref()
                        .map(|s| format!("{} ({})", s.name, s.kind))
                        .unwrap_or_else(|| "external".to_string());
                    (buffer, label)
                }
                _ => unreachable!("target was validated"),
            };
            self.start_music_playback_internal(buffer, target, &label, volume, gain)
        })();
        match &result {
            Ok(_) => self.music_last_error = None,
            Err(e) => {
                self.music_last_error = Some(e.clone());
                self.halt_music_live();
                self.sync_music_director_claims();
            }
        }
        result?;
        Ok(self.music_status_json())
    }

    pub fn music_pause(&mut self) -> Result<Value, String> {
        let playback = self
            .music_playback
            .as_mut()
            .ok_or_else(|| "Музыка не играет".to_string())?;
        playback.live.set_paused(true);
        Ok(self.music_status_json())
    }

    pub fn music_resume(&mut self) -> Result<Value, String> {
        let playback = self
            .music_playback
            .as_mut()
            .ok_or_else(|| "Музыка не играет".to_string())?;
        playback.live.set_paused(false);
        Ok(self.music_status_json())
    }

    pub fn music_stop(&mut self) -> Value {
        self.halt_music_live();
        self.music_last_error = None;
        self.music_status_json()
    }

    /// Updates sync preferences (`lock`, `octave`, `align`, `quantize`,
    /// `max_bpm_error_pct`, `crossfade_ms`, `auto_transitions`, `tempo`).
    /// In `Follow` mode a tempo change above `max_bpm_error_pct` (or an octave
    /// change) re-renders the tempo-locked layer on the exact new grid.
    #[allow(clippy::too_many_arguments)]
    pub fn music_sync(
        &mut self,
        lock: Option<&str>,
        octave: Option<&str>,
        align: Option<&str>,
        quantize: Option<&str>,
        max_bpm_error_pct: Option<f32>,
        crossfade_ms: Option<u16>,
        auto_transitions: Option<bool>,
        tempo: Option<f32>,
    ) -> Result<Value, String> {
        let result = (|| -> Result<(), String> {
            if let Some(v) = lock {
                self.music_sync.lock = TempoLockMode::parse(v)
                    .ok_or_else(|| format!("Неизвестный lock: {v} (follow/lock-once/no-lock)"))?;
            }
            if let Some(v) = octave {
                self.music_sync.octave = OctaveLock::parse(v)
                    .ok_or_else(|| format!("Неизвестный octave: {v} (auto/half/double/exact)"))?;
            }
            if let Some(v) = align {
                self.music_sync.align = PhaseAlign::parse(v)
                    .ok_or_else(|| format!("Неизвестный align: {v} (downbeat/beat/none)"))?;
            }
            if let Some(v) = quantize {
                self.music_sync.quantize = Quantize::parse(v)
                    .ok_or_else(|| format!("Неизвестный quantize: {v} (off/beat/bar/two-bars)"))?;
            }
            if let Some(v) = max_bpm_error_pct {
                if !v.is_finite() || !(0.1..=20.0).contains(&v) {
                    return Err("max_bpm_error_pct должен быть в 0.1..=20".into());
                }
                self.music_sync.max_bpm_error_pct = v;
            }
            if let Some(v) = crossfade_ms {
                if !(20..=500).contains(&v) {
                    return Err("crossfade_ms должен быть в 20..=500".into());
                }
                self.music_sync.crossfade_ms = v;
            }
            if let Some(v) = auto_transitions {
                self.music_sync.auto_transitions = v;
                self.music_director.set_auto_transitions(v);
            }
            if let Some(v) = tempo {
                if !v.is_finite() || !(40.0..=240.0).contains(&v) {
                    return Err("tempo должен быть в 40..=240 BPM".into());
                }
                self.music_sync.tempo = v;
            }
            self.music_sync.last_retuned = false;
            self.music_sync.last_retune_reason = None;

            let reading = self.music_analysis.as_ref().map(|a| a.reading.clone());
            let card = self.music_analysis.as_ref().map(|a| a.card.clone());
            if let Some(r) = &reading {
                self.music_sync.tempo = resolve_octave_bpm(r.bpm, &r.candidates, self.music_sync.octave);
            }
            let state = self.music_sync.clone();
            let mut retune: Option<(String, AudioBuffer, usize, u64)> = None;
            let layer_snapshot = self.music_layer.as_ref().map(|layer| {
                (
                    layer.style,
                    layer.seed,
                    layer.mask,
                    layer.plan.beats,
                    layer.sync.octave,
                    layer.grid.tempo_bpm as f32,
                )
            });
            if let Some((layer_style, layer_seed, layer_mask, layer_beats, layer_octave, old_tempo)) =
                layer_snapshot
            {
                let should_retune = if state.lock == TempoLockMode::Follow {
                    if let Some(r) = &reading {
                        let new_tempo = resolve_octave_bpm(r.bpm, &r.candidates, state.octave);
                        let diff_pct = ((new_tempo - old_tempo).abs() / old_tempo.max(1e-6)) * 100.0;
                        diff_pct > state.max_bpm_error_pct && diff_pct > 1e-6
                            || (state.octave != layer_octave && diff_pct > 1e-3)
                    } else {
                        false
                    }
                } else {
                    false
                };
                if should_retune {
                    let r = reading.as_ref().expect("reading exists when retuning");
                    let new_sync = music_sync_spec(r, &state);
                    let new_tempo = new_sync.tempo;
                    let grid = TempoGrid::new(new_tempo as f64, r.sample_rate, 0)
                        .map_err(|e| format!("TempoGrid: {e}"))?;
                    let plan = compose_tempo_layers(
                        r,
                        layer_style,
                        layer_seed,
                        layer_beats,
                        layer_mask,
                        card.as_ref(),
                    );
                    let started = std::time::Instant::now();
                    let buffer = render_synced_layers(&plan, &grid)
                        .map_err(|e| format!("Рендер слоя: {e}"))?;
                    let render_ms = started.elapsed().as_millis().min(u64::MAX as u128) as u64;
                    let loop_frames = buffer.frames();
                    let reason = format!("tempo {:.2} -> {:.2} BPM", old_tempo, new_tempo);
                    self.music_layer = Some(MusicLayerSession {
                        style: layer_style,
                        seed: layer_seed,
                        mask: layer_mask,
                        sync: new_sync,
                        grid,
                        plan,
                        buffer: buffer.clone(),
                        loop_frames,
                        render_ms,
                    });
                    self.music_sync.last_retuned = true;
                    self.music_sync.last_retune_reason = Some(reason.clone());
                    retune = Some((reason, buffer, loop_frames, render_ms));
                } else {
                    let sync = &mut self.music_layer.as_mut().expect("layer exists").sync;
                    sync.lock = state.lock;
                    sync.octave = state.octave;
                    sync.align = state.align;
                    sync.quantize = state.quantize;
                    sync.max_bpm_error_pct = state.max_bpm_error_pct;
                    sync.crossfade_ms = state.crossfade_ms;
                }
            }
            if let Some((_, buffer, _, _)) = retune {
                let restart = self.music_playback.as_ref().and_then(|p| {
                    if p.target == "layer" {
                        Some((p.volume, p.gain))
                    } else {
                        None
                    }
                });
                if let Some((volume, gain)) = restart {
                    self.start_music_playback_internal(buffer, "layer", "tempo-layer", volume, gain)?;
                }
            }
            Ok(())
        })();
        match &result {
            Ok(_) => self.music_last_error = None,
            Err(e) => self.music_last_error = Some(e.clone()),
        }
        result?;
        Ok(self.music_status_json())
    }

    /// Schedules a beat-synced transition against the current reading/score
    /// and renders its deterministic stem (build-up/riser/fill/drop/crossfade).
    pub fn music_transition(
        &mut self,
        kind: Option<&str>,
        beats: Option<u8>,
        quantize: Option<&str>,
        target: Option<&str>,
        gain: Option<f32>,
    ) -> Result<Value, String> {
        let result = (|| -> Result<(), String> {
            let kind = match kind.map(str::trim).filter(|s| !s.is_empty()) {
                Some(raw) => TransitionKind::parse(raw)
                    .ok_or_else(|| format!("Неизвестный переход: {raw} (build-up/riser/fill/drop/crossfade)"))?,
                None => TransitionKind::Riser,
            };
            let beats = beats.unwrap_or(4);
            if !(1..=32).contains(&beats) {
                return Err("beats перехода должен быть в 1..=32".into());
            }
            let quantize = match quantize.map(str::trim).filter(|s| !s.is_empty()) {
                Some(raw) => Quantize::parse(raw)
                    .ok_or_else(|| format!("Неизвестный quantize: {raw} (off/beat/bar/two-bars)"))?,
                None => self.music_sync.quantize,
            };
            let target = match target.map(str::trim).filter(|s| !s.is_empty()) {
                Some(raw) => Some(
                    LayerRole::parse(raw)
                        .ok_or_else(|| format!("Неизвестный target: {raw} (drums/bass/harmony/arp/lead/fx)"))?,
                ),
                None => None,
            };
            let gain = gain.unwrap_or(0.5);
            if !gain.is_finite() || !(0.0..=2.0).contains(&gain) {
                return Err("gain перехода должен быть в 0..=2".into());
            }
            let spec = TransitionSpec {
                kind,
                beats,
                quantize,
                target,
                gain,
            };
            // Prefer the tempo grid that is actually sounding: the generated
            // layer/adaptive score is anchored at frame 0 on its own exact BPM,
            // so transitions quantize to its bars (the analysed reading is only
            // the fallback when no generated music exists yet).
            let reading = if let Some(layer) = &self.music_layer {
                synthetic_reading(
                    layer.grid.tempo_bpm as f32,
                    layer.sync.tonic,
                    layer.sync.mode,
                    RENDER_RATE,
                )
                .map_err(|e| format!("Transition reading: {e}"))?
            } else if let Some(adaptive) = &self.music_adaptive {
                synthetic_reading(
                    adaptive.score.tempo_bpm,
                    adaptive.score.tonic,
                    adaptive.score.mode,
                    RENDER_RATE,
                )
                .map_err(|e| format!("Transition reading: {e}"))?
            } else if let Some(analysis) = &self.music_analysis {
                analysis.reading.clone()
            } else {
                synthetic_reading(self.music_sync.tempo, 0, SongMode::Ionian, RENDER_RATE)
                    .map_err(|e| format!("Transition reading: {e}"))?
            };
            let scheduled = schedule_transition(&reading, &spec);
            let stem_tempo = self
                .music_layer
                .as_ref()
                .map(|l| l.grid.tempo_bpm as f32)
                .unwrap_or(reading.bpm);
            let started = std::time::Instant::now();
            let stem = render_transition_stem(&spec, stem_tempo, RENDER_RATE)
                .map_err(|e| format!("Transition stem: {e}"))?;
            let render_ms = started.elapsed().as_millis().min(u64::MAX as u128) as u64;
            let report = json!({
                "schema": "dsm.music.transition.v1",
                "kind": spec.kind.id(),
                "beats": spec.beats,
                "quantize": spec.quantize.id(),
                "target": spec.target.map(|t| t.id()),
                "gain": spec.gain,
                "scheduled_beats": scheduled.wait_beats,
                "scheduled_ms": scheduled.wait_ms,
                "scheduled_seconds": scheduled.wait_ms / 1000.0,
                "tempo_bpm": stem_tempo,
                "stem_frames": stem.frames(),
                "stem_seconds": stem.duration_seconds(),
                "stem_peak": stem.peak(),
                "stem_true_peak": true_peak_4x(&stem),
                "stem_rms": stem.rms(),
                "stem_lufs": integrated_lufs(&stem),
                "render_ms": render_ms,
            });
            self.music_transition = Some(MusicTransitionSession {
                report: report.clone(),
                _stem: stem,
            });
            Ok(())
        })();
        match &result {
            Ok(_) => self.music_last_error = None,
            Err(e) => self.music_last_error = Some(e.clone()),
        }
        result?;
        Ok(self.music_status_json())
    }

    /// Exports the prepared tempo-locked loop as WAV/FLAC (offline).
    pub fn export_music_loop(
        &self,
        container: AudioExportContainer,
        format: AudioExportFormat,
        bits: Option<u8>,
    ) -> Result<(Vec<u8>, Value), String> {
        let session = self
            .music_layer
            .as_ref()
            .ok_or_else(|| "Слой ещё не подготовлен (POST /api/music/prepare)".to_string())?;
        let buffer = &session.buffer;
        let bpm_tag = format!("{:.1}", session.grid.tempo_bpm);
        match container {
            AudioExportContainer::Wav => {
                let dither = if format == AudioExportFormat::F32 {
                    Dither::None
                } else {
                    Dither::Tpdf { seed: DITHER_SEED }
                };
                let bytes = encode_wav(
                    buffer,
                    format.sample_format(),
                    WavWriteOptions::with_dither(dither),
                )
                .map_err(|e| format!("WAV encode: {e}"))?;
                let filename = format!("tempo-layer-{bpm_tag}bpm.wav");
                let meta = json!({
                    "container": "wav",
                    "format": format.id(),
                    "rate": buffer.sample_rate(),
                    "channels": buffer.channels(),
                    "frames": buffer.frames(),
                    "loop_frames": session.loop_frames,
                    "duration_seconds": buffer.duration_seconds(),
                    "bpm": session.grid.tempo_bpm,
                    "bytes": bytes.len(),
                    "peak": buffer.peak(),
                    "true_peak": true_peak_4x(buffer),
                    "lufs": integrated_lufs(buffer),
                    "filename": filename,
                });
                Ok((bytes, meta))
            }
            AudioExportContainer::Flac => {
                let resolved = bits.unwrap_or(match format {
                    AudioExportFormat::U8 => 8,
                    AudioExportFormat::I16 => 16,
                    AudioExportFormat::I32 | AudioExportFormat::F32 => 24,
                });
                if !matches!(resolved, 8 | 16 | 24) {
                    return Err("Разрядность FLAC должна быть 8, 16 или 24 бит".into());
                }
                let options = FlacEncodeOptions {
                    bits_per_sample: resolved,
                    ..FlacEncodeOptions::default()
                };
                let bytes = encode_flac_with_options(buffer, options)
                    .map_err(|e| format!("FLAC encode: {e}"))?;
                let filename = format!("tempo-layer-{bpm_tag}bpm.flac");
                let meta = json!({
                    "container": "flac",
                    "format": format!("flac{resolved}"),
                    "bits": resolved,
                    "rate": buffer.sample_rate(),
                    "channels": buffer.channels(),
                    "frames": buffer.frames(),
                    "loop_frames": session.loop_frames,
                    "duration_seconds": buffer.duration_seconds(),
                    "bpm": session.grid.tempo_bpm,
                    "bytes": bytes.len(),
                    "peak": buffer.peak(),
                    "true_peak": true_peak_4x(buffer),
                    "lufs": integrated_lufs(buffer),
                    "filename": filename,
                });
                Ok((bytes, meta))
            }
        }
    }

    /// Status of the last Studio FX/master render (`/api/audio/studio/status`).
    pub fn studio_status_json(&self) -> Value {
        json!({
            "schema": "dsm.audio.studio.status.v1",
            "prepared": self.studio_session.is_some(),
            "report": self.studio_session.as_ref().map(|s| s.report.clone()).unwrap_or(Value::Null),
            "last_error": self.studio_last_error,
        })
    }

    /// Renders a full Song Engine song through the style FX bus and cyclic
    /// mastering chain (offline, 48 kHz), caching the loop for export.
    pub fn render_studio_song(&mut self, style: &str, seed: Option<u64>, bars: Option<u16>) -> Result<Value, String> {
        let result = (|| -> Result<Value, String> {
            let style_id = SongStyleId::parse(style.trim())
                .ok_or_else(|| format!("Неизвестный стиль: {style} (racer/toon/kitchen/ocean)"))?;
            let seed = seed.unwrap_or(0x5354_5544_494F);
            let mut brief = SongBrief::new(style_id, seed);
            brief.bars = bars.map(|b| b.clamp(4, 16));
            let song = compose_song(&brief).map_err(|e| format!("Композиция: {e}"))?;
            let preset = song_studio_preset(style_id).map_err(|e| format!("Studio-пресет: {e}"))?;
            let started = std::time::Instant::now();
            let (buffer, report) = render_song_loop_studio(&song, 48_000)
                .map_err(|e| format!("Studio-рендер: {e}"))?;
            let render_ms = started.elapsed().as_millis().min(u64::MAX as u128) as u64;
            let sidechain = match preset.fx.compressor.sidechain {
                dsm_audio::fx::SidechainSource::SelfFull => "self-full",
                dsm_audio::fx::SidechainSource::SelfBand { .. } => "self-band",
                dsm_audio::fx::SidechainSource::External => "external",
            };
            let sat_kind = match preset.fx.saturator.kind {
                dsm_audio::fx::SaturationKind::Tape => "tape",
                dsm_audio::fx::SaturationKind::Tube => "tube",
                dsm_audio::fx::SaturationKind::Console => "console",
                dsm_audio::fx::SaturationKind::Fold => "fold",
            };
            let rev_kind = match preset.fx.reverb.kind {
                dsm_audio::fx::ReverbKind::Room => "room",
                dsm_audio::fx::ReverbKind::Plate => "plate",
                dsm_audio::fx::ReverbKind::Hall => "hall",
                dsm_audio::fx::ReverbKind::Cathedral => "cathedral",
            };
            let report_json = json!({
                "schema": "dsm.audio.studio.v1",
                "style": style_id.key(),
                "title": song.info.title,
                "seed": seed,
                "bpm": song.info.bpm,
                "bars": song.info.bars,
                "loop_frames": report.loop_frames,
                "loop_seconds": buffer.duration_seconds(),
                "fx_tail_frames": report.fx_tail_frames,
                "fx_preset": preset.fx.name,
                "fx": {
                    "eq_bands": preset.fx.eq.bands.len(),
                    "compressor": {"enabled": preset.fx.compressor.enabled, "ratio": preset.fx.compressor.ratio, "sidechain": sidechain},
                    "saturator": {"enabled": preset.fx.saturator.enabled, "kind": sat_kind, "drive_db": preset.fx.saturator.drive_db, "mix": preset.fx.saturator.mix},
                    "chorus": {"enabled": preset.fx.chorus.enabled, "rate_hz": preset.fx.chorus.rate_hz, "mix": preset.fx.chorus.mix},
                    "delay": {"enabled": preset.fx.delay.enabled, "sync_beats": preset.fx.delay.sync_beats, "feedback": preset.fx.delay.feedback, "mix": preset.fx.delay.mix},
                    "reverb": {"enabled": preset.fx.reverb.enabled, "kind": rev_kind, "rt60_s": preset.fx.reverb.rt60_s, "mix": preset.fx.reverb.mix},
                    "width": {"width": preset.fx.width.width, "bass_mono": preset.fx.width.bass_mono},
                    "tail_frames": report.fx_tail_frames,
                },
                "master": {
                    "pre": quality_metrics_json(&report.master.pre),
                    "post": quality_metrics_json(&report.master.post),
                    "drive_gain": report.master.drive_gain,
                    "lufs_delta": report.master.lufs_delta,
                    "target_lufs": preset.master.target_lufs,
                    "glue_ratio": preset.master.glue.ratio,
                    "glue_mix": preset.master.glue.mix,
                },
                "render_ms": render_ms,
                "audio": {
                    "rate": buffer.sample_rate(),
                    "channels": buffer.channels(),
                    "peak": buffer.peak(),
                    "rms": buffer.rms(),
                },
            });
            self.studio_session = Some(StudioSession { style: style_id, buffer, report: report_json.clone() });
            Ok(report_json)
        })();
        match &result {
            Ok(_) => self.studio_last_error = None,
            Err(e) => self.studio_last_error = Some(e.clone()),
        }
        result
    }

    /// Exports the last Studio loop as WAV/FLAC (offline).
    pub fn export_studio_loop(
        &self,
        container: AudioExportContainer,
        format: AudioExportFormat,
        bits: Option<u8>,
    ) -> Result<(Vec<u8>, Value), String> {
        let session = self
            .studio_session
            .as_ref()
            .ok_or_else(|| "Studio-слой ещё не отрендерен (POST /api/audio/studio/render)".to_string())?;
        let buffer = &session.buffer;
        let base = format!("studio-{}", session.style.key());
        match container {
            AudioExportContainer::Wav => {
                let dither = if format == AudioExportFormat::F32 {
                    Dither::None
                } else {
                    Dither::Tpdf { seed: DITHER_SEED }
                };
                let bytes = encode_wav(buffer, format.sample_format(), WavWriteOptions::with_dither(dither))
                    .map_err(|e| format!("WAV encode: {e}"))?;
                let filename = format!("{base}.wav");
                let meta = json!({
                    "container": "wav",
                    "format": format.id(),
                    "rate": buffer.sample_rate(),
                    "channels": buffer.channels(),
                    "frames": buffer.frames(),
                    "duration_seconds": buffer.duration_seconds(),
                    "bytes": bytes.len(),
                    "peak": buffer.peak(),
                    "true_peak": true_peak_4x(buffer),
                    "lufs": integrated_lufs(buffer),
                    "filename": filename,
                });
                Ok((bytes, meta))
            }
            AudioExportContainer::Flac => {
                let resolved = bits.unwrap_or(match format {
                    AudioExportFormat::U8 => 8,
                    AudioExportFormat::I16 => 16,
                    AudioExportFormat::I32 | AudioExportFormat::F32 => 24,
                });
                if !matches!(resolved, 8 | 16 | 24) {
                    return Err("Разрядность FLAC должна быть 8, 16 или 24 бит".into());
                }
                let options = FlacEncodeOptions { bits_per_sample: resolved, ..FlacEncodeOptions::default() };
                let bytes = encode_flac_with_options(buffer, options).map_err(|e| format!("FLAC encode: {e}"))?;
                let filename = format!("{base}.flac");
                let meta = json!({
                    "container": "flac",
                    "format": format!("flac{resolved}"),
                    "bits": resolved,
                    "rate": buffer.sample_rate(),
                    "channels": buffer.channels(),
                    "frames": buffer.frames(),
                    "duration_seconds": buffer.duration_seconds(),
                    "bytes": bytes.len(),
                    "peak": buffer.peak(),
                    "true_peak": true_peak_4x(buffer),
                    "lufs": integrated_lufs(buffer),
                    "filename": filename,
                });
                Ok((bytes, meta))
            }
        }
    }

    pub fn ambient_status_json(&self) -> Value {
        json!({
            "schema": "dsm.audio.ambient.status.v1",
            "prepared": self.ambient_session.is_some(),
            "report": self.ambient_session.as_ref().map(|s| s.report.clone()).unwrap_or(Value::Null),
            "last_error": self.ambient_last_error,
        })
    }

    pub fn waiting_status_json(&self) -> Value {
        json!({
            "schema": "dsm.audio.waiting.status.v1",
            "prepared": self.waiting_session.is_some(),
            "report": self.waiting_session.as_ref().map(|s| s.report.clone()).unwrap_or(Value::Null),
            "last_error": self.waiting_last_error,
        })
    }

    /// Renders a stereo spatial ambient loop (Step 3) and caches it for export.
    #[allow(clippy::too_many_arguments)]
    pub fn render_ambient_bed(
        &mut self,
        seed: Option<u64>,
        mode: Option<&str>,
        duration_seconds: Option<f32>,
        density: Option<f32>,
        motion: Option<f32>,
        brightness: Option<f32>,
        lufs_target: Option<f32>,
    ) -> Result<Value, String> {
        let result = (|| -> Result<Value, String> {
            let mode = match mode.map(str::trim).filter(|s| !s.is_empty()) {
                Some(m) => AmbientMode::parse(m)
                    .ok_or_else(|| format!("Неизвестный лад: {m} (lydian/dorian/aeolian/pentatonic)"))?,
                None => AmbientMode::Lydian,
            };
            let cfg = AmbientSpatialConfig {
                seed: seed.unwrap_or(1),
                sample_rate: 48_000,
                duration_seconds: duration_seconds.unwrap_or(16.0).clamp(8.0, 60.0),
                root_midi: 50,
                mode,
                density: density.unwrap_or(0.35).clamp(0.0, 1.0),
                motion: motion.unwrap_or(0.40).clamp(0.0, 1.0),
                brightness: brightness.unwrap_or(0.45).clamp(0.0, 1.0),
                width: 0.85,
                reverb_mix: 0.45,
                target: SpatialTarget::Stereo,
                lufs_target: Some(lufs_target.unwrap_or(-20.0).clamp(-40.0, -10.0)),
            };
            cfg.validate().map_err(|e| format!("Ambient: {e}"))?;
            let started = std::time::Instant::now();
            let (buffer, rep) = render_ambient_core(cfg).map_err(|e| format!("Ambient-рендер: {e}"))?;
            let render_ms = started.elapsed().as_millis().min(u64::MAX as u128) as u64;
            let report = json!({
                "schema": "dsm.audio.ambient.v1",
                "mode": cfg.mode.id(),
                "seed": cfg.seed,
                "duration_seconds": cfg.duration_seconds,
                "lufs_target": cfg.lufs_target,
                "frames": rep.frames,
                "events": rep.events,
                "layers": rep.layers,
                "true_peak_4x": rep.true_peak_4x,
                "integrated_lufs": rep.integrated_lufs,
                "render_ms": render_ms,
                "audio": {"rate": buffer.sample_rate(), "channels": buffer.channels(), "peak": buffer.peak(), "rms": buffer.rms(), "loop_frames": buffer.frames()},
            });
            self.ambient_session = Some(GenerativeSession { buffer, report: report.clone() });
            Ok(report)
        })();
        match &result {
            Ok(_) => self.ambient_last_error = None,
            Err(e) => self.ambient_last_error = Some(e.clone()),
        }
        result
    }

    /// Renders adaptive waiting music (finite expected wait or open-ended loop).
    pub fn render_waiting_bed(
        &mut self,
        seed: Option<u64>,
        expected_seconds: Option<f32>,
        open_ended: bool,
        max_seconds: Option<f32>,
        urgency: Option<f32>,
        lufs_target: Option<f32>,
    ) -> Result<Value, String> {
        let result = (|| -> Result<Value, String> {
            let cfg = WaitingConfig {
                seed: seed.unwrap_or(1),
                sample_rate: 48_000,
                expected_seconds: if open_ended { None } else { Some(expected_seconds.unwrap_or(12.0).clamp(1.0, 120.0)) },
                max_seconds: max_seconds.unwrap_or(30.0).clamp(30.0, 120.0),
                urgency: urgency.unwrap_or(0.30).clamp(0.0, 1.0),
                target: SpatialTarget::Stereo,
                lufs_target: Some(lufs_target.unwrap_or(-21.0).clamp(-40.0, -10.0)),
                fade_ms: 350,
            };
            cfg.validate().map_err(|e| format!("Waiting: {e}"))?;
            if let Some(e) = cfg.expected_seconds {
                if e > cfg.max_seconds {
                    return Err(format!("Ожидаемое время {e} с больше max_seconds {}", cfg.max_seconds));
                }
            }
            let plan = dsm_audio::waiting::plan_waiting(cfg.expected_seconds, cfg.urgency, cfg.max_seconds)
                .map_err(|e| format!("Waiting-план: {e}"))?;
            let started = std::time::Instant::now();
            let (buffer, rep) = render_waiting_core(cfg).map_err(|e| format!("Waiting-рендер: {e}"))?;
            let render_ms = started.elapsed().as_millis().min(u64::MAX as u128) as u64;
            let phases: Vec<Value> = plan.phases.iter().map(|p| json!({
                "kind": p.kind.id(),
                "start_s": p.start_s,
                "end_s": p.end_s,
                "entropy": p.entropy,
                "event_density": p.event_density,
                "brightness": p.brightness,
                "pulse": p.pulse,
                "width": p.width,
            })).collect();
            let report = json!({
                "schema": "dsm.audio.waiting.v1",
                "seed": cfg.seed,
                "bpm": plan.bpm,
                "total_seconds": plan.total_seconds,
                "loopable": plan.loopable,
                "phases": phases,
                "phase_count": rep.phases,
                "events": rep.events,
                "frames": rep.frames,
                "lufs_target": cfg.lufs_target,
                "true_peak_4x": rep.true_peak_4x,
                "integrated_lufs": rep.integrated_lufs,
                "render_ms": render_ms,
                "audio": {"rate": buffer.sample_rate(), "channels": buffer.channels(), "peak": buffer.peak(), "rms": buffer.rms()},
            });
            self.waiting_session = Some(GenerativeSession { buffer, report: report.clone() });
            Ok(report)
        })();
        match &result {
            Ok(_) => self.waiting_last_error = None,
            Err(e) => self.waiting_last_error = Some(e.clone()),
        }
        result
    }

    fn encode_stereo_export(
        buffer: &AudioBuffer,
        base: &str,
        container: AudioExportContainer,
        format: AudioExportFormat,
        bits: Option<u8>,
    ) -> Result<(Vec<u8>, Value), String> {
        match container {
            AudioExportContainer::Wav => {
                let dither = if format == AudioExportFormat::F32 { Dither::None } else { Dither::Tpdf { seed: DITHER_SEED } };
                let bytes = encode_wav(buffer, format.sample_format(), WavWriteOptions::with_dither(dither))
                    .map_err(|e| format!("WAV encode: {e}"))?;
                let filename = format!("{base}.wav");
                let meta = json!({
                    "container": "wav", "format": format.id(), "rate": buffer.sample_rate(), "channels": buffer.channels(),
                    "frames": buffer.frames(), "duration_seconds": buffer.duration_seconds(), "bytes": bytes.len(),
                    "peak": buffer.peak(), "true_peak": true_peak_4x(buffer), "lufs": integrated_lufs(buffer),
                    "filename": filename,
                });
                Ok((bytes, meta))
            }
            AudioExportContainer::Flac => {
                let resolved = bits.unwrap_or(match format {
                    AudioExportFormat::U8 => 8,
                    AudioExportFormat::I16 => 16,
                    AudioExportFormat::I32 | AudioExportFormat::F32 => 24,
                });
                if !matches!(resolved, 8 | 16 | 24) {
                    return Err("Разрядность FLAC должна быть 8, 16 или 24 бит".into());
                }
                let options = FlacEncodeOptions { bits_per_sample: resolved, ..FlacEncodeOptions::default() };
                let bytes = encode_flac_with_options(buffer, options).map_err(|e| format!("FLAC encode: {e}"))?;
                let filename = format!("{base}.flac");
                let meta = json!({
                    "container": "flac", "format": format!("flac{resolved}"), "bits": resolved,
                    "rate": buffer.sample_rate(), "channels": buffer.channels(), "frames": buffer.frames(),
                    "duration_seconds": buffer.duration_seconds(), "bytes": bytes.len(), "peak": buffer.peak(),
                    "true_peak": true_peak_4x(buffer), "lufs": integrated_lufs(buffer), "filename": filename,
                });
                Ok((bytes, meta))
            }
        }
    }

    fn export_generative(
        session: Option<&GenerativeSession>,
        missing: &str,
        base: &str,
        container: AudioExportContainer,
        format: AudioExportFormat,
        bits: Option<u8>,
    ) -> Result<(Vec<u8>, Value), String> {
        let session = session.ok_or_else(|| missing.to_string())?;
        Self::encode_stereo_export(&session.buffer, base, container, format, bits)
    }

    pub fn export_ambient_bed(&self, container: AudioExportContainer, format: AudioExportFormat, bits: Option<u8>) -> Result<(Vec<u8>, Value), String> {
        Self::export_generative(self.ambient_session.as_ref(), "Ambient ещё не отрендерен", "ambient-spatial", container, format, bits)
    }

    pub fn export_waiting_bed(&self, container: AudioExportContainer, format: AudioExportFormat, bits: Option<u8>) -> Result<(Vec<u8>, Value), String> {
        Self::export_generative(self.waiting_session.as_ref(), "Waiting ещё не отрендерен", "waiting", container, format, bits)
    }

    fn surround_playback_json(&mut self) -> Value {
        let status = self.surround_player.status();
        json!({
            "state": playback_state_id(status.state),
            "position_frames": status.position_frames,
            "duration_frames": status.duration_frames,
            "position_seconds": status.position_seconds,
            "duration_seconds": status.duration_seconds,
            "volume": status.volume,
            "recent_peak": status.recent_peak,
            "underruns": status.underruns,
            "output_sample_rate": status.output_sample_rate,
            "output_channels": status.output_channels,
            "last_error": status.last_error,
        })
    }

    /// Status of the last 5.1 render and the lazy 5.1 WASAPI player.
    pub fn surround_status_json(&mut self) -> Value {
        let playback = self.surround_playback_json();
        json!({
            "schema": "dsm.audio.surround.status.v1",
            "prepared": self.surround_session.is_some(),
            "report": self.surround_session.as_ref().map(|s| s.report.clone()).unwrap_or(Value::Null),
            "downmix": self.surround_session.as_ref().map(|s| json!({
                "frames": s.downmix.frames(),
                "rate": s.downmix.sample_rate(),
                "channels": s.downmix.channels(),
                "peak": s.downmix.peak(),
                "true_peak_4x": true_peak_4x(&s.downmix),
                "integrated_lufs": integrated_lufs(&s.downmix),
            })).unwrap_or(Value::Null),
            "playback": playback,
            "last_error": self.surround_last_error,
        })
    }

    fn surround_metrics_json(m: &SurroundMetrics) -> Value {
        json!({
            "frames": m.frames,
            "sample_peak": m.sample_peak,
            "true_peak_4x": m.true_peak_4x,
            "integrated_lufs": m.integrated_lufs,
            "channel_peaks": m.channel_peaks,
            "dc_offset": m.dc_offset,
            "click_count": m.click_count,
            "lr_correlation": m.lr_correlation,
            "lfe_hf_ratio_db": m.lfe_hf_ratio_db,
        })
    }

    /// Renders a 5.1 mix (ITU-R BS.775: FL/FR/FC/LFE/BL/BR) from the Song
    /// Engine, ambient bed, waiting music or the loaded stereo source, runs
    /// the linked 6-channel safe-master limiter and validates the result.
    /// Caches the 5.1 buffer and its stereo downmix for export/playback.
    pub fn render_surround_51(&mut self, opts: SurroundRenderOptions) -> Result<Value, String> {
        let result = (|| -> Result<Value, String> {
            let source = if opts.source.trim().is_empty() { "song" } else { opts.source.trim() };
            let source_id = source.to_ascii_lowercase();
            let started = std::time::Instant::now();
            let mut style_label: Option<String> = None;
            let mut mode_label: Option<String> = None;
            let mut scheme: Option<&'static str> = None;
            let stereo = match source_id.as_str() {
                "song" => {
                    let style_id = match opts.style.as_deref() {
                        Some(s) => SongStyleId::parse(s)
                            .ok_or_else(|| format!("Неизвестный стиль: {s} (racer/toon/kitchen/ocean)"))?,
                        None => SongStyleId::Ocean,
                    };
                    let seed = opts.seed.unwrap_or(0x3531_5352_4F4E47);
                    let mut brief = SongBrief::new(style_id, seed);
                    brief.bars = Some(opts.bars.unwrap_or(4).clamp(4, 8));
                    let song = compose_song(&brief).map_err(|e| format!("Композиция: {e}"))?;
                    let (buffer, _stats) = render_song_loop(&song, RENDER_RATE)
                        .map_err(|e| format!("Рендер песни 5.1: {e}"))?;
                    style_label = Some(style_id.key().to_string());
                    scheme = Some("song");
                    buffer
                }
                "ambient" => {
                    let mode = match opts.mode.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                        Some(m) => AmbientMode::parse(m)
                            .ok_or_else(|| format!("Неизвестный лад: {m} (lydian/dorian/aeolian/pentatonic)"))?,
                        None => AmbientMode::Lydian,
                    };
                    let cfg = AmbientSpatialConfig {
                        seed: opts.seed.unwrap_or(1),
                        sample_rate: RENDER_RATE,
                        duration_seconds: opts.duration_seconds.unwrap_or(8.0).clamp(8.0, 30.0),
                        root_midi: 50,
                        mode,
                        density: 0.35,
                        motion: 0.40,
                        brightness: 0.45,
                        width: 0.85,
                        reverb_mix: 0.45,
                        target: SpatialTarget::Stereo,
                        lufs_target: Some(-20.0),
                    };
                    let (buffer, _rep) = render_ambient_core(cfg)
                        .map_err(|e| format!("Ambient 5.1: {e}"))?;
                    mode_label = Some(mode.id().to_string());
                    scheme = Some("ambient");
                    buffer
                }
                "waiting" => {
                    let expected = match opts.duration_seconds {
                        Some(v) if v.is_finite() && v >= 6.0 => Some(v.clamp(6.0, 30.0)),
                        _ => None,
                    };
                    let cfg = WaitingConfig {
                        seed: opts.seed.unwrap_or(7),
                        sample_rate: RENDER_RATE,
                        expected_seconds: expected,
                        max_seconds: 30.0,
                        urgency: opts.urgency.unwrap_or(0.30).clamp(0.0, 1.0),
                        target: SpatialTarget::Stereo,
                        lufs_target: Some(-21.0),
                        fade_ms: 350,
                    };
                    let (buffer, _rep) = render_waiting_core(cfg)
                        .map_err(|e| format!("Waiting 5.1: {e}"))?;
                    scheme = Some("waiting");
                    buffer
                }
                "loaded" => {
                    let buffer = self.playback_buffer()?;
                    if buffer.duration_seconds() > 60.0 {
                        return Err("Для 5.1 из загруженного файла максимум 60 секунд".into());
                    }
                    let buffer = if buffer.sample_rate() == RENDER_RATE {
                        buffer
                    } else {
                        resample(&buffer, RENDER_RATE).map_err(|e| format!("Ресемплинг 48 кГц: {e}"))?
                    };
                    scheme = Some("loaded");
                    buffer
                }
                other => {
                    return Err(format!(
                        "Неизвестный источник 5.1: {other} (song/ambient/waiting/loaded)"
                    ))
                }
            };

            let mut upmix_settings = SurroundUpmixSettings::default();
            if let Some(v) = opts.centre_gain_db { upmix_settings.centre_gain_db = v; }
            if let Some(v) = opts.surround_gain_db { upmix_settings.surround_gain_db = v; }
            if let Some(v) = opts.lfe_gain_db { upmix_settings.lfe_gain_db = v; }
            if let Some(v) = opts.ambient_bleed_db { upmix_settings.ambient_bleed_db = v; }
            let mut surround = upmix_stereo_to_51(&stereo, &upmix_settings)
                .map_err(|e| format!("Upmix 5.1: {e}"))?;
            let bass_json = if opts.bass_management {
                let route = match opts.bass_route.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                    Some(r) => BassRoute::parse(r)
                        .ok_or_else(|| format!("Неизвестный bass route: {r} (fronts/fronts-centre/all-main)"))?,
                    None => BassRoute::Fronts,
                };
                let bm = BassManagement {
                    crossover_hz: opts.bass_crossover_hz.unwrap_or(80.0),
                    route,
                    ..BassManagement::default()
                };
                apply_bass_management(&mut surround, &bm).map_err(|e| format!("Bass management: {e}"))?;
                json!({"enabled": true, "crossover_hz": bm.crossover_hz, "route": route.id(), "lfe_mode": "add", "lfe_lowpass_hz": bm.lfe_lowpass_hz})
            } else {
                json!({"enabled": false})
            };
            let limited = Limiter::safe_master().process_surround(&surround, 1.0)
                .map_err(|e| format!("5.1 safe-master: {e}"))?;
            let metrics = validate_surround_51(&limited)
                .map_err(|e| format!("5.1 validate: {e}"))?;
            let downmix = downmix_51_to_stereo(&limited, &DownmixSettings::default())
                .map_err(|e| format!("5.1 downmix: {e}"))?;
            let render_ms = started.elapsed().as_millis().min(u64::MAX as u128) as u64;
            let report = json!({
                "schema": "dsm.audio.surround.v1",
                "source": source_id,
                "scheme": scheme,
                "style": style_label,
                "mode": mode_label,
                "seed": opts.seed,
                "frames": limited.frames(),
                "duration_seconds": limited.duration_seconds(),
                "sample_rate": limited.sample_rate(),
                "channels": SURROUND_51_CHANNELS,
                "layout": SURROUND_51_LAYOUT,
                "channel_mask": WAVE_CHANNEL_MASK_51,
                "valid": true,
                "metrics": Self::surround_metrics_json(&metrics),
                "upmix": {
                    "centre_gain_db": upmix_settings.centre_gain_db,
                    "surround_gain_db": upmix_settings.surround_gain_db,
                    "lfe_gain_db": upmix_settings.lfe_gain_db,
                    "ambient_bleed_db": upmix_settings.ambient_bleed_db,
                    "centre_from_correlation": upmix_settings.centre_from_correlation,
                    "surround_mode": upmix_settings.surround_mode.id(),
                    "lfe_crossover_hz": upmix_settings.lfe_crossover_hz,
                },
                "bass_management": bass_json,
                "downmix": {
                    "centre_db": -3.01,
                    "surround_db": -3.01,
                    "lfe": "mute",
                    "peak": downmix.peak(),
                    "true_peak_4x": true_peak_4x(&downmix),
                    "integrated_lufs": integrated_lufs(&downmix),
                },
                "render_ms": render_ms,
                "audio": {
                    "rate": limited.sample_rate(),
                    "channels": SURROUND_51_CHANNELS,
                    "frames": limited.frames(),
                    "peak": limited.peak(),
                    "true_peak_4x": metrics.true_peak_4x,
                    "lufs": metrics.integrated_lufs,
                    "lfe_hf_ratio_db": metrics.lfe_hf_ratio_db,
                    "lr_correlation": metrics.lr_correlation,
                },
            });
            self.surround_session = Some(SurroundSession {
                surround: limited,
                downmix,
                report: report.clone(),
                source: source_id,
            });
            Ok(report)
        })();
        match &result {
            Ok(_) => self.surround_last_error = None,
            Err(e) => self.surround_last_error = Some(e.clone()),
        }
        result
    }

    /// Exports the cached 5.1 render as `WAVE_FORMAT_EXTENSIBLE` 6-channel WAV
    /// (F32 by default or 24-bit TPDF PCM).
    pub fn export_surround_51(&self, format: Option<&str>) -> Result<(Vec<u8>, Value), String> {
        let session = self.surround_session.as_ref()
            .ok_or_else(|| "5.1 ещё не отрендерен (POST /api/audio/surround/render)".to_string())?;
        let format = Wav51Format::parse(format.unwrap_or("f32"))
            .ok_or_else(|| "Формат 5.1 WAV: f32 или i24".to_string())?;
        let bytes = encode_wav_51(&session.surround, format)
            .map_err(|e| format!("5.1 WAV encode: {e}"))?;
        let metrics = validate_surround_51(&session.surround)
            .map_err(|e| format!("5.1 validate: {e}"))?;
        let filename = format!("surround-5.1-{}.wav", format.id());
        let meta = json!({
            "container": "wav51",
            "format": format.id(),
            "channels": SURROUND_51_CHANNELS,
            "channel_mask": WAVE_CHANNEL_MASK_51,
            "layout": SURROUND_51_LAYOUT,
            "rate": session.surround.sample_rate(),
            "frames": session.surround.frames(),
            "duration_seconds": session.surround.duration_seconds(),
            "bytes": bytes.len(),
            "source": session.source,
            "peak": session.surround.peak(),
            "true_peak_4x": metrics.true_peak_4x,
            "integrated_lufs": metrics.integrated_lufs,
            "lfe_hf_ratio_db": metrics.lfe_hf_ratio_db,
            "filename": filename,
        });
        Ok((bytes, meta))
    }

    /// Exports the stereo compatibility downmix of the cached 5.1 render.
    pub fn export_surround_downmix(
        &self,
        container: AudioExportContainer,
        format: AudioExportFormat,
        bits: Option<u8>,
    ) -> Result<(Vec<u8>, Value), String> {
        let session = self.surround_session.as_ref()
            .ok_or_else(|| "5.1 ещё не отрендерен (POST /api/audio/surround/render)".to_string())?;
        Self::encode_stereo_export(&session.downmix, "surround-downmix", container, format, bits)
    }

    /// Starts lazy shared-mode WASAPI playback of the cached 5.1 mix.
    pub fn surround_play_51(&mut self) -> Result<Value, String> {
        let buffer = self.surround_session.as_ref()
            .ok_or_else(|| "5.1 ещё не отрендерен (POST /api/audio/surround/render)".to_string())?
            .surround
            .clone();
        let result = self.surround_player.play_surround(&buffer);
        match result {
            Ok(()) => {
                self.surround_last_error = None;
                Ok(self.surround_playback_json())
            }
            Err(e) => {
                let message = format!("WASAPI 5.1: {e}");
                self.surround_last_error = Some(message.clone());
                Err(message)
            }
        }
    }

    pub fn surround_pause_51(&mut self) -> Result<Value, String> {
        self.surround_player.pause().map_err(|e| format!("WASAPI 5.1 pause: {e}"))?;
        Ok(self.surround_playback_json())
    }

    pub fn surround_resume_51(&mut self) -> Result<Value, String> {
        self.surround_player.resume().map_err(|e| format!("WASAPI 5.1 resume: {e}"))?;
        Ok(self.surround_playback_json())
    }

    pub fn surround_stop_51(&mut self) -> Value {
        self.surround_player.stop();
        self.surround_playback_json()
    }

    /// Loads WAV or MIDI bytes; never opens the output device.
    pub fn load(&mut self, name: &str, bytes: &[u8]) -> Result<(), String> {
        if bytes.is_empty() {
            return Err("Пустой файл".into());
        }
        if bytes.len() > MAX_AUDIO_SOURCE_BYTES {
            return Err(format!(
                "Файл {} байт превышает лимит {} МиБ",
                bytes.len(),
                MAX_AUDIO_SOURCE_BYTES / (1024 * 1024)
            ));
        }
        let is_wav = bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WAVE";
        let is_flac = bytes.len() >= 4 && &bytes[0..4] == b"fLaC";
        let is_midi = bytes.starts_with(b"MThd");
        let is_mp3 = !is_wav && !is_flac && !is_midi && crate::mp3::looks_like_mp3(bytes);
        let source = if is_wav {
            let buffer = read_wav_with_options(
                bytes,
                WavReadOptions::with_max_data_bytes(MAX_AUDIO_SOURCE_BYTES as u64),
            )
            .map_err(|e| format!("WAV не прочитан: {e}"))?;
            if buffer.is_empty() {
                return Err("WAV не содержит аудиокадров".into());
            }
            let rate = buffer.sample_rate();
            if !(MIN_SOURCE_RATE..=MAX_SOURCE_RATE).contains(&rate) {
                return Err(format!(
                    "Частота WAV {rate} Гц вне допустимого диапазона {MIN_SOURCE_RATE}..={MAX_SOURCE_RATE}"
                ));
            }
            let duration = buffer.duration_seconds();
            if !duration.is_finite() || duration > MAX_AUDIO_DURATION_SECONDS {
                return Err(format!(
                    "Длительность {duration:.2} с превышает лимит {MAX_AUDIO_DURATION_SECONDS:.0} с"
                ));
            }
            let peak = buffer.peak();
            let lufs = integrated_lufs(&buffer);
            LoadedSource {
                name: clean_name(name, "audio.wav"),
                kind: "wav",
                source_bytes: bytes.len(),
                duration_seconds: duration,
                sample_rate: rate,
                channels: buffer.channels(),
                peak: Some(peak),
                lufs,
                source: SourceKind::Wav(buffer),
                rendered: None,
                render_stats: None,
                midi_bytes: None,
            }
        } else if is_flac {
            // Native FLAC is decoded by the zero-dependency dsm-audio codec into
            // the same PCM buffer path as WAV (playback/export/seek/volume).
            let decoded = decode_flac_with_options(
                bytes,
                FlacDecodeOptions {
                    verify_md5: true,
                    max_decoded_samples: MAX_DECODED_SAMPLES,
                },
            )
            .map_err(|e| format!("FLAC не прочитан: {e}"))?;
            let buffer = decoded.audio;
            if buffer.is_empty() {
                return Err("FLAC не содержит аудиокадров".into());
            }
            let rate = buffer.sample_rate();
            if !(MIN_SOURCE_RATE..=MAX_SOURCE_RATE).contains(&rate) {
                return Err(format!(
                    "Частота FLAC {rate} Гц вне допустимого диапазона {MIN_SOURCE_RATE}..={MAX_SOURCE_RATE}"
                ));
            }
            let duration = buffer.duration_seconds();
            if !duration.is_finite() || duration > MAX_AUDIO_DURATION_SECONDS {
                return Err(format!(
                    "Длительность FLAC {duration:.2} с превышает лимит {MAX_AUDIO_DURATION_SECONDS:.0} с"
                ));
            }
            let peak = buffer.peak();
            let lufs = integrated_lufs(&buffer);
            LoadedSource {
                name: clean_name(name, "audio.flac"),
                kind: "flac",
                source_bytes: bytes.len(),
                duration_seconds: duration,
                sample_rate: rate,
                channels: buffer.channels(),
                peak: Some(peak),
                lufs,
                source: SourceKind::Wav(buffer),
                rendered: None,
                render_stats: None,
                midi_bytes: None,
            }
        } else if is_mp3 {
            // MP3 is decoded offline by the host-side pure-Rust decoder into the
            // same PCM buffer path as WAV/FLAC (playback, seek, WAV/FLAC export).
            let decoded = crate::mp3::decode_mp3_with_limit(
                bytes,
                MAX_DECODED_SAMPLES,
                MAX_AUDIO_DURATION_SECONDS,
            )?;
            let buffer = decoded.audio;
            if buffer.is_empty() {
                return Err("MP3 не содержит аудиокадров".into());
            }
            let rate = buffer.sample_rate();
            let duration = buffer.duration_seconds();
            let peak = buffer.peak();
            let lufs = integrated_lufs(&buffer);
            LoadedSource {
                name: clean_name(name, "audio.mp3"),
                kind: "mp3",
                source_bytes: bytes.len(),
                duration_seconds: duration,
                sample_rate: rate,
                channels: buffer.channels(),
                peak: Some(peak),
                lufs,
                source: SourceKind::Wav(buffer),
                rendered: None,
                render_stats: None,
                midi_bytes: None,
            }
        } else if is_midi {
            let smf = parse_smf(bytes).map_err(|e| format!("MIDI не прочитан: {e}"))?;
            if smf.channel_events().is_empty() {
                return Err("MIDI не содержит note/channel события".into());
            }
            let tempo = smf.tempo_map().map_err(|e| format!("MIDI tempo map: {e}"))?;
            let duration = tempo.duration_seconds(smf.end_tick());
            if !duration.is_finite() || duration <= 0.0 || duration > MAX_AUDIO_DURATION_SECONDS {
                return Err(format!(
                    "Длительность MIDI {duration:.2} с вне диапазона 0..={MAX_AUDIO_DURATION_SECONDS:.0} с"
                ));
            }
            LoadedSource {
                name: clean_name(name, "audio.mid"),
                kind: "midi",
                source_bytes: bytes.len(),
                duration_seconds: duration,
                sample_rate: RENDER_RATE,
                channels: 2,
                peak: None,
                lufs: None,
                source: SourceKind::Midi(smf),
                rendered: None,
                render_stats: None,
                midi_bytes: Some(bytes.to_vec()),
            }
        } else {
            return Err(
                "Поддерживаются WAV (RIFF/WAVE), FLAC (fLaC), MP3 (MPEG Layer III) и MIDI (MThd)"
                    .into(),
            );
        };

        // Replacing the source stops any previous playback (and releases WASAPI).
        self.stop();
        self.source = Some(source);
        // Any previous Tempo Reader/layer/adaptive score belongs to the old source.
        self.music_analysis = None;
        self.music_layer = None;
        self.music_adaptive = None;
        self.music_transition = None;
        if self.music_playback.is_some() {
            self.halt_music_live();
        }
        self.sync_music_director_claims();
        self.music_last_error = None;
        Ok(())
    }

    pub fn play(&mut self) -> Result<(), String> {
        let buffer = self.playback_buffer()?;
        let player = self.player.get_or_insert_with(Player::new);
        player.set_volume(self.volume).map_err(|e| e.to_string())?;
        match player.play_buffer(buffer) {
            Ok(()) => {
                self.last_error = None;
                Ok(())
            }
            Err(e) => {
                let message = format!("WASAPI: {e}");
                self.last_error = Some(message.clone());
                Err(message)
            }
        }
    }

    pub fn pause(&mut self) -> Result<(), String> {
        let player = self.player.as_mut().ok_or_else(no_playback)?;
        player.pause().map_err(|e| e.to_string())
    }

    pub fn resume(&mut self) -> Result<(), String> {
        let player = self.player.as_mut().ok_or_else(no_playback)?;
        player.resume().map_err(|e| e.to_string())
    }

    pub fn stop(&mut self) {
        // Joins the WASAPI output thread and releases the device; dropping the
        // idle Player keeps the service honestly lazy until the next Play.
        if let Some(mut player) = self.player.take() {
            player.stop();
        }
        self.stop_electronika_live();
        self.last_error = None;
    }

    pub fn seek(&mut self, seconds: f64) -> Result<(), String> {
        if !seconds.is_finite() {
            return Err("Позиция seek должна быть конечной".into());
        }
        let player = self.player.as_mut().ok_or_else(no_playback)?;
        player.seek(seconds).map_err(|e| e.to_string())
    }

    pub fn set_volume(&mut self, volume: f32) -> Result<(), String> {
        if !volume.is_finite() || !(0.0..=2.0).contains(&volume) {
            return Err("Громкость должна быть в 0.0..=2.0".into());
        }
        self.volume = volume;
        if let Some(player) = &mut self.player {
            player.set_volume(volume).map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    /// Renders the current source to WAV; also returns JSON metadata.
    pub fn export_wav(
        &mut self,
        format: AudioExportFormat,
        rate: u32,
        channels: u16,
    ) -> Result<(Vec<u8>, Value), String> {
        self.export_wav_inner(format, rate, channels)
    }

    /// Converts the current source (WAV/FLAC/MP3/MIDI) to native FLAC offline.
    /// `bits` is 8, 16 (default) or 24; `rate` is 44100/48000; `channels` 1/2.
    pub fn export_flac(
        &mut self,
        bits: u8,
        rate: u32,
        channels: u16,
    ) -> Result<(Vec<u8>, Value), String> {
        if !matches!(bits, 8 | 16 | 24) {
            return Err("Разрядность FLAC должна быть 8, 16 или 24 бит".into());
        }
        let name = self
            .source
            .as_ref()
            .ok_or_else(|| "Аудио не загружено".to_string())?
            .name
            .clone();
        let buffer = self.prepare_export_buffer(rate, channels)?;
        let options = FlacEncodeOptions {
            bits_per_sample: bits,
            ..FlacEncodeOptions::default()
        };
        let bytes = encode_flac_with_options(&buffer, options)
            .map_err(|e| format!("FLAC encode: {e}"))?;
        let format_id = format!("flac{bits}");
        let meta = json!({
            "container": "flac",
            "format": format_id,
            "bits": bits,
            "rate": rate,
            "channels": channels,
            "frames": buffer.frames(),
            "duration_seconds": buffer.duration_seconds(),
            "bytes": bytes.len(),
            "peak": buffer.peak(),
            "true_peak": true_peak_4x(&buffer),
            "lufs": integrated_lufs(&buffer),
            "filename": export_filename(&name, &format_id, rate, channels, "flac"),
        });
        Ok((bytes, meta))
    }

    /// Dispatches export to WAV or FLAC. For FLAC, `bits` is used (8/16/24);
    /// when `None`, the WAV format hint maps to 8/16/24 bit FLAC.
    pub fn export_selected(
        &mut self,
        container: AudioExportContainer,
        format: AudioExportFormat,
        bits: Option<u8>,
        rate: u32,
        channels: u16,
    ) -> Result<(Vec<u8>, Value), String> {
        match container {
            AudioExportContainer::Wav => self.export_wav(format, rate, channels),
            AudioExportContainer::Flac => {
                let resolved = bits.unwrap_or(match format {
                    AudioExportFormat::U8 => 8,
                    AudioExportFormat::I16 => 16,
                    AudioExportFormat::I32 | AudioExportFormat::F32 => 24,
                });
                self.export_flac(resolved, rate, channels)
            }
        }
    }

    fn prepare_export_buffer(
        &mut self,
        rate: u32,
        channels: u16,
    ) -> Result<AudioBuffer, String> {
        if !matches!(rate, 44_100 | 48_000) {
            return Err("Частота экспорта должна быть 44100 или 48000 Гц".into());
        }
        if channels != 1 && channels != 2 {
            return Err("Каналы экспорта: 1 (mono) или 2 (stereo)".into());
        }
        let buffer = self.playback_buffer()?;
        let buffer = if buffer.sample_rate() == rate {
            buffer
        } else {
            resample(&buffer, rate).map_err(|e| format!("resample: {e}"))?
        };
        let buffer = convert_channels(&buffer, channels)?;
        Limiter::safe_master()
            .process(&buffer, 1.0)
            .map_err(|e| format!("safe master: {e}"))
    }

    fn export_wav_inner(
        &mut self,
        format: AudioExportFormat,
        rate: u32,
        channels: u16,
    ) -> Result<(Vec<u8>, Value), String> {
        let source = self.source.as_ref().ok_or_else(|| "Аудио не загружено".to_string())?;
        let name = source.name.clone();
        let buffer = self.prepare_export_buffer(rate, channels)?;
        let dither = if format == AudioExportFormat::F32 {
            Dither::None
        } else {
            Dither::Tpdf { seed: DITHER_SEED }
        };
        let bytes = encode_wav(
            &buffer,
            format.sample_format(),
            WavWriteOptions::with_dither(dither),
        )
        .map_err(|e| format!("WAV encode: {e}"))?;
        let meta = json!({
            "container": "wav",
            "format": format.id(),
            "rate": rate,
            "channels": channels,
            "frames": buffer.frames(),
            "duration_seconds": buffer.duration_seconds(),
            "bytes": bytes.len(),
            "peak": buffer.peak(),
            "true_peak": true_peak_4x(&buffer),
            "lufs": integrated_lufs(&buffer),
            "filename": export_filename(&name, format.id(), rate, channels, "wav"),
        });
        Ok((bytes, meta))
    }

    /// Returns the original loaded MIDI bytes (a MIDI->MIDI save) with a safe
    /// attachment filename. WAV sources are rejected explicitly.
    pub fn export_midi(&mut self) -> Result<(Vec<u8>, Value), String> {
        let source = self
            .source
            .as_ref()
            .ok_or_else(|| "Аудио не загружено".to_string())?;
        let bytes = source
            .midi_bytes
            .clone()
            .ok_or_else(|| "Сохранить MIDI можно только для загруженного MIDI-файла".to_string())?;
        let stem = std::path::Path::new(&source.name)
            .file_stem()
            .and_then(|value| value.to_str())
            .unwrap_or("audio");
        let safe: String = stem
            .chars()
            .map(|ch| {
                if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.') {
                    ch
                } else {
                    '_'
                }
            })
            .take(64)
            .collect();
        let safe = if safe.is_empty() { "audio".to_string() } else { safe };
        let filename = format!("{safe}.mid");
        let meta = json!({
            "format": "midi",
            "bytes": bytes.len(),
            "filename": filename,
        });
        Ok((bytes, meta))
    }

    /// JSON snapshot for `GET /api/audio/status` and mutations.
    pub fn status_json(&mut self) -> Value {
        let source_json = match &self.source {
            None => json!({"loaded": false}),
            Some(source) => json!({
                "loaded": true,
                "name": source.name,
                "kind": source.kind,
                "source_bytes": source.source_bytes,
                "duration_seconds": source.duration_seconds,
                "sample_rate": source.sample_rate,
                "channels": source.channels,
                "peak": source.peak,
                "lufs": source.lufs,
                "voices": {
                    "limit": dsm_audio::DEFAULT_MAX_VOICES,
                    "peak_active": source.render_stats.map(|stats| stats.peak_active_voices),
                },
            }),
        };
        let playback = match &mut self.player {
            Some(player) => {
                let status = player.status();
                json!({
                    "state": playback_state_id(status.state),
                    "position_seconds": status.position_seconds,
                    "duration_seconds": status.duration_seconds,
                    "volume": status.volume,
                    "recent_peak": status.recent_peak,
                    "underruns": status.underruns,
                    "output_sample_rate": status.output_sample_rate,
                    "output_channels": status.output_channels,
                    "last_error": status.last_error.clone(),
                })
            }
            None => {
                let source_duration = self
                    .source
                    .as_ref()
                    .map(|source| source.duration_seconds)
                    .unwrap_or(0.0);
                json!({
                    "state": "idle",
                    "position_seconds": 0.0,
                    "duration_seconds": source_duration,
                    "volume": self.volume,
                    "recent_peak": 0.0,
                    "underruns": 0,
                    "output_sample_rate": RENDER_RATE,
                    "output_channels": 2,
                    "last_error": null,
                })
            }
        };
        let stream_open = matches!(
            playback.get("state").and_then(Value::as_str),
            Some("playing" | "paused")
        );
        json!({
            "schema": "dsm.audio_service.v1",
            "engine_version": dsm_audio::ENGINE_VERSION,
            "available": true,
            "lazy": !stream_open,
            "loaded": self.source.is_some(),
            "source": source_json,
            "playback": playback,
            "last_error": self.last_error,
            "export": {
                "containers": ["wav", "flac"],
                "formats": ["u8", "i16", "i32", "f32"],
                "flac_bits": [8, 16, 24],
                "rates": [44100, 48000],
                "channels": [1, 2],
            },
            "limits": {
                "max_source_bytes": MAX_AUDIO_SOURCE_BYTES,
                "max_duration_seconds": MAX_AUDIO_DURATION_SECONDS,
            },
        })
    }

    fn playback_buffer(&mut self) -> Result<AudioBuffer, String> {
        let Some(source) = self.source.as_mut() else {
            return Err("Аудио не загружено".into());
        };
        match &source.source {
            SourceKind::Wav(buffer) => Limiter::safe_master()
                .process(buffer, 1.0)
                .map_err(|e| format!("safe master: {e}")),
            SourceKind::Midi(smf) => {
                if source.rendered.is_none() {
                    let options = RenderOptions {
                        sample_rate: RENDER_RATE,
                        tail_seconds: 1.5,
                        ..RenderOptions::default()
                    };
                    let (raw, stats) = render_smf_with_stats(smf, &InstrumentBank::new(), &options)
                        .map_err(|e| format!("MIDI render: {e}"))?;
                    let rendered = Limiter::safe_master()
                        .process(&raw, 1.0)
                        .map_err(|e| format!("safe master: {e}"))?;
                    if rendered.is_empty() {
                        return Err("MIDI отрендерился в пустой буфер".into());
                    }
                    let peak = rendered.peak();
                    let lufs = integrated_lufs(&rendered);
                    source.peak = Some(peak);
                    source.lufs = lufs;
                    source.rendered = Some(rendered);
                    source.render_stats = Some(stats);
                }
                Ok(source
                    .rendered
                    .as_ref()
                    .expect("rendered was just populated")
                    .clone())
            }
        }
    }
}

fn no_playback() -> String {
    "Активное воспроизведение отсутствует".into()
}

fn playback_state_id(state: PlaybackState) -> &'static str {
    match state {
        PlaybackState::Idle => "idle",
        PlaybackState::Playing => "playing",
        PlaybackState::Paused => "paused",
        PlaybackState::Finished => "finished",
        PlaybackState::Error => "error",
    }
}

fn clean_name(name: &str, fallback: &str) -> String {
    let cleaned: String = name
        .trim()
        .chars()
        .filter(|ch| !ch.is_control())
        .take(160)
        .collect();
    if cleaned.is_empty() {
        fallback.to_string()
    } else {
        cleaned
    }
}

fn export_filename(
    source_name: &str,
    format: &str,
    rate: u32,
    channels: u16,
    extension: &str,
) -> String {
    let stem = std::path::Path::new(source_name)
        .file_stem()
        .and_then(|value| value.to_str())
        .unwrap_or("audio");
    let safe: String = stem
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.') {
                ch
            } else {
                '_'
            }
        })
        .take(64)
        .collect();
    let safe = if safe.is_empty() { "audio".to_string() } else { safe };
    format!("{safe}-{rate}-{channels}ch-{format}.{extension}")
}

fn convert_channels(buffer: &AudioBuffer, target: u16) -> Result<AudioBuffer, String> {
    if buffer.channels() == target {
        return Ok(buffer.clone());
    }
    let samples = buffer.samples();
    match (buffer.channels(), target) {
        (2, 1) => {
            let mono = samples
                .chunks_exact(2)
                .map(|pair| 0.5 * (pair[0] + pair[1]))
                .collect();
            AudioBuffer::mono(buffer.sample_rate(), mono).map_err(|e| e.to_string())
        }
        (1, 2) => {
            let mut stereo = Vec::with_capacity(samples.len() * 2);
            for &sample in samples {
                stereo.push(sample);
                stereo.push(sample);
            }
            AudioBuffer::stereo(buffer.sample_rate(), stereo).map_err(|e| e.to_string())
        }
        _ => Err("Неподдерживаемое преобразование каналов".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dsm_audio::{encode_flac, encode_wav, parse_smf, write_smf, ChannelMessage, SampleFormat, SmfEvent, SmfTrack, TrackEvent, WavWriteOptions};

    fn wav_bytes(rate: u32, channels: u16, samples: Vec<f32>) -> Vec<u8> {
        let buffer = AudioBuffer::new(rate, channels, samples).unwrap();
        encode_wav(&buffer, SampleFormat::I16, WavWriteOptions::default()).unwrap()
    }

    fn midi_bytes() -> Vec<u8> {
        let mut track = SmfTrack::new();
        track.events.push(TrackEvent::new(0, SmfEvent::Tempo { microseconds_per_quarter: 500_000 }));
        track.events.push(TrackEvent::new(0, SmfEvent::Channel(ChannelMessage::ProgramChange { channel: 0, program: 8 })));
        track.events.push(TrackEvent::new(0, SmfEvent::Channel(ChannelMessage::NoteOn { channel: 0, key: 60, velocity: 90 })));
        track.events.push(TrackEvent::new(480, SmfEvent::Channel(ChannelMessage::NoteOff { channel: 0, key: 60, velocity: 0 })));
        let smf = Smf { format: 0, ppqn: 480, tracks: vec![track] };
        write_smf(&smf).unwrap()
    }

    #[test]
    fn lazy_service_loads_wav_and_exports_all_formats_without_device() {
        let mut service = AudioService::new();
        let initial = service.status_json();
        assert_eq!(initial["loaded"], false);
        assert_eq!(initial["lazy"], true);
        assert_eq!(initial["playback"]["state"], "idle");
        assert!(service.play().is_err());

        let wav = wav_bytes(48_000, 2, vec![0.2; 9_600]);
        service.load("test-clip.wav", &wav).unwrap();
        let status = service.status_json();
        assert_eq!(status["loaded"], true);
        assert_eq!(status["lazy"], true, "load must not open the device/player");
        assert_eq!(status["source"]["kind"], "wav");
        assert_eq!(status["source"]["name"], "test-clip.wav");
        assert!((status["source"]["duration_seconds"].as_f64().unwrap() - 0.1).abs() < 1e-6);
        assert_eq!(status["playback"]["state"], "idle");

        for (format, expected_tag) in [
            (AudioExportFormat::U8, 1u16),
            (AudioExportFormat::I16, 1),
            (AudioExportFormat::I32, 1),
            (AudioExportFormat::F32, 3),
        ] {
            let (bytes, meta) = service.export_wav(format, 44_100, 1).unwrap();
            assert_eq!(&bytes[0..4], b"RIFF");
            assert_eq!(u16::from_le_bytes([bytes[20], bytes[21]]), expected_tag);
            assert_eq!(meta["format"], format.id());
            assert_eq!(meta["rate"], 44_100);
            assert_eq!(meta["channels"], 1);
            assert!(meta["filename"].as_str().unwrap().ends_with(".wav"));
            assert!(bytes.len() > 44);
        }
        assert!(service.export_wav(AudioExportFormat::I16, 22_050, 2).is_err());
        assert!(service.export_wav(AudioExportFormat::I16, 48_000, 3).is_err());
        assert!(service.export_midi().is_err(), "WAV source must not pretend to be MIDI");
    }

    #[test]
    fn loads_midi_renders_only_when_requested_and_cleans_source_on_error() {
        let mut service = AudioService::new();
        let midi = midi_bytes();
        assert!(parse_smf(&midi).is_ok());
        service.load("motif.mid", &midi).unwrap();
        let status = service.status_json();
        assert_eq!(status["loaded"], true);
        assert_eq!(status["source"]["kind"], "midi");
        assert_eq!(status["source"]["sample_rate"], 48_000);
        assert!(status["source"]["duration_seconds"].as_f64().unwrap() > 0.0);
        assert_eq!(status["lazy"], true);
        let (bytes, meta) = service.export_wav(AudioExportFormat::I16, 48_000, 2).unwrap();
        assert!(bytes.len() > 44);
        assert!(meta["duration_seconds"].as_f64().unwrap() > 0.5);
        let status = service.status_json();
        assert!(status["source"]["peak"].as_f64().is_some());
        assert!(status["source"]["voices"]["peak_active"].as_u64().is_some());
        assert_eq!(status["source"]["voices"]["limit"], 24);
        let (midi_out, midi_meta) = service.export_midi().unwrap();
        assert_eq!(&midi_out[..4], b"MThd");
        assert_eq!(midi_meta["format"], "midi");
        assert!(midi_meta["filename"].as_str().unwrap().ends_with(".mid"));

        // Invalid replacement must not destroy the already loaded source.
        assert!(service.load("bad.wav", b"not audio").is_err());
        assert_eq!(service.status_json()["loaded"], true);
        assert_eq!(service.status_json()["source"]["name"], "motif.mid");
    }

    #[test]
    fn rejects_oversized_invalid_and_long_sources() {
        let mut service = AudioService::new();
        assert!(service.load("empty.wav", &[]).is_err());
        assert!(service.load("bad.bin", b"hello").is_err());
        assert!(service.load("bad.mid", b"MThd").is_err());
        assert!(service.load("x.wav", &vec![0u8; MAX_AUDIO_SOURCE_BYTES + 1]).is_err());

        // 301 s mono 8 kHz exceeds the 300 s duration limit without a huge test buffer.
        let samples = vec![0.01f32; 8_000 * 301];
        let long = encode_wav(
            &AudioBuffer::mono(8_000, samples).unwrap(),
            SampleFormat::I16,
            WavWriteOptions::default(),
        )
        .unwrap();
        assert!(service.load("long.wav", &long).is_err());
        assert_eq!(service.status_json()["loaded"], false);
    }

    #[test]
    fn flac_source_decodes_exports_and_stays_lazy() {
        let mut service = AudioService::new();
        // 0.5 s stereo 44.1 kHz via the zero-dependency FLAC encoder.
        let samples = vec![0.1f32; 44_100];
        let buffer = AudioBuffer::stereo(44_100, samples).unwrap();
        let flac = encode_flac(&buffer).unwrap();
        assert_eq!(&flac[..4], b"fLaC");
        service.load("song.flac", &flac).unwrap();
        let status = service.status_json();
        assert_eq!(status["loaded"], true);
        assert_eq!(status["lazy"], true, "FLAC load must not open the device");
        assert_eq!(status["source"]["kind"], "flac");
        assert_eq!(status["source"]["name"], "song.flac");
        assert_eq!(status["source"]["sample_rate"], 44_100);
        assert_eq!(status["source"]["channels"], 2);
        assert!((status["source"]["duration_seconds"].as_f64().unwrap() - 0.5).abs() < 1e-3);
        assert!(status["source"]["peak"].as_f64().is_some());
        let (wav, meta) = service.export_wav(AudioExportFormat::I16, 48_000, 2).unwrap();
        assert_eq!(&wav[..4], b"RIFF");
        assert_eq!(meta["rate"], 48_000);
        assert!(wav.len() > 44);
        // Corrupt FLAC must not destroy the already loaded source.
        assert!(service.load("bad.flac", b"fLaC definitely not flac").is_err());
        assert_eq!(service.status_json()["source"]["name"], "song.flac");
        assert_eq!(service.status_json()["lazy"], true);
    }

    #[test]
    fn accepts_minimal_format0_midi_fixture() {
        // Must match the bytes generated by tests/qa/suite-web-ui.ps1.
        let bytes: [u8; 45] = [
            0x4D, 0x54, 0x68, 0x64, 0x00, 0x00, 0x00, 0x06, 0x00, 0x00, 0x00, 0x01, 0x01, 0xE0,
            0x4D, 0x54, 0x72, 0x6B, 0x00, 0x00, 0x00, 0x17,
            0x00, 0xFF, 0x51, 0x03, 0x07, 0xA1, 0x20,
            0x00, 0xC0, 0x08,
            0x00, 0x90, 0x3C, 0x5A,
            0x83, 0x60, 0x80, 0x3C, 0x00,
            0x00, 0xFF, 0x2F, 0x00,
        ];
        let mut service = AudioService::new();
        service.load("fixture.mid", &bytes).expect("valid minimal SMF");
        let status = service.status_json();
        assert_eq!(status["source"]["kind"], "midi");
        assert!((status["source"]["duration_seconds"].as_f64().unwrap() - 0.5).abs() < 1e-6);
        let (_, meta) = service.export_wav(AudioExportFormat::I16, 48_000, 2).unwrap();
        assert_eq!(meta["format"], "i16");
        assert_eq!(service.status_json()["lazy"], true);
    }

    #[test]
    fn mp3_source_decodes_and_converts_to_wav_and_flac_offline() {
        const MP3: &[u8] = include_bytes!("../tests/fixtures/audio/tone-1s-stereo.mp3");
        let mut service = AudioService::new();
        service.load("tone.mp3", MP3).unwrap();
        let status = service.status_json();
        assert_eq!(status["loaded"], true);
        assert_eq!(status["lazy"], true, "MP3 load must not open the device");
        assert_eq!(status["source"]["kind"], "mp3");
        assert_eq!(status["source"]["name"], "tone.mp3");
        assert_eq!(status["source"]["sample_rate"], 44_100);
        assert_eq!(status["source"]["channels"], 2);
        assert!((status["source"]["duration_seconds"].as_f64().unwrap() - 1.0).abs() < 1e-3);
        assert!(status["source"]["peak"].as_f64().unwrap() > 0.3);

        // Local conversion MP3 -> WAV.
        let (wav, wav_meta) = service.export_wav(AudioExportFormat::I16, 44_100, 2).unwrap();
        assert_eq!(&wav[..4], b"RIFF");
        assert_eq!(wav_meta["container"], "wav");
        assert!(wav_meta["filename"].as_str().unwrap().ends_with("-i16.wav"));
        let decoded_wav = read_wav_with_options(
            &wav[..],
            WavReadOptions::with_max_data_bytes(MAX_AUDIO_SOURCE_BYTES as u64),
        )
        .unwrap();
        assert_eq!(decoded_wav.sample_rate(), 44_100);
        assert_eq!(decoded_wav.channels(), 2);
        assert_eq!(decoded_wav.frames(), 44_100);

        // Local conversion MP3 -> FLAC (16 and 24 bit), verified by decoding back.
        for bits in [16u8, 24u8] {
            let (flac, meta) = service.export_flac(bits, 48_000, 2).unwrap();
            assert_eq!(&flac[..4], b"fLaC");
            assert_eq!(meta["container"], "flac");
            assert_eq!(meta["bits"], bits);
            assert_eq!(meta["rate"], 48_000);
            assert_eq!(meta["channels"], 2);
            let name = meta["filename"].as_str().unwrap();
            assert!(name.ends_with(&format!("-flac{bits}.flac")), "{name}");
            let decoded = decode_flac_with_options(
                &flac,
                FlacDecodeOptions {
                    verify_md5: true,
                    max_decoded_samples: MAX_DECODED_SAMPLES,
                },
            )
            .unwrap();
            assert_eq!(decoded.audio.sample_rate(), 48_000);
            assert_eq!(decoded.audio.channels(), 2);
            assert!((decoded.audio.duration_seconds() - 1.0).abs() < 0.01);
            assert!(decoded.audio.peak() > 0.3);
        }
        // Selected dispatch: container + bits mapping.
        let (flac8, meta8) = service
            .export_selected(AudioExportContainer::Flac, AudioExportFormat::U8, Some(8), 44_100, 1)
            .unwrap();
        assert_eq!(&flac8[..4], b"fLaC");
        assert_eq!(meta8["bits"], 8);
        assert_eq!(meta8["channels"], 1);
        let (wav_sel, meta_sel) = service
            .export_selected(AudioExportContainer::Wav, AudioExportFormat::I16, None, 48_000, 2)
            .unwrap();
        assert_eq!(&wav_sel[..4], b"RIFF");
        assert_eq!(meta_sel["container"], "wav");
        assert!(service.export_flac(12, 48_000, 2).is_err());
        assert!(service.export_flac(16, 22_050, 2).is_err());

        // The loaded source (and its lazy state) survives conversion.
        let after = service.status_json();
        assert_eq!(after["source"]["kind"], "mp3");
        assert_eq!(after["lazy"], true);

        // A corrupt MP3 must not destroy the already loaded source.
        assert!(service.load("bad.mp3", b"ID3\x03\x00\x00\x00\x00\x00\x00").is_err());
        assert_eq!(service.status_json()["source"]["name"], "tone.mp3");
    }

    #[test]
    fn electronika_session_prepares_plays_and_exports_offline() {
        let mut service = AudioService::new();
        assert_eq!(service.electronika_status_json()["prepared"], false);
        assert!(service.play_electronika_event("start").is_err());
        let descriptor = json!({
            "id": "avtoslalom",
            "title": "Автослалом",
            "tag": "ИМ-23 · 1985",
            "tick_ms": 50,
            "controls": ["left", "right"],
            "sounds": ["start", "pass", "crash", "over"]
        });
        let status = service.prepare_electronika(&descriptor).unwrap();
        assert_eq!(status["prepared"], true);
        assert_eq!(status["lazy"], true, "prepare must stay lazy (no WASAPI open)");
        assert_eq!(status["plan"]["schema"], "dsm.electronika.audio.v1");
        assert_eq!(status["plan"]["theme"]["kind"], "song");
        assert_eq!(status["plan"]["theme"]["id"], "song-racer");
        assert!(status["plan"]["instruments"].as_array().unwrap().len() >= 8);
        assert!(status["plan"]["score"]["tracks"].as_array().unwrap().len() >= 8);
        assert_eq!(status["plan"]["effects"].as_array().unwrap().len(), 4);
        assert_eq!(status["plan"]["effects"][0]["name"], "start");

        // Unknown cue is rejected; the session survives.
        assert!(service.play_electronika_event("nope").is_err());
        assert_eq!(service.electronika_status_json()["prepared"], true);

        // Offline export to WAV and FLAC works without an audio device.
        let (wav, wav_meta) = service
            .export_electronika(AudioExportContainer::Wav, 16)
            .unwrap();
        assert_eq!(&wav[..4], b"RIFF");
        assert_eq!(wav_meta["container"], "wav");
        assert!(wav_meta["filename"].as_str().unwrap().ends_with("-preview.wav"));
        assert!(wav_meta["duration_seconds"].as_f64().unwrap() > 1.0);
        let (flac, flac_meta) = service
            .export_electronika(AudioExportContainer::Flac, 16)
            .unwrap();
        assert_eq!(&flac[..4], b"fLaC");
        assert_eq!(flac_meta["bits"], 16);
        assert!(flac_meta["filename"].as_str().unwrap().ends_with("-preview-flac16.flac"));
        let decoded = decode_flac_with_options(
            &flac,
            FlacDecodeOptions {
                verify_md5: true,
                max_decoded_samples: MAX_DECODED_SAMPLES,
            },
        )
        .unwrap();
        assert_eq!(decoded.audio.sample_rate(), 48_000);
        assert_eq!(decoded.audio.channels(), 2);
        assert!((decoded.audio.duration_seconds() - wav_meta["duration_seconds"].as_f64().unwrap()).abs() < 0.5);
        assert!(service.export_electronika(AudioExportContainer::Flac, 12).is_err());

        // Invalid descriptor does not destroy the prepared session.
        assert!(service.prepare_electronika(&json!({"id": "BAD", "title": "x"})).is_err());
        assert_eq!(service.electronika_status_json()["prepared"], true);
        // Volume is validated and stored even without an open player.
        service.set_electronika_volume(0.05).unwrap();
        let vol = service.electronika_status_json()["playback"]["volume"]
            .as_f64()
            .unwrap();
        assert!((vol - 0.05).abs() < 1e-5, "volume {vol}");
        assert!(service.set_electronika_volume(f32::NAN).is_err());
        assert!(service.set_electronika_volume(2.5).is_err());
        // stop() releases the game player but keeps the prepared package.
        service.stop_electronika();
        let after = service.electronika_status_json();
        assert_eq!(after["prepared"], true);
        assert_eq!(after["playback"]["state"], "idle");
        // The main Audio-screen source remains untouched by game audio.
        assert_eq!(service.status_json()["loaded"], false);
    }

    #[test]
    fn electronika_live_mixer_handles_batch_rate_limit_pause_and_music_gain() {
        let mut service = AudioService::new();
        let descriptor = json!({
            "id": "avtoslalom",
            "title": "Автослалом",
            "tag": "ИМ-23 · 1985",
            "tick_ms": 50,
            "controls": ["left", "right"],
            "sounds": ["start", "pass", "crash", "over"]
        });
        let prepared = service.prepare_electronika(&descriptor).unwrap();
        assert_eq!(prepared["plan"]["theme"]["id"], "song-racer");
        assert_eq!(prepared["plan"]["theme"]["kind"], "song");
        assert_eq!(prepared["plan"]["theme"]["continuous"], true);
        assert_eq!(prepared["plan"]["events"]["max_per_second"], 128);
        assert_eq!(prepared["plan"]["music"]["continuous"], true);
        assert_eq!(prepared["live"], Value::Null);
        assert_eq!(prepared["lazy"], true);
        service.set_electronika_volume(0.05).unwrap();
        service.set_electronika_music_gain(0.4).unwrap();
        let gain = service.electronika_status_json()["music_gain"]
            .as_f64()
            .unwrap();
        assert!((gain - 0.4).abs() < 1e-5, "music gain {gain}");
        assert!(service.set_electronika_music_gain(1.5).is_err());
        assert!(service.set_electronika_music_gain(f32::NAN).is_err());

        // A burst of 128 events is accepted in one batch.
        let burst = vec!["start".to_string(); 128];
        match service.play_electronika_events(&burst) {
            Ok(status) => {
                assert_eq!(status["last_batch"]["accepted"], 128);
                assert_eq!(status["last_batch"]["rate_limited"], 0);
                assert_eq!(status["last_batch"]["queue_full"], 0);
                assert!(status["live"]["accepted_events"].as_u64().unwrap() >= 128);
                assert_eq!(status["live"]["max_events_per_second"], 128);
                assert_eq!(status["live"]["loop_seconds"].as_f64().unwrap() > 7.0, true);
                assert_eq!(status["playback"]["state"], "playing");
                // The 129th event inside the same second is rate-limited.
                let extra = service
                    .play_electronika_event("pass")
                    .expect("live player stays available");
                assert_eq!(extra["last_outcome"], "rate_limited");
                assert!(extra["live"]["rate_limited_events"].as_u64().unwrap() >= 1);
                // Pause freezes the live state; resume restores playing.
                let paused = service.pause_electronika().unwrap();
                assert_eq!(paused["playback"]["state"], "paused");
                let resumed = service.resume_electronika().unwrap();
                assert_eq!(resumed["playback"]["state"], "playing");
                // Batch validation: unknown cue and oversized batch are rejected.
                assert!(service
                    .play_electronika_events(&["nope".to_string()])
                    .is_err());
                let too_many = vec!["pass".to_string(); MAX_ELECTRONIKA_EVENT_BATCH + 1];
                assert!(service.play_electronika_events(&too_many).is_err());
            }
            Err(error) => {
                // Device-less VM: the live stream fails cleanly with WASAPI and
                // the session stays prepared/lazy.
                assert!(error.contains("WASAPI"), "unexpected error: {error}");
                let status = service.electronika_status_json();
                assert_eq!(status["prepared"], true);
            }
        }
        // One-shot preview/theme still works offline after a live attempt.
        service.stop_electronika();
        let after = service.electronika_status_json();
        assert_eq!(after["prepared"], true);
        assert_eq!(after["playback"]["state"], "idle");
        assert_eq!(after["live"], Value::Null);
        assert_eq!(service.status_json()["loaded"], false);
    }

    #[test]
    fn volume_and_transport_errors_are_explicit() {
        let mut service = AudioService::new();
        service.set_volume(1.25).unwrap();
        assert_eq!(service.status_json()["playback"]["volume"], 1.25);
        assert!(service.set_volume(f32::NAN).is_err());
        assert!(service.set_volume(2.1).is_err());
        assert!(service.pause().is_err());
        assert!(service.resume().is_err());
        assert!(service.seek(1.0).is_err());
        service.stop();
        assert_eq!(service.status_json()["playback"]["volume"], 1.25);
    }

    #[test]
    fn ambient_and_waiting_generative_roundtrip() {
        let mut service = AudioService::new();
        assert_eq!(service.ambient_status_json()["prepared"], false);
        assert_eq!(service.waiting_status_json()["prepared"], false);
        assert!(service.export_ambient_bed(AudioExportContainer::Wav, AudioExportFormat::I16, None).is_err());
        assert!(service.export_waiting_bed(AudioExportContainer::Wav, AudioExportFormat::I16, None).is_err());
        assert!(service.render_ambient_bed(None, Some("nope"), None, None, None, None, None).is_err());

        let amb = service.render_ambient_bed(Some(42), Some("lydian"), Some(8.0), Some(0.45), Some(0.4), Some(0.5), Some(-20.0)).unwrap();
        assert_eq!(amb["schema"], "dsm.audio.ambient.v1");
        assert_eq!(amb["mode"], "lydian");
        assert_eq!(amb["frames"], 8 * 48_000);
        assert!(amb["events"].as_u64().unwrap() >= 1);
        assert_eq!(amb["layers"], 5);
        assert!(amb["true_peak_4x"].as_f64().unwrap() <= 0.96);
        assert!(amb["audio"]["peak"].as_f64().unwrap() <= 0.950001);
        assert!((amb["integrated_lufs"].as_f64().unwrap() - (-20.0)).abs() < 3.0);
        assert_eq!(service.ambient_status_json()["prepared"], true);
        let (wav, meta) = service.export_ambient_bed(AudioExportContainer::Wav, AudioExportFormat::I16, None).unwrap();
        assert_eq!(&wav[0..4], b"RIFF");
        assert_eq!(meta["filename"], "ambient-spatial.wav");
        let (flac, fmeta) = service.export_ambient_bed(AudioExportContainer::Flac, AudioExportFormat::I16, Some(16)).unwrap();
        assert_eq!(&flac[0..4], b"fLaC");
        assert_eq!(fmeta["filename"], "ambient-spatial.flac");

        // Waiting finite (8 s) and open-ended (30 s) plans.
        let wait = service.render_waiting_bed(Some(7), Some(6.0), false, Some(30.0), Some(0.35), Some(-21.0)).unwrap();
        assert_eq!(wait["schema"], "dsm.audio.waiting.v1");
        assert_eq!(wait["loopable"], false);
        assert_eq!(wait["frames"], 6 * 48_000);
        assert_eq!(wait["phase_count"], 2);
        let phases = wait["phases"].as_array().unwrap();
        assert_eq!(phases.len(), 2);
        assert!(phases[1]["entropy"].as_f64().unwrap() <= phases[0]["entropy"].as_f64().unwrap());
        assert!(wait["bpm"].as_f64().unwrap() >= 60.0 && wait["bpm"].as_f64().unwrap() <= 72.0);
        assert!(wait["true_peak_4x"].as_f64().unwrap() <= 0.96);
        assert!(wait["audio"]["peak"].as_f64().unwrap() <= 0.950001);
        let (wwav, wmeta) = service.export_waiting_bed(AudioExportContainer::Wav, AudioExportFormat::I16, None).unwrap();
        assert_eq!(&wwav[0..4], b"RIFF");
        assert_eq!(wmeta["filename"], "waiting.wav");

        let open = service.render_waiting_bed(Some(8), None, true, Some(30.0), Some(0.3), None).unwrap();
        assert_eq!(open["loopable"], true);
        assert_eq!(open["phase_count"], 4);
        assert_eq!(open["frames"], 30 * 48_000);
        let open_phases = open["phases"].as_array().unwrap();
        assert_eq!(open_phases.len(), 4);
        for w in open_phases.windows(2) {
            assert!(w[1]["entropy"].as_f64().unwrap() <= w[0]["entropy"].as_f64().unwrap() + 1e-6);
        }
        assert_eq!(service.waiting_status_json()["prepared"], true);
        // Invalid expected wait > max_seconds fails without losing the previous session.
        assert!(service.render_waiting_bed(None, Some(60.0), false, Some(30.0), None, None).is_err());
        assert_eq!(service.waiting_status_json()["report"]["loopable"], true);
    }

    #[test]
    fn studio_fx_master_render_and_export_roundtrip() {
        let mut service = AudioService::new();
        assert_eq!(service.studio_status_json()["prepared"], false);
        assert!(service.export_studio_loop(AudioExportContainer::Wav, AudioExportFormat::I16, None).is_err());
        assert!(service.render_studio_song("nope", None, None).is_err());

        let report = service.render_studio_song("racer", Some(7), Some(4)).unwrap();
        assert_eq!(report["schema"], "dsm.audio.studio.v1");
        assert_eq!(report["style"], "racer");
        assert_eq!(report["bars"], 4);
        assert_eq!(report["fx_preset"], "racer-studio");
        assert!(report["loop_frames"].as_u64().unwrap() > 10000);
        assert!(report["fx_tail_frames"].as_u64().unwrap() > 0);
        assert_eq!(report["fx"]["reverb"]["enabled"], true);
        assert_eq!(report["fx"]["delay"]["enabled"], true);
        assert_eq!(report["master"]["target_lufs"], -14.0);
        let pre_lufs = report["master"]["pre"]["integrated_lufs"].as_f64().unwrap();
        let post_lufs = report["master"]["post"]["integrated_lufs"].as_f64().unwrap();
        assert!((post_lufs - (-14.0)).abs() < 3.0, "post LUFS {post_lufs}");
        assert!(pre_lufs.is_finite());
        assert!(report["master"]["drive_gain"].as_f64().unwrap() > 0.0);
        assert!(report["master"]["post"]["true_peak_4x"].as_f64().unwrap() <= 0.96);
        assert!(report["master"]["post"]["sample_peak"].as_f64().unwrap() <= 0.950001);
        assert!(report["audio"]["peak"].as_f64().unwrap() <= 0.950001);
        assert_eq!(report["audio"]["rate"], 48000);

        let status = service.studio_status_json();
        assert_eq!(status["prepared"], true);
        assert_eq!(status["report"]["style"], "racer");
        let (wav, meta) = service.export_studio_loop(AudioExportContainer::Wav, AudioExportFormat::I16, None).unwrap();
        assert_eq!(&wav[0..4], b"RIFF");
        assert_eq!(meta["filename"], "studio-racer.wav");
        assert_eq!(meta["frames"].as_u64().unwrap(), report["loop_frames"].as_u64().unwrap());
        let (flac, fmeta) = service.export_studio_loop(AudioExportContainer::Flac, AudioExportFormat::I16, Some(16)).unwrap();
        assert_eq!(&flac[0..4], b"fLaC");
        assert_eq!(fmeta["filename"], "studio-racer.flac");

        // Another style preset and invalid style keeping the previous session.
        let ocean = service.render_studio_song("ocean", Some(9), Some(4)).unwrap();
        assert_eq!(ocean["style"], "ocean");
        assert_eq!(ocean["fx_preset"], "ocean-studio");
        assert_eq!(ocean["master"]["target_lufs"], -17.0);
        assert!(service.render_studio_song("bad", None, None).is_err());
        assert_eq!(service.studio_status_json()["report"]["style"], "ocean");
        assert!(service.studio_status_json()["last_error"].as_str().unwrap().contains("Неизвестный стиль"));
    }

    #[test]
    fn tempo_reader_analyze_prepare_export_roundtrip() {
        // Synthetic 6 s click track at 128.4 BPM, encoded as a real WAV upload.
        let sr = 48_000u32;
        let frames = sr as usize * 6;
        let bpm = 128.4_f32;
        let period = 60.0 / bpm;
        let mut samples = vec![0.0_f32; frames * 2];
        let mut t = 0.0_f32;
        while t < 6.0 {
            let start = (t * sr as f32) as usize;
            for i in 0..(sr as f32 * 0.03) as usize {
                if start + i >= frames { break; }
                let x = i as f32 / sr as f32;
                let v = (2.0 * std::f32::consts::PI * 135.0 * x).sin() * (-x * 100.0).exp() * 0.7;
                samples[(start + i) * 2] += v;
                samples[(start + i) * 2 + 1] += v;
            }
            t += period;
        }
        let buf = AudioBuffer::stereo(sr, samples).unwrap();
        let wav = encode_wav(&buf, SampleFormat::I16, WavWriteOptions::default()).unwrap();

        let mut service = AudioService::new();
        // No source yet -> explicit errors, status stays off.
        assert!(service.analyze_loaded_tempo().is_err());
        let st = service.music_status_json();
        assert_eq!(st["mode"], "off");
        assert!(st["last_error"].as_str().unwrap().contains("не загружено"));
        assert!(service.prepare_music_layer(None, None, None, None).is_err());

        service.load("click.wav", &wav).unwrap();
        assert_eq!(service.music_status_json()["mode"], "off");
        service.analyze_loaded_tempo().unwrap();
        let st = service.music_status_json();
        assert_eq!(st["mode"], "tempo_analyzed");
        assert_eq!(st["layer"], Value::Null);
        let got_bpm = st["reading"]["bpm"].as_f64().unwrap();
        assert!((got_bpm - bpm as f64).abs() < 0.6, "bpm={got_bpm}");
        assert_eq!(st["reading"]["lock"], "locked");
        assert!(st["reading"]["key"]["tonic"].as_u64().is_some());
        assert!(st["card"]["bpm"].as_u64().is_some());

        service.prepare_music_layer(None, Some(7), None, Some(16)).unwrap();
        let st = service.music_status_json();
        assert_eq!(st["mode"], "tempo_lock");
        assert_eq!(st["layer"]["beats"], 16);
        assert_eq!(st["layer"]["beats_per_bar"], 4);
        assert_eq!(st["layer"]["seed"], 7);
        let loop_frames = st["layer"]["loop_frames"].as_u64().unwrap();
        let grid_bpm = st["layer"]["grid"]["tempo_bpm"].as_f64().unwrap();
        let fps = sr as f64 / grid_bpm * 60.0;
        assert!((loop_frames as f64 - (16.0 * fps).round()).abs() <= 2.0, "loop_frames={loop_frames} bpm={grid_bpm}");
        assert!((grid_bpm - got_bpm).abs() < 1e-3, "grid must use the exact reading bpm");
        assert_eq!(st["layer"]["layers"].as_array().unwrap().len(), 4);
        assert!(st["layer"]["notes"].as_u64().unwrap() > 20);
        assert!(st["layer"]["audio"]["peak"].as_f64().unwrap() <= 1.001);
        assert!(st["layer"]["audio"]["rms"].as_f64().unwrap() > 0.005);

        // Custom style/layers and deterministic re-prepare.
        service
            .prepare_music_layer(Some("ocean"), Some(11), Some(&["all".to_string()]), Some(16))
            .unwrap();
        let st2 = service.music_status_json();
        assert_eq!(st2["layer"]["style"], "ocean");
        assert_eq!(st2["layer"]["layers"].as_array().unwrap().len(), 6);
        let loop2 = st2["layer"]["loop_frames"].as_u64().unwrap() as usize;
        assert!(service.prepare_music_layer(Some("nope"), None, None, None).is_err());
        assert!(service
            .prepare_music_layer(None, None, Some(&["bogus".to_string()]), None)
            .is_err());
        // The invalid prepare attempts keep the previous valid layer.
        assert_eq!(service.music_status_json()["layer"]["style"], "ocean");

        // WAV + FLAC export.
        let (wav_out, meta) = service
            .export_music_loop(AudioExportContainer::Wav, AudioExportFormat::I16, None)
            .unwrap();
        assert_eq!(&wav_out[0..4], b"RIFF");
        assert_eq!(meta["container"], "wav");
        assert_eq!(meta["loop_frames"].as_u64().unwrap() as usize, loop2);
        assert!(meta["filename"].as_str().unwrap().ends_with(".wav"));
        let (flac_out, fmeta) = service
            .export_music_loop(AudioExportContainer::Flac, AudioExportFormat::I16, Some(16))
            .unwrap();
        assert_eq!(&flac_out[0..4], b"fLaC");
        assert_eq!(fmeta["container"], "flac");
        assert!(fmeta["filename"].as_str().unwrap().ends_with(".flac"));
        assert!(service
            .export_music_loop(AudioExportContainer::Flac, AudioExportFormat::I16, Some(12))
            .is_err());

        // Loading a new source resets the Tempo Reader/layer state.
        service.load("second.wav", &wav).unwrap();
        let st3 = service.music_status_json();
        assert_eq!(st3["mode"], "off");
        assert_eq!(st3["reading"], Value::Null);
        assert_eq!(st3["layer"], Value::Null);
        assert!(service.export_music_loop(AudioExportContainer::Wav, AudioExportFormat::I16, None).is_err());
    }

    #[test]
    fn surround_51_render_export_downmix_and_guards_roundtrip() {
        let mut service = AudioService::new();
        let initial = service.surround_status_json();
        assert_eq!(initial["prepared"], false);
        assert_eq!(initial["playback"]["output_channels"], 6);
        assert_eq!(initial["playback"]["state"], "idle");
        assert!(service.export_surround_51(None).is_err());
        assert!(service.export_surround_downmix(AudioExportContainer::Wav, AudioExportFormat::I16, None).is_err());
        assert!(service.surround_play_51().is_err());
        assert!(service.surround_pause_51().is_err());

        // Ambient 8 s ? 5.1 with bass management.
        let rep = service.render_surround_51(SurroundRenderOptions {
            source: "ambient".into(),
            mode: Some("lydian".into()),
            duration_seconds: Some(8.0),
            seed: Some(42),
            bass_management: true,
            ..SurroundRenderOptions::default()
        }).unwrap();
        assert_eq!(rep["schema"], "dsm.audio.surround.v1");
        assert_eq!(rep["source"], "ambient");
        assert_eq!(rep["mode"], "lydian");
        assert_eq!(rep["channels"], 6);
        assert_eq!(rep["layout"], "FL,FR,FC,LFE,BL,BR");
        assert_eq!(rep["channel_mask"], 63);
        assert_eq!(rep["valid"], true);
        assert_eq!(rep["frames"], 8 * 48_000);
        assert_eq!(rep["bass_management"]["enabled"], true);
        assert_eq!(rep["bass_management"]["route"], "fronts");
        let metrics = &rep["metrics"];
        assert!(metrics["sample_peak"].as_f64().unwrap() <= 0.9501);
        assert!(metrics["true_peak_4x"].as_f64().unwrap() <= 0.9501);
        assert!(metrics["lfe_hf_ratio_db"].as_f64().unwrap() <= -20.0);
        assert_eq!(metrics["channel_peaks"].as_array().unwrap().len(), 6);
        assert!(metrics["integrated_lufs"].as_f64().is_some());
        assert!(rep["downmix"]["peak"].as_f64().unwrap() <= 0.9501);
        assert!(rep["downmix"]["true_peak_4x"].as_f64().unwrap() <= 0.9501);
        assert!(rep["render_ms"].as_u64().is_some());

        let st = service.surround_status_json();
        assert_eq!(st["prepared"], true);
        assert_eq!(st["report"]["source"], "ambient");
        assert_eq!(st["downmix"]["channels"], 2);
        assert_eq!(st["last_error"], Value::Null);

        // 5.1 WAV F32 and I24 exports (WAVE_FORMAT_EXTENSIBLE, mask 0x3F).
        let (f32_wav, f32_meta) = service.export_surround_51(None).unwrap();
        assert_eq!(&f32_wav[0..4], b"RIFF");
        assert_eq!(&f32_wav[8..12], b"WAVE");
        assert_eq!(u16::from_le_bytes([f32_wav[20], f32_wav[21]]), 0xFFFE);
        assert_eq!(u16::from_le_bytes([f32_wav[22], f32_wav[23]]), 6);
        assert_eq!(u32::from_le_bytes([f32_wav[40], f32_wav[41], f32_wav[42], f32_wav[43]]), 0x3F);
        assert_eq!(f32_wav.len(), 80 + 8 * 48_000 * 6 * 4);
        assert_eq!(f32_meta["filename"], "surround-5.1-f32.wav");
        assert_eq!(f32_meta["container"], "wav51");
        assert_eq!(f32_meta["channels"], 6);
        let (i24_wav, i24_meta) = service.export_surround_51(Some("i24")).unwrap();
        assert_eq!(u16::from_le_bytes([i24_wav[34], i24_wav[35]]), 24);
        assert_eq!(i24_wav.len(), 80 + 8 * 48_000 * 6 * 3);
        assert_eq!(i24_meta["filename"], "surround-5.1-i24.wav");
        assert!(service.export_surround_51(Some("bogus")).is_err());

        // Stereo compatibility downmix exports.
        let (dm_wav, dm_meta) = service.export_surround_downmix(AudioExportContainer::Wav, AudioExportFormat::I16, None).unwrap();
        assert_eq!(&dm_wav[0..4], b"RIFF");
        assert_eq!(u16::from_le_bytes([dm_wav[22], dm_wav[23]]), 2);
        assert_eq!(dm_meta["filename"], "surround-downmix.wav");
        let (dm_flac, dm_fmeta) = service.export_surround_downmix(AudioExportContainer::Flac, AudioExportFormat::I16, Some(16)).unwrap();
        assert_eq!(&dm_flac[0..4], b"fLaC");
        assert_eq!(dm_fmeta["filename"], "surround-downmix.flac");

        // Invalid requests keep the previous session intact.
        assert!(service.render_surround_51(SurroundRenderOptions { source: "bogus".into(), ..SurroundRenderOptions::default() }).is_err());
        assert!(service.render_surround_51(SurroundRenderOptions { source: "ambient".into(), mode: Some("nope".into()), ..SurroundRenderOptions::default() }).is_err());
        assert!(service.render_surround_51(SurroundRenderOptions { source: "ambient".into(), centre_gain_db: Some(50.0), ..SurroundRenderOptions::default() }).is_err());
        let kept = service.surround_status_json();
        assert_eq!(kept["prepared"], true);
        assert_eq!(kept["report"]["source"], "ambient");
        assert!(kept["last_error"].as_str().unwrap().contains("Upmix"));

        // Waiting 6 s finite.
        let wait = service.render_surround_51(SurroundRenderOptions {
            source: "waiting".into(),
            duration_seconds: Some(6.0),
            seed: Some(7),
            urgency: Some(0.35),
            ..SurroundRenderOptions::default()
        }).unwrap();
        assert_eq!(wait["source"], "waiting");
        assert_eq!(wait["frames"], 6 * 48_000);
        assert!(wait["metrics"]["true_peak_4x"].as_f64().unwrap() <= 0.9501);
        assert!(wait["metrics"]["lfe_hf_ratio_db"].as_f64().unwrap() <= -20.0);

        // Loaded stereo WAV ? 5.1 (1 s, resampled if needed).
        let frames = 48_000usize;
        let mut pcm = Vec::with_capacity(frames * 2);
        for i in 0..frames {
            let t = i as f32 / 48_000.0;
            let s = 0.3 * (2.0 * std::f32::consts::PI * 220.0 * t).sin();
            pcm.push(s);
            pcm.push(s);
        }
        let wav = encode_wav(&AudioBuffer::stereo(48_000, pcm).unwrap(), SampleFormat::I16, WavWriteOptions::with_dither(Dither::None)).unwrap();
        service.load("tone.wav", &wav).unwrap();
        let loaded = service.render_surround_51(SurroundRenderOptions {
            source: "loaded".into(),
            ..SurroundRenderOptions::default()
        }).unwrap();
        assert_eq!(loaded["source"], "loaded");
        assert_eq!(loaded["frames"], 48_000);
        assert_eq!(loaded["metrics"]["true_peak_4x"].as_f64().unwrap() <= 0.9501, true);

        // Playback stop is always safe; no device is opened by stop.
        let stopped = service.surround_stop_51();
        assert_eq!(stopped["state"], "idle");
        assert_eq!(stopped["output_channels"], 6);
        assert!(service.surround_pause_51().is_err());
    }

    #[test]
    fn music_director_adaptive_sync_transition_roundtrip() {
        let mut service = AudioService::new();
        let st = service.music_status_json();
        assert_eq!(st["director"]["schema"], "dsm.audio.music_director.v1");
        assert_eq!(st["director"]["current"], "silence");
        assert_eq!(st["director"]["resolved"], "silence");
        assert_eq!(st["director"]["auto_transitions"], true);
        assert_eq!(st["sync"]["lock"], "follow");
        assert_eq!(st["sync"]["auto_transitions"], true);
        assert_eq!(st["playback"]["state"], "idle");
        assert_eq!(st["playback"]["active"], false);
        assert_eq!(st["adaptive"], Value::Null);
        assert_eq!(st["transition"], Value::Null);
        assert_eq!(st["sources"]["layer"], false);
        assert_eq!(st["sources"]["adaptive"], false);
        assert_eq!(st["sources"]["external"], false);
        assert!(service.music_pause().is_err());
        assert!(service.music_resume().is_err());
        assert!(service.music_play(Some("layer"), None, None, None).is_err());
        assert!(service.music_play(Some("external"), None, None, None).is_err());
        assert!(service.music_play(Some("bogus"), None, None, None).is_err());

        // AdaptiveScore without a loaded track: neutral 120 BPM, C major, 16 beats.
        let st = service
            .prepare_music_adaptive(Some("racer"), Some(5), Some("game"))
            .unwrap();
        let ad = &st["adaptive"];
        assert_eq!(ad["schema"], "dsm.audio.adaptive_score.v1");
        assert_eq!(ad["style"], "racer");
        assert_eq!(ad["state"], "game");
        assert_eq!(ad["tempo_bpm"], 120.0);
        assert_eq!(ad["beats"], 16);
        assert_eq!(ad["layers"], json!(["base", "percussion", "lead"]));
        assert_eq!(ad["mask"], 1 | 2 | 4);
        assert_eq!(ad["masks"]["menu"], 1);
        assert_eq!(ad["masks"]["idle"], 1 | 8);
        assert_eq!(ad["masks"]["loading"], 1 | 2);
        assert_eq!(ad["masks"]["notification"], 15);
        let game_rms = ad["audio"]["rms"].as_f64().unwrap();
        assert!(game_rms > 0.005, "game rms {game_rms}");
        assert!(ad["audio"]["peak"].as_f64().unwrap() <= 0.9501);
        assert!(ad["audio"]["true_peak"].as_f64().unwrap() <= 0.9501);
        assert!(ad["loop_frames"].as_u64().unwrap() > 48_000);
        assert!(ad["render_ms"].as_u64().is_some());
        assert_eq!(st["sources"]["adaptive"], true);

        // Switching state changes the active layer mix.
        let menu = service.set_music_adaptive_state("menu").unwrap();
        assert_eq!(menu["adaptive"]["state"], "menu");
        assert_eq!(menu["adaptive"]["mask"], 1);
        assert_eq!(menu["adaptive"]["layers"], json!(["base"]));
        let menu_rms = menu["adaptive"]["audio"]["rms"].as_f64().unwrap();
        assert!(menu_rms > 0.001 && menu_rms < game_rms, "menu {menu_rms} vs game {game_rms}");
        assert!(service.set_music_adaptive_state("bogus").is_err());
        assert!(service.set_music_adaptive_state("idle").is_ok());
        let after = service.music_status_json();
        assert_eq!(after["adaptive"]["state"], "idle");
        assert_eq!(after["adaptive"]["mask"], 1 | 8);

        // Beat-synced transition stem (neutral score).
        let tr = service
            .music_transition(Some("riser"), Some(2), Some("bar"), Some("lead"), Some(0.5))
            .unwrap();
        let t = &tr["transition"];
        assert_eq!(t["schema"], "dsm.music.transition.v1");
        assert_eq!(t["kind"], "riser");
        assert_eq!(t["beats"], 2);
        assert_eq!(t["quantize"], "bar");
        assert_eq!(t["target"], "lead");
        assert_eq!(t["scheduled_beats"], 0.0);
        assert_eq!(t["tempo_bpm"], 120.0);
        let expected = (2.0_f64 * 60.0 / 120.0 * 48_000.0).round() as u64;
        assert_eq!(t["stem_frames"], expected);
        assert!(t["stem_peak"].as_f64().unwrap() <= 0.9501);
        assert!(t["stem_true_peak"].as_f64().unwrap() <= 0.9501);
        assert!(t["stem_rms"].as_f64().unwrap() > 0.001);
        assert!(t["stem_lufs"].as_f64().is_some());
        assert!(service.music_transition(Some("bogus"), None, None, None, None).is_err());
        assert!(service.music_transition(None, Some(0), None, None, None).is_err());
        assert!(service.music_transition(None, Some(4), Some("bogus"), None, None).is_err());
        assert_eq!(service.music_status_json()["transition"]["kind"], "riser");

        // Real 128.4 BPM click track: Follow + octave change retunes the layer.
        let sr = 48_000u32;
        let frames = sr as usize * 6;
        let bpm = 128.4_f32;
        let period = 60.0 / bpm;
        let mut samples = vec![0.0_f32; frames * 2];
        let mut time = 0.0_f32;
        while time < 6.0 {
            let start = (time * sr as f32) as usize;
            for i in 0..(sr as f32 * 0.03) as usize {
                if start + i >= frames { break; }
                let x = i as f32 / sr as f32;
                let v = (2.0 * std::f32::consts::PI * 135.0 * x).sin() * (-x * 100.0).exp() * 0.7;
                samples[(start + i) * 2] += v;
                samples[(start + i) * 2 + 1] += v;
            }
            time += period;
        }
        let buf = AudioBuffer::stereo(sr, samples).unwrap();
        let wav = encode_wav(&buf, SampleFormat::I16, WavWriteOptions::default()).unwrap();
        service.load("click.wav", &wav).unwrap();
        service.analyze_loaded_tempo().unwrap();
        let st = service.music_status_json();
        let got_bpm = st["reading"]["bpm"].as_f64().unwrap();
        assert!((got_bpm - bpm as f64).abs() < 0.6, "bpm={got_bpm}");
        assert_eq!(st["sources"]["external"], true);
        service.prepare_music_layer(None, Some(7), None, Some(16)).unwrap();
        let st2 = service.music_status_json();
        let loop_before = st2["layer"]["loop_frames"].as_u64().unwrap();
        let grid_before = st2["layer"]["grid"]["tempo_bpm"].as_f64().unwrap();
        assert!((grid_before - got_bpm).abs() < 1e-3);
        assert_eq!(st2["sync"]["last_retuned"], false);

        // Adaptive prepared from the reading picks up the detected tempo/key.
        let ad2 = service.prepare_music_adaptive(None, Some(9), Some("game")).unwrap();
        let ad_bpm = ad2["adaptive"]["tempo_bpm"].as_f64().unwrap();
        assert!((ad_bpm - got_bpm).abs() < 0.6, "adaptive bpm {ad_bpm} vs {got_bpm}");
        assert!(ad2["adaptive"]["layer_rms"]["base"].as_f64().unwrap() > 0.001);

        // Sync validation errors leave the layer intact.
        assert!(service.music_sync(Some("bogus"), None, None, None, None, None, None, None).is_err());
        assert!(service.music_sync(None, Some("bogus"), None, None, None, None, None, None).is_err());
        assert!(service.music_sync(None, None, None, None, Some(50.0), None, None, None).is_err());
        assert!(service.music_sync(None, None, None, None, None, Some(5), None, None).is_err());
        assert_eq!(service.music_status_json()["layer"]["grid"]["tempo_bpm"].as_f64().unwrap(), grid_before);

        // Follow + half octave: tempo halves and the layer is re-rendered.
        let retuned = service
            .music_sync(Some("follow"), Some("half"), None, Some("bar"), None, None, Some(false), None)
            .unwrap();
        assert_eq!(retuned["sync"]["octave"], "half");
        assert_eq!(retuned["sync"]["auto_transitions"], false);
        assert_eq!(retuned["director"]["auto_transitions"], false);
        assert_eq!(retuned["sync"]["last_retuned"], true);
        assert!(retuned["sync"]["last_retune_reason"].as_str().unwrap().contains("BPM"));
        let grid_after = retuned["layer"]["grid"]["tempo_bpm"].as_f64().unwrap();
        assert!((grid_after * 2.0 - grid_before).abs() < 0.02, "grid {grid_after} vs {grid_before}");
        assert_eq!(retuned["layer"]["sync"]["octave"], "half");
        let loop_after = retuned["layer"]["loop_frames"].as_u64().unwrap();
        assert!(loop_after > loop_before + 100_000, "loop {loop_after} vs {loop_before}");

        // Follow with same octave and default error threshold does not retune.
        let stable = service
            .music_sync(Some("follow"), Some("half"), None, None, None, None, Some(true), None)
            .unwrap();
        assert_eq!(stable["sync"]["last_retuned"], false);
        assert_eq!(stable["sync"]["auto_transitions"], true);
        // Back to auto octave retunes again (tempo doubles).
        let again = service
            .music_sync(Some("follow"), Some("auto"), None, None, None, None, None, None)
            .unwrap();
        assert_eq!(again["sync"]["last_retuned"], true);
        let grid_auto = again["layer"]["grid"]["tempo_bpm"].as_f64().unwrap();
        assert!((grid_auto - grid_before).abs() < 0.02, "grid auto {grid_auto} vs {grid_before}");
        // No-lock keeps the current grid even when octave changes.
        let nolock = service
            .music_sync(Some("no-lock"), Some("double"), None, None, None, None, None, None)
            .unwrap();
        assert_eq!(nolock["sync"]["lock"], "no-lock");
        assert_eq!(nolock["sync"]["last_retuned"], false);
        assert!((nolock["layer"]["grid"]["tempo_bpm"].as_f64().unwrap() - grid_auto).abs() < 1e-6);

        // Transition against the analysed reading uses the layer tempo.
        let tr2 = service
            .music_transition(Some("fill"), Some(4), Some("bar"), None, None)
            .unwrap();
        let t2 = &tr2["transition"];
        assert_eq!(t2["kind"], "fill");
        let exp2 = (4.0_f64 * 60.0 / grid_auto * 48_000.0).round() as u64;
        assert_eq!(t2["stem_frames"], exp2);
        assert!(t2["stem_true_peak"].as_f64().unwrap() <= 0.9501);
        // Loading a new source resets the adaptive/transition sessions.
        service.load("click2.wav", &wav).unwrap();
        let st3 = service.music_status_json();
        assert_eq!(st3["mode"], "off");
        assert_eq!(st3["adaptive"], Value::Null);
        assert_eq!(st3["transition"], Value::Null);
        assert_eq!(st3["sources"]["external"], true);
    }
}
