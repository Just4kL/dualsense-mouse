//! Desktop / Start Menu shortcuts and a small application icon.
//!
//! The app has no main window, so a visible desktop shortcut is the reliable
//! way back to the browser settings (the tray icon can hide in the Windows 11
//! overflow area). Shortcuts are created through the native Shell Link COM
//! interfaces (IShellLinkW + IPersistFile), without PowerShell or Python.

use crate::log;
use std::ffi::c_void;
use std::fs;
use std::path::{Path, PathBuf};

type Hr = i32;
type FnRelease = unsafe extern "system" fn(*mut c_void) -> u32;
type FnSetStr = unsafe extern "system" fn(*mut c_void, *const u16) -> Hr;
type FnSetIcon = unsafe extern "system" fn(*mut c_void, *const u16, i32) -> Hr;
type FnQi = unsafe extern "system" fn(*mut c_void, *const windows_sys::core::GUID, *mut *mut c_void) -> Hr;
type FnSave = unsafe extern "system" fn(*mut c_void, *const u16, i32) -> Hr;

#[repr(C)]
struct IShellLinkWVtbl {
    query_interface: FnQi,
    add_ref: usize,
    release: FnRelease,
    get_path: usize,
    get_idlist: usize,
    set_idlist: usize,
    get_description: usize,
    set_description: FnSetStr,
    get_working_directory: usize,
    set_working_directory: FnSetStr,
    get_arguments: usize,
    set_arguments: FnSetStr,
    get_hotkey: usize,
    set_hotkey: usize,
    get_show_cmd: usize,
    set_show_cmd: usize,
    get_icon_location: usize,
    set_icon_location: FnSetIcon,
    set_relative_path: usize,
    resolve: usize,
    set_path: FnSetStr,
}

#[repr(C)]
struct IPersistFileVtbl {
    query_interface: usize,
    add_ref: usize,
    release: FnRelease,
    get_class_id: usize,
    is_dirty: usize,
    load: usize,
    save: FnSave,
}

// ---------------------------------------------------------------------------
// Application icon (32x32 32bpp ICO, generated in memory)
// ---------------------------------------------------------------------------

const ICON_SIZE: i32 = 32;

struct Canvas {
    w: i32,
    h: i32,
    /// Straight RGBA floats 0..1, top-down.
    px: Vec<[f32; 4]>,
}

impl Canvas {
    fn new(w: i32, h: i32) -> Self {
        Self { w, h, px: vec![[0.0; 4]; (w * h) as usize] }
    }

    fn blend(&mut self, x: i32, y: i32, rgb: (f32, f32, f32), cov: f32) {
        if x < 0 || y < 0 || x >= self.w || y >= self.h || cov <= 0.0 {
            return;
        }
        let a = cov.clamp(0.0, 1.0);
        let p = &mut self.px[(y * self.w + x) as usize];
        let da = p[3];
        let out_a = a + da * (1.0 - a);
        if out_a <= 1e-6 {
            return;
        }
        p[0] = (rgb.0 * a + p[0] * da * (1.0 - a)) / out_a;
        p[1] = (rgb.1 * a + p[1] * da * (1.0 - a)) / out_a;
        p[2] = (rgb.2 * a + p[2] * da * (1.0 - a)) / out_a;
        p[3] = out_a;
    }

    fn round_rect(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, r: f32, rgb: (f32, f32, f32), alpha: f32) {
        let r = r.max(0.0).min((x1 - x0) / 2.0).min((y1 - y0) / 2.0);
        for py in 0..self.h {
            for px in 0..self.w {
                let cx = px as f32 + 0.5;
                let cy = py as f32 + 0.5;
                if cx < x0 - 0.5 || cx > x1 + 0.5 || cy < y0 - 0.5 || cy > y1 + 0.5 {
                    continue;
                }
                let dx = (x0 + r - cx).max(0.0).max(cx - (x1 - r));
                let dy = (y0 + r - cy).max(0.0).max(cy - (y1 - r));
                let dist = dx.hypot(dy);
                let cov = if r <= 0.01 {
                    if cx >= x0 && cx <= x1 && cy >= y0 && cy <= y1 { 1.0 } else { 0.0 }
                } else {
                    (r - dist + 0.5).clamp(0.0, 1.0)
                };
                self.blend(px, py, rgb, cov * alpha);
            }
        }
    }

    fn circle(&mut self, cx: f32, cy: f32, r: f32, rgb: (f32, f32, f32), alpha: f32) {
        for py in 0..self.h {
            for px in 0..self.w {
                let d = ((px as f32 + 0.5) - cx).hypot((py as f32 + 0.5) - cy);
                let cov = (r - d + 0.5).clamp(0.0, 1.0);
                self.blend(px, py, rgb, cov * alpha);
            }
        }
    }
}

/// Render the purple rounded-square gamepad icon into an ICO byte vector.
pub fn build_ico() -> Vec<u8> {
    let mut c = Canvas::new(ICON_SIZE, ICON_SIZE);
    let purple = (0.42, 0.35, 0.96);
    let gradient2 = (0.31, 0.27, 0.86);
    c.round_rect(2.0, 2.0, 30.0, 30.0, 7.0, purple, 1.0);
    // subtle bottom shade
    c.round_rect(2.0, 17.0, 30.0, 30.0, 7.0, gradient2, 0.35);

    let white = (0.95, 0.96, 1.0);
    // Gamepad grips + body.
    c.circle(9.0, 21.0, 3.6, white, 1.0);
    c.circle(23.0, 21.0, 3.6, white, 1.0);
    c.round_rect(5.5, 11.5, 26.5, 21.5, 4.8, white, 1.0);
    // Touchpad
    c.round_rect(13.5, 12.6, 18.5, 15.0, 0.9, (0.42, 0.35, 0.96), 0.95);
    // D-pad cutout
    c.round_rect(7.4, 15.9, 13.0, 17.7, 0.7, (0.31, 0.27, 0.86), 1.0);
    c.round_rect(9.3, 14.0, 11.1, 19.6, 0.7, (0.31, 0.27, 0.86), 1.0);
    // Face buttons (blue dots)
    let blue = (0.38, 0.65, 0.98);
    c.circle(20.6, 15.0, 1.0, blue, 1.0);
    c.circle(22.3, 16.6, 1.0, blue, 1.0);
    c.circle(20.6, 18.2, 1.0, blue, 1.0);
    c.circle(18.9, 16.6, 1.0, blue, 1.0);

    let xor: Vec<u8> = {
        let mut v = Vec::with_capacity((ICON_SIZE * ICON_SIZE * 4) as usize);
        for y in (0..ICON_SIZE).rev() {
            for x in 0..ICON_SIZE {
                let p = c.px[(y * ICON_SIZE + x) as usize];
                v.push((p[2].clamp(0.0, 1.0) * 255.0).round() as u8);
                v.push((p[1].clamp(0.0, 1.0) * 255.0).round() as u8);
                v.push((p[0].clamp(0.0, 1.0) * 255.0).round() as u8);
                v.push((p[3].clamp(0.0, 1.0) * 255.0).round() as u8);
            }
        }
        v
    };
    let and_mask = vec![0u8; 32 * 4]; // 32 rows * 4 bytes, opaque
    let bitmap = 40 + xor.len() + and_mask.len();
    let mut ico = Vec::with_capacity(22 + bitmap);
    // ICONDIR
    ico.extend_from_slice(&0u16.to_le_bytes());
    ico.extend_from_slice(&1u16.to_le_bytes());
    ico.extend_from_slice(&1u16.to_le_bytes());
    // ICONDIRENTRY
    ico.push(32);
    ico.push(32);
    ico.push(0);
    ico.push(0);
    ico.extend_from_slice(&1u16.to_le_bytes());
    ico.extend_from_slice(&32u16.to_le_bytes());
    ico.extend_from_slice(&(bitmap as u32).to_le_bytes());
    ico.extend_from_slice(&22u32.to_le_bytes());
    // BITMAPINFOHEADER: height is doubled for XOR + AND masks.
    ico.extend_from_slice(&40u32.to_le_bytes());
    ico.extend_from_slice(&32i32.to_le_bytes());
    ico.extend_from_slice(&64i32.to_le_bytes());
    ico.extend_from_slice(&1u16.to_le_bytes());
    ico.extend_from_slice(&32u16.to_le_bytes());
    ico.extend_from_slice(&0u32.to_le_bytes());
    ico.extend_from_slice(&((xor.len() + and_mask.len()) as u32).to_le_bytes());
    ico.extend_from_slice(&[0u8; 16]);
    ico.extend_from_slice(&xor);
    ico.extend_from_slice(&and_mask);
    ico
}

pub fn icon_path() -> PathBuf {
    crate::v2config::data_dir().join("dsm.ico")
}

fn ensure_icon() -> PathBuf {
    let path = icon_path();
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let data = build_ico();
    if fs::read(&path).map(|d| d != data).unwrap_or(true) {
        let tmp = path.with_extension("ico.tmp");
        if fs::write(&tmp, &data).is_ok() {
            let _ = fs::rename(&tmp, &path);
        }
    }
    path
}

/// Load the generated icon file for the tray (falls back to the stock icon).
pub fn load_icon() -> windows_sys::Win32::UI::WindowsAndMessaging::HICON {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        LoadIconW, LoadImageW, IDI_APPLICATION, IMAGE_ICON, LR_DEFAULTSIZE, LR_LOADFROMFILE,
    };
    let path = ensure_icon();
    let w = crate::win::to_wide(&path.to_string_lossy());
    let h = unsafe {
        LoadImageW(
            std::ptr::null_mut(),
            w.as_ptr(),
            IMAGE_ICON,
            32,
            32,
            LR_LOADFROMFILE | LR_DEFAULTSIZE,
        )
    };
    if !h.is_null() {
        return h;
    }
    unsafe { LoadIconW(std::ptr::null_mut(), IDI_APPLICATION) }
}

// ---------------------------------------------------------------------------
// Shell Link COM (IShellLinkW + IPersistFile)
// ---------------------------------------------------------------------------

fn create_link(
    link_path: &Path,
    target: &Path,
    args: &str,
    workdir: &Path,
    description: &str,
    icon: Option<&Path>,
) -> Result<(), String> {
    use windows_sys::Win32::System::Com::CoCreateInstance;
    const CLSID_SHELL_LINK: u128 = 0x0002_1401_0000_0000_c000_0000_0000_0046;
    const IID_ISHELL_LINK_W: u128 = 0x0002_14f9_0000_0000_c000_0000_0000_0046;
    const IID_IPERSIST_FILE: u128 = 0x0000_010b_0000_0000_c000_0000_0000_0046;
    let clsid = windows_sys::core::GUID::from_u128(CLSID_SHELL_LINK);
    let iid_link = windows_sys::core::GUID::from_u128(IID_ISHELL_LINK_W);
    let iid_file = windows_sys::core::GUID::from_u128(IID_IPERSIST_FILE);

    unsafe {
        let _ = windows_sys::Win32::System::Com::CoInitializeEx(std::ptr::null(), 0x2);
        let mut link: *mut c_void = std::ptr::null_mut();
        let hr = CoCreateInstance(
            &clsid,
            std::ptr::null_mut(),
            1, // CLSCTX_INPROC_SERVER
            &iid_link,
            &mut link,
        );
        if hr < 0 || link.is_null() {
            return Err(format!("CoCreateInstance(ShellLink) hr=0x{hr:08X}"));
        }
        let vtbl = &**(link as *const *const IShellLinkWVtbl);
        let wt = crate::win::to_wide(&target.to_string_lossy());
        let wa = crate::win::to_wide(args);
        let wd = crate::win::to_wide(&workdir.to_string_lossy());
        let wdesc = crate::win::to_wide(description);
        let mut first_err = 0i32;
        let mut check = |hr: Hr, slot: &str| {
            if hr < 0 {
                log::warn(format!("Ярлык: {slot} hr=0x{hr:08X}"));
                if first_err == 0 {
                    first_err = hr;
                }
            }
        };
        check((vtbl.set_path)(link, wt.as_ptr()), "SetPath");
        check((vtbl.set_arguments)(link, wa.as_ptr()), "SetArguments");
        check((vtbl.set_working_directory)(link, wd.as_ptr()), "SetWorkingDirectory");
        check((vtbl.set_description)(link, wdesc.as_ptr()), "SetDescription");
        if let Some(ic) = icon {
            let wi = crate::win::to_wide(&ic.to_string_lossy());
            check((vtbl.set_icon_location)(link, wi.as_ptr(), 0), "SetIconLocation");
        }
        // IPersistFile::Save
        let mut persist: *mut c_void = std::ptr::null_mut();
        let hr = (vtbl.query_interface)(link, &iid_file, &mut persist);
        if hr < 0 || persist.is_null() {
            (vtbl.release)(link);
            return Err(format!("QueryInterface(IPersistFile) hr=0x{hr:08X}"));
        }
        let pvtbl = &**(persist as *const *const IPersistFileVtbl);
        if let Some(parent) = link_path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let wl = crate::win::to_wide(&link_path.to_string_lossy());
        let save_hr = (pvtbl.save)(persist, wl.as_ptr(), 0);
        (pvtbl.release)(persist);
        (vtbl.release)(link);
        if save_hr < 0 {
            return Err(format!("IPersistFile::Save hr=0x{save_hr:08X}"));
        }
        if first_err < 0 {
            return Err(format!("часть свойств ярлыка не задана (hr=0x{first_err:08X})"));
        }
        Ok(())
    }
}

fn desktop_dir() -> Option<PathBuf> {
    use windows_sys::Win32::System::Com::CoTaskMemFree;
    use windows_sys::Win32::UI::Shell::{SHGetKnownFolderPath, FOLDERID_Desktop};
    unsafe {
        let mut p: *mut u16 = std::ptr::null_mut();
        let hr = SHGetKnownFolderPath(&FOLDERID_Desktop, 0, std::ptr::null_mut(), &mut p);
        if hr < 0 || p.is_null() {
            return None;
        }
        let mut len = 0usize;
        while *p.add(len) != 0 {
            len += 1;
        }
        let s = String::from_utf16_lossy(std::slice::from_raw_parts(p, len));
        CoTaskMemFree(p as *const c_void);
        if s.trim().is_empty() {
            None
        } else {
            Some(PathBuf::from(s))
        }
    }
}

fn start_menu_dir() -> Option<PathBuf> {
    let appdata = std::env::var("APPDATA").ok()?;
    Some(
        PathBuf::from(appdata)
            .join("Microsoft")
            .join("Windows")
            .join("Start Menu")
            .join("Programs"),
    )
}

/// Create/refresh the desktop and Start Menu shortcuts to this executable.
/// Idempotent; returns the paths that were successfully written.
pub fn ensure_shortcuts() -> Vec<PathBuf> {
    let exe = match std::env::current_exe() {
        Ok(p) => p,
        Err(e) => {
            log::warn(format!("Ярлыки: не удалось определить путь exe: {e}"));
            return Vec::new();
        }
    };
    let workdir = exe.parent().map(Path::to_path_buf).unwrap_or_else(|| PathBuf::from("."));
    let icon = ensure_icon();
    let mut created = Vec::new();
    let mut dirs: Vec<PathBuf> = Vec::new();
    if let Some(d) = desktop_dir() {
        dirs.push(d);
    } else {
        log::warn("Ярлыки: не удалось определить папку рабочего стола");
    }
    if let Some(d) = start_menu_dir() {
        dirs.push(d);
    }
    for dir in dirs {
        let link = dir.join("DualSense Mouse.lnk");
        match create_link(
            &link,
            &exe,
            "",
            &workdir,
            "DualSense Mouse — настройки в браузере",
            Some(&icon),
        ) {
            Ok(()) => {
                log::info(format!("Ярлык создан: {}", link.display()));
                created.push(link);
            }
            Err(e) => log::warn(format!("Ярлык {} не создан: {e}", link.display())),
        }
    }
    created
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ico_is_valid_32x32_and_has_alpha() {
        let ico = build_ico();
        assert_eq!(ico.len(), 22 + 40 + 32 * 32 * 4 + 32 * 4);
        assert_eq!(&ico[0..6], &[0, 0, 1, 0, 1, 0]);
        assert_eq!(ico[6], 32);
        assert_eq!(ico[7], 32);
        let offset = u32::from_le_bytes(ico[18..22].try_into().unwrap()) as usize;
        assert_eq!(offset, 22);
        let xor_off = 22 + 40;
        let center = xor_off + (16 * 32 + 16) * 4;
        assert!(ico[center + 3] > 200, "center alpha {}", ico[center + 3]);
        let corner = xor_off + 3;
        assert_eq!(ico[corner + 3], 0, "corner must be transparent");
    }

    #[test]
    fn icon_file_roundtrip_in_temp() {
        let ico = build_ico();
        let p = std::env::temp_dir().join(format!("dsm_ico_test_{}.ico", std::process::id()));
        std::fs::write(&p, &ico).unwrap();
        assert_eq!(std::fs::read(&p).unwrap(), ico);
        let _ = std::fs::remove_file(&p);
    }
}
