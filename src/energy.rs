//! Energy-saving levels for an idle controller.
//!
//! The controller is considered idle when there is no user input (buttons,
//! triggers, sticks, touchpad, meaningful gyro rotation) and no active game
//! telemetry. Three fixed thresholds keep the behaviour predictable:
//!
//! * level 1 (`Eco`)   — 60 s: outputs/LEDs/triggers off, slow feedback poll,
//!                        BT tickle off, USB-cable probe 2 s;
//! * level 2 (`Deep`)  — 5 min: feedback poll 5 s, USB-cable probe 10 s;
//! * level 3 (`Sleep`) — 30 min: no feedback polling at all, USB-cable probe
//!                        30 s, inactive HID reports are not republished.
//!
//! Input handling stays alive in all levels so any controller input wakes the
//! app immediately and restores the normal output policy. Telemetry from a
//! running race game counts as activity for the Forza haptics feature.

use crate::dualsense::ControllerState;
use crate::state::Shared;
use std::sync::atomic::Ordering;
use std::time::Duration;

pub const LEVEL1_SECS: u32 = 60;
pub const LEVEL2_SECS: u32 = 5 * 60;
pub const LEVEL3_SECS: u32 = 30 * 60;
/// Nominal feedback poll in the active state (25 Hz).
pub const ACTIVE_POLL: Duration = Duration::from_millis(40);

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
#[repr(u8)]
pub enum EnergyLevel {
    Active = 0,
    Eco = 1,
    Deep = 2,
    Sleep = 3,
}

impl Default for EnergyLevel {
    fn default() -> Self {
        Self::Active
    }
}

impl EnergyLevel {
    pub fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::Eco,
            2 => Self::Deep,
            3..=255 => Self::Sleep,
            _ => Self::Active,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Eco => "eco",
            Self::Deep => "deep",
            Self::Sleep => "sleep",
        }
    }

    pub fn label_ru(self) -> &'static str {
        match self {
            Self::Active => "Активен",
            Self::Eco => "Экономия",
            Self::Deep => "Глубокий сон",
            Self::Sleep => "Сон",
        }
    }
}

/// Level for a given number of idle seconds. Disabled saver always stays active.
pub fn level_for_idle(idle_secs: u32, enabled: bool) -> EnergyLevel {
    if !enabled || idle_secs < LEVEL1_SECS {
        EnergyLevel::Active
    } else if idle_secs < LEVEL2_SECS {
        EnergyLevel::Eco
    } else if idle_secs < LEVEL3_SECS {
        EnergyLevel::Deep
    } else {
        EnergyLevel::Sleep
    }
}

/// How often the feedback runtime may evaluate/send output reports.
/// `None` means output polling is stopped completely.
pub fn feedback_poll_interval(level: EnergyLevel) -> Option<Duration> {
    match level {
        EnergyLevel::Active => Some(ACTIVE_POLL),
        EnergyLevel::Eco => Some(Duration::from_millis(500)),
        EnergyLevel::Deep => Some(Duration::from_secs(5)),
        EnergyLevel::Sleep => None,
    }
}

/// Interval between HID enumeration probes for a USB cable while on Bluetooth.
pub fn usb_probe_interval(level: EnergyLevel) -> Duration {
    match level {
        EnergyLevel::Active => Duration::from_millis(700),
        EnergyLevel::Eco => Duration::from_secs(2),
        EnergyLevel::Deep => Duration::from_secs(10),
        EnergyLevel::Sleep => Duration::from_secs(30),
    }
}

/// SDL-style Bluetooth keepalive tickles are only sent while active.
pub fn bt_tickle_allowed(level: EnergyLevel) -> bool {
    level == EnergyLevel::Active
}

/// True when the report shows intentional user activity. Small stick drift,
/// gyro bias and noise must not keep the controller awake forever.
pub fn controller_active(st: &ControllerState) -> bool {
    let buttons = st.square
        || st.cross
        || st.circle
        || st.triangle
        || st.dpad_up
        || st.dpad_right
        || st.dpad_down
        || st.dpad_left
        || st.l1
        || st.r1
        || st.l2_digital
        || st.r2_digital
        || st.create
        || st.options
        || st.l3
        || st.r3
        || st.ps
        || st.touchpad_click
        || st.mute;
    if buttons || st.l2 > 8 || st.r2 > 8 {
        return true;
    }
    let stick_moved = |v: u8| (v as i16 - 128).unsigned_abs() > 18;
    if stick_moved(st.lx) || stick_moved(st.ly) || stick_moved(st.rx) || stick_moved(st.ry) {
        return true;
    }
    if st.touch[0].active || st.touch[1].active {
        return true;
    }
    // ~10 °/s for both controller families (DualSense ~16.38 LSB/°/s,
    // DualShock 4 exactly 16 LSB/°/s).
    if st.full && st.gyro.iter().any(|&g| (g as i32).abs() > 160) {
        return true;
    }
    false
}

pub fn now_tick_ms() -> u32 {
    unsafe { windows_sys::Win32::System::SystemInformation::GetTickCount() }
}

/// Mark fresh user activity (or active game telemetry) and wake immediately.
pub fn note_activity(shared: &Shared) {
    shared.last_activity_ms.store(now_tick_ms(), Ordering::Relaxed);
    shared.energy_level.store(EnergyLevel::Active as u8, Ordering::Relaxed);
}

pub fn idle_secs(shared: &Shared) -> u32 {
    now_tick_ms()
        .wrapping_sub(shared.last_activity_ms.load(Ordering::Relaxed))
        / 1000
}

pub fn enabled(shared: &Shared) -> bool {
    shared
        .cfg
        .read()
        .map(|c| c.app.energy_saver)
        .unwrap_or(true)
}

/// Compute the current level from the shared activity timestamp + config,
/// publish it into the atomic cache for other threads and return it.
pub fn current_level(shared: &Shared) -> EnergyLevel {
    let level = level_for_idle(idle_secs(shared), enabled(shared));
    shared.energy_level.store(level as u8, Ordering::Relaxed);
    level
}

pub fn cached_level(shared: &Shared) -> EnergyLevel {
    EnergyLevel::from_u8(shared.energy_level.load(Ordering::Relaxed))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dualsense::ControllerState;

    #[test]
    fn levels_follow_60s_5m_30m_thresholds() {
        assert_eq!(level_for_idle(0, true), EnergyLevel::Active);
        assert_eq!(level_for_idle(59, true), EnergyLevel::Active);
        assert_eq!(level_for_idle(60, true), EnergyLevel::Eco);
        assert_eq!(level_for_idle(299, true), EnergyLevel::Eco);
        assert_eq!(level_for_idle(300, true), EnergyLevel::Deep);
        assert_eq!(level_for_idle(1799, true), EnergyLevel::Deep);
        assert_eq!(level_for_idle(1800, true), EnergyLevel::Sleep);
        assert_eq!(level_for_idle(999_999, true), EnergyLevel::Sleep);
        // Disabled saver never leaves active.
        for secs in [0, 60, 300, 1800, 999_999] {
            assert_eq!(level_for_idle(secs, false), EnergyLevel::Active);
        }
    }

    #[test]
    fn intervals_and_tickle_policy_grow_with_level() {
        assert_eq!(feedback_poll_interval(EnergyLevel::Active), Some(Duration::from_millis(40)));
        assert_eq!(feedback_poll_interval(EnergyLevel::Eco), Some(Duration::from_millis(500)));
        assert_eq!(feedback_poll_interval(EnergyLevel::Deep), Some(Duration::from_secs(5)));
        assert_eq!(feedback_poll_interval(EnergyLevel::Sleep), None);
        assert!(usb_probe_interval(EnergyLevel::Active) < usb_probe_interval(EnergyLevel::Eco));
        assert!(usb_probe_interval(EnergyLevel::Eco) < usb_probe_interval(EnergyLevel::Deep));
        assert!(usb_probe_interval(EnergyLevel::Deep) < usb_probe_interval(EnergyLevel::Sleep));
        assert_eq!(usb_probe_interval(EnergyLevel::Sleep), Duration::from_secs(30));
        assert!(bt_tickle_allowed(EnergyLevel::Active));
        assert!(!bt_tickle_allowed(EnergyLevel::Eco));
        assert!(!bt_tickle_allowed(EnergyLevel::Deep));
        assert!(!bt_tickle_allowed(EnergyLevel::Sleep));
        assert_eq!(EnergyLevel::from_u8(2), EnergyLevel::Deep);
        assert_eq!(EnergyLevel::from_u8(99), EnergyLevel::Sleep);
        assert_eq!(EnergyLevel::from_u8(0), EnergyLevel::Active);
        assert_eq!(EnergyLevel::from_u8(1).as_str(), "eco");
        assert_eq!(EnergyLevel::Deep.label_ru(), "Глубокий сон");
    }

    #[test]
    fn controller_activity_ignores_drift_and_noise() {
        let mut st = ControllerState {
            lx: 128,
            ly: 128,
            rx: 128,
            ry: 128,
            full: true,
            ..ControllerState::default()
        };
        assert!(!controller_active(&st), "neutral state must be idle");
        // Small stick drift / gyro noise below thresholds is still idle.
        st.lx = 140;
        st.gyro = [60, -80, 40];
        assert!(!controller_active(&st));
        // Intentional input wakes.
        st.cross = true;
        assert!(controller_active(&st));
        st.cross = false;
        st.lx = 170;
        assert!(controller_active(&st));
        st.lx = 128;
        st.gyro = [0, 200, 0];
        assert!(controller_active(&st));
        st.gyro = [0; 3];
        st.touch[0].active = true;
        assert!(controller_active(&st));
        st.touch[0].active = false;
        st.r2 = 40;
        assert!(controller_active(&st));
    }
}
