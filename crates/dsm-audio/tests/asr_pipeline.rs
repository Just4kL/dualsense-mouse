//! Integration tests for the pure ASR orchestration pipeline
//! (`dsm_audio::asr`): `voice → route → (fallback) → transcript → DSM-CMD`.

use std::cell::RefCell;
use std::collections::VecDeque;

use dsm_audio::asr::{
    recognize_samples, route_request, run_pipeline, AsrBackendKind, AsrConfig, AsrEngine,
    AsrLanguages, AsrRequest, AsrStats, BackendStatus, PipelineConfig, RouteChoice,
};
use dsm_audio::command::CommandIntent;
use dsm_audio::{
    enhance_voice, AudioBuffer, AudioError, SpeechSegment, VoiceConfig, VoiceReport, VoiceResult,
};

#[derive(Clone, Copy)]
struct TranscriptMetadata {
    confidence: f32,
    audio_seconds: f32,
    wall_ms: f64,
}

struct FakeEngine {
    backends: Vec<BackendStatus>,
    load: f32,
    fail_first: usize,
    calls: RefCell<Vec<AsrBackendKind>>,
    request_sizes: RefCell<Vec<usize>>,
    request_sample_fingerprints: RefCell<Vec<u64>>,
    transcripts: RefCell<VecDeque<String>>,
    transcript_metadata: RefCell<VecDeque<TranscriptMetadata>>,
    wall_ms: f64,
}

impl FakeEngine {
    fn new(backends: Vec<BackendStatus>, transcripts: Vec<&str>) -> Self {
        Self {
            backends,
            load: 0.1,
            fail_first: 0,
            calls: RefCell::new(Vec::new()),
            request_sizes: RefCell::new(Vec::new()),
            request_sample_fingerprints: RefCell::new(Vec::new()),
            transcripts: RefCell::new(transcripts.into_iter().map(String::from).collect()),
            transcript_metadata: RefCell::new(VecDeque::new()),
            wall_ms: 40.0,
        }
    }

    fn next(&self) -> Option<String> {
        self.transcripts.borrow_mut().pop_front()
    }
}

fn sample_fingerprint(samples: &[f32]) -> u64 {
    samples.iter().fold(0xcbf29ce484222325_u64, |hash, &sample| {
        (hash ^ u64::from(sample.to_bits())).wrapping_mul(1_099_511_628_211)
    })
}

impl AsrEngine for FakeEngine {
    fn backends(&self) -> Vec<BackendStatus> {
        self.backends.clone()
    }

    fn cpu_load(&self) -> f32 {
        self.load
    }

    fn transcribe(&self, backend: AsrBackendKind, request: &AsrRequest<'_>) -> Result<dsm_audio::Transcript, AudioError> {
        self.calls.borrow_mut().push(backend);
        self.request_sizes.borrow_mut().push(request.samples.len());
        self.request_sample_fingerprints
            .borrow_mut()
            .push(sample_fingerprint(request.samples));
        let attempts = self.calls.borrow().len();
        if attempts <= self.fail_first {
            return Err(AudioError::Output(format!("{} unavailable", backend.code())));
        }
        let text = self
            .next()
            .ok_or_else(|| AudioError::Output("script exhausted".to_string()))?;
        let metadata = self
            .transcript_metadata
            .borrow_mut()
            .pop_front()
            .unwrap_or(TranscriptMetadata {
                confidence: 0.9,
                audio_seconds: request.audio_seconds(),
                wall_ms: self.wall_ms,
            });
        Ok(dsm_audio::Transcript {
            text,
            language: Some("ru".to_string()),
            confidence: metadata.confidence,
            backend,
            audio_seconds: metadata.audio_seconds,
            wall_ms: metadata.wall_ms,
        })
    }
}

/// Deterministic synthetic "speech": two phrases with a gap, harmonics through
/// formant-like shaping (same idea as `voice_probe --self-test`).
fn synthetic_speech() -> AudioBuffer {
    let rate = 16_000_u32;
    let total = 40_000_usize; // 2.5 s
    let mut samples = Vec::with_capacity(total);
    let mut state = 0x5EED_1234_5678_9ABC_u64;
    for i in 0..total {
        let t = i as f64 / rate as f64;
        let in_speech = (0.30..1.20).contains(&t) || (1.45..2.35).contains(&t);
        let value = if in_speech {
            let f0 = if t < 1.3 { 125.0 } else { 175.0 };
            let mut v = 0.0;
            for h in 1..14 {
                let amp = 1.0 / (h as f64);
                let formant = ((h as f64 * f0 - 550.0) / 300.0).powi(2)
                    + ((h as f64 * f0 - 1700.0) / 700.0).powi(2);
                let gain = 1.0 / (1.0 + formant);
                v += amp * gain * (std::f64::consts::TAU * f0 * h as f64 * t).sin();
            }
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            let noise = (((state >> 33) & 0xFFFF) as f64 / 32_768.0 - 1.0) * 0.03;
            (v * 0.32 + noise).clamp(-0.95, 0.95)
        } else {
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (((state >> 33) & 0xFFFF) as f64 / 32_768.0 - 1.0) * 0.02
        };
        samples.push(value as f32);
    }
    AudioBuffer::mono(rate, samples).expect("valid speech buffer")
}

fn voice_from_full_segment(samples: &[f32]) -> VoiceResult {
    let duration = samples.len() as f64 / 16_000.0;
    let audio = AudioBuffer::mono(16_000, samples.to_vec()).expect("valid 16 kHz audio");
    VoiceResult {
        sample_rate: 16_000,
        enhanced: audio.clone(),
        voice_only: audio,
        segments: vec![SpeechSegment {
            start_seconds: 0.0,
            end_seconds: duration,
            start_sample: 0,
            end_sample: samples.len(),
            peak_snr_db: 20.0,
            mean_snr_db: 15.0,
        }],
        report: VoiceReport {
            input_sample_rate: 16_000,
            input_channels: 1,
            input_duration_seconds: duration,
            output_sample_rate: 16_000,
            output_frames: samples.len(),
            input_rms_dbfs: -10.0,
            output_rms_dbfs: -10.0,
            noise_floor_before_dbfs: -60.0,
            noise_floor_after_dbfs: -60.0,
            noise_attenuation_db: 0.0,
            speech_rms_before_dbfs: -10.0,
            speech_rms_after_dbfs: -10.0,
            speech_seconds: duration,
            noise_seconds: 0.0,
            speech_ratio: 1.0,
            segment_count: 1,
            frame_snr_db: Vec::new(),
        },
    }
}

#[test]
fn voice_pipeline_routes_short_commands_to_cpu_and_emits_dsm_cmd() {
    let voice = enhance_voice(&synthetic_speech(), VoiceConfig::default()).expect("enhance");
    assert!(voice.segments.len() >= 2, "expected ≥2 segments");

    let engine = FakeEngine::new(
        vec![
            BackendStatus::tinyasr_ready(true, 40.0),
            BackendStatus::whisper_vulkan_ready(true, 12.0),
        ],
        vec!["включи ютуб", "убавь звук"],
    );
    let config = PipelineConfig::default();
    let report = run_pipeline(&voice, &engine, &config).expect("pipeline");

    assert_eq!(report.outcomes.len(), voice.segments.len());
    assert_eq!(report.stats.segments, voice.segments.len());
    assert!(report.stats.succeeded >= 2);
    assert_eq!(report.stats.fallbacks_used, 0);
    assert!(report.stats.total_wall_ms > 0.0);
    assert!(report.stats.average_speed_x() > 0.0);

    let first = report
        .outcomes
        .iter()
        .find(|o| o.plan.as_ref().is_some_and(|p| p.intent == CommandIntent::OpenSite))
        .expect("youtube plan");
    assert_eq!(first.route.as_ref().unwrap().primary, Some(AsrBackendKind::TinyAsrCpu));
    assert_eq!(first.route.as_ref().unwrap().choice, RouteChoice::Cpu);
    let code = first.command_code().expect("plan code");
    assert!(code.starts_with("DSM-CMD v1"));
    assert!(code.contains("OPEN_URL browser=default url=\"https://www.youtube.com/\""));
    assert_eq!(first.transcript.as_ref().unwrap().backend, AsrBackendKind::TinyAsrCpu);

    let second = report
        .outcomes
        .iter()
        .find(|o| o.plan.as_ref().is_some_and(|p| p.intent == CommandIntent::VolumeDown))
        .expect("volume plan");
    assert!(second.command_code().unwrap().contains("VOLUME_STEP delta_percent=-10"));

    let json = report.to_json();
    assert!(json.starts_with("{\"outcomes\":["));
    assert!(json.ends_with('}'));
    assert!(json.contains("\"choice\":\"cpu\""));
    assert!(json.contains("\"backend\":\"tinyasr_cpu\""));
    assert!(json.contains("\"fallback_used\":false"));
    assert!(json.contains("\"chunk_transcripts\":[]"));
    assert!(json.contains("\"stats\":{"));
    assert!(json.contains("https://www.youtube.com/"));
    // Sensitive requests stay private through the pipeline.
    let engine = FakeEngine::new(
        vec![BackendStatus::tinyasr_ready(true, 40.0)],
        vec!["включи порно"],
    );
    let one_segment_voice = {
        let mut v = voice.clone();
        v.segments.truncate(1);
        v
    };
    let report = run_pipeline(&one_segment_voice, &engine, &config).expect("pipeline sensitive");
    let outcome = &report.outcomes[0];
    let plan = outcome.plan.as_ref().expect("sensitive plan");
    assert_eq!(plan.privacy, dsm_audio::PrivacyMode::Private);
    assert!(plan.code.contains("WEB_SEARCH engine=duckduckgo browser=incognito"));
    assert!(!plan.reply.to_lowercase().contains("порн"));
}

#[test]
fn fallback_backend_used_when_primary_fails() {
    let voice = enhance_voice(&synthetic_speech(), VoiceConfig::default()).expect("enhance");
    let engine = FakeEngine::new(
        vec![
            BackendStatus::tinyasr_ready(true, 40.0),
            BackendStatus::whisper_vulkan_ready(true, 12.0),
        ],
        vec!["включи ютуб"],
    );
    // force one failing primary attempt
    let engine = FakeEngine {
        fail_first: 1,
        ..engine
    };
    let report = run_pipeline(&voice, &engine, &PipelineConfig::default()).expect("pipeline");
    let ok = report
        .outcomes
        .iter()
        .find(|o| o.transcript.is_some())
        .expect("one transcript after fallback");
    assert_eq!(ok.route.as_ref().unwrap().primary, Some(AsrBackendKind::TinyAsrCpu));
    assert_eq!(ok.transcript.as_ref().unwrap().backend, AsrBackendKind::WhisperVulkan);
    assert_eq!(report.stats.fallbacks_used, 1);
    assert!(report
        .outcomes
        .iter()
        .any(|o| o.error.as_deref().is_some_and(|e| e.contains("script exhausted"))));
}

#[test]
fn invalid_backend_transcript_metadata_is_rejected_and_falls_back() {
    let samples = vec![0.1_f32; 2 * 16_000];
    let valid_fallback = TranscriptMetadata {
        confidence: 0.8,
        audio_seconds: 2.0,
        wall_ms: 25.0,
    };
    let invalid_metadata = [
        TranscriptMetadata {
            confidence: f32::NAN,
            ..valid_fallback
        },
        TranscriptMetadata {
            confidence: 1.01,
            ..valid_fallback
        },
        TranscriptMetadata {
            confidence: -0.01,
            ..valid_fallback
        },
        TranscriptMetadata {
            audio_seconds: f32::NAN,
            ..valid_fallback
        },
        TranscriptMetadata {
            audio_seconds: 0.0,
            ..valid_fallback
        },
        TranscriptMetadata {
            audio_seconds: 2.001,
            ..valid_fallback
        },
        TranscriptMetadata {
            wall_ms: f64::NAN,
            ..valid_fallback
        },
        TranscriptMetadata {
            wall_ms: -1.0,
            ..valid_fallback
        },
    ];

    for invalid in invalid_metadata {
        let engine = FakeEngine::new(
            vec![
                BackendStatus::tinyasr_ready(true, 40.0),
                BackendStatus::whisper_vulkan_ready(true, 12.0),
            ],
            vec!["must not be planned", "включи ютуб"],
        );
        engine
            .transcript_metadata
            .borrow_mut()
            .extend([invalid, valid_fallback]);

        let voice = voice_from_full_segment(&samples);
        let report = run_pipeline(&voice, &engine, &PipelineConfig::default())
            .expect("invalid backend result should trigger fallback");
        let outcome = &report.outcomes[0];
        assert_eq!(
            engine.calls.borrow().as_slice(),
            &[AsrBackendKind::TinyAsrCpu, AsrBackendKind::WhisperVulkan]
        );
        assert!(outcome.fallback_used);
        assert_eq!(
            outcome.transcript.as_ref().unwrap().text,
            "включи ютуб"
        );
        assert_eq!(
            outcome.transcript.as_ref().unwrap().backend,
            AsrBackendKind::WhisperVulkan
        );
        assert!(outcome.plan.is_some());
        assert!(outcome.error.is_none());
        assert_eq!(report.stats.succeeded, 1);
        assert_eq!(report.stats.fallbacks_used, 1);
        assert!((report.stats.total_audio_seconds - 2.0).abs() < 0.001);
        assert_eq!(report.stats.total_wall_ms, 25.0);
        let json = report.to_json();
        assert!(!json.contains("NaN"));
        assert!(json.contains("\"fallback_used\":true"));
    }

    // A malformed fallback must be rejected too; the next candidate may still
    // produce a usable transcript.
    let engine = FakeEngine {
        fail_first: 1,
        ..FakeEngine::new(
            vec![
                BackendStatus::tinyasr_ready(true, 40.0),
                BackendStatus {
                    kind: AsrBackendKind::WhisperCpu,
                    speed_x: 8.0,
                    ..BackendStatus::tinyasr_ready(true, 8.0)
                },
                BackendStatus::whisper_vulkan_ready(true, 12.0),
            ],
            vec!["invalid fallback", "valid fallback"],
        )
    };
    engine
        .transcript_metadata
        .borrow_mut()
        .extend([
            TranscriptMetadata {
                confidence: f32::NAN,
                audio_seconds: 2.0,
                wall_ms: 20.0,
            },
            valid_fallback,
        ]);
    let voice = voice_from_full_segment(&samples);
    let report = run_pipeline(&voice, &engine, &PipelineConfig::default())
        .expect("next fallback should recover from invalid metadata");
    let outcome = &report.outcomes[0];
    assert_eq!(
        engine.calls.borrow().as_slice(),
        &[
            AsrBackendKind::TinyAsrCpu,
            AsrBackendKind::WhisperCpu,
            AsrBackendKind::WhisperVulkan,
        ]
    );
    assert_eq!(outcome.transcript.as_ref().unwrap().text, "valid fallback");
    assert_eq!(
        outcome.transcript.as_ref().unwrap().backend,
        AsrBackendKind::WhisperVulkan
    );
    assert_eq!(report.stats.fallbacks_used, 1);

    // A zero wall-clock value is a valid "unknown/rounded" measurement.
    let engine = FakeEngine::new(
        vec![
            BackendStatus::tinyasr_ready(true, 40.0),
            BackendStatus::whisper_vulkan_ready(true, 12.0),
        ],
        vec!["включи ютуб"],
    );
    engine
        .transcript_metadata
        .borrow_mut()
        .push_back(TranscriptMetadata {
            wall_ms: 0.0,
            ..valid_fallback
        });
    let outcome = recognize_samples(&samples, &engine, &PipelineConfig::default())
        .expect("zero wall time is allowed");
    assert!(outcome.transcript.is_some());
    assert!(!outcome.fallback_used);
}

#[test]
fn invalid_hybrid_chunk_metadata_uses_full_segment_fallback() {
    let seconds = 90_usize;
    let samples = vec![0.1_f32; seconds * 16_000];
    let engine = FakeEngine::new(
        vec![
            BackendStatus::tinyasr_ready(true, 10.0),
            BackendStatus {
                kind: AsrBackendKind::WhisperCpu,
                speed_x: 8.0,
                ..BackendStatus::tinyasr_ready(true, 8.0)
            },
            BackendStatus::whisper_vulkan_ready(true, 40.0),
        ],
        vec!["invalid Vulkan chunk", "valid CPU chunk", "full fallback"],
    );
    engine
        .transcript_metadata
        .borrow_mut()
        .extend([
            TranscriptMetadata {
                confidence: f32::NAN,
                audio_seconds: 72.0,
                wall_ms: 10.0,
            },
            TranscriptMetadata {
                confidence: 0.75,
                audio_seconds: 18.0,
                wall_ms: 15.0,
            },
            TranscriptMetadata {
                confidence: 0.9,
                audio_seconds: 90.0,
                wall_ms: 30.0,
            },
        ]);

    let voice = voice_from_full_segment(&samples);
    let report = run_pipeline(&voice, &engine, &PipelineConfig::default())
        .expect("invalid hybrid chunk should trigger full-segment fallback");
    let outcome = &report.outcomes[0];
    assert_eq!(
        engine.calls.borrow().as_slice(),
        &[
            AsrBackendKind::WhisperVulkan,
            AsrBackendKind::TinyAsrCpu,
            AsrBackendKind::WhisperCpu,
        ]
    );
    assert_eq!(
        engine.request_sizes.borrow().as_slice(),
        &[72 * 16_000, 18 * 16_000, 90 * 16_000]
    );
    assert_eq!(outcome.chunk_transcripts.len(), 1);
    assert_eq!(
        outcome.chunk_transcripts[0].chunk.backend,
        AsrBackendKind::TinyAsrCpu
    );
    assert_eq!(
        outcome.chunk_transcripts[0].transcript.text,
        "valid CPU chunk"
    );
    assert!(outcome.fallback_used);
    assert_eq!(
        outcome.transcript.as_ref().unwrap().backend,
        AsrBackendKind::WhisperCpu
    );
    assert_eq!(outcome.transcript.as_ref().unwrap().text, "full fallback");
    assert!(outcome.error.is_none());
    assert_eq!(report.stats.fallbacks_used, 1);
    assert_eq!(report.stats.total_audio_seconds, 90.0);
    assert_eq!(report.stats.total_wall_ms, 30.0);
    assert!(!report.to_json().contains("NaN"));
}

#[test]
fn long_audio_gets_hybrid_plan_and_transcripts_to_commands() {
    let seconds = 90_usize;
    let sample_count = seconds * 16_000;
    let samples: Vec<f32> = (0..sample_count)
        .map(|index| (index as f64 / sample_count as f64 * 1.5 - 0.75) as f32)
        .collect();
    let engine = FakeEngine::new(
        vec![
            BackendStatus::tinyasr_ready(true, 10.0),
            BackendStatus::whisper_vulkan_ready(true, 40.0),
        ],
        vec!["найди rhapsody", "a musical adventure"],
    );
    let outcome = recognize_samples(&samples, &engine, &PipelineConfig::default()).expect("recognize");
    let route = outcome.route.as_ref().expect("route");
    assert_eq!(route.choice, RouteChoice::HybridCpuVulkan);
    assert_eq!(route.chunks.len(), 2);
    assert_eq!(route.chunks[0].backend, AsrBackendKind::WhisperVulkan);
    assert_eq!(route.chunks[1].backend, AsrBackendKind::TinyAsrCpu);
    assert_eq!(
        engine.calls.borrow().as_slice(),
        &[AsrBackendKind::WhisperVulkan, AsrBackendKind::TinyAsrCpu],
        "both assigned backends must actually receive a call"
    );
    assert_eq!(
        engine.request_sizes.borrow().as_slice(),
        &[72 * 16_000, 18 * 16_000],
        "each backend must receive only its planned sample window"
    );
    let split_sample = 72 * 16_000;
    assert_eq!(
        engine.request_sample_fingerprints.borrow().as_slice(),
        &[
            sample_fingerprint(&samples[..split_sample]),
            sample_fingerprint(&samples[split_sample..]),
        ],
        "each backend must receive the exact audio samples assigned to its window"
    );
    assert_eq!(outcome.chunk_transcripts.len(), 2);
    assert_eq!(
        outcome.chunk_transcripts[0].chunk.backend,
        AsrBackendKind::WhisperVulkan
    );
    assert_eq!(
        outcome.chunk_transcripts[1].transcript.text,
        "a musical adventure"
    );
    assert_eq!(
        outcome.transcript.as_ref().unwrap().text,
        "найди rhapsody a musical adventure"
    );
    assert!(!outcome.fallback_used);
    let plan = outcome.plan.as_ref().expect("plan");
    assert_eq!(plan.intent, CommandIntent::HybridSearch);
    assert!(plan.code.contains("intent=hybrid_search"));
    assert!(plan.code.contains("PC_SEARCH scope=windows_search"));
    assert!(outcome.error.is_none());
    let json = dsm_audio::asr::PipelineReport {
        outcomes: vec![outcome.clone()],
        stats: AsrStats::default(),
    }
    .to_json();
    assert!(json.contains("\"chunk_transcripts\":[{\"chunk\":{\"backend\":\"whisper_vulkan\""));
    assert!(json.contains("\"text\":\"найди rhapsody a musical adventure\""));

    // Exercise the VoiceResult entry point too: this is the production
    // segmented pipeline, not only the convenience single-buffer helper.
    let duration = seconds as f64;
    let voice = voice_from_full_segment(&samples);
    let pipeline_engine = FakeEngine::new(
        vec![
            BackendStatus::tinyasr_ready(true, 10.0),
            BackendStatus::whisper_vulkan_ready(true, 40.0),
        ],
        vec!["найди rhapsody", "a musical adventure"],
    );
    let report = run_pipeline(&voice, &pipeline_engine, &PipelineConfig::default())
        .expect("VoiceResult hybrid pipeline");
    assert_eq!(report.stats.succeeded, 1);
    assert_eq!(report.stats.fallbacks_used, 0);
    assert!((report.stats.total_audio_seconds - duration).abs() < 0.01);
    assert_eq!(
        pipeline_engine.calls.borrow().as_slice(),
        &[AsrBackendKind::WhisperVulkan, AsrBackendKind::TinyAsrCpu]
    );
    assert_eq!(
        pipeline_engine.request_sample_fingerprints.borrow().as_slice(),
        &[
            sample_fingerprint(&samples[..split_sample]),
            sample_fingerprint(&samples[split_sample..]),
        ]
    );
    assert_eq!(
        report.outcomes[0].transcript.as_ref().unwrap().text,
        "найди rhapsody a musical adventure"
    );
    assert!(report
        .to_json()
        .contains("\"chunk_transcripts\":[{\"chunk\":{\"backend\":\"whisper_vulkan\""));
}

#[test]
fn failed_hybrid_chunk_uses_full_segment_fallback() {
    let seconds = 90_usize;
    let samples = vec![0.1_f32; seconds * 16_000];
    let engine = FakeEngine {
        fail_first: 1,
        ..FakeEngine::new(
            vec![
                BackendStatus::tinyasr_ready(true, 10.0),
                BackendStatus {
                    kind: AsrBackendKind::WhisperCpu,
                    speed_x: 8.0,
                    ..BackendStatus::tinyasr_ready(true, 8.0)
                },
                BackendStatus::whisper_vulkan_ready(true, 40.0),
            ],
            vec!["CPU chunk text", "full fallback transcript"],
        )
    };

    let outcome = recognize_samples(&samples, &engine, &PipelineConfig::default())
        .expect("hybrid fallback");
    assert_eq!(
        engine.calls.borrow().as_slice(),
        &[
            AsrBackendKind::WhisperVulkan,
            AsrBackendKind::TinyAsrCpu,
            AsrBackendKind::WhisperCpu,
        ]
    );
    assert_eq!(engine.request_sizes.borrow()[2], samples.len());
    assert_eq!(outcome.chunk_transcripts.len(), 1);
    assert_eq!(
        outcome.chunk_transcripts[0].chunk.backend,
        AsrBackendKind::TinyAsrCpu
    );
    assert!(outcome.fallback_used);
    assert_eq!(
        outcome.transcript.as_ref().unwrap().backend,
        AsrBackendKind::WhisperCpu
    );
    assert_eq!(
        outcome.transcript.as_ref().unwrap().text,
        "full fallback transcript"
    );
    assert!(outcome.error.is_none());

    let voice = voice_from_full_segment(&samples);
    let pipeline_engine = FakeEngine {
        fail_first: 1,
        ..FakeEngine::new(
            vec![
                BackendStatus::tinyasr_ready(true, 10.0),
                BackendStatus {
                    kind: AsrBackendKind::WhisperCpu,
                    speed_x: 8.0,
                    ..BackendStatus::tinyasr_ready(true, 8.0)
                },
                BackendStatus::whisper_vulkan_ready(true, 40.0),
            ],
            vec!["CPU chunk text", "full fallback transcript"],
        )
    };
    let report = run_pipeline(&voice, &pipeline_engine, &PipelineConfig::default())
        .expect("VoiceResult hybrid fallback");
    assert_eq!(report.stats.succeeded, 1);
    assert_eq!(report.stats.fallbacks_used, 1);
    assert!(report.outcomes[0].fallback_used);
    assert_eq!(
        report.outcomes[0].transcript.as_ref().unwrap().backend,
        AsrBackendKind::WhisperCpu
    );
}

#[test]
fn pipeline_reports_clean_errors() {
    let voice = enhance_voice(&synthetic_speech(), VoiceConfig::default()).expect("enhance");

    // Wrong sample rate is rejected before any work.
    let mut bad_voice = voice.clone();
    bad_voice.sample_rate = 48_000;
    let engine = FakeEngine::new(vec![BackendStatus::tinyasr_ready(true, 40.0)], vec![]);
    let err = run_pipeline(&bad_voice, &engine, &PipelineConfig::default()).unwrap_err();
    assert!(matches!(err, AudioError::InvalidArgument(_)));

    // Stereo voice_only is rejected.
    let mut bad_voice = voice.clone();
    bad_voice.voice_only = AudioBuffer::stereo(16_000, voice.voice_only.samples().to_vec()).unwrap();
    let err = run_pipeline(&bad_voice, &engine, &PipelineConfig::default()).unwrap_err();
    assert!(matches!(err, AudioError::InvalidArgument(_)));

    // No usable backend → per-segment Unsupported error, not a panic.
    let offline = FakeEngine::new(
        vec![BackendStatus { available: false, ..BackendStatus::tinyasr_ready(true, 40.0) }],
        vec![],
    );
    let report = run_pipeline(&voice, &offline, &PipelineConfig::default()).expect("report");
    assert_eq!(report.stats.succeeded, 0);
    assert!(report.stats.failed >= 1);
    assert!(report
        .outcomes
        .iter()
        .all(|o| o.error.as_deref().map_or(true, |e| e.contains("no ASR backend"))));

    // Engine that always fails → error recorded with attempts on every backend.
    let broken = FakeEngine {
        fail_first: usize::MAX,
        ..FakeEngine::new(
            vec![
                BackendStatus::tinyasr_ready(true, 40.0),
                BackendStatus::whisper_vulkan_ready(true, 12.0),
            ],
            vec![],
        )
    };
    let report = run_pipeline(&voice, &broken, &PipelineConfig::default()).expect("report");
    assert_eq!(report.stats.failed, report.stats.segments - report.stats.skipped);
    assert_eq!(broken.calls.borrow().len(), report.stats.failed * 2);

    // Empty input is a clean zero-result pipeline.
    let silence = AudioBuffer::silence(16_000, 1, 16_000).unwrap();
    let voice = enhance_voice(&silence, VoiceConfig::default()).unwrap();
    let report = run_pipeline(&voice, &engine, &PipelineConfig::default()).unwrap();
    assert!(report.outcomes.is_empty());
    assert_eq!(report.stats, AsrStats::default());
}

#[test]
fn short_command_threshold_and_route_reasons_are_stable() {
    let list = vec![
        BackendStatus::tinyasr_ready(true, 40.0),
        BackendStatus::whisper_vulkan_ready(true, 12.0),
    ];
    let cfg = AsrConfig { short_command_secs: 6.0, ..AsrConfig::default() };
    let at_limit = route_request(6.0, 0.0, &list, &cfg).unwrap();
    assert_eq!(at_limit.primary, Some(AsrBackendKind::TinyAsrCpu));
    assert!(at_limit.reason.contains("warm cpu"));
    let just_over = route_request(6.05, 0.0, &list, &cfg).unwrap();
    assert_eq!(just_over.primary, Some(AsrBackendKind::WhisperVulkan));
    // Deterministic: the same inputs always produce the same route.
    let again = route_request(6.05, 0.0, &list, &cfg).unwrap();
    assert_eq!(just_over, again);
    // English-only host preference.
    let cfg_en = AsrConfig { language: dsm_audio::asr::AsrLanguage::English, ..cfg };
    let only_ru = vec![BackendStatus {
        languages: AsrLanguages { russian: true, english: false },
        ..BackendStatus::tinyasr_ready(true, 40.0)
    }];
    assert!(route_request(2.0, 0.0, &only_ru, &cfg_en).is_err());
    let ru_en = vec![BackendStatus {
        languages: AsrLanguages { russian: true, english: true },
        ..BackendStatus::tinyasr_ready(true, 40.0)
    }];
    assert!(route_request(2.0, 0.0, &ru_en, &cfg_en).is_ok());
}
