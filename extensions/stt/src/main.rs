//! Голосовой ввод (STT) — optional extension for DualSense Mouse.
//!
//! Hold the configured hotkey (default Ctrl+Alt+Pause), speak, release:
//! the microphone is opened only while the trigger is held, closed and
//! joined BEFORE recognition/insertion, and the recognized text is typed
//! into the focused editable field with SendInput (no clipboard, no hooks).
//!
//! Privacy: no audio is written to disk, no network is used, no idle
//! microphone or wake-word listener exists. The model files sit next to the
//! executable (`stt.tzf`, `silero_vad.onnx`, optional `tinypar.tpar`).

#![allow(dead_code)]

mod asr;
mod audio;
mod command;
mod config;
mod inject;
mod overlay;
mod shm;
mod uia;

use crate::asr::Asr;
use crate::audio::{clamp_pcm, read_wav_file, MicCapture};
use crate::command::{Lang, OutcomeKind};
use crate::config::Config;
use crate::inject::Injector;
use crate::overlay::{Kind, Overlay};
use crate::uia::FocusProbe;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
use windows_sys::Win32::Media::{timeBeginPeriod, timeEndPeriod};
use windows_sys::Win32::System::SystemInformation::GetTickCount;
use windows_sys::Win32::System::Threading::{OpenProcess, WaitForSingleObject};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;
use windows_sys::Win32::UI::WindowsAndMessaging::GetForegroundWindow;

const VERSION: &str = env!("CARGO_PKG_VERSION");
const TICK_MS: u64 = 8;
const MIN_RECORD_SAMPLES: usize = 2400; // 0.15 s at 16 kHz

struct Args {
    shm: Option<String>,
    api: u32,
    parent_pid: Option<u32>,
    data_dir: Option<PathBuf>,
    app_dir: Option<PathBuf>,
    app_version: String,
    models_dir: Option<PathBuf>,
    lang: Option<String>,
    version: bool,
    selftest: bool,
    check_config: bool,
    feed_wav: Option<PathBuf>,
    mic_test_ms: Option<u64>,
    route_command: Option<String>,
    route_run: bool,
    route_confirm: bool,
    router_bridge: bool,
    bridge_allow_shell: bool,
}

fn parse_args() -> Args {
    let mut a = Args {
        shm: None,
        api: shm::EXT_API,
        parent_pid: None,
        data_dir: None,
        app_dir: None,
        app_version: "unknown".into(),
        models_dir: None,
        lang: None,
        version: false,
        selftest: false,
        check_config: false,
        feed_wav: None,
        mic_test_ms: None,
        route_command: None,
        route_run: false,
        route_confirm: false,
        router_bridge: false,
        bridge_allow_shell: false,
    };
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let mut i = 0;
    while i < argv.len() {
        let k = argv[i].as_str();
        let mut next = || -> Option<String> {
            i += 1;
            argv.get(i).cloned()
        };
        match k {
            "--shm" => a.shm = next(),
            "--api" => a.api = next().and_then(|v| v.parse().ok()).unwrap_or(0),
            "--parent-pid" => a.parent_pid = next().and_then(|v| v.parse().ok()),
            "--data-dir" => a.data_dir = next().map(PathBuf::from),
            "--app-dir" => a.app_dir = next().map(PathBuf::from),
            "--app-version" => {
                if let Some(v) = next() {
                    a.app_version = v.chars().take(48).collect();
                }
            }
            "--models-dir" => a.models_dir = next().map(PathBuf::from),
            "--lang" => a.lang = next(),
            "--version" => a.version = true,
            "--selftest" => a.selftest = true,
            "--check-config" => a.check_config = true,
            "--feed-wav" => a.feed_wav = next().map(PathBuf::from),
            "--mic-test" => {
                a.mic_test_ms = Some(next().and_then(|v| v.parse().ok()).unwrap_or(2000).min(30_000))
            }
            "--route-command" => a.route_command = next(),
            "--route-run" => a.route_run = true,
            "--route-confirm" => a.route_confirm = true,
            "--router-bridge" => a.router_bridge = true,
            "--bridge-allow-shell" => a.bridge_allow_shell = true,
            _ => {}
        }
        i += 1;
    }
    a
}

fn exe_dir() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        .unwrap_or_else(|| PathBuf::from("."))
}

fn parent_alive(pid: u32) -> bool {
    const SYNCHRONIZE: u32 = 0x0010_0000;
    unsafe {
        let h = OpenProcess(SYNCHRONIZE, 0, pid);
        if h.is_null() {
            return false;
        }
        let r = WaitForSingleObject(h, 0);
        CloseHandle(h);
        r != WAIT_OBJECT_0
    }
}

fn mono_ms() -> u64 {
    use std::sync::OnceLock;
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_millis() as u64
}

fn reporter_ctx(
    app_version: &str,
    cfg: &Config,
    model_loaded: bool,
    mic_open: bool,
    state: &str,
) -> dsm_reporter::Context {
    let mut fields = BTreeMap::new();
    fields.insert("thread".into(), "stt".into());
    fields.insert("state".into(), state.into());
    fields.insert("language".into(), cfg.language.clone());
    fields.insert("model_loaded".into(), model_loaded.to_string());
    fields.insert("mic_open".into(), mic_open.to_string());
    fields.insert("uptime_secs".into(), (mono_ms() / 1000).to_string());
    dsm_reporter::Context {
        app_version: app_version.to_string(),
        module: "stt".into(),
        module_version: VERSION.to_string(),
        snapshot: dsm_reporter::Snapshot { fields },
        events: Vec::new(),
    }
}

fn spawn_hang_watchdog(heartbeat: Arc<AtomicU64>, report_dir: PathBuf) {
    let _ = std::thread::Builder::new()
        .name("stt-watchdog".into())
        .stack_size(128 * 1024)
        .spawn(move || {
            let mut reported = false;
            loop {
                std::thread::sleep(Duration::from_millis(1000));
                let last = heartbeat.load(Ordering::Relaxed);
                let age = mono_ms().saturating_sub(last);
                if age > 8000 {
                    if !reported {
                        reported = true;
                        let desc = format!(
                            "Основной цикл расширения голосового ввода не подавал признаков жизни {:.1} с (порог 8.0 с); микрофон при этом освобождается завершением процесса.",
                            age as f64 / 1000.0
                        );
                        let report = dsm_reporter::context::report_from_current(
                            dsm_reporter::ReportKind::Hang,
                            dsm_reporter::Severity::Severe,
                            "Зависание основного цикла голосового ввода",
                            &desc,
                        );
                        let _ = dsm_reporter::enqueue_report(&report_dir, &report);
                        eprintln!("stt: обнаружено зависание основного цикла — отчёт в очереди");
                    }
                } else if age < 2000 {
                    reported = false;
                }
            }
        });
}

fn key_down(vk: u16) -> bool {
    unsafe { (GetAsyncKeyState(vk as i32) as u16 & 0x8000) != 0 }
}

fn snippet(text: &str, max_chars: usize) -> String {
    let mut out = String::new();
    for ch in text.chars().take(max_chars) {
        out.push(ch);
    }
    if text.chars().count() > max_chars {
        out.push('…');
    }
    out
}

enum State {
    Idle,
    Recording {
        mic: Option<MicCapture>,
        start_fg: isize,
        started: Instant,
    },
    Notice {
        until: Instant,
        kind: Kind,
        title: String,
        subtitle: String,
    },
}

struct HostedExt {
    overlay: Option<Overlay>,
}

impl HostedExt {
    fn show(&mut self, kind: Kind, title: &str, subtitle: &str, level: f32) {
        if let Some(o) = self.overlay.as_mut() {
            o.show(kind, title, subtitle, level);
        }
    }
    fn hide(&mut self) {
        if let Some(o) = self.overlay.as_mut() {
            o.hide();
        }
    }
    fn pump(&mut self) {
        if let Some(o) = self.overlay.as_mut() {
            o.pump();
        }
    }
    fn visible(&self) -> bool {
        self.overlay.as_ref().map(|o| o.is_visible()).unwrap_or(false)
    }
}

fn outcome_kind_name(k: OutcomeKind) -> &'static str {
    match k {
        OutcomeKind::Dictation => "dictation",
        OutcomeKind::Done => "done",
        OutcomeKind::Hint => "hint",
        OutcomeKind::Error => "error",
        OutcomeKind::Prompt => "prompt",
    }
}

fn outcome_json(o: &command::Outcome) -> serde_json::Value {
    serde_json::json!({
        "kind": outcome_kind_name(o.kind),
        "title": o.title,
        "subtitle": o.subtitle,
        "hold_ms": o.hold_ms,
    })
}

fn run_router_bridge(args: &Args) -> i32 {
    use std::io::{BufRead, Write};

    let data_dir = args.data_dir.clone().unwrap_or_else(exe_dir);
    let lang_override = args.lang.clone();
    let mut router = command::Router::new(&data_dir);
    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    let mut out = stdout.lock();

    for line in stdin.lock().lines() {
        let line = match line {
            Ok(l) => l,
            Err(_) => break,
        };
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let req: serde_json::Value = match serde_json::from_str(line) {
            Ok(v) => v,
            Err(e) => {
                let resp = serde_json::json!({
                    "id": serde_json::Value::Null,
                    "ok": false,
                    "error": format!("invalid json: {e}"),
                });
                let _ = writeln!(out, "{resp}");
                let _ = out.flush();
                continue;
            }
        };
        let id = req.get("id").cloned().unwrap_or(serde_json::Value::Null);
        let op = req.get("op").and_then(|v| v.as_str()).unwrap_or("route");
        if op == "ping" {
            let resp = serde_json::json!({
                "id": id,
                "ok": true,
                "pong": true,
                "version": VERSION,
            });
            let _ = writeln!(out, "{resp}");
            let _ = out.flush();
            continue;
        }
        if op != "route" {
            let resp = serde_json::json!({
                "id": id,
                "ok": false,
                "error": format!("unsupported op: {op}"),
            });
            let _ = writeln!(out, "{resp}");
            let _ = out.flush();
            continue;
        }
        let text = match req.get("text").and_then(|v| v.as_str()).map(str::trim) {
            Some(t) if !t.is_empty() => t,
            _ => {
                let resp = serde_json::json!({
                    "id": id,
                    "ok": false,
                    "error": "text is required",
                });
                let _ = writeln!(out, "{resp}");
                let _ = out.flush();
                continue;
            }
        };

        // Re-read config per request so local UI changes (e.g. shell_enabled,
        // wake_word, voice_mode) apply without restarting the bridge.
        let mut cfg = Config::load(&data_dir).clamped();
        if let Some(l) = lang_override.as_ref() {
            cfg.language = l.clone();
            cfg = cfg.clamped();
        }
        cfg.dry_run = !args.route_run;
        if !args.bridge_allow_shell {
            cfg.shell_enabled = false;
        }
        let lang = Lang::from_code(cfg.resolved_language());

        // The phone UI sends the command body without any brand/wake word;
        // the bridge supplies the configured wake word itself. If a caller
        // already included it, the phrase is routed unchanged.
        let norm = command::parser::normalize(text);
        let routed = if command::parser::strip_wake(&norm, &cfg).is_some() {
            text.to_string()
        } else {
            let wake = cfg.wake_word.trim();
            if wake.is_empty() {
                text.to_string()
            } else {
                format!("{wake}, {text}")
            }
        };

        let now = command::alarm::unix_now();
        let outcome = router.on_text(&routed, &cfg, lang, now);
        let resp = serde_json::json!({
            "id": id,
            "ok": true,
            "dry_run": cfg.dry_run,
            "language": match lang { Lang::Ru => "ru", Lang::En => "en" },
            "voice_mode": cfg.voice_mode,
            "outcome": outcome_json(&outcome),
            "pending_after": router.pending_kind(),
            "choices": router.pending_choices(),
            "pending_ttl_secs": command::PENDING_TTL_SECS,
        });
        let _ = writeln!(out, "{resp}");
        let _ = out.flush();
    }
    0
}

fn spawn_alarm_sound() {
    std::thread::spawn(|| {
        let alias: Vec<u16> = "SystemExclamation".encode_utf16().chain(std::iter::once(0)).collect();
        for i in 0..4 {
            unsafe {
                windows_sys::Win32::Media::Audio::PlaySoundW(
                    alias.as_ptr(),
                    std::ptr::null_mut(),
                    windows_sys::Win32::Media::Audio::SND_ALIAS | windows_sys::Win32::Media::Audio::SND_ASYNC,
                );
            }
            if i < 3 {
                std::thread::sleep(Duration::from_millis(1100));
            }
        }
    });
}

fn main() {
    let args = parse_args();
    if args.version {
        println!(
            "Voice Input (STT) {VERSION} (extension api {}, tinyasr {})",
            shm::EXT_API,
            tinyasr::version()
        );
        return;
    }
    let models_dir = args.models_dir.clone().unwrap_or_else(exe_dir);
    let lang_override = args.lang.clone();

    // ---- Standalone diagnostics (no microphone, no host) ----
    if args.check_config {
        let data_dir = args.data_dir.clone().unwrap_or_else(exe_dir);
        let cfg = config::Config::load(&data_dir);
        let errors = config::validate(&cfg);
        let report = serde_json::json!({
            "ok": errors.is_empty(),
            "version": VERSION,
            "voice_mode": cfg.voice_mode,
            "wake_word": cfg.wake_word,
            "shell_enabled": cfg.shell_enabled,
            "dry_run": cfg.dry_run,
            "mute_button": cfg.mute_button,
            "custom_commands": cfg.custom_commands.len(),
            "errors": errors,
        });
        println!("{report}");
        if !errors.is_empty() {
            std::process::exit(2);
        }
        return;
    }
    if args.selftest {
        let lang = lang_override.unwrap_or_else(|| "ru".into());
        match Asr::load(&models_dir, &lang) {
            Ok(asr) => {
                println!(
                    "STT SELFTEST PASS version={VERSION} tinyasr={} langs={}",
                    asr.version(),
                    asr.model_languages().join(",")
                );
                return;
            }
            Err(e) => {
                eprintln!("STT SELFTEST FAIL: {e}");
                std::process::exit(4);
            }
        }
    }
    if let Some(wav) = args.feed_wav.as_ref() {
        let cfg_lang = lang_override.unwrap_or_else(|| "ru".into());
        let asr = match Asr::load(&models_dir, &cfg_lang) {
            Ok(a) => a,
            Err(e) => {
                eprintln!("stt: {e}");
                std::process::exit(4);
            }
        };
        let mut pcm = match read_wav_file(wav) {
            Ok(p) => p,
            Err(e) => {
                eprintln!("stt: {e}");
                std::process::exit(3);
            }
        };
        clamp_pcm(&mut pcm);
        match asr.transcribe(&pcm) {
            Ok(text) => {
                println!("{text}");
                return;
            }
            Err(e) => {
                eprintln!("stt: {e}");
                std::process::exit(3);
            }
        }
    }

    if let Some(ms) = args.mic_test_ms {
        // Diagnostic: real WASAPI capture for N ms, mic released, then ASR.
        let cfg_lang = lang_override.unwrap_or_else(|| "ru".into());
        let asr = match Asr::load(&models_dir, &cfg_lang) {
            Ok(a) => a,
            Err(e) => {
                eprintln!("stt: {e}");
                std::process::exit(4);
            }
        };
        let max_samples = 30 * audio::TARGET_RATE as usize;
        let mic = match MicCapture::start(max_samples) {
            Ok(m) => m,
            Err(e) => {
                eprintln!("MIC ERROR: {e}");
                std::process::exit(5);
            }
        };
        std::thread::sleep(Duration::from_millis(ms));
        let outcome = mic.stop();
        let peak = outcome.samples.iter().fold(0.0f32, |m, s| m.max(s.abs()));
        println!(
            "MIC OK: {} samples ({:.2} s), peak={:.3}, capped={}, error={:?}",
            outcome.samples.len(),
            outcome.samples.len() as f64 / audio::TARGET_RATE as f64,
            peak,
            outcome.capped,
            outcome.error
        );
        if let Some(e) = outcome.error {
            eprintln!("stt: {e}");
            std::process::exit(5);
        }
        let mut pcm = outcome.samples;
        clamp_pcm(&mut pcm);
        match asr.transcribe(&pcm) {
            Ok(text) => println!("TEXT: {text}"),
            Err(e) => {
                eprintln!("stt: {e}");
                std::process::exit(3);
            }
        }
        return;
    }

    // ---- Voice-operator routing diagnostics (no microphone, no host) ----
    // `--route-command "<text>"` prints JSON decisions and NEVER performs side
    // effects unless `--route-run` is also passed; `--route-confirm` answers a
    // pending confirmation/choice (for manual and QA checks).
    if let Some(route_text) = args.route_command.clone() {
        let data_dir = args.data_dir.clone().unwrap_or_else(exe_dir);
        let mut rcfg = Config::load(&data_dir);
        if let Some(l) = args.lang.clone() {
            rcfg.language = l;
        }
        rcfg = rcfg.clamped();
        let lang = Lang::from_code(rcfg.resolved_language());
        rcfg.dry_run = !args.route_run;
        let now = command::alarm::unix_now();
        let mut router = command::Router::new(&data_dir);
        let first = router.on_text(&route_text, &rcfg, lang, now);
        let mut outcomes = vec![outcome_json(&first)];
        if args.route_confirm {
            if let Some(pending) = router.pending_kind() {
                let reply = if pending == "choose" { "Jarvis, первый" } else { "Jarvis, подтверди" };
                let second = router.on_text(reply, &rcfg, lang, now.saturating_add(1));
                outcomes.push(outcome_json(&second));
            }
        }
        let out = serde_json::json!({
            "ok": true,
            "dry_run": rcfg.dry_run,
            "language": match lang { Lang::Ru => "ru", Lang::En => "en" },
            "voice_mode": rcfg.voice_mode,
            "pending_after": router.pending_kind(),
            "outcomes": outcomes,
        });
        println!("{out}");
        return;
    }

    // ---- Additive JSON router bridge (for NotifyBridge / remote voice) ----
    // Reads newline-delimited JSON requests on stdin and writes one JSON
    // response per line on stdout. The Router instance lives for the whole
    // session, so pending confirmations/choices keep their HWND binding and
    // original 15 s TTL. Dry-run unless --route-run is passed; shell commands
    // stay disabled unless --bridge-allow-shell is passed in addition to the
    // STT config's own shell_enabled flag.
    if args.router_bridge {
        std::process::exit(run_router_bridge(&args));
    }

    if args.api != shm::EXT_API {
        eprintln!("stt: несовместимый API хоста {} (нужен {})", args.api, shm::EXT_API);
        std::process::exit(2);
    }
    let Some(shm_name) = args.shm.clone() else {
        eprintln!("stt: не задан --shm <имя> (запускается хостом DualSense Mouse)");
        std::process::exit(2);
    };
    let mut shm = None;
    for _ in 0..40 {
        match shm::Shm::open(&shm_name) {
            Ok(s) => {
                shm = Some(s);
                break;
            }
            Err(_) => std::thread::sleep(Duration::from_millis(50)),
        }
    }
    let Some(shm) = shm else {
        eprintln!("stt: не удалось открыть канал {shm_name}");
        std::process::exit(3);
    };

    let data_dir = args.data_dir.clone().unwrap_or_else(exe_dir);
    let mut cfg = Config::load(&data_dir);
    if let Some(l) = lang_override {
        cfg.language = l;
        cfg = cfg.clamped();
    }
    let resolved_lang = cfg.resolved_language();
    let ui_lang = Lang::from_code(resolved_lang);
    let report_dir = data_dir.clone();
    let initial_ctx = reporter_ctx(&args.app_version, &cfg, false, false, "starting");
    dsm_reporter::context::init_process(&report_dir);
    dsm_reporter::context::install_crash_hooks();
    dsm_reporter::context::set_context(&initial_ctx);
    let heartbeat = Arc::new(AtomicU64::new(mono_ms()));
    spawn_hang_watchdog(heartbeat.clone(), report_dir);

    let loaded = Asr::load(&models_dir, resolved_lang);
    let (asr, asr_err) = match loaded {
        Ok(a) => (Some(a), None),
        Err(e) => (None, Some(e)),
    };
    let mut probe = FocusProbe::new();
    let mut injector = Injector::new();
    let mut router = command::Router::new(&data_dir);
    let mut ext = HostedExt {
        overlay: Overlay::new(),
    };
    let mut state = State::Idle;
    let mut toggle_active = false;
    let mut block_until_release = false;
    let mut was_raw = false;
    let mut last_parent_check = Instant::now();
    let mut last_ctx_update = Instant::now();
    let mut last_alarm_tick = Instant::now();
    let mut next = Instant::now();

    // 1 ms timer resolution so the 8 ms trigger/capture loop is accurate.
    unsafe {
        timeBeginPeriod(1);
    }

    loop {
        heartbeat.store(mono_ms(), Ordering::Relaxed);
        if let Some(pid) = args.parent_pid {
            if last_parent_check.elapsed() >= Duration::from_millis(500) {
                last_parent_check = Instant::now();
                if !parent_alive(pid) {
                    eprintln!("stt: родительский процесс {pid} завершён — выход");
                    break;
                }
            }
        }
        let now = Instant::now();
        let now_ms = unsafe { GetTickCount() };
        ext.pump();
        probe.pump(now);

        // Fire due timers/alarms (~4 times per second). While recording, keep
        // the alarm pending until the microphone is closed.
        if last_alarm_tick.elapsed() >= Duration::from_millis(250) {
            last_alarm_tick = Instant::now();
            if !matches!(state, State::Recording { .. }) {
                if let Some(alarm) = router.tick(command::alarm::unix_now(), cfg.dry_run) {
                    spawn_alarm_sound();
                    let title = command::tr(ui_lang, "Будильник", "Alarm");
                    let subtitle = match alarm.kind {
                        command::alarm::AlarmKind::Timer => match ui_lang {
                            Lang::Ru => format!("Таймер: {}", alarm.label),
                            Lang::En => format!("Timer: {}", alarm.label),
                        },
                        command::alarm::AlarmKind::Alarm => alarm.label.clone(),
                    };
                    ext.show(Kind::Alarm, title, &subtitle, 0.0);
                    state = State::Notice {
                        until: now + Duration::from_millis(9000),
                        kind: Kind::Alarm,
                        title: title.into(),
                        subtitle,
                    };
                    block_until_release = false;
                    toggle_active = false;
                }
            }
        }

        let hotkey_raw = config::hotkey_held(&cfg, key_down);
        // Gamepad Mute trigger through the host's read-only observer frame
        // (`input.observe` capability; host 0.2.5+). The frame is ignored if
        // input is not allowed, the controller is disconnected, or the host
        // stopped publishing (> 200 ms stale). Older hosts simply never fill
        // this block, so the hotkey remains the fallback.
        let mute_raw = if cfg.mute_button {
            shm::mute_trigger(shm.read_input(), now_ms)
        } else {
            false
        };
        // Mute is only a read-only gamepad trigger. If no editable field is
        // focused, silently ignore it (no hint overlay, no mic) and require a
        // release before the next attempt; the keyboard hotkey keeps its hint.
        let gamepad_only = !hotkey_raw && mute_raw;
        let raw = config::trigger_held(&cfg, hotkey_raw, mute_raw);
        let pressed_edge = raw && !was_raw;
        was_raw = raw;
        let want = if cfg.toggle {
            if pressed_edge {
                toggle_active = !toggle_active;
            }
            toggle_active
        } else {
            raw
        };
        if !want {
            block_until_release = false;
        }

        match &mut state {
            State::Idle => {
                if want && !block_until_release {
                    if let Some(err) = asr_err.clone() {
                        let title = command::tr(ui_lang, "Модель распознавания не найдена", "Recognition model not found");
                        let sub = command::tr(ui_lang, "Проверьте файлы модели рядом с stt.exe", "Check model files next to stt.exe");
                        state = State::Notice {
                            until: now + Duration::from_millis(2600),
                            kind: Kind::Err,
                            title: title.into(),
                            subtitle: err,
                        };
                        ext.show(Kind::Err, title, sub, 0.0);
                        block_until_release = !cfg.toggle;
                        toggle_active = false;
                    } else {
                        // Dictation requires an editable field; auto/commands may
                        // start without one (volume/window/app commands work on
                        // the desktop and wallpaper).
                        let need_field = cfg.voice_mode == "dictation";
                        if need_field && !probe.editable() {
                            if gamepad_only {
                                // Mute pressed in a game/desktop: never nag with a
                                // hint overlay and never open the microphone.
                                toggle_active = false;
                                block_until_release = true;
                            } else {
                                ext.show(
                                    Kind::Hint,
                                    command::tr(ui_lang, "Голосовой ввод: поле ввода неактивно", "Voice input: no active text field"),
                                    command::tr(ui_lang, "Поставьте курсор в текстовое поле и удерживайте клавишу", "Place the cursor in a text field and hold the key"),
                                    0.0,
                                );
                            }
                        } else {
                            ext.hide();
                            let max_samples = cfg.max_record_secs as usize * audio::TARGET_RATE as usize;
                            match MicCapture::start(max_samples) {
                                Ok(mic) => {
                                    let fg = unsafe { GetForegroundWindow() } as isize;
                                    state = State::Recording {
                                        mic: Some(mic),
                                        start_fg: fg,
                                        started: now,
                                    };
                                    let (title, subtitle) = if cfg.voice_mode == "dictation" {
                                        (
                                            command::tr(ui_lang, "● Запись…", "● Recording…"),
                                            command::tr(ui_lang, "Отпустите клавишу — текст вставится в активное поле", "Release the key — text will be inserted into the active field"),
                                        )
                                    } else if cfg.voice_mode == "commands" {
                                        (
                                            command::tr(ui_lang, "● Слушаю команду…", "● Listening for a command…"),
                                            command::tr(ui_lang, "Скажите: «Jarvis, …» · отпустите клавишу", "Say: \"Jarvis, …\" · release the key"),
                                        )
                                    } else if probe.editable() {
                                        (
                                            command::tr(ui_lang, "● Слушаю…", "● Listening…"),
                                            command::tr(ui_lang, "«Jarvis, …» — команда; иначе текст вставится в поле", "\"Jarvis, …\" is a command; otherwise text is inserted"),
                                        )
                                    } else {
                                        (
                                            command::tr(ui_lang, "● Слушаю команду…", "● Listening for a command…"),
                                            command::tr(ui_lang, "Скажите: «Jarvis, …» · отпустите клавишу", "Say: \"Jarvis, …\" · release the key"),
                                        )
                                    };
                                    ext.show(Kind::Rec, title, subtitle, 0.0);
                                }
                                Err(e) => {
                                    let title = command::tr(ui_lang, "Микрофон недоступен", "Microphone unavailable");
                                    ext.show(Kind::Err, title, &snippet(&e, 80), 0.0);
                                    state = State::Notice {
                                        until: now + Duration::from_millis(2800),
                                        kind: Kind::Err,
                                        title: title.into(),
                                        subtitle: snippet(&e, 120),
                                    };
                                    block_until_release = !cfg.toggle;
                                    toggle_active = false;
                                }
                            }
                        }
                    }
                } else if !want && !ext.visible() {
                    // idle: nothing visible, no microphone handle
                } else if !want {
                    ext.hide();
                }
            }
            State::Recording { mic, start_fg, started } => {
                let fg_now = unsafe { GetForegroundWindow() } as isize;
                let max_dur = Duration::from_secs(cfg.max_record_secs as u64);
                let capped = started.elapsed() >= max_dur + Duration::from_millis(40);
                let focus_lost = fg_now != *start_fg;
                if focus_lost {
                    if let Some(m) = mic.take() {
                        let _ = m.stop(); // discard: microphone released first
                    }
                    let title = command::tr(ui_lang, "Запись отменена", "Recording cancelled");
                    let sub = command::tr(ui_lang, "Активное окно изменилось — микрофон выключен", "The active window changed — microphone turned off");
                    ext.show(Kind::Err, title, sub, 0.0);
                    state = State::Notice {
                        until: now + Duration::from_millis(2200),
                        kind: Kind::Err,
                        title: title.into(),
                        subtitle: sub.into(),
                    };
                    block_until_release = !cfg.toggle;
                    toggle_active = false;
                } else if !want || capped {
                    // ---- Stop and JOIN capture BEFORE recognition ----
                    let outcome = match mic.take() {
                        Some(m) => m.stop(),
                        None => audio::CaptureOutcome {
                            samples: Vec::new(),
                            error: Some("Микрофон уже остановлен".into()),
                            capped: false,
                        },
                    };
                    // Microphone is closed here: no COM/WASAPI handle remains.
                    let mut dur_s = started.elapsed().as_secs_f32();
                    if dur_s < 0.15 {
                        let title = command::tr(ui_lang, "Слишком коротко", "Too short");
                        let sub_show = command::tr(ui_lang, "Удерживайте клавишу, пока говорите — микрофон выключен", "Hold the key while speaking — microphone is off");
                        ext.show(Kind::Hint, title, sub_show, 0.0);
                        state = State::Notice {
                            until: now + Duration::from_millis(1500),
                            kind: Kind::Hint,
                            title: title.into(),
                            subtitle: command::tr(ui_lang, "Удерживайте клавишу, пока говорите", "Hold the key while speaking").into(),
                        };
                        block_until_release = !cfg.toggle;
                        toggle_active = false;
                    } else if let Some(err) = outcome.error {
                        let title = command::tr(ui_lang, "Ошибка микрофона", "Microphone error");
                        ext.show(Kind::Err, title, &snippet(&err, 80), 0.0);
                        state = State::Notice {
                            until: now + Duration::from_millis(2800),
                            kind: Kind::Err,
                            title: title.into(),
                            subtitle: snippet(&err, 120),
                        };
                        block_until_release = !cfg.toggle;
                        toggle_active = false;
                    } else {
                        let mut pcm = outcome.samples;
                        ext.show(
                            Kind::Busy,
                            command::tr(ui_lang, "Распознавание…", "Recognizing…"),
                            command::tr(ui_lang, "Микрофон уже выключен · офлайн tinyasr", "Microphone is off · offline tinyasr"),
                            0.0,
                        );
                        let text_res = match asr.as_ref() {
                            Some(a) => a.transcribe(&pcm),
                            None => Err(command::tr(ui_lang, "модель не загружена", "model not loaded").to_string()),
                        };
                        // Wipe captured PCM promptly; nothing was written to disk.
                        for s in &mut pcm {
                            *s = 0.0;
                        }
                        dur_s = dur_s.max(0.0);
                        match text_res {
                            Ok(text) if text.is_empty() => {
                                let title = command::tr(ui_lang, "Ничего не распознано", "Nothing recognized");
                                ext.show(
                                    Kind::Hint,
                                    title,
                                    command::tr(ui_lang, "Попробуйте ещё раз ближе к микрофону", "Try again closer to the microphone"),
                                    0.0,
                                );
                                let sub = match ui_lang {
                                    Lang::Ru => format!("Запись {:.1} с · микрофон выключен", dur_s),
                                    Lang::En => format!("Recorded {:.1} s · microphone off", dur_s),
                                };
                                state = State::Notice {
                                    until: now + Duration::from_millis(1800),
                                    kind: Kind::Hint,
                                    title: title.into(),
                                    subtitle: sub,
                                };
                                block_until_release = !cfg.toggle;
                                toggle_active = false;
                            }
                            Ok(text) => {
                                // Fail closed if focus/field changed while decoding:
                                // applies to dictation only. Commands are allowed
                                // from the desktop/wallpaper and routed by the router.
                                let still_fg = (unsafe { GetForegroundWindow() } as isize) == *start_fg
                                    && probe.foreground() as isize == *start_fg;
                                let now_unix = command::alarm::unix_now();
                                let out = router.on_text(&text, &cfg, ui_lang, now_unix);
                                if out.kind == OutcomeKind::Dictation {
                                    if !still_fg || !probe.editable() {
                                        let title = command::tr(ui_lang, "Текст не вставлен", "Text not inserted");
                                        let reason = if !probe.editable() {
                                            command::tr(ui_lang, "Нет активного редактируемого поля", "No active editable field")
                                        } else {
                                            command::tr(ui_lang, "Активное поле ввода потеряно во время распознавания", "The active text field was lost during recognition")
                                        };
                                        ext.show(Kind::Err, title, reason, 0.0);
                                        state = State::Notice {
                                            until: now + Duration::from_millis(2600),
                                            kind: Kind::Err,
                                            title: title.into(),
                                            subtitle: reason.into(),
                                        };
                                        block_until_release = !cfg.toggle;
                                        toggle_active = false;
                                    } else if injector.type_str(&text) {
                                        let sn = snippet(&text, 90);
                                        let title = command::tr(ui_lang, "Готово", "Done");
                                        let sub = match ui_lang {
                                            Lang::Ru => format!("{sn} · {dur_s:.1} с"),
                                            Lang::En => format!("{sn} · {dur_s:.1} s"),
                                        };
                                        ext.show(Kind::Done, title, &sub, 0.0);
                                        state = State::Notice {
                                            until: now + Duration::from_millis(1900),
                                            kind: Kind::Done,
                                            title: title.into(),
                                            subtitle: sub,
                                        };
                                        block_until_release = !cfg.toggle;
                                        toggle_active = false;
                                    } else {
                                        let code = injector.last_error();
                                        let title = command::tr(ui_lang, "Текст не вставлен", "Text not inserted");
                                        let sub = match ui_lang {
                                            Lang::Ru => format!("SendInput отклонён (код 0x{code:08X}) — текст не введён"),
                                            Lang::En => format!("SendInput failed (code 0x{code:08X}) — text not typed"),
                                        };
                                        ext.show(Kind::Err, title, &sub, 0.0);
                                        state = State::Notice {
                                            until: now + Duration::from_millis(2800),
                                            kind: Kind::Err,
                                            title: title.into(),
                                            subtitle: sub,
                                        };
                                        block_until_release = !cfg.toggle;
                                        toggle_active = false;
                                    }
                                } else {
                                    // Command / prompt / hint / error from the router.
                                    let kind_ui = match out.kind {
                                        OutcomeKind::Done => Kind::Done,
                                        OutcomeKind::Hint | OutcomeKind::Prompt => Kind::Hint,
                                        OutcomeKind::Error => Kind::Err,
                                        OutcomeKind::Dictation => Kind::Done,
                                    };
                                    let shown_sub = snippet(&out.subtitle, 140);
                                    ext.show(kind_ui, &out.title, &shown_sub, 0.0);
                                    state = State::Notice {
                                        until: now + Duration::from_millis(out.hold_ms.max(1200)),
                                        kind: kind_ui,
                                        title: out.title,
                                        subtitle: out.subtitle,
                                    };
                                    block_until_release = !cfg.toggle;
                                    toggle_active = false;
                                }
                            }
                            Err(e) => {
                                let title = command::tr(ui_lang, "Ошибка распознавания", "Recognition error");
                                ext.show(Kind::Err, title, &snippet(&e, 80), 0.0);
                                state = State::Notice {
                                    until: now + Duration::from_millis(2800),
                                    kind: Kind::Err,
                                    title: title.into(),
                                    subtitle: snippet(&e, 120),
                                };
                                block_until_release = !cfg.toggle;
                                toggle_active = false;
                            }
                        }
                    }
                } else if let Some(m) = mic.as_ref() {
                    let elapsed = started.elapsed().as_secs_f32();
                    let title = format!("● {:.0}:{:02}", elapsed as u32 / 60, (elapsed as u32) % 60);
                    let level_sub = if cfg.voice_mode == "dictation" {
                        command::tr(ui_lang, "Отпустите клавишу — микрофон выключится, текст вставится", "Release — microphone turns off and text is inserted")
                    } else {
                        command::tr(ui_lang, "Отпустите клавишу — микрофон выключится", "Release — the microphone turns off")
                    };
                    if let Some(o) = ext.overlay.as_mut() {
                        o.set_level(m.level(), &title, level_sub);
                    }
                }
            }
            State::Notice { until, kind, title, subtitle } => {
                let expired = now >= *until;
                let k = *kind;
                let t = title.clone();
                let s = subtitle.clone();
                if expired || (want && !block_until_release) {
                    ext.hide();
                    state = State::Idle;
                } else {
                    let _ = (k, t, s);
                }
            }
        }

        let state_name = match &state {
            State::Idle => "idle",
            State::Recording { .. } => "recording",
            State::Notice { .. } => "notice",
        };
        let mic_open = matches!(&state, State::Recording { mic: Some(_), .. });
        let overlay_visible = ext.visible();
        shm.write_control(false, overlay_visible, if mic_open { 2 } else if overlay_visible { 1 } else { 0 });
        if last_ctx_update.elapsed() >= Duration::from_millis(250) {
            last_ctx_update = Instant::now();
            let ctx = reporter_ctx(&args.app_version, &cfg, asr.is_some(), mic_open, state_name);
            dsm_reporter::context::set_context(&ctx);
        }
        let _ = now_ms;

        next += Duration::from_millis(TICK_MS);
        let after = Instant::now();
        if next > after {
            std::thread::sleep(next - after);
        } else if after.saturating_duration_since(next) > Duration::from_millis(40) {
            next = after;
        }
    }

    // Ensure a recording microphone is released on process exit.
    if let State::Recording { mic, .. } = &mut state {
        if let Some(m) = mic.take() {
            let _ = m.stop();
        }
    }
    ext.hide();
    unsafe {
        timeEndPeriod(1);
    }
    let _ = Path::new("");
}
