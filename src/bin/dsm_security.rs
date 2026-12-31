//! `dsm-security.exe` — separate, signed security helper process.
//!
//! It hosts the protected native PIN prompt and the PIN verifier storage
//! (`src/secure_pin.rs`). The main application refuses to download/install
//! updates unless this exact binary carries a valid RSA-3072 PSS signature
//! from the pinned release key (checked before every launch).
#![cfg_attr(all(not(debug_assertions), not(feature = "console")), windows_subsystem = "windows")]

#[path = "../secure_pin.rs"]
mod secure_pin;
#[path = "../device_key.rs"]
mod device_key;
#[path = "../edition.rs"]
mod edition;
#[path = "../version.rs"]
mod version;
#[path = "../license.rs"]
mod license;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    std::process::exit(secure_pin::run_security_helper(&args));
}
