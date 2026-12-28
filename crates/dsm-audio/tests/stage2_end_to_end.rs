//! Stage-2 end-to-end check: compose SMF → write/read `.mid` → load a sample
//! bank (WAV + manifest) → render/sample synth → limiter → WAV in all four
//! formats → read WAV back and verify.

use std::fs;
use std::path::{Path, PathBuf};

use dsm_audio::{
    encode_wav, read_smf_file, read_wav, read_wav_file, render_smf_to_wav, render_smf_with_stats,
    write_smf_file, Adsr, AudioBuffer, ChannelMessage, Dither, InstrumentBank, Limiter,
    RenderOptions, SampleBank, SampleFormat, SampleInstrument, Smf, SmfEvent, SmfTrack, TrackEvent,
    WavWriteOptions,
};

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let path = std::env::temp_dir().join(format!(
            "dsm-audio-stage2-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }
    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn ev(tick: u64, message: ChannelMessage) -> TrackEvent {
    TrackEvent::new(tick, SmfEvent::Channel(message))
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

fn u16_be_at(bytes: &[u8], offset: usize) -> u16 {
    u16::from_be_bytes([bytes[offset], bytes[offset + 1]])
}

fn u32_be_at(bytes: &[u8], offset: usize) -> u32 {
    u32::from_be_bytes([
        bytes[offset],
        bytes[offset + 1],
        bytes[offset + 2],
        bytes[offset + 3],
    ])
}

/// A short original decaying pluck used as a sample instrument.
fn pluck_wav() -> AudioBuffer {
    let rate = 44_100_u32;
    let frames = 441; // 10 ms
    let samples = (0..frames)
        .map(|i| {
            let t = i as f64 / rate as f64;
            let env = (1.0 - i as f64 / frames as f64).powi(2);
            (0.7 * env * (2.0 * std::f64::consts::PI * 440.0 * t).sin()) as f32
        })
        .collect();
    AudioBuffer::mono(rate, samples).unwrap()
}

#[test]
fn stage2_full_pipeline_with_sample_bank_files() {
    let dir = TempDir::new("pipeline");

    // Original WAV sample + manifest in a real folder; loaded through the file API.
    let pluck = pluck_wav();
    let pluck_path = dir.path().join("pluck.wav");
    fs::write(
        &pluck_path,
        encode_wav(&pluck, SampleFormat::I16, WavWriteOptions::default()).unwrap(),
    )
    .unwrap();
    let manifest_path = dir.path().join("bank.txt");
    fs::write(
        &manifest_path,
        "# original stage-2 test bank\n\
         program = 0\n\
         sample = pluck.wav\n\
         root = 69\n\
         loop_start = 50\n\
         loop_end = 400\n\
         attack = 0.0\n\
         decay = 0.0\n\
         sustain = 1.0\n\
         release = 0.0\n\
         gain = 1.0\n\
         pan = 0.0\n",
    )
    .unwrap();
    let samples = SampleBank::load_manifest(&manifest_path).unwrap();
    assert_eq!(samples.len(), 1);
    assert_eq!(samples.get(0).unwrap().sample.sample_rate(), 44_100);
    let mut bank = InstrumentBank::default();
    bank.set_sample_bank(samples);
    // Also register a custom built-in preset on program 33 (bass) for channel 1.
    let sine = dsm_audio::SynthPreset::new(
        dsm_audio::Waveform::Sine,
        Adsr::new(0.0, 0.0, 1.0, 0.0).unwrap(),
        0.8,
        0.0,
    )
    .unwrap();
    bank.set_program(33, sine).unwrap();

    // Format 1 piece: conductor, sample channel (program 0), synth channel (program 33).
    let mut smf = Smf::new(1, 480).unwrap();
    smf.tracks.push(SmfTrack {
        events: vec![
            TrackEvent::new(
                0,
                SmfEvent::Tempo {
                    microseconds_per_quarter: 500_000,
                },
            ),
            TrackEvent::new(
                480,
                SmfEvent::Tempo {
                    microseconds_per_quarter: 600_000, // slower after tick 480
                },
            ),
        ],
    });
    smf.tracks.push(SmfTrack {
        events: vec![
            ev(
                0,
                ChannelMessage::ProgramChange {
                    channel: 0,
                    program: 0,
                },
            ),
            ev(
                0,
                ChannelMessage::ControlChange {
                    channel: 0,
                    controller: 10,
                    value: 40,
                },
            ),
            ev(
                0,
                ChannelMessage::NoteOn {
                    channel: 0,
                    key: 69,
                    velocity: 110,
                },
            ),
            ev(
                240,
                ChannelMessage::NoteOff {
                    channel: 0,
                    key: 69,
                    velocity: 0,
                },
            ),
            ev(
                480,
                ChannelMessage::NoteOn {
                    channel: 0,
                    key: 81, // octave above root -> 2x sample rate
                    velocity: 100,
                },
            ),
            ev(
                720,
                ChannelMessage::NoteOff {
                    channel: 0,
                    key: 81,
                    velocity: 0,
                },
            ),
        ],
    });
    smf.tracks.push(SmfTrack {
        events: vec![
            ev(
                0,
                ChannelMessage::ProgramChange {
                    channel: 1,
                    program: 33,
                },
            ),
            ev(
                0,
                ChannelMessage::NoteOn {
                    channel: 1,
                    key: 45,
                    velocity: 100,
                },
            ),
            ev(
                960,
                ChannelMessage::NoteOff {
                    channel: 1,
                    key: 45,
                    velocity: 0,
                },
            ),
        ],
    });

    // Create the MIDI file on disk, read it back, require full equality.
    let midi_path = dir.path().join("piece.mid");
    write_smf_file(&midi_path, &smf).unwrap();
    let raw_midi = fs::read(&midi_path).unwrap();
    assert_eq!(&raw_midi[0..4], b"MThd");
    assert_eq!(u32_be_at(&raw_midi, 4), 6); // SMF chunk words are big-endian
    assert_eq!(u16_be_at(&raw_midi, 8), 1); // format 1
    assert_eq!(u16_be_at(&raw_midi, 10), 3); // three tracks
    assert_eq!(u16_be_at(&raw_midi, 12), 480);
    let parsed = read_smf_file(&midi_path).unwrap();
    assert_eq!(parsed, smf);

    let options = RenderOptions {
        sample_rate: 16_000,
        max_voices: 24,
        tail_seconds: 0.25,
        gain: 1.0,
        ..RenderOptions::default()
    };

    // Independently build the expected bank of the renderer with an in-memory
    // sample instrument and compare with the manifest-loaded bank.
    let in_memory_instrument = SampleInstrument::new(
        read_wav_file(&pluck_path).unwrap(),
        69,
    )
    .unwrap()
    .with_loop(50, 400)
    .unwrap()
    .with_adsr(Adsr::new(0.0, 0.0, 1.0, 0.0).unwrap())
    .unwrap();
    let pluck_roundtrip = read_wav(fs::read(&pluck_path).unwrap().as_slice()).unwrap();
    let mut reference_bank = InstrumentBank::default();
    reference_bank
        .set_sample(0, in_memory_instrument)
        .unwrap();
    reference_bank.set_program(33, sine).unwrap();
    let (reference, _) = render_smf_with_stats(&parsed, &reference_bank, &options).unwrap();

    let (raw, stats) = render_smf_with_stats(&parsed, &bank, &options).unwrap();
    assert_eq!(stats.notes_started, 3);
    assert_eq!(stats.voices_stolen, 0);
    assert_eq!(stats.peak_active_voices, 2);
    assert_eq!(raw, reference);
    assert_eq!(raw.channels(), 2);
    assert_eq!(raw.sample_rate(), 16_000);

    // 480 ticks at 120 BPM = 0.5 s = 8000 frames; 240 ticks at 100 BPM = 0.3 s = 4800 frames.
    // Last channel event tick 960 => 0.5 s + 0.6 s = 1.1 s = 17600 frames + 0.25 s tail (4000).
    assert_eq!(raw.frames(), 17_600 + 4_000);
    assert!(raw.peak() > 0.01);

    // Sample must differ from a bank without the override (proves it was used).
    let (default_bank_out, _) = render_smf_with_stats(&parsed, &InstrumentBank::default(), &options).unwrap();
    assert_ne!(raw, default_bank_out);

    // Limiter + WAV in every format, deterministic, bounded and readable.
    let limiter = Limiter::new(0.92, 5.0, 70.0).unwrap();
    for format in SampleFormat::ALL {
        let wav = render_smf_to_wav(&parsed, &bank, &options, format, &limiter, Dither::None).unwrap();
        let wav_again = render_smf_to_wav(&parsed, &bank, &options, format, &limiter, Dither::None).unwrap();
        assert_eq!(wav, wav_again, "{format:?} export must be deterministic");
        assert_eq!(&wav[0..4], b"RIFF");
        assert_eq!(&wav[8..12], b"WAVE");
        assert_eq!(u16_at(&wav, 20), format.wav_format_tag());
        assert_eq!(u16_at(&wav, 22), 2);
        assert_eq!(u32_at(&wav, 24), 16_000);
        let expected_data = raw.frames() * 2 * format.bytes_per_sample();
        assert_eq!(u32_at(&wav, 40) as usize, expected_data);
        assert_eq!(u32_at(&wav, 4) as usize + 8, wav.len());

        let decoded = read_wav(wav.as_slice()).unwrap();
        assert_eq!(decoded.sample_rate(), 16_000);
        assert_eq!(decoded.channels(), 2);
        assert_eq!(decoded.frames(), raw.frames());
        assert!(decoded.peak() > 0.05, "rendered audio is suspiciously quiet");
        let leeway = match format {
            SampleFormat::U8 => 0.5 / 127.0 + 1e-5,
            SampleFormat::I16 => 0.5 / 32_767.0 + 1e-5,
            SampleFormat::I32 => 0.5 / 2_147_483_647.0 + 1e-5,
            SampleFormat::F32 => 1e-5,
        };
        assert!(decoded.peak() <= 0.92 + leeway, "{format:?} peak {}", decoded.peak());

        // Write and re-read the WAV file from disk for the 16-bit variant.
        if format == SampleFormat::I16 {
            let wav_path = dir.path().join("out16.wav");
            fs::write(&wav_path, &wav).unwrap();
            let from_disk = read_wav_file(&wav_path).unwrap();
            assert_eq!(from_disk, decoded);
        }
    }

    // 16-bit dithered exports are deterministic for a fixed seed.
    let a = render_smf_to_wav(
        &parsed,
        &bank,
        &options,
        SampleFormat::I16,
        &limiter,
        Dither::Tpdf { seed: 42 },
    )
    .unwrap();
    let b = render_smf_to_wav(
        &parsed,
        &bank,
        &options,
        SampleFormat::I16,
        &limiter,
        Dither::Tpdf { seed: 42 },
    )
    .unwrap();
    assert_eq!(a, b);
    // Reference render uses the same decoded pluck sample as the manifest path.
    assert_eq!(pluck_roundtrip.sample_rate(), pluck.sample_rate());
    assert!(pluck_roundtrip.frames() == pluck.frames());
}
