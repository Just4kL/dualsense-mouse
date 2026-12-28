//! PCM sample formats, float <-> integer conversion and optional TPDF dither.
//!
//! Conventions used by the engine:
//!
//! | Format | WAV tag | Mapping `[-1.0, 1.0]` <-> raw |
//! |---|---|---|
//! | `U8`  | 1 (PCM)   | `raw = round(x * 127) + 128`; `x = (raw - 128) / 127`, clamped to `[-1, 1]` |
//! | `I16` | 1 (PCM)   | `raw = round(x * 32767)`; `x = raw / 32767`, clamped to `[-1, 1]` |
//! | `I32` | 1 (PCM)   | `raw = round(x * 2147483647)` (computed in `f64`); `x = raw / 2147483647` |
//! | `F32` | 3 (Float) | pass-through, clamped to `[-1, 1]` (non-finite -> `0.0`) |
//!
//! Integer encoders always clamp to the legal raw range. Decoding clamps to
//! `[-1.0, 1.0]`, so a decoded buffer never contains out-of-range or non-finite
//! values.

use crate::error::{AudioError, Result};

/// PCM sample format of a WAV file or a conversion step.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SampleFormat {
    /// 8-bit unsigned PCM (`0..=255`, midpoint 128).
    U8,
    /// 16-bit signed little-endian PCM.
    I16,
    /// 32-bit signed little-endian PCM.
    I32,
    /// 32-bit little-endian IEEE-754 float.
    F32,
}

impl SampleFormat {
    /// All formats implemented by stage 1, in ascending bit-depth order.
    pub const ALL: [SampleFormat; 4] = [Self::U8, Self::I16, Self::I32, Self::F32];

    /// Bits per sample as stored in WAV (`8`, `16`, `32`, `32`).
    pub const fn bits_per_sample(self) -> u16 {
        match self {
            Self::U8 => 8,
            Self::I16 => 16,
            Self::I32 => 32,
            Self::F32 => 32,
        }
    }

    /// Bytes per sample in a WAV data chunk.
    pub const fn bytes_per_sample(self) -> usize {
        (self.bits_per_sample() / 8) as usize
    }

    /// True for IEEE float samples.
    pub const fn is_float(self) -> bool {
        matches!(self, Self::F32)
    }

    /// WAV format tag: 1 for PCM, 3 for IEEE float.
    pub const fn wav_format_tag(self) -> u16 {
        if self.is_float() {
            3
        } else {
            1
        }
    }

    /// Human-readable name (useful for logs and UI).
    pub const fn label(self) -> &'static str {
        match self {
            Self::U8 => "8-bit PCM",
            Self::I16 => "16-bit PCM",
            Self::I32 => "32-bit PCM",
            Self::F32 => "32-bit float",
        }
    }
}

/// Dither applied before rounding to integer formats.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Dither {
    /// No dither (default): deterministic rounding.
    #[default]
    None,
    /// Triangular-PDF dither with peak amplitude of 1 LSB, generated from a
    /// deterministic PRNG seeded with `seed`.
    Tpdf {
        /// PRNG seed; the same seed always produces the same noise sequence.
        seed: u64,
    },
}

/// Small deterministic SplitMix64 generator used only for TPDF dither.
#[derive(Clone, Debug)]
struct SplitMix64 {
    state: u64,
}

impl SplitMix64 {
    fn new(seed: u64) -> Self {
        Self { state: seed }
    }

    fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// Uniform value in `[0, 1)`.
    fn next_unit(&mut self) -> f64 {
        (self.next_u64() >> 11) as f64 * (1.0 / (1u64 << 53) as f64)
    }

    /// Triangular noise in `(-1, 1)` LSB (difference of two uniforms).
    fn next_tpdf_lsb(&mut self) -> f64 {
        self.next_unit() - self.next_unit()
    }
}

#[inline]
fn sanitize_clamped(sample: f32) -> f64 {
    if sample.is_finite() {
        sample.clamp(-1.0, 1.0) as f64
    } else {
        0.0
    }
}

/// Stateful sample encoder.
///
/// Keeps dither state across calls, so streaming a buffer in several chunks
/// produces exactly the same bytes as encoding it in one call.
#[derive(Clone, Debug)]
pub struct Encoder {
    format: SampleFormat,
    dither: Dither,
    rng: SplitMix64,
}

impl Encoder {
    /// Creates an encoder for `format`.
    pub fn new(format: SampleFormat, dither: Dither) -> Self {
        let seed = match dither {
            Dither::None => 0,
            Dither::Tpdf { seed } => seed,
        };
        Self {
            format,
            dither,
            rng: SplitMix64::new(seed),
        }
    }

    /// Format configured for this encoder.
    pub fn format(&self) -> SampleFormat {
        self.format
    }

    /// Dither configured for this encoder.
    pub fn dither(&self) -> Dither {
        self.dither
    }

    /// Encodes `samples` and appends the little-endian bytes to `out`.
    ///
    /// Non-finite and out-of-range float samples are clamped/sanitized. Float
    /// output ignores dither.
    pub fn encode(&mut self, samples: &[f32], out: &mut Vec<u8>) {
        let dither_enabled = matches!(self.dither, Dither::Tpdf { .. });
        out.reserve(samples.len() * self.format.bytes_per_sample());
        match self.format {
            SampleFormat::U8 => {
                for &sample in samples {
                    let x = sanitize_clamped(sample);
                    let noise = if dither_enabled {
                        self.rng.next_tpdf_lsb()
                    } else {
                        0.0
                    };
                    let q = (x * 127.0 + 128.0 + noise)
                        .round()
                        .clamp(0.0, 255.0) as u8;
                    out.push(q);
                }
            }
            SampleFormat::I16 => {
                for &sample in samples {
                    let x = sanitize_clamped(sample);
                    let noise = if dither_enabled {
                        self.rng.next_tpdf_lsb()
                    } else {
                        0.0
                    };
                    let q = (x * 32_767.0 + noise)
                        .round()
                        .clamp(-32_768.0, 32_767.0) as i16;
                    out.extend_from_slice(&q.to_le_bytes());
                }
            }
            SampleFormat::I32 => {
                for &sample in samples {
                    let x = sanitize_clamped(sample);
                    let noise = if dither_enabled {
                        self.rng.next_tpdf_lsb()
                    } else {
                        0.0
                    };
                    let q = (x * 2_147_483_647.0 + noise)
                        .round()
                        .clamp(-2_147_483_648.0, 2_147_483_647.0) as i32;
                    out.extend_from_slice(&q.to_le_bytes());
                }
            }
            SampleFormat::F32 => {
                for &sample in samples {
                    let v = if sample.is_finite() {
                        sample.clamp(-1.0, 1.0)
                    } else {
                        0.0
                    };
                    out.extend_from_slice(&v.to_le_bytes());
                }
            }
        }
    }
}

/// Encodes samples into a new little-endian byte vector.
///
/// For streaming/multiple calls with dither, use [`Encoder`] directly so the
/// dither sequence is continuous.
pub fn encode_samples(samples: &[f32], format: SampleFormat, dither: Dither) -> Vec<u8> {
    let mut encoder = Encoder::new(format, dither);
    let mut out = Vec::new();
    encoder.encode(samples, &mut out);
    out
}

/// Decodes little-endian bytes into `f32` samples in `[-1.0, 1.0]`, appending
/// them to `out`.
///
/// Fails with [`AudioError::Format`] if `bytes.len()` is not a multiple of the
/// sample size.
pub fn decode_into(bytes: &[u8], format: SampleFormat, out: &mut Vec<f32>) -> Result<()> {
    let step = format.bytes_per_sample();
    if bytes.len() % step != 0 {
        return Err(AudioError::Format(format!(
            "{} bytes is not a multiple of the {}-byte sample size for {}",
            bytes.len(),
            step,
            format.label()
        )));
    }
    out.reserve(bytes.len() / step);
    match format {
        SampleFormat::U8 => {
            for &byte in bytes {
                let v = (byte as f32 - 128.0) / 127.0;
                out.push(v.clamp(-1.0, 1.0));
            }
        }
        SampleFormat::I16 => {
            for chunk in bytes.chunks_exact(2) {
                let raw = i16::from_le_bytes([chunk[0], chunk[1]]);
                let v = (raw as f32 / 32_767.0).clamp(-1.0, 1.0);
                out.push(v);
            }
        }
        SampleFormat::I32 => {
            for chunk in bytes.chunks_exact(4) {
                let raw = i32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
                let v = (raw as f64 / 2_147_483_647.0).clamp(-1.0, 1.0) as f32;
                out.push(v);
            }
        }
        SampleFormat::F32 => {
            for chunk in bytes.chunks_exact(4) {
                let raw = f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
                let v = if raw.is_finite() {
                    raw.clamp(-1.0, 1.0)
                } else {
                    0.0
                };
                out.push(v);
            }
        }
    }
    Ok(())
}

/// Decodes little-endian bytes into a new `Vec<f32>` in `[-1.0, 1.0]`.
pub fn decode_samples(bytes: &[u8], format: SampleFormat) -> Result<Vec<f32>> {
    let mut out = Vec::new();
    decode_into(bytes, format, &mut out)?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_properties() {
        assert_eq!(SampleFormat::U8.wav_format_tag(), 1);
        assert_eq!(SampleFormat::I16.wav_format_tag(), 1);
        assert_eq!(SampleFormat::I32.wav_format_tag(), 1);
        assert_eq!(SampleFormat::F32.wav_format_tag(), 3);
        assert_eq!(SampleFormat::U8.bytes_per_sample(), 1);
        assert_eq!(SampleFormat::I16.bytes_per_sample(), 2);
        assert_eq!(SampleFormat::I32.bytes_per_sample(), 4);
        assert_eq!(SampleFormat::F32.bytes_per_sample(), 4);
        assert!(SampleFormat::F32.is_float());
        assert!(!SampleFormat::I32.is_float());
    }

    #[test]
    fn full_scale_maps_to_expected_raw_values() {
        let full = [-1.0_f32, 0.0, 1.0];

        let u8_bytes = encode_samples(&full, SampleFormat::U8, Dither::None);
        assert_eq!(u8_bytes, vec![1, 128, 255]);

        let i16_bytes = encode_samples(&full, SampleFormat::I16, Dither::None);
        let i16_raw: Vec<i16> = i16_bytes
            .chunks_exact(2)
            .map(|c| i16::from_le_bytes([c[0], c[1]]))
            .collect();
        assert_eq!(i16_raw, vec![-32_767, 0, 32_767]);

        let i32_bytes = encode_samples(&full, SampleFormat::I32, Dither::None);
        let i32_raw: Vec<i32> = i32_bytes
            .chunks_exact(4)
            .map(|c| i32::from_le_bytes([c[0], c[1], c[2], c[3]]))
            .collect();
        assert_eq!(i32_raw, vec![-2_147_483_647, 0, 2_147_483_647]);

        let f32_bytes = encode_samples(&full, SampleFormat::F32, Dither::None);
        let f32_raw: Vec<f32> = f32_bytes
            .chunks_exact(4)
            .map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]))
            .collect();
        assert_eq!(f32_raw, full);
    }

    #[test]
    fn decoding_known_values() {
        assert_eq!(
            decode_samples(&[0, 128, 255], SampleFormat::U8).unwrap(),
            vec![-1.0, 0.0, 1.0]
        );
        let i16_min = i16::MIN.to_le_bytes();
        let i16_zero = 0_i16.to_le_bytes();
        let i16_max = i16::MAX.to_le_bytes();
        let i16_bytes: Vec<u8> = [i16_min, i16_zero, i16_max].concat();
        assert_eq!(
            decode_samples(&i16_bytes, SampleFormat::I16).unwrap(),
            vec![-1.0, 0.0, 1.0]
        );
        let i32_min = i32::MIN.to_le_bytes();
        let i32_zero = 0_i32.to_le_bytes();
        let i32_max = i32::MAX.to_le_bytes();
        let i32_bytes: Vec<u8> = [i32_min, i32_zero, i32_max].concat();
        assert_eq!(
            decode_samples(&i32_bytes, SampleFormat::I32).unwrap(),
            vec![-1.0, 0.0, 1.0]
        );
    }

    #[test]
    fn float_decoding_sanitizes_and_clamps() {
        let mut bytes = Vec::new();
        for value in [-3.0_f32, -0.25, 0.5, 3.0, f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            bytes.extend_from_slice(&value.to_le_bytes());
        }
        let decoded = decode_samples(&bytes, SampleFormat::F32).unwrap();
        assert_eq!(decoded, vec![-1.0, -0.25, 0.5, 1.0, 0.0, 0.0, 0.0]);
    }

    #[test]
    fn encoding_sanitizes_and_clamps() {
        let noisy = [
            -2.0_f32,
            -1.0,
            -0.5,
            0.0,
            0.5,
            1.0,
            2.0,
            f32::NAN,
            f32::INFINITY,
            f32::NEG_INFINITY,
        ];
        for format in SampleFormat::ALL {
            let bytes = encode_samples(&noisy, format, Dither::None);
            assert_eq!(bytes.len(), noisy.len() * format.bytes_per_sample());
            let decoded = decode_samples(&bytes, format).unwrap();
            assert!(decoded.iter().all(|v| v.is_finite() && (-1.0..=1.0).contains(v)));
            assert_eq!(decoded[0], -1.0);
            assert_eq!(decoded[1], -1.0);
            assert_eq!(decoded[5], 1.0);
            assert_eq!(decoded[6], 1.0);
            assert_eq!(decoded[7], 0.0);
            assert_eq!(decoded[8], 0.0);
            assert_eq!(decoded[9], 0.0);
        }
    }

    #[test]
    fn roundtrip_error_is_within_half_lsb() {
        // A deterministic pseudo-random sequence covering the full range.
        let mut rng = SplitMix64::new(0xC0FF_EE12_3456_789A);
        let samples: Vec<f32> = (0..2048)
            .map(|_| (rng.next_unit() * 2.0 - 1.0) as f32)
            .collect();

        for format in SampleFormat::ALL {
            let bytes = encode_samples(&samples, format, Dither::None);
            let decoded = decode_samples(&bytes, format).unwrap();
            let tolerance = match format {
                SampleFormat::U8 => 0.5 / 127.0 + 1e-6,
                SampleFormat::I16 => 0.5 / 32_767.0 + 1e-6,
                SampleFormat::I32 => 0.5 / 2_147_483_647.0 + 1e-6,
                SampleFormat::F32 => 0.0,
            };
            for (orig, dec) in samples.iter().zip(&decoded) {
                assert!(
                    (orig - dec).abs() <= tolerance,
                    "{format:?}: {orig} -> {dec} (tolerance {tolerance})"
                );
            }
            if format == SampleFormat::F32 {
                assert_eq!(&samples, &decoded);
            }
        }
    }

    #[test]
    fn tpdf_dither_is_deterministic_bounded_and_stateful() {
        let samples: Vec<f32> = (0..512)
            .map(|i| ((i as f32) / 512.0) * 2.0 - 1.0)
            .collect();
        let seed = 0x1234_5678_9ABC_DEF0;

        for format in [SampleFormat::U8, SampleFormat::I16, SampleFormat::I32] {
            let none = encode_samples(&samples, format, Dither::None);
            let dither_a = encode_samples(&samples, format, Dither::Tpdf { seed });
            let dither_b = encode_samples(&samples, format, Dither::Tpdf { seed });
            let dither_other = encode_samples(&samples, format, Dither::Tpdf { seed: seed + 1 });
            assert_eq!(dither_a, dither_b, "same seed must produce identical bytes");
            assert_ne!(dither_a, none, "TPDF must change at least some samples");
            assert_ne!(dither_a, dither_other, "different seeds should differ");

            // Streaming through a stateful encoder in chunks must match one call.
            let mut encoder = Encoder::new(format, Dither::Tpdf { seed });
            let mut chunked = Vec::new();
            for chunk in samples.chunks(37) {
                encoder.encode(chunk, &mut chunked);
            }
            assert_eq!(chunked, dither_a);

            // Dither must never push a code outside the legal raw range and must
            // stay within 1.5 LSB of the original before decode clamping.
            let decoded = decode_samples(&dither_a, format).unwrap();
            let scale = match format {
                SampleFormat::U8 => 127.0,
                SampleFormat::I16 => 32_767.0,
                SampleFormat::I32 => 2_147_483_647.0,
                SampleFormat::F32 => unreachable!(),
            };
            for (orig, dec) in samples.iter().zip(&decoded) {
                let tolerance = (1.5 / scale) + 1e-6 + f64::EPSILON;
                assert!(
                    ((*orig as f64 - *dec as f64).abs()) <= tolerance,
                    "{format:?}: {orig} -> {dec}"
                );
            }
        }
    }

    #[test]
    fn float_encoding_ignores_dither() {
        let samples = [0.1_f32, -0.2, 0.3];
        let none = encode_samples(&samples, SampleFormat::F32, Dither::None);
        let tpdf = encode_samples(&samples, SampleFormat::F32, Dither::Tpdf { seed: 7 });
        assert_eq!(none, tpdf);
    }

    #[test]
    fn decode_rejects_partial_samples() {
        for (format, bad_len) in [
            (SampleFormat::I16, 3),
            (SampleFormat::I32, 5),
            (SampleFormat::F32, 6),
        ] {
            let err = decode_samples(&vec![0u8; bad_len], format).unwrap_err();
            assert!(matches!(err, AudioError::Format(_)), "{err:?}");
        }
        // U8 has a 1-byte sample size, so any byte count is valid.
        assert!(decode_samples(&[0u8; 3], SampleFormat::U8).is_ok());
    }
}
