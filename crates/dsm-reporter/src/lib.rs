//! Self-written error reporter shared by the host app and optional extensions.
//!
//! * Captures the last sanitized context snapshot continuously; panic and
//!   native crash handlers only dump that snapshot to a local pending file.
//! * A background sender (host only) drains the queue, deduplicates repeated
//!   events and creates GitHub issues on `Just4kL/dualsense-mouse` when a token
//!   is configured (`DSM_REPORTER_TOKEN` or `<data_dir>\reporter-token.txt`).
//! * No paths, user names, window titles, input text, clipboard data or tokens
//!   are ever placed in a report (strict snapshot allow-list + sanitizer).

pub mod context;
pub mod http;
pub mod issue;
pub mod model;
pub mod queue;
pub mod sanitize;

pub use issue::{
    issue_body, issue_title, load_token, post_issue, process_pending_once, GitHubConfig,
    SendSummary, DEFAULT_REPO,
};
pub use model::{
    make_report, Context, Event, Report, ReportKind, Severity, Snapshot, ALLOWED_SNAPSHOT_KEYS,
    REPORT_SCHEMA,
};
pub use queue::{enqueue_report, pending_count, pending_dir, pending_files, reports_root};
