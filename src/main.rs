//! DualSense Mouse v2 — tray-first background service.
//!
//! Threads: `dsm-hid` (controller reader), `dsm-engine` (500 Hz input engine),
//! `dsm-watcher` (foreground/cursor window watcher, profile arbiter, Steam game
//! detection, anti-cheat safety switch), `dsm-overlay` (layered battery widget),
//! `dsm-tray` (tray icon + menu + notifications), `dsm-http` (loopback web UI).
//! The heavy UI lives in the external browser, not in this process.

#![cfg_attr(
    all(not(debug_assertions), not(feature = "console")),
    windows_subsystem = "windows"
)]

mod about;
mod anticheat;
mod audio;
mod audio_service;
mod battery;
mod device_key;
mod doom;
mod driver;
mod dualsense;
mod edition;
mod electronika_audio;
mod energy;
mod engine2;
mod extensions;
mod feedback;
mod game_feedback;
mod hid;
mod hw_info;
mod inject2;
mod learned_cards;
mod license;
mod locator;
mod log;
mod memtrim;
mod model;
mod mp3;
mod overlay;
mod pad_mode;
mod presets;
mod reporter;
mod secure_pin;
mod shortcut;
mod state;
mod steam_art;
mod stt_config;
mod swipe_config;
mod tester;
mod tray;
mod updater;
mod v2config;
mod version;
mod wallpaper;
mod skins;
mod watcher;
mod web;
mod win;
mod xbox;

use crate::engine2::{Engine, TickFlags};
use crate::inject2::WinSink;
use crate::state::{Mode, Shared};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use windows_sys::Win32::Media::{timeBeginPeriod, timeEndPeriod};
use windows_sys::Win32::System::SystemInformation::GetTickCount64;

const ENGINE_TICK: Duration = Duration::from_millis(2);
const REPORT_FRESHNESS: Duration = Duration::from_millis(300);

struct Cli {
    dry_run: bool,
    paused: bool,
    no_browser: bool,
    no_shortcuts: bool,
    /// Start hidden in the tray: no browser window and no shortcut creation.
    tray: bool,
    simulate_anticheat: Option<String>,
    help: bool,
}

fn parse_args() -> Cli {
    let mut cli = Cli {
        dry_run: false,
        paused: false,
        no_browser: false,
        no_shortcuts: false,
        tray: false,
        simulate_anticheat: None,
        help: false,
    };
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--dry-run" => cli.dry_run = true,
            "--paused" => cli.paused = true,
            "--no-browser" => cli.no_browser = true,
            "--no-shortcuts" => cli.no_shortcuts = true,
            // Used by the installer's autostart entry when "start in tray" is
            // off: a normal start (browser opens). Accepted for clarity.
            "--autostart" => {}
            "--tray" | "--minimized" => cli.tray = true,
            "--simulate-anticheat" => {
                cli.simulate_anticheat = Some(args.next().unwrap_or_else(|| "EasyAntiCheat".into()));
            }
            "--help" | "-h" | "/?" => cli.help = true,
            _ => {}
        }
    }
    if cli.tray {
        // Autostart / "start in tray": stay in the notification area only.
        cli.no_browser = true;
        cli.no_shortcuts = true;
    }
    cli
}

fn print_help() {
    let lines = [
        concat!(
            "DualSense Mouse ",
            env!("CARGO_PKG_VERSION"),
            " — DualSense как параллельная мышь и клавиатура (фоновый сервис + веб-UI)."
        ),
        "",
        "Использование: DualSenseMouse [параметры]",
        "",
        "Параметры:",
        "  --dry-run                 Ничего не отправлять в Windows (только индикация и журнал).",
        "  --paused                  Стартовать с выключенным вводом; включить можно в трее/web-UI.",
        "  --no-browser              Не открывать браузер с настройками при запуске.",
        "  --no-shortcuts            Не создавать ярлыки на рабочем столе и в меню «Пуск».",
        "  --tray                    Запуск свёрнутым в трей: без браузера и без ярлыков (для автозагрузки).",
        "  --simulate-anticheat [ИМЯ] Имитировать обнаружение античита (проверка safety switch).",
        "  --help                    Показать эту справку.",
        "",
        "Приложение работает в трее; настройки открываются в браузере автоматически при запуске,",
        "ярлыком «DualSense Mouse» на рабочем столе, из меню трея или повторным запуском exe.",
        "Данные: %LOCALAPPDATA%\\DualSenseMouse (config.json, logs, cache, backups).",
        "Переменные: DUALSENSE_MOUSE_DATA, DUALSENSE_MOUSE_CONFIG.",
    ];
    println!("{}", lines.join("\n"));
}

fn spawn_named<F>(threads: &mut Vec<JoinHandle<()>>, name: &str, stack: usize, f: F)
where
    F: FnOnce() + Send + 'static,
{
    match std::thread::Builder::new()
        .name(name.to_string())
        .stack_size(stack)
        .spawn(f)
    {
        Ok(h) => threads.push(h),
        Err(e) => log::error(format!("Не удалось запустить поток {name}: {e}")),
    }
}

fn main() {
    // Detached self-update helper (a copy of this exe in the update folder):
    // must run before the single-instance mutex, shortcuts, logging and the
    // web server. It waits for the old process to exit, installs the verified
    // MSI and restarts the app.
    let raw_args: Vec<String> = std::env::args().skip(1).collect();
    if raw_args.first().map(|a| a == updater::HELPER_FLAG).unwrap_or(false) {
        std::process::exit(updater::run_update_helper(&raw_args[1..]));
    }

    let cli = parse_args();
    if cli.help {
        print_help();
        return;
    }

    win::enable_dpi_awareness();
    // 1 ms timer resolution for the host process: without it the 500 Hz input
    // engine runs at ~64 Hz and touchpad swipes for Swipe-KeyPad are sampled
    // coarsely (Windows 10/11 per-process timer behaviour; released on exit).
    unsafe {
        timeBeginPeriod(1);
    }

    // Single instance: a second launch asks the running tray instance to open
    // the web UI and exits.
    let Some(_instance_guard) = win::acquire_single_instance() else {
        return;
    };

    let (cfg, config_path, warning) = v2config::load_settings();
    log::init(&v2config::log_dir(), cfg!(debug_assertions) || cfg!(feature = "console"));
    log::set_level_str(&cfg.app.log_level);
    updater::recover_interrupted_extension_swaps();
    updater::log_last_update_result();
    log::info(format!(
        "DualSense Mouse {} запускается (dry_run={}, paused={}, профилей={}), настройки: {}",
        env!("CARGO_PKG_VERSION"),
        cli.dry_run,
        cli.paused,
        cfg.profiles.len(),
        config_path.display()
    ));
    if let Some(w) = &warning {
        log::warn(w);
    }

    // Desktop + Start Menu shortcuts: the only obvious way back to the
    // browser UI when the tray icon sits in the Windows 11 overflow area.
    if !cli.no_shortcuts {
        let created = shortcut::ensure_shortcuts();
        if created.is_empty() {
            log::warn("Ярлыки не созданы (рабочий стол/меню «Пуск» недоступны)");
        }
    }

    let shared = Arc::new(Shared::new(cfg, config_path, cli.dry_run, warning));
    shared.enabled.store(!cli.paused, Ordering::Relaxed);
    if let Ok(mut g) = shared.ext_enabled.lock() {
        *g = extensions::load_enabled();
    }
    if let Some(name) = cli.simulate_anticheat.clone() {
        if let Ok(mut m) = shared.mock_anticheat.lock() {
            *m = Some(state::MockAntiCheat { name, source: "cli".into(), until: None });
        }
        log::warn("Включена симуляция античита для проверки safety switch");
    }
    memtrim::publish_memory(&shared);
    // Crash/hang context slot, panic/SEH hooks and the background error-report
    // sender/watchdog (queue stays local when no GitHub token is configured).
    reporter::init(shared.clone(), v2config::data_dir());

    // Local web UI server first, so the tray and the startup browser can use it.
    if let Err(e) = web::start(shared.clone()) {
        log::error(format!("Веб-интерфейс не запущен: {e}"));
    }

    let mut threads: Vec<JoinHandle<()>> = Vec::new();
    {
        let sh = shared.clone();
        spawn_named(&mut threads, "dsm-hid", 256 * 1024, move || hid::run(sh));
    }
    {
        let sh = shared.clone();
        spawn_named(&mut threads, "dsm-engine", 256 * 1024, move || engine_worker(sh));
    }
    {
        let sh = shared.clone();
        spawn_named(&mut threads, "dsm-watcher", 512 * 1024, move || watcher::run(sh));
    }
    {
        let sh = shared.clone();
        spawn_named(&mut threads, "dsm-overlay", 256 * 1024, move || overlay::run(sh));
    }
    {
        let sh = shared.clone();
        spawn_named(&mut threads, "dsm-input-tester", 256 * 1024, move || tester::run(sh));
    }
    {
        let sh = shared.clone();
        spawn_named(&mut threads, "dsm-doom", 256 * 1024, move || doom::run(sh));
    }
    {
        let sh = shared.clone();
        spawn_named(&mut threads, "dsm-ext-host", 256 * 1024, move || extensions::run(sh));
    }
    {
        let sh = shared.clone();
        spawn_named(&mut threads, "dsm-updater", 256 * 1024, move || updater::run(sh));
    }
    {
        let sh = shared.clone();
        spawn_named(&mut threads, "dsm-game-feedback", 256 * 1024, move || game_feedback::run(sh));
    }
    {
        let sh = shared.clone();
        spawn_named(&mut threads, "dsm-tray", 256 * 1024, move || tray::run(sh));
    }
    {
        let sh = shared.clone();
        spawn_named(&mut threads, "dsm-battery", 128 * 1024, move || battery::run(sh));
    }
    // Tell the detached update helper that this version started successfully
    // (it restores the previous version if this marker does not appear).
    updater::write_startup_health_marker();

    if !cli.no_browser {
        std::thread::Builder::new()
            .name("dsm-open-ui".into())
            .stack_size(128 * 1024)
            .spawn(|| {
                std::thread::sleep(Duration::from_millis(700));
                web::open_in_browser();
            })
            .ok();
    }

    // Main service loop: debounced auto-save, memory trim after the UI tab
    // closes, periodic memory stats and shutdown checks.
    let mut last_mem_publish = Instant::now();
    while shared.running.load(Ordering::Relaxed) {
        reporter::beat_main();
        shared.maybe_save();
        shared.wallpaper_tick();
        memtrim::maybe_auto_trim(&shared);
        if last_mem_publish.elapsed() >= Duration::from_secs(2) {
            memtrim::publish_memory(&shared);
            last_mem_publish = Instant::now();
        }
        std::thread::sleep(Duration::from_millis(40));
    }

    // Shutdown: stop threads (engine releases all held keys/buttons), save.
    shared.running.store(false, Ordering::Relaxed);
    for h in threads {
        let _ = h.join();
    }
    shared.flush_save(true);
    shared.flush_wallpaper();
    unsafe {
        timeEndPeriod(1);
    }
    log::info("Приложение завершено");
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum GuardKind {
    None,
    /// UAC consent / lock screen: input is on the isolated Winlogon desktop.
    Secure,
    /// Foreground window is elevated (High IL): UIPI blocks SendInput.
    Elevated,
}

impl GuardKind {
    fn reason(self) -> Option<&'static str> {
        match self {
            GuardKind::None => None,
            GuardKind::Secure => Some("secure_desktop"),
            GuardKind::Elevated => Some("elevated_foreground"),
        }
    }
}

/// 500 Hz engine loop. Reads the resolved profile/mode from the watcher.
fn engine_worker(shared: Arc<Shared>) {
    let mut engine = Engine::new();
    let mut sink = WinSink::new(!shared.dry_run, shared.clone());
    let mut next = Instant::now();
    let mut last_stats_publish = Instant::now();
    let mut last_ffb_poll = Instant::now() - Duration::from_secs(1);

    // Windows input guard. SendInput is subject to UIPI and cannot cross into
    // the UAC secure desktop, so instead of failing 500 times a second we
    // detect the blocked state, release our bookkeeping and wait for input to
    // become deliverable again.
    let self_elevated = win::process_is_elevated(std::process::id()).unwrap_or(false);
    shared.self_elevated.store(self_elevated, Ordering::Relaxed);
    let mut guard = GuardKind::None;
    let mut guard_clean = 0u8;
    let mut next_guard_poll = Instant::now();
    let mut last_unknown_desktop: Option<u32> = None;
    // Resolved-profile cache for the 500 Hz loop: cloning the whole profile
    // (dozens of strings/maps) every 2 ms is pure waste while config and the
    // active profile id are unchanged.
    let mut profile_cache: Option<(u64, Option<String>, Option<crate::model::Profile>)> = None;

    while shared.running.load(Ordering::Relaxed) {
        reporter::beat_engine();
        let now = Instant::now();

        // ---- Windows input guard poll (~10 Hz, a bit faster while blocked) ----
        if now >= next_guard_poll {
            let poll_ms = if guard == GuardKind::None { 100 } else { 70 };
            next_guard_poll = now + Duration::from_millis(poll_ms);
            let desk = win::input_desktop_status();
            let secure = desk == win::InputDesktop::Secure;
            if let win::InputDesktop::Unknown(code) = desk {
                if last_unknown_desktop != Some(code) {
                    last_unknown_desktop = Some(code);
                    log::warn(format!(
                        "Не удалось определить активный рабочий стол Windows (код {code})"
                    ));
                }
            } else {
                last_unknown_desktop = None;
            }
            let fg_elevated = if !secure && !self_elevated {
                win::foreground_pid().and_then(win::process_is_elevated)
            } else {
                None
            };
            let elevated = !secure && win::elevated_blocks(self_elevated, fg_elevated);
            let want = if secure {
                GuardKind::Secure
            } else if elevated {
                GuardKind::Elevated
            } else {
                GuardKind::None
            };
            if guard == GuardKind::None {
                if want != GuardKind::None {
                    guard = want;
                    guard_clean = 0;
                    shared.secure_desktop.store(want == GuardKind::Secure, Ordering::Relaxed);
                    shared
                        .elevated_foreground
                        .store(want == GuardKind::Elevated, Ordering::Relaxed);
                    shared.inject_blocked.store(false, Ordering::Relaxed);
                    shared.inject_error.store(0, Ordering::Relaxed);
                    if let Some(reason) = want.reason() {
                        shared.note_inject_notice(reason);
                    }
                    // Leave the driver (if it was active) before suspending:
                    // the driver releases held buttons even under UIPI.
                    let cfg_now = shared.cfg_arc();
                    let bridge_now = shared.effective_pad_bridge(); let (pref_mouse, pref_pad) = (cfg_now.app.mouse_driver, bridge_now.0);
                    let mode_now = shared.runtime.lock().ok().map(|r| r.mode).unwrap_or(Mode::Passive);
                    let (ac_active, ac_scan_ok) = shared
                        .anti_cheat
                        .lock()
                        .ok()
                        .map(|a| (a.active, a.scan_ok))
                        .unwrap_or((true, false));
                    sink.set_gamepad_emulation(bridge_now.1 == crate::model::LegacyGamepadEmulation::Rumblepad2);
                    sink.update_mouse_backend(pref_mouse, pref_pad, mode_now, true, ac_active, ac_scan_ok);
                    engine.abort();
                    if let Ok(mut live) = shared.live.lock() {
                        live.stats = engine.stats().clone();
                    }
                    sink.suspend();
                    shared.set_tester_drag(false, 0.0, 0.0);
                    log::warn(match want {
                        GuardKind::Secure => {
                            "Ввод приостановлен: активен защищённый рабочий стол Windows (UAC или экран блокировки)"
                        }
                        _ => "Ввод приостановлен: активное окно запущено от имени администратора (UIPI)",
                    });
                }
            } else if want == guard {
                guard_clean = 0;
            } else if want != GuardKind::None {
                // Direct switch between block reasons (rare, e.g. UAC prompt
                // closing onto an elevated window): stay guarded.
                guard = want;
                guard_clean = 0;
                shared.secure_desktop.store(want == GuardKind::Secure, Ordering::Relaxed);
                shared
                    .elevated_foreground
                    .store(want == GuardKind::Elevated, Ordering::Relaxed);
                if let Some(reason) = want.reason() {
                    shared.note_inject_notice(reason);
                }
            } else {
                // Require two consecutive clean polls before resuming input.
                guard_clean = guard_clean.saturating_add(1);
                if guard_clean >= 2 {
                    let was = guard;
                    guard = GuardKind::None;
                    guard_clean = 0;
                    shared.secure_desktop.store(false, Ordering::Relaxed);
                    shared.elevated_foreground.store(false, Ordering::Relaxed);
                    sink.resume();
                    log::info(match was {
                        GuardKind::Secure => "Защищённый рабочий стол закрыт: ввод возобновлён",
                        _ => "Повышенное окно потеряло фокус: ввод возобновлён",
                    });
                }
            }
            // Optional virtual-mouse driver: pick the effective backend on the
            // same ~10 Hz cadence (guard/UIPI, mode, anti-cheat, availability).
            // The handle stays open when either the mouse driver OR the legacy
            // virtual gamepad is enabled, so both features work independently.
            let cfg_now = shared.cfg_arc();
            let bridge_now = shared.effective_pad_bridge(); let (pref_mouse, pref_pad) = (cfg_now.app.mouse_driver, bridge_now.0);
            let mode_now = shared.runtime.lock().ok().map(|r| r.mode).unwrap_or(Mode::Passive);
            let (ac_active, ac_scan_ok) = shared
                .anti_cheat
                .lock()
                .ok()
                .map(|a| (a.active, a.scan_ok))
                .unwrap_or((true, false));
            sink.set_gamepad_emulation(bridge_now.1 == crate::model::LegacyGamepadEmulation::Rumblepad2);
            sink.update_mouse_backend(pref_mouse, pref_pad, mode_now, guard != GuardKind::None, ac_active, ac_scan_ok);
        }
        if guard != GuardKind::None {
            // No input while the Windows guard blocks it: force-feedback
            // rumble from a legacy game must stop as well.
            sink.poll_gamepad_feedback(false);
            // Blocked: do not tick the engine and do not call SendInput. Tell
            // an optional extension that capture is not allowed right now.
            shared.extension_capture_granted.store(false, Ordering::Relaxed);
            if let Some(link) = shared.ext_link.lock().ok().and_then(|g| g.clone()) {
                link.publish_input(None, extensions::IN_GUARD_BLOCKED);
            }
            if let Ok(guard) = shared.ext_observe_links.lock() {
                for link in guard.iter() {
                    link.publish_input(None, extensions::IN_GUARD_BLOCKED);
                }
            }
            next += ENGINE_TICK;
            let after = Instant::now();
            if next > after {
                std::thread::sleep(next - after);
            } else if after.saturating_duration_since(next) > Duration::from_millis(40) {
                next = after;
            }
            continue;
        }

        let now = Instant::now();
        let cfg_base = shared.cfg_arc();
        let pad_plan = shared.effective_pad_plan();
        let mut cfg_engine_override: Option<Box<crate::model::ConfigV2>> = None;
        if cfg_base.app.legacy_gamepad != pad_plan.bridge_enabled
            || cfg_base.app.legacy_gamepad_emulation != pad_plan.bridge_emulation
        {
            let mut c = (*cfg_base).clone();
            c.app.legacy_gamepad = pad_plan.bridge_enabled;
            c.app.legacy_gamepad_emulation = pad_plan.bridge_emulation;
            cfg_engine_override = Some(Box::new(c));
        }
        let cfg: &crate::model::ConfigV2 = cfg_engine_override.as_deref().unwrap_or(&cfg_base);
        let (mode, profile_id) = match shared.runtime.lock() {
            Ok(rt) => (rt.mode, rt.active_profile.clone()),
            Err(_) => (Mode::Paused, None),
        };
        let dev_state = shared
            .dev_pad
            .lock()
            .ok()
            .and_then(|g| *g)
            .and_then(|(st, until)| if now <= until { Some(st) } else { None });
        let raw_state = if let Some(st) = dev_state {
            Some(st)
        } else {
            match shared.live.lock() {
                Ok(live) => {
                    if live.connected && live.has_state {
                        live.last_report.and_then(|t| {
                            if now.saturating_duration_since(t) <= REPORT_FRESHNESS {
                                Some(live.state)
                            } else {
                                None
                            }
                        })
                    } else {
                        None
                    }
                }
                Err(_) => None,
            }
        };
        // RC9.8: family logic — Xbox / neutral generic pads have no touchpad.
        let raw_state = if pad_plan.touchpad_enabled { raw_state } else {
            raw_state.map(|mut st| { st.touch = [Default::default(); 2]; st.touchpad_click = false; st })
        };
        let state = if matches!(mode, Mode::Paused | Mode::Passive) {
            None
        } else {
            raw_state
        };
        // Mismatch needs the profile of the window under the cursor too: the
        // engine keeps only cursor motion + mouse buttons live in that mode
        // (keyboard/macro/launch/scroll stay blocked).
        let profile: Option<&crate::model::Profile> = if matches!(mode, Mode::Normal | Mode::Mismatch) {
            let seq = shared.cfg_seq();
            let hit = matches!(
                &profile_cache,
                Some((s, k, _)) if *s == seq && *k == profile_id
            );
            if !hit {
                let resolved = profile_id.as_deref().and_then(|id| cfg.find_profile(id)).cloned();
                profile_cache = Some((seq, profile_id.clone(), resolved));
            }
            profile_cache.as_ref().and_then(|(_, _, p)| p.as_ref())
        } else {
            None
        };
        let ui_focused = shared.ui_focused();
        // The tester move session pauses the profile layer for 15 s.
        let tester_move = mode == Mode::Normal && shared.tester_move_active();

        // ---- Optional extension bridge (raw state at 500 Hz) ----
        let live_connected = shared.live.lock().map(|l| l.connected).unwrap_or(false);
        let input_allowed = shared.enabled.load(Ordering::Relaxed)
            && matches!(mode, Mode::Normal | Mode::Mismatch);
        let capture_granted = input_allowed && raw_state.is_some() && !tester_move;
        shared
            .extension_capture_granted
            .store(capture_granted, Ordering::Relaxed);
        let mut flags = 0u32;
        if live_connected || raw_state.is_some() {
            flags |= extensions::IN_CONNECTED;
        }
        if raw_state.map(|s| s.full).unwrap_or(false) {
            flags |= extensions::IN_FULL;
        }
        if capture_granted {
            flags |= extensions::IN_CAPTURE_GRANTED;
        }
        if input_allowed {
            flags |= extensions::IN_INPUT_ALLOWED;
        }
        // Never leak live held buttons/touch to an extension while the
        // built-in policy has paused/blocked input (paused, passive,
        // handoff/doom): publish a neutral state instead of raw_state.
        let ext_state = if input_allowed { raw_state } else { None };
        if let Some(link) = shared.ext_link.lock().ok().and_then(|g| g.clone()) {
            link.publish_input(ext_state.as_ref(), flags);
        }
        // Read-only observers (input.observe) never receive CAPTURE_GRANTED,
        // so they cannot take over input; they only see the allowed frame.
        if let Ok(observe) = shared.ext_observe_links.lock() {
            if !observe.is_empty() {
                let observe_flags = flags & !extensions::IN_CAPTURE_GRANTED;
                for link in observe.iter() {
                    link.publish_input(ext_state.as_ref(), observe_flags);
                }
            }
        }
        // RC9.5: while the Electronika web screen is active it owns the
        // gamepad: mute built-in profile/system bindings so D-pad/Cross/Options
        // do not trigger browser shortcuts; the UI still receives raw input via
        // the existing live stream (/api/stream).
        let electronika_capture = crate::state::electronika_capture_active(
            shared.electronika_capture_until.load(Ordering::Relaxed),
            unsafe { GetTickCount64() },
        );
        let capture_input = shared.extension_capture.load(Ordering::Relaxed) || electronika_capture;

        // RC9.6: poll legacy-game force feedback (~60 Hz) while the virtual
        // gamepad is live; every other state forces zeroes so the physical
        // controller never keeps vibrating after pause/guard/capture.
        if !shared.dry_run {
            let ffb_allow = cfg.app.legacy_gamepad
                && matches!(mode, Mode::Normal | Mode::Mismatch | Mode::Handoff)
                && !capture_input
                && !tester_move;
            if last_ffb_poll.elapsed() >= Duration::from_millis(16) {
                last_ffb_poll = Instant::now();
                sink.poll_gamepad_feedback(ffb_allow);
            } else if !ffb_allow {
                sink.poll_gamepad_feedback(false);
            }
        }

        engine.tick_ex(
            now,
            state.as_ref(),
            cfg,
            mode,
            profile,
            ui_focused,
            TickFlags {
                tester_move,
                capture_input,
            },
            &mut sink,
        );
        // Publish light engine telemetry (cursor/touch/gyro aim) for the web UI
        // at ~20 Hz; the 500 Hz loop itself never locks `shared.live` per tick.
        if last_stats_publish.elapsed() >= Duration::from_millis(50) {
            last_stats_publish = Instant::now();
            if let Ok(mut live) = shared.live.lock() {
                live.stats = engine.stats().clone();
            }
        }

        next += ENGINE_TICK;
        let after = Instant::now();
        if next > after {
            std::thread::sleep(next - after);
        } else if after.saturating_duration_since(next) > Duration::from_millis(40) {
            next = after;
        }
    }
    engine.stop(&mut sink);
    log::info("Поток ввода остановлен");
}
