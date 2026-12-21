//! State shared between the HID thread, the input engine thread and the UI.

use crate::config::Settings;
use crate::dualsense::{Battery, ControllerState, Transport};
use crate::engine::EngineStats;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, RwLock};
use std::time::Instant;

/// How many recent actions are kept for the UI journal.
pub const MAX_ACTIONS: usize = 80;

#[derive(Clone, Debug)]
pub struct ActionEntry {
    pub time: String,
    pub text: String,
}

/// Everything the settings window needs to draw a frame.
pub struct LiveState {
    pub connected: bool,
    pub has_state: bool,
    pub state: ControllerState,
    pub last_report: Option<Instant>,
    pub transport: Transport,
    pub battery: Option<Battery>,
    /// Last HID error / status line (None while everything is fine).
    pub error: Option<String>,
    /// One-off notice (e.g. corrupt config file).
    pub notice: Option<String>,
    pub stats: EngineStats,
    pub actions: VecDeque<ActionEntry>,
    /// SendInput was denied (foreground window is elevated).
    pub inject_blocked: bool,
    pub hid_packets: u64,
    pub unknown_reports: u64,
}

impl Default for LiveState {
    fn default() -> Self {
        Self {
            connected: false,
            has_state: false,
            state: ControllerState::default(),
            last_report: None,
            transport: Transport::Usb,
            battery: None,
            error: None,
            notice: None,
            stats: EngineStats::default(),
            actions: VecDeque::new(),
            inject_blocked: false,
            hid_packets: 0,
            unknown_reports: 0,
        }
    }
}

pub struct Shared {
    /// Current settings. The UI writes, the engine reads a snapshot per tick.
    pub settings: RwLock<Settings>,
    pub live: Mutex<LiveState>,
    /// Cleared on shutdown; worker threads exit when it becomes false.
    pub running: AtomicBool,
    /// Master switch: when false the engine releases everything and stays idle.
    pub enabled: AtomicBool,
    /// True when started with `--dry-run`: nothing is injected into Windows.
    pub dry_run: bool,
}

impl Shared {
    pub fn new(
        settings: Settings,
        enabled: bool,
        dry_run: bool,
        notice: Option<String>,
    ) -> Self {
        let mut live = LiveState::default();
        live.notice = notice;
        Self {
            settings: RwLock::new(settings),
            live: Mutex::new(live),
            running: AtomicBool::new(true),
            enabled: AtomicBool::new(enabled),
            dry_run,
        }
    }

    pub fn is_running(&self) -> bool {
        self.running.load(Ordering::Relaxed)
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled.load(Ordering::Relaxed)
    }

    pub fn set_enabled(&self, value: bool) {
        self.enabled.store(value, Ordering::Relaxed);
    }

    pub fn settings_snapshot(&self) -> Settings {
        self.settings
            .read()
            .map(|s| s.clone())
            .unwrap_or_default()
    }

    pub fn update_settings(&self, settings: Settings) {
        if let Ok(mut guard) = self.settings.write() {
            *guard = settings;
        }
    }

    /// Append an action to the UI journal and to the log file.
    pub fn push_action(&self, text: impl Into<String>) {
        let text = text.into();
        crate::log::info(format!("Действие: {text}"));
        let entry = ActionEntry {
            time: crate::win::now_hms(),
            text,
        };
        if let Ok(mut live) = self.live.lock() {
            live.actions.push_back(entry);
            while live.actions.len() > MAX_ACTIONS {
                live.actions.pop_front();
            }
        }
    }
}
