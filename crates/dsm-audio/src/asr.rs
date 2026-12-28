//! Pure ASR orchestration: a hybrid CPU/Vulkan GPU scheduler, transcript
//! types and the deterministic `voice → route → transcript → command code`
//! pipeline (zero dependencies, no process spawning, no `unsafe`).
//!
//! `dsm-audio` deliberately does **not** run speech models or spawn
//! processes.  This module defines *what the host must decide* between the
//! backends the owner selected for Just4Sense:
//!
//! - **tinyasr (CPU, INT4)** — external GPL-3.0 process, already used by the
//!   Just4Sense STT extension: fastest end-to-end for short commands because
//!   there is no GPU context or model-load cost per utterance;
//! - **whisper.cpp (Vulkan GPU)** — MIT, preferred for long/free speech and
//!   when the CPU is busy;
//! - whisper.cpp (CPU) / Vosk (CPU) — non-GPL CPU fallbacks;
//! - joint CPU+GPU decoding — a long utterance is split into time chunks; the
//!   host may run one engine per device in parallel.
//!
//! The host implements [`AsrEngine`] (status of each backend, load metrics and
//! the actual model call — e.g. by talking to tinyasr/whisper.cpp worker
//! processes) and feeds [`crate::voice::VoiceResult`] into [`run_pipeline`]:
//!
//! ```text
//! voice::enhance_voice() → segments + voice_only (16 kHz mono)
//!   → route_request(duration, cpu_load, backends, AsrConfig) → RoutePlan
//!   → AsrEngine::transcribe[_chunks](backend, samples) → Transcript
//!   → Transcript::plan(command::CommandConfig) → CommandPlan
//!   → DSM-CMD v1 / JSON code for the host executor
//! ```
//!
//! Routing is deterministic and pure: short commands go to CPU
//! ([`AsrConfig::short_command_secs`]), long or noisy audio prefers Vulkan, a
//! busy CPU pushes work to the GPU, very long audio can be split between both
//! devices ([`RouteChoice::HybridCpuVulkan`]), and unavailable/cold backends
//! fall back in [`RoutePlan::fallbacks`] order.  All rules and their rationale
//! are documented in `docs/ASR-PIPELINE.md` and `docs/COMMAND-ROUTER.md`.

use crate::command::{plan_command_with, CommandConfig, CommandPlan};
use crate::error::{AudioError, Result};
use crate::voice::{SpeechSegment, VoiceResult};
use crate::VOICE_SAMPLE_RATE;
use std::time::Instant;

/// Schema tag used in route/job JSON emitted to the host.
pub const ASR_SCHEMA: &str = "dsm.asr.v1";
/// Speed marker meaning "never measured" (expected time is then unknown).
pub const ASR_UNKNOWN_SPEED: f32 = 0.0;

/// Compute device a backend runs on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ComputeDevice {
    /// CPU (AVX2-class) inference.
    Cpu,
    /// Vulkan GPU (discrete or iGPU, e.g. Radeon 780M).
    Vulkan,
}

impl ComputeDevice {
    /// Stable machine code.
    pub const fn code(self) -> &'static str {
        match self {
            Self::Cpu => "cpu",
            Self::Vulkan => "vulkan_gpu",
        }
    }
}

/// Known ASR backends (all run as external processes in the host).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum AsrBackendKind {
    /// tinyasr INT4 on CPU (GPL-3.0 process; already in the Just4Sense STT
    /// extension, `stt.tzf` en-ru-uk).
    TinyAsrCpu,
    /// whisper.cpp on CPU (MIT).
    WhisperCpu,
    /// whisper.cpp with the Vulkan backend (MIT, `-DGGML_VULKAN=ON`).
    WhisperVulkan,
    /// Vosk on CPU (Apache-2.0).
    VoskCpu,
}

impl AsrBackendKind {
    /// Stable machine code.
    pub const fn code(self) -> &'static str {
        match self {
            Self::TinyAsrCpu => "tinyasr_cpu",
            Self::WhisperCpu => "whisper_cpu",
            Self::WhisperVulkan => "whisper_vulkan",
            Self::VoskCpu => "vosk_cpu",
        }
    }

    /// Human-readable label.
    pub const fn label(self) -> &'static str {
        match self {
            Self::TinyAsrCpu => "tinyasr (CPU, INT4)",
            Self::WhisperCpu => "whisper.cpp (CPU)",
            Self::WhisperVulkan => "whisper.cpp (Vulkan GPU)",
            Self::VoskCpu => "Vosk (CPU)",
        }
    }

    /// Device this backend occupies.
    pub const fn device(self) -> ComputeDevice {
        match self {
            Self::TinyAsrCpu | Self::WhisperCpu | Self::VoskCpu => ComputeDevice::Cpu,
            Self::WhisperVulkan => ComputeDevice::Vulkan,
        }
    }

    /// Whether this backend may be the first choice for short commands
    /// (end-to-end latency, not throughput).
    pub const fn preferred_for_short(self) -> bool {
        matches!(self.device(), ComputeDevice::Cpu)
    }
}

/// Language support of a backend.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AsrLanguages {
    /// Russian transcripts are supported.
    pub russian: bool,
    /// English transcripts are supported.
    pub english: bool,
}

/// Requested recognition language.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AsrLanguage {
    /// Prefer Russian.
    Russian,
    /// Prefer English.
    English,
    /// Either language.
    Auto,
}

impl AsrLanguage {
    /// Stable machine code.
    pub const fn code(self) -> &'static str {
        match self {
            Self::Russian => "ru",
            Self::English => "en",
            Self::Auto => "auto",
        }
    }

    /// Whether a backend can serve this request.
    pub const fn supports(self, languages: AsrLanguages) -> bool {
        match self {
            Self::Russian => languages.russian,
            Self::English => languages.english,
            Self::Auto => languages.russian || languages.english,
        }
    }
}

/// Measured/configured state of one backend as reported by the host.
///
/// `speed_x`, `ram_mib`, and `max_audio_seconds` must be finite and
/// non-negative; [`route_request`] validates these values and rejects duplicate
/// backend identities.
#[derive(Clone, Debug, PartialEq)]
pub struct BackendStatus {
    /// Backend identity.
    pub kind: AsrBackendKind,
    /// Binary + model are present and the worker can start.
    pub available: bool,
    /// The model is already loaded (warm worker). A cold backend pays model
    /// load / context init on the first request.
    pub warm: bool,
    /// Supported languages.
    pub languages: AsrLanguages,
    /// Throughput in audio-seconds per wall-second (`0.0` = never measured).
    /// E.g. `25.0` means 1 s of audio decodes in 40 ms.
    pub speed_x: f32,
    /// Resident memory of the warm worker in MiB (informational).
    pub ram_mib: f32,
    /// Jobs currently running on this backend (single-flight hosts report 0/1).
    pub busy_jobs: usize,
    /// Optional per-request audio limit of the backend (e.g. streaming window).
    pub max_audio_seconds: Option<f32>,
}

impl BackendStatus {
    /// Creates a backend status.
    pub fn new(kind: AsrBackendKind) -> Self {
        Self {
            kind,
            available: false,
            warm: false,
            languages: AsrLanguages::default(),
            speed_x: ASR_UNKNOWN_SPEED,
            ram_mib: 0.0,
            busy_jobs: 0,
            max_audio_seconds: None,
        }
    }

    /// A ready tinyasr worker with Russian+English support.
    pub fn tinyasr_ready(warm: bool, speed_x: f32) -> Self {
        Self {
            kind: AsrBackendKind::TinyAsrCpu,
            available: true,
            warm,
            languages: AsrLanguages { russian: true, english: true },
            speed_x,
            ram_mib: 0.0,
            busy_jobs: 0,
            max_audio_seconds: None,
        }
    }

    /// A ready whisper.cpp Vulkan worker with Russian+English support.
    pub fn whisper_vulkan_ready(warm: bool, speed_x: f32) -> Self {
        Self {
            kind: AsrBackendKind::WhisperVulkan,
            available: true,
            warm,
            languages: AsrLanguages { russian: true, english: true },
            speed_x,
            ram_mib: 0.0,
            busy_jobs: 0,
            max_audio_seconds: None,
        }
    }
}

/// Scheduler tuning.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AsrConfig {
    /// Utterances up to this length prefer a CPU backend (wake-word command
    /// path: no GPU context or model-load cost). Default 6.0 s.
    pub short_command_secs: f32,
    /// At/above this length the scheduler may split audio between CPU and
    /// Vulkan in parallel (hybrid). Default 45.0 s.
    pub hybrid_min_secs: f32,
    /// CPU utilisation fraction at which long work moves to the GPU. Default
    /// 0.65.
    pub cpu_busy_fraction: f32,
    /// Allow choosing a *cold* Vulkan backend for long audio (lazy init pays
    /// once). Default `true`; short commands still avoid it when CPU exists.
    pub allow_cold_gpu: bool,
    /// How many fallback backends to list after the primary. Default 2.
    pub max_fallbacks: usize,
    /// Segments shorter than this are skipped (noise blips). Default 250 ms.
    pub min_segment_ms: u32,
    /// Language preference for backend filtering. Default Russian.
    pub language: AsrLanguage,
}

impl Default for AsrConfig {
    fn default() -> Self {
        Self {
            short_command_secs: 6.0,
            hybrid_min_secs: 45.0,
            cpu_busy_fraction: 0.65,
            allow_cold_gpu: true,
            max_fallbacks: 2,
            min_segment_ms: 250,
            language: AsrLanguage::Russian,
        }
    }
}

impl AsrConfig {
    /// Validates ranges; no silent clamping of configuration mistakes.
    pub fn validate(self) -> Result<Self> {
        if !(0.1..=3600.0).contains(&self.short_command_secs) {
            return Err(AudioError::InvalidArgument(format!(
                "short_command_secs {} is outside 0.1..=3600",
                self.short_command_secs
            )));
        }
        if !(1.0..=7200.0).contains(&self.hybrid_min_secs) {
            return Err(AudioError::InvalidArgument(format!(
                "hybrid_min_secs {} is outside 1..=7200",
                self.hybrid_min_secs
            )));
        }
        if !(0.0..=1.0).contains(&self.cpu_busy_fraction) {
            return Err(AudioError::InvalidArgument(format!(
                "cpu_busy_fraction {} is outside 0..=1",
                self.cpu_busy_fraction
            )));
        }
        if self.max_fallbacks > 8 {
            return Err(AudioError::InvalidArgument(format!(
                "max_fallbacks {} is above 8",
                self.max_fallbacks
            )));
        }
        if self.min_segment_ms > 5_000 {
            return Err(AudioError::InvalidArgument(format!(
                "min_segment_ms {} is above 5000",
                self.min_segment_ms
            )));
        }
        if self.short_command_secs >= self.hybrid_min_secs {
            return Err(AudioError::InvalidArgument(
                "short_command_secs must be smaller than hybrid_min_secs".to_string(),
            ));
        }
        Ok(self)
    }
}

/// Which device strategy was chosen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RouteChoice {
    /// Single backend on the CPU.
    Cpu,
    /// Single backend on the Vulkan GPU.
    Vulkan,
    /// Audio split into time chunks for CPU+Vulkan dispatch. The host may
    /// decode the requests concurrently; the default engine method is serial.
    HybridCpuVulkan,
}

impl RouteChoice {
    /// Stable machine code.
    pub const fn code(self) -> &'static str {
        match self {
            Self::Cpu => "cpu",
            Self::Vulkan => "vulkan",
            Self::HybridCpuVulkan => "hybrid_cpu_vulkan",
        }
    }
}

/// One device-assigned time window of a hybrid request.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ChunkPlan {
    /// Backend assigned to this chunk.
    pub backend: AsrBackendKind,
    /// Device (derived from `backend`).
    pub device: ComputeDevice,
    /// Chunk start in utterance seconds (inclusive).
    pub start_seconds: f32,
    /// Chunk end in utterance seconds (exclusive).
    pub end_seconds: f32,
    /// Share of the audio assigned to this device (sums to 1.0).
    pub weight: f32,
    /// Estimated wall-clock milliseconds for this chunk (`0.0` = unknown).
    pub expected_wall_ms: f32,
}

/// Deterministic routing decision for one utterance/segment.
#[derive(Clone, Debug, PartialEq)]
pub struct RoutePlan {
    /// Schema tag (`dsm.asr.v1`).
    pub schema: &'static str,
    /// Chosen strategy.
    pub choice: RouteChoice,
    /// First backend to try (`None` when nothing is usable — see `reason`).
    pub primary: Option<AsrBackendKind>,
    /// Fallback backends, in order.
    pub fallbacks: Vec<AsrBackendKind>,
    /// Device/time assignment (a single chunk unless hybrid).
    pub chunks: Vec<ChunkPlan>,
    /// Audio duration of the request in seconds.
    pub audio_seconds: f32,
    /// Estimated wall-clock time of the whole request in ms (worst chunk;
    /// `0.0` when no speeds are known).
    pub expected_wall_ms: f32,
    /// Short machine-readable reason for the choice.
    pub reason: String,
}

impl RoutePlan {
    /// One-line textual job description for host logging.
    pub fn code_line(&self) -> String {
        let primary = self.primary.map(AsrBackendKind::code).unwrap_or("none");
        let fallbacks = if self.fallbacks.is_empty() {
            "none".to_string()
        } else {
            self.fallbacks
                .iter()
                .map(|b| b.code())
                .collect::<Vec<_>>()
                .join(",")
        };
        let chunks = self
            .chunks
            .iter()
            .map(|c| format!("{}@{:.2}-{:.2}", c.backend.code(), c.start_seconds, c.end_seconds))
            .collect::<Vec<_>>()
            .join(" + ");
        format!(
            "ASR-ROUTE v1 choice={} primary={} fallbacks={} chunks=[{}] audio_s={:.2} est_ms={:.0} reason=\"{}\"",
            self.choice.code(),
            primary,
            fallbacks,
            chunks,
            self.audio_seconds,
            self.expected_wall_ms,
            self.reason,
        )
    }

    /// Serialises the route to strict JSON (hand-written, dependency-free).
    pub fn to_json(&self) -> String {
        let mut out = String::from("{");
        out.push_str(&format!("\"schema\":\"{ASR_SCHEMA}\","));
        out.push_str(&format!("\"choice\":\"{}\",", self.choice.code()));
        match self.primary {
            Some(kind) => out.push_str(&format!("\"primary\":\"{}\",", kind.code())),
            None => out.push_str("\"primary\":null,"),
        }
        out.push_str("\"fallbacks\":[");
        for (i, kind) in self.fallbacks.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            out.push_str(&format!("\"{}\"", kind.code()));
        }
        out.push_str("],\"chunks\":[");
        for (i, chunk) in self.chunks.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            out.push_str(&format!(
                "{{\"backend\":\"{}\",\"device\":\"{}\",\"start_seconds\":{:.3},\"end_seconds\":{:.3},\"weight\":{:.3},\"expected_wall_ms\":{:.1}}}",
                chunk.backend.code(),
                chunk.device.code(),
                chunk.start_seconds,
                chunk.end_seconds,
                chunk.weight,
                chunk.expected_wall_ms,
            ));
        }
        out.push_str(&format!(
            "],\"audio_seconds\":{:.3},\"expected_wall_ms\":{:.1},\"reason\":\"{}\"}}",
            self.audio_seconds,
            self.expected_wall_ms,
            json_escape(&self.reason),
        ));
        out
    }
}

fn json_escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '\r' => out.push_str("\\r"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

/// Routes one utterance of `audio_seconds` length across the known backends.
///
/// `cpu_load` is the host-measured CPU fraction in `0..=1` (clamped).
/// Returns `AudioError::Unsupported` when no backend can serve the language
/// request, and `AudioError::InvalidArgument` for invalid config/duration,
/// non-finite host metrics, or duplicate backend statuses.
pub fn route_request(
    audio_seconds: f32,
    cpu_load: f32,
    backends: &[BackendStatus],
    config: &AsrConfig,
) -> Result<RoutePlan> {
    let config = config.validate()?;
    if !audio_seconds.is_finite() || audio_seconds < 0.0 {
        return Err(AudioError::InvalidArgument(format!(
            "audio_seconds {audio_seconds} must be finite and non-negative"
        )));
    }
    if !cpu_load.is_finite() {
        return Err(AudioError::InvalidArgument(format!(
            "cpu_load {cpu_load} must be finite"
        )));
    }
    validate_backend_statuses(backends)?;
    let cpu_load = cpu_load.clamp(0.0, 1.0);

    let usable: Vec<BackendStatus> = backends
        .iter()
        .filter(|b| b.available && config.language.supports(b.languages))
        .filter(|b| b.max_audio_seconds.map_or(true, |max| audio_seconds <= max))
        .cloned()
        .collect();
    if usable.is_empty() {
        return Err(AudioError::Unsupported(format!(
            "no ASR backend is available for language {}",
            config.language.code()
        )));
    }

    let short = audio_seconds <= config.short_command_secs;
    let cpu_backends: Vec<AsrBackendKind> = order_kinds(
        usable
            .iter()
            .filter(|b| b.kind.device() == ComputeDevice::Cpu)
            .map(|b| b.kind),
    );
    let gpu_backends: Vec<AsrBackendKind> = order_kinds(
        usable
            .iter()
            .filter(|b| b.kind.device() == ComputeDevice::Vulkan)
            .map(|b| b.kind),
    );
    let gpu_ready = gpu_backends
        .iter()
        .filter(|k| {
            status_of(&usable, **k)
                .map(|b| b.warm || (config.allow_cold_gpu && !short))
                .unwrap_or(false)
        })
        .count();
    let gpu_warm = gpu_backends
        .iter()
        .any(|k| status_of(&usable, *k).map(|b| b.warm).unwrap_or(false));
    let cpu_busy = cpu_load >= config.cpu_busy_fraction
        || cpu_backends
            .iter()
            .any(|k| status_of(&usable, *k).map(|b| b.busy_jobs > 0).unwrap_or(false));

    let (choice, primary, reason) = if short {
        // Short command: end-to-end latency dominates → warm CPU worker first.
        if let Some(kind) = cpu_backends
            .iter()
            .copied()
            .find(|k| status_of(&usable, *k).is_ok_and(|b| b.warm))
        {
            (
                RouteChoice::Cpu,
                Some(kind),
                "short command on warm cpu worker".to_string(),
            )
        } else if let Some(kind) = cpu_backends.first().copied() {
            (
                RouteChoice::Cpu,
                Some(kind),
                "short command on cpu (cold worker)".to_string(),
            )
        } else if let Some(kind) = gpu_ready_then(&gpu_backends, &usable, &config) {
            (
                RouteChoice::Vulkan,
                Some(kind),
                "short command on gpu: no cpu backend available".to_string(),
            )
        } else {
            (RouteChoice::Cpu, None, "no backend available".to_string())
        }
    } else {
        // Long/free speech: throughput dominates → GPU when usable, else CPU.
        let want_gpu = (gpu_ready > 0) && (cpu_busy || gpu_warm || cpu_backends.is_empty());
        if want_gpu {
            if let Some(kind) = gpu_ready_then(&gpu_backends, &usable, &config) {
                let why = if cpu_busy {
                    "long audio: cpu busy, offload to vulkan gpu"
                } else {
                    "long audio on vulkan gpu"
                };
                (RouteChoice::Vulkan, Some(kind), why.to_string())
            } else if let Some(kind) = cpu_backends.first().copied() {
                (
                    RouteChoice::Cpu,
                    Some(kind),
                    "long audio on cpu: gpu not usable".to_string(),
                )
            } else {
                (RouteChoice::Cpu, None, "no backend available".to_string())
            }
        } else if let Some(kind) = cpu_backends.first().copied() {
            (
                RouteChoice::Cpu,
                Some(kind),
                "long audio on cpu (gpu idle-only/cold policy)".to_string(),
            )
        } else if let Some(kind) = gpu_ready_then(&gpu_backends, &usable, &config) {
            (RouteChoice::Vulkan, Some(kind), "long audio on gpu".to_string())
        } else {
            (RouteChoice::Cpu, None, "no backend available".to_string())
        }
    };

    let fallbacks: Vec<AsrBackendKind> = order_kinds(
        usable
            .iter()
            .map(|b| b.kind)
            .filter(|k| Some(*k) != primary)
            .collect::<Vec<_>>()
            .into_iter(),
    )
    .into_iter()
    .take(config.max_fallbacks)
    .collect();

    // Hybrid: very long audio and *measured* speeds on both devices → parallel
    // time split so both finish at roughly the same wall time.
    if audio_seconds >= config.hybrid_min_secs && choice == RouteChoice::Vulkan {
        if let (Some(gpu), Some(cpu)) = (primary, cpu_backends.first().copied()) {
            let g = status_of(&usable, gpu).ok();
            let c = status_of(&usable, cpu).ok();
            if let (Some(g), Some(c)) = (g, c) {
                if g.speed_x > 0.0 && c.speed_x > 0.0 {
                    let (w_gpu, w_cpu) = speed_weights(g.speed_x, c.speed_x);
                    let gpu_secs = audio_seconds * w_gpu;
                    let cpu_secs = (audio_seconds - gpu_secs).max(0.0);
                    let mut chunks = Vec::with_capacity(2);
                    if gpu_secs > 0.0 {
                        chunks.push(chunk_plan(gpu, 0.0, gpu_secs, w_gpu, g.speed_x));
                    }
                    if cpu_secs > 0.0 {
                        chunks.push(chunk_plan(cpu, gpu_secs, audio_seconds, w_cpu, c.speed_x));
                    }
                    if chunks.len() == 2 {
                        let expected = chunks
                            .iter()
                            .map(|c| c.expected_wall_ms)
                            .fold(0.0_f32, f32::max);
                        let mut both = fallbacks.clone();
                        both.retain(|k| *k != gpu && *k != cpu);
                        return Ok(RoutePlan {
                            schema: ASR_SCHEMA,
                            choice: RouteChoice::HybridCpuVulkan,
                            primary: Some(gpu),
                            fallbacks: both.into_iter().take(config.max_fallbacks).collect(),
                            chunks,
                            audio_seconds,
                            expected_wall_ms: expected,
                            reason: format!(
                                "hybrid split >= {:.0}s: gpu {:.0}% + cpu {:.0}% by speed",
                                config.hybrid_min_secs,
                                w_gpu * 100.0,
                                w_cpu * 100.0
                            ),
                        });
                    }
                }
            }
        }
    }

    let chunks = primary
        .map(|kind| {
            let speed = status_of(&usable, kind).map(|b| b.speed_x).unwrap_or(0.0);
            vec![chunk_plan(kind, 0.0, audio_seconds, 1.0, speed)]
        })
        .unwrap_or_default();
    let expected_wall_ms = chunks.first().map(|c| c.expected_wall_ms).unwrap_or(0.0);

    Ok(RoutePlan {
        schema: ASR_SCHEMA,
        choice,
        primary,
        fallbacks,
        chunks,
        audio_seconds,
        expected_wall_ms,
        reason,
    })
}

/// Stable preference order: tinyasr → whisper CPU → Vosk → whisper Vulkan.
fn order_kinds(iter: impl Iterator<Item = AsrBackendKind>) -> Vec<AsrBackendKind> {
    const PRIORITY: [AsrBackendKind; 4] = [
        AsrBackendKind::TinyAsrCpu,
        AsrBackendKind::WhisperCpu,
        AsrBackendKind::VoskCpu,
        AsrBackendKind::WhisperVulkan,
    ];
    let mut seen: Vec<AsrBackendKind> = iter.collect();
    seen.sort_by_key(|kind| {
        PRIORITY
            .iter()
            .position(|p| p == kind)
            .unwrap_or(PRIORITY.len())
    });
    seen.dedup();
    seen
}

fn status_of(list: &[BackendStatus], kind: AsrBackendKind) -> Result<&BackendStatus> {
    list.iter()
        .find(|b| b.kind == kind)
        .ok_or_else(|| {
            AudioError::InvalidArgument(format!("backend {} not in list", kind.code()))
        })
}

fn validate_backend_statuses(backends: &[BackendStatus]) -> Result<()> {
    let mut seen = Vec::with_capacity(backends.len());
    for backend in backends {
        if seen.contains(&backend.kind) {
            return Err(AudioError::InvalidArgument(format!(
                "duplicate ASR backend status for {}",
                backend.kind.code()
            )));
        }
        seen.push(backend.kind);

        if !backend.speed_x.is_finite() || backend.speed_x < 0.0 {
            return Err(AudioError::InvalidArgument(format!(
                "backend {} speed_x {} must be finite and non-negative",
                backend.kind.code(),
                backend.speed_x
            )));
        }
        if !backend.ram_mib.is_finite() || backend.ram_mib < 0.0 {
            return Err(AudioError::InvalidArgument(format!(
                "backend {} ram_mib {} must be finite and non-negative",
                backend.kind.code(),
                backend.ram_mib
            )));
        }
        if let Some(max_audio_seconds) = backend.max_audio_seconds {
            if !max_audio_seconds.is_finite() || max_audio_seconds < 0.0 {
                return Err(AudioError::InvalidArgument(format!(
                    "backend {} max_audio_seconds {} must be finite and non-negative",
                    backend.kind.code(),
                    max_audio_seconds
                )));
            }
        }
    }
    Ok(())
}

fn gpu_ready_then(
    gpu_backends: &[AsrBackendKind],
    usable: &[BackendStatus],
    config: &AsrConfig,
) -> Option<AsrBackendKind> {
    gpu_backends.iter().copied().find(|kind| {
        status_of(usable, *kind)
            .map(|b| b.warm || config.allow_cold_gpu)
            .unwrap_or(false)
    })
}

fn chunk_plan(kind: AsrBackendKind, start: f32, end: f32, weight: f32, speed_x: f32) -> ChunkPlan {
    let expected_wall_ms = if speed_x > 0.0 {
        (end - start) / speed_x * 1000.0
    } else {
        0.0
    };
    ChunkPlan {
        backend: kind,
        device: kind.device(),
        start_seconds: start,
        end_seconds: end,
        weight,
        expected_wall_ms: (expected_wall_ms * 10.0).round() / 10.0,
    }
}

/// Weights that make both devices finish at the same wall time.
fn speed_weights(gpu_speed: f32, cpu_speed: f32) -> (f32, f32) {
    if gpu_speed <= 0.0 || cpu_speed <= 0.0 {
        return (0.5, 0.5);
    }
    let total = gpu_speed + cpu_speed;
    (gpu_speed / total, cpu_speed / total)
}

/// One request handed to [`AsrEngine::transcribe`].
#[derive(Clone, Copy, Debug)]
pub struct AsrRequest<'a> {
    /// Mono PCM samples (normalised `[-1, 1]`).
    pub samples: &'a [f32],
    /// Must be `VOICE_SAMPLE_RATE` (16 kHz): every target backend is 16 kHz.
    pub sample_rate: u32,
    /// Requested language.
    pub language: AsrLanguage,
    /// `true` when the segment is a short (wake-word) command.
    pub short_command: bool,
}

impl AsrRequest<'_> {
    /// Duration of the request in audio seconds.
    pub fn audio_seconds(&self) -> f32 {
        if self.sample_rate == 0 {
            return 0.0;
        }
        self.samples.len() as f32 / self.sample_rate as f32
    }
}

/// One backend-assigned time window handed to [`AsrEngine::transcribe_chunks`].
///
/// `chunk.start_seconds..chunk.end_seconds` is relative to the original
/// utterance; `request.samples` contains exactly that audio window. A host may
/// override `transcribe_chunks` to dispatch the windows concurrently. The core
/// constructs contiguous, non-overlapping sample slices in time order.
#[derive(Clone, Copy, Debug)]
pub struct AsrChunkRequest<'a> {
    /// Assigned backend/device and time window.
    pub chunk: ChunkPlan,
    /// Audio slice and recognition options for this window.
    pub request: AsrRequest<'a>,
}

/// A recognised utterance with measurement metadata.
#[derive(Clone, Debug, PartialEq)]
pub struct Transcript {
    /// Recognised text (may be empty when the segment had no speech).
    pub text: String,
    /// Detected/forced language code (`ru`, `en`, …).
    pub language: Option<String>,
    /// Backend confidence in `0..=1` (0 = unknown).
    pub confidence: f32,
    /// Backend that produced this transcript. For an aggregate hybrid
    /// transcript, this is the first time-ordered chunk's backend;
    /// `SegmentOutcome::chunk_transcripts` records the full provenance.
    pub backend: AsrBackendKind,
    /// Audio seconds decoded.
    pub audio_seconds: f32,
    /// Wall-clock milliseconds spent by the backend call.
    pub wall_ms: f64,
}

impl Transcript {
    /// Throughput achieved by this call (audio seconds per wall second).
    pub fn speed_x(&self) -> f32 {
        if self.wall_ms <= 0.0 {
            return ASR_UNKNOWN_SPEED;
        }
        (f64::from(self.audio_seconds) * 1000.0 / self.wall_ms) as f32
    }

    /// Whether the transcript carries usable text.
    pub fn has_text(&self) -> bool {
        !self.text.trim().is_empty()
    }

    /// Routes the transcript to a command plan.
    pub fn plan(&self, config: CommandConfig) -> CommandPlan {
        plan_command_with(&self.text, config)
    }
}

/// Host-provided ASR executor. Implementations may talk to tinyasr /
/// whisper.cpp / Vosk worker processes; the core never spawns anything.
pub trait AsrEngine {
    /// Current status of every known backend (fresh or cached by the host).
    fn backends(&self) -> Vec<BackendStatus>;

    /// Current CPU load fraction in `0..=1` used by the hybrid scheduler.
    fn cpu_load(&self) -> f32 {
        0.0
    }

    /// Decodes mono 16 kHz audio with one backend. Implementations must not
    /// panic and must return an error when the backend is unavailable. A
    /// successful result must report the requested backend, finite confidence
    /// in `0..=1`, a finite positive audio duration no longer than the request
    /// plus one sample, and finite non-negative wall time. The pipeline rejects
    /// invalid results and treats them as failed backend attempts.
    fn transcribe(&self, backend: AsrBackendKind, request: &AsrRequest<'_>) -> Result<Transcript>;

    /// Decodes the time chunks of a hybrid route and returns one result per
    /// request, in the same order. The default is sequential; a host with
    /// independent CPU and Vulkan workers should override this method and
    /// dispatch the chunks concurrently to realize the planned speedup.
    fn transcribe_chunks(&self, chunks: &[AsrChunkRequest<'_>]) -> Vec<Result<Transcript>> {
        chunks
            .iter()
            .map(|chunk| self.transcribe(chunk.chunk.backend, &chunk.request))
            .collect()
    }
}

/// Combined ASR + command configuration.
#[derive(Clone, Debug, PartialEq)]
pub struct PipelineConfig {
    /// Scheduler tuning.
    pub asr: AsrConfig,
    /// Command router configuration.
    pub command: CommandConfig,
}

impl Default for PipelineConfig {
    fn default() -> Self {
        Self {
            asr: AsrConfig::default(),
            command: CommandConfig::default(),
        }
    }
}

/// One successful hybrid chunk result with its exact route assignment.
#[derive(Clone, Debug, PartialEq)]
pub struct ChunkTranscript {
    /// Assigned backend and time range.
    pub chunk: ChunkPlan,
    /// Transcript returned for this chunk.
    pub transcript: Transcript,
}

/// Result for one speech segment.
#[derive(Clone, Debug, PartialEq)]
pub struct SegmentOutcome {
    /// Index into `VoiceResult::segments`.
    pub segment_index: usize,
    /// Segment start in utterance seconds.
    pub start_seconds: f64,
    /// Segment end in utterance seconds.
    pub end_seconds: f64,
    /// Segment duration in seconds.
    pub duration_seconds: f64,
    /// `true` when the segment was below `AsrConfig::min_segment_ms`.
    pub skipped: bool,
    /// Routing decision (`None` only for skipped segments).
    pub route: Option<RoutePlan>,
    /// Transcript from the first successful backend attempt.
    pub transcript: Option<Transcript>,
    /// Successful results for individual hybrid chunks, in time order. Partial
    /// results are retained if another chunk fails and a full-utterance
    /// fallback is attempted.
    pub chunk_transcripts: Vec<ChunkTranscript>,
    /// `true` when a full-segment fallback was attempted (whether or not it
    /// succeeded).
    pub fallback_used: bool,
    /// Command plan produced from the transcript.
    pub plan: Option<CommandPlan>,
    /// Error message when every attempt failed.
    pub error: Option<String>,
}

impl SegmentOutcome {
    /// Command code of the produced plan (`DSM-CMD v1 …`).
    pub fn command_code(&self) -> Option<&str> {
        self.plan.as_ref().map(|p| p.code.as_str())
    }

    /// One-line route/plan summary for host logs.
    pub fn code_line(&self) -> String {
        let route = self
            .route
            .as_ref()
            .map(|r| r.code_line())
            .unwrap_or_else(|| "skipped".to_string());
        let fallback = if self.fallback_used {
            " fallback=true"
        } else {
            ""
        };
        let (state, detail) = match (&self.transcript, &self.plan, &self.error) {
            (Some(t), Some(plan), _) => (
                "ok",
                format!(
                    "intent={} confidence={:.2} text=\"{}\"{}",
                    plan.intent.code(),
                    plan.confidence,
                    t.text,
                    fallback,
                ),
            ),
            (_, _, Some(err)) => ("err", format!("{err}{fallback}")),
            _ => ("empty", fallback.to_string()),
        };
        format!("segment[{}] {state} {route} {detail}", self.segment_index)
    }
}

/// Aggregated pipeline statistics.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AsrStats {
    /// Segments seen.
    pub segments: usize,
    /// Segments skipped as too short.
    pub skipped: usize,
    /// Segments with a transcript.
    pub succeeded: usize,
    /// Segments where a fallback backend succeeded after a primary failure.
    pub fallbacks_used: usize,
    /// Segments that failed on every attempt.
    pub failed: usize,
    /// Total audio seconds transcribed.
    pub total_audio_seconds: f64,
    /// Total wall-clock milliseconds spent in backends.
    pub total_wall_ms: f64,
}

impl AsrStats {
    /// Overall achieved throughput (audio seconds per wall second).
    pub fn average_speed_x(&self) -> f32 {
        if self.total_wall_ms <= 0.0 {
            return ASR_UNKNOWN_SPEED;
        }
        (self.total_audio_seconds * 1000.0 / self.total_wall_ms) as f32
    }

    /// One-line summary for logs/QA.
    pub fn summary_line(&self) -> String {
        format!(
            "segments={} skipped={} ok={} fallbacks={} failed={} audio_s={:.2} wall_ms={:.1} speed_x={:.1}",
            self.segments,
            self.skipped,
            self.succeeded,
            self.fallbacks_used,
            self.failed,
            self.total_audio_seconds,
            self.total_wall_ms,
            self.average_speed_x(),
        )
    }
}

/// Full pipeline report.
#[derive(Clone, Debug, PartialEq)]
pub struct PipelineReport {
    /// Per-segment results in utterance order.
    pub outcomes: Vec<SegmentOutcome>,
    /// Aggregated stats.
    pub stats: AsrStats,
}

impl PipelineReport {
    /// Plans that were produced (skipped/errored segments excluded).
    pub fn command_plans(&self) -> Vec<&CommandPlan> {
        self.outcomes.iter().filter_map(|o| o.plan.as_ref()).collect()
    }

    /// JSON array of all routes/transcripts/plans for the host or QA.
    pub fn to_json(&self) -> String {
        let mut out = String::from("{\"outcomes\":[");
        for (i, outcome) in self.outcomes.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            out.push('{');
            out.push_str(&format!("\"segment_index\":{},", outcome.segment_index));
            out.push_str(&format!(
                "\"start_seconds\":{:.3},\"end_seconds\":{:.3},\"duration_seconds\":{:.3},\"skipped\":{}",
                outcome.start_seconds,
                outcome.end_seconds,
                outcome.duration_seconds,
                outcome.skipped,
            ));
            match &outcome.route {
                Some(route) => out.push_str(&format!(",\"route\":{}", route.to_json())),
                None => out.push_str(",\"route\":null"),
            }
            match &outcome.transcript {
                Some(t) => out.push_str(&format!(
                    ",\"transcript\":{{\"text\":\"{}\",\"backend\":\"{}\",\"confidence\":{:.2},\"audio_seconds\":{:.3},\"wall_ms\":{:.1}}}",
                    json_escape(&t.text),
                    t.backend.code(),
                    t.confidence,
                    t.audio_seconds,
                    t.wall_ms,
                )),
                None => out.push_str(",\"transcript\":null"),
            }
            out.push_str(&format!(
                ",\"fallback_used\":{},\"chunk_transcripts\":[",
                outcome.fallback_used
            ));
            for (chunk_index, chunk_transcript) in
                outcome.chunk_transcripts.iter().enumerate()
            {
                if chunk_index > 0 {
                    out.push(',');
                }
                let chunk = chunk_transcript.chunk;
                let transcript = &chunk_transcript.transcript;
                let language = transcript
                    .language
                    .as_deref()
                    .map(|language| format!("\"{}\"", json_escape(language)))
                    .unwrap_or_else(|| "null".to_string());
                out.push_str(&format!(
                    "{{\"chunk\":{{\"backend\":\"{}\",\"device\":\"{}\",\"start_seconds\":{:.3},\"end_seconds\":{:.3},\"weight\":{:.3},\"expected_wall_ms\":{:.1}}},\"transcript\":{{\"text\":\"{}\",\"language\":{},\"confidence\":{:.2},\"audio_seconds\":{:.3},\"wall_ms\":{:.1}}}}}",
                    chunk.backend.code(),
                    chunk.device.code(),
                    chunk.start_seconds,
                    chunk.end_seconds,
                    chunk.weight,
                    chunk.expected_wall_ms,
                    json_escape(&transcript.text),
                    language,
                    transcript.confidence,
                    transcript.audio_seconds,
                    transcript.wall_ms,
                ));
            }
            out.push(']');
            match &outcome.plan {
                Some(plan) => out.push_str(&format!(",\"plan\":{}", plan.to_json())),
                None => out.push_str(",\"plan\":null"),
            }
            match &outcome.error {
                Some(err) => out.push_str(&format!(",\"error\":\"{}\"", json_escape(err))),
                None => out.push_str(",\"error\":null"),
            }
            out.push('}');
        }
        out.push_str(&format!(
            "],\"stats\":{{\"segments\":{},\"skipped\":{},\"succeeded\":{},\"fallbacks_used\":{},\"failed\":{},\"total_audio_seconds\":{:.3},\"total_wall_ms\":{:.1},\"average_speed_x\":{:.1}}}}}",
            self.stats.segments,
            self.stats.skipped,
            self.stats.succeeded,
            self.stats.fallbacks_used,
            self.stats.failed,
            self.stats.total_audio_seconds,
            self.stats.total_wall_ms,
            self.stats.average_speed_x(),
        ));
        out
    }
}

struct RouteTranscription {
    transcript: Option<Transcript>,
    chunk_transcripts: Vec<ChunkTranscript>,
    fallback_used: bool,
    fallback_succeeded: bool,
    error: Option<String>,
}

fn validate_backend_transcript(
    transcript: &Transcript,
    expected_backend: AsrBackendKind,
    request: &AsrRequest<'_>,
) -> std::result::Result<(), String> {
    if transcript.backend != expected_backend {
        return Err(format!(
            "backend {} returned transcript tagged {}",
            expected_backend.code(),
            transcript.backend.code()
        ));
    }

    if !transcript.confidence.is_finite() || !(0.0..=1.0).contains(&transcript.confidence) {
        return Err(format!(
            "backend {} returned invalid confidence {} (expected finite 0..=1)",
            expected_backend.code(),
            transcript.confidence
        ));
    }

    let request_seconds = request.audio_seconds();
    let one_sample_seconds = if request.sample_rate == 0 {
        0.0
    } else {
        1.0 / request.sample_rate as f32
    };
    let maximum_audio_seconds = request_seconds + one_sample_seconds;
    if !transcript.audio_seconds.is_finite()
        || transcript.audio_seconds <= 0.0
        || transcript.audio_seconds > maximum_audio_seconds
    {
        return Err(format!(
            "backend {} returned invalid audio duration {} for a {}s request (maximum {}s)",
            expected_backend.code(),
            transcript.audio_seconds,
            request_seconds,
            maximum_audio_seconds
        ));
    }

    if !transcript.wall_ms.is_finite() || transcript.wall_ms < 0.0 {
        return Err(format!(
            "backend {} returned invalid wall time {} ms (expected finite and non-negative)",
            expected_backend.code(),
            transcript.wall_ms
        ));
    }

    Ok(())
}

fn sample_index_at(seconds: f32, sample_rate: u32, sample_count: usize) -> usize {
    (f64::from(seconds) * f64::from(sample_rate))
        .round()
        .clamp(0.0, sample_count as f64) as usize
}

fn hybrid_chunk_requests<'a>(
    samples: &'a [f32],
    sample_rate: u32,
    audio_seconds: f64,
    route: &RoutePlan,
    config: &AsrConfig,
) -> std::result::Result<Vec<AsrChunkRequest<'a>>, String> {
    if route.chunks.len() < 2 {
        return Err("hybrid route must contain at least two chunks".to_string());
    }

    let route_duration = route.audio_seconds;
    let mut previous_end = 0_usize;
    let mut requests = Vec::with_capacity(route.chunks.len());
    for (index, chunk) in route.chunks.iter().enumerate() {
        if !chunk.start_seconds.is_finite()
            || !chunk.end_seconds.is_finite()
            || chunk.start_seconds < 0.0
            || chunk.end_seconds <= chunk.start_seconds
            || chunk.end_seconds > route_duration + 0.001
            || chunk.device != chunk.backend.device()
        {
            return Err(format!("invalid hybrid chunk {} in route", index));
        }

        let is_last = index + 1 == route.chunks.len();
        let start = sample_index_at(chunk.start_seconds, sample_rate, samples.len());
        let end = if is_last {
            if (chunk.end_seconds - route_duration).abs() > 0.001 {
                return Err("last hybrid chunk does not end at the utterance boundary".to_string());
            }
            samples.len()
        } else {
            sample_index_at(chunk.end_seconds, sample_rate, samples.len())
        };
        if start != previous_end {
            return Err(format!(
                "hybrid chunk {} leaves a sample gap or overlap",
                index
            ));
        }
        if end <= start {
            return Err(format!("hybrid chunk {} contains no audio samples", index));
        }

        requests.push(AsrChunkRequest {
            chunk: *chunk,
            request: AsrRequest {
                samples: &samples[start..end],
                sample_rate,
                language: config.language,
                short_command: audio_seconds <= f64::from(config.short_command_secs),
            },
        });
        previous_end = end;
    }
    if previous_end != samples.len() {
        return Err("hybrid chunks do not cover the full utterance".to_string());
    }
    Ok(requests)
}

fn aggregate_chunk_transcripts(
    chunks: &[ChunkTranscript],
    audio_seconds: f32,
    wall_ms: f64,
) -> Transcript {
    let first = &chunks[0].transcript;
    let text = chunks
        .iter()
        .map(|chunk| chunk.transcript.text.trim())
        .filter(|text| !text.is_empty())
        .collect::<Vec<_>>()
        .join(" ");

    let first_language = first.language.as_ref();
    let language = first_language.and_then(|language| {
        chunks
            .iter()
            .all(|chunk| chunk.transcript.language.as_ref() == Some(language))
            .then(|| language.clone())
    });

    let total_weight: f64 = chunks
        .iter()
        .map(|chunk| f64::from(chunk.chunk.end_seconds - chunk.chunk.start_seconds))
        .sum();
    let confidence = if total_weight > 0.0 {
        let weighted: f64 = chunks
            .iter()
            .map(|chunk| {
                f64::from(chunk.transcript.confidence)
                    * f64::from(chunk.chunk.end_seconds - chunk.chunk.start_seconds)
            })
            .sum();
        (weighted / total_weight) as f32
    } else {
        0.0
    };

    Transcript {
        text,
        language,
        confidence,
        backend: first.backend,
        audio_seconds,
        wall_ms,
    }
}

fn transcribe_with_route(
    samples: &[f32],
    sample_rate: u32,
    audio_seconds: f64,
    route: &RoutePlan,
    engine: &dyn AsrEngine,
    config: &AsrConfig,
) -> RouteTranscription {
    let mut transcript = None;
    let mut chunk_transcripts = Vec::new();
    let mut errors = Vec::new();

    if route.choice == RouteChoice::HybridCpuVulkan {
        match hybrid_chunk_requests(samples, sample_rate, audio_seconds, route, config) {
            Ok(requests) => {
                let started = Instant::now();
                let results = engine.transcribe_chunks(&requests);
                let elapsed_ms = started.elapsed().as_secs_f64() * 1000.0;
                let result_count = results.len();
                if result_count != requests.len() {
                    errors.push(format!(
                        "ASR engine returned {result_count} chunk results for {} requests",
                        requests.len()
                    ));
                }

                for (chunk_request, result) in requests.iter().zip(results) {
                    match result {
                        Ok(result) => match validate_backend_transcript(
                            &result,
                            chunk_request.chunk.backend,
                            &chunk_request.request,
                        ) {
                            Ok(()) => chunk_transcripts.push(ChunkTranscript {
                                chunk: chunk_request.chunk,
                                transcript: result,
                            }),
                            Err(err) => errors.push(format!(
                                "chunk {} ({:.2}-{:.2}s) returned an invalid transcript: {err}",
                                chunk_request.chunk.backend.code(),
                                chunk_request.chunk.start_seconds,
                                chunk_request.chunk.end_seconds
                            )),
                        },
                        Err(err) => errors.push(format!(
                            "chunk {} ({:.2}-{:.2}s) failed: {err}",
                            chunk_request.chunk.backend.code(),
                            chunk_request.chunk.start_seconds,
                            chunk_request.chunk.end_seconds
                        )),
                    }
                }

                if result_count == requests.len()
                    && errors.is_empty()
                    && chunk_transcripts.len() == requests.len()
                {
                    transcript = Some(aggregate_chunk_transcripts(
                        &chunk_transcripts,
                        samples.len() as f32 / sample_rate as f32,
                        elapsed_ms,
                    ));
                }
            }
            Err(err) => errors.push(err),
        }
    } else if let Some(backend) = route.primary {
        let request = AsrRequest {
            samples,
            sample_rate,
            language: config.language,
            short_command: audio_seconds <= f64::from(config.short_command_secs),
        };
        match engine.transcribe(backend, &request) {
            Ok(result) => match validate_backend_transcript(&result, backend, &request) {
                Ok(()) => transcript = Some(result),
                Err(err) => errors.push(err),
            },
            Err(err) => errors.push(format!("backend {} failed: {err}", backend.code())),
        }
    } else {
        errors.push("route has no primary backend".to_string());
    }

    let mut fallback_used = false;
    let mut fallback_succeeded = false;
    if transcript.is_none() {
        let request = AsrRequest {
            samples,
            sample_rate,
            language: config.language,
            short_command: audio_seconds <= f64::from(config.short_command_secs),
        };
        for backend in &route.fallbacks {
            fallback_used = true;
            match engine.transcribe(*backend, &request) {
                Ok(result) => match validate_backend_transcript(&result, *backend, &request) {
                    Ok(()) => {
                        transcript = Some(result);
                        fallback_succeeded = true;
                        break;
                    }
                    Err(err) => errors.push(format!("fallback transcript rejected: {err}")),
                },
                Err(err) => errors.push(format!("fallback {} failed: {err}", backend.code())),
            }
        }
    }

    let error = if transcript.is_none() {
        Some(if errors.is_empty() {
            "no backend was attempted".to_string()
        } else {
            errors.join("; ")
        })
    } else {
        None
    };

    RouteTranscription {
        transcript,
        chunk_transcripts,
        fallback_used,
        fallback_succeeded,
        error,
    }
}

/// Runs the deterministic pipeline: every speech segment of a [`VoiceResult`]
/// is routed across the host backends, transcribed (primary + fallbacks) and
/// converted into a [`CommandPlan`].
///
/// `voice.voice_only` supplies clean mono 16 kHz audio, `voice.segments`
/// supplies timing. Invalid sample rates/configs return errors instead of
/// panicking; per-segment backend failures are recorded in the outcome.
pub fn run_pipeline(
    voice: &VoiceResult,
    engine: &dyn AsrEngine,
    config: &PipelineConfig,
) -> Result<PipelineReport> {
    let asr = config.asr.validate()?;
    if voice.sample_rate != VOICE_SAMPLE_RATE {
        return Err(AudioError::InvalidArgument(format!(
            "run_pipeline needs 16 kHz voice audio, got {} Hz",
            voice.sample_rate
        )));
    }
    if voice.voice_only.channels() != 1 {
        return Err(AudioError::InvalidArgument(
            "voice_only must be mono for ASR".to_string(),
        ));
    }
    let samples = voice.voice_only.samples();
    let backends = engine.backends();
    let cpu_load = engine.cpu_load();

    let mut outcomes = Vec::with_capacity(voice.segments.len());
    let mut stats = AsrStats::default();

    for (index, segment) in voice.segments.iter().enumerate() {
        let duration = segment.duration_seconds();
        stats.segments += 1;
        let start = segment.start_sample.min(samples.len());
        let end = segment.end_sample.min(samples.len()).max(start);
        let slice = &samples[start..end];
        let audio_seconds = slice.len() as f64 / f64::from(voice.sample_rate);
        if audio_seconds * 1000.0 < f64::from(asr.min_segment_ms) {
            stats.skipped += 1;
            outcomes.push(SegmentOutcome {
                segment_index: index,
                start_seconds: segment.start_seconds,
                end_seconds: segment.end_seconds,
                duration_seconds: duration,
                skipped: true,
                route: None,
                transcript: None,
                chunk_transcripts: Vec::new(),
                fallback_used: false,
                plan: None,
                error: None,
            });
            continue;
        }
        let route = match route_request(audio_seconds as f32, cpu_load, &backends, &asr) {
            Ok(route) => route,
            Err(err) => {
                stats.failed += 1;
                outcomes.push(SegmentOutcome {
                    segment_index: index,
                    start_seconds: segment.start_seconds,
                    end_seconds: segment.end_seconds,
                    duration_seconds: duration,
                    skipped: false,
                    route: None,
                    transcript: None,
                    chunk_transcripts: Vec::new(),
                    fallback_used: false,
                    plan: None,
                    error: Some(err.to_string()),
                });
                continue;
            }
        };
        let result = transcribe_with_route(
            slice,
            voice.sample_rate,
            audio_seconds,
            &route,
            engine,
            &asr,
        );
        let plan = result
            .transcript
            .as_ref()
            .map(|transcript| transcript.plan(config.command));
        if result.fallback_succeeded {
            stats.fallbacks_used += 1;
        }
        if let Some(t) = &result.transcript {
            stats.succeeded += 1;
            stats.total_audio_seconds += f64::from(t.audio_seconds);
            stats.total_wall_ms += t.wall_ms;
        } else {
            stats.failed += 1;
        }
        outcomes.push(SegmentOutcome {
            segment_index: index,
            start_seconds: segment.start_seconds,
            end_seconds: segment.end_seconds,
            duration_seconds: duration,
            skipped: false,
            route: Some(route),
            transcript: result.transcript,
            chunk_transcripts: result.chunk_transcripts,
            fallback_used: result.fallback_used,
            plan,
            error: result.error,
        });
    }

    Ok(PipelineReport { outcomes, stats })
}

/// Convenience: route + transcribe a single mono buffer without a
/// [`VoiceResult`].
pub fn recognize_samples(
    samples: &[f32],
    engine: &dyn AsrEngine,
    config: &PipelineConfig,
) -> Result<SegmentOutcome> {
    let asr = config.asr.validate()?;
    if samples.is_empty() {
        return Ok(SegmentOutcome {
            segment_index: 0,
            start_seconds: 0.0,
            end_seconds: 0.0,
            duration_seconds: 0.0,
            skipped: true,
            route: None,
            transcript: None,
            chunk_transcripts: Vec::new(),
            fallback_used: false,
            plan: None,
            error: None,
        });
    }
    let duration = samples.len() as f64 / f64::from(VOICE_SAMPLE_RATE);
    let route = route_request(duration as f32, engine.cpu_load(), &engine.backends(), &asr)?;
    let result = transcribe_with_route(
        samples,
        VOICE_SAMPLE_RATE,
        duration,
        &route,
        engine,
        &asr,
    );
    let plan = result
        .transcript
        .as_ref()
        .map(|transcript| transcript.plan(config.command));
    Ok(SegmentOutcome {
        segment_index: 0,
        start_seconds: 0.0,
        end_seconds: duration,
        duration_seconds: duration,
        skipped: false,
        route: Some(route),
        transcript: result.transcript,
        chunk_transcripts: result.chunk_transcripts,
        fallback_used: result.fallback_used,
        plan,
        error: result.error,
    })
}

/// Segment durations only (helper for hosts that log without recognition).
pub fn segment_durations(segments: &[SpeechSegment]) -> Vec<f64> {
    segments.iter().map(|s| s.duration_seconds()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::command::CommandIntent;

    fn backends(cpu_warm: bool, gpu_available: bool, gpu_warm: bool) -> Vec<BackendStatus> {
        let mut list = vec![BackendStatus::tinyasr_ready(cpu_warm, 40.0)];
        if gpu_available {
            list.push(BackendStatus::whisper_vulkan_ready(gpu_warm, 12.0));
        }
        list
    }

    #[test]
    fn short_commands_prefer_warm_cpu_worker() {
        let cfg = AsrConfig::default();
        let plan = route_request(2.5, 0.10, &backends(true, true, true), &cfg).unwrap();
        assert_eq!(plan.primary, Some(AsrBackendKind::TinyAsrCpu));
        assert_eq!(plan.choice, RouteChoice::Cpu);
        assert_eq!(plan.fallbacks, vec![AsrBackendKind::WhisperVulkan]);
        assert_eq!(plan.chunks.len(), 1);
        assert_eq!(plan.chunks[0].backend, AsrBackendKind::TinyAsrCpu);
        assert!(plan.expected_wall_ms > 0.0);
        assert!(plan.code_line().contains("primary=tinyasr_cpu"));
    }

    #[test]
    fn long_audio_offloads_to_gpu_when_cpu_busy_or_gpu_warm() {
        let cfg = AsrConfig::default();
        let busy = route_request(30.0, 0.90, &backends(true, true, false), &cfg).unwrap();
        assert_eq!(busy.primary, Some(AsrBackendKind::WhisperVulkan));
        assert_eq!(busy.choice, RouteChoice::Vulkan);
        assert!(busy.reason.contains("cpu busy"));

        let warm_gpu = route_request(30.0, 0.10, &backends(true, true, true), &cfg).unwrap();
        assert_eq!(warm_gpu.primary, Some(AsrBackendKind::WhisperVulkan));
        assert!(!warm_gpu.reason.contains("cpu busy"));

        let no_gpu = route_request(30.0, 0.90, &backends(true, false, false), &cfg).unwrap();
        assert_eq!(no_gpu.primary, Some(AsrBackendKind::TinyAsrCpu));
        assert_eq!(no_gpu.choice, RouteChoice::Cpu);
    }

    #[test]
    fn cold_gpu_is_avoided_for_short_commands_when_cpu_exists() {
        let cfg = AsrConfig { allow_cold_gpu: false, ..AsrConfig::default() };
        let plan = route_request(1.5, 0.2, &backends(true, true, false), &cfg).unwrap();
        assert_eq!(plan.primary, Some(AsrBackendKind::TinyAsrCpu));

        let long = route_request(60.0, 0.2, &backends(true, true, false), &cfg).unwrap();
        // cold gpu not allowed → CPU remains primary, GPU is a fallback
        assert_eq!(long.primary, Some(AsrBackendKind::TinyAsrCpu));
        assert!(long.fallbacks.contains(&AsrBackendKind::WhisperVulkan));
    }

    #[test]
    fn hybrid_split_balances_by_measured_speed() {
        let cfg = AsrConfig::default();
        let list = vec![
            BackendStatus::tinyasr_ready(true, 10.0),
            BackendStatus::whisper_vulkan_ready(true, 40.0),
        ];
        let plan = route_request(90.0, 0.4, &list, &cfg).unwrap();
        assert_eq!(plan.choice, RouteChoice::HybridCpuVulkan);
        assert_eq!(plan.chunks.len(), 2);
        assert_eq!(plan.chunks[0].backend, AsrBackendKind::WhisperVulkan);
        assert_eq!(plan.chunks[1].backend, AsrBackendKind::TinyAsrCpu);
        assert!((plan.chunks[0].weight - 0.8).abs() < 0.01);
        assert!((plan.chunks[0].end_seconds - 72.0).abs() < 0.05);
        assert!((plan.chunks[1].start_seconds - 72.0).abs() < 0.05);
        let a = plan.chunks[0].expected_wall_ms;
        let b = plan.chunks[1].expected_wall_ms;
        assert!((a - b).abs() < 200.0, "wall {a} vs {b}");
        let json = plan.to_json();
        assert!(json.contains("\"choice\":\"hybrid_cpu_vulkan\""));
        assert!(json.contains("\"device\":\"vulkan_gpu\""));
    }

    #[test]
    fn hybrid_requires_measured_speeds_on_both_devices() {
        let cfg = AsrConfig::default();
        let list = vec![
            BackendStatus::tinyasr_ready(true, 0.0), // never measured
            BackendStatus::whisper_vulkan_ready(true, 12.0),
        ];
        let plan = route_request(60.0, 0.2, &list, &cfg).unwrap();
        assert_eq!(plan.choice, RouteChoice::Vulkan);
        assert_eq!(plan.expected_wall_ms, 5000.0); // 60 s / 12×
        assert_eq!(plan.fallbacks, vec![AsrBackendKind::TinyAsrCpu]);
    }

    #[test]
    fn validation_and_language_filtering() {
        let cfg = AsrConfig { short_command_secs: 0.05, ..AsrConfig::default() };
        assert!(route_request(1.0, 0.0, &backends(true, false, false), &cfg).is_err());

        let en_only = BackendStatus {
            kind: AsrBackendKind::WhisperCpu,
            available: true,
            warm: true,
            languages: AsrLanguages { russian: false, english: true },
            speed_x: 6.0,
            ram_mib: 0.0,
            busy_jobs: 0,
            max_audio_seconds: None,
        };
        let err = route_request(2.0, 0.0, &[en_only.clone()], &AsrConfig::default()).unwrap_err();
        assert!(matches!(err, AudioError::Unsupported(_)));
        let plan = route_request(
            2.0,
            0.0,
            &[en_only],
            &AsrConfig { language: AsrLanguage::English, ..AsrConfig::default() },
        )
        .unwrap();
        assert_eq!(plan.primary, Some(AsrBackendKind::WhisperCpu));

        // per-backend audio limit
        let limited = BackendStatus {
            max_audio_seconds: Some(10.0),
            ..BackendStatus::tinyasr_ready(true, 40.0)
        };
        assert!(route_request(30.0, 0.0, &[limited], &AsrConfig::default()).is_err());
    }

    #[test]
    fn rejects_invalid_host_metrics_and_duplicate_backend_statuses() {
        let cfg = AsrConfig::default();
        let base = BackendStatus::tinyasr_ready(true, 40.0);
        let invalid_statuses = [
            BackendStatus { speed_x: f32::NAN, ..base.clone() },
            BackendStatus { speed_x: f32::INFINITY, ..base.clone() },
            BackendStatus { speed_x: -1.0, ..base.clone() },
            BackendStatus { ram_mib: f32::NAN, ..base.clone() },
            BackendStatus { ram_mib: -1.0, ..base.clone() },
            BackendStatus { max_audio_seconds: Some(f32::NAN), ..base.clone() },
            BackendStatus { max_audio_seconds: Some(f32::INFINITY), ..base.clone() },
            BackendStatus { max_audio_seconds: Some(-1.0), ..base.clone() },
        ];
        for status in invalid_statuses {
            let err = route_request(2.0, 0.0, &[status], &cfg).unwrap_err();
            assert!(matches!(err, AudioError::InvalidArgument(_)));
        }

        for cpu_load in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            let err = route_request(2.0, cpu_load, &[base.clone()], &cfg).unwrap_err();
            assert!(matches!(err, AudioError::InvalidArgument(_)));
        }

        let err = route_request(2.0, 0.0, &[base.clone(), base.clone()], &cfg).unwrap_err();
        assert!(matches!(err, AudioError::InvalidArgument(_)));

        // Zero remains a valid "not measured" speed sentinel.
        let not_measured = BackendStatus::tinyasr_ready(true, ASR_UNKNOWN_SPEED);
        assert!(route_request(2.0, 0.0, &[not_measured], &cfg).is_ok());
    }

    #[test]
    fn transcript_plans_route_to_commands() {
        let transcript = Transcript {
            text: "включи ютуб".to_string(),
            language: Some("ru".to_string()),
            confidence: 0.9,
            backend: AsrBackendKind::TinyAsrCpu,
            audio_seconds: 1.8,
            wall_ms: 45.0,
        };
        assert!((transcript.speed_x() - 40.0).abs() < 0.01);
        assert!(transcript.has_text());
        let plan = transcript.plan(CommandConfig::default());
        assert_eq!(plan.intent, CommandIntent::OpenSite);
        assert!(plan.code.contains("OPEN_URL browser=default"));

        let wake = Transcript {
            text: "Джарвис, убавь звук".to_string(),
            ..transcript
        };
        assert_eq!(wake.plan(CommandConfig::default()).intent, CommandIntent::VolumeDown);
    }

    #[test]
    fn backend_codes_and_devices_are_stable() {
        assert_eq!(AsrBackendKind::TinyAsrCpu.code(), "tinyasr_cpu");
        assert_eq!(AsrBackendKind::WhisperVulkan.code(), "whisper_vulkan");
        assert_eq!(AsrBackendKind::WhisperVulkan.device(), ComputeDevice::Vulkan);
        assert_eq!(AsrBackendKind::VoskCpu.device(), ComputeDevice::Cpu);
        assert!(AsrBackendKind::TinyAsrCpu.preferred_for_short());
        assert!(!AsrBackendKind::WhisperVulkan.preferred_for_short());
        assert_eq!(ASR_SCHEMA, "dsm.asr.v1");
        assert_eq!(AsrLanguage::Auto.code(), "auto");
        assert_eq!(segment_durations(&[]).len(), 0);
    }
}
