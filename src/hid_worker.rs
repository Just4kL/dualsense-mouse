//! HID worker thread: enumerates the DualSense, reads reports and keeps the
//! shared live state up to date. Reconnects automatically (USB or Bluetooth).

use crate::dualsense::{
    self, DUALSENSE_EDGE_PRODUCT_ID, DUALSENSE_PRODUCT_ID, SONY_VENDOR_ID,
};
use crate::log;
use crate::shared::Shared;
use hidapi::{DeviceInfo, HidApi, HidDevice};
use std::ffi::CString;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// `hid_read_timeout` wait per call; also bounds the shutdown latency.
const READ_TIMEOUT_MS: i32 = 80;
/// No valid report for this long while the device is open -> reconnect.
const WATCHDOG: Duration = Duration::from_millis(1600);
/// Delay between enumeration attempts while no controller is present.
const RETRY_DELAY: Duration = Duration::from_millis(400);
/// Delay after a disconnect before re-enumerating.
const REOPEN_DELAY: Duration = Duration::from_millis(300);

fn is_dualsense(info: &DeviceInfo) -> bool {
    let vid_ok = info.vendor_id() == SONY_VENDOR_ID;
    let pid_ok = matches!(
        info.product_id(),
        DUALSENSE_PRODUCT_ID | DUALSENSE_EDGE_PRODUCT_ID
    );
    // Gamepad collection only: avoids opening audio/haptic interfaces.
    vid_ok && pid_ok && info.usage_page() == 0x01 && info.usage() == 0x05
}

fn device_label(info: &DeviceInfo) -> String {
    let name = if info.product_id() == DUALSENSE_EDGE_PRODUCT_ID {
        "DualSense Edge"
    } else {
        "DualSense"
    };
    let bus = match info.bus_type() {
        hidapi::BusType::Usb => "USB",
        hidapi::BusType::Bluetooth => "Bluetooth",
        _ => "неизвестная шина",
    };
    format!("{name}, {bus}, интерфейс {}", info.interface_number())
}

/// Refresh the device list and open the first DualSense gamepad collection.
/// `Err(None)` means no controller was found, `Err(Some(msg))` is an error.
fn find_and_open(api: &mut HidApi) -> Result<(HidDevice, String), Option<String>> {
    api.refresh_devices()
        .map_err(|e| Some(format!("Не удалось перечислить HID-устройства: {e}")))?;
    let mut candidates: Vec<(CString, String)> = Vec::new();
    for info in api.device_list() {
        if is_dualsense(info) {
            candidates.push((info.path().to_owned(), device_label(info)));
        }
    }
    if candidates.is_empty() {
        return Err(None);
    }
    let mut last_err = None;
    for (path, label) in &candidates {
        match api.open_path(path) {
            Ok(dev) => return Ok((dev, label.clone())),
            Err(e) => last_err = Some(format!("Не удалось открыть {label}: {e}")),
        }
    }
    Err(last_err)
}

/// Read the serial-number (0x09) and firmware (0x20) feature reports. On
/// Bluetooth this switches the controller from the 10-byte simple report to
/// the full 78-byte `0x31` report that includes touchpad and battery data.
fn enable_full_reports(dev: &HidDevice) -> String {
    let mut ok = Vec::new();
    for id in [0x09u8, 0x20u8] {
        let mut buf = [0u8; 64];
        buf[0] = id;
        if let Ok(n) = dev.get_feature_report(&mut buf) {
            if n > 0 {
                ok.push(format!("0x{id:02X}"));
            }
        }
    }
    if ok.is_empty() {
        "запрос служебных отчётов не удался".to_string()
    } else {
        format!("запрошены служебные отчёты {}", ok.join(", "))
    }
}

fn sleep_interruptible(shared: &Shared, duration: Duration) {
    let deadline = Instant::now() + duration;
    while shared.is_running() {
        let now = Instant::now();
        if now >= deadline {
            break;
        }
        let remain = deadline - now;
        std::thread::sleep(remain.min(Duration::from_millis(50)));
    }
}

fn set_disconnected(shared: &Shared, error: Option<String>) {
    if let Ok(mut live) = shared.live.lock() {
        live.connected = false;
        live.has_state = false;
        live.error = error;
    }
}

/// Read reports until the worker stops, the device errors out or the watchdog
/// fires. Returns a human-readable disconnect reason.
fn read_loop(shared: &Arc<Shared>, dev: &HidDevice) -> String {
    let mut buf = [0u8; 78];
    let mut last_valid = Instant::now();
    let mut packets: u64 = 0;
    let mut unknown: u64 = 0;

    loop {
        if !shared.is_running() {
            return "завершение работы".to_string();
        }
        match dev.read_timeout(&mut buf, READ_TIMEOUT_MS) {
            Ok(0) => {
                if last_valid.elapsed() > WATCHDOG {
                    return "контроллер перестал присылать данные (тайм-аут)".to_string();
                }
            }
            Ok(n) => match dualsense::parse_report(&buf[..n]) {
                Some(state) => {
                    last_valid = Instant::now();
                    packets += 1;
                    if let Ok(mut live) = shared.live.lock() {
                        live.connected = true;
                        live.has_state = true;
                        live.state = state;
                        live.last_report = Some(Instant::now());
                        live.transport = state.transport;
                        if state.battery.is_some() {
                            live.battery = state.battery;
                        }
                        live.error = None;
                        live.hid_packets = packets;
                        live.unknown_reports = unknown;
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
                    if let Ok(mut live) = shared.live.lock() {
                        live.unknown_reports = unknown;
                    }
                }
            },
            Err(e) => return format!("ошибка чтения HID: {e}"),
        }
    }
}

/// Entry point of the HID worker thread.
pub fn run(shared: Arc<Shared>) {
    let mut api: Option<HidApi> = None;
    let mut last_status: Option<String> = None; // dedupes "not found" / error messages
    let mut ever_opened = false;

    while shared.is_running() {
        if api.is_none() {
            match HidApi::new() {
                Ok(a) => api = Some(a),
                Err(e) => {
                    let msg = format!("Не удалось инициализировать hidapi: {e}");
                    if last_status.as_deref() != Some(msg.as_str()) {
                        log::error(&msg);
                        last_status = Some(msg.clone());
                    }
                    if let Ok(mut live) = shared.live.lock() {
                        live.connected = false;
                        live.has_state = false;
                        live.error = Some(msg);
                    }
                    sleep_interruptible(&shared, Duration::from_secs(2));
                    continue;
                }
            }
        }

        let opened = find_and_open(api.as_mut().expect("hidapi initialized"));
        match opened {
            Ok((dev, label)) => {
                ever_opened = true;
                last_status = None;
                log::info(format!("Контроллер открыт: {label}"));
                let features = enable_full_reports(&dev);
                log::info(format!("Служебные отчёты: {features}"));
                if let Ok(mut live) = shared.live.lock() {
                    live.connected = true;
                    live.has_state = false;
                    live.battery = None;
                    live.hid_packets = 0;
                    live.unknown_reports = 0;
                    live.last_report = None;
                    live.error = None;
                    live.transport = if label.contains("Bluetooth") {
                        dualsense::Transport::Bluetooth
                    } else {
                        dualsense::Transport::Usb
                    };
                }

                let reason = read_loop(&shared, &dev);
                drop(dev);

                set_disconnected(&shared, None);
                if !shared.is_running() {
                    log::info(format!("Контроллер отпущен: {reason}"));
                    break;
                }
                log::warn(format!("Соединение с контроллером потеряно: {reason}"));
                sleep_interruptible(&shared, REOPEN_DELAY);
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
                        log::info("DualSense не найден — ожидание подключения");
                    } else {
                        log::info("DualSense не найден — ожидание подключения (USB или Bluetooth)");
                    }
                    last_status = Some("not-found".to_string());
                }
                sleep_interruptible(&shared, RETRY_DELAY);
            }
        }
    }

    if let Ok(mut live) = shared.live.lock() {
        live.connected = false;
        live.has_state = false;
    }
    log::info("Поток HID остановлен");
}
