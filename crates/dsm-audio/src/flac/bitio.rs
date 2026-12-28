//! MSB-first bit reader/writer used by the FLAC codec.
//!
//! FLAC stores frame headers and metadata at byte boundaries, but subframe
//! headers, warm-up samples, LPC coefficients and Rice-coded residuals are
//! packed MSB-first without byte alignment.  The reader treats every input as
//! untrusted: all reads check for exhaustion and unary codes are bounded.

use crate::error::{AudioError, Result};

/// MSB-first reader over a byte slice.
pub(crate) struct BitReader<'a> {
    data: &'a [u8],
    bit_pos: usize,
}

impl<'a> BitReader<'a> {
    pub(crate) fn new(data: &'a [u8]) -> Self {
        Self { data, bit_pos: 0 }
    }

    /// Number of unread bits.
    pub(crate) fn bits_left(&self) -> usize {
        self.data.len().saturating_mul(8).saturating_sub(self.bit_pos)
    }

    /// Number of whole bytes consumed so far (rounded up).
    pub(crate) fn bytes_consumed(&self) -> usize {
        (self.bit_pos + 7) / 8
    }

    /// Reads `n` bits (0…=64) and returns them right-aligned.
    pub(crate) fn read_bits(&mut self, n: u32) -> Result<u64> {
        if n > 64 {
            return Err(AudioError::InvalidArgument(format!(
                "cannot read {n} bits at once"
            )));
        }
        if n == 0 {
            return Ok(0);
        }
        if n as usize > self.bits_left() {
            return Err(AudioError::Format(
                "truncated FLAC bitstream".to_string(),
            ));
        }
        let mut out = 0_u64;
        let mut remaining = n;
        while remaining > 0 {
            let byte_index = self.bit_pos / 8;
            let bit_in_byte = self.bit_pos % 8;
            let available = 8 - bit_in_byte;
            let take = remaining.min(available as u32);
            let shift = available as u32 - take;
            let mask = if take == 8 {
                0xFF_u8
            } else {
                ((1_u16 << take) - 1) as u8
            };
            let chunk = (self.data[byte_index] >> shift) & mask;
            out = (out << take) | chunk as u64;
            self.bit_pos += take as usize;
            remaining -= take;
        }
        Ok(out)
    }

    /// Reads `n` bits (1…=64) as a signed two's-complement integer.
    pub(crate) fn read_signed(&mut self, n: u32) -> Result<i64> {
        if n == 0 || n > 64 {
            return Err(AudioError::InvalidArgument(format!(
                "invalid signed bit width {n}"
            )));
        }
        let raw = self.read_bits(n)?;
        if n == 64 {
            return Ok(raw as i64);
        }
        Ok(((raw << (64 - n)) as i64) >> (64 - n))
    }

    /// Counts zero bits up to and including the terminating one bit.
    ///
    /// Returns the number of zeros.  Fails when more than `max_zeros` zeros
    /// occur or the stream ends before a one bit.
    pub(crate) fn read_unary(&mut self, max_zeros: u32) -> Result<u32> {
        let mut zeros = 0_u32;
        loop {
            // Skip whole zero bytes quickly while byte-aligned.
            if self.bit_pos % 8 == 0 && self.bit_pos + 8 <= self.data.len() * 8 {
                let byte = self.data[self.bit_pos / 8];
                if byte == 0 {
                    if zeros.saturating_add(8) > max_zeros {
                        return Err(AudioError::Format(
                            "unary code exceeds the allowed length".to_string(),
                        ));
                    }
                    zeros += 8;
                    self.bit_pos += 8;
                    if zeros > max_zeros {
                        return Err(AudioError::Format(
                            "unary code exceeds the allowed length".to_string(),
                        ));
                    }
                    continue;
                }
            }
            if self.read_bits(1)? == 1 {
                return Ok(zeros);
            }
            zeros += 1;
            if zeros > max_zeros {
                return Err(AudioError::Format(
                    "unary code exceeds the allowed length".to_string(),
                ));
            }
        }
    }

    /// Reads zero padding up to the next byte boundary and rejects non-zero
    /// padding bits.
    pub(crate) fn align_to_byte(&mut self) -> Result<()> {
        let remainder = self.bit_pos % 8;
        if remainder != 0 {
            let pad = self.read_bits((8 - remainder) as u32)?;
            if pad != 0 {
                return Err(AudioError::Format(
                    "non-zero FLAC padding bits".to_string(),
                ));
            }
        }
        Ok(())
    }
}

/// MSB-first bit writer.  Bytes are kept zero-padded in the unused low bits
/// of the last byte so the buffer can be inspected at any time.
pub(crate) struct BitWriter {
    bytes: Vec<u8>,
    bit_len: usize,
}

impl BitWriter {
    pub(crate) fn new() -> Self {
        Self {
            bytes: Vec::new(),
            bit_len: 0,
        }
    }

    /// Number of bits written so far.
    pub(crate) fn bit_len(&self) -> usize {
        self.bit_len
    }

    /// Appends the low `n` bits (0…=64) of `value`, MSB first.
    pub(crate) fn write_bits(&mut self, mut value: u64, mut n: u32) {
        while n > 0 {
            let used = self.bit_len % 8;
            if used == 0 {
                self.bytes.push(0);
            }
            let free = 8 - used;
            let take = n.min(free as u32);
            let drop = n - take;
            let mask = if take == 64 {
                u64::MAX
            } else {
                (1_u64 << take) - 1
            };
            let chunk = ((value >> drop) & mask) as u8;
            let last = self.bytes.last_mut().expect("byte was just pushed");
            *last |= chunk << (free as u32 - take);
            self.bit_len += take as usize;
            n -= take;
            value &= if drop == 64 { 0 } else { (1_u64 << drop) - 1 };
        }
    }

    /// Appends the low `n` bits of `value` as a two's-complement integer.
    pub(crate) fn write_signed(&mut self, value: i64, n: u32) {
        debug_assert!((1..=64).contains(&n));
        if n == 64 {
            self.write_bits(value as u64, 64);
        } else {
            let mask = (1_u64 << n) - 1;
            self.write_bits((value as u64) & mask, n);
        }
    }

    /// Writes `zeros` zero bits followed by a one bit.
    pub(crate) fn write_unary(&mut self, zeros: u32) {
        let mut left = zeros;
        while left >= 32 {
            self.write_bits(0, 32);
            left -= 32;
        }
        if left > 0 {
            self.write_bits(0, left);
        }
        self.write_bits(1, 1);
    }

    /// Appends whole bytes; requires byte alignment.
    pub(crate) fn write_aligned_bytes(&mut self, data: &[u8]) {
        debug_assert_eq!(self.bit_len % 8, 0);
        self.bytes.extend_from_slice(data);
        self.bit_len += data.len() * 8;
    }

    /// Appends `bit_len` bits from `bytes` (MSB first within each byte).
    pub(crate) fn append_bits(&mut self, bytes: &[u8], bit_len: usize) {
        debug_assert!(bit_len <= bytes.len() * 8);
        let mut remaining = bit_len;
        let mut index = 0;
        while remaining >= 32 {
            let word = u32::from_be_bytes([
                bytes[index],
                bytes[index + 1],
                bytes[index + 2],
                bytes[index + 3],
            ]);
            self.write_bits(word as u64, 32);
            index += 4;
            remaining -= 32;
        }
        if remaining > 0 {
            let mut value = 0_u64;
            for i in 0..remaining.div_ceil(8) {
                value = (value << 8) | bytes[index + i] as u64;
            }
            let extra = remaining.div_ceil(8) * 8 - remaining;
            let masked = value >> extra;
            self.write_bits(masked, remaining as u32);
        }
    }

    /// Pads with zero bits to the next byte boundary.
    pub(crate) fn align_to_byte(&mut self) {
        let remainder = self.bit_len % 8;
        if remainder != 0 {
            self.write_bits(0, (8 - remainder) as u32);
        }
    }

    /// Borrows the written bytes (unused low bits of the last byte are zero).
    pub(crate) fn bytes_ref(&self) -> &[u8] {
        &self.bytes
    }

    /// Returns the written bytes (unused low bits of the last byte are zero).
    pub(crate) fn into_bytes(self) -> Vec<u8> {
        self.bytes
    }
}

/// Reads a big-endian `u24` from three bytes.
pub(crate) fn be24(bytes: &[u8]) -> u32 {
    ((bytes[0] as u32) << 16) | ((bytes[1] as u32) << 8) | bytes[2] as u32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bit_roundtrip_handles_unaligned_widths() {
        let mut w = BitWriter::new();
        w.write_bits(0b101, 3);
        w.write_bits(0xABCD, 16);
        w.write_signed(-3, 3); // 101
        w.write_unary(2); // 001
        w.write_bits(0, 0);
        let bits = w.bit_len();
        assert_eq!(bits, 3 + 16 + 3 + 3);
        w.align_to_byte();
        let bytes = w.into_bytes();
        let mut r = BitReader::new(&bytes);
        assert_eq!(r.read_bits(3).unwrap(), 0b101);
        assert_eq!(r.read_bits(16).unwrap(), 0xABCD);
        assert_eq!(r.read_signed(3).unwrap(), -3);
        assert_eq!(r.read_unary(10).unwrap(), 2);
        r.align_to_byte().unwrap();
        assert_eq!(r.bits_left(), 0);
    }

    #[test]
    fn reader_rejects_truncation_and_bad_padding() {
        let data = [0xFF_u8];
        let mut r = BitReader::new(&data);
        assert_eq!(r.read_bits(8).unwrap(), 0xFF);
        assert!(r.read_bits(1).is_err());

        // 0b1111_1111: after 7 ones the single padding bit is 1 (must be 0).
        let bad = [0b1111_1111_u8];
        let mut r = BitReader::new(&bad);
        assert_eq!(r.read_bits(7).unwrap(), 0x7F);
        assert!(r.align_to_byte().is_err());

        // Unary limit.
        let zeros = [0_u8; 8];
        let mut r = BitReader::new(&zeros);
        assert!(r.read_unary(16).is_err());
    }

    #[test]
    fn append_bits_preserves_bit_stream() {
        let mut a = BitWriter::new();
        a.write_bits(0b1101, 4);
        a.write_bits(0x5A, 8);
        let bytes_a = a.into_bytes();
        let bits_a = 12;

        let mut b = BitWriter::new();
        b.write_bits(0b01, 2);
        b.append_bits(&bytes_a, bits_a);
        b.write_bits(0b111, 3);
        b.align_to_byte();
        let bytes = b.into_bytes();

        let mut r = BitReader::new(&bytes);
        assert_eq!(r.read_bits(2).unwrap(), 0b01);
        assert_eq!(r.read_bits(4).unwrap(), 0b1101);
        assert_eq!(r.read_bits(8).unwrap(), 0x5A);
        assert_eq!(r.read_bits(3).unwrap(), 0b111);
        r.align_to_byte().unwrap();
        assert_eq!(r.bits_left(), 0);
    }
}
