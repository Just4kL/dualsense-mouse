//! Tempo Reader: streaming/offline BPM, beat/bar phase, key, energy and groove
//! estimation from arbitrary PCM audio (0.2.13-beta.3 / `docs/TEMPO-READER.md`).
//!
//! The reader is deterministic, dependency-free and allocation-bounded in
//! streaming mode. It turns an already-provided [`AudioBuffer`] (or interleaved
//! `f32` chunks) into a [`TempoReading`] that can drive tempo-locked generation
//! ([`crate::music`]) without knowing anything about the source.
//!
//! Pipeline:
//! 1. Hann-windowed FFT (1024 frames, ~10 ms hop) → positive log spectral flux,
//!    low-band flux, per-frame chroma, RMS and spectral centroid;
//! 2. rolling tempo window (default 6 s) → normalised autocorrelation,
//!    fundamental-period peak picking with half/double harmonic scoring and
//!    parabolic/fine BPM refinement (0.02 BPM grid);
//! 3. phase histogram over the beat period → `beat_phase` / `next_beat_ms`
//!    (4/4 bar phase derived from accent histogram / beat index);
//! 4. rolling key window (default 12 s) → chroma + Krumhansl major/minor
//!    correlation (`KeyReading` with confidence and margin);
//! 5. FSM `Unstable → Tracking → Locked` with confidence thresholds and
//!    stability hysteresis; silence/noise stay `Unstable`.
//!
//! Key estimation reuses [`crate::learn::StyleMode`] and the Krumhansl
//! templates; streaming memory is bounded by the configured windows.

use std::collections::VecDeque;

use crate::buffer::AudioBuffer;
use crate::error::{AudioError, Result};
use crate::fft::fft_radix2;
use crate::learn::{StyleCard, StyleMode, PITCH_CLASS_NAMES};
use crate::song::SongMode;

/// Schema id of [`TempoReading::to_json`].
pub const TEMPO_READING_SCHEMA: &str = "dsm.audio.tempo.v1";
/// Lowest supported tempo estimate.
pub const MIN_TEMPO_BPM: f32 = 40.0;
/// Highest supported tempo estimate.
pub const MAX_TEMPO_BPM: f32 = 240.0;
/// Lowest supported sample rate.
pub const MIN_TEMPO_SAMPLE_RATE: u32 = 8_000;
/// Highest supported sample rate.
pub const MAX_TEMPO_SAMPLE_RATE: u32 = 192_000;
/// Default tempo analysis window (6 s).
pub const DEFAULT_TEMPO_WINDOW_MS: u32 = 6_000;
/// Default key/chroma analysis window (12 s).
pub const DEFAULT_KEY_WINDOW_MS: u32 = 12_000;
/// Default tempo update interval (250 ms).
pub const DEFAULT_TEMPO_UPDATE_MS: u32 = 250;
/// Default key update interval (1 s).
pub const DEFAULT_KEY_UPDATE_MS: u32 = 1_000;

const MAJOR_TEMPLATE: [f64; 12] = [6.35, 2.23, 3.48, 2.33, 4.38, 4.09, 2.52, 5.19, 2.39, 3.66, 2.29, 2.88];
const MINOR_TEMPLATE: [f64; 12] = [6.33, 2.68, 3.52, 5.38, 2.60, 3.53, 2.54, 4.75, 3.98, 2.69, 3.34, 3.17];

/// Tempo lock state of the streaming FSM.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TempoLock {
    /// Not enough evidence (silence, noise, short clip or unstable tempo).
    Unstable,
    /// A plausible tempo is being followed, not yet locked.
    Tracking,
    /// Stable tempo (within ±1.5 BPM) and high confidence.
    Locked,
}

impl TempoLock {
    pub const fn id(self) -> &'static str {
        match self {
            Self::Unstable => "unstable",
            Self::Tracking => "tracking",
            Self::Locked => "locked",
        }
    }
}

/// One alternative tempo candidate (half/double or second autocorrelation peak).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TempoCandidate {
    pub bpm: f32,
    pub confidence: f32,
}

/// Key/mode reading from the chroma window.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct KeyReading {
    /// Tonic pitch class `0..=11` (C = 0).
    pub tonic: u8,
    /// Major/minor classification.
    pub mode: StyleMode,
    /// Song-mode hint (`Ionian` for major, `Aeolian` for minor).
    pub mode_hint: Option<SongMode>,
    /// Template correlation confidence `0..=1`.
    pub confidence: f32,
    /// Correlation margin over the runner-up key `0..=2`.
    pub margin: f32,
}

/// Rhythmic feel extracted from the onset envelope.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Groove {
    /// Off-beat 8th position in beat units (`0.5` straight, `~0.67` swung).
    pub swing: f32,
    /// Share of onset energy on syncopated 16th positions `0..=1`.
    pub syncopation: f32,
    /// Relative accent strength of beats 2/4 vs 1/3 `0..=1`.
    pub backbeat: f32,
    /// Phase-histogram clarity `0..=1`.
    pub pulse_clarity: f32,
    /// Onset density normalised `0..=1`.
    pub density: f32,
    /// Meter (P0: always 4/4).
    pub meter: u8,
}

/// Complete musical reading of the analysed audio window.
#[derive(Clone, Debug, PartialEq)]
pub struct TempoReading {
    pub sample_rate: u32,
    /// Total input frames consumed by the reader (stream timestamp).
    pub stamp_frames: u64,
    /// Duration of the tempo (flux) window used, ms.
    pub window_ms: f32,
    /// Reported algorithm latency, ms.
    pub latency_ms: f32,
    /// Smoothed/final BPM in `40..=240` (fractional).
    pub bpm: f32,
    /// Raw fundamental-period estimate in `40..=240` (fractional).
    pub bpm_raw: f32,
    /// Top three candidate tempi, best first.
    pub candidates: [TempoCandidate; 3],
    /// Tempo confidence `0..=1`.
    pub confidence: f32,
    /// Lock state.
    pub lock: TempoLock,
    /// `60000 / bpm`, ms.
    pub beat_period_ms: f32,
    /// Position inside the current beat at `stamp_frames` (`0` = on beat).
    pub beat_phase: f32,
    /// Position inside the 4/4 bar at `stamp_frames` (`0` = downbeat).
    pub bar_phase: f32,
    pub beat_index: u64,
    pub bar_index: u64,
    pub phase_confidence: f32,
    pub bar_confidence: f32,
    /// Milliseconds until the next beat from `stamp_frames`.
    pub next_beat_ms: f32,
    /// Milliseconds until the next bar (downbeat) from `stamp_frames`.
    pub next_bar_ms: f32,
    pub key: KeyReading,
    pub chroma: [f32; 12],
    pub energy: f32,
    pub brightness: f32,
    pub dynamic_range: f32,
    pub build_index: f32,
    pub onset_density: f32,
    pub groove: Groove,
}

impl TempoReading {
    /// Converts the reading into a validated [`StyleCard`] for conditioning the
    /// song engine (BPM/tonic/mode/energy/brightness/density/chroma).
    pub fn to_style_card(&self, id: &str, title: &str) -> Result<StyleCard> {
        let bpm = (self.bpm.round() as i32).clamp(crate::learn::MIN_LEARNED_BPM as i32, crate::learn::MAX_LEARNED_BPM as i32) as u16;
        let mut candidates: Vec<u16> = Vec::new();
        for c in self.candidates.iter() {
            let v = (c.bpm.round() as i32).clamp(crate::learn::MIN_LEARNED_BPM as i32, crate::learn::MAX_LEARNED_BPM as i32) as u16;
            if !candidates.contains(&v) {
                candidates.push(v);
            }
        }
        if candidates.is_empty() {
            candidates.push(bpm);
        }
        let mut chroma = self.chroma;
        let cmax = chroma.iter().cloned().fold(0.0_f32, f32::max);
        if cmax > 1e-9 {
            for v in &mut chroma {
                *v = (*v / cmax).clamp(0.0, 1.0);
            }
        }
        let energy = self.energy.clamp(0.0, 1.0);
        let build = self.build_index.clamp(-1.0, 1.0);
        let mut curve = [0.0_f32; 8];
        for (i, slot) in curve.iter_mut().enumerate() {
            let x = i as f32 / 7.0 - 0.5;
            *slot = (energy + build * x * 0.5).clamp(0.0, 1.0);
        }
        let key_name = format!("{} {}", PITCH_CLASS_NAMES[(self.key.tonic as usize) % 12], self.key.mode.label_ru());
        let card = StyleCard {
            id: id.chars().take(32).collect(),
            title: title.chars().take(120).collect(),
            duration_seconds: (self.window_ms / 1000.0).max(0.0),
            bpm,
            tempo_confidence: self.confidence.clamp(0.0, 1.0),
            tempo_candidates: candidates,
            tonic: self.key.tonic % 12,
            mode: self.key.mode,
            key_name,
            chroma,
            brightness: self.brightness.clamp(0.0, 1.0),
            energy,
            dynamic_range: self.dynamic_range.clamp(0.0, 1.0),
            build_index: build,
            onset_density: self.onset_density.clamp(0.0, 64.0),
            intensity_curve: curve,
        };
        card.validate()?;
        Ok(card)
    }

    /// Stable JSON representation (`dsm.audio.tempo.v1`, hand-written to keep
    /// the core dependency-free).
    pub fn to_json(&self) -> String {
        let num = |v: f32, digits: usize| -> String {
            let factor = 10_f32.powi(digits as i32);
            let r = (v * factor).round() / factor;
            if r == 0.0 { "0".to_string() } else { format!("{r}") }
        };
        let chroma = self.chroma.iter().map(|v| num(*v, 4)).collect::<Vec<_>>().join(",");
        let cands = self.candidates.iter().map(|c| format!("{{\"bpm\":{},\"confidence\":{}}}", num(c.bpm, 2), num(c.confidence, 4))).collect::<Vec<_>>().join(",");
        let mode_hint = match self.key.mode_hint {
            Some(m) => format!("\"{}\"", m.id()),
            None => "null".to_string(),
        };
        format!(
            "{{\"schema\":\"{TEMPO_READING_SCHEMA}\",\"sample_rate\":{},\"stamp_frames\":{},\"window_ms\":{},\"latency_ms\":{},\"bpm\":{},\"bpm_raw\":{},\"candidates\":[{}],\"confidence\":{},\"lock\":\"{}\",\"beat_period_ms\":{},\"beat_phase\":{},\"bar_phase\":{},\"beat_index\":{},\"bar_index\":{},\"phase_confidence\":{},\"bar_confidence\":{},\"next_beat_ms\":{},\"next_bar_ms\":{},\"key\":{{\"tonic\":{},\"mode\":\"{}\",\"mode_hint\":{},\"confidence\":{},\"margin\":{}}},\"chroma\":[{}],\"energy\":{},\"brightness\":{},\"dynamic_range\":{},\"build_index\":{},\"onset_density\":{},\"groove\":{{\"swing\":{},\"syncopation\":{},\"backbeat\":{},\"pulse_clarity\":{},\"density\":{},\"meter\":{}}}}}",
            self.sample_rate,
            self.stamp_frames,
            num(self.window_ms, 1),
            num(self.latency_ms, 1),
            num(self.bpm, 3),
            num(self.bpm_raw, 3),
            cands,
            num(self.confidence, 4),
            self.lock.id(),
            num(self.beat_period_ms, 3),
            num(self.beat_phase, 5),
            num(self.bar_phase, 5),
            self.beat_index,
            self.bar_index,
            num(self.phase_confidence, 4),
            num(self.bar_confidence, 4),
            num(self.next_beat_ms, 2),
            num(self.next_bar_ms, 2),
            self.key.tonic,
            self.key.mode.id(),
            mode_hint,
            num(self.key.confidence, 4),
            num(self.key.margin, 4),
            chroma,
            num(self.energy, 4),
            num(self.brightness, 4),
            num(self.dynamic_range, 4),
            num(self.build_index, 4),
            num(self.onset_density, 3),
            num(self.groove.swing, 4),
            num(self.groove.syncopation, 4),
            num(self.groove.backbeat, 4),
            num(self.groove.pulse_clarity, 4),
            num(self.groove.density, 4),
            self.groove.meter
        )
    }

    /// Beat/bar phase at `stamp_frames + delta_ms` (e.g. for scheduling a
    /// downbeat-aligned layer start or a transition).
    pub fn phase_at(&self, delta_ms: f32) -> (f32, f32) {
        let period = self.beat_period_ms.max(1.0);
        let beat = (self.beat_phase + delta_ms / period).rem_euclid(1.0);
        let bar = (self.bar_phase + delta_ms / (period * 4.0)).rem_euclid(1.0);
        (beat, bar)
    }
}

/// Configuration for [`TempoReader`] and [`analyze_music`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TempoReaderConfig {
    pub sample_rate: u32,
    pub frame_size: usize,
    pub hop_size: usize,
    pub tempo_window_ms: u32,
    pub key_window_ms: u32,
    pub tempo_update_ms: u32,
    pub key_update_ms: u32,
    pub min_bpm: f32,
    pub max_bpm: f32,
    pub bpm_prior: f32,
    pub latency_ms: f32,
}

impl Default for TempoReaderConfig {
    fn default() -> Self {
        Self {
            sample_rate: 48_000,
            frame_size: 1024,
            hop_size: 480,
            tempo_window_ms: DEFAULT_TEMPO_WINDOW_MS,
            key_window_ms: DEFAULT_KEY_WINDOW_MS,
            tempo_update_ms: DEFAULT_TEMPO_UPDATE_MS,
            key_update_ms: DEFAULT_KEY_UPDATE_MS,
            min_bpm: MIN_TEMPO_BPM,
            max_bpm: MAX_TEMPO_BPM,
            bpm_prior: 120.0,
            latency_ms: 0.0,
        }
    }
}

impl TempoReaderConfig {
    /// Default configuration for a sample rate (10 ms hop, 1024-frame window).
    pub fn for_rate(sample_rate: u32) -> Self {
        let hop = ((sample_rate as f64 * 0.010).round() as usize).clamp(64, 1024);
        Self { sample_rate, hop_size: hop, ..Self::default() }
    }

    /// Validates all fields before allocation.
    pub fn validate(&self) -> Result<()> {
        if !(MIN_TEMPO_SAMPLE_RATE..=MAX_TEMPO_SAMPLE_RATE).contains(&self.sample_rate) {
            return Err(AudioError::InvalidArgument(format!(
                "tempo sample rate {} must be in {MIN_TEMPO_SAMPLE_RATE}..={MAX_TEMPO_SAMPLE_RATE} Hz",
                self.sample_rate
            )));
        }
        if self.frame_size < 256 || self.frame_size > 4096 || !self.frame_size.is_power_of_two() {
            return Err(AudioError::InvalidArgument(format!(
                "tempo frame_size {} must be a power of two in 256..=4096",
                self.frame_size
            )));
        }
        if self.hop_size == 0 || self.hop_size > self.frame_size {
            return Err(AudioError::InvalidArgument(format!(
                "tempo hop_size {} must be in 1..={}",
                self.hop_size, self.frame_size
            )));
        }
        if self.tempo_window_ms < 1_500 || self.tempo_window_ms > 20_000 {
            return Err(AudioError::InvalidArgument("tempo_window_ms must be in 1500..=20000".into()));
        }
        if self.key_window_ms < 2_000 || self.key_window_ms > 30_000 {
            return Err(AudioError::InvalidArgument("key_window_ms must be in 2000..=30000".into()));
        }
        if self.tempo_update_ms < 50 || self.tempo_update_ms > 2_000 {
            return Err(AudioError::InvalidArgument("tempo_update_ms must be in 50..=2000".into()));
        }
        if self.key_update_ms < self.tempo_update_ms || self.key_update_ms > 5_000 {
            return Err(AudioError::InvalidArgument("key_update_ms must be in tempo_update_ms..=5000".into()));
        }
        if !self.min_bpm.is_finite() || !self.max_bpm.is_finite()
            || self.min_bpm < MIN_TEMPO_BPM || self.max_bpm > MAX_TEMPO_BPM || self.min_bpm >= self.max_bpm
        {
            return Err(AudioError::InvalidArgument(format!(
                "tempo range {}..{} must be inside {MIN_TEMPO_BPM}..={MAX_TEMPO_BPM} and min < max",
                self.min_bpm, self.max_bpm
            )));
        }
        if !self.bpm_prior.is_finite() || self.bpm_prior <= 0.0 || !self.latency_ms.is_finite() || self.latency_ms < 0.0 {
            return Err(AudioError::InvalidArgument("tempo prior/latency must be finite and non-negative".into()));
        }
        Ok(())
    }
}

/// Offline analysis result.
#[derive(Clone, Debug, PartialEq)]
pub struct MusicAnalysis {
    /// Complete tempo/phase/key/groove reading.
    pub reading: TempoReading,
    /// Style card conditioned on the reading (for the song engine / UI).
    pub card: StyleCard,
    /// Analyzed audio duration, seconds.
    pub duration_seconds: f32,
}

/// Streaming tempo tracker with pre-allocated bounded windows.
#[derive(Clone, Debug)]
pub struct TempoReader {
    cfg: TempoReaderConfig,
    window: Vec<f64>,
    pending: Vec<f32>,
    prev_mag: Vec<f64>,
    flux_ring: VecDeque<f32>,
    low_ring: VecDeque<f32>,
    onset_ring: VecDeque<f32>,
    rms_ring: VecDeque<f32>,
    centroid_ring: VecDeque<f32>,
    chroma_ring: VecDeque<[f32; 12]>,
    history: VecDeque<f32>,
    chroma_win: usize,
    chroma_ring_cap: usize,
    frame_count: u64,
    pushed_frames: u64,
    next_tempo_update_frame: u64,
    tempo_update_hops: u64,
    tempo_cap: usize,
    key_cap: usize,
    // FSM state.
    lock: TempoLock,
    stable_bpm: f32,
    stable_since_frame: u64,
    pending_bpm: f32,
    pending_since_frame: u64,
    last_reading: Option<TempoReading>,
}

impl TempoReader {
    /// Allocates a reader and all bounded ring buffers.
    pub fn new(cfg: TempoReaderConfig) -> Result<Self> {
        cfg.validate()?;
        let frame_rate = cfg.sample_rate as f64 / cfg.hop_size as f64;
        let tempo_cap = ((cfg.tempo_window_ms as f64 / 1000.0) * frame_rate).ceil() as usize + 1;
        let key_cap = ((cfg.key_window_ms as f64 / 1000.0) * frame_rate).ceil() as usize + 1;
        let tempo_update_hops = ((cfg.tempo_update_ms as f64 / 1000.0) * frame_rate).round().max(1.0) as u64;
        // Long-window chroma: ~170 ms Hann window (8192 at 48 kHz) resolves
        // adjacent semitones; a snapshot is taken per tempo update (4 Hz).
        let chroma_win = ((cfg.sample_rate as f64 * 0.17).round() as usize).next_power_of_two().clamp(2048, 16384);
        let chroma_ring_cap = ((cfg.key_window_ms as f64 / cfg.tempo_update_ms.max(1) as f64).ceil() as usize).max(4) + 2;
        let window: Vec<f64> = (0..cfg.frame_size)
            .map(|i| 0.5 - 0.5 * ((2.0 * std::f64::consts::PI * i as f64) / cfg.frame_size as f64).cos())
            .collect();
        Ok(Self {
            cfg,
            window,
            pending: Vec::with_capacity(cfg.frame_size * 2 + cfg.hop_size),
            prev_mag: vec![0.0; (cfg.frame_size * 2).max(2048) / 2 + 1],
            flux_ring: VecDeque::with_capacity(tempo_cap),
            low_ring: VecDeque::with_capacity(tempo_cap),
            onset_ring: VecDeque::with_capacity(tempo_cap),
            rms_ring: VecDeque::with_capacity(key_cap),
            centroid_ring: VecDeque::with_capacity(key_cap),
            chroma_ring: VecDeque::with_capacity(chroma_ring_cap),
            history: VecDeque::with_capacity(chroma_win + cfg.hop_size),
            chroma_win,
            chroma_ring_cap,
            key_cap,
            tempo_cap,
            frame_count: 0,
            pushed_frames: 0,
            next_tempo_update_frame: tempo_update_hops,
            tempo_update_hops,
            lock: TempoLock::Unstable,
            stable_bpm: 0.0,
            stable_since_frame: 0,
            pending_bpm: 0.0,
            pending_since_frame: 0,
            last_reading: None,
        })
    }

    /// Latest emitted reading.
    pub fn latest(&self) -> Option<TempoReading> {
        self.last_reading.clone()
    }

    /// Clears all buffers and FSM state (same configuration).
    pub fn reset(&mut self) {
        self.pending.clear();
        self.prev_mag.fill(0.0);
        self.flux_ring.clear();
        self.low_ring.clear();
        self.onset_ring.clear();
        self.rms_ring.clear();
        self.centroid_ring.clear();
        self.chroma_ring.clear();
        self.history.clear();
        self.frame_count = 0;
        self.pushed_frames = 0;
        self.next_tempo_update_frame = self.tempo_update_hops;
        self.lock = TempoLock::Unstable;
        self.stable_bpm = 0.0;
        self.stable_since_frame = 0;
        self.pending_bpm = 0.0;
        self.pending_since_frame = 0;
        self.last_reading = None;
    }

    /// Pushes interleaved `f32` samples (`channels` = 1 or 2; mono mix is
    /// used). Returns a new reading when an update boundary is crossed.
    pub fn push(&mut self, interleaved: &[f32], channels: u16) -> Option<TempoReading> {
        if interleaved.is_empty() || channels == 0 {
            return None;
        }
        let ch = channels as usize;
        let frames = interleaved.len() / ch;
        if frames == 0 {
            return None;
        }
        self.pushed_frames += frames as u64;
        if ch == 1 {
            self.pending.extend_from_slice(&interleaved[..frames]);
        } else if ch == 2 {
            self.pending.reserve(frames);
            for pair in interleaved[..frames * 2].chunks_exact(2) {
                self.pending.push(0.5 * (pair[0] + pair[1]));
            }
        } else {
            self.pending.reserve(frames);
            for frame in interleaved[..frames * ch].chunks_exact(ch) {
                let sum: f32 = frame.iter().sum();
                self.pending.push(sum / ch as f32);
            }
        }
        let mut returned = None;
        while self.pending.len() >= self.cfg.frame_size {
            self.process_frame();
            self.pending.drain(..self.cfg.hop_size);
            if self.frame_count >= self.next_tempo_update_frame {
                while self.next_tempo_update_frame <= self.frame_count {
                    self.next_tempo_update_frame += self.tempo_update_hops;
                }
                let snap = self.chroma_snapshot();
                if self.chroma_ring.len() >= self.chroma_ring_cap {
                    self.chroma_ring.pop_front();
                }
                self.chroma_ring.push_back(snap);
                if let Some(reading) = self.compute_reading(true) {
                    self.last_reading = Some(reading.clone());
                    returned = Some(reading);
                }
            }
        }
        returned
    }

    /// Forces a reading at the current state (e.g. end of an offline buffer).
    pub fn flush(&mut self) -> Option<TempoReading> {
        if self.chroma_ring.is_empty() && !self.history.is_empty() {
            let snap = self.chroma_snapshot();
            self.chroma_ring.push_back(snap);
        }
        if let Some(reading) = self.compute_reading(true) {
            self.last_reading = Some(reading.clone());
            self.next_tempo_update_frame = self.frame_count + self.tempo_update_hops;
            return Some(reading);
        }
        None
    }

    fn process_frame(&mut self) {
        let n = self.cfg.frame_size;
        let nfft = (n * 2).max(2048).min(8192);
        let half = nfft / 2;
        let sr = self.cfg.sample_rate as f64;
        let mut re = vec![0.0_f64; nfft];
        let mut im = vec![0.0_f64; nfft];
        let mut rms_sum = 0.0_f64;
        for i in 0..n {
            let s = self.pending.get(i).copied().unwrap_or(0.0);
            rms_sum += (s as f64) * (s as f64);
            re[i] = (s as f64) * self.window[i];
        }
        // Feed the long chroma history ring with the newly arriving samples:
        // the first frame contributes the whole window, later frames only the
        // last `hop_size` samples of the current window.
        let hist_start = if self.frame_count == 0 { 0 } else { n.saturating_sub(self.cfg.hop_size) };
        for i in hist_start..n {
            if self.history.len() >= self.chroma_win {
                self.history.pop_front();
            }
            self.history.push_back(self.pending.get(i).copied().unwrap_or(0.0));
        }
        let rms = (rms_sum / n as f64).sqrt();
        fft_radix2(&mut re, &mut im);
        let bin_hz = sr / nfft as f64;
        if self.prev_mag.len() != half + 1 {
            self.prev_mag = vec![0.0; half + 1];
        }
        let mut mags = vec![0.0_f64; half + 1];
        let mut flux = 0.0_f64;
        let mut low_flux = 0.0_f64;
        let mut centroid_num = 0.0_f64;
        let mut centroid_den = 0.0_f64;
        for k in 1..=half {
            let mag = (re[k] * re[k] + im[k] * im[k]).sqrt();
            mags[k] = mag;
            let lm = (1.0 + 8.0 * mag).ln();
            let prev_lm = (1.0 + 8.0 * self.prev_mag[k]).ln();
            let d = (lm - prev_lm).max(0.0);
            flux += d;
            let f = k as f64 * bin_hz;
            if f < 250.0 {
                low_flux += d;
            }
            let power = mag * mag;
            centroid_num += f * power;
            centroid_den += power;
        }
        self.prev_mag = mags;
        // Normalise flux by bin count so values stay in a stable 0..~10 range;
        // onset_strength keeps the historical 0..1 scale.
        let bins = half as f64;
        let flux_n = (flux / bins) as f32;
        let low_n = (low_flux / bins) as f32;
        let onset = (flux / bins * 8.0).clamp(0.0, 1.0) as f32;
        let centroid = if centroid_den > 1e-12 { (centroid_num / centroid_den) as f32 } else { 0.0 };
        push_ring(&mut self.flux_ring, flux_n, self.tempo_cap);
        push_ring(&mut self.low_ring, low_n, self.tempo_cap);
        push_ring(&mut self.onset_ring, onset, self.tempo_cap);
        push_ring(&mut self.rms_ring, rms as f32, self.key_cap);
        push_ring(&mut self.centroid_ring, centroid, self.key_cap);
        self.frame_count += 1;
    }

    /// Long-window chroma snapshot (~170 ms Hann window, local spectral peaks
    /// with parabolic frequency refinement). Called once per tempo update.
    fn chroma_snapshot(&self) -> [f32; 12] {
        let win = self.chroma_win;
        let m = self.history.len().min(win);
        if m < 256 {
            return [0.0; 12];
        }
        let sr = self.cfg.sample_rate as f64;
        let mut re = vec![0.0_f64; win];
        let mut im = vec![0.0_f64; win];
        let denom = (m - 1).max(1) as f64;
        for i in 0..m {
            let w = 0.5 - 0.5 * ((2.0 * std::f64::consts::PI * i as f64) / denom).cos();
            re[i] = self.history[i] as f64 * w;
        }
        fft_radix2(&mut re, &mut im);
        let half = win / 2;
        let bin_hz = sr / win as f64;
        let k_lo = ((55.0 / bin_hz).floor() as usize).max(2);
        let k_hi = ((2_000.0 / bin_hz).ceil() as usize).min(half.saturating_sub(1));
        let mut chroma = [0.0_f64; 12];
        for k in k_lo..=k_hi {
            let mag = |kk: usize| (re[kk] * re[kk] + im[kk] * im[kk]).sqrt();
            let c = mag(k);
            if c <= 0.0 {
                continue;
            }
            let l = mag(k - 1);
            let r = mag(k + 1);
            if c >= l && c >= r {
                let den = l - 2.0 * c + r;
                let delta = if den.abs() > 1e-15 { (0.5 * (l - r) / den).clamp(-0.5, 0.5) } else { 0.0 };
                let f = (k as f64 + delta) * bin_hz;
                if (55.0..=2_000.0).contains(&f) {
                    let midi = 69.0 + 12.0 * (f / 440.0).log2();
                    let pc = (midi.round() as i64).rem_euclid(12) as usize;
                    chroma[pc] += c * c;
                }
            }
        }
        let max = chroma.iter().cloned().fold(0.0_f64, f64::max);
        if max <= 1e-12 {
            return [0.0; 12];
        }
        std::array::from_fn(|i| (chroma[i] / max) as f32)
    }

    fn compute_reading(&mut self, update_fsm: bool) -> Option<TempoReading> {
        let flux_len = self.flux_ring.len();
        if flux_len < 8 {
            return None;
        }
        let flux: Vec<f32> = self.flux_ring.iter().copied().collect();
        let low: Vec<f32> = self.low_ring.iter().copied().collect();
        let onset: Vec<f32> = self.onset_ring.iter().copied().collect();
        let rms: Vec<f32> = self.rms_ring.iter().copied().collect();
        let centroid: Vec<f32> = self.centroid_ring.iter().copied().collect();
        let chroma_frames: Vec<[f32; 12]> = self.chroma_ring.iter().copied().collect();
        let sr = self.cfg.sample_rate as f64;
        let hop_s = self.cfg.hop_size as f64 / sr;
        let frame_rate = 1.0 / hop_s;
        let hop_ms = hop_s * 1000.0;
        let n = self.frame_count;
        let window_ms = (flux_len as f64 - 1.0).max(1.0) * hop_ms;
        let first_frame = n.saturating_sub(flux_len as u64);
        let last_center_frame = (n.saturating_sub(1)) * self.cfg.hop_size as u64 + (self.cfg.frame_size / 2) as u64;
        // Reading timestamp = centre of the latest analysis frame. This is
        // independent of how input was chunked (a push may already contain
        // samples beyond the processed window).
        let stamp_time_s = last_center_frame as f64 / sr;
        let last_center_s = stamp_time_s;
        // Fault/quality gates: silence or DC only.
        let mean_flux = flux.iter().map(|&v| v as f64).sum::<f64>() / flux_len as f64;
        let flux_var = flux.iter().map(|&v| (v as f64 - mean_flux).powi(2)).sum::<f64>() / flux_len as f64;
        let has_signal = rms.iter().cloned().fold(0.0_f32, f32::max) > 1e-4 && flux_var.sqrt() > 1e-6;

        let (bpm_raw, confidence, candidates, anchor_phase, phase_conf, est_ok) = if has_signal {
            estimate_tempo(&flux, frame_rate, &self.cfg)
        } else {
            (self.cfg.bpm_prior, 0.0, empty_candidates(self.cfg.bpm_prior), 0.5, 0.0, false)
        };
        let bpm_raw = if est_ok { bpm_raw.clamp(self.cfg.min_bpm, self.cfg.max_bpm) } else { self.cfg.bpm_prior };

        // FSM lock state. Stability is measured in frames (time), so it is
        // independent of push chunking.
        let min_frames = ((frame_rate * 0.75) as u64).max(16);
        let frames_total = n;
        if update_fsm {
            if !est_ok || confidence < 0.35 || frames_total < min_frames {
                self.lock = TempoLock::Unstable;
                self.stable_bpm = 0.0;
                self.pending_bpm = 0.0;
            } else {
                match self.lock {
                    TempoLock::Unstable => {
                        if self.stable_bpm <= 0.0 || (bpm_raw - self.stable_bpm).abs() > 1.5 {
                            self.stable_bpm = bpm_raw;
                            self.stable_since_frame = frames_total;
                        }
                        self.lock = TempoLock::Tracking;
                    }
                    TempoLock::Tracking => {
                        if (bpm_raw - self.stable_bpm).abs() > 2.5 {
                            // Big jump: restart stability window.
                            self.stable_bpm = bpm_raw;
                            self.stable_since_frame = frames_total;
                        } else if (bpm_raw - self.stable_bpm).abs() <= 1.5 {
                            self.stable_bpm = 0.8 * self.stable_bpm + 0.2 * bpm_raw;
                        }
                        let stable_frames = frames_total.saturating_sub(self.stable_since_frame) as f64 / frame_rate;
                        if stable_frames >= 1.0 && confidence >= 0.55 {
                            self.lock = TempoLock::Locked;
                        }
                    }
                    TempoLock::Locked => {
                        if (bpm_raw - self.stable_bpm).abs() > 3.0 {
                            // Tempo changed: re-track; require stability again.
                            self.lock = TempoLock::Tracking;
                            self.stable_bpm = bpm_raw;
                            self.stable_since_frame = frames_total;
                            self.pending_bpm = 0.0;
                        } else {
                            self.stable_bpm = 0.92 * self.stable_bpm + 0.08 * bpm_raw;
                        }
                    }
                }
            }
        }
        let bpm = if self.lock == TempoLock::Unstable { bpm_raw } else if self.stable_bpm > 0.0 && est_ok { self.stable_bpm } else { bpm_raw };
        let bpm = if bpm.is_finite() { bpm.clamp(self.cfg.min_bpm, self.cfg.max_bpm) } else { self.cfg.bpm_prior };
        let beat_period_ms = 60_000.0 / bpm.max(1.0);
        // `anchor_phase` is the offset (in beats) from the last flux frame
        // centre to the next beat. Convert it to an absolute beat position at
        // `stamp_frames`: time since the last beat = 1 - anchor_phase beats.
        let delta_beats = (stamp_time_s - last_center_s) * (bpm as f64) / 60.0;
        let beat_pos_abs = (delta_beats + 1.0 - anchor_phase).max(0.0);
        let beat_index = beat_pos_abs.floor() as u64;
        let mut beat_phase = (beat_pos_abs - beat_index as f64) as f32;
        if beat_phase >= 0.99999 {
            beat_phase = 0.0;
        }
        let bar_pos_abs = beat_pos_abs / 4.0;
        let bar_index = bar_pos_abs.floor().max(0.0) as u64;
        let mut bar_phase = (bar_pos_abs - bar_index as f64) as f32;
        if bar_phase >= 0.99999 {
            bar_phase = 0.0;
        }
        let next_beat_ms = ((1.0 - beat_phase as f64).rem_euclid(1.0) * beat_period_ms as f64) as f32;
        let next_bar_ms = ((1.0 - bar_phase as f64).rem_euclid(1.0) * beat_period_ms as f64 * 4.0) as f32;

        // Key/chroma window (last key window frames).
        let (key, chroma, key_window_ms) = estimate_key(&chroma_frames, sr, self.cfg.hop_size, has_signal, &self.centroid_ring);
        // Loudness/brightness/dynamics/build/onsets over the windows.
        let rms_mean = if rms.is_empty() { 0.0 } else { (rms.iter().map(|&v| (v as f64).powi(2)).sum::<f64>() / rms.len() as f64).sqrt() };
        let energy = ((rms_mean * 2.5).clamp(0.0, 1.0)) as f32;
        let mean_centroid = if centroid.is_empty() { 0.0 } else { centroid.iter().map(|&v| v as f64).sum::<f64>() / centroid.len() as f64 };
        let brightness = if mean_centroid > 1e-6 {
            (((mean_centroid.max(100.0) / 100.0).log2()) / (6000.0_f64 / 100.0).log2()).clamp(0.0, 1.0) as f32
        } else {
            0.0
        };
        let mut sorted_rms = rms.clone();
        sorted_rms.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let (p10, p95): (f64, f64) = if sorted_rms.is_empty() {
            (0.0, 0.0)
        } else {
            (sorted_rms[(sorted_rms.len() as f32 * 0.10) as usize % sorted_rms.len()] as f64,
             sorted_rms[((sorted_rms.len() as f32 * 0.95) as usize).min(sorted_rms.len() - 1)] as f64)
        };
        let dynamic_range = if p95 > 1e-9 { ((p95 - p10) / p95).clamp(0.0, 1.0) as f32 } else { 0.0 };
        let build_index = rms_slope(&rms, p95);
        let onset_density = onset_density_per_second(&flux, window_ms as f64 / 1000.0);
        let groove = estimate_groove(&flux, &low, &onset, beat_period_ms as f64, hop_ms, anchor_phase, phase_conf, onset_density);
        let latency_ms = self.cfg.latency_ms + self.cfg.frame_size as f32 * 500.0 / self.cfg.sample_rate as f32;
        let _ = (first_frame, key_window_ms);

        Some(TempoReading {
            sample_rate: self.cfg.sample_rate,
            stamp_frames: last_center_frame,
            window_ms: window_ms as f32,
            latency_ms,
            bpm,
            bpm_raw,
            candidates,
            confidence,
            lock: self.lock,
            beat_period_ms,
            beat_phase,
            bar_phase,
            beat_index,
            bar_index,
            phase_confidence: phase_conf,
            bar_confidence: (phase_conf * if self.lock == TempoLock::Locked { 0.85 } else { 0.5 }).clamp(0.0, 1.0),
            next_beat_ms,
            next_bar_ms,
            key,
            chroma,
            energy,
            brightness,
            dynamic_range,
            build_index,
            onset_density,
            groove,
        })
    }
}

fn push_ring<T>(ring: &mut VecDeque<T>, value: T, cap: usize) {
    if ring.len() >= cap {
        ring.pop_front();
    }
    ring.push_back(value);
}

fn empty_candidates(prior: f32) -> [TempoCandidate; 3] {
    [
        TempoCandidate { bpm: prior, confidence: 0.0 },
        TempoCandidate { bpm: (prior * 0.5).clamp(MIN_TEMPO_BPM, MAX_TEMPO_BPM), confidence: 0.0 },
        TempoCandidate { bpm: (prior * 2.0).clamp(MIN_TEMPO_BPM, MAX_TEMPO_BPM), confidence: 0.0 },
    ]
}

/// Estimates the fundamental tempo from a mean-removed onset envelope.
/// Returns `(bpm, confidence, candidates, anchor_phase, phase_confidence, ok)`.
fn estimate_tempo(flux: &[f32], frame_rate: f64, cfg: &TempoReaderConfig) -> (f32, f32, [TempoCandidate; 3], f64, f32, bool) {
    let w = flux.len();
    if w < 16 {
        return (cfg.bpm_prior, 0.0, empty_candidates(cfg.bpm_prior), 0.5, 0.0, false);
    }
    // Broadening the onset envelope (zero-phase binomial kernel, two passes)
    // makes autocorrelation robust to fractional beat periods whose onset
    // pulses land on alternating hop frames (e.g. 128.4 BPM).
    let smoothed = smooth_flux(flux);
    let mean = smoothed.iter().sum::<f64>() / w as f64;
    let centered: Vec<f64> = smoothed.iter().map(|v| *v - mean).collect();
    let ac0: f64 = centered.iter().map(|v| v * v).sum::<f64>();
    if ac0 <= 1e-12 {
        return (cfg.bpm_prior, 0.0, empty_candidates(cfg.bpm_prior), 0.5, 0.0, false);
    }
    let min_lag = ((60.0 * frame_rate / cfg.max_bpm as f64).floor() as usize).max(1);
    let max_lag = ((60.0 * frame_rate / cfg.min_bpm as f64).ceil() as usize).min(w - 1);
    let ac_max = (max_lag * 4).min(w - 1).max(max_lag);
    let mut ac = vec![0.0_f64; ac_max + 1];
    for (lag, slot) in ac.iter_mut().enumerate() {
        if lag == 0 {
            *slot = 1.0;
            continue;
        }
        if lag >= w {
            break;
        }
        let mut sum = 0.0_f64;
        let count = w - lag;
        for i in 0..count {
            sum += centered[i] * centered[i + lag];
        }
        *slot = sum / (count as f64) / (ac0 / w as f64);
    }
    let lag_interp = |x: f64| -> f64 {
        if !x.is_finite() || x < 0.0 || x >= (ac.len() - 1) as f64 {
            return 0.0;
        }
        let i = x.floor() as usize;
        let frac = x - i as f64;
        ac[i] * (1.0 - frac) + ac[(i + 1).min(ac.len() - 1)] * frac
    };
    // Autocorrelation peaks in the valid beat-period range.
    let mut peaks: Vec<(f64, f64)> = Vec::new(); // (bpm, ac value)
    for lag in min_lag..=max_lag.min(ac.len() - 1) {
        let v = ac[lag];
        let left = if lag > 0 { ac[lag - 1] } else { v };
        let right = if lag + 1 < ac.len() { ac[lag + 1] } else { v };
        if v >= left && v >= right && v > 0.0 {
            // Parabolic sub-frame refinement.
            let denom = left - 2.0 * v + right;
            let delta = if denom.abs() > 1e-12 { (0.5 * (left - right) / denom).clamp(-0.5, 0.5) } else { 0.0 };
            let refined_lag = lag as f64 + delta;
            let bpm = 60.0 * frame_rate / refined_lag;
            if bpm >= cfg.min_bpm as f64 && bpm <= cfg.max_bpm as f64 {
                peaks.push((bpm, v));
            }
        }
    }
    if peaks.is_empty() {
        return (cfg.bpm_prior, 0.0, empty_candidates(cfg.bpm_prior), 0.5, 0.0, false);
    }
    // Highest BPM = smallest lag first, so the first strong peak is the true
    // fundamental beat period (multiples at half/double tempo come later).
    peaks.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
    let best_ac = peaks.iter().map(|p| p.1).fold(0.0_f64, f64::max);
    // Fundamental period: the smallest-lag (highest-BPM) peak whose
    // autocorrelation is close to the strongest peak. For a click train all
    // multiples of the period tie; the first one is the true beat. A weak
    // subdivision peak (e.g. 8th-note hats) is below the 0.82 ratio.
    let fundamental = peaks
        .iter()
        .find(|p| p.1 >= best_ac * 0.60)
        .copied()
        .unwrap_or_else(|| {
            peaks
                .iter()
                .max_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal))
                .copied()
                .unwrap()
        });
    // Fine comb-score refinement around the fundamental peak.
    let refine_around = |center: f64| -> f64 {
        let mut best_bpm = center;
        let mut best_score = f64::NEG_INFINITY;
        let steps = 201; // +/- 2.0 BPM in 0.02 BPM steps
        for i in 0..steps {
            let bpm = center - 2.0 + i as f64 * 4.0 / (steps as f64 - 1.0);
            if bpm < cfg.min_bpm as f64 || bpm > cfg.max_bpm as f64 {
                continue;
            }
            let lag = 60.0 * frame_rate / bpm;
            let mut s = lag_interp(lag);
            if lag * 2.0 < (w as f64 - 1.0) {
                s += 0.5 * lag_interp(lag * 2.0);
            }
            if lag * 4.0 < (w as f64 - 1.0) {
                s += 0.25 * lag_interp(lag * 4.0);
            }
            // Gentle prior: only breaks exact half/double ties, broad enough
            // not to pull 60/174/200 BPM away from their true period.
            let prior = (-0.5 * ((bpm / cfg.bpm_prior as f64).ln() / 0.9).powi(2)).exp();
            let score = s * (0.85 + 0.15 * prior);
            if score > best_score {
                best_score = score;
                best_bpm = bpm;
            }
        }
        best_bpm
    };
    let bpm_best = refine_around(fundamental.0);
    let raw_peak = lag_interp(60.0 * frame_rate / fundamental.0);
    // Confidence: absolute autocorrelation strength calibrated against the
    // statistical noise floor (~1/sqrt(w)); a 1 s window cannot reach Locked.
    let noise_floor = 0.18;
    let confidence = ((raw_peak - noise_floor) / 0.55).clamp(0.0, 1.0) as f32;
    // Candidates: best, half, double plus the strongest other peak.
    let mut candidates: Vec<TempoCandidate> = Vec::new();
    let conf_for = |bpm: f64| -> f32 {
        let lag = 60.0 * frame_rate / bpm;
        let v = lag_interp(lag);
        ((v - noise_floor) / 0.55).clamp(0.0, 1.0) as f32
    };
    candidates.push(TempoCandidate { bpm: bpm_best as f32, confidence });
    for mult in [0.5_f64, 2.0_f64] {
        let bpm = bpm_best * mult;
        if (cfg.min_bpm as f64..=cfg.max_bpm as f64).contains(&bpm) {
            candidates.push(TempoCandidate { bpm: bpm as f32, confidence: conf_for(bpm) });
        }
    }
    for (bpm, _) in &peaks {
        if candidates.len() >= 3 {
            break;
        }
        if candidates.iter().all(|c| (c.bpm as f64 - *bpm).abs() > 2.0) {
            candidates.push(TempoCandidate { bpm: *bpm as f32, confidence: conf_for(*bpm) });
        }
    }
    while candidates.len() < 3 {
        let prior = cfg.bpm_prior * if candidates.len() % 2 == 0 { 0.5 } else { 2.0 };
        candidates.push(TempoCandidate { bpm: prior.clamp(cfg.min_bpm, cfg.max_bpm), confidence: 0.0 });
    }
    candidates.truncate(3);
    let smoothed_f: Vec<f32> = smoothed.iter().map(|v| *v as f32).collect();
    let (anchor_phase, phase_conf) = estimate_phase(&smoothed_f, frame_rate, bpm_best);
    (bpm_best as f32, confidence, [candidates[0], candidates[1], candidates[2]], anchor_phase, phase_conf, true)
}

/// Zero-phase 5-tap binomial smoothing (two passes, ~1.4-hop sigma).
fn smooth_flux(flux: &[f32]) -> Vec<f64> {
    let mut cur: Vec<f64> = flux.iter().map(|&v| v as f64).collect();
    for _ in 0..2 {
        let w = cur.len();
        let mut next = vec![0.0_f64; w];
        for i in 0..w {
            let a = cur[i.saturating_sub(2)];
            let b = cur[i.saturating_sub(1)];
            let c = cur[i];
            let d = cur[(i + 1).min(w - 1)];
            let e = cur[(i + 2).min(w - 1)];
            next[i] = (a + 4.0 * b + 6.0 * c + 4.0 * d + e) / 16.0;
        }
        cur = next;
    }
    cur
}

/// Phase histogram folding over the beat period. Returns `(anchor_phase,
/// confidence)` where `anchor_phase` is the fractional beat offset, relative
/// to the last flux-frame centre, of the next beat (`0` = right on beat).
fn estimate_phase(flux: &[f32], frame_rate: f64, bpm: f64) -> (f64, f32) {
    let w = flux.len();
    if w < 8 || !bpm.is_finite() || bpm <= 0.0 {
        return (0.5, 0.0);
    }
    let mean = flux.iter().map(|&v| v as f64).sum::<f64>() / w as f64;
    let env: Vec<f64> = flux.iter().map(|&v| (v as f64 - mean).max(0.0)).collect();
    let total: f64 = env.iter().sum();
    if total <= 1e-12 {
        return (0.5, 0.0);
    }
    const BINS: usize = 120;
    let mut hist = [0.0_f64; BINS];
    let beat_frames = 60.0 * frame_rate / bpm;
    for (i, &e) in env.iter().enumerate() {
        if e <= 0.0 {
            continue;
        }
        let t = i as f64 - (w as f64 - 1.0); // relative to last flux-frame centre
        let p = (t / beat_frames).rem_euclid(1.0);
        let bin = ((p * BINS as f64).floor() as usize) % BINS;
        hist[bin] += e;
    }
    // Circular 3-bin smoothing and peak search.
    let mut best_bin = 0usize;
    let mut best_val = f64::NEG_INFINITY;
    for b in 0..BINS {
        let v = 0.25 * hist[(b + BINS - 1) % BINS] + 0.5 * hist[b] + 0.25 * hist[(b + 1) % BINS];
        if v > best_val {
            best_val = v;
            best_bin = b;
        }
    }
    // Parabolic refinement around the peak.
    let l = hist[(best_bin + BINS - 1) % BINS];
    let c = hist[best_bin];
    let r = hist[(best_bin + 1) % BINS];
    let denom = l - 2.0 * c + r;
    let delta = if denom.abs() > 1e-12 { (0.5 * (l - r) / denom).clamp(-0.5, 0.5) } else { 0.0 };
    let phi = ((best_bin as f64 + 0.5 + delta).rem_euclid(BINS as f64)) / BINS as f64;
    // Next beat offset relative to the last frame centre = phi.
    let anchor = phi % 1.0;
    let mean_bin = total / BINS as f64;
    let peak_mean = best_val;
    let phase_conf = ((peak_mean / mean_bin.max(1e-12) - 1.0) / 4.0).clamp(0.0, 1.0) as f32;
    (anchor, phase_conf)
}

fn estimate_key(
    chroma_frames: &[[f32; 12]],
    _sr: f64,
    _hop: usize,
    has_signal: bool,
    _centroids: &VecDeque<f32>,
) -> (KeyReading, [f32; 12], f32) {
    if chroma_frames.is_empty() {
        return (
            KeyReading { tonic: 0, mode: StyleMode::Major, mode_hint: Some(SongMode::Ionian), confidence: 0.0, margin: 0.0 },
            [0.0; 12],
            0.0,
        );
    }
    let mut acc = [0.0_f64; 12];
    for frame in chroma_frames {
        for i in 0..12 {
            acc[i] += frame[i] as f64;
        }
    }
    let max = acc.iter().cloned().fold(0.0_f64, f64::max);
    let chroma_norm: [f32; 12] = std::array::from_fn(|i| if max > 1e-12 { (acc[i] / max) as f32 } else { 0.0 });
    if !has_signal || max <= 1e-9 {
        return (
            KeyReading { tonic: 0, mode: StyleMode::Major, mode_hint: Some(SongMode::Ionian), confidence: 0.0, margin: 0.0 },
            chroma_norm,
            0.0,
        );
    }
    let chroma_centered: [f64; 12] = std::array::from_fn(|i| acc[i] / max - 1.0 / 12.0);
    let corr = |template: &[f64; 12], shift: usize| -> f64 {
        let tm = template.iter().sum::<f64>() / 12.0;
        let mut num = 0.0;
        let mut den_t = 0.0;
        let mut den_c = 0.0;
        for i in 0..12 {
            let t = template[(i + 12 - shift) % 12] - tm;
            let c = chroma_centered[i];
            num += t * c;
            den_t += t * t;
            den_c += c * c;
        }
        if den_t <= 1e-12 || den_c <= 1e-12 { 0.0 } else { num / (den_t * den_c).sqrt() }
    };
    let mut scored: Vec<(f64, usize, StyleMode)> = Vec::with_capacity(24);
    for tonic in 0..12 {
        for (mode, tmpl) in [(StyleMode::Major, &MAJOR_TEMPLATE), (StyleMode::Minor, &MINOR_TEMPLATE)] {
            scored.push((corr(tmpl, tonic), tonic, mode));
        }
    }
    scored.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
    let best = scored[0];
    let second = scored.get(1).copied().unwrap_or((0.0, 0, StyleMode::Major));
    let confidence = best.0.clamp(0.0, 1.0) as f32;
    let margin = (best.0 - second.0).max(0.0) as f32;
    let mode_hint = match best.2 {
        StyleMode::Major => Some(SongMode::Ionian),
        StyleMode::Minor => Some(SongMode::Aeolian),
    };
    (
        KeyReading { tonic: best.1 as u8, mode: best.2, mode_hint, confidence, margin },
        chroma_norm,
        0.0,
    )
}

fn rms_slope(rms: &[f32], p95: f64) -> f32 {
    let n = rms.len();
    if n < 2 || p95 <= 1e-9 {
        return 0.0;
    }
    let mean_y = rms.iter().map(|&v| v as f64).sum::<f64>() / n as f64;
    let mut cov = 0.0;
    let mut var = 0.0;
    for (i, &y) in rms.iter().enumerate() {
        let x = i as f64 / (n - 1) as f64 - 0.5;
        cov += x * (y as f64 - mean_y);
        var += x * x;
    }
    if var <= 1e-12 { 0.0 } else { ((cov / var) / p95).clamp(-1.0, 1.0) as f32 }
}

fn onset_density_per_second(flux: &[f32], seconds: f64) -> f32 {
    if flux.len() < 8 || seconds <= 0.01 {
        return 0.0;
    }
    let mean = flux.iter().map(|&v| v as f64).sum::<f64>() / flux.len() as f64;
    let var = flux.iter().map(|&v| (v as f64 - mean).powi(2)).sum::<f64>() / flux.len() as f64;
    let threshold = mean + 0.5 * var.sqrt();
    let mut count = 0usize;
    for i in 1..flux.len() - 1 {
        let a = flux[i] as f64;
        if a > threshold && a >= flux[i - 1] as f64 && a >= flux[i + 1] as f64 {
            count += 1;
        }
    }
    (count as f64 / seconds).clamp(0.0, 64.0) as f32
}

fn estimate_groove(flux: &[f32], low: &[f32], _onset: &[f32], beat_period_ms: f64, hop_ms: f64, anchor_phase: f64, phase_conf: f32, onset_density: f32) -> Groove {
    let mut out = Groove {
        swing: 0.5,
        syncopation: 0.0,
        backbeat: 0.0,
        pulse_clarity: phase_conf.clamp(0.0, 1.0),
        density: (onset_density / 8.0).clamp(0.0, 1.0),
        meter: 4,
    };
    let w = flux.len();
    if w < 8 || beat_period_ms <= 0.0 || hop_ms <= 0.0 {
        return out;
    }
    let beat_frames = beat_period_ms / hop_ms;
    if beat_frames <= 0.5 {
        return out;
    }
    let mean = flux.iter().map(|&v| v as f64).sum::<f64>() / w as f64;
    // Fold onset energy into 96 bins per beat relative to the last frame.
    const BEAT_BINS: usize = 96;
    let mut beat_hist = [0.0_f64; BEAT_BINS];
    for (i, &f) in flux.iter().enumerate() {
        let e = (f as f64 - mean).max(0.0);
        if e <= 0.0 { continue; }
        let t = i as f64 - (w as f64 - 1.0);
        // Beats lie at t_rel / beat_frames ≡ anchor_phase (mod 1).
        let p = (t / beat_frames - anchor_phase).rem_euclid(1.0);
        let b = ((p * BEAT_BINS as f64).floor() as usize) % BEAT_BINS;
        beat_hist[b] += e;
    }
    let total: f64 = beat_hist.iter().sum();
    if total <= 1e-12 {
        return out;
    }
    // Swing: energy-weighted position of the off-beat 8th (0.33..0.85 beat).
    let lo = (BEAT_BINS as f64 * 0.33) as usize;
    let hi = (BEAT_BINS as f64 * 0.85) as usize;
    let off_sum: f64 = beat_hist[lo..=hi].iter().sum();
    if off_sum > total * 0.04 {
        let mut num = 0.0;
        for b in lo..=hi {
            let pos = (b as f64 + 0.5) / BEAT_BINS as f64;
            num += beat_hist[b] * pos;
        }
        out.swing = ((num / off_sum) as f32).clamp(0.4, 0.8);
    }
    // Syncopation: share of energy away from the four 16th grid points
    // (within ±0.07 beat of k/4), i.e. off-grid/subdivision feel.
    let mut on_grid = 0.0;
    for (b, &v) in beat_hist.iter().enumerate() {
        let pos = (b as f64 + 0.5) / BEAT_BINS as f64;
        let nearest = (pos * 4.0).round() / 4.0;
        if (pos - nearest).abs() <= 0.07 {
            on_grid += v;
        }
    }
    out.syncopation = (1.0 - (on_grid / total)).clamp(0.0, 1.0) as f32;
    // Backbeat: low-band accent on beats 2/4 vs 1/3 (using folded beat
    // positions relative to the same beat grid; 0.5 = even).
    let low_mean = low.iter().map(|&v| v as f64).sum::<f64>() / low.len().max(1) as f64;
    let mut accent = [0.0_f64; 4];
    for (i, &lv) in low.iter().enumerate() {
        let e = (lv as f64 - low_mean).max(0.0);
        if e <= 0.0 { continue; }
        let t = i as f64 - (w as f64 - 1.0);
        let beat_pos = t / beat_frames - anchor_phase;
        let bar_pos = (beat_pos / 4.0).rem_euclid(1.0);
        let idx = ((bar_pos * 4.0).floor() as usize) % 4;
        accent[idx] += e;
    }
    let a13 = accent[0] + accent[2];
    let a24 = accent[1] + accent[3];
    if a13 + a24 > 1e-12 {
        out.backbeat = (a24 / (a13 + a24)) as f32;
    }
    out
}

/// Offline analysis: creates a reader, feeds aligned chunks so the streaming
/// FSM/lock has the same time evolution as live input, then returns the final
/// reading and a [`StyleCard`] for the song engine.
pub fn analyze_music(buffer: &AudioBuffer, cfg: TempoReaderConfig) -> Result<MusicAnalysis> {
    if buffer.is_empty() {
        return Err(AudioError::InvalidArgument("tempo analysis needs a non-empty buffer".into()));
    }
    let sr = buffer.sample_rate();
    if sr != cfg.sample_rate {
        return Err(AudioError::InvalidArgument(format!(
            "tempo config sample rate {} does not match buffer rate {sr}",
            cfg.sample_rate
        )));
    }
    let mut reader = TempoReader::new(cfg)?;
    let ch = buffer.channels() as usize;
    let samples = buffer.samples();
    let frame_rate = sr as f64 / cfg.hop_size as f64;
    let update_frames = ((cfg.tempo_update_ms as f64 / 1000.0) * frame_rate).round().max(1.0) as usize;
    let chunk_frames = (update_frames * cfg.hop_size).max(1);
    let total_frames = buffer.frames();
    let mut pos = 0usize;
    while pos < total_frames {
        let end = (pos + chunk_frames).min(total_frames);
        let chunk = &samples[pos * ch..end * ch];
        let _ = reader.push(chunk, buffer.channels());
        pos = end;
    }
    // Final reading at the exact end of the buffer (the streaming updates run
    // every tempo_update_ms; flush captures the last partial interval too).
    let _ = reader.flush();
    let reading = reader
        .latest()
        .ok_or_else(|| AudioError::InvalidArgument("tempo analysis: audio is too short".into()))?;
    let card = reading.to_style_card("tempo-reading", "Tempo Reader")?;
    Ok(MusicAnalysis {
        reading,
        card,
        duration_seconds: buffer.duration_seconds() as f32,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn click_track(sr: u32, seconds: f32, bpm: f32, offset_s: f32, channels: u16, swing: Option<f32>) -> AudioBuffer {
        let frames = (sr as f32 * seconds) as usize;
        let mut buf = vec![0.0_f32; frames * channels as usize];
        let period = 60.0 / bpm;
        let mut t = offset_s;
        while t < seconds {
            let start = (t * sr as f32) as usize;
            let click_len = (sr as f32 * 0.035) as usize;
            for i in 0..click_len {
                if start + i >= frames { break; }
                let x = i as f32 / sr as f32;
                // Kick-like decaying sine + tiny noise click.
                let env = (-x * 95.0).exp();
                let v = (2.0 * std::f32::consts::PI * 140.0 * x).sin() * env * 0.8
                    + if i < 40 { ((i * 37 % 101) as f32 / 101.0 - 0.5) * 0.35 } else { 0.0 };
                for c in 0..channels as usize {
                    buf[(start + i) * channels as usize + c] += v;
                }
            }
            if let Some(sw) = swing {
                // Off-beat 8th at `sw` of the beat.
                let off_t = t + period * sw;
                let off_start = (off_t * sr as f32) as usize;
                let len = (sr as f32 * 0.02) as usize;
                for i in 0..len {
                    if off_start + i >= frames { break; }
                    let x = i as f32 / sr as f32;
                    let env = (-x * 140.0).exp();
                    let v = (2.0 * std::f32::consts::PI * 1800.0 * x).sin() * env * 0.3;
                    for c in 0..channels as usize {
                        buf[(off_start + i) * channels as usize + c] += v;
                    }
                }
            }
            t += period;
        }
        if channels == 1 {
            AudioBuffer::mono(sr, buf).unwrap()
        } else {
            AudioBuffer::stereo(sr, buf).unwrap()
        }
    }

    fn chord_track(sr: u32, seconds: f32, midis: &[u8]) -> AudioBuffer {
        let frames = (sr as f32 * seconds) as usize;
        let mut buf = vec![0.0_f32; frames * 2];
        for (mi, &m) in midis.iter().enumerate() {
            let freq = 440.0 * 2_f32.powf((m as f32 - 69.0) / 12.0);
            let phase = (mi as f32 * 0.37) % 1.0;
            for i in 0..frames {
                let t = i as f32 / sr as f32;
                let env = (t * 40.0).min(1.0);
                let v = (2.0 * std::f32::consts::PI * freq * t + phase).sin() * 0.18 * env;
                buf[i * 2] += v;
                buf[i * 2 + 1] += v;
            }
        }
        AudioBuffer::stereo(sr, buf).unwrap()
    }

    #[test]
    fn config_validates_and_for_rate_scales_hop() {
        let cfg = TempoReaderConfig::for_rate(44_100);
        assert_eq!(cfg.hop_size, 441);
        assert_eq!(cfg.tempo_window_ms, 6000);
        assert!(cfg.validate().is_ok());
        let mut bad = cfg;
        bad.min_bpm = 300.0;
        assert!(bad.validate().is_err());
        assert!(TempoReader::new(bad).is_err());
    }

    #[test]
    fn synthetic_tempos_across_rates_and_channels() {
        for &(sr, channels) in &[(44_100_u32, 1_u16), (48_000, 2), (96_000, 2)] {
            for &bpm in &[60.0_f32, 90.0, 120.0, 128.4, 150.0, 174.0, 200.0] {
                let secs = if bpm <= 60.0 { 10.0 } else { 8.0 };
                let buf = click_track(sr, secs, bpm, 0.0, channels, None);
                let cfg = TempoReaderConfig::for_rate(sr);
                let a = analyze_music(&buf, cfg).expect("analysis");
                let err = (a.reading.bpm - bpm).abs();
                assert!(err <= 0.5, "sr={sr} ch={channels} true={bpm} got={} err={err} conf={} lock={:?}", a.reading.bpm, a.reading.confidence, a.reading.lock);
                assert_eq!(a.reading.lock, TempoLock::Locked, "sr={sr} true={bpm} conf={} bpm={}", a.reading.confidence, a.reading.bpm);
                assert!(a.reading.confidence >= 0.5, "sr={sr} true={bpm} conf={}", a.reading.confidence);
            }
        }
    }

    #[test]
    fn silence_noise_and_one_second_clip_stay_unstable() {
        let sr = 48_000;
        let silence = AudioBuffer::stereo(sr, vec![0.0; sr as usize * 2]).unwrap();
        let a = analyze_music(&silence, TempoReaderConfig::for_rate(sr)).unwrap();
        assert_eq!(a.reading.lock, TempoLock::Unstable);
        assert!(a.reading.confidence < 0.1);
        assert!(a.reading.energy < 1e-6);

        // Deterministic white noise.
        let mut seed = 0x1234_5678_9abc_def0_u64;
        let mut noise = vec![0.0_f32; sr as usize * 2];
        for v in noise.iter_mut() {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            let x = ((seed >> 33) as f32 / (1u64 << 31) as f32) - 0.5;
            *v = x * 0.25;
        }
        let nb = AudioBuffer::stereo(sr, noise).unwrap();
        let an = analyze_music(&nb, TempoReaderConfig::for_rate(sr)).unwrap();
        assert_eq!(an.reading.lock, TempoLock::Unstable, "noise must not lock: bpm={} conf={}", an.reading.bpm, an.reading.confidence);
        assert!(an.reading.confidence < 0.45);

        // One second at 120 BPM must not claim Locked.
        let one = click_track(sr, 1.0, 120.0, 0.0, 2, None);
        let a1 = analyze_music(&one, TempoReaderConfig::for_rate(sr)).unwrap();
        assert_ne!(a1.reading.lock, TempoLock::Locked);
    }

    #[test]
    fn phase_tracks_beat_offset() {
        let sr = 48_000;
        let bpm = 120.0_f32;
        let offset = 0.125_f32;
        let buf = click_track(sr, 8.0, bpm, offset, 2, None);
        let a = analyze_music(&buf, TempoReaderConfig::for_rate(sr)).unwrap();
        assert!((a.reading.bpm - bpm).abs() <= 0.5, "bpm={}", a.reading.bpm);
        let period = 60_000.0 / bpm;
        // At t=8.0s beats are at offset + k*0.5; next beat is at 8.125s.
        let expected_next = offset * 1000.0;
        let got = a.reading.next_beat_ms;
        let diff = ((got - expected_next).abs()).min((got - expected_next - period).abs()).min((got - expected_next + period).abs());
        assert!(diff <= 25.0, "next_beat_ms={got} expected={expected_next} diff={diff}");
        let (bp, _) = a.reading.phase_at(got);
        assert!(bp <= 0.02 || bp >= 0.98, "phase_at(next_beat)={bp}");
    }

    #[test]
    fn key_detection_major_minor_and_silence() {
        let sr = 48_000;
        let cases: &[(&[u8], u8, StyleMode)] = &[
            (&[60, 64, 67], 0, StyleMode::Major),      // C major
            (&[57, 60, 64], 9, StyleMode::Minor),      // A minor
            (&[62, 65, 69], 2, StyleMode::Minor),      // D minor
            (&[66, 70, 73], 6, StyleMode::Major),      // F# major
            (&[58, 62, 65], 10, StyleMode::Major),     // Bb major
        ];
        for &(midis, tonic, mode) in cases {
            let buf = chord_track(sr, 10.0, midis);
            let a = analyze_music(&buf, TempoReaderConfig::for_rate(sr)).unwrap();
            assert_eq!(a.reading.key.tonic, tonic, "midis={midis:?} got={:?}", a.reading.key);
            assert_eq!(a.reading.key.mode, mode, "midis={midis:?} got={:?}", a.reading.key);
            assert!(a.reading.key.confidence > 0.3, "key conf={}", a.reading.key.confidence);
        }
    }

    #[test]
    fn streaming_chunks_are_deterministic() {
        let sr = 48_000_u32;
        let buf = click_track(sr, 6.0, 128.4, 0.0, 2, None);
        let cfg = TempoReaderConfig::for_rate(sr);
        let mut readings = Vec::new();
        for &chunk_frames in &[1usize, 17, 480, 4096] {
            let mut r = TempoReader::new(cfg).unwrap();
            let total = buf.frames();
            let samples = buf.samples();
            let mut pos = 0;
            let chunk = chunk_frames.max(1);
            while pos < total {
                let end = (pos + chunk).min(total);
                r.push(&samples[pos * 2..end * 2], 2);
                pos = end;
            }
            let last = r.latest().expect("a reading at update boundaries");
            readings.push(last);
        }
        for r in &readings[1..] {
            assert_eq!(r.stamp_frames, readings[0].stamp_frames);
            assert!((r.bpm - readings[0].bpm).abs() < 1e-6, "{} vs {}", r.bpm, readings[0].bpm);
            assert!((r.beat_phase - readings[0].beat_phase).abs() < 1e-6);
            assert_eq!(r.bpm_raw.to_bits(), readings[0].bpm_raw.to_bits());
            assert_eq!(r.key.tonic, readings[0].key.tonic);
            assert_eq!(r.lock, readings[0].lock);
        }
    }

    #[test]
    fn groove_distinguishes_straight_and_swung_offbeat() {
        let sr = 48_000;
        let straight = click_track(sr, 8.0, 120.0, 0.0, 2, Some(0.5));
        let swung = click_track(sr, 8.0, 120.0, 0.0, 2, Some(0.667));
        let a0 = analyze_music(&straight, TempoReaderConfig::for_rate(sr)).unwrap();
        let a1 = analyze_music(&swung, TempoReaderConfig::for_rate(sr)).unwrap();
        assert!(a0.reading.groove.swing < 0.58, "straight swing={}", a0.reading.groove.swing);
        assert!(a1.reading.groove.swing > 0.61, "swung swing={}", a1.reading.groove.swing);
        assert!((a1.reading.groove.swing - 0.667).abs() < 0.07, "swung swing={}", a1.reading.groove.swing);
        assert!(a0.reading.onset_density > 1.5 && a1.reading.onset_density > 1.5);
    }

    #[test]
    fn reading_json_card_and_phase_at() {
        let sr = 48_000;
        let buf = click_track(sr, 8.0, 120.0, 0.0, 2, None);
        let a = analyze_music(&buf, TempoReaderConfig::for_rate(sr)).unwrap();
        let j = a.reading.to_json();
        assert!(j.contains("\"schema\":\"dsm.audio.tempo.v1\""));
        assert!(j.contains("\"lock\":\"locked\""));
        let card = a.reading.to_style_card("tempo-test", "Test").unwrap();
        card.validate().unwrap();
        assert!((card.bpm as i32 - 120).abs() <= 1);
        let (b0, bar0) = a.reading.phase_at(0.0);
        assert!((b0 - a.reading.beat_phase).abs() < 1e-5);
        assert!((bar0 - a.reading.bar_phase).abs() < 1e-5);
    }
}
