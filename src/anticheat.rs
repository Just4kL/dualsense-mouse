//! Anti-cheat detection: running processes, running Win32 services and loaded
//! kernel drivers checked against `assets/anticheat_rules.json`.
//!
//! The detector is a passive safety switch: while an anti-cheat is active the
//! optional mouse driver is never used, and by default (`anticheat_action =
//! passive`) the whole input layer pauses. It does NOT try to hide anything
//! from anti-cheat software and is only a heuristic (official names can be
//! copied by other software; renamed binaries are not recognized).

use crate::log;
use serde::Deserialize;
use std::collections::BTreeSet;
use std::sync::OnceLock;
use windows_sys::Win32::Foundation::{GetLastError, ERROR_MORE_DATA, INVALID_HANDLE_VALUE};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::ProcessStatus::{EnumDeviceDrivers, GetDeviceDriverBaseNameW};
use windows_sys::Win32::System::Services::{
    CloseServiceHandle, EnumServicesStatusExW, OpenSCManagerW, ENUM_SERVICE_STATUS_PROCESSW,
    SC_ENUM_PROCESS_INFO, SC_MANAGER_ENUMERATE_SERVICE, SERVICE_ACTIVE, SERVICE_WIN32,
};

/// How long detections are kept after the last positive scan (hysteresis) and
/// how many consecutive clean scans are required before clearing.
pub const CLEAR_HOLD_MS: u64 = 10_000;
pub const CLEAR_MIN_SCANS: u32 = 3;

#[derive(Clone, Debug, Deserialize)]
pub struct RulesFile {
    #[serde(default)]
    pub rules_version: u32,
    #[serde(default)]
    pub rules: Vec<Rule>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Rule {
    pub id: String,
    pub label: String,
    #[serde(default = "default_confirmed")]
    pub status: String,
    #[serde(default)]
    pub processes: Vec<String>,
    #[serde(default)]
    pub services: Vec<String>,
    #[serde(default)]
    pub service_prefixes: Vec<String>,
    #[serde(default)]
    pub drivers: Vec<String>,
}

fn default_confirmed() -> String {
    "confirmed".to_string()
}

/// One positive match (serialized to the web UI).
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct Detection {
    pub rule_id: String,
    pub label: String,
    pub kind: &'static str,
    pub name: String,
}

/// Lower-case names collected from Windows in one scan round.
#[derive(Clone, Debug, Default)]
pub struct Snapshot {
    pub processes: Vec<String>,
    pub services: Vec<String>,
    pub drivers: Vec<String>,
    pub scan_ok: bool,
}

/// Parsed rule list (embedded into the binary, versioned in the repository).
pub fn rules() -> &'static RulesFile {
    static RULES: OnceLock<RulesFile> = OnceLock::new();
    RULES.get_or_init(|| {
        match serde_json::from_str::<RulesFile>(include_str!("../assets/anticheat_rules.json")) {
            Ok(r) => r,
            Err(e) => {
                log::warn(format!("Список античитов не разобран ({e}); детектор отключён"));
                RulesFile { rules_version: 0, rules: Vec::new() }
            }
        }
    })
}

/// Pure matcher over a snapshot (no WinAPI; unit-testable).
pub fn evaluate(snapshot: &Snapshot, rules: &RulesFile) -> Vec<Detection> {
    let procs: BTreeSet<&str> = snapshot.processes.iter().map(|s| s.as_str()).collect();
    let services: BTreeSet<&str> = snapshot.services.iter().map(|s| s.as_str()).collect();
    let drivers: BTreeSet<&str> = snapshot.drivers.iter().map(|s| s.as_str()).collect();
    let mut out: Vec<Detection> = Vec::new();
    let mut push = |d: Detection| {
        if !out.iter().any(|o| {
            o.rule_id == d.rule_id && o.kind == d.kind && o.name.eq_ignore_ascii_case(&d.name)
        }) {
            out.push(d);
        }
    };
    for rule in &rules.rules {
        if rule.status != "confirmed" {
            continue;
        }
        for p in &rule.processes {
            let low = p.to_ascii_lowercase();
            if procs.contains(low.as_str()) {
                push(Detection {
                    rule_id: rule.id.clone(),
                    label: rule.label.clone(),
                    kind: "process",
                    name: low,
                });
            }
        }
        for s in &rule.services {
            let low = s.to_ascii_lowercase();
            if services.contains(low.as_str()) {
                push(Detection {
                    rule_id: rule.id.clone(),
                    label: rule.label.clone(),
                    kind: "service",
                    name: s.clone(),
                });
            }
        }
        for prefix in &rule.service_prefixes {
            let pl = prefix.to_ascii_lowercase();
            for &s in &services {
                if !pl.is_empty() && s.starts_with(&pl) {
                    push(Detection {
                        rule_id: rule.id.clone(),
                        label: rule.label.clone(),
                        kind: "service",
                        name: s.to_string(),
                    });
                }
            }
        }
        for d in &rule.drivers {
            let low = d.to_ascii_lowercase();
            if drivers.contains(low.as_str()) {
                push(Detection {
                    rule_id: rule.id.clone(),
                    label: rule.label.clone(),
                    kind: "driver",
                    name: low,
                });
            }
        }
    }
    out
}

/// Unique family labels in rule order (the legacy `detected` list).
pub fn labels(detections: &[Detection]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for d in detections {
        if !out.iter().any(|l| l == &d.label) {
            out.push(d.label.clone());
        }
    }
    out
}

/// Match a list of process names only (kept for the watcher tests and as a
/// cheap process-only preview of the rules).
#[allow(dead_code)]
pub fn match_process_names<'a>(names: impl Iterator<Item = &'a str>) -> Vec<String> {
    let procs: Vec<String> = names.map(|s| s.to_ascii_lowercase()).collect();
    let snap = Snapshot { processes: procs, ..Snapshot::default() };
    labels(&evaluate(&snap, rules()))
}

// ---------------------------------------------------------------------------
// Hysteresis state machine (pure, unit-testable)
// ---------------------------------------------------------------------------

/// Keeps detections latched: detection is immediate, clearing requires
/// `min_clean` consecutive successful clean scans AND `hold_ms` of quiet time.
#[derive(Clone, Debug)]
pub struct Tracker {
    hold_ms: u64,
    min_clean: u32,
    detections: Vec<Detection>,
    clear_since: Option<u64>,
    clean_scans: u32,
}

impl Tracker {
    pub fn new(hold_ms: u64, min_clean: u32) -> Self {
        Self { hold_ms, min_clean: min_clean.max(1), detections: Vec::new(), clear_since: None, clean_scans: 0 }
    }

    #[allow(dead_code)]
    pub fn detections(&self) -> &[Detection] {
        &self.detections
    }

    #[allow(dead_code)]
    pub fn active(&self) -> bool {
        !self.detections.is_empty()
    }

    /// Feed one scan result. Returns true when the latched set changed.
    /// A failed scan (`scan_ok == false`) never clears detections and restarts
    /// the quiet window.
    pub fn update(&mut self, now_ms: u64, found: Vec<Detection>, scan_ok: bool) -> bool {
        if !scan_ok {
            self.clear_since = None;
            self.clean_scans = 0;
            return false;
        }
        if !found.is_empty() {
            self.clear_since = None;
            self.clean_scans = 0;
            if self.detections != found {
                self.detections = found;
                return true;
            }
            return false;
        }
        if self.detections.is_empty() {
            self.clear_since = None;
            self.clean_scans = 0;
            return false;
        }
        let since = *self.clear_since.get_or_insert(now_ms);
        self.clean_scans = self.clean_scans.saturating_add(1);
        if self.clean_scans >= self.min_clean && now_ms.saturating_sub(since) >= self.hold_ms {
            self.detections.clear();
            self.clear_since = None;
            self.clean_scans = 0;
            true
        } else {
            false
        }
    }
}

// ---------------------------------------------------------------------------
// Win32 collectors
// ---------------------------------------------------------------------------

/// Collect one snapshot of running processes, running Win32 services and
/// loaded kernel drivers. Missing access to one source sets `scan_ok = false`
/// (the engine then keeps the mouse driver off until a later scan succeeds).
pub fn scan_snapshot() -> Snapshot {
    let (processes, ok_p) = scan_processes();
    let (services, ok_s) = scan_running_services();
    let (drivers, ok_d) = scan_loaded_drivers();
    Snapshot { processes, services, drivers, scan_ok: ok_p && ok_s && ok_d }
}

fn scan_processes() -> (Vec<String>, bool) {
    let mut names: Vec<String> = Vec::new();
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap.is_null() || snap == INVALID_HANDLE_VALUE {
            return (names, false);
        }
        let mut pe: PROCESSENTRY32W = std::mem::zeroed();
        pe.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        let mut ok = false;
        if Process32FirstW(snap, &mut pe) != 0 {
            ok = true;
            loop {
                let end = pe.szExeFile.iter().position(|c| *c == 0).unwrap_or(pe.szExeFile.len());
                let name = String::from_utf16_lossy(&pe.szExeFile[..end]);
                if !name.is_empty() {
                    names.push(name.to_ascii_lowercase());
                }
                if Process32NextW(snap, &mut pe) == 0 {
                    break;
                }
            }
        }
        windows_sys::Win32::Foundation::CloseHandle(snap);
        (names, ok)
    }
}

fn scan_running_services() -> (Vec<String>, bool) {
    let mut names: Vec<String> = Vec::new();
    unsafe {
        let scm = OpenSCManagerW(std::ptr::null(), std::ptr::null(), SC_MANAGER_ENUMERATE_SERVICE);
        if scm.is_null() {
            return (names, false);
        }
        let mut buf: Vec<u8> = Vec::new();
        let mut needed: u32 = 0;
        let mut returned: u32 = 0;
        let mut ok = false;
        for _ in 0..4 {
            let mut resume: u32 = 0;
            let (ptr, len) = if buf.is_empty() {
                (std::ptr::null_mut(), 0u32)
            } else {
                (buf.as_mut_ptr() as *mut u8, buf.len() as u32)
            };
            let r = EnumServicesStatusExW(
                scm,
                SC_ENUM_PROCESS_INFO,
                SERVICE_WIN32,
                SERVICE_ACTIVE,
                ptr,
                len,
                &mut needed,
                &mut returned,
                &mut resume,
                std::ptr::null(),
            );
            if r != 0 {
                ok = true;
                break;
            }
            let err = GetLastError();
            if err == ERROR_MORE_DATA && needed > len {
                buf.resize(needed as usize + 512, 0);
                continue;
            }
            break;
        }
        if ok && !buf.is_empty() {
            let count = (returned as usize).min(buf.len() / std::mem::size_of::<ENUM_SERVICE_STATUS_PROCESSW>());
            let entries = buf.as_ptr() as *const ENUM_SERVICE_STATUS_PROCESSW;
            for i in 0..count {
                let e = &*entries.add(i);
                if e.lpServiceName.is_null() {
                    continue;
                }
                let mut len = 0usize;
                while len < 512 && *e.lpServiceName.add(len) != 0 {
                    len += 1;
                }
                let name = String::from_utf16_lossy(std::slice::from_raw_parts(e.lpServiceName, len));
                if !name.is_empty() {
                    names.push(name.to_ascii_lowercase());
                }
            }
        }
        CloseServiceHandle(scm);
        (names, ok)
    }
}

fn scan_loaded_drivers() -> (Vec<String>, bool) {
    let mut names: Vec<String> = Vec::new();
    unsafe {
        let mut needed: u32 = 0;
        // Sizing call: returns 0 and fills `needed` with the required bytes.
        let _ = EnumDeviceDrivers(std::ptr::null_mut(), 0, &mut needed);
        let item = std::mem::size_of::<*mut std::ffi::c_void>();
        if needed == 0 || (needed as usize) < item {
            return (names, false);
        }
        let count = needed as usize / item;
        let mut bases: Vec<*mut std::ffi::c_void> = vec![std::ptr::null_mut(); count + 8];
        let cb = (bases.len() * item) as u32;
        if EnumDeviceDrivers(bases.as_mut_ptr(), cb, &mut needed) == 0 {
            return (names, false);
        }
        let count = (needed as usize / item).min(bases.len());
        for base in bases.into_iter().take(count) {
            if base.is_null() {
                continue;
            }
            let mut buf = [0u16; 260];
            let n = GetDeviceDriverBaseNameW(base, buf.as_mut_ptr(), buf.len() as u32);
            if n > 0 {
                let n = (n as usize).min(buf.len());
                let name = String::from_utf16_lossy(&buf[..n]);
                if !name.is_empty() {
                    names.push(name.to_ascii_lowercase());
                }
            }
        }
        (names, true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn det(rule: &str, label: &str, kind: &'static str, name: &str) -> Detection {
        Detection { rule_id: rule.into(), label: label.into(), kind, name: name.into() }
    }

    #[test]
    fn embedded_rules_parse_and_have_confirmed_families() {
        let r = rules();
        assert!(r.rules_version >= 1, "rules_version");
        for id in [
            "riot-vanguard", "easy-anticheat", "battleye", "faceit", "esea", "punkbuster",
            "xigncode3", "gameguard", "hoyoverse", "ricochet",
        ] {
            let rule = r.rules.iter().find(|x| x.id == id).unwrap_or_else(|| panic!("rule {id}"));
            assert_eq!(rule.status, "confirmed", "{id}");
        }
        // The candidate rule exists but must never trigger.
        assert!(r.rules.iter().any(|x| x.status == "candidate"));
    }

    #[test]
    fn evaluate_matches_processes_services_prefixes_and_drivers() {
        let snap = Snapshot {
            processes: vec![
                "easyanticheat.exe".into(),
                "chrome.exe".into(),
                "steamservice.exe".into(),
                "vgc.exe".into(),
                "gamemon.des".into(),
            ],
            services: vec![
                "beservice".into(),
                "easyanticheat".into(),
                "atvi-randgrid_sr".into(),
                "faceitservice".into(),
            ],
            drivers: vec!["vgk.sys".into(), "bedaisy.sys".into(), "randgrid.sys".into(), "mouhid.sys".into()],
            scan_ok: true,
        };
        let found = evaluate(&snap, rules());
        let has = |rule: &str, kind: &str, name: &str| {
            found.iter().any(|d| d.rule_id == rule && d.kind == kind && d.name.eq_ignore_ascii_case(name))
        };
        assert!(has("easy-anticheat", "process", "easyanticheat.exe"));
        assert!(has("easy-anticheat", "service", "easyanticheat"));
        assert!(has("riot-vanguard", "process", "vgc.exe"));
        assert!(has("riot-vanguard", "driver", "vgk.sys"));
        assert!(has("battleye", "service", "beservice"));
        assert!(has("battleye", "driver", "bedaisy.sys"));
        assert!(has("ricochet", "service", "atvi-randgrid_sr"));
        assert!(has("ricochet", "driver", "randgrid.sys"));
        assert!(has("gameguard", "process", "gamemon.des"));
        // Ordinary processes/services/drivers never trigger (Steam is not an AC).
        assert!(!found.iter().any(|d| d.name.contains("chrome") || d.name.contains("steam") || d.name.contains("mouhid")));
        // Candidate rule never triggers even if its names are present.
        let snap2 = Snapshot {
            processes: vec!["eaauthcheat.gameservice.exe".into()],
            drivers: vec!["ace-base.sys".into()],
            scan_ok: true,
            ..Snapshot::default()
        };
        assert!(evaluate(&snap2, rules()).is_empty());
        // Labels are unique per family.
        let labels = labels(&found);
        let mut sorted = labels.clone();
        sorted.sort();
        sorted.dedup();
        assert_eq!(sorted.len(), labels.len());
        assert!(labels.contains(&"Riot Vanguard".to_string()));
        assert!(labels.contains(&"Easy Anti-Cheat".to_string()));
    }

    #[test]
    fn match_process_names_keeps_legacy_contract() {
        let names = ["EasyAntiCheat.exe", "chrome.exe", "vgc.exe", "vgtray.exe", "start_protected_game.exe"];
        let found = match_process_names(names.iter().copied());
        assert!(found.contains(&"Easy Anti-Cheat".to_string()));
        assert!(found.contains(&"Riot Vanguard".to_string()));
        assert_eq!(found.iter().filter(|x| *x == "Riot Vanguard").count(), 1);
        assert!(!found.iter().any(|x| x.contains("chrome")) || !found.iter().any(|x| x.contains("chrome.exe")));
        assert_eq!(process_names_for_tests(&["steam.exe", "steamservice.exe"]), Vec::<String>::new());
    }

    fn process_names_for_tests(names: &[&str]) -> Vec<String> {
        match_process_names(names.iter().copied())
    }

    #[test]
    fn tracker_latches_immediately_and_clears_with_hysteresis() {
        let mut t = Tracker::new(10_000, 3);
        let hit = vec![det("easy-anticheat", "Easy Anti-Cheat", "process", "easyanticheat.exe")];
        // Immediate latch on the first positive scan.
        assert!(t.update(1_000, hit.clone(), true));
        assert!(t.active());
        assert!(!t.update(2_000, hit.clone(), true), "same detections: no change event");
        // One failed scan does not clear the latch.
        assert!(!t.update(2_500, vec![], false));
        assert!(t.active());
        // Quiet scans: needs at least 3 clean scans AND 10 s since first clean one.
        assert!(!t.update(3_000, vec![], true));
        assert!(!t.update(5_000, vec![], true));
        assert!(!t.update(7_000, vec![], true));
        assert!(t.active(), "10 s not reached yet");
        assert!(t.update(13_000, vec![], true), "cleared after hold window and >= 3 clean scans");
        assert!(!t.active());
        // A single clean scan followed by a detection must not clear anything.
        assert!(t.update(14_000, hit.clone(), true));
        assert!(!t.update(15_000, vec![], true));
        assert!(!t.update(16_000, hit.clone(), true), "same set again: no change event");
        assert!(t.active());
        // After a failure the quiet window restarts.
        assert!(!t.update(17_000, vec![], false));
        assert!(!t.update(18_000, vec![], true));
        assert!(!t.update(19_000, vec![], true));
        assert!(!t.update(27_000, vec![], true));
        assert!(t.update(28_500, vec![], true));
        assert!(!t.active());
        // Changing the detection set while active emits a change event.
        assert!(t.update(30_000, hit.clone(), true));
        let hit2 = vec![
            det("easy-anticheat", "Easy Anti-Cheat", "process", "easyanticheat.exe"),
            det("easy-anticheat", "Easy Anti-Cheat", "driver", "easyanticheat.sys"),
        ];
        assert!(t.update(30_500, hit2, true));
        assert_eq!(t.detections().len(), 2);
    }

    #[test]
    fn live_scan_snapshot_runs_and_finds_own_process() {
        // This test process (the cargo test binary) must be visible in the
        // process snapshot, and no anti-cheat should match it.
        let snap = scan_snapshot();
        let me = std::env::current_exe()
            .ok()
            .and_then(|p| p.file_name().map(|n| n.to_string_lossy().to_ascii_lowercase()))
            .unwrap_or_default();
        assert!(snap.processes.iter().any(|p| p == &me), "own process {me} not in snapshot (ok={})", snap.scan_ok);
        let found = evaluate(&snap, rules());
        assert!(!found.iter().any(|d| d.name == me), "own process must not be an anti-cheat");
        // Service/driver enumeration is available to a normal user on Windows.
        assert!(snap.scan_ok, "snapshot should succeed: processes={} services={} drivers={}", snap.processes.len(), snap.services.len(), snap.drivers.len());
        assert!(!snap.services.is_empty() || !snap.drivers.is_empty());
    }
}
