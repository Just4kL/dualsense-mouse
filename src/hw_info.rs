//! Read-only hardware identity helpers for connected gamepads: VID/PID hex
//! formatting and INF/Service lookup in `HKLM\SYSTEM\CurrentControlSet\Enum`
//! (runs once per controller open — never per report, no kernel hooks).

use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegEnumKeyExW, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_LOCAL_MACHINE,
    KEY_READ, REG_EXPAND_SZ, REG_SZ,
};

pub fn hex4(v: u16) -> String {
    format!("{:04X}", v)
}

fn needle(vid: u16, pid: u16) -> String {
    format!("vid_{:04x}&pid_{:04x}", vid, pid)
}

/// Pure check used by unit tests: registry key names are case-insensitive
/// (`VID_054C&PID_0CE6` or lowercase `vid_054c&pid_0ce6`).
pub fn hw_key_matches(name: &str, vid: u16, pid: u16) -> bool {
    if vid == 0 || pid == 0 {
        return false;
    }
    name.to_ascii_lowercase().contains(&needle(vid, pid))
}

struct RegKey(HKEY);

impl Drop for RegKey {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { RegCloseKey(self.0) };
        }
    }
}

fn open_subkey(parent: HKEY, sub: &str) -> Option<RegKey> {
    let w: Vec<u16> = sub.encode_utf16().chain(std::iter::once(0)).collect();
    let mut h: HKEY = std::ptr::null_mut();
    let rc = unsafe { RegOpenKeyExW(parent, w.as_ptr(), 0, KEY_READ, &mut h) };
    if rc != 0 || h.is_null() {
        None
    } else {
        Some(RegKey(h))
    }
}

fn read_sz(key: HKEY, name: &str) -> String {
    let w: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
    let mut ty: u32 = 0;
    let mut len: u32 = 0;
    let rc = unsafe {
        RegQueryValueExW(
            key,
            w.as_ptr(),
            std::ptr::null(),
            &mut ty,
            std::ptr::null_mut(),
            &mut len,
        )
    };
    if rc != 0 || (ty != REG_SZ && ty != REG_EXPAND_SZ) || len < 2 || len > 32768 {
        return String::new();
    }
    let mut buf = vec![0u8; len as usize];
    let rc2 = unsafe {
        RegQueryValueExW(
            key,
            w.as_ptr(),
            std::ptr::null(),
            &mut ty,
            buf.as_mut_ptr(),
            &mut len,
        )
    };
    if rc2 != 0 {
        return String::new();
    }
    let units: Vec<u16> = buf[..len as usize]
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    let end = units.iter().position(|&c| c == 0).unwrap_or(units.len());
    String::from_utf16_lossy(&units[..end]).trim().to_string()
}

fn enum_subkeys(key: HKEY, max: usize) -> Vec<String> {
    let mut out = Vec::new();
    for idx in 0..max as u32 {
        let mut buf = [0u16; 256];
        let mut len: u32 = 256;
        let rc = unsafe {
            RegEnumKeyExW(
                key,
                idx,
                buf.as_mut_ptr(),
                &mut len,
                std::ptr::null(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        if rc != 0 {
            break;
        }
        let n = (len as usize).min(buf.len());
        out.push(String::from_utf16_lossy(&buf[..n]));
    }
    out
}

/// Find INF filename (e.g. `input.inf` or `oemXX.inf`) and driver service
/// (`HidUsb`, `BTHUSB`, ...) for a HID device VID/PID. Purely best-effort: empty
/// strings when Windows has no matching registry entry (never blocks UI).
pub fn lookup_inf_service(vid: u16, pid: u16) -> (String, String) {
    if vid == 0 || pid == 0 {
        return (String::new(), String::new());
    }
    let roots = [
        r"SYSTEM\CurrentControlSet\Enum\HID",
        r"SYSTEM\CurrentControlSet\Enum\USB",
        r"SYSTEM\CurrentControlSet\Enum\BTHLEDEVICE",
        r"SYSTEM\CurrentControlSet\Enum\BTHENUM",
    ];
    let mut best_service = String::new();
    let mut best_inf = String::new();
    for root in roots {
        let root_w: Vec<u16> = root.encode_utf16().chain(std::iter::once(0)).collect();
        let mut h: HKEY = std::ptr::null_mut();
        let rc = unsafe {
            RegOpenKeyExW(
                HKEY_LOCAL_MACHINE,
                root_w.as_ptr(),
                0,
                KEY_READ,
                &mut h,
            )
        };
        if rc != 0 || h.is_null() {
            continue;
        }
        let root_key = RegKey(h);
        for sub in enum_subkeys(root_key.0, 700) {
            if !hw_key_matches(&sub, vid, pid) {
                continue;
            }
            let Some(vk) = open_subkey(root_key.0, &sub) else { continue };
            for inst in enum_subkeys(vk.0, 64) {
                let Some(ik) = open_subkey(vk.0, &inst) else { continue };
                let inf = read_sz(ik.0, "InfPath");
                let service = read_sz(ik.0, "Service");
                if !service.is_empty() && best_service.is_empty() {
                    best_service = service.clone();
                }
                if !inf.is_empty() && best_inf.is_empty() {
                    best_inf = inf;
                }
                // Fallback: many composite/HID devnodes store InfPath only on the
                // class driver key pointed to by the "Driver" value (`{GUID}\NNNN`).
                if best_inf.is_empty() {
                    let drv = read_sz(ik.0, "Driver");
                    if drv.contains('\\') {
                        let class_sub = format!("SYSTEM\\CurrentControlSet\\Control\\Class\\{}", drv);
                        if let Some(ck) = open_subkey(HKEY_LOCAL_MACHINE, &class_sub) {
                            let ci = read_sz(ck.0, "InfPath");
                            if !ci.is_empty() { best_inf = ci; }
                        }
                    }
                }
                if !best_inf.is_empty() && !best_service.is_empty() {
                    return (best_inf, best_service);
                }
            }
        }
    }
    (best_inf, best_service)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vid_pid_hex_and_matching_are_case_insensitive() {
        assert_eq!(hex4(0x054C), "054C");
        assert_eq!(hex4(0x0CE6), "0CE6");
        assert!(hw_key_matches("VID_054C&PID_0CE6&REV_0100", 0x054C, 0x0CE6));
        assert!(hw_key_matches("hid\\vid_045e&pid_0b12&mi_00", 0x045E, 0x0B12));
        assert!(!hw_key_matches("VID_054C&PID_0CE6", 0x045E, 0x0CE6));
        assert!(!hw_key_matches("VID_054C&PID_0CE6", 0, 0x0CE6));
    }
}
