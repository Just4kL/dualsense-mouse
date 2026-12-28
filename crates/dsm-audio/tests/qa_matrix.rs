//! QA settings/functionality matrix for v0.1.1 (public API, boundary values).

use dsm_audio::spu::SpuReverbOptions;
use dsm_audio::{
    encode_wav, read_wav, render_smf, render_smf_with_stats, render_spu_notes_with_stats,
    AudioBuffer, ChannelMessage, Dither, InstrumentBank, Limiter, RenderOptions, SampleFormat,
    Smf, SmfEvent, SmfTrack, SpuBank, SpuNote, SpuRenderOptions, TrackEvent, WavReadOptions,
    WavWriteOptions,
};

fn smf_single_note() -> Smf {
    let mut smf = Smf::new(0, 480).unwrap();
    smf.tracks.push(SmfTrack {
        events: vec![
            TrackEvent::new(
                0,
                SmfEvent::Channel(ChannelMessage::NoteOn {
                    channel: 0,
                    key: 60,
                    velocity: 100,
                }),
            ),
            TrackEvent::new(
                240,
                SmfEvent::Channel(ChannelMessage::NoteOff {
                    channel: 0,
                    key: 60,
                    velocity: 0,
                }),
            ),
        ],
    });
    smf
}

#[test]
fn render_settings_matrix_boundaries() {
    let smf = smf_single_note();
    let bank = InstrumentBank::default();
    let mut successful = 0;
    for rate in [8_000_u32, 44_100, 48_000, 96_000] {
        for max_voices in [1_usize, 24] {
            for tail in [0.0_f32, 0.25] {
                for gain in [0.0_f32, 1.0, 2.0] {
                    let options = RenderOptions {
                        sample_rate: rate,
                        max_voices,
                        tail_seconds: tail,
                        gain,
                        ..RenderOptions::default()
                    };
                    let out = render_smf(&smf, &bank, &options).unwrap();
                    let end_frame = (0.25 * rate as f64).round() as u64;
                    let tail_frames = (tail as f64 * rate as f64).round() as u64;
                    assert_eq!(out.frames() as u64, end_frame + tail_frames, "{options:?}");
                    assert_eq!(out.sample_rate(), rate);
                    assert_eq!(out.channels(), 2);
                    assert!(out.samples().iter().all(|v| v.is_finite()));
                    if gain == 0.0 {
                        assert_eq!(out.peak(), 0.0, "zero gain must be silent");
                    } else {
                        assert!(out.peak() > 0.0, "non-zero gain must produce signal");
                    }
                    successful += 1;
                }
            }
        }
    }
    assert_eq!(successful, 4 * 2 * 2 * 3);

    let options = RenderOptions {
        sample_rate: 48_000,
        max_voices: 24,
        tail_seconds: 0.25,
        gain: 1.0,
        ..RenderOptions::default()
    };
    let (a, stats) = render_smf_with_stats(&smf, &bank, &options).unwrap();
    let (b, stats_b) = render_smf_with_stats(&smf, &bank, &options).unwrap();
    assert_eq!(a, b);
    assert_eq!(stats, stats_b);
    assert_eq!(stats.notes_started, 1);
    assert_eq!(stats.voices_stolen, 0);
    assert_eq!(stats.peak_active_voices, 1);
    assert_eq!(a.frames(), 12_000 + 12_000);
}

#[test]
fn limiter_settings_matrix_and_extremes() {
    let frames = 512_usize;
    let mut samples = Vec::with_capacity(frames * 2);
    for i in 0..frames {
        let t = i as f64 / 48_000.0;
        let s = std::f64::consts::TAU * 440.0 * t;
        samples.push((1.8 * s.sin()) as f32);
        samples.push((-1.2 * s.cos()) as f32);
    }
    let buffer = AudioBuffer::stereo(48_000, samples).unwrap();
    let mut checked = 0;
    for ceiling in [0.01_f32, 0.5, 0.95, 1.0] {
        for lookahead_ms in [0.0_f32, 0.5, 5.0, 1000.0] {
            for release_ms in [0.0_f32, 0.1, 50.0, 1000.0] {
                let limiter = Limiter::new(ceiling, lookahead_ms, release_ms).unwrap();
                let out = limiter.process(&buffer, 1.0).unwrap();
                assert_eq!(out.frames(), frames);
                assert_eq!(out.channels(), 2);
                assert!(
                    out.peak() <= ceiling + 1e-6,
                    "ceiling {ceiling}, look {lookahead_ms}, release {release_ms}: peak {}",
                    out.peak()
                );
                assert!(out.samples().iter().all(|v| v.is_finite()));
                checked += 1;
            }
        }
    }
    assert_eq!(checked, 4 * 4 * 4);

    // Extreme but valid settings must not panic and must still cap the output.
    let extreme = Limiter::new(0.001, 1.0e6, 1.0e6).unwrap();
    let loud = AudioBuffer::stereo(48_000, vec![2.0; 200 * 2]).unwrap();
    let out = extreme.process(&loud, 2.0).unwrap();
    assert!(out.peak() <= 0.001 + 1e-6);
    assert!(out.samples().iter().all(|v| v.is_finite()));

    for (ceiling, look, release) in [
        (0.0_f32, 5.0_f32, 50.0_f32),
        (1.01, 5.0, 50.0),
        (f32::NAN, 5.0, 50.0),
        (1.0, -0.1, 50.0),
        (1.0, 5.0, -0.1),
        (1.0, f32::INFINITY, 50.0),
    ] {
        assert!(
            matches!(
                Limiter::new(ceiling, look, release),
                Err(dsm_audio::AudioError::InvalidArgument(_))
            ),
            "expected rejection for {ceiling}/{look}/{release}"
        );
    }
}

#[test]
fn wav_settings_matrix_formats_rates_channels_and_dither() {
    let formats = SampleFormat::ALL;
    for format in formats {
        for rate in [44_100_u32, 48_000, 96_000] {
            for channels in [1_u16, 2] {
                let frames = 201_usize;
                let mut samples = Vec::with_capacity(frames * channels as usize);
                for frame in 0..frames {
                    let value = 0.8 * (frame as f32 * 0.031).sin();
                    samples.push(value);
                    if channels == 2 {
                        samples.push(-0.6 * value);
                    }
                }
                let buffer = AudioBuffer::new(rate, channels, samples).unwrap();
                for dither in [Dither::None, Dither::Tpdf { seed: 0x51A7 }] {
                    let wav = encode_wav(
                        &buffer,
                        format,
                        WavWriteOptions {
                            dither,
                        },
                    )
                    .unwrap();
                    assert_eq!(wav.len(), 44 + frames * channels as usize * format.bytes_per_sample());
                    let decoded = read_wav(wav.as_slice()).unwrap();
                    assert_eq!(decoded.sample_rate(), rate);
                    assert_eq!(decoded.channels(), channels);
                    assert_eq!(decoded.frames(), frames);
                    let tolerance = match format {
                        SampleFormat::U8 => 1.5 / 127.0 + 1e-6,
                        SampleFormat::I16 => 1.5 / 32_767.0 + 1e-6,
                        SampleFormat::I32 => 1e-6,
                        SampleFormat::F32 => 0.0,
                    };
                    for (original, actual) in buffer.samples().iter().zip(decoded.samples()) {
                        assert!(
                            (original - actual).abs() <= tolerance,
                            "{format:?} {rate} Hz {channels}ch {dither:?}: {original} -> {actual}"
                        );
                    }
                }
            }
        }
    }

    // The WAV read limit is enforced before decoding.
    let buffer = AudioBuffer::stereo(48_000, vec![0.1; 10 * 2]).unwrap();
    let wav = encode_wav(&buffer, SampleFormat::I16, WavWriteOptions::default()).unwrap();
    let tiny_limit = WavReadOptions::with_max_data_bytes(8);
    assert!(matches!(
        dsm_audio::read_wav_with_options(wav.as_slice(), tiny_limit),
        Err(dsm_audio::AudioError::TooLarge(_))
    ));
    assert!(dsm_audio::read_wav_with_options(
        wav.as_slice(),
        WavReadOptions::with_max_data_bytes(40)
    )
    .is_ok());
}

#[test]
fn spu_settings_matrix_boundaries() {
    let bank = SpuBank::retro_default().unwrap();
    let programs = [0_u8, 33, 48, 80];
    let mut notes = Vec::new();
    for index in 0..25_usize {
        notes.push(SpuNote::new(
            0,
            1_000,
            programs[index % programs.len()],
            48 + (index % 24) as u8,
            100,
        ));
    }

    let mut checked = 0;
    for rate in [8_000_u32, 44_100, 48_000] {
        for max_voices in [1_usize, 24] {
            for gain in [0.0_f32, 0.5, 1.0] {
                for (wet, feedback) in [(0.0_f32, 0.8_f32), (0.3, 0.5), (0.3, 0.9)] {
                    let options = SpuRenderOptions {
                        sample_rate: rate,
                        max_voices,
                        tail_seconds: 0.05,
                        gain,
                        reverb: SpuReverbOptions::new(wet, feedback).unwrap(),
                    };
                    let (out, stats) = render_spu_notes_with_stats(&notes, &bank, &options).unwrap();
                    let expected_frames = (1_000_u64 + (0.05 * rate as f64).round() as u64) as usize;
                    assert_eq!(out.frames(), expected_frames, "{options:?}");
                    assert_eq!(out.sample_rate(), rate);
                    assert_eq!(out.channels(), 2);
                    assert_eq!(stats.notes_started, 25);
                    assert_eq!(stats.voices_stolen, 25 - max_voices);
                    assert_eq!(stats.peak_active_voices, max_voices);
                    assert!(stats.blocks_decoded > 0);
                    assert!(out.samples().iter().all(|v| v.is_finite()));
                    if gain == 0.0 {
                        assert_eq!(out.peak(), 0.0);
                    }
                    checked += 1;
                }
            }
        }
    }
    assert_eq!(checked, 3 * 2 * 3 * 3);

    // Reverb dry vs wet and determinism through the public API.
    let one = [SpuNote::new(0, 1_000, 0, 69, 110)];
    let base = SpuRenderOptions {
        sample_rate: 44_100,
        tail_seconds: 0.3,
        ..SpuRenderOptions::default()
    };
    let dry_a = dsm_audio::render_spu_notes(&one, &bank, &base).unwrap();
    let dry_b = dsm_audio::render_spu_notes(&one, &bank, &base).unwrap();
    assert_eq!(dry_a, dry_b);
    let wet = dsm_audio::render_spu_notes(
        &one,
        &bank,
        &SpuRenderOptions {
            reverb: SpuReverbOptions::new(0.4, 0.8).unwrap(),
            ..base
        },
    )
    .unwrap();
    assert_ne!(dry_a, wet);
    assert_eq!(dry_a.frames(), wet.frames());
}

#[cfg(windows)]
#[test]
fn player_settings_and_validation_without_opening_a_device() {
    use dsm_audio::{PlaybackState, Player};
    let mut player = Player::new();
    let initial = player.status();
    assert_eq!(initial.state, PlaybackState::Idle);
    assert_eq!(initial.volume, 1.0);
    assert_eq!(initial.position_frames, 0);
    assert_eq!(initial.output_sample_rate, 48_000);
    assert_eq!(initial.output_channels, 2);
    for volume in [0.0_f32, 0.25, 1.0, 2.0] {
        player.set_volume(volume).unwrap();
        assert_eq!(player.status().volume, volume);
    }
    for bad in [-0.01_f32, 2.01, f32::NAN, f32::INFINITY] {
        assert!(player.set_volume(bad).is_err());
    }
    player.set_volume(1.0).unwrap();

    // Empty buffer / missing file are rejected before any audio device is touched.
    assert!(player
        .play_buffer(AudioBuffer::stereo(44_100, vec![]).unwrap())
        .is_err());
    let missing = std::env::temp_dir().join(format!(
        "dsm-audio-qa-missing-{}.wav",
        std::process::id()
    ));
    let _ = std::fs::remove_file(&missing);
    assert!(player.play_wav(&missing).is_err());
    assert_eq!(player.status().state, PlaybackState::Idle);

    assert!(player.pause().is_err());
    assert!(player.resume().is_err());
    assert!(player.seek(0.5).is_err());
    assert!(player.seek(f64::NAN).is_err());
    player.stop();
    assert_eq!(player.status().state, PlaybackState::Idle);
}
