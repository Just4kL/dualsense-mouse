//! Working-set measurement and trim. The heavy UI lives in the external
//! browser; this process keeps only small service threads. When the browser tab
//! closes (or the user asks from the tray) UI caches are unmapped, buffers are
//! shrunk, the log is flushed and the working set is trimmed with EmptyWorkingSet.

use crate::log;
use crate::state::{MemoryInfo, Shared};
use std::mem::size_of;
use windows_sys::Win32::System::ProcessStatus::{
    K32EmptyWorkingSet, K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS,
};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, SetProcessWorkingSetSize};

/// Current working set and private bytes of this process.
pub fn memory_info() -> MemoryInfo {
    let mut pmc: PROCESS_MEMORY_COUNTERS = unsafe { std::mem::zeroed() };
    pmc.cb = size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
    let ok = unsafe {
        K32GetProcessMemoryInfo(GetCurrentProcess(), &mut pmc, pmc.cb)
    };
    if ok != 0 {
        MemoryInfo {
            working_set: pmc.WorkingSetSize as u64,
            // PagefileUsage is the private commit charge of the process.
            private: pmc.PagefileUsage as u64,
        }
    } else {
        MemoryInfo::default()
    }
}

pub fn publish_memory(shared: &Shared) -> MemoryInfo {
    let info = memory_info();
    if let Ok(mut m) = shared.memory.lock() {
        *m = info;
    }
    info
}

fn empty_working_set() {
    unsafe {
        let _ = K32EmptyWorkingSet(GetCurrentProcess());
        let _ = SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX);
    }
}

/// Release UI caches and trim the working set. Returns (before, after).
pub fn trim(shared: &Shared, reason: &str) -> (MemoryInfo, MemoryInfo) {
    let before = publish_memory(shared);
    // 0.2.11: leaving/trimming the UI must release any active WASAPI stream.
    if let Ok(mut audio) = shared.audio.lock() {
        audio.stop();
    }
    crate::web::drop_ui_cache();
    // Reset the flag so auto-trim does not fire again until the UI is opened
    // (a new HTTP request) and goes idle again.
    shared
        .ui_cache_loaded
        .store(false, std::sync::atomic::Ordering::Relaxed);
    crate::log::flush();
    // Give the allocator a hint; memory stays available to the process for reuse
    // but no longer sits in the working set.
    empty_working_set();
    let after = publish_memory(shared);
    log::info(format!(
        "Память: {reason}; рабочий набор {:.1} -> {:.1} МБ, приватные байты {:.1} МБ (WorkingSet: {} -> {} байт)",
        before.working_set as f64 / 1_048_576.0,
        after.working_set as f64 / 1_048_576.0,
        after.private as f64 / 1_048_576.0,
        before.working_set,
        after.working_set,
    ));
    (before, after)
}

/// Called from the service loop: auto-trim a few seconds after the last UI tab
/// closes.
pub fn maybe_auto_trim(shared: &Shared) {
    if shared.ui_active() || !shared.ui_cache_loaded.load(std::sync::atomic::Ordering::Relaxed) {
        return;
    }
    let idle = shared
        .last_http_activity
        .lock()
        .ok()
        .and_then(|g| *g)
        .map(|t| t.elapsed() >= std::time::Duration::from_secs(4))
        .unwrap_or(false);
    if idle {
        trim(shared, "вкладка настроек закрыта — UI выгружен в трей");
    }
}

/// Small helper for tests/manual tooling: trim without shared state.
#[allow(dead_code)]
pub fn raw_working_set() -> u64 {
    memory_info().working_set
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_info_reports_current_process() {
        let info = memory_info();
        assert!(info.working_set > 0, "current process working set must be non-zero");
        assert!(info.private > 0, "current process private bytes must be non-zero");
    }
}
