//! End-to-end checks for R2 «Электроника» (alpha.2): original built-in
//! patterns, both hardware voices, clean/raw edge modes, timing, WAV export.

use dsm_audio::electronika::{
    builtin_pattern, quantized_frequency_hz, render_beeps, render_builtin, BeeperPattern,
    BeeperSpeaker, BeeperStep, EdgeMode, ElectronikaOptions, BUILTIN_PATTERN_NAMES,
};
use dsm_audio::quality::spectral_metrics;
use dsm_audio::{
    encode_wav, read_wav, AudioBuffer, Dither, Limiter, SampleFormat, WavWriteOptions,
};

fn steady_mono(stereo: &AudioBuffer, skip: usize, count: usize) -> AudioBuffer {
    let samples = stereo.samples();
    let frames = stereo.frames().saturating_sub(skip).min(count);
    let mut mono = Vec::with_capacity(frames);
    for frame in skip..skip + frames {
        mono.push(samples[frame * 2]);
    }
    AudioBuffer::mono(stereo.sample_rate(), mono).unwrap()
}

#[test]
fn all_builtin_patterns_render_deterministically_for_both_speakers() {
    assert_eq!(BUILTIN_PATTERN_NAMES.len(), 6);
    for name in BUILTIN_PATTERN_NAMES {
        let pattern = builtin_pattern(name).unwrap();
        let expected_clean_frames =
            (pattern.total_duration_ms() * 48_000.0 / 1000.0).round() as usize
                + (60.0_f32 * 48.0).round() as usize;
        let mut per_speaker = Vec::new();
        for speaker in [BeeperSpeaker::Piezo, BeeperSpeaker::Dynamic] {
            let options = ElectronikaOptions {
                sample_rate: 48_000,
                speaker,
                edge_mode: EdgeMode::Clean,
                gain: 0.8,
                tail_ms: 60.0,
            };
            let buffer = render_builtin(name, &options).unwrap();
            assert_eq!(buffer.sample_rate(), 48_000);
            assert_eq!(buffer.channels(), 2);
            assert_eq!(buffer.frames(), expected_clean_frames, "{name}/{speaker:?}");
            assert!(buffer.samples().iter().all(|v| v.is_finite() && v.abs() <= 1.0));
            assert!(buffer.peak() > 0.02, "{name}/{speaker:?} too quiet: {}", buffer.peak());
            assert_eq!(buffer, render_builtin(name, &options).unwrap());
            // Left and right are identical (centered mono source).
            assert!(buffer
                .samples()
                .chunks_exact(2)
                .all(|frame| frame[0] == frame[1]));
            // WAV round-trip in a real format.
            let limiter = Limiter::safe_master();
            let mastered = limiter.process(&buffer, 1.0).unwrap();
            let wav = encode_wav(
                &mastered,
                SampleFormat::I16,
                WavWriteOptions {
                    dither: Dither::None,
                },
            )
            .unwrap();
            let decoded = read_wav(wav.as_slice()).unwrap();
            assert_eq!(decoded.frames(), buffer.frames());
            assert_eq!(decoded.sample_rate(), 48_000);
            assert_eq!(decoded.channels(), 2);
            assert!(decoded.peak() > 0.02 && decoded.peak() <= 0.98);
            per_speaker.push(buffer);
        }
        assert_ne!(per_speaker[0], per_speaker[1], "{name}: piezo and dynamic must differ");
    }
}

#[test]
fn parsed_custom_pattern_has_exact_timing_and_quantized_frequencies() {
    let pattern = BeeperPattern::parse(
        "# custom original beeps\n\
         name = Test signal\n\
         repeat = 2\n\
         880 100 50\n\
         0 60\n",
    )
    .unwrap();
    assert_eq!(pattern.name, "Test signal");
    assert_eq!(pattern.repeat, 2);
    assert_eq!(pattern.steps[0], BeeperStep::tone(880.0, 100.0, 50.0));
    assert_eq!(pattern.steps[1], BeeperStep::rest(60.0));
    assert!((pattern.total_duration_ms() - 420.0).abs() < 1e-6);

    // 1 kHz output: 420 ms + 25 ms tail = 445 frames; boundaries are exact.
    let options = ElectronikaOptions {
        sample_rate: 1_000,
        speaker: BeeperSpeaker::Dynamic,
        edge_mode: EdgeMode::Clean,
        gain: 0.7,
        tail_ms: 25.0,
    };
    let out = render_beeps(&pattern, &options).unwrap();
    assert_eq!(out.frames(), 445);
    assert!(out.peak() > 0.05);

    // Rests (60 ms after a 100+50 ms step) are quiet in the second cycle too.
    // Second cycle: 210..420 ms; its rest covers frames 360..420 (1 kHz).
    let quiet: f32 = out.samples()[360 * 2..420 * 2]
        .iter()
        .map(|v| v.abs())
        .sum();
    assert!(quiet < 0.05, "second-cycle rest should be quiet ({quiet})");

    // Quantization is model-specific and deterministic.
    let piezo = quantized_frequency_hz(BeeperSpeaker::Piezo, 880.0);
    let dynamic = quantized_frequency_hz(BeeperSpeaker::Dynamic, 880.0);
    // 32768 / (2 * 19) = 862.32 Hz; 2e6 / (2 * 1136) = 880.28 Hz.
    assert!((piezo - 862.315_8).abs() < 0.01, "{piezo}");
    assert!((dynamic - 880.281_7).abs() < 0.01, "{dynamic}");
    assert_ne!(piezo, dynamic);

    // Repeat count multiplies duration, and an empty/unknown render fails cleanly.
    let twice = BeeperPattern { repeat: 2, ..pattern.clone() };
    let four = BeeperPattern { repeat: 4, ..pattern };
    let frames_twice = render_beeps(&twice, &options).unwrap().frames();
    let frames_four = render_beeps(&four, &options).unwrap().frames();
    assert_eq!(frames_twice, 420 + 25);
    assert_eq!(frames_four, 840 + 25);
    assert_eq!(frames_four - frames_twice, 420);
    assert!(render_builtin("no-such-pattern", &options).is_err());
}

#[test]
fn clean_edges_reject_aliasing_that_raw_edges_keep() {
    // High steady tone: 3520 Hz at 48 kHz.
    let pattern = BeeperPattern::new("alias probe", vec![BeeperStep::tone(3520.0, 300.0, 0.0)], 1).unwrap();
    for (speaker, label) in [(BeeperSpeaker::Piezo, "piezo"), (BeeperSpeaker::Dynamic, "dynamic")] {
        let clean = render_beeps(
            &pattern,
            &ElectronikaOptions {
                sample_rate: 48_000,
                speaker,
                edge_mode: EdgeMode::Clean,
                gain: 0.8,
                tail_ms: 40.0,
            },
        )
        .unwrap();
        let raw = render_beeps(
            &pattern,
            &ElectronikaOptions {
                sample_rate: 48_000,
                speaker,
                edge_mode: EdgeMode::Raw,
                gain: 0.8,
                tail_ms: 40.0,
            },
        )
        .unwrap();
        let skip = 2_000;
        let count = 8_192;
        let clean_spectrum = spectral_metrics(
            &steady_mono(&clean, skip, count),
            quantized_frequency_hz(speaker, 3520.0) as f64,
        )
        .unwrap();
        let raw_spectrum = spectral_metrics(
            &steady_mono(&raw, skip, count),
            quantized_frequency_hz(speaker, 3520.0) as f64,
        )
        .unwrap();
        assert!(
            raw_spectrum.non_harmonic_db - clean_spectrum.non_harmonic_db > 15.0,
            "{label}: raw {:.2} dB, clean {:.2} dB",
            raw_spectrum.non_harmonic_db,
            clean_spectrum.non_harmonic_db
        );
        assert!(
            raw_spectrum.non_harmonic_db > -45.0,
            "{label} raw aliasing not measurable: {:.2} dB",
            raw_spectrum.non_harmonic_db
        );
        // The dynamic speaker's gentle tanh saturation adds a little
        // non-harmonic energy at high notes (~-49 dB); raw edges sit near -18 dB.
        assert!(
            clean_spectrum.non_harmonic_db < -45.0,
            "{label} clean not clean enough: {:.2} dB (raw {:.2} dB)",
            clean_spectrum.non_harmonic_db,
            raw_spectrum.non_harmonic_db
        );
    }
}
