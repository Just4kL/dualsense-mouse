//! Crash-safe context slot + panic / native exception hooks shared by the core
//! app and extensions. The context is updated continuously by a healthy thread;
//! crash handlers only copy pre-serialized JSON bytes and never log raw input.

use crate::model::{report_from_context, Context, Report, ReportKind, Severity};
use crate::queue::{enqueue_report, pending_dir};
use crate::sanitize::sanitize_text;
use std::cell::UnsafeCell;
use std::fs;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::OnceLock;
use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, GENERIC_WRITE, HANDLE, INVALID_HANDLE_VALUE,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, WriteFile, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL,
};
use windows_sys::Win32::System::Diagnostics::Debug::{
    SetUnhandledExceptionFilter, EXCEPTION_POINTERS,
};
use windows_sys::Win32::System::SystemInformation::GetTickCount;

const SLOT_SIZE: usize = 16 * 1024;

struct ContextSlot {
    bufs: UnsafeCell<[[u8; SLOT_SIZE]; 2]>,
    lens: [AtomicUsize; 2],
    active: AtomicUsize,
}

unsafe impl Sync for ContextSlot {}

static SLOT: ContextSlot = ContextSlot {
    bufs: UnsafeCell::new([[0u8; SLOT_SIZE]; 2]),
    lens: [AtomicUsize::new(0), AtomicUsize::new(0)],
    active: AtomicUsize::new(0),
};

struct ProcessConfig {
    data_dir: PathBuf,
    pending_wide: Vec<u16>,
}

static PROCESS: OnceLock<ProcessConfig> = OnceLock::new();
static HOOKS_INSTALLED: AtomicBool = AtomicBool::new(false);

/// Prepare the pending-report folder and crash-handler path. Call once before
/// `set_context` / `install_crash_hooks`.
pub fn init_process(data_dir: &Path) {
    let pending = pending_dir(data_dir);
    let _ = fs::create_dir_all(&pending);
    let pending_wide: Vec<u16> = pending
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let _ = PROCESS.set(ProcessConfig {
        data_dir: data_dir.to_path_buf(),
        pending_wide,
    });
}

/// Store the latest sanitized snapshot/events in the double-buffered slot.
/// There must be a single writer thread (the reporter thread / extension loop).
pub fn set_context(ctx: &Context) {
    let clean = crate::model::sanitize_context(ctx);
    let Ok(bytes) = serde_json::to_vec(&clean) else { return };
    if bytes.is_empty() || bytes.len() > SLOT_SIZE {
        return;
    }
    let active = SLOT.active.load(Ordering::Acquire) & 1;
    let next = active ^ 1;
    unsafe {
        let base = (*SLOT.bufs.get())[next].as_mut_ptr();
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), base, bytes.len());
    }
    SLOT.lens[next].store(bytes.len(), Ordering::Release);
    SLOT.active.store(next, Ordering::Release);
}

/// Copy the current context bytes from the crash-safe slot.
pub fn read_context_bytes() -> Vec<u8> {
    let active = SLOT.active.load(Ordering::Acquire) & 1;
    let len = SLOT.lens[active].load(Ordering::Acquire).min(SLOT_SIZE);
    if len == 0 {
        return Vec::new();
    }
    let mut out = vec![0u8; len];
    unsafe {
        let src = (*SLOT.bufs.get())[active].as_ptr();
        std::ptr::copy_nonoverlapping(src, out.as_mut_ptr(), len);
    }
    out
}

pub fn current_context() -> Option<Context> {
    let bytes = read_context_bytes();
    if bytes.is_empty() {
        return None;
    }
    serde_json::from_slice(&bytes).ok()
}

/// Build a full report from the last stored context (panic/error paths).
pub fn report_from_current(
    kind: ReportKind,
    severity: Severity,
    title: &str,
    description: &str,
) -> Report {
    let ctx = current_context().unwrap_or_default();
    report_from_context(&ctx, kind, severity, title, description)
}

fn push_ascii(dst: &mut [u16], len: &mut usize, s: &str) -> bool {
    for ch in s.chars() {
        if *len + 1 >= dst.len() {
            return false;
        }
        dst[*len] = ch as u16;
        *len += 1;
    }
    true
}

fn push_hex(dst: &mut [u16], len: &mut usize, mut value: u64, min_digits: usize) -> bool {
    let mut tmp = [0u8; 16];
    let mut n = 0usize;
    loop {
        tmp[n] = b"0123456789abcdef"[(value & 0xF) as usize];
        n += 1;
        value >>= 4;
        if value == 0 && n >= min_digits {
            break;
        }
    }
    while n > 0 {
        if *len + 1 >= dst.len() {
            return false;
        }
        dst[*len] = tmp[n - 1] as u16;
        *len += 1;
        n -= 1;
    }
    true
}

unsafe fn write_all(handle: HANDLE, bytes: &[u8]) {
    if bytes.is_empty() {
        return;
    }
    let mut written: u32 = 0;
    let _ = WriteFile(
        handle,
        bytes.as_ptr(),
        bytes.len() as u32,
        &mut written,
        std::ptr::null_mut(),
    );
}

/// Raw crash writer: no heap allocations, no locks, only Win32 file calls and
/// the pre-serialized context bytes. Produces a `raw_kind=crash` envelope that
/// the next app start converts into a normal pending report.
unsafe fn write_raw_crash(code: u32) {
    let Some(cfg) = PROCESS.get() else { return };
    let active = SLOT.active.load(Ordering::Acquire) & 1;
    let len = SLOT.lens[active].load(Ordering::Acquire).min(SLOT_SIZE);
    if len == 0 || cfg.pending_wide.is_empty() {
        return;
    }
    let mut path = [0u16; 520];
    let mut plen = 0usize;
    let dir = &cfg.pending_wide[..cfg.pending_wide.len().saturating_sub(1)];
    if dir.len() + 60 >= path.len() {
        return;
    }
    path[..dir.len()].copy_from_slice(dir);
    plen += dir.len();
    if !push_ascii(&mut path, &mut plen, "\\crash-raw-")
        || !push_hex(&mut path, &mut plen, std::process::id() as u64, 4)
        || !push_ascii(&mut path, &mut plen, "-")
        || !push_hex(&mut path, &mut plen, GetTickCount() as u64, 8)
        || !push_ascii(&mut path, &mut plen, ".json")
    {
        return;
    }
    path[plen] = 0;
    let handle = CreateFileW(
        path.as_ptr(),
        GENERIC_WRITE,
        0,
        std::ptr::null(),
        CREATE_ALWAYS,
        FILE_ATTRIBUTE_NORMAL,
        std::ptr::null_mut(),
    );
    if handle == INVALID_HANDLE_VALUE || handle.is_null() {
        let _ = GetLastError();
        return;
    }
    write_all(handle, br#"{"raw_kind":"crash","code":"0x"#);
    let mut hex = [0u8; 8];
    for (i, b) in hex.iter_mut().enumerate() {
        *b = b"0123456789abcdef"[((code >> (28 - i * 4)) & 0xF) as usize];
    }
    write_all(handle, &hex);
    write_all(handle, br#"","context":"#);
    let ctx_ptr = (*SLOT.bufs.get())[active].as_ptr();
    write_all(handle, std::slice::from_raw_parts(ctx_ptr, len));
    write_all(handle, b"}");
    CloseHandle(handle);
}

unsafe extern "system" fn exception_filter(info: *const EXCEPTION_POINTERS) -> i32 {
    let mut code: u32 = 0;
    if !info.is_null() {
        let rec = (*info).ExceptionRecord;
        if !rec.is_null() {
            code = (*rec).ExceptionCode as u32;
        }
    }
    write_raw_crash(code);
    0 // EXCEPTION_CONTINUE_SEARCH: write the report, let Windows handle the crash
}

/// Install panic + native unhandled-exception hooks (idempotent).
pub fn install_crash_hooks() {
    if HOOKS_INSTALLED.swap(true, Ordering::SeqCst) {
        return;
    }
    let prev = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let msg = if let Some(s) = info.payload().downcast_ref::<&str>() {
            (*s).to_string()
        } else if let Some(s) = info.payload().downcast_ref::<String>() {
            s.clone()
        } else {
            "panic".to_string()
        };
        let loc = info
            .location()
            .map(|l| format!("{}:{}", l.file(), l.line()))
            .unwrap_or_default();
        let report = report_from_current(
            ReportKind::Crash,
            Severity::Critical,
            "Panic в модуле",
            &format!("Panic: {msg} ({loc})"),
        );
        if let Some(cfg) = PROCESS.get() {
            let _ = enqueue_report(&cfg.data_dir, &report);
        }
        prev(info);
    }));
    unsafe {
        SetUnhandledExceptionFilter(Some(exception_filter));
    }
}

/// Convert raw crash envelopes left by a previous crashed process into normal
/// pending reports (runs at reporter startup and before each send pass).
pub fn ingest_raw_reports(data_dir: &Path) -> Result<usize, String> {
    let dir = pending_dir(data_dir);
    let Ok(rd) = fs::read_dir(&dir) else { return Ok(0) };
    let mut converted = 0usize;
    for entry in rd.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().to_string();
        if !name.starts_with("crash-raw-") || !name.ends_with(".json") {
            continue;
        }
        let parsed: Option<(String, Context)> = fs::read(&path)
            .ok()
            .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
            .and_then(|v| {
                if v.get("raw_kind").and_then(|x| x.as_str()) != Some("crash") {
                    return None;
                }
                let code = v.get("code").and_then(|x| x.as_str()).unwrap_or("unknown").to_string();
                let ctx: Context = serde_json::from_value(v.get("context")?.clone()).ok()?;
                Some((code, ctx))
            });
        let Some((code, ctx)) = parsed else {
            let bad = path.with_extension("json.bad");
            let _ = fs::rename(&path, &bad);
            continue;
        };
        let desc = format!(
            "Процесс завершился аварийно (код исключения {}); отчёт сохранён при следующем запуске.",
            sanitize_text(&code, 24)
        );
        let report = report_from_context(
            &ctx,
            ReportKind::Crash,
            Severity::Critical,
            "Аварийное завершение процесса",
            &desc,
        );
        let Ok(bytes) = serde_json::to_vec(&report) else { continue };
        let tmp = dir.join(format!(".conv-{}-{}.tmp", std::process::id(), converted));
        if fs::write(&tmp, bytes).is_ok() && fs::rename(&tmp, &path).is_ok() {
            converted += 1;
        } else {
            let _ = fs::remove_file(&tmp);
        }
    }
    Ok(converted)
}

/// Convert raw crash envelopes without blocking: used by `Reporter::new`.
pub fn recover_pending_raw(data_dir: &Path) -> usize {
    ingest_raw_reports(data_dir).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Event, Snapshot};
    use std::collections::BTreeMap;

    #[test]
    fn context_slot_roundtrip_and_report_from_context() {
        let mut fields = BTreeMap::new();
        fields.insert("mode".into(), "normal".into());
        fields.insert("typed_text".into(), "must be dropped".into());
        let ctx = Context {
            app_version: "0.2.0-alpha.5".into(),
            module: "app".into(),
            module_version: "0.2.0-alpha.5".into(),
            snapshot: Snapshot { fields },
            events: vec![Event { code: "test.event".into(), detail: "ok".into() }],
        };
        set_context(&ctx);
        let got = current_context().expect("context");
        assert_eq!(got.module, "app");
        assert!(got.snapshot.fields.contains_key("mode"));
        assert!(!got.snapshot.fields.contains_key("typed_text"));
        let report = report_from_current(
            ReportKind::Hang,
            Severity::Critical,
            "Зависание",
            "поток не отвечает",
        );
        assert_eq!(report.module, "app");
        assert!(report.severity.needs_immediate_patch());
        assert!(report.title.contains("Зависание"));
        assert_eq!(report.events.len(), 1);
    }

    #[test]
    fn raw_crash_envelope_is_converted_to_pending_report() {
        let data = std::env::temp_dir().join(format!("dsm_reporter_raw_{}", std::process::id()));
        let _ = fs::remove_dir_all(&data);
        init_process(&data);
        let dir = pending_dir(&data);
        fs::create_dir_all(&dir).unwrap();
        let mut fields = BTreeMap::new();
        fields.insert("mode".into(), "normal".into());
        let ctx = Context {
            app_version: "0.2.0-alpha.5".into(),
            module: "app".into(),
            module_version: "0.2.0-alpha.5".into(),
            snapshot: Snapshot { fields },
            events: vec![],
        };
        let raw = format!(
            r#"{{"raw_kind":"crash","code":"0xc0000005","context":{}}}"#,
            serde_json::to_string(&ctx).unwrap()
        );
        let path = dir.join("crash-raw-1234-00000001.json");
        fs::write(&path, raw).unwrap();
        assert_eq!(recover_pending_raw(&data), 1);
        let report: Report = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert_eq!(report.kind, ReportKind::Crash);
        assert_eq!(report.severity, Severity::Critical);
        assert!(report.description.contains("0xc0000005"));
        assert_eq!(report.module, "app");
        assert!(report.snapshot.fields.contains_key("mode"));
        let _ = fs::remove_dir_all(&data);
    }
}
