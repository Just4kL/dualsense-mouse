//! RC9.8 controller mode logic for the `Авто / Нейтральная / DualSense / Xbox`
//! switch: auto-follow by physical HID kind, manual family logic, virtual HID
//! bridge layout choice, touchpad family semantics and session-only overrides
//! that never leak into the saved config on disk.

use crate::dualsense::ControllerKind;
use crate::model::{AppSettings, ConfigV2, LegacyGamepadEmulation, PadShape};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EffectivePadPlan {
    pub shape: PadShape,
    pub auto_mode: bool,
    pub remember: bool,
    pub source: &'static str,
    pub bridge_enabled: bool,
    pub bridge_emulation: LegacyGamepadEmulation,
    pub touchpad_enabled: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SessionPad {
    pub auto_mode: bool,
    pub shape: PadShape,
    pub bridge_enabled: bool,
    pub bridge_emulation: LegacyGamepadEmulation,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SavedDiskPad {
    pub shape: PadShape,
    pub auto_mode: bool,
    pub bridge_enabled: bool,
    pub bridge_emulation: LegacyGamepadEmulation,
    pub remember: bool,
}

impl SavedDiskPad {
    pub fn from_app(a: &AppSettings) -> Self {
        Self {
            shape: a.pad_shape,
            auto_mode: a.pad_auto_mode,
            bridge_enabled: a.legacy_gamepad,
            bridge_emulation: a.legacy_gamepad_emulation,
            remember: a.pad_remember_choice,
        }
    }
}

pub fn shape_str(s: PadShape) -> &'static str {
    match s {
        PadShape::Neutral => "neutral",
        PadShape::Dualsense => "dualsense",
        PadShape::Xbox => "xbox",
    }
}

pub fn auto_shape_for_kind(kind: ControllerKind) -> PadShape {
    match kind {
        ControllerKind::XboxWireless => PadShape::Xbox,
        ControllerKind::DualSense | ControllerKind::DualSenseEdge => PadShape::Dualsense,
        ControllerKind::DualShock4 => PadShape::Neutral,
    }
}

pub fn bridge_layout_for_shape(shape: PadShape) -> LegacyGamepadEmulation {
    match shape {
        PadShape::Neutral => LegacyGamepadEmulation::Generic,
        PadShape::Dualsense | PadShape::Xbox => LegacyGamepadEmulation::Rumblepad2,
    }
}

/// Family touchpad semantics: DualSense has a touchpad; Xbox and neutral
/// generic HID gamepads do not, so touch gestures/clicks stay out of input.
pub fn touchpad_for_shape(shape: PadShape) -> bool {
    matches!(shape, PadShape::Dualsense)
}

pub fn bridge_layout_str(l: LegacyGamepadEmulation) -> &'static str {
    match l {
        LegacyGamepadEmulation::Generic => "generic",
        LegacyGamepadEmulation::Rumblepad2 => "rumblepad2",
    }
}

pub fn resolve_effective(
    app: &AppSettings,
    session: Option<SessionPad>,
    hid_connected: bool,
    hid_kind: Option<ControllerKind>,
) -> EffectivePadPlan {
    if !app.pad_remember_choice {
        if let Some(s) = session {
            return EffectivePadPlan {
                shape: s.shape,
                auto_mode: s.auto_mode,
                remember: false,
                source: if s.auto_mode { "auto_session" } else { "manual_session" },
                bridge_enabled: s.bridge_enabled,
                bridge_emulation: s.bridge_emulation,
                touchpad_enabled: touchpad_for_shape(s.shape),
            };
        }
    }
    if app.pad_auto_mode {
        let live_kind = if hid_connected { hid_kind } else { None };
        let shape = match live_kind {
            Some(k) => auto_shape_for_kind(k),
            None => app.pad_shape,
        };
        return EffectivePadPlan {
            shape,
            auto_mode: true,
            remember: app.pad_remember_choice,
            source: if live_kind.is_some() { "auto_hid" } else { "auto_last" },
            bridge_enabled: app.legacy_gamepad,
            bridge_emulation: bridge_layout_for_shape(shape),
            touchpad_enabled: touchpad_for_shape(shape),
        };
    }
    EffectivePadPlan {
        shape: app.pad_shape,
        auto_mode: false,
        remember: app.pad_remember_choice,
        source: "manual_saved",
        bridge_enabled: app.legacy_gamepad,
        bridge_emulation: app.legacy_gamepad_emulation,
        touchpad_enabled: touchpad_for_shape(app.pad_shape),
    }
}

/// Target settings for a user request from `/api/pad-mode`. Manual family
/// buttons turn the virtual HID bridge on in the matching layout so Windows
/// input emulation changes immediately; `auto` follows HID without forcing a
/// bridge on by itself.
pub fn plan_from_request(
    mode: &str,
    _remember: bool,
    app: &AppSettings,
    hid_connected: bool,
    hid_kind: Option<ControllerKind>,
) -> Option<SessionPad> {
    if mode == "auto" {
        let shape = if hid_connected {
            hid_kind.map(auto_shape_for_kind).unwrap_or(app.pad_shape)
        } else {
            app.pad_shape
        };
        return Some(SessionPad {
            auto_mode: true,
            shape,
            bridge_enabled: app.legacy_gamepad,
            bridge_emulation: bridge_layout_for_shape(shape),
        });
    }
    let shape = match mode {
        "neutral" => PadShape::Neutral,
        "dualsense" => PadShape::Dualsense,
        "xbox" => PadShape::Xbox,
        _ => return None,
    };
    Some(SessionPad {
        auto_mode: false,
        shape,
        bridge_enabled: true,
        bridge_emulation: bridge_layout_for_shape(shape),
    })
}

/// Keep session-only mode fields out of any config write to disk (even when
/// unrelated settings are saved while a session override is active).
pub fn protect_disk_cfg(disk_cfg: &mut ConfigV2, saved: &SavedDiskPad) {
    disk_cfg.app.pad_shape = saved.shape;
    disk_cfg.app.pad_auto_mode = saved.auto_mode;
    disk_cfg.app.legacy_gamepad = saved.bridge_enabled;
    disk_cfg.app.legacy_gamepad_emulation = saved.bridge_emulation;
    disk_cfg.app.pad_remember_choice = saved.remember;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auto_mode_maps_hid_kinds_and_falls_back_offline() {
        let mut a = AppSettings::default();
        a.pad_auto_mode = true;
        a.pad_shape = PadShape::Neutral;
        let x = resolve_effective(&a, None, true, Some(ControllerKind::XboxWireless));
        assert_eq!(x.shape, PadShape::Xbox);
        assert_eq!(x.source, "auto_hid");
        assert!(x.touchpad_enabled == false);
        assert_eq!(x.bridge_emulation, LegacyGamepadEmulation::Rumblepad2);
        let d = resolve_effective(&a, None, true, Some(ControllerKind::DualSense));
        assert_eq!(d.shape, PadShape::Dualsense);
        assert!(d.touchpad_enabled);
        let off = resolve_effective(&a, None, false, Some(ControllerKind::XboxWireless));
        assert_eq!(off.shape, PadShape::Neutral);
        assert_eq!(off.source, "auto_last");
    }

    #[test]
    fn manual_request_sets_bridge_layout_and_session_beats_saved() {
        let mut a = AppSettings::default();
        a.pad_remember_choice = false;
        let t = plan_from_request("neutral", false, &a, false, None).unwrap();
        assert!(t.bridge_enabled);
        assert_eq!(t.bridge_emulation, LegacyGamepadEmulation::Generic);
        assert!(!touchpad_for_shape(t.shape));
        let eff = resolve_effective(&a, Some(t), true, Some(ControllerKind::DualSense));
        assert_eq!(eff.shape, PadShape::Neutral);
        assert_eq!(eff.source, "manual_session");
        assert!(plan_from_request("bogus", true, &a, false, None).is_none());
        let auto = plan_from_request("auto", false, &a, true, Some(ControllerKind::XboxWireless)).unwrap();
        assert!(auto.auto_mode && auto.shape == PadShape::Xbox);
    }

    #[test]
    fn protect_disk_cfg_restores_persisted_fields_only() {
        let mut disk = ConfigV2::default();
        disk.app.pad_shape = PadShape::Dualsense;
        disk.app.pad_auto_mode = false;
        disk.app.legacy_gamepad = true;
        disk.app.legacy_gamepad_emulation = LegacyGamepadEmulation::Rumblepad2;
        disk.app.pad_remember_choice = true;
        disk.overlay.width = 42;
        let saved = SavedDiskPad::from_app(&disk.app);
        // Runtime session mutated config:
        let mut runtime = disk.clone();
        runtime.app.pad_shape = PadShape::Neutral;
        runtime.app.pad_auto_mode = true;
        runtime.app.legacy_gamepad_emulation = LegacyGamepadEmulation::Generic;
        runtime.app.pad_remember_choice = false;
        runtime.overlay.width = 99;
        protect_disk_cfg(&mut runtime, &saved);
        assert_eq!(runtime.app.pad_shape, PadShape::Dualsense);
        assert_eq!(runtime.app.legacy_gamepad_emulation, LegacyGamepadEmulation::Rumblepad2);
        assert!(runtime.app.pad_remember_choice);
        assert_eq!(runtime.overlay.width, 99, "unrelated user edits still save");
    }
}
