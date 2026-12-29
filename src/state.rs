//! Shared runtime state between HID, watcher, engine, overlay, web-UI and main.

use crate::audio_service::AudioService;
use crate::dualsense::{Battery, ControllerState, Transport};
use crate::log;
use crate::model::ConfigV2;
use crate::v2config;
use serde::Serialize;
use std::collections::{BTreeMap, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicU8, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

pub const SAVE_DEBOUNCE: Duration = Duration::from_millis(350);

/// Move session for the input-tester window (an explicit safe mode: while it
/// lasts the profile layer is paused, so the L1+L2+□+× drag combo cannot fire
/// Alt+Tab / Telegram / LMB before it is recognized).
pub const TESTER_MOVE_SESSION: Duration = Duration::from_secs(15);
/// Lifetime cap of the input-tester event ring (the overlay reads it at ~60 Hz).
pub const INPUT_EVENT_RING: usize = 64;

/// One raw input front shown by the input-tester overlay.
#[derive(Clone, Debug)]
pub struct InputEvent {
    pub label: &'static str,
    pub at: Instant,
}

/// Velocity of the input-tester window while the move combo is held.
#[derive(Clone, Copy, Debug, Default)]
pub struct TesterDrag {
    pub active: bool,
    pub vx: f32,
    pub vy: f32,
}

/// A short-lived record of why synthetic input was blocked (UI explanation).
#[derive(Clone, Debug)]
pub struct InjectNotice {
    pub reason: &'static str,
    pub at: Instant,
}

#[derive(Clone, Debug, Default)]
pub struct TargetInfo {
    pub pid: u32,
    pub hwnd: isize,
    pub exe: String,
    pub path: String,
    pub title: String,
    pub fullscreen: bool,
    /// Game hint for windowed titles: launcher/store game folder or a known
    /// game-engine window class (Unity/Unreal/SDL/GLFW/Godot).
    pub game_hint: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Normal,
    Handoff,
    Paused,
    Passive,
    Mismatch,
    /// Hidden DOOM process is running: DualSense Mouse does not inject
    /// anything (including system shortcuts) until DOOM exits.
    Doom,
}

impl Mode {
    pub fn as_str(self) -> &'static str {
        match self {
            Mode::Normal => "normal",
            Mode::Handoff => "handoff",
            Mode::Paused => "paused",
            Mode::Passive => "passive",
            Mode::Mismatch => "mismatch",
            Mode::Doom => "doom",
        }
    }
}

/// State of the bundled DOOM (separate GPL process).
#[derive(Clone, Debug, Default)]
pub struct DoomRuntime {
    /// "idle" | "ready" | "running" | "suspended" | "error"
    pub phase: String,
    pub ready_until: Option<Instant>,
    pub launch_requested: bool,
    pub continue_requested: bool,
    pub close_requested: bool,
    pub pid: Option<u32>,
    pub hwnd: isize,
    pub saves: Vec<String>,
    pub last_error: Option<String>,
    pub suspended: bool,
}

impl DoomRuntime {
    pub fn is_alive(&self) -> bool {
        self.phase == "running" || self.phase == "suspended"
    }
}

#[derive(Clone, Debug)]
pub struct Runtime {
    pub mode: Mode,
    pub reason: String,
    pub active_profile: Option<String>,
    pub active_profile_name: String,
    pub manual: bool,
    pub cursor_target: Option<TargetInfo>,
    pub foreground_target: Option<TargetInfo>,
    /// Fullscreen/borderless heuristic flag for the current target.
    pub target_is_game: bool,
}

impl Default for Runtime {
    fn default() -> Self {
        Self {
            mode: Mode::Normal,
            reason: "Ожидание окна".into(),
            active_profile: Some("desktop".into()),
            active_profile_name: "Рабочий стол".into(),
            manual: false,
            cursor_target: None,
            foreground_target: None,
            target_is_game: false,
        }
    }
}

#[derive(Clone, Debug)]
pub struct LiveInput {
    pub connected: bool,
    pub has_state: bool,
    pub state: ControllerState,
    pub last_report: Option<Instant>,
    pub transport: Transport,
    pub battery: Option<Battery>,
    pub full_mode: bool,
    pub error: Option<String>,
    pub hw_vid: u16,
    pub hw_pid: u16,
    pub hw_product: String,
    pub hw_inf: String,
    pub hw_service: String,
    /// Light engine telemetry published by the engine loop (~20 Hz): cursor
    /// stick/touchpad rates and gyro aim speed/gain for the web UI.
    pub stats: crate::engine2::EngineStats,
}

impl Default for LiveInput {
    fn default() -> Self {
        Self {
            connected: false,
            has_state: false,
            state: ControllerState::default(),
            last_report: None,
            transport: Transport::Usb,
            battery: None,
            full_mode: false,
            error: None,
            hw_vid: 0,
            hw_pid: 0,
            hw_product: String::new(),
            hw_inf: String::new(),
            hw_service: String::new(),
            stats: crate::engine2::EngineStats::default(),
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct AntiCheatStatus {
    /// Unique family labels (legacy list shown in the UI).
    pub detected: Vec<String>,
    /// Default safety switch: anti-cheat is active and the policy is `passive`
    /// → the watcher switches the whole app into `Mode::Passive`.
    pub passive: bool,
    /// Any latched anti-cheat (independent of the passive/sendinput policy).
    /// The optional mouse driver is never used while this is true.
    pub active: bool,
    /// Detector sources were readable in the last scan round.
    pub scan_ok: bool,
    /// Version of the embedded anti-cheat rule list.
    pub rules_version: u32,
    /// Detailed matches (rule id, family label, source, name).
    pub detections: Vec<crate::anticheat::Detection>,
}

/// QA-only anti-cheat simulation (`--simulate-anticheat` / `/api/dev/anticheat`).
#[derive(Clone, Debug)]
pub struct MockAntiCheat {
    pub name: String,
    pub source: String,
    /// None = active until the app exits or the hook clears it; Some = TTL.
    pub until: Option<Instant>,
}

/// QA-only override for the optional mouse driver (`/api/dev/driver`).
#[derive(Clone, Debug, Default)]
pub struct DevDriverOverride {
    /// Some(true) = simulated driver present, Some(false) = simulated absent.
    pub present: Option<bool>,
    /// Simulate a driver error (backend falls back to SendInput).
    pub fail_send: bool,
}

#[derive(Clone, Copy, Debug, Default, Serialize)]
pub struct MemoryInfo {
    pub working_set: u64,
    pub private: u64,
}

#[derive(Clone, Debug)]
pub struct SaveState {
    /// "saved" | "saving" | "error"
    pub status: String,
    pub at: Option<String>,
    pub path: PathBuf,
    pub error: Option<String>,
    pub due: Option<Instant>,
}

impl SaveState {
    fn new(path: PathBuf) -> Self {
        Self {
            status: "saved".into(),
            at: Some(crate::win::now_hms()),
            path,
            error: None,
            due: None,
        }
    }
}

/// True while an Electronika capture deadline is armed (`until_ms` in
/// GetTickCount64 ms; 0 = inactive). Pure for unit tests.
pub fn electronika_capture_active(until_ms: u64, now_ms: u64) -> bool {
    until_ms != 0 && now_ms < until_ms
}

pub struct Shared {
    pub cfg: RwLock<Arc<ConfigV2>>,
    pub runtime: Mutex<Runtime>,
    pub live: Mutex<LiveInput>,
    pub pad_session: Mutex<Option<crate::pad_mode::SessionPad>>,
    pub pad_saved_disk: Mutex<crate::pad_mode::SavedDiskPad>,
    pub save: Mutex<SaveState>,
    pub running: AtomicBool,
    pub enabled: AtomicBool,
    pub dry_run: bool,
    pub manual_profile: Mutex<Option<String>>,
    pub ui_focus_until: Mutex<Option<Instant>>,
    pub anti_cheat: Mutex<AntiCheatStatus>,
    pub memory: Mutex<MemoryInfo>,
    pub http_clients: AtomicUsize,
    pub last_http_activity: Mutex<Option<Instant>>,
    pub ui_cache_loaded: AtomicBool,
    pub overlay_drag_until: Mutex<Option<Instant>>,
    pub notice: Mutex<Option<String>>,
    pub mock_anticheat: Mutex<Option<MockAntiCheat>>,
    /// Effective mouse input backend + driver availability (published by the
    /// engine's guard loop, read by the web UI and logs).
    pub input_backend: Mutex<crate::driver::InputBackendStatus>,
    /// QA-only driver simulation (DSM_TEST_HOOKS=1).
    pub dev_driver: Mutex<Option<DevDriverOverride>>,
    /// Number of mouse events delivered through the simulated driver (QA).
    pub driver_mock_sends: AtomicU64,
    /// Number of HID gamepad reports accepted by the driver (real or simulated).
    pub driver_gamepad_sends: AtomicU64,
    /// Last HID gamepad report accepted by the driver (diagnostics / QA).
    pub driver_gamepad_last: Mutex<Option<crate::driver::DsmGamepadInput>>,
    /// Set by the updater while the HID driver package is being replaced:
    /// the engine closes its device handle so `pnputil` can rebind the device
    /// and the post-install health check cannot pass against a stale handle.
    pub driver_update: AtomicBool,
    /// True while the engine holds an open driver device handle (diagnostics
    /// and updater pause handshake).
    pub driver_handle_open: AtomicBool,
    /// Number of mouse events sent through SendInput (QA / diagnostics).
    pub sendinput_mouse_calls: AtomicU64,
    /// Recent recommendation preset snapshots for exact undo
    /// (token, profile id, previous profile).
    pub preset_snapshots: Mutex<VecDeque<(String, String, crate::model::Profile)>>,
    /// Counter for preset snapshot tokens.
    pub preset_seq: AtomicU64,
    pub doom: Mutex<DoomRuntime>,
    /// Set while SendInput fails (typically UIPI: elevated foreground window).
    pub inject_blocked: AtomicBool,
    /// Last SendInput failure code (0 when none).
    pub inject_error: AtomicU32,
    /// Windows guard flags: secure desktop (UAC / lock screen) and elevated
    /// foreground window currently block synthetic input.
    pub secure_desktop: AtomicBool,
    pub elevated_foreground: AtomicBool,
    /// Whether this service process itself runs elevated.
    pub self_elevated: AtomicBool,
    /// Last time input was blocked, so the UI can explain a brief block even
    /// after the user has already switched back to a normal window.
    pub inject_notice: Mutex<Option<InjectNotice>>,
    /// Recent input fronts for the optional native input-tester window.
    pub input_events: Mutex<VecDeque<InputEvent>>,
    /// Window drag velocity published by the engine during a move session.
    pub tester_drag: Mutex<TesterDrag>,
    /// End of the 15-second window-move session (None = not armed).
    pub tester_move_until: Mutex<Option<Instant>>,
    /// QA-only gamepad override (DSM_TEST_HOOKS=1, POST /api/dev/pad): the
    /// engine reads this instead of the HID state while `until` is in the future.
    pub dev_pad: Mutex<Option<(ControllerState, Instant)>>,
    /// Gamepad → DOOM shared-memory channel (created by the DOOM manager
    /// thread, written by WinSink::doom_state, read directly by doom.exe).
    pub doom_link: Mutex<Option<Arc<crate::doom::DoomLink>>>,
    /// Optional extensions: user enable map (`extensions.json`), status list
    /// for UI, active host bridge and the capture flags published by the host.
    pub ext_enabled: Mutex<BTreeMap<String, bool>>,
    pub extensions: Mutex<Vec<crate::extensions::ExtensionInfo>>,
    pub ext_link: Mutex<Option<Arc<crate::extensions::ExtLink>>>,
    /// Enabled read-only observer extensions (`input.observe` capability):
    /// they receive the allowed controller frames while capture stays with the
    /// core or the active capture extension.
    pub ext_observe_links: Mutex<Vec<Arc<crate::extensions::ExtLink>>>,
    /// Lifetime crash counters per extension process in this host run. The
    /// updater requires the counter to stay unchanged during the health window
    /// so a crash-and-respawn loop can never pass as a healthy update.
    pub ext_crashes: Mutex<BTreeMap<String, u32>>,
    /// True while an enabled extension owns input (built-in profile/system
    /// layers are muted, raw state still goes to the extension).
    pub extension_capture: AtomicBool,
    /// RC9.5: deadline (GetTickCount64 ms) until which the Electronika browser
    /// screen owns the gamepad (built-in profile/system bindings muted, raw
    /// input still delivered through the existing live stream). 0 = inactive.
    pub electronika_capture_until: AtomicU64,
    /// RC9.6: force-feedback rumble requested by legacy games through the
    /// virtual gamepad (HID PID -> driver -> GET_FEEDBACK). Packed as
    /// `left | (right << 8)` (0..255 each), read by the HID feedback runtime.
    pub ffb_rumble: AtomicU32,
    pub extension_overlay: AtomicBool,
    /// Set by the engine when the extension is allowed to capture input
    /// (enabled + Normal/Mismatch + no guard + no DOOM/tester move).
    pub extension_capture_granted: AtomicBool,
    /// Modular updater state (main app, swipe-keypad, HID driver), published
    /// by the `dsm-updater` thread and read by the web UI.
    pub update: Mutex<crate::updater::UpdateState>,
    /// Set by `POST /api/updates/check`; consumed by the updater thread.
    pub update_check: AtomicBool,
    /// Module id requested by `POST /api/updates/install`; consumed once.
    pub update_install: Mutex<Option<String>>,
    /// Sequential queue filled by `POST /api/updates/install-all` ("Обновить
    /// всё"): non-app modules first, the main app last (MSI restarts the app).
    pub update_install_queue: Mutex<VecDeque<String>>,
    /// Pending tray balloon about a newly discovered release (set by the
    /// background update check, consumed by the tray thread).
    pub update_notice: Mutex<Option<crate::updater::UpdateNotice>>,
    /// Monotonic revision of the in-memory config. Incremented on every
    /// replace_cfg (UI save, overlay drag, tray, recommendations) so the web UI
    /// can notice external changes (e.g. the overlay's final X after a drag)
    /// and refresh instead of overwriting them with stale local state.
    pub cfg_seq: AtomicU64,
    /// Idle/energy saver state: tick of the last real user input (or active
    /// race telemetry) and the last published level (0 active … 3 sleep).
    pub last_activity_ms: AtomicU32,
    pub energy_level: AtomicU8,
    /// Latest Forza Data Out haptic demand, consumed by the HID feedback
    /// runtime (also in Handoff) and the telemetry status shown in the UI.
    pub game_haptic: Mutex<crate::game_feedback::HapticDemand>,
    pub game_status: Mutex<crate::game_feedback::GameFeedbackStatus>,
    /// Local battery journal + external residual-capacity measurement
    /// (0.2.10-rc1; `<data_dir>/battery/telemetry.json`).
    pub battery: Mutex<crate::battery::BatteryMonitor>,
    /// "Find gamepad" SOS vibration locator state (0.2.10-rc3).
    pub locator: Mutex<crate::locator::LocatorState>,
    /// 0.2.11: lazy in-process Audio Engine service (`/api/audio/*`).
    pub audio: Mutex<AudioService>,
    /// 0.2.11: custom wallpaper unlock progress + stored picture.
    pub wallpaper: Mutex<crate::wallpaper::WallpaperStore>,
}

impl Shared {
    pub fn new(cfg: ConfigV2, path: PathBuf, dry_run: bool, notice: Option<String>) -> Self {
        let clean_cfg = cfg.clamped();
        let disk_snapshot = crate::pad_mode::SavedDiskPad::from_app(&clean_cfg.app);
        Self {
            cfg: RwLock::new(Arc::new(clean_cfg)),
            runtime: Mutex::new(Runtime::default()),
            live: Mutex::new(LiveInput::default()),
            pad_session: Mutex::new(None),
            pad_saved_disk: Mutex::new(disk_snapshot),
            save: Mutex::new(SaveState::new(path)),
            running: AtomicBool::new(true),
            enabled: AtomicBool::new(true),
            dry_run,
            manual_profile: Mutex::new(None),
            ui_focus_until: Mutex::new(None),
            anti_cheat: Mutex::new(AntiCheatStatus::default()),
            memory: Mutex::new(MemoryInfo::default()),
            http_clients: AtomicUsize::new(0),
            last_http_activity: Mutex::new(None),
            ui_cache_loaded: AtomicBool::new(false),
            overlay_drag_until: Mutex::new(None),
            notice: Mutex::new(notice),
            mock_anticheat: Mutex::new(None),
            input_backend: Mutex::new(crate::driver::InputBackendStatus::default()),
            dev_driver: Mutex::new(None),
            driver_mock_sends: AtomicU64::new(0),
            driver_gamepad_sends: AtomicU64::new(0),
            driver_gamepad_last: Mutex::new(None),
            driver_update: AtomicBool::new(false),
            driver_handle_open: AtomicBool::new(false),
            sendinput_mouse_calls: AtomicU64::new(0),
            preset_snapshots: Mutex::new(VecDeque::new()),
            preset_seq: AtomicU64::new(0),
            doom: Mutex::new(DoomRuntime {
                phase: "idle".into(),
                ..DoomRuntime::default()
            }),
            inject_blocked: AtomicBool::new(false),
            inject_error: AtomicU32::new(0),
            secure_desktop: AtomicBool::new(false),
            elevated_foreground: AtomicBool::new(false),
            self_elevated: AtomicBool::new(false),
            inject_notice: Mutex::new(None),
            input_events: Mutex::new(VecDeque::new()),
            tester_drag: Mutex::new(TesterDrag::default()),
            tester_move_until: Mutex::new(None),
            dev_pad: Mutex::new(None),
            doom_link: Mutex::new(None),
            ext_enabled: Mutex::new(BTreeMap::new()),
            extensions: Mutex::new(Vec::new()),
            ext_link: Mutex::new(None),
            ext_observe_links: Mutex::new(Vec::new()),
            ext_crashes: Mutex::new(BTreeMap::new()),
            extension_capture: AtomicBool::new(false),
            electronika_capture_until: AtomicU64::new(0),
            ffb_rumble: AtomicU32::new(0),
            extension_overlay: AtomicBool::new(false),
            extension_capture_granted: AtomicBool::new(false),
            update: Mutex::new(crate::updater::UpdateState::default()),
            update_check: AtomicBool::new(false),
            update_install: Mutex::new(None),
            update_install_queue: Mutex::new(VecDeque::new()),
            update_notice: Mutex::new(None),
            cfg_seq: AtomicU64::new(0),
            last_activity_ms: AtomicU32::new(crate::energy::now_tick_ms()),
            energy_level: AtomicU8::new(0),
            game_haptic: Mutex::new(crate::game_feedback::HapticDemand::default()),
            game_status: Mutex::new(crate::game_feedback::GameFeedbackStatus::default()),
            battery: Mutex::new(crate::battery::BatteryMonitor::load(crate::battery::data_path())),
            locator: Mutex::new(crate::locator::LocatorState::default()),
            audio: Mutex::new(AudioService::new()),
            wallpaper: Mutex::new(crate::wallpaper::WallpaperStore::load(
                &crate::v2config::data_dir(),
            )),
        }
    }

    /// Main-loop tick for the custom-wallpaper uptime unlock.
    pub fn wallpaper_tick(&self) {
        if let Ok(mut store) = self.wallpaper.lock() {
            store.tick();
        }
    }

    /// Shutdown flush for the custom-wallpaper progress.
    pub fn flush_wallpaper(&self) {
        if let Ok(mut store) = self.wallpaper.lock() {
            store.flush();
        }
    }

    /// Record one input front for the input-tester overlay (drops the oldest
    /// when the ring is full; the overlay keeps its own 2.5 s list).
    pub fn push_input_event(&self, label: &'static str) {
        if let Ok(mut q) = self.input_events.lock() {
            q.push_back(InputEvent {
                label,
                at: Instant::now(),
            });
            while q.len() > INPUT_EVENT_RING {
                q.pop_front();
            }
        }
    }

    /// Publish the tester window drag velocity (engine → tester thread).
    pub fn set_tester_drag(&self, active: bool, vx: f32, vy: f32) {
        if let Ok(mut g) = self.tester_drag.lock() {
            g.active = active;
            g.vx = if active { vx } else { 0.0 };
            g.vy = if active { vy } else { 0.0 };
        }
    }

    pub fn tester_drag_snapshot(&self) -> TesterDrag {
        self.tester_drag.lock().map(|g| *g).unwrap_or_default()
    }

    /// Arm the 15-second move session for the input-tester window.
    pub fn arm_tester_move(&self) {
        if let Ok(mut g) = self.tester_move_until.lock() {
            *g = Some(Instant::now() + TESTER_MOVE_SESSION);
        }
    }

    pub fn tester_move_remaining(&self) -> Option<Duration> {
        self.tester_move_until
            .lock()
            .ok()
            .and_then(|g| *g)
            .and_then(|until| until.checked_duration_since(Instant::now()))
            .filter(|d| !d.is_zero())
    }

    pub fn tester_move_active(&self) -> bool {
        self.tester_move_remaining().is_some()
    }

    /// Remember why input was blocked and when (UI shows it briefly).
    pub fn note_inject_notice(&self, reason: &'static str) {
        if let Ok(mut n) = self.inject_notice.lock() {
            *n = Some(InjectNotice {
                reason,
                at: Instant::now(),
            });
        }
    }

    /// True while the bundled DOOM process exists (running or suspended).
    pub fn doom_alive(&self) -> bool {
        self.doom.lock().map(|d| d.is_alive()).unwrap_or(false)
    }

    pub fn cfg_arc(&self) -> Arc<ConfigV2> {
        self.cfg
            .read()
            .map(|g| g.clone())
            .unwrap_or_else(|_| Arc::new(ConfigV2::default()))
    }

    /// Replace config (clamped), apply immediately and schedule auto-save.
    pub fn replace_cfg(&self, new_cfg: ConfigV2) -> ConfigV2 {
        let clean = new_cfg.clamped();
        if let Ok(mut g) = self.cfg.write() {
            *g = Arc::new(clean.clone());
        }
        self.cfg_seq.fetch_add(1, Ordering::Relaxed);
        self.mark_dirty();
        if self.pad_session.lock().map(|s| s.is_none()).unwrap_or(false) {
            if let Ok(mut s) = self.pad_saved_disk.lock() {
                *s = crate::pad_mode::SavedDiskPad::from_app(&clean.app);
            }
        }
        clean
    }

    pub fn effective_pad_plan(&self) -> crate::pad_mode::EffectivePadPlan {
        let session = self.pad_session.lock().ok().and_then(|s| *s);
        let (conn, kind) = self.live.lock()
            .map(|l| (l.connected && l.has_state, l.state.kind))
            .unwrap_or((false, crate::dualsense::ControllerKind::DualSense));
        let cfg = self.cfg_arc();
        crate::pad_mode::resolve_effective(&cfg.app, session, conn, Some(kind))
    }

    pub fn effective_pad_bridge(&self) -> (bool, crate::model::LegacyGamepadEmulation) {
        let p = self.effective_pad_plan();
        (p.bridge_enabled, p.bridge_emulation)
    }

    /// Update runtime config without scheduling a disk write (session mode).
    pub fn replace_cfg_ephemeral(&self, new_cfg: ConfigV2) -> ConfigV2 {
        let clean = new_cfg.clamped();
        if let Ok(mut g) = self.cfg.write() {
            *g = Arc::new(clean.clone());
        }
        self.cfg_seq.fetch_add(1, Ordering::Relaxed);
        clean
    }

    pub fn apply_pad_mode_choice(&self, mode: &str, remember: bool) -> Result<(), String> {
        let (conn, kind) = self.live.lock()
            .map(|l| (l.connected && l.has_state, l.state.kind))
            .unwrap_or((false, crate::dualsense::ControllerKind::DualSense));
        let cur = self.cfg_arc();
        let target = crate::pad_mode::plan_from_request(mode, remember, &cur.app, conn, Some(kind))
            .ok_or_else(|| "Неизвестный режим геймпада".to_string())?;
        let mut next = (*cur).clone();
        next.app.pad_auto_mode = target.auto_mode;
        next.app.pad_remember_choice = remember;
        next.app.pad_shape = target.shape;
        next.app.legacy_gamepad = target.bridge_enabled;
        next.app.legacy_gamepad_emulation = target.bridge_emulation;
        if remember {
            if let Ok(mut s) = self.pad_session.lock() { *s = None; }
            self.replace_cfg(next);
            self.flush_save(true);
        } else {
            if let Ok(mut s) = self.pad_session.lock() { *s = Some(target); }
            self.replace_cfg_ephemeral(next);
        }
        Ok(())
    }

    pub fn cfg_seq(&self) -> u64 {
        self.cfg_seq.load(Ordering::Relaxed)
    }

    pub fn mark_dirty(&self) {
        if let Ok(mut s) = self.save.lock() {
            s.status = "saving".into();
            s.error = None;
            s.due = Some(Instant::now() + SAVE_DEBOUNCE);
        }
    }

    /// Called from the main service loop; writes when the debounce elapsed.
    pub fn maybe_save(&self) {
        let due = self.save.lock().ok().and_then(|s| s.due);
        let Some(due) = due else { return };
        if Instant::now() < due {
            return;
        }
        self.flush_save(false);
    }

    /// Immediate save (exit) or due save. On error keeps dirty and retries.
    pub fn flush_save(&self, force: bool) {
        let (path, due) = match self.save.lock() {
            Ok(s) => (s.path.clone(), s.due),
            Err(_) => return,
        };
        if !force && due.is_none() {
            return;
        }
        let cfg = self.cfg_arc();
        let has_session = self.pad_session.lock().map(|s| s.is_some()).unwrap_or(false);
        let mut to_write = (*cfg).clone();
        if has_session {
            if let Ok(saved) = self.pad_saved_disk.lock() {
                crate::pad_mode::protect_disk_cfg(&mut to_write, &saved);
            }
        }
        match v2config::save_settings_at(&path, &to_write) {
            Ok(()) => {
                if let Ok(mut s) = self.save.lock() {
                    s.status = "saved".into();
                    s.at = Some(crate::win::now_hms());
                    s.error = None;
                    s.due = None;
                }
            }
            Err(e) => {
                log::error(format!("Не удалось сохранить настройки: {e}"));
                if let Ok(mut s) = self.save.lock() {
                    s.status = "error".into();
                    s.error = Some(e);
                    s.due = Some(Instant::now() + Duration::from_secs(2));
                }
            }
        }
    }

    pub fn set_save_path(&self, path: PathBuf) {
        if let Ok(mut s) = self.save.lock() {
            s.path = path;
            s.status = "saved".into();
            s.at = Some(crate::win::now_hms());
            s.error = None;
            s.due = None;
        }
    }

    pub fn set_ui_focus(&self, focused: bool) {
        if let Ok(mut g) = self.ui_focus_until.lock() {
            *g = if focused {
                Some(Instant::now() + Duration::from_millis(3200))
            } else {
                None
            };
        }
    }

    pub fn ui_focused(&self) -> bool {
        self.ui_focus_until
            .lock()
            .ok()
            .and_then(|g| *g)
            .map(|t| Instant::now() < t)
            .unwrap_or(false)
    }

    pub fn is_running(&self) -> bool {
        self.running.load(Ordering::Relaxed)
    }

    /// Reserve a connection slot up to `max`; returns false when saturated.
    pub fn try_http_begin(&self, max: usize) -> bool {
        let mut cur = self.http_clients.load(Ordering::Relaxed);
        loop {
            if cur >= max {
                return false;
            }
            match self.http_clients.compare_exchange_weak(
                cur,
                cur + 1,
                Ordering::AcqRel,
                Ordering::Relaxed,
            ) {
                Ok(_) => {
                    self.touch_http();
                    return true;
                }
                Err(actual) => cur = actual,
            }
        }
    }

    pub fn http_end(&self) {
        self.http_clients.fetch_sub(1, Ordering::Relaxed);
        self.touch_http();
    }

    pub fn touch_http(&self) {
        if let Ok(mut g) = self.last_http_activity.lock() {
            *g = Some(Instant::now());
        }
    }

    pub fn ui_active(&self) -> bool {
        self.http_clients.load(Ordering::Relaxed) > 0
    }

    pub fn overlay_drag_active(&self) -> bool {
        self.overlay_drag_until
            .lock()
            .ok()
            .and_then(|g| *g)
            .map(|t| Instant::now() < t)
            .unwrap_or(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_shared() -> Shared {
        Shared::new(
            crate::model::ConfigV2::default(),
            std::path::PathBuf::from("unused_state_test.json"),
            false,
            None,
        )
    }

    #[test]
    fn http_client_slots_reserve_release_and_cap() {
        let shared = test_shared();
        assert!(!shared.ui_active());
        assert!(shared.try_http_begin(2));
        assert!(shared.try_http_begin(2));
        assert!(!shared.try_http_begin(2), "cap must reject the third client");
        assert!(shared.ui_active());
        shared.http_end();
        shared.http_end();
        assert!(!shared.ui_active());
        assert!(shared.try_http_begin(1));
        shared.http_end();
        assert!(!shared.ui_active());
    }

    #[test]
    fn electronika_capture_window_is_bounded() {
        assert!(!electronika_capture_active(0, 100));
        assert!(electronika_capture_active(200, 100));
        assert!(!electronika_capture_active(100, 100));
        assert!(!electronika_capture_active(50, 100));
    }
}


#[cfg(test)]
mod pad_mode_state_tests {
    use super::*;
    use crate::model::PadShape;

    #[test]
    fn session_mode_never_hits_disk_but_applies_at_runtime() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!("dsm-padmode-{}-{}", std::process::id(), nanos));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.json");
        let mut cfg = ConfigV2::default();
        cfg.app.pad_shape = PadShape::Neutral;
        cfg.app.pad_auto_mode = false;
        let sh = Shared::new(cfg, path.clone(), true, None);
        sh.flush_save(true);

        // Remembered choice persists to disk.
        sh.apply_pad_mode_choice("dualsense", true).unwrap();
        assert_eq!(sh.effective_pad_plan().shape, PadShape::Dualsense);
        let on_disk: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(&path).unwrap()
        ).unwrap();
        assert_eq!(on_disk["app"]["pad_shape"], "dualsense");

        // Session-only choice applies at runtime but stays off disk even after
        // unrelated config saves.
        sh.apply_pad_mode_choice("neutral", false).unwrap();
        let plan = sh.effective_pad_plan();
        assert_eq!(plan.shape, PadShape::Neutral);
        assert_eq!(plan.source, "manual_session");
        assert_eq!(plan.bridge_emulation, crate::model::LegacyGamepadEmulation::Generic);
        assert_eq!(sh.cfg_arc().app.pad_shape, PadShape::Neutral);

        let mut next = (*sh.cfg_arc()).clone();
        next.overlay.width = 44;
        sh.replace_cfg(next);
        sh.flush_save(true);
        let on_disk2: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(&path).unwrap()
        ).unwrap();
        assert_eq!(on_disk2["app"]["pad_shape"], "dualsense");
        assert_eq!(on_disk2["overlay"]["width"], 44);
        assert_eq!(sh.cfg_arc().app.pad_shape, PadShape::Neutral);

        // Auto mode follows live HID kind dynamically without rewriting config.
        sh.apply_pad_mode_choice("auto", true).unwrap();
        {
            let mut l = sh.live.lock().unwrap();
            l.connected = true; l.has_state = true;
            l.state.kind = crate::dualsense::ControllerKind::XboxWireless;
        }
        assert_eq!(sh.effective_pad_plan().shape, PadShape::Xbox);
        {
            let mut l = sh.live.lock().unwrap();
            l.state.kind = crate::dualsense::ControllerKind::DualSense;
        }
        assert_eq!(sh.effective_pad_plan().shape, PadShape::Dualsense);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
