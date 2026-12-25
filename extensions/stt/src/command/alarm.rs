//! Persistent one-shot timers and clock alarms (`<data_dir>/stt/alarms.json`).
//! Alarms survive STT/host restarts and Windows restarts (they are loaded when
//! STT next starts, e.g. via DualSense Mouse autostart with STT enabled).
//! Firing is one-shot: an alarm is removed from the file once it fires.
//!
//! STT 0.2.3:
//! - Clock alarms are computed from local civil date/time with the Windows
//!   time-zone conversion APIs (`SystemTimeToTzSpecificLocalTime` /
//!   `TzSpecificLocalTimeToSystemTime`), so DST transitions are handled:
//!   spring-forward gaps fire right after the jump, fall-back repeated hours
//!   are resolved to the next real occurrence.
//! - Overdue alarms (after boot/sleep) are removed as ONE group and ring as a
//!   single signal instead of a storm; `next_trigger_unix` exposes the next
//!   scheduled trigger.
//! - The alarm sound runs on a stop flag + condvar, so stopping (voice
//!   «Jarvis, стоп/отмена» or PTT) silences beeps promptly.
//!
//! `alarms.json` schema is unchanged (`id`, `kind`, `due_unix`, `label`).

use super::{tr, Lang};
use serde::{Deserialize, Serialize};
use std::io::Write;
use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use windows_sys::Win32::Foundation::SYSTEMTIME;
use windows_sys::Win32::System::SystemInformation::GetLocalTime;
use windows_sys::Win32::System::Time::{
    SystemTimeToTzSpecificLocalTime, TzSpecificLocalTimeToSystemTime,
};

const MAX_ALARMS: usize = 64;

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum AlarmKind {
    Timer,
    Alarm,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Alarm {
    pub id: u64,
    pub kind: AlarmKind,
    /// Unix seconds (UTC) when the alarm fires.
    pub due_unix: u64,
    pub label: String,
}

#[derive(Serialize, Deserialize, Default)]
struct AlarmsFile {
    #[serde(default)]
    alarms: Vec<Alarm>,
}

pub struct AlarmStore {
    path: PathBuf,
    alarms: Vec<Alarm>,
    next_id: u64,
}

pub fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Local seconds since midnight (`GetLocalTime`).
pub fn local_now_secs_of_day() -> u32 {
    unsafe {
        let mut st: SYSTEMTIME = std::mem::zeroed();
        GetLocalTime(&mut st);
        (st.wHour as u32) * 3600 + (st.wMinute as u32) * 60 + (st.wSecond as u32)
    }
}

// ---------------------------------------------------------------------------
// Civil date/time helpers (no external crates).
// ---------------------------------------------------------------------------

/// Local (or naive) civil date/time with one-second resolution.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct LocalDateTime {
    pub year: i64,
    pub month: u32,
    pub day: u32,
    pub hour: u32,
    pub minute: u32,
    pub second: u32,
}

fn is_leap_year(y: i64) -> bool {
    (y % 4 == 0 && y % 100 != 0) || y % 400 == 0
}

fn days_in_month(y: i64, m: u32) -> u32 {
    match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if is_leap_year(y) {
                29
            } else {
                28
            }
        }
        _ => 0,
    }
}

/// Days since 1970-01-01 (Howard Hinnant's civil calendar algorithm).
fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400; // [0, 399]
    let mp = (if m > 2 { m - 3 } else { m + 9 }) as i64; // [0, 11]
    let doy = (153 * mp + 2) / 5 + d as i64 - 1; // [0, 365]
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy; // [0, 146096]
    era * 146_097 + doe - 719_468
}

fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097; // [0, 146096]
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365; // [0, 399]
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100); // [0, 365]
    let mp = (5 * doy + 2) / 153; // [0, 11]
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = (if mp < 10 { mp + 3 } else { mp - 9 }) as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

impl LocalDateTime {
    fn valid(&self) -> bool {
        if self.year < 1970 || self.year > 9999 || !(1..=12).contains(&self.month) {
            return false;
        }
        if self.day < 1 || self.day > days_in_month(self.year, self.month) {
            return false;
        }
        self.hour < 24 && self.minute < 60 && self.second < 60
    }

    fn add_days(&mut self, days: u32) {
        let (y, m, d) = civil_from_days(days_from_civil(self.year, self.month, self.day) + days as i64);
        self.year = y;
        self.month = m;
        self.day = d;
    }

    fn add_minutes(&mut self, minutes: u32) {
        let total = self.hour as i64 * 60 + self.minute as i64 + minutes as i64;
        let day_add = total.div_euclid(1440);
        let rem = total.rem_euclid(1440) as u32;
        self.hour = rem / 60;
        self.minute = rem % 60;
        if day_add != 0 {
            self.add_days(day_add as u32);
        }
    }
}

/// Naive UTC civil datetime -> Unix seconds (None for invalid dates).
fn civil_to_unix(c: LocalDateTime) -> Option<u64> {
    if !c.valid() {
        return None;
    }
    let days = days_from_civil(c.year, c.month, c.day);
    let secs = days * 86_400 + c.hour as i64 * 3600 + c.minute as i64 * 60 + c.second as i64;
    if secs < 0 {
        None
    } else {
        Some(secs as u64)
    }
}

/// Unix seconds -> naive UTC civil datetime.
fn unix_to_civil(unix: u64) -> LocalDateTime {
    let days = (unix / 86_400) as i64;
    let rem = (unix % 86_400) as u32;
    let (year, month, day) = civil_from_days(days);
    LocalDateTime {
        year,
        month,
        day,
        hour: rem / 3600,
        minute: (rem % 3600) / 60,
        second: rem % 60,
    }
}

fn to_systemtime(c: LocalDateTime) -> SYSTEMTIME {
    SYSTEMTIME {
        wYear: c.year as u16,
        wMonth: c.month as u16,
        wDayOfWeek: 0,
        wDay: c.day as u16,
        wHour: c.hour as u16,
        wMinute: c.minute as u16,
        wSecond: c.second as u16,
        wMilliseconds: 0,
    }
}

fn from_systemtime(st: &SYSTEMTIME) -> LocalDateTime {
    LocalDateTime {
        year: st.wYear as i64,
        month: st.wMonth as u32,
        day: st.wDay as u32,
        hour: st.wHour as u32,
        minute: st.wMinute as u32,
        second: st.wSecond as u32,
    }
}

/// UTC Unix seconds -> local civil datetime using the active Windows time zone
/// (includes the current year's DST rules).
pub fn utc_to_local(unix: u64) -> Option<LocalDateTime> {
    let utc = unix_to_civil(unix);
    if !utc.valid() || utc.year > 30827 {
        return None;
    }
    let mut local: SYSTEMTIME = unsafe { std::mem::zeroed() };
    let ok = unsafe { SystemTimeToTzSpecificLocalTime(std::ptr::null(), &to_systemtime(utc), &mut local) };
    if ok == 0 {
        return None;
    }
    let out = from_systemtime(&local);
    if out.year < 1601 {
        None
    } else {
        Some(out)
    }
}

/// Local civil datetime -> UTC Unix seconds using the active Windows time zone.
/// May return `None` for a non-existent local time (spring-forward gap).
pub fn local_to_utc(local: LocalDateTime) -> Option<u64> {
    if !local.valid() || local.year > 30827 {
        return None;
    }
    let mut utc: SYSTEMTIME = unsafe { std::mem::zeroed() };
    let ok = unsafe { TzSpecificLocalTimeToSystemTime(std::ptr::null(), &to_systemtime(local), &mut utc) };
    if ok == 0 {
        return None;
    }
    let out = from_systemtime(&utc);
    if out.year < 1970 {
        return None;
    }
    civil_to_unix(out)
}

/// All real UTC instants whose local wall clock equals `cand`, sorted.
///
/// - Normal local time: one instant.
/// - Fall-back repeated hour: two instants (checked with ±30/60/120 min
///   offsets so it does not depend on which side the API picks).
/// - Spring-forward gap (non-existent wall time): the first valid local minute
///   after the gap (e.g. 02:30 -> 03:00), so the alarm still rings.
fn resolve_local_occurrences<F, G>(cand: LocalDateTime, utc_to_local: &F, local_to_utc: &G) -> Vec<u64>
where
    F: Fn(u64) -> Option<LocalDateTime>,
    G: Fn(LocalDateTime) -> Option<u64>,
{
    let mut out: Vec<u64> = Vec::new();
    let push_if_matches = |u: u64, out: &mut Vec<u64>| {
        if utc_to_local(u) == Some(cand) && !out.contains(&u) {
            out.push(u);
        }
    };
    if let Some(primary) = local_to_utc(cand) {
        push_if_matches(primary, &mut out);
        for delta in [3600i64, -3600, 1800, -1800, 7200, -7200] {
            let other = if delta >= 0 {
                primary.checked_add(delta as u64)
            } else {
                primary.checked_sub((-delta) as u64)
            };
            if let Some(u) = other {
                push_if_matches(u, &mut out);
            }
        }
    }
    if out.is_empty() {
        // Non-existent local time (or API refused it): scan forward minute by
        // minute (up to 3 hours) for the first valid wall time after the gap.
        for add in 1..=180u32 {
            let mut c2 = cand;
            c2.add_minutes(add);
            if !c2.valid() {
                break;
            }
            if let Some(u) = local_to_utc(c2) {
                if utc_to_local(u) == Some(c2) {
                    out.push(u);
                    break;
                }
            }
        }
    }
    out.sort_unstable();
    out.dedup();
    out
}

/// Pure, testable DST-safe next occurrence: next local `hour:minute` strictly
/// after `now_unix` (today if still in the future, otherwise tomorrow; up to a
/// few days are scanned so a DST jump at midnight cannot lose the alarm).
/// Time-zone conversions are injected (`unix -> local`, `local -> unix`).
pub fn next_clock_unix_with<F, G>(
    hour: u8,
    minute: u8,
    now_unix: u64,
    utc_to_local: F,
    local_to_utc: G,
) -> Option<u64>
where
    F: Fn(u64) -> Option<LocalDateTime>,
    G: Fn(LocalDateTime) -> Option<u64>,
{
    if hour > 23 || minute > 59 {
        return None;
    }
    let now_local = utc_to_local(now_unix)?;
    for offset in 0..=3u32 {
        let mut cand = LocalDateTime {
            year: now_local.year,
            month: now_local.month,
            day: now_local.day,
            hour: hour as u32,
            minute: minute as u32,
            second: 0,
        };
        if offset > 0 {
            cand.add_days(offset);
        }
        if !cand.valid() {
            continue;
        }
        let occurrences = resolve_local_occurrences(cand, &utc_to_local, &local_to_utc);
        if let Some(&u) = occurrences.iter().find(|&&u| u > now_unix) {
            return Some(u);
        }
    }
    None
}

/// Legacy local-seconds delta, used only if Windows time-zone conversion fails.
fn due_for_clock_fallback(hour: u8, minute: u8, now_unix: u64, now_local_secs: u32) -> u64 {
    let target = (hour as u32) * 3600 + (minute as u32) * 60;
    if target > now_local_secs {
        now_unix + (target - now_local_secs) as u64
    } else {
        now_unix + (86_400u32 - now_local_secs + target) as u64
    }
}

/// Next occurrence of local `hour:minute` after `now_unix` as a Unix timestamp,
/// DST-safe through Windows local time conversions.
pub fn next_clock_unix(hour: u8, minute: u8, now_unix: u64) -> u64 {
    if let Some(due) = next_clock_unix_with(hour, minute, now_unix, utc_to_local, local_to_utc) {
        return due;
    }
    let local_secs = utc_to_local(now_unix)
        .map(|c| c.hour * 3600 + c.minute * 60 + c.second)
        .unwrap_or_else(local_now_secs_of_day);
    due_for_clock_fallback(hour, minute, now_unix, local_secs)
}

// ---------------------------------------------------------------------------
// Alarm grouping and ring text.
// ---------------------------------------------------------------------------

/// One ring signal for one or more due alarms (overdue alarms are grouped so
/// they never spawn overlapping sounds/overlays).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RingGroup {
    alarms: Vec<Alarm>,
}

impl RingGroup {
    pub fn new(mut alarms: Vec<Alarm>) -> Option<Self> {
        if alarms.is_empty() {
            return None;
        }
        alarms.sort_by_key(|a| (a.due_unix, a.id));
        Some(Self { alarms })
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.alarms.len()
    }

    pub fn first(&self) -> &Alarm {
        &self.alarms[0]
    }

    #[cfg(test)]
    pub fn alarms(&self) -> &[Alarm] {
        &self.alarms
    }

    pub fn title(&self, lang: Lang) -> String {
        tr(lang, "Будильник", "Alarm").to_string()
    }

    fn primary_label(&self, lang: Lang) -> String {
        let a = self.first();
        let label: String = a.label.chars().take(60).collect();
        match a.kind {
            AlarmKind::Timer => match lang {
                Lang::Ru => format!("Таймер: {label}"),
                Lang::En => format!("Timer: {label}"),
            },
            AlarmKind::Alarm => label,
        }
    }

    pub fn subtitle(&self, lang: Lang) -> String {
        let base = self.primary_label(lang);
        if self.alarms.len() <= 1 {
            base
        } else {
            match lang {
                Lang::Ru => format!("{base} · сработало: {}", self.alarms.len()),
                Lang::En => format!("{base} · rung: {}", self.alarms.len()),
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Alarm store.
// ---------------------------------------------------------------------------

impl AlarmStore {
    pub fn load(path: PathBuf) -> Self {
        let Ok(text) = std::fs::read_to_string(&path) else {
            return Self { path, alarms: Vec::new(), next_id: 1 };
        };
        let Ok(file) = serde_json::from_str::<AlarmsFile>(&text) else {
            // Keep the corrupt file for diagnostics instead of silently
            // overwriting it on the next save (rc2 alarm robustness).
            let _ = std::fs::rename(&path, path.with_extension("json.bad"));
            return Self { path, alarms: Vec::new(), next_id: 1 };
        };
        let mut alarms: Vec<Alarm> = file
            .alarms
            .into_iter()
            .filter(|a| a.due_unix > 0 && !a.label.is_empty())
            .collect();
        alarms.sort_by_key(|a| a.due_unix);
        alarms.truncate(MAX_ALARMS);
        let next_id = alarms.iter().map(|a| a.id).max().unwrap_or(0).saturating_add(1).max(1);
        Self { path, alarms, next_id }
    }

    pub fn list(&self) -> &[Alarm] {
        &self.alarms
    }

    #[cfg(test)]
    pub fn count(&self) -> usize {
        self.alarms.len()
    }

    fn save(&self) {
        if let Some(parent) = self.path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let file = AlarmsFile { alarms: self.alarms.clone() };
        let Ok(json) = serde_json::to_string_pretty(&file) else { return };
        let tmp = self.path.with_extension(format!("tmp{}", std::process::id()));
        let write_result = (|| -> std::io::Result<()> {
            let mut f = std::fs::File::create(&tmp)?;
            f.write_all(json.as_bytes())?;
            f.write_all(b"\n")?;
            f.sync_all()?;
            drop(f);
            std::fs::rename(&tmp, &self.path)
        })();
        if write_result.is_err() {
            let _ = std::fs::remove_file(&tmp);
        }
    }

    fn push(&mut self, kind: AlarmKind, due_unix: u64, label: String) -> Alarm {
        if self.alarms.len() >= MAX_ALARMS {
            // Keep the nearest alarms: drop the farthest scheduled entry, not
            // the earliest one (rc2: previously the soonest alarm was evicted).
            if let Some((idx, _)) = self.alarms.iter().enumerate().max_by_key(|(i, a)| (a.due_unix, *i)) {
                self.alarms.remove(idx);
            }
        }
        let alarm = Alarm { id: self.next_id, kind, due_unix, label };
        self.next_id = self.next_id.saturating_add(1).max(1);
        self.alarms.push(alarm.clone());
        self.alarms.sort_by_key(|a| a.due_unix);
        self.save();
        alarm
    }

    pub fn add_timer(&mut self, seconds: u64, now_unix: u64, label: String) -> Alarm {
        let due = now_unix.saturating_add(seconds.max(1));
        self.push(AlarmKind::Timer, due, label)
    }

    /// Schedule a clock alarm at the next local `hour:minute` (DST-safe).
    pub fn add_clock(&mut self, hour: u8, minute: u8, now_unix: u64, label: String) -> Alarm {
        let due = next_clock_unix(hour, minute, now_unix);
        self.push(AlarmKind::Alarm, due, label)
    }

    pub fn cancel_kind(&mut self, kind: AlarmKind) -> usize {
        let before = self.alarms.len();
        self.alarms.retain(|a| a.kind != kind);
        let removed = before - self.alarms.len();
        if removed > 0 {
            self.save();
        }
        removed
    }

    /// Remove and return ALL alarms due at `now_unix` (sorted by due time and
    /// id). They ring as one grouped signal; the file is saved once.
    pub fn take_due_group(&mut self, now_unix: u64) -> Vec<Alarm> {
        let mut due: Vec<Alarm> = Vec::new();
        let mut keep: Vec<Alarm> = Vec::with_capacity(self.alarms.len());
        for a in self.alarms.drain(..) {
            if a.due_unix <= now_unix {
                due.push(a);
            } else {
                keep.push(a);
            }
        }
        self.alarms = keep;
        if !due.is_empty() {
            due.sort_by_key(|a| (a.due_unix, a.id));
            self.save();
        }
        due
    }

    /// Unix seconds of the earliest pending alarm, or None when empty.
    pub fn next_trigger_unix(&self) -> Option<u64> {
        self.alarms.iter().map(|a| a.due_unix).min()
    }
}

// ---------------------------------------------------------------------------
// Alarm sound with a prompt stop (stop flag + condvar).
// ---------------------------------------------------------------------------

/// Shared stop flag for the alarm beep loop. `request` wakes the loop
/// immediately instead of waiting for the full gap between beeps.
#[derive(Clone)]
pub struct SignalStop {
    inner: Arc<(Mutex<bool>, Condvar)>,
}

impl SignalStop {
    pub fn new() -> Self {
        Self { inner: Arc::new((Mutex::new(false), Condvar::new())) }
    }

    pub fn request(&self) {
        let (lock, cv) = &*self.inner;
        let mut stopped = lock.lock().unwrap_or_else(|e| e.into_inner());
        *stopped = true;
        cv.notify_all();
    }

    pub fn is_stopped(&self) -> bool {
        let (lock, _) = &*self.inner;
        *lock.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Wait up to `gap` for a stop request; returns true when stopped.
    fn wait_stop(&self, gap: Duration) -> bool {
        let (lock, cv) = &*self.inner;
        let mut stopped = lock.lock().unwrap_or_else(|e| e.into_inner());
        if !*stopped {
            let (guard, _) = cv.wait_timeout(stopped, gap).unwrap_or_else(|e| e.into_inner());
            stopped = guard;
        }
        *stopped
    }
}

impl Default for SignalStop {
    fn default() -> Self {
        Self::new()
    }
}

/// Play up to `count` beeps spaced `gap` apart; returns how many were started.
/// Stops promptly when `stop` is requested (before, during or after a beep).
pub fn run_beep_loop(stop: &SignalStop, count: usize, gap: Duration, beep: &mut dyn FnMut()) -> usize {
    let mut played = 0usize;
    for i in 0..count {
        if stop.is_stopped() {
            break;
        }
        beep();
        played += 1;
        if i + 1 < count && stop.wait_stop(gap) {
            break;
        }
    }
    played
}

fn play_exclamation() {
    let alias: Vec<u16> = "SystemExclamation".encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        windows_sys::Win32::Media::Audio::PlaySoundW(
            alias.as_ptr(),
            std::ptr::null_mut(),
            windows_sys::Win32::Media::Audio::SND_ALIAS | windows_sys::Win32::Media::Audio::SND_ASYNC,
        );
    }
}

fn stop_playback() {
    unsafe {
        windows_sys::Win32::Media::Audio::PlaySoundW(std::ptr::null(), std::ptr::null_mut(), 0);
    }
}

/// One active alarm signal (background beep thread + prompt stop).
pub struct SignalHandle {
    stop: SignalStop,
    join: Option<JoinHandle<()>>,
}

impl SignalHandle {
    /// Start the classic 4-beep alarm signal in the background.
    pub fn start(count: usize, gap: Duration) -> Self {
        let stop = SignalStop::new();
        let stop_thr = stop.clone();
        let join = std::thread::Builder::new()
            .name("stt-alarm".into())
            .stack_size(128 * 1024)
            .spawn(move || {
                run_beep_loop(&stop_thr, count, gap, &mut play_exclamation);
            })
            .ok();
        Self { stop, join }
    }

    /// Stop the beep loop immediately, cut the current sound and join.
    pub fn stop(&mut self) {
        self.stop.request();
        stop_playback();
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }

    #[cfg(test)]
    pub fn is_finished(&self) -> bool {
        self.join.as_ref().map(|j| j.is_finished()).unwrap_or(true)
    }
}

impl Drop for SignalHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::mpsc;

    fn tmp_path(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("dsm_stt_alarm_{tag}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir.join("stt").join("alarms.json")
    }

    // ---- DST-safe clock computation (stubbed time zone conversions) ----
    // Stub zone: UTC-5 standard, UTC-4 daylight. 2026 US rules:
    // spring forward 2026-03-08 07:00 UTC (02:00 EST -> 03:00 EDT),
    // fall back 2026-11-01 06:00 UTC (02:00 EDT -> 01:00 EST).
    fn udt(y: i64, mo: u32, d: u32, h: u32, mi: u32, s: u32) -> u64 {
        civil_to_unix(LocalDateTime { year: y, month: mo, day: d, hour: h, minute: mi, second: s }).unwrap()
    }

    fn stub_is_dst(unix: u64) -> bool {
        let spring = udt(2026, 3, 8, 7, 0, 0);
        let fall = udt(2026, 11, 1, 6, 0, 0);
        unix >= spring && unix < fall
    }

    fn stub_utc_to_local(unix: u64) -> Option<LocalDateTime> {
        let offset: i64 = if stub_is_dst(unix) { -4 * 3600 } else { -5 * 3600 };
        let local = unix as i64 + offset;
        if local < 0 {
            None
        } else {
            Some(unix_to_civil(local as u64))
        }
    }

    fn stub_local_to_utc(c: LocalDateTime) -> Option<u64> {
        if !c.valid() {
            return None;
        }
        let base = civil_to_unix(c)? as i64;
        let mut found: Vec<u64> = Vec::new();
        for offset in [-5i64 * 3600, -4 * 3600] {
            let u = base - offset;
            if u >= 0 && stub_utc_to_local(u as u64) == Some(c) {
                found.push(u as u64);
            }
        }
        // Like Windows on ambiguous fall-back wall times: return the later
        // (standard-time) occurrence; the resolver also checks -1h.
        found.into_iter().max()
    }

    fn stub_next(hour: u8, minute: u8, now: u64) -> Option<u64> {
        next_clock_unix_with(hour, minute, now, stub_utc_to_local, stub_local_to_utc)
    }

    #[test]
    fn dst_spring_forward_uses_local_calendar_not_seconds_delta() {
        // 2026-03-08 01:30 EST = 06:30 UTC. Alarm 03:30 local is 07:30 UTC
        // (only 1 h later); the old local-seconds delta wrongly gave 08:30 UTC.
        let now = udt(2026, 3, 8, 6, 30, 0);
        assert_eq!(stub_next(3, 30, now), Some(udt(2026, 3, 8, 7, 30, 0)));
        assert_ne!(stub_next(3, 30, now), Some(now + 2 * 3600), "old DST-blind result");
        // 04:00 local = 08:00 UTC (1.5 h later, not 2.5 h).
        assert_eq!(stub_next(4, 0, now), Some(udt(2026, 3, 8, 8, 0, 0)));
        // Next day 07:30 is EDT again.
        assert_eq!(stub_next(7, 30, now), Some(udt(2026, 3, 8, 11, 30, 0)));
    }

    #[test]
    fn dst_spring_gap_fires_right_after_the_jump() {
        let now = udt(2026, 3, 8, 6, 30, 0); // 01:30 EST
        // 02:00-02:59 local does not exist on 2026-03-08: rings at 03:00 EDT.
        assert_eq!(stub_next(2, 30, now), Some(udt(2026, 3, 8, 7, 0, 0)));
        assert_eq!(stub_next(2, 0, now), Some(udt(2026, 3, 8, 7, 0, 0)));
        // After the gap has passed, 02:30 is scheduled for the next day (EDT).
        let after_gap = udt(2026, 3, 8, 7, 5, 0); // 03:05 EDT
        assert_eq!(stub_next(2, 30, after_gap), Some(udt(2026, 3, 9, 6, 30, 0)));
    }

    #[test]
    fn dst_fall_back_handles_repeated_hour_and_strictly_future() {
        // 00:30 EDT: 01:30 occurs twice -> first occurrence 05:30 UTC.
        let t0 = udt(2026, 11, 1, 4, 30, 0);
        assert_eq!(stub_next(1, 30, t0), Some(udt(2026, 11, 1, 5, 30, 0)));
        // Exactly at the first 01:30 (05:30 UTC): strictly future -> second 01:30 (06:30 UTC).
        let t1 = udt(2026, 11, 1, 5, 30, 0);
        assert_eq!(stub_next(1, 30, t1), Some(udt(2026, 11, 1, 6, 30, 0)));
        // 01:45 EDT (first pass, 05:45 UTC): the repeated 01:30 is still ahead (06:30 UTC).
        let t2 = udt(2026, 11, 1, 5, 45, 0);
        assert_eq!(stub_next(1, 30, t2), Some(udt(2026, 11, 1, 6, 30, 0)));
        // 01:45 EST (second pass, 06:45 UTC): both occurrences passed -> tomorrow 01:30 EST.
        let t3 = udt(2026, 11, 1, 6, 45, 0);
        assert_eq!(stub_next(1, 30, t3), Some(udt(2026, 11, 2, 6, 30, 0)));
    }

    #[test]
    fn clock_due_today_tomorrow_year_rollover_and_failure() {
        // Normal summer day (EDT): 08:00 local = 12:00 UTC.
        let now = udt(2026, 6, 15, 12, 0, 0);
        assert_eq!(stub_next(9, 15, now), Some(udt(2026, 6, 15, 13, 15, 0)), "later today");
        assert_eq!(stub_next(7, 30, now), Some(udt(2026, 6, 16, 11, 30, 0)), "earlier today -> tomorrow");
        assert_eq!(stub_next(8, 0, now), Some(udt(2026, 6, 16, 12, 0, 0)), "exact now -> tomorrow");
        // Year rollover: 2026-12-31 23:50 EST = 2027-01-01 04:50 UTC; 00:10 next day.
        let nye = udt(2026, 12, 31, 23, 50, 0) + 5 * 3600;
        assert_eq!(stub_next(0, 10, nye), Some(udt(2027, 1, 1, 5, 10, 0)));
        // Invalid clock input / broken conversions fail cleanly.
        assert_eq!(stub_next(24, 0, now), None);
        assert_eq!(stub_next(7, 60, now), None);
        assert_eq!(next_clock_unix_with(7, 30, now, |_| None, |_| None), None);
        // Civil helpers round-trip and reject invalid dates.
        for u in [0u64, 1_000_000, 1_777_777_777, 4_102_444_799] {
            assert_eq!(civil_to_unix(unix_to_civil(u)), Some(u));
        }
        assert_eq!(civil_to_unix(LocalDateTime { year: 2026, month: 2, day: 29, hour: 0, minute: 0, second: 0 }), None);
        let mut d = LocalDateTime { year: 2026, month: 12, day: 31, hour: 23, minute: 50, second: 0 };
        d.add_minutes(30);
        assert_eq!((d.year, d.month, d.day, d.hour, d.minute), (2027, 1, 1, 0, 20));
    }

    // ---- Store, grouping, next trigger ----

    #[test]
    fn store_persists_adds_cancels_and_fires_one_shot() {
        let path = tmp_path("persist");
        let mut store = AlarmStore::load(path.clone());
        assert_eq!(store.count(), 0);
        let a = store.add_timer(600, 1000, "10 мин".into());
        assert_eq!(a.due_unix, 1600);
        let expected_clock = next_clock_unix(7, 30, 1000);
        let b = store.add_clock(7, 30, 1000, "07:30".into());
        assert_eq!(b.due_unix, expected_clock);
        assert!(b.due_unix > 1000 && b.kind == AlarmKind::Alarm);
        assert_eq!(store.next_trigger_unix(), Some(1600), "timer is nearer than the clock alarm");
        assert!(path.is_file(), "alarms.json written");
        // Reload from disk; schema fields (id, kind, due_unix, label) unchanged.
        let mut store2 = AlarmStore::load(path.clone());
        assert_eq!(store2.count(), 2);
        assert_eq!(store2.list()[0].id, a.id);
        let json: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(json["alarms"][0]["id"], a.id);
        assert_eq!(json["alarms"][0]["kind"], "timer");
        assert_eq!(json["alarms"][0]["due_unix"], 1600);
        assert_eq!(json["alarms"][0]["label"], "10 мин");
        assert!(store2.take_due_group(1599).is_empty());
        let fired = store2.take_due_group(1600);
        assert_eq!(fired.len(), 1);
        assert_eq!(fired[0].kind, AlarmKind::Timer);
        assert!(store2.take_due_group(1600).is_empty(), "one-shot alarm removed");
        // Reload confirms removal persisted.
        let mut store3 = AlarmStore::load(path.clone());
        assert_eq!(store3.count(), 1);
        assert_eq!(store3.next_trigger_unix(), Some(expected_clock));
        assert_eq!(store3.cancel_kind(AlarmKind::Alarm), 1);
        assert_eq!(store3.count(), 0);
        assert_eq!(store3.next_trigger_unix(), None);
        let root = path.parent().unwrap().parent().unwrap().to_path_buf();
        assert_eq!(AlarmStore::load(path).count(), 0);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn overdue_alarms_group_into_one_signal_and_next_trigger_advances() {
        let path = tmp_path("group");
        let mut store = AlarmStore::load(path.clone());
        // Simulate boot after a long shutdown: many overdue alarms plus future ones.
        for i in 0..12u64 {
            store.add_timer(60 + i * 60, 0, format!("old{}", i + 1)); // due 60..720
        }
        let future1 = store.add_timer(3600, 0, "future1".into()); // 3600
        let future2 = store.add_timer(7200, 0, "future2".into()); // 7200
        assert_eq!(store.next_trigger_unix(), Some(60));
        assert_eq!(store.count(), 14);

        // One tick at t=1000 removes ALL 12 overdue alarms as ONE group.
        let group = RingGroup::new(store.take_due_group(1000)).expect("overdue group");
        assert_eq!(group.len(), 12);
        assert_eq!(group.alarms()[0].label, "old1");
        assert_eq!(group.alarms()[11].label, "old12");
        assert!(group.alarms().windows(2).all(|w| w[0].due_unix <= w[1].due_unix));
        assert!(store.take_due_group(1000).is_empty(), "no storm: second tick fires nothing");
        assert_eq!(store.count(), 2);
        assert_eq!(store.next_trigger_unix(), Some(future1.due_unix));
        // Grouped overlay text: single alarm keeps old wording; groups show count.
        assert_eq!(group.title(Lang::Ru), "Будильник");
        assert_eq!(group.title(Lang::En), "Alarm");
        assert_eq!(group.subtitle(Lang::Ru), "Таймер: old1 · сработало: 12");
        assert_eq!(group.subtitle(Lang::En), "Timer: old1 · rung: 12");

        // Next trigger advances to the next alarm after it fires.
        let g2 = RingGroup::new(store.take_due_group(3600)).unwrap();
        assert_eq!(g2.len(), 1);
        assert_eq!(g2.subtitle(Lang::En), "Timer: future1");
        assert_eq!(store.next_trigger_unix(), Some(future2.due_unix));
        assert_eq!(RingGroup::new(Vec::new()), None);

        // Grouping one timer + one clock alarm (same due time).
        let mut mixed = AlarmStore::load(tmp_path("mixed"));
        mixed.add_timer(5, 100, "5 с".into());
        mixed.push(AlarmKind::Alarm, 105, "07:30".into());
        let g = RingGroup::new(mixed.take_due_group(105)).unwrap();
        assert_eq!(g.len(), 2);
        assert_eq!(g.first().kind, AlarmKind::Timer);
        assert_eq!(g.subtitle(Lang::Ru), "Таймер: 5 с · сработало: 2");
        assert_eq!(mixed.next_trigger_unix(), None);
        let _ = std::fs::remove_dir_all(path.parent().unwrap().parent().unwrap());
        let _ = std::fs::remove_dir_all(tmp_path("mixed").parent().unwrap().parent().unwrap());
    }

    // ---- Signal stop logic ----

    #[test]
    fn beep_loop_completes_normally_and_stops_between_beeps() {
        let stop = SignalStop::new();
        let mut count = 0usize;
        assert_eq!(run_beep_loop(&stop, 3, Duration::from_millis(1), &mut || count += 1), 3);
        assert_eq!(count, 3);

        // Stop requested during the 2nd beep: no 3rd beep.
        let stop = SignalStop::new();
        let mut count = 0usize;
        let played = run_beep_loop(&stop, 4, Duration::from_millis(1), &mut || {
            count += 1;
            if count == 2 {
                stop.request();
            }
        });
        assert_eq!(played, 2);
        assert_eq!(count, 2);

        // Already stopped: nothing plays.
        let mut calls = 0usize;
        assert_eq!(run_beep_loop(&stop, 4, Duration::from_millis(1), &mut || calls += 1), 0);
        assert_eq!(calls, 0);
    }

    #[test]
    fn signal_stop_wakes_a_waiting_beep_thread_promptly() {
        let stop = SignalStop::new();
        let stop_thr = stop.clone();
        let played = Arc::new(AtomicUsize::new(0));
        let played_thr = played.clone();
        let (tx, rx) = mpsc::channel::<usize>();
        let handle = std::thread::spawn(move || {
            let mut beep = || {
                played_thr.fetch_add(1, Ordering::SeqCst);
            };
            // 30 s gap: without condvar wakeup the thread would stay alive.
            let n = run_beep_loop(&stop_thr, 4, Duration::from_secs(30), &mut beep);
            let _ = tx.send(n);
        });
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while played.load(Ordering::SeqCst) == 0 && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(played.load(Ordering::SeqCst), 1, "first beep started");
        let t0 = std::time::Instant::now();
        stop.request();
        let n = rx.recv_timeout(Duration::from_secs(2)).expect("beep loop must wake on stop");
        let elapsed = t0.elapsed();
        handle.join().unwrap();
        assert_eq!(n, 1, "no further beeps after stop");
        assert!(elapsed < Duration::from_millis(500), "stop must be prompt, took {elapsed:?}");
    }

    #[test]
    fn signal_handle_start_stop_is_idempotent_and_quick() {
        // Exercises the real handle wiring: start, stop immediately, stop again.
        let mut sig = SignalHandle::start(4, Duration::from_secs(30));
        let t0 = std::time::Instant::now();
        sig.stop();
        assert!(sig.is_finished());
        assert!(t0.elapsed() < Duration::from_secs(1), "handle stop must not wait for the 30 s gap");
        sig.stop(); // idempotent
        drop(sig);
    }

    #[test]
    fn corrupt_file_is_backed_up_and_ignored_safely() {
        let path = tmp_path("corrupt");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, b"not json").unwrap();
        let store = AlarmStore::load(path.clone());
        assert_eq!(store.count(), 0);
        assert!(!path.exists(), "corrupt alarms.json moved aside");
        let bad = path.with_extension("json.bad");
        assert!(bad.is_file(), "corrupt backup kept for diagnostics");
        assert_eq!(std::fs::read(&bad).unwrap(), b"not json");
        let _ = std::fs::remove_dir_all(path.parent().unwrap().parent().unwrap());
    }

    #[test]
    fn overflow_keeps_the_nearest_alarm_and_drops_the_farthest() {
        let path = tmp_path("overflow");
        let mut store = AlarmStore::load(path.clone());
        for i in 1..=(MAX_ALARMS as u64) {
            store.add_timer(i * 60, 0, format!("t{i}"));
        }
        assert_eq!(store.count(), MAX_ALARMS);
        assert_eq!(store.list()[0].due_unix, 60, "nearest kept");
        let added = store.add_timer(5, 0, "urgent".into());
        assert_eq!(store.count(), MAX_ALARMS);
        assert_eq!(store.list()[0].due_unix, 5, "new nearest alarm kept");
        assert!(store.list().iter().any(|a| a.id == added.id && a.label == "urgent"));
        assert!(!store.list().iter().any(|a| a.due_unix == (MAX_ALARMS as u64) * 60), "farthest old alarm dropped");
        assert!(store.list().iter().any(|a| a.due_unix == 60), "previous nearest still present");
        let _ = std::fs::remove_dir_all(path.parent().unwrap().parent().unwrap());
    }
}
