//! Safe WAV (RIFF/WAVE) reader and streaming writer.
//!
//! Stage 1 supports little-endian PCM `u8`, `i16`, `i32` and IEEE float `f32`,
//! mono and stereo, at any positive sample rate. Format tags `1` (PCM),
//! `3` (IEEE float) and `0xFFFE` (`WAVE_FORMAT_EXTENSIBLE` wrapping PCM/float)
//! are accepted on read. 24-bit PCM and compressed WAV codecs are rejected with
//! an explicit error.
//!
//! The reader treats input as untrusted: chunk sizes are bounded by
//! [`WavReadOptions`], data size must be a whole number of frames, every read
//! checks for truncation, and no allocation is based on unvalidated sizes.

use std::fs::File;
use std::io::{BufReader, BufWriter, Cursor, Read, Seek, SeekFrom, Write};
use std::path::Path;

use crate::buffer::AudioBuffer;
use crate::error::{AudioError, Result};
use crate::sample::{decode_into, Dither, Encoder, SampleFormat};

/// Largest WAV `data` chunk read by default (32 MiB).
///
/// This keeps an accidental or malicious file from forcing a huge in-memory
/// buffer while stage 1 decodes whole files into RAM. Use
/// [`WavReadOptions::with_max_data_bytes`] for larger files.
pub const DEFAULT_MAX_WAV_DATA_BYTES: u64 = 32 * 1024 * 1024;

/// Maximum data payload a RIFF/WAVE file can address with 32-bit sizes.
const MAX_RIFF_DATA_BYTES: u64 = u32::MAX as u64 - 36;

const WAV_FORMAT_PCM: u16 = 1;
const WAV_FORMAT_IEEE_FLOAT: u16 = 3;
const WAV_FORMAT_EXTENSIBLE: u16 = 0xFFFE;

/// Tail of the `KSDATAFORMAT_SUBTYPE_*` GUID after the first two bytes
/// (`Data1` low half, which carries the format tag in little-endian layout).
const EXTENSIBLE_GUID_TAIL: [u8; 14] = [
    0x00, 0x00, 0x00, 0x00, 0x10, 0x00, 0x80, 0x00, 0x00, 0xAA, 0x00, 0x38, 0x9B, 0x71,
];

/// Limits applied while reading a WAV file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WavReadOptions {
    /// Maximum accepted `data` chunk size in bytes.
    pub max_data_bytes: u64,
}

impl Default for WavReadOptions {
    fn default() -> Self {
        Self {
            max_data_bytes: DEFAULT_MAX_WAV_DATA_BYTES,
        }
    }
}

impl WavReadOptions {
    /// Creates read options with an explicit data-size limit.
    pub fn with_max_data_bytes(max_data_bytes: u64) -> Self {
        Self { max_data_bytes }
    }
}

/// Output format of a WAV file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WavSpec {
    /// Sample rate in frames per second (must be > 0).
    pub sample_rate: u32,
    /// Channel count (1 or 2).
    pub channels: u16,
    /// Sample format.
    pub format: SampleFormat,
}

impl WavSpec {
    /// Creates and validates a WAV output spec.
    pub fn new(sample_rate: u32, channels: u16, format: SampleFormat) -> Result<Self> {
        let spec = Self {
            sample_rate,
            channels,
            format,
        };
        validate_wav_spec(&spec)?;
        Ok(spec)
    }

    /// Bytes per frame (channels × bytes per sample).
    pub fn block_align(&self) -> u16 {
        self.channels * self.format.bytes_per_sample() as u16
    }

    /// Bytes per second (`sample_rate × block_align`).
    pub fn byte_rate(&self) -> u32 {
        self.sample_rate * self.block_align() as u32
    }
}

fn validate_wav_spec(spec: &WavSpec) -> Result<()> {
    AudioBuffer::validate_spec(spec.sample_rate, spec.channels)?;
    let block_align = spec.channels as u64 * spec.format.bytes_per_sample() as u64;
    let byte_rate = spec.sample_rate as u64 * block_align;
    if byte_rate > u32::MAX as u64 {
        return Err(AudioError::InvalidArgument(format!(
            "sample rate {} with block align {block_align} overflows the WAV byte-rate field",
            spec.sample_rate
        )));
    }
    Ok(())
}

#[derive(Clone, Copy, Debug)]
struct ParsedFmt {
    format: SampleFormat,
    sample_rate: u32,
    channels: u16,
    block_align: u16,
}

fn read_exact_wav<R: Read>(reader: &mut R, buf: &mut [u8], what: &str) -> Result<()> {
    reader.read_exact(buf).map_err(|err| {
        if err.kind() == std::io::ErrorKind::UnexpectedEof {
            AudioError::Format(format!("truncated WAV while reading {what}"))
        } else {
            AudioError::Io(err)
        }
    })
}

fn skip_exact<R: Read>(reader: &mut R, mut remaining: u64, what: &str) -> Result<()> {
    let mut scratch = [0u8; 8192];
    while remaining > 0 {
        let want = remaining.min(scratch.len() as u64) as usize;
        read_exact_wav(reader, &mut scratch[..want], what)?;
        remaining -= want as u64;
    }
    Ok(())
}

fn parse_fmt(bytes: &[u8]) -> Result<ParsedFmt> {
    if bytes.len() < 16 {
        return Err(AudioError::Format(format!(
            "fmt chunk is only {} bytes (minimum is 16)",
            bytes.len()
        )));
    }
    let raw_tag = u16::from_le_bytes([bytes[0], bytes[1]]);
    let channels = u16::from_le_bytes([bytes[2], bytes[3]]);
    let sample_rate = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
    let block_align = u16::from_le_bytes([bytes[12], bytes[13]]);
    let bits = u16::from_le_bytes([bytes[14], bytes[15]]);

    if channels == 0 {
        return Err(AudioError::Format("fmt chunk declares 0 channels".into()));
    }
    if channels > 2 {
        return Err(AudioError::Unsupported(format!(
            "only mono/stereo WAV is supported, got {channels} channels"
        )));
    }
    if sample_rate == 0 {
        return Err(AudioError::Format("fmt chunk declares sample rate 0".into()));
    }

    let tag = if raw_tag == WAV_FORMAT_EXTENSIBLE {
        if bytes.len() < 18 {
            return Err(AudioError::Format(
                "WAVE_FORMAT_EXTENSIBLE fmt chunk is missing cbSize".into(),
            ));
        }
        let cb_size = u16::from_le_bytes([bytes[16], bytes[17]]) as usize;
        if cb_size < 22 {
            return Err(AudioError::Format(format!(
                "WAVE_FORMAT_EXTENSIBLE cbSize is {cb_size}, expected at least 22"
            )));
        }
        if bytes.len() < 18 + cb_size {
            return Err(AudioError::Format(format!(
                "WAVE_FORMAT_EXTENSIBLE fmt chunk is {} bytes, cbSize requires {}",
                bytes.len(),
                18 + cb_size
            )));
        }
        let valid_bits = u16::from_le_bytes([bytes[18], bytes[19]]);
        if valid_bits != 0 && valid_bits != bits {
            return Err(AudioError::Unsupported(format!(
                "{valid_bits} valid bits in a {bits}-bit container are not supported"
            )));
        }
        let sub_format = &bytes[24..40];
        let sub_tag = u16::from_le_bytes([sub_format[0], sub_format[1]]);
        if sub_format[2..16] != EXTENSIBLE_GUID_TAIL {
            return Err(AudioError::Unsupported(
                "unsupported WAVE_FORMAT_EXTENSIBLE subformat GUID".into(),
            ));
        }
        sub_tag
    } else {
        raw_tag
    };

    let format = match tag {
        WAV_FORMAT_PCM => match bits {
            8 => SampleFormat::U8,
            16 => SampleFormat::I16,
            32 => SampleFormat::I32,
            24 => {
                return Err(AudioError::Unsupported(
                    "24-bit PCM WAV is not supported yet (supported: 8/16/32-bit)".into(),
                ))
            }
            other => {
                return Err(AudioError::Unsupported(format!(
                    "{other}-bit PCM WAV is not supported (supported: 8/16/32-bit)"
                )))
            }
        },
        WAV_FORMAT_IEEE_FLOAT => match bits {
            32 => SampleFormat::F32,
            64 => {
                return Err(AudioError::Unsupported(
                    "64-bit float WAV is not supported (supported: 32-bit float)".into(),
                ))
            }
            other => {
                return Err(AudioError::Unsupported(format!(
                    "{other}-bit float WAV is not supported (supported: 32-bit float)"
                )))
            }
        },
        other => {
            return Err(AudioError::Unsupported(format!(
                "WAV format tag {other} is not supported (only PCM and IEEE float)"
            )))
        }
    };

    let expected_align = channels * format.bytes_per_sample() as u16;
    if block_align != expected_align {
        return Err(AudioError::Format(format!(
            "block align {block_align} does not match {channels} channel(s) of {} ({expected_align})",
            format.label()
        )));
    }

    Ok(ParsedFmt {
        format,
        sample_rate,
        channels,
        block_align,
    })
}

/// Reads a WAV file from any `Read` source using default limits.
pub fn read_wav<R: Read>(reader: R) -> Result<AudioBuffer> {
    read_wav_with_options(reader, WavReadOptions::default())
}

/// Reads a WAV file from disk using default limits.
pub fn read_wav_file(path: impl AsRef<Path>) -> Result<AudioBuffer> {
    let file = File::open(path)?;
    read_wav(BufReader::new(file))
}

/// Reads a WAV file from any `Read` source with explicit limits.
pub fn read_wav_with_options<R: Read>(
    mut reader: R,
    options: WavReadOptions,
) -> Result<AudioBuffer> {
    let mut riff = [0u8; 12];
    read_exact_wav(&mut reader, &mut riff, "RIFF header")?;
    if &riff[0..4] == b"RF64" {
        return Err(AudioError::Unsupported(
            "RF64 (>4 GiB) WAV is not supported".into(),
        ));
    }
    if &riff[0..4] != b"RIFF" || &riff[8..12] != b"WAVE" {
        return Err(AudioError::Format(
            "not a RIFF/WAVE file (expected 'RIFF....WAVE' header)".into(),
        ));
    }

    let mut fmt: Option<ParsedFmt> = None;
    loop {
        let mut header = [0u8; 8];
        read_exact_wav(&mut reader, &mut header, "chunk header (missing data chunk)")?;
        let id = [header[0], header[1], header[2], header[3]];
        let size = u32::from_le_bytes([header[4], header[5], header[6], header[7]]) as u64;

        match &id {
            b"fmt " => {
                if fmt.is_some() {
                    return Err(AudioError::Format("duplicate fmt chunk".into()));
                }
                if size < 16 {
                    return Err(AudioError::Format(format!(
                        "fmt chunk is only {size} bytes (minimum is 16)"
                    )));
                }
                if size > 4096 {
                    return Err(AudioError::Format(format!(
                        "fmt chunk of {size} bytes is unreasonably large"
                    )));
                }
                let mut bytes = vec![0u8; size as usize];
                read_exact_wav(&mut reader, &mut bytes, "fmt chunk")?;
                fmt = Some(parse_fmt(&bytes)?);
                if size & 1 == 1 {
                    skip_exact(&mut reader, 1, "fmt chunk pad byte")?;
                }
            }
            b"data" => {
                let fmt = fmt.ok_or_else(|| {
                    AudioError::Format("data chunk appears before fmt chunk".into())
                })?;
                if size > options.max_data_bytes {
                    return Err(AudioError::TooLarge(format!(
                        "WAV data chunk is {size} bytes, limit is {} bytes",
                        options.max_data_bytes
                    )));
                }
                let block_align = fmt.block_align as u64;
                if size % block_align != 0 {
                    return Err(AudioError::Format(format!(
                        "data chunk size {size} is not a multiple of block align {block_align}"
                    )));
                }
                let frames_u64 = size / block_align;
                let frames = usize::try_from(frames_u64).map_err(|_| {
                    AudioError::TooLarge(format!("{frames_u64} WAV frames do not fit in memory"))
                })?;
                let sample_count = frames.checked_mul(fmt.channels as usize).ok_or_else(|| {
                    AudioError::TooLarge(format!(
                        "{frames} frames x {} channels does not fit in memory",
                        fmt.channels
                    ))
                })?;
                let mut samples: Vec<f32> = Vec::new();
                samples.try_reserve_exact(sample_count).map_err(|_| {
                    AudioError::TooLarge(format!(
                        "cannot allocate {sample_count} f32 samples for WAV data"
                    ))
                })?;

                // Decode in bounded chunks so a large data chunk does not
                // require a second full-size byte buffer.
                let bytes_per_frame = block_align as usize;
                let chunk_frames = (65_536 / bytes_per_frame).max(1);
                let mut raw = vec![0u8; chunk_frames * bytes_per_frame];
                let mut remaining = size;
                while remaining > 0 {
                    let frames_this = (remaining / block_align).min(chunk_frames as u64) as usize;
                    let bytes_this = frames_this * bytes_per_frame;
                    read_exact_wav(&mut reader, &mut raw[..bytes_this], "data chunk")?;
                    decode_into(&raw[..bytes_this], fmt.format, &mut samples)?;
                    remaining -= bytes_this as u64;
                }
                debug_assert_eq!(samples.len(), sample_count);
                return AudioBuffer::new(fmt.sample_rate, fmt.channels, samples);
            }
            _ => {
                let padded = size + (size & 1);
                skip_exact(&mut reader, padded, "unknown chunk")?;
            }
        }
    }
}

/// Options for writing a WAV file.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WavWriteOptions {
    /// Dither used for integer output formats (ignored for `F32`).
    pub dither: Dither,
}

impl WavWriteOptions {
    /// Creates write options with an explicit dither mode.
    pub fn with_dither(dither: Dither) -> Self {
        Self { dither }
    }
}

fn header_bytes(spec: &WavSpec, data_bytes: u32) -> [u8; 44] {
    let mut h = [0u8; 44];
    let riff_size = 36u32 + data_bytes;
    h[0..4].copy_from_slice(b"RIFF");
    h[4..8].copy_from_slice(&riff_size.to_le_bytes());
    h[8..12].copy_from_slice(b"WAVE");
    h[12..16].copy_from_slice(b"fmt ");
    h[16..20].copy_from_slice(&16u32.to_le_bytes());
    h[20..22].copy_from_slice(&spec.format.wav_format_tag().to_le_bytes());
    h[22..24].copy_from_slice(&spec.channels.to_le_bytes());
    h[24..28].copy_from_slice(&spec.sample_rate.to_le_bytes());
    h[28..32].copy_from_slice(&spec.byte_rate().to_le_bytes());
    h[32..34].copy_from_slice(&spec.block_align().to_le_bytes());
    h[34..36].copy_from_slice(&spec.format.bits_per_sample().to_le_bytes());
    h[36..40].copy_from_slice(b"data");
    h[40..44].copy_from_slice(&data_bytes.to_le_bytes());
    h
}

/// Streaming WAV writer with a 44-byte canonical header.
///
/// The header is written with placeholder sizes and patched by
/// [`WavWriter::finish`]. Call `finish()` explicitly: dropping the writer
/// without finishing leaves zero sizes in the file. Samples are encoded and
/// written incrementally, so a buffer never has to be encoded in one piece.
pub struct WavWriter<W: Write + Seek> {
    writer: W,
    spec: WavSpec,
    encoder: Encoder,
    data_bytes: u64,
}

impl<W: Write + Seek> WavWriter<W> {
    /// Creates a writer and emits a placeholder WAV header at the start of the
    /// underlying stream.
    pub fn new(mut writer: W, spec: WavSpec, options: WavWriteOptions) -> Result<Self> {
        validate_wav_spec(&spec)?;
        writer.seek(SeekFrom::Start(0))?;
        let header = header_bytes(&spec, 0);
        writer.write_all(&header)?;
        writer.flush()?;
        Ok(Self {
            writer,
            spec,
            encoder: Encoder::new(spec.format, options.dither),
            data_bytes: 0,
        })
    }

    /// The spec this writer was created with.
    pub fn spec(&self) -> WavSpec {
        self.spec
    }

    /// Bytes of sample data written so far (not counting the header).
    pub fn data_bytes(&self) -> u64 {
        self.data_bytes
    }

    /// Encodes and appends interleaved samples.
    ///
    /// `samples.len()` must be a multiple of the channel count. Dither state is
    /// kept across calls. Fails with [`AudioError::TooLarge`] before writing if
    /// the data would exceed the RIFF 4 GiB limit.
    pub fn write_samples(&mut self, samples: &[f32]) -> Result<()> {
        if samples.is_empty() {
            return Ok(());
        }
        let channels = self.spec.channels as usize;
        if samples.len() % channels != 0 {
            return Err(AudioError::InvalidArgument(format!(
                "sample count {} is not a multiple of {} channel(s)",
                samples.len(),
                channels
            )));
        }
        let add = (samples.len() as u64)
            .checked_mul(self.spec.format.bytes_per_sample() as u64)
            .ok_or_else(|| AudioError::TooLarge("WAV data size overflow".into()))?;
        let new_total = self
            .data_bytes
            .checked_add(add)
            .ok_or_else(|| AudioError::TooLarge("WAV data size overflow".into()))?;
        if new_total > MAX_RIFF_DATA_BYTES {
            return Err(AudioError::TooLarge(format!(
                "WAV data would be {new_total} bytes; RIFF limit is {MAX_RIFF_DATA_BYTES} bytes"
            )));
        }

        let frames_per_chunk = (4096 / channels).max(1) * channels;
        let mut encoded = Vec::new();
        for chunk in samples.chunks(frames_per_chunk) {
            encoded.clear();
            self.encoder.encode(chunk, &mut encoded);
            self.writer.write_all(&encoded)?;
        }
        self.data_bytes = new_total;
        Ok(())
    }

    /// Writes a whole [`AudioBuffer`] whose rate and channel count match `spec`.
    pub fn write_buffer(&mut self, buffer: &AudioBuffer) -> Result<()> {
        if buffer.sample_rate() != self.spec.sample_rate {
            return Err(AudioError::InvalidArgument(format!(
                "buffer sample rate {} does not match WAV spec {}",
                buffer.sample_rate(),
                self.spec.sample_rate
            )));
        }
        if buffer.channels() != self.spec.channels {
            return Err(AudioError::InvalidArgument(format!(
                "buffer has {} channel(s), WAV spec has {}",
                buffer.channels(),
                self.spec.channels
            )));
        }
        self.write_samples(buffer.samples())
    }

    /// Patches RIFF and data sizes, flushes, and returns the underlying writer
    /// positioned at the end of the file.
    pub fn finish(mut self) -> Result<W> {
        let data_bytes = u32::try_from(self.data_bytes).map_err(|_| {
            AudioError::TooLarge(format!(
                "WAV data size {} exceeds 32-bit RIFF limit",
                self.data_bytes
            ))
        })?;
        let riff_size = 36u32 + data_bytes;

        self.writer.seek(SeekFrom::Start(4))?;
        self.writer.write_all(&riff_size.to_le_bytes())?;
        self.writer.seek(SeekFrom::Start(40))?;
        self.writer.write_all(&data_bytes.to_le_bytes())?;
        self.writer.seek(SeekFrom::End(0))?;
        self.writer.flush()?;
        Ok(self.writer)
    }
}

/// Encodes a whole buffer as a canonical WAV byte vector.
pub fn encode_wav(
    buffer: &AudioBuffer,
    format: SampleFormat,
    options: WavWriteOptions,
) -> Result<Vec<u8>> {
    let spec = WavSpec::new(buffer.sample_rate(), buffer.channels(), format)?;
    let cursor = Cursor::new(Vec::new());
    let mut writer = WavWriter::new(cursor, spec, options)?;
    writer.write_buffer(buffer)?;
    let cursor = writer.finish()?;
    Ok(cursor.into_inner())
}

/// Writes a buffer to a WAV file on disk (not atomic; callers handle atomic
/// replacement when needed).
pub fn write_wav_file(
    path: impl AsRef<Path>,
    buffer: &AudioBuffer,
    format: SampleFormat,
    options: WavWriteOptions,
) -> Result<()> {
    let spec = WavSpec::new(buffer.sample_rate(), buffer.channels(), format)?;
    let file = File::create(path)?;
    let writer = BufWriter::new(file);
    let mut wav = WavWriter::new(writer, spec, options)?;
    wav.write_buffer(buffer)?;
    let mut writer = wav.finish()?;
    writer.flush()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sample::{decode_samples, encode_samples};

    fn chunk(id: &[u8; 4], payload: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(id);
        out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        out.extend_from_slice(payload);
        if payload.len() & 1 == 1 {
            out.push(0);
        }
        out
    }

    fn fmt_payload(
        tag: u16,
        channels: u16,
        sample_rate: u32,
        bits: u16,
        block_align: u16,
        byte_rate: u32,
    ) -> Vec<u8> {
        let mut f = Vec::new();
        f.extend_from_slice(&tag.to_le_bytes());
        f.extend_from_slice(&channels.to_le_bytes());
        f.extend_from_slice(&sample_rate.to_le_bytes());
        f.extend_from_slice(&byte_rate.to_le_bytes());
        f.extend_from_slice(&block_align.to_le_bytes());
        f.extend_from_slice(&bits.to_le_bytes());
        f
    }

    fn riff(fmt: &[u8], data: &[u8]) -> Vec<u8> {
        let mut body = Vec::new();
        body.extend_from_slice(b"WAVE");
        body.extend_from_slice(&chunk(b"fmt ", fmt));
        body.extend_from_slice(&chunk(b"data", data));
        let mut out = Vec::new();
        out.extend_from_slice(b"RIFF");
        out.extend_from_slice(&(body.len() as u32).to_le_bytes());
        out.extend_from_slice(&body);
        out
    }

    fn extensible_fmt(
        sub_tag: u16,
        channels: u16,
        sample_rate: u32,
        bits: u16,
        valid_bits: u16,
        block_align: u16,
    ) -> Vec<u8> {
        let mut f = fmt_payload(
            WAV_FORMAT_EXTENSIBLE,
            channels,
            sample_rate,
            bits,
            block_align,
            sample_rate * block_align as u32,
        );
        f.extend_from_slice(&22u16.to_le_bytes());
        f.extend_from_slice(&valid_bits.to_le_bytes());
        f.extend_from_slice(&0u32.to_le_bytes());
        f.extend_from_slice(&sub_tag.to_le_bytes());
        f.extend_from_slice(&EXTENSIBLE_GUID_TAIL);
        assert_eq!(f.len(), 40);
        f
    }

    fn sample_buffer(format: SampleFormat, channels: u16, rate: u32) -> AudioBuffer {
        let mut rng_state = 0x0123_4567_89AB_CDEF_u64;
        let frames = 257;
        let count = frames * channels as usize;
        let samples: Vec<f32> = (0..count)
            .map(|_| {
                rng_state = rng_state.wrapping_mul(6364136223846793005).wrapping_add(1);
                let unit = ((rng_state >> 40) as f32) / ((1u32 << 24) as f32);
                unit * 2.0 - 1.0
            })
            .collect();
        let _ = format;
        AudioBuffer::new(rate, channels, samples).unwrap()
    }

    #[test]
    fn header_fields_for_every_format() {
        let buffer = AudioBuffer::stereo(48_000, vec![0.5, -0.5, 0.25, -0.25]).unwrap();
        for format in SampleFormat::ALL {
            let wav = encode_wav(&buffer, format, WavWriteOptions::default()).unwrap();
            let data_bytes = 4 * format.bytes_per_sample();
            assert_eq!(wav.len(), 44 + data_bytes);
            assert_eq!(&wav[0..4], b"RIFF");
            assert_eq!(&wav[8..12], b"WAVE");
            assert_eq!(&wav[12..16], b"fmt ");
            assert_eq!(&wav[36..40], b"data");
            assert_eq!(u32::from_le_bytes(wav[4..8].try_into().unwrap()) as usize, wav.len() - 8);
            assert_eq!(u32::from_le_bytes(wav[16..20].try_into().unwrap()), 16);
            assert_eq!(u16::from_le_bytes(wav[20..22].try_into().unwrap()), format.wav_format_tag());
            assert_eq!(u16::from_le_bytes(wav[22..24].try_into().unwrap()), 2);
            assert_eq!(u32::from_le_bytes(wav[24..28].try_into().unwrap()), 48_000);
            let align = 2 * format.bytes_per_sample() as u16;
            assert_eq!(u16::from_le_bytes(wav[32..34].try_into().unwrap()), align);
            assert_eq!(u32::from_le_bytes(wav[28..32].try_into().unwrap()), 48_000 * align as u32);
            assert_eq!(u16::from_le_bytes(wav[34..36].try_into().unwrap()), format.bits_per_sample());
            assert_eq!(u32::from_le_bytes(wav[40..44].try_into().unwrap()) as usize, data_bytes);
            assert_eq!(&wav[44..], encode_samples(buffer.samples(), format, Dither::None).as_slice());
        }
    }

    #[test]
    fn roundtrip_all_formats_channels_and_rates() {
        for format in SampleFormat::ALL {
            for channels in [1_u16, 2] {
                for rate in [44_100_u32, 48_000] {
                    let buffer = sample_buffer(format, channels, rate);
                    let wav = encode_wav(&buffer, format, WavWriteOptions::default()).unwrap();
                    let decoded = read_wav(Cursor::new(&wav)).unwrap();
                    assert_eq!(decoded.sample_rate(), rate);
                    assert_eq!(decoded.channels(), channels);
                    assert_eq!(decoded.frames(), buffer.frames());
                    let tolerance = match format {
                        SampleFormat::U8 => 0.5 / 127.0 + 1e-6,
                        SampleFormat::I16 => 0.5 / 32_767.0 + 1e-6,
                        SampleFormat::I32 => 0.5 / 2_147_483_647.0 + 1e-6,
                        SampleFormat::F32 => 0.0,
                    };
                    for (orig, dec) in buffer.samples().iter().zip(decoded.samples()) {
                        assert!(
                            (orig - dec).abs() <= tolerance,
                            "{format:?} {channels}ch {rate}Hz: {orig} vs {dec}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn empty_buffer_roundtrip_and_limits() {
        let empty = AudioBuffer::mono(44_100, vec![]).unwrap();
        for format in SampleFormat::ALL {
            let wav = encode_wav(&empty, format, WavWriteOptions::default()).unwrap();
            assert_eq!(wav.len(), 44);
            let decoded = read_wav(Cursor::new(&wav)).unwrap();
            assert!(decoded.is_empty());
            assert_eq!(decoded.sample_rate(), 44_100);
            assert_eq!(decoded.channels(), 1);
        }
    }

    #[test]
    fn reads_extensible_pcm_and_float_and_skips_unknown_chunks() {
        // 16-bit stereo extensible PCM, plus odd-sized LIST chunk before data.
        let fmt = extensible_fmt(WAV_FORMAT_PCM, 2, 44_100, 16, 16, 4);
        let samples = [0.5_f32, -0.5, 0.25, -0.25];
        let data = encode_samples(&samples, SampleFormat::I16, Dither::None);
        let mut body = Vec::new();
        body.extend_from_slice(b"WAVE");
        body.extend_from_slice(&chunk(b"JUNK", b"abc")); // odd-size unknown chunk
        body.extend_from_slice(&chunk(b"fmt ", &fmt));
        body.extend_from_slice(&chunk(b"LIST", b"INFO-odd"));
        body.extend_from_slice(&chunk(b"data", &data));
        let mut wav = Vec::new();
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&(body.len() as u32).to_le_bytes());
        wav.extend_from_slice(&body);
        let decoded = read_wav(Cursor::new(&wav)).unwrap();
        assert_eq!(decoded.channels(), 2);
        assert_eq!(decoded.samples().len(), 4);
        for (a, b) in decoded.samples().iter().zip(&samples) {
            assert!((a - b).abs() <= 0.5 / 32_767.0 + 1e-6);
        }

        // 32-bit float extensible.
        let fmt_f = extensible_fmt(WAV_FORMAT_IEEE_FLOAT, 1, 48_000, 32, 32, 4);
        let data_f = encode_samples(&samples, SampleFormat::F32, Dither::None);
        let wav_f = riff(&fmt_f, &data_f);
        let decoded_f = read_wav(Cursor::new(&wav_f)).unwrap();
        assert_eq!(decoded_f.samples(), &samples);

        // Extensible with valid_bits == 0 is treated as container bits.
        let fmt_zero = extensible_fmt(WAV_FORMAT_IEEE_FLOAT, 1, 48_000, 32, 0, 4);
        let wav_zero = riff(&fmt_zero, &data_f);
        assert_eq!(read_wav(Cursor::new(&wav_zero)).unwrap().samples(), &samples);
    }

    #[test]
    fn accepts_fmt_with_cbsize_zero_and_extra_fmt_bytes() {
        // fmt chunk of 18 bytes: 16-byte PCM + cbSize=0.
        let mut fmt = fmt_payload(1, 1, 44_100, 16, 2, 88_200);
        fmt.extend_from_slice(&0u16.to_le_bytes());
        let data = encode_samples(&[0.25, -0.5], SampleFormat::I16, Dither::None);
        let decoded = read_wav(Cursor::new(riff(&fmt, &data))).unwrap();
        assert_eq!(decoded.frames(), 2);
    }

    #[test]
    fn rejects_malformed_headers_and_chunks() {
        let fmt = fmt_payload(1, 1, 44_100, 16, 2, 88_200);
        let data = [0u8; 4];

        // Bad container signatures.
        let wav = riff(&fmt, &data);
        let mut bad = wav.clone();
        bad[0..4].copy_from_slice(b"RIFX");
        assert!(matches!(read_wav(Cursor::new(bad)), Err(AudioError::Format(_))));
        let mut bad = wav.clone();
        bad[8..12].copy_from_slice(b"AVI ");
        assert!(matches!(read_wav(Cursor::new(bad)), Err(AudioError::Format(_))));
        let rf64 = b"RF64\0\0\0\0\0\0\0\0WAVE"; // 4 bytes + 8 size bytes + "WAVE"
        assert!(matches!(read_wav(Cursor::new(&rf64[..])), Err(AudioError::Unsupported(_))));

        // Truncated RIFF header.
        assert!(matches!(read_wav(Cursor::new(b"RIFF".as_slice())), Err(AudioError::Format(_))));

        // Missing data chunk.
        let mut no_data = Vec::new();
        no_data.extend_from_slice(b"RIFF");
        no_data.extend_from_slice(&0u32.to_le_bytes());
        no_data.extend_from_slice(b"WAVE");
        no_data.extend_from_slice(&chunk(b"fmt ", &fmt));
        assert!(matches!(read_wav(Cursor::new(no_data)), Err(AudioError::Format(_))));

        // Data before fmt.
        let mut data_first = Vec::new();
        data_first.extend_from_slice(b"RIFF");
        data_first.extend_from_slice(&0u32.to_le_bytes());
        data_first.extend_from_slice(b"WAVE");
        data_first.extend_from_slice(&chunk(b"data", &data));
        data_first.extend_from_slice(&chunk(b"fmt ", &fmt));
        assert!(matches!(read_wav(Cursor::new(data_first)), Err(AudioError::Format(_))));

        // Truncated fmt payload.
        let mut wav = riff(&fmt, &data);
        wav.truncate(30);
        assert!(matches!(read_wav(Cursor::new(wav)), Err(AudioError::Format(_))));

        // Truncated data payload.
        let mut wav = riff(&fmt, &data);
        wav.pop();
        assert!(matches!(read_wav(Cursor::new(wav)), Err(AudioError::Format(_))));

        // Data size not a multiple of block align (mono 16-bit, 3 bytes).
        let wav = riff(
            &fmt_payload(1, 1, 44_100, 16, 2, 88_200),
            &[1, 2, 3],
        );
        assert!(matches!(read_wav(Cursor::new(wav)), Err(AudioError::Format(_))));

        // Truncated unknown chunk before data.
        let mut wav = Vec::new();
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&0u32.to_le_bytes());
        wav.extend_from_slice(b"WAVE");
        wav.extend_from_slice(&chunk(b"fmt ", &fmt));
        wav.extend_from_slice(b"LIST");
        wav.extend_from_slice(&100u32.to_le_bytes());
        wav.extend_from_slice(b"short");
        assert!(matches!(read_wav(Cursor::new(wav)), Err(AudioError::Format(_))));
    }

    #[test]
    fn reports_unsupported_and_bad_fmt_variants() {
        let fmt = fmt_payload(1, 1, 44_100, 16, 2, 88_200);
        // 24-bit PCM: valid but unsupported in stage 1.
        let fmt24 = fmt_payload(1, 1, 44_100, 24, 3, 132_300);
        let wav = riff(&fmt24, &[0u8; 6]);
        assert!(matches!(read_wav(Cursor::new(wav)), Err(AudioError::Unsupported(_))));

        // 64-bit float: unsupported.
        let fmt64 = fmt_payload(3, 1, 44_100, 64, 8, 352_800);
        let wav = riff(&fmt64, &[0u8; 8]);
        assert!(matches!(read_wav(Cursor::new(wav)), Err(AudioError::Unsupported(_))));

        // ADPCM-ish tag 2: unsupported.
        let fmt_adpcm = fmt_payload(2, 1, 44_100, 4, 256, 44_100);
        let wav = riff(&fmt_adpcm, &[0u8; 256]);
        assert!(matches!(read_wav(Cursor::new(wav)), Err(AudioError::Unsupported(_))));

        // More than 2 channels: unsupported.
        let fmt6 = fmt_payload(1, 6, 48_000, 16, 12, 576_000);
        let wav = riff(&fmt6, &[0u8; 12]);
        assert!(matches!(read_wav(Cursor::new(wav)), Err(AudioError::Unsupported(_))));

        // Block align mismatch: format error.
        let bad_align = fmt_payload(1, 2, 44_100, 16, 2, 88_200);
        let wav = riff(&bad_align, &[0u8; 4]);
        assert!(matches!(read_wav(Cursor::new(wav)), Err(AudioError::Format(_))));

        // fmt chunk shorter than 16 bytes.
        let wav = riff(&[0u8; 10], &[]);
        assert!(matches!(read_wav(Cursor::new(wav)), Err(AudioError::Format(_))));

        // Duplicate fmt.
        let mut dup = Vec::new();
        dup.extend_from_slice(b"RIFF");
        dup.extend_from_slice(&0u32.to_le_bytes());
        dup.extend_from_slice(b"WAVE");
        dup.extend_from_slice(&chunk(b"fmt ", &fmt));
        dup.extend_from_slice(&chunk(b"fmt ", &fmt));
        dup.extend_from_slice(&chunk(b"data", &[]));
        assert!(matches!(read_wav(Cursor::new(dup)), Err(AudioError::Format(_))));

        // Extensible with wrong GUID tail / valid bits.
        let mut bad_guid = extensible_fmt(1, 1, 44_100, 16, 16, 2);
        *bad_guid.last_mut().unwrap() ^= 0xFF;
        let wav = riff(&bad_guid, &[0u8; 2]);
        assert!(matches!(read_wav(Cursor::new(wav)), Err(AudioError::Unsupported(_))));

        let fmt_valid = extensible_fmt(1, 1, 44_100, 16, 12, 2);
        let wav = riff(&fmt_valid, &[0u8; 2]);
        assert!(matches!(read_wav(Cursor::new(wav)), Err(AudioError::Unsupported(_))));

        // Extensible chunk without cbSize.
        let mut short_ext = fmt_payload(WAV_FORMAT_EXTENSIBLE, 1, 44_100, 16, 2, 88_200);
        short_ext.extend_from_slice(&0u16.to_le_bytes()); // only 18 bytes total
        let wav = riff(&short_ext, &[0u8; 2]);
        assert!(matches!(read_wav(Cursor::new(wav)), Err(AudioError::Format(_))));

        // Zero sample rate and zero channels are format errors.
        let zero_rate = fmt_payload(1, 1, 0, 16, 2, 0);
        assert!(matches!(read_wav(Cursor::new(riff(&zero_rate, &[]))), Err(AudioError::Format(_))));
        let zero_ch = fmt_payload(1, 0, 44_100, 16, 0, 0);
        assert!(matches!(read_wav(Cursor::new(riff(&zero_ch, &[]))), Err(AudioError::Format(_))));

        // Unreasonably large fmt chunk is rejected based on header alone.
        let mut huge_fmt = Vec::new();
        huge_fmt.extend_from_slice(b"RIFF");
        huge_fmt.extend_from_slice(&0u32.to_le_bytes());
        huge_fmt.extend_from_slice(b"WAVE");
        huge_fmt.extend_from_slice(b"fmt ");
        huge_fmt.extend_from_slice(&10_000u32.to_le_bytes());
        assert!(matches!(read_wav(Cursor::new(huge_fmt)), Err(AudioError::Format(_))));
    }

    #[test]
    fn data_limit_rejects_huge_declared_chunk_without_reading_it() {
        // Only a header declaring a huge data chunk; no payload follows.
        let fmt = fmt_payload(1, 2, 44_100, 16, 4, 176_400);
        let mut wav = Vec::new();
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&0u32.to_le_bytes());
        wav.extend_from_slice(b"WAVE");
        wav.extend_from_slice(&chunk(b"fmt ", &fmt));
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&(200u32 * 1024 * 1024).to_le_bytes());

        let err = read_wav(Cursor::new(&wav)).unwrap_err();
        assert!(matches!(err, AudioError::TooLarge(_)), "{err:?}");

        let err = read_wav_with_options(Cursor::new(&wav), WavReadOptions::with_max_data_bytes(1024))
            .unwrap_err();
        assert!(matches!(err, AudioError::TooLarge(_)), "{err:?}");

        // A small custom limit is enforced even though the declared data is
        // within the default 32 MiB limit.
        let small = riff(&fmt, &[0u8; 8]);
        let err = read_wav_with_options(
            Cursor::new(&small),
            WavReadOptions::with_max_data_bytes(4),
        )
        .unwrap_err();
        assert!(matches!(err, AudioError::TooLarge(_)), "{err:?}");
        assert!(read_wav_with_options(
            Cursor::new(&small),
            WavReadOptions::with_max_data_bytes(8)
        )
        .is_ok());
    }

    #[test]
    fn float_wav_sanitizes_non_finite_values_on_read() {
        let fmt = fmt_payload(WAV_FORMAT_IEEE_FLOAT, 1, 48_000, 32, 4, 192_000);
        let mut data = Vec::new();
        for v in [0.25_f32, f32::NAN, f32::INFINITY, -5.0, 5.0] {
            data.extend_from_slice(&v.to_le_bytes());
        }
        let decoded = read_wav(Cursor::new(riff(&fmt, &data))).unwrap();
        assert_eq!(decoded.samples(), &[0.25, 0.0, 0.0, -1.0, 1.0]);
    }

    #[test]
    fn writer_keeps_dither_continuous_across_calls() {
        let fmt = fmt_payload(1, 1, 44_100, 16, 2, 88_200);
        let _ = fmt;
        let samples: Vec<f32> = (0..100).map(|i| (i as f32 - 50.0) / 60.0).collect();
        let seed = 0xAABB_CCDD_EEFF_0011;
        let opts = WavWriteOptions::with_dither(Dither::Tpdf { seed });

        // Encode in one call via a temporary mono buffer.
        let buffer = AudioBuffer::mono(44_100, samples.clone()).unwrap();
        let one_call = encode_wav(&buffer, SampleFormat::I16, opts).unwrap();

        // Encode via WavWriter in three uneven chunks with the same dither.
        let spec = WavSpec::new(44_100, 1, SampleFormat::I16).unwrap();
        let mut writer = WavWriter::new(Cursor::new(Vec::new()), spec, opts).unwrap();
        writer.write_samples(&samples[..17]).unwrap();
        writer.write_samples(&samples[17..61]).unwrap();
        writer.write_samples(&samples[61..]).unwrap();
        let chunked = writer.finish().unwrap().into_inner();
        assert_eq!(one_call, chunked);
    }

    #[test]
    fn writer_validates_arguments_and_buffer_match() {
        let spec = WavSpec::new(44_100, 2, SampleFormat::I16).unwrap();
        let mut writer = WavWriter::new(Cursor::new(Vec::new()), spec, WavWriteOptions::default()).unwrap();
        assert!(matches!(
            writer.write_samples(&[0.0]),
            Err(AudioError::InvalidArgument(_))
        ));
        let wrong_rate = AudioBuffer::stereo(48_000, vec![0.0, 0.0]).unwrap();
        assert!(matches!(
            writer.write_buffer(&wrong_rate),
            Err(AudioError::InvalidArgument(_))
        ));
        let wrong_channels = AudioBuffer::mono(44_100, vec![0.0]).unwrap();
        assert!(matches!(
            writer.write_buffer(&wrong_channels),
            Err(AudioError::InvalidArgument(_))
        ));
        assert_eq!(writer.data_bytes(), 0);
        writer.write_samples(&[0.0, 0.0]).unwrap();
        assert_eq!(writer.data_bytes(), 4);

        assert!(matches!(
            WavSpec::new(0, 1, SampleFormat::I16),
            Err(AudioError::InvalidArgument(_))
        ));
        assert!(matches!(
            WavSpec::new(44_100, 3, SampleFormat::I16),
            Err(AudioError::InvalidArgument(_))
        ));
        // Byte rate must fit in u32: 2 ch × 4 bytes × 536_870_912 overflows.
        assert!(matches!(
            WavSpec::new(u32::MAX, 2, SampleFormat::F32),
            Err(AudioError::InvalidArgument(_))
        ));
    }

    #[test]
    fn file_roundtrip_works() {
        let dir = std::env::temp_dir();
        let path = dir.join(format!(
            "dsm-audio-wav-test-{}-{}.wav",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let buffer = AudioBuffer::stereo(44_100, vec![0.5, -0.5, 0.25, -0.25]).unwrap();
        write_wav_file(&path, &buffer, SampleFormat::I16, WavWriteOptions::default()).unwrap();
        let decoded = read_wav_file(&path).unwrap();
        let _ = std::fs::remove_file(&path);
        assert_eq!(decoded.sample_rate(), 44_100);
        assert_eq!(decoded.channels(), 2);
        assert_eq!(decoded.frames(), 2);
        for (a, b) in decoded.samples().iter().zip(buffer.samples()) {
            assert!((a - b).abs() <= 0.5 / 32_767.0 + 1e-6);
        }
        // Sanity: decoding raw bytes directly matches the decoder module.
        let raw = encode_samples(&[0.5, -0.5], SampleFormat::I16, Dither::None);
        assert_eq!(decode_samples(&raw, SampleFormat::I16).unwrap().len(), 2);
    }
}
