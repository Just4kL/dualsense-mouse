//! Privacy-safe report model. Every field that reaches a GitHub issue goes
//! through an allow-list and the sanitizer in `sanitize.rs`.

use crate::sanitize::{sanitize_code, sanitize_snapshot_value, sanitize_text};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const REPORT_SCHEMA: u32 = 1;
pub const MAX_EVENTS: usize = 12;

/// Five-level bug scale used by QA and reports.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    Low,
    Average,
    Moderate,
    Severe,
    Critical,
}

impl Severity {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Average => "average",
            Self::Moderate => "moderate",
            Self::Severe => "severe",
            Self::Critical => "critical",
        }
    }

    /// 1..5 numeric score used in QA reports.
    pub fn score(self) -> u8 {
        match self {
            Self::Low => 1,
            Self::Average => 2,
            Self::Moderate => 3,
            Self::Severe => 4,
            Self::Critical => 5,
        }
    }

    /// Critical means "need patch immediately" (cursor/input blocked or a
    /// process hang that prevents using the PC).
    pub fn needs_immediate_patch(self) -> bool {
        matches!(self, Self::Critical)
    }

    pub fn label_ru(self) -> &'static str {
        match self {
            Self::Low => "низкая",
            Self::Average => "средняя",
            Self::Moderate => "умеренная",
            Self::Severe => "серьёзная",
            Self::Critical => "критическая (need patch immediately)",
        }
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ReportKind {
    Crash,
    Hang,
    Error,
}

impl ReportKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Crash => "crash",
            Self::Hang => "hang",
            Self::Error => "error",
        }
    }
}

/// Strict allow-list of snapshot keys. Anything else a module tries to put in
/// a snapshot is dropped before the report is serialized or uploaded.
pub const ALLOWED_SNAPSHOT_KEYS: &[&str] = &[
    "active_extension",
    "backend",
    "battery_percent",
    "battery_state",
    "capture_granted",
    "connected",
    "editable",
    "extension_status",
    "full_mode",
    "has_state",
    "heartbeat_age_ms",
    "input_allowed",
    "input_enabled",
    "last_stage",
    "layout",
    "memory_private_mb",
    "memory_working_set_mb",
    "mode",
    "overlay_visible",
    "panic_count",
    "pending_reports",
    "probe_source",
    "profile_kind",
    "queue_len",
    "stroke_active",
    "thread",
    "transport",
    "update_phase",
    "uptime_secs",
    "watchdog_state",
];

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Snapshot {
    #[serde(flatten)]
    pub fields: BTreeMap<String, String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Event {
    pub code: String,
    pub detail: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Report {
    pub schema: u32,
    pub kind: ReportKind,
    pub severity: Severity,
    pub module: String,
    pub module_version: String,
    pub app_version: String,
    /// UTC timestamp `YYYY-MM-DDTHH:MM:SSZ`.
    pub created_utc: String,
    pub title: String,
    pub description: String,
    pub snapshot: Snapshot,
    #[serde(default)]
    pub events: Vec<Event>,
}

/// Context continuously kept in the crash-safe slot. It contains no raw log
/// text, no window titles, no paths, no input contents and no tokens.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Context {
    pub app_version: String,
    pub module: String,
    pub module_version: String,
    pub snapshot: Snapshot,
    #[serde(default)]
    pub events: Vec<Event>,
}

impl Default for Context {
    fn default() -> Self {
        Self {
            app_version: "unknown".into(),
            module: "app".into(),
            module_version: "unknown".into(),
            snapshot: Snapshot::default(),
            events: Vec::new(),
        }
    }
}

fn sanitize_module(s: &str) -> String {
    let cleaned: String = s
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_' || *c == '.')
        .take(40)
        .collect();
    if cleaned.is_empty() {
        "unknown".into()
    } else {
        cleaned
    }
}

fn sanitize_version(s: &str) -> String {
    let cleaned: String = s
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '.' || *c == '-' || *c == '+')
        .take(48)
        .collect();
    if cleaned.is_empty() {
        "unknown".into()
    } else {
        cleaned
    }
}

/// Build a report with all fields sanitized and snapshot keys allow-listed.
pub fn make_report(
    kind: ReportKind,
    severity: Severity,
    module: &str,
    module_version: &str,
    app_version: &str,
    title: &str,
    description: &str,
    snapshot_fields: &BTreeMap<String, String>,
    events: &[Event],
) -> Report {
    let mut snapshot = Snapshot::default();
    for (k, v) in snapshot_fields {
        if !ALLOWED_SNAPSHOT_KEYS.contains(&k.as_str()) {
            continue;
        }
        snapshot
            .fields
            .insert(k.clone(), sanitize_snapshot_value(k, v));
    }
    let mut clean_events: Vec<Event> = Vec::new();
    for e in events.iter().rev().take(MAX_EVENTS).rev() {
        clean_events.push(Event {
            code: sanitize_code(&e.code),
            detail: sanitize_text(&e.detail, 160),
        });
    }
    Report {
        schema: REPORT_SCHEMA,
        kind,
        severity,
        module: sanitize_module(module),
        module_version: sanitize_version(module_version),
        app_version: sanitize_version(app_version),
        created_utc: crate::sanitize::now_utc(),
        title: sanitize_text(title, 120),
        description: sanitize_text(description, 600),
        snapshot,
        events: clean_events,
    }
}

/// Sanitize already-constructed context parts (used by crash hooks).
pub fn sanitize_context(ctx: &Context) -> Context {
    let mut snapshot = Snapshot::default();
    for (k, v) in &ctx.snapshot.fields {
        if ALLOWED_SNAPSHOT_KEYS.contains(&k.as_str()) {
            snapshot
                .fields
                .insert(k.clone(), sanitize_snapshot_value(k, v));
        }
    }
    let mut events: Vec<Event> = ctx
        .events
        .iter()
        .rev()
        .take(MAX_EVENTS)
        .rev()
        .map(|e| Event {
            code: sanitize_code(&e.code),
            detail: sanitize_text(&e.detail, 160),
        })
        .collect();
    events.truncate(MAX_EVENTS);
    Context {
        app_version: sanitize_version(&ctx.app_version),
        module: sanitize_module(&ctx.module),
        module_version: sanitize_version(&ctx.module_version),
        snapshot,
        events,
    }
}

/// Convert a crash-slot context into a full report.
pub fn report_from_context(
    ctx: &Context,
    kind: ReportKind,
    severity: Severity,
    title: &str,
    description: &str,
) -> Report {
    let ctx = sanitize_context(ctx);
    let mut report = make_report(
        kind,
        severity,
        &ctx.module,
        &ctx.module_version,
        &ctx.app_version,
        title,
        description,
        &ctx.snapshot.fields,
        &ctx.events,
    );
    // Keep the context timestamp at crash time; make_report uses "now", which
    // is correct for panic/error paths and for raw crash ingestion on restart.
    report.created_utc = crate::sanitize::now_utc();
    report
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn severity_has_five_levels_and_critical_requires_immediate_patch() {
        let all = [
            Severity::Low,
            Severity::Average,
            Severity::Moderate,
            Severity::Severe,
            Severity::Critical,
        ];
        let scores: Vec<u8> = all.iter().map(|s| s.score()).collect();
        assert_eq!(scores, vec![1, 2, 3, 4, 5]);
        for s in all {
            assert_eq!(s.needs_immediate_patch(), s == Severity::Critical);
        }
    }

    #[test]
    fn snapshot_allow_list_drops_unknown_and_sensitive_fields() {
        let mut fields = BTreeMap::new();
        fields.insert("mode".into(), "normal".into());
        fields.insert("typed_text".into(), "secret password".into());
        fields.insert("window_title".into(), "Bank - personal".into());
        fields.insert("user_path".into(), r"C:\Users\Alice\secret.txt".into());
        fields.insert("battery_percent".into(), "85".into());
        let r = make_report(
            ReportKind::Error,
            Severity::Moderate,
            "app",
            "0.2.0-alpha.5",
            "0.2.0-alpha.5",
            "Test",
            "Description",
            &fields,
            &[],
        );
        assert_eq!(r.snapshot.fields.len(), 2);
        assert_eq!(r.snapshot.fields.get("mode").map(String::as_str), Some("normal"));
        assert_eq!(r.snapshot.fields.get("battery_percent").map(String::as_str), Some("85"));
        assert!(!r.snapshot.fields.contains_key("typed_text"));
        assert!(!r.snapshot.fields.contains_key("window_title"));
        let json = serde_json::to_string(&r).unwrap();
        assert!(!json.contains("secret"));
        assert!(!json.contains("Alice"));
    }
}
