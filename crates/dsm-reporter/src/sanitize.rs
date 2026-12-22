//! Strict text sanitization for auto-reports: strips control characters,
//! replaces absolute paths / e-mails / long token-like strings and truncates.

use std::time::{SystemTime, UNIX_EPOCH};

fn is_path_delimiter(c: char) -> bool {
    c.is_whitespace()
        || matches!(
            c,
            '"' | '\'' | '<' | '>' | '|' | ',' | ';' | ')' | ']' | '}' | '(' | '['
        )
}

fn redact_paths(chars: &[char]) -> String {
    let mut out = String::with_capacity(chars.len());
    let mut i = 0usize;
    while i < chars.len() {
        // \\?\C:\... or \\.\...
        let verbatim = i + 4 <= chars.len()
            && chars[i] == '\\'
            && chars[i + 1] == '\\'
            && (chars[i + 2] == '?' || chars[i + 2] == '.')
            && chars[i + 3] == '\\';
        // C:\... or C:/...
        let drive = i + 2 < chars.len()
            && chars[i].is_ascii_alphabetic()
            && chars[i + 1] == ':'
            && (chars[i + 2] == '\\' || chars[i + 2] == '/');
        if verbatim || drive {
            i += if verbatim { 4 } else { 3 };
            while i < chars.len() && !is_path_delimiter(chars[i]) {
                i += 1;
            }
            out.push_str("<path>");
            continue;
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

fn redact_emails(chars: &[char]) -> String {
    let mut out = String::with_capacity(chars.len());
    let mut i = 0usize;
    while i < chars.len() {
        let prev_ok = i == 0
            || chars[i - 1].is_whitespace()
            || matches!(chars[i - 1], '<' | '(' | '[' | '"' | '\'');
        if prev_ok && (chars[i].is_ascii_alphanumeric() || matches!(chars[i], '.' | '_' | '%' | '+' | '-')) {
            let start = i;
            while i < chars.len()
                && (chars[i].is_ascii_alphanumeric()
                    || matches!(chars[i], '.' | '_' | '%' | '+' | '-'))
            {
                i += 1;
            }
            if i < chars.len() && chars[i] == '@' && i > start {
                let at = i;
                i += 1;
                let domain_start = i;
                while i < chars.len()
                    && (chars[i].is_ascii_alphanumeric() || matches!(chars[i], '.' | '-'))
                {
                    i += 1;
                }
                if i > domain_start + 2 && chars[domain_start..i].contains(&'.') {
                    out.push_str("<email>");
                    continue;
                }
                // Not an e-mail after all: rewind to just after the local part.
                i = at;
            }
            out.extend(chars[start..i].iter());
            continue;
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

fn redact_long_tokens(chars: &[char]) -> String {
    let mut out = String::with_capacity(chars.len());
    let mut i = 0usize;
    while i < chars.len() {
        let is_tok = |c: char| {
            c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '+' | '/' | '=' | '.' | '~')
        };
        if is_tok(chars[i]) {
            let start = i;
            while i < chars.len() && is_tok(chars[i]) {
                i += 1;
            }
            let len = i - start;
            // Long opaque strings (PATs, JWTs, hashes, base64) are redacted.
            // A dotted version like 0.2.0-alpha.5 is short and stays intact.
            if len >= 40 {
                out.push_str("<redacted>");
            } else {
                out.extend(chars[start..i].iter());
            }
            continue;
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

/// Remove control characters, collapse whitespace, redact sensitive patterns
/// and truncate to `max_chars` characters.
pub fn sanitize_text(input: &str, max_chars: usize) -> String {
    let mut cleaned = String::with_capacity(input.len().min(2048));
    for ch in input.chars() {
        if ch == '\n' || ch == '\r' || ch == '\t' {
            cleaned.push(' ');
        } else if ch.is_control() {
            cleaned.push(' ');
        } else if ch == '\u{2028}' || ch == '\u{2029}' {
            cleaned.push(' ');
        } else {
            cleaned.push(ch);
        }
    }
    let chars: Vec<char> = cleaned.chars().collect();
    let paths = redact_paths(&chars);
    let path_chars: Vec<char> = paths.chars().collect();
    let emails = redact_emails(&path_chars);
    let email_chars: Vec<char> = emails.chars().collect();
    let redacted = redact_long_tokens(&email_chars);
    let mut collapsed = String::with_capacity(redacted.len());
    let mut last_space = false;
    for ch in redacted.chars() {
        if ch.is_whitespace() {
            if !last_space {
                collapsed.push(' ');
            }
            last_space = true;
        } else {
            collapsed.push(ch);
            last_space = false;
        }
    }
    let trimmed = collapsed.trim();
    if trimmed.chars().count() <= max_chars {
        return trimmed.to_string();
    }
    let keep = max_chars.saturating_sub(1);
    let mut out: String = trimmed.chars().take(keep).collect();
    out.push('…');
    out
}

pub fn sanitize_code(input: &str) -> String {
    let code: String = input
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
        .take(40)
        .collect();
    if code.is_empty() {
        "event".into()
    } else {
        code
    }
}

const NUMERIC_KEYS: &[&str] = &[
    "battery_percent",
    "capture_granted",
    "connected",
    "editable",
    "full_mode",
    "has_state",
    "heartbeat_age_ms",
    "input_allowed",
    "input_enabled",
    "memory_private_mb",
    "memory_working_set_mb",
    "overlay_visible",
    "panic_count",
    "pending_reports",
    "queue_len",
    "stroke_active",
    "uptime_secs",
];

/// Snapshot values are short scalar fields (numbers, booleans or fixed enum
/// names); numeric fields stay strictly numeric, text fields are redacted.
pub fn sanitize_snapshot_value(key: &str, value: &str) -> String {
    if NUMERIC_KEYS.contains(&key) {
        let cleaned: String = value
            .chars()
            .filter(|c| c.is_ascii_digit() || matches!(c, '-' | '.'))
            .take(24)
            .collect();
        if cleaned.is_empty() || cleaned == "-" || cleaned == "." {
            "unknown".into()
        } else {
            cleaned
        }
    } else {
        sanitize_text(value, 80)
    }
}

/// Convert Unix seconds to `YYYY-MM-DDTHH:MM:SSZ` (civil date algorithm by
/// Howard Hinnant; no external time crate).
pub fn format_utc(unix_secs: u64) -> String {
    let days = (unix_secs / 86_400) as i64;
    let secs = unix_secs % 86_400;
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = mp + if mp < 10 { 3 } else { -9 };
    let y = y + if m <= 2 { 1 } else { 0 };
    let hh = secs / 3_600;
    let mm = (secs % 3_600) / 60;
    let ss = secs % 60;
    format!("{y:04}-{m:02}-{d:02}T{hh:02}:{mm:02}:{ss:02}Z")
}

pub fn now_utc() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    format_utc(secs)
}

pub fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_emails_tokens_and_control_chars_are_redacted() {
        let raw = "failed C:\\Users\\Alice\\AppData\\Local\\secret.txt and \\\\?\\C:\\Temp\\x\r\nmail alice@example.com token=ghp_abcdefghijklmnopqrstuvwxyz0123456789ABCD";
        let s = sanitize_text(raw, 300);
        assert!(s.contains("<path>"), "{s}");
        assert!(s.contains("<email>"), "{s}");
        assert!(s.contains("<redacted>"), "{s}");
        assert!(!s.contains("Alice"));
        assert!(!s.contains("alice@"));
        assert!(!s.contains("ghp_"));
        assert!(!s.contains('\n') && !s.contains('\r'));
    }

    #[test]
    fn plain_sentences_and_versions_stay_readable() {
        let s = sanitize_text("Обновление 0.2.0-alpha.5: поток engine не отвечает 12 с", 120);
        assert_eq!(s, "Обновление 0.2.0-alpha.5: поток engine не отвечает 12 с");
        assert_eq!(sanitize_text("1234567890abcdef", 8), "1234567…");
        assert_eq!(sanitize_snapshot_value("battery_percent", "85%"), "85");
        assert_eq!(sanitize_snapshot_value("mode", "normal"), "normal");
        assert_eq!(sanitize_snapshot_value("mode", r"C:\Users\Bob\x"), "<path>");
    }

    #[test]
    fn utc_format_is_iso8601() {
        assert_eq!(format_utc(0), "1970-01-01T00:00:00Z");
        assert_eq!(format_utc(1_700_000_000), "2023-11-14T22:13:20Z");
    }
}
