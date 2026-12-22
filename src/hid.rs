//! HID worker thread: enumerates DualSense (USB or Bluetooth), reads reports,
//! keeps the shared live state updated and reconnects automatically.
//!
//! Bluetooth notes: feature reports 0x05/0x09/0x20 are requested to coax the
//! controller into the full 78-byte 0x31 report (touchpad + battery). When the
//! link is silent for > 500 ms SDL-style dummy output packets (0x31, magic 0x02,
//! no CRC — no effect on LEDs/rumble) are written to tickle the Bluetooth stack.

use crate::dualsense::{
    self, DUALSENSE_EDGE_PRODUCT_ID, DUALSENSE_PRODUCT_ID, SONY_VENDOR_ID,
};
use crate::log;
use crate::state::Shared;
use hidapi::{DeviceInfo, HidApi, HidDevice};
use std::ffi::CString;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

const READ_TIMEOUT_MS: i32 = 80;
const WATCHDOG: Duration = Duration::from_millis(1600);
/// Delay between enumeration attempts while no controller is present.
/// Kept just under 0.3 s so a freshly plugged cable is noticed quickly without
/// re-enumerating HID devices hundreds of times per second.
const RETRY_DELAY: Duration = Duration::from_millis(260);
const REOPEN_DELAY: Duration = Duration::from_millis(300);
const TICKLE_SILENCE: Duration = Duration::from_millis(500);
/// While connected over Bluetooth, check occasionally whether a USB cable was
/// plugged in. A cable always wins over Bluetooth.
const USB_PROBE_INTERVAL: Duration = Duration::from_millis(700);

fn is_dualsense(info: &DeviceInfo) -> bool {
    info.vendor_id() == SONY_VENDOR_ID
        && matches!(info.product_id(), DUALSENSE_PRODUCT_ID | DUALSENSE_EDGE_PRODUCT_ID)
        && info.usage_page() == 0x01
        && info.usage() == 0x05
}

fn is_bluetooth(info: &DeviceInfo) -> bool {
    matches!(info.bus_type(), hidapi::BusType::Bluetooth)
}

fn device_label(info: &DeviceInfo) -> String {
    let name = if info.product_id() == DUALSENSE_EDGE_PRODUCT_ID {
        "DualSense Edge"
    } else {
        "DualSense"
    };
    let bus = match info.bus_type() {
        hidapi::BusType::Bluetooth => "Bluetooth",
        _ => "USB",
    };
    format!("{name}, {bus}, интерфейс {}", info.interface_number())
}

fn find_and_open(api: &mut HidApi) -> Result<(HidDevice, String, bool), Option<String>> {
    api.refresh_devices()
        .map_err(|e| Some(format!("Не удалось перечислить HID-устройства: {e}")))?;
    let mut candidates: Vec<(CString, String, bool)> = Vec::new();
    for info in api.device_list() {
        if is_dualsense(info) {
            let bt = is_bluetooth(info);
            candidates.push((info.path().to_owned(), device_label(info), bt));
        }
    }
    if candidates.is_empty() {
        return Err(None);
    }
    // USB (cable) always wins when both transports are visible: it is the only
    // transport with the full report (touchpad + battery) and the wired
    // onboarding/HUD relies on noticing the cable immediately. Bluetooth is the
    // fallback when no USB interface is present.
    candidates.sort_by_key(|(_, _, bt)| *bt);
    let mut last_err = None;
    for (path, label, bt) in &candidates {
        match api.open_path(path) {
            Ok(dev) => return Ok((dev, label.clone(), *bt)),
            Err(e) => last_err = Some(format!("Не удалось открыть {label}: {e}")),
        }
    }
    Err(last_err)
}

/// True when a DualSense USB gamepad collection is present in the HID list.
fn usb_candidate_present(api: &mut HidApi) -> bool {
    if api.refresh_devices().is_err() {
        return false;
    }
    api.device_list()
        .any(|info| is_dualsense(info) && !is_bluetooth(info))
}

fn request_enhanced_reports(dev: &HidDevice) -> String {
    let mut ok = Vec::new();
    for id in [0x05u8, 0x09u8, 0x20u8] {
        let mut buf = [0u8; 64];
        buf[0] = id;
        if let Ok(n) = dev.get_feature_report(&mut buf) {
            if n > 0 {
                ok.push(format!("0x{id:02X}"));
            }
        }
    }
    if ok.is_empty() {
        "служебные отчёты недоступны".into()
    } else {
        format!("запрошены {}", ok.join(", "))
    }
}

fn sleep_interruptible(shared: &Shared, duration: Duration) {
    let deadline = Instant::now() + duration;
    while shared.is_running() {
        let now = Instant::now();
        if now >= deadline {
            break;
        }
        std::thread::sleep((deadline - now).min(Duration::from_millis(40)));
    }
}

fn set_disconnected(shared: &Shared, error: Option<String>) {
    if let Ok(mut live) = shared.live.lock() {
        live.connected = false;
        live.has_state = false;
        live.full_mode = false;
        // Drop battery/touch data from the previous session so the UI cannot
        // show a stale percentage or touch marker while disconnected.
        live.battery = None;
        live.last_report = None;
        live.error = error;
    }
}

fn set_connected_initial(shared: &Shared, transport: dualsense::Transport, label: &str) {
    if let Ok(mut live) = shared.live.lock() {
        live.connected = true;
        live.has_state = false;
        live.transport = transport;
        live.full_mode = false;
        live.battery = None;
        live.last_report = None;
        live.error = None;
    }
    log::info(format!("Контроллер открыт: {label}"));
}

enum ReadEnd {
    Stopped,
    Lost(String),
    SwitchToUsb,
}

/// Dedicated USB-cable probe used while connected over Bluetooth. HID
/// enumeration can block for tens of milliseconds; doing it on a helper
/// thread keeps the 500 Hz controller read loop free of stalls.
struct UsbCableProbe {
    found: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
}

impl UsbCableProbe {
    fn spawn() -> Self {
        let found = Arc::new(AtomicBool::new(false));
        let stop = Arc::new(AtomicBool::new(false));
        let found2 = found.clone();
        let stop2 = stop.clone();
        let _ = std::thread::Builder::new()
            .name("dsm-usb-probe".into())
            .stack_size(128 * 1024)
            .spawn(move || {
                let Ok(mut api) = HidApi::new() else { return };
                while !stop2.load(Ordering::Relaxed) {
                    if usb_candidate_present(&mut api) {
                        found2.store(true, Ordering::Relaxed);
                        return;
                    }
                    let slices = (USB_PROBE_INTERVAL.as_millis() / 50).max(1) as usize;
                    for _ in 0..slices {
                        if stop2.load(Ordering::Relaxed) {
                            return;
                        }
                        std::thread::sleep(Duration::from_millis(50));
                    }
                }
            });
        Self { found, stop }
    }
}

impl Drop for UsbCableProbe {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

fn read_loop(shared: &Shared, dev: &HidDevice, bt: bool) -> ReadEnd {
    let mut buf = [0u8; 78];
    let mut last_valid = Instant::now();
    let mut last_tickle = Instant::now();
    let mut unknown: u64 = 0;
    let usb_probe = if bt { Some(UsbCableProbe::spawn()) } else { None };
    let mut tickle_warned = false;
    let mut feedback_warned = false;
    let mut effects = crate::feedback::Runtime::new(if bt {
        dualsense::Transport::Bluetooth
    } else {
        dualsense::Transport::Usb
    });

    loop {
        if !shared.is_running() {
            return ReadEnd::Stopped;
        }
        crate::reporter::beat_hid();
        if let Some(probe) = &usb_probe {
            if probe.found.load(Ordering::Relaxed) {
                return ReadEnd::SwitchToUsb;
            }
        }
        match dev.read_timeout(&mut buf, READ_TIMEOUT_MS) {
            Ok(0) => {
                if last_valid.elapsed() > WATCHDOG {
                    return ReadEnd::Lost("контроллер перестал присылать данные (тайм-аут)".into());
                }
                // SDL-style Bluetooth tickle after 500 ms of silence. Do not
                // send output reports while the game owns the controller.
                let keepalive = shared
                    .cfg
                    .read()
                    .map(|c| c.app.keepalive_bt)
                    .unwrap_or(true);
                let mode = shared.runtime.lock().map(|r| r.mode).unwrap_or(crate::state::Mode::Normal);
                if bt && keepalive && mode != crate::state::Mode::Handoff && last_tickle.elapsed() >= TICKLE_SILENCE {
                    let mut dummy = [0u8; 78];
                    dummy[0] = 0x31;
                    dummy[1] = 0x02; // magic value, intentionally no CRC -> no effect
                    if let Err(e) = dev.write(&dummy) {
                        if !tickle_warned {
                            tickle_warned = true;
                            log::debug(format!("Bluetooth tickle не отправлен: {e}"));
                        }
                    }
                    last_tickle = Instant::now();
                }
            }
            Ok(n) => match dualsense::parse_report(&buf[..n]) {
                Some(state) => {
                    last_valid = Instant::now();
                    last_tickle = Instant::now();
                    if let Ok(mut live) = shared.live.lock() {
                        live.connected = true;
                        live.has_state = true;
                        live.state = state;
                        live.last_report = Some(Instant::now());
                        live.transport = state.transport;
                        live.full_mode = state.full;
                        live.battery = if state.full { state.battery } else { None };
                        live.error = None;
                    }
                    // Power-aware lightbar / player LED / rumble / trigger
                    // feedback. The runtime throttles itself (~25 Hz) and emits
                    // packets only on scene changes, so USB gets rich effects
                    // while Bluetooth stays silent except one battery-saving
                    // LED-off report and restores.
                    let now = Instant::now();
                    if effects.due(now) {
                        let fb_input = crate::feedback::FeedbackInput::from_shared(shared, &state);
                        for packet in effects.poll(now, &fb_input) {
                            if let Err(e) = dev.write(&packet) {
                                if !feedback_warned {
                                    feedback_warned = true;
                                    log::debug(format!("Эффекты геймпада не отправлены: {e}"));
                                }
                            }
                        }
                    }
                }
                None => {
                    unknown += 1;
                    if unknown <= 5 {
                        let id = buf.first().copied().unwrap_or(0);
                        log::warn(format!(
                            "Неизвестный или повреждённый HID-отчёт: длина {n}, ID 0x{id:02X}"
                        ));
                    }
                }
            },
            Err(e) => return ReadEnd::Lost(format!("ошибка чтения HID: {e}")),
        }
    }
}

/// Entry point of the HID worker thread.
pub fn run(shared: Arc<Shared>) {
    let mut api: Option<HidApi> = None;
    let mut last_status: Option<String> = None;
    let mut ever_opened = false;

    while shared.is_running() {
        crate::reporter::beat_hid();
        if api.is_none() {
            match HidApi::new() {
                Ok(a) => api = Some(a),
                Err(e) => {
                    let msg = format!("Не удалось инициализировать hidapi: {e}");
                    if last_status.as_deref() != Some(msg.as_str()) {
                        log::error(&msg);
                        last_status = Some(msg.clone());
                    }
                    set_disconnected(&shared, Some(msg));
                    sleep_interruptible(&shared, Duration::from_secs(2));
                    continue;
                }
            }
        }
        let opened = find_and_open(api.as_mut().expect("hidapi initialized"));
        match opened {
            Ok((dev, label, bt)) => {
                ever_opened = true;
                last_status = None;
                let transport = if bt {
                    dualsense::Transport::Bluetooth
                } else {
                    dualsense::Transport::Usb
                };
                set_connected_initial(&shared, transport, &label);
                if bt {
                    let features = request_enhanced_reports(&dev);
                    log::info(format!("Bluetooth: {features}; ожидаем полный отчёт 0x31"));
                }
                let end = read_loop(&shared, &dev, bt);
                drop(dev);
                match end {
                    ReadEnd::SwitchToUsb => {
                        // Do not mark the controller disconnected and skip the
                        // reopen delay: the next loop iteration opens USB at
                        // once. The UI sees Bluetooth -> USB as one transition.
                        log::info("Найден USB-кабель — переключаемся на провод");
                        continue;
                    }
                    ReadEnd::Stopped => {
                        set_disconnected(&shared, None);
                        log::info("Контроллер отпущен: завершение работы");
                        break;
                    }
                    ReadEnd::Lost(reason) => {
                        set_disconnected(&shared, None);
                        if !shared.is_running() {
                            log::info(format!("Контроллер отпущен: {reason}"));
                            break;
                        }
                        log::warn(format!("Соединение с контроллером потеряно: {reason}"));
                        sleep_interruptible(&shared, REOPEN_DELAY);
                    }
                }
            }
            Err(err) => {
                set_disconnected(&shared, err.clone());
                if let Some(msg) = &err {
                    if last_status.as_deref() != Some(msg.as_str()) {
                        log::warn(msg);
                        last_status = Some(msg.clone());
                    }
                } else if last_status.is_none() {
                    if ever_opened {
                        log::info("DualSense отключён — ожидание подключения");
                    } else {
                        log::info("DualSense не найден — ожидание подключения (USB или Bluetooth)");
                    }
                    last_status = Some("not-found".into());
                }
                sleep_interruptible(&shared, RETRY_DELAY);
            }
        }
    }
    set_disconnected(&shared, None);
    log::info("Поток HID остановлен");
}
