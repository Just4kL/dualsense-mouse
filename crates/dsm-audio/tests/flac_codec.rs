//! FLAC codec integration tests: reference libFLAC fixtures, lossless
//! round-trips across depths/rates/block sizes, edge cases and corruption
//! handling.

use std::path::PathBuf;

use dsm_audio::flac::{
    decode_flac, decode_flac_file, decode_flac_file_with_options, decode_flac_with_options,
    encode_flac, encode_flac_pcm, encode_flac_with_options, is_flac, read_flac_info,
    FlacDecodeOptions, FlacEncodeOptions, DEFAULT_FLAC_BITS_PER_SAMPLE, DEFAULT_FLAC_BLOCK_SIZE,
};
use dsm_audio::AudioBuffer;

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("data")
        .join("flac")
        .join(name)
}

fn read_fixture(name: &str) -> Vec<u8> {
    std::fs::read(fixture(name)).unwrap_or_else(|e| panic!("cannot read fixture {name}: {e}"))
}

/// Reads the `data` chunk of a PCM WAV fixture and maps samples with the
/// FLAC/full-scale convention: I16 → raw / 32768, U8 → (raw − 128) / 128.
fn read_source_pcm(name: &str) -> Vec<f32> {
    let bytes = read_fixture(name);
    assert_eq!(&bytes[0..4], b"RIFF");
    assert_eq!(&bytes[8..12], b"WAVE");
    let mut pos = 12_usize;
    let mut format = 0_u16;
    let mut bits = 0_u16;
    while pos + 8 <= bytes.len() {
        let id = &bytes[pos..pos + 4];
        let len = u32::from_le_bytes([
            bytes[pos + 4],
            bytes[pos + 5],
            bytes[pos + 6],
            bytes[pos + 7],
        ]) as usize;
        let body = &bytes[pos + 8..pos + 8 + len];
        if id == b"fmt " {
            format = u16::from_le_bytes([body[0], body[1]]);
            bits = u16::from_le_bytes([body[14], body[15]]);
        } else if id == b"data" {
            assert_eq!(format, 1, "PCM fixture expected");
            return match bits {
                16 => body
                    .chunks_exact(2)
                    .map(|c| i16::from_le_bytes([c[0], c[1]]) as f32 / 32_768.0)
                    .collect(),
                8 => body
                    .iter()
                    .map(|&b| (b as f32 - 128.0) / 128.0)
                    .collect(),
                other => panic!("unexpected fixture bit depth {other}"),
            };
        }
        pos += 8 + len + (len & 1);
    }
    panic!("no data chunk in {name}");
}

fn lcg(state: &mut u64) -> f32 {
    *state = state
        .wrapping_mul(6364136223846793005)
        .wrapping_add(1442695040888963407);
    (((*state >> 33) & 0xFFFFFF) as f32 / 8_388_608.0) - 1.0
}

/// Deterministic musical-ish test signal: tones + sweep + small noise + gap.
fn make_audio(rate: u32, channels: u16, frames: usize, seed: u64) -> AudioBuffer {
    let mut state = seed;
    let mut samples = Vec::with_capacity(frames * channels as usize);
    for i in 0..frames {
        let t = i as f64 / rate as f64;
        for channel in 0..channels {
            let value = if channels == 2 && (i % 997) < 37 {
                0.0
            } else {
                let offset = channel as f64 * 0.31;
                let sweep = 200.0 + 160.0 * (t * 1.3 + offset).sin();
                let v = 0.32 * (std::f64::consts::TAU * 440.0 * t + offset).sin()
                    + 0.18 * (std::f64::consts::TAU * sweep * t).sin()
                    + 0.06 * lcg(&mut state) as f64;
                v.clamp(-0.95, 0.95) as f32
            };
            samples.push(value);
        }
    }
    AudioBuffer::new(rate, channels, samples).expect("valid test buffer")
}

fn expected_quantized(audio: &AudioBuffer, bits: u8) -> Vec<f32> {
    let scale = (1_u64 << (bits - 1)) as f64;
    let min = -(1_i64 << (bits - 1)) as f64;
    let max = ((1_i64 << (bits - 1)) - 1) as f64;
    audio
        .samples()
        .iter()
        .map(|&x| {
            let q = ((x as f64) * scale).round().clamp(min, max) as i64;
            (q as f64 / scale) as f32
        })
        .collect()
}

fn assert_samples_exact(actual: &[f32], expected: &[f32], context: &str) {
    assert_eq!(actual.len(), expected.len(), "{context}: length");
    for (i, (a, e)) in actual.iter().zip(expected).enumerate() {
        assert!(
            a.to_bits() == e.to_bits(),
            "{context}: sample {i} differs: {a} vs {e}"
        );
    }
}

#[test]
fn decodes_reference_libflac_streams_bit_exactly() {
    // 16-bit stereo, 48 kHz, one LPC-coded frame (flac -8).
    let stereo_bytes = read_fixture("ref-stereo-16-f8.flac");
    assert!(is_flac(&stereo_bytes));
    let stereo = decode_flac(&stereo_bytes).expect("decode stereo fixture");
    assert_eq!(stereo.info.sample_rate, 48_000);
    assert_eq!(stereo.info.channels, 2);
    assert_eq!(stereo.info.bits_per_sample, 16);
    assert_eq!(stereo.info.total_samples, Some(4096));
    assert_eq!(stereo.info.frames, 1);
    assert!(stereo.info.md5_verified);
    assert!(stereo
        .info
        .vendor
        .as_deref()
        .is_some_and(|v| v.starts_with("reference libFLAC")));
    let stereo_src = read_source_pcm("src-stereo-16.wav");
    assert_eq!(stereo_src.len(), 4096 * 2);
    assert_samples_exact(stereo.audio.samples(), &stereo_src, "stereo-16");

    // Metadata-only inspection.
    let info = read_flac_info(&stereo_bytes).expect("read info");
    assert_eq!(info.frames, 0);
    assert!(!info.md5_verified);
    assert_eq!(info.sample_rate, 48_000);
    assert_eq!(info.total_samples, Some(4096));
    assert_eq!(info.vendor, stereo.info.vendor);

    // File decode and options.
    let from_file = decode_flac_file(fixture("ref-stereo-16-f8.flac")).expect("decode file");
    assert_eq!(from_file, stereo);
    let unchecked = decode_flac_with_options(
        &stereo_bytes,
        FlacDecodeOptions {
            verify_md5: false,
            ..FlacDecodeOptions::default()
        },
    )
    .expect("decode without md5");
    assert!(!unchecked.info.md5_verified);
    assert_eq!(unchecked.audio, stereo.audio);

    // 16-bit mono 44.1 kHz, 16-sample blocks → 256 frames, multi-byte frame numbers.
    let mono16_bytes = read_fixture("ref-mono-16-b16.flac");
    let mono16 = decode_flac(&mono16_bytes).expect("decode mono16 fixture");
    assert_eq!(mono16.info.sample_rate, 44_100);
    assert_eq!(mono16.info.channels, 1);
    assert_eq!(mono16.info.bits_per_sample, 16);
    assert_eq!(mono16.info.frames, 256);
    assert_eq!(mono16.info.min_block_size, 16);
    assert_eq!(mono16.info.max_block_size, 16);
    assert!(mono16.info.md5_verified);
    let mono16_src = read_source_pcm("src-mono-16.wav");
    assert_eq!(mono16_src.len(), 4096);
    assert_samples_exact(mono16.audio.samples(), &mono16_src, "mono-16");

    // 8-bit mono 22.05 kHz.
    let mono8 = decode_flac(&read_fixture("ref-mono-8-f8.flac")).expect("decode mono8 fixture");
    assert_eq!(mono8.info.sample_rate, 22_050);
    assert_eq!(mono8.info.bits_per_sample, 8);
    assert_eq!(mono8.info.total_samples, Some(2048));
    assert!(mono8.info.md5_verified);
    let mono8_src = read_source_pcm("src-mono-8.wav");
    assert_eq!(mono8_src.len(), 2048);
    assert_samples_exact(mono8.audio.samples(), &mono8_src, "mono-8");

    // 24-bit mono 44.1 kHz from raw signed 24-bit little-endian PCM.
    let raw24 = read_fixture("src-mono-24.raw");
    assert_eq!(raw24.len(), 2048 * 3);
    let expected24: Vec<f32> = raw24
        .chunks_exact(3)
        .map(|b| {
            let mut value = (b[0] as i32) | ((b[1] as i32) << 8) | ((b[2] as i32) << 16);
            if value & 0x80_0000 != 0 {
                value |= !0xFF_FFFF;
            }
            (value as f64 / 8_388_608.0) as f32
        })
        .collect();
    let mono24 = decode_flac(&read_fixture("ref-mono-24-f8.flac")).expect("decode mono24 fixture");
    assert_eq!(mono24.info.sample_rate, 44_100);
    assert_eq!(mono24.info.channels, 1);
    assert_eq!(mono24.info.bits_per_sample, 24);
    assert_eq!(mono24.info.total_samples, Some(2048));
    assert!(mono24.info.md5_verified);
    assert_samples_exact(mono24.audio.samples(), &expected24, "mono-24");

    // 32-bit mono 44.1 kHz from raw signed 32-bit little-endian PCM.  The
    // decoder validates the full 32-bit integers via MD5 and only then maps
    // them to f32 (which cannot represent all 32-bit integers exactly).
    let raw32 = read_fixture("src-mono-32.raw");
    assert_eq!(raw32.len(), 2048 * 4);
    let expected32: Vec<f32> = raw32
        .chunks_exact(4)
        .map(|b| {
            let value = i32::from_le_bytes([b[0], b[1], b[2], b[3]]);
            (value as f64 / 2_147_483_648.0) as f32
        })
        .collect();
    let mono32 = decode_flac(&read_fixture("ref-mono-32-f8.flac")).expect("decode mono32 fixture");
    assert_eq!(mono32.info.sample_rate, 44_100);
    assert_eq!(mono32.info.channels, 1);
    assert_eq!(mono32.info.bits_per_sample, 32);
    assert_eq!(mono32.info.total_samples, Some(2048));
    assert!(mono32.info.md5_verified);
    assert_samples_exact(mono32.audio.samples(), &expected32, "mono-32");

    // 24-bit stereo 44.1 kHz: two frames (1152 + 896 samples), mid-side
    // stereo with a 25-bit side subframe, RICE2 residuals, partition order 2.
    let raw24stereo = read_fixture("src-stereo-24.raw");
    assert_eq!(raw24stereo.len(), 2048 * 2 * 3);
    let expected24stereo: Vec<f32> = raw24stereo
        .chunks_exact(3)
        .map(|b| {
            let mut value = (b[0] as i32) | ((b[1] as i32) << 8) | ((b[2] as i32) << 16);
            if value & 0x80_0000 != 0 {
                value |= !0xFF_FFFF;
            }
            (value as f64 / 8_388_608.0) as f32
        })
        .collect();
    let stereo24 = decode_flac(&read_fixture("ref-stereo-24-f0m.flac"))
        .expect("decode 24-bit mid-side fixture");
    assert_eq!(stereo24.info.sample_rate, 44_100);
    assert_eq!(stereo24.info.channels, 2);
    assert_eq!(stereo24.info.bits_per_sample, 24);
    assert_eq!(stereo24.info.total_samples, Some(2048));
    assert_eq!(stereo24.info.frames, 2);
    assert!(stereo24.info.md5_verified);
    assert_samples_exact(stereo24.audio.samples(), &expected24stereo, "stereo-24 mid-side");

    // 16-bit mono 48 kHz encoded by libFLAC with 8 wasted bits per sample.
    let wasted = decode_flac(&read_fixture("ref-wasted-16-f8.flac"))
        .expect("decode wasted-bits fixture");
    assert_eq!(wasted.info.sample_rate, 48_000);
    assert_eq!(wasted.info.channels, 1);
    assert_eq!(wasted.info.bits_per_sample, 16);
    assert_eq!(wasted.info.total_samples, Some(4096));
    assert!(wasted.info.md5_verified);
    let wasted_src = read_source_pcm("src-wasted-16.wav");
    assert_eq!(wasted_src.len(), 4096);
    // Every source sample is a multiple of 256 (8 wasted bits).
    assert!(wasted_src
        .iter()
        .all(|&s| ((s * 32_768.0) as i64).rem_euclid(256) == 0));
    assert_samples_exact(wasted.audio.samples(), &wasted_src, "wasted-16");
}

#[test]
fn decoder_handles_unknown_total_and_fixed_blocking_with_wide_streaminfo() {
    let audio = make_audio(48_000, 1, 4_000, 77);
    let options = FlacEncodeOptions {
        bits_per_sample: 16,
        block_size: 192,
        include_vorbis_comment: true,
    };
    let bytes = encode_flac_with_options(&audio, options).expect("encode");
    let baseline = decode_flac(&bytes).expect("baseline decode");
    assert_eq!(baseline.info.frames, 21); // 20 × 192 + 160 frames
    assert_eq!(baseline.info.min_block_size, 192);
    assert_eq!(baseline.info.max_block_size, 192);

    // STREAMINFO payload starts at byte 8 (4-byte magic + 4-byte block header):
    // payload bytes 13 (low nibble) and 14..18 hold the 36-bit total samples.
    assert_eq!(&bytes[..4], b"fLaC");
    assert_eq!(bytes[4] & 0x7F, 0); // STREAMINFO

    // (a) total samples = 0 means "unknown": decode must run to the end of the
    // stream, verify MD5 and report total_samples = None.
    let mut unknown_total = bytes.clone();
    unknown_total[8 + 13] &= 0xF0;
    unknown_total[8 + 14..8 + 18].fill(0);
    let decoded = decode_flac(&unknown_total).expect("decode with unknown total samples");
    assert_eq!(decoded.info.total_samples, None);
    assert_eq!(decoded.info.frames, baseline.info.frames);
    assert!(decoded.info.md5_verified);
    assert_eq!(decoded.audio, baseline.audio);
    // The decoded-sample limit is enforced incrementally when the total is
    // unknown (declared total checking cannot run).
    let limited =
        decode_flac_with_options(&unknown_total, FlacDecodeOptions::with_max_decoded_samples(1_000));
    assert!(matches!(limited, Err(dsm_audio::AudioError::TooLarge(_))));

    // (b) fixed-block frames with wider STREAMINFO block bounds (16..=192):
    // the blocking strategy is taken from the frame headers, not from
    // min == max, so the stream still decodes bit-exactly.
    let mut wide = bytes.clone();
    wide[8..10].copy_from_slice(&16_u16.to_be_bytes());
    assert_eq!(u16::from_be_bytes([wide[10], wide[11]]), 192);
    let decoded = decode_flac(&wide).expect("decode fixed-block stream with wide bounds");
    assert_eq!(decoded.info.min_block_size, 16);
    assert_eq!(decoded.info.max_block_size, 192);
    assert_eq!(decoded.info.frames, baseline.info.frames);
    assert!(decoded.info.md5_verified);
    assert_eq!(decoded.audio, baseline.audio);
}

#[test]
fn decoder_skips_padding_application_seektable_and_picture_metadata() {
    let audio = make_audio(44_100, 2, 1_000, 9);
    let bytes = encode_flac_with_options(&audio, FlacEncodeOptions::default()).expect("encode");
    assert_eq!(&bytes[..4], b"fLaC");
    assert_eq!(bytes[4] & 0x7F, 0); // STREAMINFO first
    assert_eq!(bytes[4] & 0x80, 0); // VORBIS_COMMENT follows

    let mut custom = Vec::new();
    custom.extend_from_slice(&bytes[..42]); // fLaC + STREAMINFO header + 34 bytes
    // PADDING (type 1).
    custom.push(0x01);
    custom.extend_from_slice(&[0, 0, 5]);
    custom.extend_from_slice(&[0; 5]);
    // APPLICATION (type 2): 4-byte id + 4 data bytes.
    custom.push(0x02);
    custom.extend_from_slice(&[0, 0, 8]);
    custom.extend_from_slice(b"DSM1data");
    // SEEKTABLE (type 3): one 18-byte placeholder seek point.
    custom.push(0x03);
    custom.extend_from_slice(&[0, 0, 18]);
    custom.extend_from_slice(&[0xFF; 18]);
    // PICTURE (type 6): arbitrary payload, skipped after bounds checks.
    custom.push(0x06);
    custom.extend_from_slice(&[0, 0, 4]);
    custom.extend_from_slice(&[1, 2, 3, 4]);
    custom.extend_from_slice(&bytes[42..]); // VORBIS_COMMENT (last) + frames

    let baseline = decode_flac(&bytes).expect("baseline");
    let decoded = decode_flac(&custom).expect("decode with extra metadata blocks");
    assert!(decoded.info.md5_verified);
    assert_eq!(decoded.audio, baseline.audio);
    assert_eq!(decoded.info.vendor, baseline.info.vendor);
    let info = read_flac_info(&custom).expect("metadata-only info");
    assert_eq!(info.sample_rate, 44_100);
    assert_eq!(info.channels, 2);
    assert_eq!(info.vendor, baseline.info.vendor);

    // Forbidden metadata block type 127 must be rejected, and every
    // truncation of the extended stream must fail safely.
    let forbidden = [b'f', b'L', b'a', b'C', 0xFF, 0, 0, 0];
    assert!(matches!(
        decode_flac(&forbidden),
        Err(dsm_audio::AudioError::Format(_))
    ));
    for len in [4_usize, 5, 7, 8, 20, 41, 42, 60, 100, custom.len() - 1] {
        if len < custom.len() {
            assert!(decode_flac(&custom[..len]).is_err(), "truncated at {len}");
        }
    }
}

#[test]
fn integer_pcm_api_encodes_losslessly_and_validates() {
    // 16-bit stereo with extreme values.
    let samples16: Vec<i32> = (0..600)
        .flat_map(|i| {
            let left = if i == 0 {
                i16::MIN as i32
            } else if i == 1 {
                i16::MAX as i32
            } else {
                ((i * 2_731) % 65_535) as i32 - 32_767
            };
            let right = if i == 2 {
                i16::MIN as i32
            } else {
                -32_767 + ((i * 7_919) % 60_000) as i32
            };
            [left, right]
        })
        .collect();
    let opts16 = FlacEncodeOptions {
        bits_per_sample: 16,
        block_size: 128,
        include_vorbis_comment: true,
    };
    let bytes16 = encode_flac_pcm(44_100, 2, 16, &samples16, opts16).expect("encode pcm16");
    let decoded16 = decode_flac(&bytes16).expect("decode pcm16");
    assert_eq!(decoded16.info.sample_rate, 44_100);
    assert_eq!(decoded16.info.channels, 2);
    assert_eq!(decoded16.info.bits_per_sample, 16);
    assert_eq!(decoded16.info.total_samples, Some(600));
    assert!(decoded16.info.md5_verified);
    let expected16: Vec<f32> = samples16.iter().map(|&v| v as f32 / 32_768.0).collect();
    assert_samples_exact(decoded16.audio.samples(), &expected16, "pcm16");
    // Decoded integers map back to the exact input (no float drift at ±1 LSB).
    let roundtrip16: Vec<i32> = decoded16
        .audio
        .samples()
        .iter()
        .map(|&x| (x * 32_768.0) as i32)
        .collect();
    assert_eq!(roundtrip16, samples16);
    assert_eq!(
        encode_flac_pcm(44_100, 2, 16, &roundtrip16, opts16).unwrap(),
        bytes16
    );

    // 8-bit mono: signed values −128..=127 (U8 WAV byte − 128).
    let samples8: Vec<i32> = (-128..=127).collect();
    let opts8 = FlacEncodeOptions {
        bits_per_sample: 8,
        block_size: 64,
        include_vorbis_comment: false,
    };
    let bytes8 = encode_flac_pcm(22_050, 1, 8, &samples8, opts8).expect("encode pcm8");
    let decoded8 = decode_flac(&bytes8).expect("decode pcm8");
    assert_eq!(decoded8.info.bits_per_sample, 8);
    assert_eq!(decoded8.info.total_samples, Some(256));
    assert!(decoded8.info.md5_verified);
    let expected8: Vec<f32> = samples8.iter().map(|&v| v as f32 / 128.0).collect();
    assert_samples_exact(decoded8.audio.samples(), &expected8, "pcm8");

    // 24-bit stereo including extremes.
    let samples24: Vec<i32> = (0..500)
        .flat_map(|i| {
            let left = if i == 0 {
                -8_388_608
            } else if i == 1 {
                8_388_607
            } else {
                ((i as i64 * 104_729) % 16_777_215 - 8_388_607) as i32
            };
            let right = ((i as i64 * 63_181) % 16_777_215 - 8_388_607) as i32;
            [left, right]
        })
        .collect();
    let opts24 = FlacEncodeOptions {
        bits_per_sample: 24,
        block_size: 192,
        include_vorbis_comment: true,
    };
    let bytes24 = encode_flac_pcm(96_000, 2, 24, &samples24, opts24).expect("encode pcm24");
    let decoded24 = decode_flac(&bytes24).expect("decode pcm24");
    assert_eq!(decoded24.info.bits_per_sample, 24);
    assert_eq!(decoded24.info.total_samples, Some(500));
    assert!(decoded24.info.md5_verified);
    let expected24: Vec<f32> = samples24.iter().map(|&v| v as f32 / 8_388_608.0).collect();
    assert_samples_exact(decoded24.audio.samples(), &expected24, "pcm24");

    // Validation.
    let invalid = |result: Result<Vec<u8>, dsm_audio::AudioError>| {
        matches!(result, Err(dsm_audio::AudioError::InvalidArgument(_)))
    };
    assert!(invalid(encode_flac_pcm(48_000, 1, 16, &[1, 32_768], opts16)));
    assert!(invalid(encode_flac_pcm(48_000, 1, 16, &[-32_769], opts16)));
    assert!(invalid(encode_flac_pcm(48_000, 1, 8, &[0, 1, 2], opts16)));
    assert!(invalid(encode_flac_pcm(48_000, 3, 16, &[0, 0, 0], opts16)));
    assert!(invalid(encode_flac_pcm(48_000, 2, 16, &[0, 1, 2], opts16)));
    assert!(invalid(encode_flac_pcm(0, 1, 16, &[0, 1], opts16)));
    let bad_options = FlacEncodeOptions {
        bits_per_sample: 12,
        ..FlacEncodeOptions::default()
    };
    assert!(invalid(encode_flac_pcm(48_000, 1, 12, &[0, 1], bad_options)));
}

#[test]
fn encoder_roundtrips_exact_pcm_across_depths_rates_and_blocks() {
    // (rate, channels, frames, bits, block_size)
    let cases: &[(u32, u16, usize, u8, u16)] = &[
        (48_000, 2, 24_000, 16, 4096),
        (44_100, 1, 5_000, 16, 1152),
        (8_000, 1, 1_000, 16, 192),
        (48_000, 2, 5_000, 16, 16), // 313 frames → multi-byte frame numbers
        (22_050, 2, 3_000, 8, 256),
        (96_000, 1, 9_000, 24, 1024),
        (44_100, 2, 3_333, 24, 2304),
        (48_000, 1, 9_000, 16, 8192), // block size code 13 (2^13)
        (48_000, 1, 4_000, 16, 17), // uncommon 8-bit block size code
        (48_000, 1, 6_000, 16, 5_000), // uncommon 16-bit block size code
        (11_025, 1, 1_000, 16, 192),   // uncommon sample rate in Hz
        (12_345, 2, 1_000, 16, 192),   // uncommon sample rate in Hz (code 13)
        (65_350, 1, 500, 16, 192),     // not a multiple of 1000 → code 14 (Hz / 10)
        (123_450, 1, 500, 16, 192),    // rate/10 code 14
        (65_535, 1, 500, 16, 128),     // code 13 upper bound
        (65_536, 1, 500, 16, 128),     // code 13 overflow → STREAMINFO-only code 0
        (123_457, 1, 500, 16, 128),    // prime rate → STREAMINFO-only code 0
        (88_200, 2, 2_000, 16, 512),
        (192_000, 1, 1_000, 24, 512),
    ];
    for (index, &(rate, channels, frames, bits, block_size)) in cases.iter().enumerate() {
        let audio = make_audio(rate, channels, frames, 0x1000 + index as u64);
        let options = FlacEncodeOptions {
            bits_per_sample: bits,
            block_size,
            include_vorbis_comment: index % 2 == 0,
        };
        let bytes = encode_flac_with_options(&audio, options)
            .unwrap_or_else(|e| panic!("encode case {index}: {e}"));
        assert!(is_flac(&bytes), "case {index}");
        let info = read_flac_info(&bytes).unwrap_or_else(|e| panic!("info case {index}: {e}"));
        assert_eq!(info.sample_rate, rate, "case {index}");
        assert_eq!(info.channels, channels, "case {index}");
        assert_eq!(info.bits_per_sample, bits, "case {index}");
        assert_eq!(info.total_samples, Some(frames as u64), "case {index}");
        assert_eq!(
            info.vendor.is_some(),
            options.include_vorbis_comment,
            "case {index}"
        );
        let decoded = decode_flac(&bytes).unwrap_or_else(|e| panic!("decode case {index}: {e}"));
        assert_eq!(decoded.audio.sample_rate(), rate, "case {index}");
        assert_eq!(decoded.audio.channels(), channels, "case {index}");
        assert_eq!(decoded.audio.frames(), frames, "case {index}");
        assert!(decoded.info.md5_verified, "case {index}");
        assert_eq!(
            decoded.info.frames,
            frames.div_ceil(block_size as usize),
            "case {index}"
        );
        let expected = expected_quantized(&audio, bits);
        assert_samples_exact(decoded.audio.samples(), &expected, &format!("case {index}"));
        // Re-encoding the decoded audio is deterministic and byte-identical.
        let again = encode_flac_with_options(&decoded.audio, options)
            .unwrap_or_else(|e| panic!("re-encode case {index}: {e}"));
        assert_eq!(again, bytes, "case {index}: re-encode");
    }

    // Signals whose samples share trailing zero bits exercise the encoder's
    // wasted-bits path (8 wasted bits at 16-bit, ≥12 at 24-bit, stereo).
    let mut wasted16 = Vec::with_capacity(6_000);
    let mut wasted24 = Vec::with_capacity(6_000);
    for i in 0..3_000 {
        let t = i as f64 / 48_000.0;
        let k_left = ((std::f64::consts::TAU * 440.0 * t).sin() * 100.0).round() as i32;
        let k_right = ((std::f64::consts::TAU * 660.0 * t).sin() * 80.0).round() as i32;
        wasted16.push((k_left * 256) as f32 / 32_768.0);
        wasted16.push((k_right * 256) as f32 / 32_768.0);
        wasted24.push((k_left * 4_096) as f32 / 8_388_608.0);
        wasted24.push((k_right * 4_096) as f32 / 8_388_608.0);
    }
    for (bits, samples, block) in [(16_u8, wasted16, 1024_u16), (24, wasted24, 2048)] {
        let audio = AudioBuffer::stereo(48_000, samples).expect("wasted-bits audio");
        let opts = FlacEncodeOptions {
            bits_per_sample: bits,
            block_size: block,
            include_vorbis_comment: false,
        };
        let bytes = encode_flac_with_options(&audio, opts).expect("encode wasted-bits audio");
        let decoded = decode_flac(&bytes).expect("decode wasted-bits audio");
        assert!(decoded.info.md5_verified);
        assert_eq!(decoded.audio.frames(), 3_000);
        assert_samples_exact(
            decoded.audio.samples(),
            &expected_quantized(&audio, bits),
            &format!("wasted-bits {bits}"),
        );
        assert_eq!(encode_flac_with_options(&decoded.audio, opts).unwrap(), bytes);
    }

    // Defaults: 16-bit, 4096-frame blocks, VORBIS_COMMENT present.
    let audio = make_audio(48_000, 2, 5_000, 7);
    let bytes = encode_flac(&audio).expect("default encode");
    let info = read_flac_info(&bytes).expect("default info");
    assert_eq!(info.bits_per_sample, DEFAULT_FLAC_BITS_PER_SAMPLE);
    assert_eq!(info.min_block_size, DEFAULT_FLAC_BLOCK_SIZE);
    assert_eq!(info.max_block_size, DEFAULT_FLAC_BLOCK_SIZE);
    assert_eq!(
        info.vendor.as_deref(),
        Some(concat!("dsm-audio ", env!("CARGO_PKG_VERSION")))
    );
    let decoded = decode_flac(&bytes).expect("default decode");
    assert_eq!(decoded.info.frames, 2);
    assert!(decoded.info.md5_verified);
}

#[test]
fn edge_cases_empty_tiny_constant_and_full_scale() {
    // Empty audio: header-only stream, round-trips to zero frames.
    let empty = AudioBuffer::stereo(48_000, Vec::new()).expect("empty buffer");
    let bytes = encode_flac(&empty).expect("encode empty");
    let info = read_flac_info(&bytes).expect("empty info");
    assert_eq!(info.total_samples, None); // 0 means unknown in STREAMINFO
    let decoded = decode_flac(&bytes).expect("decode empty");
    assert_eq!(decoded.audio.frames(), 0);
    assert_eq!(decoded.audio.channels(), 2);
    assert_eq!(decoded.audio.sample_rate(), 48_000);
    assert_eq!(decoded.info.frames, 0);
    assert!(decoded.info.md5_verified);
    assert_eq!(encode_flac(&decoded.audio).expect("re-encode empty"), bytes);

    // Tiny blocks (1..17 frames) exercise uncommon last-frame block sizes.
    for &frames in &[1_usize, 2, 15, 16, 17, 31, 32, 33] {
        for channels in [1_u16, 2] {
            let audio = make_audio(48_000, channels, frames, 100 + frames as u64);
            let bytes = encode_flac(&audio).expect("encode tiny");
            let decoded = decode_flac(&bytes).expect("decode tiny");
            assert_eq!(decoded.audio.frames(), frames);
            assert!(decoded.info.md5_verified);
            assert_eq!(decoded.info.frames, 1);
            assert_samples_exact(
                decoded.audio.samples(),
                &expected_quantized(&audio, 16),
                &format!("tiny frames={frames} ch={channels}"),
            );
        }
    }

    // Maximum block size (65535, uncommon 16-bit code): two frames.
    let long = AudioBuffer::mono(48_000, vec![0.125; 66_000]).expect("long buffer");
    let bytes = encode_flac_with_options(
        &long,
        FlacEncodeOptions {
            bits_per_sample: 16,
            block_size: 65_535,
            include_vorbis_comment: false,
        },
    )
    .expect("encode block 65535");
    let info = read_flac_info(&bytes).expect("info block 65535");
    assert_eq!(info.min_block_size, 65_535);
    assert_eq!(info.max_block_size, 65_535);
    let decoded = decode_flac(&bytes).expect("decode block 65535");
    assert_eq!(decoded.info.frames, 2); // 65535 + 465
    assert!(decoded.info.md5_verified);
    assert_samples_exact(
        decoded.audio.samples(),
        &expected_quantized(&long, 16),
        "block 65535",
    );

    // Constant signals.
    for value in [0.0_f32, 0.25, -0.5, 1.0, -1.0] {
        let audio = AudioBuffer::stereo(44_100, vec![value; 300]).expect("const buffer");
        let bytes = encode_flac(&audio).expect("encode const");
        let decoded = decode_flac(&bytes).expect("decode const");
        assert!(decoded.info.md5_verified);
        assert_samples_exact(
            decoded.audio.samples(),
            &expected_quantized(&audio, 16),
            &format!("const {value}"),
        );
    }

    // Headroom beyond [-1, 1] is clamped to the target integer range.
    let hot = AudioBuffer::mono(
        48_000,
        vec![1.5, -1.5, 1.0, -1.0, 0.999999, -0.999999, 2.0, -2.0].repeat(40),
    )
    .expect("hot buffer");
    let bytes = encode_flac_with_options(
        &hot,
        FlacEncodeOptions {
            bits_per_sample: 24,
            block_size: 64,
            include_vorbis_comment: false,
        },
    )
    .expect("encode hot");
    let decoded = decode_flac(&bytes).expect("decode hot");
    assert_eq!(decoded.audio.peak(), 1.0);
    assert_samples_exact(
        decoded.audio.samples(),
        &expected_quantized(&hot, 24),
        "clamped 24-bit",
    );
}

fn find_first_frame(bytes: &[u8]) -> usize {
    // Walk metadata blocks: 4-byte header, then a big-endian 24-bit length.
    let mut pos = 4_usize;
    loop {
        let header = bytes[pos];
        let last = header & 0x80 != 0;
        let len = ((bytes[pos + 1] as usize) << 16)
            | ((bytes[pos + 2] as usize) << 8)
            | bytes[pos + 3] as usize;
        pos += 4 + len;
        if last {
            return pos;
        }
    }
}

#[test]
fn decoder_rejects_corrupt_truncated_and_unsupported_streams() {
    let audio = make_audio(48_000, 2, 400, 42);
    let valid =
        encode_flac_with_options(&audio, FlacEncodeOptions::default()).expect("encode valid");
    let frame_start = find_first_frame(&valid);
    assert!(frame_start > 42);

    // Every truncation of a valid stream must fail without panicking.
    for len in 0..valid.len() {
        assert!(
            decode_flac(&valid[..len]).is_err(),
            "truncated stream at {len} bytes decoded"
        );
    }

    // Not a FLAC stream.
    assert!(decode_flac(b"RIFF\x00\x00\x00\x00WAVE").is_err());
    assert!(decode_flac(b"").is_err());
    assert!(decode_flac(b"fLaC").is_err());

    // Corrupt metadata: type 127, first block not STREAMINFO, channels = 3,
    // zero sample rate, invalid block size order.
    let mut bad = valid.clone();
    bad[4] = 0x7F;
    assert!(matches!(decode_flac(&bad), Err(dsm_audio::AudioError::Format(_))));

    let mut bad = valid.clone();
    bad[4] = 0x01; // PADDING as first block
    assert!(matches!(decode_flac(&bad), Err(dsm_audio::AudioError::Format(_))));

    // STREAMINFO payload starts at offset 8; channel bits are payload[12]
    // bits 3..1, sample-rate bits are payload[10..13] high 20 bits.
    let mut bad = valid.clone();
    bad[8 + 12] = (bad[8 + 12] & !0x0E) | (2 << 1); // 3 channels
    assert!(matches!(
        decode_flac(&bad),
        Err(dsm_audio::AudioError::Unsupported(_))
    ));

    let mut bad = valid.clone();
    bad[8 + 10] = 0;
    bad[8 + 11] = 0;
    bad[8 + 12] &= 0x0F;
    assert!(matches!(
        decode_flac(&bad),
        Err(dsm_audio::AudioError::Unsupported(_))
    ));

    let mut bad = valid.clone();
    bad[8] = 0;
    bad[8 + 1] = 0; // min block size 0
    assert!(matches!(decode_flac(&bad), Err(dsm_audio::AudioError::Format(_))));

    // Corrupt MD5 in STREAMINFO → checksum mismatch even though CRCs pass.
    let mut bad = valid.clone();
    bad[8 + 18] ^= 0x01;
    let err = decode_flac(&bad).expect_err("md5 mismatch");
    assert!(err.to_string().contains("MD5"), "unexpected error: {err}");
    // With MD5 verification disabled the same stream decodes.
    let unchecked = decode_flac_with_options(
        &bad,
        FlacDecodeOptions {
            verify_md5: false,
            ..FlacDecodeOptions::default()
        },
    )
    .expect("decode without md5");
    assert!(!unchecked.info.md5_verified);
    assert_eq!(unchecked.audio.frames(), 400);

    // Every single-byte corruption in the frame area must be rejected (CRC-8
    // header, CRC-16 footer, format checks or MD5).
    for offset in frame_start..valid.len() {
        for mask in [0x01_u8, 0x80] {
            let mut bad = valid.clone();
            bad[offset] ^= mask;
            assert!(
                decode_flac(&bad).is_err(),
                "corrupted frame byte {offset} mask {mask:#04x} decoded"
            );
        }
    }

    // Decode limits.
    let limited = decode_flac_with_options(&valid, FlacDecodeOptions::with_max_decoded_samples(10));
    assert!(matches!(limited, Err(dsm_audio::AudioError::TooLarge(_))));
    let zero_limit = decode_flac_with_options(&valid, FlacDecodeOptions::with_max_decoded_samples(0));
    assert!(matches!(
        zero_limit,
        Err(dsm_audio::AudioError::InvalidArgument(_))
    ));
    let exact_limit =
        decode_flac_with_options(&valid, FlacDecodeOptions::with_max_decoded_samples(800))
            .expect("exact sample budget");
    assert_eq!(exact_limit.audio.frames(), 400);
    let exact_file = decode_flac_file_with_options(
        fixture("ref-stereo-16-f8.flac"),
        FlacDecodeOptions::with_max_decoded_samples(100),
    );
    assert!(matches!(exact_file, Err(dsm_audio::AudioError::TooLarge(_))));

    // Encoder option validation.
    for bits in [4_u8, 12, 20, 32] {
        let err = encode_flac_with_options(
            &audio,
            FlacEncodeOptions {
                bits_per_sample: bits,
                ..FlacEncodeOptions::default()
            },
        );
        assert!(matches!(err, Err(dsm_audio::AudioError::InvalidArgument(_))), "bits {bits}");
    }
    let err = encode_flac_with_options(
        &audio,
        FlacEncodeOptions {
            block_size: 15,
            ..FlacEncodeOptions::default()
        },
    );
    assert!(matches!(err, Err(dsm_audio::AudioError::InvalidArgument(_))));
    let high_rate = AudioBuffer::mono(2_000_000, vec![0.0; 100]).expect("high rate buffer");
    let err = encode_flac(&high_rate);
    assert!(matches!(err, Err(dsm_audio::AudioError::InvalidArgument(_))));
}
