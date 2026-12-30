//! Standalone security module: PIN gate for updates + release signature checks.
//!
//! This file is compiled into BOTH the main application and the separate
//! `dsm-security.exe` helper (the helper includes it via `#[path = ...]`, so it
//! must stay self-contained: no `crate::` references).
//!
//! What it provides:
//! * `PinStore`: 4-digit PIN verifier using Argon2id (64 MiB, t=3, p=1 —
//!   deliberately much stronger than a plain SHA-256 hash) with a per-PIN
//!   random 128-bit salt, constant-time comparison and failed-attempt lockout.
//!   The verifier record is additionally encrypted with Windows DPAPI
//!   (current-user scope, integrity-protected) and never stores the PIN itself.
//! * Native protected PIN prompt (`dsm-security.exe`): a separate native Win32
//!   window (not browser DOM, no clipboard, password-masked numeric edit,
//!   excluded from screen capture via SetWindowDisplayAffinity). The main app
//!   only trusts this helper after verifying its RSA-3072 PSS signature with
//!   the pinned public key; a missing/tampered helper blocks updates (fail
//!   closed), so the gate cannot be silently disabled by editing one file.
//! * RSA-3072 PSS/SHA-256 verification (pinned key) for the update manifest,
//!   the main executable and the security helper. Private keys live outside
//!   the repository (scripts/new-update-signing-key.ps1).
//!
//! Honest threat model: a local attacker who can execute code as the same user
//! and patch the running process in memory cannot be fully stopped by a
//! user-mode application without OS/hardware isolation. A 4-digit PIN also has
//! only 10,000 combinations; Argon2id + DPAPI + lockout + signed helper raise
//! the bar substantially, but for payments the server-side verification /
//! Windows Hello / TPM-backed attestation must remain the source of truth.

#![allow(dead_code)] // compiled into both the main app and dsm-security.exe; each uses a subset

use argon2::{Algorithm, Argon2, Params, Version};
use serde::{Deserialize, Serialize};
use zeroize::Zeroize;

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::ffi::c_void;
use std::fs;
use std::io::Write;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use windows_sys::Win32::Foundation::{
    GetLastError, HWND, LPARAM, LRESULT, LocalFree, POINT, RECT, WPARAM,
};
use windows_sys::Win32::Graphics::Gdi::{
    CreateFontW, CreateSolidBrush, DeleteObject, GetMonitorInfoW, GetSysColorBrush, InvalidateRect,
    MonitorFromPoint, SetBkColor, SetTextColor, UpdateWindow, HBRUSH, HDC, HFONT,
    CLEARTYPE_QUALITY, DEFAULT_CHARSET, FW_NORMAL, FW_SEMIBOLD, MONITORINFO,
    MONITOR_DEFAULTTONEAREST,
};
use windows_sys::Win32::Security::Cryptography::{
    BCryptCloseAlgorithmProvider, BCryptCreateHash, BCryptDestroyHash, BCryptDestroyKey,
    BCryptFinishHash, BCryptGetProperty, BCryptHashData, BCryptImportKeyPair,
    BCryptOpenAlgorithmProvider, BCryptVerifySignature, BCryptGenRandom, BCRYPT_ALG_HANDLE,
    BCRYPT_HASH_HANDLE, BCRYPT_KEY_HANDLE, BCRYPT_OBJECT_LENGTH, BCRYPT_PAD_PSS,
    BCRYPT_PSS_PADDING_INFO, BCRYPT_RSA_ALGORITHM, BCRYPT_RSAPUBLIC_BLOB, BCRYPT_SHA256_ALGORITHM,
    BCRYPT_USE_SYSTEM_PREFERRED_RNG, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
    CryptProtectData, CryptUnprotectData,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
use windows_sys::Win32::UI::HiDpi::{
    GetDpiForSystem, GetDpiForWindow, SetProcessDpiAwareness, SetProcessDpiAwarenessContext,
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, PROCESS_PER_MONITOR_DPI_AWARE,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetFocus, SetFocus, VK_BACK, VK_ESCAPE, VK_RETURN,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AdjustWindowRectEx, BringWindowToTop, CreateWindowExW, DefWindowProcW,
    DestroyWindow, DispatchMessageW, GetCursorPos, GetForegroundWindow, GetMessageW,
    GetSystemMetrics, GetWindowTextLengthW, GetWindowTextW, GetWindowThreadProcessId,
    IsDialogMessageW, MessageBoxW, PostMessageW, PostQuitMessage,
    RegisterClassExW, SendMessageW, SetForegroundWindow, SetWindowDisplayAffinity, SetWindowPos,
    SetWindowTextW, ShowWindow, TranslateMessage, BN_CLICKED, BS_DEFPUSHBUTTON, BS_PUSHBUTTON,
    ES_AUTOHSCROLL, ES_CENTER, ES_NUMBER, ES_PASSWORD, HWND_TOPMOST, MB_ICONERROR,
    MB_OK, MB_TOPMOST, MSG, SM_CXSCREEN, SM_CYSCREEN, SM_REMOTESESSION, SW_SHOW,
    WDA_EXCLUDEFROMCAPTURE, WM_CHAR, WM_CLOSE, WM_COMMAND, WM_CTLCOLOREDIT, WM_CTLCOLORSTATIC,
    WM_DESTROY, WM_KEYDOWN, WM_SETFONT, WNDCLASSEXW, WS_BORDER, WS_CAPTION,
    WS_CHILD, WS_CLIPCHILDREN, WS_EX_APPWINDOW, WS_EX_CLIENTEDGE, WS_EX_TOPMOST, WS_POPUP, WS_SYSMENU, WS_TABSTOP,
    WS_VISIBLE,
};

// Edit control messages / constants not exported by the enabled windows-sys features.
const EM_SETSEL: u32 = 0x00B1;
const EM_SETLIMITTEXT: u32 = 0x00C5;
const COLOR_WINDOW_INDEX: i32 = 5; // COLOR_WINDOW
const COLOR_WINDOW_BRUSH: usize = 6; // COLOR_WINDOW (5) + 1

// ---------------------------------------------------------------------------
// Pinned release public key (RSA-3072). Keep in sync with
// scripts/new-update-signing-key.ps1 output.
// ---------------------------------------------------------------------------

pub const UPDATE_SIGNING_MODULUS_HEX: &str = "c93b6c966093be641e034c363c96005706c99c1f0fecec86f2c4ce7e57406ab230831eefef26f19f82740df917bfb7ee6a70030f14b841fe59e8b7ba9589dc4d8c0f693ea9c28b6fbe6aaceaf3f378946bd632edb5de18d4004895e7b586f505d4138a1ee1d986a8bc5eda9ebf038c934f29aa4d3f06ca71439350fa6c60646d3d59f9aa7f570e7e76430b1fd0ca47bf9b5808a4f952f8fbc4c31eadcee6feee6ce90c5c9b833ee44267ef7c4b096d7605fe933a81053834e5a0d13d86c88f94cfe3c5b6ae15e9b8854b1e517d9d3436a2e5b3de8a8d270a10233dcbe12c8bf687800b62866506306045ef274855d34fe76892d4162fec687841f81d9c8652fe4ebe98ec3571cbe42f7c36f4047779de47dd3f10b843242e90e2b3a43312b4f0cd9a95d7447549698957e1327d2fd5d9d6f7a035a12ecbdd62a401d690e6aa1e6d459c165fb14531cab8680036ba78b5764f83284b2be3c4d44f42c815340ddfbd10e3b4584f661251c6cd54f6f1d75987764d5f5282c7611c248ba810e09d4d";
pub const UPDATE_SIGNING_EXPONENT_HEX: &str = "010001";

/// One pinned RSA public key in a rotation ring. `id` is the first 8 hex
/// characters of SHA-256(public modulus) with an `update-`/`license-` prefix.
#[derive(Clone, Copy, Debug)]
pub struct PinnedRsaKey {
    pub id: &'static str,
    pub modulus_hex: &'static str,
    pub exponent_hex: &'static str,
}

/// Current update-signing key id (see `scripts/new-update-signing-key.ps1`).
pub const UPDATE_SIGNING_KEY_ID: &str = "update-5eb46e9a";
/// Trusted update-signing keys (rotation ring). To rotate: add the next public
/// key here, ship an update signed by a key already in this ring, then switch
/// signing to the new private key; drop old keys only in a later release after
/// the rollout. Every key in the ring is accepted for legacy raw signatures and
/// for `DSM-SIG2 key_id=<id>` envelopes.
pub const UPDATE_SIGNING_KEYS: &[PinnedRsaKey] = &[PinnedRsaKey {
    id: UPDATE_SIGNING_KEY_ID,
    modulus_hex: UPDATE_SIGNING_MODULUS_HEX,
    exponent_hex: UPDATE_SIGNING_EXPONENT_HEX,
}];
/// First line prefix of the key-id-tagged signature envelope (0.2.11-beta).
pub const SIGNATURE_ENVELOPE_PREFIX: &str = "DSM-SIG2 key_id=";

/// Ids of all pinned update-signing keys (for `/api/about`, logs and tests).
pub fn update_signing_key_ids() -> Vec<&'static str> {
    UPDATE_SIGNING_KEYS.iter().map(|key| key.id).collect()
}
const UPDATE_SIGNATURE_DOMAIN: &[u8] = b"DSM-UPDATE-MANIFEST-V1\0";
const APP_SIGNATURE_DOMAIN: &[u8] = b"DSM-APP-EXECUTABLE-V1\0";
const HELPER_SIGNATURE_DOMAIN: &[u8] = b"DSM-SECURITY-MODULE-V1\0";
const MAX_BINARY_BYTES: u64 = 64 * 1024 * 1024;
const MAX_SIGNATURE_BYTES: u64 = ROTATION_MAX_ENVELOPE_BYTES as u64;
const HELPER_EXE: &str = "dsm-security.exe";
const HELPER_SIG: &str = "dsm-security.sig";
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

// ---------------------------------------------------------------------------
// Pin policy / storage constants
// ---------------------------------------------------------------------------

pub const PIN_LEN: usize = 4;
const PIN_RECORD_VERSION: u32 = 1;
const PIN_FILE_MAGIC: &[u8; 8] = b"DSMPSEC1";
const DPAPI_ENTROPY: &[u8] = b"DualSenseMouse.PinVerifier.v1";
pub const ARGON2_MEM_KIB: u32 = 64 * 1024;
pub const ARGON2_ITERS: u32 = 3;
pub const ARGON2_LANES: u32 = 1;
pub const PIN_MAX_ATTEMPTS: u32 = 5;
const PIN_LOCK_BASE_SECS: u64 = 30;
const PIN_LOCK_MAX_SECS: u64 = 15 * 60;

#[derive(Clone, Debug, Serialize, Deserialize)]
struct PinRecord {
    version: u32,
    kdf: String,
    mem_kib: u32,
    iters: u32,
    lanes: u32,
    salt_hex: String,
    verifier_hex: String,
    failed_attempts: u32,
    lock_stage: u32,
    lock_until_unix: u64,
    created_unix: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PinVerify {
    Ok,
    Wrong { remaining: u32 },
    Locked { retry_after_secs: u64 },
    NotConfigured,
}

// ---------------------------------------------------------------------------
// Small helpers
// ---------------------------------------------------------------------------

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn to_hex(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push_str(&format!("{b:02x}"));
    }
    s
}

fn from_hex(s: &str) -> Option<Vec<u8>> {
    if s.is_empty() || s.len() % 2 != 0 {
        return None;
    }
    let mut out = Vec::with_capacity(s.len() / 2);
    let bytes = s.as_bytes();
    for pair in bytes.chunks_exact(2) {
        let hi = (pair[0] as char).to_digit(16)?;
        let lo = (pair[1] as char).to_digit(16)?;
        out.push(((hi << 4) | lo) as u8);
    }
    Some(out)
}

fn random_bytes(len: usize) -> Result<Vec<u8>, String> {
    let mut buf = vec![0u8; len];
    let ok = unsafe {
        BCryptGenRandom(
            std::ptr::null_mut(),
            buf.as_mut_ptr(),
            buf.len() as u32,
            BCRYPT_USE_SYSTEM_PREFERRED_RNG,
        )
    } == 0;
    if !ok {
        return Err("не удалось получить криптостойкие случайные байты".into());
    }
    Ok(buf)
}

pub fn valid_pin_format(pin: &str) -> bool {
    pin.len() == PIN_LEN && pin.bytes().all(|b| b.is_ascii_digit())
}

fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

// ---------------------------------------------------------------------------
// Argon2id verifier
// ---------------------------------------------------------------------------

fn derive_verifier(
    pin: &[u8],
    salt: &[u8],
    mem_kib: u32,
    iters: u32,
    lanes: u32,
) -> Result<[u8; 32], String> {
    let params = Params::new(mem_kib, iters, lanes, Some(32))
        .map_err(|_| "некорректные параметры Argon2id".to_string())?;
    let argon = Argon2::new(Algorithm::Argon2id, Version::V0x13, params);
    let mut out = [0u8; 32];
    argon
        .hash_password_into(pin, salt, &mut out)
        .map_err(|_| "ошибка Argon2id".to_string())?;
    Ok(out)
}

// ---------------------------------------------------------------------------
// DPAPI-protected verifier storage
// ---------------------------------------------------------------------------

fn dpapi_protect(plain: &[u8]) -> Result<Vec<u8>, String> {
    let in_blob = CRYPT_INTEGER_BLOB {
        cbData: plain.len() as u32,
        pbData: plain.as_ptr() as *mut u8,
    };
    let entropy = CRYPT_INTEGER_BLOB {
        cbData: DPAPI_ENTROPY.len() as u32,
        pbData: DPAPI_ENTROPY.as_ptr() as *mut u8,
    };
    let mut out = CRYPT_INTEGER_BLOB::default();
    let ok = unsafe {
        CryptProtectData(
            &in_blob,
            std::ptr::null(),
            &entropy,
            std::ptr::null(),
            std::ptr::null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out,
        )
    };
    if ok == 0 || out.pbData.is_null() {
        return Err(format!("DPAPI CryptProtectData: код {}", unsafe { GetLastError() }));
    }
    let result = unsafe { std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec() };
    unsafe {
        LocalFree(out.pbData as *mut c_void);
    }
    Ok(result)
}

fn dpapi_unprotect(cipher: &[u8]) -> Result<Vec<u8>, String> {
    let in_blob = CRYPT_INTEGER_BLOB {
        cbData: cipher.len() as u32,
        pbData: cipher.as_ptr() as *mut u8,
    };
    let entropy = CRYPT_INTEGER_BLOB {
        cbData: DPAPI_ENTROPY.len() as u32,
        pbData: DPAPI_ENTROPY.as_ptr() as *mut u8,
    };
    let mut out = CRYPT_INTEGER_BLOB::default();
    let ok = unsafe {
        CryptUnprotectData(
            &in_blob,
            std::ptr::null_mut(),
            &entropy,
            std::ptr::null(),
            std::ptr::null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out,
        )
    };
    if ok == 0 || out.pbData.is_null() {
        return Err(format!("DPAPI CryptUnprotectData: код {}", unsafe { GetLastError() }));
    }
    let result = unsafe { std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec() };
    unsafe {
        LocalFree(out.pbData as *mut c_void);
    }
    Ok(result)
}

pub fn pin_store_path(data_dir: &Path) -> PathBuf {
    data_dir.join("security").join("pin.dat")
}

/// Separate enrollment marker: deleting `pin.dat` alone must NOT reset the
/// gate to first-time setup (which would let someone enroll a fresh PIN).
pub fn pin_marker_path(data_dir: &Path) -> PathBuf {
    data_dir.join("security").join("pin.enrolled")
}

/// True once a PIN was enrolled (used for UI hints and fail-closed checks).
pub fn is_configured(data_dir: &Path) -> bool {
    pin_store_path(data_dir).is_file() || pin_marker_path(data_dir).is_file()
}

fn load_record(data_dir: &Path) -> Result<Option<PinRecord>, String> {
    let path = pin_store_path(data_dir);
    let bytes = match fs::read(&path) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            if pin_marker_path(data_dir).is_file() {
                // Enrollment is recorded but the verifier vanished: fail closed
                // instead of offering a fresh Setup prompt.
                return Err("хранилище PIN удалено или недоступно".into());
            }
            return Ok(None);
        }
        Err(e) => return Err(format!("не удалось прочитать хранилище PIN: {e}")),
    };
    if bytes.len() < PIN_FILE_MAGIC.len() + 16 || &bytes[..PIN_FILE_MAGIC.len()] != PIN_FILE_MAGIC {
        return Err("хранилище PIN повреждено или изменено".into());
    }
    let mut plain = dpapi_unprotect(&bytes[PIN_FILE_MAGIC.len()..])
        .map_err(|_| "хранилище PIN повреждено или изменено (DPAPI)".to_string())?;
    let parsed: Result<PinRecord, _> = serde_json::from_slice(&plain);
    plain.zeroize();
    let rec = parsed.map_err(|_| "хранилище PIN повреждено (формат)".to_string())?;
    if rec.version != PIN_RECORD_VERSION
        || rec.kdf != "argon2id"
        || rec.mem_kib < 19 * 1024
        || rec.iters < 2
        || rec.lanes == 0
        || rec.lanes > 4
    {
        return Err("хранилище PIN имеет недопустимые параметры".into());
    }
    let salt = from_hex(&rec.salt_hex).ok_or_else(|| "хранилище PIN: некорректная соль".to_string())?;
    let verifier =
        from_hex(&rec.verifier_hex).ok_or_else(|| "хранилище PIN: некорректный верификатор".to_string())?;
    if salt.len() < 16 || verifier.len() != 32 {
        return Err("хранилище PIN: недопустимый размер соли или верификатора".into());
    }
    Ok(Some(rec))
}

fn save_record(data_dir: &Path, rec: &PinRecord) -> Result<(), String> {
    let path = pin_store_path(data_dir);
    let parent = path.parent().ok_or_else(|| "не удалось определить папку хранилища PIN".to_string())?;
    fs::create_dir_all(parent).map_err(|e| format!("не удалось создать папку хранилища PIN: {e}"))?;
    let mut json = serde_json::to_vec(rec).map_err(|e| format!("ошибка сериализации PIN: {e}"))?;
    let mut cipher = dpapi_protect(&json)?;
    json.zeroize();
    let mut file_bytes = Vec::with_capacity(PIN_FILE_MAGIC.len() + cipher.len());
    file_bytes.extend_from_slice(PIN_FILE_MAGIC);
    file_bytes.extend_from_slice(&cipher);
    cipher.zeroize();
    let tmp = parent.join(format!(".pin.tmp{}", std::process::id()));
    {
        let mut f = fs::File::create(&tmp).map_err(|e| format!("не удалось записать хранилище PIN: {e}"))?;
        f.write_all(&file_bytes).map_err(|e| format!("не удалось записать хранилище PIN: {e}"))?;
        f.sync_all().map_err(|e| format!("не удалось сохранить хранилище PIN: {e}"))?;
    }
    file_bytes.zeroize();
    fs::rename(&tmp, &path).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        format!("не удалось заменить хранилище PIN: {e}")
    })
}

fn lock_duration_secs(stage: u32) -> u64 {
    let shift = stage.saturating_sub(1).min(8);
    PIN_LOCK_BASE_SECS.saturating_mul(1u64 << shift).min(PIN_LOCK_MAX_SECS)
}

/// Create a new PIN verifier. Refuses to overwrite an existing record unless
/// `replace` is true (only after old-PIN verification in `change_pin`).
pub fn enroll_pin(data_dir: &Path, pin: &str, replace: bool) -> Result<(), String> {
    if !valid_pin_format(pin) {
        return Err("PIN-код должен состоять ровно из 4 цифр".into());
    }
    if !replace && is_configured(data_dir) {
        return Err("PIN-код уже настроен".into());
    }
    let salt = random_bytes(16)?;
    let mut verifier = derive_verifier(pin.as_bytes(), &salt, ARGON2_MEM_KIB, ARGON2_ITERS, ARGON2_LANES)?;
    let rec = PinRecord {
        version: PIN_RECORD_VERSION,
        kdf: "argon2id".into(),
        mem_kib: ARGON2_MEM_KIB,
        iters: ARGON2_ITERS,
        lanes: ARGON2_LANES,
        salt_hex: to_hex(&salt),
        verifier_hex: to_hex(&verifier),
        failed_attempts: 0,
        lock_stage: 0,
        lock_until_unix: 0,
        created_unix: now_unix(),
    };
    verifier.zeroize();
    save_record(data_dir, &rec)?;
    let marker = pin_marker_path(data_dir);
    if let Err(e) = fs::write(&marker, b"PIN-ENROLLED-V1\n") {
        // Keep the gate fail-closed even if the marker cannot be written: the
        // verifier file itself still exists, but report the inconsistency.
        return Err(format!("не удалось зафиксировать факт настройки PIN: {e}"));
    }
    Ok(())
}

/// Verify a PIN against the protected record, updating lockout state.
pub fn verify_pin(data_dir: &Path, pin: &str) -> Result<PinVerify, String> {
    let Some(mut rec) = load_record(data_dir)? else {
        return Ok(PinVerify::NotConfigured);
    };
    let now = now_unix();
    if rec.lock_until_unix > now {
        return Ok(PinVerify::Locked {
            retry_after_secs: rec.lock_until_unix - now,
        });
    }
    if rec.lock_until_unix != 0 && rec.lock_until_unix <= now {
        rec.lock_until_unix = 0;
    }
    let salt = from_hex(&rec.salt_hex).ok_or_else(|| "хранилище PIN повреждено".to_string())?;
    let stored = from_hex(&rec.verifier_hex).ok_or_else(|| "хранилище PIN повреждено".to_string())?;
    let mut computed = derive_verifier(pin.as_bytes(), &salt, rec.mem_kib, rec.iters, rec.lanes)?;
    let ok = valid_pin_format(pin) && ct_eq(&computed, &stored);
    computed.zeroize();
    if ok {
        rec.failed_attempts = 0;
        rec.lock_stage = 0;
        rec.lock_until_unix = 0;
        save_record(data_dir, &rec)?;
        return Ok(PinVerify::Ok);
    }
    rec.failed_attempts = rec.failed_attempts.saturating_add(1);
    if rec.failed_attempts >= PIN_MAX_ATTEMPTS {
        rec.failed_attempts = 0;
        rec.lock_stage = rec.lock_stage.saturating_add(1);
        let dur = lock_duration_secs(rec.lock_stage);
        rec.lock_until_unix = now.saturating_add(dur);
        save_record(data_dir, &rec)?;
        return Ok(PinVerify::Locked { retry_after_secs: dur });
    }
    let remaining = PIN_MAX_ATTEMPTS - rec.failed_attempts;
    save_record(data_dir, &rec)?;
    Ok(PinVerify::Wrong { remaining })
}

/// Change the PIN: requires the current PIN, then writes a fresh salt/verifier.
pub fn change_pin(data_dir: &Path, old_pin: &str, new_pin: &str) -> Result<(), String> {
    if !valid_pin_format(new_pin) {
        return Err("Новый PIN-код должен состоять ровно из 4 цифр".into());
    }
    match verify_pin(data_dir, old_pin)? {
        PinVerify::Ok => enroll_pin(data_dir, new_pin, true),
        PinVerify::Wrong { .. } => Err("Неверный текущий PIN-код".into()),
        PinVerify::Locked { retry_after_secs } => {
            Err(format!("PIN-код временно заблокирован, повторите через {retry_after_secs} с"))
        }
        PinVerify::NotConfigured => Err("PIN-код ещё не настроен".into()),
    }
}

// ---------------------------------------------------------------------------
// RSA-3072 PSS/SHA-256 signature verification (pinned key)
// ---------------------------------------------------------------------------

struct Sha256Ctx {
    alg: BCRYPT_ALG_HANDLE,
    hash: BCRYPT_HASH_HANDLE,
    _obj: Vec<u8>,
}

impl Sha256Ctx {
    fn new() -> Result<Self, String> {
        let mut alg: BCRYPT_ALG_HANDLE = std::ptr::null_mut();
        let st = unsafe {
            BCryptOpenAlgorithmProvider(&mut alg, BCRYPT_SHA256_ALGORITHM, std::ptr::null(), 0)
        };
        if st < 0 || alg.is_null() {
            return Err(format!("BCryptOpenAlgorithmProvider: 0x{:08X}", st as u32));
        }
        let mut obj_len: u32 = 0;
        let mut got: u32 = 0;
        let st = unsafe {
            BCryptGetProperty(
                alg,
                BCRYPT_OBJECT_LENGTH,
                &mut obj_len as *mut u32 as *mut u8,
                4,
                &mut got,
                0,
            )
        };
        if st < 0 || obj_len == 0 || obj_len > 4096 {
            unsafe {
                BCryptCloseAlgorithmProvider(alg, 0);
            }
            return Err(format!("BCryptGetProperty: 0x{:08X}", st as u32));
        }
        let mut obj = vec![0u8; obj_len as usize];
        let mut hash: BCRYPT_HASH_HANDLE = std::ptr::null_mut();
        let st = unsafe {
            BCryptCreateHash(alg, &mut hash, obj.as_mut_ptr(), obj_len, std::ptr::null(), 0, 0)
        };
        if st < 0 || hash.is_null() {
            unsafe {
                BCryptCloseAlgorithmProvider(alg, 0);
            }
            return Err(format!("BCryptCreateHash: 0x{:08X}", st as u32));
        }
        Ok(Self {
            alg,
            hash,
            _obj: obj,
        })
    }

    fn update(&mut self, data: &[u8]) -> Result<(), String> {
        if data.is_empty() {
            return Ok(());
        }
        let st = unsafe { BCryptHashData(self.hash, data.as_ptr(), data.len() as u32, 0) };
        if st < 0 {
            return Err(format!("BCryptHashData: 0x{:08X}", st as u32));
        }
        Ok(())
    }

    fn finish(&mut self) -> Result<[u8; 32], String> {
        let mut out = [0u8; 32];
        let st = unsafe { BCryptFinishHash(self.hash, out.as_mut_ptr(), 32, 0) };
        if st < 0 {
            return Err(format!("BCryptFinishHash: 0x{:08X}", st as u32));
        }
        Ok(out)
    }
}

impl Drop for Sha256Ctx {
    fn drop(&mut self) {
        unsafe {
            if !self.hash.is_null() {
                BCryptDestroyHash(self.hash);
            }
            if !self.alg.is_null() {
                BCryptCloseAlgorithmProvider(self.alg, 0);
            }
        }
    }
}

/// SHA-256 of arbitrary bytes as lowercase hex (used for device/license IDs).
pub fn sha256_hex(data: &[u8]) -> Result<String, String> {
    let mut ctx = Sha256Ctx::new()?;
    ctx.update(data)?;
    Ok(to_hex(&ctx.finish()?))
}

/// SHA-256 of `domain || data` as raw 32 bytes (challenge-response signing).
pub fn sha256_domain(domain: &[u8], data: &[u8]) -> Result<[u8; 32], String> {
    let mut ctx = Sha256Ctx::new()?;
    ctx.update(domain)?;
    ctx.update(data)?;
    ctx.finish()
}

fn public_key_blob(modulus_hex: &str, exponent_hex: &str) -> Result<(Vec<u8>, usize), String> {
    let modulus = from_hex(modulus_hex)
        .ok_or_else(|| "встроенный ключ повреждён (modulus)".to_string())?;
    let exponent = from_hex(exponent_hex)
        .ok_or_else(|| "встроенный ключ повреждён (exponent)".to_string())?;
    if modulus.is_empty() || exponent.is_empty() || modulus.len() > 1024 {
        return Err("встроенный ключ имеет недопустимый размер".into());
    }
    let mut blob = Vec::with_capacity(24 + exponent.len() + modulus.len());
    blob.extend_from_slice(&0x3141_5352u32.to_le_bytes()); // "RSA1"
    blob.extend_from_slice(&((modulus.len() as u32) * 8).to_le_bytes());
    blob.extend_from_slice(&(exponent.len() as u32).to_le_bytes());
    blob.extend_from_slice(&(modulus.len() as u32).to_le_bytes());
    blob.extend_from_slice(&0u32.to_le_bytes());
    blob.extend_from_slice(&0u32.to_le_bytes());
    blob.extend_from_slice(&exponent);
    blob.extend_from_slice(&modulus);
    let sig_len = modulus.len();
    Ok((blob, sig_len))
}

/// Verify an RSA-PSS/SHA-256 (salt 32) detached signature against an
/// arbitrary pinned RSA public key (modulus/exponent as hex).
pub fn verify_rsa_pss_signature(
    modulus_hex: &str,
    exponent_hex: &str,
    domain: &[u8],
    payload: &[u8],
    signature: &[u8],
) -> Result<(), String> {
    let (blob, sig_len) = public_key_blob(modulus_hex, exponent_hex)?;
    if signature.len() != sig_len {
        return Err("некорректная длина подписи".into());
    }
    let mut ctx = Sha256Ctx::new()?;
    ctx.update(domain)?;
    ctx.update(payload)?;
    let hash = ctx.finish()?;
    unsafe {
        let mut alg: BCRYPT_ALG_HANDLE = std::ptr::null_mut();
        let st = BCryptOpenAlgorithmProvider(&mut alg, BCRYPT_RSA_ALGORITHM, std::ptr::null(), 0);
        if st < 0 || alg.is_null() {
            return Err(format!("не удалось инициализировать проверку подписи (0x{:08X})", st as u32));
        }
        let mut key: BCRYPT_KEY_HANDLE = std::ptr::null_mut();
        let st = BCryptImportKeyPair(
            alg,
            std::ptr::null_mut(),
            BCRYPT_RSAPUBLIC_BLOB,
            &mut key,
            blob.as_ptr(),
            blob.len() as u32,
            0,
        );
        if st < 0 || key.is_null() {
            BCryptCloseAlgorithmProvider(alg, 0);
            return Err(format!("не удалось загрузить встроенный ключ (0x{:08X})", st as u32));
        }
        let alg_sha = wide("SHA256");
        let pss = BCRYPT_PSS_PADDING_INFO {
            pszAlgId: alg_sha.as_ptr(),
            cbSalt: 32,
        };
        let st = BCryptVerifySignature(
            key,
            &pss as *const BCRYPT_PSS_PADDING_INFO as *const c_void,
            hash.as_ptr(),
            hash.len() as u32,
            signature.as_ptr(),
            signature.len() as u32,
            BCRYPT_PAD_PSS,
        );
        BCryptDestroyKey(key);
        BCryptCloseAlgorithmProvider(alg, 0);
        if st < 0 {
            return Err("цифровая подпись недействительна".into());
        }
    }
    Ok(())
}

/// Verifies a signature against a key ring. Two signature formats are accepted:
///
/// - `DSM-SIG2 key_id=<id>\n<hex signature>` — explicit key id (rotations);
/// - raw signature bytes (legacy releases): every key in the ring is tried.
///
/// Returns the id of the key that verified the signature.
pub fn verify_rsa_pss_signature_ring(
    keys: &[PinnedRsaKey],
    domain: &[u8],
    payload: &[u8],
    signature: &[u8],
) -> Result<&'static str, String> {
    if keys.is_empty() {
        return Err("нет доверенных ключей подписи".into());
    }
    if let Some(rest) = signature.strip_prefix(SIGNATURE_ENVELOPE_PREFIX.as_bytes()) {
        let newline = rest
            .iter()
            .position(|&b| b == b'\n')
            .ok_or_else(|| "конверт подписи повреждён (нет перевода строки)".to_string())?;
        let id = std::str::from_utf8(&rest[..newline])
            .map_err(|_| "конверт подписи: некорректный key_id".to_string())?
            .trim();
        let hex = std::str::from_utf8(&rest[newline + 1..])
            .map_err(|_| "конверт подписи: некорректная подпись".to_string())?
            .trim();
        let raw = from_hex(hex).ok_or_else(|| "конверт подписи: битый hex".to_string())?;
        let key = keys
            .iter()
            .find(|key| key.id == id)
            .ok_or_else(|| format!("неизвестный ключ подписи {id:?} (нет в доверенном кольце)"))?;
        verify_rsa_pss_signature(key.modulus_hex, key.exponent_hex, domain, payload, &raw)?;
        return Ok(key.id);
    }
    let mut last_error = String::from("цифровая подпись недействительна");
    for key in keys {
        match verify_rsa_pss_signature(key.modulus_hex, key.exponent_hex, domain, payload, signature) {
            Ok(()) => return Ok(key.id),
            Err(error) => last_error = error,
        }
    }
    Err(format!(
        "{last_error} (ни один из {} доверенных ключей не подошёл)",
        keys.len()
    ))
}

/// Prefix of the rotating-token signature envelope (0.2.11-beta.3).
pub const ROTATION_ENVELOPE_PREFIX: &str = "DSM-ROT1";
/// Domain for the root-signed token certificate (`DSM-ROT1-CERT\0`).
pub const ROTATION_CERT_DOMAIN: &[u8] = b"DSM-ROT1-CERT\0";
/// Maximum lifetime of one delegated signing token (400 days).
pub const ROTATION_MAX_TOKEN_LIFETIME_SECONDS: u64 = 400 * 86_400;
/// Clock-skew grace window around the token validity period (like a TOTP ±1
/// step, one day): tokens are accepted inside `issued..valid_until` ± skew.
pub const ROTATION_CLOCK_SKEW_SECONDS: u64 = 86_400;
/// Envelope size limit (certificate + two RSA-3072 signatures in hex).
pub const ROTATION_MAX_ENVELOPE_BYTES: usize = 16 * 1024;

/// A delegated signing token certified by a pinned root key that was inside
/// its validity window when the signature was checked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VerifiedRotationToken {
    pub token_id: String,
    pub root_id: String,
    pub generation: u32,
    pub issued_unix: u64,
    pub valid_until_unix: u64,
}

/// Who vouched for a signature: a pinned root key directly (legacy raw bytes
/// or `DSM-SIG2 key_id=<id>`) or a short-lived delegated token certified by a
/// pinned root key (`DSM-ROT1` envelope).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VerifiedSigner {
    Pinned(&'static str),
    Rotating(VerifiedRotationToken),
}

impl VerifiedSigner {
    /// Key id of the pinned root key or of the delegated token.
    pub fn id(&self) -> &str {
        match self {
            Self::Pinned(id) => id,
            Self::Rotating(token) => &token.token_id,
        }
    }

    /// `true` when the signature came through a rotating delegated token.
    pub fn is_rotating(&self) -> bool {
        matches!(self, Self::Rotating(_))
    }

    /// Human-readable signer description for logs/JSON.
    pub fn describe(&self) -> String {
        match self {
            Self::Pinned(id) => (*id).to_string(),
            Self::Rotating(token) => format!(
                "{} (rot token gen {}, root {}, valid until {})",
                token.token_id, token.generation, token.root_id, token.valid_until_unix
            ),
        }
    }
}

/// Current unix time in seconds (0 if the clock is before 1970).
pub fn current_unix_time() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn is_rotation_envelope(signature: &[u8]) -> bool {
    signature.len() > 512
        && (signature.starts_with(b"DSM-ROT1\n") || signature.starts_with(b"DSM-ROT1\r\n"))
}

fn rotation_cert_payload(
    token_id: &str,
    generation: u32,
    issued_unix: u64,
    valid_until_unix: u64,
    modulus_hex: &str,
    exponent_hex: &str,
) -> String {
    format!(
        "token_id={token_id}\ngeneration={generation}\nissued_unix={issued_unix}\nvalid_until_unix={valid_until_unix}\ntoken_modulus_hex={modulus_hex}\ntoken_exponent_hex={exponent_hex}\n"
    )
}

/// Verify a `DSM-ROT1` envelope at an explicit time: the embedded short-lived
/// token public key must be certified by a pinned root key (`root_id` from
/// the ring), `token_id` must be bound to the token modulus, the token must be
/// inside `issued_unix..valid_until_unix` ± clock skew, and the artifact
/// signature is then verified with the token key in the artifact's domain.
pub fn verify_rotation_envelope(
    roots: &[PinnedRsaKey],
    token_prefix: &str,
    domain: &[u8],
    payload: &[u8],
    signature: &[u8],
    now_unix: u64,
) -> Result<VerifiedRotationToken, String> {
    if roots.is_empty() {
        return Err("нет доверенных корневых ключей".into());
    }
    if signature.len() > ROTATION_MAX_ENVELOPE_BYTES {
        return Err("конверт ротации слишком большой".into());
    }
    let text = std::str::from_utf8(signature)
        .map_err(|_| "конверт ротации повреждён (не UTF-8)".to_string())?;
    let mut lines = text.lines();
    if lines.next().unwrap_or("").trim_end_matches('\r') != ROTATION_ENVELOPE_PREFIX {
        return Err("конверт ротации: неверный заголовок".into());
    }
    let mut fields: BTreeMap<&str, &str> = BTreeMap::new();
    for raw in lines {
        let line = raw.trim_end_matches('\r').trim();
        if line.is_empty() {
            continue;
        }
        let (key, value) = line
            .split_once('=')
            .ok_or_else(|| "конверт ротации: строка без '='".to_string())?;
        match key {
            "token_id" | "generation" | "issued_unix" | "valid_until_unix" | "root_id"
            | "token_modulus_hex" | "token_exponent_hex" | "cert_sig" | "payload_sig" => {}
            _ => return Err(format!("конверт ротации: неизвестное поле {key:?}")),
        }
        if fields.insert(key, value.trim()).is_some() {
            return Err(format!("конверт ротации: повтор поля {key:?}"));
        }
    }
    let field = |key: &str| -> Result<&str, String> {
        fields
            .get(key)
            .copied()
            .ok_or_else(|| format!("конверт ротации: нет поля {key:?}"))
    };
    let token_id = field("token_id")?;
    let generation: u32 = field("generation")?
        .parse()
        .map_err(|_| "конверт ротации: generation не число".to_string())?;
    let issued_unix: u64 = field("issued_unix")?
        .parse()
        .map_err(|_| "конверт ротации: issued_unix не число".to_string())?;
    let valid_until_unix: u64 = field("valid_until_unix")?
        .parse()
        .map_err(|_| "конверт ротации: valid_until_unix не число".to_string())?;
    let root_id = field("root_id")?;
    let token_modulus_hex = field("token_modulus_hex")?;
    let token_exponent_hex = field("token_exponent_hex")?;
    let cert_sig_hex = field("cert_sig")?;
    let payload_sig_hex = field("payload_sig")?;

    if generation == 0 || generation > 1_000_000 {
        return Err("конверт ротации: недопустимое поколение токена".into());
    }
    if issued_unix < 1_500_000_000 || valid_until_unix <= issued_unix {
        return Err("конверт ротации: недопустимый срок действия токена".into());
    }
    if valid_until_unix - issued_unix > ROTATION_MAX_TOKEN_LIFETIME_SECONDS {
        return Err("конверт ротации: срок действия токена превышает предел".into());
    }
    if now_unix.saturating_add(ROTATION_CLOCK_SKEW_SECONDS) < issued_unix {
        return Err("токен подписи ещё не действует (проверьте системные часы)".into());
    }
    if now_unix > valid_until_unix.saturating_add(ROTATION_CLOCK_SKEW_SECONDS) {
        return Err(format!(
            "срок действия токена подписи истёк (valid_until={valid_until_unix})"
        ));
    }
    let modulus = from_hex(token_modulus_hex)
        .ok_or_else(|| "конверт ротации: битый modulus токена".to_string())?;
    let exponent = from_hex(token_exponent_hex)
        .ok_or_else(|| "конверт ротации: битый exponent токена".to_string())?;
    if modulus.len() != 384 {
        return Err("конверт ротации: токен должен быть RSA-3072 (modulus 384 байта)".into());
    }
    if exponent.is_empty() || exponent.len() > 8 {
        return Err("конверт ротации: недопустимый exponent токена".into());
    }
    // token_id is bound to the key material: <prefix><first 8 hex SHA-256(modulus)>.
    let mut ctx = Sha256Ctx::new()?;
    ctx.update(&modulus)?;
    let modulus_hash = to_hex(&ctx.finish()?);
    let expected_id = format!("{token_prefix}{}", &modulus_hash[..8]);
    if token_id != expected_id {
        return Err(format!(
            "конверт ротации: token_id {token_id:?} не соответствует ключу токена (ожидался {expected_id})"
        ));
    }
    let root = roots.iter().find(|key| key.id == root_id).ok_or_else(|| {
        format!("конверт ротации: корневой ключ {root_id:?} не входит в доверенное кольцо")
    })?;
    let cert_sig = from_hex(cert_sig_hex)
        .ok_or_else(|| "конверт ротации: битая cert_sig".to_string())?;
    let cert_body = rotation_cert_payload(
        token_id,
        generation,
        issued_unix,
        valid_until_unix,
        token_modulus_hex,
        token_exponent_hex,
    );
    verify_rsa_pss_signature(
        root.modulus_hex,
        root.exponent_hex,
        ROTATION_CERT_DOMAIN,
        cert_body.as_bytes(),
        &cert_sig,
    )
    .map_err(|e| format!("сертификат токена подписи недействителен ({e})"))?;
    let payload_sig = from_hex(payload_sig_hex)
        .ok_or_else(|| "конверт ротации: битая payload_sig".to_string())?;
    verify_rsa_pss_signature(
        token_modulus_hex,
        token_exponent_hex,
        domain,
        payload,
        &payload_sig,
    )
    .map_err(|e| format!("подпись токена недействительна ({e})"))?;
    Ok(VerifiedRotationToken {
        token_id: token_id.to_string(),
        root_id: root_id.to_string(),
        generation,
        issued_unix,
        valid_until_unix,
    })
}

/// Verifies a signature against a key ring at an explicit time: `DSM-ROT1`
/// delegated-token envelope, `DSM-SIG2 key_id` envelope or legacy raw bytes.
pub fn verify_rsa_pss_signature_ring_at(
    keys: &[PinnedRsaKey],
    token_prefix: &str,
    domain: &[u8],
    payload: &[u8],
    signature: &[u8],
    now_unix: u64,
) -> Result<VerifiedSigner, String> {
    if is_rotation_envelope(signature) {
        return verify_rotation_envelope(keys, token_prefix, domain, payload, signature, now_unix)
            .map(VerifiedSigner::Rotating);
    }
    verify_rsa_pss_signature_ring(keys, domain, payload, signature).map(VerifiedSigner::Pinned)
}

fn verify_pinned_signature(domain: &[u8], payload: &[u8], signature: &[u8]) -> Result<(), String> {
    verify_rsa_pss_signature_ring_at(
        UPDATE_SIGNING_KEYS,
        "update-",
        domain,
        payload,
        signature,
        current_unix_time(),
    )
    .map(|_| ())
}

/// Verify the detached signature of `update-manifest.json` at `now_unix` and
/// return a description of the signer (pinned key id or rotating token).
pub fn verify_update_manifest_signature_with_key_at(
    manifest_bytes: &[u8],
    signature: &[u8],
    now_unix: u64,
) -> Result<String, String> {
    verify_rsa_pss_signature_ring_at(
        UPDATE_SIGNING_KEYS,
        "update-",
        UPDATE_SIGNATURE_DOMAIN,
        manifest_bytes,
        signature,
        now_unix,
    )
    .map(|signer| signer.describe())
    .map_err(|e| format!("ЭЦП манифеста обновлений недействительна — обновление отклонено ({e})"))
}

/// Verify the detached signature of `update-manifest.json` and return a
/// description of the trusted signer (pinned key id or rotating token).
pub fn verify_update_manifest_signature_with_key(
    manifest_bytes: &[u8],
    signature: &[u8],
) -> Result<String, String> {
    verify_update_manifest_signature_with_key_at(manifest_bytes, signature, current_unix_time())
}

/// Verify the detached signature of `update-manifest.json`.
pub fn verify_update_manifest_signature(manifest_bytes: &[u8], signature: &[u8]) -> Result<(), String> {
    verify_update_manifest_signature_with_key(manifest_bytes, signature).map(|_| ())
}

fn sig_path_for(exe: &Path) -> PathBuf {
    let mut os = exe.as_os_str().to_os_string();
    os.push(".sig");
    PathBuf::from(os)
}

fn verify_signed_file(path: &Path, sig_path: &Path, domain: &[u8], what: &str) -> Result<(), String> {
    let meta = fs::metadata(path).map_err(|_| format!("{what} не найден" ))?;
    if !meta.is_file() || meta.len() == 0 || meta.len() > MAX_BINARY_BYTES {
        return Err(format!("{what} имеет недопустимый размер"));
    }
    let sig_meta = fs::metadata(sig_path).map_err(|_| format!("подпись {what} не найдена"))?;
    if !sig_meta.is_file() || sig_meta.len() == 0 || sig_meta.len() > MAX_SIGNATURE_BYTES {
        return Err(format!("подпись {what} имеет недопустимый размер"));
    }
    let sig = fs::read(sig_path).map_err(|e| format!("не удалось прочитать подпись {what}: {e}"))?;
    let data = fs::read(path).map_err(|e| format!("не удалось прочитать {what}: {e}"))?;
    verify_pinned_signature(domain, &data, &sig)
        .map_err(|e| format!("подпись {what} недействительна ({e})"))
}

/// Verify this executable's own detached signature and that of the security
/// helper. Both are signed by the pinned release key; unsigned or modified
/// binaries block all updates (the gate cannot be bypassed by editing one
/// file). Release builds are signed by scripts\sign-release-binaries.ps1.
pub fn verify_release_binaries() -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| format!("не удалось определить путь программы: {e}"))?;
    verify_signed_file(&exe, &sig_path_for(&exe), APP_SIGNATURE_DOMAIN, "исполняемый файл программы")
        .map_err(|e| format!("{e} — обновления заблокированы (нужна подписанная сборка)"))?;
    let dir = exe.parent().ok_or_else(|| "не удалось определить папку программы".to_string())?;
    let helper = dir.join(HELPER_EXE);
    verify_signed_file(&helper, &dir.join(HELPER_SIG), HELPER_SIGNATURE_DOMAIN, "модуль безопасности dsm-security.exe")
        .map_err(|e| format!("{e} — обновления заблокированы, переустановите приложение"))?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Native protected PIN prompt (helper process)
// ---------------------------------------------------------------------------

const HELPER_EXIT_OK: i32 = 0;
const HELPER_EXIT_CANCEL: i32 = 1;
const HELPER_EXIT_ERROR: i32 = 2;
const HELPER_EXIT_LOCKED: i32 = 5;

// Telegram-style PIN widgets: 4 separate one-digit boxes per row. Row 1 IDs
// 101..104 (PIN), row 2 IDs 111..114 (confirmation in Setup).
const ID_PIN_BOXES: [i32; 4] = [101, 102, 103, 104];
const ID_CONFIRM_BOXES: [i32; 4] = [111, 112, 113, 114];
const ID_BTN_OK: i32 = 201;
const ID_BTN_CANCEL: i32 = 202;
// IsDialogMessageW translates Enter/Escape into WM_COMMAND with the standard
// IDOK/IDCANCEL ids, so the window procedure must accept them alongside the
// automation-friendly button ids 201/202.
const IDOK: i32 = 1;
const IDCANCEL: i32 = 2;
const EN_CHANGE: u32 = 0x0300;
/// Posted after a PIN row becomes complete (never verify/destroy the window
/// from inside an EDIT control's EN_CHANGE notification).
const WM_PROMPT_SUBMIT: u32 = 0x8001;

// Prompt layout is designed in 96-DPI (logical) pixels and scaled by the
// monitor DPI, then capped to a fraction of the monitor work area so the
// window can never cover half the screen on high-DPI TVs/laptops.
const PROMPT_DESIGN_W: i32 = 440;
const PROMPT_SETUP_CLIENT_H: i32 = 390;
const PROMPT_VERIFY_CLIENT_H: i32 = 308;

const fn rgb(r: u32, g: u32, b: u32) -> u32 {
    r | (g << 8) | (b << 16)
}
const BOX_OK_BG: u32 = rgb(209, 250, 229);
const BOX_OK_FG: u32 = rgb(6, 95, 70);
const BOX_ERR_BG: u32 = rgb(254, 226, 226);
const BOX_ERR_FG: u32 = rgb(153, 27, 27);
const BOX_FG: u32 = rgb(17, 24, 39);
const BOX_BG: u32 = rgb(255, 255, 255);

/// Per-monitor-v2 DPI awareness for the helper process. Without this Windows
/// bitmap-stretches the dialog and virtualizes GetSystemMetrics coordinates.
fn enable_dpi_awareness() {
    unsafe {
        if SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) == 0 {
            let _ = SetProcessDpiAwareness(PROCESS_PER_MONITOR_DPI_AWARE);
        }
    }
}

fn is_remote_session() -> bool {
    unsafe { GetSystemMetrics(SM_REMOTESESSION) != 0 }
}

const PROMPT_CLASS: &str = "DsmSecurityPinPromptV1";

#[derive(Clone, Copy, PartialEq, Eq)]
enum PromptKind {
    Setup,
    Verify,
}

struct PromptUi {
    kind: PromptKind,
    data_dir: PathBuf,
    boxes1: [HWND; 4],
    boxes2: [HWND; 4],
    status: HWND,
    font_header: HFONT,
    font_body: HFONT,
    font_edit: HFONT,
    brush_ok: HBRUSH,
    brush_err: HBRUSH,
    result: i32,
    success: bool,
    error: bool,
    submit_pending: bool,
}

thread_local! {
    static PROMPT_UI: RefCell<Option<PromptUi>> = RefCell::new(None);
}
thread_local! {
    static PROMPT_UI_HWND: RefCell<HWND> = RefCell::new(std::ptr::null_mut());
}
// Re-entrancy guard (depth counter): SetWindowTextW on a PIN box sends
// EN_CHANGE synchronously to this same window procedure, so programmatic
// edits must be ignored by the input handler.
thread_local! {
    static PROMPT_MUTATING: Cell<u32> = Cell::new(0);
}

fn prompt_mutating() -> bool {
    PROMPT_MUTATING.with(|c| c.get() > 0)
}
fn begin_mutation() {
    PROMPT_MUTATING.with(|c| c.set(c.get().saturating_add(1)));
}
fn end_mutation() {
    PROMPT_MUTATING.with(|c| {
        let v = c.get();
        if v > 0 {
            c.set(v - 1);
        }
    });
}

unsafe fn set_text(hwnd: HWND, text: &str) {
    if !hwnd.is_null() {
        let w = wide(text);
        SetWindowTextW(hwnd, w.as_ptr());
    }
}

#[allow(clippy::too_many_arguments)]
unsafe fn create_child(
    parent: HWND,
    class: &str,
    text: &str,
    style: u32,
    ex_style: u32,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    id: i32,
    font: HFONT,
) -> HWND {
    let class_w = wide(class);
    let text_w = wide(text);
    let hwnd = CreateWindowExW(
        ex_style,
        class_w.as_ptr(),
        text_w.as_ptr(),
        style | WS_CHILD | WS_VISIBLE,
        x,
        y,
        w,
        h,
        parent,
        id as *mut c_void,
        GetModuleHandleW(std::ptr::null()),
        std::ptr::null(),
    );
    if !hwnd.is_null() && !font.is_null() {
        SendMessageW(hwnd, WM_SETFONT, font as WPARAM, 1);
    }
    hwnd
}

unsafe fn create_pin_row(
    parent: HWND,
    x0: i32,
    y: i32,
    box_w: i32,
    box_h: i32,
    gap: i32,
    ids: &[i32; 4],
    sc: &impl Fn(i32) -> i32,
    font: HFONT,
) -> [HWND; 4] {
    let box_style = (ES_CENTER | ES_NUMBER | ES_PASSWORD | ES_AUTOHSCROLL) as u32 | WS_TABSTOP;
    let mut out = [std::ptr::null_mut(); 4];
    for i in 0..4 {
        let x = x0 + (i as i32) * (box_w + gap);
        let h = create_child(
            parent,
            "EDIT",
            "",
            box_style | WS_BORDER,
            WS_EX_CLIENTEDGE as u32,
            sc(x),
            sc(y),
            sc(box_w),
            sc(box_h),
            ids[i],
            font,
        );
        // Limit 4 allows pasting/automation WM_SETTEXT "4821"; on_box_change
        // distributes all digits across the four boxes.
        SendMessageW(h, EM_SETLIMITTEXT, 4, 0);
        out[i] = h;
    }
    out
}

unsafe fn box_pos(id: i32) -> Option<(usize, usize)> {
    if let Some(idx) = ID_PIN_BOXES.iter().position(|&x| x == id) {
        return Some((0, idx));
    }
    ID_CONFIRM_BOXES.iter().position(|&x| x == id).map(|idx| (1, idx))
}

unsafe fn read_raw_box(hwnd: HWND) -> String {
    if hwnd.is_null() {
        return String::new();
    }
    let len = GetWindowTextLengthW(hwnd);
    if len <= 0 {
        return String::new();
    }
    let mut buf = vec![0u16; (len as usize + 1).min(16)];
    let n = GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
    if n <= 0 {
        return String::new();
    }
    String::from_utf16_lossy(&buf[..n as usize])
}

unsafe fn read_box_digit(hwnd: HWND) -> Option<char> {
    let raw = read_raw_box(hwnd);
    if raw.chars().count() != 1 {
        return None;
    }
    let ch = raw.chars().next()?;
    if ch.is_ascii_digit() {
        Some(ch)
    } else {
        None
    }
}

unsafe fn read_row(boxes: &[HWND; 4]) -> Option<String> {
    let mut out = String::with_capacity(PIN_LEN);
    for &b in boxes {
        out.push(read_box_digit(b)?);
    }
    Some(out)
}

unsafe fn set_status(text: &str) {
    let status = PROMPT_UI.with(|cell| cell.borrow().as_ref().map(|ui| ui.status));
    if let Some(h) = status {
        if !h.is_null() {
            set_text(h, text);
            InvalidateRect(h, std::ptr::null(), 1);
            UpdateWindow(h);
        }
    }
}

unsafe fn redraw_boxes() {
    let boxes = PROMPT_UI
        .with(|cell| {
            cell.borrow().as_ref().map(|ui| {
                let mut v: Vec<HWND> = ui.boxes1.iter().copied().collect();
                v.extend(ui.boxes2.iter().copied());
                v
            })
        })
        .unwrap_or_default();
    for b in boxes {
        if !b.is_null() {
            InvalidateRect(b, std::ptr::null(), 1);
            UpdateWindow(b);
        }
    }
}

unsafe fn clear_boxes() {
    begin_mutation();
    PROMPT_UI.with(|cell| {
        if let Some(ui) = cell.borrow().as_ref() {
            for &b in ui.boxes1.iter().chain(ui.boxes2.iter()) {
                if !b.is_null() {
                    set_text(b, "");
                }
            }
        }
    });
    redraw_boxes();
    end_mutation();
}

unsafe fn focus_box(row: usize, idx: usize) {
    let h = PROMPT_UI.with(|cell| {
        cell.borrow().as_ref().and_then(|ui| {
            let arr = if row == 0 { &ui.boxes1 } else { &ui.boxes2 };
            arr.get(idx).copied().filter(|h| !h.is_null())
        })
    });
    if let Some(h) = h {
        SetFocus(h);
    }
}

unsafe fn focused_box() -> Option<(usize, usize, HWND)> {
    let f = GetFocus();
    if f.is_null() {
        return None;
    }
    PROMPT_UI.with(|cell| {
        cell.borrow().as_ref().and_then(|ui| {
            for (i, &b) in ui.boxes1.iter().enumerate() {
                if b == f {
                    return Some((0, i, b));
                }
            }
            for (i, &b) in ui.boxes2.iter().enumerate() {
                if !b.is_null() && b == f {
                    return Some((1, i, b));
                }
            }
            None
        })
    })
}

unsafe fn flash_error(ms: u64) {
    PROMPT_UI.with(|cell| {
        if let Some(ui) = cell.borrow_mut().as_mut() {
            ui.success = false;
            ui.error = true;
        }
    });
    redraw_boxes();
    std::thread::sleep(Duration::from_millis(ms));
    PROMPT_UI.with(|cell| {
        if let Some(ui) = cell.borrow_mut().as_mut() {
            ui.success = false;
            ui.error = false;
        }
    });
    redraw_boxes();
}

unsafe fn flash_success(ms: u64) {
    PROMPT_UI.with(|cell| {
        if let Some(ui) = cell.borrow_mut().as_mut() {
            ui.success = true;
            ui.error = false;
        }
    });
    redraw_boxes();
    std::thread::sleep(Duration::from_millis(ms));
}

unsafe fn finish_prompt(result: i32) {
    begin_mutation();
    PROMPT_UI.with(|cell| {
        if let Some(ui) = cell.borrow_mut().as_mut() {
            ui.result = result;
            for &b in ui.boxes1.iter().chain(ui.boxes2.iter()) {
                if !b.is_null() {
                    set_text(b, "");
                }
            }
            let hwnd = PROMPT_UI_HWND.with(|h| *h.borrow());
            if !hwnd.is_null() {
                DestroyWindow(hwnd);
            }
        }
    });
    end_mutation();
}

unsafe fn post_submit(parent: HWND) {
    let already = PROMPT_UI.with(|cell| {
        if let Some(ui) = cell.borrow_mut().as_mut() {
            let prev = ui.submit_pending;
            ui.submit_pending = true;
            prev
        } else {
            true
        }
    });
    if !already {
        PostMessageW(parent, WM_PROMPT_SUBMIT, 0, 0);
    }
}

unsafe fn on_box_change(parent: HWND, id: i32) {
    if prompt_mutating() {
        return;
    }
    let Some((row, idx)) = box_pos(id) else { return };
    begin_mutation();
    let info = PROMPT_UI.with(|cell| {
        cell.borrow().as_ref().map(|ui| {
            let boxes = if row == 0 { ui.boxes1 } else { ui.boxes2 };
            (ui.kind, boxes[idx], boxes)
        })
    });
    let Some((kind, hwnd_self, row_boxes)) = info else {
        end_mutation();
        return;
    };
    if hwnd_self.is_null() {
        end_mutation();
        return;
    }
    let raw = read_raw_box(hwnd_self);
    let digits: String = raw.chars().filter(|c| c.is_ascii_digit()).collect();
    if digits.len() > 1 {
        // Paste or automation WM_SETTEXT with a full PIN: fill from box 0.
        for &b in row_boxes.iter() {
            if !b.is_null() {
                set_text(b, "");
            }
        }
        for (k, ch) in digits.chars().take(4).enumerate() {
            let one = ch.to_string();
            set_text(row_boxes[k], &one);
        }
    } else if digits.len() == 1 {
        if raw != digits {
            set_text(hwnd_self, &digits);
        }
    } else if !raw.is_empty() {
        set_text(hwnd_self, "");
    }
    let row_full = !row_boxes[0].is_null() && read_row(&row_boxes).is_some();
    if row_full {
        if kind == PromptKind::Setup && row == 0 {
            let row2_full = PROMPT_UI.with(|cell| {
                cell.borrow()
                    .as_ref()
                    .map(|ui| read_row(&ui.boxes2).is_some())
                    .unwrap_or(false)
            });
            if row2_full {
                post_submit(parent);
            } else {
                set_status("Повторите новый PIN-код.");
                focus_box(1, 0);
            }
        } else {
            post_submit(parent);
        }
    } else if digits.len() == 1 {
        if idx < 3 {
            focus_box(row, idx + 1);
        }
    } else if digits.len() > 1 {
        focus_box(row, digits.len().min(3));
    }
    end_mutation();
}

unsafe fn clear_focused_if_filled() {
    let Some((_row, _idx, h)) = focused_box() else { return };
    if GetWindowTextLengthW(h) > 0 {
        begin_mutation();
        set_text(h, "");
        end_mutation();
    }
}

unsafe fn handle_backspace() -> bool {
    let Some((row, idx, h)) = focused_box() else { return false };
    if idx == 0 || GetWindowTextLengthW(h) > 0 {
        return false;
    }
    begin_mutation();
    let prev = PROMPT_UI.with(|cell| {
        cell.borrow().as_ref().and_then(|ui| {
            let arr = if row == 0 { &ui.boxes1 } else { &ui.boxes2 };
            let p = arr.get(idx - 1).copied()?;
            if p.is_null() {
                None
            } else {
                set_text(p, "");
                Some(p)
            }
        })
    });
    if let Some(p) = prev {
        SetFocus(p);
    }
    end_mutation();
    prev.is_some()
}

unsafe fn try_submit(_parent: HWND) {
    if prompt_mutating() {
        return;
    }
    begin_mutation();
    PROMPT_UI.with(|cell| {
        if let Some(ui) = cell.borrow_mut().as_mut() {
            ui.submit_pending = false;
        }
    });
    let snapshot = PROMPT_UI.with(|cell| {
        cell.borrow().as_ref().map(|ui| {
            (
                ui.kind,
                ui.data_dir.clone(),
                read_row(&ui.boxes1),
                if ui.kind == PromptKind::Setup {
                    read_row(&ui.boxes2)
                } else {
                    None
                },
            )
        })
    });
    let Some((kind, data_dir, r1, r2)) = snapshot else {
        end_mutation();
        return;
    };
    match kind {
        PromptKind::Setup => match (r1, r2) {
            (None, _) => {
                set_status("Введите PIN-код из 4 цифр в первое поле.");
                focus_box(0, 0);
            }
            (Some(_), None) => {
                set_status("Повторите новый PIN-код из 4 цифр.");
                focus_box(1, 0);
            }
            (Some(a), Some(b)) if a != b => {
                set_status("PIN-коды не совпадают. Введите 4 цифры ещё раз.");
                flash_error(450);
                clear_boxes();
                focus_box(0, 0);
            }
            (Some(a), Some(_)) => {
                let mut pin = a;
                set_status("Сохранение PIN…");
                let ok = enroll_pin(&data_dir, &pin, false).is_ok();
                pin.zeroize();
                if ok {
                    set_status("PIN сохранён");
                    flash_success(550);
                    finish_prompt(HELPER_EXIT_OK);
                } else {
                    set_status("Не удалось сохранить PIN (ошибка защищённого хранилища).");
                    flash_error(450);
                    finish_prompt(HELPER_EXIT_ERROR);
                }
            }
        },
        PromptKind::Verify => match r1 {
            None => {
                set_status("PIN-код должен состоять ровно из 4 цифр.");
                focus_box(0, 0);
            }
            Some(a) => {
                let mut pin = a;
                set_status("Проверка PIN…");
                let res = verify_pin(&data_dir, &pin);
                pin.zeroize();
                match res {
                    Ok(PinVerify::Ok) => {
                        set_status("PIN подтверждён");
                        flash_success(550);
                        finish_prompt(HELPER_EXIT_OK);
                    }
                    Ok(PinVerify::Wrong { remaining }) => {
                        set_status(&format!("Неверный PIN. Осталось попыток: {remaining}."));
                        flash_error(450);
                        clear_boxes();
                        focus_box(0, 0);
                    }
                    Ok(PinVerify::Locked { .. }) => {
                        set_status("Слишком много неверных попыток. Повторите позже.");
                        flash_error(450);
                        finish_prompt(HELPER_EXIT_LOCKED);
                    }
                    Ok(PinVerify::NotConfigured) => {
                        set_status("Хранилище PIN не найдено.");
                        finish_prompt(HELPER_EXIT_ERROR);
                    }
                    Err(_) => {
                        set_status("Ошибка защищённого хранилища PIN.");
                        finish_prompt(HELPER_EXIT_ERROR);
                    }
                }
            }
        },
    }
    end_mutation();
}

unsafe extern "system" fn prompt_wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_COMMAND => {
            let id = (wparam & 0xFFFF) as i32;
            let code = ((wparam >> 16) & 0xFFFF) as u32;
            if code == EN_CHANGE {
                if box_pos(id).is_some() {
                    on_box_change(hwnd, id);
                }
                return 0;
            }
            if code == BN_CLICKED && (id == ID_BTN_CANCEL || id == IDCANCEL) {
                finish_prompt(HELPER_EXIT_CANCEL);
                return 0;
            }
            if code == BN_CLICKED && (id == ID_BTN_OK || id == IDOK) {
                try_submit(hwnd);
                return 0;
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_PROMPT_SUBMIT => {
            try_submit(hwnd);
            0
        }
        WM_CTLCOLORSTATIC => {
            // Static labels/status use the same white brush as the window
            // background instead of the default grey dialog face.
            GetSysColorBrush(COLOR_WINDOW_INDEX) as LRESULT
        }
        WM_CTLCOLOREDIT => {
            let hdc = wparam as HDC;
            let (success, error, brush_ok, brush_err) = PROMPT_UI.with(|cell| {
                cell.borrow()
                    .as_ref()
                    .map(|ui| (ui.success, ui.error, ui.brush_ok, ui.brush_err))
                    .unwrap_or((false, false, std::ptr::null_mut(), std::ptr::null_mut()))
            });
            if success {
                SetTextColor(hdc, BOX_OK_FG);
                SetBkColor(hdc, BOX_OK_BG);
                return brush_ok as isize as LRESULT;
            }
            if error {
                SetTextColor(hdc, BOX_ERR_FG);
                SetBkColor(hdc, BOX_ERR_BG);
                return brush_err as isize as LRESULT;
            }
            SetTextColor(hdc, BOX_FG);
            SetBkColor(hdc, BOX_BG);
            GetSysColorBrush(COLOR_WINDOW_INDEX) as LRESULT
        }
        WM_CLOSE => {
            finish_prompt(HELPER_EXIT_CANCEL);
            0
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

fn prompt_metrics(kind: PromptKind) -> (i32, i32) {
    match kind {
        PromptKind::Setup => (PROMPT_DESIGN_W, PROMPT_SETUP_CLIENT_H),
        PromptKind::Verify => (PROMPT_DESIGN_W, PROMPT_VERIFY_CLIENT_H),
    }
}

/// Best-effort foreground activation: a helper started from a background
/// updater thread is not always allowed to call SetForegroundWindow directly,
/// so temporarily attach to the foreground thread's input queue.
unsafe fn activate_prompt(hwnd: HWND, focus: HWND) {
    let fg = GetForegroundWindow();
    let fg_thread = if !fg.is_null() {
        GetWindowThreadProcessId(fg, std::ptr::null_mut())
    } else {
        0
    };
    let cur_thread = GetCurrentThreadId();
    let attached =
        fg_thread != 0 && fg_thread != cur_thread && AttachThreadInput(cur_thread, fg_thread, 1) != 0;
    BringWindowToTop(hwnd);
    SetForegroundWindow(hwnd);
    if attached {
        AttachThreadInput(cur_thread, fg_thread, 0);
    }
    if !focus.is_null() {
        SetFocus(focus);
    }
}

fn create_prompt_window(kind: PromptKind, data_dir: PathBuf, hide_capture: bool) -> Result<i32, String> {
    unsafe {
        let hinstance = GetModuleHandleW(std::ptr::null());
        let class_w = wide(PROMPT_CLASS);
        let mut wc: WNDCLASSEXW = std::mem::zeroed();
        wc.cbSize = std::mem::size_of::<WNDCLASSEXW>() as u32;
        wc.style = 0;
        wc.lpfnWndProc = Some(prompt_wndproc);
        wc.hInstance = hinstance;
        wc.hbrBackground = COLOR_WINDOW_BRUSH as *mut c_void;
        wc.lpszClassName = class_w.as_ptr();
        RegisterClassExW(&wc);
        let title = wide("DualSense Mouse — защита обновлений");
        // WS_EX_APPWINDOW keeps the prompt discoverable in the taskbar and
        // Alt+Tab (WS_EX_TOOLWINDOW used to hide it there); topmost keeps the
        // PIN gate above the app while it is open.
        let style = WS_POPUP | WS_CAPTION | WS_SYSMENU | WS_CLIPCHILDREN;
        let exstyle = WS_EX_TOPMOST | WS_EX_APPWINDOW;

        // Monitor containing the cursor (or primary) in physical pixels; the
        // process is per-monitor DPI aware by now.
        let mut cursor = POINT { x: 0, y: 0 };
        if GetCursorPos(&mut cursor) == 0 {
            cursor = POINT { x: 0, y: 0 };
        }
        let monitor = MonitorFromPoint(cursor, MONITOR_DEFAULTTONEAREST);
        let mut mi: MONITORINFO = std::mem::zeroed();
        mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
        let (work_l, work_t, work_r, work_b) =
            if !monitor.is_null() && GetMonitorInfoW(monitor, &mut mi) != 0 {
                (mi.rcWork.left, mi.rcWork.top, mi.rcWork.right, mi.rcWork.bottom)
            } else {
                (
                    0,
                    0,
                    GetSystemMetrics(SM_CXSCREEN),
                    GetSystemMetrics(SM_CYSCREEN),
                )
            };
        let work_w = (work_r - work_l).max(1);
        let work_h = (work_b - work_t).max(1);

        // Create hidden first on the target monitor so GetDpiForWindow reports
        // that monitor's effective DPI (mixed-DPI setups), then size/center.
        // Not WS_VISIBLE yet: all child controls and the final geometry exist
        // before the first ShowWindow, so the dialog never flashes empty.
        let hwnd = CreateWindowExW(
            exstyle,
            class_w.as_ptr(),
            title.as_ptr(),
            style,
            work_l,
            work_t,
            1,
            1,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            hinstance,
            std::ptr::null(),
        );
        if hwnd.is_null() {
            return Err(format!("не удалось создать защищённое окно (код {})", GetLastError()));
        }
        // Capture exclusion is opt-in (app.hide_pin_from_capture) and never
        // applied in a remote session: an invisible topmost window in
        // RDP/streaming blocks the desktop and looks like click-through.
        if hide_capture && !is_remote_session() {
            SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE);
        }

        let dpi = {
            let d = GetDpiForWindow(hwnd);
            if d >= 96 {
                d
            } else {
                GetDpiForSystem().max(96)
            }
        } as f64;
        let (design_w, client_h) = prompt_metrics(kind);
        let scale = (dpi / 96.0)
            .clamp(0.35, 4.0)
            .min(work_w as f64 * 0.46 / design_w as f64)
            .min(work_h as f64 * 0.62 / client_h as f64)
            .max(0.35);
        let sc = |v: i32| -> i32 { (v as f64 * scale).round() as i32 };
        let font_h = |v: f64| -> i32 { -(v * scale).round().max(8.0) as i32 };

        let client_w_px = sc(design_w);
        let client_h_px = sc(client_h);
        let mut rc = RECT {
            left: 0,
            top: 0,
            right: client_w_px,
            bottom: client_h_px,
        };
        AdjustWindowRectEx(&mut rc, style, 0, exstyle);
        let outer_w = (rc.right - rc.left).max(1);
        let outer_h = (rc.bottom - rc.top).max(1);
        let x = if outer_w >= work_w {
            work_l
        } else {
            work_l + (work_w - outer_w) / 2
        };
        let y = if outer_h >= work_h {
            work_t
        } else {
            work_t + (work_h - outer_h) / 2
        };
        SetWindowPos(hwnd, HWND_TOPMOST, x, y, outer_w, outer_h, 0);

        let font_face = wide("Segoe UI");
        let font_header = CreateFontW(
            font_h(22.0), 0, 0, 0, FW_SEMIBOLD as i32, 0, 0, 0, DEFAULT_CHARSET as u32, 0, 0,
            CLEARTYPE_QUALITY as u32, 0, font_face.as_ptr(),
        );
        let font_body = CreateFontW(
            font_h(15.0), 0, 0, 0, FW_NORMAL as i32, 0, 0, 0, DEFAULT_CHARSET as u32, 0, 0,
            CLEARTYPE_QUALITY as u32, 0, font_face.as_ptr(),
        );
        let font_edit = CreateFontW(
            font_h(26.0), 0, 0, 0, FW_SEMIBOLD as i32, 0, 0, 0, DEFAULT_CHARSET as u32, 0, 0,
            CLEARTYPE_QUALITY as u32, 0, font_face.as_ptr(),
        );
        let style_static = 0u32; // SS_LEFT (wraps at word boundaries)
        let (header, hint, ok_label) = match kind {
            PromptKind::Setup => (
                "Защита обновлений: новый PIN",
                "Создайте PIN-код из 4 цифр.\nОн не хранится в открытом виде и нужен для подтверждения обновлений.",
                "Сохранить",
            ),
            PromptKind::Verify => (
                "Подтверждение обновления",
                "Введите PIN-код из 4 цифр, чтобы разрешить\nзагрузку, проверку и установку обновления.",
                "Подтвердить",
            ),
        };
        create_child(
            hwnd, "STATIC", header, style_static, 0,
            sc(22), sc(16), sc(396), sc(30), 0, font_header,
        );
        create_child(
            hwnd, "STATIC", hint, style_static, 0,
            sc(22), sc(48), sc(396), sc(64), 0, font_body,
        );
        create_child(
            hwnd, "STATIC", "Введите PIN-код", style_static, 0,
            sc(99), sc(118), sc(242), sc(20), 0, font_body,
        );
        let boxes1 = create_pin_row(
            hwnd, 99, 140, 50, 50, 14, &ID_PIN_BOXES, &sc, font_edit,
        );
        let boxes2 = if kind == PromptKind::Setup {
            create_child(
                hwnd, "STATIC", "Повторите новый PIN-код", style_static, 0,
                sc(99), sc(204), sc(242), sc(20), 0, font_body,
            );
            create_pin_row(
                hwnd, 99, 226, 50, 50, 14, &ID_CONFIRM_BOXES, &sc, font_edit,
            )
        } else {
            [std::ptr::null_mut(); 4]
        };
        let (status_y, btn_y) = match kind {
            PromptKind::Setup => (288, 338),
            PromptKind::Verify => (204, 256),
        };
        let status = create_child(
            hwnd, "STATIC", "", style_static, 0,
            sc(22), sc(status_y), sc(396), sc(42), 0, font_body,
        );
        create_child(
            hwnd, "BUTTON", ok_label, BS_DEFPUSHBUTTON as u32 | WS_TABSTOP, 0,
            sc(208), sc(btn_y), sc(100), sc(32), ID_BTN_OK, font_body,
        );
        create_child(
            hwnd, "BUTTON", "Отмена", BS_PUSHBUTTON as u32 | WS_TABSTOP, 0,
            sc(318), sc(btn_y), sc(100), sc(32), ID_BTN_CANCEL, font_body,
        );
        let brush_ok = CreateSolidBrush(BOX_OK_BG);
        let brush_err = CreateSolidBrush(BOX_ERR_BG);

        PROMPT_UI.with(|cell| {
            *cell.borrow_mut() = Some(PromptUi {
                kind,
                data_dir,
                boxes1,
                boxes2,
                status,
                font_header,
                font_body,
                font_edit,
                brush_ok,
                brush_err,
                result: HELPER_EXIT_CANCEL,
                success: false,
                error: false,
                submit_pending: false,
            });
        });
        PROMPT_UI_HWND.with(|h| *h.borrow_mut() = hwnd);
        ShowWindow(hwnd, SW_SHOW);
        UpdateWindow(hwnd);
        activate_prompt(hwnd, boxes1[0]);
        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
            // Enter/Escape are handled explicitly: this is a custom window
            // class (not a DialogBox resource), so IsDialogMessageW does not
            // reliably find a default button.
            if msg.message == WM_KEYDOWN {
                match msg.wParam as u16 {
                    VK_RETURN => {
                        SendMessageW(hwnd, WM_COMMAND, ID_BTN_OK as WPARAM, 0);
                        continue;
                    }
                    VK_ESCAPE => {
                        SendMessageW(hwnd, WM_COMMAND, ID_BTN_CANCEL as WPARAM, 0);
                        continue;
                    }
                    VK_BACK => {
                        if handle_backspace() {
                            continue;
                        }
                    }
                    _ => {}
                }
            } else if msg.message == WM_CHAR {
                let ch = msg.wParam as u32;
                if (0x30..=0x39).contains(&ch) {
                    clear_focused_if_filled();
                }
            }
            // Dialog keyboard handling: Tab moves focus between boxes/buttons.
            if IsDialogMessageW(hwnd, &msg) == 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        let result = PROMPT_UI.with(|cell| {
            cell.borrow_mut().take().map(|ui| {
                if !ui.font_header.is_null() {
                    DeleteObject(ui.font_header);
                }
                if !ui.font_body.is_null() {
                    DeleteObject(ui.font_body);
                }
                if !ui.font_edit.is_null() {
                    DeleteObject(ui.font_edit);
                }
                if !ui.brush_ok.is_null() {
                    DeleteObject(ui.brush_ok);
                }
                if !ui.brush_err.is_null() {
                    DeleteObject(ui.brush_err);
                }
                ui.result
            })
        });
        Ok(result.unwrap_or(HELPER_EXIT_ERROR))
    }
}

fn show_error_dialog(message: &str) {
    unsafe {
        let text = wide(message);
        let title = wide("DualSense Mouse — защита обновлений");
        MessageBoxW(std::ptr::null_mut(), text.as_ptr(), title.as_ptr(), MB_OK | MB_ICONERROR | MB_TOPMOST);
    }
}

fn write_output_file(path: &str, bytes: &[u8]) -> bool {
    std::fs::write(path, bytes).is_ok()
}

fn authorize_update_prompt(args: &[String]) -> i32 {
    // authorize-update --data-dir <path> [--hide-capture]
    if args.len() < 3 || args[1] != "--data-dir" {
        return HELPER_EXIT_ERROR;
    }
    let data_dir = PathBuf::from(&args[2]);
    let mut hide_capture = false;
    for arg in &args[3..] {
        if arg == "--hide-capture" {
            hide_capture = true;
        } else {
            return HELPER_EXIT_ERROR;
        }
    }
    // Must be set before any window is created (including error dialogs).
    enable_dpi_awareness();
    let rec = match load_record(&data_dir) {
        Ok(r) => r,
        Err(_) => {
            show_error_dialog("Хранилище PIN-кода повреждено или недоступно. Обновления заблокированы.");
            return HELPER_EXIT_ERROR;
        }
    };
    let kind = match &rec {
        None => PromptKind::Setup,
        Some(r) => {
            let now = now_unix();
            if r.lock_until_unix > now {
                return HELPER_EXIT_LOCKED;
            }
            PromptKind::Verify
        }
    };
    match create_prompt_window(kind, data_dir, hide_capture) {
        Ok(code) => code,
        Err(e) => {
            show_error_dialog(&format!("Не удалось открыть защищённое окно PIN: {e}"));
            HELPER_EXIT_ERROR
        }
    }
}

fn run_selftest(data_dir: &Path) -> (bool, String) {
    let mut out = String::new();
    let mut ok = true;
    let sub = data_dir.join("pin-selftest");
    let _ = std::fs::remove_dir_all(&sub);
    let _ = std::fs::create_dir_all(&sub);
    match enroll_pin(&sub, "4821", false) {
        Ok(()) => out.push_str("PASS pin_enroll\n"),
        Err(e) => {
            ok = false;
            out.push_str(&format!("FAIL pin_enroll: {e}\n"));
        }
    }
    match verify_pin(&sub, "4821") {
        Ok(PinVerify::Ok) => out.push_str("PASS pin_verify\n"),
        other => {
            ok = false;
            out.push_str(&format!("FAIL pin_verify: {other:?}\n"));
        }
    }
    match verify_pin(&sub, "0000") {
        Ok(PinVerify::Wrong { remaining: 4 }) => out.push_str("PASS pin_wrong_counted\n"),
        other => {
            ok = false;
            out.push_str(&format!("FAIL pin_wrong_counted: {other:?}\n"));
        }
    }
    // Tamper one ciphertext byte and make sure it is rejected (DPAPI integrity).
    if let Ok(mut raw) = std::fs::read(pin_store_path(&sub)) {
        if let Some(last) = raw.last_mut() {
            *last ^= 0x01;
        }
        let _ = std::fs::write(pin_store_path(&sub), &raw);
        if load_record(&sub).is_err() {
            out.push_str("PASS pin_tamper_detected\n");
        } else {
            ok = false;
            out.push_str("FAIL pin_tamper_detected\n");
        }
    }
    let _ = std::fs::remove_dir_all(&sub);

    match crate::device_key::DeviceKey::open_or_create() {
        Ok(key) => {
            let thumb = key.thumbprint().unwrap_or_default();
            if valid_pin_format("0000") && thumb.len() == 64 && key.public_blob.len() > 64 {
                out.push_str(&format!("PASS device_key backend={} thumbprint={}\n", key.backend, thumb));
            } else {
                ok = false;
                out.push_str("FAIL device_key shape\n");
            }
            let challenge = b"dsm-selftest-challenge-v1";
            match key.sign_challenge(challenge) {
                Ok(sig) => {
                    if crate::device_key::verify_challenge_signature(&key.public_blob, challenge, &sig).is_ok() {
                        out.push_str("PASS device_challenge_sign_verify\n");
                    } else {
                        ok = false;
                        out.push_str("FAIL device_challenge_sign_verify\n");
                    }
                    if crate::device_key::verify_challenge_signature(&key.public_blob, b"other-challenge", &sig).is_err() {
                        out.push_str("PASS device_challenge_wrong_rejected\n");
                    } else {
                        ok = false;
                        out.push_str("FAIL device_challenge_wrong_rejected\n");
                    }
                }
                Err(e) => {
                    ok = false;
                    out.push_str(&format!("FAIL device_challenge_sign: {e}\n"));
                }
            }
        }
        Err(e) => {
            ok = false;
            out.push_str(&format!("FAIL device_key: {e}\n"));
        }
    }
    out.push_str(if ok { "RESULT PASS\n" } else { "RESULT FAIL\n" });
    (ok, out)
}

/// Entry point of `dsm-security.exe`. Supported commands:
///   authorize-update --data-dir <path>          (PIN prompt; exit 0/1/2/5)
///   device-info --out <file>                    (CNG device key JSON)
///   sign-challenge --challenge-hex <hex> --out <file>
///   verify-license --data-dir <path> --out <file>
///   verify-rotation --domain <DOMAIN> --data <file> --sig <file> --out <file>
///   selftest --data-dir <path> --out <file>
/// Exit codes: 0 = success, 1 = cancelled/invalid license, 2 = error.
pub fn run_security_helper(args: &[String]) -> i32 {
    match args.first().map(|s| s.as_str()) {
        Some("authorize-update") => authorize_update_prompt(args),
        Some("device-info") => {
            if args.len() != 3 || args[1] != "--out" {
                return HELPER_EXIT_ERROR;
            }
            match crate::device_key::device_info_json() {
                Ok(json) => {
                    if write_output_file(&args[2], json.as_bytes()) { HELPER_EXIT_OK } else { HELPER_EXIT_ERROR }
                }
                Err(_) => HELPER_EXIT_ERROR,
            }
        }
        Some("sign-challenge") => {
            if args.len() != 5 || args[1] != "--challenge-hex" || args[3] != "--out" {
                return HELPER_EXIT_ERROR;
            }
            match crate::device_key::sign_challenge_hex(&args[2]) {
                Ok(sig) => {
                    if write_output_file(&args[4], &sig) { HELPER_EXIT_OK } else { HELPER_EXIT_ERROR }
                }
                Err(_) => HELPER_EXIT_ERROR,
            }
        }
        Some("verify-license") => {
            if args.len() != 5 || args[1] != "--data-dir" || args[3] != "--out" {
                return HELPER_EXIT_ERROR;
            }
            let data_dir = PathBuf::from(&args[2]);
            match crate::license::installed_license_json(&data_dir) {
                Ok(json) => {
                    let valid = json.contains("\"valid\":true");
                    if !write_output_file(&args[4], json.as_bytes()) {
                        return HELPER_EXIT_ERROR;
                    }
                    if valid { HELPER_EXIT_OK } else { HELPER_EXIT_CANCEL }
                }
                Err(_) => HELPER_EXIT_ERROR,
            }
        }
        Some("verify-rotation") => {
            // verify-rotation --domain <DOMAIN> --data <file> --sig <file> --out <file>
            if args.len() != 9
                || args[1] != "--domain"
                || args[3] != "--data"
                || args[5] != "--sig"
                || args[7] != "--out"
            {
                return HELPER_EXIT_ERROR;
            }
            let domain = format!("{}\0", args[2]);
            let data = fs::read(&args[4]).unwrap_or_default();
            let sig = fs::read(&args[6]).unwrap_or_default();
            let result = verify_rsa_pss_signature_ring_at(
                UPDATE_SIGNING_KEYS,
                "update-",
                domain.as_bytes(),
                &data,
                &sig,
                current_unix_time(),
            );
            let esc = |s: &str| s.replace('\\', "\\\\").replace('"', "\\\"");
            let (ok, json) = match result {
                Ok(signer) => (
                    true,
                    format!(
                        "{{\"ok\":true,\"rotating\":{},\"signer\":\"{}\"}}",
                        signer.is_rotating(),
                        esc(&signer.describe())
                    ),
                ),
                Err(error) => (false, format!("{{\"ok\":false,\"error\":\"{}\"}}", esc(&error))),
            };
            if !write_output_file(&args[8], json.as_bytes()) {
                return HELPER_EXIT_ERROR;
            }
            if ok { HELPER_EXIT_OK } else { HELPER_EXIT_CANCEL }
        }
        Some("selftest") => {
            if args.len() != 5 || args[1] != "--data-dir" || args[3] != "--out" {
                return HELPER_EXIT_ERROR;
            }
            let (ok, text) = run_selftest(Path::new(&args[2]));
            if !write_output_file(&args[4], text.as_bytes()) {
                return HELPER_EXIT_ERROR;
            }
            if ok { HELPER_EXIT_OK } else { HELPER_EXIT_ERROR }
        }
        _ => HELPER_EXIT_ERROR,
    }
}

// ---------------------------------------------------------------------------
// Main-app entry points
// ---------------------------------------------------------------------------

fn helper_dir() -> Result<PathBuf, String> {
    let exe = std::env::current_exe().map_err(|e| format!("не удалось определить путь программы: {e}"))?;
    exe.parent()
        .map(|p| p.to_path_buf())
        .ok_or_else(|| "не удалось определить папку программы".to_string())
}

/// Prompt the user for the update PIN via the signature-verified helper.
/// Runs BEFORE any update bytes are downloaded. Only exit code 0 from the
/// signed helper is accepted as authorization. `hide_capture` is the explicit
/// `app.hide_pin_from_capture` opt-in (the helper also ignores it in remote
/// sessions so the dialog can never become an invisible blocking window).
pub fn authorize_update(data_dir: &Path, running: &AtomicBool, hide_capture: bool) -> Result<(), String> {
    verify_release_binaries()?;
    let dir = helper_dir()?;
    let helper = dir.join(HELPER_EXE);
    let mut cmd = Command::new(&helper);
    cmd.arg("authorize-update")
        .arg("--data-dir")
        .arg(data_dir);
    if hide_capture {
        cmd.arg("--hide-capture");
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW);
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("не удалось запустить модуль безопасности: {e}"))?;
    let exit_code: i32 = loop {
        match child.try_wait() {
            Ok(Some(st)) => break st.code().unwrap_or(-1),
            Ok(None) => {
                if !running.load(Ordering::Relaxed) {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err("Подтверждение PIN отменено (завершение работы)".into());
                }
                std::thread::sleep(Duration::from_millis(120));
            }
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("ошибка ожидания модуля безопасности: {e}"));
            }
        }
    };
    match exit_code {
        HELPER_EXIT_OK => Ok(()),
        HELPER_EXIT_CANCEL => Err("Обновление отменено: PIN-код не подтверждён".into()),
        HELPER_EXIT_LOCKED => {
            Err("PIN-код временно заблокирован после серии неверных попыток. Повторите позже.".into())
        }
        HELPER_EXIT_ERROR => {
            Err("Модуль безопасности не смог подтвердить PIN-код (хранилище PIN повреждено или недоступно)".into())
        }
        other => Err(format!("Модуль безопасности завершился с кодом {other}")),
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("dsm_pin_{tag}_{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn pin_format_is_exactly_four_ascii_digits() {
        assert!(valid_pin_format("0000"));
        assert!(valid_pin_format("4821"));
        assert!(!valid_pin_format("123"));
        assert!(!valid_pin_format("12345"));
        assert!(!valid_pin_format("12a4"));
        assert!(!valid_pin_format("١٢٣٤"));
        assert!(!valid_pin_format(""));
    }

    #[test]
    fn pin_is_stored_with_argon2id_dpapi_and_verifies() {
        let dir = temp_dir("store");
        assert!(!is_configured(&dir));
        assert_eq!(verify_pin(&dir, "1234").unwrap(), PinVerify::NotConfigured);
        enroll_pin(&dir, "4821", false).unwrap();
        assert!(is_configured(&dir));
        // Cannot overwrite without replace=true.
        assert!(enroll_pin(&dir, "1111", false).is_err());

        // File is DPAPI-encrypted: plaintext PIN, salt and verifier must not
        // be readable in the raw file, and it must not equal a plain SHA-256.
        let raw = fs::read(pin_store_path(&dir)).unwrap();
        assert!(!raw.windows(4).any(|w| w == b"4821"));
        assert!(!raw.windows(4).any(|w| w == b"argon2id" || w == b"verifier"));
        let mut sha = Sha256Ctx::new().unwrap();
        sha.update(b"4821").unwrap();
        let sha_hex = to_hex(&sha.finish().unwrap());
        assert!(!raw.windows(sha_hex.len()).any(|w| w == sha_hex.as_bytes()));

        assert_eq!(verify_pin(&dir, "4821").unwrap(), PinVerify::Ok);
        assert_eq!(verify_pin(&dir, "0000").unwrap(), PinVerify::Wrong { remaining: 4 });
        assert_eq!(verify_pin(&dir, "4821").unwrap(), PinVerify::Ok);
        // Tampering with any ciphertext byte is detected by DPAPI.
        let mut bad = raw.clone();
        let last = bad.len() - 1;
        bad[last] ^= 0x01;
        fs::write(pin_store_path(&dir), &bad).unwrap();
        assert!(load_record(&dir).is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn deleting_pin_store_does_not_reset_gate_to_first_time_setup() {
        let dir = temp_dir("marker");
        enroll_pin(&dir, "4821", false).unwrap();
        assert!(pin_marker_path(&dir).is_file());
        // Simulate an attacker/user deleting pin.dat to get a fresh Setup prompt.
        fs::remove_file(pin_store_path(&dir)).unwrap();
        assert!(is_configured(&dir), "enrollment marker keeps the gate configured");
        assert!(verify_pin(&dir, "4821").is_err(), "missing verifier must fail closed");
        assert!(enroll_pin(&dir, "1111", false).is_err(), "cannot re-enroll over the marker");
        assert!(load_record(&dir).is_err());
        // Only an explicit replace after old-PIN verification can recover, and
        // with a missing verifier that verification fails as well.
        assert!(change_pin(&dir, "4821", "1111").is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn wrong_pin_attempts_trigger_exponential_lockout_and_change_pin() {
        let dir = temp_dir("lockout");
        enroll_pin(&dir, "2468", false).unwrap();
        for expected_remaining in [4, 3, 2, 1] {
            assert_eq!(verify_pin(&dir, "0000").unwrap(), PinVerify::Wrong { remaining: expected_remaining });
        }
        match verify_pin(&dir, "0000").unwrap() {
            PinVerify::Locked { retry_after_secs } => assert!(retry_after_secs >= 29 && retry_after_secs <= 30),
            other => panic!("expected lockout, got {other:?}"),
        }
        // Even the correct PIN is refused while locked.
        assert!(matches!(verify_pin(&dir, "2468").unwrap(), PinVerify::Locked { .. }));
        // Simulate lock expiry (test-only record manipulation) and verify the
        // correct PIN still works and resets counters.
        let mut rec = load_record(&dir).unwrap().unwrap();
        rec.lock_until_unix = 1;
        save_record(&dir, &rec).unwrap();
        assert_eq!(verify_pin(&dir, "2468").unwrap(), PinVerify::Ok);
        let rec = load_record(&dir).unwrap().unwrap();
        assert_eq!(rec.failed_attempts, 0);
        assert_eq!(rec.lock_stage, 0);

        // Change PIN requires the old PIN.
        assert!(change_pin(&dir, "0000", "1357").is_err());
        change_pin(&dir, "2468", "1357").unwrap();
        assert_eq!(verify_pin(&dir, "2468").unwrap(), PinVerify::Wrong { remaining: 4 });
        assert_eq!(verify_pin(&dir, "1357").unwrap(), PinVerify::Ok);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn lock_duration_grows_and_is_capped() {
        assert_eq!(lock_duration_secs(1), 30);
        assert_eq!(lock_duration_secs(2), 60);
        assert_eq!(lock_duration_secs(3), 120);
        assert_eq!(lock_duration_secs(20), 15 * 60);
    }

    #[test]
    fn manifest_signature_verifies_with_pinned_key_and_rejects_tampering() {
        let payload = br#"{"schema":1}"#;
        // RSA-3072 PSS/SHA-256 signature (domain DSM-UPDATE-MANIFEST-V1\0)
        // produced with the release key whose public part is compiled in.
        let sig_hex = "c3a403c30f419a583a656223e62b7facf994717d3a246313e512ed206ec281a6bf8df4eaca6b4868de0e7a06dbeb8ce9e0358c2c23ad4c3c0d86b65dca4a8dd8c5fa97f30c915ab952886a00b776eeeaa30154bf4d467bafe5435e06518ed381df3f16fcdcfee73672f7920b8dda6610a0afc5c8283a903eabcbeaf872f8e445da5c6d705a8bad61084926d3cbb58f4e71b024bbe62f6e860568f569cc0bb19b89d4102d09900244121c4abde877d47e0a37c6098830f6094f8814b54ad4c52bcf299c0f7b711043086c036fbc8cda9c660e99561c3f2879dfac4dd171aecd174a04b025655d801931140f6fb64882010647612b232f3852acb86b595cbb4e0abcd06c6bea0030f6c618b3e4d6f48ee7cf15cb62b09991c1b5a273ce26c488fdffe6c44954e91e5062049740235f401a8887090048e0983a9cf9132b2984ff4399710038319e43bb6a359649329c6d9eaac6f7e9811f28c31f8fc7882d104ac593117fb728f04672d2144d4913dd7862d1d14d240734ee69c41d86b9fc517081";
        let sig = from_hex(sig_hex).expect("hex signature");
        assert_eq!(sig.len(), 384);
        verify_update_manifest_signature(payload, &sig).expect("valid signature");
        // Any modification of the manifest bytes invalidates the signature.
        assert!(verify_update_manifest_signature(br#"{"schema":2}"#, &sig).is_err());
        assert!(verify_update_manifest_signature(b"", &sig).is_err());
        let mut bad_sig = sig.clone();
        bad_sig[0] ^= 0x01;
        assert!(verify_update_manifest_signature(payload, &bad_sig).is_err());
        assert!(verify_update_manifest_signature(payload, &sig[..sig.len() - 1]).is_err());
        assert!(verify_update_manifest_signature(payload, &[]).is_err());
        // Domain separation: a manifest signature must not validate as an
        // application/helper signature.
        assert!(verify_pinned_signature(APP_SIGNATURE_DOMAIN, payload, &sig).is_err());
        assert!(verify_pinned_signature(HELPER_SIGNATURE_DOMAIN, payload, &sig).is_err());
    }

    #[test]
    fn signature_key_ring_supports_rotation_envelopes_and_legacy_raw_signatures() {
        let payload = br#"{"schema":1}"#;
        let sig_hex = "c3a403c30f419a583a656223e62b7facf994717d3a246313e512ed206ec281a6bf8df4eaca6b4868de0e7a06dbeb8ce9e0358c2c23ad4c3c0d86b65dca4a8dd8c5fa97f30c915ab952886a00b776eeeaa30154bf4d467bafe5435e06518ed381df3f16fcdcfee73672f7920b8dda6610a0afc5c8283a903eabcbeaf872f8e445da5c6d705a8bad61084926d3cbb58f4e71b024bbe62f6e860568f569cc0bb19b89d4102d09900244121c4abde877d47e0a37c6098830f6094f8814b54ad4c52bcf299c0f7b711043086c036fbc8cda9c660e99561c3f2879dfac4dd171aecd174a04b025655d801931140f6fb64882010647612b232f3852acb86b595cbb4e0abcd06c6bea0030f6c618b3e4d6f48ee7cf15cb62b09991c1b5a273ce26c488fdffe6c44954e91e5062049740235f401a8887090048e0983a9cf9132b2984ff4399710038319e43bb6a359649329c6d9eaac6f7e9811f28c31f8fc7882d104ac593117fb728f04672d2144d4913dd7862d1d14d240734ee69c41d86b9fc517081";
        let raw = from_hex(sig_hex).expect("hex signature");
        assert!(!UPDATE_SIGNING_KEYS.is_empty());
        assert_eq!(UPDATE_SIGNING_KEYS[0].id, UPDATE_SIGNING_KEY_ID);
        assert_eq!(update_signing_key_ids(), vec![UPDATE_SIGNING_KEY_ID]);
        // Decoy key first (the license key is a different RSA-3072 key): the
        // legacy raw signature still verifies with the second key in the ring.
        let other_modulus = "9a3734b59e98ab0c3d39dc0c3e5309d41fecd5978cabb7a21fe45f2d3491a34b8a9de52dc363d4ca627770ded6b9e95587453e27e4dd3de201e937fe3595e1447db746a6c1ad59e1dc292e6677140769a30b5c4b3a6e145ca8f34bd4f9e9097b329bdf5ad1d9e7a3c2855618861e6395c7a4b2141b3ccf5b05d8b895587e8bab657c632da792a9d8b2732e7d9ca6e519c844d0391840db909b34561dba6078097fd508280f3de877fbd47c7bb51611b43b911762b71ebec26dfe7130c68cb456bcf06106d8ad349945acca6679fe0a33d2267d71a0cfdf1208e91f10e098c6a9becb45edade8d42513cce34d5d035478795db8102b92401e2c7227b0c9c2b6a8a1e041193de02a9ea61ecdeec15f9f077f3be21b1681c178b343c3eb596ee8be1cf5065f1c93ff540fd1580fc7ddf4c895e6f9cd0f47f698ef050904476cef5ebc4c3593b31ef9d288316c5247d48580303eaf9f10c4fb92dc21fb7ba26bfe764020b1557132f037c868e1048ed8c11bd7524b5f1236ac8e859854b4c107fcf1";
        let rotating = [
            PinnedRsaKey {
                id: "update-decoy000",
                modulus_hex: other_modulus,
                exponent_hex: "010001",
            },
            UPDATE_SIGNING_KEYS[0],
        ];
        let verified = verify_rsa_pss_signature_ring(&rotating, UPDATE_SIGNATURE_DOMAIN, payload, &raw)
            .expect("legacy raw signature verified by second key in ring");
        assert_eq!(verified, UPDATE_SIGNING_KEY_ID);
        // Envelope with explicit key id verifies; unknown id is rejected.
        let envelope = format!("{SIGNATURE_ENVELOPE_PREFIX}{UPDATE_SIGNING_KEY_ID}\n{sig_hex}");
        assert_eq!(
            verify_update_manifest_signature_with_key(payload, envelope.as_bytes()).unwrap(),
            UPDATE_SIGNING_KEY_ID
        );
        let unknown = format!("{SIGNATURE_ENVELOPE_PREFIX}update-unknown\n{sig_hex}");
        assert!(verify_update_manifest_signature_with_key(payload, unknown.as_bytes()).is_err());
        // Envelope with tampered payload or tampered hex is rejected.
        assert!(verify_update_manifest_signature_with_key(br#"{"schema":2}"#, envelope.as_bytes()).is_err());
        let bad_envelope = format!("{SIGNATURE_ENVELOPE_PREFIX}{UPDATE_SIGNING_KEY_ID}\nzzzz");
        assert!(verify_update_manifest_signature_with_key(payload, bad_envelope.as_bytes()).is_err());
    }

    #[test]
    fn rotation_token_envelope_accepts_valid_window_and_rejects_tampering() {
        // Test fixture generated by scripts/sign-release-binaries.ps1-equivalent
        // flow (Sign-ArtifactWithRotatingToken) with the real root key:
        // token update-002ed9ec gen 1, certified by update-5eb46e9a.
        const ROT_ENVELOPE: &str = r#"DSM-ROT1
token_id=update-002ed9ec
generation=1
issued_unix=1798637379
valid_until_unix=1801229379
root_id=update-5eb46e9a
token_modulus_hex=b6145fa9e43ee0436ad61b195fe5c17522616fc04d5c375dc24216f612e9624523cba74aaca6ac7783930a226d660682cf56450def21fc91ae638bd288c063122613f5e8149f3dce1e4b758ddf0507434b25df4e30f81747facbff654f5a63a7d5599947c65c9a2d0c3fd95f1ab10aa6f00604fdb6b8839e2dcacdbf8a1cb63a24e9794a31b9bd4b5190cc7b85ed98253f97e7e3851f20824e8c984cbbd44440fdb4f4ac632f118bc27706e185c3662bdc371808358abf155383b80b6fe53727c5089bf2f5e781fdefb3a705f185efc4ee89fd1bff3b5527c7948bdeb3ced5d41c047c61e891aaddd4e128ba44279c8e6a3ec7916ed81c3042823e193eccf50a0e3b014bfff15ace3359eb161257d8c39428359d5274741f49a69cb6027b316f533dd1809c906e45527fb5c649226f01d9ca739087a2417be0c48e05c63f5daa5b0a5e601f6a32668944bc75a74daa7c2170f9a4893a09a44ba5eec55f468c936259761dc71270008434eeec54ba3089334194f019c55bc9d5af8b78f33309a5
token_exponent_hex=010001
cert_sig=6bf34ace7aaf1871b661e28e05433c5356479ca95494c324473c72a38098d8e9cda0114c841b494c90e210ea73d2ad5aa0573ee37e82ef5d34837a98265136a1c7695ae52fe3b5c080bc0340b238809566dd8ad2ce0d6e42c1396e04fcb795b21eb5cfcb282f9234c2e33b08503d890e6cf5b91901c98b2aeb4071cb1f9cfeeef4817ea965f22e53c9565bea8ee0784c3f658d087772b0350c4951d249a876cf5d8b7fdd76d90042751b7849283e2bcb6179ae09658e20f5451be5f3dff8c33854fe2509a2410bc8ed4f47798aa55b1f5c4f4f29f1e3f81487ca52f63af271ce2c80bb57e194dc98b8d1e99d9d7aab29810df1768d6dd687ea7e7b355d7dd7bc2bb372c7e8d6f20a3135c7ddcadbce022765a12bb125c594f8dcb74dc2319e5897e3247046ebe3244c5f1d67ee97e66dc299fd6a4f8bc6e7203d98985044373c1554520c5926c66d04556b576cfb3c8cb2144fb3b3f894fe9b71c59365cfed7c282eeb91265fe0eedf8859c3783211643da1e23f475263f3964045064e19d643
payload_sig=15dbcc90327cb8e7580d827f065c7de4ba4137a458ce33ebd26fc7baaa3b70e87366c30f4e4e6c7392ba549bcb1be9cb5466741955e227f95db5ea71bde9bbccab8907cd799476940805a21e335153ab5e950c08e2a8de16d7aca1a77e1258fdecedd2f7b49bddaebc67ad0aff62d0b8ba039301299b4b3464a78ffa95c86f23abbbc1e9788791b6bc24fc1d6d363cf62c54a496b70e9a63dbe4a182228ed40d0aabc40b7d7bab34f0b3794eccbf981732f9dd01b47fc26cdba4fbdd78de54bd126e4e89f906c3a5998a8dc88aaac579a0569887b6576b6535aa3c094f4939bad2127416d904491b11e90e0dafad19d3439b59639422de67efd4b8b66836f9c0650bb706d7daa23504d294ea325e4a92779c21775aeeaba96ffb004db768a404c40e02816f894f35f190971f574bca53ce91e63ea7ac4750e110501018d08f08a00f243470355ca9a47b39cf0904eff0743cdc7e7507348d703cb1223c1d1822fb74f6096635f69085795b262cb80b3d726e3e2d7fbb1a8158bec23997cedbfd
"#;
        const ROT_PAYLOAD: &[u8] = br#"{"schema":1,"fixture":"rotation-unit-test"}"#;
        const ROT_ISSUED: u64 = 1798637379;
        const ROT_VALID_UNTIL: u64 = 1801229379;
        let env = ROT_ENVELOPE.as_bytes();
        let signer = verify_rsa_pss_signature_ring_at(
            UPDATE_SIGNING_KEYS,
            "update-",
            UPDATE_SIGNATURE_DOMAIN,
            ROT_PAYLOAD,
            env,
            ROT_ISSUED + 120,
        )
        .expect("valid rotation envelope");
        assert!(signer.is_rotating());
        match &signer {
            VerifiedSigner::Rotating(token) => {
                assert_eq!(token.token_id, "update-002ed9ec");
                assert_eq!(token.root_id, UPDATE_SIGNING_KEY_ID);
                assert_eq!(token.generation, 1);
                assert_eq!(token.issued_unix, ROT_ISSUED);
                assert_eq!(token.valid_until_unix, ROT_VALID_UNTIL);
            }
            _ => panic!("expected a rotating signer"),
        }
        assert!(signer.describe().contains("update-002ed9ec") && signer.describe().contains("gen 1"));
        let desc = verify_update_manifest_signature_with_key_at(
            ROT_PAYLOAD,
            env,
            ROT_VALID_UNTIL + ROTATION_CLOCK_SKEW_SECONDS,
        )
        .expect("valid until the end of the grace window");
        assert!(desc.contains("update-002ed9ec") && desc.contains("rot token gen 1"));
        // TOTP-style grace window: expired after valid_until + skew.
        assert!(verify_update_manifest_signature_with_key_at(
            ROT_PAYLOAD,
            env,
            ROT_VALID_UNTIL + ROTATION_CLOCK_SKEW_SECONDS + 1
        )
        .is_err());
        // Not yet valid more than skew before issued_unix.
        assert!(verify_update_manifest_signature_with_key_at(
            ROT_PAYLOAD,
            env,
            ROT_ISSUED - ROTATION_CLOCK_SKEW_SECONDS - 1
        )
        .is_err());
        // Tampered payload / wrong domain / wrong role prefix.
        assert!(verify_update_manifest_signature_with_key_at(
            br#"{"schema":1,"fixture":"tampered"}"#,
            env,
            ROT_ISSUED + 1
        )
        .is_err());
        assert!(verify_rsa_pss_signature_ring_at(
            UPDATE_SIGNING_KEYS,
            "update-",
            APP_SIGNATURE_DOMAIN,
            ROT_PAYLOAD,
            env,
            ROT_ISSUED + 1
        )
        .is_err());
        assert!(verify_rsa_pss_signature_ring_at(
            UPDATE_SIGNING_KEYS,
            "license-",
            UPDATE_SIGNATURE_DOMAIN,
            ROT_PAYLOAD,
            env,
            ROT_ISSUED + 1
        )
        .is_err());
        // Structural tampering: key/id mismatch, bad generation, extra field,
        // unknown root, missing field, flipped signature byte, lifetime limit.
        let bad_mod = ROT_ENVELOPE.replace("token_modulus_hex=", "token_modulus_hex=00");
        assert!(verify_update_manifest_signature_with_key_at(ROT_PAYLOAD, bad_mod.as_bytes(), ROT_ISSUED + 1).is_err());
        let bad_gen = ROT_ENVELOPE.replace("generation=1", "generation=abc");
        assert!(verify_update_manifest_signature_with_key_at(ROT_PAYLOAD, bad_gen.as_bytes(), ROT_ISSUED + 1).is_err());
        let extra = format!("{ROT_ENVELOPE}bogus=1\n");
        assert!(verify_update_manifest_signature_with_key_at(ROT_PAYLOAD, extra.as_bytes(), ROT_ISSUED + 1).is_err());
        let unknown_root = ROT_ENVELOPE.replace("root_id=update-5eb46e9a", "root_id=update-deadbeef");
        assert!(verify_update_manifest_signature_with_key_at(ROT_PAYLOAD, unknown_root.as_bytes(), ROT_ISSUED + 1).is_err());
        let missing = ROT_ENVELOPE.lines().filter(|l| !l.starts_with("payload_sig=")).collect::<Vec<_>>().join("\n") + "\n";
        assert!(verify_update_manifest_signature_with_key_at(ROT_PAYLOAD, missing.as_bytes(), ROT_ISSUED + 1).is_err());
        let mut flipped = env.to_vec();
        let last = flipped.len() - 2;
        flipped[last] = if flipped[last] == b'0' { b'1' } else { b'0' };
        assert!(verify_update_manifest_signature_with_key_at(ROT_PAYLOAD, &flipped, ROT_ISSUED + 1).is_err());
        let too_long = ROT_ENVELOPE.replace(&format!("valid_until_unix={ROT_VALID_UNTIL}"), "valid_until_unix=18012293799");
        assert!(verify_update_manifest_signature_with_key_at(ROT_PAYLOAD, too_long.as_bytes(), ROT_ISSUED + 1).is_err());
    }

    /// Release smoke test (ignored by default): verifies the actual signed
    /// artifacts in dist\ with the same pinned public key compiled into the
    /// app. Run after scripts\sign-release-binaries.ps1 and
    /// scripts\build-update-manifest.ps1:
    ///   cargo test --bin dualsense-mouse -- --ignored release_artifacts_signatures_verify
    #[test]
    #[ignore = "release smoke test; run manually after signing dist artifacts"]
    fn release_artifacts_signatures_verify() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("dist");
        verify_signed_file(
            &root.join("DualSenseMouse.exe"),
            &root.join("DualSenseMouse.exe.sig"),
            APP_SIGNATURE_DOMAIN,
            "app",
        )
        .unwrap();
        verify_signed_file(
            &root.join("dsm-security.exe"),
            &root.join("dsm-security.sig"),
            HELPER_SIGNATURE_DOMAIN,
            "helper",
        )
        .unwrap();
        let manifest = fs::read(root.join("update-manifest.json")).unwrap();
        let sig = fs::read(root.join("update-manifest.json.sig")).unwrap();
        verify_update_manifest_signature(&manifest, &sig).unwrap();
        let mut tampered = manifest.clone();
        tampered.push(b' ');
        assert!(verify_update_manifest_signature(&tampered, &sig).is_err());
    }

    #[test]
    fn helper_args_require_the_expected_command() {
        assert_eq!(run_security_helper(&[]), HELPER_EXIT_ERROR);
        assert_eq!(run_security_helper(&["bogus".into(), "--data-dir".into(), "x".into()]), HELPER_EXIT_ERROR);
        assert_eq!(run_security_helper(&["authorize-update".into(), "--other".into(), "x".into()]), HELPER_EXIT_ERROR);
    }
}
