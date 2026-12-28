//! Offline multi-track mixer on an `f32` bus.
//!
//! Sources may have a different sample rate or channel layout than the mix.
//! They are resampled to the mix rate when needed and mapped as follows:
//!
//! - destination mono: mono passes through; stereo is downmixed as `0.5 × (L + R)`;
//!   pan is ignored because a mono bus has no spatial position;
//! - destination stereo, mono source: equal-power pan (`pan = 0` gives
//!   `-3 dB` on both channels; `-1` is hard left, `+1` hard right);
//! - destination stereo, stereo source: `pan` is a balance control that cuts
//!   the opposite channel without boosting the near one (`pan = 0` leaves both
//!   at unity; `-1` keeps only left, `+1` keeps only right).
//!
//! The mix bus does not clip: sums above `1.0` are kept as headroom so a
//! [`crate::limiter::Limiter`] can handle the master stage.

use crate::buffer::AudioBuffer;
use crate::error::{AudioError, Result};
use crate::resample::resample;

/// One source placed on a mix timeline.
#[derive(Clone, Copy, Debug)]
pub struct MixTrack<'a> {
    /// Source audio. It is resampled on the fly if its rate differs from the mix.
    pub buffer: &'a AudioBuffer,
    /// Start position on the mix timeline in frames.
    pub start_frame: u64,
    /// Linear gain applied before panning/balance (negative values invert polarity).
    pub gain: f32,
    /// Pan/balance in `[-1.0, 1.0]` (values outside are clamped; `0.0` is center).
    pub pan: f32,
}

impl<'a> MixTrack<'a> {
    /// A centered, unity-gain track starting at frame 0.
    pub fn new(buffer: &'a AudioBuffer) -> Self {
        Self {
            buffer,
            start_frame: 0,
            gain: 1.0,
            pan: 0.0,
        }
    }

    /// Sets the start position on the mix timeline (frames).
    pub fn with_start_frame(mut self, start_frame: u64) -> Self {
        self.start_frame = start_frame;
        self
    }

    /// Sets the linear gain.
    pub fn with_gain(mut self, gain: f32) -> Self {
        self.gain = gain;
        self
    }

    /// Sets the pan/balance in `[-1.0, 1.0]`.
    pub fn with_pan(mut self, pan: f32) -> Self {
        self.pan = pan;
        self
    }
}

fn adapt_frames(track: &MixTrack<'_>, sample_rate: u32) -> Result<u64> {
    let frames = track.buffer.frames();
    if frames == 0 {
        return Ok(0);
    }
    if track.buffer.sample_rate() == sample_rate {
        return u64::try_from(frames)
            .map_err(|_| AudioError::TooLarge("track frame count does not fit in u64".into()));
    }
    let out = ((frames as u128) * (sample_rate as u128) + (track.buffer.sample_rate() as u128) - 1)
        / (track.buffer.sample_rate() as u128);
    u64::try_from(out)
        .map_err(|_| AudioError::TooLarge("resampled track frame count does not fit in u64".into()))
}

/// Mixes tracks into a new buffer at `sample_rate` with `channels` (1 or 2).
///
/// The output is as long as the furthest-reaching track; an empty track list
/// produces an empty buffer with the requested format. Track gains and pans
/// must be finite; pan is clamped to `[-1.0, 1.0]`. A start frame or total
/// length that cannot be represented in memory fails with
/// [`AudioError::TooLarge`] before allocating.
pub fn mix_tracks(
    sample_rate: u32,
    channels: u16,
    tracks: &[MixTrack<'_>],
) -> Result<AudioBuffer> {
    // Validate the mix format via a zero-frame buffer (same rules as everywhere
    // else); discard the temporary value.
    let _ = AudioBuffer::new(sample_rate, channels, Vec::new())?;

    for (index, track) in tracks.iter().enumerate() {
        if !track.gain.is_finite() {
            return Err(AudioError::InvalidArgument(format!(
                "track {index} has a non-finite gain"
            )));
        }
        if !track.pan.is_finite() {
            return Err(AudioError::InvalidArgument(format!(
                "track {index} has a non-finite pan"
            )));
        }
    }

    let mut total_frames = 0_u64;
    for track in tracks {
        let start = track.start_frame;
        let frames = adapt_frames(track, sample_rate)?;
        let end = start
            .checked_add(frames)
            .ok_or_else(|| AudioError::TooLarge("mix timeline length overflow".into()))?;
        total_frames = total_frames.max(end);
    }

    let total_frames_usize = usize::try_from(total_frames)
        .map_err(|_| AudioError::TooLarge("mix timeline does not fit in memory".into()))?;
    let sample_count = total_frames_usize
        .checked_mul(channels as usize)
        .ok_or_else(|| AudioError::TooLarge("mix sample count overflow".into()))?;
    if sample_count == 0 {
        return AudioBuffer::new(sample_rate, channels, Vec::new());
    }

    let mut out: Vec<f32> = Vec::new();
    out.try_reserve_exact(sample_count).map_err(|_| {
        AudioError::TooLarge(format!(
            "cannot allocate {sample_count} f32 samples for the mix"
        ))
    })?;
    out.resize(sample_count, 0.0);

    for track in tracks {
        if track.buffer.is_empty() || track.gain == 0.0 {
            continue;
        }
        let start = usize::try_from(track.start_frame).map_err(|_| {
            AudioError::TooLarge("track start frame does not fit in memory".into())
        })?;
        let resampled = if track.buffer.sample_rate() == sample_rate {
            None
        } else {
            Some(resample(track.buffer, sample_rate)?)
        };
        let src = resampled.as_ref().unwrap_or(track.buffer);
        let src_frames = src.frames();
        debug_assert!(
            start + src_frames <= total_frames_usize,
            "timeline accounting mismatch"
        );
        let gain = track.gain;
        let pan = track.pan.clamp(-1.0, 1.0);
        let src_channels = src.channels() as usize;
        let samples = src.samples();

        match (channels, src_channels) {
            (1, 1) => {
                for (i, &s) in samples.iter().enumerate() {
                    out[start + i] += s * gain;
                }
            }
            (1, 2) => {
                let g = gain * 0.5;
                for frame in 0..src_frames {
                    let l = samples[frame * 2];
                    let r = samples[frame * 2 + 1];
                    out[start + frame] += (l + r) * g;
                }
            }
            (2, 1) => {
                // Equal-power pan for a mono source.
                let angle = (pan + 1.0) * (std::f32::consts::FRAC_PI_4);
                let gain_left = gain * angle.cos();
                let gain_right = gain * angle.sin();
                for (frame, &s) in samples.iter().enumerate() {
                    let index = (start + frame) * 2;
                    out[index] += s * gain_left;
                    out[index + 1] += s * gain_right;
                }
            }
            (2, 2) => {
                // Balance cut for a stereo source: no boost on the near channel.
                let gain_left = gain * (1.0 - pan).min(1.0);
                let gain_right = gain * (1.0 + pan).min(1.0);
                for frame in 0..src_frames {
                    let src_index = frame * 2;
                    let dst_index = (start + frame) * 2;
                    out[dst_index] += samples[src_index] * gain_left;
                    out[dst_index + 1] += samples[src_index + 1] * gain_right;
                }
            }
            _ => unreachable!("AudioBuffer only allows 1 or 2 channels"),
        }
    }

    AudioBuffer::new(sample_rate, channels, out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_close(actual: f32, expected: f32, tol: f32) {
        assert!(
            (actual - expected).abs() <= tol,
            "expected {expected}, got {actual} (tolerance {tol})"
        );
    }

    #[test]
    fn empty_tracks_produce_empty_buffer() {
        let out = mix_tracks(48_000, 2, &[]).unwrap();
        assert!(out.is_empty());
        assert_eq!(out.sample_rate(), 48_000);
        assert_eq!(out.channels(), 2);
    }

    #[test]
    fn offsets_and_gain_are_applied_mono() {
        let a = AudioBuffer::mono(48_000, vec![0.5, 0.25]).unwrap();
        let b = AudioBuffer::mono(48_000, vec![-0.5]).unwrap();
        let tracks = [
            MixTrack::new(&a).with_start_frame(2).with_gain(0.5),
            MixTrack::new(&b).with_start_frame(0),
            // A zero-gain track still reserves timeline but contributes nothing.
            MixTrack::new(&a).with_start_frame(10).with_gain(0.0),
        ];
        // A zero-gain track still reserves timeline but contributes nothing:
        // it starts at frame 10 with two frames, so the mix is 12 frames long.
        let out = mix_tracks(48_000, 1, &tracks).unwrap();
        assert_eq!(out.frames(), 12);
        assert_close(out.samples()[0], -0.5, 1e-7);
        assert_close(out.samples()[1], 0.0, 1e-7);
        assert_close(out.samples()[2], 0.25, 1e-7);
        assert_close(out.samples()[3], 0.125, 1e-7);
        for &v in &out.samples()[4..] {
            assert_eq!(v, 0.0);
        }
    }

    #[test]
    fn mono_source_to_stereo_uses_equal_power_pan() {
        let src = AudioBuffer::mono(48_000, vec![1.0, 0.5]).unwrap();
        let center = mix_tracks(48_000, 2, &[MixTrack::new(&src)]).unwrap();
        let r = std::f32::consts::FRAC_1_SQRT_2;
        assert_close(center.samples()[0], r, 1e-6);
        assert_close(center.samples()[1], r, 1e-6);
        assert_close(center.samples()[2], 0.5 * r, 1e-6);
        assert_close(center.samples()[3], 0.5 * r, 1e-6);

        let left = mix_tracks(48_000, 2, &[MixTrack::new(&src).with_pan(-1.0)]).unwrap();
        assert_close(left.samples()[0], 1.0, 1e-6);
        assert_close(left.samples()[1], 0.0, 1e-6);

        let right = mix_tracks(48_000, 2, &[MixTrack::new(&src).with_pan(1.0)]).unwrap();
        assert_close(right.samples()[0], 0.0, 1e-6);
        assert_close(right.samples()[1], 1.0, 1e-6);

        // Out-of-range pan is clamped to the hard-right position.
        let clamped = mix_tracks(48_000, 2, &[MixTrack::new(&src).with_pan(5.0)]).unwrap();
        assert_eq!(clamped, right);

        // Equal-power law: center power equals hard-pan power.
        let center_power = r * r + r * r;
        assert_close(center_power, 1.0, 1e-6);
    }

    #[test]
    fn stereo_source_uses_balance_without_boost() {
        let src = AudioBuffer::stereo(48_000, vec![0.8, 0.4]).unwrap();
        let center = mix_tracks(48_000, 2, &[MixTrack::new(&src)]).unwrap();
        assert_close(center.samples()[0], 0.8, 1e-7);
        assert_close(center.samples()[1], 0.4, 1e-7);

        let left = mix_tracks(48_000, 2, &[MixTrack::new(&src).with_pan(-1.0)]).unwrap();
        assert_close(left.samples()[0], 0.8, 1e-7);
        assert_close(left.samples()[1], 0.0, 1e-7);

        let half_right = mix_tracks(48_000, 2, &[MixTrack::new(&src).with_pan(0.5)]).unwrap();
        assert_close(half_right.samples()[0], 0.4, 1e-7);
        assert_close(half_right.samples()[1], 0.4, 1e-7);

        let clamped = mix_tracks(48_000, 2, &[MixTrack::new(&src).with_pan(3.0)]).unwrap();
        assert_close(clamped.samples()[0], 0.0, 1e-7);
        assert_close(clamped.samples()[1], 0.4, 1e-7);
    }

    #[test]
    fn stereo_downmix_to_mono_is_averaged_and_ignores_pan() {
        let src = AudioBuffer::stereo(48_000, vec![1.0, 0.0, 0.5, -0.5]).unwrap();
        let out = mix_tracks(
            48_000,
            1,
            &[MixTrack::new(&src).with_gain(2.0).with_pan(-1.0)],
        )
        .unwrap();
        assert_close(out.samples()[0], 1.0, 1e-7);
        assert_close(out.samples()[1], 0.0, 1e-7);
    }

    #[test]
    fn negative_gain_inverts_polarity() {
        let src = AudioBuffer::mono(48_000, vec![0.25]).unwrap();
        let out = mix_tracks(48_000, 1, &[MixTrack::new(&src).with_gain(-2.0)]).unwrap();
        assert_close(out.samples()[0], -0.5, 1e-7);
    }

    #[test]
    fn sources_are_resampled_to_the_mix_rate() {
        // DC 0.5 at 44.1 kHz mixed into 48 kHz stereo: length follows ceil() and
        // level stays 0.5 on both equal-power channels.
        let src = AudioBuffer::mono(44_100, vec![0.5; 4410]).unwrap();
        let out = mix_tracks(48_000, 2, &[MixTrack::new(&src)]).unwrap();
        assert_eq!(out.frames(), 4800);
        let r = std::f32::consts::FRAC_1_SQRT_2;
        for frame in 0..out.frames() {
            assert_close(out.samples()[frame * 2], 0.5 * r, 1e-4);
            assert_close(out.samples()[frame * 2 + 1], 0.5 * r, 1e-4);
        }
    }

    #[test]
    fn mix_keeps_headroom_above_full_scale() {
        let src = AudioBuffer::mono(48_000, vec![0.8, 0.8]).unwrap();
        let out = mix_tracks(
            48_000,
            1,
            &[MixTrack::new(&src), MixTrack::new(&src)],
        )
        .unwrap();
        assert_close(out.samples()[0], 1.6, 1e-6);
        assert_close(out.peak(), 1.6, 1e-6);
    }

    #[test]
    fn mix_output_is_deterministic_and_stereo_resampling_is_supported() {
        let left = AudioBuffer::stereo(
            44_100,
            (0..441)
                .flat_map(|i| {
                    let t = i as f32 / 44_100.0;
                    [
                        0.5 * (2.0 * std::f32::consts::PI * 300.0 * t).sin(),
                        0.4 * (2.0 * std::f32::consts::PI * 500.0 * t).sin(),
                    ]
                })
                .collect(),
        )
        .unwrap();
        let tracks = [MixTrack::new(&left).with_start_frame(100)];
        let a = mix_tracks(48_000, 2, &tracks).unwrap();
        let b = mix_tracks(48_000, 2, &tracks).unwrap();
        assert_eq!(a, b);
        assert_eq!(a.frames(), 100 + 480);
        assert!(a.peak() <= 0.6);
    }

    #[test]
    fn invalid_parameters_are_rejected_without_panicking() {
        let src = AudioBuffer::mono(48_000, vec![0.1]).unwrap();
        let bad_gain = [MixTrack::new(&src).with_gain(f32::NAN)];
        assert!(matches!(
            mix_tracks(48_000, 1, &bad_gain),
            Err(AudioError::InvalidArgument(_))
        ));
        let bad_pan = [MixTrack::new(&src).with_pan(f32::INFINITY)];
        assert!(matches!(
            mix_tracks(48_000, 2, &bad_pan),
            Err(AudioError::InvalidArgument(_))
        ));
        assert!(matches!(
            mix_tracks(0, 1, &[]),
            Err(AudioError::InvalidArgument(_))
        ));
        assert!(matches!(
            mix_tracks(48_000, 3, &[]),
            Err(AudioError::InvalidArgument(_))
        ));

        // Absurd timeline positions fail before allocation.
        let huge = [MixTrack::new(&src).with_start_frame(u64::MAX)];
        assert!(matches!(
            mix_tracks(48_000, 1, &huge),
            Err(AudioError::TooLarge(_))
        ));
        let overflow = [
            MixTrack::new(&src).with_start_frame(u64::MAX),
            MixTrack::new(&src).with_start_frame(0),
        ];
        assert!(mix_tracks(48_000, 1, &overflow).is_err());
    }
}
