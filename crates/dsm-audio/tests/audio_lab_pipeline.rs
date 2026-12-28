//! End-to-end tests for the decode → process → encode lab pipeline
//! (`dsm_audio::recode`) and the built-in PS1-boot-style reference.

use std::io::Cursor;

use dsm_audio::ps1_boot::{
    PS1_BOOT_REFERENCE_DURATION_SECONDS, PS1_BOOT_REFERENCE_SAMPLE_RATE,
};
use dsm_audio::recode::{
    detect_kind, inspect_midi, inspect_wav, prepare_builtin_ps1_boot, prepare_midi, prepare_wav,
    LabMode, LabSourceKind, LAB_SAMPLE_RATE,
};
use dsm_audio::{
    encode_wav, read_wav, snr_db, write_smf, AudioBuffer, ChannelMessage, Dither, SampleFormat,
    Smf, SmfEvent, SmfTrack, WavWriteOptions,
};

fn sine_wav() -> Vec<u8> {
    let frames = 44_100usize;
    let samples: Vec<f32> = (0..frames)
        .map(|i| (0.6 * (2.0 * std::f32::consts::PI * 440.0 * i as f32 / 44_100.0).sin()) as f32)
        .collect();
    let buffer = AudioBuffer::mono(44_100, samples).unwrap();
    encode_wav(
        &buffer,
        SampleFormat::I16,
        WavWriteOptions::with_dither(Dither::None),
    )
    .unwrap()
}

fn tiny_midi() -> Vec<u8> {
    let mut track = SmfTrack::new();
    track.push(0, SmfEvent::Channel(ChannelMessage::ProgramChange { channel: 0, program: 40 }));
    track.push(0, SmfEvent::Channel(ChannelMessage::NoteOn { channel: 0, key: 60, velocity: 100 }));
    track.push(480, SmfEvent::Channel(ChannelMessage::NoteOff { channel: 0, key: 60, velocity: 0 }));
    track.push(480, SmfEvent::Channel(ChannelMessage::NoteOn { channel: 0, key: 67, velocity: 90 }));
    track.push(960, SmfEvent::Channel(ChannelMessage::NoteOff { channel: 0, key: 67, velocity: 0 }));
    let mut smf = Smf::new(1, 480).unwrap();
    smf.tracks.push(track);
    write_smf(&smf).unwrap()
}

fn le16(bytes: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes([bytes[offset], bytes[offset + 1]])
}

fn le32(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes([bytes[offset], bytes[offset + 1], bytes[offset + 2], bytes[offset + 3]])
}

#[test]
fn wav_is_decoded_resampled_and_reencoded_on_the_fly_in_all_modes() {
    let wav = sine_wav();
    assert_eq!(inspect_wav(&wav).unwrap(), (44_100, 44_100, 1));

    let transparent = prepare_wav(&wav, LabMode::Bits32).unwrap();
    assert_eq!(transparent.mode, LabMode::Bits32);
    assert_eq!(transparent.source_kind, LabSourceKind::Wav);
    assert_eq!(transparent.format, SampleFormat::F32);
    assert!(!transparent.quantized);
    assert_eq!(transparent.source_frames, 44_100);
    assert_eq!(transparent.source_sample_rate, 44_100);
    assert_eq!(transparent.source_channels, 1);
    assert_eq!(transparent.buffer.sample_rate(), LAB_SAMPLE_RATE);
    assert_eq!(transparent.buffer.channels(), 2);
    let frames = transparent.output_frames;
    assert!((frames as i64 - 48_000).abs() <= 2, "resampled length {frames}");
    assert_eq!(transparent.buffer.frames(), frames);
    assert!(transparent.integrated_lufs.is_some());
    assert!(transparent.peak > 0.4 && transparent.peak <= 1.0);

    // MIDI-synth mode on a WAV keeps the transparent float path.
    let midi_mode_wav = prepare_wav(&wav, LabMode::MidiSynth).unwrap();
    assert_eq!(midi_mode_wav.buffer.samples(), transparent.buffer.samples());
    assert_eq!(midi_mode_wav.format, SampleFormat::F32);

    let bits8 = prepare_wav(&wav, LabMode::Bits8).unwrap();
    let bits16 = prepare_wav(&wav, LabMode::Bits16).unwrap();
    assert_eq!(bits8.format, SampleFormat::U8);
    assert_eq!(bits16.format, SampleFormat::I16);
    assert!(bits8.quantized && bits16.quantized);
    // 8-bit is a crisp console DAC character: no dither; 16-bit uses TPDF.
    assert!(matches!(bits8.mode.dither(), Dither::None));
    assert!(matches!(bits16.mode.dither(), Dither::Tpdf { .. }));
    assert_eq!(bits8.output_frames, frames);
    assert_eq!(bits16.output_frames, frames);
    assert_ne!(bits8.buffer.samples(), transparent.buffer.samples());
    assert_ne!(bits16.buffer.samples(), transparent.buffer.samples());

    // WAV 8-bit path is mono (duplicated to both channels), quantized to the
    // 8-bit U8 grid, and clearly different from the 48 kHz float original.
    assert!(bits8.buffer.samples().chunks_exact(2).all(|c| c[0] == c[1]));
    for &value in bits8.buffer.samples() {
        // U8 decode grid: (byte - 128) / 127, clamped to [-1, 1].
        let quantized = ((value * 127.0).round() / 127.0).clamp(-1.0, 1.0);
        assert!(
            (value - quantized).abs() < 1e-4,
            "sample {value} is not on the 8-bit U8 grid ({quantized})"
        );
    }
    assert!(bits8.peak > 0.4);
    // The sample-hold path shifts and filters heavily; its correlation with
    // the original is far below a transparent encode.
    let snr8 = snr_db(transparent.buffer.samples(), bits8.buffer.samples()).unwrap();
    assert!(snr8 < 2.0, "8-bit WAV should be clearly lo-fi, SNR {snr8} dB");
    // 16-bit keeps the 440 Hz fundamental (the 32 kHz sample-hold adds phase
    // shift and TPDF noise, so a sample-wise SNR is not meaningful here; highs
    // are tested separately below).  Its peak stays close to the original.
    assert!(
        (bits16.peak - transparent.peak).abs() < 0.08,
        "16-bit peak drift: {} vs {}",
        bits16.peak,
        transparent.peak
    );

    // The exported WAV is a literal decode-encode product in the chosen format.
    for (prepared, expected_tag, expected_bits) in [
        (&bits8, 1u16, 8u16),
        (&bits16, 1u16, 16u16),
        (&transparent, 3u16, 32u16),
    ] {
        let wav_bytes = prepared.encode_wav().unwrap();
        assert_eq!(&wav_bytes[..4], b"RIFF");
        assert_eq!(le16(&wav_bytes, 20), expected_tag, "format tag");
        assert_eq!(le16(&wav_bytes, 22), 2, "channels");
        assert_eq!(le32(&wav_bytes, 24), LAB_SAMPLE_RATE, "sample rate");
        assert_eq!(le16(&wav_bytes, 34), expected_bits, "bits per sample");
        let decoded = read_wav(Cursor::new(&wav_bytes)).unwrap();
        assert_eq!(decoded.frames(), prepared.output_frames);
        assert_eq!(decoded.channels(), 2);
        assert_eq!(decoded.sample_rate(), LAB_SAMPLE_RATE);
    }

    // Invalid/truncated WAV data is rejected cleanly.
    assert!(prepare_wav(b"not a wave file", LabMode::Bits16).is_err());
    let truncated = &wav[..wav.len() / 2];
    assert!(prepare_wav(truncated, LabMode::Bits16).is_err());
}

#[test]
fn midi_is_rendered_by_the_synth_and_then_quantized_per_mode() {
    let midi_bytes = tiny_midi();
    let (seconds, events) = inspect_midi(&midi_bytes).unwrap();
    assert!((seconds - 1.0).abs() < 0.05, "two quarter notes at 120 BPM = 1.0 s, got {seconds}");
    assert!(events >= 5);

    let synth = prepare_midi(&midi_bytes, LabMode::MidiSynth).unwrap();
    assert_eq!(synth.source_kind, LabSourceKind::Midi);
    assert_eq!(synth.format, SampleFormat::F32);
    assert!(!synth.quantized);
    let stats = synth.render_stats.expect("MIDI render stats");
    assert_eq!(stats.notes_started, 2);
    assert_eq!(synth.source_sample_rate, LAB_SAMPLE_RATE);
    assert_eq!(synth.buffer.channels(), 2);
    // 1 s of notes + 2 s tail.
    assert!(synth.duration_seconds() > 2.9, "duration {}", synth.duration_seconds());
    assert!(synth.peak <= 0.951, "safe master exceeded ceiling: {}", synth.peak);
    assert!(synth.peak > 0.02, "MIDI render is unexpectedly quiet: {}", synth.peak);
    assert!(synth.integrated_lufs.is_some());

    // Bits32 for MIDI is also transparent and equals the MIDI-synth float path.
    let synth32 = prepare_midi(&midi_bytes, LabMode::Bits32).unwrap();
    assert_eq!(synth32.buffer.samples(), synth.buffer.samples());

    // 8-bit MIDI is a real chiptune arrangement (APU), not synth + dither:
    // shorter (no 2 s reverb tail), mono duplicated, U8 without dither.
    let bits8 = prepare_midi(&midi_bytes, LabMode::Bits8).unwrap();
    assert_eq!(bits8.format, SampleFormat::U8);
    assert!(bits8.quantized);
    assert!(matches!(bits8.mode.dither(), Dither::None));
    assert!(bits8.render_stats.is_none(), "APU render has no 64-timbre synth stats");
    assert!(bits8.buffer.samples().chunks_exact(2).all(|c| c[0] == c[1]));
    assert!(
        bits8.output_frames < synth.output_frames / 2,
        "APU render should not carry the synth's 2 s reverb tail: {} vs {}",
        bits8.output_frames,
        synth.output_frames
    );
    assert!(bits8.output_frames >= 40_000, "expected at least ~0.8 s of chip music");
    assert!(bits8.peak > 0.5 && bits8.peak <= 0.89);
    assert_ne!(bits8.buffer.samples(), synth.buffer.samples());

    // 16-bit MIDI keeps the 64-timbre synth, then applies the vintage 32 kHz
    // sample-hold stage (HPF 95 Hz, LP 15 kHz, ZOH 32 000 Hz, reconstruction
    // LP 15.5 kHz) + TPDF: same frame count, I16 format, synth stats present,
    // and a clearly different (lighter/tighter) sound from the 32-bit synth.
    let bits16 = prepare_midi(&midi_bytes, LabMode::Bits16).unwrap();
    assert_eq!(bits16.format, SampleFormat::I16);
    assert!(matches!(bits16.mode.dither(), Dither::Tpdf { .. }));
    assert_eq!(bits16.output_frames, synth.output_frames);
    assert_eq!(bits16.render_stats.expect("synth stats").notes_started, 2);
    assert_ne!(bits16.buffer.samples(), synth.buffer.samples());
    assert!(bits16.peak > 0.02, "16-bit MIDI unexpectedly quiet: {}", bits16.peak);
    assert!(bits16.peak <= 0.951, "16-bit MIDI ceiling exceeded: {}", bits16.peak);

    // Exported WAVs are valid for all modes.
    for prepared in [&synth, &bits8, &bits16] {
        let wav = prepared.encode_wav().unwrap();
        let decoded = read_wav(Cursor::new(&wav)).unwrap();
        assert_eq!(decoded.frames(), prepared.output_frames);
    }

    assert!(prepare_midi(b"MThd garbage", LabMode::Bits16).is_err());
    assert!(inspect_midi(b"not midi").is_err());
}

#[test]
fn builtin_ps1_boot_reference_works_in_every_mode_and_is_a_clean_master() {
    let expected_frames =
        (PS1_BOOT_REFERENCE_DURATION_SECONDS * PS1_BOOT_REFERENCE_SAMPLE_RATE as f32).round() as usize;
    let boot32 = prepare_builtin_ps1_boot(LabMode::Bits32).unwrap();
    assert_eq!(boot32.source_kind, LabSourceKind::BuiltinPs1Boot);
    assert_eq!(boot32.format, SampleFormat::F32);
    assert_eq!(boot32.output_frames, expected_frames);
    assert_eq!(boot32.buffer.sample_rate(), PS1_BOOT_REFERENCE_SAMPLE_RATE);
    assert_eq!(boot32.buffer.channels(), 2);
    assert!(boot32.render_stats.is_none());
    assert!(boot32.peak <= 0.951, "ceiling exceeded: {}", boot32.peak);
    assert!(boot32.peak > 0.4, "reference unexpectedly quiet: {}", boot32.peak);
    let lufs = boot32.integrated_lufs.expect("reference loudness");
    assert!((-32.0..=-8.0).contains(&lufs), "unexpected loudness: {lufs} LUFS");

    let boot_midi = prepare_builtin_ps1_boot(LabMode::MidiSynth).unwrap();
    assert_eq!(boot_midi.buffer.samples(), boot32.buffer.samples());

    // 8-bit PS1 boot is a separate, original chiptune (Dendy/NES-like APU)
    // arrangement, not the rich reference plus quantization.
    let boot8 = prepare_builtin_ps1_boot(LabMode::Bits8).unwrap();
    assert_eq!(boot8.format, SampleFormat::U8);
    assert!(boot8.quantized);
    assert!(matches!(boot8.mode.dither(), Dither::None));
    assert!(boot8.render_stats.is_none());
    assert_eq!(boot8.output_frames, expected_frames);
    assert_eq!(boot8.buffer.channels(), 2);
    assert!(boot8.buffer.samples().chunks_exact(2).all(|c| c[0] == c[1]));
    assert!(boot8.peak > 0.5 && boot8.peak <= 0.89);
    assert_ne!(boot8.buffer.samples(), boot32.buffer.samples());
    // Its loudness is in the same musical range as the reference.
    let lufs8 = boot8.integrated_lufs.expect("chip loudness");
    assert!((-24.0..=-6.0).contains(&lufs8), "unexpected 8-bit loudness: {lufs8}");

    // 16-bit boot is the same 15 s reference through the vintage 32 kHz-class
    // converter stage (HPF 95 Hz, LP 15 kHz, ZOH 32 000 Hz, reconstruction
    // LP 15.5 kHz, I16 + TPDF).  It must be clearly different from 32-bit:
    // lighter low end, less air, lower peak and lower loudness.
    let boot16 = prepare_builtin_ps1_boot(LabMode::Bits16).unwrap();
    assert_eq!(boot16.format, SampleFormat::I16);
    assert_eq!(boot16.output_frames, expected_frames);
    assert!(matches!(boot16.mode.dither(), Dither::Tpdf { .. }));
    assert!(
        boot16.peak < boot32.peak * 0.93,
        "16-bit peak should be clearly lighter than 32-bit: {} vs {}",
        boot16.peak,
        boot32.peak
    );
    let lufs32 = boot32.integrated_lufs.expect("32-bit loudness");
    let lufs16 = boot16.integrated_lufs.expect("16-bit loudness");
    assert!(
        lufs16 < lufs32 - 1.0,
        "16-bit should be audibly lighter than 32-bit: {lufs16} vs {lufs32} LUFS"
    );
    assert!(
        (lufs16 - lufs32).abs() > 1.0,
        "16-bit and 32-bit must not sound identical: {lufs16} vs {lufs32} LUFS"
    );
    assert_ne!(boot16.buffer.samples(), boot32.buffer.samples());

    // WAV export headers.
    let wav16 = boot16.encode_wav().unwrap();
    assert_eq!(le16(&wav16, 20), 1);
    assert_eq!(le16(&wav16, 34), 16);
    assert_eq!(le32(&wav16, 24), PS1_BOOT_REFERENCE_SAMPLE_RATE);
    let wav8 = boot8.encode_wav().unwrap();
    assert_eq!(le16(&wav8, 20), 1);
    assert_eq!(le16(&wav8, 34), 8);
}

#[test]
fn fast_lab_resampling_stays_close_to_the_reference_resampler() {
    let wav = sine_wav();
    // Lab path: mono 44.1 kHz → stereo 48 kHz (fast polyphase sinc).
    let lab = prepare_wav(&wav, LabMode::Bits32).unwrap();
    // Reference path: decoded mono 44.1 kHz → duplicate to stereo, then the
    // engine's high-precision windowed-sinc resampler.
    let mono = read_wav(Cursor::new(&wav)).unwrap();
    let mut doubled = Vec::with_capacity(mono.samples().len() * 2);
    for &s in mono.samples() {
        doubled.push(s);
        doubled.push(s);
    }
    let stereo = AudioBuffer::new(44_100, 2, doubled).unwrap();
    let reference = dsm_audio::resample(&stereo, LAB_SAMPLE_RATE).unwrap();
    assert_eq!(lab.output_frames, reference.frames());
    let snr = snr_db(reference.samples(), lab.buffer.samples()).unwrap();
    assert!(snr > 80.0, "fast lab resampler differs too much from reference: {snr} dB");
}

#[test]
fn high_and_low_rate_wav_sources_convert_to_48k_stereo() {
    // 96 kHz mono, 0.5 s: downsampling path of the lab converter.
    let high_frames = 48_000usize;
    let high: Vec<f32> = (0..high_frames)
        .map(|i| (0.5 * (2.0 * std::f32::consts::PI * 1000.0 * i as f32 / 96_000.0).sin()) as f32)
        .collect();
    let high_wav = encode_wav(
        &AudioBuffer::mono(96_000, high).unwrap(),
        SampleFormat::I16,
        WavWriteOptions::with_dither(Dither::None),
    )
    .unwrap();
    let prepared = prepare_wav(&high_wav, LabMode::Bits16).unwrap();
    assert_eq!(prepared.source_sample_rate, 96_000);
    assert_eq!(prepared.output_frames, 24_000);
    assert_eq!(prepared.buffer.channels(), 2);
    assert!(prepared.peak > 0.3, "downsampled sine too quiet: {}", prepared.peak);

    // 8 kHz mono, 0.5 s: upsampling path.
    let low_frames = 4_000usize;
    let low: Vec<f32> = (0..low_frames)
        .map(|i| (0.5 * (2.0 * std::f32::consts::PI * 300.0 * i as f32 / 8_000.0).sin()) as f32)
        .collect();
    let low_wav = encode_wav(
        &AudioBuffer::mono(8_000, low).unwrap(),
        SampleFormat::I16,
        WavWriteOptions::with_dither(Dither::None),
    )
    .unwrap();
    let prepared_low = prepare_wav(&low_wav, LabMode::Bits32).unwrap();
    assert_eq!(prepared_low.source_sample_rate, 8_000);
    assert_eq!(prepared_low.output_frames, 24_000);
    assert!(prepared_low.peak > 0.3);
    assert!(prepared_low.buffer.samples().iter().all(|v| v.is_finite()));
}

/// Hann-windowed single-bin DFT level (dBFS relative to full scale) at `freq`.
fn tone_level_db(buffer: &AudioBuffer, freq: f32, rate: u32) -> f64 {
    let frames = buffer.frames().min((rate / 2) as usize);
    let start = (buffer.frames() - frames) / 2;
    let samples = buffer.samples();
    let channels = buffer.channels() as usize;
    let (mut re, mut im, mut sum_w) = (0.0f64, 0.0f64, 0.0f64);
    for i in 0..frames {
        let w = 0.5 - 0.5 * (2.0 * std::f32::consts::PI * i as f32 / frames as f32).cos();
        let x = samples[(start + i) * channels] as f64 * w as f64;
        let phase = 2.0 * std::f64::consts::PI * freq as f64 * (start + i) as f64 / rate as f64;
        re += x * phase.cos();
        im += x * phase.sin();
        sum_w += w as f64;
    }
    let amp = 2.0 * (re * re + im * im).sqrt() / sum_w.max(1e-12);
    20.0 * amp.max(1e-12).log10()
}

#[test]
fn sixteen_bit_mode_keeps_upper_notes_and_rolls_off_extreme_air() {
    // Regression for alpha.6 feedback: 16-bit lost its upper notes.  Test
    // signal: 440 Hz + upper notes 6 kHz and 10 kHz + extreme air 19/21 kHz.
    // Alpha.7 16-bit is a 32 kHz-class converter (HPF 95 Hz, LP 15 kHz 4th
    // order, ZOH 32 kHz, reconstruction LP 15.5 kHz, I16 + TPDF): upper notes
    // must survive, only extreme >15 kHz air rolls off.
    let mut samples = Vec::with_capacity(48_000);
    for i in 0..48_000usize {
        let t = i as f32 / 48_000.0;
        let v = 0.20 * (2.0 * std::f32::consts::PI * 440.0 * t).sin()
            + 0.24 * (2.0 * std::f32::consts::PI * 6_000.0 * t).sin()
            + 0.20 * (2.0 * std::f32::consts::PI * 10_000.0 * t).sin()
            + 0.26 * (2.0 * std::f32::consts::PI * 19_000.0 * t).sin()
            + 0.22 * (2.0 * std::f32::consts::PI * 21_000.0 * t).sin();
        samples.push(v);
    }
    let wav = encode_wav(
        &AudioBuffer::mono(48_000, samples).unwrap(),
        SampleFormat::I16,
        WavWriteOptions::with_dither(Dither::None),
    )
    .unwrap();
    let full = prepare_wav(&wav, LabMode::Bits32).unwrap();
    let retro = prepare_wav(&wav, LabMode::Bits16).unwrap();
    assert!(full.peak > 0.6, "full-band peak {}", full.peak);
    let level = |freq: f32| {
        (
            tone_level_db(&full.buffer, freq, LAB_SAMPLE_RATE),
            tone_level_db(&retro.buffer, freq, LAB_SAMPLE_RATE),
        )
    };
    let (f440, r440) = level(440.0);
    assert!((f440 - r440).abs() < 1.0, "440 Hz lost: full {f440:.2}, retro {r440:.2} dBFS");
    let (f6k, r6k) = level(6_000.0);
    assert!(
        r6k > f6k - 3.0,
        "6 kHz upper note should stay present: full {f6k:.2}, retro {r6k:.2} dBFS"
    );
    let (f10k, r10k) = level(10_000.0);
    assert!(
        r10k > f10k - 5.0,
        "10 kHz upper note should stay present: full {f10k:.2}, retro {r10k:.2} dBFS"
    );
    let (f19k, r19k) = level(19_000.0);
    let (f21k, r21k) = level(21_000.0);
    assert!(
        r19k < f19k - 10.0,
        "19 kHz extreme air should be attenuated: full {f19k:.2}, retro {r19k:.2} dBFS"
    );
    assert!(
        r21k < f21k - 12.0,
        "21 kHz extreme air should be attenuated: full {f21k:.2}, retro {r21k:.2} dBFS"
    );
}

#[test]
fn file_kind_detection_matches_supported_extensions() {
    assert_eq!(detect_kind("song.wav"), Some(LabSourceKind::Wav));
    assert_eq!(detect_kind("song.MID"), Some(LabSourceKind::Midi));
    assert_eq!(detect_kind("song.midi"), Some(LabSourceKind::Midi));
    assert_eq!(detect_kind("song.mp3"), None);
    assert_eq!(detect_kind("song.ogg"), None);
}
