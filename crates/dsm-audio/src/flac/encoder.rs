//! FLAC encoder: lossless fixed-predictor coding (orders 0–4) with
//! partitioned Rice residuals (4-bit and 5-bit parameters plus escaped
//! partitions), per-frame stereo decorrelation (independent, left-side,
//! right-side, mid-side), constant/verbatim fallbacks, CRC-8/CRC-16 and the
//! STREAMINFO MD5 audio checksum.

use super::bitio::BitWriter;
use super::crc::{crc16, crc8, Md5};
use super::{FlacEncodeOptions, ENCODE_FLAC_BIT_DEPTHS, MAX_FLAC_SAMPLE_RATE};
use crate::buffer::AudioBuffer;
use crate::error::{AudioError, Result};

const MAX_FIXED_ORDER: usize = 4;
const MAX_PARTITION_ORDER: u32 = 6;
const MAX_RESIDUAL_ABS: i64 = (1_i64 << 31) - 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PartitionPlan {
    Rice { param: u32 },
    Escape { raw_bits: u32 },
}

#[derive(Clone, Debug)]
struct ResidualPlan {
    method: u8,
    param_bits: u32,
    partition_order: usize,
    partitions: Vec<PartitionPlan>,
    total_bits: u64,
}

fn zigzag(value: i64) -> u64 {
    ((value << 1) ^ (value >> 63)) as u64
}

/// Minimum number of bits needed to represent `value` as a signed
/// two's-complement integer.
fn signed_bits_needed(value: i64) -> u32 {
    if value >= 0 {
        (64 - (value as u64).leading_zeros()) + 1
    } else {
        (64 - (-(value + 1) as u64).leading_zeros()) + 1
    }
}

fn choose_rice_param(folded: &[u64], max_k: u32) -> (u32, u64) {
    if folded.is_empty() {
        return (0, 0);
    }
    let count = folded.len() as u64;
    let total: u64 = folded.iter().sum();
    let mean = total / count;
    let estimate = if mean == 0 {
        0_i64
    } else {
        (63 - mean.leading_zeros()) as i64 - 1
    };
    let mut candidates = [0_u32; 8];
    let mut count_candidates = 0_usize;
    let push = |value: i64, candidates: &mut [u32; 8], n: &mut usize| {
        let clamped = value.clamp(0, max_k as i64) as u32;
        if !candidates[..*n].contains(&clamped) {
            candidates[*n] = clamped;
            *n += 1;
        }
    };
    push(0, &mut candidates, &mut count_candidates);
    push(max_k as i64, &mut candidates, &mut count_candidates);
    for delta in -2..=2 {
        push(estimate + delta, &mut candidates, &mut count_candidates);
    }
    let mut best_k = 0_u32;
    let mut best_bits = u64::MAX;
    for &k in &candidates[..count_candidates] {
        let mut bits = count * (k as u64 + 1);
        for &value in folded {
            bits = bits.saturating_add(value >> k);
        }
        if bits < best_bits {
            best_bits = bits;
            best_k = k;
        }
    }
    (best_k, best_bits)
}

fn plan_residual_method(
    residual: &[i64],
    folded: &[u64],
    block_size: usize,
    predictor_order: usize,
    method: u8,
) -> Option<ResidualPlan> {
    let (param_bits, max_k): (u32, u32) = if method == 0 { (4, 14) } else { (5, 30) };
    let max_order = block_size
        .trailing_zeros()
        .min(MAX_PARTITION_ORDER) as usize;
    let mut best: Option<ResidualPlan> = None;
    for partition_order in 0..=max_order {
        let partitions = 1_usize << partition_order;
        let per_partition = block_size >> partition_order;
        if per_partition <= predictor_order {
            continue;
        }
        let mut plans = Vec::with_capacity(partitions);
        let mut data_bits = 0_u64;
        let mut index = 0_usize;
        for partition in 0..partitions {
            let count = if partition == 0 {
                per_partition - predictor_order
            } else {
                per_partition
            };
            let folded_slice = &folded[index..index + count];
            let residual_slice = &residual[index..index + count];
            let (rice_param, rice_bits) = choose_rice_param(folded_slice, max_k);
            let mut raw_bits = 0_u32;
            if residual_slice.iter().any(|&v| v != 0) {
                raw_bits = residual_slice
                    .iter()
                    .map(|&v| signed_bits_needed(v))
                    .max()
                    .unwrap_or(0)
                    .max(1);
            }
            let escape_bits = if raw_bits <= 31 {
                5 + count as u64 * raw_bits as u64
            } else {
                u64::MAX
            };
            if escape_bits < rice_bits {
                data_bits += escape_bits;
                plans.push(PartitionPlan::Escape { raw_bits });
            } else {
                data_bits += rice_bits;
                plans.push(PartitionPlan::Rice { param: rice_param });
            }
            index += count;
        }
        let total_bits = 2 + 4 + partitions as u64 * param_bits as u64 + data_bits;
        let better = match &best {
            None => true,
            Some(current) => total_bits < current.total_bits,
        };
        if better {
            best = Some(ResidualPlan {
                method,
                param_bits,
                partition_order,
                partitions: plans,
                total_bits,
            });
        }
    }
    best
}

fn plan_residual(
    residual: &[i64],
    block_size: usize,
    predictor_order: usize,
) -> Option<ResidualPlan> {
    let folded: Vec<u64> = residual.iter().map(|&r| zigzag(r)).collect();
    let a = plan_residual_method(residual, &folded, block_size, predictor_order, 0);
    let b = plan_residual_method(residual, &folded, block_size, predictor_order, 1);
    match (a, b) {
        (Some(a), Some(b)) => Some(if b.total_bits < a.total_bits { b } else { a }),
        (Some(a), None) => Some(a),
        (None, Some(b)) => Some(b),
        (None, None) => None,
    }
}

fn write_residual(writer: &mut BitWriter, residual: &[i64], block_size: usize, order: usize, plan: &ResidualPlan) {
    writer.write_bits(plan.method as u64, 2);
    writer.write_bits(plan.partition_order as u64, 4);
    let escape_code = (1_u64 << plan.param_bits) - 1;
    let per_partition = block_size >> plan.partition_order;
    let mut index = 0_usize;
    for (partition, part_plan) in plan.partitions.iter().enumerate() {
        let count = if partition == 0 {
            per_partition - order
        } else {
            per_partition
        };
        let slice = &residual[index..index + count];
        index += count;
        match *part_plan {
            PartitionPlan::Rice { param } => {
                writer.write_bits(param as u64, plan.param_bits);
                let mask = if param == 0 { 0 } else { (1_u64 << param) - 1 };
                for &value in slice {
                    let folded = zigzag(value);
                    let quotient = (folded >> param) as u32;
                    writer.write_unary(quotient);
                    if param > 0 {
                        writer.write_bits(folded & mask, param);
                    }
                }
            }
            PartitionPlan::Escape { raw_bits } => {
                writer.write_bits(escape_code, plan.param_bits);
                writer.write_bits(raw_bits as u64, 5);
                if raw_bits > 0 {
                    for &value in slice {
                        writer.write_signed(value, raw_bits);
                    }
                }
            }
        }
    }
}

fn write_subframe_header(writer: &mut BitWriter, subframe_type: u32, wasted_bits: u32) {
    writer.write_bits(0, 1);
    writer.write_bits(subframe_type as u64, 6);
    if wasted_bits == 0 {
        writer.write_bits(0, 1);
    } else {
        writer.write_bits(1, 1);
        // Unary-coded (wasted bits − 1): zeros followed by a one bit.
        writer.write_unary(wasted_bits - 1);
    }
}

/// Encodes one subframe, stripping common trailing zero bits (wasted bits)
/// first when every non-zero sample shares them.
fn encode_subframe(samples: &[i64], bps: u32) -> BitWriter {
    let mut wasted = 0_u32;
    if samples.iter().any(|&s| s != 0) {
        let mut trailing = u32::MAX;
        for &sample in samples {
            if sample != 0 {
                trailing = trailing.min((sample as u64).trailing_zeros());
            }
        }
        wasted = trailing.min(bps.saturating_sub(1));
    }
    if wasted > 0 {
        let shifted: Vec<i64> = samples.iter().map(|&s| s >> wasted).collect();
        return encode_subframe_core(&shifted, bps - wasted, wasted);
    }
    encode_subframe_core(samples, bps, 0)
}

fn encode_subframe_core(samples: &[i64], bps: u32, wasted_bits: u32) -> BitWriter {
    let n = samples.len();
    // Header: 8 bits plus `wasted_bits` bits of unary code when wasted > 0.
    let header_bits = 8 + wasted_bits as usize;
    // Constant subframe.
    if n > 0 && samples.iter().all(|&s| s == samples[0]) {
        let mut writer = BitWriter::new();
        write_subframe_header(&mut writer, 0, wasted_bits);
        writer.write_signed(samples[0], bps);
        return writer;
    }

    let verbatim_bits = header_bits + n * bps as usize;
    let mut best: Option<(usize, ResidualPlan, u64)> = None;
    for order in 0..=MAX_FIXED_ORDER {
        if n <= order {
            continue;
        }
        let mut residual = Vec::with_capacity(n - order);
        let mut valid = true;
        for i in order..n {
            let predicted = match order {
                0 => 0,
                1 => samples[i - 1],
                2 => 2 * samples[i - 1] - samples[i - 2],
                3 => 3 * samples[i - 1] - 3 * samples[i - 2] + samples[i - 3],
                4 => {
                    4 * samples[i - 1] - 6 * samples[i - 2] + 4 * samples[i - 3]
                        - samples[i - 4]
                }
                _ => 0,
            };
            let value = samples[i] - predicted;
            if value < -MAX_RESIDUAL_ABS || value > MAX_RESIDUAL_ABS {
                valid = false;
                break;
            }
            residual.push(value);
        }
        if !valid {
            continue;
        }
        let Some(plan) = plan_residual(&residual, n, order) else {
            continue;
        };
        let total_bits = header_bits + order * bps as usize + plan.total_bits as usize;
        let better = total_bits < verbatim_bits
            && best.as_ref().map_or(true, |(_, _, bits)| total_bits < *bits as usize);
        if better {
            best = Some((order, plan, total_bits as u64));
        }
    }

    let mut writer = BitWriter::new();
    if let Some((order, plan, _)) = best {
        write_subframe_header(&mut writer, 8 + order as u32, wasted_bits);
        for &sample in &samples[..order] {
            writer.write_signed(sample, bps);
        }
        // Recompute the residual sequence for writing.
        let mut residual = Vec::with_capacity(n - order);
        for i in order..n {
            let predicted = match order {
                0 => 0,
                1 => samples[i - 1],
                2 => 2 * samples[i - 1] - samples[i - 2],
                3 => 3 * samples[i - 1] - 3 * samples[i - 2] + samples[i - 3],
                4 => {
                    4 * samples[i - 1] - 6 * samples[i - 2] + 4 * samples[i - 3]
                        - samples[i - 4]
                }
                _ => 0,
            };
            residual.push(samples[i] - predicted);
        }
        write_residual(&mut writer, &residual, n, order, &plan);
    } else {
        write_subframe_header(&mut writer, 1, wasted_bits);
        for &sample in samples {
            writer.write_signed(sample, bps);
        }
    }
    writer
}

fn block_size_code(block_size: usize) -> (u8, [u8; 2], usize) {
    match block_size {
        192 => (1, [0; 2], 0),
        576 => (2, [0; 2], 0),
        1152 => (3, [0; 2], 0),
        2304 => (4, [0; 2], 0),
        4608 => (5, [0; 2], 0),
        256 | 512 | 1024 | 2048 | 4096 | 8192 | 16384 | 32768 => {
            (block_size.trailing_zeros() as u8, [0; 2], 0)
        }
        value if value <= 256 => (6, [(value - 1) as u8, 0], 1),
        value => {
            let raw = (value - 1) as u16;
            (7, raw.to_be_bytes(), 2)
        }
    }
}

fn sample_rate_code(rate: u32) -> (u8, [u8; 2], usize) {
    match rate {
        88_200 => (1, [0; 2], 0),
        176_400 => (2, [0; 2], 0),
        192_000 => (3, [0; 2], 0),
        8_000 => (4, [0; 2], 0),
        16_000 => (5, [0; 2], 0),
        22_050 => (6, [0; 2], 0),
        24_000 => (7, [0; 2], 0),
        32_000 => (8, [0; 2], 0),
        44_100 => (9, [0; 2], 0),
        48_000 => (10, [0; 2], 0),
        96_000 => (11, [0; 2], 0),
        value if value % 1_000 == 0 && value / 1_000 <= 255 => (12, [(value / 1_000) as u8, 0], 1),
        value if value <= 65_535 => (13, (value as u16).to_be_bytes(), 2),
        value if value % 10 == 0 && value / 10 <= 65_535 => (14, ((value / 10) as u16).to_be_bytes(), 2),
        _ => (0, [0; 2], 0),
    }
}

fn encoded_bits_code(bits_per_sample: u8) -> u8 {
    match bits_per_sample {
        8 => 1,
        12 => 2,
        16 => 4,
        20 => 5,
        24 => 6,
        32 => 7,
        _ => 0,
    }
}

/// Encodes a value as the extended UTF-8-like FLAC coded number (max 36 bits).
fn encode_coded_number(value: u64) -> Vec<u8> {
    let (len, prefix): (usize, u8) = if value < 0x80 {
        return vec![value as u8];
    } else if value < 0x800 {
        (2, 0xC0)
    } else if value < 0x1_0000 {
        (3, 0xE0)
    } else if value < 0x20_0000 {
        (4, 0xF0)
    } else if value < 0x400_0000 {
        (5, 0xF8)
    } else if value < 0x8000_0000 {
        (6, 0xFC)
    } else {
        (7, 0xFE)
    };
    let mut out = vec![0_u8; len];
    let mut remaining = value;
    for i in (1..len).rev() {
        out[i] = 0x80 | (remaining & 0x3F) as u8;
        remaining >>= 6;
    }
    out[0] = if len == 7 {
        0xFE
    } else {
        prefix | (remaining as u8 & (0x7F >> len))
    };
    out
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Assignment {
    Mono,
    Independent,
    LeftSide,
    RightSide,
    MidSide,
}

impl Assignment {
    fn channel_code(self) -> u8 {
        match self {
            Self::Mono => 0,
            Self::Independent => 1,
            Self::LeftSide => 8,
            Self::RightSide => 9,
            Self::MidSide => 10,
        }
    }
}

fn build_frame(
    coded_number: u64,
    block_size: usize,
    sample_rate: u32,
    bits_per_sample: u8,
    assignment: Assignment,
    subframes: &[&BitWriter],
    variable_blocking: bool,
) -> Result<Vec<u8>> {
    if !variable_blocking && coded_number > 0x7FFF_FFFF {
        return Err(AudioError::TooLarge(
            "FLAC frame number exceeds the 31-bit limit".to_string(),
        ));
    }
    if variable_blocking && coded_number > 0xF_FFFF_FFFF {
        return Err(AudioError::TooLarge(
            "FLAC sample number exceeds the 36-bit limit".to_string(),
        ));
    }
    let (block_code, block_extra, block_extra_len) = block_size_code(block_size);
    let (rate_code, rate_extra, rate_extra_len) = sample_rate_code(sample_rate);
    let mut header = Vec::with_capacity(18);
    header.push(0xFF);
    // Blocking strategy bit: 0 = fixed block size (coded number is the frame
    // index), 1 = variable block size (coded number is the first sample).
    header.push(if variable_blocking { 0xF9 } else { 0xF8 });
    header.push((block_code << 4) | rate_code);
    header.push(
        (assignment.channel_code() << 4) | (encoded_bits_code(bits_per_sample) << 1),
    );
    header.extend_from_slice(&encode_coded_number(coded_number));
    header.extend_from_slice(&block_extra[..block_extra_len]);
    header.extend_from_slice(&rate_extra[..rate_extra_len]);
    let crc = crc8(&header);
    header.push(crc);

    let mut writer = BitWriter::new();
    writer.write_aligned_bytes(&header);
    for subframe in subframes {
        let bytes = subframe_bytes(subframe);
        writer.append_bits(bytes, subframe.bit_len());
    }
    writer.align_to_byte();
    let mut bytes = writer.into_bytes();
    let footer = crc16(&bytes);
    bytes.extend_from_slice(&footer.to_be_bytes());
    Ok(bytes)
}

/// The bit writer has no `as_bytes` accessor for an immutable reference;
/// clone-free access is provided by this helper that re-appends the written
/// bits through the internal buffer representation.  To keep the encoder
/// simple and allocation-light, subframes are stored as owned writers.
fn subframe_bytes(writer: &BitWriter) -> &[u8] {
    // BitWriter is defined in `bitio`; this accessor lives here to avoid
    // exposing the buffer publicly there.
    writer.bytes_ref()
}

fn be24(value: u32) -> [u8; 3] {
    [(value >> 16) as u8, (value >> 8) as u8, value as u8]
}

fn quantize_sample(sample: f32, scale: f64, min: f64, max: f64) -> i64 {
    ((sample as f64) * scale).round().clamp(min, max) as i64
}

fn validate_encode_options(options: FlacEncodeOptions) -> Result<()> {
    if !ENCODE_FLAC_BIT_DEPTHS.contains(&options.bits_per_sample) {
        return Err(AudioError::InvalidArgument(format!(
            "FLAC encoding supports {:?} bits per sample, got {}",
            ENCODE_FLAC_BIT_DEPTHS, options.bits_per_sample
        )));
    }
    if options.block_size < 16 {
        return Err(AudioError::InvalidArgument(format!(
            "FLAC block size {} is below 16",
            options.block_size
        )));
    }
    Ok(())
}

/// Encodes an [`AudioBuffer`] into a native FLAC stream.  `f32` samples are
/// quantised with `round(x * 2^(bits-1))` and clamped to the integer range.
pub(crate) fn encode(audio: &AudioBuffer, options: FlacEncodeOptions) -> Result<Vec<u8>> {
    validate_encode_options(options)?;
    let bits = options.bits_per_sample;
    let bps = bits as u32;
    let scale = (1_u64 << (bps - 1)) as f64;
    let min = -(1_i64 << (bps - 1)) as f64;
    let max = ((1_i64 << (bps - 1)) - 1) as f64;
    let mut integers = Vec::with_capacity(audio.samples().len());
    for &sample in audio.samples() {
        integers.push(quantize_sample(sample, scale, min, max) as i32);
    }
    encode_integer(audio.sample_rate(), audio.channels(), bits, &integers, options)
}

/// Encodes interleaved signed integer PCM into a native FLAC stream without
/// any floating-point conversion (true lossless PCM → FLAC → PCM).
pub(crate) fn encode_integer(
    sample_rate: u32,
    channels: u16,
    bits_per_sample: u8,
    samples: &[i32],
    options: FlacEncodeOptions,
) -> Result<Vec<u8>> {
    validate_encode_options(options)?;
    if options.bits_per_sample != bits_per_sample {
        return Err(AudioError::InvalidArgument(format!(
            "options.bits_per_sample ({}) does not match bits_per_sample ({bits_per_sample})",
            options.bits_per_sample
        )));
    }
    if channels != 1 && channels != 2 {
        return Err(AudioError::InvalidArgument(format!(
            "FLAC encoding supports mono/stereo, got {channels} channels"
        )));
    }
    if sample_rate == 0 || sample_rate > MAX_FLAC_SAMPLE_RATE {
        return Err(AudioError::InvalidArgument(format!(
            "sample rate {sample_rate} cannot be stored in FLAC STREAMINFO (1..={MAX_FLAC_SAMPLE_RATE})"
        )));
    }
    let channels = channels as usize;
    if samples.len() % channels != 0 {
        return Err(AudioError::InvalidArgument(format!(
            "interleaved sample count {} is not a multiple of {channels} channel(s)",
            samples.len()
        )));
    }
    let total_frames = samples.len() / channels;
    if total_frames as u64 > 0xF_FFFF_FFFF {
        return Err(AudioError::TooLarge(
            "audio has more frames than a 36-bit FLAC sample count can hold".to_string(),
        ));
    }
    let bps = bits_per_sample as u32;
    let min = -(1_i64 << (bps - 1));
    let max = (1_i64 << (bps - 1)) - 1;
    if let Some((index, &value)) = samples
        .iter()
        .enumerate()
        .find(|(_, &value)| (value as i64) < min || (value as i64) > max)
    {
        return Err(AudioError::InvalidArgument(format!(
            "sample {index} value {value} is outside the {bits_per_sample}-bit signed range {min}..={max}"
        )));
    }
    let block_size = options.block_size as usize;
    let sample_bytes = bits_per_sample as usize / 8;

    let mut md5 = Md5::new();
    let mut frames: Vec<Vec<u8>> = Vec::new();
    let mut min_frame = u32::MAX;
    let mut max_frame = 0_u32;
    let mut start = 0_usize;
    let mut frame_index = 0_u64;
    while start < total_frames {
        let count = (total_frames - start).min(block_size);
        let mut channel_data: Vec<Vec<i64>> = (0..channels)
            .map(|_| Vec::with_capacity(count))
            .collect();
        for i in 0..count {
            for (channel, data) in channel_data.iter_mut().enumerate() {
                let value = samples[(start + i) * channels + channel];
                data.push(value as i64);
                let bytes = value.to_le_bytes();
                md5.update(&bytes[..sample_bytes]);
            }
        }
        let frame = encode_frame_bytes(frame_index, &channel_data, bps, sample_rate, false)?;
        min_frame = min_frame.min(frame.len() as u32);
        max_frame = max_frame.max(frame.len() as u32);
        frames.push(frame);
        start += count;
        frame_index += 1;
    }
    if frames.is_empty() {
        min_frame = 0;
    }
    if min_frame > 0xFF_FFFF {
        min_frame = 0;
    }
    if max_frame > 0xFF_FFFF {
        max_frame = 0;
    }
    let digest = md5.finalize();

    let mut out = Vec::with_capacity(42 + frames.iter().map(Vec::len).sum::<usize>() + 32);
    out.extend_from_slice(b"fLaC");

    // STREAMINFO block (34 bytes).
    let mut streaminfo = [0_u8; 34];
    streaminfo[0..2].copy_from_slice(&(block_size as u16).to_be_bytes());
    streaminfo[2..4].copy_from_slice(&(block_size as u16).to_be_bytes());
    streaminfo[4..7].copy_from_slice(&be24(min_frame));
    streaminfo[7..10].copy_from_slice(&be24(max_frame));
    let packed: u64 = ((sample_rate as u64) << 44)
        | (((channels as u64 - 1) & 0x07) << 41)
        | (((bps as u64 - 1) & 0x1F) << 36)
        | (total_frames as u64 & 0xF_FFFF_FFFF);
    streaminfo[10..18].copy_from_slice(&packed.to_be_bytes());
    streaminfo[18..34].copy_from_slice(&digest);

    let comment_block: Option<Vec<u8>> = if options.include_vorbis_comment {
        let vendor = format!("dsm-audio {}", env!("CARGO_PKG_VERSION"));
        let mut block = Vec::with_capacity(8 + vendor.len());
        block.extend_from_slice(&(vendor.len() as u32).to_le_bytes());
        block.extend_from_slice(vendor.as_bytes());
        block.extend_from_slice(&0_u32.to_le_bytes());
        Some(block)
    } else {
        None
    };
    let streaminfo_last = comment_block.is_none();
    out.push(if streaminfo_last { 0x80 } else { 0x00 });
    out.extend_from_slice(&be24(34));
    out.extend_from_slice(&streaminfo);
    if let Some(comment) = comment_block {
        out.push(0x84); // last block, type 4 (VORBIS_COMMENT)
        out.extend_from_slice(&be24(comment.len() as u32));
        out.extend_from_slice(&comment);
    }
    for frame in &frames {
        out.extend_from_slice(frame);
    }
    Ok(out)
}

fn encode_frame_bytes(
    coded_number: u64,
    channel_data: &[Vec<i64>],
    bps: u32,
    sample_rate: u32,
    variable_blocking: bool,
) -> Result<Vec<u8>> {
    let block_size = channel_data[0].len();
    if channel_data.len() == 1 {
        let left = encode_subframe(&channel_data[0], bps);
        return build_frame(
            coded_number,
            block_size,
            sample_rate,
            bps as u8,
            Assignment::Mono,
            &[&left],
            variable_blocking,
        );
    }
    let left_samples = &channel_data[0];
    let right_samples = &channel_data[1];
    let left = encode_subframe(left_samples, bps);
    let right = encode_subframe(right_samples, bps);
    let mut side_samples = Vec::with_capacity(block_size);
    let mut mid_samples = Vec::with_capacity(block_size);
    for (&l, &r) in left_samples.iter().zip(right_samples) {
        side_samples.push(l - r);
        mid_samples.push((l + r) >> 1);
    }
    let side = encode_subframe(&side_samples, bps + 1);
    let mid = encode_subframe(&mid_samples, bps);

    let mut best_assignment = Assignment::MidSide;
    let mut best_bits = mid.bit_len() + side.bit_len();
    let candidates = [
        (Assignment::LeftSide, left.bit_len() + side.bit_len()),
        (Assignment::RightSide, side.bit_len() + right.bit_len()),
        (Assignment::Independent, left.bit_len() + right.bit_len()),
    ];
    for (assignment, bits) in candidates {
        if bits < best_bits {
            best_bits = bits;
            best_assignment = assignment;
        }
    }
    let chosen: Vec<&BitWriter> = match best_assignment {
        Assignment::Independent => vec![&left, &right],
        Assignment::LeftSide | Assignment::RightSide | Assignment::MidSide => {
            let (first, second) = match best_assignment {
                Assignment::LeftSide => (&left, &side),
                Assignment::RightSide => (&side, &right),
                Assignment::MidSide => (&mid, &side),
                _ => unreachable!(),
            };
            vec![first, second]
        }
        Assignment::Mono => unreachable!(),
    };
    build_frame(
        coded_number,
        block_size,
        sample_rate,
        bps as u8,
        best_assignment,
        &chosen,
        variable_blocking,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::flac::decoder::read_coded_number;

    #[test]
    fn coded_numbers_roundtrip_across_utf8_length_boundaries() {
        let fixed_values = [
            0_u64, 1, 0x7F, 0x80, 0x7FF, 0x800, 0xFFFF, 0x1_0000, 0x1F_FFFF, 0x20_0000,
            0x3FF_FFFF, 0x400_0000, 0x7FFF_FFFF,
        ];
        for &value in &fixed_values {
            let encoded = encode_coded_number(value);
            assert!((1..=6).contains(&encoded.len()), "value {value:#x}");
            let (decoded, used) = read_coded_number(&encoded, true).expect("decode frame number");
            assert_eq!((decoded, used), (value, encoded.len()), "value {value:#x}");
        }
        // 7-byte sample numbers up to 36 bits for variable-block streams.
        let sample_values = [0x8000_0000_u64, 0x8_1234_5678, 0xF_FFFF_FFFF];
        for &value in &sample_values {
            let encoded = encode_coded_number(value);
            assert!(encoded.len() >= 5 && encoded.len() <= 7, "value {value:#x}");
            let (decoded, used) = read_coded_number(&encoded, false).expect("decode sample number");
            assert_eq!((decoded, used), (value, encoded.len()), "value {value:#x}");
            // A 7-byte sequence is never a valid fixed-block frame number.
            if encoded.len() == 7 {
                assert!(read_coded_number(&encoded, true).is_err());
            }
        }
    }

    fn variable_block_stream(variable_blocking: bool) -> (Vec<u8>, Vec<i64>) {
        let samples: Vec<i64> = (0..512)
            .map(|i| ((i as f64 * 0.11).sin() * 12_000.0).round() as i64)
            .collect();
        let block0 = samples[..192].to_vec();
        let block1 = samples[192..].to_vec(); // 320 samples
        let frame0 = encode_frame_bytes(0, &[block0], 16, 48_000, true).expect("frame 0");
        let (second_number, second_variable) = if variable_blocking {
            (192_u64, true)
        } else {
            (1_u64, false)
        };
        let frame1 = encode_frame_bytes(
            second_number,
            &[block1],
            16,
            48_000,
            second_variable,
        )
        .expect("frame 1");

        let mut md5 = Md5::new();
        for &sample in &samples {
            let bytes = (sample as i16).to_le_bytes();
            md5.update(&bytes);
        }
        let digest = md5.finalize();
        let mut streaminfo = [0_u8; 34];
        streaminfo[0..2].copy_from_slice(&192_u16.to_be_bytes());
        streaminfo[2..4].copy_from_slice(&320_u16.to_be_bytes());
        let packed: u64 = (48_000_u64 << 44) | ((16_u64 - 1) << 36) | 512;
        streaminfo[10..18].copy_from_slice(&packed.to_be_bytes());
        streaminfo[18..34].copy_from_slice(&digest);

        let mut stream = Vec::new();
        stream.extend_from_slice(b"fLaC");
        stream.push(0x80); // last metadata block, STREAMINFO
        stream.extend_from_slice(&be24(34));
        stream.extend_from_slice(&streaminfo);
        stream.extend_from_slice(&frame0);
        stream.extend_from_slice(&frame1);
        (stream, samples)
    }

    #[test]
    fn variable_block_size_streams_decode_and_strategy_changes_are_rejected() {
        let (stream, samples) = variable_block_stream(true);
        let decoded = crate::flac::decode_flac(&stream).expect("decode variable-block stream");
        assert_eq!(decoded.info.frames, 2);
        assert_eq!(decoded.info.min_block_size, 192);
        assert_eq!(decoded.info.max_block_size, 320);
        assert_eq!(decoded.info.total_samples, Some(512));
        assert!(decoded.info.md5_verified);
        let expected: Vec<f32> = samples.iter().map(|&v| v as f32 / 32_768.0).collect();
        assert_eq!(decoded.audio.samples(), expected.as_slice());

        // Frame 0 is variable-blocking, frame 1 claims fixed blocking: the
        // per-frame strategy must not change mid-stream.
        let (mixed, _) = variable_block_stream(false);
        let err = crate::flac::decode_flac(&mixed).expect_err("mixed blocking strategy");
        assert!(err.to_string().contains("blocking strategy"), "unexpected error: {err}");
    }
}
