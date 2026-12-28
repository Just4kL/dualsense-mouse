//! In-memory interleaved audio buffer.

use crate::error::{AudioError, Result};

/// Maximum number of channels supported by the stage-1 engine (mono/stereo).
pub const MAX_CHANNELS: u16 = 2;
/// Minimum number of channels.
pub const MIN_CHANNELS: u16 = 1;

/// Interleaved `f32` PCM buffer with a fixed sample rate and channel count.
///
/// Values are nominally in `[-1.0, 1.0]`; intermediate mixing/processing stages
/// may exceed that range for headroom. Non-finite values are rejected by
/// constructors. All channel data is stored interleaved: for stereo the layout
/// is `L0, R0, L1, R1, ...`.
#[derive(Clone, Debug, PartialEq)]
pub struct AudioBuffer {
    sample_rate: u32,
    channels: u16,
    samples: Vec<f32>,
}

impl AudioBuffer {
    /// Creates a buffer from interleaved samples.
    ///
    /// Returns an error when the sample rate is zero, the channel count is not
    /// 1 or 2, the sample count is not a whole number of frames, or any sample
    /// is NaN/infinite.
    pub fn new(sample_rate: u32, channels: u16, samples: Vec<f32>) -> Result<Self> {
        Self::validate_spec(sample_rate, channels)?;
        let channel_count = channels as usize;
        if samples.len() % channel_count != 0 {
            return Err(AudioError::InvalidArgument(format!(
                "interleaved sample count {} is not a multiple of {} channel(s)",
                samples.len(),
                channels
            )));
        }
        if let Some(index) = samples.iter().position(|s| !s.is_finite()) {
            return Err(AudioError::InvalidArgument(format!(
                "sample at index {index} is not finite"
            )));
        }
        Ok(Self {
            sample_rate,
            channels,
            samples,
        })
    }

    /// Creates a silent buffer with the given number of frames.
    pub fn silence(sample_rate: u32, channels: u16, frames: usize) -> Result<Self> {
        Self::validate_spec(sample_rate, channels)?;
        let count = frames.checked_mul(channels as usize).ok_or_else(|| {
            AudioError::TooLarge(format!(
                "{frames} frames x {channels} channels does not fit in memory"
            ))
        })?;
        let mut samples = Vec::new();
        samples.try_reserve_exact(count).map_err(|_| {
            AudioError::TooLarge(format!("cannot allocate {count} f32 samples"))
        })?;
        samples.resize(count, 0.0);
        Ok(Self {
            sample_rate,
            channels,
            samples,
        })
    }

    /// Creates a mono buffer from interleaved (single-channel) samples.
    pub fn mono(sample_rate: u32, samples: Vec<f32>) -> Result<Self> {
        Self::new(sample_rate, 1, samples)
    }

    /// Creates a stereo buffer from interleaved `L, R` samples.
    pub fn stereo(sample_rate: u32, samples: Vec<f32>) -> Result<Self> {
        Self::new(sample_rate, 2, samples)
    }

    /// Validates a sample-rate/channel-count pair.
    pub(crate) fn validate_spec(sample_rate: u32, channels: u16) -> Result<()> {
        if sample_rate == 0 {
            return Err(AudioError::InvalidArgument(
                "sample rate must be greater than zero".into(),
            ));
        }
        if !(MIN_CHANNELS..=MAX_CHANNELS).contains(&channels) {
            return Err(AudioError::InvalidArgument(format!(
                "channel count {channels} is not supported (expected 1 or 2)"
            )));
        }
        Ok(())
    }

    /// Sample rate in frames per second.
    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    /// Number of interleaved channels (1 or 2).
    pub fn channels(&self) -> u16 {
        self.channels
    }

    /// Interleaved samples in nominal range `[-1.0, 1.0]`.
    pub fn samples(&self) -> &[f32] {
        &self.samples
    }

    /// Consumes the buffer and returns the interleaved samples.
    pub fn into_samples(self) -> Vec<f32> {
        self.samples
    }

    /// Number of frames (samples per channel).
    pub fn frames(&self) -> usize {
        self.samples.len() / self.channels as usize
    }

    /// True when the buffer contains no frames.
    pub fn is_empty(&self) -> bool {
        self.samples.is_empty()
    }

    /// Duration in seconds.
    pub fn duration_seconds(&self) -> f64 {
        self.frames() as f64 / self.sample_rate as f64
    }

    /// Largest absolute sample value, or `0.0` for an empty buffer.
    pub fn peak(&self) -> f32 {
        self.samples
            .iter()
            .fold(0.0_f32, |acc, s| acc.max(s.abs()))
    }

    /// Root-mean-square level over all samples, or `0.0` for an empty buffer.
    pub fn rms(&self) -> f32 {
        if self.samples.is_empty() {
            return 0.0;
        }
        let sum = self
            .samples
            .iter()
            .map(|&s| {
                let v = s as f64;
                v * v
            })
            .sum::<f64>();
        (sum / self.samples.len() as f64).sqrt() as f32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_accepts_mono_and_stereo() {
        let mono = AudioBuffer::mono(44_100, vec![0.0, 0.5, -1.0]).unwrap();
        assert_eq!(mono.frames(), 3);
        assert_eq!(mono.channels(), 1);
        assert_eq!(mono.duration_seconds(), 3.0 / 44_100.0);

        let stereo = AudioBuffer::stereo(48_000, vec![0.0, 1.0, -1.0, 0.25]).unwrap();
        assert_eq!(stereo.frames(), 2);
        assert_eq!(stereo.channels(), 2);
    }

    #[test]
    fn new_rejects_bad_parameters() {
        assert!(matches!(
            AudioBuffer::new(0, 1, vec![]),
            Err(AudioError::InvalidArgument(_))
        ));
        assert!(matches!(
            AudioBuffer::new(44_100, 0, vec![]),
            Err(AudioError::InvalidArgument(_))
        ));
        assert!(matches!(
            AudioBuffer::new(44_100, 3, vec![]),
            Err(AudioError::InvalidArgument(_))
        ));
        assert!(matches!(
            AudioBuffer::new(44_100, 2, vec![0.0]),
            Err(AudioError::InvalidArgument(_))
        ));
        assert!(matches!(
            AudioBuffer::mono(44_100, vec![0.0, f32::NAN]),
            Err(AudioError::InvalidArgument(_))
        ));
        assert!(matches!(
            AudioBuffer::mono(44_100, vec![f32::INFINITY]),
            Err(AudioError::InvalidArgument(_))
        ));
    }

    #[test]
    fn silence_peak_and_rms() {
        let empty = AudioBuffer::silence(48_000, 2, 0).unwrap();
        assert!(empty.is_empty());
        assert_eq!(empty.peak(), 0.0);
        assert_eq!(empty.rms(), 0.0);

        let silent = AudioBuffer::silence(48_000, 2, 4).unwrap();
        assert_eq!(silent.frames(), 4);
        assert_eq!(silent.samples(), &[0.0; 8]);
        assert_eq!(silent.peak(), 0.0);
        assert_eq!(silent.rms(), 0.0);

        let b = AudioBuffer::stereo(48_000, vec![1.0, -0.5, 0.5, -1.0]).unwrap();
        assert_eq!(b.peak(), 1.0);
        let expected_rms = ((1.0_f64 + 0.25 + 0.25 + 1.0) / 4.0).sqrt() as f32;
        assert!((b.rms() - expected_rms).abs() < 1e-6);
    }
}
