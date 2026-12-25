//! Focus probe: decides whether the foreground window currently has an active
//! editable text field («активное поле ввода, ожидающее ввод текста»).
//!
//! UI Automation is called from a dedicated worker thread through raw COM
//! vtable calls (no extra crates): the UI thread sends probe requests every
//! ~110 ms and never blocks — if the worker does not answer within 450 ms it
//! is abandoned and a fresh worker is spawned (a hung target app cannot stall
//! the overlay). Until an answer arrives, and as a permanent second opinion,
//! the Win32 fallback `GetGUIThreadInfo` + window-class whitelist is used.

use std::ffi::c_void;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, SyncSender, TryRecvError};
use std::sync::Arc;
use std::time::{Duration, Instant};
use windows_sys::core::GUID;
use windows_sys::Win32::Foundation::{HWND, POINT};
use windows_sys::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER};
use windows_sys::Win32::UI::Accessibility::{
    UIA_ComboBoxControlTypeId, UIA_DocumentControlTypeId, UIA_EditControlTypeId, UIA_TextPatternId,
    UIA_ValuePatternId,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetClassNameW, GetForegroundWindow, GetGUIThreadInfo, GetWindowLongW, GetWindowThreadProcessId,
    SendMessageTimeoutW, GUITHREADINFO,
};

// Constants kept local so the module stays independent of optional windows-sys
// constant exports across crate versions.
const GWL_STYLE: i32 = -16;
const ES_PASSWORD: u32 = 0x0020;
const ES_READONLY: u32 = 0x0800;
const EM_GETPASSWORDCHAR: u32 = 0x00D0;
const SMTO_ABORTIFHUNG: u32 = 0x0002;
/// Hard cap on live UIA worker threads (normal + abandoned). A hung provider
/// can otherwise leak a blocked 256 KB thread on every foreground switch.
const MAX_UIA_WORKERS: usize = 3;
/// How often the Win32 fallback is re-evaluated for the same foreground window.
const LEGACY_REFRESH: Duration = Duration::from_millis(35);
const WORKER_RESPAWN_BACKOFF: Duration = Duration::from_millis(900);

const CLSID_CUIAUTOMATION: GUID = GUID::from_u128(0xff48dba4_60ef_4201_aa87_54103eef594e);
const IID_IUIAUTOMATION: GUID = GUID::from_u128(0x30cbe57d_d9d0_452a_ab13_7ac5ac4825ee);
const IID_IUIAUTOMATION_VALUE_PATTERN: GUID =
    GUID::from_u128(0xa94cd8b1_0844_4cd6_9d2d_640537ab39e9);

const REQUEST_EVERY: Duration = Duration::from_millis(110);
const REPLY_TIMEOUT: Duration = Duration::from_millis(450);
const REPLY_FRESH: Duration = Duration::from_millis(750);
const RETRY_AFTER_TIMEOUT: Duration = Duration::from_millis(600);
/// A permanently hung UIA provider must not leak one abandoned worker thread
/// every ~600 ms forever: after this many consecutive timeouts the UIA probe
/// is paused (Win32 fallback keeps working) until the foreground changes or
/// the cooldown expires.
const MAX_CONSECUTIVE_TIMEOUTS: u32 = 3;
const UIA_COOLDOWN: Duration = Duration::from_secs(30);

// IUIAutomation vtable indices.
const UIA_GET_FOCUSED_ELEMENT: usize = 8;
const UIA_ELEMENT_FROM_HANDLE: usize = 6;
const UIA_ELEMENT_FROM_POINT: usize = 7;
// IUIAutomationElement vtable indices.
const EL_GET_CURRENT_PATTERN_AS: usize = 14;
const EL_GET_CURRENT_PATTERN: usize = 16;
const EL_GET_CURRENT_PROCESS_ID: usize = 20;
const EL_GET_CURRENT_CONTROL_TYPE: usize = 21;
const EL_GET_CURRENT_IS_KEYBOARD_FOCUSABLE: usize = 27;
const EL_GET_CURRENT_IS_ENABLED: usize = 28;
const EL_GET_CURRENT_IS_PASSWORD: usize = 35;
// IUIAutomationValuePattern vtable index.
const VP_GET_CURRENT_IS_READONLY: usize = 5;

unsafe fn vcall<F: Copy>(obj: *mut c_void, index: usize) -> F {
    let vtbl = *(obj as *const *const *const c_void);
    let fp = *vtbl.add(index);
    std::mem::transmute_copy::<*const c_void, F>(&fp)
}

unsafe fn com_release(obj: *mut c_void) {
    if !obj.is_null() {
        let f: unsafe extern "system" fn(*mut c_void) -> u32 = vcall(obj, 2);
        f(obj);
    }
}

unsafe fn el_get_i32(el: *mut c_void, index: usize) -> Option<i32> {
    let f: unsafe extern "system" fn(*mut c_void, *mut i32) -> i32 = vcall(el, index);
    let mut v: i32 = 0;
    if f(el, &mut v) >= 0 {
        Some(v)
    } else {
        None
    }
}

unsafe fn inspect_element(el: *mut c_void, fg: HWND) -> bool {
    // All security properties fail closed: a provider that cannot report the
    // process id, password state or enabled state is treated as non-editable.
    let fg_pid = pid_of_window(fg);
    if fg_pid == 0 {
        return false;
    }
    match el_get_i32(el, EL_GET_CURRENT_PROCESS_ID) {
        Some(pid) if pid > 0 && pid as u32 == fg_pid => {}
        _ => return false,
    }
    // `Some(0)` is the only acceptable answer; missing property or error means
    // we cannot prove this is not a password field.
    if el_get_i32(el, EL_GET_CURRENT_IS_PASSWORD) != Some(0) {
        return false;
    }
    if el_get_i32(el, EL_GET_CURRENT_IS_ENABLED) != Some(1) {
        return false;
    }
    let focusable = el_get_i32(el, EL_GET_CURRENT_IS_KEYBOARD_FOCUSABLE).unwrap_or(0) != 0;
    let ct = el_get_i32(el, EL_GET_CURRENT_CONTROL_TYPE).unwrap_or(0);
    // ValuePattern: present and not read-only means a writable edit control.
    let mut vp: *mut c_void = std::ptr::null_mut();
    let get_pattern_as: unsafe extern "system" fn(
        *mut c_void,
        i32,
        *const GUID,
        *mut *mut c_void,
    ) -> i32 = vcall(el, EL_GET_CURRENT_PATTERN_AS);
    let mut vp_ro: Option<bool> = None;
    if get_pattern_as(el, UIA_ValuePatternId, &IID_IUIAUTOMATION_VALUE_PATTERN, &mut vp) >= 0
        && !vp.is_null()
    {
        let get_ro: unsafe extern "system" fn(*mut c_void, *mut i32) -> i32 =
            vcall(vp, VP_GET_CURRENT_IS_READONLY);
        let mut ro: i32 = 0;
        if get_ro(vp, &mut ro) >= 0 {
            vp_ro = Some(ro != 0);
        }
        com_release(vp);
    }
    // TextPattern presence (RichEdit, browser editable regions, some WinUI
    // text boxes).
    let mut tp: *mut c_void = std::ptr::null_mut();
    let get_pattern: unsafe extern "system" fn(*mut c_void, i32, *mut *mut c_void) -> i32 =
        vcall(el, EL_GET_CURRENT_PATTERN);
    let has_tp = get_pattern(el, UIA_TextPatternId, &mut tp) >= 0 && !tp.is_null();
    if !tp.is_null() {
        com_release(tp);
    }
    if ct == UIA_EditControlTypeId {
        match vp_ro {
            Some(ro) => !ro,
            // Edit without ValuePattern: accept a focusable TextPattern host.
            None => has_tp && focusable,
        }
    } else if ct == UIA_DocumentControlTypeId {
        // Browser pages / read-only viewers are Documents too: require an
        // explicitly writable ValuePattern here to avoid false positives.
        matches!(vp_ro, Some(false))
    } else if ct == UIA_ComboBoxControlTypeId {
        matches!(vp_ro, Some(false))
    } else {
        false
    }
}

unsafe fn probe_with(uia: *mut c_void, fg: HWND) -> bool {
    if fg.is_null() {
        return false;
    }
    let get_focused: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> i32 =
        vcall(uia, UIA_GET_FOCUSED_ELEMENT);
    let mut el: *mut c_void = std::ptr::null_mut();
    let hr = get_focused(uia, &mut el);
    if hr < 0 || el.is_null() {
        // No focused element: ask for the window element itself (usually not
        // an edit control, but a single-line dialog Edit can be returned).
        let from_handle: unsafe extern "system" fn(*mut c_void, HWND, *mut *mut c_void) -> i32 =
            vcall(uia, UIA_ELEMENT_FROM_HANDLE);
        let hr2 = from_handle(uia, fg, &mut el);
        if hr2 < 0 || el.is_null() {
            return false;
        }
    }
    let res = inspect_element(el, fg);
    com_release(el);
    res
}

/// Click target probe: `ElementFromPoint` at screen coordinates, then the same
/// fail-closed editability inspection as the focused-element probe (same
/// process as the foreground window, not password, enabled, writable edit/
/// document/combo). Any failure/timeout is reported as not editable.
unsafe fn probe_point_with(uia: *mut c_void, fg: HWND, x: i32, y: i32) -> bool {
    if fg.is_null() {
        return false;
    }
    let element_from_point: unsafe extern "system" fn(
        *mut c_void,
        POINT,
        *mut *mut c_void,
    ) -> i32 = vcall(uia, UIA_ELEMENT_FROM_POINT);
    let mut el: *mut c_void = std::ptr::null_mut();
    let hr = element_from_point(uia, POINT { x, y }, &mut el);
    if hr < 0 || el.is_null() {
        return false;
    }
    let res = inspect_element(el, fg);
    com_release(el);
    res
}

struct WorkerGuard(Arc<AtomicUsize>);

impl Drop for WorkerGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

fn worker_loop(rx: Receiver<Req>, tx: SyncSender<Rep>, alive: Arc<AtomicUsize>) {
    alive.fetch_add(1, Ordering::SeqCst);
    let _guard = WorkerGuard(alive);
    unsafe {
        CoInitializeEx(std::ptr::null(), 0);
    }
    let mut uia: *mut c_void = std::ptr::null_mut();
    unsafe {
        let hr = CoCreateInstance(
            &CLSID_CUIAUTOMATION,
            std::ptr::null_mut(),
            CLSCTX_INPROC_SERVER,
            &IID_IUIAUTOMATION,
            &mut uia,
        );
        if hr < 0 || uia.is_null() {
            uia = std::ptr::null_mut();
        }
    }
    while let Ok(req) = rx.recv() {
        let editable = if uia.is_null() {
            false
        } else {
            unsafe {
                match req.kind {
                    ReqKind::Focus => probe_with(uia, req.fg as HWND),
                    ReqKind::Point { x, y } => probe_point_with(uia, req.fg as HWND, x, y),
                }
            }
        };
        if tx
            .send(Rep { id: req.id, fg: req.fg, kind: req.kind, editable })
            .is_err()
        {
            break;
        }
    }
    unsafe {
        com_release(uia);
        CoUninitialize();
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ReqKind {
    Focus,
    /// UIA `ElementFromPoint` at screen coordinates (LMB reopen validation).
    Point { x: i32, y: i32 },
}

struct Req {
    id: u64,
    fg: isize,
    kind: ReqKind,
}

struct Rep {
    id: u64,
    fg: isize,
    kind: ReqKind,
    editable: bool,
}

/// Non-blocking foreground focus probe (UIA worker + Win32 fallback).
pub struct FocusProbe {
    req_tx: Option<SyncSender<Req>>,
    rep_rx: Option<Receiver<Rep>>,
    next_id: u64,
    pending: Option<(u64, Instant)>,
    /// A click-target probe (`ElementFromPoint`) waiting for its reply.
    click_pending: Option<(u64, Instant)>,
    /// Verdict of the last answered or timed-out click-target probe.
    click_reply: Option<(Instant, bool)>,
    last_sent: Option<Instant>,
    last_timeout: Option<Instant>,
    last_reply: Option<(Instant, isize, bool)>,
    fg: HWND,
    probed_fg: HWND,
    editable: bool,
    blocked: bool,
    legacy: bool,
    source: &'static str,
    own_pid: u32,
    timeouts: u32,
    consecutive_timeouts: u32,
    circuit_until: Option<Instant>,
    circuit_fg: HWND,
    workers_alive: Arc<AtomicUsize>,
    last_worker_attempt: Option<Instant>,
    last_legacy_check: Option<Instant>,
}

impl FocusProbe {
    pub fn new() -> Self {
        let mut p = Self {
            req_tx: None,
            rep_rx: None,
            next_id: 0,
            pending: None,
            click_pending: None,
            click_reply: None,
            last_sent: None,
            last_timeout: None,
            last_reply: None,
            fg: std::ptr::null_mut(),
            probed_fg: std::ptr::null_mut(),
            editable: false,
            blocked: false,
            legacy: false,
            source: "none",
            own_pid: std::process::id(),
            timeouts: 0,
            consecutive_timeouts: 0,
            circuit_until: None,
            circuit_fg: std::ptr::null_mut(),
            workers_alive: Arc::new(AtomicUsize::new(0)),
            last_worker_attempt: None,
            last_legacy_check: None,
        };
        p.spawn_worker();
        p
    }

    fn spawn_worker(&mut self) {
        self.last_worker_attempt = Some(Instant::now());
        // A click probe bound to an abandoned worker can never be answered;
        // drop it (fail-closed: the click will not reopen the overlay).
        self.click_pending = None;
        // Hard cap: never accumulate more than MAX_UIA_WORKERS threads, even
        // if a hung provider never returns from a COM call.
        if self.workers_alive.load(Ordering::SeqCst) >= MAX_UIA_WORKERS {
            self.req_tx = None;
            self.rep_rx = None;
            return;
        }
        let (req_tx, req_rx) = sync_channel::<Req>(8);
        let (rep_tx, rep_rx) = sync_channel::<Rep>(8);
        let alive = self.workers_alive.clone();
        let _ = std::thread::Builder::new()
            .name("swipe-uia-probe".into())
            .stack_size(256 * 1024)
            .spawn(move || worker_loop(req_rx, rep_tx, alive));
        self.req_tx = Some(req_tx);
        self.rep_rx = Some(rep_rx);
        self.pending = None;
    }

    /// Drive the probe; call every tick. Never blocks.
    pub fn pump(&mut self, now: Instant) {
        self.fg = unsafe { GetForegroundWindow() };
        let fg_changed = self.fg != self.probed_fg;
        if fg_changed {
            self.probed_fg = self.fg;
            self.last_legacy_check = None;
            self.last_timeout = None;
            self.last_sent = None;
            if self.circuit_until.is_some() && self.fg != self.circuit_fg {
                self.circuit_until = None;
                self.circuit_fg = std::ptr::null_mut();
                self.consecutive_timeouts = 0;
            }
            // A pending request belongs to the previous foreground window.
            // Abandon its worker and ask the new window immediately instead of
            // waiting up to ~1 s for an old COM call to finish.
            if self.pending.take().is_some() {
                self.req_tx = None;
                self.rep_rx = None;
                if self.circuit_until.is_none() {
                    self.spawn_worker();
                }
            }
        }
        // Circuit breaker recovery after the cooldown.
        if let Some(until) = self.circuit_until {
            if now >= until {
                self.circuit_until = None;
                self.circuit_fg = std::ptr::null_mut();
                self.consecutive_timeouts = 0;
            }
        }
        // Retry spawning after an abandoned worker frees a slot.
        if self.circuit_until.is_none()
            && self.req_tx.is_none()
            && self
                .last_worker_attempt
                .map(|t| now.saturating_duration_since(t) >= WORKER_RESPAWN_BACKOFF)
                .unwrap_or(true)
        {
            self.spawn_worker();
        }
        // Collect a reply if one is ready.
        if let Some(rx) = &self.rep_rx {
            loop {
                match rx.try_recv() {
                    Ok(rep) => match rep.kind {
                        ReqKind::Focus => {
                            if let Some((id, _)) = self.pending {
                                if rep.id == id {
                                    self.pending = None;
                                    self.consecutive_timeouts = 0;
                                    self.last_reply = Some((now, rep.fg, rep.editable));
                                }
                            }
                        }
                        ReqKind::Point { .. } => {
                            if let Some((id, _)) = self.click_pending {
                                if rep.id == id {
                                    self.click_pending = None;
                                    self.click_reply = Some((now, rep.editable));
                                }
                            }
                        }
                    },
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => break,
                }
            }
        }
        // Worker watchdog: a hung UIA call (target app not pumping messages)
        // is abandoned; the Win32 fallback covers the gap. After repeated
        // timeouts stop spawning new workers until the foreground changes.
        let timed_out = self
            .pending
            .map(|(_, t)| now.saturating_duration_since(t) > REPLY_TIMEOUT)
            .unwrap_or(false);
        if timed_out {
            self.pending = None;
            self.timeouts = self.timeouts.saturating_add(1);
            self.consecutive_timeouts = self.consecutive_timeouts.saturating_add(1);
            self.last_timeout = Some(now);
            self.req_tx = None;
            self.rep_rx = None;
            if self.consecutive_timeouts >= MAX_CONSECUTIVE_TIMEOUTS {
                self.circuit_until = Some(now + UIA_COOLDOWN);
                self.circuit_fg = self.fg;
            } else {
                self.spawn_worker();
            }
        }
        let now_fg = self.fg;
        let retry_ok = self
            .last_timeout
            .map(|t| now.saturating_duration_since(t) > RETRY_AFTER_TIMEOUT)
            .unwrap_or(true);
        let due = self.pending.is_none()
            && retry_ok
            && self
                .last_sent
                .map(|t| now.saturating_duration_since(t) >= REQUEST_EVERY)
                .unwrap_or(true);
        if due {
            self.last_sent = Some(now);
            let fg_pid = pid_of_window(now_fg);
            let skip = now_fg.is_null()
                || fg_pid == self.own_pid
                || (fg_pid == 0)
                || is_shell_window(now_fg);
            if skip {
                // Do not even ask UIA about the desktop/taskbar/our own window.
                self.last_reply = Some((now, now_fg as isize, false));
            } else if let Some(tx) = &self.req_tx {
                self.next_id = self.next_id.wrapping_add(1);
                let id = self.next_id;
                if tx.try_send(Req { id, fg: now_fg as isize, kind: ReqKind::Focus }).is_ok() {
                    self.pending = Some((id, now));
                }
            }
        }
        // Win32 fallback is cached for a short interval: the app tick runs at
        // 125–250 Hz, while GetGUIThreadInfo/class queries at ~30 Hz are plenty.
        let refresh_fallback = fg_changed
            || self
                .last_legacy_check
                .map(|t| now.saturating_duration_since(t) >= LEGACY_REFRESH)
                .unwrap_or(true);
        if refresh_fallback {
            let fg_pid = pid_of_window(now_fg);
            self.blocked = now_fg.is_null()
                || fg_pid == self.own_pid
                || fg_pid == 0
                || is_shell_window(now_fg);
            self.legacy = if self.blocked {
                false
            } else {
                legacy_editable(now_fg)
            };
            self.last_legacy_check = Some(now);
        }
        let fg_key = now_fg as isize;
        // A UIA answer — positive OR negative — is authoritative. Positive
        // answers expire quickly so the legacy path can bridge a slow provider;
        // a negative (password/read-only) verdict for the SAME foreground window
        // never expires: a hung provider must not re-open the legacy fail-open.
        let fresh_uia = effective_uia_reply(self.last_reply, now, fg_key);
        let (editable, source) = resolve_editable(self.blocked, fresh_uia, self.legacy);
        self.editable = editable;
        self.source = source;
        if self.blocked {
            // Forget a stale reply for a previous window.
            if let Some((t, fg, _)) = self.last_reply {
                if fg != fg_key {
                    self.last_reply = Some((t, fg_key, false));
                }
            }
        }
    }

    /// True when the foreground window has an active editable text field.
    pub fn editable(&self) -> bool {
        self.editable
    }

    /// Foreground window observed during the last `pump`.
    pub fn foreground(&self) -> HWND {
        self.fg
    }

    pub fn source(&self) -> &'static str {
        self.source
    }

    pub fn legacy(&self) -> bool {
        self.legacy
    }

    pub fn timeouts(&self) -> u32 {
        self.timeouts
    }

    /// Ask the UIA worker which element is under the screen point `(x, y)` and
    /// whether it is a writable edit control belonging to the current
    /// foreground window. Non-blocking: returns `false` when UIA is currently
    /// unavailable (no live worker / circuit breaker open) — callers must treat
    /// that as "not verified" and not reopen the overlay.
    pub fn request_click_probe(&mut self, x: i32, y: i32, now: Instant) -> bool {
        self.click_pending = None;
        self.click_reply = None;
        if self.circuit_until.is_some() || self.fg.is_null() {
            return false;
        }
        let Some(tx) = &self.req_tx else {
            return false;
        };
        self.next_id = self.next_id.wrapping_add(1);
        let id = self.next_id;
        let fg = self.fg as isize;
        if tx.try_send(Req { id, fg, kind: ReqKind::Point { x, y } }).is_ok() {
            self.click_pending = Some((id, now));
            true
        } else {
            false
        }
    }

    /// Poll the click-target verdict without blocking. `None` while the worker
    /// has not answered yet; `Some(editable)` once answered or after
    /// `REPLY_TIMEOUT` (timeouts resolve to `false` — fail closed).
    pub fn take_click_result(&mut self, now: Instant) -> Option<bool> {
        let reply = self.click_reply;
        let requested = self.click_pending.map(|(_, t)| t);
        let verdict = resolve_click_reply(reply, requested, now, REPLY_TIMEOUT);
        if verdict.is_some() {
            self.click_pending = None;
            self.click_reply = None;
        }
        verdict
    }
}

/// Pure verdict resolver for the click-target probe: an answered probe is
/// final; an unanswered probe older than `timeout` resolves to `false`
/// (uncertain → do not reopen); otherwise `None` (still pending).
pub fn resolve_click_reply(
    reply: Option<(Instant, bool)>,
    requested_at: Option<Instant>,
    now: Instant,
    timeout: Duration,
) -> Option<bool> {
    if let Some((_, editable)) = reply {
        return Some(editable);
    }
    let t0 = requested_at?;
    if now.saturating_duration_since(t0) > timeout {
        Some(false)
    } else {
        None
    }
}

fn pid_of_window(hwnd: HWND) -> u32 {
    if hwnd.is_null() {
        return 0;
    }
    let mut pid: u32 = 0;
    unsafe {
        GetWindowThreadProcessId(hwnd, &mut pid);
    }
    pid
}

fn class_name(hwnd: HWND) -> String {
    let mut buf = [0u16; 256];
    let n = unsafe { GetClassNameW(hwnd, buf.as_mut_ptr(), buf.len() as i32) };
    if n <= 0 {
        return String::new();
    }
    String::from_utf16_lossy(&buf[..n as usize])
}

fn is_shell_window(hwnd: HWND) -> bool {
    let c = class_name(hwnd);
    matches!(
        c.as_str(),
        "Progman"
            | "WorkerW"
            | "Shell_TrayWnd"
            | "Shell_SecondaryTrayWnd"
            | "Windows.UI.Core.CoreWindow"
            | "MultitaskingViewFrame"
            | "ForegroundStaging"
            | "TaskListThumbnailWnd"
            | "XamlExplorerHostIslandWindow"
            | "SysListView32"
            | "DSM_SwipeKeypadOverlay"
    )
}

/// Pure predicate over a window class name (unit-testable).
pub fn is_editable_class(class: &str) -> bool {
    class == "Edit"
        || class.starts_with("RichEdit")
        || class == "Scintilla"
        || class.starts_with("WindowsForms10.EDIT")
        || class.starts_with("WindowsForms10.RichEdit")
        || class.starts_with("TEdit")
        || class.starts_with("TMemo")
        || class.starts_with("ThunderRT6TextBox")
}

/// Effective editability decision. Pure and unit-testable:
/// * blocked foreground (desktop/shell/own window) → false;
/// * fresh UIA reply is final, including a negative answer;
/// * only while UIA has no fresh answer is the Win32 class fallback used.
pub fn resolve_editable(
    blocked: bool,
    fresh_uia: Option<bool>,
    legacy: bool,
) -> (bool, &'static str) {
    if blocked {
        return (false, "none");
    }
    match fresh_uia {
        Some(true) => (true, "uia"),
        Some(false) => (false, "uia-no"),
        None if legacy => (true, "gdi"),
        None => (false, "none"),
    }
}

/// Pick the UIA verdict that may override the Win32 fallback.
/// * fresh (<= REPLY_FRESH) reply for the same window: authoritative;
/// * stale positive: `None` (legacy fallback may bridge a hung provider);
/// * negative for the same window: kept forever until the foreground changes
///   or a newer UIA reply supersedes it (security: password/read-only denial
///   must not evaporate when the provider stops answering).
pub fn effective_uia_reply(
    last_reply: Option<(Instant, isize, bool)>,
    now: Instant,
    fg_key: isize,
) -> Option<bool> {
    let (t, fg, editable) = last_reply?;
    if fg != fg_key {
        return None;
    }
    if now.saturating_duration_since(t) <= REPLY_FRESH {
        return Some(editable);
    }
    if !editable {
        return Some(false);
    }
    None
}

fn is_win32_edit_class(class: &str) -> bool {
    class == "Edit"
        || class.starts_with("RichEdit")
        || class.starts_with("WindowsForms10.EDIT")
        || class.starts_with("WindowsForms10.RichEdit")
        || class.starts_with("ThunderRT6TextBox")
}

/// Pure Win32 edit-control acceptance predicate. Native Edit/RichEdit controls
/// must not be password or read-only fields.
pub fn legacy_edit_accepts(class: &str, style: u32, password_char: usize) -> bool {
    if !is_editable_class(class) {
        return false;
    }
    if is_win32_edit_class(class) {
        if style & (ES_PASSWORD | ES_READONLY) != 0 {
            return false;
        }
        if password_char != 0 {
            return false;
        }
    }
    true
}

/// Win32 fallback: the foreground thread's focused control is a known edit
/// control class (works even when UI Automation is slow or unavailable).
fn legacy_editable(fg: HWND) -> bool {
    let mut pid: u32 = 0;
    let tid = unsafe { GetWindowThreadProcessId(fg, &mut pid) };
    if tid == 0 {
        return false;
    }
    let mut gti: GUITHREADINFO = unsafe { std::mem::zeroed() };
    gti.cbSize = std::mem::size_of::<GUITHREADINFO>() as u32;
    let ok = unsafe { GetGUIThreadInfo(tid, &mut gti) };
    if ok == 0 {
        return false;
    }
    let h = if !gti.hwndFocus.is_null() { gti.hwndFocus } else { gti.hwndCaret };
    if h.is_null() {
        return false;
    }
    let class = class_name(h);
    if !is_editable_class(&class) {
        return false;
    }
    let style = unsafe { GetWindowLongW(h, GWL_STYLE) } as u32;
    let mut pwd: usize = 0;
    let mut pwd_char = 0usize;
    if is_win32_edit_class(&class) {
        // EM_GETPASSWORDCHAR catches password fields whose ES_PASSWORD style
        // was changed dynamically; abort if the owning thread is hung.
        let ok = unsafe {
            SendMessageTimeoutW(
                h,
                EM_GETPASSWORDCHAR,
                0,
                0,
                SMTO_ABORTIFHUNG,
                50,
                &mut pwd as *mut usize,
            )
        };
        if ok != 0 {
            pwd_char = pwd;
        }
    }
    legacy_edit_accepts(&class, style, pwd_char)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn editable_class_whitelist() {
        for c in ["Edit", "RichEditD2DPT", "RichEdit50W", "Scintilla", "WindowsForms10.EDIT.app.0.141b42a_r8_ad1", "TEdit"] {
            assert!(is_editable_class(c), "{c}");
        }
        for c in ["Button", "Chrome_WidgetWin_1", "Notepad", "Static", "ComboBox", ""] {
            assert!(!is_editable_class(c), "{c}");
        }
    }

    #[test]
    fn fresh_uia_negative_beats_legacy_and_blocked_always_denies() {
        // A fresh UIA "not editable" must not fall back to the class whitelist
        // (this is what allowed password/read-only Edit controls before).
        assert_eq!(resolve_editable(false, Some(false), true), (false, "uia-no"));
        assert_eq!(resolve_editable(false, Some(true), false), (true, "uia"));
        assert_eq!(resolve_editable(false, Some(true), true), (true, "uia"));
        // Only without a fresh UIA answer is the Win32 fallback used.
        assert_eq!(resolve_editable(false, None, true), (true, "gdi"));
        assert_eq!(resolve_editable(false, None, false), (false, "none"));
        assert_eq!(resolve_editable(true, Some(true), true), (false, "none"));
    }

    #[test]
    fn negative_uia_verdict_never_expires_for_same_window() {
        let t0 = Instant::now();
        // Stale negative for the same window remains authoritative forever.
        assert_eq!(
            effective_uia_reply(Some((t0, 10, false)), t0 + Duration::from_secs(60), 10),
            Some(false)
        );
        // Positive verdict expires to let the legacy fallback bridge slowness.
        assert_eq!(effective_uia_reply(Some((t0, 10, true)), t0 + Duration::from_millis(10), 10), Some(true));
        assert_eq!(effective_uia_reply(Some((t0, 10, true)), t0 + Duration::from_secs(5), 10), None);
        // A reply for a different foreground window is never reused.
        assert_eq!(effective_uia_reply(Some((t0, 10, false)), t0 + Duration::from_millis(10), 11), None);
        assert_eq!(effective_uia_reply(None, t0, 10), None);
    }

    #[test]
    fn legacy_rejects_password_and_readonly_controls() {
        assert!(legacy_edit_accepts("Edit", 0, 0));
        assert!(legacy_edit_accepts("RichEdit50W", 0, 0));
        assert!(!legacy_edit_accepts("Edit", ES_PASSWORD, 0));
        assert!(!legacy_edit_accepts("Edit", ES_READONLY, 0));
        assert!(!legacy_edit_accepts("Edit", 0, '*' as usize));
        assert!(!legacy_edit_accepts("WindowsForms10.EDIT.app.0.1", ES_PASSWORD, 0));
        // Scintilla/Delphi use their own messages; class whitelist stands.
        assert!(legacy_edit_accepts("Scintilla", ES_PASSWORD, 0));
        assert!(!legacy_edit_accepts("Button", 0, 0));
    }

    #[test]
    fn probe_pump_never_panics_without_foreground() {
        let mut p = FocusProbe::new();
        let t0 = Instant::now();
        for i in 0..5 {
            p.pump(t0 + Duration::from_millis(i * 30));
        }
        // No assertion about `editable` (depends on the desktop), only that
        // pumping is non-blocking and completes immediately and workers are
        // bounded.
        let _ = (p.editable(), p.source(), p.foreground(), p.timeouts());
        assert!(p.workers_alive.load(Ordering::SeqCst) <= MAX_UIA_WORKERS);
    }

    #[test]
    fn click_probe_verdict_fails_closed_on_timeout_and_waits_while_pending() {
        let t0 = Instant::now();
        // Still waiting for the UIA worker: uncertain, keep waiting.
        assert_eq!(resolve_click_reply(None, Some(t0), t0 + Duration::from_millis(100), REPLY_TIMEOUT), None);
        assert_eq!(resolve_click_reply(None, None, t0, REPLY_TIMEOUT), None);
        // Reply arrived: positive only for an editable element.
        assert_eq!(
            resolve_click_reply(Some((t0, true)), Some(t0), t0 + Duration::from_millis(10), REPLY_TIMEOUT),
            Some(true)
        );
        assert_eq!(
            resolve_click_reply(Some((t0, false)), Some(t0), t0 + Duration::from_millis(10), REPLY_TIMEOUT),
            Some(false)
        );
        // No reply within the timeout: resolves to not editable (never reopen).
        assert_eq!(
            resolve_click_reply(None, Some(t0), t0 + REPLY_TIMEOUT + Duration::from_millis(1), REPLY_TIMEOUT),
            Some(false)
        );
        // A probe without any foreground window cannot be requested.
        let mut p = FocusProbe::new();
        p.fg = std::ptr::null_mut();
        assert!(!p.request_click_probe(10, 10, t0));
        assert_eq!(p.take_click_result(t0), None);
    }
}
