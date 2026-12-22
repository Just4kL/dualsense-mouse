//! Swipe-KeyPad — optional premium extension for DualSense Mouse.
//!
//! Separate process spawned by the host (`extensions/swipe-keypad`). Talks to
//! the host through the seqlock shared-memory block `--shm <name>`: receives
//! raw DualSense state at ~500 Hz, returns `capture_input` / `overlay_visible`
//! / heartbeat. Everything else (focus probe, overlay window, swipe decoder,
//! text injection) lives inside this process and works only while it runs.
//!
//! Usage (normally spawned by the host):
//!   swipe-keypad.exe --shm Local\DualSenseMouse.Ext.swipe-keypad.v1
//!                    [--api 1] [--parent-pid N] [--data-dir DIR] [--app-dir DIR]
//! Diagnostics:
//!   swipe-keypad.exe --probe-focus [ms]   print focus-probe result and exit
//!   swipe-keypad.exe --version

#![allow(dead_code)]

mod app;
mod decoder;
mod inject;
mod lexicon;
mod model;
mod overlay;
mod shm;
mod uia;

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
use windows_sys::Win32::Media::{timeBeginPeriod, timeEndPeriod};
use windows_sys::Win32::System::SystemInformation::GetTickCount;
use windows_sys::Win32::System::Threading::{OpenProcess, WaitForSingleObject};
use windows_sys::Win32::UI::WindowsAndMessaging::{GetClassNameW, GetForegroundWindow};
use crate::shm::InputFrame;

const VERSION: &str = env!("CARGO_PKG_VERSION");

struct Args {
    shm: Option<String>,
    api: u32,
    parent_pid: Option<u32>,
    data_dir: Option<PathBuf>,
    app_dir: Option<PathBuf>,
    probe_focus_ms: Option<u64>,
    version: bool,
}

fn parse_args() -> Args {
    let mut a = Args {
        shm: None,
        api: 1,
        parent_pid: None,
        data_dir: None,
        app_dir: None,
        probe_focus_ms: None,
        version: false,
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
            "--version" => a.version = true,
            "--probe-focus" => {
                a.probe_focus_ms = Some(match argv.get(i + 1).and_then(|v| v.parse::<u64>().ok()) {
                    Some(ms) => {
                        i += 1;
                        ms
                    }
                    None => 1200,
                });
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

/// Find a resource bundled with the extension (`model.json`, `lexicon.bin`).
/// Only the extension's own folder and the host's bundled extensions folder
/// are trusted; cwd and loose user-data files are deliberately not consulted.
fn find_resource(args: &Args, name: &str) -> Option<PathBuf> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    candidates.push(exe_dir().join(name));
    if let Some(app) = &args.app_dir {
        candidates.push(app.join("extensions").join("swipe-keypad").join(name));
    }
    let _ = &args.data_dir; // kept in the CLI for host compatibility
    candidates.into_iter().find(|p| p.is_file())
}

/// Read a data file with a size cap so a corrupt/huge file cannot exhaust RAM.
fn read_limited(path: &Path, max_bytes: u64) -> std::io::Result<Vec<u8>> {
    let meta = std::fs::metadata(path)?;
    if meta.len() > max_bytes {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("файл больше допустимого размера ({} байт)", max_bytes),
        ));
    }
    std::fs::read(path)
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

fn foreground_class() -> (isize, String) {
    unsafe {
        let fg = GetForegroundWindow();
        let mut buf = [0u16; 256];
        let n = if fg.is_null() { 0 } else { GetClassNameW(fg, buf.as_mut_ptr(), buf.len() as i32) };
        let cls = if n > 0 { String::from_utf16_lossy(&buf[..n as usize]) } else { String::new() };
        (fg as isize, cls)
    }
}

fn run_probe_diagnostic(ms: u64) -> i32 {
    let mut probe = uia::FocusProbe::new();
    let start = Instant::now();
    let mut last = String::new();
    while start.elapsed() < Duration::from_millis(ms) {
        probe.pump(Instant::now());
        let (fg, cls) = foreground_class();
        let line = format!(
            "fg=0x{fg:X} class={cls:?} editable={} source={} legacy={} timeouts={}",
            probe.editable(),
            probe.source(),
            probe.legacy(),
            probe.timeouts()
        );
        if line != last {
            println!("{line}");
            last = line;
        }
        std::thread::sleep(Duration::from_millis(40));
    }
    0
}

fn main() {
    let args = parse_args();
    if args.version {
        println!("Swipe-KeyPad {VERSION} (extension api {})", shm::EXT_API);
        return;
    }
    if let Some(ms) = args.probe_focus_ms {
        std::process::exit(run_probe_diagnostic(ms));
    }
    if args.api != shm::EXT_API {
        eprintln!(
            "swipe-keypad: несовместимый API хоста {} (нужен {})",
            args.api,
            shm::EXT_API
        );
        std::process::exit(2);
    }
    let Some(shm_name) = args.shm.clone() else {
        eprintln!("swipe-keypad: не задан --shm <имя> (запускается хостом DualSense Mouse)");
        std::process::exit(2);
    };
    // The host creates the mapping before spawning us; retry briefly anyway.
    let mut shm = None;
    for _ in 0..40 {
        match shm::Shm::open(&shm_name) {
            Ok(s) => {
                shm = Some(s);
                break;
            }
            Err(e) => {
                eprintln!("swipe-keypad: {e}");
                std::thread::sleep(Duration::from_millis(50));
            }
        }
    }
    let Some(shm) = shm else {
        eprintln!("swipe-keypad: не удалось открыть канал {shm_name}");
        std::process::exit(3);
    };
    let Some(model_path) = find_resource(&args, "model.json") else {
        eprintln!("swipe-keypad: не найден model.json рядом с расширением");
        std::process::exit(4);
    };
    let Some(lex_path) = find_resource(&args, "lexicon.bin") else {
        eprintln!("swipe-keypad: не найден lexicon.bin рядом с расширением");
        std::process::exit(4);
    };
    let model_text = match read_limited(&model_path, 1024 * 1024) {
        Ok(b) => match String::from_utf8(b) {
            Ok(t) => t,
            Err(_) => {
                eprintln!("swipe-keypad: {} не является UTF-8", model_path.display());
                std::process::exit(4);
            }
        },
        Err(e) => {
            eprintln!("swipe-keypad: {} не читается: {e}", model_path.display());
            std::process::exit(4);
        }
    };
    let model: model::Model = match serde_json::from_str(&model_text) {
        Ok(m) => m,
        Err(e) => {
            eprintln!("swipe-keypad: битый model.json: {e}");
            std::process::exit(4);
        }
    };
    let geo_ru = model::Geometry::build("ru", &model.keyboard.ru, &model.keyboard);
    let geo_en = model::Geometry::build("en", &model.keyboard.en, &model.keyboard);
    let geo_sym = model::Geometry::build("sym", &model.keyboard.sym, &model.keyboard);
    let lex_bytes = match read_limited(&lex_path, 8 * 1024 * 1024) {
        Ok(b) => b,
        Err(e) => {
            eprintln!("swipe-keypad: {} не читается: {e}", lex_path.display());
            std::process::exit(4);
        }
    };
    let lex = match lexicon::Lexicon::from_bytes(&lex_bytes) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("swipe-keypad: {e}");
            std::process::exit(4);
        }
    };
    let decoder = decoder::Decoder::new(
        lex,
        model.heatmap.clone(),
        model.decoder.points as usize,
        &geo_ru,
        &geo_en,
    );
    let overlay = match overlay::Overlay::new(model.transparency_percent) {
        Ok(o) => o,
        Err(e) => {
            eprintln!("swipe-keypad: {e}");
            std::process::exit(5);
        }
    };
    let transparency = model.transparency_percent;
    let mut app = app::App::new(
        model,
        [geo_ru, geo_en, geo_sym],
        decoder,
        overlay,
        inject::Injector::new(),
        uia::FocusProbe::new(),
    );
    let (ru_n, en_n) = app.lexicon_sizes();
    eprintln!(
        "swipe-keypad {VERSION}: запущен, канал {shm_name}, ru={ru_n} en={en_n} слов, прозрачность {transparency}% (альфа {})",
        app.overlay.alpha()
    );
    // 1 ms timer resolution so the deadline-scheduled loop really runs at
    // 125–250 Hz instead of the default ~15.6 ms sleep granularity.
    unsafe {
        timeBeginPeriod(1);
    }
    let mut last_parent_check = Instant::now();
    let mut next = Instant::now();
    loop {
        if let Some(pid) = args.parent_pid {
            if last_parent_check.elapsed() >= Duration::from_millis(500) {
                last_parent_check = Instant::now();
                if !parent_alive(pid) {
                    eprintln!("swipe-keypad: родительский процесс {pid} завершён — выход");
                    break;
                }
            }
        }
        app.pump_messages();
        let tick_now = unsafe { GetTickCount() };
        // A missing or stale host frame (seqlock failure, host stalled >150 ms)
        // is treated as "no controller/capture": any open overlay closes and
        // capture is released instead of acting on stale held buttons.
        let frame = match shm.read_input() {
            Some(f) if tick_now.wrapping_sub(f.tick_ms) <= 150 => f,
            _ => InputFrame {
                tick_ms: tick_now,
                ..InputFrame::default()
            },
        };
        let now = Instant::now();
        app.tick(frame, now);
        let (capture, visible, status) = app.control();
        shm.write_control(capture, visible, status);
        let interval = if app.wants_fast_poll() {
            Duration::from_millis(4)
        } else {
            Duration::from_millis(8)
        };
        next += interval;
        let after = Instant::now();
        if next > after {
            std::thread::sleep(next - after);
        } else if after.saturating_duration_since(next) > Duration::from_millis(40) {
            next = after;
        }
    }
    unsafe {
        timeEndPeriod(1);
    }
    let _ = Path::new("");
}
