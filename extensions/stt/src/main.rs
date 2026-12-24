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
mod config;
mod inject;
mod overlay;
mod shm;
mod uia;

use crate::asr::Asr;
use crate::audio::{clamp_pcm, read_wav_file, MicCapture};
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
    feed_wav: Option<PathBuf>,
    mic_test_ms: Option<u64>,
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
        feed_wav: None,
        mic_test_ms: None,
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
            "--feed-wav" => a.feed_wav = next().map(PathBuf::from),
            "--mic-test" => {
                a.mic_test_ms = Some(next().and_then(|v| v.parse().ok()).unwrap_or(2000).min(30_000))
            }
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
    let report_dir = data_dir.clone();
    let initial_ctx = reporter_ctx(&args.app_version, &cfg, false, false, "starting");
    dsm_reporter::context::init_process(&report_dir);
    dsm_reporter::context::install_crash_hooks();
    dsm_reporter::context::set_context(&initial_ctx);
    let heartbeat = Arc::new(AtomicU64::new(mono_ms()));
    spawn_hang_watchdog(heartbeat.clone(), report_dir);

    let loaded = Asr::load(&models_dir, &cfg.language);
    let (asr, asr_err) = match loaded {
        Ok(a) => (Some(a), None),
        Err(e) => (None, Some(e)),
    };
    let mut probe = FocusProbe::new();
    let mut injector = Injector::new();
    let mut ext = HostedExt {
        overlay: Overlay::new(),
    };
    let mut state = State::Idle;
    let mut toggle_active = false;
    let mut block_until_release = false;
    let mut was_raw = false;
    let mut last_parent_check = Instant::now();
    let mut last_ctx_update = Instant::now();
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
                        state = State::Notice {
                            until: now + Duration::from_millis(2600),
                            kind: Kind::Err,
                            title: "Модель распознавания не найдена".into(),
                            subtitle: err,
                        };
                        ext.show(Kind::Err, "Модель распознавания не найдена", "Проверьте файлы модели рядом с stt.exe", 0.0);
                        block_until_release = !cfg.toggle;
                        toggle_active = false;
                    } else if !probe.editable() {
                        if gamepad_only {
                            // Mute pressed in a game/desktop: never nag with a
                            // hint overlay and never open the microphone.
                            toggle_active = false;
                            block_until_release = true;
                        } else {
                            // Open the microphone only for an active editable field.
                            ext.show(
                                Kind::Hint,
                                "Голосовой ввод: поле ввода неактивно",
                                "Поставьте курсор в текстовое поле и удерживайте клавишу",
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
                                ext.show(
                                    Kind::Rec,
                                    "● Запись…",
                                    "Отпустите клавишу — текст вставится в активное поле",
                                    0.0,
                                );
                            }
                            Err(e) => {
                                ext.show(Kind::Err, "Микрофон недоступен", &snippet(&e, 80), 0.0);
                                state = State::Notice {
                                    until: now + Duration::from_millis(2800),
                                    kind: Kind::Err,
                                    title: "Микрофон недоступен".into(),
                                    subtitle: snippet(&e, 120),
                                };
                                block_until_release = !cfg.toggle;
                                toggle_active = false;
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
                    ext.show(
                        Kind::Err,
                        "Запись отменена",
                        "Активное окно изменилось — микрофон выключен",
                        0.0,
                    );
                    state = State::Notice {
                        until: now + Duration::from_millis(2200),
                        kind: Kind::Err,
                        title: "Запись отменена".into(),
                        subtitle: "Активное окно изменилось — микрофон выключен".into(),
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
                        ext.show(
                            Kind::Hint,
                            "Слишком коротко",
                            "Удерживайте клавишу, пока говорите — микрофон выключен",
                            0.0,
                        );
                        state = State::Notice {
                            until: now + Duration::from_millis(1500),
                            kind: Kind::Hint,
                            title: "Слишком коротко".into(),
                            subtitle: "Удерживайте клавишу, пока говорите".into(),
                        };
                        block_until_release = !cfg.toggle;
                        toggle_active = false;
                    } else if let Some(err) = outcome.error {
                        ext.show(Kind::Err, "Ошибка микрофона", &snippet(&err, 80), 0.0);
                        state = State::Notice {
                            until: now + Duration::from_millis(2800),
                            kind: Kind::Err,
                            title: "Ошибка микрофона".into(),
                            subtitle: snippet(&err, 120),
                        };
                        block_until_release = !cfg.toggle;
                        toggle_active = false;
                    } else {
                        let mut pcm = outcome.samples;
                        ext.show(
                            Kind::Busy,
                            "Распознавание…",
                            "Микрофон уже выключен · офлайн tinyasr",
                            0.0,
                        );
                        let text_res = match asr.as_ref() {
                            Some(a) => a.transcribe(&pcm),
                            None => Err("модель не загружена".to_string()),
                        };
                        // Wipe captured PCM promptly; nothing was written to disk.
                        for s in &mut pcm {
                            *s = 0.0;
                        }
                        dur_s = dur_s.max(0.0);
                        match text_res {
                            Ok(text) if text.is_empty() => {
                                ext.show(
                                    Kind::Hint,
                                    "Ничего не распознано",
                                    "Попробуйте ещё раз ближе к микрофону",
                                    0.0,
                                );
                                state = State::Notice {
                                    until: now + Duration::from_millis(1800),
                                    kind: Kind::Hint,
                                    title: "Ничего не распознано".into(),
                                    subtitle: format!("Запись {:.1} с · микрофон выключен", dur_s),
                                };
                                block_until_release = !cfg.toggle;
                                toggle_active = false;
                            }
                            Ok(text) => {
                                // Fail closed if focus/field changed while decoding.
                                let still_fg = (unsafe { GetForegroundWindow() } as isize) == *start_fg
                                    && probe.foreground() as isize == *start_fg;
                                if !still_fg || !probe.editable() {
                                    ext.show(
                                        Kind::Err,
                                        "Текст не вставлен",
                                        "Активное поле ввода потеряно во время распознавания",
                                        0.0,
                                    );
                                    state = State::Notice {
                                        until: now + Duration::from_millis(2600),
                                        kind: Kind::Err,
                                        title: "Текст не вставлен".into(),
                                        subtitle: "Активное поле ввода потеряно".into(),
                                    };
                                    block_until_release = !cfg.toggle;
                                    toggle_active = false;
                                } else if injector.type_str(&text) {
                                    let sn = snippet(&text, 90);
                                    ext.show(
                                        Kind::Done,
                                        "Готово",
                                        &format!("{} · {:.1} с", sn, dur_s),
                                        0.0,
                                    );
                                    state = State::Notice {
                                        until: now + Duration::from_millis(1900),
                                        kind: Kind::Done,
                                        title: "Готово".into(),
                                        subtitle: format!("{sn} · {:.1} с", dur_s),
                                    };
                                    block_until_release = !cfg.toggle;
                                    toggle_active = false;
                                } else {
                                    let code = injector.last_error();
                                    let sub = format!(
                                        "SendInput отклонён (код 0x{code:08X}) — текст не введён"
                                    );
                                    ext.show(Kind::Err, "Текст не вставлен", &sub, 0.0);
                                    state = State::Notice {
                                        until: now + Duration::from_millis(2800),
                                        kind: Kind::Err,
                                        title: "Текст не вставлен".into(),
                                        subtitle: sub,
                                    };
                                    block_until_release = !cfg.toggle;
                                    toggle_active = false;
                                }
                            }
                            Err(e) => {
                                ext.show(Kind::Err, "Ошибка распознавания", &snippet(&e, 80), 0.0);
                                state = State::Notice {
                                    until: now + Duration::from_millis(2800),
                                    kind: Kind::Err,
                                    title: "Ошибка распознавания".into(),
                                    subtitle: snippet(&e, 120),
                                };
                                block_until_release = !cfg.toggle;
                                toggle_active = false;
                            }
                        }
                    }
                } else if let Some(m) = mic.as_ref() {
                    let elapsed = started.elapsed().as_secs_f32();
                    let title = format!("● Запись {:.0}:{:02}", elapsed as u32 / 60, (elapsed as u32) % 60);
                    if let Some(o) = ext.overlay.as_mut() {
                        o.set_level(
                            m.level(),
                            &title,
                            "Отпустите клавишу — микрофон выключится, текст вставится",
                        );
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
