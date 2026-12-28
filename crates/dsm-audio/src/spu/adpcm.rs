//! PS1-style SPU ADPCM block codec (16-byte blocks, 28 samples per block).
//!
//! Original implementation written from the publicly documented block layout:
//!
//! - byte 0: low nibble = shift (`0..=15`), high nibble = filter (`0..=4`;
//!   values above 4 are treated as filter 0 on decode);
//! - byte 1: flags — bit 0 `END`, bit 1 `REPEAT` (loop), bit 2 `LOOP_START`;
//! - bytes 2..=15: 28 signed 4-bit nibbles, low nibble first.
//!
//! Each decoded sample is:
//!
//! ```text
//! nibble = sign_extend_4(n)
//! scaled = (nibble << 12) >> shift            (arithmetic shifts)
//! pred   = (prev1 * c1[filter] >> 6) + (prev2 * c2[filter] >> 6)
//! sample = clamp(scaled + pred, -32768, 32767)
//! ```
//!
//! with `c1 = [0, 60, 115, 98, 122]` and `c2 = [0, 0, -52, -55, -60]`.
//!
//! This is **not** a hardware-exact emulation of the PS1 SPU and does not copy
//! code from any emulator; it is a compatible ADPCM container + decoder used
//! by the "SPU-inspired" mode. The encoder is our own greedy per-block search
//! over all 5 filters and 13 shifts and is only meant to produce valid,
//! reasonably clean blocks.

use crate::error::{AudioError, Result};

/// Bytes per ADPCM block.
pub const BLOCK_BYTES: usize = 16;
/// Decoded samples per ADPCM block.
pub const SAMPLES_PER_BLOCK: usize = 28;

/// Block flag: last block of a sample.
pub const FLAG_END: u8 = 0x01;
/// Block flag: loop back to the loop-start block after this block.
pub const FLAG_REPEAT: u8 = 0x02;
/// Block flag: this block is the loop start address.
pub const FLAG_LOOP_START: u8 = 0x04;

const FILTER_COEFFS: [(i32, i32); 5] = [
    (0, 0),
    (60, 0),
    (115, -52),
    (98, -55),
    (122, -60),
];

/// ADPCM predictor history (two previously decoded samples).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AdpcmState {
    /// Most recently decoded sample.
    pub prev1: i16,
    /// Sample before `prev1`.
    pub prev2: i16,
}

/// Header information of a decoded block.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AdpcmBlockHeader {
    /// Shift nibble (`0..=15`).
    pub shift: u8,
    /// Effective filter (`0..=4`; out-of-range nibbles decode as filter 0).
    pub filter: u8,
    /// Flag byte (`FLAG_END | FLAG_REPEAT | FLAG_LOOP_START`).
    pub flags: u8,
}

impl AdpcmBlockHeader {
    /// True when the END flag is set.
    pub fn is_end(&self) -> bool {
        self.flags & FLAG_END != 0
    }
    /// True when the REPEAT (loop) flag is set.
    pub fn is_repeat(&self) -> bool {
        self.flags & FLAG_REPEAT != 0
    }
    /// True when the LOOP_START flag is set.
    pub fn is_loop_start(&self) -> bool {
        self.flags & FLAG_LOOP_START != 0
    }
}

/// Decodes one 16-byte ADPCM block into 28 `i16` samples, updating `state`.
///
/// Never panics: any byte pattern is valid; nibbles with filter > 4 use
/// filter 0, and all outputs are clamped to the `i16` range.
pub fn decode_block(
    block: &[u8; BLOCK_BYTES],
    state: &mut AdpcmState,
    out: &mut [i16; SAMPLES_PER_BLOCK],
) -> AdpcmBlockHeader {
    let shift = block[0] & 0x0F;
    let raw_filter = block[0] >> 4;
    let filter = if raw_filter <= 4 { raw_filter } else { 0 };
    let flags = block[1];
    let (c1, c2) = FILTER_COEFFS[filter as usize];

    let mut prev1 = state.prev1 as i32;
    let mut prev2 = state.prev2 as i32;
    let mut index = 0_usize;
    for &byte in &block[2..16] {
        for nibble_byte in [byte & 0x0F, byte >> 4] {
            let nibble = if nibble_byte >= 8 {
                nibble_byte as i32 - 16
            } else {
                nibble_byte as i32
            };
            let scaled = (nibble << 12) >> shift;
            let prediction = ((prev1 * c1) >> 6).wrapping_add((prev2 * c2) >> 6);
            let sample = (scaled + prediction).clamp(i16::MIN as i32, i16::MAX as i32);
            out[index] = sample as i16;
            index += 1;
            prev2 = prev1;
            prev1 = sample;
        }
    }

    state.prev1 = prev1 as i16;
    state.prev2 = prev2 as i16;
    AdpcmBlockHeader {
        shift,
        filter,
        flags,
    }
}

fn simulate_block(
    samples: &[i16; SAMPLES_PER_BLOCK],
    start: AdpcmState,
    filter: u8,
    shift: u8,
    packed: &mut [u8; 14],
) -> (u64, AdpcmState) {
    let (c1, c2) = FILTER_COEFFS[filter as usize];
    let step = (4096_i32 >> shift).max(1);
    let mut prev1 = start.prev1 as i32;
    let mut prev2 = start.prev2 as i32;
    let mut error = 0_u64;

    for (i, &target) in samples.iter().enumerate() {
        let target = target as i32;
        let prediction = ((prev1 * c1) >> 6).wrapping_add((prev2 * c2) >> 6);
        let residual = target - prediction;
        let rounded = if residual >= 0 {
            (residual + step / 2) / step
        } else {
            -((-residual + step / 2) / step)
        };
        let nibble = rounded.clamp(-8, 7);
        let scaled = (nibble << 12) >> shift;
        let decoded = (prediction + scaled).clamp(i16::MIN as i32, i16::MAX as i32);
        let diff = (target - decoded) as i64;
        error = error.saturating_add((diff * diff) as u64);
        prev2 = prev1;
        prev1 = decoded;

        let nibble_bits = (nibble & 0x0F) as u8;
        if i % 2 == 0 {
            packed[i / 2] = nibble_bits;
        } else {
            packed[i / 2] |= nibble_bits << 4;
        }
    }

    (
        error,
        AdpcmState {
            prev1: prev1 as i16,
            prev2: prev2 as i16,
        },
    )
}

fn encode_best_block(
    samples: &[i16; SAMPLES_PER_BLOCK],
    start: AdpcmState,
    flags: u8,
) -> ([u8; BLOCK_BYTES], AdpcmState) {
    let mut best_error = u64::MAX;
    let mut best_filter = 0_u8;
    let mut best_shift = 0_u8;
    let mut best_packed = [0_u8; 14];
    let mut best_state = start;
    let mut scratch = [0_u8; 14];

    // Deterministic exhaustive search: 5 filters x 13 shifts (0..=12).
    for filter in 0..=4_u8 {
        for shift in 0..=12_u8 {
            let (error, end_state) = simulate_block(samples, start, filter, shift, &mut scratch);
            if error < best_error {
                best_error = error;
                best_filter = filter;
                best_shift = shift;
                best_packed = scratch;
                best_state = end_state;
            }
        }
    }

    let mut block = [0_u8; BLOCK_BYTES];
    block[0] = (best_filter << 4) | best_shift;
    block[1] = flags;
    block[2..16].copy_from_slice(&best_packed);
    (block, best_state)
}

fn encode_internal(samples: &[i16], block_flags: &[u8]) -> Vec<u8> {
    let blocks = samples.len().div_ceil(SAMPLES_PER_BLOCK);
    debug_assert_eq!(block_flags.len(), blocks);
    let mut out = Vec::with_capacity(blocks * BLOCK_BYTES);
    let mut state = AdpcmState::default();
    for (block_index, &flags) in block_flags.iter().enumerate() {
        let start = block_index * SAMPLES_PER_BLOCK;
        let mut chunk = [0_i16; SAMPLES_PER_BLOCK];
        let end = (start + SAMPLES_PER_BLOCK).min(samples.len());
        if start < samples.len() {
            chunk[..end - start].copy_from_slice(&samples[start..end]);
        }
        let (block, next_state) = encode_best_block(&chunk, state, flags);
        out.extend_from_slice(&block);
        state = next_state;
    }
    out
}

/// Encodes `samples` into ADPCM blocks with caller-provided flags per block.
///
/// The number of blocks is `ceil(samples.len() / 28)`; the final block is
/// zero-padded. `block_flags.len()` must equal the block count, otherwise
/// [`AudioError::InvalidArgument`] is returned. An empty sample yields an
/// empty byte vector (and requires empty `block_flags`).
pub fn encode_adpcm_blocks(samples: &[i16], block_flags: &[u8]) -> Result<Vec<u8>> {
    let blocks = samples.len().div_ceil(SAMPLES_PER_BLOCK);
    if block_flags.len() != blocks {
        return Err(AudioError::InvalidArgument(format!(
            "expected {blocks} block flags for {} samples, got {}",
            samples.len(),
            block_flags.len()
        )));
    }
    Ok(encode_internal(samples, block_flags))
}

/// Encodes a non-looped sample: only the last block gets [`FLAG_END`].
pub fn encode_adpcm(samples: &[i16]) -> Vec<u8> {
    let blocks = samples.len().div_ceil(SAMPLES_PER_BLOCK);
    let mut flags = vec![0_u8; blocks];
    if let Some(last) = flags.last_mut() {
        *last |= FLAG_END;
    }
    encode_internal(samples, &flags)
}

/// Encodes a sample that loops over its whole length: the first block gets
/// [`FLAG_LOOP_START`], the last block gets [`FLAG_END | FLAG_REPEAT`].
pub fn encode_adpcm_looped(samples: &[i16]) -> Vec<u8> {
    let blocks = samples.len().div_ceil(SAMPLES_PER_BLOCK);
    let mut flags = vec![0_u8; blocks];
    if let Some(first) = flags.first_mut() {
        *first |= FLAG_LOOP_START;
    }
    if let Some(last) = flags.last_mut() {
        *last |= FLAG_END | FLAG_REPEAT;
    }
    encode_internal(samples, &flags)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hand_crafted_zero_filter_block_decodes_exact_nibbles() {
        // filter 0, shift 12 -> each nibble contributes exactly 1 LSB.
        let mut block = [0u8; BLOCK_BYTES];
        block[0] = 0x0C; // filter 0, shift 12
        block[1] = FLAG_END | FLAG_LOOP_START;
        block[2] = 0x21; // low nibble first: sample 0 = 1, sample 1 = 2
        block[3] = 0xF0; // sample 2 = 0, sample 3 = -1
        block[4] = 0x88; // sample 4 = -8, sample 5 = -8
        let mut state = AdpcmState::default();
        let mut out = [0i16; SAMPLES_PER_BLOCK];
        let header = decode_block(&block, &mut state, &mut out);
        assert_eq!(header.shift, 12);
        assert_eq!(header.filter, 0);
        assert_eq!(header.flags, FLAG_END | FLAG_LOOP_START);
        assert!(header.is_end());
        assert!(!header.is_repeat());
        assert!(header.is_loop_start());
        assert_eq!(&out[..6], &[1, 2, 0, -1, -8, -8]);
        assert!(out[6..].iter().all(|&s| s == 0));
        assert_eq!(state.prev1, 0);
        assert_eq!(state.prev2, 0);

        block[1] = FLAG_END | FLAG_REPEAT;
        let header = decode_block(&block, &mut state, &mut out);
        assert!(header.is_end() && header.is_repeat() && !header.is_loop_start());
    }

    #[test]
    fn filter_one_prediction_follows_the_documented_formula() {
        // filter 1, shift 12: sample 0 = 4, following zero nibbles decay as
        // prev1*60>>6: 4 -> 3 -> 2 -> 1 -> 0.
        let mut block = [0u8; BLOCK_BYTES];
        block[0] = 0x1C; // filter 1, shift 12
        block[2] = 0x04; // sample 0 nibble = 4, sample 1 nibble = 0
        let mut state = AdpcmState::default();
        let mut out = [0i16; SAMPLES_PER_BLOCK];
        let header = decode_block(&block, &mut state, &mut out);
        assert_eq!((header.filter, header.shift), (1, 12));
        assert_eq!(&out[..6], &[4, 3, 2, 1, 0, 0]);
        assert_eq!(state.prev1, 0);
        assert_eq!(state.prev2, 0);
    }

    #[test]
    fn invalid_filter_nibbles_decode_as_filter_zero() {
        let mut block = [0u8; BLOCK_BYTES];
        block[0] = 0x5C; // raw filter 5 -> treated as 0, shift 12
        block[2] = 0x01; // sample 0 = 1, sample 1 = 0
        let mut state = AdpcmState::default();
        let mut out = [0i16; SAMPLES_PER_BLOCK];
        let header = decode_block(&block, &mut state, &mut out);
        assert_eq!(header.filter, 0);
        assert_eq!(&out[..2], &[1, 0]);
    }

    #[test]
    fn output_is_clamped_to_i16_range() {
        // shift 0, filter 1, nibble 7 repeated: the predictor grows and
        // saturates at i16::MAX.
        let mut block = [0u8; BLOCK_BYTES];
        block[0] = 0x10; // filter 1, shift 0
        for byte in &mut block[2..16] {
            *byte = 0x77;
        }
        let mut state = AdpcmState::default();
        let mut out = [0i16; SAMPLES_PER_BLOCK];
        let _ = decode_block(&block, &mut state, &mut out);
        assert!(out.iter().any(|&s| s == i16::MAX));
        assert!(out.iter().all(|&s| s >= i16::MIN));

        // Negative extreme: filter 0, shift 0, nibbles -8 -> -32768 exactly.
        let mut block = [0u8; BLOCK_BYTES];
        block[0] = 0x00;
        for byte in &mut block[2..16] {
            *byte = 0x88;
        }
        let mut state = AdpcmState::default();
        let _ = decode_block(&block, &mut state, &mut out);
        assert!(out.iter().all(|&s| s == i16::MIN));
    }

    #[test]
    fn encoder_roundtrip_sine_quality_and_block_layout() {
        let frames = 2000_usize;
        let samples: Vec<i16> = (0..frames)
            .map(|i| {
                let t = i as f64 / 44_100.0;
                (0.6 * i16::MAX as f64 * (2.0 * std::f64::consts::PI * 440.0 * t).sin()) as i16
            })
            .collect();
        let encoded = encode_adpcm(&samples);
        let blocks = frames.div_ceil(SAMPLES_PER_BLOCK);
        assert_eq!(encoded.len(), blocks * BLOCK_BYTES);

        let mut state = AdpcmState::default();
        let mut decoded = Vec::with_capacity(blocks * SAMPLES_PER_BLOCK);
        let mut last_header = None;
        for block_index in 0..blocks {
            let block: &[u8; BLOCK_BYTES] = encoded[block_index * BLOCK_BYTES..]
                .first_chunk::<BLOCK_BYTES>()
                .unwrap();
            let mut out = [0i16; SAMPLES_PER_BLOCK];
            let header = decode_block(block, &mut state, &mut out);
            if block_index + 1 < blocks {
                assert!(!header.is_end());
            }
            last_header = Some(header);
            decoded.extend_from_slice(&out);
        }
        let last = last_header.unwrap();
        assert!(last.is_end());
        assert!(!last.is_repeat());

        let mut signal = 0.0_f64;
        let mut noise = 0.0_f64;
        for (orig, dec) in samples.iter().zip(&decoded) {
            let o = *orig as f64;
            let e = o - *dec as f64;
            signal += o * o;
            noise += e * e;
        }
        let snr_db = 10.0 * (signal / noise.max(1.0)).log10();
        assert!(snr_db > 20.0, "ADPCM sine SNR too low: {snr_db:.1} dB");
        assert_eq!(encode_adpcm(&samples), encoded, "encoder must be deterministic");
    }

    #[test]
    fn silence_roundtrips_to_exact_silence() {
        let samples = vec![0_i16; 100];
        let encoded = encode_adpcm(&samples);
        let mut state = AdpcmState::default();
        let mut out = [0i16; SAMPLES_PER_BLOCK];
        let block: &[u8; BLOCK_BYTES] = encoded[..BLOCK_BYTES].try_into().unwrap();
        let header = decode_block(block, &mut state, &mut out);
        assert_eq!(header.shift, 0);
        assert_eq!(out, [0i16; SAMPLES_PER_BLOCK]);
    }

    #[test]
    fn looped_flags_are_placed_on_first_and_last_blocks() {
        let samples: Vec<i16> = (0..100).map(|i| (i * 50) as i16).collect();
        let looped = encode_adpcm_looped(&samples);
        let non_looped = encode_adpcm(&samples);
        let blocks = samples.len().div_ceil(SAMPLES_PER_BLOCK);
        assert_eq!(looped.len(), blocks * BLOCK_BYTES);
        assert_eq!(non_looped.len(), blocks * BLOCK_BYTES);

        let flag_at = |data: &[u8], block: usize| data[block * BLOCK_BYTES + 1];
        for block in 0..blocks {
            let expected_looped = if blocks == 1 {
                FLAG_LOOP_START | FLAG_END | FLAG_REPEAT
            } else if block == 0 {
                FLAG_LOOP_START
            } else if block == blocks - 1 {
                FLAG_END | FLAG_REPEAT
            } else {
                0
            };
            assert_eq!(flag_at(&looped, block), expected_looped, "loop block {block}");
            let expected_plain = if block == blocks - 1 { FLAG_END } else { 0 };
            assert_eq!(flag_at(&non_looped, block), expected_plain, "plain block {block}");
        }

        // Single-block looped sample carries all three flags on its only block.
        let single = encode_adpcm_looped(&[100_i16; 10]);
        assert_eq!(single.len(), BLOCK_BYTES);
        assert_eq!(single[1], FLAG_LOOP_START | FLAG_END | FLAG_REPEAT);
    }

    #[test]
    fn encode_adpcm_blocks_validates_flag_count() {
        let samples = vec![0_i16; 28];
        assert!(encode_adpcm_blocks(&samples, &[0]).is_ok());
        assert!(encode_adpcm_blocks(&samples, &[]).is_err());
        assert!(encode_adpcm_blocks(&samples, &[0, 0]).is_err());
        assert!(encode_adpcm_blocks(&[], &[]).unwrap().is_empty());
        assert!(matches!(
            encode_adpcm_blocks(&[], &[0]),
            Err(AudioError::InvalidArgument(_))
        ));
    }
}
