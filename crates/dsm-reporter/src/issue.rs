//! GitHub Issues submission: renders a compact Markdown issue, deduplicates
//! repeated crashes/hangs and drains the local queue only when a token is set.
//! The token is never stored in reports, logs or issue text.

use crate::http::post_json;
use crate::model::{Report, ReportKind, Severity};
use crate::queue::{enqueue_report, pending_count, pending_files, reports_root, sent_log_path, state_path};
use crate::sanitize::{now_utc, sanitize_text, unix_now};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

pub const DEFAULT_REPO: &str = "Just4kL/dualsense-mouse";
pub const DEFAULT_RATE_LIMIT_SECS: u64 = 24 * 60 * 60;

#[derive(Clone, Debug)]
pub struct GitHubConfig {
    pub repo: String,
    pub token: Option<String>,
    pub endpoint_override: Option<String>,
    pub allow_insecure_loopback: bool,
    pub rate_limit_secs: u64,
}

impl GitHubConfig {
    pub fn for_process(data_dir: &Path, dev_hooks: bool) -> Self {
        let token = load_token(data_dir);
        let endpoint_override = if dev_hooks {
            std::env::var("DSM_REPORTER_ENDPOINT")
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
        } else {
            None
        };
        Self {
            repo: DEFAULT_REPO.to_string(),
            token,
            endpoint_override,
            allow_insecure_loopback: dev_hooks,
            rate_limit_secs: DEFAULT_RATE_LIMIT_SECS,
        }
    }

    pub fn endpoint(&self) -> String {
        match &self.endpoint_override {
            Some(url) => url.clone(),
            None => format!("https://api.github.com/repos/{}/issues", self.repo),
        }
    }
}

/// Token sources (never committed): env `DSM_REPORTER_TOKEN` /
/// `DSM_GITHUB_ISSUE_TOKEN`, then `<data_dir>\reporter-token.txt`.
pub fn load_token(data_dir: &Path) -> Option<String> {
    for key in ["DSM_REPORTER_TOKEN", "DSM_GITHUB_ISSUE_TOKEN"] {
        if let Ok(v) = std::env::var(key) {
            let v = v.trim().to_string();
            if valid_token(&v) {
                return Some(v);
            }
        }
    }
    let path = data_dir.join("reporter-token.txt");
    let text = fs::read_to_string(path).ok()?;
    let v = text.trim().to_string();
    if valid_token(&v) { Some(v) } else { None }
}

fn valid_token(token: &str) -> bool {
    !token.is_empty()
        && token.len() <= 512
        && token.bytes().all(|b| b >= 0x21 && b < 0x7f)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CreatedIssue {
    pub number: Option<u64>,
    pub html_url: String,
}

fn short_date(created_utc: &str) -> &str {
    if created_utc.len() >= 10 {
        &created_utc[..10]
    } else {
        created_utc
    }
}

/// Issue title carries kind, severity, module, version, date and the short
/// module-provided problem description.
pub fn issue_title(r: &Report) -> String {
    let mut short: String = r.title.chars().take(80).collect();
    if short.is_empty() {
        short = "problem".into();
    }
    format!(
        "[auto-report][{}] {} {} {} — {}: {}",
        r.severity.as_str(),
        r.module,
        r.module_version,
        short_date(&r.created_utc),
        r.kind.as_str(),
        short
    )
}

fn clean_cell(s: &str) -> String {
    s.replace('|', "/").replace('`', "'").replace(['\r', '\n'], " ")
}

/// Markdown body for one GitHub issue.
pub fn issue_body(r: &Report) -> String {
    let mut out = String::new();
    out.push_str("## Автоматический отчёт об ошибке\n\n");
    out.push_str(&format!("- **Модуль:** `{}` (версия `{}`)\n", r.module, r.module_version));
    out.push_str(&format!("- **Версия приложения:** `{}`\n", r.app_version));
    out.push_str(&format!("- **Тип события:** `{}`\n", r.kind.as_str()));
    out.push_str(&format!(
        "- **Важность:** `{}` ({}/5, {})\n",
        r.severity.as_str(),
        r.severity.score(),
        r.severity.label_ru()
    ));
    out.push_str(&format!("- **Дата (UTC):** `{}`\n", r.created_utc));
    out.push_str(&format!("- **Описание проблемы:** {}\n\n", r.description));
    out.push_str("### Последний слепок перед событием\n\n");
    if r.snapshot.fields.is_empty() {
        out.push_str("_Слепок пуст._\n\n");
    } else {
        out.push_str("| Поле | Значение |\n| --- | --- |\n");
        for (k, v) in &r.snapshot.fields {
            out.push_str(&format!("| `{}` | {} |\n", clean_cell(k), clean_cell(v)));
        }
        out.push('\n');
    }
    if !r.events.is_empty() {
        out.push_str("### Последние события\n\n");
        for e in &r.events {
            out.push_str(&format!("- `{}` — {}\n", clean_cell(&e.code), clean_cell(&e.detail)));
        }
        out.push('\n');
    }
    out.push_str("---\n");
    out.push_str("Отчёт сформирован локальным модулем `dsm-reporter`. ");
    out.push_str("Передаются только версия, тип события, описание от модуля и ограниченный слепок состояния; ");
    out.push_str("пути, имена пользователей, текст ввода, окна, буфер обмена и токены не собираются.\n");
    out
}

/// POST one issue to GitHub. Errors never include the Authorization header.
pub fn post_issue(cfg: &GitHubConfig, r: &Report) -> Result<CreatedIssue, String> {
    let token = cfg
        .token
        .as_deref()
        .filter(|t| valid_token(t))
        .ok_or_else(|| "токен отправки отчётов не настроен".to_string())?;
    let title = sanitize_text(&issue_title(r), 240);
    let body = issue_body(r);
    let payload = serde_json::json!({ "title": title, "body": body });
    let bytes = serde_json::to_vec(&payload).map_err(|e| format!("issue json: {e}"))?;
    let headers = format!(
        "Accept: application/vnd.github+json\r\nAuthorization: Bearer {token}\r\nUser-Agent: DualSenseMouse-Reporter/0.1\r\nX-GitHub-Api-Version: 2022-11-28\r\nContent-Type: application/json\r\n"
    );
    let (status, resp) = post_json(
        &cfg.endpoint(),
        &headers,
        &bytes,
        cfg.allow_insecure_loopback,
    )?;
    if status != 200 && status != 201 {
        let msg = sanitize_text(&String::from_utf8_lossy(&resp), 180);
        return Err(format!("GitHub API HTTP {status}: {msg}"));
    }
    let value: serde_json::Value = serde_json::from_slice(&resp).unwrap_or_default();
    let html_url = value
        .get("html_url")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
        .filter(|s| s.starts_with("https://") || s.starts_with("http://127.0.0.1"))
        .unwrap_or_default();
    if html_url.is_empty() {
        return Err("GitHub API вернул ответ без html_url".into());
    }
    Ok(CreatedIssue {
        number: value.get("number").and_then(|v| v.as_u64()),
        html_url,
    })
}

fn fingerprint(r: &Report) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let feed = |h: &mut u64, s: &str| {
        for &b in s.as_bytes() {
            *h ^= b as u64;
            *h = h.wrapping_mul(0x0000_0100_0000_01b3);
        }
        *h ^= 0xff;
        *h = h.wrapping_mul(0x0000_0100_0000_01b3);
    };
    feed(&mut h, r.kind.as_str());
    feed(&mut h, &r.module);
    feed(&mut h, &r.module_version);
    feed(&mut h, &r.title);
    feed(&mut h, &r.description);
    format!("{h:016x}")
}

#[derive(Default, Serialize, Deserialize)]
struct SendState {
    #[serde(default)]
    sent: BTreeMap<String, u64>,
}

fn load_state(data_dir: &Path) -> SendState {
    fs::read(state_path(data_dir))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

fn save_state(data_dir: &Path, state: &SendState) {
    let root = reports_root(data_dir);
    if fs::create_dir_all(&root).is_err() {
        return;
    }
    let Ok(bytes) = serde_json::to_vec(state) else { return };
    let tmp = root.join(format!(".state-{}.tmp", std::process::id()));
    if fs::write(&tmp, bytes).is_ok() {
        let _ = fs::rename(&tmp, state_path(data_dir));
    } else {
        let _ = fs::remove_file(&tmp);
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SendSummary {
    pub sent: u32,
    pub duplicates: u32,
    pub failed: u32,
    pub pending: usize,
    pub last_issue_url: Option<String>,
    pub last_error: Option<String>,
}

/// Drain up to `max_per_run` pending reports. With no token the queue is kept
/// intact and `last_error` explains why; network errors also stop the pass.
pub fn process_pending_once(data_dir: &Path, cfg: &GitHubConfig, max_per_run: u32) -> SendSummary {
    let _ = crate::context::ingest_raw_reports(data_dir);
    let mut summary = SendSummary {
        pending: pending_count(data_dir),
        ..SendSummary::default()
    };
    let now = unix_now();
    let mut state = load_state(data_dir);
    state
        .sent
        .retain(|_, t| now.saturating_sub(*t) <= 7 * 24 * 60 * 60);
    for file in pending_files(data_dir) {
        if summary.sent >= max_per_run {
            break;
        }
        let name = file
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default();
        if name.starts_with("crash-raw-") {
            // Raw crash envelope that could not be converted; leave for diagnostics.
            continue;
        }
        let report: Report = match fs::read(&file)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
        {
            Some(r) => r,
            None => {
                let bad = file.with_extension("json.bad");
                let _ = fs::rename(&file, &bad);
                summary.failed += 1;
                summary.last_error = Some("повреждённый файл отчёта перемещён в .bad".into());
                continue;
            }
        };
        if report.schema != crate::model::REPORT_SCHEMA {
            let bad = file.with_extension(format!("schema{}.bad", report.schema));
            let _ = fs::rename(&file, &bad);
            summary.failed += 1;
            summary.last_error = Some("отчёт неизвестной схемы перемещён в .bad".into());
            continue;
        }
        let fp = fingerprint(&report);
        if let Some(t) = state.sent.get(&fp) {
            if now.saturating_sub(*t) < cfg.rate_limit_secs {
                let _ = fs::remove_file(&file);
                summary.duplicates += 1;
                continue;
            }
        }
        if cfg.token.is_none() {
            summary.last_error = Some(
                "токен отправки не настроен (reporter-token.txt или DSM_REPORTER_TOKEN); отчёт остаётся в очереди".into(),
            );
            break;
        }
        match post_issue(cfg, &report) {
            Ok(issue) => {
                let _ = fs::remove_file(&file);
                state.sent.insert(fp, now);
                let line = serde_json::json!({
                    "at_utc": now_utc(),
                    "module": report.module,
                    "module_version": report.module_version,
                    "kind": report.kind.as_str(),
                    "severity": report.severity.as_str(),
                    "title": report.title,
                    "created_utc": report.created_utc,
                    "url": issue.html_url,
                });
                if let Some(parent) = sent_log_path(data_dir).parent() {
                    let _ = fs::create_dir_all(parent);
                }
                if let Ok(mut f) = fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(sent_log_path(data_dir))
                {
                    let _ = writeln!(f, "{}", line);
                }
                summary.sent += 1;
                summary.last_issue_url = Some(issue.html_url);
                summary.last_error = None;
            }
            Err(e) => {
                summary.failed += 1;
                summary.last_error = Some(sanitize_text(&e, 240));
                break;
            }
        }
    }
    save_state(data_dir, &state);
    summary.pending = pending_count(data_dir);
    summary
}

/// Queue a report built by a module, keeping the queue path private to the
/// caller. Convenience wrapper used by extension/module code.
pub fn queue_report(data_dir: &Path, report: &Report) -> Result<PathBuf, String> {
    enqueue_report(data_dir, report)
}

/// True if `kind`/`severity` describe an event that must become an issue even
/// if the module only calls the error hook (documentation helper for UI).
pub fn is_critical_event(kind: ReportKind, severity: Severity) -> bool {
    severity.needs_immediate_patch() || matches!(kind, ReportKind::Crash | ReportKind::Hang)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{make_report, Event};
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::mpsc;
    use std::thread;
    use std::time::Duration;

    fn temp_data(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("dsm_reporter_{tag}_{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    fn mock_server() -> (String, mpsc::Receiver<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
                let mut buf = Vec::new();
                let mut tmp = [0u8; 4096];
                let mut header_end = None;
                let mut content_len = 0usize;
                loop {
                    match stream.read(&mut tmp) {
                        Ok(0) => break,
                        Ok(n) => {
                            buf.extend_from_slice(&tmp[..n]);
                            if header_end.is_none() {
                                if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                                    header_end = Some(pos + 4);
                                    let head = String::from_utf8_lossy(&buf[..pos]).to_ascii_lowercase();
                                    for line in head.lines() {
                                        if let Some(v) = line.strip_prefix("content-length:") {
                                            content_len = v.trim().parse().unwrap_or(0);
                                        }
                                    }
                                }
                            }
                            if let Some(end) = header_end {
                                if buf.len() >= end + content_len {
                                    break;
                                }
                            }
                        }
                        Err(_) => break,
                    }
                }
                let _ = tx.send(String::from_utf8_lossy(&buf).to_string());
                let body = r#"{"html_url":"http://127.0.0.1/mock/issues/1","number":1}"#;
                let resp = format!(
                    "HTTP/1.1 201 Created\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = stream.write_all(resp.as_bytes());
                let _ = stream.flush();
            }
        });
        (format!("http://127.0.0.1:{port}/repos/test/issues"), rx)
    }

    #[test]
    fn issue_title_and_body_include_date_version_module_and_description() {
        let mut fields = BTreeMap::new();
        fields.insert("mode".into(), "normal".into());
        fields.insert("battery_percent".into(), "80".into());
        let events = vec![Event {
            code: "engine.tick".into(),
            detail: "heartbeat 120 ms".into(),
        }];
        let r = make_report(
            ReportKind::Hang,
            Severity::Critical,
            "app",
            "0.2.0-alpha.5",
            "0.2.0-alpha.5",
            "Поток engine не отвечает",
            "Поток engine не подавал признаков жизни 12 с (C:\\Users\\Alice\\x.log)",
            &fields,
            &events,
        );
        let title = issue_title(&r);
        assert!(title.contains("[auto-report][critical]"), "{title}");
        assert!(title.contains("app 0.2.0-alpha.5"), "{title}");
        assert!(title.contains(&short_date(&r.created_utc)), "{title}");
        let body = issue_body(&r);
        assert!(body.contains("0.2.0-alpha.5"));
        assert!(body.contains("Поток engine не подавал признаков жизни"));
        assert!(body.contains("`mode`"));
        assert!(body.contains("<path>"));
        assert!(!body.contains("Alice"));
    }

    #[test]
    fn no_token_keeps_pending_and_reports_reason() {
        let data = temp_data("notoken");
        let r = make_report(
            ReportKind::Error,
            Severity::Moderate,
            "app",
            "0.2.0-alpha.5",
            "0.2.0-alpha.5",
            "test",
            "no token",
            &BTreeMap::new(),
            &[],
        );
        enqueue_report(&data, &r).unwrap();
        let mut cfg = GitHubConfig::for_process(&data, false);
        cfg.token = None;
        let s = process_pending_once(&data, &cfg, 5);
        assert_eq!(s.sent, 0);
        assert_eq!(s.pending, 1);
        assert!(s.last_error.unwrap_or_default().contains("токен"));
        let _ = fs::remove_dir_all(&data);
    }

    #[test]
    fn pending_report_is_posted_once_and_duplicate_is_suppressed() {
        let data = temp_data("post");
        let (url, rx) = mock_server();
        let cfg = GitHubConfig {
            repo: DEFAULT_REPO.into(),
            token: Some("test-token".into()),
            endpoint_override: Some(url),
            allow_insecure_loopback: true,
            rate_limit_secs: DEFAULT_RATE_LIMIT_SECS,
        };
        let r = make_report(
            ReportKind::Crash,
            Severity::Critical,
            "app",
            "0.2.0-alpha.5",
            "0.2.0-alpha.5",
            "Аварийное завершение",
            "panic: boom",
            &BTreeMap::new(),
            &[],
        );
        enqueue_report(&data, &r).unwrap();
        let s = process_pending_once(&data, &cfg, 5);
        assert_eq!(s.sent, 1, "{s:?}");
        assert_eq!(s.pending, 0);
        assert_eq!(s.failed, 0);
        let raw = rx.recv_timeout(Duration::from_secs(3)).expect("mock request");
        assert!(raw.starts_with("POST /repos/test/issues HTTP/1.1"), "{}", &raw[..raw.len().min(120)]);
        let lower = raw.to_ascii_lowercase();
        assert!(lower.contains("authorization: bearer test-token"));
        assert!(raw.contains("Аварийное завершение"));
        let body_start = raw.find("\r\n\r\n").unwrap() + 4;
        let payload: serde_json::Value = serde_json::from_str(&raw[body_start..]).unwrap();
        assert!(payload["title"].as_str().unwrap().contains("crash"));
        assert!(payload["body"].as_str().unwrap().contains("[auto-report]") == false);
        assert!(payload["body"].as_str().unwrap().contains("dsm-reporter"));

        // Same event again within 24h: suppressed locally, no second request.
        enqueue_report(&data, &r).unwrap();
        let s2 = process_pending_once(&data, &cfg, 5);
        assert_eq!(s2.sent, 0);
        assert_eq!(s2.duplicates, 1);
        assert_eq!(s2.pending, 0);
        assert!(fs::read_to_string(sent_log_path(&data)).unwrap().contains("mock/issues/1"));
        let _ = fs::remove_dir_all(&data);
    }
}
