//! Controller worker thread: enumerates Sony controllers (DualSense,
//! DualSense Edge, DualShock 4 over USB or Bluetooth) and Xbox Wireless
//! controllers (Xbox One / Series X|S / Elite via XInput, or Bluetooth HID as
//! a fallback), reads reports, keeps the shared live state updated and
//! reconnects automatically.
//!
//! Priority when several pads are attached: Sony HID (full feature set) →
//! XInput (wired Xbox and XInput-visible wireless pads, including Bluetooth
//! pads on Windows) → Xbox Bluetooth HID fallback (pads XInput does not
//! expose). The fallback must stay behind XInput: opening a Windows HID
//! collection of a Bluetooth Xbox pad first can leave the app without valid
//! state packets while XInput would have worked.
//!
//! Bluetooth notes: DualSense feature reports 0x05/0x09/0x20 coerce the
//! controller into the full 78-byte 0x31 report (touchpad + battery);
//! DualShock 4 gets an all-zero 0x11 effects packet to switch into enhanced
//! reports. When the link is silent for > 500 ms SDL-style dummy output
//! packets (DualSense 0x31/0x02, DualShock 4 0x11/0xC0 — no CRC, no effect)
//! tickle the Bluetooth stack.

use crate::dualsense::{self, ControllerKind, Ds4Timestamp, SONY_VENDOR_ID};
use crate::feedback::RumbleMode;
use crate::log;
use crate::state::Shared;
use crate::xbox::{self, XInputApi};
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

fn sony_controller_kind(info: &DeviceInfo) -> Option<ControllerKind> {
    if info.vendor_id() != SONY_VENDOR_ID || info.usage_page() != 0x01 || info.usage() != 0x05 {
        return None;
    }
    ControllerKind::from_product_id(info.product_id())
}

fn is_bluetooth(info: &DeviceInfo) -> bool {
    matches!(info.bus_type(), hidapi::BusType::Bluetooth)
}

fn device_label(info: &DeviceInfo, kind: ControllerKind) -> String {
    let bus = match info.bus_type() {
        hidapi::BusType::Bluetooth => "Bluetooth",
        _ => "USB",
    };
    format!("{}, {bus}, интерфейс {}", kind.name(), info.interface_number())
}

struct OpenedHid {
    dev: HidDevice,
    label: String,
    bt: bool,
    kind: ControllerKind,
    /// Microsoft product ID when this is the Xbox Bluetooth HID fallback.
    xbox_pid: Option<u16>,
}

fn find_and_open(api: &mut HidApi, include_xbox_bt: bool) -> Result<OpenedHid, Option<String>> {
    api.refresh_devices()
        .map_err(|e| Some(format!("Не удалось перечислить HID-устройства: {e}")))?;
    let mut sony: Vec<(CString, String, bool, ControllerKind)> = Vec::new();
    let mut xbox: Vec<(CString, String, u16)> = Vec::new();
    for info in api.device_list() {
        if let Some(kind) = sony_controller_kind(info) {
            let bt = is_bluetooth(info);
            sony.push((info.path().to_owned(), device_label(info, kind), bt, kind));
        } else if include_xbox_bt
            && is_bluetooth(info)
            && xbox::is_xbox_hid_product(
                info.vendor_id(),
                info.product_id(),
                info.usage_page(),
                info.usage(),
                true,
            )
        {
            let label = format!(
                "Xbox Wireless Controller, Bluetooth, интерфейс {}",
                info.interface_number()
            );
            xbox.push((info.path().to_owned(), label, info.product_id()));
        }
    }
    // USB (cable) always wins when both transports are visible: it is the only
    // transport with the full report (touchpad + battery) and the wired
    // onboarding/HUD relies on noticing the cable immediately. Bluetooth is the
    // fallback when no USB interface is present. Sony pads come before the
    // Xbox Bluetooth HID fallback because they expose the full feature set.
    sony.sort_by_key(|(_, _, bt, _)| *bt);
    let mut last_err = None;
    for (path, label, bt, kind) in &sony {
        match api.open_path(path) {
            Ok(dev) => {
                return Ok(OpenedHid {
                    dev,
                    label: label.clone(),
                    bt: *bt,
                    kind: *kind,
                    xbox_pid: None,
                })
            }
            Err(e) => last_err = Some(format!("Не удалось открыть {label}: {e}")),
        }
    }
    for (path, label, pid) in &xbox {
        match api.open_path(path) {
            Ok(dev) => {
                return Ok(OpenedHid {
                    dev,
                    label: label.clone(),
                    bt: true,
                    kind: ControllerKind::XboxWireless,
                    xbox_pid: Some(*pid),
                })
            }
            Err(e) => last_err = Some(format!("Не удалось открыть {label}: {e}")),
        }
    }
    Err(last_err)
}

/// True when a supported Sony controller USB gamepad collection is present.
fn usb_candidate_present(api: &mut HidApi) -> bool {
    if api.refresh_devices().is_err() {
        return false;
    }
    api.device_list()
        .any(|info| sony_controller_kind(info).is_some() && !is_bluetooth(info))
}

fn request_enhanced_reports(dev: &HidDevice, kind: ControllerKind, bt: bool) -> String {
    if kind.is_dualshock4() {
        if !bt {
            return "USB: полный отчёт".into();
        }
        // Switch an official DualShock 4 over Bluetooth into enhanced reports
        // (IDs 0x11..0x19) by sending an all-zero effects packet with magic
        // 0xC4 and mask 0 (SDL `HIDAPI_DriverPS4_UpdateEffects(ctx, 0, false)`).
        let mut pkt = [0u8; 78];
        pkt[0] = 0x11;
        pkt[1] = 0xC0 | 0x04;
        dualsense::sign_bt_output(&mut pkt);
        return match dev.write(&pkt) {
            Ok(n) if n > 0 => "запрошен расширенный отчёт 0x11".into(),
            Ok(_) => "запрос расширенного отчёта не принят".into(),
            Err(e) => format!("расширенный отчёт недоступен ({e})"),
        };
    }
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

/// DualSense firmware version from feature report 0x20 (bytes 44-45,
/// little-endian), as read by SDL. `None` for DualShock 4 or a short report.
fn dualsense_firmware(dev: &HidDevice, kind: ControllerKind) -> Option<u16> {
    if kind.is_dualshock4() {
        return None;
    }
    let mut fw = [0u8; 64];
    fw[0] = 0x20;
    match dev.get_feature_report(&mut fw) {
        Ok(n) if n >= 46 => Some(u16::from_le_bytes([fw[44], fw[45]])),
        _ => None,
    }
}

/// Pick the rumble encoding generation for this controller. Current DualSense
/// firmware (>= 0x0224) and DualSense Edge need `valid_flag2` bit 2 (improved
/// rumble emulation) + haptics-select; older firmware uses compatible
/// vibration + haptics-select. Feature report 0x20 also kicks Bluetooth into
/// enhanced reports, so this runs after `request_enhanced_reports` on BT.
fn dualsense_rumble_mode(dev: &HidDevice, kind: ControllerKind) -> RumbleMode {
    if kind.is_dualshock4() {
        return RumbleMode::Legacy;
    }
    let firmware = dualsense_firmware(dev, kind);
    let mode = RumbleMode::from_firmware(kind, firmware.unwrap_or(0));
    let mode_label = match mode {
        RumbleMode::Enhanced => "улучшенная (improved rumble)",
        RumbleMode::Legacy => "совместимая (legacy)",
    };
    match firmware {
        Some(v) => log::info(format!(
            "{}: прошивка 0x{v:04X}, вибрация — {mode_label}",
            kind.name()
        )),
        None => log::info(format!(
            "{}: версия прошивки недоступна, вибрация — {mode_label}",
            kind.name()
        )),
    }
    mode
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
    crate::locator::cancel(shared, "геймпад отключён");
    if let Ok(mut live) = shared.live.lock() {
        live.connected = false;
        live.has_state = false;
        live.full_mode = false;
        // Drop battery/touch data from the previous session so the UI cannot
        // show a stale percentage or touch marker while disconnected.
        live.battery = None;
        live.last_report = None;
        live.error = error;
        live.hw_vid = 0;
        live.hw_pid = 0;
        live.hw_product.clear();
        live.hw_inf.clear();
        live.hw_service.clear();
    }
}

fn record_connected_hw(shared: &Shared, api: &HidApi, kind: ControllerKind, bt: bool) {
    let mut best: Option<(u16, u16, String, bool)> = None;
    for info in api.device_list() {
        let matched = if kind.is_xbox() {
            info.vendor_id() == xbox::MICROSOFT_VENDOR_ID
                && (xbox::XBOX_HID_PRODUCT_IDS.contains(&info.product_id())
                    || (info.usage_page() == 0x01 && info.usage() == 0x05))
        } else {
            sony_controller_kind(info) == Some(kind)
        };
        if !matched { continue; }
        let is_bt = is_bluetooth(info);
        let exact_bus = is_bt == bt;
        let prod = info.product_string().map(|s| s.to_string()).unwrap_or_default();
        let cand = (info.vendor_id(), info.product_id(), prod, exact_bus);
        match &best {
            None => best = Some(cand),
            Some((_, _, _, prev_exact)) if !*prev_exact && exact_bus => best = Some(cand),
            _ => {}
        }
    }
    let (vid, pid, prod) = match best {
        Some((v, p, pr, _)) => (v, p, pr),
        None if kind.is_xbox() => (xbox::MICROSOFT_VENDOR_ID, 0, kind.name().to_string()),
        None => (SONY_VENDOR_ID, 0, kind.name().to_string()),
    };
    let product = if prod.trim().is_empty() { kind.name().to_string() } else { prod };
    let (inf, service) = crate::hw_info::lookup_inf_service(vid, pid);
    if let Ok(mut l) = shared.live.lock() {
        l.hw_vid = vid;
        l.hw_pid = pid;
        l.hw_product = product;
        l.hw_inf = inf;
        l.hw_service = service;
    }
}

fn set_connected_initial(
    shared: &Shared,
    transport: dualsense::Transport,
    label: &str,
    kind: ControllerKind,
) {
    if let Ok(mut live) = shared.live.lock() {
        live.connected = true;
        live.has_state = false;
        live.transport = transport;
        live.full_mode = false;
        live.battery = None;
        live.last_report = None;
        live.error = None;
        live.state.kind = kind;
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
    fn spawn(shared: Arc<Shared>) -> Self {
        let found = Arc::new(AtomicBool::new(false));
        let stop = Arc::new(AtomicBool::new(false));
        let found2 = found.clone();
        let stop2 = stop.clone();
        let _ = std::thread::Builder::new()
            .name("dsm-usb-probe".into())
            .stack_size(128 * 1024)
            .spawn(move || {
                let Ok(mut api) = HidApi::new() else { return };
                let mut last_probe: Option<Instant> = None;
                while !stop2.load(Ordering::Relaxed) {
                    // While idle the energy saver slows this BT-only polling
                    // down (700 ms active → 30 s in Sleep); it wakes quickly
                    // when the level changes because the sleep is only 100 ms.
                    let interval = crate::energy::usb_probe_interval(
                        crate::energy::cached_level(&shared),
                    );
                    if last_probe
                        .map(|t| t.elapsed() >= interval)
                        .unwrap_or(true)
                    {
                        last_probe = Some(Instant::now());
                        if usb_candidate_present(&mut api) {
                            found2.store(true, Ordering::Relaxed);
                            return;
                        }
                    }
                    std::thread::sleep(Duration::from_millis(100));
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

fn read_loop(
    shared: &Arc<Shared>,
    dev: &HidDevice,
    bt: bool,
    kind: ControllerKind,
    rumble_mode: RumbleMode,
    xbox_pid: Option<u16>,
) -> ReadEnd {
    // 128 bytes: DualShock 4 v2 over Bluetooth can emit 0x01 reports padded to
    // 128 bytes; DualSense reports are 64/78 bytes.
    let mut buf = [0u8; 128];
    let mut last_valid = Instant::now();
    let mut last_tickle = Instant::now();
    let mut last_energy_eval = Instant::now() - Duration::from_secs(1);
    crate::energy::note_activity(shared);
    let mut unknown: u64 = 0;
    let usb_probe = if bt { Some(UsbCableProbe::spawn(shared.clone())) } else { None };
    let mut tickle_warned = false;
    let mut feedback_warned = false;
    let transport = if bt {
        dualsense::Transport::Bluetooth
    } else {
        dualsense::Transport::Usb
    };
    let is_xbox = kind.is_xbox();
    let mut effects = if is_xbox {
        None
    } else {
        Some(crate::feedback::Runtime::new(kind, transport, rumble_mode))
    };
    let mut ds4_ts = Ds4Timestamp::default();
    // SOS "Find gamepad" locator: last sent pulse and its write time.
    let mut locator_last: Option<bool> = None;
    let mut locator_last_write = Instant::now() - Duration::from_secs(1);
    let mut locator_warned = false;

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
                let energy_level = crate::energy::cached_level(shared);
                if bt
                    && !is_xbox
                    && keepalive
                    && mode != crate::state::Mode::Handoff
                    && crate::energy::bt_tickle_allowed(energy_level)
                    && last_tickle.elapsed() >= TICKLE_SILENCE
                {
                    let mut dummy = [0u8; 78];
                    if kind.is_dualshock4() {
                        dummy[0] = 0x11;
                        dummy[1] = 0xC0; // DS4 BT magic, intentionally no CRC -> no effect
                    } else {
                        dummy[0] = 0x31;
                        dummy[1] = 0x02; // magic value, intentionally no CRC -> no effect
                    }
                    if let Err(e) = dev.write(&dummy) {
                        if !tickle_warned {
                            tickle_warned = true;
                            log::debug(format!("Bluetooth tickle не отправлен: {e}"));
                        }
                    }
                    last_tickle = Instant::now();
                }
            }
            Ok(n) => match match xbox_pid {
                Some(pid) => xbox::parse_bt_report(pid, &buf[..n]),
                None => dualsense::parse_report_for(kind, bt, &buf[..n]),
            } {
                Some(mut state) => {
                    if kind.is_dualshock4() {
                        // DS4 full reports carry a wrapping 16-bit sensor tick;
                        // extend it into the monotonic 1/3 µs timebase.
                        state.sensor_timestamp = if state.full {
                            ds4_ts.unwrap(state.sensor_timestamp as u16)
                        } else {
                            0
                        };
                    }
                    last_valid = Instant::now();
                    last_tickle = Instant::now();
                    let active = crate::energy::controller_active(&state);
                    let eval_now = Instant::now();
                    if active {
                        crate::energy::note_activity(shared);
                        last_energy_eval = eval_now;
                    } else if eval_now.duration_since(last_energy_eval) >= Duration::from_millis(250) {
                        let _ = crate::energy::current_level(shared);
                        last_energy_eval = eval_now;
                    }
                    let energy_level = crate::energy::cached_level(shared);
                    // Sleep: do not republish neutral/repeated state or poll
                    // outputs; the next intentional input wakes immediately.
                    // An active "Find gamepad" locator must still be serviced.
                    if energy_level == crate::energy::EnergyLevel::Sleep
                        && !active
                        && !shared.locator.lock().map(|l| l.active).unwrap_or(false)
                    {
                        continue;
                    }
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
                    // "Find gamepad" SOS locator (0.2.10-beta-rc3): while active
                    // it owns the rumble motors; any meaningful controller input
                    // cancels it immediately. Normal feedback is suppressed while
                    // the locator runs and resumes after the final zero packet.
                    let now = Instant::now();
                    let any_input = crate::energy::controller_active(&state);
                    if let Some(pulse) = crate::locator::tick(shared, now, any_input) {
                        // Write on every pulse edge and refresh the ON state at
                        // ~25 Hz so the haptic actuators keep vibrating through
                        // each dot/dash; the OFF edge sends one explicit zero.
                        let due_refresh = locator_last_write.elapsed() >= Duration::from_millis(40);
                        if locator_last != Some(pulse) || (pulse && due_refresh) {
                            let strength = if pulse { crate::locator::SOS_STRENGTH } else { 0 };
                            let packet = if is_xbox {
                                xbox::encode_bt_rumble(strength, strength).to_vec()
                            } else {
                                crate::feedback::encode_rumble_for(
                                    kind,
                                    transport,
                                    strength,
                                    strength,
                                    rumble_mode,
                                )
                            };
                            if let Err(e) = dev.write(&packet) {
                                if !locator_warned {
                                    locator_warned = true;
                                    log::warn(format!("SOS-вибрация не отправлена: {e}"));
                                }
                            }
                            locator_last = Some(pulse);
                            locator_last_write = now;
                        }
                        continue;
                    }
                    if is_xbox && locator_last.is_some() {
                        // No Sony-style feedback runtime follows for Xbox, so
                        // explicitly stop the motors when the locator is cancelled.
                        let _ = dev.write(&xbox::encode_bt_rumble(0, 0));
                    }
                    locator_last = None;
                    // Power-aware lightbar / player LED / rumble / trigger
                    // feedback. The runtime throttles itself (~25 Hz) and emits
                    // packets only on scene changes, so USB gets rich effects
                    // while Bluetooth stays silent except one battery-saving
                    // LED-off report and restores.
                    if let Some(effects) = effects.as_mut() {
                        if effects.due(now) {
                            let fb_input =
                                crate::feedback::FeedbackInput::from_shared(shared, &state);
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

/// XInput read loop for wired Xbox pads and XInput-visible wireless pads.
/// Polls at ~250 Hz, republishes battery/transport every 2 s and services the
/// SOS locator through XInputSetState.
fn read_loop_xinput(
    shared: &Arc<Shared>,
    api: &XInputApi,
    slot: u32,
    mut transport: dualsense::Transport,
    mut battery: Option<dualsense::Battery>,
) -> ReadEnd {
    let mut last_battery_check = Instant::now();
    let mut last_energy_eval = Instant::now() - Duration::from_secs(1);
    let mut locator_last: Option<bool> = None;
    let mut locator_last_write = Instant::now() - Duration::from_secs(1);
    // RC9.6: legacy-game force feedback from the virtual gamepad driver.
    let mut ffb_last: (u8, u8) = (0, 0);
    let mut ffb_last_write = Instant::now() - Duration::from_secs(1);
    crate::energy::note_activity(shared);
    loop {
        if !shared.is_running() {
            let _ = api.set_rumble(slot, 0, 0);
            return ReadEnd::Stopped;
        }
        crate::reporter::beat_hid();
        let Some(raw) = api.state(slot) else {
            let _ = api.set_rumble(slot, 0, 0);
            return ReadEnd::Lost("Xbox-контроллер отключён".into());
        };
        let now = Instant::now();
        if last_battery_check.elapsed() >= Duration::from_secs(2) {
            let (tr, bat) = xbox::xinput_transport_and_battery(
                api.battery_info(slot),
                api.is_wireless(slot),
            );
            transport = tr;
            battery = bat;
            last_battery_check = now;
        }
        let state = xbox::state_from_xinput(raw.packet_number, &raw.gamepad, transport, battery);
        let active = crate::energy::controller_active(&state);
        if active {
            crate::energy::note_activity(shared);
            last_energy_eval = now;
        } else if now.duration_since(last_energy_eval) >= Duration::from_millis(250) {
            let _ = crate::energy::current_level(shared);
            last_energy_eval = now;
        }
        let level = crate::energy::cached_level(shared);
        let locator_active = shared.locator.lock().map(|l| l.active).unwrap_or(false);
        let packed_ffb = shared.ffb_rumble.load(std::sync::atomic::Ordering::Relaxed);
        let ffb = ((packed_ffb & 0xFF) as u8, ((packed_ffb >> 8) & 0xFF) as u8);
        if level == crate::energy::EnergyLevel::Sleep && !active && !locator_active && ffb == (0, 0) {
            std::thread::sleep(Duration::from_millis(8));
            continue;
        }
        if let Ok(mut live) = shared.live.lock() {
            live.connected = true;
            live.has_state = true;
            live.state = state;
            live.last_report = Some(now);
            live.transport = transport;
            live.full_mode = true;
            live.battery = battery;
            live.error = None;
        }
        if let Some(pulse) = crate::locator::tick(shared, now, active) {
            let due_refresh = locator_last_write.elapsed() >= Duration::from_millis(40);
            if locator_last != Some(pulse) || (pulse && due_refresh) {
                let strength = if pulse { crate::locator::SOS_STRENGTH } else { 0 };
                let _ = api.set_rumble(slot, strength, strength);
                locator_last = Some(pulse);
                locator_last_write = now;
            }
            std::thread::sleep(Duration::from_millis(4));
            continue;
        }
        if locator_last.is_some() {
            // The locator can also be cancelled directly (DELETE endpoint);
            // stop the motors on the next tick instead of leaving them on.
            let _ = api.set_rumble(slot, 0, 0);
        }
        locator_last = None;
        // Legacy-game FFB: mirror the virtual gamepad's rumble onto XInput
        // motors (strong -> left, weak -> right), deduplicated and refreshed
        // at ~25 Hz so an external reset cannot leave the motors running.
        if ffb != ffb_last || (ffb != (0, 0) && ffb_last_write.elapsed() >= Duration::from_millis(40)) {
            let _ = api.set_rumble(slot, ffb.0, ffb.1);
            ffb_last = ffb;
            ffb_last_write = now;
        }
        std::thread::sleep(Duration::from_millis(4));
    }
}

/// Entry point of the HID worker thread.
pub fn run(shared: Arc<Shared>) {
    let mut api: Option<HidApi> = None;
    let mut xinput: Option<XInputApi> = None;
    let mut xinput_tried = false;
    let mut last_status: Option<String> = None;
    let mut ever_opened = false;

    while shared.is_running() {
        crate::reporter::beat_hid();
        if !xinput_tried {
            xinput_tried = true;
            match XInputApi::load() {
                Ok(a) => xinput = Some(a),
                Err(e) => log::warn(format!("Xbox XInput недоступен: {e} (используем HID)")),
            }
        }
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
        let Some(api_ref) = api.as_mut() else {
            set_disconnected(&shared, None);
            sleep_interruptible(&shared, RETRY_DELAY);
            continue;
        };
        // Priority: Sony HID (full feature set) → XInput (wired and wireless
        // Xbox pads, including Bluetooth) → Xbox Bluetooth HID fallback (only
        // for pads Windows does not expose through XInput).
        let opened = match find_and_open(api_ref, false) {
            Ok(opened) => Ok(opened),
            Err(sony_err) => {
                // XInput comes before the Xbox HID fallback: Windows exposes
                // Bluetooth Xbox pads through XInput too, and that is the
                // reliable Windows path. The hidapi fallback is used only
                // when XInput does not report a connected slot.
                if let Some(xapi) = xinput.as_ref() {
                    if let Some(slot) = xapi.connected_slot() {
                        ever_opened = true;
                        last_status = None;
                        let info = xapi.battery_info(slot);
                        let (transport, battery) = xbox::xinput_transport_and_battery(
                            info,
                            xapi.is_wireless(slot),
                        );
                        let label = format!(
                            "{}, {}, XInput слот {}",
                            ControllerKind::XboxWireless.name(),
                            transport.label(),
                            slot
                        );
                        set_connected_initial(
                            &shared,
                            transport,
                            &label,
                            ControllerKind::XboxWireless,
                        );
                        record_connected_hw(
                            &shared,
                            api_ref,
                            ControllerKind::XboxWireless,
                            matches!(transport, dualsense::Transport::Bluetooth),
                        );
                        let end = read_loop_xinput(&shared, xapi, slot, transport, battery);
                        match end {
                            ReadEnd::SwitchToUsb => continue,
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
                        continue;
                    }
                }
                match find_and_open(api_ref, true) {
                    Ok(opened) => Ok(opened),
                    Err(xbox_err) => Err(xbox_err.or(sony_err)),
                }
            }
        };
        match opened {
            Ok(opened) => {
                ever_opened = true;
                last_status = None;
                let OpenedHid { dev, label, bt, kind, xbox_pid } = opened;
                let transport = if bt {
                    dualsense::Transport::Bluetooth
                } else {
                    dualsense::Transport::Usb
                };
                set_connected_initial(&shared, transport, &label, kind);
                record_connected_hw(&shared, &*api_ref, kind, bt);
                let rumble_mode = if kind.is_xbox() {
                    // Xbox has no DualSense feature reports/firmware probe;
                    // rumble is XInputSetState or HID report 0x03.
                    RumbleMode::Legacy
                } else {
                    if bt {
                        let features = request_enhanced_reports(&dev, kind, bt);
                        let expected = if kind.is_dualshock4() { "0x11..0x19" } else { "0x31" };
                        log::info(format!(
                            "Bluetooth: {features}; ожидаем полный отчёт {expected}"
                        ));
                    }
                    dualsense_rumble_mode(&dev, kind)
                };
                let end = read_loop(&shared, &dev, bt, kind, rumble_mode, xbox_pid);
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
                // No Sony HID, no XInput slot and no Xbox Bluetooth HID pad.
                set_disconnected(&shared, err.clone());
                if let Some(msg) = &err {
                    if last_status.as_deref() != Some(msg.as_str()) {
                        log::warn(msg);
                        last_status = Some(msg.clone());
                    }
                } else if last_status.is_none() {
                    if ever_opened {
                        log::info("Контроллер отключён — ожидание подключения");
                    } else {
                        log::info("DualSense/DualShock 4/Xbox Wireless Controller не найден — ожидание подключения (USB или Bluetooth)");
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
