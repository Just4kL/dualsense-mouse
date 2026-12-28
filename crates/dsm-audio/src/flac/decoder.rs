//! FLAC decoder: native FLAC streams (RFC 9639), mono/stereo, 4–32 bits per
//! sample, constant/verbatim/fixed/LPC subframes, Rice (4/5-bit parameters)
//! and escaped partitions, wasted bits, stereo decorrelation, CRC-8/CRC-16
//! and the STREAMINFO MD5 audio checksum.

use std::path::Path;

use super::bitio::{be24, BitReader};
use super::crc::{crc16, crc8, Md5};
use super::{
    FlacDecodeOptions, FlacDecoded, FlacInfo, DEFAULT_MAX_FLAC_FILE_BYTES,
    MAX_FLAC_BITS_PER_SAMPLE, MIN_FLAC_BITS_PER_SAMPLE,
};
use crate::buffer::AudioBuffer;
use crate::error::{AudioError, Result};

/// Upper bound for zero bits in a single Rice unary code.  A 64 MiB input can
/// never contain this many zero bits, so this only guards against overflow.
const MAX_RICE_UNARY_ZEROS: u32 = u32::MAX / 2;
/// Maximum LPC order defined by FLAC.
const MAX_LPC_ORDER: usize = 32;

#[derive(Clone, Debug)]
pub(crate) struct StreamInfo {
    pub(crate) min_block_size: u16,
    pub(crate) max_block_size: u16,
    pub(crate) min_frame_size: u32,
    pub(crate) max_frame_size: u32,
    pub(crate) sample_rate: u32,
    pub(crate) channels: u16,
    pub(crate) bits_per_sample: u8,
    pub(crate) total_samples: Option<u64>,
    pub(crate) md5: [u8; 16],
}

#[derive(Clone, Debug)]
struct FrameHeader {
    block_size: usize,
    channels: usize,
    channel_assignment: u8,
    bits_per_sample: u8,
    header_len: usize,
    coded_number: u64,
}

fn be_u32(bytes: &[u8]) -> u32 {
    u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
}

fn le_u32(bytes: &[u8]) -> u32 {
    u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
}

fn parse_streaminfo_block(block: &[u8]) -> Result<StreamInfo> {
    if block.len() != 34 {
        return Err(AudioError::Format(format!(
            "FLAC STREAMINFO block must be 34 bytes, got {}",
            block.len()
        )));
    }
    let min_block_size = u16::from_be_bytes([block[0], block[1]]);
    let max_block_size = u16::from_be_bytes([block[2], block[3]]);
    let min_frame_size = be24(&block[4..7]);
    let max_frame_size = be24(&block[7..10]);
    if min_block_size < 16 || max_block_size < 16 || min_block_size > max_block_size {
        return Err(AudioError::Format(format!(
            "invalid FLAC STREAMINFO block size range {min_block_size}..={max_block_size}"
        )));
    }
    if min_frame_size != 0 && max_frame_size != 0 && min_frame_size > max_frame_size {
        return Err(AudioError::Format(format!(
            "invalid FLAC STREAMINFO frame size range {min_frame_size}..={max_frame_size}"
        )));
    }
    let sample_rate = ((block[10] as u32) << 12) | ((block[11] as u32) << 4) | (block[12] >> 4) as u32;
    let channels = (((block[12] >> 1) & 0x07) as u16) + 1;
    let bits_per_sample = ((((block[12] & 0x01) as u8) << 4) | (block[13] >> 4)) + 1;
    let total_samples_raw = (((block[13] & 0x0F) as u64) << 32) | be_u32(&block[14..18]) as u64;
    let total_samples = if total_samples_raw == 0 {
        None
    } else {
        Some(total_samples_raw)
    };
    let mut md5 = [0_u8; 16];
    md5.copy_from_slice(&block[18..34]);

    if sample_rate == 0 {
        return Err(AudioError::Unsupported(
            "FLAC stream with zero sample rate (non-audio) is not supported".to_string(),
        ));
    }
    if channels > 2 {
        return Err(AudioError::Unsupported(format!(
            "FLAC with {channels} channels is not supported (mono/stereo only)"
        )));
    }
    if !(MIN_FLAC_BITS_PER_SAMPLE..=MAX_FLAC_BITS_PER_SAMPLE).contains(&bits_per_sample) {
        return Err(AudioError::Format(format!(
            "invalid FLAC bit depth {bits_per_sample}"
        )));
    }
    Ok(StreamInfo {
        min_block_size,
        max_block_size,
        min_frame_size,
        max_frame_size,
        sample_rate,
        channels,
        bits_per_sample,
        total_samples,
        md5,
    })
}

fn parse_vorbis_comment(block: &[u8]) -> Result<(String, Vec<String>)> {
    if block.len() < 8 {
        return Err(AudioError::Format(
            "truncated FLAC VORBIS_COMMENT block".to_string(),
        ));
    }
    let vendor_len = le_u32(&block[0..4]) as usize;
    let mut pos = 4_usize;
    let vendor_end = pos
        .checked_add(vendor_len)
        .ok_or_else(|| AudioError::Format("VORBIS_COMMENT vendor length overflow".to_string()))?;
    if vendor_end + 4 > block.len() {
        return Err(AudioError::Format(
            "truncated FLAC VORBIS_COMMENT vendor string".to_string(),
        ));
    }
    let vendor = String::from_utf8_lossy(&block[pos..vendor_end]).into_owned();
    pos = vendor_end;
    let count = le_u32(&block[pos..pos + 4]) as usize;
    pos += 4;
    if count > (block.len() - pos) / 4 {
        return Err(AudioError::Format(
            "FLAC VORBIS_COMMENT field count exceeds block size".to_string(),
        ));
    }
    let mut comments = Vec::with_capacity(count.min(1024));
    for _ in 0..count {
        if pos + 4 > block.len() {
            return Err(AudioError::Format(
                "truncated FLAC VORBIS_COMMENT field length".to_string(),
            ));
        }
        let len = le_u32(&block[pos..pos + 4]) as usize;
        pos += 4;
        let end = pos
            .checked_add(len)
            .ok_or_else(|| AudioError::Format("VORBIS_COMMENT field overflow".to_string()))?;
        if end > block.len() {
            return Err(AudioError::Format(
                "truncated FLAC VORBIS_COMMENT field".to_string(),
            ));
        }
        comments.push(String::from_utf8_lossy(&block[pos..end]).into_owned());
        pos = end;
    }
    Ok((vendor, comments))
}

fn parse_metadata(data: &[u8]) -> Result<(StreamInfo, Option<String>, Vec<String>, usize)> {
    if data.len() < 4 || &data[..4] != b"fLaC" {
        return Err(AudioError::Format(
            "not a native FLAC stream (missing fLaC signature)".to_string(),
        ));
    }
    let mut pos = 4_usize;
    let mut stream: Option<StreamInfo> = None;
    let mut vendor: Option<String> = None;
    let mut comments: Vec<String> = Vec::new();
    let mut first = true;
    let mut seen_comment = false;
    loop {
        if pos + 4 > data.len() {
            return Err(AudioError::Format(
                "truncated FLAC metadata block header".to_string(),
            ));
        }
        let header = data[pos];
        let is_last = header & 0x80 != 0;
        let block_type = header & 0x7F;
        let len = be24(&data[pos + 1..pos + 4]) as usize;
        pos += 4;
        if block_type == 127 {
            return Err(AudioError::Format(
                "forbidden FLAC metadata block type 127".to_string(),
            ));
        }
        let end = pos
            .checked_add(len)
            .ok_or_else(|| AudioError::Format("FLAC metadata block length overflow".to_string()))?;
        if end > data.len() {
            return Err(AudioError::Format(format!(
                "truncated FLAC metadata block (type {block_type}, need {len} bytes)"
            )));
        }
        let block = &data[pos..end];
        if first {
            if block_type != 0 {
                return Err(AudioError::Format(format!(
                    "FLAC stream must start with STREAMINFO, got block type {block_type}"
                )));
            }
            stream = Some(parse_streaminfo_block(block)?);
            first = false;
        } else if block_type == 0 {
            return Err(AudioError::Format(
                "duplicate FLAC STREAMINFO block".to_string(),
            ));
        } else if block_type == 4 {
            if seen_comment {
                return Err(AudioError::Format(
                    "duplicate FLAC VORBIS_COMMENT block".to_string(),
                ));
            }
            seen_comment = true;
            let (v, c) = parse_vorbis_comment(block)?;
            vendor = Some(v);
            comments = c;
        }
        // PADDING, APPLICATION, SEEKTABLE, CUESHEET, PICTURE and reserved
        // blocks carry no audio data and are skipped after bounds checks.
        pos = end;
        if is_last {
            break;
        }
    }
    let stream = stream.ok_or_else(|| AudioError::Format("FLAC stream has no STREAMINFO".to_string()))?;
    Ok((stream, vendor, comments, pos))
}

/// Decodes a UTF-8-like coded frame/sample number (up to 36 bits, 7 bytes).
pub(crate) fn read_coded_number(data: &[u8], fixed_blocking: bool) -> Result<(u64, usize)> {
    if data.is_empty() {
        return Err(AudioError::Format("truncated FLAC coded number".to_string()));
    }
    let first = data[0];
    let (len, mut value): (usize, u64) = if first & 0x80 == 0 {
        (1, (first & 0x7F) as u64)
    } else if first & 0xE0 == 0xC0 {
        (2, (first & 0x1F) as u64)
    } else if first & 0xF0 == 0xE0 {
        (3, (first & 0x0F) as u64)
    } else if first & 0xF8 == 0xF0 {
        (4, (first & 0x07) as u64)
    } else if first & 0xFC == 0xF8 {
        (5, (first & 0x03) as u64)
    } else if first & 0xFE == 0xFC {
        (6, (first & 0x01) as u64)
    } else if first == 0xFE {
        (7, 0)
    } else {
        return Err(AudioError::Format(
            "invalid FLAC frame/sample coded number".to_string(),
        ));
    };
    if len > data.len() {
        return Err(AudioError::Format(
            "truncated FLAC frame/sample coded number".to_string(),
        ));
    }
    for &byte in &data[1..len] {
        if byte & 0xC0 != 0x80 {
            return Err(AudioError::Format(
                "invalid continuation byte in FLAC coded number".to_string(),
            ));
        }
        value = (value << 6) | (byte & 0x3F) as u64;
    }
    // Frame numbers (fixed block size streams) are limited to 31 bits / 6 bytes.
    if fixed_blocking && (len > 6 || value > 0x7FFF_FFFF) {
        return Err(AudioError::Format(
            "FLAC frame number exceeds the 31-bit limit".to_string(),
        ));
    }
    Ok((value, len))
}

fn parse_frame_header(data: &[u8], stream: &StreamInfo) -> Result<(FrameHeader, bool)> {
    if data.len() < 6 {
        return Err(AudioError::Format(
            "truncated FLAC frame header".to_string(),
        ));
    }
    if data[0] != 0xFF || (data[1] & 0xFE) != 0xF8 {
        return Err(AudioError::Format(
            "missing FLAC frame sync code".to_string(),
        ));
    }
    // Blocking strategy is signaled in every frame header (0 = fixed block
    // size with frame numbers, 1 = variable block size with sample numbers).
    // It is authoritative: STREAMINFO min/max block bounds alone do not
    // reliably identify the strategy (e.g. streaming encoders write min=16,
    // max=65535 and then still emit a fixed-block stream).
    let blocking = data[1] & 0x01 != 0;
    let block_code = data[2] >> 4;
    let rate_code = data[2] & 0x0F;
    let channel_code = data[3] >> 4;
    let bps_code = (data[3] >> 1) & 0x07;
    if data[3] & 0x01 != 0 {
        return Err(AudioError::Format(
            "FLAC frame header reserved bit is set".to_string(),
        ));
    }
    let mut pos = 4_usize;
    let (coded_number, used) = read_coded_number(&data[pos..], !blocking)?;
    pos += used;

    let block_size = match block_code {
        0 => {
            return Err(AudioError::Format(
                "reserved FLAC block size code 0".to_string(),
            ))
        }
        1 => 192_usize,
        2..=5 => 576_usize << (block_code - 2),
        6 => {
            if pos + 1 > data.len() {
                return Err(AudioError::Format(
                    "truncated FLAC uncommon block size".to_string(),
                ));
            }
            let value = data[pos] as usize + 1;
            pos += 1;
            value
        }
        7 => {
            if pos + 2 > data.len() {
                return Err(AudioError::Format(
                    "truncated FLAC uncommon block size".to_string(),
                ));
            }
            let raw = u16::from_be_bytes([data[pos], data[pos + 1]]);
            pos += 2;
            if raw == 65535 {
                return Err(AudioError::Format(
                    "forbidden FLAC block size 65536".to_string(),
                ));
            }
            raw as usize + 1
        }
        8..=15 => 1_usize << block_code,
        _ => unreachable!(),
    };
    if block_size == 0 || block_size > stream.max_block_size as usize {
        return Err(AudioError::Format(format!(
            "FLAC frame block size {block_size} exceeds STREAMINFO maximum {}",
            stream.max_block_size
        )));
    }

    let sample_rate = match rate_code {
        0 => stream.sample_rate,
        1 => 88_200,
        2 => 176_400,
        3 => 192_000,
        4 => 8_000,
        5 => 16_000,
        6 => 22_050,
        7 => 24_000,
        8 => 32_000,
        9 => 44_100,
        10 => 48_000,
        11 => 96_000,
        12 => {
            if pos + 1 > data.len() {
                return Err(AudioError::Format(
                    "truncated FLAC uncommon sample rate".to_string(),
                ));
            }
            let value = data[pos] as u32 * 1_000;
            pos += 1;
            value
        }
        13 => {
            if pos + 2 > data.len() {
                return Err(AudioError::Format(
                    "truncated FLAC uncommon sample rate".to_string(),
                ));
            }
            let value = u16::from_be_bytes([data[pos], data[pos + 1]]) as u32;
            pos += 2;
            value
        }
        14 => {
            if pos + 2 > data.len() {
                return Err(AudioError::Format(
                    "truncated FLAC uncommon sample rate".to_string(),
                ));
            }
            let value = u16::from_be_bytes([data[pos], data[pos + 1]]) as u32 * 10;
            pos += 2;
            value
        }
        _ => {
            return Err(AudioError::Format(
                "forbidden FLAC sample rate code 15".to_string(),
            ))
        }
    };
    if sample_rate == 0 {
        return Err(AudioError::Format(
            "FLAC frame sample rate is zero".to_string(),
        ));
    }
    if sample_rate != stream.sample_rate {
        return Err(AudioError::Unsupported(format!(
            "FLAC frame sample rate {sample_rate} differs from STREAMINFO {}",
            stream.sample_rate
        )));
    }

    let channels = match channel_code {
        0 => 1_usize,
        1 | 8 | 9 | 10 => 2_usize,
        2..=7 => {
            return Err(AudioError::Unsupported(
                "FLAC multichannel frames (>2 channels) are not supported".to_string(),
            ))
        }
        _ => {
            return Err(AudioError::Format(format!(
                "reserved FLAC channel assignment {channel_code}"
            )))
        }
    };
    if channels != stream.channels as usize {
        return Err(AudioError::Unsupported(
            "FLAC frame channel count differs from STREAMINFO".to_string(),
        ));
    }

    let bits_per_sample = match bps_code {
        0 => stream.bits_per_sample,
        1 => 8,
        2 => 12,
        3 => {
            return Err(AudioError::Format(
                "reserved FLAC bit depth code 3".to_string(),
            ))
        }
        4 => 16,
        5 => 20,
        6 => 24,
        7 => 32,
        _ => unreachable!(),
    };
    if !(MIN_FLAC_BITS_PER_SAMPLE..=MAX_FLAC_BITS_PER_SAMPLE).contains(&bits_per_sample) {
        return Err(AudioError::Format(format!(
            "invalid FLAC frame bit depth {bits_per_sample}"
        )));
    }
    if bits_per_sample != stream.bits_per_sample {
        return Err(AudioError::Unsupported(format!(
            "FLAC frame bit depth {bits_per_sample} differs from STREAMINFO {}",
            stream.bits_per_sample
        )));
    }

    if pos >= data.len() {
        return Err(AudioError::Format(
            "truncated FLAC frame header CRC".to_string(),
        ));
    }
    let expected_crc = data[pos];
    let actual_crc = crc8(&data[..pos]);
    if actual_crc != expected_crc {
        return Err(AudioError::Format(format!(
            "FLAC frame header CRC-8 mismatch (got {expected_crc:#04x}, computed {actual_crc:#04x})"
        )));
    }
    pos += 1;
    Ok((
        FrameHeader {
            block_size,
            channels,
            channel_assignment: channel_code,
            bits_per_sample,
            header_len: pos,
            coded_number,
        },
        blocking,
    ))
}

fn signed_bounds(bits: u32) -> (i64, i64) {
    let half = 1_i64 << (bits - 1);
    (-half, half - 1)
}

fn check_range(value: i64, bits: u32, what: &str) -> Result<i64> {
    let (min, max) = signed_bounds(bits);
    if value < min || value > max {
        return Err(AudioError::Format(format!(
            "decoded FLAC {what} value {value} is outside {bits}-bit range"
        )));
    }
    Ok(value)
}

fn decode_residual(
    reader: &mut BitReader<'_>,
    block_size: usize,
    predictor_order: usize,
    out: &mut [i64],
) -> Result<()> {
    let method = reader.read_bits(2)?;
    let param_bits: u32 = match method {
        0 => 4,
        1 => 5,
        _ => {
            return Err(AudioError::Format(format!(
                "reserved FLAC residual coding method {method}"
            )))
        }
    };
    let escape_code = (1_u32 << param_bits) - 1;
    let partition_order = reader.read_bits(4)? as usize;
    let partitions = 1_usize << partition_order;
    if block_size % partitions != 0 {
        return Err(AudioError::Format(format!(
            "FLAC residual partition order {partition_order} does not divide block size {block_size}"
        )));
    }
    let per_partition = block_size >> partition_order;
    if per_partition <= predictor_order {
        return Err(AudioError::Format(format!(
            "FLAC residual partition size {per_partition} is not larger than predictor order {predictor_order}"
        )));
    }
    if out.len() != block_size - predictor_order {
        return Err(AudioError::InvalidArgument(
            "residual output length mismatch".to_string(),
        ));
    }
    let mut index = 0_usize;
    for partition in 0..partitions {
        let count = if partition == 0 {
            per_partition - predictor_order
        } else {
            per_partition
        };
        let param = reader.read_bits(param_bits)? as u32;
        if param == escape_code {
            let raw_bits = reader.read_bits(5)? as u32;
            if raw_bits > 31 {
                return Err(AudioError::Format(format!(
                    "FLAC escaped residual width {raw_bits} exceeds 31 bits"
                )));
            }
            if raw_bits == 0 {
                for slot in &mut out[index..index + count] {
                    *slot = 0;
                }
            } else {
                for slot in &mut out[index..index + count] {
                    *slot = reader.read_signed(raw_bits)?;
                }
            }
        } else {
            for slot in &mut out[index..index + count] {
                let quotient = reader.read_unary(MAX_RICE_UNARY_ZEROS)?;
                let remainder = reader.read_bits(param)?;
                let folded = ((quotient as u64) << param) | remainder;
                let value = if folded & 1 == 0 {
                    (folded >> 1) as i64
                } else {
                    -((folded >> 1) as i64) - 1
                };
                if value <= -(1_i64 << 31) || value >= (1_i64 << 31) {
                    return Err(AudioError::Format(
                        "FLAC residual sample exceeds the 32-bit limit".to_string(),
                    ));
                }
                *slot = value;
            }
        }
        index += count;
    }
    Ok(())
}

fn decode_subframe(
    reader: &mut BitReader<'_>,
    block_size: usize,
    frame_bps: u32,
    is_side_channel: bool,
) -> Result<Vec<i64>> {
    if reader.read_bits(1)? != 0 {
        return Err(AudioError::Format(
            "FLAC subframe header zero bit is set".to_string(),
        ));
    }
    let subframe_type = reader.read_bits(6)? as u8;
    let has_wasted_bits = reader.read_bits(1)? != 0;
    let wasted_bits = if has_wasted_bits {
        reader.read_unary(32)? + 1
    } else {
        0
    };
    let total_bps = frame_bps + u32::from(is_side_channel);
    if wasted_bits >= total_bps {
        return Err(AudioError::Format(format!(
            "FLAC wasted bits {wasted_bits} do not fit subframe bit depth {total_bps}"
        )));
    }
    let bps = total_bps - wasted_bits;
    let mut out = vec![0_i64; block_size];

    match subframe_type {
        0 => {
            let value = reader.read_signed(bps)?;
            check_range(value, bps, "constant")?;
            out.fill(value);
        }
        1 => {
            for slot in &mut out {
                let value = reader.read_signed(bps)?;
                *slot = check_range(value, bps, "verbatim")?;
            }
        }
        8..=12 => {
            let order = (subframe_type - 8) as usize;
            if block_size <= order {
                return Err(AudioError::Format(format!(
                    "FLAC fixed predictor order {order} >= block size {block_size}"
                )));
            }
            for slot in &mut out[..order] {
                let value = reader.read_signed(bps)?;
                *slot = check_range(value, bps, "warm-up")?;
            }
            if order > 0 {
                decode_residual(reader, block_size, order, &mut out[order..])?;
                for i in order..block_size {
                    let predicted = match order {
                        0 => 0,
                        1 => out[i - 1],
                        2 => 2 * out[i - 1] - out[i - 2],
                        3 => 3 * out[i - 1] - 3 * out[i - 2] + out[i - 3],
                        4 => {
                            4 * out[i - 1] - 6 * out[i - 2] + 4 * out[i - 3] - out[i - 4]
                        }
                        _ => unreachable!(),
                    };
                    let value = check_range(out[i] + predicted, bps, "fixed-predictor")?;
                    out[i] = value;
                }
            } else {
                // Order 0: residual equals the samples themselves.
                decode_residual(reader, block_size, 0, &mut out)?;
                for slot in &mut out {
                    *slot = check_range(*slot, bps, "fixed-predictor")?;
                }
            }
        }
        32..=63 => {
            let order = (subframe_type & 0x1F) as usize + 1;
            if order > MAX_LPC_ORDER || block_size <= order {
                return Err(AudioError::Format(format!(
                    "FLAC LPC order {order} is invalid for block size {block_size}"
                )));
            }
            for slot in &mut out[..order] {
                let value = reader.read_signed(bps)?;
                *slot = check_range(value, bps, "LPC warm-up")?;
            }
            let precision_minus_one = reader.read_bits(4)? as u32;
            if precision_minus_one == 15 {
                return Err(AudioError::Format(
                    "forbidden FLAC LPC coefficient precision code 15".to_string(),
                ));
            }
            let precision = precision_minus_one + 1;
            let shift = reader.read_signed(5)?;
            if shift < 0 {
                return Err(AudioError::Format(format!(
                    "negative FLAC LPC shift {shift}"
                )));
            }
            let mut coefficients = [0_i64; MAX_LPC_ORDER];
            for coefficient in &mut coefficients[..order] {
                *coefficient = reader.read_signed(precision)?;
            }
            decode_residual(reader, block_size, order, &mut out[order..])?;
            let shift = shift as u32;
            for i in order..block_size {
                let mut sum = 0_i64;
                for (j, &coefficient) in coefficients[..order].iter().enumerate() {
                    sum += coefficient * out[i - 1 - j];
                }
                let predicted = sum >> shift;
                let value = check_range(out[i] + predicted, bps, "LPC")?;
                out[i] = value;
            }
        }
        other => {
            return Err(AudioError::Format(format!(
                "reserved FLAC subframe type {other}"
            )))
        }
    }

    if wasted_bits > 0 {
        for slot in &mut out {
            *slot = check_range(*slot << wasted_bits, total_bps, "wasted-bits")?;
        }
    }
    Ok(out)
}

fn decode_frame(
    data: &[u8],
    stream: &StreamInfo,
    expected_number: u64,
    blocking_state: &mut Option<bool>,
) -> Result<(Vec<i64>, usize, usize)> {
    let (header, variable_blocking) = parse_frame_header(data, stream)?;
    // The blocking strategy is coded in every frame header and must stay
    // constant for the whole stream (RFC 9639, Section 9.1).  Trust the frame
    // header rather than STREAMINFO min/max bounds: a fixed-block stream may
    // legally declare wider bounds (e.g. min = 16, max = 65535).
    match *blocking_state {
        None => *blocking_state = Some(variable_blocking),
        Some(previous) if previous != variable_blocking => {
            return Err(AudioError::Format(
                "FLAC blocking strategy changes between frames".to_string(),
            ));
        }
        Some(_) => {}
    }
    if header.coded_number != expected_number {
        return Err(AudioError::Format(format!(
            "FLAC coded number {} does not match expected {expected_number}",
            header.coded_number
        )));
    }
    let frame_bps = header.bits_per_sample as u32;
    let side0 = header.channel_assignment == 9; // side-right: channel 0 is side
    let side1 = matches!(header.channel_assignment, 8 | 10); // left-side / mid-side
    let mut reader = BitReader::new(&data[header.header_len..]);
    let channel0 = decode_subframe(&mut reader, header.block_size, frame_bps, side0)?;
    let channel1 = if header.channels == 2 {
        Some(decode_subframe(
            &mut reader,
            header.block_size,
            frame_bps,
            side1,
        )?)
    } else {
        None
    };
    reader.align_to_byte()?;
    let body_len = reader.bytes_consumed();
    let crc_offset = header
        .header_len
        .checked_add(body_len)
        .ok_or_else(|| AudioError::Format("FLAC frame length overflow".to_string()))?;
    if crc_offset + 2 > data.len() {
        return Err(AudioError::Format(
            "truncated FLAC frame footer".to_string(),
        ));
    }
    let expected_crc = u16::from_be_bytes([data[crc_offset], data[crc_offset + 1]]);
    let actual_crc = crc16(&data[..crc_offset]);
    if actual_crc != expected_crc {
        return Err(AudioError::Format(format!(
            "FLAC frame CRC-16 mismatch (got {expected_crc:#06x}, computed {actual_crc:#06x})"
        )));
    }

    let bps = header.bits_per_sample as u32;
    let mut interleaved = Vec::with_capacity(header.block_size * header.channels);
    match (header.channels, header.channel_assignment) {
        (1, 0) => {
            for sample in channel0 {
                interleaved.push(check_range(sample, bps, "mono")?);
            }
        }
        (2, 1) => {
            let right = channel1.expect("stereo frame has a second subframe");
            for (left, right) in channel0.into_iter().zip(right) {
                interleaved.push(check_range(left, bps, "left")?);
                interleaved.push(check_range(right, bps, "right")?);
            }
        }
        (2, 8) => {
            // left-side: left, side = left - right.
            let side = channel1.expect("stereo frame has a second subframe");
            for (left, side) in channel0.into_iter().zip(side) {
                let left = check_range(left, bps, "left")?;
                let right = check_range(left - side, bps, "right")?;
                interleaved.push(left);
                interleaved.push(right);
            }
        }
        (2, 9) => {
            // side-right: side = left - right, right.
            let right = channel1.expect("stereo frame has a second subframe");
            for (side, right) in channel0.into_iter().zip(right) {
                let right = check_range(right, bps, "right")?;
                let left = check_range(side + right, bps, "left")?;
                interleaved.push(left);
                interleaved.push(right);
            }
        }
        (2, 10) => {
            // mid-side: mid = (left + right) >> 1, side = left - right.
            let side = channel1.expect("stereo frame has a second subframe");
            for (mid, side) in channel0.into_iter().zip(side) {
                let mid2 = (mid << 1) | (side & 1);
                let left = check_range((mid2 + side) >> 1, bps, "left")?;
                let right = check_range((mid2 - side) >> 1, bps, "right")?;
                interleaved.push(left);
                interleaved.push(right);
            }
        }
        _ => {
            return Err(AudioError::Format(
                "unsupported FLAC channel assignment".to_string(),
            ))
        }
    }
    Ok((interleaved, crc_offset + 2, header.block_size))
}

/// Parses FLAC metadata (without decoding audio frames) and returns stream
/// information.  `frames` is 0 and `md5_verified` is false for metadata-only
/// inspection.
pub(crate) fn read_info(data: &[u8]) -> Result<FlacInfo> {
    let (stream, vendor, comments, _audio_start) = parse_metadata(data)?;
    Ok(FlacInfo {
        sample_rate: stream.sample_rate,
        channels: stream.channels,
        bits_per_sample: stream.bits_per_sample,
        total_samples: stream.total_samples,
        min_block_size: stream.min_block_size,
        max_block_size: stream.max_block_size,
        min_frame_size: stream.min_frame_size,
        max_frame_size: stream.max_frame_size,
        vendor,
        comments,
        md5_verified: false,
        frames: 0,
    })
}

/// Decodes a native FLAC byte stream into an [`AudioBuffer`].
pub(crate) fn decode(data: &[u8], options: FlacDecodeOptions) -> Result<FlacDecoded> {
    if options.max_decoded_samples == 0 {
        return Err(AudioError::InvalidArgument(
            "max_decoded_samples must be greater than zero".to_string(),
        ));
    }
    let (stream, vendor, comments, mut pos) = parse_metadata(data)?;
    let total_samples = stream.total_samples;
    if let Some(total) = total_samples {
        let needed = total
            .checked_mul(stream.channels as u64)
            .ok_or_else(|| AudioError::TooLarge("FLAC sample count overflow".to_string()))?;
        if needed > options.max_decoded_samples as u64 {
            return Err(AudioError::TooLarge(format!(
                "FLAC stream declares {needed} interleaved samples, limit is {}",
                options.max_decoded_samples
            )));
        }
    }
    let bytes_per_sample = (stream.bits_per_sample as usize).div_ceil(8);
    let scale = 1.0_f64 / (1_u64 << (stream.bits_per_sample as u32 - 1)) as f64;
    let mut md5 = Md5::new();
    let mut pcm: Vec<f32> = Vec::new();
    let mut decoded_frames = 0_u64;
    let mut frame_count = 0_usize;
    // `None` until the first frame reveals its blocking strategy; after that
    // `Some(false)` = fixed block size (frame numbers), `Some(true)` =
    // variable block size (sample numbers).
    let mut variable_blocking: Option<bool> = None;

    while pos < data.len() {
        if let Some(total) = total_samples {
            if decoded_frames >= total {
                break;
            }
        }
        // For a fixed-block stream the next coded number is the frame index;
        // for a variable-block stream it is the first sample of the frame.
        // For the very first frame both are 0, so `None` works either way.
        let expected_number = if variable_blocking == Some(false) {
            frame_count as u64
        } else {
            decoded_frames
        };
        let remaining_room = options.max_decoded_samples - pcm.len();
        let (samples, consumed, block_size) =
            decode_frame(&data[pos..], &stream, expected_number, &mut variable_blocking)?;
        if samples.len() > remaining_room {
            return Err(AudioError::TooLarge(format!(
                "decoded FLAC exceeds the {}-sample limit",
                options.max_decoded_samples
            )));
        }
        if let Some(total) = total_samples {
            if decoded_frames + block_size as u64 > total {
                return Err(AudioError::Format(format!(
                    "FLAC frame contains more samples than STREAMINFO total ({total})"
                )));
            }
        }
        pos += consumed;
        decoded_frames += block_size as u64;
        frame_count += 1;
        for &sample in &samples {
            pcm.push((sample as f64 * scale) as f32);
            let bytes = sample.to_le_bytes();
            md5.update(&bytes[..bytes_per_sample]);
        }
    }

    if let Some(total) = total_samples {
        if decoded_frames != total {
            return Err(AudioError::Format(format!(
                "truncated FLAC stream: STREAMINFO declares {total} samples, decoded {decoded_frames}"
            )));
        }
    }

    let md5_present = stream.md5 != [0_u8; 16];
    let mut md5_verified = false;
    if options.verify_md5 && md5_present {
        let digest = md5.finalize();
        if digest != stream.md5 {
            return Err(AudioError::Format(
                "FLAC MD5 checksum mismatch: decoded audio is corrupted".to_string(),
            ));
        }
        md5_verified = true;
    }

    let audio = AudioBuffer::new(stream.sample_rate, stream.channels, pcm)?;
    Ok(FlacDecoded {
        audio,
        info: FlacInfo {
            sample_rate: stream.sample_rate,
            channels: stream.channels,
            bits_per_sample: stream.bits_per_sample,
            total_samples,
            min_block_size: stream.min_block_size,
            max_block_size: stream.max_block_size,
            min_frame_size: stream.min_frame_size,
            max_frame_size: stream.max_frame_size,
            vendor,
            comments,
            md5_verified,
            frames: frame_count,
        },
    })
}

/// Reads and decodes a FLAC file with the default file-size limit.
///
/// The limit is enforced while reading (`Read::take(limit + 1)`), so a file
/// that grows between a metadata check and the read cannot bypass the bound.
pub(crate) fn decode_file(path: &Path, options: FlacDecodeOptions) -> Result<FlacDecoded> {
    use std::io::Read;
    let file = std::fs::File::open(path)?;
    let mut data = Vec::new();
    file.take(DEFAULT_MAX_FLAC_FILE_BYTES + 1).read_to_end(&mut data)?;
    if data.len() as u64 > DEFAULT_MAX_FLAC_FILE_BYTES {
        return Err(AudioError::TooLarge(format!(
            "FLAC file exceeds the {DEFAULT_MAX_FLAC_FILE_BYTES}-byte limit"
        )));
    }
    decode(&data, options)
}
