//! Bundled DOOM (doomgeneric, GPL v2, separate process), launched by the hidden
//! secret code or from the System card once discovered.
//!
//! The main application launches `doom.exe` (bundled next to it in `doom\`)
//! with the shareware `DOOM1.WAD`; DOOM is never linked into this binary.
//! Save games and DOOM config live in `%APPDATA%\DualSenseMouse\doom\saves`
//! (the child process working directory). While DOOM runs the watcher puts the
//! engine into `Mode::Doom` so no DualSense Mouse shortcuts are injected.
//! When the DOOM window is minimized the process is suspended and its working
//! set trimmed; restoring the window resumes it. Closing DOOM (or the tray
//! command / app exit) lets DOOM exit gracefully and frees its memory.

use crate::engine2::DoomOutput;
use crate::log;
use crate::model::DoomSettings;
use crate::state::Shared;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, HANDLE, HWND, INVALID_HANDLE_VALUE, LPARAM};
use windows_sys::Win32::System::Memory::{
    CreateFileMappingW, MapViewOfFile, UnmapViewOfFile, FILE_MAP_ALL_ACCESS, PAGE_READWRITE,
};
use windows_sys::Win32::System::ProcessStatus::K32EmptyWorkingSet;
use windows_sys::Win32::System::Threading::OpenProcess;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetWindowThreadProcessId, IsIconic, IsWindowVisible, PostMessageW,
};

const WM_CLOSE: u32 = 0x0010;

// ---- Gamepad → DOOM shared-memory channel --------------------------------
//
// `doom.exe` opens this mapping at startup and polls it every frame; the app
// writes the current set of held DOOM keys and a ring of key taps. This makes
// the gamepad work independently of the OS foreground window, keyboard layout
// and SendInput/UIPI. Layout mirrors `DsmDoomShared` in doomgeneric_win.c.

pub const DSM_DOOM_MAGIC: u32 = 0x494D_5344; // "DSMI" little-endian
pub const DSM_DOOM_VERSION: u32 = 1;
const DSM_DOOM_SHM_NAME: &str = "Local\\DualSenseMouse.DoomInput.v1";
const DSM_MAX_HELD: usize = 12;
const DSM_TAPS: usize = 16;

#[repr(C)]
#[derive(Clone, Copy)]
struct DsmDoomShared {
    /// Seqlock: odd while the app is writing, even when stable.
    seq: i32,
    magic: u32,
    version: u32,
    active: u32,
    held_count: u32,
    held: [u16; DSM_MAX_HELD],
    pad0: u16,
    tap_seq: u32,
    taps: [u16; DSM_TAPS],
    mouse_enabled: u32,
    mouse_sens_x1000: i32,
    mouse_invert_y: u32,
    reserved: [u32; 4],
}

const _: () = assert!(std::mem::size_of::<DsmDoomShared>() == 112);

#[derive(Default)]
struct DoomWriterState {
    active: bool,
    held_count: u32,
    held: [u16; DSM_MAX_HELD],
    tap_seq: u32,
    taps: [u16; DSM_TAPS],
    mouse_enabled: u32,
    mouse_sens_x1000: i32,
    mouse_invert_y: u32,
}

/// Shared-memory writer owned by the DOOM manager thread and shared with the
/// engine (`Shared::doom_link`). `Drop` deactivates the channel before
/// unmapping so a running doom.exe releases every held key.
pub struct DoomLink {
    handle: HANDLE,
    ptr: *mut DsmDoomShared,
    state: Mutex<DoomWriterState>,
}

// The mapping is accessed only through the seqlock and `state` mutex.
unsafe impl Send for DoomLink {}
unsafe impl Sync for DoomLink {}

impl DoomLink {
    pub fn create() -> Result<Arc<Self>, String> {
        let name: Vec<u16> = DSM_DOOM_SHM_NAME.encode_utf16().chain(std::iter::once(0)).collect();
        unsafe {
            let handle = CreateFileMappingW(
                INVALID_HANDLE_VALUE,
                std::ptr::null(),
                PAGE_READWRITE,
                0,
                std::mem::size_of::<DsmDoomShared>() as u32,
                name.as_ptr(),
            );
            if handle.is_null() {
                return Err(format!("CreateFileMappingW: код {}", GetLastError()));
            }
            let view = MapViewOfFile(
                handle,
                FILE_MAP_ALL_ACCESS,
                0,
                0,
                std::mem::size_of::<DsmDoomShared>(),
            );
            let ptr = view.Value as *mut DsmDoomShared;
            if ptr.is_null() {
                CloseHandle(handle);
                return Err(format!("MapViewOfFile: код {}", GetLastError()));
            }
            // Zero-initialised mapping; write the header.
            let mut zero: DsmDoomShared = std::mem::zeroed();
            zero.magic = DSM_DOOM_MAGIC;
            zero.version = DSM_DOOM_VERSION;
            zero.mouse_enabled = 1;
            zero.mouse_sens_x1000 = 1000;
            std::ptr::write_volatile(ptr, zero);
            let link = Arc::new(Self {
                handle,
                ptr,
                state: Mutex::new(DoomWriterState {
                    mouse_enabled: 1,
                    mouse_sens_x1000: 1000,
                    ..DoomWriterState::default()
                }),
            });
            Ok(link)
        }
    }

    /// Publish one bridge tick (or an inactive state) into shared memory.
    pub fn publish(&self, out: &DoomOutput, settings: &DoomSettings) {
        let Ok(mut st) = self.state.lock() else { return };
        if out.active {
            let n = out.held.len().min(DSM_MAX_HELD);
            st.held = [0; DSM_MAX_HELD];
            st.held[..n].copy_from_slice(&out.held[..n]);
            st.held_count = n as u32;
            for key in &out.taps {
                st.tap_seq = st.tap_seq.wrapping_add(1);
                let idx = ((st.tap_seq.wrapping_sub(1)) as usize) % DSM_TAPS;
                st.taps[idx] = *key;
            }
            st.active = true;
        } else {
            st.active = false;
            st.held_count = 0;
            st.held = [0; DSM_MAX_HELD];
        }
        st.mouse_enabled = if settings.mouse_enabled { 1 } else { 0 };
        st.mouse_sens_x1000 = (settings.mouse_sensitivity.clamp(0.25, 3.0) * 1000.0).round() as i32;
        st.mouse_invert_y = if settings.mouse_invert_y { 1 } else { 0 };
        self.flush(&st);
    }

    /// Mark the gamepad part inactive (e.g. Windows guard suspend) while
    /// keeping mouse settings.
    pub fn deactivate_pad(&self) {
        let Ok(mut st) = self.state.lock() else { return };
        st.active = false;
        st.held_count = 0;
        st.held = [0; DSM_MAX_HELD];
        self.flush(&st);
    }

    /// Start a fresh DOOM session: clear held keys and the tap ring so a new
    /// doom.exe process never replays taps from a previous run.
    pub fn reset_session(&self) {
        let Ok(mut st) = self.state.lock() else { return };
        st.active = false;
        st.held_count = 0;
        st.held = [0; DSM_MAX_HELD];
        st.tap_seq = 0;
        st.taps = [0; DSM_TAPS];
        self.flush(&st);
    }

    fn flush(&self, st: &DoomWriterState) {
        let p = self.ptr;
        unsafe {
            let seq_atomic = &*(std::ptr::addr_of!((*p).seq) as *const AtomicI32);
            let s = seq_atomic.fetch_add(1, Ordering::SeqCst);
            std::ptr::write_volatile(std::ptr::addr_of_mut!((*p).magic), DSM_DOOM_MAGIC);
            std::ptr::write_volatile(std::ptr::addr_of_mut!((*p).version), DSM_DOOM_VERSION);
            std::ptr::write_volatile(std::ptr::addr_of_mut!((*p).active), if st.active { 1 } else { 0 });
            std::ptr::write_volatile(std::ptr::addr_of_mut!((*p).held_count), st.held_count);
            std::ptr::write_volatile(std::ptr::addr_of_mut!((*p).held), st.held);
            std::ptr::write_volatile(std::ptr::addr_of_mut!((*p).tap_seq), st.tap_seq);
            std::ptr::write_volatile(std::ptr::addr_of_mut!((*p).taps), st.taps);
            std::ptr::write_volatile(std::ptr::addr_of_mut!((*p).mouse_enabled), st.mouse_enabled);
            std::ptr::write_volatile(std::ptr::addr_of_mut!((*p).mouse_sens_x1000), st.mouse_sens_x1000);
            std::ptr::write_volatile(std::ptr::addr_of_mut!((*p).mouse_invert_y), st.mouse_invert_y);
            seq_atomic.store(s.wrapping_add(2), Ordering::SeqCst); // even = stable
        }
    }

    #[cfg(test)]
    fn snapshot(&self) -> DsmDoomShared {
        let p = self.ptr;
        unsafe {
            let mut out: DsmDoomShared = std::mem::zeroed();
            std::ptr::write_volatile(&mut out.seq, std::ptr::read_volatile(std::ptr::addr_of!((*p).seq)));
            std::ptr::write_volatile(&mut out.active, std::ptr::read_volatile(std::ptr::addr_of!((*p).active)));
            std::ptr::write_volatile(&mut out.held_count, std::ptr::read_volatile(std::ptr::addr_of!((*p).held_count)));
            std::ptr::write_volatile(&mut out.held, std::ptr::read_volatile(std::ptr::addr_of!((*p).held)));
            std::ptr::write_volatile(&mut out.tap_seq, std::ptr::read_volatile(std::ptr::addr_of!((*p).tap_seq)));
            std::ptr::write_volatile(&mut out.taps, std::ptr::read_volatile(std::ptr::addr_of!((*p).taps)));
            std::ptr::write_volatile(&mut out.mouse_enabled, std::ptr::read_volatile(std::ptr::addr_of!((*p).mouse_enabled)));
            std::ptr::write_volatile(&mut out.mouse_sens_x1000, std::ptr::read_volatile(std::ptr::addr_of!((*p).mouse_sens_x1000)));
            std::ptr::write_volatile(&mut out.mouse_invert_y, std::ptr::read_volatile(std::ptr::addr_of!((*p).mouse_invert_y)));
            out
        }
    }
}

impl Drop for DoomLink {
    fn drop(&mut self) {
        if let Ok(mut st) = self.state.lock() {
            st.active = false;
            st.held_count = 0;
            st.held = [0; DSM_MAX_HELD];
            self.flush(&st);
        }
        unsafe {
            UnmapViewOfFile(windows_sys::Win32::System::Memory::MEMORY_MAPPED_VIEW_ADDRESS { Value: self.ptr as *mut std::ffi::c_void });
            CloseHandle(self.handle);
        }
    }
}

#[derive(Clone, Debug)]
pub struct SaveInfo {
    /// File name as displayed, e.g. `savegame0.dsg`.
    pub name: String,
    /// Path relative to the saves directory (used for info only).
    #[allow(dead_code)]
    pub relative: String,
    /// Slot number from `savegame<N>.dsg`, if parseable.
    pub slot: Option<i32>,
}

/// `%APPDATA%\DualSenseMouse\doom\saves` (honours `DUALSENSE_MOUSE_DATA` for
/// portable/test runs; always created on demand).
pub fn saves_dir() -> PathBuf {
    let base = if let Ok(appdata) = std::env::var("APPDATA") {
        if !appdata.trim().is_empty() {
            PathBuf::from(appdata).join("DualSenseMouse")
        } else {
            crate::v2config::data_dir()
        }
    } else {
        crate::v2config::data_dir()
    };
    let p = base.join("doom").join("saves");
    let _ = fs::create_dir_all(&p);
    p
}

/// List DOOM saves (checks the saves dir and its `.savegame` subfolder used by
/// doomgeneric), newest first.
pub fn list_saves() -> Vec<SaveInfo> {
    let dir = saves_dir();
    let mut out: Vec<(std::time::SystemTime, SaveInfo)> = Vec::new();
    let mut search_dirs = vec![dir.join(".savegame"), dir.clone()];
    // Some builds use .savegame/<iwad>/ ; scan one more level if present.
    let iwad_dir = dir.join(".savegame").join("doom1.wad");
    if iwad_dir.is_dir() {
        search_dirs.push(iwad_dir);
    }
    for d in search_dirs {
        let Ok(rd) = fs::read_dir(&d) else { continue };
        for e in rd.flatten() {
            let p = e.path();
            if !p.is_file() {
                continue;
            }
            let name = e.file_name().to_string_lossy().to_string();
            let low = name.to_ascii_lowercase();
            if !low.ends_with(".dsg") || low == "temp.dsg" || low.starts_with("temp") {
                continue;
            }
            let modified = e
                .metadata()
                .and_then(|m| m.modified())
                .unwrap_or(std::time::UNIX_EPOCH);
            let slot = low
                .strip_prefix("savegame")
                .and_then(|s| s.strip_suffix(".dsg"))
                .and_then(|n| n.parse::<i32>().ok());
            let relative = p
                .strip_prefix(&dir)
                .map(|r| r.to_string_lossy().replace('\\', "/"))
                .unwrap_or_else(|_| name.clone());
            if out.iter().any(|(_, s)| s.name == name) {
                continue;
            }
            out.push((modified, SaveInfo { name, relative, slot }));
        }
    }
    out.sort_by(|a, b| b.0.cmp(&a.0));
    out.into_iter().map(|(_, s)| s).collect()
}

fn find_file_ci(dir: &Path, names: &[&str]) -> Option<PathBuf> {
    let rd = fs::read_dir(dir).ok()?;
    let wanted: Vec<String> = names.iter().map(|n| n.to_ascii_lowercase()).collect();
    for e in rd.flatten() {
        let fname = e.file_name().to_string_lossy().to_ascii_lowercase();
        if wanted.iter().any(|w| *w == fname) && e.path().is_file() {
            return Some(e.path());
        }
    }
    None
}

/// Locate the DOOM executable and the shareware WAD. Search order:
/// `DSM_DOOM_DIR`, `<exe_dir>\doom`, `<exe_dir>`, `<data_dir>\doom`, and the
/// source/dev layout `doom\doomgeneric\doomgeneric.exe` + `doom\doom1.wad`.
pub fn find_doom_assets() -> Option<(PathBuf, PathBuf)> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    if let Ok(d) = std::env::var("DSM_DOOM_DIR") {
        if !d.trim().is_empty() {
            dirs.push(PathBuf::from(d));
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(parent) = exe.parent() {
            dirs.push(parent.join("doom"));
            dirs.push(parent.to_path_buf());
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        dirs.push(cwd.join("doom"));
        dirs.push(cwd);
    }
    dirs.push(crate::v2config::data_dir().join("doom"));
    dirs.push(PathBuf::from("doom"));
    for d in dirs {
        // Direct layout: doom.exe + doom1.wad in the same folder.
        let exe = find_file_ci(&d, &["doom.exe", "doomgeneric.exe", "dsm-doom.exe"]);
        let wad = find_file_ci(&d, &["doom1.wad", "DOOM1.WAD"]);
        if let (Some(e), Some(w)) = (exe.clone(), wad.clone()) {
            return Some((e, w));
        }
        // Dev layout: <dir>\doomgeneric\doomgeneric.exe and <dir>\doom1.wad
        if let Some(w) = wad {
            let sub = d.join("doomgeneric");
            if let Some(e) = find_file_ci(&sub, &["doom.exe", "doomgeneric.exe"]) {
                return Some((e, w));
            }
        }
        // Direct exe in subfolder and wad in parent already covered; also try
        // <dir>\doom\doom.exe with wad in <dir>\doom1.wad.
        if let Some(w) = find_file_ci(&d, &["doom1.wad"]) {
            let sub = d.join("doom");
            if let Some(e) = find_file_ci(&sub, &["doom.exe", "doomgeneric.exe"]) {
                return Some((e, w));
            }
        }
    }
    None
}

struct WinSearch {
    pid: u32,
    hwnd: HWND,
}

unsafe extern "system" fn enum_windows_cb(hwnd: HWND, lparam: LPARAM) -> i32 {
    let ctx = &mut *(lparam as *mut WinSearch);
    let mut pid = 0u32;
    GetWindowThreadProcessId(hwnd, &mut pid);
    if pid == ctx.pid && IsWindowVisible(hwnd) != 0 {
        ctx.hwnd = hwnd;
        return 0;
    }
    1
}

fn find_window_for_pid(pid: u32) -> isize {
    let mut ctx = WinSearch { pid, hwnd: std::ptr::null_mut() };
    unsafe {
        EnumWindows(Some(enum_windows_cb), &mut ctx as *mut WinSearch as LPARAM);
    }
    ctx.hwnd as isize
}

fn trim_process_working_set(pid: u32) {
    // EmptyWorkingSet on another process needs query + set-quota access;
    // PROCESS_QUERY_LIMITED_INFORMATION alone is not enough.
    const PROCESS_SET_QUOTA: u32 = 0x0100;
    const PROCESS_QUERY_INFORMATION: u32 = 0x0400;
    unsafe {
        let h = OpenProcess(PROCESS_SET_QUOTA | PROCESS_QUERY_INFORMATION, 0, pid);
        if !h.is_null() {
            let _ = K32EmptyWorkingSet(h);
            CloseHandle(h);
        }
    }
}

fn refresh_saves(shared: &Shared) {
    let saves = list_saves();
    let names: Vec<String> = saves.iter().map(|s| s.name.clone()).collect();
    if let Ok(mut d) = shared.doom.lock() {
        d.saves = names;
    }
}

fn latest_slot() -> Option<i32> {
    // Prefer the newest save with a parseable slot number.
    list_saves().into_iter().find_map(|s| s.slot)
}

fn start_doom(shared: &Shared, child_slot: &mut Option<Child>) -> Result<u32, String> {
    let (exe, wad) = find_doom_assets().ok_or_else(|| {
        "Компонент DOOM не найден: нужны doom.exe и DOOM1.WAD в папке doom рядом с программой".to_string()
    })?;
    let dir = saves_dir();
    let continue_req = shared.doom.lock().map(|d| d.continue_requested).unwrap_or(false);
    let slot = if continue_req { latest_slot() } else { None };
    let mut cmd = Command::new(&exe);
    cmd.current_dir(&dir)
        .arg("-iwad")
        .arg(&wad)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if let Some(s) = slot {
        cmd.arg("-loadgame").arg(s.to_string());
    }
    let child = cmd
        .spawn()
        .map_err(|e| format!("Не удалось запустить DOOM ({}): {e}", exe.display()))?;
    let pid = child.id();
    *child_slot = Some(child);
    log::info(format!(
        "DOOM запущен отдельным процессом (PID {pid}){}",
        slot.map(|s| format!(", продолжение с сохранения №{s}")).unwrap_or_default()
    ));
    Ok(pid)
}

fn close_child(child_slot: &mut Option<Child>, _pid: Option<u32>, hwnd: isize) {
    let Some(child) = child_slot.as_mut() else {
        return;
    };
    if matches!(child.try_wait(), Ok(Some(_))) {
        *child_slot = None;
        return;
    }
    if hwnd != 0 {
        unsafe {
            PostMessageW(hwnd as HWND, WM_CLOSE, 0, 0);
        }
        for _ in 0..24 {
            if matches!(child.try_wait(), Ok(Some(_))) {
                *child_slot = None;
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }
    let _ = child.kill();
    let _ = child.wait();
    *child_slot = None;
}

/// Ask DOOM to close gracefully (tray "Свернуть в трей" and similar).
pub fn request_close(shared: &Shared) {
    if let Ok(mut d) = shared.doom.lock() {
        if d.is_alive() {
            d.close_requested = true;
        }
    }
}

/// Close DOOM if it is running and wait until its memory is released.
pub fn close_for_tray(shared: &Shared) {
    if !shared.doom_alive() {
        return;
    }
    log::info("DOOM: закрываем перед сворачиванием в трей (сохранения остаются на диске)");
    request_close(shared);
    let deadline = Instant::now() + Duration::from_millis(2500);
    while shared.doom_alive() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(30));
    }
}

/// Manager thread: launches DOOM on request, tracks its window, suspends it
/// when minimized (trimming its working set), resumes on restore, closes on
/// app exit and publishes state for the web UI.
pub fn run(shared: Arc<Shared>) {
    if !crate::edition::current_policy().include_doom {
        log::info("DOOM отключён в этой редакции");
        return;
    }
    refresh_saves(&shared);
    // Gamepad → DOOM direct channel. Created before any doom.exe can start;
    // cleared (and deactivated on Drop) when the manager thread ends.
    let link = match DoomLink::create() {
        Ok(l) => {
            if let Ok(mut g) = shared.doom_link.lock() {
                *g = Some(l.clone());
            }
            Some(l)
        }
        Err(e) => {
            log::warn(format!(
                "DOOM: не удалось открыть канал геймпада ({e}); геймпад в DOOM работать не будет"
            ));
            None
        }
    };
    let mut child: Option<Child> = None;
    let mut pid: Option<u32> = None;
    let mut hwnd: isize = 0;
    let mut suspended = false;
    let mut last_saves_scan = Instant::now();
    let mut last_hwnd_scan = Instant::now() - Duration::from_secs(1);

    while shared.running.load(std::sync::atomic::Ordering::Relaxed) {
        // ---- process exit / starting ----
        if let Some(c) = child.as_mut() {
            match c.try_wait() {
                Ok(Some(status)) => {
                    log::info(format!("DOOM завершён (код выхода {status})"));
                    child = None;
                    pid = None;
                    hwnd = 0;
                    suspended = false;
                    refresh_saves(&shared);
                    if let Ok(mut d) = shared.doom.lock() {
                        d.phase = "idle".into();
                        d.pid = None;
                        d.hwnd = 0;
                        d.suspended = false;
                        d.ready_until = None;
                    }
                }
                _ => {}
            }
        }
        if child.is_none() {
            let want_close = shared.doom.lock().map(|d| d.close_requested).unwrap_or(false);
            let launch = shared.doom.lock().map(|d| d.launch_requested).unwrap_or(false);
            if want_close {
                if let Ok(mut d) = shared.doom.lock() {
                    d.close_requested = false;
                }
            }
            if launch {
                if let Ok(mut d) = shared.doom.lock() {
                    d.launch_requested = false;
                }
                if let Some(l) = &link {
                    l.reset_session();
                }
                match start_doom(&shared, &mut child) {
                    Ok(new_pid) => {
                        pid = Some(new_pid);
                        hwnd = 0;
                        suspended = false;
                        if let Ok(mut d) = shared.doom.lock() {
                            d.phase = "running".into();
                            d.pid = Some(new_pid);
                            d.hwnd = 0;
                            d.last_error = None;
                            d.suspended = false;
                            d.ready_until = None;
                            d.continue_requested = false;
                        }
                    }
                    Err(e) => {
                        log::error(format!("DOOM не запущен: {e}"));
                        if let Ok(mut d) = shared.doom.lock() {
                            d.phase = "error".into();
                            d.last_error = Some(e);
                            d.launch_requested = false;
                            d.continue_requested = false;
                            d.ready_until = None;
                        }
                    }
                }
            }
        }

        if let (Some(_), Some(p)) = (child.as_ref(), pid) {
            // ---- close request (tray / exit) ----
            let want_close = !shared.running.load(std::sync::atomic::Ordering::Relaxed)
                || shared.doom.lock().map(|d| d.close_requested).unwrap_or(false);
            if want_close {
                if let Ok(mut d) = shared.doom.lock() {
                    d.close_requested = true;
                }
                close_child(&mut child, Some(p), hwnd);
                pid = None;
                hwnd = 0;
                suspended = false;
                refresh_saves(&shared);
                if let Ok(mut d) = shared.doom.lock() {
                    d.phase = "idle".into();
                    d.pid = None;
                    d.hwnd = 0;
                    d.suspended = false;
                    d.close_requested = false;
                    d.ready_until = None;
                }
            } else {
                // ---- find main window ----
                if hwnd == 0 && last_hwnd_scan.elapsed() >= Duration::from_millis(250) {
                    last_hwnd_scan = Instant::now();
                    hwnd = find_window_for_pid(p);
                    if hwnd != 0 {
                        if let Ok(mut d) = shared.doom.lock() {
                            d.hwnd = hwnd;
                        }
                    }
                }
                if hwnd != 0 {
                    let iconic = unsafe { IsIconic(hwnd as HWND) != 0 };
                    if iconic && !suspended {
                        // Cooperative pause: the DOOM window proc skips GDI
                        // presentation while minimized; its process stays
                        // responsive for a normal taskbar restore. We drop its
                        // working set and mark it as suspended for the UI.
                        suspended = true;
                        trim_process_working_set(p);
                        if let Ok(mut d) = shared.doom.lock() {
                            d.phase = "suspended".into();
                            d.suspended = true;
                        }
                        log::info("DOOM свернут: отрисовка остановлена, рабочий набор выгружен");
                    } else if !iconic && suspended {
                        suspended = false;
                        if let Ok(mut d) = shared.doom.lock() {
                            d.phase = "running".into();
                            d.suspended = false;
                        }
                        log::info("DOOM восстановлен после сворачивания");
                    } else if suspended && last_hwnd_scan.elapsed() >= Duration::from_secs(2) {
                        last_hwnd_scan = Instant::now();
                        trim_process_working_set(p);
                    }
                }
            }
        }

        // ---- clear expired "ready" state / refresh saves ----
        if last_saves_scan.elapsed() >= Duration::from_secs(2) {
            last_saves_scan = Instant::now();
            if let Ok(mut d) = shared.doom.lock() {
                if d.phase == "ready" {
                    if let Some(until) = d.ready_until {
                        if Instant::now() >= until {
                            d.phase = "idle".into();
                            d.ready_until = None;
                        }
                    }
                }
            }
            refresh_saves(&shared);
        }

        // ---- expire the "ready" splash state promptly (without waiting for
        // the 2 s save scan) ----
        if let Ok(mut d) = shared.doom.lock() {
            if d.phase == "ready" {
                if let Some(until) = d.ready_until {
                    if Instant::now() >= until {
                        d.phase = "idle".into();
                        d.ready_until = None;
                    }
                }
            }
        }

        std::thread::sleep(Duration::from_millis(40));
    }

    // App exit: close DOOM gracefully.
    if child.is_some() {
        log::info("DOOM: закрываем при выходе из DualSense Mouse");
        close_child(&mut child, pid, hwnd);
        refresh_saves(&shared);
        if let Ok(mut d) = shared.doom.lock() {
            d.phase = "idle".into();
            d.pid = None;
            d.hwnd = 0;
            d.suspended = false;
        }
    }
    if let Ok(mut g) = shared.doom_link.lock() {
        *g = None; // drops the link (and writes "inactive") before the thread ends
    }
    drop(link);
    log::info("Поток DOOM остановлен");
}

/// Test helper: paths of expected files in the bundled dist layout.
#[allow(dead_code)]
pub fn dist_layout_ok(dir: &Path) -> bool {
    dir.join("doom.exe").is_file() && dir.join("DOOM1.WAD").is_file()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dualsense::ControllerState;
    use crate::engine2::Engine;
    use crate::inject2::WinSink;
    use crate::model::ConfigV2;
    use crate::state::{Mode, Shared};
    use std::sync::atomic::Ordering;
    use std::time::{Duration, Instant};

    fn neutral() -> ControllerState {
        ControllerState {
            lx: 128,
            ly: 128,
            rx: 128,
            ry: 128,
            full: true,
            ..ControllerState::default()
        }
    }

    /// End-to-end secret code check: engine receives ↑↑↓↓←→←→× on the focused
    /// settings page, plays the tune and auto-launches the real doom.exe.
    /// Run manually: cargo test live_konami_x_launches_doom -- --ignored --nocapture
    #[test]
    fn doom_link_publishes_held_keys_taps_and_mouse_settings() {
        let link = DoomLink::create().expect("shared memory mapping");
        link.reset_session();
        let mut ds = DoomSettings::default();
        ds.mouse_sensitivity = 1.5;
        ds.mouse_invert_y = true;
        ds.mouse_enabled = false;
        let out = DoomOutput {
            active: true,
            held: vec![0xAD, 0xA3], // UP + FIRE
            taps: vec![13, 121],    // Enter + Y
        };
        link.publish(&out, &ds);
        let s = link.snapshot();
        assert_eq!(s.active, 1);
        assert_eq!(s.held_count, 2);
        assert_eq!(&s.held[..2], &[0xAD, 0xA3]);
        assert_eq!(s.tap_seq, 2);
        assert_eq!(&s.taps[..2], &[13, 121]);
        assert_eq!(s.mouse_enabled, 0);
        assert_eq!(s.mouse_sens_x1000, 1500);
        assert_eq!(s.mouse_invert_y, 1);
        // Inactive release clears held keys but keeps the tap counter.
        link.publish(&DoomOutput { active: false, held: vec![], taps: vec![] }, &ds);
        let s = link.snapshot();
        assert_eq!(s.active, 0);
        assert_eq!(s.held_count, 0);
        assert_eq!(s.tap_seq, 2);
        // New session resets the tap ring so a fresh doom.exe never replays taps.
        link.reset_session();
        let s = link.snapshot();
        assert_eq!(s.tap_seq, 0);
        assert_eq!(s.active, 0);
        // Tap ring wraps after 16 entries.
        let many = DoomOutput { active: true, held: vec![], taps: (0..20).map(|i| 100 + i).collect() };
        link.publish(&many, &ds);
        let s = link.snapshot();
        assert_eq!(s.tap_seq, 20);
        assert_eq!(s.taps[19 % 16], 119);
        // Drop deactivates before unmapping.
        drop(link);
    }

    #[test]
    #[ignore = "plays the Doom tune and starts doom.exe; run manually"]
    fn live_konami_x_launches_doom() {
        let assets = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("dist");
        if !assets.join("doom.exe").is_file() || !assets.join("doom1.wad").is_file() {
            panic!("dist\\doom.exe / doom1.wad not found in {}", assets.display());
        }
        std::env::set_var("DSM_DOOM_DIR", &assets);
        let data_dir = std::env::temp_dir().join(format!("dsm_konami_live_{}", std::process::id()));
        let _ = fs::remove_dir_all(&data_dir);
        let shared = Arc::new(Shared::new(
            ConfigV2::default(),
            data_dir.join("config.json"),
            false,
            None,
        ));
        let sh_mgr = shared.clone();
        let manager = std::thread::spawn(move || run(sh_mgr));
        let mut engine = Engine::new();
        let mut sink = WinSink::new(true, shared.clone());
        let cfg = shared.cfg_arc();
        let profile = cfg.find_profile("desktop").cloned();
        let t0 = Instant::now();
        // Warm-up ticks so the engine's first sync tick does not swallow the
        // first D-pad Up press.
        for warm in 0..3u64 {
            engine.tick(
                t0 + Duration::from_millis(warm * 10),
                Some(&neutral()),
                &cfg,
                Mode::Normal,
                profile.as_ref(),
                true,
                &mut sink,
            );
        }
        let mut t = 50u64;
        let steps: &[fn(&mut ControllerState)] = &[
            |s| s.dpad_up = true,
            |s| s.dpad_up = true,
            |s| s.dpad_down = true,
            |s| s.dpad_down = true,
            |s| s.dpad_left = true,
            |s| s.dpad_right = true,
            |s| s.dpad_left = true,
            |s| s.dpad_right = true,
            |s| s.cross = true,
        ];
        for set in steps {
            let mut st = neutral();
            set(&mut st);
            engine.tick(
                t0 + Duration::from_millis(t),
                Some(&st),
                &cfg,
                Mode::Normal,
                profile.as_ref(),
                true,
                &mut sink,
            );
            t += 40;
            let rel = neutral();
            engine.tick(
                t0 + Duration::from_millis(t),
                Some(&rel),
                &cfg,
                Mode::Normal,
                profile.as_ref(),
                true,
                &mut sink,
            );
            t += 30;
        }
        // Advance past the 2.7 s retro splash + tune; the engine requests DOOM by itself.
        while t < 4300 {
            let rel = neutral();
            engine.tick(
                t0 + Duration::from_millis(t),
                Some(&rel),
                &cfg,
                Mode::Normal,
                profile.as_ref(),
                true,
                &mut sink,
            );
            t += 40;
        }
        // Wait for the manager to spawn doom.exe.
        let deadline = Instant::now() + Duration::from_secs(4);
        loop {
            let phase = shared.doom.lock().unwrap().phase.clone();
            if phase == "running" || phase == "suspended" || phase == "error" {
                break;
            }
            if Instant::now() >= deadline {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let (phase, err, pid) = {
            let d = shared.doom.lock().unwrap();
            (d.phase.clone(), d.last_error.clone(), d.pid)
        };
        eprintln!("live_konami_x_launches_doom: phase={phase} pid={pid:?} err={err:?}");
        assert_eq!(phase, "running", "DOOM did not start: err={err:?}");
        let pid = pid.expect("doom pid");
        let proc_alive = std::process::Command::new("tasklist")
            .args(["/FI", &format!("PID eq {pid}"), "/NH"])
            .output()
            .map(|o| String::from_utf8_lossy(&o.stdout).contains(&pid.to_string()))
            .unwrap_or(false);
        assert!(proc_alive, "doom.exe PID {pid} is not running");
        // Shutdown: manager closes DOOM, save slots on disk stay intact.
        shared.running.store(false, Ordering::Relaxed);
        let _ = manager.join();
        engine.stop(&mut sink);
        let after = shared.doom.lock().unwrap().phase.clone();
        assert_eq!(after, "idle", "DOOM should be closed on shutdown");
        let _ = fs::remove_dir_all(&data_dir);
    }
}
