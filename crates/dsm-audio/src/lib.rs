//! # dsm-audio — Just4Sense / Open Audio Engine (v0.2.0-alpha.11)
//!
//! Original Rust implementation of the audio engine:
//! PCM sample conversion for 8/16/32-bit formats, WAV reading/writing,
//! offline band-limited resampling, multi-track `f32` mixing, a look-ahead
//! peak/true-peak limiter, Standard MIDI File parsing/writing, an offline
//! 24-voice MIDI renderer with 64 factory timbres, a generated 18-pad drum kit,
//! per-voice resonant filters, linear/exponential envelopes, vibrato LFO,
//! controller curves, RPN articulation, a stereo reverb send/return and
//! velocity/key-layered mono sample instruments, (on Windows) real-time WASAPI
//! playback with a lock-free transport and output declick, objective quality
//! measurements, an original «Электроника» beeper mode (R2), a separate
//! "SPU-inspired" synth mode (original PS1-style ADPCM block codec, 24-voice
//! step engine, 512 KiB ADPCM budget, 13 named instruments, ADSR/pan and
//! optional simple reverb), and a separate **clean-room PS1 SPU emulator**
//! ([`ps1_spu`], R1): register-level SPU with 512 KiB sound RAM, 24 ADPCM
//! voices, Gaussian interpolation, PMON, hardware ADSR/sweeps, noise LFSR,
//! capture buffers, FIFO/DMA helpers, IRQ9 and the stereo reverb.
//!
//! [`spu`] ("SPU-inspired") is **not** a PS1 SPU emulator; [`ps1_spu`] is the
//! emulator, implemented from public documentation and not hardware-validated.
//!
//! v0.2.0-alpha.4 added the **playback lab** (`audio_lab` binary: a minimal
//! localhost web UI in the system browser with a file picker, playlist,
//! play/pause/stop/seek/volume and on-the-fly 8/16/32-bit and MIDI-synth
//! modes), the [`recode`] decode → process → encode pipeline, and
//! [`ps1_boot`], an original synthesized PS1-boot-style reference track for
//! internal A/B tuning (code-generated, not a Sony recording).  v0.2.0-alpha.5
//! turned the lab modes into clearly distinct sound characters; v0.2.0-alpha.6
//! deepens them after an audio-mastering roundtable: **8-bit** stays a
//! Dendy/NES-style 2A03-like APU chiptune ([`nes_apu`]; WAV uses a mono
//! 11.025 kHz sample-hold 8-bit DAC, U8 without dither) with a 15 s PS1-boot
//! arrangement, **16-bit** is a vintage 32 kHz-class sample-hold retro PCM
//! converter tier (HPF 95 Hz, LP 15 kHz, ZOH 32 000 Hz, LP 15.5 kHz,
//! I16 + TPDF; upper notes preserved; not Sega FM), and **32-bit** /
//! **MIDI-synth** stay transparent 48 kHz float.  The [`ps1_boot`] reference is
//! now 15 s with a centered sub/low foundation, lusher hall/echo and an
//! afterglow coda of post-effects.  v0.2.0-alpha.7 added [`voice`], an
//! original pure-Rust voice front-end (16 kHz mono voice band, adaptive STFT
//! noise suppression, SNR-based VAD, speech segments and voice-only gating) for
//! later speech-command/ASR integration.  v0.2.0-alpha.8 adds [`command`], a
//! deterministic voice-command router that turns a recognized utterance
//! (RU/EN) into a machine-readable [`CommandPlan`] (`DSM-CMD v1` + JSON):
//! sites, web/PC/hybrid search, volume/mute, and incognito + DuckDuckGo
//! routing for sensitive or explicitly private requests.  v0.2.0-alpha.9 adds
//! [`flac`], an original pure-Rust native FLAC decoder and encoder (STREAMINFO,
//! VORBIS_COMMENT, constant/verbatim/fixed/LPC subframes, Rice and escaped
//! residuals, stereo decorrelation, wasted bits, CRC-8/CRC-16 and MD5 audio
//! checksum, 4–32-bit decode and 8/16/24-bit encode), wired into the lab's
//! `.flac` uploads and WAV/FLAC export.  v0.2.0-alpha.10 is the QA round for
//! that codec: frame-header blocking strategy (fixed-block streams with wide
//! STREAMINFO bounds), exact integer PCM encoding ([`flac::encode_flac_pcm`]) so
//! lab FLAC exports match WAV integer samples, wasted-bit stripping in the
//! encoder, hardened file reads and new libFLAC fixtures/tests (24-bit
//! mid-side, 32-bit, wasted bits, variable blocks, extra metadata).
//! v0.2.0-alpha.11 adds [`asr`]: a pure hybrid CPU/Vulkan GPU recognition
//! scheduler (`route_request` → `dsm.asr.v1` routes), an `AsrEngine` trait the
//! host implements over its external tinyasr (CPU, GPL process) and
//! whisper.cpp (Vulkan, MIT) workers, and the deterministic
//! `voice → route → transcript → DSM-CMD` pipeline (`run_pipeline`), with
//! ASR-robust command routing (stems such as «прибавив звук», «звук потише»).
//! A local web UI avoids embedded browsers/Node; the core stays
//! dependency-free, and `audio_lab` uses only `std` plus the existing WASAPI
//! `Player`.
//!
//! The DSP/MIDI/file core is dependency-free; only the Windows output module
//! uses `windows-sys` for COM/WASAPI FFI and is the only place where unsafe
//! code is allowed (crate lint: `deny(unsafe_code)` + local `allow`).
//!
//! ## What is here
//!
//! - [`SampleFormat`] (`U8`, `I16`, `I32`, `F32`) with [`Encoder`] /
//!   [`decode_samples`] and optional deterministic TPDF [`Dither`];
//! - [`AudioBuffer`]: interleaved mono/stereo `f32` buffer;
//! - [`wav`]: safe WAV reader and streaming WAV writer;
//! - [`flac`]: original pure-Rust native FLAC codec — [`decode_flac`] /
//!   [`encode_flac`] (fixture-verified against libFLAC streams, lossless
//!   round-trips, MD5 verification, bounded memory); see `docs/FLAC-CODEC.md`;
//! - [`resample`]: offline windowed-sinc sample-rate conversion;
//! - [`mixer`]: multi-track mixing with resampling, gain and pan/balance;
//! - [`Limiter`]: stereo-linked look-ahead limiter with a smooth attack ramp
//!   and 4x true-peak detection/protection (default on, can be disabled);
//!   [`Limiter::safe_master`] is the recommended export master chain;
//! - [`midi`]: SMF format 0/1 reader/writer, tempo map (ticks → seconds/frames);
//! - [`synth`]: 64 unique factory timbres in 128 slots (16 families × 4
//!   variants, two programs per variant) with metadata ([`PresetInfo`]),
//!   [`DrumKit`]/[`DrumPad`] (18 original GM-style pads), [`FilterSettings`]
//!   resonant LP/HP, [`LfoSettings`] vibrato, [`ReverbOptions`], [`DynamicCurve`],
//!   [`EnvelopeCurve`], [`VelocityCurve`], [`InstrumentBank`], [`SampleBank`]
//!   with key/velocity layers and loop crossfade, and the text-manifest loader;
//!   saw/square/triangle use mipmapped band-limited wavetables;
//! - [`render`]: offline SMF → stereo `f32` / WAV renderer with a 24-voice
//!   limit, 3 ms steal/end fades, sustain/CC1/CC7/CC10/CC11/CC64/CC121/CC123,
//!   RPN 0/1/2 (bend range, fine/coarse tuning), pitch bend, reverb, peak and
//!   BS.1770-style loudness statistics, and safe-master export helpers;
//! - `playback` (Windows): [`Player`], [`PlaybackStatus`], [`PlaybackState`] —
//!   live playback of buffers, WAV files and rendered MIDI via WASAPI shared
//!   mode (48 kHz stereo engine format, Windows `AUTOCONVERTPCM`), with
//!   pause/resume/seek/stop/volume, 5 ms declick fades on start/pause/seek/
//!   stop/end and lazy device open/close;
//! - [`quality`]: true-peak, BS.1770-style integrated loudness, click/step
//!   detection, spectral THD/aliasing metrics, SNR and a summary probe;
//! - [`electronika`] (R2): original «Электроника» beeper generator — piezo
//!   handheld (32 768 Hz, 1-bit) and TV-console dynamic speaker (~2 MHz),
//!   clean band-limited or raw edges, original patterns + text pattern parser;
//! - [`spu`]: "SPU-inspired" retro mode — PS1-style ADPCM codec,
//!   [`SpuBank`]/[`SpuSample`], 13 named generated instruments, optional simple
//!   reverb, stats and WAV export. Not a PS1 SPU emulator.
//! - [`ps1_spu`] (R1): clean-room register-level PS1 SPU emulation from public
//!   documentation — [`Ps1Spu`], 512 KiB sound RAM, 24 voices, SPU-ADPCM,
//!   Gaussian interpolation, pitch counter + PMON, hardware ADSR and volume
//!   sweeps, noise LFSR, capture buffers, FIFO/DMA helpers, IRQ9, stereo
//!   reverb with [`ReverbPreset`] presets, WAV-ready render helpers and
//!   [`Ps1SpuStats`]. Not hardware-validated; see `docs/PS1-SPU.md`.
//! - [`recode`]: decode → 48 kHz stereo → process → encode pipeline for the
//!   lab — [`LabMode`] (`Bits8` = Dendy/NES APU or 8-bit DAC, U8 without
//!   dither; `Bits16` = vintage 32 kHz-class sample-hold retro PCM converter
//!   with upper notes preserved, I16 + TPDF; `Bits32` = transparent F32;
//!   `MidiSynth` = 64-timbre synth, transparent F32), [`prepare_wav`], [`prepare_midi`],
//!   [`prepare_builtin_ps1_boot`], fast polyphase windowed-sinc resampling,
//!   WAV export and [`PreparedAudio`] metrics;
//! - [`nes_apu`]: original 2A03-like 8-bit console APU renderer — two pulse
//!   channels, 32-step triangle, 15-bit LFSR noise, MIDI chiptune arrangement
//!   ([`render_smf_chip`]) and a hand-written 15 s PS1-boot chiptune with an
//!   afterglow coda ([`render_ps1_boot_chip`]); an homage in character, not a
//!   cycle-exact emulator and not built from emulator/ROM code or samples;
//! - [`ps1_boot`]: original synthesized PS1-boot-style reference track
//!   ([`render_ps1_boot_reference`], 15.0 s, 48 kHz stereo) built from
//!   scratch from public descriptions and macro parameters of a reference —
//!   dark opening sweep lead on G→C, continuous-phase C1/C2/G1/F1 sub
//!   foundation, low-string pad body, twinkling inharmonic bells, reversed-
//!   glass swoosh, low bells, a pure/quartal finale, lush ping-pong echo and
//!   hall network, and a 9.4–14.8 s coda of micro-swooshes, noise washes,
//!   echo bells, sub swells and air breaths. A laboratory A/B reference only;
//!   a 2026-12-28 pass adds a gentle presence shelf after owner feedback; not a
//!   Sony recording and not for distribution as the Sony startup sound.
//! - [`sound_pack`]: bounded data-only user cue packs (`soundpack.txt` plus
//!   relative WAV/FLAC files), explicit event-ID lookup, user-declared
//!   provenance/license fields, gain and peak-safe buffer preparation. No
//!   executable plugins, path escape, game detection, automatic extraction or
//!   Just4Sense event integration; see `docs/SOUND-PACKS.md`.
//! - [`cue`]: offline batch renderer for scheduled `SoundPack` cues — explicit
//!   event timeline, de-click, gain, resampling, polyphony/timeline/memory
//!   limits and optional safe mastering. No device I/O or real-time callback.
//! - [`pattern`]: deterministic seeded mini-game motif composer — builds
//!   original monophonic `electronika::BeeperPattern` values from tempo, bars,
//!   root, scale and repeat parameters; no external melodies or ML model.
//! - [`audio_features`]: bounded offline FFT features from provided PCM —
//!   RMS/dBFS, four relative bands, spectral centroid/flatness, dominant-bin
//!   confidence and spectral-flux onset. Features only: no game-state
//!   classifier, capture, device or controller I/O.
//! - [`context`]: host-supplied environment observations for native Just4Sense,
//!   foreground external programs/games and explicit user selection; normalized
//!   executable names, priority resolution and `dsm.env.v1` JSON. Core does not
//!   enumerate OS processes.
//! - [`composer`]: validated `dsm.composer.v1` symbolic multi-track note plans
//!   with strict JSON/LLM-text parsing, bounded fallback from `PatternRequest`
//!   and deterministic rendering through the existing synth. External LLM
//!   adapters live in the host, never in this zero-dependency core.
//! - [`voice`]: original voice extraction front-end — 16 kHz mono conversion,
//!   80 Hz–7.6 kHz voice band, adaptive STFT noise suppression (minimum-
//!   statistics noise PSD, decision-directed Wiener gains, spectral floor),
//!   SNR/hysteresis VAD with hangover and pre/post-roll, speech segments,
//!   gated `voice_only` output and an objective [`VoiceReport`].  Pure Rust,
//!   no model files; ASR stays in the separate STT extension.
//!   See `docs/VOICE-PIPELINE.md`.
//! - [`command`]: deterministic voice-command router turning a recognized
//!   utterance into a machine-readable [`CommandPlan`] ([`CommandAction`] list
//!   + textual `DSM-CMD v1` code + JSON): sites («включи ютуб» → default
//!   browser), web search, local Windows Search for apps, hybrid PC+web
//!   search («Найди Rhapsody — A Musical Adventure»), volume/mute commands,
//!   and privacy routing (sensitive wording or explicit «инкогнито» forces
//!   incognito + DuckDuckGo, no history).  ASR-tolerant stems («прибавив
//!   звук», «звук потише», «наиди …») are recognised as well.  Pure planning,
//!   no OS calls; see `docs/COMMAND-ROUTER.md`.
//! - [`asr`]: pure hybrid recognition orchestration — [`BackendStatus`] for
//!   external tinyasr (CPU, GPL process) / whisper.cpp CPU / whisper.cpp
//!   Vulkan (MIT) / Vosk workers, [`route_request`] producing a deterministic
//!   `dsm.asr.v1` [`RoutePlan`] (CPU for short commands, Vulkan for long/busy
//!   CPU cases, hybrid time-split for very long audio, fallback list), the
//!   host-implemented [`AsrEngine`] trait and [`run_pipeline`] connecting
//!   [`VoiceResult`] segments to [`CommandPlan`] codes.  No model files, no
//!   process spawning, no `unsafe`; see `docs/ASR-PIPELINE.md`.
//! - `audio_lab` binary (`src/bin/audio_lab.rs`, UI in `src/lab_ui.rs`): local
//!   loopback HTTP server + browser page (file picker, playlist, 8/16/32/MIDI
//!   modes, pause/stop/seek/volume, WAV export). See `docs/AUDIO-LAB.md`.
//!
//! Not included yet: Just4Sense UI/API integration (stage 4, requires touching
//! the Just4Sense repository and therefore separate approval); hardware
//! capture validation and legal review for R1 [`ps1_spu`] (cycle-exact timing
//! and the 39-tap reverb FIR are documented simplifications); streaming/bounded-
//! memory rendering with the ≤32 MiB RAM budget for shared WAV wrappers/Player,
//! WASAPI fallback/hot-swap, real-time low-latency cue scheduling/install UI and
//! the final API facade (alpha.4 remainder);
//! other compressed codecs (MP3/OGG/Opus; native FLAC is supported since
//! alpha.9), 24-bit PCM WAV, SoundFont2, FLAC encoding above 24 bits or
//! multichannel FLAC.
//!
//! Crate version is exposed as [`ENGINE_VERSION`].
//!
//! ## Provenance
//!
//! This crate is written from scratch for Just4Sense. No source code, tables
//! or other copyrightable material from GPL/CC emulators or other third-party
//! projects is copied into it; conceptual inspiration from well-known audio
//! engine designs is documented in the project README and roundtable.

#![deny(unsafe_code)]

/// Engine crate version (`Cargo.toml` package version).
pub const ENGINE_VERSION: &str = env!("CARGO_PKG_VERSION");

pub mod buffer;
pub mod asr;
pub mod audio_features;
pub mod command;
pub mod composer;
pub mod conductor;
pub mod context;
pub mod cue;
pub mod electronika;
pub mod error;
pub(crate) mod fft;
pub mod flac;
pub(crate) mod interpolate;
pub mod learn;
pub mod limiter;
pub mod midi;
pub mod mixer;
pub mod nes_apu;
pub mod orchestra;
pub mod pattern;
pub mod ps1_boot;
pub mod ps1_spu;
pub mod quality;
pub mod recode;
pub mod render;
pub mod resample;
pub mod sample;
pub mod song;
pub mod tempo;
pub mod music;
pub mod fx;
pub mod mastering;
pub mod ambient;
pub mod waiting;
pub mod surround;
pub mod director;
pub mod sound_pack;
pub mod spu;
pub mod synth;
pub mod voice;
pub mod wav;

#[cfg(windows)]
pub mod live;
#[cfg(windows)]
pub mod playback;
#[cfg(windows)]
pub(crate) mod wasapi;

#[cfg(windows)]
pub use live::{
    LiveEventOutcome, LivePlayer, LiveStatus, DEFAULT_MUSIC_GAIN, LIVE_DUCK_GAIN,
    LIVE_MAX_EVENTS_PER_SECOND, LIVE_MAX_VOICES, LIVE_QUEUE_CAPACITY,
};
#[cfg(windows)]
pub use playback::{
    PlaybackState, PlaybackStatus, Player, SurroundPlayer, MAX_VOLUME, OUTPUT_CHANNELS,
    OUTPUT_SAMPLE_RATE,
};

pub use buffer::AudioBuffer;
pub use asr::{
    route_request, recognize_samples, run_pipeline, segment_durations, AsrBackendKind,
    AsrChunkRequest, AsrConfig, AsrEngine, AsrLanguages, AsrRequest, AsrStats, BackendStatus,
    ChunkPlan, ChunkTranscript, ComputeDevice, PipelineConfig, PipelineReport, RouteChoice,
    RoutePlan, SegmentOutcome, Transcript, ASR_SCHEMA, ASR_UNKNOWN_SPEED,
};
pub use audio_features::{
    extract_audio_features, AudioFeatureConfig, AudioFeatureFrame, AudioFeatures,
    DEFAULT_FEATURE_FRAME_SIZE, DEFAULT_FEATURE_HOP_SIZE, DEFAULT_FEATURE_MAX_FRAMES,
    FEATURE_BAND_EDGES_HZ, MAX_FEATURE_FRAME_SIZE, MAX_FEATURE_FRAMES_LIMIT,
    MAX_FEATURE_SAMPLE_RATE, MIN_FEATURE_FRAME_SIZE, MIN_FEATURE_SAMPLE_RATE,
};
pub use composer::{
    render_composer_plan, ComposerNote, ComposerPlan, ComposerTrack, COMPOSER_BEATS_PER_BAR,
    COMPOSER_PLAN_SCHEMA, COMPOSER_PPQN, COMPOSER_STEPS_PER_BAR, COMPOSER_STEPS_PER_BEAT,
    MAX_COMPOSER_BARS, MAX_COMPOSER_BPM, MAX_COMPOSER_JSON_BYTES,
    MAX_COMPOSER_LLM_TEXT_BYTES, MAX_COMPOSER_NOTES, MAX_COMPOSER_NOTES_PER_TRACK,
    MAX_COMPOSER_TRACKS, MIN_COMPOSER_BPM,
};
pub use context::{
    resolve_environment, ActiveApplication, EnvironmentContext, EnvironmentObservation,
    ExternalApplication, HostApplication, HostApplicationRole, SelectionOrigin,
    MAX_EXECUTABLE_NAME_BYTES, MAX_PROFILE_ID_BYTES,
};
pub use command::{
    plan_command, plan_command_with, BrowserMode, CommandAction, CommandConfig, CommandIntent,
    CommandPlan, PcSearchScope, PrivacyMode, SearchEngine, COMMAND_SCHEMA,
};
pub use cue::{
    render_cue_sequence, CueMixConfig, ScheduledCue, MAX_CUE_DECLICK_MS, MAX_CUE_EVENT_GAIN,
    MAX_CUE_SEQUENCE_EVENTS, MAX_CUE_SEQUENCE_SAMPLES, MAX_CUE_SEQUENCE_SECONDS,
    MAX_CUE_SEQUENCE_VOICES,
};
pub use electronika::{
    builtin_pattern, quantized_frequency_hz, render_beeps, render_builtin, BeeperPattern,
    BeeperSpeaker, BeeperStep, EdgeMode, ElectronikaOptions, BUILTIN_PATTERN_NAMES,
    MAX_PATTERN_REPEAT, MAX_PATTERN_STEPS, MAX_PATTERN_TEXT_BYTES, MAX_RENDER_MS, PIEZO_CLOCK_HZ,
    TV_CLOCK_HZ,
};
pub use error::{AudioError, Result};
pub use flac::{
    decode_flac, decode_flac_file, decode_flac_file_with_options, decode_flac_with_options,
    encode_flac, encode_flac_pcm, encode_flac_with_options, is_flac, read_flac_info,
    write_flac_file,
    FlacDecodeOptions, FlacDecoded, FlacEncodeOptions, FlacInfo, DEFAULT_FLAC_BITS_PER_SAMPLE,
    DEFAULT_FLAC_BLOCK_SIZE, DEFAULT_MAX_FLAC_DECODED_SAMPLES, DEFAULT_MAX_FLAC_FILE_BYTES,
    ENCODE_FLAC_BIT_DEPTHS, FLAC_MAGIC, MAX_FLAC_BITS_PER_SAMPLE, MAX_FLAC_SAMPLE_RATE,
    MIN_FLAC_BITS_PER_SAMPLE,
};
pub use learn::{
    analyze_style, compose_from_style_card, encode_bit_wav, learned_bpm, learned_loop_frames,
    render_bit_score, BitCharacter, BitRenderInfo, StyleCard, StyleMode, LEARNED_CHIP_SAMPLE_RATE,
    MAX_ANALYSIS_SAMPLE_RATE, MAX_ANALYSIS_SECONDS, MAX_LEARNED_BPM, MIN_ANALYSIS_SAMPLE_RATE,
    MIN_LEARNED_BPM, PITCH_CLASS_NAMES, STYLE_CARD_SCHEMA,
};
pub use limiter::Limiter;
pub use midi::{
    parse_smf, parse_smf_with_limits, read_smf_file, write_smf, write_smf_file, ChannelMessage,
    Smf, SmfEvent, SmfLimits, SmfTrack, TempoMap, TimedChannelEvent, TrackEvent,
};
pub use mixer::{mix_tracks, MixTrack};
pub use conductor::{
    ConductorPlan, ConductorPreset, TempoCurve, TempoMove, TempoMoveKind, CONDUCTOR_BEATS_PER_BAR,
    CONDUCTOR_SCHEMA, CONDUCTOR_TEMPO_GRID_PER_BEAT, MAX_CONDUCTOR_BEATS, MAX_CONDUCTOR_BPM,
    MAX_CONDUCTOR_MOVES, MAX_MOVE_BEATS, MIN_CONDUCTOR_BPM,
};
pub use orchestra::{
    compose_orchestra, compose_orchestra_conducted, default_conductor_preset, is_section_id,
    orchestra_duration_seconds, orchestra_intensity_at, orchestra_plan_frames, orchestra_to_smf,
    render_orchestra, section_spec, OrchestraFamily, OrchestraNote, OrchestraPart, OrchestraScore,
    OrchestraSectionSpec, OrchestraStats, OrchestraStyle, MAX_ORCHESTRA_BARS, MAX_ORCHESTRA_BPM,
    MAX_ORCHESTRA_NOTES, MAX_ORCHESTRA_NOTES_PER_PART, MAX_ORCHESTRA_PARTS, MIN_ORCHESTRA_BPM,
    ORCHESTRA_PPQN, ORCHESTRA_SCHEMA, ORCHESTRA_SECTIONS, ORCHESTRA_STEPS_PER_BAR,
    ORCHESTRA_STEPS_PER_BEAT, ORCHESTRA_TAIL_SECONDS,
};
pub use pattern::{
    compose_pattern, PatternRequest, PatternScale, MAX_PATTERN_BARS, MAX_PATTERN_BPM,
    MAX_PATTERN_REPEATS, MAX_PATTERN_ROOT_MIDI, MIN_PATTERN_BARS, MIN_PATTERN_BPM,
    MIN_PATTERN_ROOT_MIDI, PATTERN_STEPS_PER_BAR,
};
pub use ps1_boot::{
    render_ps1_boot_reference, PS1_BOOT_REFERENCE_DURATION_SECONDS,
    PS1_BOOT_REFERENCE_SAMPLE_RATE,
};
pub use ps1_spu::{
    Ps1Spu, Ps1SpuStats, ReverbPreset, SAMPLE_RATE as PS1_SPU_SAMPLE_RATE,
};
pub use recode::{
    builtin_ps1_boot_reference, detect_kind, inspect_midi, inspect_wav, prepare_builtin_ps1_boot,
    prepare_midi, prepare_wav, LabMode, LabSourceKind, PreparedAudio, LAB_DITHER_SEED,
    LAB_SAMPLE_RATE,
};
pub use quality::{
    detect_clicks, integrated_lufs, measure, snr_db, spectral_metrics, true_peak_4x, ClickReport,
    QualityMetrics, SpectralMetrics, TRUE_PEAK_OVERSAMPLE,
};
pub use render::{
    render_smf, render_smf_to_wav, render_smf_to_wav_mastered, render_smf_with_stats,
    RenderOptions, RenderStats, DEFAULT_MAX_VOICES, HARD_MAX_VOICES, MOD_WHEEL_VIBRATO_SEMITONES,
    VOICE_STEAL_FADE_SECONDS,
};
pub use resample::resample;
pub use sample::{decode_into, decode_samples, encode_samples, Dither, Encoder, SampleFormat};
pub use song::{
    compose_song, compose_song_conditioned, render_song_loop, song_note_name, style_form,
    suggest_style_for_card, SectionRole, SectionTpl, Song, SongBrief, SongInfo, SongMode,
    SongMotifInfo, SongSectionInfo, SongStyleId, StyleModel, SONG_MAX_BARS, SONG_SCHEMA,
};
pub use sound_pack::{
    SoundCue, SoundPack, SoundPackInfo, MAX_SOUND_CUE_DURATION_SECONDS,
    MAX_SOUND_CUE_SAMPLE_RATE, MAX_SOUND_PACK_CUE_FILE_BYTES, MAX_SOUND_PACK_CUES,
    MAX_SOUND_PACK_DECODED_BYTES, MAX_SOUND_PACK_MANIFEST_BYTES,
};
pub use spu::{
    render_spu_notes, render_spu_notes_to_wav, render_spu_notes_to_wav_mastered,
    render_spu_notes_with_stats, SpuBank, SpuInstrument, SpuNote, SpuRenderOptions, SpuRenderStats,
    SpuReverbOptions, SpuSample, SPU_BASE_RATE, SPU_MAX_VOICES, SPU_RAM_BYTES,
};
pub use synth::{
    factory_preset_info, Adsr, DrumKit, DrumPad, DynamicCurve, EnvelopeCurve, FilterMode,
    FilterSettings, InstrumentBank, LfoSettings, LfoWaveform, PresetInfo, ReverbOptions, SampleBank,
    SampleInstrument, SynthPreset, VelocityCurve, Waveform, DRUM_SAMPLE_RATE,
    PRESET_FAMILY_COUNT, PRESET_VARIANTS_PER_FAMILY, UNIQUE_PRESET_COUNT,
};
pub use voice::{
    enhance_voice, SpeechSegment, VoiceConfig, VoiceReport, VoiceResult, VOICE_BINS,
    VOICE_FRAME_SIZE, VOICE_HIGH_PASS_HZ, VOICE_HOP_SIZE, VOICE_LOW_PASS_HZ,
    VOICE_NOISE_HISTORY_FRAMES, VOICE_SAMPLE_RATE,
};
pub use wav::{
    encode_wav, read_wav, read_wav_file, read_wav_with_options, write_wav_file, WavReadOptions,
    WavSpec, WavWriteOptions, WavWriter, DEFAULT_MAX_WAV_DATA_BYTES,
};
