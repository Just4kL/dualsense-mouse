//! System tray icon, context menu and balloon notifications (Shell_NotifyIconW).

use crate::log;
use crate::state::Shared;
use crate::win;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_TIP, NIIF_INFO, NIIF_WARNING, NIM_ADD,
    NIM_DELETE, NIM_MODIFY, NOTIFYICONDATAW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DestroyWindow,
    DispatchMessageW, GetCursorPos, PeekMessageW, PostMessageW, RegisterClassExW,
    SetForegroundWindow, TrackPopupMenu, TranslateMessage, MSG, PM_REMOVE, WNDCLASSEXW, WS_OVERLAPPED,
};

const WM_TRAY: u32 = 0x8001;
const TRAY_ID: u32 = 1;
const MENU_OPEN: usize = 1;
const MENU_PAUSE: usize = 2;
const MENU_OVERLAY: usize = 3;
const MENU_MOVE: usize = 4;
const MENU_TRIM: usize = 5;
const MENU_EXIT: usize = 6;
const MENU_SHORTCUT: usize = 7;
const MENU_TESTER: usize = 8;
const MENU_TESTER_MOVE: usize = 9;
const MENU_UPDATES: usize = 10;
const NIN_BALLOONUSERCLICK: u32 = 0x0405;
const MF_STRING: u32 = 0;
const MF_SEPARATOR: u32 = 0x800;
const MF_CHECKED: u32 = 0x8;
const TPM_RETURNCMD: u32 = 0x100;
const TPM_RIGHTBUTTON: u32 = 0x2;

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn copy_wide(dst: &mut [u16], s: &str) {
    for v in dst.iter_mut() {
        *v = 0;
    }
    for (i, ch) in s.encode_utf16().take(dst.len().saturating_sub(1)).enumerate() {
        dst[i] = ch;
    }
}

unsafe extern "system" fn tray_wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if msg == win::WM_TRAY_OPEN_UI {
        crate::web::open_in_browser();
        return 0;
    }
    let shared_ptr = windows_sys::Win32::UI::WindowsAndMessaging::GetWindowLongPtrW(hwnd, -21) as *const Shared;
    if msg == WM_TRAY && !shared_ptr.is_null() {
        let shared = &*shared_ptr;
        let event = (lparam & 0xFFFF) as u32;
        if event == NIN_BALLOONUSERCLICK {
            // Click on the "update available" (or any tray) balloon: jump
            // straight to the Updates section of the web UI.
            crate::web::open_in_browser_to(Some("updates"));
        } else if event == 0x0202 {
            // WM_LBUTTONUP
            crate::web::open_in_browser();
        } else if event == 0x0205 || event == 0x007B {
            // WM_RBUTTONUP / WM_CONTEXTMENU
            show_menu(hwnd, shared);
        }
        return 0;
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

fn show_menu(hwnd: HWND, shared: &Shared) {
    unsafe {
        let menu = CreatePopupMenu();
        if menu.is_null() {
            return;
        }
        let enabled = shared.enabled.load(Ordering::Relaxed);
        let cfg_now = shared.cfg_arc();
        let overlay_visible = cfg_now.overlay.visible;
        let tester_visible = cfg_now.input_tester.visible;
        let append = |flags: u32, id: usize, text: &str| {
            let w = wide(text);
            AppendMenuW(menu, flags, id, w.as_ptr());
        };
        append(MF_STRING, MENU_OPEN, "Открыть настройки в браузере");
        append(MF_STRING, MENU_UPDATES, "Обновления…");
        append(MF_STRING, MENU_SHORTCUT, "Создать ярлык на рабочем столе");
        append(MF_STRING | if !enabled { MF_CHECKED } else { 0 }, MENU_PAUSE, "Пауза ввода");
        append(
            MF_STRING | if overlay_visible { MF_CHECKED } else { 0 },
            MENU_OVERLAY,
            "Показывать оверлей батареи",
        );
        append(MF_STRING, MENU_MOVE, "Изменить положение оверлея (15 с)");
        append(
            MF_STRING | if tester_visible { MF_CHECKED } else { 0 },
            MENU_TESTER,
            "Показывать окно тестера ввода",
        );
        append(MF_STRING, MENU_TESTER_MOVE, "Переместить окно тестера (15 с)");
        append(MF_SEPARATOR, 0, "");
        append(MF_STRING, MENU_TRIM, "Свернуть в трей и выгрузить UI из памяти");
        append(MF_SEPARATOR, 0, "");
        append(MF_STRING, MENU_EXIT, "Выход");

        let mut pt = POINT { x: 0, y: 0 };
        GetCursorPos(&mut pt);
        // Required so the popup menu closes when clicking elsewhere.
        let _ = SetForegroundWindow(hwnd);
        let cmd = TrackPopupMenu(
            menu,
            TPM_RETURNCMD | TPM_RIGHTBUTTON,
            pt.x,
            pt.y,
            0,
            hwnd,
            std::ptr::null(),
        ) as usize;
        let _ = PostMessageW(hwnd, 0, 0, 0);
        DestroyMenu(menu);

        match cmd {
            MENU_OPEN => crate::web::open_in_browser(),
            MENU_UPDATES => crate::web::open_in_browser_to(Some("updates")),
            MENU_SHORTCUT => {
                let created = crate::shortcut::ensure_shortcuts();
                let text = if created.is_empty() {
                    "Не удалось создать ярлык (рабочий стол недоступен)".to_string()
                } else {
                    format!("Создано ярлыков: {}", created.len())
                };
                notify_balloon(hwnd, "DualSense Mouse", &text, created.is_empty());
            }
            MENU_PAUSE => {
                let now = !shared.enabled.load(Ordering::Relaxed);
                shared.enabled.store(now, Ordering::Relaxed);
                log::info(if now {
                    "Ввод включён из трея"
                } else {
                    "Ввод приостановлен из трея"
                });
            }
            MENU_OVERLAY => {
                let mut cfg = (*shared.cfg_arc()).clone();
                cfg.overlay.visible = !cfg.overlay.visible;
                let visible = cfg.overlay.visible;
                shared.replace_cfg(cfg);
                log::info(if visible {
                    "Оверлей включён из трея"
                } else {
                    "Оверлей скрыт из трея"
                });
            }
            MENU_MOVE => {
                let mut cfg = (*shared.cfg_arc()).clone();
                cfg.overlay.visible = true;
                shared.replace_cfg(cfg);
                if let Ok(mut g) = shared.overlay_drag_until.lock() {
                    *g = Some(Instant::now() + Duration::from_secs(15));
                }
                log::info("Режим перемещения оверлея включён на 15 секунд");
            }
            MENU_TESTER => {
                let mut cfg = (*shared.cfg_arc()).clone();
                cfg.input_tester.visible = !cfg.input_tester.visible;
                let visible = cfg.input_tester.visible;
                shared.replace_cfg(cfg);
                log::info(if visible {
                    "Окно тестера ввода включено из трея"
                } else {
                    "Окно тестера ввода скрыто из трея"
                });
            }
            MENU_TESTER_MOVE => {
                let mut cfg = (*shared.cfg_arc()).clone();
                cfg.input_tester.visible = true;
                shared.replace_cfg(cfg);
                shared.arm_tester_move();
                log::info("Режим перемещения окна тестера включён на 15 секунд (трей)");
            }
            MENU_TRIM => {
                // DOOM must not stay active in the background after the app is
                // tucked into the tray; close it first (saves remain on disk).
                crate::doom::close_for_tray(shared);
                crate::memtrim::trim(shared, "команда трея «Свернуть в трей и выгрузить UI»");
            }
            MENU_EXIT => {
                log::info("Выход из трея");
                shared.running.store(false, Ordering::Relaxed);
            }
            _ => {}
        }
    }
}

fn build_nid(hwnd: HWND, hicon: windows_sys::Win32::UI::WindowsAndMessaging::HICON) -> NOTIFYICONDATAW {
    let mut nid: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
    nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = hwnd;
    nid.uID = TRAY_ID;
    nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
    nid.uCallbackMessage = WM_TRAY;
    nid.hIcon = hicon;
    nid
}

fn notify_balloon(hwnd: HWND, title: &str, text: &str, warning: bool) {
    let mut nid: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
    nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = hwnd;
    nid.uID = TRAY_ID;
    nid.uFlags = NIF_INFO;
    copy_wide(&mut nid.szInfoTitle, title);
    copy_wide(&mut nid.szInfo, text);
    nid.dwInfoFlags = if warning { NIIF_WARNING } else { NIIF_INFO };
    unsafe {
        Shell_NotifyIconW(NIM_MODIFY, &nid);
    }
}

fn tip_text(shared: &Shared) -> String {
    let battery = shared
        .live
        .lock()
        .ok()
        .map(|l| {
            let conn = if l.connected {
                match l.transport {
                    crate::dualsense::Transport::Bluetooth => "Bluetooth",
                    crate::dualsense::Transport::Usb => "USB",
                }
            } else {
                "не найден"
            };
            let b = l
                .battery
                .map(|b| format!("{}%", b.percent))
                .unwrap_or_else(|| "заряд —".into());
            (conn, b)
        })
        .unwrap_or(("не найден".into(), "заряд —".into()));
    let profile = shared
        .runtime
        .lock()
        .map(|r| r.active_profile_name.clone())
        .unwrap_or_default();
    let mode = if shared.anti_cheat.lock().map(|a| a.passive).unwrap_or(false) {
        "пассивный режим (античит)"
    } else if !shared.enabled.load(Ordering::Relaxed) {
        "пауза"
    } else {
        "ввод включён"
    };
    format!(
        "DualSense Mouse — {} • {} • {} • профиль «{}»",
        battery.0, battery.1, mode, profile
    )
}

pub fn run(shared: Arc<Shared>) {
    let class_name = wide("DualSenseMouseTray");
    let hinstance = unsafe { GetModuleHandleW(std::ptr::null()) };
    let wc = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        style: 0,
        lpfnWndProc: Some(tray_wndproc),
        cbClsExtra: 0,
        cbWndExtra: 0,
        hInstance: hinstance,
        hIcon: std::ptr::null_mut(),
        hCursor: std::ptr::null_mut(),
        hbrBackground: std::ptr::null_mut(),
        lpszMenuName: std::ptr::null(),
        lpszClassName: class_name.as_ptr(),
        hIconSm: std::ptr::null_mut(),
    };
    unsafe {
        RegisterClassExW(&wc);
    }
    let hwnd = unsafe {
        CreateWindowExW(
            0,
            class_name.as_ptr(),
            wide("DualSense Mouse Tray").as_ptr(),
            WS_OVERLAPPED,
            0,
            0,
            0,
            0,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            hinstance,
            std::ptr::null(),
        )
    };
    if hwnd.is_null() {
        log::error("Трей: не удалось создать служебное окно");
        return;
    }
    unsafe {
        windows_sys::Win32::UI::WindowsAndMessaging::SetWindowLongPtrW(
            hwnd,
            -21,
            Arc::as_ptr(&shared) as isize,
        );
    }
    // Generated purple gamepad icon (%LOCALAPPDATA%\DualSenseMouse\dsm.ico).
    let hicon = crate::shortcut::load_icon();
    let mut nid = build_nid(hwnd, hicon);
    copy_wide(&mut nid.szTip, &tip_text(&shared));
    let mut icon_added = unsafe { Shell_NotifyIconW(NIM_ADD, &nid) != 0 };
    if icon_added {
        log::info("Иконка в трее добавлена");
    } else {
        log::warn("Трей: Shell_NotifyIconW(NIM_ADD) не удался; повторю позже");
    }

    let mut last_tip_update = Instant::now() - Duration::from_secs(2);
    let mut last_tip = String::new();
    let mut last_percent: Option<u8> = None;
    let mut last_passive = false;
    let mut last_notice_tag = String::new();
    let mut prev_running = true;

    while shared.running.load(Ordering::Relaxed) {
        unsafe {
            let mut msg: MSG = std::mem::zeroed();
            while PeekMessageW(&mut msg, hwnd, 0, 0, PM_REMOVE) != 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        if !icon_added {
            icon_added = unsafe { Shell_NotifyIconW(NIM_ADD, &nid) != 0 };
            if icon_added {
                log::info("Иконка в трее добавлена");
            }
        }

        // Tooltip once a second (or when text changes).
        if last_tip_update.elapsed() >= Duration::from_secs(1) {
            let tip = tip_text(&shared);
            if tip != last_tip {
                let mut upd: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
                upd.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
                upd.hWnd = hwnd;
                upd.uID = TRAY_ID;
                upd.uFlags = NIF_TIP;
                copy_wide(&mut upd.szTip, &tip);
                if icon_added {
                    unsafe {
                        Shell_NotifyIconW(NIM_MODIFY, &upd);
                    }
                }
                last_tip = tip;
                last_tip_update = Instant::now();
            }
        }

        // "Update available" tray balloon from the background update check
        // (shown once per release tag; clicking it opens the Updates section).
        if icon_added {
            let notice = shared
                .update_notice
                .lock()
                .ok()
                .and_then(|mut g| g.take());
            if let Some(n) = notice {
                if n.tag != last_notice_tag {
                    notify_balloon(hwnd, &n.title, &n.body, false);
                    last_notice_tag = n.tag;
                    log::info("Трей: показано уведомление о доступном обновлении");
                }
            }
        }

        // Low battery notifications (20% and 10% crossings) + anti-cheat notice.
        let (percent, charging, connected) = shared
            .live
            .lock()
            .map(|l| {
                (
                    l.battery.map(|b| b.percent),
                    l.battery
                        .map(|b| b.state == crate::dualsense::BatteryState::Charging)
                        .unwrap_or(false),
                    l.connected,
                )
            })
            .unwrap_or((None, false, false));
        if connected {
            if let Some(p) = percent {
                if !charging {
                    if let Some(prev) = last_percent {
                        if prev > 10 && p <= 10 {
                            notify_balloon(hwnd, "DualSense: низкий заряд", &format!("Осталось {p}%. Подключите зарядку."), true);
                        } else if prev > 20 && p <= 20 {
                            notify_balloon(hwnd, "DualSense: заряд ниже 20%", &format!("Осталось {p}%."), false);
                        }
                    }
                }
                last_percent = Some(p);
            }
        } else {
            last_percent = None;
        }
        let passive = shared.anti_cheat.lock().map(|a| a.passive).unwrap_or(false);
        if passive != last_passive {
            last_passive = passive;
            if passive {
                notify_balloon(
                    hwnd,
                    "DualSense Mouse: пассивный режим",
                    "Обнаружен античит: ввод и оверлей приостановлены.",
                    true,
                );
            }
        }
        if !prev_running {
            break;
        }
        prev_running = shared.running.load(Ordering::Relaxed);

        let until = Instant::now() + Duration::from_millis(100);
        while shared.running.load(Ordering::Relaxed) && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    if icon_added {
        let mut del: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
        del.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
        del.hWnd = hwnd;
        del.uID = TRAY_ID;
        unsafe {
            Shell_NotifyIconW(NIM_DELETE, &del);
        }
    }
    unsafe {
        DestroyWindow(hwnd);
    }
    log::info("Трей остановлен");
    let _ = win::now_hms();
}
