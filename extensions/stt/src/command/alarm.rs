//! Persistent one-shot timers and clock alarms (`<data_dir>/stt/alarms.json`).
//! Alarms survive STT/host restarts and Windows restarts (they are loaded when
//! STT next starts, e.g. via DualSense Mouse autostart with STT enabled).
//! Firing is one-shot: an alarm is removed from the file once it fires.

use serde::{Deserialize, Serialize};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};
use windows_sys::Win32::System::SystemInformation::GetLocalTime;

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
        let mut st = std::mem::zeroed();
        GetLocalTime(&mut st);
        (st.wHour as u32) * 3600 + (st.wMinute as u32) * 60 + (st.wSecond as u32)
    }
}

/// Next occurrence of local `hour:minute` as a Unix timestamp. If the time is
/// now or already passed today, it is scheduled for tomorrow. DST shifts are
/// not modelled; the stored due timestamp fires at the planned UTC instant.
pub fn due_for_clock(hour: u8, minute: u8, now_unix: u64, now_local_secs: u32) -> u64 {
    let target = (hour as u32) * 3600 + (minute as u32) * 60;
    if target > now_local_secs {
        now_unix + (target - now_local_secs) as u64
    } else {
        now_unix + (86_400u32 - now_local_secs + target) as u64
    }
}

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

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn list(&self) -> &[Alarm] {
        &self.alarms
    }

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

    pub fn add_clock(&mut self, hour: u8, minute: u8, now_unix: u64, now_local_secs: u32, label: String) -> Alarm {
        let due = due_for_clock(hour, minute, now_unix, now_local_secs);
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

    /// Remove and return the earliest due alarm (one per call so multiple due
    /// alarms fire one after another without losing any).
    pub fn take_next_due(&mut self, now_unix: u64) -> Option<Alarm> {
        let idx = self
            .alarms
            .iter()
            .enumerate()
            .filter(|(_, a)| a.due_unix <= now_unix)
            .min_by_key(|(i, a)| (a.due_unix, *i))
            .map(|(i, _)| i)?;
        let alarm = self.alarms.remove(idx);
        self.save();
        Some(alarm)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp_path(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("dsm_stt_alarm_{tag}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir.join("stt").join("alarms.json")
    }

    #[test]
    fn clock_due_today_or_tomorrow() {
        // 08:00 local, 1_000_000 unix.
        assert_eq!(due_for_clock(7, 30, 1_000_000, 8 * 3600), 1_000_000 + 86_400 - 1800);
        assert_eq!(due_for_clock(9, 15, 1_000_000, 8 * 3600), 1_000_000 + 4500);
        // Exactly now → tomorrow (avoids an instant double-fire loop).
        assert_eq!(due_for_clock(8, 0, 1_000_000, 8 * 3600), 1_000_000 + 86_400);
    }

    #[test]
    fn store_persists_adds_cancels_and_fires_one_shot() {
        let path = tmp_path("persist");
        let mut store = AlarmStore::load(path.clone());
        assert_eq!(store.count(), 0);
        let a = store.add_timer(600, 1000, "10 мин".into());
        assert_eq!(a.due_unix, 1600);
        let b = store.add_clock(7, 30, 1000, 8 * 3600, "07:30".into());
        assert_eq!(b.due_unix, 1000 + 86_400 - 1800);
        assert!(path.is_file(), "alarms.json written");
        // Reload from disk.
        let mut store2 = AlarmStore::load(path.clone());
        assert_eq!(store2.count(), 2);
        assert_eq!(store2.list()[0].id, a.id);
        assert!(store2.take_next_due(1599).is_none());
        let fired = store2.take_next_due(1600).expect("timer due");
        assert_eq!(fired.kind, AlarmKind::Timer);
        assert!(store2.take_next_due(1600).is_none(), "one-shot alarm removed");
        // Reload confirms removal persisted.
        let mut store3 = AlarmStore::load(path.clone());
        assert_eq!(store3.count(), 1);
        assert_eq!(store3.cancel_kind(AlarmKind::Alarm), 1);
        assert_eq!(store3.count(), 0);
        let root = path.parent().unwrap().parent().unwrap().to_path_buf();
        assert_eq!(AlarmStore::load(path).count(), 0);
        let _ = std::fs::remove_dir_all(root);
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
