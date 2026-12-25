//! File logger with levels, rotation (keep 5 files) and a small in-memory ring
//! for the web UI journal. Never logs window titles, paths of foreign processes
//! or input contents; callers pass only sanitized messages.

use serde::Serialize;
use std::collections::VecDeque;
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

pub const RING_CAP: usize = 300;
const MAX_LOG_BYTES: u64 = 2 * 1024 * 1024;
const KEEP_FILES: usize = 5;

#[derive(Clone, Debug, Serialize)]
pub struct LogEntry {
    pub time: String,
    pub level: String,
    pub message: String,
}

struct Logger {
    file: Option<File>,
    dir: PathBuf,
    level: u8, // 0 error, 1 warn, 2 info, 3 debug
    stderr: bool,
    ring: VecDeque<LogEntry>,
    emits: u64,
}

static LOGGER: OnceLock<Mutex<Logger>> = OnceLock::new();

pub fn parse_level(s: &str) -> u8 {
    match s {
        "error" => 0,
        "warn" => 1,
        "info" => 2,
        "debug" => 3,
        _ => 2,
    }
}

fn level_name(level: u8) -> &'static str {
    match level {
        0 => "error",
        1 => "warn",
        2 => "info",
        _ => "debug",
    }
}

fn rotate_if_needed(dir: &Path, path: &Path) {
    let too_big = fs::metadata(path).map(|m| m.len() > MAX_LOG_BYTES).unwrap_or(false);
    if !too_big {
        return;
    }
    let _ = fs::remove_file(dir.join(format!("app.log.{KEEP_FILES}")));
    for i in (1..KEEP_FILES).rev() {
        let from = dir.join(format!("app.log.{i}"));
        let to = dir.join(format!("app.log.{}", i + 1));
        if from.exists() {
            let _ = fs::rename(&from, &to);
        }
    }
    let _ = fs::rename(path, dir.join("app.log.1"));
}

/// Initialise the logger in `dir` (creates the folder).
pub fn init(dir: &Path, stderr: bool) {
    let _ = fs::create_dir_all(dir);
    let path = dir.join("app.log");
    rotate_if_needed(dir, &path);
    let file = OpenOptions::new().create(true).append(true).open(&path).ok();
    let logger = Logger {
        file,
        dir: dir.to_path_buf(),
        level: 2,
        stderr,
        ring: VecDeque::with_capacity(RING_CAP),
        emits: 0,
    };
    let _ = LOGGER.set(Mutex::new(logger));
}

pub fn set_level_str(level: &str) {
    if let Some(l) = LOGGER.get() {
        if let Ok(mut g) = l.lock() {
            g.level = parse_level(level);
        }
    }
}

fn emit(level: u8, msg: &str) {
    let Some(lock) = LOGGER.get() else {
        if cfg!(debug_assertions) {
            eprintln!("[{}] {}", level_name(level), msg);
        }
        return;
    };
    let Ok(mut g) = lock.lock() else { return };
    if level > g.level {
        return;
    }
    let time = crate::win::now_hms();
    let line = format!("[{time}] {:<5} {msg}", level_name(level).to_ascii_uppercase());
    let entry = LogEntry {
        time,
        level: level_name(level).to_string(),
        message: msg.to_string(),
    };
    if g.ring.len() >= RING_CAP {
        g.ring.pop_front();
    }
    g.ring.push_back(entry);
    if g.file.is_none() {
        let path = g.dir.join("app.log");
        rotate_if_needed(&g.dir, &path);
        g.file = OpenOptions::new().create(true).append(true).open(&path).ok();
    }
    if let Some(f) = g.file.as_mut() {
        let _ = writeln!(f, "{line}");
        let _ = f.flush();
    }
    g.emits = g.emits.wrapping_add(1);
    // Long-running tray instances must rotate app.log while it is open, not
    // only on the next startup. Check every 256 records (cheap stat call).
    if g.emits % 256 == 0 {
        let path = g.dir.join("app.log");
        if fs::metadata(&path).map(|m| m.len() > MAX_LOG_BYTES).unwrap_or(false) {
            g.file.take(); // close before rename on Windows
            rotate_if_needed(&g.dir, &path);
            g.file = OpenOptions::new().create(true).append(true).open(&path).ok();
        }
    }
    if g.stderr {
        eprintln!("{line}");
    }
}

pub fn error(msg: impl AsRef<str>) {
    emit(0, msg.as_ref());
}

pub fn warn(msg: impl AsRef<str>) {
    emit(1, msg.as_ref());
}

pub fn info(msg: impl AsRef<str>) {
    emit(2, msg.as_ref());
}

pub fn debug(msg: impl AsRef<str>) {
    emit(3, msg.as_ref());
}

pub fn entries(limit: usize) -> Vec<LogEntry> {
    let Some(lock) = LOGGER.get() else {
        return Vec::new();
    };
    let Ok(g) = lock.lock() else {
        return Vec::new();
    };
    let skip = g.ring.len().saturating_sub(limit);
    g.ring.iter().skip(skip).cloned().collect()
}

/// Flush buffered log entries (best effort; used before memory trim).
pub fn flush() {
    if let Some(lock) = LOGGER.get() {
        if let Ok(mut g) = lock.lock() {
            if let Some(f) = g.file.as_mut() {
                let _ = f.flush();
            }
            g.ring.shrink_to_fit();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn level_filter_and_ring() {
        let d = std::env::temp_dir().join(format!("dsm_log_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        init(&d, false);
        set_level_str("warn");
        error("e1");
        warn("w1");
        info("i1-hidden");
        let e = entries(10);
        assert!(e.iter().any(|x| x.message == "e1"));
        assert!(e.iter().any(|x| x.message == "w1"));
        assert!(!e.iter().any(|x| x.message == "i1-hidden"));
        let text = fs::read_to_string(d.join("app.log")).unwrap();
        assert!(text.contains("e1") && !text.contains("i1-hidden"));
        let _ = fs::remove_dir_all(&d);
    }
}
