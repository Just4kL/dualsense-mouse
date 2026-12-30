//! Real-time continuous music + event cue mixer («live» game audio, 0.2.11).
//!
//! Unlike [`crate::playback::Player`], which plays one finite buffer and exits,
//! [`LivePlayer`] keeps one lazy WASAPI stream open while a game is running:
//! it loops a music buffer seamlessly and mixes short pre-rendered cue buffers
//! on internal voices as events arrive (up to
//! [`LIVE_MAX_EVENTS_PER_SECOND`] events per second). The music is
//! side-chain ducked while cues are active so the score stays audible but does
//! not mask effects.
//!
//! Real-time rules: the audio callback ([`LiveCore::fill`]) uses atomics and
//! immutable buffers only — no allocation, locks, I/O or logging. The producer
//! side (`submit_event`) validates cue indices, applies the sliding one-second
//! rate window (128 events) and pushes into a lock-free single-producer ring
//! queue. Control calls (volume, music gain, pause) are atomics.
//!
//! All DSP here is pure Rust (`#![forbid(unsafe_code)]`); only `wasapi.rs` owns
//! the COM/WASAPI FFI and raw output slice.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicU8, AtomicI32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::buffer::AudioBuffer;
use crate::error::{AudioError, Result};
use crate::playback::{
    prepare_playback_buffer, PlaybackState, DECLICK_FRAMES, ERR_STAGE_NONE, MAX_VOLUME,
    OUTPUT_CHANNELS, OUTPUT_SAMPLE_RATE,
};
use crate::wasapi::WasapiOutput;

/// Maximum accepted events in any rolling one-second window (128 events/s).
pub const LIVE_MAX_EVENTS_PER_SECOND: u32 = 128;
/// Internal game cue voices; when all are busy the oldest voice is stolen.
pub const LIVE_MAX_VOICES: usize = 32;
/// Lock-free event queue capacity (covers a burst of 128 events twice over).
pub const LIVE_QUEUE_CAPACITY: usize = 256;
/// Maximum cues started from one callback block (the rest wait for the next).
const MAX_EVENTS_PER_BLOCK: usize = 64;
/// Music gain when a cue is active (side-chain ducking: 55% of the base gain).
pub const LIVE_DUCK_GAIN: f32 = 0.55;
/// How long the duck holds after the last event (seconds).
const DUCK_HOLD_SECONDS: f32 = 0.12;
const DUCK_ATTACK_SECONDS: f32 = 0.012;
const DUCK_RELEASE_SECONDS: f32 = 0.30;
/// Per-voice gain in the live mix (cues are pre-mastered to ~0.7 peak).
const VOICE_GAIN: f32 = 0.62;
/// Default base music gain (theme sits under the cues, still clearly audible).
pub const DEFAULT_MUSIC_GAIN: f32 = 0.52;

/// Outcome of submitting one event to the live mixer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LiveEventOutcome {
    /// Passed the 128/s window and was queued for the next callback.
    Accepted,
    /// Rejected by the rolling one-second rate window.
    RateLimited,
    /// Queue was full (audio callback not draining); event was dropped.
    QueueFull,
}

impl LiveEventOutcome {
    pub fn accepted(self) -> bool {
        matches!(self, Self::Accepted)
    }
    pub fn id(self) -> &'static str {
        match self {
            Self::Accepted => "accepted",
            Self::RateLimited => "rate_limited",
            Self::QueueFull => "queue_full",
        }
    }
}

/// Snapshot of the live mixer/player for JSON status and tests.
#[derive(Clone, Debug, PartialEq)]
pub struct LiveStatus {
    pub state: PlaybackState,
    /// Playback position inside the music loop, seconds.
    pub position_seconds: f64,
    /// Length of one music loop, seconds.
    pub loop_seconds: f64,
    pub volume: f32,
    pub music_gain: f32,
    /// Current duck factor applied to the music (`0.55..=1.0`).
    pub duck_gain: f32,
    pub active_voices: u32,
    pub accepted_events: u64,
    pub played_events: u64,
    pub rate_limited_events: u64,
    pub dropped_events: u64,
    pub voice_steals: u64,
    pub events_last_second: u32,
    pub max_events_per_second: u32,
    pub max_voices: u32,
    pub recent_peak: f32,
    pub underruns: u64,
    pub last_error: Option<String>,
}

struct RateWindow {
    events: VecDeque<Instant>,
}

impl RateWindow {
    fn new() -> Self {
        Self {
            events: VecDeque::with_capacity(LIVE_MAX_EVENTS_PER_SECOND as usize + 1),
        }
    }

    fn prune(&mut self, now: Instant) {
        let cutoff = Duration::from_secs(1);
        while let Some(&front) = self.events.front() {
            if now.saturating_duration_since(front) >= cutoff {
                self.events.pop_front();
            } else {
                break;
            }
        }
    }

    fn try_acquire(&mut self, now: Instant) -> bool {
        self.prune(now);
        if self.events.len() >= LIVE_MAX_EVENTS_PER_SECOND as usize {
            false
        } else {
            self.events.push_back(now);
            true
        }
    }

    fn count(&mut self, now: Instant) -> usize {
        self.prune(now);
        self.events.len()
    }
}

/// Shared lock-free state between producers, the control thread and the
/// WASAPI output thread.
pub struct LiveCore {
    music: AudioBuffer,
    music_frames: usize,
    cues: Vec<AudioBuffer>,
    /// Single-producer ring of cue indices (`u32`), empty slots ignored.
    queue: Vec<AtomicU32>,
    queue_head: AtomicU32,
    queue_tail: AtomicU32,
    paused: AtomicBool,
    stop_request: AtomicBool,
    volume_bits: AtomicU32,
    music_gain_bits: AtomicU32,
    duck_gain_bits: AtomicU32,
    recent_peak_bits: AtomicU32,
    active_voices: AtomicU32,
    music_position: AtomicU64,
    accepted_events: AtomicU64,
    played_events: AtomicU64,
    rate_limited_events: AtomicU64,
    dropped_events: AtomicU64,
    voice_steals: AtomicU64,
    underruns: AtomicU64,
    error_stage: AtomicU8,
    error_hr: AtomicI32,
    rate: Mutex<RateWindow>,
}

impl LiveCore {
    fn new(
        music: AudioBuffer,
        cues: Vec<AudioBuffer>,
        volume: f32,
        music_gain: f32,
    ) -> Result<Arc<Self>> {
        if music.sample_rate() != OUTPUT_SAMPLE_RATE || music.channels() != OUTPUT_CHANNELS {
            return Err(AudioError::InvalidArgument(format!(
                "live music must be {OUTPUT_SAMPLE_RATE} Hz stereo, got {} Hz / {} ch",
                music.sample_rate(),
                music.channels()
            )));
        }
        if music.is_empty() {
            return Err(AudioError::InvalidArgument("live music loop is empty".into()));
        }
        let music_frames = music.frames();
        let mut queue = Vec::with_capacity(LIVE_QUEUE_CAPACITY);
        for _ in 0..LIVE_QUEUE_CAPACITY {
            queue.push(AtomicU32::new(0));
        }
        Ok(Arc::new(Self {
            music,
            music_frames,
            cues,
            queue,
            queue_head: AtomicU32::new(0),
            queue_tail: AtomicU32::new(0),
            paused: AtomicBool::new(false),
            stop_request: AtomicBool::new(false),
            volume_bits: AtomicU32::new(volume.clamp(0.0, MAX_VOLUME).to_bits()),
            music_gain_bits: AtomicU32::new(music_gain.clamp(0.0, 1.0).to_bits()),
            duck_gain_bits: AtomicU32::new(1.0_f32.to_bits()),
            recent_peak_bits: AtomicU32::new(0),
            active_voices: AtomicU32::new(0),
            music_position: AtomicU64::new(0),
            accepted_events: AtomicU64::new(0),
            played_events: AtomicU64::new(0),
            rate_limited_events: AtomicU64::new(0),
            dropped_events: AtomicU64::new(0),
            voice_steals: AtomicU64::new(0),
            underruns: AtomicU64::new(0),
            error_stage: AtomicU8::new(ERR_STAGE_NONE),
            error_hr: AtomicI32::new(0),
            rate: Mutex::new(RateWindow::new()),
        }))
    }

    /// Number of prepared cue buffers.
    pub fn cue_count(&self) -> usize {
        self.cues.len()
    }

    /// Submits one cue event. Single producer (the host service mutex).
    pub fn submit_event(&self, cue_index: usize) -> LiveEventOutcome {
        if cue_index >= self.cues.len() {
            return LiveEventOutcome::QueueFull;
        }
        let now = Instant::now();
        {
            let mut rate = match self.rate.lock() {
                Ok(guard) => guard,
                Err(poisoned) => poisoned.into_inner(),
            };
            if !rate.try_acquire(now) {
                self.rate_limited_events.fetch_add(1, Ordering::Relaxed);
                return LiveEventOutcome::RateLimited;
            }
        }
        let tail = self.queue_tail.load(Ordering::Relaxed);
        let head = self.queue_head.load(Ordering::Acquire);
        if tail.wrapping_sub(head) >= LIVE_QUEUE_CAPACITY as u32 {
            self.dropped_events.fetch_add(1, Ordering::Relaxed);
            return LiveEventOutcome::QueueFull;
        }
        self.queue[(tail as usize) % LIVE_QUEUE_CAPACITY]
            .store(cue_index as u32, Ordering::Relaxed);
        self.queue_tail.store(tail.wrapping_add(1), Ordering::Release);
        self.accepted_events.fetch_add(1, Ordering::Relaxed);
        LiveEventOutcome::Accepted
    }

    pub fn set_paused(&self, paused: bool) {
        self.paused.store(paused, Ordering::Release);
    }

    pub fn is_paused(&self) -> bool {
        self.paused.load(Ordering::Acquire)
    }

    pub fn set_volume(&self, volume: f32) {
        self.volume_bits
            .store(volume.clamp(0.0, MAX_VOLUME).to_bits(), Ordering::Release);
    }

    pub fn volume(&self) -> f32 {
        f32::from_bits(self.volume_bits.load(Ordering::Acquire))
    }

    pub fn set_music_gain(&self, gain: f32) {
        self.music_gain_bits
            .store(gain.clamp(0.0, 1.0).to_bits(), Ordering::Release);
    }

    pub fn music_gain(&self) -> f32 {
        f32::from_bits(self.music_gain_bits.load(Ordering::Acquire))
    }

    pub fn music_position_frames(&self) -> u64 {
        self.music_position.load(Ordering::Acquire) % self.music_frames as u64
    }

    pub fn loop_frames(&self) -> u64 {
        self.music_frames as u64
    }

    pub fn duck_gain(&self) -> f32 {
        f32::from_bits(self.duck_gain_bits.load(Ordering::Acquire))
    }

    pub fn recent_peak(&self) -> f32 {
        f32::from_bits(self.recent_peak_bits.load(Ordering::Acquire))
    }

    pub fn active_voices(&self) -> u32 {
        self.active_voices.load(Ordering::Acquire)
    }

    pub fn accepted_events(&self) -> u64 {
        self.accepted_events.load(Ordering::Relaxed)
    }

    pub fn played_events(&self) -> u64 {
        self.played_events.load(Ordering::Relaxed)
    }

    pub fn rate_limited_events(&self) -> u64 {
        self.rate_limited_events.load(Ordering::Relaxed)
    }

    pub fn dropped_events(&self) -> u64 {
        self.dropped_events.load(Ordering::Relaxed)
    }

    pub fn voice_steals(&self) -> u64 {
        self.voice_steals.load(Ordering::Relaxed)
    }

    pub fn events_last_second(&self) -> u32 {
        let mut rate = match self.rate.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        rate.count(Instant::now()) as u32
    }

    pub fn underruns(&self) -> u64 {
        self.underruns.load(Ordering::Relaxed)
    }

    pub fn inc_underrun(&self) {
        self.underruns.fetch_add(1, Ordering::Relaxed);
    }

    pub fn set_error(&self, stage: u8, hr: i32) {
        self.error_hr.store(hr, Ordering::Release);
        self.error_stage.store(stage, Ordering::Release);
    }

    pub fn error_description(&self) -> Option<String> {
        let stage = self.error_stage.load(Ordering::Acquire);
        if stage == ERR_STAGE_NONE {
            return None;
        }
        let hr = self.error_hr.load(Ordering::Acquire);
        Some(if hr != 0 {
            format!(
                "WASAPI {} failed (0x{:08X})",
                crate::playback::error_stage_name(stage),
                hr as u32
            )
        } else {
            format!(
                "WASAPI {} failed",
                crate::playback::error_stage_name(stage)
            )
        })
    }

    pub(crate) fn request_stop(&self) {
        self.stop_request.store(true, Ordering::Release);
    }

    pub(crate) fn stop_requested(&self) -> bool {
        self.stop_request.load(Ordering::Acquire)
    }

    /// Live streams run until stopped explicitly; they never finish by length.
    pub(crate) fn end_reached(&self) -> bool {
        false
    }

    /// Audio callback: fills `out` (interleaved 48 kHz stereo `f32`).
    ///
    /// Lock-free and allocation-free. Drains queued cue events into voices,
    /// loops the music buffer, applies side-chain ducking and soft saturation.
    pub(crate) fn fill(&self, state: &mut LiveRenderState, out: &mut [f32]) {
        debug_assert_eq!(out.len() % 2, 0, "stereo buffer length must be even");
        let frames_out = out.len() / 2;
        if frames_out == 0 {
            self.recent_peak_bits.store(0, Ordering::Release);
            return;
        }
        let stop_requested = self.stop_requested();
        let paused = self.is_paused();
        let target_gain = self.volume();
        let target_music_gain = self.music_gain();
        let gain_step = 1.0_f32 / (0.020 * OUTPUT_SAMPLE_RATE as f32);
        let gate_step = 1.0_f32 / DECLICK_FRAMES as f32;
        let duck_attack = (1.0 - LIVE_DUCK_GAIN) / (DUCK_ATTACK_SECONDS * OUTPUT_SAMPLE_RATE as f32);
        let duck_release = (1.0 - LIVE_DUCK_GAIN) / (DUCK_RELEASE_SECONDS * OUTPUT_SAMPLE_RATE as f32);
        let duck_hold_frames = (DUCK_HOLD_SECONDS * OUTPUT_SAMPLE_RATE as f32) as u32;

        // Start queued events only while audible (pause keeps them for resume).
        if !stop_requested && !paused {
            let tail = self.queue_tail.load(Ordering::Acquire);
            let head = self.queue_head.load(Ordering::Relaxed);
            let mut cursor = head;
            let mut started = 0usize;
            while cursor != tail && started < MAX_EVENTS_PER_BLOCK {
                let cue = self.queue[(cursor as usize) % LIVE_QUEUE_CAPACITY].load(Ordering::Relaxed);
                cursor = cursor.wrapping_add(1);
                started += 1;
                if (cue as usize) < self.cues.len() {
                    self.start_voice(state, cue as u16, 0);
                    self.played_events.fetch_add(1, Ordering::Relaxed);
                    state.duck_hold = duck_hold_frames;
                }
            }
            if cursor != head {
                self.queue_head.store(cursor, Ordering::Release);
            }
        }

        let target_gate = if stop_requested || paused { 0.0 } else { 1.0 };
        let mut gain = state.gain;
        let mut gate = state.gate;
        let mut duck = state.duck;
        let mut duck_hold = state.duck_hold;
        let mut music_pos = state.music_pos;
        let music_frames = self.music_frames;
        let music_samples = self.music.samples();
        let mut peak = 0.0_f32;
        let mut active_count = 0u32;

        for frame in 0..frames_out {
            let out_index = frame * 2;
            let silent_hold = (paused || stop_requested) && gate <= 0.0;
            if silent_hold {
                out[out_index] = 0.0;
                out[out_index + 1] = 0.0;
                continue;
            }
            if gain < target_gain {
                gain = (gain + gain_step).min(target_gain);
            } else if gain > target_gain {
                gain = (gain - gain_step).max(target_gain);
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
            // Ducking envelope.
            if duck_hold > 0 {
                duck_hold -= 1;
            }
            let duck_target = if duck_hold > 0 { LIVE_DUCK_GAIN } else { 1.0 };
            if duck < duck_target {
                duck = (duck + duck_attack).min(duck_target);
            } else if duck > duck_target {
                duck = (duck - duck_release).max(duck_target);
            }

            // Loop music.
            let mi = (music_pos as usize % music_frames) * 2;
            let mg = target_music_gain * duck;
            let mut left = music_samples[mi] * mg;
            let mut right = music_samples[mi + 1] * mg;
            music_pos += 1;
            if music_pos >= music_frames as u64 {
                music_pos = 0;
            }

            // Mix cue voices.
            let mut active = 0u32;
            for voice in state.voices.iter_mut() {
                if !voice.active {
                    continue;
                }
                let cue = &self.cues[voice.cue as usize];
                let ci = voice.pos as usize * 2;
                if ci + 1 >= cue.samples().len() {
                    voice.active = false;
                    continue;
                }
                active += 1;
                left += cue.samples()[ci] * VOICE_GAIN;
                right += cue.samples()[ci + 1] * VOICE_GAIN;
                voice.pos += 1;
                if voice.pos as usize >= cue.frames() {
                    voice.active = false;
                }
            }
            active_count = active;

            let scale = gain * gate;
            // Soft saturation keeps dense bursts bounded without hard clipping.
            let l = ((left * scale).tanh()).clamp(-1.0, 1.0);
            let r = ((right * scale).tanh()).clamp(-1.0, 1.0);
            let magnitude = l.abs().max(r.abs());
            if magnitude > peak {
                peak = magnitude;
            }
            out[out_index] = l;
            out[out_index + 1] = r;
        }

        state.gain = gain;
        state.gate = gate;
        state.duck = duck;
        state.duck_hold = duck_hold;
        state.music_pos = music_pos;
        self.music_position.store(music_pos, Ordering::Release);
        self.duck_gain_bits.store(duck.to_bits(), Ordering::Release);
        self.recent_peak_bits.store(peak.to_bits(), Ordering::Release);
        self.active_voices.store(active_count, Ordering::Release);
    }

    fn start_voice(&self, state: &mut LiveRenderState, cue: u16, pos: u32) {
        // Prefer a free voice.
        if let Some(voice) = state.voices.iter_mut().find(|voice| !voice.active) {
            state.serial += 1;
            voice.active = true;
            voice.cue = cue;
            voice.pos = pos;
            voice.serial = state.serial;
            return;
        }
        // All busy: steal the oldest voice.
        let mut oldest_idx = 0usize;
        let mut oldest_serial = u64::MAX;
        for (index, voice) in state.voices.iter().enumerate() {
            if voice.serial < oldest_serial {
                oldest_serial = voice.serial;
                oldest_idx = index;
            }
        }
        state.serial += 1;
        let voice = &mut state.voices[oldest_idx];
        voice.active = true;
        voice.cue = cue;
        voice.pos = pos;
        voice.serial = state.serial;
        self.voice_steals.fetch_add(1, Ordering::Relaxed);
    }
}

#[derive(Clone, Copy)]
struct LiveVoice {
    active: bool,
    cue: u16,
    pos: u32,
    serial: u64,
}

impl LiveVoice {
    const fn idle() -> Self {
        Self {
            active: false,
            cue: 0,
            pos: 0,
            serial: 0,
        }
    }
}

/// Per-output-thread render state (owned by the WASAPI callback thread).
pub(crate) struct LiveRenderState {
    voices: [LiveVoice; LIVE_MAX_VOICES],
    music_pos: u64,
    gate: f32,
    gain: f32,
    duck: f32,
    duck_hold: u32,
    serial: u64,
}

impl LiveRenderState {
    pub(crate) fn new(initial_gain: f32) -> Self {
        Self {
            voices: [LiveVoice::idle(); LIVE_MAX_VOICES],
            music_pos: 0,
            gate: 0.0,
            gain: initial_gain.clamp(0.0, MAX_VOLUME),
            duck: 1.0,
            duck_hold: 0,
            serial: 0,
        }
    }

    /// Renders audio offline through the live mixer (for tests/export checks).
    #[cfg(test)]
    pub(crate) fn render_offline(
        core: &LiveCore,
        state: &mut LiveRenderState,
        frames: usize,
    ) -> Vec<f32> {
        let mut out = vec![0.0_f32; frames * 2];
        core.fill(state, &mut out);
        out
    }
}

struct Session {
    output: WasapiOutput,
}

/// Continuous live game-audio player: looping music + event cues.
///
/// Construction never opens the audio device. The WASAPI stream opens lazily on
/// the first [`LivePlayer::play_event`] (or [`LivePlayer::start`]) and stays
/// open while the game runs; [`LivePlayer::stop`]/drop releases it.
pub struct LivePlayer {
    core: Arc<LiveCore>,
    session: Option<Session>,
    volume: f32,
    music_gain: f32,
    last_error: Option<String>,
}

impl LivePlayer {
    /// Creates a lazy live player from a 48 kHz stereo music loop and cue
    /// buffers (any rate/channels are converted to 48 kHz stereo up front).
    pub fn new(
        music: AudioBuffer,
        cues: Vec<AudioBuffer>,
        volume: f32,
        music_gain: f32,
    ) -> Result<Self> {
        if !volume.is_finite() || !(0.0..=MAX_VOLUME).contains(&volume) {
            return Err(AudioError::InvalidArgument(format!(
                "volume must be in 0.0..={MAX_VOLUME}, got {volume}"
            )));
        }
        if !music_gain.is_finite() || !(0.0..=1.0).contains(&music_gain) {
            return Err(AudioError::InvalidArgument(format!(
                "music gain must be in 0.0..=1.0, got {music_gain}"
            )));
        }
        let music = prepare_playback_buffer(music)?;
        let mut prepared_cues = Vec::with_capacity(cues.len());
        for cue in cues {
            if cue.is_empty() {
                return Err(AudioError::InvalidArgument("live cue is empty".into()));
            }
            prepared_cues.push(prepare_playback_buffer(cue)?);
        }
        let core = LiveCore::new(music, prepared_cues, volume, music_gain)?;
        Ok(Self {
            core,
            session: None,
            volume,
            music_gain,
            last_error: None,
        })
    }

    fn ensure_session(&mut self) -> Result<()> {
        if let Some(session) = &self.session {
            if !session.output.is_finished() {
                return Ok(());
            }
        }
        // Reap a dead/finished thread and retry once.
        if let Some(session) = self.session.take() {
            session.output.join();
            self.last_error = self.core.error_description();
        }
        self.core.stop_request.store(false, Ordering::Release);
        match WasapiOutput::start_live(Arc::clone(&self.core)) {
            Ok(output) => {
                self.session = Some(Session { output });
                self.last_error = None;
                Ok(())
            }
            Err(err) => {
                let message = match err {
                    AudioError::Output(message) => message,
                    other => other.to_string(),
                };
                self.last_error = Some(message.clone());
                Err(AudioError::Output(message))
            }
        }
    }

    /// Opens the output stream (lazily) so the music loop starts playing.
    pub fn start(&mut self) -> Result<()> {
        self.ensure_session()
    }

    /// Starts (if needed) and submits one cue index (0..cue_count).
    pub fn play_event(&mut self, cue_index: usize) -> Result<LiveEventOutcome> {
        if cue_index >= self.core.cue_count() {
            return Err(AudioError::InvalidArgument(format!(
                "live cue index {cue_index} out of range (0..{})",
                self.core.cue_count()
            )));
        }
        self.ensure_session()?;
        Ok(self.core.submit_event(cue_index))
    }

    /// Pause/unpause the live mix (music and voices freeze, output fades out).
    pub fn set_paused(&mut self, paused: bool) {
        self.core.set_paused(paused);
    }

    pub fn is_paused(&self) -> bool {
        self.core.is_paused()
    }

    /// Stops output, joins the audio thread and releases the device.
    pub fn stop(&mut self) {
        self.core.request_stop();
        if let Some(session) = self.session.take() {
            session.output.join();
        }
        self.last_error = None;
    }

    pub fn set_volume(&mut self, volume: f32) -> Result<()> {
        if !volume.is_finite() || !(0.0..=MAX_VOLUME).contains(&volume) {
            return Err(AudioError::InvalidArgument(format!(
                "volume must be in 0.0..={MAX_VOLUME}, got {volume}"
            )));
        }
        self.volume = volume;
        self.core.set_volume(volume);
        Ok(())
    }

    pub fn volume(&self) -> f32 {
        self.volume
    }

    pub fn set_music_gain(&mut self, gain: f32) -> Result<()> {
        if !gain.is_finite() || !(0.0..=1.0).contains(&gain) {
            return Err(AudioError::InvalidArgument(format!(
                "music gain must be in 0.0..=1.0, got {gain}"
            )));
        }
        self.music_gain = gain;
        self.core.set_music_gain(gain);
        Ok(())
    }

    pub fn music_gain(&self) -> f32 {
        self.music_gain
    }

    /// Current status snapshot without opening or closing the stream.
    pub fn status(&mut self) -> LiveStatus {
        let live_session = self
            .session
            .as_ref()
            .map_or(false, |session| !session.output.is_finished());
        if !live_session {
            if let Some(session) = self.session.take() {
                session.output.join();
                if self.last_error.is_none() {
                    self.last_error = self.core.error_description();
                }
            }
        }
        let loop_frames = self.core.loop_frames();
        let position_frames = self.core.music_position_frames();
        let state = if live_session {
            if self.core.is_paused() {
                PlaybackState::Paused
            } else {
                PlaybackState::Playing
            }
        } else if self.last_error.is_some() {
            PlaybackState::Error
        } else {
            PlaybackState::Idle
        };
        LiveStatus {
            state,
            position_seconds: position_frames as f64 / OUTPUT_SAMPLE_RATE as f64,
            loop_seconds: loop_frames as f64 / OUTPUT_SAMPLE_RATE as f64,
            volume: self.volume,
            music_gain: self.music_gain,
            duck_gain: self.core.duck_gain(),
            active_voices: if live_session {
                self.core.active_voices()
            } else {
                0
            },
            accepted_events: self.core.accepted_events(),
            played_events: self.core.played_events(),
            rate_limited_events: self.core.rate_limited_events(),
            dropped_events: self.core.dropped_events(),
            voice_steals: self.core.voice_steals(),
            events_last_second: self.core.events_last_second(),
            max_events_per_second: LIVE_MAX_EVENTS_PER_SECOND,
            max_voices: LIVE_MAX_VOICES as u32,
            recent_peak: self.core.recent_peak(),
            underruns: self.core.underruns(),
            last_error: self.last_error.clone().or_else(|| self.core.error_description()),
        }
    }
}

impl Drop for LivePlayer {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(rate: u32, secs: f32, freq: f32) -> AudioBuffer {
        let frames = (rate as f32 * secs) as usize;
        let mut samples = Vec::with_capacity(frames * 2);
        for i in 0..frames {
            let v = (2.0 * std::f32::consts::PI * freq * i as f32 / rate as f32).sin() * 0.5;
            samples.push(v);
            samples.push(v);
        }
        AudioBuffer::stereo(rate, samples).unwrap()
    }

    fn block_peak(samples: &[f32]) -> f32 {
        samples.iter().fold(0.0_f32, |acc, s| acc.max(s.abs()))
    }

    #[test]
    fn live_core_mixes_looping_music_and_events_offline() {
        let music = tone(OUTPUT_SAMPLE_RATE, 0.20, 220.0);
        let cue = tone(OUTPUT_SAMPLE_RATE, 0.05, 880.0);
        let core = LiveCore::new(music, vec![cue], 1.0, 0.6).unwrap();
        let mut state = LiveRenderState::new(1.0);
        // Prime the stream: 10 ms blocks, gate opens over 5 ms.
        let mut first = vec![0.0_f32; 480 * 2];
        core.fill(&mut state, &mut first);
        assert!(block_peak(&first) > 0.01, "music should be audible once started");
        // Let it run past the loop length and verify it keeps producing audio.
        let mut last_peak = 0.0_f32;
        for _ in 0..60 {
            core.fill(&mut state, &mut first);
            last_peak = block_peak(&first);
        }
        assert!(last_peak > 0.01, "music must keep looping after loop length");
        assert!(core.music_position_frames() < core.loop_frames());
        // Submit a cue: accepted, played by the callback, and music is ducked.
        assert_eq!(core.submit_event(0), LiveEventOutcome::Accepted);
        core.fill(&mut state, &mut first);
        assert!(core.played_events() >= 1);
        assert!(core.active_voices() >= 1);
        assert!(core.duck_gain() < 1.0, "music must duck while a cue is active");
        // After the cue and hold time, the duck releases back toward 1.0.
        for _ in 0..120 {
            core.fill(&mut state, &mut first);
        }
        assert_eq!(core.active_voices(), 0);
        assert!(core.duck_gain() > 0.98, "duck must release: {}", core.duck_gain());
    }

    #[test]
    fn live_core_accepts_128_events_per_second_and_limits_bursts() {
        let music = tone(OUTPUT_SAMPLE_RATE, 0.10, 220.0);
        let cue = tone(OUTPUT_SAMPLE_RATE, 0.03, 880.0);
        let core = LiveCore::new(music, vec![cue], 1.0, 0.5).unwrap();
        // A burst of 128 events is fully accepted.
        for i in 0..LIVE_MAX_EVENTS_PER_SECOND {
            assert_eq!(
                core.submit_event(0),
                LiveEventOutcome::Accepted,
                "event {i} must be accepted"
            );
        }
        // The next event in the same second is rate-limited.
        assert_eq!(core.submit_event(0), LiveEventOutcome::RateLimited);
        assert_eq!(core.rate_limited_events(), 1);
        // Drain through the callback: all 128 events are played (voices steal).
        let mut state = LiveRenderState::new(1.0);
        let mut block = vec![0.0_f32; 480 * 2];
        for _ in 0..32 {
            core.fill(&mut state, &mut block);
        }
        assert_eq!(core.played_events(), LIVE_MAX_EVENTS_PER_SECOND as u64);
        assert!(core.voice_steals() > 0, "32 voices cannot hold 128 simultaneous cues");
        // The queue is drained; after 1.1 s the window accepts new events again.
        std::thread::sleep(Duration::from_millis(1100));
        assert_eq!(core.submit_event(0), LiveEventOutcome::Accepted);
    }

    #[test]
    fn live_core_pause_freezes_and_resume_continues() {
        let music = tone(OUTPUT_SAMPLE_RATE, 0.50, 330.0);
        let core = LiveCore::new(music, vec![tone(OUTPUT_SAMPLE_RATE, 0.05, 999.0)], 1.0, 0.6).unwrap();
        let mut state = LiveRenderState::new(1.0);
        let mut block = vec![0.0_f32; 480 * 2];
        core.fill(&mut state, &mut block);
        core.fill(&mut state, &mut block);
        core.set_paused(true);
        for _ in 0..10 {
            core.fill(&mut state, &mut block);
        }
        assert!(block_peak(&block) == 0.0, "paused output must be silent");
        let pos = core.music_position_frames();
        core.fill(&mut state, &mut block);
        assert_eq!(core.music_position_frames(), pos, "paused position must hold");
        core.set_paused(false);
        for _ in 0..4 {
            core.fill(&mut state, &mut block);
        }
        assert!(block_peak(&block) > 0.01, "resume must restore audio");
        assert_ne!(core.music_position_frames(), pos);
    }
}
