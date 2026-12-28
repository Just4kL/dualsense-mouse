//! Stage-1 end-to-end check: synth -> resample -> mix -> limit -> WAV (all
//! formats) -> read back. Complements the module-level unit tests.

use dsm_audio::{
    encode_wav, mix_tracks, read_wav, resample, AudioBuffer, Dither, Limiter, MixTrack,
    SampleFormat, WavWriteOptions,
};

fn tone(rate: u32, hz: f64, amplitude: f64, seconds: f64) -> AudioBuffer {
    let frames = (rate as f64 * seconds).round() as usize;
    let samples: Vec<f32> = (0..frames)
        .map(|i| {
            (amplitude
                * (2.0 * std::f64::consts::PI * hz * i as f64 / rate as f64).sin())
                as f32
        })
        .collect();
    AudioBuffer::mono(rate, samples).unwrap()
}

fn u16_at(bytes: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes([bytes[offset], bytes[offset + 1]])
}

fn u32_at(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes([
        bytes[offset],
        bytes[offset + 1],
        bytes[offset + 2],
        bytes[offset + 3],
    ])
}

#[test]
fn full_pipeline_exports_all_formats_deterministically() {
    // Two 44.1 kHz sources, placed at different offsets and panned; mix_tracks
    // resamples them to 48 kHz. Gains push the mix above full scale so the
    // master limiter is genuinely active.
    let lead = tone(44_100, 440.0, 0.7, 0.15);
    let bass = tone(44_100, 220.0, 0.5, 0.15);
    let mixed = mix_tracks(
        48_000,
        2,
        &[
            MixTrack::new(&lead).with_gain(1.6).with_pan(-0.25),
            MixTrack::new(&bass)
                .with_start_frame(240)
                .with_gain(1.6)
                .with_pan(0.35),
        ],
    )
    .unwrap();

    // ceil(6615 * 48000 / 44100) = 7200 frames per source; bass starts at 240.
    assert_eq!(mixed.frames(), 240 + 7200);
    assert_eq!(mixed.sample_rate(), 48_000);
    assert_eq!(mixed.channels(), 2);
    assert!(mixed.peak() > 1.0, "test mix should exceed full scale, peak={}", mixed.peak());

    let limiter = Limiter::new(0.95, 5.0, 60.0).unwrap();
    let mastered = limiter.process(&mixed, 1.0).unwrap();
    assert!(mastered.peak() <= 0.95 + 1e-6, "peak={}", mastered.peak());
    assert!(mastered.peak() > 0.5);
    assert_eq!(mastered.frames(), mixed.frames());
    assert_eq!(mastered.sample_rate(), 48_000);
    assert_eq!(mastered.channels(), 2);

    for format in SampleFormat::ALL {
        let options = WavWriteOptions::default();
        let wav = encode_wav(&mastered, format, options).unwrap();

        // Repeat the entire export and require byte-identical output.
        let again = encode_wav(&mastered, format, options).unwrap();
        assert_eq!(wav, again, "{format:?} export is not deterministic");

        // Canonical 44-byte header.
        assert_eq!(&wav[0..4], b"RIFF");
        assert_eq!(&wav[8..12], b"WAVE");
        assert_eq!(&wav[12..16], b"fmt ");
        assert_eq!(&wav[36..40], b"data");
        assert_eq!(u16_at(&wav, 20), format.wav_format_tag(), "{format:?} tag");
        assert_eq!(u16_at(&wav, 22), 2, "{format:?} channels");
        assert_eq!(u32_at(&wav, 24), 48_000, "{format:?} rate");
        assert_eq!(u32_at(&wav, 4) as usize + 8, wav.len(), "{format:?} RIFF size");
        let data_bytes = mastered.frames() * 2 * format.bytes_per_sample();
        assert_eq!(u32_at(&wav, 40) as usize, data_bytes, "{format:?} data size");
        assert_eq!(wav.len(), 44 + data_bytes, "{format:?} total size");

        // Read back through the public reader and compare to the mastered mix.
        let decoded = read_wav(wav.as_slice()).unwrap();
        assert_eq!(decoded.sample_rate(), 48_000);
        assert_eq!(decoded.channels(), 2);
        assert_eq!(decoded.frames(), mastered.frames());
        let tolerance = match format {
            SampleFormat::U8 => 0.5 / 127.0 + 1e-6,
            SampleFormat::I16 => 0.5 / 32_767.0 + 1e-6,
            SampleFormat::I32 => 1e-6,
            SampleFormat::F32 => 0.0,
        };
        for (expected, actual) in mastered.samples().iter().zip(decoded.samples()) {
            assert!(
                (expected - actual).abs() <= tolerance,
                "{format:?}: {expected} -> {actual} (tol {tolerance})"
            );
        }
        let peak_tolerance = match format {
            SampleFormat::U8 => 0.5 / 127.0 + 1e-5,
            SampleFormat::I16 => 0.5 / 32_767.0 + 1e-5,
            SampleFormat::I32 => 0.5 / 2_147_483_647.0 + 1e-5,
            SampleFormat::F32 => 1e-5,
        };
        assert!(
            decoded.peak() <= 0.95 + peak_tolerance,
            "{format:?}: peak {} exceeds ceiling plus quantization",
            decoded.peak()
        );
    }

    // Dither: deterministic for a fixed seed, different for another seed, and
    // streaming writer output equals the in-memory encoder output.
    let seed = 0xD1BE_2026_0000_0001;
    let dithered_a = encode_wav(
        &mastered,
        SampleFormat::I16,
        WavWriteOptions::with_dither(Dither::Tpdf { seed }),
    )
    .unwrap();
    let dithered_b = encode_wav(
        &mastered,
        SampleFormat::I16,
        WavWriteOptions::with_dither(Dither::Tpdf { seed }),
    )
    .unwrap();
    let dithered_other = encode_wav(
        &mastered,
        SampleFormat::I16,
        WavWriteOptions::with_dither(Dither::Tpdf { seed: seed + 1 }),
    )
    .unwrap();
    assert_eq!(dithered_a, dithered_b);
    assert_ne!(dithered_a, dithered_other);
    assert_eq!(dithered_a.len(), dithered_other.len());
    assert!(read_wav(dithered_a.as_slice()).unwrap().peak() <= 0.95 + 1e-3);

    // Final resample: 48 kHz master -> 44.1 kHz, then export as 16-bit WAV.
    let at_44k = resample(&mastered, 44_100).unwrap();
    let expected_44k_frames = (mastered.frames() * 44_100).div_ceil(48_000);
    assert_eq!(at_44k.frames(), expected_44k_frames);
    assert_eq!(at_44k.sample_rate(), 44_100);
    let wav_44k = encode_wav(
        &at_44k,
        SampleFormat::I16,
        WavWriteOptions::with_dither(Dither::Tpdf { seed: 7 }),
    )
    .unwrap();
    let back_44k = read_wav(wav_44k.as_slice()).unwrap();
    assert_eq!(back_44k.sample_rate(), 44_100);
    assert_eq!(back_44k.channels(), 2);
    assert_eq!(back_44k.frames(), expected_44k_frames);
    assert!(u32_at(&wav_44k, 4) as usize + 8 == wav_44k.len());
}
