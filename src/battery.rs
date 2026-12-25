//! Battery health telemetry for the DualSense controller (0.2.10-rc1).
//!
//! What the controller really reports over HID: a 4-bit level in 10% steps
//! (0..=10) plus a 4-bit state (discharging / charging / charged / error). It
//! does not expose cell voltage, current, temperature, capacity in mAh, cycle
//! counters or the fuel-gauge IC. The 3-minute Chalmers method (Joule, Dec
//! 2026) needs symmetric current pulses on an individual cell and a voltage
//! response measurement, so it cannot be performed through the DualSense HID
//! reports. This module therefore only:
//!
//! * keeps a local journal of observed charge/discharge time and 10% level
//!   steps, deriving an *estimate* of equivalent full cycles and runtime;
//! * stores an explicit **external** residual-capacity measurement entered by
//!   the user (e.g. from a lab or service test) and gives a conservative
//!   replacement suggestion based on it;
//! * never presents the HID-derived numbers as a measured residual capacity.
//!
//! All data stays local: `<data_dir>/battery/telemetry.json`. No network.

use crate::dualsense::{BatteryState, Transport};
use crate::state::Shared;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub const TELEMETRY_SCHEMA: u32 = 2;
/// Maximum number of external measurements kept in the history.
pub const MAX_MEASUREMENTS: usize = 100;
/// Minimum accepted external residual-capacity value (percent).
pub const MIN_RESIDUAL_PERCENT: f64 = 0.1;
/// Longer gaps between polls (suspend, app closed, HID stall) are not counted
/// as discharge/charge time.
pub const MAX_GAP_SECS: i64 = 30;
const SAVE_INTERVAL: Duration = Duration::from_secs(60);
pub const POLL_INTERVAL: Duration = Duration::from_millis(1500);

pub const LEVEL_NOTE: &str = "DualSense сообщает заряд шагом 10% (уровень 0–10) и состояние (разряд / зарядка / заряжен). Напряжение ячейки, ток, температура, ёмкость в мА·ч и счётчик циклов через HID недоступны.";
pub const METHOD_NOTE: &str = "Метод Chalmers (3-минутный тест остаточной ёмкости, Joule, декабрь 2026) требует электрического доступа к отдельной ячейке: симметричных импульсов тока и измерения отклика напряжения. Через HID-отчёты DualSense это выполнить нельзя. Остаточная ёмкость в % от исходной берётся только из внешнего измерения (лаборатория/сервис) и хранится локально.";

/// External residual-capacity measurement entered by the user. This is the
/// only field in the journal that represents a measured % of the original
/// capacity; everything else is derived from the coarse HID battery byte.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ExternalMeasurement {
    pub residual_percent: f64,
    /// Unix seconds (server time at entry).
    pub measured_at: i64,
    pub method: String,
    pub note: String,
}

/// Persistent local battery journal (`battery/telemetry.json`).
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct BatteryStats {
    pub schema: u32,
    /// Number of observed level/status/transport changes.
    pub samples: u64,
    /// Cumulative 10% steps discharged (10.0 = one equivalent full cycle).
    pub discharge_steps: f64,
    /// Cumulative 10% steps gained while charging.
    pub charge_steps: f64,
    /// Seconds observed discharging while the app was running.
    pub discharge_secs: f64,
    /// Seconds observed charging while the app was running.
    pub charge_secs: f64,
    /// Number of discharging -> charging transitions.
    pub charge_sessions: u64,
    pub first_seen: Option<i64>,
    pub last_seen: Option<i64>,
    pub last_level: Option<u8>,
    pub last_status: Option<String>,
    pub last_transport: Option<String>,
    /// Timestamp of the previous poll; not persisted (gaps across restarts
    /// must never be counted as battery time).
    #[serde(skip)]
    last_poll: Option<i64>,
    /// Latest external measurement (schema 1 compatibility + convenience).
    pub measurement: Option<ExternalMeasurement>,
    /// External measurement history (schema 2); `measurement` is always the
    /// last entry when non-empty.
    pub measurements: Vec<ExternalMeasurement>,
}

impl Default for BatteryStats {
    fn default() -> Self {
        Self {
            schema: TELEMETRY_SCHEMA,
            samples: 0,
            discharge_steps: 0.0,
            charge_steps: 0.0,
            discharge_secs: 0.0,
            charge_secs: 0.0,
            charge_sessions: 0,
            first_seen: None,
            last_seen: None,
            last_level: None,
            last_status: None,
            last_transport: None,
            last_poll: None,
            measurement: None,
            measurements: Vec::new(),
        }
    }
}

/// Raw 0..=10 level encoded by the DualSense battery byte. `decode_battery`
/// maps level L to `(L*10+5).min(100)` (5, 15, …, 95, 100), so dividing by 10
/// recovers L for both DualSense (5..100) and DualShock 4 (0, 10..100).
pub fn level_from_percent(percent: u8) -> u8 {
    (percent.min(100) / 10).min(10)
}

pub fn status_str(state: BatteryState) -> &'static str {
    match state {
        BatteryState::Discharging => "discharging",
        BatteryState::Charging => "charging",
        BatteryState::Charged => "charged",
        BatteryState::Unknown => "unknown",
    }
}

fn transport_str(t: Transport) -> &'static str {
    match t {
        Transport::Usb => "usb",
        Transport::Bluetooth => "bluetooth",
    }
}

pub fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

impl BatteryStats {
    pub fn sanitize(&mut self) {
        self.schema = TELEMETRY_SCHEMA;
        let fix = |v: &mut f64| {
            if !v.is_finite() || *v < 0.0 {
                *v = 0.0;
            }
        };
        fix(&mut self.discharge_steps);
        fix(&mut self.charge_steps);
        fix(&mut self.discharge_secs);
        fix(&mut self.charge_secs);
        self.last_level = self.last_level.map(|l| l.min(10));
        // Schema 1 -> 2: a single legacy `measurement` becomes the first
        // history entry; schema 2 keeps `measurement` equal to the latest.
        if let Some(m) = self.measurement.take() {
            if self.measurements.is_empty() {
                self.measurements.push(m);
            }
        }
        let mut clean: Vec<ExternalMeasurement> = Vec::new();
        for mut m in self.measurements.drain(..) {
            if !m.residual_percent.is_finite()
                || m.residual_percent < MIN_RESIDUAL_PERCENT
                || m.residual_percent > 100.0
            {
                continue;
            }
            m.residual_percent = (m.residual_percent * 10.0).round() / 10.0;
            m.method = truncate_chars(m.method.trim(), 120);
            if m.method.is_empty() {
                m.method = "внешнее измерение".to_string();
            }
            m.note = truncate_chars(m.note.trim(), 500);
            clean.push(m);
        }
        if clean.len() > MAX_MEASUREMENTS {
            clean = clean.split_off(clean.len() - MAX_MEASUREMENTS);
        }
        self.measurements = clean;
        self.measurement = self.measurements.last().cloned();
    }

    /// Feed one poll. `connected == false` or `battery == None` resets the
    /// timing/step window (disconnected/sleep gaps are not counted).
    ///
    /// Returns true whenever a connected sample was observed: `last_seen`
    /// changes even in the steady "charged" state, so the collector must mark
    /// the journal dirty and persist it periodically (rc2 B-10).
    pub fn observe(
        &mut self,
        now: i64,
        connected: bool,
        battery: Option<(u8, BatteryState)>,
        transport: &str,
    ) -> bool {
        let Some((percent, state)) = battery else {
            self.last_poll = None;
            return false;
        };
        if !connected {
            self.last_poll = None;
            return false;
        }
        let level = level_from_percent(percent);
        let status = status_str(state);
        let mut changed = false;

        if self.first_seen.is_none() {
            self.first_seen = Some(now);
            changed = true;
        }
        // Consecutive poll: the only interval where time and 10% level steps
        // may be counted (rc2 B-1: a gap/disconnect/reconnect must not add
        // phantom discharge/charge steps). `self.last_poll` is None after a
        // disconnect or a long gap (see the early returns above and below).
        let mut consecutive = false;
        if let Some(prev) = self.last_poll {
            let elapsed = now - prev;
            if elapsed > 0 && elapsed <= MAX_GAP_SECS {
                consecutive = true;
                match self.last_status.as_deref() {
                    Some("discharging") => {
                        self.discharge_secs += elapsed as f64;
                        changed = true;
                    }
                    Some("charging") => {
                        self.charge_secs += elapsed as f64;
                        changed = true;
                    }
                    _ => {}
                }
            }
        }
        // Charge-session counter: leaving the discharging state for a wired
        // charge, including a direct discharging -> charged transition (rc2 B-9).
        if self.last_status.as_deref() == Some("discharging")
            && (status == "charging" || status == "charged")
        {
            self.charge_sessions += 1;
            changed = true;
        }
        // Level deltas (10% steps) only between consecutive polls on the SAME
        // transport. USB<->Bluetooth switches can report different levels for
        // the same charge state (e.g. 85% BT discharging -> 100% USB charged
        // right after plugging the cable in); that is a reporting jump, not a
        // real charge/discharge step (live rc2 finding). `last_level` is still
        // updated across gaps/switches as the new reference.
        if consecutive && self.last_transport.as_deref() == Some(transport) {
            if let Some(prev_level) = self.last_level {
                let diff = level as i32 - prev_level as i32;
                if diff < 0 {
                    self.discharge_steps += (-diff) as f64;
                    changed = true;
                } else if diff > 0 && (status == "charging" || status == "charged") {
                    self.charge_steps += diff as f64;
                    changed = true;
                }
            }
        }
        let state_changed = self.last_level != Some(level)
            || self.last_status.as_deref() != Some(status)
            || self.last_transport.as_deref() != Some(transport);
        if state_changed {
            self.samples += 1;
            changed = true;
        }
        self.last_level = Some(level);
        self.last_status = Some(status.to_string());
        self.last_transport = Some(transport.to_string());
        self.last_seen = Some(now);
        self.last_poll = Some(now);
        // Always persist periodically while samples arrive (B-10).
        changed || true
    }

    pub fn cycles_estimate(&self) -> f64 {
        (self.discharge_steps / 10.0 * 100.0).round() / 100.0
    }

    pub fn runtime_estimate_minutes(&self) -> Option<f64> {
        if self.discharge_steps >= 1.0 && self.discharge_secs > 0.0 {
            Some(((self.discharge_secs / self.discharge_steps) * 10.0 / 60.0 * 10.0).round() / 10.0)
        } else {
            None
        }
    }

    pub fn charge_estimate_minutes(&self) -> Option<f64> {
        if self.charge_steps >= 1.0 && self.charge_secs > 0.0 {
            Some(((self.charge_secs / self.charge_steps) * 10.0 / 60.0 * 10.0).round() / 10.0)
        } else {
            None
        }
    }

    /// Conservative advice. Only an explicit external residual-capacity
    /// measurement can trigger "заменить/заказать заранее"; HID-derived cycle
    /// estimates alone never claim a residual capacity.
    pub fn recommendation(&self) -> Value {
        if let Some(m) = &self.measurement {
            let p = m.residual_percent;
            let shown = format!("{p:.1}");
            return if p >= 90.0 {
                json!({
                    "level": "ok",
                    "title": "Остаточная ёмкость в норме",
                    "text": format!("Внешнее измерение: {shown}% от исходной ёмкости. Замена аккумулятора пока не требуется; повторите измерение через несколько месяцев.")
                })
            } else if p >= 80.0 {
                json!({
                    "level": "monitor",
                    "title": "Умеренный износ",
                    "text": format!("Внешнее измерение: {shown}% от исходной ёмкости. Рекомендуем повторить измерение через 2–3 месяца и следить за временем автономной работы.")
                })
            } else {
                json!({
                    "level": "replace",
                    "title": "Пора планировать замену",
                    "text": format!("Внешнее измерение: {shown}% от исходной ёмкости — выраженный износ. Рекомендуем заменить аккумулятор или заранее заказать новый.")
                })
            };
        }
        let cycles = self.discharge_steps / 10.0;
        if cycles >= 500.0 {
            let shown = (cycles * 10.0).round() / 10.0;
            json!({
                "level": "monitor",
                "title": "Ресурс близок к типичному (оценка)",
                "text": format!("По наблюдениям приложение насчитало ~{shown} эквивалентных циклов разряда. Типичный ресурс литий-ионного аккумулятора — 500–800 полных циклов; точную остаточную ёмкость покажет только внешнее измерение.")
            })
        } else {
            json!({
                "level": "insufficient",
                "title": "Данных для оценки износа пока мало",
                "text": "DualSense по HID сообщает только уровень заряда шагом 10% и статус (разряд / зарядка / заряжен). Приложение копит время разряда, зарядки и эквивалентные циклы; остаточную ёмкость от исходной можно указать только по внешнему измерению."
            })
        }
    }

    /// Stats + measurement + recommendation (without the live "current"
    /// block and the static notes, which `json(shared)` adds).
    pub fn view(&self) -> Value {
        let cycles = self.cycles_estimate();
        let measurement = self.measurement.as_ref().map(|m| {
            json!({
                "residual_percent": m.residual_percent,
                "measured_at": m.measured_at,
                "method": m.method,
                "note": m.note,
            })
        });
        json!({
            "stats": {
                "since_ts": self.first_seen,
                "last_seen_ts": self.last_seen,
                "samples": self.samples,
                "cycles_estimate": cycles,
                "discharge_steps": self.discharge_steps,
                "charge_steps": self.charge_steps,
                "discharge_seconds": self.discharge_secs.round(),
                "charge_seconds": self.charge_secs.round(),
                "charge_sessions": self.charge_sessions,
                "runtime_estimate_minutes": self.runtime_estimate_minutes(),
                "charge_estimate_minutes": self.charge_estimate_minutes(),
                "last_level": self.last_level,
                "last_status": self.last_status,
                "last_transport": self.last_transport,
            },
            "measurement": measurement,
            "measurements_count": self.measurements.len(),
            "trend": self.measurement_trend(),
            "reminder": self.measurement_reminder_at(now_unix()),
            "residual_status": if self.measurement.is_some() { "external" } else { "not_measured" },
            "recommendation": self.recommendation(),
            "level_note": LEVEL_NOTE,
            "method_note": METHOD_NOTE,
        })
    }

    /// Days between recommended external measurements for the latest result:
    /// >= 90% -> 180 days, >= 80% -> 90 days, below 80% -> 60 days.
    pub fn measurement_interval_days(&self) -> Option<i64> {
        self.measurement.as_ref().map(|m| {
            if m.residual_percent >= 90.0 {
                180
            } else if m.residual_percent >= 80.0 {
                90
            } else {
                60
            }
        })
    }

    /// Conservative "repeat the external test" reminder at `now`.
    pub fn measurement_reminder_at(&self, now: i64) -> Option<Value> {
        let m = self.measurement.as_ref()?;
        let interval = self.measurement_interval_days()?;
        let age = (now.saturating_sub(m.measured_at)).max(0) / 86_400;
        let due = age >= interval;
        let days_left = (interval - age).max(0);
        let text = if due {
            format!(
                "Последнему внешнему измерению {age} дн. (интервал ~{interval} дн. для {:.1}%). Пора повторить тест остаточной ёмкости — только он показывает реальный износ.",
                m.residual_percent
            )
        } else {
            format!("Следующее внешнее измерение ориентировочно через {days_left} дн. (интервал ~{interval} дн.).")
        };
        Some(json!({
            "due": due,
            "age_days": age,
            "interval_days": interval,
            "days_left": days_left,
            "title": if due { "Пора повторить внешнее измерение" } else { "Внешнее измерение актуально" },
            "text": text,
        }))
    }

    /// Difference between the latest two external measurements (percentage
    /// points; negative = capacity decreased). None with fewer than two.
    pub fn measurement_trend(&self) -> Option<Value> {
        if self.measurements.len() < 2 {
            return None;
        }
        let prev = self.measurements.iter().rev().nth(1)?;
        let latest = self.measurement.as_ref()?;
        let delta = ((latest.residual_percent - prev.residual_percent) * 10.0).round() / 10.0;
        let direction = if delta <= -0.05 {
            "down"
        } else if delta >= 0.05 {
            "up"
        } else {
            "stable"
        };
        Some(json!({
            "delta": delta,
            "direction": direction,
            "previous_percent": prev.residual_percent,
            "previous_at": prev.measured_at,
            "latest_at": latest.measured_at,
        }))
    }

    /// Full external-measurement history, newest first (for `/api/battery/history`).
    pub fn history_view(&self) -> Value {
        let items: Vec<Value> = self
            .measurements
            .iter()
            .rev()
            .map(|m| {
                json!({
                    "residual_percent": m.residual_percent,
                    "measured_at": m.measured_at,
                    "method": m.method,
                    "note": m.note,
                })
            })
            .collect();
        json!({
            "count": items.len(),
            "measurements": items,
        })
    }

    /// Append an external measurement to the history; the latest entry drives
    /// `measurement` and the recommendation. Value must be finite and within
    /// `0.1..=100` (rc2 B-2; earlier rc1 accepted (0; 0.1) which rounded to 0).
    pub fn set_measurement(
        &mut self,
        residual_percent: f64,
        method: &str,
        note: &str,
        now: i64,
    ) -> Result<(), String> {
        if !residual_percent.is_finite()
            || residual_percent < MIN_RESIDUAL_PERCENT
            || residual_percent > 100.0
        {
            return Err("Остаточная ёмкость должна быть числом от 0,1 до 100%".into());
        }
        let mut method = truncate_chars(method.trim(), 120);
        if method.is_empty() {
            method = "внешнее измерение".into();
        }
        let note = truncate_chars(note.trim(), 500);
        let m = ExternalMeasurement {
            residual_percent: (residual_percent * 10.0).round() / 10.0,
            measured_at: now,
            method,
            note,
        };
        self.measurements.push(m.clone());
        if self.measurements.len() > MAX_MEASUREMENTS {
            let drop_n = self.measurements.len() - MAX_MEASUREMENTS;
            self.measurements.drain(..drop_n);
        }
        self.measurement = Some(m);
        Ok(())
    }

    /// Remove the latest external measurement (falls back to the previous
    /// history entry). Returns true if something was removed.
    pub fn remove_last_measurement(&mut self) -> bool {
        let removed = self.measurements.pop().is_some();
        self.measurement = self.measurements.last().cloned();
        if !removed && self.measurement.is_some() {
            self.measurement = None;
        }
        removed
    }

    /// CSV export (UTF-8 with BOM for Excel): summary rows plus the full
    /// external-measurement history. Purely local, never includes network data.
    pub fn csv(&self) -> String {
        let mut out = String::from("\u{feff}section,key_or_measured_at_unix,value_or_residual,method,note\n");
        let mut sum = |key: &str, value: String| {
            out.push_str("summary,");
            out.push_str(&csv_field(key));
            out.push(',');
            out.push_str(&csv_field(&value));
            out.push_str(",,\n");
        };
        sum("schema", self.schema.to_string());
        sum("generated_at_unix", now_unix().to_string());
        sum("samples", self.samples.to_string());
        sum("first_seen_unix", self.first_seen.map(|v| v.to_string()).unwrap_or_default());
        sum("last_seen_unix", self.last_seen.map(|v| v.to_string()).unwrap_or_default());
        sum("discharge_steps", format!("{:.2}", self.discharge_steps));
        sum("charge_steps", format!("{:.2}", self.charge_steps));
        sum("discharge_seconds", format!("{:.0}", self.discharge_secs));
        sum("charge_seconds", format!("{:.0}", self.charge_secs));
        sum("charge_sessions", self.charge_sessions.to_string());
        sum("cycles_estimate", format!("{:.2}", self.cycles_estimate()));
        sum(
            "runtime_estimate_minutes",
            self.runtime_estimate_minutes().map(|v| format!("{v:.1}")).unwrap_or_default(),
        );
        sum(
            "charge_estimate_minutes",
            self.charge_estimate_minutes().map(|v| format!("{v:.1}")).unwrap_or_default(),
        );
        sum("last_level", self.last_level.map(|v| v.to_string()).unwrap_or_default());
        sum("last_status", self.last_status.clone().unwrap_or_default());
        sum("last_transport", self.last_transport.clone().unwrap_or_default());
        for m in &self.measurements {
            out.push_str(&format!(
                "measurement,{},{:.1},{},{}\n",
                m.measured_at,
                m.residual_percent,
                csv_field(&m.method),
                csv_field(&m.note)
            ));
        }
        out
    }
}

fn csv_field(s: &str) -> String {
    if s.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s.to_string()
    }
}

fn truncate_chars(s: &str, max: usize) -> String {
    s.chars().take(max).collect()
}

pub fn data_path() -> PathBuf {
    crate::v2config::data_dir().join("battery").join("telemetry.json")
}

pub fn save(path: &Path, stats: &BatteryStats) -> Result<(), String> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(|e| format!("Не удалось создать папку батареи: {e}"))?;
    }
    let data = serde_json::to_vec_pretty(stats).map_err(|e| e.to_string())?;
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, &data).map_err(|e| format!("Не удалось записать журнал батареи: {e}"))?;
    if fs::rename(&tmp, path).is_err() {
        let _ = fs::remove_file(path);
        fs::rename(&tmp, path).map_err(|e| format!("Не удалось сохранить журнал батареи: {e}"))?;
    }
    Ok(())
}

pub fn load(path: &Path) -> BatteryStats {
    let Ok(text) = fs::read_to_string(path) else {
        return BatteryStats::default();
    };
    match serde_json::from_str::<BatteryStats>(&text) {
        Ok(mut s) => {
            s.sanitize();
            s
        }
        Err(e) => {
            crate::log::warn(format!("Журнал батареи повреждён, начинаем новый: {e}"));
            BatteryStats::default()
        }
    }
}

/// Runtime holder kept in `Shared`: journal + persistence throttling.
pub struct BatteryMonitor {
    pub stats: BatteryStats,
    path: PathBuf,
    dirty: bool,
    last_saved: Option<Instant>,
}

impl BatteryMonitor {
    pub fn load(path: PathBuf) -> Self {
        let stats = load(&path);
        Self {
            stats,
            path,
            dirty: false,
            last_saved: None,
        }
    }

    pub fn save_now(&mut self) -> Result<(), String> {
        save(&self.path, &self.stats)?;
        self.dirty = false;
        self.last_saved = Some(Instant::now());
        Ok(())
    }

    /// Persist at most once per `SAVE_INTERVAL` unless `force` is set.
    pub fn maybe_save(&mut self, force: bool) {
        if !self.dirty && !force {
            return;
        }
        let due = self
            .last_saved
            .map(|t| t.elapsed() >= SAVE_INTERVAL)
            .unwrap_or(true);
        if force || due {
            if let Err(e) = self.save_now() {
                crate::log::warn(format!("Журнал батареи не сохранён: {e}"));
            }
        }
    }
}

/// Battery telemetry thread: polls the live battery state every ~1.5 s.
pub fn run(shared: Arc<Shared>) {
    while shared.running.load(Ordering::Relaxed) {
        let (connected, battery, transport) = {
            match shared.live.lock() {
                Ok(l) => (
                    l.connected,
                    if l.connected { l.battery } else { None },
                    transport_str(l.transport),
                ),
                Err(_) => (false, None, "usb"),
            }
        };
        if let Ok(mut mon) = shared.battery.lock() {
            let sample = battery.map(|b| (b.percent, b.state));
            if mon.stats.observe(now_unix(), connected, sample, transport) {
                mon.dirty = true;
            }
            mon.maybe_save(false);
        }
        std::thread::sleep(POLL_INTERVAL);
    }
    if let Ok(mut mon) = shared.battery.lock() {
        mon.maybe_save(true);
    }
}

/// JSON payload for `/api/battery`, `/api/bootstrap` and `/api/live`.
pub fn json(shared: &Shared) -> Value {
    let (connected, battery, transport) = {
        match shared.live.lock() {
            Ok(l) => (
                l.connected,
                if l.connected { l.battery } else { None },
                transport_str(l.transport),
            ),
            Err(_) => (false, None, "usb"),
        }
    };
    let current = battery.map(|b| {
        json!({
            "percent": b.percent,
            "level": level_from_percent(b.percent),
            "state": status_str(b.state),
            "transport": transport,
        })
    });
    let mut view = shared
        .battery
        .lock()
        .map(|mon| mon.stats.view())
        .unwrap_or_else(|_| BatteryStats::default().view());
    let last_seen = view
        .get("stats")
        .and_then(|s| s.get("last_seen_ts"))
        .and_then(|v| v.as_i64());
    let collector_alive = last_seen
        .map(|ts| (now_unix() - ts).abs() <= 15)
        .unwrap_or(false);
    if let Some(obj) = view.as_object_mut() {
        obj.insert("supported".into(), json!(true));
        obj.insert("collector_alive".into(), json!(collector_alive));
        obj.insert(
            "current".into(),
            if connected {
                current.unwrap_or(Value::Null)
            } else {
                Value::Null
            },
        );
    }
    view
}

/// Validate and store an external residual-capacity measurement.
pub fn set_measurement(
    shared: &Arc<Shared>,
    residual_percent: f64,
    method: &str,
    note: &str,
) -> Result<Value, String> {
    {
        let mut mon = shared
            .battery
            .lock()
            .map_err(|_| "Журнал батареи недоступен".to_string())?;
        mon.stats
            .set_measurement(residual_percent, method, note, now_unix())?;
        mon.save_now()?;
    }
    crate::log::info(format!(
        "Батарея: сохранено внешнее измерение остаточной ёмкости {residual_percent:.1}%"
    ));
    Ok(json(shared))
}

/// Remove the latest external residual-capacity measurement (falls back to the
/// previous history entry; stats stay).
pub fn clear_measurement(shared: &Arc<Shared>) -> Result<Value, String> {
    {
        let mut mon = shared
            .battery
            .lock()
            .map_err(|_| "Журнал батареи недоступен".to_string())?;
        mon.stats.remove_last_measurement();
        mon.save_now()?;
    }
    crate::log::info("Батарея: последнее внешнее измерение удалено");
    Ok(json(shared))
}

/// Full external-measurement history for `GET /api/battery/history` (kept out
/// of the live frame to avoid sending the list on every poll).
pub fn history_json(shared: &Shared) -> Value {
    shared
        .battery
        .lock()
        .map(|mon| mon.stats.history_view())
        .unwrap_or_else(|_| BatteryStats::default().history_view())
}

/// CSV export text for `GET /api/battery/export.csv`.
pub fn export_csv(shared: &Shared) -> String {
    let stats = shared
        .battery
        .lock()
        .map(|mon| mon.stats.clone())
        .unwrap_or_default();
    stats.csv()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(percent: u8, state: BatteryState) -> Option<(u8, BatteryState)> {
        Some((percent, state))
    }

    #[test]
    fn level_mapping_matches_decoder() {
        assert_eq!(level_from_percent(0), 0);
        assert_eq!(level_from_percent(5), 0);
        assert_eq!(level_from_percent(15), 1);
        assert_eq!(level_from_percent(42), 4);
        assert_eq!(level_from_percent(95), 9);
        assert_eq!(level_from_percent(100), 10);
        assert_eq!(level_from_percent(255), 10);
    }

    #[test]
    fn observe_accumulates_steps_time_and_charge_sessions() {
        let mut s = BatteryStats::default();
        assert!(s.observe(1000, true, sample(85, BatteryState::Discharging), "usb"));
        assert_eq!(s.samples, 1);
        assert_eq!(s.last_level, Some(8));
        // Same level 10 s later -> time only, no new sample event.
        assert!(s.observe(1010, true, sample(85, BatteryState::Discharging), "usb"));
        assert_eq!(s.samples, 1);
        assert_eq!(s.discharge_secs, 10.0);
        // 10% drop -> one discharge step.
        assert!(s.observe(1020, true, sample(75, BatteryState::Discharging), "usb"));
        assert_eq!(s.discharge_steps, 1.0);
        assert_eq!(s.discharge_secs, 20.0);
        assert_eq!(s.samples, 2);
        // Plugged in: previous interval still counts as discharging; new session.
        assert!(s.observe(1030, true, sample(75, BatteryState::Charging), "usb"));
        assert_eq!(s.discharge_secs, 30.0);
        assert_eq!(s.charge_sessions, 1);
        assert_eq!(s.charge_secs, 0.0);
        // Charging up -> charge step and charge time.
        assert!(s.observe(1040, true, sample(85, BatteryState::Charging), "usb"));
        assert_eq!(s.charge_secs, 10.0);
        assert_eq!(s.charge_steps, 1.0);
        assert_eq!(s.cycles_estimate(), 0.1);
        // 30 s per 10% step -> 300 s for a full discharge; 10 s per step -> 100 s.
        assert_eq!(s.runtime_estimate_minutes(), Some(5.0));
        assert_eq!(s.charge_estimate_minutes(), Some(1.7));
        // Charging -> discharging is not a new "charge session".
        assert!(s.observe(1050, true, sample(85, BatteryState::Discharging), "usb"));
        assert_eq!(s.charge_sessions, 1);
        // Discharging -> charged (plugged in while full) IS a charge session (B-9).
        assert!(s.observe(1060, true, sample(100, BatteryState::Charged), "usb"));
        assert_eq!(s.charge_sessions, 2);
    }

    #[test]
    fn gaps_and_disconnects_are_not_counted_as_time_or_steps() {
        let mut s = BatteryStats::default();
        s.observe(0, true, sample(95, BatteryState::Discharging), "usb");
        s.observe(10, true, sample(85, BatteryState::Discharging), "usb");
        assert_eq!(s.discharge_steps, 1.0);
        assert_eq!(s.discharge_secs, 10.0);
        // 90 s gap (suspend / app paused) -> no time added (same level).
        s.observe(100, true, sample(85, BatteryState::Discharging), "usb");
        assert_eq!(s.discharge_secs, 10.0);
        // Disconnect + reconnect at a lower level: the drop across the gap must
        // NOT be counted as discharge steps (rc2 B-1; live USB->BT jump
        // 100%->85% previously added +2 steps and 0.2 cycles).
        s.observe(110, false, None, "usb");
        s.observe(120, true, sample(75, BatteryState::Discharging), "usb");
        assert_eq!(s.discharge_steps, 1.0);
        assert_eq!(s.discharge_secs, 10.0);
        assert_eq!(s.last_level, Some(7));
        // Missing battery in BT simple mode is treated like a disconnect.
        s.observe(130, true, None, "bluetooth");
        s.observe(140, true, sample(75, BatteryState::Discharging), "bluetooth");
        assert_eq!(s.discharge_secs, 10.0);
        assert_eq!(s.last_transport.as_deref(), Some("bluetooth"));
        // Consecutive drops after reconnect DO count.
        s.observe(150, true, sample(65, BatteryState::Discharging), "bluetooth");
        assert_eq!(s.discharge_steps, 2.0);
        assert_eq!(s.discharge_secs, 20.0);
        // Long gap between two connected samples with a level change: the
        // stale last_poll means not consecutive -> no step, only new reference.
        s.observe(400, true, sample(55, BatteryState::Discharging), "bluetooth");
        assert_eq!(s.discharge_steps, 2.0);
        assert_eq!(s.discharge_secs, 20.0);
        assert_eq!(s.last_level, Some(5));

        // USB->Bluetooth switch between consecutive polls (1.5 s apart) is a
        // reporting jump, not a real step; a same-transport drop afterwards counts.
        let mut t = BatteryStats::default();
        t.observe(1000, true, sample(85, BatteryState::Discharging), "bluetooth");
        t.observe(1010, true, sample(100, BatteryState::Charged), "usb");
        assert_eq!(t.charge_steps, 0.0, "BT 85% -> USB 100% is a transport jump");
        assert_eq!(t.discharge_steps, 0.0);
        assert_eq!(t.charge_sessions, 1, "discharging -> charged is a charge session (B-9)");
        assert_eq!(t.last_level, Some(10));
        t.observe(1020, true, sample(100, BatteryState::Charged), "usb");
        t.observe(1030, true, sample(90, BatteryState::Discharging), "usb");
        assert_eq!(t.discharge_steps, 1.0, "same-transport drop after switch counts");
    }

    #[test]
    fn charged_state_still_reports_observation_for_persistence() {
        let mut s = BatteryStats::default();
        assert!(s.observe(1000, true, sample(100, BatteryState::Charged), "usb"));
        assert!(s.observe(1005, true, sample(100, BatteryState::Charged), "usb"));
        assert_eq!(s.last_seen, Some(1005));
        assert_eq!(s.samples, 1);
        assert_eq!(s.discharge_secs, 0.0);
        assert_eq!(s.charge_secs, 0.0);
    }

    #[test]
    fn measurement_validation_and_recommendations() {
        let mut s = BatteryStats::default();
        assert_eq!(s.recommendation()["level"], "insufficient");
        assert!(s.set_measurement(0.0, "", "", 1).is_err());
        assert!(s.set_measurement(0.05, "", "", 1).is_err());
        assert!(s.set_measurement(0.09, "", "", 1).is_err());
        assert!(s.set_measurement(-5.0, "", "", 1).is_err());
        assert!(s.set_measurement(100.1, "", "", 1).is_err());
        assert!(s.set_measurement(f64::NAN, "", "", 1).is_err());
        assert!(s.set_measurement(f64::INFINITY, "", "", 1).is_err());
        assert!(s.set_measurement(0.1, "", "", 1).is_ok());
        s.measurements.clear();
        s.measurement = None;

        s.set_measurement(93.0, "  ", "", 10).unwrap();
        let m = s.measurement.as_ref().unwrap();
        assert_eq!(m.method, "внешнее измерение");
        assert_eq!(m.measured_at, 10);
        assert_eq!(s.recommendation()["level"], "ok");

        s.set_measurement(85.0, "сервис", "тест ёмкости", 20).unwrap();
        assert_eq!(s.recommendation()["level"], "monitor");

        s.set_measurement(78.46, "лаборатория", "Chalmers-подобный тест", 30).unwrap();
        assert_eq!(s.measurement.as_ref().unwrap().residual_percent, 78.5);
        assert_eq!(s.recommendation()["level"], "replace");
        let view = s.view();
        assert_eq!(view["measurement"]["residual_percent"], 78.5);
        assert_eq!(view["recommendation"]["level"], "replace");

        assert_eq!(s.measurements.len(), 3);
        assert_eq!(view["measurements_count"], 3);
        assert_eq!(view["residual_status"], "external");

        // Long strings are truncated, not rejected.
        let long = "x".repeat(2000);
        s.set_measurement(95.0, &long, &long, 40).unwrap();
        let m = s.measurement.as_ref().unwrap();
        assert_eq!(m.method.chars().count(), 120);
        assert_eq!(m.note.chars().count(), 500);
        assert!(view["method_note"].as_str().unwrap().contains("Chalmers"));

        // Remove latest -> falls back to the previous history entry (78.5 -> replace).
        assert!(s.remove_last_measurement());
        assert_eq!(s.measurement.as_ref().unwrap().residual_percent, 78.5);
        assert_eq!(s.measurements.len(), 3);
        assert_eq!(s.view()["recommendation"]["level"], "replace");
        assert_eq!(s.view()["residual_status"], "external");

        // CSV: BOM, summary rows, all measurements, proper quoting.
        s.set_measurement(77.0, "сервис, \"тест\"", "строка 1\nстрока 2", 50).unwrap();
        let csv = s.csv();
        assert!(csv.starts_with('\u{feff}'));
        assert!(csv.contains("summary,cycles_estimate,"));
        assert!(csv.contains("measurement,50,77.0,\"сервис, \"\"тест\"\"\",\"строка 1\nстрока 2\""));
        assert_eq!(csv.matches("\nmeasurement,").count(), 4);

        // Empty state: residual_status is explicitly "not_measured".
        let empty = BatteryStats::default();
        assert_eq!(empty.view()["residual_status"], "not_measured");
        assert_eq!(empty.view()["measurements_count"], 0);
        assert!(empty.csv().starts_with('\u{feff}'));
    }

    #[test]
    fn many_cycles_monitor_without_measurement() {
        let mut s = BatteryStats::default();
        s.discharge_steps = 4990.0; // 499 cycles
        assert_eq!(s.recommendation()["level"], "insufficient");
        s.discharge_steps = 5200.0; // 520 cycles
        assert_eq!(s.recommendation()["level"], "monitor");
        // An external measurement always takes precedence over the estimate.
        s.set_measurement(92.0, "сервис", "", 1).unwrap();
        assert_eq!(s.recommendation()["level"], "ok");
    }

    #[test]
    fn persistence_roundtrip_and_sanitize() {
        let path = std::env::temp_dir().join(format!(
            "dsm-battery-test-{}-{}.json",
            std::process::id(),
            now_unix()
        ));
        let mut s = BatteryStats::default();
        s.observe(100, true, sample(55, BatteryState::Discharging), "usb");
        s.observe(110, true, sample(45, BatteryState::Discharging), "usb");
        s.set_measurement(88.0, "сервис", "", 120).unwrap();
        save(&path, &s).unwrap();
        let loaded = load(&path);
        let _ = fs::remove_file(&path);
        assert_eq!(loaded.schema, 2);
        assert_eq!(loaded.discharge_steps, 1.0);
        assert_eq!(loaded.discharge_secs, 10.0);
        assert_eq!(loaded.measurement.as_ref().unwrap().residual_percent, 88.0);
        assert_eq!(loaded.measurements.len(), 1);
        assert!(loaded.last_poll.is_none());

        // Schema 1 -> 2 migration: a single measurement becomes history[0],
        // invalid/old entries are sanitized, latest drives `measurement`.
        let v1 = r#"{"schema":1,"samples":5,"discharge_steps":2.0,"charge_steps":0.0,
            "discharge_secs":120.0,"charge_secs":0.0,"charge_sessions":1,
            "measurement":{"residual_percent":81.0,"measured_at":111,"method":"","note":"old"}}"#;
        let mut migrated: BatteryStats = serde_json::from_str(v1).unwrap();
        migrated.sanitize();
        assert_eq!(migrated.schema, 2);
        assert_eq!(migrated.measurements.len(), 1);
        assert_eq!(migrated.measurements[0].method, "внешнее измерение");
        assert_eq!(migrated.measurement.as_ref().unwrap().residual_percent, 81.0);
        assert_eq!(migrated.view()["residual_status"], "external");

        // Corrupt/hostile values are sanitized.
        let mut bad = BatteryStats::default();
        bad.discharge_steps = f64::NAN;
        bad.charge_secs = -3.0;
        bad.last_level = Some(99);
        bad.measurement = Some(ExternalMeasurement {
            residual_percent: 150.0,
            measured_at: 0,
            method: "x".into(),
            note: "".into(),
        });
        bad.measurements = vec![
            ExternalMeasurement { residual_percent: 85.0, measured_at: 1, method: "ok".into(), note: "".into() },
            ExternalMeasurement { residual_percent: 0.01, measured_at: 2, method: "bad".into(), note: "".into() },
            ExternalMeasurement { residual_percent: f64::NAN, measured_at: 3, method: "nan".into(), note: "".into() },
            ExternalMeasurement { residual_percent: 70.0, measured_at: 4, method: "last".into(), note: "".into() },
        ];
        bad.sanitize();
        assert_eq!(bad.discharge_steps, 0.0);
        assert_eq!(bad.charge_secs, 0.0);
        assert_eq!(bad.last_level, Some(10));
        assert_eq!(bad.measurements.len(), 2, "0.01 and NaN measurements dropped");
        assert_eq!(bad.measurement.as_ref().unwrap().residual_percent, 70.0);
        // The 150% legacy `measurement` is dropped (not added to history).

        // Missing or corrupt file -> clean default.
        let missing = std::env::temp_dir().join(format!("dsm-battery-missing-{}.json", std::process::id()));
        let def = load(&missing);
        assert_eq!(def.samples, 0);
    }

    #[test]
    fn measurement_trend_reminder_and_history_view() {
        let mut s = BatteryStats::default();
        assert!(s.measurement_trend().is_none());
        assert!(s.measurement_reminder_at(1_000_000).is_none());
        s.set_measurement(90.0, "сервис", "первое", 100 * 86_400).unwrap();
        assert!(s.measurement_trend().is_none());
        let rem = s.measurement_reminder_at(100 * 86_400 + 10 * 86_400).unwrap();
        assert_eq!(rem["due"], false);
        assert_eq!(rem["interval_days"], 180);
        assert_eq!(rem["days_left"], 170);
        // 90% -> 85%: delta -5.0, down; interval becomes 90 days.
        s.set_measurement(85.0, "сервис", "второе", 150 * 86_400).unwrap();
        let t = s.measurement_trend().unwrap();
        assert_eq!(t["delta"], -5.0);
        assert_eq!(t["direction"], "down");
        assert_eq!(t["previous_percent"], 90.0);
        assert_eq!(s.measurement_interval_days(), Some(90));
        assert_eq!(s.measurement_reminder_at(150 * 86_400 + 89 * 86_400).unwrap()["due"], false);
        let due = s.measurement_reminder_at(150 * 86_400 + 90 * 86_400).unwrap();
        assert_eq!(due["due"], true);
        assert_eq!(due["age_days"], 90);
        // Under 80% the reminder interval is 60 days; equal results are stable.
        s.set_measurement(78.0, "лаборатория", "", 160 * 86_400).unwrap();
        assert_eq!(s.measurement_trend().unwrap()["direction"], "down");
        s.set_measurement(78.0, "лаборатория", "", 170 * 86_400).unwrap();
        let t2 = s.measurement_trend().unwrap();
        assert_eq!(t2["delta"], 0.0);
        assert_eq!(t2["direction"], "stable");
        assert_eq!(s.measurement_interval_days(), Some(60));
        assert_eq!(s.measurement_reminder_at(170 * 86_400 + 60 * 86_400).unwrap()["due"], true);
        let h = s.history_view();
        assert_eq!(h["count"], 4);
        assert_eq!(h["measurements"][0]["residual_percent"], 78.0);
        assert_eq!(h["measurements"][3]["residual_percent"], 90.0);
        assert_eq!(h["measurements"][0]["method"], "лаборатория");
    }
}
