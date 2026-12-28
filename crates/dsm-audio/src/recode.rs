//! Decode → process → encode pipeline used by the playback lab.
//!
//! The lab accepts three kinds of sources:
//!
//! - **WAV** — any PCM/float WAV supported by [`crate::wav`] (mono/stereo,
//!   8/16/32-bit PCM or 32-bit float), normalized to 48 kHz stereo;
//! - **MIDI** — Standard MIDI File format 0/1 rendered by the engine's
//!   64-timbre synthesizer, drum kit and reverb, then safe-mastered;
//! - **PS1 boot reference** — the original synthesized reference track from
//!   [`crate::ps1_boot`] (code-generated laboratory reference, not a Sony
//!   recording).
//!
//! The modes are sound-character tiers (v0.2.0-alpha.6): 8-bit is an original
//! Dendy/NES-like APU/DAC tier, 16-bit is a vintage 32 kHz-class sample-hold
//! retro PCM converter tier (HPF 95 Hz to tighten the low end, LP 15 kHz,
//! ZOH 32 000 Hz, reconstruction LP 15.5 kHz, I16 + TPDF — upper notes are
//! preserved), and 32-bit / MIDI-synth keep the transparent 48 kHz float path.  [`crate::ps1_boot`] and this module are
//! pure functions over byte slices/audio buffers; the HTTP server and WASAPI
//! output live in the `audio_lab` binary.

use std::io::Cursor;
use std::sync::OnceLock;

use crate::buffer::AudioBuffer;
use crate::error::Result;
use crate::flac::{
    decode_flac, encode_flac_with_options, FlacEncodeOptions, DEFAULT_FLAC_BLOCK_SIZE,
};
use crate::limiter::Limiter;
use crate::midi::parse_smf;
use crate::nes_apu::{render_ps1_boot_chip, render_smf_chip, CHIP_SAMPLE_RATE};
use crate::ps1_boot::render_ps1_boot_reference;
use crate::quality::integrated_lufs;
use crate::render::{render_smf_with_stats, RenderOptions, RenderStats};
use crate::sample::{decode_samples, encode_samples, Dither, SampleFormat};
use crate::synth::{DynamicCurve, InstrumentBank, ReverbOptions};
use crate::wav::{encode_wav, read_wav, WavWriteOptions};

/// Output sample rate of the lab pipeline and WASAPI playback.
pub const LAB_SAMPLE_RATE: u32 = 48_000;
/// Deterministic TPDF dither seed used when converting to 16-bit (8-bit is
/// intentionally undithered console grit).
pub const LAB_DITHER_SEED: u64 = 0x4453_4D41_5544_494F; // "DSMAUDIO"

/// Selectable output/playback modes of the lab.
///
/// The modes are **sound-character tiers**, not just bit-depth switches:
/// 8-bit is a Dendy/NES-like 8-bit console mode, 16-bit is a vintage 32 kHz
/// sample-hold retro-PCM tier with a tighter low end, TPDF and 16-bit-era
/// conversion while keeping the upper register intact (not a transparent
/// filter, and not Sega FM), 32-bit is the transparent 48 kHz float path.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LabMode {
    /// 8-bit console character: MIDI and the built-in PS1-boot reference are
    /// rendered as an original 2A03-style chiptune (two pulse channels,
    /// triangle bass, LFSR noise) and quantized to 8-bit U8 without dither;
    /// WAV sources go through an 8-bit DAC sample-hold path (mono, 11.025 kHz
    /// hold, NES-like output filter, U8 without dither).
    Bits8,
    /// 16-bit retro-PCM character: 95 Hz high-pass (tight, no sub-bass), 4th-
    /// order anti-alias low-pass at 15 kHz, 32 000 Hz sample-and-hold,
    /// 15.5 kHz reconstruction low-pass, then I16 + TPDF.  Keeps the upper
    /// notes present; distinct from the full-band 32-bit path via the tighter
    /// low end, TPDF noise and 32 kHz-class conversion (not Sega FM).
    Bits16,
    /// 32-bit IEEE float, transparent (no quantization, full 48 kHz band).
    Bits32,
    /// MIDI synthesizer mode: full-quality 64-timbre synth render for
    /// MIDI/built-in tracks; for WAV sources it plays the decoded 48 kHz
    /// stereo signal as float.
    MidiSynth,
}

impl LabMode {
    /// All modes in UI order.
    pub const ALL: [LabMode; 4] = [
        LabMode::Bits8,
        LabMode::Bits16,
        LabMode::Bits32,
        LabMode::MidiSynth,
    ];

    /// Stable identifier used in API query strings and JSON.
    pub const fn id(self) -> &'static str {
        match self {
            LabMode::Bits8 => "8bit",
            LabMode::Bits16 => "16bit",
            LabMode::Bits32 => "32bit",
            LabMode::MidiSynth => "midi",
        }
    }

    /// Human-readable mode label.
    pub const fn label(self) -> &'static str {
        match self {
            LabMode::Bits8 => "8-bit (Dendy/NES)",
            LabMode::Bits16 => "16-bit (ретро-PCM)",
            LabMode::Bits32 => "32-bit (float)",
            LabMode::MidiSynth => "MIDI-синтезатор",
        }
    }

    /// Parses a mode identifier from the API/UI.
    pub fn from_id(id: &str) -> Option<Self> {
        match id.trim().to_ascii_lowercase().as_str() {
            "8bit" | "8" | "u8" => Some(LabMode::Bits8),
            "16bit" | "16" | "i16" => Some(LabMode::Bits16),
            "32bit" | "32" | "f32" => Some(LabMode::Bits32),
            "midi" | "synth" | "midi-synth" => Some(LabMode::MidiSynth),
            _ => None,
        }
    }

    /// Output sample format used when encoding this mode to PCM/WAV.
    pub const fn sample_format(self) -> SampleFormat {
        match self {
            LabMode::Bits8 => SampleFormat::U8,
            LabMode::Bits16 => SampleFormat::I16,
            LabMode::Bits32 | LabMode::MidiSynth => SampleFormat::F32,
        }
    }

    /// Dither applied during the encode step.
    ///
    /// 8-bit intentionally uses crisp truncation/rounding without dither: the
    /// dither noise would hide the console grit and make 8-bit sound too close
    /// to a modern dithered master. 16-bit uses TPDF.
    pub const fn dither(self) -> Dither {
        match self {
            LabMode::Bits16 => Dither::Tpdf {
                seed: LAB_DITHER_SEED,
            },
            LabMode::Bits8 | LabMode::Bits32 | LabMode::MidiSynth => Dither::None,
        }
    }

    /// Short dither label for status/JSON output.
    pub const fn dither_label(self) -> &'static str {
        match self {
            LabMode::Bits16 => "TPDF",
            _ => "none",
        }
    }

    /// True when the samples are actually quantized (8/16-bit modes).
    pub const fn quantized(self) -> bool {
        matches!(self, LabMode::Bits8 | LabMode::Bits16)
    }

    /// Short description of the conversion for status lines/JSON.
    pub const fn pipeline_label(self) -> &'static str {
        match self {
            LabMode::Bits8 => {
                "8-bit: WAV → mono 11.025 кГц sample-hold → U8 (без дизера); MIDI/PS1 boot → 2A03-подобный APU (2 pulse + triangle + noise) → U8"
            }
            LabMode::Bits16 => {
                "16-bit: HPF 95 Гц + LP 15 кГц (4-й порядок) → 32 кГц sample-hold → LP 15.5 кГц → I16 + TPDF (верхние ноты сохранены)"
            }
            LabMode::Bits32 => "32-bit: 48 кГц stereo, F32 (полная полоса, transparent)",
            LabMode::MidiSynth => {
                "MIDI-синтезатор: 64 тембра, drum kit, реверб → 48 кГц stereo, F32"
            }
        }
    }
}

/// Kind of source that produced a [`PreparedAudio`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LabSourceKind {
    /// WAV file decoded by [`crate::wav`].
    Wav,
    /// Native FLAC file decoded by [`crate::flac`].
    Flac,
    /// Standard MIDI File rendered by the synthesizer.
    Midi,
    /// Built-in PS1-boot-style synthesized reference.
    BuiltinPs1Boot,
}

impl LabSourceKind {
    /// Stable identifier used in JSON.
    pub const fn id(self) -> &'static str {
        match self {
            LabSourceKind::Wav => "wav",
            LabSourceKind::Flac => "flac",
            LabSourceKind::Midi => "midi",
            LabSourceKind::BuiltinPs1Boot => "builtin",
        }
    }

    /// Human-readable label.
    pub const fn label(self) -> &'static str {
        match self {
            LabSourceKind::Wav => "WAV",
            LabSourceKind::Flac => "FLAC",
            LabSourceKind::Midi => "MIDI",
            LabSourceKind::BuiltinPs1Boot => "PS1 boot · синтез-референс",
        }
    }
}

/// Result of decoding, rendering and re-encoding one source.
pub struct PreparedAudio {
    /// 48 kHz stereo float buffer ready for [`crate::Player::play_buffer`] or
    /// WAV export.
    pub buffer: AudioBuffer,
    /// Selected mode.
    pub mode: LabMode,
    /// Sample format of [`PreparedAudio::buffer`] and of the exported WAV.
    pub format: SampleFormat,
    /// True when quantization + dither were applied.
    pub quantized: bool,
    /// Kind of the input source.
    pub source_kind: LabSourceKind,
    /// Frames in the decoded/resampled pre-quantization source.
    pub source_frames: usize,
    /// Original sample rate (or the internal render rate for MIDI/built-in).
    pub source_sample_rate: u32,
    /// Original channel count (or 2 for stereo renders).
    pub source_channels: u16,
    /// Output frames at 48 kHz stereo.
    pub output_frames: usize,
    /// Sample peak of the final buffer (`0.0..=1.0`).
    pub peak: f32,
    /// RMS of the final buffer (`0.0..=1.0`).
    pub rms: f32,
    /// BS.1770-style integrated loudness of the final buffer, if ≥ 400 ms.
    pub integrated_lufs: Option<f64>,
    /// Render statistics when the source was a MIDI file.
    pub render_stats: Option<RenderStats>,
}

impl PreparedAudio {
    /// Duration in seconds of the prepared buffer.
    pub fn duration_seconds(&self) -> f64 {
        self.output_frames as f64 / LAB_SAMPLE_RATE as f64
    }

    /// Encodes the prepared buffer as a WAV file in the mode's sample format.
    ///
    /// The buffer has already been quantized/dithered, so the WAV writer adds
    /// no further dither; the file is a literal decode → encode result.
    pub fn encode_wav(&self) -> Result<Vec<u8>> {
        encode_wav(
            &self.buffer,
            self.format,
            WavWriteOptions::with_dither(Dither::None),
        )
    }

    /// Encodes the prepared buffer as a native FLAC stream.
    ///
    /// Bit depth follows the mode's output format: 8-bit for `U8` (8-bit
    /// mode), 16-bit for `I16` (16-bit mode) and 24-bit for `F32` (32-bit and
    /// MIDI-synth modes; FLAC has no float samples, so the 48 kHz stereo
    /// buffer is quantised to 24 bits), 4096-frame blocks, with the
    /// `dsm-audio` VORBIS_COMMENT vendor string.
    ///
    /// For the 8-bit and 16-bit modes the already-quantised integer PCM of
    /// the mode (the exact samples written by [`PreparedAudio::encode_wav`])
    /// is handed to [`crate::flac::encode_flac_pcm`], so the FLAC integer
    /// samples match the WAV export sample-for-sample (no float round-trip
    /// and no second quantisation/dither step).
    pub fn encode_flac(&self) -> Result<Vec<u8>> {
        let options = FlacEncodeOptions {
            bits_per_sample: match self.format {
                SampleFormat::U8 => 8,
                SampleFormat::I16 => 16,
                SampleFormat::I32 | SampleFormat::F32 => 24,
            },
            block_size: DEFAULT_FLAC_BLOCK_SIZE,
            include_vorbis_comment: true,
        };
        match self.format {
            SampleFormat::U8 => {
                let bytes = encode_samples(self.buffer.samples(), SampleFormat::U8, Dither::None);
                let samples: Vec<i32> = bytes.iter().map(|&byte| byte as i32 - 128).collect();
                crate::flac::encode_flac_pcm(
                    LAB_SAMPLE_RATE,
                    2,
                    8,
                    &samples,
                    options,
                )
            }
            SampleFormat::I16 => {
                let bytes = encode_samples(self.buffer.samples(), SampleFormat::I16, Dither::None);
                let samples: Vec<i32> = bytes
                    .chunks_exact(2)
                    .map(|c| i16::from_le_bytes([c[0], c[1]]) as i32)
                    .collect();
                crate::flac::encode_flac_pcm(
                    LAB_SAMPLE_RATE,
                    2,
                    16,
                    &samples,
                    options,
                )
            }
            SampleFormat::I32 | SampleFormat::F32 => {
                encode_flac_with_options(&self.buffer, options)
            }
        }
    }
}

/// Fast polyphase windowed-sinc resampler for the lab's on-the-fly path.
///
/// It keeps the same kernel as [`crate::resample`] (16-lobe Blackman-windowed
/// sinc, 0.96 anti-alias cutoff when downsampling, edge normalization) but
/// stores 256 precomputed fractional-phase tables instead of evaluating
/// `sin`/`cos` for every tap of every output frame.  This makes converting a
/// 10 s 44.1 kHz stereo file to 48 kHz take milliseconds instead of seconds.
fn resample_fast(buffer: &AudioBuffer, target_rate: u32) -> Result<AudioBuffer> {
    let source_rate = buffer.sample_rate();
    if target_rate == 0 {
        return Err(crate::error::AudioError::InvalidArgument(
            "target sample rate must be greater than zero".into(),
        ));
    }
    if target_rate == source_rate {
        return Ok(buffer.clone());
    }
    let channels = buffer.channels() as usize;
    let in_frames = buffer.frames();
    if in_frames == 0 {
        return AudioBuffer::new(target_rate, buffer.channels(), Vec::new());
    }
    let out_frames = ((in_frames as u128) * (target_rate as u128) + source_rate as u128 - 1)
        / source_rate as u128;
    let out_frames = usize::try_from(out_frames).map_err(|_| {
        crate::error::AudioError::TooLarge("resampled output is too large".into())
    })?;
    let cutoff = if target_rate < source_rate {
        (target_rate as f64 / source_rate as f64) * 0.96
    } else {
        1.0
    };
    const LOBES: f64 = 16.0;
    const PHASES: usize = 256;
    let radius = (LOBES / cutoff).ceil() as i64;
    let taps = (2 * radius + 1) as usize;
    let step = source_rate as f64 / target_rate as f64;

    let kernel = |d: f64| -> f64 {
        let u = d * cutoff / LOBES;
        if !(-1.0..1.0).contains(&u) {
            return 0.0;
        }
        let pi_u = std::f64::consts::PI * u;
        let window = 0.42 + 0.5 * pi_u.cos() + 0.08 * (2.0 * pi_u).cos();
        let x = cutoff * d;
        let sinc = if x.abs() < 1e-12 {
            1.0
        } else {
            let pi_x = std::f64::consts::PI * x;
            pi_x.sin() / pi_x
        };
        cutoff * sinc * window
    };

    // phases[q][j] is the weight for source offset (j - radius) when the
    // fractional position is q / PHASES.
    let mut phases = vec![0.0f32; PHASES * taps];
    for q in 0..PHASES {
        let frac = q as f64 / PHASES as f64;
        let row = &mut phases[q * taps..(q + 1) * taps];
        for (j, slot) in row.iter_mut().enumerate() {
            let offset = j as i64 - radius;
            let d = frac - offset as f64;
            *slot = kernel(d) as f32;
        }
    }

    let src = buffer.samples();
    let mut out = vec![0.0f32; out_frames * channels];
    let src_frames = in_frames as i64;
    for n in 0..out_frames {
        let pos = n as f64 * step;
        let base = pos.floor() as i64;
        let frac = pos - base as f64;
        let q = ((frac * PHASES as f64).round() as usize) & (PHASES - 1);
        let row = &phases[q * taps..(q + 1) * taps];
        let mut sum_w = 0.0f64;
        let mut acc = [0.0f64; 2];
        for (j, &w) in row.iter().enumerate() {
            let weight = w as f64;
            if weight == 0.0 {
                continue;
            }
            let source_index = base + j as i64 - radius;
            if source_index < 0 || source_index >= src_frames {
                continue;
            }
            sum_w += weight;
            let index = source_index as usize * channels;
            acc[0] += weight * src[index] as f64;
            if channels == 2 {
                acc[1] += weight * src[index + 1] as f64;
            }
        }
        if sum_w != 0.0 {
            let inv = 1.0 / sum_w;
            let out_index = n * channels;
            out[out_index] = (acc[0] * inv) as f32;
            if channels == 2 {
                out[out_index + 1] = (acc[1] * inv) as f32;
            }
        }
    }
    AudioBuffer::new(target_rate, buffer.channels(), out)
}

fn to_48k_stereo(buffer: AudioBuffer) -> Result<AudioBuffer> {
    let stereo = if buffer.channels() == 1 {
        let frames = buffer.frames();
        let mut samples = Vec::with_capacity(frames.saturating_mul(2));
        for &sample in buffer.samples() {
            samples.push(sample);
            samples.push(sample);
        }
        AudioBuffer::new(buffer.sample_rate(), 2, samples)?
    } else {
        buffer
    };
    if stereo.sample_rate() == LAB_SAMPLE_RATE {
        Ok(stereo)
    } else {
        resample_fast(&stereo, LAB_SAMPLE_RATE)
    }
}

/// 8-bit console DAC path for WAV sources: mono downmix, sample-and-hold at
/// 11.025 kHz (zero-order hold up to 48 kHz, pixelated 8-bit grit, no
/// anti-alias), gentle 9 kHz RC smoothing, duplicated to stereo.  The final
/// U8 quantization (without dither) happens in [`finalize`].
fn console_8bit_wav_pipeline(base: &AudioBuffer) -> AudioBuffer {
    let frames = base.frames();
    if frames == 0 {
        return AudioBuffer::new(LAB_SAMPLE_RATE, 2, Vec::new()).expect("valid empty buffer");
    }
    let src = base.samples();
    let sr = LAB_SAMPLE_RATE as f64;
    const HOLD_RATE: f64 = 11_025.0;
    let lp_alpha = 1.0 - (-std::f64::consts::TAU * 9_000.0 / sr).exp();
    let mut mono = Vec::with_capacity(frames);
    for i in 0..frames {
        mono.push((src[i * 2] as f64 + src[i * 2 + 1] as f64) * 0.5);
    }
    let mut out = Vec::with_capacity(frames * 2);
    let mut lp = 0.0f64;
    for i in 0..frames {
        let source_pos = i as f64 * HOLD_RATE / sr;
        let index = (source_pos.floor() as usize).min(frames - 1);
        let held = mono[index];
        lp += lp_alpha * (held - lp);
        let sample = lp.clamp(-1.0, 1.0) as f32;
        out.push(sample);
        out.push(sample);
    }
    AudioBuffer::new(LAB_SAMPLE_RATE, 2, out).expect("valid console 8-bit buffer")
}

fn lowpass_biquad_48k(samples: &mut [f32], channels: usize, cutoff_hz: f64, q: f64) {
    let sr = LAB_SAMPLE_RATE as f64;
    let w0 = std::f64::consts::TAU * cutoff_hz / sr;
    let (sin_w0, cos_w0) = w0.sin_cos();
    let alpha = sin_w0 / (2.0 * q.max(1e-6));
    let a0 = 1.0 + alpha;
    let b0 = (1.0 - cos_w0) * 0.5;
    let b1 = 1.0 - cos_w0;
    let b2 = b0;
    let a1 = -2.0 * cos_w0;
    let a2 = 1.0 - alpha;
    for channel in 0..channels.min(samples.len()) {
        let (mut x1, mut x2, mut y1, mut y2) = (0.0f64, 0.0f64, 0.0f64, 0.0f64);
        let mut i = channel;
        while i < samples.len() {
            let x = samples[i] as f64;
            let y = (b0 * x + b1 * x1 + b2 * x2 - a1 * y1 - a2 * y2) / a0;
            samples[i] = y as f32;
            x2 = x1;
            x1 = x;
            y2 = y1;
            y1 = y;
            i += channels;
        }
    }
}

/// Sample rate of the 16-bit retro tier: a genuine 32 kHz / 16-bit-class
/// converter pipeline (retro PCM era) rather than a low-pass that removes the
/// upper octave.  v0.2.0-alpha.7: restored the high notes — the alpha.6
/// 22.05 kHz / 8.5 kHz chain cut everything above ~8–10 kHz and sounded like
/// the top was chopped off.
const RETRO_16BIT_RATE_HZ: f64 = 32_000.0;

fn highpass_biquad_48k(samples: &mut [f32], channels: usize, cutoff_hz: f64, q: f64) {
    let sr = LAB_SAMPLE_RATE as f64;
    let w0 = std::f64::consts::TAU * cutoff_hz / sr;
    let (sin_w0, cos_w0) = w0.sin_cos();
    let alpha = sin_w0 / (2.0 * q.max(1e-6));
    let a0 = 1.0 + alpha;
    let b0 = (1.0 + cos_w0) * 0.5;
    let b1 = -(1.0 + cos_w0);
    let b2 = b0;
    let a1 = -2.0 * cos_w0;
    let a2 = 1.0 - alpha;
    for channel in 0..channels.min(samples.len()) {
        let (mut x1, mut x2, mut y1, mut y2) = (0.0f64, 0.0f64, 0.0f64, 0.0f64);
        let mut i = channel;
        while i < samples.len() {
            let x = samples[i] as f64;
            let y = (b0 * x + b1 * x1 + b2 * x2 - a1 * y1 - a2 * y2) / a0;
            samples[i] = y as f32;
            x2 = x1;
            x1 = x;
            y2 = y1;
            y1 = y;
            i += channels;
        }
    }
}

/// 16-bit retro character (v0.2.0-alpha.7): a 32 kHz-class 16-bit PCM converter
/// with the upper notes restored.
///
/// 1. Vintage 16-bit voicing: 2nd-order 95 Hz high-pass removes only the
///    sub-bass weight (tight low end), keeping all musical lows and mids.
/// 2. 4th-order anti-alias low-pass at 15 kHz (two cascaded Butterworth-Q
///    biquads): keeps the upper register and harmonics up to ~13–14 kHz
///    (bells, strings, cymbals remain present), rolling off only the extreme
///    air above ~15 kHz for the 32 kHz Nyquist region.
/// 3. Sample-and-hold at 32 000 Hz (zero-order hold back to 48 kHz).
/// 4. 2nd-order reconstruction low-pass at 15.5 kHz tames 32 kHz images.
/// 5. The caller quantizes to I16 with TPDF (`finalize`).
///
/// History: alpha.5 was only a 10.5 kHz low-pass at 48 kHz (indistinguishable
/// from 32-bit); alpha.6 went too far with 22.05 kHz / 8.5 kHz and the owner
/// correctly reported that 16-bit had lost its upper notes ("будто срезали
/// верх — неправильная настройка decoder").  Alpha.7 keeps the 16-bit/32-bit
/// difference through the tighter low end, TPDF and 32 kHz-class conversion
/// without cutting the upper register.
fn retro_bandlimit_16bit(base: &AudioBuffer) -> AudioBuffer {
    let mut samples = base.samples().to_vec();
    let channels = base.channels() as usize;
    let q = std::f64::consts::FRAC_1_SQRT_2;
    // 1. Vintage 16-bit voicing: no sub-bass rumble, tighter low end.
    highpass_biquad_48k(&mut samples, channels, 95.0, q);
    // 2. 32 kHz-class anti-alias low-pass: upper notes stay, >15 kHz rolls off.
    lowpass_biquad_48k(&mut samples, channels, 15_000.0, q);
    lowpass_biquad_48k(&mut samples, channels, 15_000.0, q);
    // 3. 32 000 Hz sample-and-hold (zero-order hold to the 48 kHz engine rate).
    let frames = base.frames();
    let step = RETRO_16BIT_RATE_HZ / LAB_SAMPLE_RATE as f64;
    let mut held = vec![0.0f32; frames * channels];
    let inv_step = 1.0 / step;
    for i in 0..frames {
        // Sample clock k ticks at time k / 32 000 s; hold that value until the
        // next tick.  In 48 kHz input frames the sampled position is
        // k * (48 000 / 32 000).
        let k = (i as f64 * step).floor();
        let src = ((k * inv_step).round() as usize).min(frames - 1);
        for c in 0..channels {
            held[i * channels + c] = samples[src * channels + c];
        }
    }
    // 4. Gentle reconstruction filter (one Butterworth-Q biquad at 15.5 kHz).
    let mut samples = held;
    lowpass_biquad_48k(&mut samples, channels, 15_500.0, q);
    AudioBuffer::new(base.sample_rate(), base.channels(), samples).expect("valid band-limited buffer")
}

fn finalize(
    base: AudioBuffer,
    mode: LabMode,
    source_kind: LabSourceKind,
    source_frames: usize,
    source_sample_rate: u32,
    source_channels: u16,
    render_stats: Option<RenderStats>,
) -> Result<PreparedAudio> {
    debug_assert_eq!(base.sample_rate(), LAB_SAMPLE_RATE);
    debug_assert_eq!(base.channels(), 2);
    let output_frames = base.frames();
    let (buffer, format, quantized) = match mode {
        LabMode::Bits8 | LabMode::Bits16 => {
            let format = mode.sample_format();
            let encoded = encode_samples(base.samples(), format, mode.dither());
            let decoded = decode_samples(&encoded, format)?;
            let buffer = AudioBuffer::new(LAB_SAMPLE_RATE, 2, decoded)?;
            (buffer, format, true)
        }
        LabMode::Bits32 | LabMode::MidiSynth => (base, SampleFormat::F32, false),
    };
    let peak = buffer.peak();
    let rms = buffer.rms();
    let lufs = integrated_lufs(&buffer);
    Ok(PreparedAudio {
        buffer,
        mode,
        format,
        quantized,
        source_kind,
        source_frames,
        source_sample_rate,
        source_channels,
        output_frames,
        peak,
        rms,
        integrated_lufs: lufs,
        render_stats,
    })
}

/// Decodes a WAV file, converts it to 48 kHz stereo, then applies `mode`.
///
/// Source metadata (original sample rate/channels/frames) is reported in the
/// returned [`PreparedAudio`].  Invalid or empty WAV data yields an error.
pub fn prepare_wav(bytes: &[u8], mode: LabMode) -> Result<PreparedAudio> {
    let original = read_wav(Cursor::new(bytes))?;
    prepare_sampled_source(original, mode, LabSourceKind::Wav)
}

/// Decodes a native FLAC file, converts it to 48 kHz stereo, then applies
/// `mode` exactly like [`prepare_wav`].
pub fn prepare_flac(bytes: &[u8], mode: LabMode) -> Result<PreparedAudio> {
    let decoded = decode_flac(bytes)?;
    prepare_sampled_source(decoded.audio, mode, LabSourceKind::Flac)
}

/// Applies the lab's 48 kHz stereo conversion and mode character to a decoded
/// sampled source (WAV or FLAC).
fn prepare_sampled_source(
    original: AudioBuffer,
    mode: LabMode,
    source_kind: LabSourceKind,
) -> Result<PreparedAudio> {
    let origin_frames = original.frames();
    let origin_rate = original.sample_rate();
    let origin_channels = original.channels();
    let converted = to_48k_stereo(original)?;
    let processed = match mode {
        LabMode::Bits8 => console_8bit_wav_pipeline(&converted),
        LabMode::Bits16 => retro_bandlimit_16bit(&converted),
        LabMode::Bits32 | LabMode::MidiSynth => converted,
    };
    finalize(
        processed,
        mode,
        source_kind,
        origin_frames,
        origin_rate,
        origin_channels,
        None,
    )
}

/// Validates WAV bytes and returns `(frames, sample_rate, channels)` in the
/// original file's format.
pub fn inspect_wav(bytes: &[u8]) -> Result<(usize, u32, u16)> {
    let buffer = read_wav(Cursor::new(bytes))?;
    Ok((buffer.frames(), buffer.sample_rate(), buffer.channels()))
}

/// Validates FLAC bytes by decoding them and returns
/// `(frames, sample_rate, channels, bits_per_sample)` in the original file's
/// format.
pub fn inspect_flac(bytes: &[u8]) -> Result<(usize, u32, u16, u8)> {
    let decoded = decode_flac(bytes)?;
    Ok((
        decoded.audio.frames(),
        decoded.audio.sample_rate(),
        decoded.audio.channels(),
        decoded.info.bits_per_sample,
    ))
}

/// Renders MIDI bytes with the selected engine for `mode`.
///
/// - `Bits8`: original chiptune arrangement ([`render_smf_chip`]): two pulse
///   channels, triangle bass, LFSR noise, quantized to U8 without dither.
/// - `Bits16`: the 64-timbre synthesizer (24 voices, 2 s tail, 18-pad drum
///   kit, reverb, soft curves, `safe_master`), then the vintage 32 kHz-class
///   sample-hold retro converter stage (HPF 95 Hz, LP 15 kHz, ZOH 32 kHz,
///   LP 15.5 kHz) and I16 + TPDF.
/// - `Bits32` / `MidiSynth`: the same synthesizer path, transparent F32.
pub fn prepare_midi(bytes: &[u8], mode: LabMode) -> Result<PreparedAudio> {
    let smf = parse_smf(bytes)?;
    if mode == LabMode::Bits8 {
        // 8-bit mode is a true chiptune arrangement (Dendy/NES-like APU), not
        // the 64-timbre synth followed by quantization.
        let chip = render_smf_chip(&smf)?;
        let frames = chip.frames();
        return finalize(
            chip,
            mode,
            LabSourceKind::Midi,
            frames,
            CHIP_SAMPLE_RATE,
            1,
            None,
        );
    }
    let bank = InstrumentBank::default();
    let options = RenderOptions {
        sample_rate: LAB_SAMPLE_RATE,
        max_voices: crate::render::DEFAULT_MAX_VOICES,
        tail_seconds: 2.0,
        gain: 1.0,
        reverb: ReverbOptions::new(0.18, 0.74, 0.35)?,
        volume_curve: DynamicCurve::Soft,
        expression_curve: DynamicCurve::Soft,
    };
    let (raw, stats) = render_smf_with_stats(&smf, &bank, &options)?;
    let mut mastered = Limiter::safe_master().process(&raw, 1.0)?;
    if mode == LabMode::Bits16 {
        mastered = retro_bandlimit_16bit(&mastered);
    }
    let frames = mastered.frames();
    finalize(
        mastered,
        mode,
        LabSourceKind::Midi,
        frames,
        LAB_SAMPLE_RATE,
        2,
        Some(stats),
    )
}

/// Returns the cached built-in PS1-boot-style reference (rendered once per
/// process; the audio itself is deterministic).
pub fn builtin_ps1_boot_reference() -> &'static AudioBuffer {
    static REFERENCE: OnceLock<AudioBuffer> = OnceLock::new();
    REFERENCE.get_or_init(render_ps1_boot_reference)
}

/// Renders the built-in PS1-boot-style reference and applies `mode`.
///
/// `Bits8` uses the original hand-written 15 s 8-bit chiptune arrangement
/// ([`render_ps1_boot_chip`]); `Bits16` applies the vintage 32 kHz-class
/// sample-hold retro converter stage (HPF 95 Hz, LP 15 kHz, ZOH 32 000 Hz,
/// reconstruction LP 15.5 kHz, I16 + TPDF); `Bits32`/`MidiSynth` return the
/// transparent 15 s / 48 kHz float reference.
pub fn prepare_builtin_ps1_boot(mode: LabMode) -> Result<PreparedAudio> {
    if mode == LabMode::Bits8 {
        let chip = render_ps1_boot_chip();
        let frames = chip.frames();
        return finalize(
            chip,
            mode,
            LabSourceKind::BuiltinPs1Boot,
            frames,
            CHIP_SAMPLE_RATE,
            1,
            None,
        );
    }
    let mut reference = builtin_ps1_boot_reference().clone();
    if mode == LabMode::Bits16 {
        reference = retro_bandlimit_16bit(&reference);
    }
    let frames = reference.frames();
    finalize(
        reference,
        mode,
        LabSourceKind::BuiltinPs1Boot,
        frames,
        LAB_SAMPLE_RATE,
        2,
        None,
    )
}

/// Estimates the duration and event count of a MIDI file without rendering
/// the full audio (best-effort for the playlist; duration excludes the tail).
pub fn inspect_midi(bytes: &[u8]) -> Result<(f64, usize)> {
    let smf = parse_smf(bytes)?;
    let events: usize = smf.tracks.iter().map(|t| t.events.len()).sum();
    let tempo = smf.tempo_map()?;
    let last_tick = smf
        .tracks
        .iter()
        .flat_map(|t| t.events.iter().map(|e| e.tick))
        .max()
        .unwrap_or(0);
    Ok((tempo.seconds_at_tick(last_tick).max(0.0), events))
}

/// Extension-based source detection for uploaded file names.
pub fn detect_kind(file_name: &str) -> Option<LabSourceKind> {
    let lower = file_name.to_ascii_lowercase();
    if lower.ends_with(".wav") {
        Some(LabSourceKind::Wav)
    } else if lower.ends_with(".flac") {
        Some(LabSourceKind::Flac)
    } else if lower.ends_with(".mid") || lower.ends_with(".midi") {
        Some(LabSourceKind::Midi)
    } else {
        None
    }
}

/// Checks whether a file name has a supported extension.
pub fn is_supported_file_name(file_name: &str) -> bool {
    detect_kind(file_name).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mode_ids_roundtrip_and_labels_are_distinct() {
        for mode in LabMode::ALL {
            assert_eq!(LabMode::from_id(mode.id()), Some(mode));
            assert!(!mode.label().is_empty());
            assert!(!mode.pipeline_label().is_empty());
        }
        assert_eq!(LabMode::Bits8.sample_format(), SampleFormat::U8);
        assert_eq!(LabMode::Bits16.sample_format(), SampleFormat::I16);
        assert_eq!(LabMode::Bits32.sample_format(), SampleFormat::F32);
        assert!(LabMode::Bits8.quantized() && LabMode::Bits16.quantized());
        assert!(!LabMode::Bits32.quantized() && !LabMode::MidiSynth.quantized());
        // 8-bit is crisp/undithered console grit; 16-bit uses TPDF.
        assert!(matches!(LabMode::Bits8.dither(), Dither::None));
        assert!(matches!(LabMode::Bits16.dither(), Dither::Tpdf { .. }));
        assert_eq!(LabMode::Bits8.dither_label(), "none");
        assert_eq!(LabMode::Bits16.dither_label(), "TPDF");
        assert!(LabMode::from_id("unknown").is_none());
    }

    #[test]
    fn supported_extensions_are_case_insensitive() {
        assert_eq!(detect_kind("Song.WAV"), Some(LabSourceKind::Wav));
        assert_eq!(detect_kind("Song.FLAC"), Some(LabSourceKind::Flac));
        assert_eq!(detect_kind("theme.mid"), Some(LabSourceKind::Midi));
        assert_eq!(detect_kind("theme.MIDI"), Some(LabSourceKind::Midi));
        assert_eq!(detect_kind("track.mp3"), None);
        assert!(is_supported_file_name("a.mid"));
        assert!(is_supported_file_name("a.flac"));
        assert!(!is_supported_file_name("a.ogg"));
        assert_eq!(LabSourceKind::Flac.id(), "flac");
        assert_eq!(LabSourceKind::Flac.label(), "FLAC");
    }

    #[test]
    fn flac_source_is_prepared_and_encoded_like_wav() {
        // Two short stereo frames: decode via FLAC, then prepare in every mode.
        let original = AudioBuffer::stereo(
            44_100,
            (0..4410)
                .flat_map(|i| {
                    let t = i as f32 / 44_100.0;
                    let l = (t * 440.0 * std::f32::consts::TAU).sin() * 0.4;
                    let r = (t * 660.0 * std::f32::consts::TAU).sin() * 0.3;
                    [l, r]
                })
                .collect(),
        )
        .unwrap();
        let flac = encode_flac_with_options(
            &original,
            FlacEncodeOptions {
                bits_per_sample: 16,
                block_size: 1024,
                include_vorbis_comment: true,
            },
        )
        .unwrap();
        let (frames, rate, channels, bits) = inspect_flac(&flac).unwrap();
        assert_eq!((frames, rate, channels, bits), (4410, 44_100, 2, 16));
        for mode in LabMode::ALL {
            let prepared = prepare_flac(&flac, mode).unwrap();
            assert_eq!(prepared.source_kind, LabSourceKind::Flac);
            assert_eq!(prepared.source_frames, 4410);
            assert_eq!(prepared.source_sample_rate, 44_100);
            assert_eq!(prepared.source_channels, 2);
            assert_eq!(prepared.buffer.sample_rate(), LAB_SAMPLE_RATE);
            assert_eq!(prepared.buffer.channels(), 2);
            assert_eq!(prepared.buffer.frames(), prepared.output_frames);
            // FLAC export mirrors the mode's integer depth and decodes cleanly.
            let exported = prepared.encode_flac().unwrap();
            let decoded = decode_flac(&exported).unwrap();
            assert!(decoded.info.md5_verified);
            let expected_bits = match prepared.format {
                SampleFormat::U8 => 8,
                SampleFormat::I16 => 16,
                SampleFormat::I32 | SampleFormat::F32 => 24,
            };
            assert_eq!(decoded.info.bits_per_sample, expected_bits);
            assert_eq!(decoded.audio.sample_rate(), LAB_SAMPLE_RATE);
            assert_eq!(decoded.audio.channels(), 2);
            assert_eq!(decoded.audio.frames(), prepared.output_frames);
            // For 8/16-bit modes the FLAC integer samples must equal the WAV
            // export integer PCM sample-for-sample (no float drift at ±1 LSB).
            if matches!(prepared.format, SampleFormat::U8 | SampleFormat::I16) {
                let wav = prepared.encode_wav().unwrap();
                let data_pos = wav
                    .windows(4)
                    .position(|w| w == b"data")
                    .expect("WAV data chunk")
                    + 8;
                let (wav_ints, scale): (Vec<i32>, f64) = match prepared.format {
                    SampleFormat::U8 => (
                        wav[data_pos..].iter().map(|&b| b as i32 - 128).collect(),
                        128.0,
                    ),
                    SampleFormat::I16 => (
                        wav[data_pos..]
                            .chunks_exact(2)
                            .map(|c| i16::from_le_bytes([c[0], c[1]]) as i32)
                            .collect(),
                        32_768.0,
                    ),
                    _ => unreachable!(),
                };
                let flac_ints: Vec<i32> = decoded
                    .audio
                    .samples()
                    .iter()
                    .map(|&x| (x as f64 * scale).round() as i32)
                    .collect();
                assert_eq!(flac_ints, wav_ints, "mode {:?}", mode);
            }
        }
        // Corrupt input is rejected, not panicked.
        assert!(prepare_flac(b"fLaC broken", LabMode::Bits32).is_err());
        assert!(inspect_flac(b"not a flac file").is_err());
    }
}
