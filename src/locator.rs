//! "Find gamepad" SOS vibration locator (0.2.10-beta-rc3).
//!
//! When started from the UI/API and a controller is connected (and no
//! anti-cheat is active), the HID thread sends rumble pulses in the Morse SOS
//! pattern (`... --- ...`), repeated 6 times with a 5-second period (30 s
//! total). Any meaningful controller input (button, stick, trigger, touch)
//! or an explicit cancel stops the vibration immediately; a final zero-rumble
//! packet always stops the motors.

use crate::state::Shared;
use serde_json::{json, Value};
use std::time::Instant;

pub const SOS_REPEATS: u32 = 6;
pub const SOS_PERIOD_MS: u64 = 5000;
pub const SOS_TOTAL_MS: u64 = SOS_REPEATS as u64 * SOS_PERIOD_MS;
pub const SOS_STRENGTH: u8 = 170;

/// Active Morse windows inside one 5-second repeat (milliseconds):
/// dot = 120 ms, dash = 360 ms, symbol gap = 120 ms, letter gap = 360 ms.
/// `S` = ... (0–600), gap, `O` = --- (960–2280), gap, `S` = ... (2640–3240),
/// then 1760 ms of silence before the next repeat.
pub const SOS_ACTIVE_WINDOWS: &[(u64, u64)] = &[
    (0, 120),
    (240, 360),
    (480, 600),
    (960, 1320),
    (1440, 1800),
    (1920, 2280),
    (2640, 2760),
    (2880, 3000),
    (3120, 3240),
];

#[derive(Clone, Copy, Debug, Default)]
pub struct LocatorState {
    pub active: bool,
    pub started: Option<Instant>,
}

/// True while the SOS vibration pulse is active at `elapsed_ms` after start.
pub fn sos_pulse_at(elapsed_ms: u64) -> bool {
    if elapsed_ms >= SOS_TOTAL_MS {
        return false;
    }
    let slot = elapsed_ms % SOS_PERIOD_MS;
    SOS_ACTIVE_WINDOWS
        .iter()
        .any(|&(start, end)| slot >= start && slot < end)
}

/// Start the locator. Fails with a user-facing message when no controller is
/// connected or when an anti-cheat is detected (the driver-free safety net
/// stays untouched; vibration is only used while the app owns the pad).
pub fn start(shared: &Shared) -> Result<(), String> {
    let connected = shared.live.lock().map(|l| l.connected).unwrap_or(false);
    if !connected {
        return Err("Геймпад не подключён — подключите его по USB или Bluetooth".into());
    }
    let anti_cheat = shared
        .anti_cheat
        .lock()
        .map(|a| a.active)
        .unwrap_or(true);
    if anti_cheat {
        return Err("Обнаружен античит — поиск геймпада недоступен".into());
    }
    let mut loc = shared
        .locator
        .lock()
        .map_err(|_| "Состояние поиска геймпада недоступно".to_string())?;
    *loc = LocatorState {
        active: true,
        started: Some(Instant::now()),
    };
    // Locating the pad is intentional activity: wake the energy saver so the
    // HID loop services the locator even after 30+ minutes of idle Sleep.
    crate::energy::note_activity(shared);
    crate::log::info("Поиск геймпада: запущена SOS-вибрация (6 повторов × 5 с)");
    Ok(())
}

/// Cancel the locator. Returns true if it was active. The HID loop sends the
/// final zero-rumble packet on its next tick.
pub fn cancel(shared: &Shared, reason: &str) -> bool {
    let was = shared
        .locator
        .lock()
        .map(|mut loc| {
            let was = loc.active;
            loc.active = false;
            loc.started = None;
            was
        })
        .unwrap_or(false);
    if was {
        crate::log::info(format!("Поиск геймпада остановлен: {reason}"));
    }
    was
}

/// Called by the HID read loop for every valid input report.
/// Returns `Some(pulse)` while the locator owns the rumble motors (pulse =
/// vibration on/off; `Some(false)` is the final stop packet), `None` when the
/// normal effects runtime should run.
pub fn tick(shared: &Shared, now: Instant, any_input: bool) -> Option<bool> {
    let mut loc = shared.locator.lock().ok()?;
    if !loc.active {
        return None;
    }
    let started = loc.started.unwrap_or(now);
    let elapsed = now.saturating_duration_since(started).as_millis() as u64;
    if any_input {
        loc.active = false;
        loc.started = None;
        crate::log::info("Поиск геймпада остановлен: нажата кнопка/стик на геймпаде");
        return Some(false);
    }
    if elapsed >= SOS_TOTAL_MS {
        loc.active = false;
        loc.started = None;
        crate::log::info("Поиск геймпада завершён (6 повторов по 5 с)");
        return Some(false);
    }
    Some(sos_pulse_at(elapsed))
}

/// JSON status for `/api/gamepad/find`, `/api/bootstrap` and live frames.
pub fn json(shared: &Shared) -> Value {
    let now = Instant::now();
    let (active, remaining_ms) = match shared.locator.lock() {
        Ok(loc) if loc.active => {
            let rem = loc
                .started
                .map(|s| SOS_TOTAL_MS.saturating_sub(now.saturating_duration_since(s).as_millis() as u64))
                .unwrap_or(0);
            (rem > 0, rem)
        }
        _ => (false, 0),
    };
    json!({
        "active": active,
        "remaining_ms": remaining_ms,
        "period_ms": SOS_PERIOD_MS,
        "repeats": SOS_REPEATS,
        "pattern": "SOS",
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sos_pattern_has_expected_windows_and_six_repeats() {
        // S: dot at 0, 240, 480.
        assert!(sos_pulse_at(0));
        assert!(sos_pulse_at(119));
        assert!(!sos_pulse_at(120));
        assert!(!sos_pulse_at(239));
        assert!(sos_pulse_at(240));
        assert!(sos_pulse_at(480));
        assert!(!sos_pulse_at(600));
        assert!(!sos_pulse_at(959));
        // O: dashes at 960, 1440, 1920 (360 ms each).
        assert!(sos_pulse_at(960));
        assert!(sos_pulse_at(1319));
        assert!(!sos_pulse_at(1320));
        assert!(sos_pulse_at(1440));
        assert!(sos_pulse_at(1920));
        assert!(sos_pulse_at(2279));
        assert!(!sos_pulse_at(2280));
        // S: dots at 2640, 2880, 3120.
        assert!(sos_pulse_at(2640));
        assert!(sos_pulse_at(3120));
        assert!(sos_pulse_at(3239));
        assert!(!sos_pulse_at(3240));
        // Second repeat starts at 5000 ms.
        assert!(!sos_pulse_at(4999));
        assert!(sos_pulse_at(5000));
        assert!(sos_pulse_at(5000 + 960));
        // Sixth (last) repeat starts at 25 000 ms and ends at 30 000 ms.
        assert!(sos_pulse_at(25_000 + 960));
        assert!(!sos_pulse_at(29_000));
        assert!(!sos_pulse_at(30_000));
        assert!(!sos_pulse_at(60_000));

        // Duty cycle: 3 dots (360 ms) + 3 dashes (1080 ms) + 3 dots (360 ms).
        let on_ms: u64 = (0..SOS_PERIOD_MS).filter(|&t| sos_pulse_at(t)).count() as u64;
        assert_eq!(on_ms, 1800);
    }

    #[test]
    fn sos_status_shape_and_total_duration() {
        assert_eq!(SOS_TOTAL_MS, 30_000);
        assert_eq!(SOS_REPEATS, 6);
        assert_eq!(SOS_PERIOD_MS, 5000);
        assert!(SOS_STRENGTH > 0);
        // JSON shape via a default inactive locator is checked in web QA; here
        // we just guard the pattern metadata constants used by the UI.
        let windows_on: u64 = SOS_ACTIVE_WINDOWS.iter().map(|&(a, b)| b - a).sum();
        assert_eq!(windows_on, 1800);
    }
}
