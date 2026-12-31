//! Real-time playback transport and lock-free audio callback core.
//!
//! [`PlaybackCore`] is shared between the control thread and the WASAPI output
//! thread. The audio callback ([`PlaybackCore::fill`]) only touches atomics
//! and an immutable pre-converted buffer: no locks, no heap allocation, no
//! file or logging operations. Buffer preparation (resampling to 48 kHz stereo)
//! happens before playback starts.
//!
//! [`Player`] is the safe control surface: load/play a buffer, WAV file or
//! rendered MIDI, pause/resume, seek, stop, set volume and read a status
//! snapshot. The output stream opens lazily on `play_*` and is closed when the
//! playback ends, fails or is stopped. Volume changes are smoothed over 20 ms
//! (linear ramp) in the callback, and the output is clamped to `[-1.0, 1.0]`.

use std::sync::atomic::{
    AtomicBool, AtomicI32, AtomicI64, AtomicU32, AtomicU64, AtomicU8, Ordering,
};
use std::sync::Arc;

use crate::buffer::AudioBuffer;
use crate::error::{AudioError, Result};
use crate::limiter::Limiter;
use crate::midi::smf::Smf;
use crate::render::{render_smf_with_stats, RenderOptions, RenderStats};
use crate::resample::resample;
use crate::synth::InstrumentBank;
use crate::wav::read_wav_file;
use crate::wasapi::WasapiOutput;
use crate::surround::{SurroundBuffer, SURROUND_51_CHANNELS};

/// Engine output sample rate for live playback (Windows converts to the
/// endpoint format via `AUTOCONVERTPCM`).
pub const OUTPUT_SAMPLE_RATE: u32 = 48_000;
/// Engine output channel count for live playback (stereo).
pub const OUTPUT_CHANNELS: u16 = 2;
/// Largest accepted playback volume (linear gain; `1.0` is unity).
pub const MAX_VOLUME: f32 = 2.0;
/// Time for a full-scale linear volume ramp in the callback (20 ms).
const GAIN_RAMP_SECONDS: f32 = 0.020;
/// Output declick ramp: 5 ms at 48 kHz (240 frames) on start/pause/seek/stop/end.
pub(crate) const DECLICK_FRAMES: u32 = OUTPUT_SAMPLE_RATE / 200;

// Error stage codes shared with the WASAPI thread (`wasapi.rs`).
pub(crate) const ERR_STAGE_NONE: u8 = 0;
pub(crate) const ERR_STAGE_COM: u8 = 1;
pub(crate) const ERR_STAGE_DEVICE: u8 = 2;
pub(crate) const ERR_STAGE_INIT: u8 = 3;
pub(crate) const ERR_STAGE_WAIT: u8 = 4;
pub(crate) const ERR_STAGE_RENDER: u8 = 5;

pub(crate) fn error_stage_name(stage: u8) -> &'static str {
    match stage {
        ERR_STAGE_COM => "COM initialization",
        ERR_STAGE_DEVICE => "audio device",
        ERR_STAGE_INIT => "stream initialization",
        ERR_STAGE_WAIT => "waiting for audio buffer",
        ERR_STAGE_RENDER => "audio buffer rendering",
        _ => "audio output",
    }
}

/// High-level transport state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlaybackState {
    /// Nothing loaded/playing (initial state or after [`Player::stop`]).
    Idle,
    /// Stream is running and advancing through the buffer.
    Playing,
    /// Stream is running but silence is written and position is held.
    Paused,
    /// Playback reached the end of the buffer; the output stream was released.
    Finished,
    /// The output stream failed; see `last_error` in [`PlaybackStatus`].
    Error,
}

/// Snapshot of the player state for UI/diagnostics (all cloning is done here,
/// never inside the audio callback).
#[derive(Clone, Debug, PartialEq)]
pub struct PlaybackStatus {
    /// Current transport state.
    pub state: PlaybackState,
    /// Current position in output frames (48 kHz).
    pub position_frames: u64,
    /// Total length in output frames (48 kHz).
    pub duration_frames: u64,
    /// Current position in seconds.
    pub position_seconds: f64,
    /// Total duration in seconds.
    pub duration_seconds: f64,
    /// Engine output sample rate (always [`OUTPUT_SAMPLE_RATE`]).
    pub output_sample_rate: u32,
    /// Engine output channels (always [`OUTPUT_CHANNELS`]).
    pub output_channels: u16,
    /// Current volume setting (linear, `0.0..=2.0`).
    pub volume: f32,
    /// Peak amplitude of the most recent callback block (after volume and clamp).
    pub recent_peak: f32,
    /// Count of buffer-full events counted as underruns by the output thread.
    pub underruns: u64,
    /// Statistics of the MIDI render if playback was started via [`Player::play_midi`].
    pub midi_stats: Option<RenderStats>,
    /// Latched runtime/init error description when `state` is [`PlaybackState::Error`].
    pub last_error: Option<String>,
}

/// Gain and declick state owned by the audio thread (not shared).
pub(crate) struct RenderState {
    gain: f32,
    /// Output declick gate (`0.0..=1.0`); starts closed so playback fades in.
    gate: f32,
    /// Seek waiting for the gate to close before jumping.
    pending_seek: Option<u64>,
}

impl RenderState {
    pub(crate) fn new(initial_gain: f32) -> Self {
        Self {
            gain: initial_gain.clamp(0.0, MAX_VOLUME),
            gate: 0.0,
            pending_seek: None,
        }
    }
}

/// Shared lock-free state between the control thread and the output thread.
pub(crate) struct PlaybackCore {
    buffer: AudioBuffer, // always 48 kHz stereo, non-empty
    frames: u64,
    position: AtomicU64,
    seek_request: AtomicI64, // -1 = none
    paused: AtomicBool,
    stop_request: AtomicBool,
    volume_bits: AtomicU32,
    finished: AtomicBool, // source exhausted (callbacks may still drain zeros)
    recent_peak_bits: AtomicU32,
    underruns: AtomicU64,
    error_stage: AtomicU8,
    error_hr: AtomicI32,
}

impl PlaybackCore {
    fn new(buffer: AudioBuffer, volume: f32) -> Result<Arc<Self>> {
        if buffer.sample_rate() != OUTPUT_SAMPLE_RATE || buffer.channels() != OUTPUT_CHANNELS {
            return Err(AudioError::InvalidArgument(format!(
                "internal playback buffer must be {OUTPUT_SAMPLE_RATE} Hz stereo, got {} Hz / {} ch",
                buffer.sample_rate(),
                buffer.channels()
            )));
        }
        if buffer.is_empty() {
            return Err(AudioError::InvalidArgument(
                "playback buffer is empty".into(),
            ));
        }
        let frames = buffer.frames() as u64;
        Ok(Arc::new(Self {
            buffer,
            frames,
            position: AtomicU64::new(0),
            seek_request: AtomicI64::new(-1),
            paused: AtomicBool::new(false),
            stop_request: AtomicBool::new(false),
            volume_bits: AtomicU32::new(volume.to_bits()),
            finished: AtomicBool::new(false),
            recent_peak_bits: AtomicU32::new(0),
            underruns: AtomicU64::new(0),
            error_stage: AtomicU8::new(ERR_STAGE_NONE),
            error_hr: AtomicI32::new(0),
        }))
    }

    /// Audio callback. `out` is interleaved 48 kHz stereo `f32`.
    ///
    /// Lock-free and allocation-free: atomics plus reads from the immutable
    /// source buffer only. A 5 ms declick gate fades playback in/out around
    /// start, pause, seek, stop and the end of the buffer (including the last
    /// 5 ms of the source); seeks are applied once the gate is silent, so even
    /// seeking while paused updates the position without producing sound.
    pub(crate) fn fill(&self, state: &mut RenderState, out: &mut [f32]) {
        debug_assert_eq!(out.len() % 2, 0, "stereo buffer length must be even");
        let frames_out = out.len() / 2;
        if frames_out == 0 {
            self.recent_peak_bits.store(0, Ordering::Release);
            return;
        }

        let request = self.seek_request.swap(-1, Ordering::AcqRel);
        if request >= 0 {
            state.pending_seek = Some((request as u64).min(self.frames));
        }

        let total = self.frames as usize;
        let stop_requested = self.stop_requested();
        let paused = self.paused.load(Ordering::Acquire);
        let target_gain = f32::from_bits(self.volume_bits.load(Ordering::Acquire))
            .clamp(0.0, MAX_VOLUME);
        let gain_step = 1.0_f32 / (GAIN_RAMP_SECONDS * OUTPUT_SAMPLE_RATE as f32);
        let declick = DECLICK_FRAMES as usize;
        let gate_step = 1.0_f32 / DECLICK_FRAMES as f32;

        let mut position = self.position.load(Ordering::Acquire) as usize;
        if position > total {
            position = total;
        }
        let samples = self.buffer.samples();
        let mut gain = state.gain;
        let mut gate = state.gate;
        let mut peak = 0.0_f32;

        for frame in 0..frames_out {
            // Apply a pending seek while the gate is silent, or from an
            // already silent end-of-buffer position (then fade in again).
            if state.pending_seek.is_some() && (gate <= 0.0 || position >= total) {
                if let Some(target) = state.pending_seek.take() {
                    if position >= total {
                        gate = 0.0;
                    }
                    position = target as usize;
                    self.finished.store(position >= total, Ordering::Release);
                }
            }
            let seek_pending = state.pending_seek.is_some();
            let target_gate = if stop_requested || paused || seek_pending {
                0.0
            } else {
                1.0
            };
            let silent_hold = (paused || stop_requested) && gate <= 0.0;
            let out_index = frame * 2;

            // Linear volume ramp toward the target (20 ms for 0 -> 1).
            if gain < target_gain {
                gain = (gain + gain_step).min(target_gain);
            } else if gain > target_gain {
                gain = (gain - gain_step).max(target_gain);
            }

            if silent_hold {
                out[out_index] = 0.0;
                out[out_index + 1] = 0.0;
                continue;
            }

            // Linear declick ramp (5 ms). Snap float residue to the exact
            // endpoints so the gate closes/opens on the expected frame.
            const GATE_EPS: f32 = 1.0e-6;
            if gate < target_gate {
                gate += gate_step;
                if target_gate - gate <= GATE_EPS {
                    gate = target_gate;
                }
            } else if gate > target_gate {
                gate -= gate_step;
                if gate - target_gate <= GATE_EPS {
                    gate = target_gate;
                }
            }
            if gate <= 0.0 {
                out[out_index] = 0.0;
                out[out_index + 1] = 0.0;
                continue;
            }

            let (mut left, mut right, end_gain) = if position < total {
                let index = position * 2;
                let remaining = total - position;
                let end_gain = if !seek_pending && !paused && !stop_requested && remaining <= declick {
                    ((remaining as f32 - 1.0) / (declick as f32 - 1.0).max(1.0)).clamp(0.0, 1.0)
                } else {
                    1.0
                };
                position += 1;
                (samples[index], samples[index + 1], end_gain)
            } else {
                (0.0, 0.0, 1.0)
            };

            let scale = gain * gate * end_gain;
            left = (left * scale).clamp(-1.0, 1.0);
            right = (right * scale).clamp(-1.0, 1.0);
            let magnitude = left.abs().max(right.abs());
            if magnitude > peak {
                peak = magnitude;
            }
            out[out_index] = left;
            out[out_index + 1] = right;
        }

        state.gain = gain;
        state.gate = gate;
        self.position.store(position as u64, Ordering::Release);
        if position >= total {
            self.finished.store(true, Ordering::Release);
        }
        self.recent_peak_bits.store(peak.to_bits(), Ordering::Release);
    }

    pub(crate) fn end_reached(&self) -> bool {
        self.finished.load(Ordering::Acquire)
    }

    pub(crate) fn volume(&self) -> f32 {
        f32::from_bits(self.volume_bits.load(Ordering::Acquire))
    }

    pub(crate) fn set_volume(&self, volume: f32) {
        self.volume_bits.store(volume.to_bits(), Ordering::Release);
    }

    pub(crate) fn inc_underrun(&self) {
        self.underruns.fetch_add(1, Ordering::Relaxed);
    }

    pub(crate) fn set_error(&self, stage: u8, hr: i32) {
        self.error_hr.store(hr, Ordering::Release);
        self.error_stage.store(stage, Ordering::Release);
    }

    fn position_frames(&self) -> u64 {
        self.position.load(Ordering::Acquire).min(self.frames)
    }

    fn duration_frames(&self) -> u64 {
        self.frames
    }

    fn is_paused(&self) -> bool {
        self.paused.load(Ordering::Acquire)
    }

    fn set_paused(&self, paused: bool) {
        self.paused.store(paused, Ordering::Release);
    }

    pub(crate) fn request_stop(&self) {
        self.stop_request.store(true, Ordering::Release);
    }

    pub(crate) fn stop_requested(&self) -> bool {
        self.stop_request.load(Ordering::Acquire)
    }

    fn request_seek(&self, frame: u64) {
        let target = frame.min(self.frames) as i64;
        self.seek_request.store(target, Ordering::Release);
    }

    fn recent_peak(&self) -> f32 {
        f32::from_bits(self.recent_peak_bits.load(Ordering::Acquire))
    }

    fn underruns(&self) -> u64 {
        self.underruns.load(Ordering::Relaxed)
    }

    pub(crate) fn error_description(&self) -> Option<String> {
        let stage = self.error_stage.load(Ordering::Acquire);
        if stage == ERR_STAGE_NONE {
            return None;
        }
        let hr = self.error_hr.load(Ordering::Acquire);
        Some(if hr != 0 {
            format!("WASAPI {} failed (0x{:08X})", error_stage_name(stage), hr as u32)
        } else {
            format!("WASAPI {} failed", error_stage_name(stage))
        })
    }
}

/// Lock-free 48 kHz 5.1 playback core (same declick/volume transport as
/// [`PlaybackCore`], storing six interleaved channels).
pub(crate) struct SurroundCore {
    samples: Vec<f32>, // always 48 kHz, 6 channels, non-empty
    frames: u64,
    position: AtomicU64,
    seek_request: AtomicI64,
    paused: AtomicBool,
    stop_request: AtomicBool,
    volume_bits: AtomicU32,
    finished: AtomicBool,
    recent_peak_bits: AtomicU32,
    underruns: AtomicU64,
    error_stage: AtomicU8,
    error_hr: AtomicI32,
}

impl SurroundCore {
    fn new(buffer: &SurroundBuffer, volume: f32) -> Result<Arc<Self>> {
        if buffer.sample_rate() != OUTPUT_SAMPLE_RATE {
            return Err(AudioError::InvalidArgument(format!(
                "5.1 playback requires {OUTPUT_SAMPLE_RATE} Hz, got {} Hz",
                buffer.sample_rate()
            )));
        }
        if buffer.is_empty() {
            return Err(AudioError::InvalidArgument(
                "5.1 playback buffer is empty".into(),
            ));
        }
        let frames = buffer.frames() as u64;
        Ok(Arc::new(Self {
            samples: buffer.samples().to_vec(),
            frames,
            position: AtomicU64::new(0),
            seek_request: AtomicI64::new(-1),
            paused: AtomicBool::new(false),
            stop_request: AtomicBool::new(false),
            volume_bits: AtomicU32::new(volume.to_bits()),
            finished: AtomicBool::new(false),
            recent_peak_bits: AtomicU32::new(0),
            underruns: AtomicU64::new(0),
            error_stage: AtomicU8::new(ERR_STAGE_NONE),
            error_hr: AtomicI32::new(0),
        }))
    }

    /// Audio callback for 48 kHz 5.1 interleaved `f32` frames. Lock-free and
    /// allocation-free; applies the 20 ms volume ramp and 5 ms declick gate.
    pub(crate) fn fill(&self, state: &mut RenderState, out: &mut [f32]) {
        debug_assert_eq!(out.len() % SURROUND_51_CHANNELS, 0);
        let frames_out = out.len() / SURROUND_51_CHANNELS;
        if frames_out == 0 {
            self.recent_peak_bits.store(0, Ordering::Release);
            return;
        }
        let request = self.seek_request.swap(-1, Ordering::AcqRel);
        if request >= 0 {
            state.pending_seek = Some((request as u64).min(self.frames));
        }
        let total = self.frames as usize;
        let stop_requested = self.stop_requested();
        let paused = self.paused.load(Ordering::Acquire);
        let target_gain = f32::from_bits(self.volume_bits.load(Ordering::Acquire))
            .clamp(0.0, MAX_VOLUME);
        let gain_step = 1.0_f32 / (GAIN_RAMP_SECONDS * OUTPUT_SAMPLE_RATE as f32);
        let declick = DECLICK_FRAMES as usize;
        let gate_step = 1.0_f32 / DECLICK_FRAMES as f32;
        let mut position = self.position.load(Ordering::Acquire) as usize;
        if position > total {
            position = total;
        }
        let mut gain = state.gain;
        let mut gate = state.gate;
        let mut peak = 0.0_f32;
        for frame in 0..frames_out {
            if state.pending_seek.is_some() && (gate <= 0.0 || position >= total) {
                if let Some(target) = state.pending_seek.take() {
                    if position >= total {
                        gate = 0.0;
                    }
                    position = target as usize;
                    self.finished.store(position >= total, Ordering::Release);
                }
            }
            let seek_pending = state.pending_seek.is_some();
            let target_gate = if stop_requested || paused || seek_pending {
                0.0
            } else {
                1.0
            };
            let silent_hold = (paused || stop_requested) && gate <= 0.0;
            let out_index = frame * SURROUND_51_CHANNELS;
            if gain < target_gain {
                gain = (gain + gain_step).min(target_gain);
            } else if gain > target_gain {
                gain = (gain - gain_step).max(target_gain);
            }
            if silent_hold {
                for ch in 0..SURROUND_51_CHANNELS {
                    out[out_index + ch] = 0.0;
                }
                continue;
            }
            const GATE_EPS: f32 = 1.0e-6;
            if gate < target_gate {
                gate += gate_step;
                if target_gate - gate <= GATE_EPS {
                    gate = target_gate;
                }
            } else if gate > target_gate {
                gate -= gate_step;
                if gate - target_gate <= GATE_EPS {
                    gate = target_gate;
                }
            }
            if gate <= 0.0 {
                for ch in 0..SURROUND_51_CHANNELS {
                    out[out_index + ch] = 0.0;
                }
                continue;
            }
            let end_gain = if position < total {
                let remaining = total - position;
                if !seek_pending && !paused && !stop_requested && remaining <= declick {
                    ((remaining as f32 - 1.0) / (declick as f32 - 1.0).max(1.0)).clamp(0.0, 1.0)
                } else {
                    1.0
                }
            } else {
                1.0
            };
            let scale = gain * gate * end_gain;
            if position < total {
                let index = position * SURROUND_51_CHANNELS;
                for ch in 0..SURROUND_51_CHANNELS {
                    let value = (self.samples[index + ch] * scale).clamp(-1.0, 1.0);
                    let magnitude = value.abs();
                    if magnitude > peak {
                        peak = magnitude;
                    }
                    out[out_index + ch] = value;
                }
                position += 1;
            } else {
                for ch in 0..SURROUND_51_CHANNELS {
                    out[out_index + ch] = 0.0;
                }
            }
        }
        state.gain = gain;
        state.gate = gate;
        self.position.store(position as u64, Ordering::Release);
        if position >= total {
            self.finished.store(true, Ordering::Release);
        }
        self.recent_peak_bits.store(peak.to_bits(), Ordering::Release);
    }

    pub(crate) fn end_reached(&self) -> bool {
        self.finished.load(Ordering::Acquire)
    }

    pub(crate) fn volume(&self) -> f32 {
        f32::from_bits(self.volume_bits.load(Ordering::Acquire))
    }

    pub(crate) fn set_volume(&self, volume: f32) {
        self.volume_bits.store(volume.to_bits(), Ordering::Release);
    }

    pub(crate) fn inc_underrun(&self) {
        self.underruns.fetch_add(1, Ordering::Relaxed);
    }

    pub(crate) fn set_error(&self, stage: u8, hr: i32) {
        self.error_hr.store(hr, Ordering::Release);
        self.error_stage.store(stage, Ordering::Release);
    }

    fn position_frames(&self) -> u64 {
        self.position.load(Ordering::Acquire).min(self.frames)
    }

    fn duration_frames(&self) -> u64 {
        self.frames
    }

    fn is_paused(&self) -> bool {
        self.paused.load(Ordering::Acquire)
    }

    fn set_paused(&self, paused: bool) {
        self.paused.store(paused, Ordering::Release);
    }

    pub(crate) fn request_stop(&self) {
        self.stop_request.store(true, Ordering::Release);
    }

    pub(crate) fn stop_requested(&self) -> bool {
        self.stop_request.load(Ordering::Acquire)
    }

    fn request_seek(&self, frame: u64) {
        let target = frame.min(self.frames) as i64;
        self.seek_request.store(target, Ordering::Release);
    }

    fn recent_peak(&self) -> f32 {
        f32::from_bits(self.recent_peak_bits.load(Ordering::Acquire))
    }

    fn underruns(&self) -> u64 {
        self.underruns.load(Ordering::Relaxed)
    }

    pub(crate) fn error_description(&self) -> Option<String> {
        let stage = self.error_stage.load(Ordering::Acquire);
        if stage == ERR_STAGE_NONE {
            return None;
        }
        let hr = self.error_hr.load(Ordering::Acquire);
        Some(if hr != 0 {
            format!("WASAPI {} failed (0x{:08X})", error_stage_name(stage), hr as u32)
        } else {
            format!("WASAPI {} failed", error_stage_name(stage))
        })
    }
}

/// Converts an arbitrary buffer to the engine playback format: 48 kHz stereo
/// (mono is duplicated to both channels; sample rate is converted if needed).
pub(crate) fn prepare_playback_buffer(buffer: AudioBuffer) -> Result<AudioBuffer> {
    let stereo = if buffer.channels() == 1 {
        let frames = buffer.frames();
        let mut interleaved = Vec::new();
        interleaved.try_reserve_exact(frames.saturating_mul(2)).map_err(|_| {
            AudioError::TooLarge(format!(
                "cannot allocate {} samples for stereo playback",
                frames.saturating_mul(2)
            ))
        })?;
        for &sample in buffer.samples() {
            interleaved.push(sample);
            interleaved.push(sample);
        }
        AudioBuffer::new(buffer.sample_rate(), 2, interleaved)?
    } else {
        buffer
    };
    let converted = if stereo.sample_rate() == OUTPUT_SAMPLE_RATE {
        stereo
    } else {
        resample(&stereo, OUTPUT_SAMPLE_RATE)?
    };
    if converted.is_empty() {
        return Err(AudioError::InvalidArgument(
            "playback buffer is empty".into(),
        ));
    }
    Ok(converted)
}

struct Session {
    core: Arc<PlaybackCore>,
    output: WasapiOutput,
    midi_stats: Option<RenderStats>,
}

#[derive(Clone, Debug)]
struct IdleInfo {
    state: PlaybackState,
    position_frames: u64,
    duration_frames: u64,
    recent_peak: f32,
    underruns: u64,
    midi_stats: Option<RenderStats>,
    last_error: Option<String>,
}

impl IdleInfo {
    fn idle() -> Self {
        Self {
            state: PlaybackState::Idle,
            position_frames: 0,
            duration_frames: 0,
            recent_peak: 0.0,
            underruns: 0,
            midi_stats: None,
            last_error: None,
        }
    }
}

/// Live playback controller.
///
/// `Player::new()` never touches the audio device. The WASAPI stream is opened
/// by `play_*` and released automatically at the end of playback, on error, or
/// by [`Player::stop`] / drop. Only one playback exists at a time; starting a
/// new one stops the previous one.
pub struct Player {
    session: Option<Session>,
    volume: f32,
    idle: IdleInfo,
}

impl Default for Player {
    fn default() -> Self {
        Self::new()
    }
}

impl Player {
    /// Creates an idle player with volume 1.0 and no audio device open.
    pub fn new() -> Self {
        Self {
            session: None,
            volume: 1.0,
            idle: IdleInfo::idle(),
        }
    }

    fn inactive_error(&self) -> AudioError {
        let what = match self.idle.state {
            PlaybackState::Finished => "playback has finished",
            PlaybackState::Error => "playback is not active after an error",
            _ => "no active playback",
        };
        AudioError::InvalidArgument(what.into())
    }

    /// Reaps a finished output thread and latches Finished/Error status.
    fn reap(&mut self) {
        let ready = self
            .session
            .as_ref()
            .map_or(false, |session| session.output.is_finished());
        if !ready {
            return;
        }
        let Session {
            core,
            output,
            midi_stats,
        } = self.session.take().expect("session was checked above");
        output.join();
        let last_error = core.error_description();
        let state = if last_error.is_some() {
            PlaybackState::Error
        } else {
            PlaybackState::Finished
        };
        self.idle = IdleInfo {
            state,
            position_frames: core.position_frames(),
            duration_frames: core.duration_frames(),
            recent_peak: core.recent_peak(),
            underruns: core.underruns(),
            midi_stats,
            last_error,
        };
    }

    fn start_prepared(
        &mut self,
        prepared: AudioBuffer,
        midi_stats: Option<RenderStats>,
    ) -> Result<()> {
        // Release any previous stream first.
        self.stop();
        let duration_frames = prepared.frames() as u64;
        let core = PlaybackCore::new(prepared, self.volume)?;
        match WasapiOutput::start(Arc::clone(&core)) {
            Ok(output) => {
                self.session = Some(Session {
                    core,
                    output,
                    midi_stats,
                });
                Ok(())
            }
            Err(err) => {
                let message = match err {
                    AudioError::Output(message) => message,
                    other => other.to_string(),
                };
                self.idle = IdleInfo {
                    state: PlaybackState::Error,
                    position_frames: 0,
                    duration_frames,
                    recent_peak: 0.0,
                    underruns: 0,
                    midi_stats,
                    last_error: Some(message.clone()),
                };
                Err(AudioError::Output(message))
            }
        }
    }

    /// Starts playing a PCM buffer (mono/stereo, any sample rate; converted to
    /// 48 kHz stereo before the device opens). An empty buffer is an error and
    /// leaves the current playback untouched.
    ///
    /// The buffer is played as-is (values outside `[-1, 1]` are clamped in the
    /// callback); apply [`Limiter`] beforehand if the mix may exceed full scale.
    pub fn play_buffer(&mut self, buffer: AudioBuffer) -> Result<()> {
        let prepared = prepare_playback_buffer(buffer)?;
        self.start_prepared(prepared, None)
    }

    /// Loads a WAV file and starts playing it. See [`Player::play_buffer`].
    pub fn play_wav(&mut self, path: impl AsRef<std::path::Path>) -> Result<()> {
        let buffer = read_wav_file(path)?;
        self.play_buffer(buffer)
    }

    /// Renders an SMF with the offline engine, masters it through `limiter`
    /// (gain 1.0), converts to 48 kHz stereo and starts playback. Rendering
    /// happens before the previous playback is stopped, so a render error
    /// leaves the current playback untouched.
    pub fn play_midi(
        &mut self,
        smf: &Smf,
        bank: &InstrumentBank,
        options: &RenderOptions,
        limiter: &Limiter,
    ) -> Result<RenderStats> {
        let (raw, stats) = render_smf_with_stats(smf, bank, options)?;
        let mastered = limiter.process(&raw, 1.0)?;
        let prepared = prepare_playback_buffer(mastered)?;
        self.start_prepared(prepared, Some(stats))?;
        Ok(stats)
    }

    /// Pauses playback: the callback starts writing silence and holds position.
    /// The output stream stays open (use [`Player::stop`] to release it).
    pub fn pause(&mut self) -> Result<()> {
        self.reap();
        match &self.session {
            Some(session) => {
                session.core.set_paused(true);
                Ok(())
            }
            None => Err(self.inactive_error()),
        }
    }

    /// Resumes after [`Player::pause`].
    pub fn resume(&mut self) -> Result<()> {
        self.reap();
        match &self.session {
            Some(session) => {
                session.core.set_paused(false);
                Ok(())
            }
            None => Err(self.inactive_error()),
        }
    }

    /// Seeks to `seconds` (clamped to `0..=duration`). The audio thread applies
    /// the new position on its next callback; seeking while paused updates the
    /// position without producing sound. Errors without an active session.
    pub fn seek(&mut self, seconds: f64) -> Result<()> {
        if !seconds.is_finite() {
            return Err(AudioError::InvalidArgument(
                "seek position must be finite".into(),
            ));
        }
        self.reap();
        let Some(session) = &self.session else {
            return Err(self.inactive_error());
        };
        let frames = session.core.duration_frames();
        let target = if seconds <= 0.0 {
            0
        } else {
            let frame = (seconds * OUTPUT_SAMPLE_RATE as f64).round();
            if frame >= frames as f64 {
                frames
            } else {
                frame as u64
            }
        };
        session.core.request_seek(target);
        Ok(())
    }

    /// Stops playback, joins the output thread and releases the audio device.
    /// Resets the status to [`PlaybackState::Idle`] at position 0. Idempotent.
    pub fn stop(&mut self) {
        if let Some(session) = self.session.take() {
            session.output.join();
        }
        self.idle = IdleInfo::idle();
    }

    /// Sets the linear volume (`0.0..=2.0`); smoothed over 20 ms in the audio
    /// thread. Persists across playbacks; errors on non-finite/out-of-range values.
    pub fn set_volume(&mut self, volume: f32) -> Result<()> {
        if !volume.is_finite() || !(0.0..=MAX_VOLUME).contains(&volume) {
            return Err(AudioError::InvalidArgument(format!(
                "volume must be in 0.0..={MAX_VOLUME}, got {volume}"
            )));
        }
        self.volume = volume;
        if let Some(session) = &self.session {
            session.core.set_volume(volume);
        }
        Ok(())
    }

    /// Current volume setting.
    pub fn volume(&self) -> f32 {
        self.volume
    }

    /// Returns a consistent status snapshot, reaping a finished output thread
    /// if needed.
    pub fn status(&mut self) -> PlaybackStatus {
        self.reap();
        if let Some(session) = &self.session {
            let core = &session.core;
            let state = if core.is_paused() {
                PlaybackState::Paused
            } else {
                PlaybackState::Playing
            };
            let duration_frames = core.duration_frames();
            let position_frames = core.position_frames();
            PlaybackStatus {
                state,
                position_frames,
                duration_frames,
                position_seconds: position_frames as f64 / OUTPUT_SAMPLE_RATE as f64,
                duration_seconds: duration_frames as f64 / OUTPUT_SAMPLE_RATE as f64,
                output_sample_rate: OUTPUT_SAMPLE_RATE,
                output_channels: OUTPUT_CHANNELS,
                volume: self.volume,
                recent_peak: core.recent_peak(),
                underruns: core.underruns(),
                midi_stats: session.midi_stats,
                last_error: core.error_description(),
            }
        } else {
            let duration_frames = self.idle.duration_frames;
            let position_frames = self.idle.position_frames.min(duration_frames);
            PlaybackStatus {
                state: self.idle.state,
                position_frames,
                duration_frames,
                position_seconds: position_frames as f64 / OUTPUT_SAMPLE_RATE as f64,
                duration_seconds: duration_frames as f64 / OUTPUT_SAMPLE_RATE as f64,
                output_sample_rate: OUTPUT_SAMPLE_RATE,
                output_channels: OUTPUT_CHANNELS,
                volume: self.volume,
                recent_peak: self.idle.recent_peak,
                underruns: self.idle.underruns,
                midi_stats: self.idle.midi_stats,
                last_error: self.idle.last_error.clone(),
            }
        }
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        self.stop();
    }
}


struct SurroundSession {
    core: Arc<SurroundCore>,
    output: WasapiOutput,
}

/// Live 5.1 playback controller (shared-mode WASAPI, 48 kHz 6-channel float).
///
/// Like [`Player`], `SurroundPlayer::new()` never opens a device; the stream is
/// opened lazily on [`SurroundPlayer::play_surround`] and released on stop,
/// end, error or drop. On stereo-only endpoints WASAPI may reject the 6-channel
/// shared-mode format; the error is surfaced through the status snapshot.
pub struct SurroundPlayer {
    session: Option<SurroundSession>,
    volume: f32,
    idle: IdleInfo,
}

impl Default for SurroundPlayer {
    fn default() -> Self {
        Self::new()
    }
}

impl SurroundPlayer {
    pub fn new() -> Self {
        Self {
            session: None,
            volume: 1.0,
            idle: IdleInfo::idle(),
        }
    }

    fn inactive_error(&self) -> AudioError {
        let what = match self.idle.state {
            PlaybackState::Finished => "playback has finished",
            PlaybackState::Error => "playback is not active after an error",
            _ => "no active playback",
        };
        AudioError::InvalidArgument(what.into())
    }

    fn reap(&mut self) {
        let ready = self
            .session
            .as_ref()
            .map_or(false, |session| session.output.is_finished());
        if !ready {
            return;
        }
        let SurroundSession { core, output } = self.session.take().expect("session was checked above");
        output.join();
        let last_error = core.error_description();
        let state = if last_error.is_some() {
            PlaybackState::Error
        } else {
            PlaybackState::Finished
        };
        self.idle = IdleInfo {
            state,
            position_frames: core.position_frames(),
            duration_frames: core.duration_frames(),
            recent_peak: core.recent_peak(),
            underruns: core.underruns(),
            midi_stats: None,
            last_error,
        };
    }

    /// Starts 5.1 playback of a 48 kHz [`SurroundBuffer`]. Any previous 5.1
    /// stream is stopped first. Errors on wrong sample rate or empty buffer
    /// without opening a device.
    pub fn play_surround(&mut self, buffer: &SurroundBuffer) -> Result<()> {
        let core = SurroundCore::new(buffer, self.volume)?;
        let frames = buffer.frames() as u64;
        self.stop();
        match WasapiOutput::start_51(Arc::clone(&core)) {
            Ok(output) => {
                self.session = Some(SurroundSession { core, output });
                Ok(())
            }
            Err(err) => {
                let message = match err {
                    AudioError::Output(message) => message,
                    other => other.to_string(),
                };
                self.idle = IdleInfo {
                    state: PlaybackState::Error,
                    position_frames: 0,
                    duration_frames: frames,
                    recent_peak: 0.0,
                    underruns: 0,
                    midi_stats: None,
                    last_error: Some(message.clone()),
                };
                Err(AudioError::Output(message))
            }
        }
    }

    pub fn pause(&mut self) -> Result<()> {
        self.reap();
        match &self.session {
            Some(session) => {
                session.core.set_paused(true);
                Ok(())
            }
            None => Err(self.inactive_error()),
        }
    }

    pub fn resume(&mut self) -> Result<()> {
        self.reap();
        match &self.session {
            Some(session) => {
                session.core.set_paused(false);
                Ok(())
            }
            None => Err(self.inactive_error()),
        }
    }

    pub fn seek(&mut self, seconds: f64) -> Result<()> {
        if !seconds.is_finite() {
            return Err(AudioError::InvalidArgument(
                "seek position must be finite".into(),
            ));
        }
        self.reap();
        let Some(session) = &self.session else {
            return Err(self.inactive_error());
        };
        let frames = session.core.duration_frames();
        let target = if seconds <= 0.0 {
            0
        } else {
            let frame = (seconds * OUTPUT_SAMPLE_RATE as f64).round();
            if frame >= frames as f64 {
                frames
            } else {
                frame as u64
            }
        };
        session.core.request_seek(target);
        Ok(())
    }

    pub fn stop(&mut self) {
        if let Some(session) = self.session.take() {
            session.output.join();
        }
        self.idle = IdleInfo::idle();
    }

    pub fn set_volume(&mut self, volume: f32) -> Result<()> {
        if !volume.is_finite() || !(0.0..=MAX_VOLUME).contains(&volume) {
            return Err(AudioError::InvalidArgument(format!(
                "volume must be in 0.0..={MAX_VOLUME}, got {volume}"
            )));
        }
        self.volume = volume;
        if let Some(session) = &self.session {
            session.core.set_volume(volume);
        }
        Ok(())
    }

    pub fn volume(&self) -> f32 {
        self.volume
    }

    /// Status snapshot; `output_channels` is 6 (including idle/error states).
    pub fn status(&mut self) -> PlaybackStatus {
        self.reap();
        if let Some(session) = &self.session {
            let core = &session.core;
            let state = if core.is_paused() {
                PlaybackState::Paused
            } else {
                PlaybackState::Playing
            };
            let duration_frames = core.duration_frames();
            let position_frames = core.position_frames();
            PlaybackStatus {
                state,
                position_frames,
                duration_frames,
                position_seconds: position_frames as f64 / OUTPUT_SAMPLE_RATE as f64,
                duration_seconds: duration_frames as f64 / OUTPUT_SAMPLE_RATE as f64,
                output_sample_rate: OUTPUT_SAMPLE_RATE,
                output_channels: SURROUND_51_CHANNELS as u16,
                volume: self.volume,
                recent_peak: core.recent_peak(),
                underruns: core.underruns(),
                midi_stats: None,
                last_error: core.error_description(),
            }
        } else {
            let duration_frames = self.idle.duration_frames;
            let position_frames = self.idle.position_frames.min(duration_frames);
            PlaybackStatus {
                state: self.idle.state,
                position_frames,
                duration_frames,
                position_seconds: position_frames as f64 / OUTPUT_SAMPLE_RATE as f64,
                duration_seconds: duration_frames as f64 / OUTPUT_SAMPLE_RATE as f64,
                output_sample_rate: OUTPUT_SAMPLE_RATE,
                output_channels: SURROUND_51_CHANNELS as u16,
                volume: self.volume,
                recent_peak: self.idle.recent_peak,
                underruns: self.idle.underruns,
                midi_stats: None,
                last_error: self.idle.last_error.clone(),
            }
        }
    }
}

impl Drop for SurroundPlayer {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ramp_buffer(frames: usize) -> AudioBuffer {
        let mut samples = Vec::with_capacity(frames * 2);
        for frame in 0..frames {
            let left = frame as f32 / frames as f32 * 0.5;
            samples.push(left);
            samples.push(-left);
        }
        AudioBuffer::stereo(OUTPUT_SAMPLE_RATE, samples).unwrap()
    }

    fn fill_block(core: &PlaybackCore, state: &mut RenderState, frames: usize) -> Vec<f32> {
        let mut out = vec![0.0_f32; frames * 2];
        core.fill(state, &mut out);
        out
    }

    fn settled_state() -> RenderState {
        let mut state = RenderState::new(1.0);
        state.gate = 1.0;
        state
    }

    fn max_adjacent_jump(samples: &[f32]) -> f32 {
        samples
            .chunks_exact(2)
            .zip(samples.chunks_exact(2).skip(1))
            .map(|(a, b)| (a[0] - b[0]).abs().max((a[1] - b[1]).abs()))
            .fold(0.0_f32, f32::max)
    }

    fn fade_frames() -> usize {
        DECLICK_FRAMES as usize
    }

    #[test]
    fn core_fades_in_plays_and_fades_out_at_end() {
        let total = 1000;
        let source = ramp_buffer(total);
        let core = PlaybackCore::new(source.clone(), 1.0).unwrap();
        let mut state = RenderState::new(1.0); // gate starts at 0 -> fade in
        let fade = fade_frames();

        // Fade-in block: gate = (i + 1) / 240.
        let first = fill_block(&core, &mut state, fade);
        for frame in 0..fade {
            let gate = (frame + 1) as f32 / fade as f32;
            for ch in 0..2 {
                let expected = source.samples()[frame * 2 + ch] * gate;
                assert!((first[frame * 2 + ch] - expected).abs() < 1e-6, "frame {frame}");
            }
        }
        assert_eq!(core.position_frames(), fade as u64);
        assert!(!core.end_reached());

        // Steady state: exact source samples while more than 240 frames remain.
        let steady_frames = total - fade - fade - fade; // 1000 - 720 = 280
        let steady = fill_block(&core, &mut state, steady_frames);
        let start = fade * 2;
        assert_eq!(&steady[..], &source.samples()[start..start + steady_frames * 2]);
        assert_eq!(core.position_frames(), (fade + steady_frames) as u64);
        assert!(!core.end_reached());

        // Last 240 source frames get an end fade (last sample scaled to 0);
        // following frames in the block are silence.
        let remaining = total - fade - steady_frames; // 480
        let last = fill_block(&core, &mut state, remaining + 64);
        let source_start_frame = fade + steady_frames; // 240 + 280 = 520
        assert_eq!(remaining, fade + fade);
        // First 240 frames here are still steady (remaining > 240 at their start).
        let steady_end = remaining - fade; // 240
        let src_p0 = source_start_frame * 2;
        let src_p1 = src_p0 + steady_end * 2;
        assert_eq!(&last[..steady_end * 2], &source.samples()[src_p0..src_p1]);
        let last_start = steady_end * 2;
        for frame in 0..fade {
            let end_gain = (fade - frame - 1) as f32 / (fade - 1) as f32;
            let src_frame = total - fade + frame;
            for ch in 0..2 {
                let expected = source.samples()[src_frame * 2 + ch] * end_gain;
                assert!(
                    (last[last_start + frame * 2 + ch] - expected).abs() < 1e-6,
                    "end fade frame {frame}"
                );
            }
        }
        assert!(last[(remaining * 2)..].iter().all(|&v| v == 0.0));
        assert_eq!(core.position_frames(), total as u64);
        assert!(core.end_reached());
        assert!(core.recent_peak() > 0.3);

        let tail = fill_block(&core, &mut state, 64);
        assert!(tail.iter().all(|&v| v == 0.0));
        assert_eq!(core.position_frames(), total as u64);
        assert!(core.end_reached());
        assert_eq!(core.recent_peak(), 0.0);
    }

    #[test]
    fn pause_fades_out_holds_position_and_fades_back_in() {
        let level = 0.5_f32;
        let source = AudioBuffer::stereo(OUTPUT_SAMPLE_RATE, vec![level; 4000 * 2]).unwrap();
        let core = PlaybackCore::new(source, 1.0).unwrap();
        let mut state = RenderState::new(1.0);
        let fade = fade_frames();

        let _ = fill_block(&core, &mut state, fade); // fade in
        assert_eq!(core.position_frames(), fade as u64);

        core.set_paused(true);
        let paused_block = fill_block(&core, &mut state, fade + 100);
        for frame in 0..fade {
            let gate = 1.0 - (frame + 1) as f32 / fade as f32;
            let expected = level * gate.max(0.0);
            assert!((paused_block[frame * 2] - expected).abs() < 1e-6, "fade-out frame {frame}");
            assert!((paused_block[frame * 2 + 1] - expected).abs() < 1e-6);
        }
        assert!(paused_block[fade * 2..].iter().all(|&v| v == 0.0));
        assert!(max_adjacent_jump(&paused_block) <= level / fade as f32 + 1e-6);
        // Fade-out consumes 239 source frames; the rest of the block is held.
        let held_position = core.position_frames();
        assert_eq!(held_position, (fade + fade - 1) as u64);
        assert!(core.is_paused());

        let more_paused = fill_block(&core, &mut state, 100);
        assert!(more_paused.iter().all(|&v| v == 0.0));
        assert_eq!(core.position_frames(), held_position);
        assert_eq!(core.recent_peak(), 0.0);

        core.set_paused(false);
        let resumed = fill_block(&core, &mut state, fade + 100);
        for frame in 0..fade {
            let gate = (frame + 1) as f32 / fade as f32;
            let expected = level * gate;
            assert!((resumed[frame * 2] - expected).abs() < 1e-6, "fade-in frame {frame}");
        }
        assert!(resumed[fade * 2..].iter().all(|&v| v == level));
        assert!(max_adjacent_jump(&resumed) <= level / fade as f32 + 1e-6);
        assert_eq!(core.position_frames(), held_position + (fade + 100) as u64);
    }

    #[test]
    fn seek_fades_out_jumps_and_fades_in_without_clicks() {
        // First half +0.4, second half -0.4 -> a hard seek would jump by 0.8.
        let mut samples = Vec::with_capacity(4000 * 2);
        for frame in 0..4000 {
            let v = if frame < 2000 { 0.4_f32 } else { -0.4_f32 };
            samples.push(v);
            samples.push(v);
        }
        let source = AudioBuffer::stereo(OUTPUT_SAMPLE_RATE, samples).unwrap();
        let core = PlaybackCore::new(source, 1.0).unwrap();
        let mut state = settled_state();
        let fade = fade_frames();

        let start = fill_block(&core, &mut state, 50);
        assert!(start.iter().all(|&v| v == 0.4));
        core.request_seek(3000);
        let block = fill_block(&core, &mut state, fade * 2 + 40);

        // Fade-out from +0.4, silence, fade-in to -0.4, steady -0.4.
        let gate_out = |frame: usize| (fade - frame - 1) as f32 / fade as f32;
        for frame in 0..fade - 1 {
            assert!((block[frame * 2] - 0.4 * gate_out(frame)).abs() < 1e-6, "out {frame}");
        }
        assert_eq!(block[(fade - 1) * 2], 0.0); // gate closed, no source read
        // The seek is applied on frame `fade`; that same frame starts fading in.
        for step in 0..fade {
            let frame = fade + step;
            let gate = (step + 1) as f32 / fade as f32;
            assert!(
                (block[frame * 2] - (-0.4) * gate).abs() < 1e-6,
                "in step {step} frame {frame}"
            );
        }
        for frame in fade * 2..block.len() / 2 {
            assert_eq!(block[frame * 2], -0.4);
        }
        let max_jump = max_adjacent_jump(&block);
        assert!(max_jump <= 0.4 / fade as f32 + 1e-6, "seek click: jump {max_jump}");
        // After the seek the new position advances by all frames from `fade` on.
        let total_frames = fade * 2 + 40;
        let expected_pos = 3000 + (total_frames - fade);
        assert_eq!(core.position_frames(), expected_pos as u64);
        assert_eq!(state.gate, 1.0);
    }

    #[test]
    fn seek_while_paused_and_seeking_back_from_the_end() {
        let level = 0.5_f32;
        let source = AudioBuffer::stereo(OUTPUT_SAMPLE_RATE, vec![level; 2000 * 2]).unwrap();
        let core = PlaybackCore::new(source, 1.0).unwrap();
        let mut state = settled_state();
        let fade = fade_frames();

        let _ = fill_block(&core, &mut state, 40);
        core.set_paused(true);
        let _ = fill_block(&core, &mut state, fade + 10); // fades out and holds
        let held = core.position_frames();
        assert_eq!(held, (40 + fade - 1) as u64);

        // Seek while paused: gate is already closed -> position updates at once.
        core.request_seek(900);
        let block = fill_block(&core, &mut state, 10);
        assert!(block.iter().all(|&v| v == 0.0));
        assert_eq!(core.position_frames(), 900);

        core.set_paused(false);
        let resumed = fill_block(&core, &mut state, fade + 50);
        for frame in 0..fade {
            let gate = (frame + 1) as f32 / fade as f32;
            assert!((resumed[frame * 2] - level * gate).abs() < 1e-6);
        }
        assert!(resumed[fade * 2..].iter().all(|&v| v == level));
        assert_eq!(core.position_frames(), 900 + (fade + 50) as u64);

        // Seek beyond the end clamps to duration and fades out first.
        let pos_before = core.position_frames() as usize;
        core.request_seek(u64::MAX);
        let block = fill_block(&core, &mut state, fade * 2 + 100);
        assert!(max_adjacent_jump(&block) <= level / fade as f32 + 1e-6);
        assert_eq!(core.position_frames(), 2000);
        assert!(core.end_reached());
        assert!(block[(fade * 2)..].iter().all(|&v| v == 0.0));
        let _ = pos_before;

        // Seeking back from the silent end fades in again (no click).
        core.request_seek(500);
        let block = fill_block(&core, &mut state, fade + 100);
        assert!(max_adjacent_jump(&block) <= level / fade as f32 + 1e-6);
        for frame in 0..fade {
            let gate = (frame + 1) as f32 / fade as f32;
            assert!((block[frame * 2] - level * gate).abs() < 1e-6, "fade in {frame}");
        }
        assert!(block[fade * 2..].iter().all(|&v| v == level));
        assert_eq!(core.position_frames(), 500 + (fade + 100) as u64);
        assert!(!core.end_reached());
    }

    #[test]
    fn stop_request_fades_out_and_holds_silence() {
        let level = 0.5_f32;
        let source = AudioBuffer::stereo(OUTPUT_SAMPLE_RATE, vec![level; 4000 * 2]).unwrap();
        let core = PlaybackCore::new(source, 1.0).unwrap();
        let mut state = settled_state();
        let fade = fade_frames();
        let _ = fill_block(&core, &mut state, 50);
        core.request_stop();
        assert!(core.stop_requested());

        let block = fill_block(&core, &mut state, fade + 100);
        for frame in 0..fade {
            let gate = 1.0 - (frame + 1) as f32 / fade as f32;
            assert!((block[frame * 2] - level * gate.max(0.0)).abs() < 1e-6, "stop fade {frame}");
        }
        assert!(block[fade * 2..].iter().all(|&v| v == 0.0));
        assert!(max_adjacent_jump(&block) <= level / fade as f32 + 1e-6);
        let held = core.position_frames();
        assert_eq!(held, (50 + fade - 1) as u64);
        let silent = fill_block(&core, &mut state, 32);
        assert!(silent.iter().all(|&v| v == 0.0));
        assert_eq!(core.position_frames(), held);
        assert_eq!(core.recent_peak(), 0.0);
    }

    #[test]
    fn volume_ramps_linearly_and_output_is_clamped() {
        // Constant 0.75 on both channels; start at unity gain. The buffer is
        // long enough that source end does not interfere with the ramp checks.
        let source = AudioBuffer::stereo(OUTPUT_SAMPLE_RATE, vec![0.75; 4000 * 2]).unwrap();
        let core = PlaybackCore::new(source, 1.0).unwrap();
        let mut state = settled_state();
        let block = fill_block(&core, &mut state, 10);
        assert!(block.iter().all(|&v| v == 0.75));

        // 1 -> 0 over 960 frames (20 ms at 48 kHz); then silence.
        core.set_volume(0.0);
        let block = fill_block(&core, &mut state, 1000);
        for frame in 0..960 {
            let expected = 0.75 * (1.0 - (frame + 1) as f32 / 960.0);
            assert!((block[frame * 2] - expected).abs() < 1e-4, "frame {frame}");
        }
        for &v in &block[960 * 2..] {
            assert_eq!(v, 0.0);
        }
        // recent_peak covers the whole block, so it only becomes zero once a
        // fully muted block has been rendered.
        assert!((core.recent_peak() - 0.75 * (1.0 - 1.0 / 960.0)).abs() < 1e-4);
        let muted = fill_block(&core, &mut state, 10);
        assert!(muted.iter().all(|&v| v == 0.0));
        assert_eq!(core.recent_peak(), 0.0);

        // 0 -> 2.0 at 1.0 per 960 frames (20 ms per unit): after 1000 frames
        // the gain is 1000/960, and 0.75 × 2.0 = 1.5 is clamped to 1.0 once
        // the ramp completes at 1920 frames.
        core.set_volume(2.0);
        let block = fill_block(&core, &mut state, 1000);
        assert!((block[479 * 2] - 0.375).abs() < 1e-4); // gain 0.5
        assert!((block[959 * 2] - 0.75).abs() < 1e-4); // gain 1.0
        assert!((block[999 * 2] - 0.78125).abs() < 1e-4); // gain 1000/960
        assert!(block.iter().all(|&v| v.abs() <= 1.0));

        let block = fill_block(&core, &mut state, 1000);
        // Ramp step 1000 + 920 = 1920 reaches gain 2.0: 0.75 × 2.0 = 1.5 is
        // clamped to 1.0 on both channels.
        assert_eq!(block[919 * 2], 1.0);
        assert_eq!(block[919 * 2 + 1], 1.0);
        assert!(block.iter().all(|&v| v.abs() <= 1.0));
        assert_eq!(core.recent_peak(), 1.0);
        assert_eq!(core.position_frames(), 10 + 1000 + 10 + 1000 + 1000);
        assert!(!core.end_reached());
    }

    #[test]
    fn player_can_be_moved_between_threads() {
        fn assert_send<T: Send>() {}
        assert_send::<Player>();
        assert_send::<PlaybackStatus>();
    }

    #[test]
    fn status_starts_idle_and_transport_without_session_errors() {
        let mut player = Player::new();
        let status = player.status();
        assert_eq!(status.state, PlaybackState::Idle);
        assert_eq!(status.position_frames, 0);
        assert_eq!(status.volume, 1.0);
        assert_eq!(status.output_sample_rate, OUTPUT_SAMPLE_RATE);
        assert_eq!(status.output_channels, OUTPUT_CHANNELS);

        assert!(matches!(player.pause(), Err(AudioError::InvalidArgument(_))));
        assert!(matches!(player.resume(), Err(AudioError::InvalidArgument(_))));
        assert!(matches!(player.seek(1.0), Err(AudioError::InvalidArgument(_))));
        assert!(matches!(player.seek(f64::NAN), Err(AudioError::InvalidArgument(_))));

        player.stop(); // idempotent
        assert_eq!(player.status().state, PlaybackState::Idle);

        player.set_volume(0.5).unwrap();
        assert_eq!(player.volume(), 0.5);
        assert_eq!(player.status().volume, 0.5);
        for bad in [-0.1_f32, MAX_VOLUME + 0.1, f32::NAN, f32::INFINITY] {
            assert!(matches!(player.set_volume(bad), Err(AudioError::InvalidArgument(_))));
        }

        // Empty buffer is rejected before touching the audio device.
        let empty = AudioBuffer::stereo(44_100, vec![]).unwrap();
        assert!(matches!(player.play_buffer(empty), Err(AudioError::InvalidArgument(_))));
        assert_eq!(player.status().state, PlaybackState::Idle);
    }

    #[test]
    fn playback_buffer_preparation_converts_mono_and_rate() {
        // Mono 0.5 DC at 44.1 kHz -> 48 kHz stereo, same level, ceil length.
        let frames = 4410; // 0.1 s
        let mono = AudioBuffer::mono(44_100, vec![0.5; frames]).unwrap();
        let prepared = prepare_playback_buffer(mono.clone()).unwrap();
        assert_eq!(prepared.sample_rate(), 48_000);
        assert_eq!(prepared.channels(), 2);
        assert_eq!(prepared.frames(), 4800);
        for (frame, chunk) in prepared.samples().chunks_exact(2).enumerate() {
            assert!((chunk[0] - 0.5).abs() < 1e-4, "L frame {frame}: {}", chunk[0]);
            assert!((chunk[1] - 0.5).abs() < 1e-4, "R frame {frame}: {}", chunk[1]);
        }

        // Stereo at 48 kHz passes through unchanged (bit-exact).
        let stereo = AudioBuffer::stereo(48_000, vec![0.1, -0.2, 0.3, -0.4]).unwrap();
        let prepared = prepare_playback_buffer(stereo.clone()).unwrap();
        assert_eq!(prepared, stereo);

        // Empty buffers are rejected.
        assert!(matches!(
            prepare_playback_buffer(AudioBuffer::mono(44_100, vec![]).unwrap()),
            Err(AudioError::InvalidArgument(_))
        ));
        assert!(matches!(
            prepare_playback_buffer(AudioBuffer::stereo(48_000, vec![]).unwrap()),
            Err(AudioError::InvalidArgument(_))
        ));

        // 0.5 DC mono at 48 kHz duplicates without level change.
        let mono48 = AudioBuffer::mono(48_000, vec![0.25, -0.25]).unwrap();
        let prepared = prepare_playback_buffer(mono48).unwrap();
        assert_eq!(prepared.samples(), &[0.25, 0.25, -0.25, -0.25]);
    }

    #[test]
    fn surround_core_fills_six_channels_with_declick_and_pause() {
        let frames = 600;
        let mut samples = Vec::with_capacity(frames * 6);
        for f in 0..frames {
            for ch in 0..6 {
                let v = (f as f32 / frames as f32) * 0.25 * (ch as f32 + 1.0) / 6.0;
                samples.push(if ch % 2 == 0 { v } else { -v });
            }
        }
        let buffer = SurroundBuffer::new(OUTPUT_SAMPLE_RATE, samples).unwrap();
        let core = SurroundCore::new(&buffer, 1.0).unwrap();
        let mut state = RenderState::new(1.0);
        let declick = DECLICK_FRAMES as usize;
        let mut out = vec![0.0_f32; 6 * (declick + 100)];
        core.fill(&mut state, &mut out);
        assert!(out[0..6].iter().all(|v| v.abs() < 1e-6), "starts silent");
        let mid = (declick + 50) * 6;
        assert!(out[mid..mid + 6].iter().any(|v| v.abs() > 1e-4), "audible after gate");
        // Channel 6 should be the largest (ch index 5, odd -> negative).
        assert!(out[mid + 5].abs() > out[mid].abs());
        assert!(out.iter().all(|v| v.is_finite() && v.abs() <= 1.0));
        // Pause fades to silence and holds position.
        core.set_paused(true);
        let mut paused = vec![0.0_f32; 6 * 400];
        core.fill(&mut state, &mut paused);
        let tail = &paused[paused.len() - 6..];
        assert!(tail.iter().all(|v| v.abs() < 1e-6), "paused should hold silence");
        let held = core.position_frames();
        core.fill(&mut state, &mut paused);
        assert_eq!(core.position_frames(), held);
        assert!(core.error_description().is_none());
        // Wrong sample rate / empty buffers are rejected.
        let mono_44 = SurroundBuffer::silence(44_100, 10).unwrap();
        assert!(SurroundCore::new(&mono_44, 1.0).is_err());
        let empty = SurroundBuffer::silence(OUTPUT_SAMPLE_RATE, 0).unwrap();
        assert!(SurroundCore::new(&empty, 1.0).is_err());
        let mut player = SurroundPlayer::new();
        let status = player.status();
        assert_eq!(status.output_channels, 6);
        assert_eq!(status.output_sample_rate, OUTPUT_SAMPLE_RATE);
        assert_eq!(status.state, PlaybackState::Idle);
        assert!(player.play_surround(&mono_44).is_err());
        assert!(player.pause().is_err());
    }
}
