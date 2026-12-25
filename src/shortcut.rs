//! Desktop / Start Menu shortcuts and the embedded application icon.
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
// Application icon: multi-size ICO embedded into the executable
// ---------------------------------------------------------------------------

/// Optimized multi-size icon (16..256 px) built from the master artwork by
/// `scripts/build-icon.py`. Embedded so the tray and shortcuts always match
/// the executable resource, MSI icon and favicon without depending on extra
/// files next to the binary.
const APP_ICON_ICO: &[u8] = include_bytes!("../installer/assets/dsm.ico");

/// Return the application icon as ICO bytes.
pub fn build_ico() -> Vec<u8> {
    APP_ICON_ICO.to_vec()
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

/// Load the embedded icon file for the tray (falls back to the stock icon).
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
    fn ico_is_valid_multi_size() {
        let ico = build_ico();
        assert_eq!(ico.len(), APP_ICON_ICO.len());
        assert!(ico.len() > 40_000 && ico.len() < 100_000, "unexpected icon size {}", ico.len());
        assert_eq!(&ico[0..6], &[0, 0, 1, 0, 9, 0]);
        let mut sizes = Vec::new();
        for i in 0..9 {
            let e = 6 + i * 16;
            let w = if ico[e] == 0 { 256 } else { ico[e] as usize };
            let h = if ico[e + 1] == 0 { 256 } else { ico[e + 1] as usize };
            assert_eq!(w, h);
            let bytes = u32::from_le_bytes(ico[e + 8..e + 12].try_into().unwrap()) as usize;
            let off = u32::from_le_bytes(ico[e + 12..e + 16].try_into().unwrap()) as usize;
            assert!(off + bytes <= ico.len(), "frame {w} out of range");
            assert!(bytes > 0);
            sizes.push(w);
        }
        assert_eq!(sizes, vec![16, 20, 24, 32, 40, 48, 64, 128, 256]);
        // The 32 px frame is a 32bpp BMP (header + XOR + AND) with an opaque center.
        let idx = sizes.iter().position(|&s| s == 32).unwrap();
        let e = 6 + idx * 16;
        let off = u32::from_le_bytes(ico[e + 12..e + 16].try_into().unwrap()) as usize;
        assert_eq!(u32::from_le_bytes(ico[off..off + 4].try_into().unwrap()), 40);
        let center = off + 40 + (16 * 32 + 16) * 4;
        assert!(ico[center + 3] > 200, "center alpha {}", ico[center + 3]);
        // 128/256 px frames are PNG-compressed to keep the binary small.
        for &s in &[128usize, 256usize] {
            let idx = sizes.iter().position(|&x| x == s).unwrap();
            let e = 6 + idx * 16;
            let off = u32::from_le_bytes(ico[e + 12..e + 16].try_into().unwrap()) as usize;
            assert_eq!(&ico[off..off + 8], b"\x89PNG\r\n\x1a\n");
        }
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
