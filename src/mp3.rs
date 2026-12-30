//! Offline MP3 (MPEG-1/2/2.5 Layer III) decoding for the Audio Engine host.
//!
//! The zero-dependency `dsm-audio` core does not link an MP3 codec; the host
//! app uses the pure-Rust `sori-mp3-dec` crate (MIT/Apache-2.0, `#![forbid(unsafe_code)]`,
//! no dependencies besides `sori-mp3-core`). Decoded PCM enters the same
//! [`AudioBuffer`] path as WAV/FLAC, so playback, seek, WAV/FLAC export and the
//! UI transport work unchanged. Everything is local: no network, no external
//! tools, no temporary files.

use dsm_audio::AudioBuffer;
use sori_mp3_dec::{Decoder, DecoderOptions, Event};

/// Lowest accepted MP3 sample rate (MPEG-2.5 Layer III starts at 8 kHz).
pub const MIN_MP3_SAMPLE_RATE: u32 = 8_000;
/// Highest accepted MP3 sample rate (MPEG-1 Layer III ends at 48 kHz; keep a
/// conservative bound for future streams).
pub const MAX_MP3_SAMPLE_RATE: u32 = 192_000;

/// Decoded MP3 stream with metadata for diagnostics/UI.
#[derive(Debug)]
#[allow(dead_code)] // diagnostics (frame/junk counters) are inspected by tests
pub struct Mp3Decoded {
    /// Decoded PCM in the engine `f32` bus (interleaved mono/stereo).
    pub audio: AudioBuffer,
    /// Number of MPEG Layer III audio frames decoded (tag frames excluded).
    pub audio_frames: u64,
    /// Non-frame bytes skipped by the decoder (ID3 tags/junk).
    pub junk_bytes: u64,
}

/// Cheap magic check: ID3v2 tag or an MPEG audio frame sync (`0xFFE`..).
/// The decoder itself scans for the first real Layer III frame, so ID3v2
/// tags, APE tags and leading junk are handled.
pub fn looks_like_mp3(bytes: &[u8]) -> bool {
    if bytes.len() < 2 {
        return false;
    }
    if bytes.starts_with(b"ID3") {
        return true;
    }
    bytes[0] == 0xFF && (bytes[1] & 0xE0) == 0xE0
}

/// Decodes an in-memory MP3 stream with a hard cap on decoded interleaved
/// samples (`max_decoded_samples`, e.g. 30 MiB of `f32`). Never panics on
/// malformed input: undecodable frames are concealed/skipped by the decoder,
/// and streams without any audio frame return a descriptive error.
pub fn decode_mp3_with_limit(
    bytes: &[u8],
    max_decoded_samples: usize,
    max_duration_seconds: f64,
) -> Result<Mp3Decoded, String> {
    if bytes.is_empty() {
        return Err("Пустой MP3-файл".into());
    }
    if max_decoded_samples == 0 {
        return Err("Нулевой лимит декодирования MP3".into());
    }
    let mut decoder = Decoder::new(DecoderOptions::default());
    decoder
        .push(bytes)
        .map_err(|error| format!("MP3 не прочитан: {error}"))?;
    decoder.finish();

    let mut sample_rate = 0u32;
    let mut channels = 0u8;
    let mut pcm: Vec<f32> = Vec::new();
    let mut audio_frames = 0u64;
    let mut junk_bytes = 0u64;
    let mut seen_format = false;

    while let Some(event) = decoder.next_event() {
        match event {
            Event::Format(format) => {
                if !seen_format {
                    sample_rate = format.sample_rate;
                    channels = format.channels;
                    seen_format = true;
                } else if format.sample_rate != sample_rate || format.channels != channels {
                    return Err("MP3 со сменой формата посреди файла не поддерживается".into());
                }
            }
            Event::Tag(_) => {}
            Event::Pcm(frame) => {
                if !seen_format {
                    sample_rate = 0;
                    channels = frame.channels;
                }
                let channels_now = frame.channels;
                if channels_now != 1 && channels_now != 2 {
                    return Err(format!(
                        "MP3: неподдерживаемое число каналов {channels_now} (нужно 1 или 2)"
                    ));
                }
                if !pcm.is_empty() && channels_now != channels {
                    return Err("MP3 со сменой числа каналов не поддерживается".into());
                }
                channels = channels_now;
                let next_len = pcm.len().saturating_add(frame.pcm.len());
                if next_len > max_decoded_samples {
                    return Err(format!(
                        "MP3 превышает лимит декодирования ({max_decoded_samples} сэмплов)"
                    ));
                }
                pcm.extend_from_slice(frame.pcm);
            }
            Event::End {
                audio_frames: frames,
                junk_bytes: junk,
            } => {
                audio_frames = frames;
                junk_bytes = junk;
            }
        }
    }

    if pcm.is_empty() || channels == 0 {
        return Err("MP3 не содержит аудиокадров".into());
    }
    // The event carrier gives the sample rate in `Event::Format`; if a stream
    // produced PCM before a format event (should not happen), reject cleanly.
    if sample_rate == 0 {
        return Err("MP3: не удалось определить частоту дискретизации".into());
    }
    if !(MIN_MP3_SAMPLE_RATE..=MAX_MP3_SAMPLE_RATE).contains(&sample_rate) {
        return Err(format!(
            "Частота MP3 {sample_rate} Гц вне допустимого диапазона {MIN_MP3_SAMPLE_RATE}..={MAX_MP3_SAMPLE_RATE}"
        ));
    }
    let frames = pcm.len() / channels as usize;
    let duration = frames as f64 / sample_rate as f64;
    if !duration.is_finite() || duration > max_duration_seconds {
        return Err(format!(
            "Длительность MP3 {duration:.2} с превышает лимит {max_duration_seconds:.0} с"
        ));
    }
    for sample in &mut pcm {
        if !sample.is_finite() {
            *sample = 0.0;
        } else {
            *sample = sample.clamp(-1.0, 1.0);
        }
    }
    let audio = AudioBuffer::new(sample_rate, channels as u16, pcm)
        .map_err(|error| format!("MP3 → PCM: {error}"))?;
    Ok(Mp3Decoded {
        audio,
        audio_frames,
        junk_bytes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    // Original generated test tones (created for this repository with a local
    // dev encoder from a synthesized sine WAV; no third-party recordings).
    const STEREO_1S: &[u8] = include_bytes!("../tests/fixtures/audio/tone-1s-stereo.mp3");
    const MONO_22K: &[u8] = include_bytes!("../tests/fixtures/audio/tone-600ms-mono22.mp3");
    const VBR_1S: &[u8] = include_bytes!("../tests/fixtures/audio/tone-1s-vbr.mp3");

    fn zero_crossing_hz(audio: &AudioBuffer) -> f32 {
        // Rough dominant-frequency check on the mono/left channel of a sine tone.
        let stride = audio.channels() as usize;
        let samples = audio.samples();
        let mut crossings = 0usize;
        let mut prev = 0f32;
        for i in (0..samples.len()).step_by(stride) {
            let s = samples[i];
            if (prev <= 0.0 && s > 0.0) || (prev >= 0.0 && s < 0.0) {
                crossings += 1;
            }
            prev = s;
        }
        crossings as f32 * audio.sample_rate() as f32 / (2.0 * audio.frames() as f32)
    }

    #[test]
    fn stereo_mp3_with_id3_decodes_exact_gapless_length() {
        assert!(looks_like_mp3(STEREO_1S));
        let decoded = decode_mp3_with_limit(STEREO_1S, 4_000_000, 300.0).unwrap();
        assert_eq!(decoded.audio.sample_rate(), 44_100);
        assert_eq!(decoded.audio.channels(), 2);
        assert_eq!(decoded.audio.frames(), 44_100, "LAME gapless trim keeps exactly 1.0 s");
        assert!(decoded.audio_frames >= 38);
        assert!(decoded.audio.peak() > 0.3 && decoded.audio.peak() < 0.6);
        let hz = zero_crossing_hz(&decoded.audio);
        // 440 Hz + 660 Hz mixture: zero crossings land in the audible musical range.
        assert!((250.0..900.0).contains(&hz), "unexpected dominant frequency {hz} Hz");
        for &sample in decoded.audio.samples() {
            assert!(sample.is_finite());
            assert!(sample.abs() <= 1.0);
        }
    }

    #[test]
    fn mono_mpeg2_and_vbr_streams_decode() {
        let mono = decode_mp3_with_limit(MONO_22K, 4_000_000, 300.0).unwrap();
        assert_eq!(mono.audio.sample_rate(), 22_050);
        assert_eq!(mono.audio.channels(), 1);
        assert!(mono.audio.frames() > 12_000 && mono.audio.frames() < 14_000);
        assert!(mono.audio.peak() > 0.3);

        let vbr = decode_mp3_with_limit(VBR_1S, 4_000_000, 300.0).unwrap();
        assert_eq!(vbr.audio.sample_rate(), 44_100);
        assert_eq!(vbr.audio.channels(), 2);
        assert!(vbr.audio.frames() >= 44_000 && vbr.audio.frames() <= 45_000);
        assert!(vbr.audio.peak() > 0.3);
    }

    #[test]
    fn corrupted_truncated_and_oversized_inputs_fail_safely() {
        assert!(!looks_like_mp3(b""));
        assert!(!looks_like_mp3(b"ID"));
        assert!(looks_like_mp3(b"ID3\x03\x00"));
        assert!(looks_like_mp3(&[0xFF, 0xFB]));

        // A tag without audio frames is rejected, not silent success.
        let tag_only = b"ID3\x03\x00\x00\x00\x00\x00\x00";
        assert!(decode_mp3_with_limit(tag_only, 1_000_000, 300.0).is_err());
        // Garbage that merely starts with a sync byte is rejected.
        assert!(decode_mp3_with_limit(&[0xFF, 0xFB, 0, 0, 0, 0], 1_000_000, 300.0).is_err());
        // Truncated stream: either decodes a shorter prefix or errors, never panics.
        let truncated = &STEREO_1S[..STEREO_1S.len() / 2];
        if let Ok(decoded) = decode_mp3_with_limit(truncated, 4_000_000, 300.0) {
            assert!(decoded.audio.frames() > 0);
            assert!(decoded.audio.frames() < 44_100);
        }
        // Sample cap and duration cap are enforced.
        assert!(decode_mp3_with_limit(STEREO_1S, 1000, 300.0).is_err());
        assert!(decode_mp3_with_limit(STEREO_1S, 4_000_000, 0.1).is_err());
    }
}
