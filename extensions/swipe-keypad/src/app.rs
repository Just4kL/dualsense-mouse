//! Swipe-KeyPad state machine.
//!
//! Activation: an active editable field (focus probe) + hold □ for 450 ms
//! (cancelled if another button/stick/touch is used) shows the overlay and
//! requests input capture. While closed: × reopens it, or a left click on a
//! real editable element (verified through UIA `ElementFromPoint`; uncertain
//! or non-editable clicks never reopen) after a 600 ms cooldown; △ closes it;
//! physical keyboard/mouse typing closes it (the key itself is not swallowed);
//! losing field focus / guard / mode change closes it.
//!
//! Swipe typing: hold □ (450 ms hold opened it, or press □ again) and draw on
//! the touchpad with one finger. Lifting the finger keeps the session and the
//! decoded candidates; releasing □ commits the selected candidate (word +
//! space). D-pad hops the key focus (with auto-repeat), the left stick moves a
//! virtual cursor, × activates the focused/hovered key or chip, ○ cancels a
//! pending swipe or deletes a character, L1/R1 cycle suggestions/quick replies.

use crate::decoder::{Candidate, Decoder};
use crate::inject::{Injector, PhysicalKeys};
use crate::lexicon::norm_key;
use crate::model::*;
use crate::overlay::{Focus, Overlay, View};
use crate::shm::*;
use crate::ui::{UiLang, UiStrings};
use crate::uia::FocusProbe;
use std::path::PathBuf;
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::POINT;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_BACK, VK_LBUTTON, VK_RETURN};
use windows_sys::Win32::UI::WindowsAndMessaging::{GetCursorPos, GetForegroundWindow};

pub const SQUARE_HOLD_MS: u64 = 450;
pub const REOPEN_COOLDOWN_MS: u64 = 600;
pub const FOCUS_LOST_CLOSE_MS: u64 = 350;
/// A click-target UIA probe older than this is treated as "not verified".
pub const CLICK_PROBE_TIMEOUT_MS: u64 = 450;
const TOUCH_SAMPLE_GAP_PX: f32 = 9.0;
const STICK_DEADZONE: i32 = 42;
const CURSOR_SPEED_PX_PER_SEC: f32 = 900.0;

pub const LAYOUT_RU: usize = 0;
pub const LAYOUT_EN: usize = 1;
pub const LAYOUT_SYM: usize = 2;

#[derive(Clone, Debug)]
struct Page {
    kind: &'static str,
    items: Vec<String>,
}

struct PendingSwipe {
    points_px: Vec<(f32, f32)>,
    candidates: Vec<Candidate>,
    selected: usize,
}

struct Stroke {
    touch_id: u8,
    points_px: Vec<(f32, f32)>,
    start_ms: u64,
    last_sample: (f32, f32),
}

/// Pending left-click validation: the UIA point probe was requested at `at`
/// for foreground window `fg`.
#[derive(Clone, Copy)]
struct ClickProbe {
    fg: isize,
    at: u64,
}

/// Runtime options derived from `<data_dir>\swipe\config.json` and CLI data
/// dir. Defaults reproduce the legacy 0.3.0 behaviour (RU UI, auto-cap on,
/// model quick replies, no adaptation persistence).
#[derive(Clone, Debug)]
pub struct AppOptions {
    pub ui_lang: UiLang,
    pub auto_cap: bool,
    /// Sanitized custom quick replies; `None`/empty keeps the model defaults.
    pub quick_replies: Option<Vec<String>>,
    /// File for persisted decoder adaptation; `None` disables persistence.
    pub adapt_path: Option<PathBuf>,
}

impl Default for AppOptions {
    fn default() -> Self {
        Self {
            ui_lang: UiLang::Ru,
            auto_cap: true,
            quick_replies: None,
            adapt_path: None,
        }
    }
}

/// Pure gate for reopening the overlay from a left click. Reopen only when
/// capture is still allowed, the cooldown elapsed, the foreground window is
/// the one that was probed, the verdict is fresh, and UIA positively verified
/// an editable element under the cursor. `None` (UIA unavailable, timeout,
/// provider error) fails closed.
pub fn click_reopens(
    frame_ok: bool,
    cooldown_ok: bool,
    same_foreground: bool,
    fresh: bool,
    element_editable: Option<bool>,
) -> bool {
    frame_ok && cooldown_ok && same_foreground && fresh && element_editable == Some(true)
}

fn cursor_pos() -> Option<(i32, i32)> {
    let mut pt = POINT { x: 0, y: 0 };
    if unsafe { GetCursorPos(&mut pt) } != 0 {
        Some((pt.x, pt.y))
    } else {
        None
    }
}

pub struct App {
    pub model: Model,
    geos: [Geometry; 3],
    layout: usize,
    letter_layout: usize,
    decoder: Decoder,
    pub overlay: Overlay,
    injector: Injector,
    probe: FocusProbe,
    keys: PhysicalKeys,
    frame: InputFrame,
    prev_buttons: u32,
    // session state
    active: bool,
    focus: Focus,
    cursor: Option<(i32, i32)>,
    cursor_target: Option<Focus>,
    shift: bool,
    /// Automatic sentence-start capitalization (armed at session start and
    /// after . ! ?), merged with the manual Shift toggle for display/typing.
    auto_cap: bool,
    /// Timestamp of the last space we injected (word/quick-reply separator or
    /// manual space) so double-space can turn into ". " and punctuation can
    /// replace the separator instead of producing "word .word".
    last_space_at: Option<u64>,
    /// After an overlong stroke is finalized, ignore the same still-down
    /// finger until it lifts (prevents a phantom second stroke).
    await_lift: bool,
    pages: Vec<Page>,
    page: usize,
    pending: Option<PendingSwipe>,
    preview: Vec<Candidate>,
    stroke: Option<Stroke>,
    last_word: Option<String>,
    current_word: String,
    // activation state
    square_hold_start: Option<u64>,
    square_armed: bool,
    closed_at: u64,
    editable_lost_since: Option<u64>,
    lmb_prev: bool,
    // dpad auto-repeat: per direction (since, last_repeat)
    dpad_rep: [Option<(u64, u64)>; 4],
    last_activity_ms: u64,
    status_override: Option<(String, u64, bool)>,
    last_paint: Option<Instant>,
    dirty: bool,
    pages_dirty: bool,
    last_tick: Option<Instant>,
    last_dt_ms: f32,
    last_stroke_commit: Option<u64>,
    last_key_poll: Option<Instant>,
    validated_fg: isize,
    pub commits: Vec<String>,
    pub log_enabled: bool,
    /// Unit-test override for the focus probe result (None = use the probe).
    pub test_editable: Option<bool>,
    // extension options (config.json) and localized strings
    ui: UiStrings,
    auto_cap_enabled: bool,
    custom_quick_replies: Option<Vec<String>>,
    adapt_path: Option<PathBuf>,
    click_probe: Option<ClickProbe>,
}

fn now_ms() -> u64 {
    // Monotonic milliseconds since the first call (independent from GetTickCount
    // wrap-around; all state-machine timestamps use this clock).
    use std::sync::OnceLock;
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_millis() as u64
}

fn btn_down(vk: u16) -> bool {
    (unsafe { GetAsyncKeyState(vk as i32) } as u16 & 0x8000) != 0
}

/// Uppercase the first character when `cap` is set (one-shot Shift or
/// sentence-start auto-capitalization). Pure: callers commit the flags only
/// after SendInput succeeded.
fn case_text(text: &str, cap: bool) -> String {
    if !cap {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len());
    let mut it = text.chars();
    if let Some(c) = it.next() {
        for uc in c.to_uppercase() {
            out.push(uc);
        }
        out.extend(it);
    }
    out
}

fn is_sentence_end(ch: char) -> bool {
    matches!(ch, '.' | '!' | '?')
}

fn is_smart_punct(ch: char) -> bool {
    matches!(ch, '.' | ',' | '!' | '?' | ';' | ':')
}

fn is_cyrillic_word(word: &str) -> bool {
    word.chars().any(|c| {
        ('а'..='я').contains(&c) || ('А'..='Я').contains(&c) || c == 'ё' || c == 'Ё'
    })
}

/// True when a context word belongs to the active layout language, so
/// next-word/quick-reply lookups never leak RU chips into EN (or vice versa).
fn word_matches_lang(word: &str, lang: &str) -> bool {
    let cyr = is_cyrillic_word(word);
    if lang == "ru" { cyr } else { !cyr && word.chars().all(|c| c.is_ascii()) }
}

impl App {
    pub fn new(
        model: Model,
        geos: [Geometry; 3],
        decoder: Decoder,
        overlay: Overlay,
        injector: Injector,
        probe: FocusProbe,
    ) -> Self {
        let ru_focus = geos[LAYOUT_RU].find("о").unwrap_or(0);
        let mut app = Self {
            model,
            geos,
            layout: LAYOUT_RU,
            letter_layout: LAYOUT_RU,
            decoder,
            overlay,
            injector,
            probe,
            keys: PhysicalKeys::new(),
            frame: InputFrame::default(),
            prev_buttons: 0,
            active: false,
            focus: Focus::Key(ru_focus),
            cursor: None,
            cursor_target: None,
            shift: false,
            auto_cap: true,
            last_space_at: None,
            await_lift: false,
            pages: Vec::new(),
            page: 0,
            pending: None,
            preview: Vec::new(),
            stroke: None,
            last_word: None,
            current_word: String::new(),
            square_hold_start: None,
            square_armed: false,
            closed_at: 0,
            editable_lost_since: None,
            lmb_prev: btn_down(VK_LBUTTON),
            dpad_rep: [None; 4],
            last_activity_ms: 0,
            status_override: None,
            last_paint: None,
            dirty: true,
            pages_dirty: true,
            last_tick: None,
            last_dt_ms: 8.0,
            last_stroke_commit: None,
            last_key_poll: None,
            validated_fg: 0,
            commits: Vec::new(),
            log_enabled: true,
            test_editable: None,
            ui: UiStrings::new(UiLang::Ru),
            auto_cap_enabled: true,
            custom_quick_replies: None,
            adapt_path: None,
            click_probe: None,
        };
        app.rebuild_pages();
        app
    }

    /// Apply options from the extension config (`<data_dir>\swipe\config.json`).
    pub fn apply_options(&mut self, opts: AppOptions) {
        self.ui = UiStrings::new(opts.ui_lang);
        self.auto_cap_enabled = opts.auto_cap;
        self.custom_quick_replies = opts.quick_replies.filter(|v| !v.is_empty());
        self.adapt_path = opts.adapt_path;
        if !self.active {
            self.auto_cap = self.auto_cap_enabled;
        }
        self.rebuild_pages();
        self.dirty = true;
    }

    pub fn ui(&self) -> UiStrings {
        self.ui
    }

    fn editable_now(&self) -> bool {
        match self.test_editable {
            Some(v) => v,
            None => self.probe.editable(),
        }
    }

    pub fn lexicon_sizes(&self) -> (usize, usize) {
        (self.decoder.lex.ru.len(), self.decoder.lex.en.len())
    }

    fn log(&self, msg: &str) {
        if self.log_enabled {
            eprintln!("swipe-keypad: {msg}");
        }
    }

    pub fn geo(&self) -> &Geometry {
        &self.geos[self.layout]
    }

    fn lang_tag(&self) -> &'static str {
        if self.letter_layout == LAYOUT_RU {
            "ru"
        } else {
            "en"
        }
    }

    pub fn is_active(&self) -> bool {
        self.active
    }

    /// True while a □ hold is being timed (closed) or the overlay is open:
    /// the host loop should poll faster to keep activation latency low.
    pub fn wants_fast_poll(&self) -> bool {
        self.active || self.square_hold_start.is_some()
    }

    pub fn layout_name(&self) -> &str {
        self.geo().name.as_str()
    }

    /// Privacy-safe snapshot for the error reporter. Deliberately excludes
    /// typed text, candidates, quick replies and any window/process details.
    pub fn reporter_fields(&self) -> Vec<(&'static str, String)> {
        vec![
            ("active_extension", "swipe-keypad".into()),
            ("extension_status", if self.active { "active" } else { "idle" }.into()),
            ("layout", self.geo().name.clone()),
            ("overlay_visible", (self.active as u8).to_string()),
            ("stroke_active", (self.stroke.is_some() as u8).to_string()),
            ("editable", (self.editable_now() as u8).to_string()),
            ("probe_source", self.probe.source().to_string()),
            ("capture_granted", (self.frame.capture_granted() as u8).to_string()),
            ("input_allowed", (self.frame.input_allowed() as u8).to_string()),
            ("connected", (self.frame.connected() as u8).to_string()),
            ("full_mode", (self.frame.full() as u8).to_string()),
            ("queue_len", self.pages.len().to_string()),
            ("watchdog_state", "ok".into()),
        ]
    }

    /// (capture_input, overlay_visible, status_code) for the host control block.
    pub fn control(&self) -> (bool, bool, u32) {
        let mut status = 0u32;
        if self.active {
            status |= 1;
            if self.pending.is_some() {
                status |= 0x100;
            }
            if self.stroke.is_some() {
                status |= 0x200;
            }
            if self.injector.had_failure() {
                status |= 0x1000;
            }
            if self.editable_now() {
                status |= 0x2000;
            }
        }
        (self.active, self.active, status)
    }

    pub fn probe_source(&self) -> &'static str {
        self.probe.source()
    }

    pub fn probe_legacy(&self) -> bool {
        self.probe.legacy()
    }

    pub fn pump_messages(&mut self) {
        self.overlay.pump_messages();
        // The OS can invalidate the layered window at any time (lock/unlock,
        // DWM reset, display settings). Schedule a real backbuffer repaint even
        // if no key/touch event arrived in the meantime.
        if self.active && self.overlay.take_repaint_request() {
            self.dirty = true;
        }
    }

    // ------------------------------------------------------------------
    // Main tick
    // ------------------------------------------------------------------

    pub fn tick(&mut self, frame: InputFrame, now_inst: Instant) {
        self.tick_at(frame, now_ms(), now_inst);
    }

    /// Testable tick with explicit monotonic time in milliseconds.
    pub fn tick_at(&mut self, frame: InputFrame, now: u64, now_inst: Instant) {
        self.frame = frame;
        self.probe.pump(now_inst);
        let dt_ms = self
            .last_tick
            .map(|t| now_inst.saturating_duration_since(t).as_millis().min(100) as f32)
            .unwrap_or(8.0);
        self.last_tick = Some(now_inst);
        self.last_dt_ms = dt_ms;
        // Expire status override.
        if let Some((_, until, _)) = &self.status_override {
            if now >= *until {
                self.status_override = None;
                self.dirty = true;
            }
        }
        if self.active {
            self.tick_active(now, now_inst);
            self.prev_buttons = self.frame.buttons;
        } else {
            self.tick_closed(now, now_inst);
            self.prev_buttons = self.frame.buttons;
        }
        if self.pages_dirty {
            self.rebuild_pages();
        }
        // Repaint only when something changed, coalesced to <= 30 fps. An idle
        // open overlay no longer burns GDI paints every 33 ms.
        if self.active && self.dirty {
            let due = self
                .last_paint
                .map(|t| now_inst.saturating_duration_since(t) >= Duration::from_millis(33))
                .unwrap_or(true);
            if due {
                self.paint();
                self.last_paint = Some(now_inst);
                self.dirty = false;
            }
        }
        let _ = dt_ms;
    }

    fn set_status(&mut self, text: &str, duration_ms: u64, error: bool, now: u64) {
        self.status_override = Some((text.to_string(), now.saturating_add(duration_ms), error));
        self.dirty = true;
    }

    // ------------------------------------------------------------------
    // Closed state: hold □ / × / LMB reopen
    // ------------------------------------------------------------------

    fn can_open(&self) -> bool {
        self.frame_open_ok() && self.editable_now()
    }

    /// Frame/capture permissions needed to show the overlay at all.
    fn frame_open_ok(&self) -> bool {
        let f = &self.frame;
        f.connected() && f.capture_granted() && f.input_allowed() && !f.guard_blocked()
    }

    fn partner_activity(&self) -> bool {
        let f = &self.frame;
        let partner_buttons = BTN_CROSS
            | BTN_CIRCLE
            | BTN_TRIANGLE
            | BTN_DPAD_UP
            | BTN_DPAD_RIGHT
            | BTN_DPAD_DOWN
            | BTN_DPAD_LEFT
            | BTN_L1
            | BTN_R1
            | BTN_L2_DIGITAL
            | BTN_R2_DIGITAL
            | BTN_CREATE
            | BTN_OPTIONS
            | BTN_L3
            | BTN_R3
            | BTN_PS
            | BTN_TOUCH_CLICK
            | BTN_MUTE;
        if f.buttons & partner_buttons != 0 {
            return true;
        }
        let stick = |v: u8| (v as i32 - 128).abs() > 38;
        if stick(f.lx) || stick(f.ly) || stick(f.rx) || stick(f.ry) {
            return true;
        }
        f.touch[0].active || f.touch[1].active
    }

    fn tick_closed(&mut self, now: u64, now_inst: Instant) {
        let f = self.frame;
        let can = self.can_open();
        // Track LMB edges for reopen-on-click-on-editable-element.
        let lmb = btn_down(VK_LBUTTON);
        let lmb_edge = lmb && !self.lmb_prev;
        self.lmb_prev = lmb;
        let cross_edge = f.btn(BTN_CROSS) && (self.prev_buttons & BTN_CROSS) == 0;
        let square = f.btn(BTN_SQUARE);
        if !can || self.partner_activity() {
            self.square_hold_start = None;
        } else if square {
            match self.square_hold_start {
                None => {
                    self.square_hold_start = Some(now);
                    self.log("□ удерживается при активном поле — ожидание 450 мс");
                }
                Some(t) if now.saturating_sub(t) >= SQUARE_HOLD_MS => {
                    self.square_hold_start = None;
                    self.open(now, true);
                    return;
                }
                _ => {}
            }
        } else {
            self.square_hold_start = None;
        }
        if self.active {
            return;
        }
        let cooldown_ok = now.saturating_sub(self.closed_at) >= REOPEN_COOLDOWN_MS;
        // Reopen via × (gamepad) after the cooldown.
        if can && cooldown_ok && cross_edge {
            self.open(now, false);
            self.log("повторный вызов: ×");
            return;
        }
        // LMB reopen: only a click on a real editable element confirmed by the
        // UIA point probe (`ElementFromPoint` + the same editable-control
        // inspection as the focus probe). Unavailable/timeout/negative verdict
        // or a changed foreground window never reopen the overlay.
        let frame_ok = self.frame_open_ok();
        if lmb_edge {
            self.click_probe = None;
            if frame_ok && cooldown_ok {
                if let Some((x, y)) = cursor_pos() {
                    if self.probe.request_click_probe(x, y, now_inst) {
                        self.click_probe = Some(ClickProbe { fg: self.probe.foreground() as isize, at: now });
                        self.log("ЛКМ: проверка элемента под курсором через UIA");
                    } else {
                        self.log("ЛКМ: UIA-проверка недоступна — повторный вызов отклонён");
                    }
                }
            }
        }
        if let Some(cp) = self.click_probe {
            let verdict = self.probe.take_click_result(now_inst);
            let fresh = now.saturating_sub(cp.at) <= CLICK_PROBE_TIMEOUT_MS;
            let same_fg = self.probe.foreground() as isize == cp.fg;
            if verdict.is_some() || !fresh || !same_fg || !frame_ok {
                self.click_probe = None;
                if click_reopens(frame_ok, cooldown_ok, same_fg, fresh, verdict) && !self.active {
                    self.open(now, false);
                    self.log("повторный вызов: ЛКМ по редактируемому элементу");
                }
            }
        }
    }

    fn open(&mut self, now: u64, by_square: bool) {
        if self.active {
            return;
        }
        // Always reopen on the letter layout (never leave the user stranded on
        // the symbol page from a previous session).
        if self.layout == LAYOUT_SYM {
            let old_cx = match self.focus {
                Focus::Key(k) => self.geos[LAYOUT_SYM].keys.get(k).map(|k| k.cx()),
                Focus::Strip(_) => None,
            };
            self.layout = self.letter_layout;
            let geo = &self.geos[self.layout];
            self.focus = Focus::Key(geo.nearest_in_row(0, old_cx.unwrap_or(5.0)));
        }
        self.active = true;
        self.square_armed = by_square;
        self.square_hold_start = None;
        self.click_probe = None;
        self.cursor = None;
        self.cursor_target = None;
        self.stroke = None;
        self.preview.clear();
        self.pending = None;
        self.editable_lost_since = None;
        self.shift = false;
        self.auto_cap = self.auto_cap_enabled;
        self.last_space_at = None;
        self.await_lift = false;
        // A freshly opened overlay starts a fresh text context: next-word
        // suggestions and quick replies from a previous field must not leak.
        self.last_word = None;
        self.current_word.clear();
        self.dpad_rep = [None; 4];
        self.page = 0;
        self.last_key_poll = None;
        self.validated_fg = self.probe.foreground() as isize;
        self.pages_dirty = true;
        self.rebuild_pages();
        // Keys already held when opening must not count as fresh presses, and
        // a physical keyboard key held right now must not close the overlay.
        self.keys.latch(now as u32);
        self.lmb_prev = btn_down(VK_LBUTTON);
        self.overlay.show();
        self.last_paint = None;
        self.dirty = true;
        self.last_activity_ms = now;
        self.log(&format!(
            "оверлей открыт ({}), раскладка {}, поле: {}",
            if by_square { "удержание □" } else { "×/ЛКМ" },
            self.geo().name,
            self.probe.source()
        ));
    }

    fn close(&mut self, now: u64, reason: &str) {
        if !self.active {
            return;
        }
        self.overlay.hide();
        self.active = false;
        self.square_armed = false;
        self.square_hold_start = None;
        self.cursor = None;
        self.cursor_target = None;
        self.stroke = None;
        self.preview.clear();
        self.pending = None;
        self.editable_lost_since = None;
        self.closed_at = now;
        self.click_probe = None;
        self.dpad_rep = [None; 4];
        self.await_lift = false;
        self.last_space_at = None;
        self.shift = false;
        self.last_word = None;
        self.current_word.clear();
        self.log(&format!("оверлей закрыт: {reason}"));
    }

    // ------------------------------------------------------------------
    // Active state
    // ------------------------------------------------------------------

    /// Final gate before any text injection: the foreground window must still
    /// be the one validated by the focus probe and that window must still look
    /// editable. This closes the TOCTOU window between probe and SendInput.
    fn inject_target_ok(&mut self, now: u64) -> bool {
        if let Some(v) = self.test_editable {
            return v;
        }
        let fg = self.probe.foreground();
        let cur = unsafe { GetForegroundWindow() };
        let ok = self.probe.editable() && !fg.is_null() && fg == cur;
        if !ok {
            let msg = self.ui.status_focus_lost();
            self.set_status(msg, 2200, true, now);
            self.log("ввод отменён: активное окно изменилось или поле больше не редактируется");
            self.close(now, "фокус ввода изменился перед вставкой");
        }
        ok
    }

    fn tick_active(&mut self, now: u64, now_inst: Instant) {
        let f = self.frame;
        // Hard stops: guard/UIPI/mode change, or field focus lost.
        if f.guard_blocked() || !f.input_allowed() || !f.capture_granted() {
            self.close(now, "захват ввода больше не разрешён (guard/режим)");
            return;
        }
        // A real foreground-window change closes immediately; the 350 ms grace
        // period is only for transient probe blips on the same window.
        if self.test_editable.is_none() {
            let fg = self.probe.foreground() as isize;
            if fg != self.validated_fg {
                self.close(now, "фокус переместился в другое окно");
                return;
            }
        }
        if !self.editable_now() {
            match self.editable_lost_since {
                None => self.editable_lost_since = Some(now),
                Some(t) if now.saturating_sub(t) >= FOCUS_LOST_CLOSE_MS => {
                    self.close(now, "поле ввода потеряло фокус");
                    return;
                }
                _ => {}
            }
        } else {
            self.editable_lost_since = None;
        }
        // Physical keyboard/mouse typing closes the overlay without swallowing
        // the key. Polling 87 virtual keys at ~30 Hz is enough and cuts the
        // per-tick Win32 overhead by an order of magnitude.
        // Unit tests drive tick_at() with a synthetic clock and set
        // test_editable; real keyboard/mouse polling would make them depend on
        // whatever the developer is typing/clicking during the test run.
        let key_poll_due = self.test_editable.is_none()
            && self
                .last_key_poll
                .map(|t| now_inst.saturating_duration_since(t) >= Duration::from_millis(30))
                .unwrap_or(true);
        if key_poll_due {
            self.last_key_poll = Some(now_inst);
            if let Some(vk) = self.keys.poll(now as u32) {
                self.log(&format!("физическая клавиатура/мышь (VK 0x{vk:02X}) — закрытие"));
                self.close(now, "ввод с физической клавиатуры/мыши");
                return;
            }
        }
        // Geometry may change inside this tick (layout switches).
        let buttons = f.buttons;
        let prev = self.prev_buttons;
        let edge = |bit: u32| (buttons & bit) != 0 && (prev & bit) == 0;
        let released = |bit: u32| (buttons & bit) == 0 && (prev & bit) != 0;

        // △ closes.
        if edge(BTN_TRIANGLE) {
            self.close(now, "△");
            return;
        }
        // □ swipe-hold arming.
        if edge(BTN_SQUARE) && !self.square_armed {
            self.square_armed = true;
            self.stroke = None;
            self.preview.clear();
            self.last_activity_ms = now;
            self.log("□ нажата — режим свайпа активен");
        }
        // ○: cancel pending swipe, otherwise backspace.
        if edge(BTN_CIRCLE) {
            if self.pending.is_some() {
                self.pending = None;
                self.page = 0;
                self.pages_dirty = true;
                let msg = self.ui.status_swipe_cancelled();
                self.set_status(msg, 1200, false, now);
            } else {
                self.do_backspace(now);
            }
        }
        // L1 / R1: candidates while pending, otherwise suggestion pages.
        if edge(BTN_L1) {
            self.cycle_lr(-1, now);
        }
        if edge(BTN_R1) {
            self.cycle_lr(1, now);
        }
        // × / touchpad click: activate focused or hovered item.
        if edge(BTN_CROSS) || edge(BTN_TOUCH_CLICK) {
            self.activate(now);
            if !self.active {
                return;
            }
        }
        // D-pad hops with auto-repeat.
        self.handle_dpad(now);
        // Left stick virtual cursor.
        self.handle_stick(now);
        // Touchpad swipe (only while □ is held).
        self.handle_touch(now);
        // □ release commits the pending/active swipe.
        if released(BTN_SQUARE) && self.square_armed {
            self.square_armed = false;
            if self.stroke.is_some() {
                self.finalize_stroke(now);
            }
            if self.pending.is_some() {
                self.commit_selected(now);
            } else {
                self.log("□ отпущена без свайпа — оверлей остаётся открытым");
            }
        }
        if self.stroke.is_some() && !f.btn(BTN_SQUARE) {
            // Defensive: finger still down after □ was released (e.g. state loss).
            self.square_armed = false;
            if self.stroke.is_some() {
                self.finalize_stroke(now);
            }
        }
    }

    fn cycle_lr(&mut self, dir: i32, now: u64) {
        if self.pending.is_some() {
            let mut info = (0usize, 0usize, String::new());
            if let Some(p) = &mut self.pending {
                // Only the first four candidates are visible in the strip.
                let n = p.candidates.len().min(4);
                if n > 1 {
                    p.selected = ((p.selected as i32 + dir).rem_euclid(n as i32)) as usize;
                }
                info = (
                    p.selected,
                    n,
                    p.candidates.get(p.selected).map(|c| c.word.clone()).unwrap_or_default(),
                );
            }
            if info.1 > 1 {
                self.dirty = true;
                self.last_activity_ms = now;
                let word = info.2.clone();
                self.log(&format!("кандидат {}/{}: {word}", info.0 + 1, info.1));
            }
            return;
        }
        if self.pages.len() > 1 && self.stroke.is_none() {
            let n = self.pages.len() as i32;
            self.page = ((self.page as i32 + dir).rem_euclid(n)) as usize;
            let kind = self.pages[self.page].kind;
            self.dirty = true;
            self.last_activity_ms = now;
            self.log(&format!("страница подсказок {}: {kind}", self.page + 1));
        }
    }

    fn handle_dpad(&mut self, now: u64) {
        let dirs: [(u32, HopDir); 4] = [
            (BTN_DPAD_UP, HopDir::Up),
            (BTN_DPAD_DOWN, HopDir::Down),
            (BTN_DPAD_LEFT, HopDir::Left),
            (BTN_DPAD_RIGHT, HopDir::Right),
        ];
        for (i, (bit, dir)) in dirs.iter().enumerate() {
            let down = self.frame.btn(*bit);
            if down {
                let fire = match self.dpad_rep[i] {
                    None => {
                        self.dpad_rep[i] = Some((now, now));
                        true
                    }
                    Some((since, last)) => {
                        if now.saturating_sub(since) >= 350 && now.saturating_sub(last) >= 115 {
                            self.dpad_rep[i] = Some((since, now));
                            true
                        } else {
                            false
                        }
                    }
                };
                if fire {
                    // D-pad switches back from cursor to hop focus.
                    if self.cursor.is_some() {
                        self.cursor = None;
                        self.cursor_target = None;
                        self.dirty = true;
                    }
                    self.hop_focus(*dir);
                    self.last_activity_ms = now;
                }
            } else {
                self.dpad_rep[i] = None;
            }
        }
    }

    fn hop_focus(&mut self, dir: HopDir) {
        let geo = self.geo();
        let new_focus = match self.focus {
            Focus::Key(k) => {
                if dir == HopDir::Up && geo.keys[k].row == 0 {
                    // Jump from the top letter row into the suggestion strip.
                    let cx = geo.keys[k].cx();
                    let slot = self.slot_for_x(cx);
                    Focus::Strip(slot)
                } else if let Some(nk) = geo.hop(k, dir) {
                    Focus::Key(nk)
                } else {
                    Focus::Key(k)
                }
            }
            Focus::Strip(slot) => match dir {
                HopDir::Left => Focus::Strip(slot.saturating_sub(1)),
                HopDir::Right => Focus::Strip((slot + 1).min(3)),
                HopDir::Up => Focus::Strip(slot),
                HopDir::Down => {
                    let cx = self.canonical_x_for_slot(slot);
                    let k = geo.nearest_in_row(0, cx);
                    Focus::Key(k)
                }
            },
        };
        if new_focus != self.focus {
            self.focus = new_focus;
            self.dirty = true;
        }
    }

    fn slot_for_x(&self, cx: f32) -> usize {
        let kbd_w = self.overlay.kbd_width() as f32;
        let px = self.overlay.pad() as f32 + cx / NORM_W * kbd_w;
        let mut best = 0;
        let mut best_d = f32::MAX;
        for s in 0..4 {
            let r = self.overlay.strip_rect(s);
            let c = (r.0 + r.2) as f32 * 0.5;
            let d = (c - px).abs();
            if d < best_d {
                best_d = d;
                best = s;
            }
        }
        best
    }

    fn canonical_x_for_slot(&self, slot: usize) -> f32 {
        let r = self.overlay.strip_rect(slot);
        let kbd_w = self.overlay.kbd_width() as f32;
        let px = (r.0 + r.2) as f32 * 0.5;
        ((px - self.overlay.pad() as f32) / kbd_w * NORM_W).clamp(0.0, NORM_W)
    }

    fn handle_stick(&mut self, now: u64) {
        let _ = now;
        let dx = self.frame.lx as i32 - 128;
        let dy = self.frame.ly as i32 - 128;
        if dx.abs() <= STICK_DEADZONE && dy.abs() <= STICK_DEADZONE {
            return;
        }
        let geo = self.geo();
        let (mut cx, mut cy) = match self.cursor {
            Some(c) => c,
            None => {
                // Start at the centre of the focused control.
                let r = self.overlay.focus_rect(geo, self.focus);
                let c = ((r.0 + r.2) / 2, (r.1 + r.3) / 2);
                self.log("левая ручка: виртуальный курсор активирован");
                c
            }
        };
        let dt = (self.last_dt_ms / 1000.0).clamp(0.001, 0.05);
        let norm = |v: i32| -> f32 {
            let a = v.abs() - STICK_DEADZONE;
            if a <= 0 {
                0.0
            } else {
                (a as f32 / (127.0 - STICK_DEADZONE as f32)).clamp(0.0, 1.0) * v.signum() as f32
            }
        };
        let step = CURSOR_SPEED_PX_PER_SEC * dt;
        cx = (cx as f32 + norm(dx) * step).round() as i32;
        cy = (cy as f32 + norm(dy) * step).round() as i32;
        cx = cx.clamp(0, self.overlay.width() - 1);
        cy = cy.clamp(0, self.overlay.height() - 1);
        if let Some((ox, oy)) = self.cursor {
            if (ox, oy) != (cx, cy) {
                self.dirty = true;
            }
        } else {
            self.dirty = true;
        }
        self.cursor = Some((cx, cy));
        let hit = self.overlay.hit_test(self.geo(), cx, cy);
        if hit != self.cursor_target {
            self.cursor_target = hit;
            self.dirty = true;
        }
    }

    // ------------------------------------------------------------------
    // Touchpad swipe
    // ------------------------------------------------------------------

    fn primary_touch(&self, prefer_id: Option<u8>) -> Option<Touch> {
        let t0 = self.frame.touch[0];
        let t1 = self.frame.touch[1];
        if let Some(id) = prefer_id {
            if t0.active && t0.id == id {
                return Some(t0);
            }
            if t1.active && t1.id == id {
                return Some(t1);
            }
            return None;
        }
        if t0.active {
            Some(t0)
        } else if t1.active {
            Some(t1)
        } else {
            None
        }
    }

    fn handle_touch(&mut self, now: u64) {
        // After a timeout-finalized stroke, ignore the same resting finger
        // until every touch point lifts (no phantom 0 ms stroke).
        if self.await_lift {
            if self.primary_touch(None).is_some() {
                return;
            }
            self.await_lift = false;
        }
        // Swipe typing is only meaningful on a letter layout; on the symbol
        // page the old fallback could decode real words against empty geometry.
        if self.layout == LAYOUT_SYM {
            return;
        }
        let square_held = self.frame.btn(BTN_SQUARE) && self.square_armed;
        if !square_held {
            // Swipe typing requires holding □; ignore touches otherwise.
            return;
        }
        let stroke_id = self.stroke.as_ref().map(|s| s.touch_id);
        let touch = self.primary_touch(stroke_id);
        match (&self.stroke, touch) {
            (None, Some(t)) => {
                // New stroke begins.
                let p = (t.x as f32, t.y as f32);
                self.stroke = Some(Stroke {
                    touch_id: t.id,
                    points_px: vec![p],
                    start_ms: now,
                    last_sample: p,
                });
                // A new stroke supersedes the previous pending candidate. If it
                // turns out too short or undecodable, the stale candidate must
                // not survive to be committed on □ release.
                self.pending = None;
                self.preview.clear();
                self.pages_dirty = true;
                // Allow the first live preview as soon as min_duration_ms is
                // reached instead of waiting for the previous stroke's timer.
                self.last_stroke_commit = None;
                self.last_activity_ms = now;
                self.log(&format!("свайп начат: ({}, {})", t.x, t.y));
                self.dirty = true;
            }
            (Some(stroke), Some(t)) => {
                let p = (t.x as f32, t.y as f32);
                let d = ((p.0 - stroke.last_sample.0).powi(2) + (p.1 - stroke.last_sample.1).powi(2)).sqrt();
                if d >= TOUCH_SAMPLE_GAP_PX {
                    let s = self.stroke.as_mut().unwrap();
                    s.points_px.push(p);
                    s.last_sample = p;
                    self.dirty = true;
                }
                let dur = now.saturating_sub(self.stroke.as_ref().unwrap().start_ms);
                if dur > self.model.decoder.max_duration_ms as u64 {
                    // Overlong stroke: finish it (keeps the last good path) and
                    // wait for the finger to lift before accepting another one.
                    self.await_lift = true;
                    self.finalize_stroke(now);
                    return;
                }
                let last_preview = self
                    .last_stroke_commit
                    .map(|t| now.saturating_sub(t))
                    .unwrap_or(u64::MAX);
                if dur >= self.model.decoder.min_duration_ms as u64
                    && last_preview >= self.model.decoder.preview_interval_ms as u64
                {
                    self.last_stroke_commit = Some(now);
                    let pts = self.stroke.as_ref().map(|s| s.points_px.clone()).unwrap_or_default();
                    if self.path_len_px(&pts) >= self.model.decoder.min_path_px {
                        let cands = self.decode_px(&pts);
                        if cands != self.preview {
                            self.preview = cands;
                            self.pages_dirty = true;
                            self.dirty = true;
                        }
                    }
                }
            }
            (Some(_), None) => {
                // Finger lifted: the candidate stays, the session continues.
                self.finalize_stroke(now);
            }
            (None, None) => {}
        }
    }

    fn path_len_px(&self, pts: &[(f32, f32)]) -> f32 {
        let mut len = 0.0f32;
        for w in pts.windows(2) {
            len += ((w[1].0 - w[0].0).powi(2) + (w[1].1 - w[0].1).powi(2)).sqrt();
        }
        len
    }

    fn decode_px(&self, pts_px: &[(f32, f32)]) -> Vec<Candidate> {
        let geo = self.geo();
        let can: Vec<(f32, f32)> = pts_px
            .iter()
            .map(|&(x, y)| geo.pad_to_canonical(x, y))
            .collect();
        let lang = self.lang_tag();
        let context = self
            .last_word
            .as_deref()
            .filter(|w| word_matches_lang(w, lang));
        self.decoder.decode_with_context(&can, lang, geo, context)
    }

    fn finalize_stroke(&mut self, now: u64) {
        let Some(stroke) = self.stroke.take() else { return };
        if self.layout == LAYOUT_SYM {
            self.preview.clear();
            self.pages_dirty = true;
            self.dirty = true;
            return;
        }
        let pts = stroke.points_px;
        let dur = now.saturating_sub(stroke.start_ms);
        let len = self.path_len_px(&pts);
        let too_short = len < self.model.decoder.min_path_px
            || dur < self.model.decoder.min_duration_ms as u64;
        self.preview.clear();
        self.last_stroke_commit = None;
        if too_short {
            // A rejected short stroke clears the previous pending candidate,
            // exactly like an undecodable stroke below: releasing □ afterwards
            // must not commit an older word the user already tried to replace.
            self.pending = None;
            self.log(&format!(
                "свайп слишком короткий ({} px, {} мс) — игнорируется",
                len.round() as i32,
                dur
            ));
            let msg = self.ui.status_too_short();
            self.set_status(msg, 1400, false, now);
            self.pages_dirty = true;
            self.dirty = true;
            return;
        }
        let cands = self.decode_px(&pts);
        if cands.is_empty() {
            self.pending = None;
            let msg = self.ui.status_not_recognized();
            self.set_status(msg, 1400, false, now);
            self.log("свайп: кандидатов нет");
        } else {
            let top: Vec<String> = cands.iter().take(3).map(|c| format!("{} ({:.2})", c.word, c.score)).collect();
            self.log(&format!("свайп распознан: {}", top.join(", ")));
            self.pending = Some(PendingSwipe { points_px: pts, candidates: cands, selected: 0 });
            self.page = 0;
            let msg = self.ui.status_candidates_help();
            self.set_status(msg, 8000, false, now);
        }
        self.pages_dirty = true;
        self.dirty = true;
        self.last_activity_ms = now;
    }

    // ------------------------------------------------------------------
    // Text actions
    // ------------------------------------------------------------------

    fn note_injected_text(&mut self, s: &str) {
        let mut boundary = false;
        for ch in s.chars() {
            if ch.is_alphabetic() {
                // The previous trailing separator is no longer at the end of
                // the text once a letter is typed after it; smart punctuation
                // must not backspace over this manual letter.
                self.last_space_at = None;
                for lc in ch.to_lowercase() {
                    self.current_word.push(lc);
                }
                self.auto_cap = false;
            } else if ch == '\'' || ch == '-' || ch == '’' {
                // keep the word going (don't care / чей-то)
                self.last_space_at = None;
            } else if is_sentence_end(ch) || ch == '\n' {
                // Sentence terminator resets context and arms auto-capitalization.
                self.last_word = None;
                self.current_word.clear();
                self.auto_cap = self.auto_cap_enabled;
                self.last_space_at = None;
                boundary = true;
            } else {
                if !self.current_word.is_empty() {
                    self.last_word = Some(std::mem::take(&mut self.current_word));
                    boundary = true;
                }
                if !ch.is_whitespace() {
                    self.auto_cap = false;
                    self.last_space_at = None;
                }
                // Comma/semicolon/colon keep the sentence going (lowercase next).
                if matches!(ch, ',' | ';' | ':') {
                    self.auto_cap = false;
                }
            }
        }
        if boundary || !self.current_word.is_empty() {
            // Manual letters change the typed prefix: rebuild suggestion pages
            // so prefix completions appear while the user types.
            self.pages_dirty = true;
        }
    }

    fn check_inject(&mut self, now: u64) {
        if self.injector.had_failure() {
            let code = self.injector.last_error();
            let msg = self.ui.status_inject_failed(code);
            self.set_status(&msg, 3500, true, now);
            self.log(&format!("SendInput ошибка, код {code}"));
            self.injector.clear_failure();
        }
    }

    /// Commit a decoded candidate / suggestion word: inject the word and a
    /// trailing space. Sentence punctuation is respected; manual Shift and
    /// automatic sentence capitalization are consumed only when injection
    /// actually succeeds. Returns whether the whole text was delivered.
    fn commit_word(&mut self, word: &str, now: u64) -> bool {
        let cap = self.shift || self.auto_cap;
        let mut typed = case_text(word, cap);
        // English standalone pronoun "i" is always written as "I".
        if self.lang_tag() == "en" && typed == "i" {
            typed = "I".to_string();
        }
        let ends_sentence = typed.chars().last().map(is_sentence_end).unwrap_or(false);
        let ends_punct = typed.chars().last().map(is_smart_punct).unwrap_or(false);
        let separator = !ends_punct;
        // Manual prefix completion: if the user already typed letters, inject
        // only the missing suffix (never duplicate the prefix). A different
        // word commits after a separating space. This also guarantees spaces
        // between manual and swipe/predicted input.
        let cw = self.current_word.clone();
        let suffix: Option<String> = if !cw.is_empty() {
            let prefix: Vec<char> = cw.chars().collect();
            let norm_word: Vec<char> = norm_key(word).chars().collect();
            if norm_word.starts_with(&prefix) {
                let full: Vec<char> = typed.chars().collect();
                let skip = prefix.len().min(full.len());
                Some(full[skip..].iter().collect())
            } else {
                None
            }
        } else {
            None
        };
        let mut ok = true;
        if let Some(rest) = suffix {
            if !rest.is_empty() {
                ok = self.injector.type_str(&rest);
            }
        } else {
            if !cw.is_empty() && ok {
                ok = self.injector.type_char(' ');
            }
            if ok {
                ok = self.injector.type_str(&typed);
            }
        }
        if ok && separator {
            ok = self.injector.type_char(' ');
        }
        self.check_inject(now);
        if ok {
            self.shift = false;
            if ends_sentence {
                self.auto_cap = self.auto_cap_enabled;
                self.last_word = None;
            } else if ends_punct {
                self.auto_cap = false;
                self.last_word = None;
            } else {
                self.auto_cap = false;
                let lw = word.chars().flat_map(|c| c.to_lowercase()).collect::<String>();
                self.last_word = Some(lw);
            }
            self.last_space_at = if separator { Some(now) } else { None };
            self.current_word.clear();
            self.commits.push(typed.clone());
            self.log(&format!("вставлено слово: {typed}"));
        }
        self.pages_dirty = true;
        self.dirty = true;
        self.last_activity_ms = now;
        self.page = 0;
        ok
    }

    /// Commit a whole quick-reply phrase. A manually typed unfinished word is
    /// separated by a space first, and the phrase always gets a trailing
    /// separator unless it already ends in smart punctuation. Context and
    /// caps are updated only when the whole injection succeeded.
    fn commit_phrase(&mut self, phrase: &str, now: u64) -> bool {
        let cap = self.shift || self.auto_cap;
        let typed = case_text(phrase, cap);
        let ends_sentence = typed.chars().last().map(is_sentence_end).unwrap_or(false);
        let ends_punct = typed.chars().last().map(is_smart_punct).unwrap_or(false);
        let separator = !ends_punct;
        let mut ok = true;
        if !self.current_word.is_empty() {
            ok = self.injector.type_char(' ');
        }
        if ok {
            ok = self.injector.type_str(&typed);
        }
        if ok && separator {
            ok = self.injector.type_char(' ');
        }
        self.check_inject(now);
        if ok {
            if ends_sentence || ends_punct {
                self.last_word = None;
            } else {
                let words: Vec<String> = typed
                    .split(|c: char| !c.is_alphabetic())
                    .filter(|w| !w.is_empty())
                    .map(|w| w.to_lowercase())
                    .collect();
                self.last_word = words.last().cloned();
            }
            self.auto_cap = ends_sentence && self.auto_cap_enabled;
            self.last_space_at = if separator { Some(now) } else { None };
            self.current_word.clear();
            self.commits.push(typed.clone());
            self.log(&format!("быстрый ответ: {typed}"));
        }
        self.shift = false;
        self.page = 0;
        self.pages_dirty = true;
        self.dirty = true;
        self.last_activity_ms = now;
        ok
    }

    fn commit_selected(&mut self, now: u64) {
        let Some(pending) = self.pending.take() else { return };
        let Some(cand) = pending.candidates.get(pending.selected) else {
            self.pages_dirty = true;
            return;
        };
        let aligned = cand.aligned;
        if !self.inject_target_ok(now) {
            self.pages_dirty = true;
            return;
        }
        let word = cand.word.clone();
        let geo = self.geos[self.layout].clone();
        let can: Vec<(f32, f32)> = pending
            .points_px
            .iter()
            .map(|&(x, y)| geo.pad_to_canonical(x, y))
            .collect();
        let lang = self.lang_tag();
        let ok = self.commit_word(&word, now);
        if ok {
            // Online offset adaptation only for gestures that were already in
            // the natural 1:1 frame. For affine-fitted matches the residual is
            // explained by the fit scale; feeding it back would poison the map.
            if !aligned {
                self.decoder.adapt(&can, lang, &geo, &word);
                self.persist_adaptation();
            }
            let msg = self.ui.status_inserted(&word);
            self.set_status(&msg, 1500, false, now);
        }
    }

    /// Persist the decoder's online adaptation after it changed (only when a
    /// data dir / adaptation path is configured; unit tests use `None`).
    fn persist_adaptation(&self) {
        let Some(path) = &self.adapt_path else { return };
        if let Err(e) =
            crate::config::save_adaptation(path, &self.decoder.adapt_ru, &self.decoder.adapt_en)
        {
            if self.log_enabled {
                eprintln!("swipe-keypad: не удалось сохранить адаптацию: {e}");
            }
        }
    }

    fn do_backspace(&mut self, now: u64) {
        if !self.inject_target_ok(now) {
            return;
        }
        let ok = self.injector.backspace();
        self.keys.ignore_vk(VK_BACK, now as u32, 240);
        self.check_inject(now);
        if ok {
            self.current_word.pop();
            self.last_space_at = None;
            self.auto_cap = false;
            self.pages_dirty = true;
        }
        self.shift = false;
        self.dirty = true;
        self.last_activity_ms = now;
    }

    /// Insert `. , ! ? ; :` with smart spacing: if our own trailing separator
    /// is present, replace it with "punct + space" instead of "word .next".
    fn inject_punctuation(&mut self, ch: char, now: u64) {
        if !self.inject_target_ok(now) {
            return;
        }
        let replace_space = self
            .last_space_at
            .map(|t| now.saturating_sub(t) <= 10_000)
            .unwrap_or(false);
        let mut ok = true;
        if replace_space {
            ok = self.injector.backspace();
            self.keys.ignore_vk(VK_BACK, now as u32, 240);
        }
        if ok {
            ok = self.injector.type_char(ch) && self.injector.type_char(' ');
        }
        self.check_inject(now);
        if ok {
            self.shift = false;
            self.auto_cap = is_sentence_end(ch) && self.auto_cap_enabled;
            self.last_word = None;
            self.current_word.clear();
            self.last_space_at = None;
            self.commits.push(format!("{ch} "));
            self.log(&format!("вставлена пунктуация: {ch}"));
        }
        self.pages_dirty = true;
        self.dirty = true;
        self.page = 0;
        self.last_activity_ms = now;
    }

    fn switch_layout(&mut self, new_layout: usize, focus_label: Option<&str>, now: u64) {
        if new_layout == self.layout && focus_label.is_none() {
            return;
        }
        let old_cx = match self.focus {
            Focus::Key(k) => self.geo().keys.get(k).map(|k| k.cx()),
            Focus::Strip(_) => None,
        };
        self.layout = new_layout;
        if new_layout != LAYOUT_SYM {
            self.letter_layout = new_layout;
        }
        // Switching language/layout invalidates any pending swipe: its stored
        // points belong to the old language and must not be committed or
        // adapted under the new one. Context suggestions from the old language
        // are dropped as well; Shift does not leak into the new layout.
        self.pending = None;
        self.stroke = None;
        self.preview.clear();
        self.last_stroke_commit = None;
        self.last_word = None;
        self.current_word.clear();
        self.shift = false;
        self.await_lift = false;
        let geo = &self.geos[self.layout];
        let new_focus = if let Some(label) = focus_label {
            geo.find(label)
                .or_else(|| old_cx.map(|cx| geo.nearest_in_row(0, cx)))
                .unwrap_or(0)
        } else {
            geo.nearest_in_row(0, old_cx.unwrap_or(5.0))
        };
        self.focus = Focus::Key(new_focus);
        self.pages_dirty = true;
        self.rebuild_pages();
        self.last_activity_ms = now;
        self.log(&format!("раскладка: {}", self.geos[self.layout].name));
    }

    fn activate(&mut self, now: u64) {
        if !self.inject_target_ok(now) {
            return;
        }
        // With the virtual cursor active only the hovered control may fire; an
        // empty gap must not fall back to the stale D-pad focus.
        let target = if self.cursor.is_some() {
            self.cursor_target
        } else {
            Some(self.focus)
        };
        let Some(target) = target else { return };
        self.last_activity_ms = now;
        match target {
            Focus::Strip(slot) => {
                let item = self
                    .pages
                    .get(self.page)
                    .and_then(|p| p.items.get(slot))
                    .cloned();
                let kind = self.pages.get(self.page).map(|p| p.kind).unwrap_or("replies");
                let Some(item) = item else { return };
                if self.pending.is_some() {
                    if let Some(p) = &mut self.pending {
                        let idx = p.candidates.iter().position(|c| c.word == item).unwrap_or(0);
                        p.selected = idx;
                    }
                    self.commit_selected(now);
                } else if kind == "words" {
                    self.commit_word(&item, now);
                } else {
                    // Quick reply: whole phrase with automatic leading and
                    // trailing separators (punctuation-aware).
                    self.commit_phrase(&item, now);
                }
            }
            Focus::Key(idx) => {
                let Some(label) = self.geo().keys.get(idx).map(|k| k.label.clone()) else { return };
                self.activate_key(&label, now);
            }
        }
    }

    fn activate_key(&mut self, label: &str, now: u64) {
        match label {
            K_SHIFT => {
                self.shift = !self.shift;
                self.dirty = true;
                self.log(&format!("Shift: {}", if self.shift { "вкл" } else { "выкл" }));
            }
            K_BACK => self.do_backspace(now),
            K_ENTER => {
                let ok = self.injector.enter();
                self.keys.ignore_vk(VK_RETURN, now as u32, 240);
                self.check_inject(now);
                if ok {
                    self.auto_cap = self.auto_cap_enabled;
                    self.last_space_at = None;
                    self.last_word = None;
                    self.commits.push("\n".into());
                    self.log("вставлен Enter — закрытие");
                    self.close(now, "клавиша Ввод");
                }
                self.last_activity_ms = now;
            }
            K_SPACE => {
                let double = self
                    .last_space_at
                    .map(|t| now.saturating_sub(t) <= 1500)
                    .unwrap_or(false);
                let ok = if double {
                    // Classic double-space -> ". ".
                    let mut ok = self.injector.backspace();
                    self.keys.ignore_vk(VK_BACK, now as u32, 240);
                    if ok {
                        ok = self.injector.type_char('.') && self.injector.type_char(' ');
                    }
                    ok
                } else {
                    self.injector.type_char(' ')
                };
                self.check_inject(now);
                if ok {
                    if double {
                        self.auto_cap = self.auto_cap_enabled;
                        self.last_word = None;
                        self.current_word.clear();
                        self.last_space_at = None;
                        self.commits.push(". ".into());
                    } else {
                        self.note_injected_text(" ");
                        self.last_space_at = Some(now);
                    }
                }
                self.shift = false;
                self.pages_dirty = true;
                self.dirty = true;
                self.page = 0;
                self.last_activity_ms = now;
            }
            K_PERIOD => self.inject_punctuation('.', now),
            K_COMMA => self.inject_punctuation(',', now),
            K_123 => self.switch_layout(LAYOUT_SYM, None, now),
            K_LETTERS => self.switch_layout(self.letter_layout, None, now),
            K_LANG => {
                let next = LAYOUT_RU + (1 - self.letter_layout);
                self.switch_layout(next, Some(K_LANG), now);
            }
            other => {
                // Single printable character key.
                if let Some(ch) = other.chars().next() {
                    if is_smart_punct(ch) {
                        self.inject_punctuation(ch, now);
                        return;
                    }
                    let cap = self.shift || self.auto_cap;
                    let typed = if cap {
                        ch.to_uppercase().next().unwrap_or(ch)
                    } else {
                        ch
                    };
                    let ok = self.injector.type_char(typed);
                    self.check_inject(now);
                    if ok {
                        self.shift = false;
                        let mut buf = [0u8; 4];
                        self.note_injected_text(typed.encode_utf8(&mut buf));
                    }
                    self.dirty = true;
                }
            }
        }
    }

    // ------------------------------------------------------------------
    // Suggestions
    // ------------------------------------------------------------------

    fn rebuild_pages(&mut self) {
        let mut pages: Vec<Page> = Vec::new();
        // Candidates: pending swipe first, live preview while the finger is down.
        let cands: Vec<String> = if let Some(p) = &self.pending {
            p.candidates.iter().take(4).map(|c| c.word.clone()).collect()
        } else if self.stroke.is_some() && self.square_armed {
            self.preview.iter().take(4).map(|c| c.word.clone()).collect()
        } else {
            Vec::new()
        };
        if !cands.is_empty() {
            pages.push(Page { kind: "candidates", items: cands });
        }
        // Prediction strip:
        // 1) manual letters typed via keys/D-pad -> lexicon prefix completions
        //    (rebuilt on every letter/backspace);
        // 2) when there is no manual prefix (or the prefix has no dictionary
        //    completions): next-word prediction from the corpus word-bigram
        //    model (curated conversational transitions first, then corpus
        //    bigrams) for the previous committed word;
        // 3) fallback defaults only when nothing is known.
        // The context word must match the active layout language (EN context
        // never leaks Russian chips after a manual RU/EN switch and vice versa).
        let lang = self.lang_tag();
        let context_word = self
            .last_word
            .as_deref()
            .filter(|w| word_matches_lang(w, lang));
        let mut words: Vec<String> = Vec::new();
        if !self.current_word.is_empty() && self.layout != LAYOUT_SYM {
            for w in self.decoder.lex.complete_prefix(lang, &self.current_word, 4) {
                if !words.iter().any(|x| x == &w) && word_matches_lang(&w, lang) {
                    words.push(w);
                }
            }
        }
        // A manual prefix without completions must not drop the bigram context
        // of the previous word and fall through to generic default chips.
        if words.is_empty() {
            if let Some(lw) = context_word {
                if let Some(list) = self.model.next_words.get(lw) {
                    for w in list {
                        if words.len() < 4 && !words.iter().any(|x| x == w) && word_matches_lang(w, lang) {
                            words.push(w.clone());
                        }
                    }
                }
                for w in self.decoder.lex.predict_next(lang, lw, 8) {
                    if words.len() >= 4 {
                        break;
                    }
                    if !words.iter().any(|x| x == &w) && word_matches_lang(&w, lang) {
                        words.push(w);
                    }
                }
            }
        }
        if words.is_empty() {
            let def = match lang {
                "ru" => &self.model.default_suggestions.ru,
                _ => &self.model.default_suggestions.en,
            };
            for w in def.iter().take(4) {
                words.push(w.clone());
            }
        }
        if !words.is_empty() {
            pages.push(Page { kind: "words", items: words });
        }
        // Quick replies: a non-empty custom `quick_replies` list from
        // config.json wins; otherwise context-specific after the last word,
        // else a language-appropriate default (EN must never show RU chips).
        let replies: Vec<String> = if let Some(custom) = &self.custom_quick_replies {
            custom.clone()
        } else {
            let default_replies = match self.lang_tag() {
                "ru" => &self.model.quick_replies.default,
                _ => {
                    if self.model.quick_replies.en_default.is_empty() {
                        &self.model.quick_replies.default
                    } else {
                        &self.model.quick_replies.en_default
                    }
                }
            };
            context_word
                .and_then(|lw| self.model.quick_replies.after.get(lw))
                .filter(|v| !v.is_empty())
                .cloned()
                .unwrap_or_else(|| default_replies.clone())
        };
        for chunk in replies.chunks(4) {
            pages.push(Page { kind: "replies", items: chunk.to_vec() });
        }
        if pages.is_empty() {
            pages.push(Page { kind: "replies", items: Vec::new() });
        }
        self.pages = pages;
        if self.pending.is_some() || self.stroke.is_some() {
            self.page = 0;
        } else if self.page >= self.pages.len() {
            self.page = 0;
        }
        self.pages_dirty = false;
        self.dirty = true;
    }

    fn strip_items(&self) -> [String; 4] {
        let mut out: [String; 4] = Default::default();
        if let Some(p) = self.pages.get(self.page) {
            for (i, it) in p.items.iter().take(4).enumerate() {
                out[i] = it.clone();
            }
        }
        out
    }

    fn paint(&mut self) {
        let geo = &self.geos[self.layout];
        let strip = self.strip_items();
        let page_kind = self.pages.get(self.page).map(|p| p.kind).unwrap_or("replies");
        let selected_candidate = if page_kind == "candidates" {
            if let Some(p) = &self.pending {
                Some(p.selected)
            } else if self.stroke.is_some() && self.square_armed {
                Some(0)
            } else {
                None
            }
        } else {
            None
        };
        let trail_canon: Vec<(f32, f32)> = if self.square_armed {
            self.stroke
                .as_ref()
                .map(|s| {
                    s.points_px
                        .iter()
                        .map(|&(x, y)| geo.pad_to_canonical(x, y))
                        .collect()
                })
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        let hover = if self.cursor.is_some() { self.cursor_target } else { None };
        let ui = self.ui;
        let (status, error): (String, bool) = if let Some((text, _, err)) = &self.status_override {
            (text.clone(), *err)
        } else if self.stroke.is_some() {
            (ui.status_swiping().to_string(), false)
        } else if self.pending.is_some() {
            (ui.status_candidates().to_string(), false)
        } else if self.square_armed {
            (ui.status_draw_hint().to_string(), false)
        } else {
            let kind_txt = match page_kind {
                "replies" => ui.page_replies(),
                _ => ui.page_words(),
            };
            (kind_txt.to_string(), false)
        };
        let view = View {
            geo,
            strip: &strip,
            page: self.page,
            pages: self.pages.len(),
            focus: Some(self.focus),
            hover,
            cursor: self.cursor,
            trail: &trail_canon,
            selected_candidate,
            status: &status,
            error,
            shift: self.shift || self.auto_cap,
            page_kind,
            ui: &ui,
        };
        self.overlay.paint(&view);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::inject::Injector;
    use crate::lexicon::Lexicon;
    use std::time::Duration;

    fn build_app() -> App {
        let model: Model = serde_json::from_str(include_str!("../data/model.json")).unwrap();
        let ru = Geometry::build("ru", &model.keyboard.ru, &model.keyboard);
        let en = Geometry::build("en", &model.keyboard.en, &model.keyboard);
        let sym = Geometry::build("sym", &model.keyboard.sym, &model.keyboard);
        let lex_path = concat!(env!("CARGO_MANIFEST_DIR"), "/data/lexicon.bin");
        let lex = Lexicon::from_bytes(&std::fs::read(lex_path).unwrap()).unwrap();
        let dec = Decoder::new(lex, model.heatmap.clone(), model.decoder.points as usize, &ru, &en);
        let ov = Overlay::new(model.transparency_percent).unwrap();
        let mut app = App::new(model, [ru, en, sym], dec, ov, Injector::dry_run(), FocusProbe::new());
        app.log_enabled = false;
        app.test_editable = Some(true);
        app
    }

    fn frame() -> InputFrame {
        InputFrame {
            flags: IN_CONNECTED | IN_FULL | IN_CAPTURE_GRANTED | IN_INPUT_ALLOWED,
            lx: 128,
            ly: 128,
            rx: 128,
            ry: 128,
            ..InputFrame::default()
        }
    }

    struct Clock {
        t0: Instant,
        t: u64,
    }
    impl Clock {
        fn new() -> Self {
            Self { t0: Instant::now(), t: 0 }
        }
        fn step(&mut self, ms: u64) -> (u64, Instant) {
            self.t += ms;
            (self.t, self.t0 + Duration::from_millis(self.t))
        }
    }

    fn tick(app: &mut App, c: &mut Clock, f: InputFrame, ms: u64) {
        let (t, inst) = c.step(ms);
        app.tick_at(f, t, inst);
    }

    /// Open the overlay with a real □ hold (450 ms).
    fn open_by_square(app: &mut App, c: &mut Clock) {
        let mut f = frame();
        f.buttons = BTN_SQUARE;
        tick(app, c, f, 16);
        for _ in 0..32 {
            tick(app, c, f, 16);
        }
        assert!(app.active, "overlay must open after holding □ for 450 ms");
    }

    fn synth_px_tf(app: &App, layout: usize, word: &str, scale: f32, dx: f32, dy: f32) -> Vec<(u16, u16)> {
        let geo = &app.geos[layout];
        let centers: Vec<(f32, f32)> = word.chars().map(|c| *geo.char_centers.get(&c).unwrap()).collect();
        let mut path: Vec<(f32, f32)> = Vec::new();
        for (i, c) in centers.iter().enumerate() {
            if i > 0 {
                let prev = centers[i - 1];
                for s in 1..4 {
                    let k = s as f32 / 4.0;
                    path.push((prev.0 + (c.0 - prev.0) * k, prev.1 + (c.1 - prev.1) * k));
                }
            }
            path.push(*c);
        }
        path.iter()
            .map(|&(x, y)| {
                let x = x * scale + dx;
                let y = y * scale + dy;
                (
                    (x / NORM_W * 1920.0).round().clamp(0.0, 1919.0) as u16,
                    (y / geo.height * 1080.0).round().clamp(0.0, 1079.0) as u16,
                )
            })
            .collect()
    }

    fn synth_px(app: &App, layout: usize, word: &str) -> Vec<(u16, u16)> {
        synth_px_tf(app, layout, word, 1.0, 0.0, 0.0)
    }

    /// Draw a full swipe on the touchpad while □ is held, then lift the finger.
    fn swipe_and_lift_in(app: &mut App, c: &mut Clock, f: &mut InputFrame, layout: usize, word: &str) {
        let pts = synth_px(app, layout, word);
        for &(x, y) in &pts {
            f.touch[0] = Touch { active: true, id: 3, x, y };
            tick(app, c, *f, 15);
        }
        // Finger lifts: the session continues, candidates stay.
        f.touch[0] = Touch { active: false, id: 3, x: 0, y: 0 };
        tick(app, c, *f, 15);
    }

    fn swipe_and_lift(app: &mut App, c: &mut Clock, f: &mut InputFrame, word: &str) {
        swipe_and_lift_in(app, c, f, LAYOUT_RU, word)
    }

    /// Arm □, draw a word in the app's current layout, release □ (commits it).
    fn swipe_commit_here(app: &mut App, c: &mut Clock, f: &mut InputFrame, word: &str) {
        let layout = app.layout;
        f.buttons = BTN_SQUARE;
        tick(app, c, *f, 16);
        swipe_and_lift_in(app, c, f, layout, word);
        f.buttons = 0;
        tick(app, c, *f, 16);
    }

    #[test]
    fn hold_square_opens_and_close_reopen_rules() {
        let mut app = build_app();
        let mut c = Clock::new();
        let mut f = frame();
        // 300 ms hold: not yet.
        f.buttons = BTN_SQUARE;
        for _ in 0..18 {
            tick(&mut app, &mut c, f, 16);
        }
        assert!(!app.active, "must not open before 450 ms");
        // Cross 450 ms: open with capture requested.
        for _ in 0..12 {
            tick(&mut app, &mut c, f, 16);
        }
        assert!(app.active);
        assert!(app.square_armed);
        let (cap, vis, st) = app.control();
        assert!(cap && vis && st & 1 != 0);
        // Release □ with no swipe: overlay stays open, capture stays.
        f.buttons = 0;
        tick(&mut app, &mut c, f, 20);
        assert!(app.active && app.control().0);
        // △ closes and clears capture.
        f.buttons = BTN_TRIANGLE;
        tick(&mut app, &mut c, f, 20);
        assert!(!app.active);
        assert_eq!(app.control(), (false, false, 0));
        f.buttons = 0;
        tick(&mut app, &mut c, f, 20);
        let closed_at = app.closed_at;
        // × inside the 600 ms cooldown does not reopen.
        f.buttons = BTN_CROSS;
        tick(&mut app, &mut c, f, 200);
        assert!(!app.active, "cooldown must block immediate reopen");
        f.buttons = 0;
        tick(&mut app, &mut c, f, 20);
        // After the cooldown × reopens (without □).
        assert!(app.closed_at == closed_at);
        // Advance beyond 600 ms since close.
        f.buttons = 0;
        tick(&mut app, &mut c, f, 450);
        f.buttons = BTN_CROSS;
        tick(&mut app, &mut c, f, 16);
        assert!(app.active, "× must reopen after cooldown");
        assert!(!app.square_armed, "opened by ×: swipe needs a fresh □ hold");
        f.buttons = 0;
        tick(&mut app, &mut c, f, 20);
        // Close again via △.
        f.buttons = BTN_TRIANGLE;
        tick(&mut app, &mut c, f, 20);
        assert!(!app.active);
        f.buttons = 0;
        tick(&mut app, &mut c, f, 700);
        // Partner button/stick/touch cancels the □ hold timer.
        f.buttons = BTN_SQUARE;
        for _ in 0..20 {
            tick(&mut app, &mut c, f, 16); // ~320 ms
        }
        f.buttons = BTN_SQUARE | BTN_CIRCLE;
        tick(&mut app, &mut c, f, 16); // cancels
        assert!(!app.active);
        f.buttons = BTN_SQUARE;
        for _ in 0..20 {
            tick(&mut app, &mut c, f, 16); // restarted: ~320 ms
        }
        assert!(!app.active, "hold timer must restart after partner activity");
        for _ in 0..12 {
            tick(&mut app, &mut c, f, 16); // total ~512 ms
        }
        assert!(app.active);
        // Stick activity also cancels: close, wait, hold with stick deflected.
        f.buttons = 0;
        tick(&mut app, &mut c, f, 20);
        f.buttons = BTN_TRIANGLE;
        tick(&mut app, &mut c, f, 20);
        f.buttons = 0;
        tick(&mut app, &mut c, f, 700);
        let mut g = f;
        g.buttons = BTN_SQUARE;
        g.lx = 200;
        for _ in 0..40 {
            tick(&mut app, &mut c, g, 16);
        }
        assert!(!app.active, "stick deflection must cancel the □ hold");
        // Not editable → never opens.
        app.test_editable = Some(false);
        g.lx = 128;
        for _ in 0..40 {
            tick(&mut app, &mut c, g, 16);
        }
        assert!(!app.active, "no editable field → no overlay");
    }

    #[test]
    fn swipe_hold_lift_keeps_session_and_square_release_commits() {
        let mut app = build_app();
        let mut c = Clock::new();
        let mut f = frame();
        open_by_square(&mut app, &mut c);
        f.buttons = BTN_SQUARE; // keep □ held for the swipe
        swipe_and_lift(&mut app, &mut c, &mut f, "привет");
        // Finger lifted: session continues, nothing injected yet.
        assert!(app.active);
        assert!(app.injector.record.is_empty(), "must not inject before □ release");
        let p = app.pending.as_ref().expect("pending swipe after lift");
        let words: Vec<&str> = p.candidates.iter().map(|c| c.word.as_str()).collect();
        assert_eq!(words[0], "привет", "candidates: {words:?}");
        assert!(words.len() >= 3, "top-3 candidates expected: {words:?}");
        assert_eq!(app.pages[0].kind, "candidates");
        assert_eq!(app.pages[0].items[0], "привет");
        // Second swipe in the same □ hold is possible (lift continued the session):
        // it replaces the pending candidates.
        swipe_and_lift(&mut app, &mut c, &mut f, "спасибо");
        assert_eq!(app.pending.as_ref().unwrap().candidates[0].word, "спасибо");
        // Release □ → commits the selected candidate + space.
        f.buttons = 0;
        f.touch[0].active = false;
        tick(&mut app, &mut c, f, 16);
        assert!(app.active, "overlay stays open after committing a word");
        assert!(app.pending.is_none());
        // First word of a session is auto-capitalized.
        assert_eq!(app.injector.record.join(""), "Спасибо ");
        assert_eq!(app.commits, vec!["Спасибо".to_string()]);
        assert_eq!(app.last_word.as_deref(), Some("спасибо"));
        // Suggestions switched to contextual next words.
        assert_eq!(app.pages[0].kind, "words");
        assert_eq!(app.pages[0].items[0], "большое");
    }

    #[test]
    fn candidate_cycling_cancel_backspace_and_enter() {
        let mut app = build_app();
        let mut c = Clock::new();
        let mut f = frame();
        open_by_square(&mut app, &mut c);
        f.buttons = BTN_SQUARE; // keep □ held for the swipe
        swipe_and_lift(&mut app, &mut c, &mut f, "дела");
        let p = app.pending.as_ref().unwrap();
        assert_eq!(p.candidates[0].word, "дела");
        let second = p.candidates[1].word.clone();
        // R1 cycles the selected candidate while □ is still held.
        f.buttons = BTN_SQUARE | BTN_R1;
        tick(&mut app, &mut c, f, 16);
        assert_eq!(app.pending.as_ref().unwrap().selected, 1);
        f.buttons = BTN_SQUARE;
        tick(&mut app, &mut c, f, 16);
        assert!(app.active && app.pending.is_some());
        // Release □ → commits candidate #2.
        f.buttons = 0;
        tick(&mut app, &mut c, f, 16);
        let mut second_cap = second.clone();
        if let Some(first) = second_cap.chars().next() {
            let upper: String = first.to_uppercase().collect();
            second_cap.replace_range(0..first.len_utf8(), &upper);
        }
        assert_eq!(app.injector.record.join(""), format!("{second_cap} "));
        assert!(app.pending.is_none());
        // ○ without a pending swipe = backspace.
        f.buttons = BTN_CIRCLE;
        tick(&mut app, &mut c, f, 16);
        assert_eq!(app.injector.record.last().map(|s| s.as_str()), Some("<BS>"));
        f.buttons = 0;
        tick(&mut app, &mut c, f, 16);
        // Pending swipe: ○ cancels it instead of deleting text.
        f.buttons = BTN_SQUARE;
        tick(&mut app, &mut c, f, 16); // arm □ again
        swipe_and_lift(&mut app, &mut c, &mut f, "привет");
        assert!(app.pending.is_some());
        let rec_len = app.injector.record.len();
        f.buttons = BTN_SQUARE | BTN_CIRCLE;
        tick(&mut app, &mut c, f, 16);
        assert!(app.pending.is_none());
        assert_eq!(app.injector.record.len(), rec_len, "○ must cancel, not delete");
        assert!(app.active);
        f.buttons = BTN_SQUARE;
        tick(&mut app, &mut c, f, 16);
        // Enter key closes the overlay after injecting Enter.
        let enter = app.geos[app.layout].find(K_ENTER).unwrap();
        app.focus = Focus::Key(enter);
        f.buttons = BTN_SQUARE | BTN_CROSS;
        tick(&mut app, &mut c, f, 16);
        assert_eq!(app.injector.record.last().map(|s| s.as_str()), Some("<ENTER>"));
        assert!(!app.active, "Enter commits and closes the overlay");
    }

    #[test]
    fn dpad_hops_between_keys_and_strip() {
        let mut app = build_app();
        let mut c = Clock::new();
        let mut f = frame();
        open_by_square(&mut app, &mut c);
        f.buttons = 0;
        tick(&mut app, &mut c, f, 20); // release □, stay open
        let geo = app.geos[LAYOUT_RU].clone();
        let o = geo.find("о").unwrap();
        assert_eq!(app.focus, Focus::Key(o));
        // Left hop: о → р.
        f.buttons = BTN_DPAD_LEFT;
        tick(&mut app, &mut c, f, 16);
        let r = geo.find("р").unwrap();
        assert_eq!(app.focus, Focus::Key(r));
        // Holding left repeats after 350 ms (quick hops), then stops after release.
        for _ in 0..20 {
            tick(&mut app, &mut c, f, 16); // 320 ms
        }
        assert_eq!(app.focus, Focus::Key(r), "no repeat before 350 ms");
        for _ in 0..10 {
            tick(&mut app, &mut c, f, 16);
        }
        let p = geo.find("п").unwrap();
        let _ = p;
        // Two hops fired (р → п → а): the 350 ms delay + two 115 ms repeats.
        assert_eq!(app.focus, Focus::Key(geo.find("а").unwrap()), "auto-repeat must hop left twice");
        f.buttons = 0;
        tick(&mut app, &mut c, f, 16);
        // Up from the current key → nearest key in row 0.
        let cur = match app.focus {
            Focus::Key(k) => k,
            other => panic!("expected key focus, got {other:?}"),
        };
        f.buttons = BTN_DPAD_UP;
        tick(&mut app, &mut c, f, 16);
        let expected = geo.nearest_in_row(0, geo.keys[cur].cx());
        assert_eq!(app.focus, Focus::Key(expected));
        // Keep the old variable only for messaging expectations below.
        let _ = geo.find("п").unwrap();
        f.buttons = 0;
        tick(&mut app, &mut c, f, 16);
        // Up from row 0 → suggestion strip.
        f.buttons = BTN_DPAD_UP;
        tick(&mut app, &mut c, f, 16);
        let slot = match app.focus {
            Focus::Strip(s) => s,
            other => panic!("expected strip focus, got {other:?}"),
        };
        f.buttons = BTN_DPAD_RIGHT;
        tick(&mut app, &mut c, f, 16);
        assert_eq!(app.focus, Focus::Strip((slot + 1).min(3)));
        f.buttons = 0;
        tick(&mut app, &mut c, f, 16);
        // Down from strip → top row key, × activates it.
        f.buttons = BTN_DPAD_DOWN;
        tick(&mut app, &mut c, f, 16);
        let k = match app.focus {
            Focus::Key(k) => k,
            other => panic!("expected key focus, got {other:?}"),
        };
        let label = geo.keys[k].label.clone();
        f.buttons = 0;
        tick(&mut app, &mut c, f, 16);
        f.buttons = BTN_CROSS;
        tick(&mut app, &mut c, f, 16);
        // First character of a session is auto-capitalized.
        assert_eq!(app.injector.record.join(""), label.to_uppercase());
    }

    #[test]
    fn stick_cursor_activates_hovered_key_and_dpad_returns_to_hop_mode() {
        let mut app = build_app();
        let mut c = Clock::new();
        let mut f = frame();
        open_by_square(&mut app, &mut c);
        f.buttons = 0;
        tick(&mut app, &mut c, f, 16);
        let geo = app.geos[LAYOUT_RU].clone();
        let a = geo.find("а").unwrap();
        let r = app.overlay.key_rect(&geo, a);
        let center = ((r.0 + r.2) / 2, (r.1 + r.3) / 2);
        // Put the virtual cursor on "а" and nudge the stick right: still on "а".
        app.cursor = Some(center);
        f.lx = 128 + 50;
        tick(&mut app, &mut c, f, 16);
        let (cx, _) = app.cursor.expect("cursor active");
        assert!(cx > center.0, "cursor must move right with the stick");
        assert_eq!(app.cursor_target, Some(Focus::Key(a)));
        f.lx = 128;
        tick(&mut app, &mut c, f, 16);
        // × activates the hovered key, not the hop focus ("о").
        f.buttons = BTN_CROSS;
        tick(&mut app, &mut c, f, 16);
        assert_eq!(app.injector.record.join(""), "А");
        assert_eq!(app.current_word, "а");
        f.buttons = 0;
        tick(&mut app, &mut c, f, 16);
        // Any D-pad press returns to hop focus and hides the cursor.
        f.buttons = BTN_DPAD_RIGHT;
        tick(&mut app, &mut c, f, 16);
        assert!(app.cursor.is_none());
        assert!(matches!(app.focus, Focus::Key(_)));
        // Stick neutral does not start a cursor.
        f.buttons = 0;
        for _ in 0..5 {
            tick(&mut app, &mut c, f, 16);
        }
        assert!(app.cursor.is_none());
    }

    #[test]
    fn language_switch_shift_quick_replies_and_suggestions() {
        let mut app = build_app();
        let mut c = Clock::new();
        let mut f = frame();
        open_by_square(&mut app, &mut c);
        f.buttons = 0;
        tick(&mut app, &mut c, f, 16);
        // Default strip: words page then quick-reply pages.
        assert_eq!(app.pages[0].kind, "words");
        assert_eq!(app.pages[0].items[0], "привет");
        assert!(app.pages.iter().any(|p| p.kind == "replies"));
        // Language key: ru → en, focus stays on the language key.
        let t = c.t;
        app.activate_key(K_LANG, t);
        assert_eq!(app.layout, LAYOUT_EN);
        assert_eq!(app.lang_tag(), "en");
        let en_lang = app.geos[LAYOUT_EN].find(K_LANG).unwrap();
        assert_eq!(app.focus, Focus::Key(en_lang));
        app.rebuild_pages();
        assert_eq!(app.pages[0].items[0], "hello");
        // 123 → symbols, letters → back to en.
        app.activate_key(K_123, t);
        assert_eq!(app.layout, LAYOUT_SYM);
        app.activate_key(K_LETTERS, t);
        assert_eq!(app.layout, LAYOUT_EN);
        app.activate_key(K_LANG, t);
        assert_eq!(app.layout, LAYOUT_RU);
        // Shift + letter key: one-shot uppercase, then lowercase again.
        app.focus = Focus::Key(app.geos[LAYOUT_RU].find("а").unwrap());
        app.activate_key(K_SHIFT, t);
        assert!(app.shift);
        let a = app.geos[LAYOUT_RU].find("а").unwrap();
        app.focus = Focus::Key(a);
        // × edge activates focused key "а" with Shift → "А".
        f.buttons = BTN_CROSS;
        tick(&mut app, &mut c, f, 16);
        assert_eq!(app.injector.record.join(""), "А");
        assert!(!app.shift, "Shift is one-shot");
        f.buttons = 0;
        tick(&mut app, &mut c, f, 16);
        // R1 page → quick replies; × on slot 0 inserts the whole phrase.
        let words_page = app.page;
        f.buttons = BTN_R1;
        tick(&mut app, &mut c, f, 16);
        assert_ne!(app.page, words_page);
        assert_eq!(app.pages[app.page].kind, "replies");
        app.focus = Focus::Strip(0);
        let reply = app.pages[app.page].items[0].clone();
        f.buttons = 0;
        tick(&mut app, &mut c, f, 16);
        f.buttons = BTN_CROSS;
        tick(&mut app, &mut c, f, 16);
        // The unfinished manual letter is separated from the quick reply, and
        // quick replies are inserted with a trailing space.
        let expected = format!("А {reply} ");
        assert_eq!(app.injector.record.join(""), expected);
        // Contextual quick replies after "привет" (via last_word).
        app.last_word = Some("привет".into());
        app.pages_dirty = true;
        tick(&mut app, &mut c, f, 16);
        let replies: Vec<&Page> = app.pages.iter().filter(|p| p.kind == "replies").collect();
        assert_eq!(replies[0].items[0], "Привет!");
        assert!(app.pages[0].items.contains(&"как".to_string()));
    }

    #[test]
    fn focus_loss_guard_and_capture_loss_close_overlay() {
        let mut app = build_app();
        let mut c = Clock::new();
        let mut f = frame();
        open_by_square(&mut app, &mut c);
        f.buttons = 0;
        tick(&mut app, &mut c, f, 16);
        // Lost focus: closes after ~350 ms, not immediately.
        app.test_editable = Some(false);
        tick(&mut app, &mut c, f, 100);
        tick(&mut app, &mut c, f, 100);
        assert!(app.active, "closes only after the focus-lost grace period");
        tick(&mut app, &mut c, f, 260);
        assert!(!app.active);
        app.test_editable = Some(true);
        // Reopen with □ hold, then lose capture permission (e.g. guard).
        open_by_square(&mut app, &mut c);
        let mut g = frame();
        g.buttons = BTN_SQUARE;
        g.flags = IN_CONNECTED | IN_FULL | IN_GUARD_BLOCKED;
        tick(&mut app, &mut c, g, 16);
        assert!(!app.active, "guard block closes immediately");
        // Focus regained within the grace period keeps the overlay open.
        let mut f = frame();
        open_by_square(&mut app, &mut c);
        f.buttons = 0;
        tick(&mut app, &mut c, f, 16);
        app.test_editable = Some(false);
        tick(&mut app, &mut c, f, 100);
        app.test_editable = Some(true);
        tick(&mut app, &mut c, f, 100);
        tick(&mut app, &mut c, f, 300);
        assert!(app.active, "focus regained in time → stays open");
    }

    #[test]
    fn english_layout_swipe_end_to_end_and_english_quick_replies() {
        let mut app = build_app();
        let mut c = Clock::new();
        let mut f = frame();
        open_by_square(&mut app, &mut c);
        f.buttons = 0;
        tick(&mut app, &mut c, f, 20);
        // Switch RU → EN using the on-screen language key.
        let now = c.t + 10;
        app.activate_key(K_LANG, now);
        assert_eq!(app.layout, LAYOUT_EN);
        assert_eq!(app.lang_tag(), "en");
        assert_eq!(app.pages[0].items[0], "hello");
        // Arm □ again (fresh edge) and draw English words on the EN geometry.
        for word in ["hello", "thanks", "keyboard"] {
            f.buttons = BTN_SQUARE;
            tick(&mut app, &mut c, f, 16);
            swipe_and_lift_in(&mut app, &mut c, &mut f, LAYOUT_EN, word);
            let p = app.pending.as_ref().unwrap_or_else(|| panic!("pending for {word}"));
            let words: Vec<&str> = p.candidates.iter().map(|c| c.word.as_str()).collect();
            assert_eq!(words[0], word, "candidates for {word}: {words:?}");
            assert_eq!(app.pages[0].kind, "candidates");
            assert_eq!(app.pages[0].items[0], word);
            // Release □ → commits candidate + space.
            f.buttons = 0;
            tick(&mut app, &mut c, f, 16);
            assert!(app.pending.is_none());
            assert!(app.active, "overlay stays open after committing");
        }
        assert_eq!(app.injector.record.join(""), "Hello thanks keyboard ");
        assert_eq!(app.commits, vec!["Hello", "thanks", "keyboard"]);
        // Contextual next-word suggestions are English.
        app.last_word = Some("keyboard".into());
        app.pages_dirty = true;
        tick(&mut app, &mut c, f, 16);
        assert_eq!(app.pages[0].kind, "words");
        assert!(app.pages[0].items.iter().all(|w| w.is_ascii()), "{:?}", app.pages[0].items);
        // Quick reply pages must be English too when there is no contextual
        // entry for the last word.
        let replies: Vec<&String> = app
            .pages
            .iter()
            .filter(|p| p.kind == "replies")
            .flat_map(|p| p.items.iter())
            .collect();
        assert!(!replies.is_empty());
        assert!(
            replies.iter().all(|s| s.chars().all(|ch| !('А'..='я').contains(&ch) && !('А'..='Я').contains(&ch))),
            "English quick replies contain Cyrillic: {replies:?}"
        );
    }

    #[test]
    fn candidate_cycle_stays_within_visible_strip() {
        let mut app = build_app();
        let mut c = Clock::new();
        let mut f = frame();
        open_by_square(&mut app, &mut c);
        f.buttons = BTN_SQUARE;
        tick(&mut app, &mut c, f, 16);
        swipe_and_lift(&mut app, &mut c, &mut f, "дела");
        let n = app.pending.as_ref().unwrap().candidates.len().min(4);
        assert_eq!(app.pages[0].items.len(), n, "strip shows at most four candidates");
        let t = c.t;
        for i in 1..=8 {
            app.cycle_lr(1, t + i);
            let p = app.pending.as_ref().unwrap();
            assert!(p.selected < n, "selected {} outside visible {n}", p.selected);
        }
    }

    #[test]
    fn failed_injection_shows_error_and_does_not_adapt() {
        let mut app = build_app();
        app.injector = Injector::dry_run_failing(5);
        let mut c = Clock::new();
        let mut f = frame();
        open_by_square(&mut app, &mut c);
        f.buttons = BTN_SQUARE;
        tick(&mut app, &mut c, f, 16);
        swipe_and_lift(&mut app, &mut c, &mut f, "привет");
        assert_eq!(app.pending.as_ref().unwrap().candidates[0].word, "привет");
        f.buttons = 0;
        tick(&mut app, &mut c, f, 16);
        assert!(app.pending.is_none());
        assert!(app.commits.is_empty(), "failed injection must not be recorded as committed");
        let (status, _, err) = app.status_override.as_ref().expect("error status");
        assert!(status.contains("Не удалось ввести текст"), "status={status}");
        assert!(*err, "error flag must stay set (not overwritten by success)");
        assert_eq!(app.decoder.adaptation("ru").accepted, 0, "no adaptation on failed injection");
        assert!(app.active, "overlay remains open so the user can retry/close");
    }

    #[test]
    fn layout_switch_clears_pending_and_reopen_restores_letters() {
        let mut app = build_app();
        let mut c = Clock::new();
        let mut f = frame();
        open_by_square(&mut app, &mut c);
        f.buttons = BTN_SQUARE;
        tick(&mut app, &mut c, f, 16);
        swipe_and_lift(&mut app, &mut c, &mut f, "привет");
        assert!(app.pending.is_some());
        let t = c.t;
        // 123 clears the Russian pending swipe and switches to symbols.
        app.activate_key(K_123, t);
        assert_eq!(app.layout, LAYOUT_SYM);
        assert!(app.pending.is_none());
        assert!(app.preview.is_empty());
        assert_ne!(app.pages[0].kind, "candidates", "old swipe candidates must be gone");
        // Close while on symbols, then reopen: letters are restored.
        f.buttons = 0;
        tick(&mut app, &mut c, f, 20);
        f.buttons = BTN_TRIANGLE;
        tick(&mut app, &mut c, f, 16);
        assert!(!app.active);
        f.buttons = 0;
        tick(&mut app, &mut c, f, 700);
        open_by_square(&mut app, &mut c);
        assert_eq!(app.layout, LAYOUT_RU);
        assert_eq!(app.letter_layout, LAYOUT_RU);
    }

    #[test]
    fn auto_cap_and_smart_punctuation_rules() {
        let mut app = build_app();
        let mut c = Clock::new();
        let mut f = frame();
        open_by_square(&mut app, &mut c);
        f.buttons = BTN_SQUARE;
        tick(&mut app, &mut c, f, 16);
        swipe_and_lift(&mut app, &mut c, &mut f, "привет");
        f.buttons = 0;
        tick(&mut app, &mut c, f, 16);
        assert_eq!(app.injector.record.join(""), "Привет ", "auto-cap at session start");
        // Period replaces our trailing separator and arms auto-cap for the next word.
        let t = c.t + 10;
        app.activate_key(K_PERIOD, t);
        assert_eq!(app.injector.record.join(""), "Привет <BS>. ");
        assert!(app.auto_cap);
        // Next swiped word is capitalized after the sentence terminator.
        swipe_commit_here(&mut app, &mut c, &mut f, "как");
        assert_eq!(app.injector.record.join(""), "Привет <BS>. Как ");
        assert!(!app.auto_cap);
        // Comma also replaces the separator but keeps the next word lowercase.
        app.activate_key(K_COMMA, c.t + 20);
        assert_eq!(app.injector.record.join(""), "Привет <BS>. Как <BS>, ");
        assert!(!app.auto_cap);
        swipe_commit_here(&mut app, &mut c, &mut f, "дела");
        assert_eq!(app.injector.record.join(""), "Привет <BS>. Как <BS>, дела ");
        // Pressing Space right after the word's trailing separator is a
        // double-space -> replaces it with ". " and re-arms auto-cap.
        app.activate_key(K_SPACE, c.t + 30);
        assert_eq!(app.injector.record.join(""), "Привет <BS>. Как <BS>, дела <BS>. ");
        assert!(app.auto_cap);
        swipe_commit_here(&mut app, &mut c, &mut f, "завтра");
        assert_eq!(app.injector.record.join(""), "Привет <BS>. Как <BS>, дела <BS>. Завтра ");
    }

    #[test]
    fn english_pronoun_i_is_capitalized_and_shift_survives_failed_inject() {
        let mut app = build_app();
        let mut c = Clock::new();
        let mut f = frame();
        open_by_square(&mut app, &mut c);
        f.buttons = 0;
        tick(&mut app, &mut c, f, 16);
        let t = c.t + 5;
        app.activate_key(K_LANG, t);
        assert_eq!(app.lang_tag(), "en");
        assert!(app.commit_word("hello", t));
        assert!(app.commit_word("i", t + 1));
        assert_eq!(app.injector.record.join(""), "Hello I ");
        assert_eq!(app.last_word.as_deref(), Some("i"));
        // A failed injection must not silently consume one-shot Shift.
        app.injector = Injector::dry_run_failing(5);
        app.shift = true;
        assert!(!app.commit_word("test", t + 2));
        assert!(app.shift, "shift must be preserved when SendInput fails");
    }

    #[test]
    fn context_does_not_leak_between_fields_or_languages() {
        let mut app = build_app();
        let mut c = Clock::new();
        let mut f = frame();
        open_by_square(&mut app, &mut c);
        f.buttons = BTN_SQUARE;
        tick(&mut app, &mut c, f, 16);
        swipe_and_lift(&mut app, &mut c, &mut f, "привет");
        f.buttons = 0;
        tick(&mut app, &mut c, f, 16);
        assert_eq!(app.last_word.as_deref(), Some("привет"));
        assert_eq!(app.pages[0].items[0], "как", "contextual next word after привет");
        // Close and reopen another field: old next-word/quick-reply context is gone.
        f.buttons = BTN_TRIANGLE;
        tick(&mut app, &mut c, f, 16);
        f.buttons = 0;
        tick(&mut app, &mut c, f, 700);
        open_by_square(&mut app, &mut c);
        assert!(app.last_word.is_none());
        assert_eq!(app.pages[0].items[0], "привет", "default suggestions after reopen");
        let replies: Vec<&String> = app.pages.iter().filter(|p| p.kind == "replies").flat_map(|p| p.items.iter()).collect();
        assert!(replies.iter().any(|s| s.as_str() == "Ок"), "default RU replies: {replies:?}");
        assert!(!replies.iter().any(|s| s.as_str() == "Привет!"));
        // English context word + manual switch to RU must not show EN chips.
        f.buttons = 0;
        tick(&mut app, &mut c, f, 20);
        let t = c.t + 10;
        app.activate_key(K_LANG, t);
        assert_eq!(app.lang_tag(), "en");
        app.commit_word("hello", t + 1);
        assert_eq!(app.last_word.as_deref(), Some("hello"));
        app.activate_key(K_LANG, t + 2);
        assert_eq!(app.lang_tag(), "ru");
        assert!(app.last_word.is_none());
        for p in &app.pages {
            for item in &p.items {
                assert!(!item.is_ascii(), "EN chip leaked into RU layout: {}", item);
            }
        }
    }

    #[test]
    fn symbol_layout_ignores_swipes_and_reports_nothing() {
        let mut app = build_app();
        let mut c = Clock::new();
        let mut f = frame();
        open_by_square(&mut app, &mut c);
        f.buttons = 0;
        tick(&mut app, &mut c, f, 20);
        let t = c.t + 10;
        app.activate_key(K_123, t);
        assert_eq!(app.layout, LAYOUT_SYM);
        assert_eq!(app.pages[0].kind, "words");
        // Draw a valid EN word on the pad while on the symbol page.
        f.buttons = BTN_SQUARE;
        tick(&mut app, &mut c, f, 16);
        let before = app.injector.record.len();
        swipe_and_lift_in(&mut app, &mut c, &mut f, LAYOUT_EN, "hello");
        assert!(app.pending.is_none(), "symbol layout must not decode real words");
        assert!(app.stroke.is_none());
        f.buttons = 0;
        tick(&mut app, &mut c, f, 16);
        assert_eq!(app.injector.record.len(), before);
        assert!(app.active);
    }

    #[test]
    fn overlong_stroke_does_not_restart_with_finger_still_down() {
        let mut app = build_app();
        let mut c = Clock::new();
        let mut f = frame();
        open_by_square(&mut app, &mut c);
        f.buttons = BTN_SQUARE;
        tick(&mut app, &mut c, f, 16);
        let pts = synth_px(&app, LAYOUT_RU, "привет");
        let mut timed_out_at = None;
        for (i, &(x, y)) in pts.iter().enumerate() {
            f.touch[0] = Touch { active: true, id: 7, x, y };
            tick(&mut app, &mut c, f, 210);
            if app.stroke.is_none() && app.pending.is_some() {
                timed_out_at = Some(i);
                break;
            }
        }
        assert!(timed_out_at.is_some(), "stroke must auto-finalize after max_duration_ms");
        let first_word = app.pending.as_ref().unwrap().candidates[0].word.clone();
        assert_eq!(first_word, "привет");
        assert!(app.await_lift);
        // Finger keeps moving while still down: no phantom stroke, pending intact.
        for _ in 0..4 {
            f.touch[0] = Touch { active: true, id: 7, x: 1500, y: 800 };
            tick(&mut app, &mut c, f, 25);
            assert!(app.stroke.is_none(), "finger still down must not start a new stroke");
            assert_eq!(app.pending.as_ref().unwrap().candidates[0].word, "привет");
        }
        // Lift clears the guard; a new stroke can start normally.
        f.touch[0] = Touch { active: false, id: 7, x: 0, y: 0 };
        tick(&mut app, &mut c, f, 25);
        assert!(!app.await_lift);
        let pts2 = synth_px(&app, LAYOUT_RU, "дела");
        for &(x, y) in &pts2 {
            f.touch[0] = Touch { active: true, id: 8, x, y };
            tick(&mut app, &mut c, f, 15);
        }
        f.touch[0] = Touch { active: false, id: 8, x: 0, y: 0 };
        tick(&mut app, &mut c, f, 15);
        assert_eq!(app.pending.as_ref().unwrap().candidates[0].word, "дела");
    }

    #[test]
    fn affine_swipe_commit_does_not_poison_offset_adaptation() {
        let mut app = build_app();
        let mut c = Clock::new();
        let mut f = frame();
        open_by_square(&mut app, &mut c);
        f.buttons = 0;
        tick(&mut app, &mut c, f, 20);
        let t = c.t + 10;
        app.activate_key(K_LANG, t);
        assert_eq!(app.lang_tag(), "en");
        f.buttons = BTN_SQUARE;
        tick(&mut app, &mut c, f, 16);
        let pts = synth_px_tf(&app, LAYOUT_EN, "hello", 0.75, 0.9, 0.45);
        for &(x, y) in &pts {
            f.touch[0] = Touch { active: true, id: 3, x, y };
            tick(&mut app, &mut c, f, 15);
        }
        f.touch[0] = Touch { active: false, id: 3, x: 0, y: 0 };
        tick(&mut app, &mut c, f, 15);
        let p = app.pending.as_mut().expect("pending affine swipe");
        let idx = p
            .candidates
            .iter()
            .position(|c| c.word == "hello")
            .expect("hello candidate for affine swipe");
        assert!(p.candidates[idx].aligned, "scaled/shifted match must be flagged aligned");
        p.selected = idx;
        f.buttons = 0;
        tick(&mut app, &mut c, f, 16);
        assert_eq!(app.injector.record.join(""), "Hello ");
        assert_eq!(
            app.decoder.adaptation("en").accepted,
            0,
            "affine-fitted gesture must not train the 1:1 offset map"
        );
    }

    #[test]
    fn cursor_over_empty_gap_does_not_activate_hidden_focus() {
        let mut app = build_app();
        let mut c = Clock::new();
        let mut f = frame();
        open_by_square(&mut app, &mut c);
        f.buttons = 0;
        tick(&mut app, &mut c, f, 20);
        let geo = app.geos[app.layout].clone();
        let focus_label = match app.focus {
            Focus::Key(k) => geo.keys[k].label.clone(),
            Focus::Strip(_) => String::new(),
        };
        app.cursor = Some((1, 1));
        app.cursor_target = None;
        f.buttons = BTN_CROSS;
        tick(&mut app, &mut c, f, 16);
        assert!(
            app.injector.record.is_empty(),
            "cross over a gap must not fire the hidden focus ({focus_label})"
        );
        assert!(app.active);
    }

    #[test]
    fn gyro_motion_frame_is_received_and_does_not_disturb_swipe_typing() {
        let mut app = build_app();
        let mut c = Clock::new();
        let mut f = frame();
        f.flags |= IN_MOTION_VALID;
        f.gyro = [111, -222, 333];
        f.accel = [-444, 555, -666];
        f.sensor_timestamp = 123_456_789;
        tick(&mut app, &mut c, f, 16);
        assert!(app.frame.motion_valid());
        assert_eq!(app.frame.gyro, [111, -222, 333]);
        assert_eq!(app.frame.accel, [-444, 555, -666]);
        assert_eq!(app.frame.sensor_timestamp, 123_456_789);
        assert_eq!(
            app.frame.motion(),
            Some(([111, -222, 333], [-444, 555, -666], 123_456_789))
        );

        // Open the overlay and swipe a word while motion data keeps arriving:
        // gyro telemetry must not disturb capture, touchpad strokes or typing.
        open_by_square(&mut app, &mut c);
        assert!(app.active && app.control().0);
        f.buttons = BTN_SQUARE;
        tick(&mut app, &mut c, f, 16);
        swipe_and_lift(&mut app, &mut c, &mut f, "привет");
        f.buttons = 0;
        tick(&mut app, &mut c, f, 16);
        assert!(!app.injector.record.is_empty(), "swipe must still commit with motion present");
        assert!(app.frame.motion_valid());

        // A frame without IN_MOTION_VALID exposes no motion.
        f.flags &= !IN_MOTION_VALID;
        f.gyro = [0; 3];
        f.accel = [0; 3];
        f.sensor_timestamp = 0;
        tick(&mut app, &mut c, f, 16);
        assert!(!app.frame.motion_valid());
        assert_eq!(app.frame.motion(), None);

        // Close the overlay so this test does not leave a foreground window
        // behind for other parallel tests.
        f.buttons = BTN_TRIANGLE;
        tick(&mut app, &mut c, f, 16);
        assert!(!app.active);
        f.buttons = 0;
        tick(&mut app, &mut c, f, 16);
    }

    #[test]
    fn manual_prefix_typing_shows_completions_and_commits_only_the_suffix_with_space() {
        let mut app = build_app();
        let mut c = Clock::new();
        let mut f = frame();
        open_by_square(&mut app, &mut c);
        f.buttons = 0;
        tick(&mut app, &mut c, f, 16);
        let t = c.t + 10;
        for (i, ch) in ["п", "р", "и", "в"].iter().enumerate() {
            app.activate_key(ch, t + i as u64);
        }
        assert_eq!(app.injector.record.join(""), "Прив");
        assert!(app.pages_dirty, "typing a manual letter must rebuild predictions");
        app.rebuild_pages();
        assert_eq!(app.pages[0].kind, "words");
        assert_eq!(app.pages[0].items[0], "привет", "prefix completions: {:?}", app.pages[0].items);
        // Selecting the completion replaces only the missing suffix and adds a space.
        app.focus = Focus::Strip(0);
        app.activate(t + 90);
        assert_eq!(app.injector.record.join(""), "Привет ");
        assert_eq!(app.current_word, "");
        assert_eq!(app.last_word.as_deref(), Some("привет"));
        // The strip now shows contextual next words (curated + corpus bigrams).
        app.rebuild_pages();
        assert_eq!(app.pages[0].items[0], "как");
        assert!(app.commits.contains(&"привет".to_string()));

        // A manually typed fragment followed by a swipe that shares the prefix
        // also completes in place (no duplicated prefix, automatic trailing space).
        let t2 = c.t + 200;
        for (i, ch) in ["з", "а", "в", "т"].iter().enumerate() {
            app.activate_key(ch, t2 + i as u64);
        }
        app.rebuild_pages();
        assert_eq!(app.pages[0].kind, "words");
        assert_eq!(app.pages[0].items[0], "завтра", "prefix завт -> {:?}", app.pages[0].items);
        let before = app.injector.record.join("");
        assert!(app.commit_word("завтра", t2 + 50));
        assert_eq!(app.injector.record.join(""), before + "ра ");
        assert_eq!(app.last_word.as_deref(), Some("завтра"));
    }

    #[test]
    fn consecutive_swipes_always_insert_single_spaces_between_words() {
        let mut app = build_app();
        let mut c = Clock::new();
        let mut f = frame();
        open_by_square(&mut app, &mut c);
        f.buttons = BTN_SQUARE;
        tick(&mut app, &mut c, f, 16);
        swipe_and_lift(&mut app, &mut c, &mut f, "привет");
        f.buttons = 0;
        tick(&mut app, &mut c, f, 16);
        assert_eq!(app.injector.record.join(""), "Привет ");
        swipe_commit_here(&mut app, &mut c, &mut f, "дела");
        assert_eq!(app.injector.record.join(""), "Привет дела ");
        swipe_commit_here(&mut app, &mut c, &mut f, "спасибо");
        assert_eq!(app.injector.record.join(""), "Привет дела спасибо ");
        // Every committed word ends with a separator; no double spaces appear.
        assert!(!app.injector.record.join("").contains("  "));
        // A manually typed unrelated fragment is separated before the swipe word.
        let t = c.t + 100;
        app.activate_key("о", t);
        app.activate_key("к", t + 5);
        let before = app.injector.record.join("");
        assert!(app.commit_word("завтра", t + 20));
        assert_eq!(app.injector.record.join(""), before + " завтра ");
    }

    #[test]
    fn corpus_bigram_predicts_next_word_after_context_without_curated_entry() {
        let mut app = build_app();
        let mut c = Clock::new();
        let mut f = frame();
        open_by_square(&mut app, &mut c);
        f.buttons = 0;
        tick(&mut app, &mut c, f, 16);
        let t = c.t + 10;
        app.activate_key(K_LANG, t);
        assert_eq!(app.lang_tag(), "en");
        assert!(app.commit_word("of", t + 10));
        app.rebuild_pages();
        assert_eq!(app.pages[0].kind, "words");
        assert_eq!(app.pages[0].items[0], "the", "of -> the from word-bigram model: {:?}", app.pages[0].items);
        // Deleting / typing updates predictions immediately.
        app.activate_key(K_BACK, t + 30);
        app.activate_key("h", t + 40);
        app.activate_key("e", t + 50);
        app.activate_key("l", t + 60);
        app.rebuild_pages();
        assert_eq!(app.pages[0].kind, "words");
        assert!(app.pages[0].items.iter().any(|w| w == "hello"), "hel -> {:?}", app.pages[0].items);
    }

    #[test]
    fn punctuation_after_manual_letter_and_quick_reply_spaces() {
        let mut app = build_app();
        let mut c = Clock::new();
        let mut f = frame();
        open_by_square(&mut app, &mut c);
        f.buttons = 0;
        tick(&mut app, &mut c, f, 16);
        let t = c.t + 10;
        assert!(app.commit_word("привет", t));
        assert_eq!(app.injector.record.join(""), "Привет ");
        app.activate_key("д", t + 10);
        assert!(app.last_space_at.is_none(), "manual letter replaces the trailing separator");
        app.activate_key(K_PERIOD, t + 20);
        assert_eq!(app.injector.record.join(""), "Привет д. ", "period must not backspace the manual letter");
        assert!(app.auto_cap);
        assert_eq!(app.last_space_at, None);

        // Quick reply after an unfinished manual word: one separating space
        // before the phrase and one trailing space after it.
        let t2 = c.t + 80;
        app.activate_key("д", t2);
        let before = app.injector.record.join("");
        app.rebuild_pages();
        let ridx = app.pages.iter().position(|p| p.kind == "replies").expect("replies page");
        app.page = ridx;
        let item = app.pages[ridx].items[0].clone();
        let expected = case_text(&item, false);
        app.focus = Focus::Strip(0);
        app.activate(t2 + 30);
        assert_eq!(app.injector.record.join(""), format!("{before} {expected} "));
        assert_eq!(app.current_word, "");
        assert_eq!(app.last_space_at, Some(t2 + 30));

        // A quick reply ending in punctuation gets neither a doubled separator
        // nor a stray trailing space.
        let before2 = app.injector.record.join("");
        assert!(app.commit_phrase("Готово!", t2 + 50));
        assert_eq!(app.injector.record.join(""), format!("{before2}Готово!"));
        assert!(app.last_word.is_none() && app.last_space_at.is_none());

        f.buttons = BTN_TRIANGLE;
        tick(&mut app, &mut c, f, 16);
        f.buttons = 0;
        tick(&mut app, &mut c, f, 16);
    }

    #[test]
    fn lmb_reopen_requires_verified_editable_element_and_fresh_state() {
        assert!(click_reopens(true, true, true, true, Some(true)));
        // Uncertain (UIA unavailable, timeout, provider error): fail closed.
        assert!(!click_reopens(true, true, true, true, None));
        // Negative verdict: the element under the cursor is not editable.
        assert!(!click_reopens(true, true, true, true, Some(false)));
        // Any missing precondition blocks reopen even with a positive verdict.
        assert!(!click_reopens(false, true, true, true, Some(true)), "capture/guard lost");
        assert!(!click_reopens(true, false, true, true, Some(true)), "cooldown");
        assert!(!click_reopens(true, true, false, true, Some(true)), "foreground changed");
        assert!(!click_reopens(true, true, true, false, Some(true)), "stale verdict");
    }

    #[test]
    fn prefix_without_completions_falls_back_to_context_predictions() {
        let mut app = build_app();
        let mut c = Clock::new();
        let mut f = frame();
        open_by_square(&mut app, &mut c);
        f.buttons = 0;
        tick(&mut app, &mut c, f, 16);
        let t = c.t + 10;
        assert!(app.commit_word("привет", t));
        app.rebuild_pages();
        assert_eq!(app.last_word.as_deref(), Some("привет"));
        assert_eq!(app.pages[0].items[0], "как", "context after привет: {:?}", app.pages[0].items);
        // A manual prefix with no dictionary completions must keep the context
        // bigrams instead of falling through to generic default suggestions.
        // RC9.6: with the 75k RU lexicon "ъ" gained rare completions, so use
        // a two-letter hard-sign prefix that no dictionary word starts with.
        app.activate_key("ъ", t + 10);
        app.activate_key("ъ", t + 20);
        assert_eq!(app.current_word, "ъъ");
        assert!(app.decoder.lex.complete_prefix("ru", "ъъ", 4).is_empty());
        app.rebuild_pages();
        assert_eq!(app.pages[0].kind, "words");
        assert_eq!(app.pages[0].items[0], "как", "context fallback: {:?}", app.pages[0].items);
        assert!(app.pages[0].items.contains(&"дела".to_string()));
        assert!(!app.pages[0].items.iter().any(|w| w == "ок"), "must not fall back to defaults: {:?}", app.pages[0].items);
        // Without any context word the same prefix still uses defaults.
        app.last_word = None;
        app.rebuild_pages();
        assert_eq!(app.pages[0].items[0], "привет");
    }

    #[test]
    fn short_second_swipe_clears_previous_pending_candidate() {
        let mut app = build_app();
        let mut c = Clock::new();
        let mut f = frame();
        open_by_square(&mut app, &mut c);
        f.buttons = BTN_SQUARE;
        tick(&mut app, &mut c, f, 16); // arm □
        swipe_and_lift(&mut app, &mut c, &mut f, "привет");
        assert_eq!(app.pending.as_ref().unwrap().candidates[0].word, "привет");
        assert_eq!(app.pages[0].kind, "candidates");
        // Second stroke on the same □ hold: below min_duration_ms / min_path_px.
        f.touch[0] = Touch { active: true, id: 9, x: 600, y: 400 };
        tick(&mut app, &mut c, f, 15);
        assert!(app.stroke.is_some());
        assert!(app.pending.is_none(), "a new stroke supersedes the previous pending candidate");
        f.touch[0] = Touch { active: true, id: 9, x: 604, y: 402 };
        tick(&mut app, &mut c, f, 15);
        f.touch[0] = Touch { active: false, id: 9, x: 0, y: 0 };
        tick(&mut app, &mut c, f, 15);
        assert!(app.stroke.is_none());
        assert!(app.pending.is_none(), "short swipe must clear pending like a no-candidate swipe");
        assert_ne!(app.pages[0].kind, "candidates", "stale candidate strip must be gone");
        assert_eq!(app.status_override.as_ref().unwrap().0, "Слишком короткий свайп");
        // Releasing □ must not commit the stale "привет".
        f.buttons = 0;
        tick(&mut app, &mut c, f, 16);
        assert!(app.injector.record.is_empty(), "stale candidate committed: {:?}", app.injector.record);
        assert!(app.active);
    }

    #[test]
    fn auto_cap_disabled_keeps_sentences_lowercase_but_manual_shift_works() {
        let mut app = build_app();
        app.apply_options(AppOptions {
            ui_lang: UiLang::Ru,
            auto_cap: false,
            quick_replies: None,
            adapt_path: None,
        });
        let mut c = Clock::new();
        let mut f = frame();
        open_by_square(&mut app, &mut c);
        assert!(!app.auto_cap, "session starts without auto-cap");
        f.buttons = BTN_SQUARE;
        tick(&mut app, &mut c, f, 16);
        swipe_and_lift(&mut app, &mut c, &mut f, "привет");
        f.buttons = 0;
        tick(&mut app, &mut c, f, 16);
        assert_eq!(app.injector.record.join(""), "привет ", "auto-cap off keeps lowercase");
        let t = c.t + 10;
        app.activate_key(K_PERIOD, t);
        assert!(!app.auto_cap, "period must not arm auto-cap when disabled");
        swipe_commit_here(&mut app, &mut c, &mut f, "дела");
        assert_eq!(app.injector.record.join(""), "привет <BS>. дела ");
        // Manual one-shot Shift still capitalizes.
        app.activate_key(K_SHIFT, c.t + 20);
        assert!(app.shift);
        swipe_commit_here(&mut app, &mut c, &mut f, "спасибо");
        assert_eq!(app.injector.record.join(""), "привет <BS>. дела Спасибо ");
        assert!(!app.shift, "one-shot Shift is consumed");
    }

    #[test]
    fn custom_quick_replies_override_model_defaults_and_context() {
        let custom = vec!["Да".to_string(), "Нет".to_string(), "Позже".to_string()];
        let mut app = build_app();
        app.apply_options(AppOptions {
            ui_lang: UiLang::Ru,
            auto_cap: true,
            quick_replies: Some(custom.clone()),
            adapt_path: None,
        });
        let mut c = Clock::new();
        let mut f = frame();
        open_by_square(&mut app, &mut c);
        f.buttons = 0;
        tick(&mut app, &mut c, f, 16);
        let replies = |app: &App| -> Vec<String> {
            app.pages.iter().filter(|p| p.kind == "replies").flat_map(|p| p.items.clone()).collect()
        };
        assert_eq!(replies(&app), custom);
        // Contextual model replies do not replace the configured list.
        app.last_word = Some("привет".into());
        app.rebuild_pages();
        assert_eq!(replies(&app), custom);
        // English layout shows the configured list as well.
        let t = c.t + 10;
        app.activate_key(K_LANG, t);
        app.rebuild_pages();
        assert_eq!(app.lang_tag(), "en");
        assert_eq!(replies(&app), custom);
        // With the option removed the model defaults/context lists return.
        app.apply_options(AppOptions::default());
        app.activate_key(K_LANG, t + 5);
        app.rebuild_pages();
        assert_eq!(app.lang_tag(), "ru");
        let defaults = replies(&app);
        assert!(defaults.iter().any(|r| r == "Ок"), "{defaults:?}");
    }

    #[test]
    fn english_ui_strings_are_used_for_overlay_statuses_and_errors() {
        let mut app = build_app();
        app.apply_options(AppOptions {
            ui_lang: UiLang::En,
            auto_cap: true,
            quick_replies: None,
            adapt_path: None,
        });
        assert_eq!(app.ui().lang(), UiLang::En);
        let mut c = Clock::new();
        let mut f = frame();
        open_by_square(&mut app, &mut c);
        f.buttons = BTN_SQUARE;
        tick(&mut app, &mut c, f, 16);
        swipe_and_lift(&mut app, &mut c, &mut f, "привет");
        f.buttons = 0;
        tick(&mut app, &mut c, f, 16);
        assert_eq!(app.status_override.as_ref().unwrap().0, "Inserted: привет");
        // Too-short swipe status is English (RU stays the default elsewhere).
        f.buttons = BTN_SQUARE;
        tick(&mut app, &mut c, f, 16);
        f.touch[0] = Touch { active: true, id: 5, x: 700, y: 500 };
        tick(&mut app, &mut c, f, 15);
        f.touch[0] = Touch { active: false, id: 5, x: 0, y: 0 };
        tick(&mut app, &mut c, f, 15);
        assert_eq!(app.status_override.as_ref().unwrap().0, "Swipe too short");
        // Failed SendInput status is English.
        f.buttons = 0;
        tick(&mut app, &mut c, f, 16);
        app.injector = Injector::dry_run_failing(5);
        let t = c.t + 10;
        app.activate_key("a", t);
        assert_eq!(
            app.status_override.as_ref().unwrap().0,
            "Text input failed (code 5; elevated window?)"
        );
        assert!(app.status_override.as_ref().unwrap().2, "error flag stays set");
    }

    #[test]
    fn successful_swipe_persists_adaptation_when_path_configured() {
        let dir = std::env::temp_dir().join(format!("dsm-swipe-adapt-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = crate::config::adaptation_path(&dir);
        let mut app = build_app();
        app.apply_options(AppOptions {
            ui_lang: UiLang::Ru,
            auto_cap: true,
            quick_replies: None,
            adapt_path: Some(path.clone()),
        });
        let mut c = Clock::new();
        let mut f = frame();
        open_by_square(&mut app, &mut c);
        f.buttons = BTN_SQUARE;
        tick(&mut app, &mut c, f, 16);
        swipe_and_lift(&mut app, &mut c, &mut f, "привет");
        f.buttons = 0;
        tick(&mut app, &mut c, f, 16);
        assert_eq!(app.decoder.adaptation("ru").accepted, 1);
        let (ru, en) = crate::config::load_adaptation(&path).expect("adaptation.json written");
        assert_eq!(ru.accepted, 1);
        assert_eq!(en.accepted, 0);
        assert_eq!(ru.dx, app.decoder.adapt_ru.dx);
        assert_eq!(ru.dy, app.decoder.adapt_ru.dy);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
