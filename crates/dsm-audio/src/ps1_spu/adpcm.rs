//! PS1 SPU-ADPCM block decoding (clean-room, from public documentation).
//!
//! A block is 16 bytes: header (low nibble = shift, high nibble = filter),
//! flag byte, and 14 bytes holding 28 signed 4-bit nibbles (low nibble
//! first).  The documented reconstruction for one sample is:
//!
//! ```text
//! t   = sign_extend_4(nibble)
//! s   = ((t << 12) >> shift) + ((old * f0 + older * f1 + 32) >> 6)
//! s   = clamp(s, -32768, 32767)
//! older = old; old = s
//! ```
//!
//! Filters 0..=4 use `(f0, f1)` = `(0,0)`, `(60,0)`, `(115,-52)`,
//! `(98,-55)`, `(122,-60)`.  Header filter values above 4 decode as filter 0;
//! reserved shift values 13..=15 behave as shift 9 (public PSX-SPX notes for
//! SPU/XA ADPCM).
//!
//! Unlike the separate "SPU-inspired" codec in [`crate::spu::adpcm`], this
//! module implements the documented hardware arithmetic (rounded predictor,
//! 16-byte block headers, shifted reserved values) and keeps the two-sample
//! predictor history across blocks.

/// Size of one SPU-ADPCM block in bytes.
pub const BLOCK_BYTES: usize = 16;
/// Number of decoded samples per block.
pub const SAMPLES_PER_BLOCK: usize = 28;

/// Flag bit 0: loop end (ENDX is set when the block ends).
pub const FLAG_LOOP_END: u8 = 0x01;
/// Flag bit 1: repeat (if set together with [`FLAG_LOOP_END`], jump to the
/// repeat address; otherwise the voice is muted/released).
pub const FLAG_LOOP_REPEAT: u8 = 0x02;
/// Flag bit 2: loop start (copy the block address to the repeat register).
pub const FLAG_LOOP_START: u8 = 0x04;

/// Predictor coefficients for filters 0..=4: `(f0, f1)` in 64ths.
pub const FILTER_COEFFS: [(i32, i32); 5] = [
    (0, 0),
    (60, 0),
    (115, -52),
    (98, -55),
    (122, -60),
];

/// Header fields of a decoded block.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DecodedBlockHeader {
    /// Effective shift (`0..=12`; reserved 13..=15 map to 9).
    pub shift: u8,
    /// Effective filter (`0..=4`; values above 4 map to 0).
    pub filter: u8,
    /// Raw flag byte (only bits 0..=2 have documented meaning).
    pub flags: u8,
}

impl DecodedBlockHeader {
    /// True when the loop-end flag (bit 0) is set.
    #[inline]
    pub fn loop_end(&self) -> bool {
        self.flags & FLAG_LOOP_END != 0
    }

    /// True when the loop-repeat flag (bit 1) is set.
    #[inline]
    pub fn loop_repeat(&self) -> bool {
        self.flags & FLAG_LOOP_REPEAT != 0
    }

    /// True when the loop-start flag (bit 2) is set.
    #[inline]
    pub fn loop_start(&self) -> bool {
        self.flags & FLAG_LOOP_START != 0
    }

    /// True for the documented "End+Mute" combination (END without REPEAT).
    #[inline]
    pub fn end_mute(&self) -> bool {
        self.loop_end() && !self.loop_repeat()
    }
}

/// Normalizes the raw 4-bit shift nibble: reserved values 13..=15 act as 9.
#[inline]
pub fn normalize_shift(raw_shift: u8) -> u8 {
    let shift = raw_shift & 0x0F;
    if shift > 12 {
        9
    } else {
        shift
    }
}

/// Normalizes the raw 4-bit filter nibble: values above 4 act as filter 0.
#[inline]
pub fn normalize_filter(raw_filter: u8) -> u8 {
    let filter = raw_filter & 0x0F;
    if filter <= 4 {
        filter
    } else {
        0
    }
}

#[inline]
fn clamp_i16(value: i32) -> i16 {
    value.clamp(i16::MIN as i32, i16::MAX as i32) as i16
}

/// Decodes one 16-byte SPU-ADPCM block into 28 samples.
///
/// `prev1` is the most recently decoded sample (`old`), `prev2` the one
/// before it (`older`).  Both are updated to the last two samples of this
/// block.  On Key On the caller normally resets them to zero; between blocks
/// of the same voice they carry over (the hardware predictor state is not
/// reset per block).
///
/// The routine never panics for arbitrary input bytes.
pub fn decode_block(
    block: &[u8; BLOCK_BYTES],
    prev1: &mut i16,
    prev2: &mut i16,
    out: &mut [i16; SAMPLES_PER_BLOCK],
) -> DecodedBlockHeader {
    let shift = normalize_shift(block[0] & 0x0F);
    let filter = normalize_filter(block[0] >> 4);
    let flags = block[1];
    let (f0, f1) = FILTER_COEFFS[filter as usize];

    let mut old = *prev1 as i32;
    let mut older = *prev2 as i32;
    let mut index = 0usize;

    for &byte in &block[2..BLOCK_BYTES] {
        for nibble in [byte & 0x0F, byte >> 4] {
            let t = (((nibble ^ 8) as i32) - 8) << 12;
            let residual = t >> shift;
            let prediction = (old * f0 + older * f1 + 32) >> 6;
            let sample = clamp_i16(residual + prediction);
            out[index] = sample;
            index += 1;
            older = old;
            old = sample as i32;
        }
    }

    *prev1 = old as i16;
    *prev2 = older as i16;

    DecodedBlockHeader {
        shift,
        filter,
        flags,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_block(header: u8, flags: u8, data: &[(usize, u8)]) -> [u8; BLOCK_BYTES] {
        let mut block = [0u8; BLOCK_BYTES];
        block[0] = header;
        block[1] = flags;
        for &(index, byte) in data {
            block[2 + index] = byte;
        }
        block
    }

    #[test]
    fn zero_filter_nibbles_are_exact() {
        // Shift 12: residual = signed nibble value.
        let block = make_block(
            0x0C,
            FLAG_LOOP_END | FLAG_LOOP_START,
            &[(0, 0x21), (1, 0xF0), (2, 0x88)],
        );
        let mut prev1 = 0i16;
        let mut prev2 = 0i16;
        let mut out = [0i16; SAMPLES_PER_BLOCK];
        let header = decode_block(&block, &mut prev1, &mut prev2, &mut out);
        assert_eq!(header.shift, 12);
        assert_eq!(header.filter, 0);
        assert_eq!(&out[..6], &[1, 2, 0, -1, -8, -8]);
        assert!(out[6..].iter().all(|&s| s == 0));
        assert!(header.loop_end() && !header.loop_repeat() && header.loop_start());
        assert!(header.end_mute());
    }

    #[test]
    fn reserved_shift_13_acts_as_9() {
        // 7 * 4096 >> 9 = 56, then nibble 0.
        let block = make_block(0x0D, 0x00, &[(0, 0x07)]);
        let mut prev1 = 0;
        let mut prev2 = 0;
        let mut out = [0i16; SAMPLES_PER_BLOCK];
        let header = decode_block(&block, &mut prev1, &mut prev2, &mut out);
        assert_eq!(header.shift, 9);
        assert_eq!(&out[..2], &[56, 0]);
    }

    #[test]
    fn invalid_filter_acts_as_zero_and_predictor_rounding_is_documented() {
        // Header 0x10: filter 1, shift 12 (residual equals the nibble).
        let mut block = [0u8; BLOCK_BYTES];
        block[0] = 0x10;
        block[2] = 0x87; // nibble 7 then nibble -8
        let mut prev1 = 0;
        let mut prev2 = 0;
        let mut out = [0i16; SAMPLES_PER_BLOCK];
        let header = decode_block(&block, &mut prev1, &mut prev2, &mut out);
        assert_eq!(header.filter, 1);
        assert_eq!(out[0], 28672);
        assert_eq!(out[1], -5888);
        assert_eq!(out[2], -5520);
        assert_eq!(prev1, out[27]);
        assert_eq!(prev2, out[26]);

        // Filter nibble 7 maps to filter 0.
        let mut invalid = [0u8; BLOCK_BYTES];
        invalid[0] = 0x7C;
        invalid[2] = 0x01;
        let mut p1 = 1234;
        let mut p2 = -4321;
        let header = decode_block(&invalid, &mut p1, &mut p2, &mut out);
        assert_eq!(header.filter, 0);
        assert_eq!(&out[..2], &[1, 0]);
    }

    #[test]
    fn predictor_history_carries_across_blocks() {
        let mut first = [0u8; BLOCK_BYTES];
        first[0] = 0x0C; // filter 0, shift 12
        for b in &mut first[2..] {
            *b = 0x88; // -8 -> accumulates to -8 * 28 = -224
        }
        let mut prev1 = 0;
        let mut prev2 = 0;
        let mut out = [0i16; SAMPLES_PER_BLOCK];
        let _ = decode_block(&first, &mut prev1, &mut prev2, &mut out);
        assert_eq!(out[27], -8);
        assert_eq!(prev1, -8);
        assert_eq!(prev2, -8);

        let mut second = [0u8; BLOCK_BYTES];
        second[0] = 0x10; // filter 1, shift 12, zero nibbles
        let _ = decode_block(&second, &mut prev1, &mut prev2, &mut out);
        // Prediction follows (old * 60 + 32) >> 6 = (-8 * 60 + 32) >> 6 = -7.
        assert_eq!(out[0], -7);
        assert_eq!(out[1], (-7 * 60 + 32) >> 6);
        assert_ne!(out[0], -8, "block 2 must continue from the previous history, not a fresh buffer");
    }

    #[test]
    fn arbitrary_bytes_never_panic_and_are_deterministic() {
        for seed in 0u32..256 {
            let mut block = [0u8; BLOCK_BYTES];
            let mut x = seed.wrapping_mul(0x9E37_79B9) ^ 0xA5A5_5A5A;
            for b in &mut block {
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                *b = x as u8;
            }
            let mut a1 = 0;
            let mut a2 = 0;
            let mut b1 = 0;
            let mut b2 = 0;
            let mut out_a = [0i16; SAMPLES_PER_BLOCK];
            let mut out_b = [0i16; SAMPLES_PER_BLOCK];
            let ha = decode_block(&block, &mut a1, &mut a2, &mut out_a);
            let hb = decode_block(&block, &mut b1, &mut b2, &mut out_b);
            assert_eq!(ha, hb);
            assert_eq!(out_a, out_b);
            assert_eq!((a1, a2), (b1, b2));
        }
    }
}
