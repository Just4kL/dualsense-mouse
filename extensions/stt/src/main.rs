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
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
use windows_sys::Win32::Media::{timeBeginPeriod, timeEndPeriod};
use windows_sys::Win32::System::SystemInformation::GetTickCount;
use windows_sys::Win32::System::Threading::{OpenProcess, WaitForSingleObject};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;
use windows_sys::Win32::UI::WindowsAndMessaging::GetForegroundWindow;
use zeroize::Zeroize;

const VERSION: &str = env!("CARGO_PKG_VERSION");
const TICK_MS: u64 = 8;
/// Overlay lifetime of one ringing signal; the 4 beeps finish well before it.
const RING_MS: u64 = 9000;
/// Tap-latch policy (STT 0.2.5). A short press/tap released before
/// `min_record_ms` keeps recording instead of dropping the phrase; it stops
/// after a speech pause, after an idle wait when nobody spoke, on a second
/// press, or at the hard latch cap.
const TAP_SILENCE_STOP_MS: u64 = 700;
const TAP_IDLE_WAIT_MS: u64 = 6000;
const TAP_LATCH_MAX_MS: u64 = 12_000;
/// Smoothed mic level (rms*5, 0..1) that counts as voice activity.
const VOICE_LEVEL_MIN: f32 = 0.04;

/// Pure tap-latch stop decision (unit-tested).
fn tap_latch_stop(elapsed_ms: u64, min_ms: u64, voice_seen: bool, quiet_ms: u64) -> bool {
    if elapsed_ms < min_ms {
        return false;
    }
    if elapsed_ms >= TAP_LATCH_MAX_MS {
        return true;
    }
    if voice_seen {
        quiet_ms >= TAP_SILENCE_STOP_MS
    } else {
        elapsed_ms >= TAP_IDLE_WAIT_MS
    }
}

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

/// Overlay subtitle while recording: what will happen and how recording stops.
/// Reflects the optional wake word (0.2.4), toggle mode and the 0.2.5 minimum
/// command window / tap-latch behaviour.
fn recording_hint(
    cfg: &config::Config,
    ui_lang: Lang,
    editable: bool,
    latched: bool,
    min_left_ms: u64,
) -> String {
    let what = if cfg.voice_mode == "dictation" {
        command::tr(ui_lang, "Текст вставится в активное поле", "Text is inserted into the active field")
    } else if cfg.voice_mode == "commands" || !editable {
        if cfg.wake_word_required {
            command::tr(ui_lang, "Скажите: «Jarvis, …»", "Say: \"Jarvis, …\"")
        } else {
            command::tr(ui_lang, "Говорите команду — «Jarvis» не обязателен", "Say the command — \"Jarvis\" is optional")
        }
    } else if cfg.wake_word_required {
        command::tr(
            ui_lang,
            "«Jarvis, …» — команда; иначе текст вставится в поле",
            "\"Jarvis, …\" is a command; otherwise text is inserted",
        )
    } else {
        command::tr(
            ui_lang,
            "Команда выполнится сразу; обычный текст вставится в поле",
            "Commands run immediately; ordinary speech is inserted",
        )
    };
    let stop: String = if cfg.toggle {
        command::tr(ui_lang, "нажмите ещё раз, чтобы остановить", "press again to stop").into()
    } else if latched {
        if min_left_ms > 0 {
            match ui_lang {
                Lang::Ru => format!(
                    "мин. окно {:.1} с: запись не прервётся, говорите",
                    min_left_ms as f32 / 1000.0
                ),
                Lang::En => format!(
                    "min. window {:.1} s: recording continues, speak",
                    min_left_ms as f32 / 1000.0
                ),
            }
        } else {
            command::tr(
                ui_lang,
                "остановится после паузы; нажмите ещё раз, чтобы завершить",
                "stops after a pause; press again to finish",
            )
            .into()
        }
    } else {
        match ui_lang {
            Lang::Ru => format!(
                "отпустите после фразы; короткое нажатие не прервёт запись (мин. {:.1} с)",
                cfg.min_record_ms as f32 / 1000.0
            ),
            Lang::En => format!(
                "release after speaking; a short press keeps listening (min. {:.1} s)",
                cfg.min_record_ms as f32 / 1000.0
            ),
        }
    };
    format!("{what} · {stop}")
}

enum State {
    Idle,
    Recording {
        mic: Option<MicCapture>,
        start_fg: isize,
        started: Instant,
        /// Released before the minimum window: keep listening (tap-latch).
        latched: bool,
        /// Smoothed mic level reached the speech threshold at least once.
        voice_seen: bool,
        /// Running maximum smoothed level for adaptive quiet detection.
        max_level: f32,
        /// When the level dropped below the adaptive quiet threshold.
        quiet_since: Option<Instant>,
    },
    Notice {
        until: Instant,
        kind: Kind,
        title: String,
        subtitle: String,
    },
    /// One active alarm signal + overlay. Overdue alarms are grouped by the
    /// router and ring once; nothing else rings while this state is active.
    Ringing {
        signal: command::alarm::SignalHandle,
        until: Instant,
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
        let check = config::check_config_file(&data_dir);
        let cfg = check.effective;
        let errors = check.errors;
        let report = serde_json::json!({
            "ok": errors.is_empty(),
            "version": VERSION,
            "voice_mode": cfg.voice_mode,
            "wake_word": cfg.wake_word,
            "wake_word_required": cfg.wake_word_required,
            "shell_enabled": cfg.shell_enabled,
            "dry_run": cfg.dry_run,
            "mute_button": cfg.mute_button,
            "toggle": cfg.toggle,
            "max_record_secs": cfg.max_record_secs,
            "min_record_ms": cfg.min_record_ms,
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
        match Asr::load(&models_dir, &lang, &[]) {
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
        let data_dir = args.data_dir.clone().unwrap_or_else(exe_dir);
        let hotwords = Config::load(&data_dir).clamped().hotwords();
        let asr = match Asr::load(&models_dir, &cfg_lang, &hotwords) {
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
        let res = asr.transcribe(&pcm);
        pcm.zeroize();
        match res {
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
        let asr = match Asr::load(&models_dir, &cfg_lang, &[]) {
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
            "MIC OK: {} samples ({:.2} s), peak={:.3} ({:.0} dBFS), rms={:.1} dBFS, capped={}, error={:?}",
            outcome.samples.len(),
            outcome.samples.len() as f64 / audio::TARGET_RATE as f64,
            peak,
            audio::rms_to_dbfs(peak),
            outcome.rms_db,
            outcome.capped,
            outcome.error
        );
        if let Some(e) = outcome.error {
            eprintln!("stt: {e}");
            std::process::exit(5);
        }
        let mut pcm = outcome.samples;
        clamp_pcm(&mut pcm);
        let t_asr = Instant::now();
        let res = asr.transcribe(&pcm);
        let asr_ms = t_asr.elapsed().as_millis();
        pcm.zeroize();
        match res {
            Ok(text) => {
                println!("ASR: {asr_ms} ms");
                println!("TEXT: {text}");
            }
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

    if args.api != shm::EXT_API {
        eprintln!(
            "stt: incompatible host API {} (need {}) / несовместимый API хоста",
            args.api,
            shm::EXT_API
        );
        std::process::exit(2);
    }
    let Some(shm_name) = args.shm.clone() else {
        eprintln!("stt: --shm <name> is required (started by the DualSense Mouse host) / не задан --shm");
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
        eprintln!("stt: failed to open shared channel {shm_name} / не удалось открыть канал");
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
    let hotwords = cfg.hotwords();
    let report_dir = data_dir.clone();
    let initial_ctx = reporter_ctx(&args.app_version, &cfg, false, false, "starting");
    dsm_reporter::context::init_process(&report_dir);
    dsm_reporter::context::install_crash_hooks();
    dsm_reporter::context::set_context(&initial_ctx);
    let heartbeat = Arc::new(AtomicU64::new(mono_ms()));
    spawn_hang_watchdog(heartbeat.clone(), report_dir);

    let loaded = Asr::load(&models_dir, resolved_lang, &hotwords);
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
    // True when an alarm ring was interrupted by PTT and the following
    // utterance must be told (so «Jarvis, стоп/отмена» reports honestly).
    let mut alarm_interrupted = false;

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
                    eprintln!("stt: parent process {pid} exited — stopping / родительский процесс завершён");
                    break;
                }
            }
        }
        let now = Instant::now();
        let now_ms = unsafe { GetTickCount() };
        ext.pump();
        probe.pump(now);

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

        // Fire due timers/alarms (~4 times per second). The router removes
        // ALL overdue alarms at once as one group and only one signal/overlay
        // may be active: while recording, already ringing or while the user
        // is holding/toggling the trigger to speak, nothing new fires
        // (previously one alarm per 250 ms tick spawned overlapping 4-beep
        // threads after boot).
        if last_alarm_tick.elapsed() >= Duration::from_millis(250) {
            last_alarm_tick = Instant::now();
            let busy = matches!(state, State::Recording { .. } | State::Ringing { .. })
                || (want && !block_until_release);
            if !busy && !cfg.dry_run {
                let now_unix = command::alarm::unix_now();
                let due_now = router.next_alarm_unix().map(|t| t <= now_unix).unwrap_or(false);
                if due_now {
                    let due = router.tick_group(now_unix, false);
                    if let Some(group) = command::alarm::RingGroup::new(due) {
                        let title = group.title(ui_lang);
                        let subtitle = group.subtitle(ui_lang);
                        ext.show(Kind::Alarm, &title, &subtitle, 0.0);
                        let signal = command::alarm::SignalHandle::start(4, Duration::from_millis(1100));
                        state = State::Ringing {
                            signal,
                            until: now + Duration::from_millis(RING_MS),
                        };
                        alarm_interrupted = false;
                        block_until_release = false;
                        toggle_active = false;
                    }
                }
            }
        }

        match &mut state {
            State::Idle => {
                let alarm_ctx = alarm_interrupted;
                alarm_interrupted = false;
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
                                    // Recording started right after PTT interrupted
                                    // an alarm ring: keep the context for the
                                    // recognized utterance (honest cancel report).
                                    alarm_interrupted = alarm_ctx;
                                    state = State::Recording {
                                        mic: Some(mic),
                                        start_fg: fg,
                                        started: now,
                                        latched: false,
                                        voice_seen: false,
                                        max_level: 0.0,
                                        quiet_since: None,
                                    };
                                    let hint = recording_hint(&cfg, ui_lang, probe.editable(), false, 0);
                                    ext.show(Kind::Rec, command::tr(ui_lang, "● Запись…", "● Recording…"), &hint, 0.0);
                                    ext.pump();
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
            State::Recording { mic, start_fg, started, latched, voice_seen, max_level, quiet_since } => {
                // Focus changes never discard an in-flight recording. STT 0.2.5:
                // a short press/tap released before `min_record_ms` latches the
                // recording instead of dropping it; it then stops at the minimum
                // window + pause, after an idle wait when nothing was said, on a
                // second press, or at the latch cap. Holding past the minimum
                // window and releasing still stops immediately (classic PTT).
                let max_dur = Duration::from_secs(cfg.max_record_secs as u64);
                let elapsed = started.elapsed();
                let elapsed_ms = elapsed.as_millis() as u64;
                let capped = elapsed >= max_dur + Duration::from_millis(40);
                let min_ms = cfg.min_record_ms as u64;
                if let Some(m) = mic.as_ref() {
                    let lvl = m.level();
                    if lvl > *max_level {
                        *max_level = lvl;
                    }
                    if lvl >= VOICE_LEVEL_MIN {
                        *voice_seen = true;
                    }
                    let quiet_thr = (*max_level * 0.22).clamp(0.015, 0.08);
                    if lvl < quiet_thr {
                        if quiet_since.is_none() {
                            *quiet_since = Some(now);
                        }
                    } else {
                        *quiet_since = None;
                    }
                }
                let quiet_ms = quiet_since
                    .map(|t| now.saturating_duration_since(t).as_millis() as u64)
                    .unwrap_or(0);
                let latch_stop = !cfg.toggle
                    && *latched
                    && tap_latch_stop(elapsed_ms, min_ms, *voice_seen, quiet_ms);
                let stop = if cfg.toggle {
                    !want || capped
                } else if *latched {
                    latch_stop || pressed_edge || capped
                } else if raw {
                    capped
                } else if elapsed_ms < min_ms {
                    // Released before the minimum window: keep listening.
                    *latched = true;
                    if quiet_since.is_none() {
                        *quiet_since = Some(now);
                    }
                    false
                } else {
                    true
                };
                if stop {
                    // ---- Stop and JOIN capture BEFORE recognition ----
                    let outcome = match mic.take() {
                        Some(m) => m.stop(),
                        None => audio::CaptureOutcome {
                            samples: Vec::new(),
                            error: Some("Microphone already stopped / Микрофон уже остановлен".into()),
                            capped: false,
                            peak: 0.0,
                            rms_db: audio::rms_to_dbfs(0.0),
                        },
                    };
                    let alarm_ctx = alarm_interrupted;
                    alarm_interrupted = false;
                    // Microphone is closed here: no COM/WASAPI handle remains.
                    let dur_s = started.elapsed().as_secs_f32();
                    let peak = outcome.peak;
                    let peak_db = audio::rms_to_dbfs(peak);
                    let rec_summary = |lang: Lang| match lang {
                        Lang::Ru => format!("Запись {:.1} с · пик {:.0} дБ", dur_s, peak_db),
                        Lang::En => format!("Recorded {:.1} s · peak {:.0} dB", dur_s, peak_db),
                    };
                    let mut samples = outcome.samples;
                    if dur_s < 0.15 {
                        samples.zeroize();
                        let title = command::tr(ui_lang, "Слишком коротко", "Too short");
                        let sub_show = command::tr(
                            ui_lang,
                            "Удерживайте кнопку, пока говорите, или нажмите ещё раз после паузы",
                            "Hold the button while speaking, or tap once and pause after the phrase",
                        );
                        ext.show(Kind::Hint, title, sub_show, 0.0);
                        state = State::Notice {
                            until: now + Duration::from_millis(2600),
                            kind: Kind::Hint,
                            title: title.into(),
                            subtitle: format!("{sub_show} · {:.1} с", dur_s),
                        };
                        block_until_release = !cfg.toggle;
                        toggle_active = false;
                    } else if let Some(err) = outcome.error {
                        samples.zeroize();
                        let title = command::tr(ui_lang, "Ошибка микрофона", "Microphone error");
                        ext.show(Kind::Err, title, &snippet(&err, 80), 0.0);
                        state = State::Notice {
                            until: now + Duration::from_millis(3400),
                            kind: Kind::Err,
                            title: title.into(),
                            subtitle: snippet(&err, 120),
                        };
                        block_until_release = !cfg.toggle;
                        toggle_active = false;
                    } else if peak < 0.005 && outcome.rms_db < -55.0 {
                        // Nothing but silence reached the microphone: tell the
                        // user explicitly instead of showing "nothing recognized".
                        samples.zeroize();
                        let title = command::tr(ui_lang, "Речь не записана — тишина", "No speech captured — silence");
                        let sub = match ui_lang {
                            Lang::Ru => format!("{} · проверьте микрофон и говорите ближе к нему", rec_summary(ui_lang)),
                            Lang::En => format!("{} · check the microphone and speak closer", rec_summary(ui_lang)),
                        };
                        ext.show(Kind::Err, title, &sub, 0.0);
                        state = State::Notice {
                            until: now + Duration::from_millis(3600),
                            kind: Kind::Err,
                            title: title.into(),
                            subtitle: sub,
                        };
                        block_until_release = !cfg.toggle;
                        toggle_active = false;
                    } else {
                        let busy_sub = match ui_lang {
                            Lang::Ru => format!("{} · микрофон выключен, идёт распознавание", rec_summary(ui_lang)),
                            Lang::En => format!("{} · microphone off, recognizing", rec_summary(ui_lang)),
                        };
                        ext.show(
                            Kind::Busy,
                            command::tr(ui_lang, "Распознавание…", "Recognizing…"),
                            &busy_sub,
                            0.0,
                        );
                        // Paint the "Recognizing…" frame before the blocking decode.
                        ext.pump();
                        let decode_t = Instant::now();
                        let text_res = match asr.as_ref() {
                            Some(a) => a.transcribe(&samples),
                            None => Err("model not loaded / модель не загружена".to_string()),
                        };
                        let decode_ms = decode_t.elapsed().as_millis() as u64;
                        // Wipe captured PCM promptly (RAM only; never on disk).
                        samples.zeroize();
                        match text_res {
                            Ok(text) if text.is_empty() => {
                                let title = command::tr(ui_lang, "Речь не распознана", "Speech not recognized");
                                let sub = match ui_lang {
                                    Lang::Ru => format!("{} · попробуйте ещё раз ближе к микрофону", rec_summary(ui_lang)),
                                    Lang::En => format!("{} · try again closer to the microphone", rec_summary(ui_lang)),
                                };
                                ext.show(Kind::Hint, title, &sub, 0.0);
                                state = State::Notice {
                                    until: now + Duration::from_millis(3000),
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
                                let out = router.on_text_with_alarm(&text, &cfg, ui_lang, now_unix, alarm_ctx);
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
                                        let sn = snippet(&text, 80);
                                        let title = command::tr(ui_lang, "✓ Готово", "✓ Done");
                                        let sub = match ui_lang {
                                            Lang::Ru => format!("{sn} · запись {dur_s:.1} с · распознано за {:.1} с", decode_ms as f32 / 1000.0),
                                            Lang::En => format!("{sn} · recorded {dur_s:.1} s · recognized in {:.1} s", decode_ms as f32 / 1000.0),
                                        };
                                        ext.show(Kind::Done, title, &sub, 0.0);
                                        state = State::Notice {
                                            until: now + Duration::from_millis(3400),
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
                                            until: now + Duration::from_millis(3600),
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
                                    let heard = snippet(&text, 44);
                                    let shown_sub = if out.subtitle.is_empty() {
                                        match ui_lang {
                                            Lang::Ru => format!("Услышано: «{heard}»"),
                                            Lang::En => format!("Heard: “{heard}”"),
                                        }
                                    } else {
                                        match ui_lang {
                                            Lang::Ru => format!("«{heard}» → {}", snippet(&out.subtitle, 100)),
                                            Lang::En => format!("“{heard}” → {}", snippet(&out.subtitle, 100)),
                                        }
                                    };
                                    let hold_ms = match out.kind {
                                        OutcomeKind::Prompt => out.hold_ms.max(6000),
                                        OutcomeKind::Done => out.hold_ms.max(3400),
                                        OutcomeKind::Error => out.hold_ms.max(4400),
                                        _ => out.hold_ms.max(3000),
                                    };
                                    let title = if out.kind == OutcomeKind::Done {
                                        match ui_lang {
                                            Lang::Ru => format!("✓ {}", out.title),
                                            Lang::En => format!("✓ {}", out.title),
                                        }
                                    } else {
                                        out.title.clone()
                                    };
                                    ext.show(kind_ui, &title, &shown_sub, 0.0);
                                    state = State::Notice {
                                        until: now + Duration::from_millis(hold_ms),
                                        kind: kind_ui,
                                        title,
                                        subtitle: shown_sub,
                                    };
                                    block_until_release = !cfg.toggle;
                                    toggle_active = false;
                                }
                            }
                            Err(e) => {
                                let title = command::tr(ui_lang, "Ошибка распознавания", "Recognition error");
                                let sub = format!("{} · {}", snippet(&e, 100), rec_summary(ui_lang));
                                ext.show(Kind::Err, title, &sub, 0.0);
                                state = State::Notice {
                                    until: now + Duration::from_millis(3600),
                                    kind: Kind::Err,
                                    title: title.into(),
                                    subtitle: sub,
                                };
                                block_until_release = !cfg.toggle;
                                toggle_active = false;
                            }
                        }
                    }
                } else if let Some(m) = mic.as_ref() {
                    let elapsed_f = elapsed.as_secs_f32();
                    let title = format!("● Запись {:.0}:{:02}", elapsed_f as u32 / 60, (elapsed_f as u32) % 60);
                    let min_left_ms = if *latched { min_ms.saturating_sub(elapsed_ms) } else { 0 };
                    let hint = recording_hint(&cfg, ui_lang, probe.editable(), *latched, min_left_ms);
                    let db = m.dbfs();
                    let peak = m.peak();
                    let peak_db = audio::rms_to_dbfs(peak);
                    let meter = if *latched && min_left_ms > 0 {
                        match ui_lang {
                            Lang::Ru => format!("мин. окно · ещё {:.1} с", min_left_ms as f32 / 1000.0),
                            Lang::En => format!("min. window · {:.1} s left", min_left_ms as f32 / 1000.0),
                        }
                    } else if *latched && !*voice_seen {
                        command::tr(ui_lang, "жду команду…", "waiting for command…").to_string()
                    } else if elapsed_f > 1.0 && peak < 0.02 {
                        command::tr(ui_lang, "тихо / нет сигнала — проверьте микрофон", "quiet / no signal — check microphone").to_string()
                    } else if peak >= 0.02 {
                        match ui_lang {
                            Lang::Ru => format!("RMS {:.0} дБ · пик {:.0} дБ", db, peak_db),
                            Lang::En => format!("RMS {:.0} dB · peak {:.0} dB", db, peak_db),
                        }
                    } else {
                        command::tr(ui_lang, "слушаю…", "listening…").to_string()
                    };
                    if let Some(o) = ext.overlay.as_mut() {
                        o.set_level(m.level(), db, peak, &meter, &title, &hint);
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
            State::Ringing { signal, until } => {
                let expired = now >= *until;
                let interrupted = want && !block_until_release;
                if expired || interrupted {
                    // Stop beeps immediately (flag + condvar + PlaySound stop),
                    // hide the alarm overlay and return to Idle. If the user
                    // pressed PTT to talk, the next tick starts recording and
                    // the utterance is told an alarm had been ringing.
                    signal.stop();
                    ext.hide();
                    if interrupted {
                        alarm_interrupted = true;
                    }
                    state = State::Idle;
                }
            }
        }

        let state_name = match &state {
            State::Idle => "idle",
            State::Recording { .. } => "recording",
            State::Notice { .. } => "notice",
            State::Ringing { .. } => "ringing",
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
            let mut out = m.stop();
            out.samples.zeroize();
        }
    }
    if let State::Ringing { signal, .. } = &mut state {
        signal.stop();
    }
    ext.hide();
    unsafe {
        timeEndPeriod(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tap_latch_waits_min_window_and_stops_on_pause_or_idle() {
        // Before the minimum window the latch must keep recording even with silence.
        assert!(!tap_latch_stop(0, 1500, false, 0));
        assert!(!tap_latch_stop(1499, 1500, true, 800));
        // At the window: stops on a finished speech pause (>= 700 ms)...
        assert!(tap_latch_stop(1500, 1500, true, 700));
        assert!(!tap_latch_stop(1500, 1500, true, 699));
        // ...or after the idle wait when nothing was said at all.
        assert!(!tap_latch_stop(3000, 1500, false, 5000));
        assert!(tap_latch_stop(6000, 1500, false, 0));
        // Hard latch cap regardless of speech/quiet state.
        assert!(tap_latch_stop(12000, 1500, true, 0));
        assert!(tap_latch_stop(12000, 1500, false, 0));
        // Custom shorter window is honoured.
        assert!(tap_latch_stop(700, 500, true, 700));
    }
}
