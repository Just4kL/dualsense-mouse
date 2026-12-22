//! Host-side error reporter glue around the shared `dsm-reporter` crate:
//! * periodically stores a privacy-safe snapshot in the crash-safe slot;
//! * watchdog for the critical threads (main/engine/HID/watcher/ext-host);
//! * background queue sender to GitHub Issues (token configured locally);
//! * dev hook for QA smoke tests (`/api/dev/report`) — only with DSM_TEST_HOOKS=1.

use crate::dualsense::BatteryState;
use crate::log;
use crate::state::Shared;
use crate::v2config;
use dsm_reporter::{
    enqueue_report, make_report, pending_count, process_pending_once, Context, Event, GitHubConfig,
    Report, ReportKind, Severity, Snapshot,
};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

static START: OnceLock<Instant> = OnceLock::new();
static DATA_DIR: OnceLock<PathBuf> = OnceLock::new();
static HB_MAIN: AtomicU64 = AtomicU64::new(0);
static HB_ENGINE: AtomicU64 = AtomicU64::new(0);
static HB_HID: AtomicU64 = AtomicU64::new(0);
static HB_WATCHER: AtomicU64 = AtomicU64::new(0);
static HB_EXT: AtomicU64 = AtomicU64::new(0);

const STARTUP_GRACE_MS: u64 = 12_000;

#[derive(Clone, Debug, Default)]
struct Status {
    token_configured: bool,
    dev_endpoint: bool,
    sent_total: u64,
    duplicates_total: u64,
    last_issue_url: Option<String>,
    last_error: Option<String>,
    last_try_utc: Option<String>,
}

static STATUS: OnceLock<Mutex<Status>> = OnceLock::new();

fn status_cell() -> &'static Mutex<Status> {
    STATUS.get_or_init(|| Mutex::new(Status::default()))
}

fn now_ms() -> u64 {
    START
        .get_or_init(Instant::now)
        .elapsed()
        .as_millis()
        .min(u64::MAX as u128) as u64
}

pub fn beat_main() {
    HB_MAIN.store(now_ms(), Ordering::Relaxed);
}
pub fn beat_engine() {
    HB_ENGINE.store(now_ms(), Ordering::Relaxed);
}
pub fn beat_hid() {
    HB_HID.store(now_ms(), Ordering::Relaxed);
}
pub fn beat_watcher() {
    HB_WATCHER.store(now_ms(), Ordering::Relaxed);
}
pub fn beat_ext() {
    HB_EXT.store(now_ms(), Ordering::Relaxed);
}

fn dev_hooks_enabled() -> bool {
    std::env::var("DSM_TEST_HOOKS").map(|v| v == "1").unwrap_or(false)
}

fn battery_state_str(b: BatteryState) -> &'static str {
    match b {
        BatteryState::Discharging => "discharging",
        BatteryState::Charging => "charging",
        BatteryState::Charged => "charged",
        BatteryState::Unknown => "unknown",
    }
}

/// Privacy-safe last snapshot for crash/hang reports. Only allow-listed scalar
/// fields and already-sanitized log messages (redacted by dsm-reporter).
fn build_context(shared: &Shared, watchdog_state: &str) -> Context {
    let mut fields: BTreeMap<String, String> = BTreeMap::new();
    fields.insert("thread".into(), "service".into());
    fields.insert(
        "uptime_secs".into(),
        START.get_or_init(Instant::now).elapsed().as_secs().to_string(),
    );
    fields.insert("watchdog_state".into(), watchdog_state.into());
    if let Ok(rt) = shared.runtime.lock() {
        fields.insert("mode".into(), rt.mode.as_str().to_string());
        let kind = shared
            .cfg_arc()
            .find_profile(rt.active_profile.as_deref().unwrap_or(""))
            .map(|p| match p.kind {
                crate::model::ProfileKind::Game => "game",
                crate::model::ProfileKind::Browser => "browser",
                crate::model::ProfileKind::Normal => "normal",
            })
            .unwrap_or("none");
        fields.insert("profile_kind".into(), kind.into());
    }
    if let Ok(live) = shared.live.lock() {
        fields.insert(
            "transport".into(),
            match live.transport {
                crate::dualsense::Transport::Usb => "usb",
                crate::dualsense::Transport::Bluetooth => "bluetooth",
            }
            .into(),
        );
        fields.insert("connected".into(), (live.connected as u8).to_string());
        fields.insert(
            "has_state".into(),
            ((live.connected && live.has_state) as u8).to_string(),
        );
        fields.insert("full_mode".into(), (live.full_mode as u8).to_string());
        if let Some(b) = live.battery {
            fields.insert("battery_percent".into(), b.percent.to_string());
            fields.insert("battery_state".into(), battery_state_str(b.state).into());
        }
    }
    fields.insert(
        "input_enabled".into(),
        (shared.enabled.load(Ordering::Relaxed) as u8).to_string(),
    );
    fields.insert(
        "capture_granted".into(),
        (shared.extension_capture_granted.load(Ordering::Relaxed) as u8).to_string(),
    );
    if let Ok(ib) = shared.input_backend.lock() {
        fields.insert(
            "backend".into(),
            if ib.active == "driver" { "driver" } else { "sendinput" }.into(),
        );
    }
    if let Ok(ext) = shared.extensions.lock() {
        let active = ext
            .iter()
            .find(|e| e.status == "active")
            .or_else(|| ext.iter().find(|e| e.running));
        fields.insert(
            "active_extension".into(),
            active.map(|e| e.id.clone()).unwrap_or_else(|| "none".into()),
        );
        fields.insert(
            "extension_status".into(),
            ext.first()
                .map(|e| e.status.clone())
                .unwrap_or_else(|| "none".into()),
        );
    }
    if let Ok(m) = shared.memory.lock() {
        fields.insert(
            "memory_working_set_mb".into(),
            (m.working_set / 1_048_576).to_string(),
        );
        fields.insert(
            "memory_private_mb".into(),
            (m.private / 1_048_576).to_string(),
        );
    }
    if let Ok(upd) = shared.update.lock() {
        fields.insert(
            "update_phase".into(),
            upd.busy_stage
                .clone()
                .unwrap_or_else(|| if upd.checking { "checking".into() } else { "idle".into() }),
        );
    }
    let events: Vec<Event> = log::entries(10)
        .into_iter()
        .map(|e| Event {
            code: format!("log.{}", e.level),
            detail: e.message,
        })
        .collect();
    Context {
        app_version: env!("CARGO_PKG_VERSION").to_string(),
        module: "app".into(),
        module_version: env!("CARGO_PKG_VERSION").to_string(),
        snapshot: Snapshot { fields },
        events,
    }
}

/// Start crash hooks + reporter/watchdog thread. Idempotent enough for startup.
pub fn init(shared: Arc<Shared>, data_dir: PathBuf) {
    let _ = START.set(Instant::now());
    let _ = DATA_DIR.set(data_dir.clone());
    dsm_reporter::context::init_process(&data_dir);
    dsm_reporter::context::install_crash_hooks();
    let initial = build_context(&shared, "ok");
    dsm_reporter::context::set_context(&initial);
    let recovered = dsm_reporter::context::recover_pending_raw(&data_dir);
    if recovered > 0 {
        log::warn(format!(
            "Восстановлено отчётов о аварийном завершении: {recovered}"
        ));
    }
    let cfg = GitHubConfig::for_process(&data_dir, dev_hooks_enabled());
    {
        let mut st = status_cell().lock().unwrap_or_else(|p| p.into_inner());
        st.token_configured = cfg.token.is_some();
        st.dev_endpoint = cfg.endpoint_override.is_some();
    }
    let _ = std::thread::Builder::new()
        .name("dsm-reporter".into())
        .stack_size(256 * 1024)
        .spawn(move || reporter_worker(shared, data_dir, cfg));
}

fn reporter_worker(shared: Arc<Shared>, data_dir: PathBuf, cfg: GitHubConfig) {
    let mut last_ctx = Instant::now() - Duration::from_secs(1);
    let mut last_send = Instant::now() - Duration::from_secs(30);
    let mut last_send_ok = true;
    let mut last_error_logged: Option<String> = None;
    let mut last_hang: HashMap<&'static str, u64> = HashMap::new();
    while shared.is_running() {
        let now = Instant::now();
        if last_ctx.elapsed() >= Duration::from_millis(300) {
            let ctx = build_context(&shared, "ok");
            dsm_reporter::context::set_context(&ctx);
            last_ctx = now;
        }
        // Critical-thread watchdog: a stale heartbeat means cursor/input or
        // the service loop is stuck; record a Critical hang report.
        let uptime = now_ms();
        if uptime >= STARTUP_GRACE_MS {
            let watches: [(&'static str, &'static AtomicU64, u64, Severity); 5] = [
                ("main", &HB_MAIN, 8_000, Severity::Critical),
                ("engine", &HB_ENGINE, 5_000, Severity::Critical),
                ("hid", &HB_HID, 7_000, Severity::Critical),
                ("watcher", &HB_WATCHER, 8_000, Severity::Moderate),
                ("ext-host", &HB_EXT, 6_000, Severity::Moderate),
            ];
            for (name, hb, limit, sev) in watches {
                let last = hb.load(Ordering::Relaxed);
                let age = if last == 0 { uptime } else { uptime.saturating_sub(last) };
                if age > limit {
                    let due = last_hang
                        .get(name)
                        .map(|t| uptime.saturating_sub(*t) >= 60_000)
                        .unwrap_or(true);
                    if due {
                        last_hang.insert(name, uptime);
                        let desc = format!(
                            "Поток {name} не подавал признаков жизни {:.1} с (порог {:.1} с).",
                            age as f64 / 1000.0,
                            limit as f64 / 1000.0
                        );
                        let ctx = build_context(&shared, &format!("{name}:stale"));
                        let report = make_report(
                            ReportKind::Hang,
                            sev,
                            "app",
                            env!("CARGO_PKG_VERSION"),
                            env!("CARGO_PKG_VERSION"),
                            &format!("Зависание потока {name}"),
                            &desc,
                            &ctx.snapshot.fields,
                            &ctx.events,
                        );
                        let _ = enqueue_report(&data_dir, &report);
                        log::error(desc);
                    }
                }
            }
        }
        let pending = pending_count(&data_dir);
        // After a successful pass, a newly queued report is picked up within
        // ~600 ms. After a failure (no token / offline) retry every 12 s only.
        let retry_delay = if last_send_ok {
            Duration::from_millis(600)
        } else {
            Duration::from_secs(12)
        };
        let due = pending > 0 && now.duration_since(last_send) >= retry_delay;
        if due {
            let summary = process_pending_once(&data_dir, &cfg, 4);
            last_send = now;
            last_send_ok = summary.failed == 0 && summary.last_error.is_none();
            {
                let mut st = status_cell().lock().unwrap_or_else(|p| p.into_inner());
                st.sent_total = st.sent_total.saturating_add(summary.sent as u64);
                st.duplicates_total = st
                    .duplicates_total
                    .saturating_add(summary.duplicates as u64);
                if let Some(url) = &summary.last_issue_url {
                    st.last_issue_url = Some(url.clone());
                    log::info(format!("Отчёт об ошибке отправлен в GitHub Issues: {url}"));
                    last_error_logged = None;
                    st.last_error = None;
                } else if summary.failed > 0 || summary.last_error.is_some() {
                    st.last_error = summary.last_error.clone();
                    if let Some(err) = &summary.last_error {
                        if last_error_logged.as_deref() != Some(err.as_str()) {
                            log::warn(format!("Отчёт об ошибке не отправлен: {err}"));
                            last_error_logged = Some(err.clone());
                        }
                    }
                }
                st.last_try_utc = Some(dsm_reporter::sanitize::now_utc());
            }
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// JSON for `GET /api/reports` (no tokens, no paths).
pub fn status_json(shared: &Shared) -> Value {
    let data_dir = DATA_DIR.get().cloned().unwrap_or_else(v2config::data_dir);
    let st = status_cell().lock().unwrap_or_else(|p| p.into_inner()).clone();
    let (token, dev) = if DATA_DIR.get().is_none() {
        let cfg = GitHubConfig::for_process(&data_dir, dev_hooks_enabled());
        (cfg.token.is_some(), cfg.endpoint_override.is_some())
    } else {
        (st.token_configured, st.dev_endpoint)
    };
    json!({
        "token_configured": token,
        "pending": pending_count(&data_dir),
        "sent": st.sent_total,
        "duplicates": st.duplicates_total,
        "last_issue_url": st.last_issue_url,
        "last_error": st.last_error,
        "last_try_utc": st.last_try_utc,
        "dev_endpoint": dev,
        "watchdog": {
            "main_age_ms": age_ms(HB_MAIN.load(Ordering::Relaxed)),
            "engine_age_ms": age_ms(HB_ENGINE.load(Ordering::Relaxed)),
            "hid_age_ms": age_ms(HB_HID.load(Ordering::Relaxed)),
            "watcher_age_ms": age_ms(HB_WATCHER.load(Ordering::Relaxed)),
            "ext_host_age_ms": age_ms(HB_EXT.load(Ordering::Relaxed)),
            "running": shared.is_running(),
        }
    })
}

fn age_ms(last: u64) -> u64 {
    if last == 0 {
        0
    } else {
        now_ms().saturating_sub(last)
    }
}

/// QA-only hook: enqueue a synthetic report (never fakes a real panic/hang).
pub fn dev_enqueue(shared: &Shared, body: &Value) -> Result<Value, String> {
    let kind = match body.get("kind").and_then(|v| v.as_str()).unwrap_or("error") {
        "crash" => ReportKind::Crash,
        "hang" => ReportKind::Hang,
        _ => ReportKind::Error,
    };
    let severity = match body.get("severity").and_then(|v| v.as_str()).unwrap_or("moderate") {
        "low" => Severity::Low,
        "average" => Severity::Average,
        "severe" => Severity::Severe,
        "critical" => Severity::Critical,
        _ => Severity::Moderate,
    };
    let title = body
        .get("title")
        .and_then(|v| v.as_str())
        .unwrap_or("QA smoke report");
    let description = body
        .get("description")
        .and_then(|v| v.as_str())
        .unwrap_or("Synthetic report created by /api/dev/report");
    let module = body.get("module").and_then(|v| v.as_str()).unwrap_or("app");
    let ctx = build_context(shared, "qa");
    let report: Report = make_report(
        kind,
        severity,
        module,
        env!("CARGO_PKG_VERSION"),
        env!("CARGO_PKG_VERSION"),
        title,
        description,
        &ctx.snapshot.fields,
        &ctx.events,
    );
    let data_dir = DATA_DIR.get().cloned().unwrap_or_else(v2config::data_dir);
    let path = enqueue_report(&data_dir, &report)?;
    Ok(json!({
        "ok": true,
        "queued": path.file_name().map(|n| n.to_string_lossy().to_string()),
        "pending": pending_count(&data_dir),
        "severity": report.severity.as_str(),
        "module": report.module,
    }))
}
