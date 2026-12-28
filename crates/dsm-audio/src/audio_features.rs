//! Offline spectral and temporal feature extraction for selected PCM streams.
//!
//! The extractor is a neutral analysis stage for future game-audio/input
//! fusion. It does not classify game states, read process memory, identify a
//! game, capture loopback audio or drive a controller. It works only on an
//! already-provided [`AudioBuffer`] and produces bounded, deterministic
//! [`AudioFeatureFrame`] values.
//!
//! Feature frames use a Hann-windowed mono mix and a radix-2 FFT:
//! - RMS and dBFS level;
//! - relative energy in low (`<250 Hz`), mid (`250..2000 Hz`), high
//!   (`2000..6000 Hz`) and air (`>=6000 Hz`) bands;
//! - spectral centroid and spectral flatness (noise-likeness, `0..=1`);
//! - dominant spectral peak and a peak-concentration heuristic named
//!   `pitch_confidence` (not a probabilistic pitch detector);
//! - positive spectral-flux onset strength relative to the previous frame.
//!
//! `pitch_confidence` is deliberately simple: it is the largest non-DC spectral
//! bin's share of total spectral power. A single sustained tone concentrates
//! energy in a few bins; noise spreads it across the spectrum. It is useful for
//! gating and fusion experiments, not for claiming exact pitch or game events.

use crate::buffer::AudioBuffer;
use crate::error::{AudioError, Result};
use crate::fft::fft_radix2;

/// Default analysis window length (1024 frames, power of two).
pub const DEFAULT_FEATURE_FRAME_SIZE: usize = 1024;
/// Default hop between windows (480 frames, 10 ms at 48 kHz).
pub const DEFAULT_FEATURE_HOP_SIZE: usize = 480;
/// Default maximum number of feature frames retained (60 s at 10 ms hops).
pub const DEFAULT_FEATURE_MAX_FRAMES: usize = 6_000;
/// Smallest accepted analysis window.
pub const MIN_FEATURE_FRAME_SIZE: usize = 256;
/// Largest accepted analysis window.
pub const MAX_FEATURE_FRAME_SIZE: usize = 4096;
/// Largest accepted feature-frame budget.
pub const MAX_FEATURE_FRAMES_LIMIT: usize = 60_000;
/// Relative band boundaries in Hz: low, mid, high, air.
pub const FEATURE_BAND_EDGES_HZ: [f32; 3] = [250.0, 2_000.0, 6_000.0];
/// Lowest accepted sample rate for feature extraction.
pub const MIN_FEATURE_SAMPLE_RATE: u32 = 8_000;
/// Highest accepted sample rate for feature extraction.
pub const MAX_FEATURE_SAMPLE_RATE: u32 = 192_000;

/// Configuration for [`extract_audio_features`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AudioFeatureConfig {
    /// Hann window length in frames (`256..=4096`, power of two; default 1024).
    pub frame_size: usize,
    /// Start-to-start hop in frames (`1..=frame_size`; default 480).
    pub hop_size: usize,
    /// Maximum number of frames (`1..=60_000`; default 6000).
    pub max_frames: usize,
}

impl Default for AudioFeatureConfig {
    fn default() -> Self {
        Self {
            frame_size: DEFAULT_FEATURE_FRAME_SIZE,
            hop_size: DEFAULT_FEATURE_HOP_SIZE,
            max_frames: DEFAULT_FEATURE_MAX_FRAMES,
        }
    }
}

impl AudioFeatureConfig {
    /// Creates default analysis options for a sample rate.
    ///
    /// The default window/hop are chosen for 48 kHz. At another rate only
    /// `hop_size` is scaled to the nearest 10 ms, clamped to the default
    /// frame size (so rates above 102.4 kHz use the clamped hop).
    pub fn for_rate(sample_rate: u32) -> Self {
        let hop = ((sample_rate as f64 * 0.010).round() as usize)
            .clamp(1, DEFAULT_FEATURE_FRAME_SIZE);
        Self {
            hop_size: hop,
            ..Self::default()
        }
    }

    /// Validates window, hop and frame budget before allocation.
    pub fn validate(&self) -> Result<()> {
        if !self.frame_size.is_power_of_two()
            || !(MIN_FEATURE_FRAME_SIZE..=MAX_FEATURE_FRAME_SIZE).contains(&self.frame_size)
        {
            return Err(AudioError::InvalidArgument(format!(
                "feature frame_size {} must be a power of two in {MIN_FEATURE_FRAME_SIZE}..={MAX_FEATURE_FRAME_SIZE}",
                self.frame_size
            )));
        }
        if self.hop_size == 0 || self.hop_size > self.frame_size {
            return Err(AudioError::InvalidArgument(format!(
                "feature hop_size {} must be in 1..={}",
                self.hop_size, self.frame_size
            )));
        }
        if self.max_frames == 0 || self.max_frames > MAX_FEATURE_FRAMES_LIMIT {
            return Err(AudioError::InvalidArgument(format!(
                "feature max_frames {} must be in 1..={MAX_FEATURE_FRAMES_LIMIT}",
                self.max_frames
            )));
        }
        Ok(())
    }
}

/// One deterministic analysis frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AudioFeatureFrame {
    /// First input frame in this window (zero-padded short input starts at 0).
    pub start_frame: usize,
    /// Window center time in milliseconds.
    pub time_ms: f64,
    /// RMS of the mono downmix inside the window.
    pub rms: f32,
    /// `20 log10(rms)`, floored at −120 dBFS.
    pub rms_dbfs: f32,
    /// Relative power in low/mid/high/air bands, in dB, floored at −120 dB.
    pub band_energy_db: [f32; 4],
    /// Power-weighted spectral centroid in Hz (`0` for silence).
    pub spectral_centroid_hz: f32,
    /// Spectral flatness in `0..=1` (higher = more noise-like).
    pub spectral_flatness: f32,
    /// Strongest non-DC spectral bin in Hz (`None` for silence).
    pub dominant_frequency_hz: Option<f32>,
    /// Largest non-DC bin's share of total spectral power (`0..=1`).
    pub pitch_confidence: f32,
    /// Positive spectral-flux onset strength in `0..=1`.
    pub onset_strength: f32,
}

/// Result of analyzing one buffer.
#[derive(Clone, Debug, PartialEq)]
pub struct AudioFeatures {
    /// Input sample rate.
    pub sample_rate: u32,
    /// Analysis window length used.
    pub frame_size: usize,
    /// Start-to-start hop used.
    pub hop_size: usize,
    /// Number of input frames covered by the analyzer (all input frames).
    pub input_frames: usize,
    /// Frames in chronological order, starting at frame 0.
    pub frames: Vec<AudioFeatureFrame>,
}

/// Extracts deterministic features from an in-memory buffer.
///
/// Stereo input is downmixed to `0.5 * (L + R)` before analysis. Windows start
/// at `0, hop, 2 * hop, ...` while a complete `frame_size` window fits; input
/// shorter than one window produces one zero-padded frame. The budget
/// `config.max_frames` is enforced before FFT work, and an empty input returns
/// an empty frame list. No device, file, network or thread I/O occurs here.
pub fn extract_audio_features(
    buffer: &AudioBuffer,
    config: &AudioFeatureConfig,
) -> Result<AudioFeatures> {
    config.validate()?;
    let sample_rate = buffer.sample_rate();
    if !(MIN_FEATURE_SAMPLE_RATE..=MAX_FEATURE_SAMPLE_RATE).contains(&sample_rate) {
        return Err(AudioError::InvalidArgument(format!(
            "feature extraction sample rate {sample_rate} must be in {MIN_FEATURE_SAMPLE_RATE}..={MAX_FEATURE_SAMPLE_RATE} Hz"
        )));
    }
    let input_frames = buffer.frames();
    if input_frames == 0 {
        return Ok(AudioFeatures {
            sample_rate,
            frame_size: config.frame_size,
            hop_size: config.hop_size,
            input_frames,
            frames: Vec::new(),
        });
    }

    let starts: Vec<usize> = if input_frames < config.frame_size {
        vec![0]
    } else {
        (0..=input_frames - config.frame_size)
            .step_by(config.hop_size)
            .collect()
    };
    if starts.len() > config.max_frames {
        return Err(AudioError::TooLarge(format!(
            "feature analysis would produce {} frames, limit is {}",
            starts.len(),
            config.max_frames
        )));
    }

    let mono = downmix(buffer);
    let window = hann_window(config.frame_size);
    let window_energy: f64 = window.iter().map(|&value| value * value).sum();
    let bin_count = config.frame_size / 2 + 1;
    let bin_hz = sample_rate as f64 / config.frame_size as f64;
    let mut frames = Vec::with_capacity(starts.len());
    let mut previous_magnitude: Vec<f64> = vec![0.0; bin_count];

    for start in starts {
        let mut rms_sum = 0.0_f64;
        let mut real = vec![0.0_f64; config.frame_size];
        let mut imag = vec![0.0_f64; config.frame_size];
        for offset in 0..config.frame_size {
            let sample = mono.get(start + offset).copied().unwrap_or(0.0);
            let value = (sample as f64) * window[offset];
            real[offset] = value;
            rms_sum += (sample as f64) * (sample as f64);
        }
        let frame_rms = (rms_sum / config.frame_size as f64).sqrt();
        let rms_dbfs = if frame_rms > 0.0 {
            (20.0 * frame_rms.log10()).max(-120.0)
        } else {
            -120.0
        };

        fft_radix2(&mut real, &mut imag);

        let mut total_power = 0.0_f64;
        let mut centroid_numerator = 0.0_f64;
        let mut band_power = [0.0_f64; 4];
        let mut geometric_log_sum = 0.0_f64;
        let mut peak_power = 0.0_f64;
        let mut peak_bin = 0_usize;
        let mut magnitude = vec![0.0_f64; bin_count];
        let mut positive_flux = 0.0_f64;
        let mut magnitude_sum = 0.0_f64;

        for bin in 1..bin_count {
            let power = (real[bin] * real[bin] + imag[bin] * imag[bin]) / window_energy;
            let frequency = bin as f64 * bin_hz;
            magnitude[bin] = power.sqrt();
            total_power += power;
            centroid_numerator += frequency * power;
            geometric_log_sum += (power + 1.0e-20).ln();
            magnitude_sum += magnitude[bin];
            positive_flux += (magnitude[bin] - previous_magnitude[bin]).max(0.0);
            if power > peak_power {
                peak_power = power;
                peak_bin = bin;
            }
            let band = if frequency < FEATURE_BAND_EDGES_HZ[0] as f64 {
                0
            } else if frequency < FEATURE_BAND_EDGES_HZ[1] as f64 {
                1
            } else if frequency < FEATURE_BAND_EDGES_HZ[2] as f64 {
                2
            } else {
                3
            };
            band_power[band] += power;
        }

        let non_dc_bins = bin_count.saturating_sub(1).max(1) as f64;
        let (spectral_centroid_hz, spectral_flatness, dominant_frequency_hz, pitch_confidence) =
            if total_power > 1.0e-18 && frame_rms > 1.0e-7 {
                let centroid = centroid_numerator / total_power;
                let arithmetic_mean = (total_power / non_dc_bins).max(1.0e-20);
                let geometric_mean = (geometric_log_sum / non_dc_bins).exp();
                let flatness = (geometric_mean / arithmetic_mean).clamp(0.0, 1.0);
                let dominant = peak_bin as f64 * bin_hz;
                let confidence = (peak_power / total_power).clamp(0.0, 1.0);
                (centroid as f32, flatness as f32, Some(dominant as f32), confidence as f32)
            } else {
                (0.0, 0.0, None, 0.0)
            };

        let band_energy_db = std::array::from_fn(|band_index| {
            if total_power > 1.0e-18 {
                (10.0 * (band_power[band_index] / total_power + 1.0e-12).log10())
                    .clamp(-120.0, 0.0) as f32
            } else {
                -120.0
            }
        });

        let onset_strength = if magnitude_sum > 1.0e-12 {
            (positive_flux / magnitude_sum).clamp(0.0, 1.0) as f32
        } else {
            0.0
        };

        frames.push(AudioFeatureFrame {
            start_frame: start,
            time_ms: (start + config.frame_size / 2) as f64 * 1000.0 / sample_rate as f64,
            rms: frame_rms as f32,
            rms_dbfs: rms_dbfs as f32,
            band_energy_db,
            spectral_centroid_hz,
            spectral_flatness,
            dominant_frequency_hz,
            pitch_confidence,
            onset_strength,
        });
        previous_magnitude = magnitude;
    }

    Ok(AudioFeatures {
        sample_rate,
        frame_size: config.frame_size,
        hop_size: config.hop_size,
        input_frames,
        frames,
    })
}

fn downmix(buffer: &AudioBuffer) -> Vec<f32> {
    match buffer.channels() {
        1 => buffer.samples().to_vec(),
        2 => buffer
            .samples()
            .chunks_exact(2)
            .map(|pair| 0.5 * (pair[0] + pair[1]))
            .collect(),
        _ => Vec::new(),
    }
}

fn hann_window(size: usize) -> Vec<f64> {
    if size == 1 {
        return vec![1.0];
    }
    (0..size)
        .map(|index| {
            let phase = 2.0 * std::f64::consts::PI * index as f64 / (size - 1) as f64;
            0.5 - 0.5 * phase.cos()
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(freq_hz: f64, rate: u32, frames: usize, amplitude: f64) -> Vec<f32> {
        (0..frames)
            .map(|index| {
                (amplitude
                    * (2.0 * std::f64::consts::PI * freq_hz * index as f64 / rate as f64).sin())
                    as f32
            })
            .collect()
    }

    fn noise(frames: usize, amplitude: f64) -> Vec<f32> {
        let mut state = 0x1234_5678_9ABC_DEF0_u64;
        (0..frames)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                let unit = (state >> 11) as f64 / (1u64 << 53) as f64;
                (amplitude * (2.0 * unit - 1.0)) as f32
            })
            .collect()
    }

    #[test]
    fn sine_frame_reports_level_pitch_centroid_and_band_balance() {
        let rate = 48_000;
        let config = AudioFeatureConfig {
            frame_size: 4096,
            hop_size: 1024,
            ..AudioFeatureConfig::default()
        };
        let input = AudioBuffer::mono(rate, sine(440.0, rate, 4096, 0.5)).unwrap();
        let features = extract_audio_features(&input, &config).unwrap();
        let frame = features.frames[0];

        assert_eq!(features.frames.len(), 1);
        assert!((frame.rms - 0.353_553).abs() < 0.005, "rms {}", frame.rms);
        assert!((frame.rms_dbfs + 9.03).abs() < 0.1, "dbfs {}", frame.rms_dbfs);
        let dominant = frame.dominant_frequency_hz.unwrap();
        assert!((dominant - 440.0).abs() < 12.0, "dominant {dominant}");
        assert!(
            (frame.spectral_centroid_hz - 440.0).abs() < 30.0,
            "centroid {}",
            frame.spectral_centroid_hz
        );
        assert!(frame.spectral_flatness < 0.05, "flatness {}", frame.spectral_flatness);
        assert!(frame.pitch_confidence > 0.4, "confidence {}", frame.pitch_confidence);
        assert!(frame.band_energy_db[1] > -1.0);
        assert!(frame.band_energy_db[0] < -20.0);
        assert!(frame.band_energy_db[2] < -20.0);
        assert!(frame.band_energy_db[3] < -20.0);
        assert!(frame.onset_strength > 0.9);
    }

    #[test]
    fn high_frequency_and_noise_are_distinguished_from_a_low_tone() {
        let rate = 48_000;
        let config = AudioFeatureConfig {
            frame_size: 4096,
            hop_size: 1024,
            ..AudioFeatureConfig::default()
        };
        let low = AudioBuffer::mono(rate, sine(200.0, rate, 4096, 0.4)).unwrap();
        let high = AudioBuffer::mono(rate, sine(3_000.0, rate, 4096, 0.4)).unwrap();
        let noise = AudioBuffer::mono(rate, noise(4096, 0.25)).unwrap();
        let low = extract_audio_features(&low, &config).unwrap().frames[0];
        let high = extract_audio_features(&high, &config).unwrap().frames[0];
        let noise = extract_audio_features(&noise, &config).unwrap().frames[0];

        assert!(high.spectral_centroid_hz > low.spectral_centroid_hz * 5.0);
        assert!(high.dominant_frequency_hz.unwrap() > low.dominant_frequency_hz.unwrap());
        assert!(noise.spectral_flatness > 0.3, "noise flatness {}", noise.spectral_flatness);
        assert!(noise.spectral_flatness > low.spectral_flatness * 10.0);
        assert!(noise.pitch_confidence < 0.1, "noise confidence {}", noise.pitch_confidence);
        assert!(noise.dominant_frequency_hz.is_some());
        assert!(noise.spectral_centroid_hz > 5_000.0);
        assert!(low.band_energy_db[0] > low.band_energy_db[1]);
        assert!(high.band_energy_db[2] > high.band_energy_db[1]);
    }

    #[test]
    fn onsets_after_silence_are_flagged_and_stereo_is_downmixed() {
        let rate = 48_000;
        let frames = 4 * 1024;
        let mut mono = vec![0.0_f32; frames];
        mono[2048..].copy_from_slice(&sine(660.0, rate, frames - 2048, 0.5));
        let mut stereo = Vec::with_capacity(frames * 2);
        for &sample in &mono {
            stereo.push(sample);
            stereo.push(0.0);
        }
        let buffer = AudioBuffer::stereo(rate, stereo).unwrap();
        let config = AudioFeatureConfig {
            frame_size: 1024,
            hop_size: 1024,
            ..AudioFeatureConfig::default()
        };
        let features = extract_audio_features(&buffer, &config).unwrap();
        assert_eq!(features.frames.len(), 4);
        assert_eq!(features.frames[0].onset_strength, 0.0);
        assert_eq!(features.frames[1].onset_strength, 0.0);
        assert!(features.frames[2].onset_strength > 0.8);
        assert!(features.frames[3].onset_strength < 0.2);
        assert!(features.frames[2].rms > 0.05);
        assert!((features.frames[2].rms - features.frames[3].rms).abs() < 0.03);
        assert!(features.frames[2].time_ms > features.frames[1].time_ms);
        assert!(features.frames.iter().all(|frame| {
            frame.rms.is_finite()
                && frame.rms_dbfs.is_finite()
                && frame.spectral_centroid_hz.is_finite()
                && frame.spectral_flatness.is_finite()
                && frame.pitch_confidence.is_finite()
                && frame.onset_strength.is_finite()
        }));
    }

    #[test]
    fn empty_short_and_long_inputs_are_bounded_and_validated() {
        let rate = 48_000;
        let config = AudioFeatureConfig {
            frame_size: 1024,
            hop_size: 256,
            max_frames: 2,
        };
        let empty = AudioBuffer::mono(rate, Vec::new()).unwrap();
        let empty_features = extract_audio_features(&empty, &config).unwrap();
        assert!(empty_features.frames.is_empty());

        let short = AudioBuffer::mono(rate, vec![0.25; 512]).unwrap();
        let short_features = extract_audio_features(&short, &config).unwrap();
        assert_eq!(short_features.frames.len(), 1);
        assert_eq!(short_features.frames[0].start_frame, 0);
        assert!((short_features.frames[0].rms - 0.25 / 2.0_f32.sqrt()).abs() < 0.001);

        let long = AudioBuffer::mono(rate, vec![0.1; 4096]).unwrap();
        assert!(matches!(
            extract_audio_features(&long, &config),
            Err(AudioError::TooLarge(_))
        ));

        for bad in [
            AudioFeatureConfig {
                frame_size: 300,
                ..config
            },
            AudioFeatureConfig {
                frame_size: 8192,
                ..config
            },
            AudioFeatureConfig {
                hop_size: 0,
                ..config
            },
            AudioFeatureConfig {
                hop_size: 1025,
                ..config
            },
            AudioFeatureConfig {
                max_frames: 0,
                ..config
            },
        ] {
            assert!(matches!(
                extract_audio_features(&short, &bad),
                Err(AudioError::InvalidArgument(_))
            ));
        }
        let low_rate = AudioBuffer::mono(4_000, vec![0.1; 4096]).unwrap();
        assert!(matches!(
            extract_audio_features(&low_rate, &config),
            Err(AudioError::InvalidArgument(_))
        ));
    }

    #[test]
    fn analysis_is_deterministic_and_keeps_window_timing() {
        let rate = 44_100;
        let config = AudioFeatureConfig::for_rate(rate);
        let input = AudioBuffer::mono(rate, sine(330.0, rate, 4_000, 0.3)).unwrap();
        let first = extract_audio_features(&input, &config).unwrap();
        let second = extract_audio_features(&input, &config).unwrap();
        assert_eq!(first, second);
        assert_eq!(config.hop_size, 441);
        assert_eq!(first.frames.len(), 7);
        for (index, frame) in first.frames.iter().enumerate() {
            assert_eq!(frame.start_frame, index * 441);
            assert!((frame.time_ms - (index * 441 + 512) as f64 * 1000.0 / rate as f64).abs() < 1e-9);
        }
    }
}
