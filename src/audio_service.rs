//! Lazy in-process Audio Engine service for the Just4Sense shell (0.2.11 stages 1–2).
//!
//! Loading and offline export never open the WASAPI device. `Player` is created
//! only on Play; Stop/drop closes the stream. The service owns the single
//! loaded source and exposes JSON snapshots + bounded WAV exports used by the
//! loopback `/api/audio/*` endpoints.

use dsm_audio::{
    decode_flac_with_options, encode_wav, integrated_lufs, parse_smf, read_wav_with_options,
    render_smf_with_stats, resample, true_peak_4x, AudioBuffer, Dither, FlacDecodeOptions,
    InstrumentBank, Limiter, PlaybackState, Player, RenderOptions, SampleFormat, Smf,
    WavReadOptions, WavWriteOptions,
};
use serde_json::{json, Value};

/// Largest uploaded WAV/FLAC/MIDI payload accepted by the HTTP layer (32 MiB).
pub const MAX_AUDIO_SOURCE_BYTES: usize = 32 * 1024 * 1024;
/// Largest source duration accepted for playback/export (5 min).
pub const MAX_AUDIO_DURATION_SECONDS: f64 = 300.0;
/// Decoded FLAC samples cap (interleaved): 30 Mi samples = 120 MiB as f32,
/// enough for 5 min of 48 kHz stereo audio inside the duration limit.
const MAX_FLAC_DECODED_SAMPLES: usize = 30 * 1024 * 1024;
const RENDER_RATE: u32 = 48_000;
const DITHER_SEED: u64 = 0x4453_4D41_5544_494F;
const MIN_SOURCE_RATE: u32 = 8_000;
const MAX_SOURCE_RATE: u32 = 192_000;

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

pub struct AudioService {
    player: Option<Player>,
    volume: f32,
    source: Option<LoadedSource>,
    last_error: Option<String>,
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
        }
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
                    max_decoded_samples: MAX_FLAC_DECODED_SAMPLES,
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
            return Err("Поддерживаются только WAV (RIFF/WAVE), FLAC (fLaC) и MIDI (MThd)".into());
        };

        // Replacing the source stops any previous playback (and releases WASAPI).
        self.stop();
        self.source = Some(source);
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
        if !matches!(rate, 44_100 | 48_000) {
            return Err("Частота экспорта должна быть 44100 или 48000 Гц".into());
        }
        if channels != 1 && channels != 2 {
            return Err("Каналы экспорта: 1 (mono) или 2 (stereo)".into());
        }
        let source = self.source.as_ref().ok_or_else(|| "Аудио не загружено".to_string())?;
        let name = source.name.clone();
        let buffer = self.playback_buffer()?;
        let buffer = if buffer.sample_rate() == rate {
            buffer
        } else {
            resample(&buffer, rate).map_err(|e| format!("resample: {e}"))?
        };
        let buffer = convert_channels(&buffer, channels)?;
        let buffer = Limiter::safe_master()
            .process(&buffer, 1.0)
            .map_err(|e| format!("safe master: {e}"))?;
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
            "format": format.id(),
            "rate": rate,
            "channels": channels,
            "frames": buffer.frames(),
            "duration_seconds": buffer.duration_seconds(),
            "bytes": bytes.len(),
            "peak": buffer.peak(),
            "true_peak": true_peak_4x(&buffer),
            "lufs": integrated_lufs(&buffer),
            "filename": export_filename(&name, format.id(), rate, channels),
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
                "formats": ["u8", "i16", "i32", "f32"],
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

fn export_filename(source_name: &str, format: &str, rate: u32, channels: u16) -> String {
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
    format!("{safe}-{rate}-{channels}ch-{format}.wav")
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
}
