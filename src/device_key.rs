//! Hardware-bound device identity for future paid features / license binding.
//!
//! Creates (once per user) a non-exportable RSA-2048 key in the Windows CNG
//! key store: `Microsoft Platform Crypto Provider` (TPM-backed) is preferred;
//! if a TPM is unavailable/blocked, falls back to `Microsoft Software Key
//! Storage Provider` (non-exportable key protected by Windows/DPAPI). The
//! private key never leaves CNG; the app can export only the public key and
//! ask CNG to sign server-provided challenges. That gives a payment/license
//! server a way to bind a license to this device and verify possession.
//!
//! This module is self-contained and compiled into both the main app and the
//! signed `dsm-security.exe` helper.

#![allow(dead_code)]

use std::ffi::c_void;
use windows_sys::Win32::Security::Cryptography::{
    BCryptCloseAlgorithmProvider, BCryptDestroyKey, BCryptImportKeyPair, BCryptOpenAlgorithmProvider,
    BCryptVerifySignature, BCRYPT_ALG_HANDLE, BCRYPT_KEY_HANDLE, BCRYPT_PAD_PKCS1,
    BCRYPT_PKCS1_PADDING_INFO, BCRYPT_RSA_ALGORITHM, BCRYPT_RSAPUBLIC_BLOB, MS_KEY_STORAGE_PROVIDER,
    MS_PLATFORM_CRYPTO_PROVIDER, NCRYPT_KEY_HANDLE, NCRYPT_LENGTH_PROPERTY,
    NCRYPT_PAD_PKCS1_FLAG, NCRYPT_PROV_HANDLE, NCRYPT_RSA_ALGORITHM, NCRYPT_SILENT_FLAG,
    NCryptCreatePersistedKey, NCryptExportKey, NCryptFinalizeKey, NCryptFreeObject, NCryptOpenKey,
    NCryptOpenStorageProvider, NCryptSetProperty, NCryptSignHash,
};

const DEVICE_KEY_NAME: &str = "DualSenseMouse.DeviceKey.v1";
const DEVICE_KEY_BITS: u32 = 2048;
const CHALLENGE_DOMAIN: &[u8] = b"DSM-DEVICE-CHALLENGE-V1\0";

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn to_hex(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push_str(&format!("{b:02x}"));
    }
    s
}

struct ProvGuard(NCRYPT_PROV_HANDLE);
impl Drop for ProvGuard {
    fn drop(&mut self) {
        if self.0 != 0 {
            unsafe {
                NCryptFreeObject(self.0);
            }
        }
    }
}

struct KeyGuard(NCRYPT_KEY_HANDLE);
impl Drop for KeyGuard {
    fn drop(&mut self) {
        if self.0 != 0 {
            unsafe {
                NCryptFreeObject(self.0);
            }
        }
    }
}

/// An open handle to the persisted device key plus its public blob.
pub struct DeviceKey {
    provider: ProvGuard,
    key: KeyGuard,
    /// `"tpm"` (Microsoft Platform Crypto Provider) or `"software"`.
    pub backend: &'static str,
    /// CNG `BCRYPT_RSAPUBLIC_BLOB` bytes.
    pub public_blob: Vec<u8>,
}

impl DeviceKey {
    /// Open the persisted per-user device key, creating it on first use.
    /// Prefers the TPM-backed platform provider and falls back to the software
    /// key storage provider.
    pub fn open_or_create() -> Result<Self, String> {
        match Self::open_in(MS_PLATFORM_CRYPTO_PROVIDER, "tpm") {
            Ok(k) => Ok(k),
            Err(tpm_err) => Self::open_in(MS_KEY_STORAGE_PROVIDER, "software").map_err(|sw_err| {
                format!("CNG device key unavailable (tpm: {tpm_err}; software: {sw_err})")
            }),
        }
    }

    fn open_in(provider_name: windows_sys::core::PCWSTR, backend: &'static str) -> Result<Self, String> {
        let key_name = wide(DEVICE_KEY_NAME);
        unsafe {
            let mut prov: NCRYPT_PROV_HANDLE = 0;
            let hr = NCryptOpenStorageProvider(&mut prov, provider_name, 0);
            if hr < 0 || prov == 0 {
                return Err(format!("NCryptOpenStorageProvider 0x{:08X}", hr as u32));
            }
            let provider = ProvGuard(prov);

            let mut key: NCRYPT_KEY_HANDLE = 0;
            let hr = NCryptOpenKey(
                provider.0,
                &mut key,
                key_name.as_ptr(),
                0,
                NCRYPT_SILENT_FLAG,
            );
            if hr < 0 || key == 0 {
                // Create a fresh persisted key (2048-bit RSA).
                key = 0;
                let hr = NCryptCreatePersistedKey(
                    provider.0,
                    &mut key,
                    NCRYPT_RSA_ALGORITHM,
                    key_name.as_ptr(),
                    0,
                    0,
                );
                if hr < 0 || key == 0 {
                    return Err(format!("NCryptCreatePersistedKey 0x{:08X}", hr as u32));
                }
                let bits = DEVICE_KEY_BITS;
                let hr = NCryptSetProperty(
                    key,
                    NCRYPT_LENGTH_PROPERTY,
                    &bits as *const u32 as *const u8,
                    4,
                    0,
                );
                if hr < 0 {
                    NCryptFreeObject(key);
                    return Err(format!("NCryptSetProperty(Length) 0x{:08X}", hr as u32));
                }
                let hr = NCryptFinalizeKey(key, NCRYPT_SILENT_FLAG);
                if hr < 0 {
                    NCryptFreeObject(key);
                    return Err(format!("NCryptFinalizeKey 0x{:08X}", hr as u32));
                }
            }
            let key = KeyGuard(key);

            let mut needed: u32 = 0;
            let hr = NCryptExportKey(
                key.0,
                0,
                BCRYPT_RSAPUBLIC_BLOB,
                std::ptr::null(),
                std::ptr::null_mut(),
                0,
                &mut needed,
                NCRYPT_SILENT_FLAG,
            );
            if hr < 0 || needed == 0 || needed > 16 * 1024 {
                return Err(format!("NCryptExportKey(size) 0x{:08X}", hr as u32));
            }
            let mut blob = vec![0u8; needed as usize];
            let hr = NCryptExportKey(
                key.0,
                0,
                BCRYPT_RSAPUBLIC_BLOB,
                std::ptr::null(),
                blob.as_mut_ptr(),
                blob.len() as u32,
                &mut needed,
                NCRYPT_SILENT_FLAG,
            );
            if hr < 0 {
                return Err(format!("NCryptExportKey 0x{:08X}", hr as u32));
            }
            blob.truncate(needed as usize);
            Ok(Self {
                provider,
                key,
                backend,
                public_blob: blob,
            })
        }
    }

    /// SHA-256 of the public key blob (stable per device/user key).
    pub fn thumbprint(&self) -> Result<String, String> {
        crate::secure_pin::sha256_hex(&self.public_blob)
    }

    pub fn public_key_hex(&self) -> String {
        to_hex(&self.public_blob)
    }

    /// Sign a server challenge (domain separated) with the non-exportable
    /// private key; returns RSA-2048 PKCS#1 v1.5 SHA-256 signature bytes.
    pub fn sign_challenge(&self, challenge: &[u8]) -> Result<Vec<u8>, String> {
        let hash = crate::secure_pin::sha256_domain(CHALLENGE_DOMAIN, challenge)?;
        let alg = wide("SHA256");
        let padding = BCRYPT_PKCS1_PADDING_INFO {
            pszAlgId: alg.as_ptr(),
        };
        unsafe {
            let mut needed: u32 = 0;
            let mut hr = NCryptSignHash(
                self.key.0,
                &padding as *const BCRYPT_PKCS1_PADDING_INFO as *const c_void,
                hash.as_ptr(),
                hash.len() as u32,
                std::ptr::null_mut(),
                0,
                &mut needed,
                NCRYPT_PAD_PKCS1_FLAG,
            );
            if hr < 0 || needed == 0 || needed > 1024 {
                return Err(format!("NCryptSignHash(size) 0x{:08X}", hr as u32));
            }
            let mut sig = vec![0u8; needed as usize];
            hr = NCryptSignHash(
                self.key.0,
                &padding as *const BCRYPT_PKCS1_PADDING_INFO as *const c_void,
                hash.as_ptr(),
                hash.len() as u32,
                sig.as_mut_ptr(),
                sig.len() as u32,
                &mut needed,
                NCRYPT_PAD_PKCS1_FLAG,
            );
            if hr < 0 {
                return Err(format!("NCryptSignHash 0x{:08X}", hr as u32));
            }
            sig.truncate(needed as usize);
            let _ = &self.provider;
            Ok(sig)
        }
    }
}

/// Verify a challenge signature with a device public key blob (what a future
/// license/payment server would do). Pure verification; no private key.
pub fn verify_challenge_signature(
    public_blob: &[u8],
    challenge: &[u8],
    signature: &[u8],
) -> Result<(), String> {
    let hash = crate::secure_pin::sha256_domain(CHALLENGE_DOMAIN, challenge)?;
    let alg = wide("SHA256");
    let padding = BCRYPT_PKCS1_PADDING_INFO {
        pszAlgId: alg.as_ptr(),
    };
    unsafe {
        let mut bc_alg: BCRYPT_ALG_HANDLE = std::ptr::null_mut();
        let st = BCryptOpenAlgorithmProvider(&mut bc_alg, BCRYPT_RSA_ALGORITHM, std::ptr::null(), 0);
        if st < 0 || bc_alg.is_null() {
            return Err("BCryptOpenAlgorithmProvider(RSA) failed".into());
        }
        let mut bc_key: BCRYPT_KEY_HANDLE = std::ptr::null_mut();
        let st = BCryptImportKeyPair(
            bc_alg,
            std::ptr::null_mut(),
            BCRYPT_RSAPUBLIC_BLOB,
            &mut bc_key,
            public_blob.as_ptr(),
            public_blob.len() as u32,
            0,
        );
        if st < 0 || bc_key.is_null() {
            BCryptCloseAlgorithmProvider(bc_alg, 0);
            return Err("некорректный публичный ключ устройства".into());
        }
        let st = BCryptVerifySignature(
            bc_key,
            &padding as *const BCRYPT_PKCS1_PADDING_INFO as *const c_void,
            hash.as_ptr(),
            hash.len() as u32,
            signature.as_ptr(),
            signature.len() as u32,
            BCRYPT_PAD_PKCS1,
        );
        BCryptDestroyKey(bc_key);
        BCryptCloseAlgorithmProvider(bc_alg, 0);
        if st < 0 {
            Err("подпись устройства недействительна".into())
        } else {
            Ok(())
        }
    }
}

/// Helper CLI: returns a JSON object with backend/public key/thumbprint and
/// proves possession by signing a random challenge; used by tests and could
/// back a future activation request.
pub fn device_info_json() -> Result<String, String> {
    let key = DeviceKey::open_or_create()?;
    let thumb = key.thumbprint()?;
    let challenge = random_challenge()?;
    let sig = key.sign_challenge(&challenge)?;
    verify_challenge_signature(&key.public_blob, &challenge, &sig)?;
    Ok(serde_json::json!({
        "schema": 1,
        "backend": key.backend,
        "public_key_hex": key.public_key_hex(),
        "thumbprint": thumb,
        "challenge_hex": to_hex(&challenge),
        "challenge_signature_hex": to_hex(&sig),
        "possession_verified": true,
    })
    .to_string())
}

fn random_challenge() -> Result<Vec<u8>, String> {
    use windows_sys::Win32::Security::Cryptography::{
        BCryptGenRandom, BCRYPT_USE_SYSTEM_PREFERRED_RNG,
    };
    let mut buf = vec![0u8; 32];
    let ok = unsafe {
        BCryptGenRandom(
            std::ptr::null_mut(),
            buf.as_mut_ptr(),
            buf.len() as u32,
            BCRYPT_USE_SYSTEM_PREFERRED_RNG,
        )
    } == 0;
    if !ok {
        return Err("не удалось получить случайный challenge".into());
    }
    Ok(buf)
}

/// Helper CLI: sign a caller-provided challenge hex (future online activation).
pub fn sign_challenge_hex(challenge_hex: &str) -> Result<Vec<u8>, String> {
    let bytes = from_hex_local(challenge_hex).ok_or_else(|| "некорректный hex challenge".to_string())?;
    if bytes.is_empty() || bytes.len() > 1024 {
        return Err("challenge должен быть от 1 до 1024 байт".into());
    }
    let key = DeviceKey::open_or_create()?;
    key.sign_challenge(&bytes)
}

fn from_hex_local(s: &str) -> Option<Vec<u8>> {
    if s.is_empty() || s.len() % 2 != 0 {
        return None;
    }
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len() / 2);
    for pair in bytes.chunks_exact(2) {
        let hi = (pair[0] as char).to_digit(16)?;
        let lo = (pair[1] as char).to_digit(16)?;
        out.push(((hi << 4) | lo) as u8);
    }
    Some(out)
}
