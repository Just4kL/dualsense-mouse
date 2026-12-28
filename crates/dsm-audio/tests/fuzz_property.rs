//! Deterministic fuzz and property tests for untrusted inputs and DSP
//! invariants (v0.2.0-alpha.1, TST-01).
//!
//! No external fuzzers or dev-dependencies are required: each test uses a
//! fixed-seed xorshift PRNG, so failures are reproducible. The suite is part of
//! the normal `cargo test` run (debug and release) and is therefore also
//! covered by the QA harness.

use std::io::Cursor;

use dsm_audio::electronika::{render_beeps, BeeperPattern, ElectronikaOptions};
use dsm_audio::ps1_spu;
use dsm_audio::quality::{snr_db, true_peak_4x};
use dsm_audio::spu::adpcm::encode_adpcm_blocks;
use dsm_audio::spu::{
    decode_block, AdpcmState, SpuSample, BLOCK_BYTES, FLAG_END, SAMPLES_PER_BLOCK,
};
use dsm_audio::{
    encode_wav, parse_smf_with_limits, read_wav_with_options, resample, write_smf, AudioBuffer,
    ChannelMessage, Dither, Limiter, MixTrack, SampleFormat, Smf, SmfEvent, SmfLimits, SmfTrack,
    TrackEvent, WavReadOptions, WavWriteOptions, mix_tracks,
};

struct Rng {
    state: u64,
}

impl Rng {
    fn new(seed: u64) -> Self {
        Self {
            state: seed ^ 0x9E37_79B9_7F4A_7C15,
        }
    }

    fn next_u64(&mut self) -> u64 {
        let mut x = self.state;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.state = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn below(&mut self, bound: usize) -> usize {
        debug_assert!(bound > 0);
        (self.next_u64() % bound as u64) as usize
    }

    fn byte(&mut self) -> u8 {
        (self.next_u64() >> 32) as u8
    }

    fn bytes(&mut self, len: usize) -> Vec<u8> {
        (0..len).map(|_| self.byte()).collect()
    }

    /// Uniform value in `[-1.0, 1.0]`.
    fn signed_unit(&mut self) -> f32 {
        let unit = (self.next_u64() >> 40) as f32 / (1u32 << 24) as f32;
        unit * 2.0 - 1.0
    }

    /// Uniform value in `[0.0, 1.0)`.
    fn unit(&mut self) -> f32 {
        (self.next_u64() >> 40) as f32 / (1u32 << 24) as f32
    }
}

fn random_audio_buffer(rng: &mut Rng, rate: u32, channels: u16, frames: usize, scale: f32) -> AudioBuffer {
    let mut samples = Vec::with_capacity(frames * channels as usize);
    for _ in 0..frames * channels as usize {
        samples.push(rng.signed_unit() * scale);
    }
    AudioBuffer::new(rate, channels, samples).unwrap()
}

fn mutate(bytes: &[u8], rng: &mut Rng, max_mutations: usize) -> Vec<u8> {
    let mut mutated = bytes.to_vec();
    if mutated.is_empty() {
        return mutated;
    }
    let count = 1 + rng.below(max_mutations);
    for _ in 0..count {
        let index = rng.below(mutated.len());
        mutated[index] ^= rng.byte().max(1);
    }
    mutated
}

#[test]
fn fuzz_wav_reader_never_panics_on_random_or_mutated_bytes() {
    let mut rng = Rng::new(0x5741_5646_555A_5A01);
    let options = WavReadOptions::with_max_data_bytes(16_384);
    let mut accepted = 0_usize;

    for iteration in 0..1200 {
        // Pure random input.
        let len = rng.below(320);
        let random = rng.bytes(len);
        if let Ok(buffer) = read_wav_with_options(Cursor::new(&random), options) {
            assert!(buffer.sample_rate() > 0);
            assert!((1..=2).contains(&buffer.channels()));
            assert_eq!(buffer.samples().len(), buffer.frames() * buffer.channels() as usize);
            assert!(buffer.samples().iter().all(|v| v.is_finite()));
            accepted += 1;
        }
        // Mutations of valid files (including header/format/chunk-size fields).
        if iteration % 2 == 0 {
            let frames = rng.below(24);
            let channels = if rng.below(2) == 0 { 1 } else { 2 };
            let format = SampleFormat::ALL[rng.below(SampleFormat::ALL.len())];
            let buffer = random_audio_buffer(&mut rng, 48_000, channels, frames, 0.9);
            let wav = encode_wav(&buffer, format, WavWriteOptions::default()).unwrap();
            let damaged = mutate(&wav, &mut rng, 5);
            if let Ok(decoded) = read_wav_with_options(Cursor::new(&damaged), options) {
                assert!(decoded.sample_rate() > 0);
                assert!((1..=2).contains(&decoded.channels()));
                assert!(decoded.samples().iter().all(|v| v.is_finite()));
                accepted += 1;
            }
        }
    }
    // The reader rejects most garbage; it should still accept at least some
    // mutated-but-valid files, proving the fuzzer reaches successful parses.
    assert!(accepted > 0, "fuzzing did not produce any accepted WAV input");
}

#[test]
fn wav_roundtrip_property_holds_across_formats_rates_and_dither() {
    let mut rng = Rng::new(0x5741_565F_5052_4F50);
    for _ in 0..160 {
        let rate = [8_000_u32, 11_025, 44_100, 48_000, 96_000][rng.below(5)];
        let channels = if rng.below(2) == 0 { 1 } else { 2 };
        let frames = rng.below(160);
        let format = SampleFormat::ALL[rng.below(SampleFormat::ALL.len())];
        let dither = if rng.below(2) == 0 {
            Dither::None
        } else {
            Dither::Tpdf { seed: rng.next_u64() }
        };
        let buffer = random_audio_buffer(&mut rng, rate, channels, frames, 0.95);
        let wav = encode_wav(&buffer, format, WavWriteOptions { dither }).unwrap();
        let decoded = read_wav_with_options(Cursor::new(&wav), WavReadOptions::with_max_data_bytes(1 << 20))
            .unwrap();
        assert_eq!(decoded.sample_rate(), rate);
        assert_eq!(decoded.channels(), channels);
        assert_eq!(decoded.frames(), frames);
        let tolerance = match format {
            SampleFormat::U8 => 1.5 / 127.0 + 1e-6,
            SampleFormat::I16 => 1.5 / 32_767.0 + 1e-6,
            SampleFormat::I32 => 1e-6,
            SampleFormat::F32 => 0.0,
        };
        for (&original, &actual) in buffer.samples().iter().zip(decoded.samples()) {
            assert!(
                (original - actual).abs() <= tolerance,
                "{format:?} {rate} Hz {channels}ch {dither:?}: {original} -> {actual}"
            );
        }
    }
}

fn sample_smf(events: Vec<TrackEvent>) -> Smf {
    let mut smf = Smf::new(0, 480).unwrap();
    smf.tracks.push(SmfTrack { events });
    smf
}

#[test]
fn fuzz_smf_parser_never_panics_on_random_or_mutated_bytes() {
    let mut rng = Rng::new(0x534D_465F_4655_5A5A);
    let limits = SmfLimits {
        max_tracks: 16,
        max_events: 20_000,
    };
    let mut accepted = 0_usize;

    // A small valid file used as a mutation seed.
    let seed_smf = sample_smf(vec![
        TrackEvent::new(0, SmfEvent::Tempo { microseconds_per_quarter: 500_000 }),
        TrackEvent::new(
            0,
            SmfEvent::Channel(ChannelMessage::ProgramChange { channel: 0, program: 5 }),
        ),
        TrackEvent::new(
            0,
            SmfEvent::Channel(ChannelMessage::NoteOn { channel: 0, key: 60, velocity: 100 }),
        ),
        TrackEvent::new(
            240,
            SmfEvent::Channel(ChannelMessage::NoteOff { channel: 0, key: 60, velocity: 0 }),
        ),
    ]);
    let seed_bytes = write_smf(&seed_smf).unwrap();

    for iteration in 0..900 {
        let len = rng.below(400);
        let random = rng.bytes(len);
        let parsed = parse_smf_with_limits(&random, limits);
        if let Ok(smf) = &parsed {
            assert!(smf.ppqn > 0);
            assert!(smf.tracks.len() <= limits.max_tracks);
            let _ = smf.end_tick();
            let _ = smf.channel_events();
            let _ = smf.tempo_map();
            accepted += 1;
        }

        // Mutate the valid file more often than random blobs: this explores
        // deep parser branches (VLQ lengths, track chunks, running status).
        let damaged = if iteration % 3 == 0 {
            let len = rng.below(64);
            rng.bytes(len)
        } else {
            mutate(&seed_bytes, &mut rng, 4)
        };
        if let Ok(smf) = parse_smf_with_limits(&damaged, limits) {
            assert!(smf.ppqn > 0);
            assert!(smf.tracks.len() <= limits.max_tracks);
            let _ = smf.channel_messages_validated();
            let _ = smf.tempo_map();
            accepted += 1;
        }
    }
    assert!(accepted > 0, "fuzzing did not produce any accepted SMF input");
}

trait SmfExt {
    fn channel_messages_validated(&self) -> bool;
}

impl SmfExt for Smf {
    fn channel_messages_validated(&self) -> bool {
        self.channel_events()
            .iter()
            .all(|event| event.message.validate().is_ok())
    }
}

#[test]
fn adpcm_decode_and_encode_properties_hold_for_random_input() {
    let mut rng = Rng::new(0x4144_5043_4D5F_5052);

    // Any 16-byte pattern decodes without panicking and reports a valid filter.
    for _ in 0..600 {
        let bytes = rng.bytes(BLOCK_BYTES);
        let block: [u8; BLOCK_BYTES] = bytes.as_slice().try_into().unwrap();
        let mut state = AdpcmState {
            prev1: (rng.next_u64() & 0xFFFF) as i16,
            prev2: (rng.next_u64() & 0xFFFF) as i16,
        };
        let mut out = [0_i16; SAMPLES_PER_BLOCK];
        let header = decode_block(&block, &mut state, &mut out);
        assert!(header.filter <= 4);
        assert_eq!(header.shift, block[0] & 0x0F);
        assert_eq!(header.flags, block[1]);
        assert!(header.is_end() == (block[1] & FLAG_END != 0));
    }

    // Encoded length/flag rules and deterministic output for arbitrary samples.
    for _ in 0..40 {
        let len = 1 + rng.below(220);
        let samples: Vec<i16> = (0..len).map(|_| (rng.next_u64() & 0xFFFF) as i16).collect();
        let blocks = samples.len().div_ceil(SAMPLES_PER_BLOCK);
        let encoded = dsm_audio::spu::adpcm::encode_adpcm(&samples);
        assert_eq!(encoded.len(), blocks * BLOCK_BYTES);
        assert_eq!(encoded, dsm_audio::spu::adpcm::encode_adpcm(&samples));
        let flags = vec![FLAG_END; blocks + 1];
        assert!(encode_adpcm_blocks(&samples, &flags).is_err());
        let good_flags = vec![FLAG_END; blocks];
        assert!(encode_adpcm_blocks(&samples, &good_flags).is_ok());
        // Empty sample -> empty encoding.
        assert!(dsm_audio::spu::adpcm::encode_adpcm(&[]).is_empty());
    }

    // Smooth sine waves across the band keep a healthy SNR (> 20 dB).
    for _ in 0..24 {
        let rate = 44_100.0_f64;
        let frequency = 120.0 + rng.unit() as f64 * 2_500.0;
        let amplitude = 0.2 + rng.unit() as f64 * 0.7;
        let frames = 600 + rng.below(1_400);
        let pcm: Vec<i16> = (0..frames)
            .map(|n| {
                let t = n as f64 / rate;
                ((amplitude * (2.0 * std::f64::consts::PI * frequency * t).sin()) * 32_767.0).round()
                    as i16
            })
            .collect();
        let encoded = SpuSample::from_i16(&pcm, 69, false).unwrap();
        let mut state = AdpcmState::default();
        let mut decoded = Vec::with_capacity(encoded.decoded_frames());
        for chunk in encoded.data().chunks_exact(BLOCK_BYTES) {
            let block: [u8; BLOCK_BYTES] = chunk.try_into().unwrap();
            let mut out = [0_i16; SAMPLES_PER_BLOCK];
            decode_block(&block, &mut state, &mut out);
            decoded.extend_from_slice(&out);
        }
        let reference: Vec<f32> = pcm.iter().map(|&v| v as f32 / 32_768.0).collect();
        let test: Vec<f32> = decoded[..pcm.len()].iter().map(|&v| v as f32 / 32_768.0).collect();
        let snr = snr_db(&reference, &test).expect("sine is non-silent");
        assert!(
            snr >= 20.0,
            "ADPCM SNR {snr:.2} dB at {frequency:.1} Hz, amplitude {amplitude:.2}, {frames} frames"
        );
    }
}

#[test]
fn fuzz_electronika_pattern_parser_never_panics() {
    let mut rng = Rng::new(0x454C_454B_5452_4F4E);
    let seed = "\
name = seed pattern
repeat = 2
880 100 40
0 60
1318.51 80 20
";
    let mut accepted = 0_usize;
    let mut rendered = 0_usize;
    let alphabet: &[u8] = b"0123456789.,-=# \t\n\rnameREPEATfrequencyxyz";
    for iteration in 0..900 {
        let text: String = if iteration % 2 == 0 {
            // Random structured-ish ASCII noise: parser must never panic.
            let len = rng.below(160);
            (0..len)
                .map(|_| alphabet[rng.below(alphabet.len())] as char)
                .collect()
        } else {
            // Mutations of a valid pattern.
            let mut bytes = seed.as_bytes().to_vec();
            let mutations = 1 + rng.below(6);
            for _ in 0..mutations {
                if bytes.is_empty() {
                    break;
                }
                let index = rng.below(bytes.len());
                bytes[index] = alphabet[rng.below(alphabet.len())];
            }
            String::from_utf8_lossy(&bytes).into_owned()
        };
        if let Ok(pattern) = BeeperPattern::parse(&text) {
            pattern.validate().expect("parsed pattern must validate");
            accepted += 1;
            // Render only short accepted patterns to keep the fuzz test fast.
            if pattern.total_duration_ms() <= 5_000.0 && rendered < 40 {
                let options = ElectronikaOptions {
                    sample_rate: 8_000,
                    tail_ms: 10.0,
                    gain: 0.5,
                    ..ElectronikaOptions::default()
                };
                let buffer = render_beeps(&pattern, &options).expect("valid pattern renders");
                assert!(buffer.samples().iter().all(|v| v.is_finite() && v.abs() <= 1.0));
                rendered += 1;
            }
        }
    }
    assert!(accepted > 0, "fuzzing did not produce any accepted pattern");
    assert!(rendered > 0, "fuzzing did not render any short accepted pattern");
}

#[test]
fn resample_mixer_and_limiter_properties_hold_for_random_parameters() {
    let mut rng = Rng::new(0x5052_4F50_4552_5459);
    let rates = [8_000_u32, 11_025, 22_050, 44_100, 48_000, 96_000];

    // Resampler: length rule, finite output, constants preserved, empty stays empty.
    for _ in 0..80 {
        let source_rate = rates[rng.below(rates.len())];
        let target_rate = rates[rng.below(rates.len())];
        let channels = if rng.below(2) == 0 { 1 } else { 2 };
        let frames = rng.below(90);
        let buffer = random_audio_buffer(&mut rng, source_rate, channels, frames, 0.9);
        let out = resample(&buffer, target_rate).unwrap();
        let expected_frames = if frames == 0 {
            0
        } else {
            (frames * target_rate as usize).div_ceil(source_rate as usize)
        };
        assert_eq!(out.sample_rate(), target_rate);
        assert_eq!(out.channels(), channels);
        assert_eq!(out.frames(), expected_frames);
        assert!(out.samples().iter().all(|v| v.is_finite()));

        let constant = AudioBuffer::new(source_rate, channels, vec![0.5_f32; frames * channels as usize]).unwrap();
        let constant_out = resample(&constant, target_rate).unwrap();
        assert!(
            constant_out.samples().iter().all(|v| (v - 0.5).abs() < 2e-3),
            "constant signal changed by resampling {source_rate} -> {target_rate}"
        );
    }

    // Mixer: output format, timeline length, finite sums, no panic on empty/odd inputs.
    for _ in 0..50 {
        let mix_rate = rates[rng.below(rates.len())];
        let mix_channels = if rng.below(2) == 0 { 1 } else { 2 };
        let track_count = rng.below(4);
        let buffers: Vec<AudioBuffer> = (0..track_count)
            .map(|_| {
                let rate = rates[rng.below(rates.len())];
                let channels = if rng.below(2) == 0 { 1 } else { 2 };
                let frames = rng.below(30);
                random_audio_buffer(&mut rng, rate, channels, frames, 0.8)
            })
            .collect();
        let tracks: Vec<MixTrack<'_>> = buffers
            .iter()
            .map(|buffer| {
                MixTrack::new(buffer)
                    .with_start_frame(rng.below(12) as u64)
                    .with_gain(rng.signed_unit() * 1.5)
                    .with_pan(rng.signed_unit())
            })
            .collect();
        let mixed = mix_tracks(mix_rate, mix_channels, &tracks).unwrap();
        assert_eq!(mixed.sample_rate(), mix_rate);
        assert_eq!(mixed.channels(), mix_channels);
        assert!(mixed.samples().iter().all(|v| v.is_finite()));
        let max_end = buffers
            .iter()
            .zip(&tracks)
            .map(|(buffer, track)| {
                let frames = if buffer.frames() == 0 {
                    0
                } else {
                    (buffer.frames() * mix_rate as usize).div_ceil(buffer.sample_rate() as usize)
                };
                track.start_frame as usize + frames
            })
            .max()
            .unwrap_or(0);
        assert_eq!(mixed.frames(), max_end);
        // Empty track list means empty output.
        assert!(mix_tracks(mix_rate, mix_channels, &[]).unwrap().is_empty());
    }

    // Limiter: never exceeds its ceiling (sample or true-peak in true-peak mode).
    for _ in 0..50 {
        let rate = [1_000_u32, 8_000, 44_100, 48_000][rng.below(4)];
        let channels = if rng.below(2) == 0 { 1 } else { 2 };
        let frames = rng.below(260);
        let buffer = random_audio_buffer(&mut rng, rate, channels, frames, 2.5);
        let ceiling = 0.05 + rng.unit() * 0.95;
        let lookahead_ms = [0.0_f32, 0.5, 2.0, 5.0, 20.0][rng.below(5)];
        let release_ms = [0.0_f32, 5.0, 50.0][rng.below(3)];
        let gain = 0.1 + rng.unit() * 3.0;
        let true_peak = rng.below(2) == 0;
        let limiter = Limiter::new(ceiling, lookahead_ms, release_ms)
            .unwrap()
            .with_true_peak(true_peak);
        let out = limiter.process(&buffer, gain).unwrap();
        assert_eq!(out.frames(), frames);
        assert_eq!(out.channels(), channels);
        assert_eq!(out.sample_rate(), rate);
        assert!(out.samples().iter().all(|v| v.is_finite()));
        assert!(
            out.peak() <= ceiling + 1e-5,
            "sample peak {} > ceiling {ceiling} (rate {rate}, frames {frames}, gain {gain}, true_peak {true_peak})",
            out.peak()
        );
        if true_peak {
            let tp = true_peak_4x(&out);
            assert!(
                tp <= ceiling + 1e-3,
                "true peak {tp} > ceiling {ceiling} (rate {rate}, frames {frames}, gain {gain})"
            );
        }
        // Determinism: the same call produces identical samples.
        let again = limiter.process(&buffer, gain).unwrap();
        assert_eq!(out, again);
    }
}

#[test]
fn ps1_spu_fuzz_random_registers_ram_and_reverb_never_panics() {
    use ps1_spu::*;

    let mut rng = Rng::new(0x5053_5031);
    // 1. Arbitrary 16-byte blocks through the clean-room ADPCM decoder.
    let mut out = [0i16; SAMPLES_PER_BLOCK];
    for _ in 0..400 {
        let mut block = [0u8; BLOCK_BYTES];
        for b in &mut block {
            *b = rng.byte();
        }
        let start1 = rng.byte() as i8 as i16;
        let start2 = rng.byte() as i8 as i16;
        let mut prev1 = start1;
        let mut prev2 = start2;
        let header = decode_block(&block, &mut prev1, &mut prev2, &mut out);
        let mut out_again = [0i16; SAMPLES_PER_BLOCK];
        let mut again1 = start1;
        let mut again2 = start2;
        let header_again = decode_block(&block, &mut again1, &mut again2, &mut out_again);
        assert_eq!(header, header_again);
        assert_eq!(out, out_again);
        assert_eq!((prev1, prev2), (again1, again2));
        assert!(header.shift <= 12);
        assert!(header.filter <= 4);
    }

    // 2. Random register traffic + arbitrary sample RAM on two identical
    //    instances: both must never panic and stay bit-identical.
    let mut a = Ps1Spu::new();
    let mut b = Ps1Spu::new();
    let ram = rng.bytes(8192);
    a.load_ram_bytes(0x2000, &ram);
    b.load_ram_bytes(0x2000, &ram);
    // Make sure some valid-looking pointed data exists at low sample RAM too.
    let ram2 = rng.bytes(4096);
    a.load_ram_bytes(0x1000, &ram2);
    b.load_ram_bytes(0x1000, &ram2);

    let voice_offsets = [
        VOICE_VOLL,
        VOICE_VOLR,
        VOICE_PITCH,
        VOICE_SSA,
        VOICE_ADSR1,
        VOICE_ADSR2,
        VOICE_ENVX,
        VOICE_LSAX,
    ];
    let globals = [
        MVOLL,
        MVOLR,
        EVOLL,
        EVOLR,
        KON0,
        KON1,
        KOF0,
        KOF1,
        PMON0,
        PMON1,
        NON0,
        NON1,
        EON0,
        EON1,
        ENDX0,
        ENDX1,
        ESA,
        IRQA,
        TSA,
        DATA,
        ATTR,
        RAM_CTRL,
        AVOLL,
        AVOLR,
        BVOLL,
        BVOLR,
    ];
    for _ in 0..5000 {
        let count = 1 + rng.below(4);
        for _ in 0..count {
            let address = match rng.below(10) {
                0..=5 => {
                    let voice = rng.below(24);
                    let offset = voice_offsets[rng.below(voice_offsets.len())];
                    voice_address(voice, offset)
                }
                6..=7 => globals[rng.below(globals.len())],
                8 => REVERB_BASE + (rng.below(32) as u32) * 2,
                _ => {
                    // Also hit internal/unknown register slots.
                    REGISTER_BASE + (rng.below(512) as u32) * 2
                }
            };
            let value = rng.next_u64() as u16;
            a.write16(address, value);
            b.write16(address, value);
        }
        // Exercise the read path on random addresses too.
        let probe = if rng.below(2) == 0 {
            voice_address(rng.below(24), voice_offsets[rng.below(voice_offsets.len())])
        } else {
            globals[rng.below(globals.len())]
        };
        assert_eq!(a.read16(probe), b.read16(probe));
        let _ = a.read32(probe);
        let fa = a.step_frame();
        let fb = b.step_frame();
        assert_eq!(fa, fb, "spu outputs diverged on random traffic");
        // Occasionally mirror a random RAM byte through the loader in both.
        if rng.below(16) == 0 {
            let addr = 0x1000 + rng.below(0x7000) as u32;
            let value = rng.byte();
            a.load_ram_bytes(addr, &[value]);
            b.load_ram_bytes(addr, &[value]);
        }
    }
    assert_eq!(a.stats(), b.stats());
    assert_eq!(a.stats().frames, 5000);

    // 3. Every documented reverb preset runs without panics both dry and wet.
    for preset in ReverbPreset::ALL {
        let mut spu = Ps1Spu::new();
        // Put a real looped ADPCM block at 0x1000 and start one voice.
        let mut block = [0u8; 16];
        block[0] = 0x0C;
        block[1] = FLAG_LOOP_START | FLAG_LOOP_END | FLAG_LOOP_REPEAT;
        for byte in &mut block[2..] {
            *byte = 0x11;
        }
        spu.load_ram_bytes(0x1000, &block);
        spu.configure_reverb_preset(preset);
        spu.write16(EON0, 0x0001);
        spu.write16(EVOLL, 0x7FFF);
        spu.write16(EVOLR, 0x7FFF);
        spu.write16(ATTR, 0xC000 | 0x0080);
        spu.write16(voice_address(0, VOICE_SSA), 0x1000 >> 3);
        spu.write16(voice_address(0, VOICE_PITCH), 0x1000);
        spu.write16(voice_address(0, VOICE_VOLL), 0x3FFF);
        spu.write16(voice_address(0, VOICE_VOLR), 0x3FFF);
        spu.write16(voice_address(0, VOICE_ADSR1), 0x0000);
        spu.write16(voice_address(0, VOICE_ADSR2), 0x001F);
        spu.write16(MVOLL, 0x3FFF);
        spu.write16(MVOLR, 0x3FFF);
        spu.write16(KON0, 0x0001);
        for _ in 0..512 {
            let (l, r) = spu.step_frame();
            let _ = (l, r);
        }
        let esa = preset.esa() as u32;
        let buf = spu.reverb_buffer_address();
        assert!(buf >= (esa << 3), "reverb pointer below ESA for {:?}", preset);
        assert!(buf < 0x80000, "reverb pointer out of RAM for {:?}", preset);
    }
}
