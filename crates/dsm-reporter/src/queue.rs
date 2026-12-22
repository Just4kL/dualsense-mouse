//! Local pending-report queue under `<data_dir>\reports\pending`.
//! Files are plain JSON reports; the sender drains them when a token is set.

use crate::model::Report;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

const MAX_PENDING: usize = 64;
static SEQ: AtomicU64 = AtomicU64::new(0);

pub fn reports_root(data_dir: &Path) -> PathBuf {
    data_dir.join("reports")
}

pub fn pending_dir(data_dir: &Path) -> PathBuf {
    reports_root(data_dir).join("pending")
}

pub fn sent_log_path(data_dir: &Path) -> PathBuf {
    reports_root(data_dir).join("sent.jsonl")
}

pub fn state_path(data_dir: &Path) -> PathBuf {
    reports_root(data_dir).join("state.json")
}

fn safe_module(module: &str) -> String {
    let s: String = module
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .take(24)
        .collect();
    if s.is_empty() { "module".into() } else { s }
}

fn prune_pending(dir: &Path) {
    let Ok(rd) = fs::read_dir(dir) else { return };
    let mut files: Vec<(String, PathBuf)> = rd
        .flatten()
        .filter(|e| e.path().is_file())
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().to_string();
            Some((name, e.path()))
        })
        .collect();
    if files.len() < MAX_PENDING {
        return;
    }
    files.sort_by(|a, b| a.0.cmp(&b.0));
    let remove = files.len().saturating_sub(MAX_PENDING.saturating_sub(1));
    for (_, path) in files.into_iter().take(remove) {
        let _ = fs::remove_file(path);
    }
}

/// Queue one sanitized report. Never blocks on network and never fails loudly:
/// returns the pending file path on success.
pub fn enqueue_report(data_dir: &Path, report: &Report) -> Result<PathBuf, String> {
    let dir = pending_dir(data_dir);
    fs::create_dir_all(&dir).map_err(|e| format!("reports/pending: {e}"))?;
    prune_pending(&dir);
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    let name = format!(
        "{millis:013}-{}-{}-{seq}.json",
        safe_module(&report.module),
        std::process::id()
    );
    let path = dir.join(name);
    let tmp = dir.join(format!(".tmp-{}-{seq}", std::process::id()));
    let bytes = serde_json::to_vec(report).map_err(|e| format!("report json: {e}"))?;
    fs::write(&tmp, bytes).map_err(|e| format!("report write: {e}"))?;
    fs::rename(&tmp, &path).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        format!("report rename: {e}")
    })?;
    Ok(path)
}

/// All pending files sorted oldest-first.
pub fn pending_files(data_dir: &Path) -> Vec<PathBuf> {
    let dir = pending_dir(data_dir);
    let Ok(rd) = fs::read_dir(&dir) else { return Vec::new() };
    let mut files: Vec<(String, PathBuf)> = rd
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_file())
        .filter_map(|p| {
            let name = p.file_name()?.to_string_lossy().to_string();
            if name.starts_with('.') {
                None
            } else {
                Some((name, p))
            }
        })
        .collect();
    files.sort_by(|a, b| a.0.cmp(&b.0));
    files.into_iter().map(|(_, p)| p).collect()
}

pub fn pending_count(data_dir: &Path) -> usize {
    pending_files(data_dir).len()
}
