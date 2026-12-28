//! Offline sequencing of scheduled sound-pack cues.
//!
//! This module turns an explicit batch of [`ScheduledCue`] events into one
//! mixed [`AudioBuffer`]. It is intended for offline previews, deterministic
//! UI/game-event renderers and bounded export jobs, not for the real-time
//! WASAPI callback. No device, file, thread or process I/O happens here.
//!
//! Every cue is rendered from a [`SoundPack`] using its declared pack gain and
//! peak ceiling, optionally scaled by the event gain, faded with a short
//! smoothstep envelope to avoid edge clicks, resampled by the offline mixer
//! when necessary, and summed on a common timeline. The number of simultaneous
//! voices and the total decoded workload are validated *before* mixing, so an
//! invalid schedule fails explicitly instead of silently dropping notes.

use crate::buffer::AudioBuffer;
use crate::error::{AudioError, Result};
use crate::limiter::Limiter;
use crate::mixer::{mix_tracks, MixTrack};
use crate::sound_pack::SoundPack;

/// Maximum number of scheduled cue events in one offline batch.
pub const MAX_CUE_SEQUENCE_EVENTS: usize = 256;
/// Maximum simultaneous cues accepted by [`CueMixConfig::max_voices`].
pub const MAX_CUE_SEQUENCE_VOICES: usize = 8;
/// Maximum length of an offline cue timeline (60 seconds).
pub const MAX_CUE_SEQUENCE_SECONDS: f64 = 60.0;
/// Maximum interleaved sample count for one mixed cue buffer (48 MiB as `f32`).
pub const MAX_CUE_SEQUENCE_SAMPLES: usize = 12 * 1024 * 1024;
/// Largest per-event gain multiplier.
pub const MAX_CUE_EVENT_GAIN: f32 = 2.0;
/// Largest per-cue edge fade length in milliseconds.
pub const MAX_CUE_DECLICK_MS: f32 = 20.0;

/// Format and mastering options for [`render_cue_sequence`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CueMixConfig {
    /// Output sample rate in Hz (`8_000..=192_000`; default 48 000).
    pub sample_rate: u32,
    /// Output channel layout: `1` (mono) or `2` (stereo; default).
    pub channels: u16,
    /// Maximum number of cues allowed to overlap (`1..=8`; default 8).
    pub max_voices: usize,
    /// Smoothstep fade applied to both edges of each cue (`0..=20` ms; default 2).
    pub declick_ms: f32,
    /// Linear gain applied to the mixed result (`0..=2`; default 1).
    pub master_gain: f32,
    /// When `true` (default), apply [`Limiter::safe_master`] after mixing.
    pub safe_master: bool,
}

impl Default for CueMixConfig {
    fn default() -> Self {
        Self {
            sample_rate: 48_000,
            channels: 2,
            max_voices: MAX_CUE_SEQUENCE_VOICES,
            declick_ms: 2.0,
            master_gain: 1.0,
            safe_master: true,
        }
    }
}

impl CueMixConfig {
    /// Creates default cue-mix options at `sample_rate`.
    pub fn for_rate(sample_rate: u32) -> Self {
        Self {
            sample_rate,
            ..Self::default()
        }
    }

    /// Validates all numeric options before any cue is rendered.
    pub fn validate(&self) -> Result<()> {
        if !(8_000..=192_000).contains(&self.sample_rate) {
            return Err(AudioError::InvalidArgument(format!(
                "cue mix sample rate {} must be in 8000..=192000 Hz",
                self.sample_rate
            )));
        }
        if !(1..=2).contains(&self.channels) {
            return Err(AudioError::InvalidArgument(format!(
                "cue mix channels {} must be 1 or 2",
                self.channels
            )));
        }
        if self.max_voices == 0 || self.max_voices > MAX_CUE_SEQUENCE_VOICES {
            return Err(AudioError::InvalidArgument(format!(
                "cue mix max_voices {} must be in 1..={MAX_CUE_SEQUENCE_VOICES}",
                self.max_voices
            )));
        }
        if !self.declick_ms.is_finite()
            || !(0.0..=MAX_CUE_DECLICK_MS).contains(&self.declick_ms)
        {
            return Err(AudioError::InvalidArgument(format!(
                "cue mix declick_ms must be finite and in 0..={MAX_CUE_DECLICK_MS}, got {}",
                self.declick_ms
            )));
        }
        if !self.master_gain.is_finite()
            || !(0.0..=MAX_CUE_EVENT_GAIN).contains(&self.master_gain)
        {
            return Err(AudioError::InvalidArgument(format!(
                "cue mix master_gain must be finite and in 0..={MAX_CUE_EVENT_GAIN}, got {}",
                self.master_gain
            )));
        }
        Ok(())
    }
}

/// One cue placed on the offline timeline.
///
/// `at_frame` is measured in output frames at [`CueMixConfig::sample_rate`].
/// `gain` is a linear multiplier in `0..=2`, applied in addition to the cue's
/// pack gain and peak ceiling.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScheduledCue<'a> {
    /// Start position on the output timeline, in output frames.
    pub at_frame: u64,
    /// Explicit semantic event ID declared by the sound pack.
    pub event_id: &'a str,
    /// Additional linear gain multiplier (`0..=2`; default 1).
    pub gain: f32,
}

impl<'a> ScheduledCue<'a> {
    /// Creates a unity-gain cue at `at_frame` for `event_id`.
    pub fn new(at_frame: u64, event_id: &'a str) -> Self {
        Self {
            at_frame,
            event_id,
            gain: 1.0,
        }
    }

    /// Sets the additional linear gain multiplier.
    pub fn with_gain(mut self, gain: f32) -> Self {
        self.gain = gain;
        self
    }
}

/// Renders scheduled pack cues into one deterministic buffer.
///
/// The output lasts from frame 0 through the end of the furthest-reaching cue.
/// Empty schedules produce an empty buffer in the requested format. Unknown
/// event IDs, non-finite/out-of-range gains, schedules exceeding
/// [`MAX_CUE_SEQUENCE_EVENTS`], timelines longer than
/// [`MAX_CUE_SEQUENCE_SECONDS`] and batches needing more than
/// `config.max_voices` simultaneous voices return an explicit error.
///
/// File loading stays in [`SoundPack::load_manifest`]; this function only
/// works on already-loaded PCM in memory and must be called from a
/// control/preparation path, never from an audio device callback.
pub fn render_cue_sequence(
    pack: &SoundPack,
    events: &[ScheduledCue<'_>],
    config: &CueMixConfig,
) -> Result<AudioBuffer> {
    config.validate()?;
    if events.len() > MAX_CUE_SEQUENCE_EVENTS {
        return Err(AudioError::TooLarge(format!(
            "cue sequence has {} events, limit is {MAX_CUE_SEQUENCE_EVENTS}",
            events.len()
        )));
    }
    if events.is_empty() {
        return AudioBuffer::new(config.sample_rate, config.channels, Vec::new());
    }

    let max_sequence_frames =
        (MAX_CUE_SEQUENCE_SECONDS * config.sample_rate as f64).round() as u64;
    let mut rendered: Vec<AudioBuffer> = Vec::with_capacity(events.len());
    let mut spans: Vec<(u64, u64)> = Vec::with_capacity(events.len());
    let mut total_frames = 0_u64;

    for (index, event) in events.iter().enumerate() {
        if event.event_id.trim().is_empty() {
            return Err(AudioError::InvalidArgument(format!(
                "cue event {index} has an empty event_id"
            )));
        }
        if !event.gain.is_finite()
            || !(0.0..=MAX_CUE_EVENT_GAIN).contains(&event.gain)
        {
            return Err(AudioError::InvalidArgument(format!(
                "cue event {index} gain must be finite and in 0..={MAX_CUE_EVENT_GAIN}, got {}",
                event.gain
            )));
        }
        let cue = pack.cue(event.event_id).ok_or_else(|| {
            AudioError::InvalidArgument(format!(
                "cue event {index}: sound pack has no cue '{}'",
                event.event_id
            ))
        })?;
        let buffer = cue.render()?;
        let source_rate = buffer.sample_rate();
        let source_channels = buffer.channels();
        let mut samples = buffer.into_samples();
        if event.gain != 1.0 {
            for sample in &mut samples {
                *sample *= event.gain;
            }
        }
        apply_declick(
            &mut samples,
            source_channels as usize,
            source_rate,
            config.declick_ms,
        );
        let buffer = AudioBuffer::new(source_rate, source_channels, samples)?;

        let cue_frames = resampled_frames(buffer.frames(), source_rate, config.sample_rate)?;
        let end_frame = event
            .at_frame
            .checked_add(cue_frames)
            .ok_or_else(|| AudioError::TooLarge("cue timeline length overflow".into()))?;
        if end_frame > max_sequence_frames {
            return Err(AudioError::TooLarge(format!(
                "cue event {index} ends at frame {end_frame}, beyond the {MAX_CUE_SEQUENCE_SECONDS:.0} s timeline limit"
            )));
        }
        total_frames = total_frames.max(end_frame);
        if cue_frames > 0 {
            spans.push((event.at_frame, end_frame));
        }
        rendered.push(buffer);
    }

    ensure_voice_limit(&spans, config.max_voices)?;

    let total_frames_usize = usize::try_from(total_frames)
        .map_err(|_| AudioError::TooLarge("cue timeline does not fit in memory".into()))?;
    let interleaved_samples = total_frames_usize
        .checked_mul(config.channels as usize)
        .ok_or_else(|| AudioError::TooLarge("cue mix sample count overflow".into()))?;
    if interleaved_samples > MAX_CUE_SEQUENCE_SAMPLES {
        return Err(AudioError::TooLarge(format!(
            "cue mix needs {interleaved_samples} interleaved samples, limit is {MAX_CUE_SEQUENCE_SAMPLES}"
        )));
    }

    let tracks: Vec<MixTrack<'_>> = rendered
        .iter()
        .zip(events)
        .map(|(buffer, event)| MixTrack::new(buffer).with_start_frame(event.at_frame))
        .collect();
    let mixed = mix_tracks(config.sample_rate, config.channels, &tracks)?;

    if config.safe_master {
        Limiter::safe_master().process(&mixed, config.master_gain)
    } else if config.master_gain != 1.0 {
        let sample_rate = mixed.sample_rate();
        let channels = mixed.channels();
        let samples = mixed
            .into_samples()
            .into_iter()
            .map(|sample| sample * config.master_gain)
            .collect();
        AudioBuffer::new(sample_rate, channels, samples)
    } else {
        Ok(mixed)
    }
}

fn resampled_frames(source_frames: usize, source_rate: u32, target_rate: u32) -> Result<u64> {
    if source_frames == 0 {
        return Ok(0);
    }
    let frames = if source_rate == target_rate {
        source_frames as u128
    } else {
        ((source_frames as u128) * (target_rate as u128) + (source_rate as u128) - 1)
            / (source_rate as u128)
    };
    u64::try_from(frames)
        .map_err(|_| AudioError::TooLarge("resampled cue length does not fit in u64".into()))
}

fn ensure_voice_limit(spans: &[(u64, u64)], max_voices: usize) -> Result<()> {
    let mut points: Vec<(u64, i8)> = Vec::with_capacity(spans.len() * 2);
    for &(start, end) in spans {
        if end > start {
            points.push((start, 1));
            points.push((end, -1));
        }
    }
    // Releases at a boundary happen before starts at the same frame because
    // cue spans are half-open `[start, end)`.
    points.sort_unstable_by(|left, right| {
        left.0
            .cmp(&right.0)
            .then_with(|| left.1.cmp(&right.1))
    });
    let mut active = 0_usize;
    for (frame, delta) in points {
        if delta < 0 {
            active = active.saturating_sub((-delta) as usize);
        } else {
            active += delta as usize;
            if active > max_voices {
                return Err(AudioError::TooLarge(format!(
                    "cue sequence needs {active} simultaneous voices at frame {frame}, limit is {max_voices}"
                )));
            }
        }
    }
    Ok(())
}

fn smoothstep(value: f64) -> f64 {
    let x = value.clamp(0.0, 1.0);
    x * x * (3.0 - 2.0 * x)
}

fn apply_declick(samples: &mut [f32], channels: usize, sample_rate: u32, declick_ms: f32) {
    if declick_ms <= 0.0 || channels == 0 {
        return;
    }
    let frames = samples.len() / channels;
    let requested = (declick_ms as f64 * sample_rate as f64 / 1000.0).round() as usize;
    let fade_frames = requested.min(frames / 2);
    if fade_frames == 0 {
        return;
    }
    for offset in 0..fade_frames {
        let edge_gain = smoothstep(offset as f64 / fade_frames as f64) as f32;
        let first = offset * channels;
        let last = (frames - 1 - offset) * channels;
        for channel in 0..channels {
            samples[first + channel] *= edge_gain;
            samples[last + channel] *= edge_gain;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::quality::detect_clicks;
    use crate::sample::SampleFormat;
    use crate::wav::{encode_wav, WavWriteOptions};
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::time::{SystemTime, UNIX_EPOCH};

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            let path = std::env::temp_dir().join(format!(
                "dsm-audio-cue-{tag}-{}-{}",
                std::process::id(),
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn write_wav(dir: &Path, name: &str, buffer: &AudioBuffer) {
        let bytes = encode_wav(buffer, SampleFormat::I16, WavWriteOptions::default()).unwrap();
        fs::write(dir.join(name), bytes).unwrap();
    }

    fn manifest_with(dir: &Path, cues: &[(&str, &str, f32)]) -> SoundPack {
        let mut manifest =
            String::from("[pack]\nid = test.cues\nname = Cue Test\nversion = 1\n\n");
        for (event_id, file, gain) in cues {
            manifest.push_str(&format!(
                "[cue {event_id}]\nsample = {file}\ngain = {gain}\n\n"
            ));
        }
        let path = dir.join("soundpack.txt");
        fs::write(&path, manifest).unwrap();
        SoundPack::load_manifest(path).unwrap()
    }

    fn stereo_constant(rate: u32, frames: usize, value: f32) -> AudioBuffer {
        let mut samples = Vec::with_capacity(frames * 2);
        for _ in 0..frames {
            samples.push(value);
            samples.push(value);
        }
        AudioBuffer::stereo(rate, samples).unwrap()
    }

    #[test]
    fn renders_scheduled_cues_across_rates_and_is_deterministic() {
        let dir = TempDir::new("rates");
        write_wav(
            dir.path(),
            "move.wav",
            &AudioBuffer::mono(44_100, vec![0.25; 4_410]).unwrap(),
        );
        write_wav(
            dir.path(),
            "confirm.wav",
            &stereo_constant(48_000, 2_400, 0.30),
        );
        let pack = manifest_with(
            dir.path(),
            &[
                ("ui.move", "move.wav", 1.0),
                ("ui.confirm", "confirm.wav", 1.0),
            ],
        );
        let config = CueMixConfig {
            declick_ms: 0.0,
            safe_master: false,
            ..CueMixConfig::default()
        };
        let events = [
            ScheduledCue::new(0, "ui.move"),
            ScheduledCue::new(4_800, "ui.confirm"),
        ];

        let first = render_cue_sequence(&pack, &events, &config).unwrap();
        let second = render_cue_sequence(&pack, &events, &config).unwrap();
        assert_eq!(first, second);
        assert_eq!(first.sample_rate(), 48_000);
        assert_eq!(first.channels(), 2);
        assert_eq!(first.frames(), 4_800 + 2_400);
        assert!(first.peak() > 0.25);
        assert!(first.peak() <= 0.95);
        assert!(first.samples()[0].abs() > 0.01);
        assert!(first.samples()[4_800 * 2].abs() > 0.01);
    }

    #[test]
    fn declick_fades_both_edges_and_keeps_middle_intact() {
        let dir = TempDir::new("declick");
        write_wav(
            dir.path(),
            "tone.wav",
            &AudioBuffer::mono(48_000, vec![0.5; 4_800]).unwrap(),
        );
        let pack = manifest_with(dir.path(), &[("ui.move", "tone.wav", 1.0)]);
        let config = CueMixConfig {
            channels: 1,
            declick_ms: 5.0,
            safe_master: false,
            ..CueMixConfig::default()
        };
        let out = render_cue_sequence(&pack, &[ScheduledCue::new(0, "ui.move")], &config).unwrap();

        assert_eq!(out.frames(), 4_800);
        assert_eq!(out.samples()[0], 0.0);
        assert_eq!(out.samples()[out.frames() - 1], 0.0);
        assert!((out.samples()[2_400] - 0.5).abs() < 0.001);
        let maximum_step = out
            .samples()
            .windows(2)
            .map(|pair| (pair[0] - pair[1]).abs())
            .fold(0.0_f32, f32::max);
        assert!(maximum_step < 0.01, "unexpected de-click step {maximum_step}");
        assert_eq!(detect_clicks(&out).click_count, 0);
    }

    #[test]
    fn enforces_polyphony_limit_and_allows_non_overlapping_reuse() {
        let dir = TempDir::new("voices");
        write_wav(
            dir.path(),
            "tone.wav",
            &AudioBuffer::mono(48_000, vec![0.2; 100]).unwrap(),
        );
        let pack = manifest_with(dir.path(), &[("ui.move", "tone.wav", 1.0)]);
        let config = CueMixConfig {
            channels: 1,
            max_voices: 1,
            declick_ms: 0.0,
            safe_master: false,
            ..CueMixConfig::default()
        };
        let overlapping = [
            ScheduledCue::new(0, "ui.move"),
            ScheduledCue::new(50, "ui.move"),
        ];
        assert!(matches!(
            render_cue_sequence(&pack, &overlapping, &config),
            Err(AudioError::TooLarge(_))
        ));

        let adjacent = [
            ScheduledCue::new(0, "ui.move"),
            ScheduledCue::new(100, "ui.move"),
        ];
        let out = render_cue_sequence(&pack, &adjacent, &config).unwrap();
        assert_eq!(out.frames(), 200);

        let simultaneous = [
            ScheduledCue::new(10, "ui.move"),
            ScheduledCue::new(10, "ui.move"),
        ];
        assert!(matches!(
            render_cue_sequence(&pack, &simultaneous, &config),
            Err(AudioError::TooLarge(_))
        ));
    }

    #[test]
    fn applies_event_and_master_gain_and_safe_master_ceiling() {
        let dir = TempDir::new("gain");
        write_wav(
            dir.path(),
            "loud.wav",
            &AudioBuffer::mono(48_000, vec![0.9; 480]).unwrap(),
        );
        let pack = manifest_with(dir.path(), &[("ui.confirm", "loud.wav", 1.0)]);
        let events = [
            ScheduledCue::new(0, "ui.confirm"),
            ScheduledCue::new(0, "ui.confirm"),
        ];
        let raw_config = CueMixConfig {
            channels: 1,
            declick_ms: 0.0,
            master_gain: 0.5,
            safe_master: false,
            ..CueMixConfig::default()
        };
        let raw = render_cue_sequence(&pack, &events, &raw_config).unwrap();
        assert!((raw.peak() - 0.9).abs() < 0.001, "peak {}", raw.peak());

        let mastered_config = CueMixConfig {
            master_gain: 2.0,
            safe_master: true,
            ..raw_config
        };
        let mastered = render_cue_sequence(&pack, &events, &mastered_config).unwrap();
        assert!(mastered.peak() <= 0.9501, "peak {}", mastered.peak());
        assert!(mastered.peak() > 0.5, "peak {}", mastered.peak());

        let silenced = render_cue_sequence(
            &pack,
            &[ScheduledCue::new(0, "ui.confirm")],
            &CueMixConfig {
                master_gain: 0.0,
                ..raw_config
            },
        )
        .unwrap();
        assert!(silenced.samples().iter().all(|&sample| sample == 0.0));
        let boosted = render_cue_sequence(
            &pack,
            &[ScheduledCue::new(0, "ui.confirm").with_gain(2.0)],
            &CueMixConfig {
                master_gain: 1.0,
                ..raw_config
            },
        )
        .unwrap();
        assert!(boosted.peak() > 1.7, "peak {}", boosted.peak());
    }

    #[test]
    fn rejects_bad_events_config_and_unbounded_timelines() {
        let dir = TempDir::new("reject");
        write_wav(
            dir.path(),
            "tone.wav",
            &AudioBuffer::mono(48_000, vec![0.1; 480]).unwrap(),
        );
        let pack = manifest_with(dir.path(), &[("ui.move", "tone.wav", 1.0)]);
        let config = CueMixConfig {
            declick_ms: 0.0,
            ..CueMixConfig::default()
        };
        assert!(matches!(
            render_cue_sequence(&pack, &[ScheduledCue::new(0, "ui.unknown")], &config),
            Err(AudioError::InvalidArgument(_))
        ));
        assert!(matches!(
            render_cue_sequence(
                &pack,
                &[ScheduledCue::new(0, "ui.move").with_gain(f32::NAN)],
                &config
            ),
            Err(AudioError::InvalidArgument(_))
        ));
        assert!(matches!(
            render_cue_sequence(
                &pack,
                &[ScheduledCue::new(0, "ui.move").with_gain(2.1)],
                &config
            ),
            Err(AudioError::InvalidArgument(_))
        ));
        assert!(matches!(
            render_cue_sequence(&pack, &[ScheduledCue::new(u64::MAX, "ui.move")], &config),
            Err(AudioError::TooLarge(_))
        ));
        assert!(matches!(
            render_cue_sequence(
                &pack,
                &[ScheduledCue::new(
                    (MAX_CUE_SEQUENCE_SECONDS as u64) * 48_000,
                    "ui.move"
                )],
                &config
            ),
            Err(AudioError::TooLarge(_))
        ));
        for bad in [
            CueMixConfig {
                sample_rate: 0,
                ..config
            },
            CueMixConfig {
                channels: 3,
                ..config
            },
            CueMixConfig {
                max_voices: 0,
                ..config
            },
            CueMixConfig {
                declick_ms: -1.0,
                ..config
            },
            CueMixConfig {
                master_gain: f32::INFINITY,
                ..config
            },
        ] {
            assert!(matches!(
                render_cue_sequence(&pack, &[ScheduledCue::new(0, "ui.move")], &bad),
                Err(AudioError::InvalidArgument(_))
            ));
        }

        let too_many = vec![ScheduledCue::new(0, "ui.move"); MAX_CUE_SEQUENCE_EVENTS + 1];
        assert!(matches!(
            render_cue_sequence(&pack, &too_many, &config),
            Err(AudioError::TooLarge(_))
        ));

        let empty = render_cue_sequence(&pack, &[], &config).unwrap();
        assert!(empty.is_empty());
        assert_eq!(empty.sample_rate(), 48_000);
        assert_eq!(empty.channels(), 2);
    }
}
