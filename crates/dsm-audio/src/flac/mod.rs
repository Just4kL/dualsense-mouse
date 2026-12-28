//! Pure-Rust FLAC codec: native FLAC stream decoder and encoder (zero
//! dependencies, no `unsafe`).
//!
//! # Decoder
//!
//! [`decode_flac`] parses native FLAC streams (RFC 9639) with the `fLaC`
//! signature: STREAMINFO, PADDING, APPLICATION, SEEKTABLE, VORBIS_COMMENT
//! (vendor/comments are exposed in [`FlacInfo`]), CUESHEET and PICTURE blocks
//! (the latter are skipped after bounds checks).  Audio frames support:
//!
//! - fixed block size (frame numbers) and variable block size (sample numbers),
//!   with UTF-8-like coded numbers up to 36 bits; the blocking strategy is
//!   taken from the frame headers (it must not change mid-stream), not from
//!   STREAMINFO min/max bounds;
//! - uncommon block sizes and sample rates (8/16-bit extra fields);
//! - mono and stereo streams (independent, left-side, side-right and mid-side
//!   stereo), 4–32 bits per sample;
//! - constant, verbatim, fixed (orders 0–4) and LPC (orders 1–32) subframes;
//! - wasted bits, partitioned Rice residuals with 4-bit and 5-bit parameters,
//!   and escaped partitions;
//! - CRC-8 frame headers, CRC-16 frame footers and the STREAMINFO MD5 audio
//!   checksum.
//!
//! [`AudioBuffer`] stores `f32`; integer samples are scaled by `2^(bits-1)`
//! (8/16/24-bit samples map exactly and round-trip losslessly through a
//! matching [`encode_flac_with_options`]).  Inputs are treated as untrusted:
//! lengths are checked before allocation, multichannel streams return
//! [`crate::error::AudioError::Unsupported`], corrupt/truncated streams return
//! [`crate::error::AudioError::Format`], and decoded size is limited by
//! [`FlacDecodeOptions::max_decoded_samples`].
//!
//! # Encoder
//!
//! [`encode_flac`] / [`encode_flac_with_options`] produce standard native FLAC
//! streams (fixed block size, default 4096 frames):
//!
//! - 8, 16 or 24 bits per sample (default 16); mono or stereo at any sample
//!   rate from 1 Hz to 1 048 575 Hz (STREAMINFO is 20-bit);
//! - quantisation from `f32` (clamped, rounded to nearest) or exact integer
//!   PCM via [`encode_flac_pcm`];
//! - fixed predictors (orders 0–4) with optimal partitioned Rice residuals
//!   (4/5-bit parameters, escaped partitions, partition orders 0–6), constant
//!   and verbatim fallbacks; common trailing zero bits are stripped as
//!   wasted bits (unary-coded) when every non-zero sample shares them;
//! - per-frame stereo decorrelation chosen by encoded size (mid-side,
//!   left-side, right-side or independent);
//! - STREAMINFO with real frame-size bounds, total samples and the MD5 audio
//!   checksum; an optional VORBIS_COMMENT block with the `dsm-audio` vendor
//!   string.
//!
//! Both directions are deterministic and allocation-bounded.  See
//! `docs/FLAC-CODEC.md` for the format notes and interoperability tests.

mod bitio;
mod crc;
mod decoder;
mod encoder;

use std::path::Path;

use crate::buffer::AudioBuffer;
use crate::error::Result;

/// Native FLAC stream marker (`fLaC`).
pub const FLAC_MAGIC: [u8; 4] = *b"fLaC";
/// Default sample rate limit representable in STREAMINFO (20-bit field).
pub const MAX_FLAC_SAMPLE_RATE: u32 = 1_048_575;
/// Minimum bit depth the decoder accepts (FLAC supports 4–32 bits).
pub const MIN_FLAC_BITS_PER_SAMPLE: u8 = 4;
/// Maximum bit depth the decoder accepts.
pub const MAX_FLAC_BITS_PER_SAMPLE: u8 = 32;
/// Bit depths supported by the encoder (24-bit is the highest raw integer
/// depth that maps exactly into `f32`).
pub const ENCODE_FLAC_BIT_DEPTHS: [u8; 3] = [8, 16, 24];
/// Default bit depth of [`encode_flac`].
pub const DEFAULT_FLAC_BITS_PER_SAMPLE: u8 = 16;
/// Default frame block size of [`encode_flac`] (4096 frames).
pub const DEFAULT_FLAC_BLOCK_SIZE: u16 = 4096;
/// Default maximum size of a FLAC file read from disk (64 MiB).
pub const DEFAULT_MAX_FLAC_FILE_BYTES: u64 = 64 * 1024 * 1024;
/// Default maximum number of decoded interleaved samples (16 Mi samples,
/// 64 MiB as `f32`; about 175 s of 48 kHz stereo).
pub const DEFAULT_MAX_FLAC_DECODED_SAMPLES: usize = 16 * 1024 * 1024;

/// Checks for the native FLAC `fLaC` signature.
pub fn is_flac(data: &[u8]) -> bool {
    data.len() >= 4 && data[..4] == FLAC_MAGIC
}

/// Metadata and summary of a decoded (or inspected) FLAC stream.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FlacInfo {
    /// Sample rate in Hz.
    pub sample_rate: u32,
    /// Channel count (the engine supports mono and stereo).
    pub channels: u16,
    /// Bit depth of the stored integer samples (4–32).
    pub bits_per_sample: u8,
    /// Total number of samples per channel from STREAMINFO (`None` when unknown).
    pub total_samples: Option<u64>,
    /// Minimum block size (excluding the last frame).
    pub min_block_size: u16,
    /// Maximum block size.
    pub max_block_size: u16,
    /// Minimum frame size in bytes (0 = unknown).
    pub min_frame_size: u32,
    /// Maximum frame size in bytes (0 = unknown).
    pub max_frame_size: u32,
    /// Vorbis comment vendor string, if present.
    pub vendor: Option<String>,
    /// Vorbis comment fields (`NAME=value`).
    pub comments: Vec<String>,
    /// `true` when the STREAMINFO MD5 checksum was present and verified.
    pub md5_verified: bool,
    /// Number of decoded audio frames (0 for metadata-only inspection).
    pub frames: usize,
}

/// Result of decoding a FLAC stream.
#[derive(Clone, Debug, PartialEq)]
pub struct FlacDecoded {
    /// Decoded PCM audio (native sample rate and channel count, `f32` in `[-1, 1]`).
    pub audio: AudioBuffer,
    /// Stream metadata and decode summary.
    pub info: FlacInfo,
}

/// Limits applied while decoding FLAC.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FlacDecodeOptions {
    /// Verify the STREAMINFO MD5 audio checksum when present (default `true`).
    pub verify_md5: bool,
    /// Maximum number of decoded interleaved samples (default 16 Mi, 64 MiB as `f32`).
    pub max_decoded_samples: usize,
}

impl Default for FlacDecodeOptions {
    fn default() -> Self {
        Self {
            verify_md5: true,
            max_decoded_samples: DEFAULT_MAX_FLAC_DECODED_SAMPLES,
        }
    }
}

impl FlacDecodeOptions {
    /// Creates decode options with an explicit decoded-sample limit.
    pub fn with_max_decoded_samples(max_decoded_samples: usize) -> Self {
        Self {
            verify_md5: true,
            max_decoded_samples,
        }
    }
}

/// Settings for FLAC encoding.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FlacEncodeOptions {
    /// Output bit depth: 8, 16 (default) or 24.
    pub bits_per_sample: u8,
    /// Frame block size in samples (16–65535, default 4096).
    pub block_size: u16,
    /// Include a VORBIS_COMMENT block with the `dsm-audio` vendor string (default `true`).
    pub include_vorbis_comment: bool,
}

impl Default for FlacEncodeOptions {
    fn default() -> Self {
        Self {
            bits_per_sample: DEFAULT_FLAC_BITS_PER_SAMPLE,
            block_size: DEFAULT_FLAC_BLOCK_SIZE,
            include_vorbis_comment: true,
        }
    }
}

/// Parses FLAC metadata without decoding audio frames.
///
/// `info.frames` is `0` and `info.md5_verified` is `false` for metadata-only
/// inspection.  Returns [`crate::error::AudioError::Format`] for malformed
/// metadata and [`crate::error::AudioError::Unsupported`] for
/// multichannel/zero-sample-rate streams.
pub fn read_flac_info(data: &[u8]) -> Result<FlacInfo> {
    decoder::read_info(data)
}

/// Decodes a native FLAC stream with default options.
pub fn decode_flac(data: &[u8]) -> Result<FlacDecoded> {
    decoder::decode(data, FlacDecodeOptions::default())
}

/// Decodes a native FLAC stream with explicit limits.
pub fn decode_flac_with_options(data: &[u8], options: FlacDecodeOptions) -> Result<FlacDecoded> {
    decoder::decode(data, options)
}

/// Reads and decodes a FLAC file (file size limit 64 MiB, default decode options).
pub fn decode_flac_file(path: impl AsRef<Path>) -> Result<FlacDecoded> {
    decoder::decode_file(path.as_ref(), FlacDecodeOptions::default())
}

/// Reads and decodes a FLAC file with explicit decode options.
pub fn decode_flac_file_with_options(
    path: impl AsRef<Path>,
    options: FlacDecodeOptions,
) -> Result<FlacDecoded> {
    decoder::decode_file(path.as_ref(), options)
}

/// Encodes an [`AudioBuffer`] as a native FLAC stream with default options
/// (16-bit, 4096-frame blocks, VORBIS_COMMENT vendor string).
pub fn encode_flac(audio: &AudioBuffer) -> Result<Vec<u8>> {
    encoder::encode(audio, FlacEncodeOptions::default())
}

/// Encodes an [`AudioBuffer`] as a native FLAC stream with explicit options.
pub fn encode_flac_with_options(audio: &AudioBuffer, options: FlacEncodeOptions) -> Result<Vec<u8>> {
    encoder::encode(audio, options)
}

/// Encodes interleaved signed integer PCM directly into a native FLAC stream
/// (no floating-point conversion, exact lossless PCM → FLAC → PCM).
///
/// - `sample_rate`: 1…=1 048 575 Hz;
/// - `channels`: 1 or 2;
/// - `bits_per_sample`: 8, 16 or 24 (must equal `options.bits_per_sample`);
/// - `samples`: interleaved two's-complement values in
///   `-2^(bits-1) ..= 2^(bits-1)-1` (length must be a multiple of `channels`).
///
/// Decoding the result with [`decode_flac`] and scaling by `2^(bits-1)`
/// reproduces the input integers exactly (e.g. 8-bit WAV `U8` maps to signed
/// `byte − 128`; 16-bit PCM maps to `i16`; 24-bit PCM maps to `i24`).
pub fn encode_flac_pcm(
    sample_rate: u32,
    channels: u16,
    bits_per_sample: u8,
    samples: &[i32],
    options: FlacEncodeOptions,
) -> Result<Vec<u8>> {
    encoder::encode_integer(
        sample_rate,
        channels,
        bits_per_sample,
        samples,
        options,
    )
}

/// Encodes an [`AudioBuffer`] and writes it to a FLAC file.
pub fn write_flac_file(
    path: impl AsRef<Path>,
    audio: &AudioBuffer,
    options: FlacEncodeOptions,
) -> Result<()> {
    let bytes = encode_flac_with_options(audio, options)?;
    std::fs::write(path, bytes)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn magic_and_options_defaults() {
        assert!(is_flac(b"fLaC\x00\x00\x00\x22"));
        assert!(!is_flac(b"RIFF"));
        assert!(!is_flac(b"fLa"));
        let decode = FlacDecodeOptions::default();
        assert!(decode.verify_md5);
        assert_eq!(decode.max_decoded_samples, 16 * 1024 * 1024);
        let encode = FlacEncodeOptions::default();
        assert_eq!(encode.bits_per_sample, 16);
        assert_eq!(encode.block_size, 4096);
        assert!(encode.include_vorbis_comment);
        assert_eq!(MAX_FLAC_SAMPLE_RATE, (1 << 20) - 1);
    }
}
