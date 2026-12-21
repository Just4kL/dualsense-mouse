//! Hidden DOOM launch: 2.6-second intro. First an ORIGINAL
//! synthesized 32-bit-style boot chord (not a copy of any console BIOS sound),
//! then the 8-bit-style chiptune rendition of the Doom E1M1 "At Doom's Gate"
//! opening riff. Synthesized in memory as 16-bit PCM WAV and played through
//! winmm PlaySoundW. No external files, never panics if audio is unavailable.

use crate::log;
use windows_sys::Win32::Media::Audio::{PlaySoundW, SND_MEMORY, SND_NODEFAULT, SND_SYNC};

const SAMPLE_RATE: u32 = 22050;
/// Length of the original boot chord before the Doom theme starts.
const BOOT_MS: u32 = 600;
/// Total intro length (boot chord + Doom theme); launch happens at 2.7 s.
const DURATION_MS: u32 = 2600;

fn note_hz(semitones_from_a4: i32) -> f32 {
    440.0 * 2f32.powf(semitones_from_a4 as f32 / 12.0)
}

/// Original boot chord: a warm, slowly opening D-major stack (D2 A2 D3 F#3
/// A3 D4), synthesized from sine partials. It deliberately copies neither the
/// melody nor the timbre of any console startup sound.
fn boot_chord() -> Vec<(u32, u32, i32, f32)> {
    vec![
        (0, BOOT_MS, -31, 0.42),   // D2
        (0, BOOT_MS, -24, 0.24),   // A2
        (30, BOOT_MS - 30, -19, 0.22), // D3
        (70, BOOT_MS - 70, -15, 0.16), // F#3
        (110, BOOT_MS - 110, -12, 0.14), // A3
        (150, BOOT_MS - 150, -7, 0.12),  // D4
    ]
}

/// (start_ms, duration_ms, semitone offset from A4, volume 0..1).
/// A tight 8-bit reading of the E1M1 opening: palm-muted E pedal, then the
/// signature E–G–A–B–A–G–E minor riff with a second pulse voice an octave up.
/// The whole riff starts right after the boot chord.
fn notes() -> Vec<(u32, u32, i32, f32)> {
    let mut v = Vec::new();
    // Low E pedal chug (E2 = -29).
    let chug = 60u32;
    for i in 0..4 {
        v.push((BOOT_MS + i * chug, chug - 6, -29, 0.55));
        v.push((BOOT_MS + i * chug, chug - 10, -17, 0.25));
    }
    // Main riff motif: E E G A | B A G E (E minor), 16ths at ~150 BPM.
    let riff: [(i32, u32); 16] = [
        (-29, 95), (-29, 95), (-17, 95), (-13, 95),
        (-10, 95), (-13, 95), (-17, 95), (-29, 190),
        (-29, 95), (-17, 95), (-13, 95), (-10, 95),
        (-13, 95), (-17, 95), (-20, 95), (-29, 190),
    ];
    let mut t = BOOT_MS + 4 * chug;
    for (semi, dur) in riff {
        if t + dur > DURATION_MS {
            break;
        }
        v.push((t, dur.saturating_sub(8), semi, 0.50));
        v.push((t, dur.saturating_sub(8), semi + 12, 0.16));
        if dur >= 150 {
            v.push((t, dur.saturating_sub(8), semi - 12, 0.35));
        }
        t += dur;
    }
    v
}

/// Render the intro (boot chord + Doom riff) into a complete 16-bit PCM WAV
/// file in memory. 16-bit (not 8-bit) PCM is used for maximum compatibility
/// with modern Windows audio stacks and USB/Bluetooth headsets while keeping
/// the retro timbre.
pub fn build_wav() -> Vec<u8> {
    let nsamples = (SAMPLE_RATE as u64 * DURATION_MS as u64 / 1000) as usize;
    let mut mix = vec![0f32; nsamples];
    // Warm additive boot chord (sine fundamental + soft octave + fifth).
    for (start_ms, dur_ms, semi, vol) in boot_chord() {
        let hz = note_hz(semi);
        let start = (SAMPLE_RATE as u64 * start_ms as u64 / 1000) as usize;
        let len = (SAMPLE_RATE as u64 * dur_ms as u64 / 1000) as usize;
        let tau = dur_ms as f32 / 1000.0;
        for i in 0..len {
            let idx = start + i;
            if idx >= nsamples {
                break;
            }
            let t = i as f32 / SAMPLE_RATE as f32;
            let attack = (t / 0.09).min(1.0);
            let release = (1.0 - t / tau).clamp(0.0, 1.0).powf(1.4);
            let env = attack * release;
            let w = 2.0 * std::f32::consts::PI * hz * t;
            let wave = w.sin() + 0.28 * (2.0 * w).sin() + 0.12 * (3.0 * w).sin();
            mix[idx] += wave * env * vol * 0.55;
        }
    }
    for (start_ms, dur_ms, semi, vol) in notes() {
        let hz = note_hz(semi);
        let start = (SAMPLE_RATE as u64 * start_ms as u64 / 1000) as usize;
        let len = (SAMPLE_RATE as u64 * dur_ms as u64 / 1000) as usize;
        let period = SAMPLE_RATE as f32 / hz;
        let duty = if vol < 0.3 { 0.5 } else { 0.25 };
        for i in 0..len {
            let idx = start + i;
            if idx >= nsamples {
                break;
            }
            let phase = (i as f32 / period) % 1.0;
            let wave = if phase < duty { 1.0 } else { -1.0 };
            let t = i as f32 / SAMPLE_RATE as f32;
            let env = (t * 400.0).min(1.0) * (-t * 7.0).exp();
            mix[idx] += wave * env * vol;
        }
    }
    // Fade the last 12 ms to avoid an end click.
    let fade = (SAMPLE_RATE as usize * 12 / 1000).max(1);
    for i in 0..fade.min(nsamples) {
        let idx = nsamples - 1 - i;
        mix[idx] *= i as f32 / fade as f32;
    }

    let mut data = Vec::with_capacity(nsamples * 2);
    for s in mix {
        let v = (s * 0.82).clamp(-1.0, 1.0);
        let sample = (v * 32767.0).round() as i16;
        data.extend_from_slice(&sample.to_le_bytes());
    }
    let data_size = data.len() as u32;
    let mut wav = Vec::with_capacity(44 + data.len());
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(36 + data_size).to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes()); // PCM
    wav.extend_from_slice(&1u16.to_le_bytes()); // mono
    wav.extend_from_slice(&SAMPLE_RATE.to_le_bytes());
    wav.extend_from_slice(&(SAMPLE_RATE * 2).to_le_bytes()); // byte rate
    wav.extend_from_slice(&2u16.to_le_bytes()); // block align
    wav.extend_from_slice(&16u16.to_le_bytes()); // bits per sample
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&data_size.to_le_bytes());
    wav.extend_from_slice(&data);
    wav
}

/// Spawn a short-lived thread that plays the jingle synchronously.
pub fn play_doom() {
    let wav = build_wav();
    let res = std::thread::Builder::new()
        .name("dsm-audio".into())
        .stack_size(128 * 1024)
        .spawn(move || {
            let ok = unsafe {
                PlaySoundW(
                    wav.as_ptr() as *const u16,
                    std::ptr::null_mut(),
                    SND_MEMORY | SND_SYNC | SND_NODEFAULT,
                )
            };
            if ok == 0 {
                log::warn("DOOM: аудиоустройство недоступно, звук пропущен");
            } else {
                log::info("DOOM: сыграны ретро-аккорд и 8-битная тема (2,6 с)");
            }
        });
    if let Err(e) = res {
        log::warn(format!("DOOM: не удалось запустить звук: {e}"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wav_is_intro_with_boot_chord_and_16bit_pcm() {
        assert_eq!(DURATION_MS, 2600);
        let wav = build_wav();
        assert_eq!(&wav[0..4], b"RIFF");
        assert_eq!(&wav[8..12], b"WAVE");
        assert!(wav.len() > 44);
        let riff_size = u32::from_le_bytes(wav[4..8].try_into().unwrap()) as usize;
        assert_eq!(riff_size + 8, wav.len());
        assert_eq!(wav[20..22], 1u16.to_le_bytes()); // PCM
        assert_eq!(wav[22..24], 1u16.to_le_bytes()); // mono
        assert_eq!(u32::from_le_bytes(wav[24..28].try_into().unwrap()), SAMPLE_RATE);
        assert_eq!(wav[32..34], 2u16.to_le_bytes()); // block align
        assert_eq!(wav[34..36], 16u16.to_le_bytes()); // 16-bit
        let data_size = u32::from_le_bytes(wav[40..44].try_into().unwrap()) as usize;
        assert_eq!(data_size, (SAMPLE_RATE as usize * DURATION_MS as usize / 1000) * 2);
        assert_eq!(wav.len(), 44 + data_size);
        let samples: Vec<i16> = wav[44..]
            .chunks_exact(2)
            .map(|c| i16::from_le_bytes([c[0], c[1]]))
            .collect();
        let peak = samples.iter().map(|s| s.abs()).max().unwrap_or(0);
        assert!(peak > 6000, "jingle too quiet: peak={peak}");
        let rms = (samples.iter().map(|s| (*s as f64).powi(2)).sum::<f64>() / samples.len() as f64).sqrt();
        assert!(rms > 500.0, "jingle rms too low: {rms}");
    }

    #[test]
    #[ignore = "actually plays sound on this machine; run manually"]
    fn live_play_jingle() {
        let wav = build_wav();
        let ok = unsafe {
            PlaySoundW(
                wav.as_ptr() as *const u16,
                std::ptr::null_mut(),
                SND_MEMORY | SND_SYNC | SND_NODEFAULT,
            )
        };
        assert_ne!(ok, 0, "PlaySoundW failed (no audio device?)");
    }
}
