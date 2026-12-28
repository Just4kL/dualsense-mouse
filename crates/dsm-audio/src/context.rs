//! Host-supplied environment context: Just4Sense, game.exe or a user program.
//!
//! The core does not enumerate processes, inspect windows, read game memory or
//! capture audio. A host adapter (the embedded Just4Sense shell or an explicit
//! Windows adapter) reads the OS/environment and passes a validated
//! [`EnvironmentObservation`]. [`resolve_environment`] applies a deterministic
//! priority policy and returns the neutral [`EnvironmentContext`] consumed by
//! audio features, pack selection and external composer adapters.
//!
//! Priority (highest first):
//! 1. explicitly `user_selected` external program/game;
//! 2. `foreground` external program/game;
//! 3. `native_just4sense_active` when embedded in Just4Sense;
//! 4. no active application.
//!
//! Host adapters may supply a full executable path; only the normalized
//! lower-case basename is retained (for example `game.exe`).

use crate::error::{AudioError, Result};

/// Largest accepted executable basename in bytes.
pub const MAX_EXECUTABLE_NAME_BYTES: usize = 128;
/// Largest accepted profile identifier in bytes.
pub const MAX_PROFILE_ID_BYTES: usize = 64;

/// Role assigned by the host (the core never infers a role from a process name).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HostApplicationRole {
    /// A game executable, e.g. `game.exe`.
    Game,
    /// Any other user-selected or active external program.
    Program,
}

impl HostApplicationRole {
    /// Stable lower-case label.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Game => "game",
            Self::Program => "program",
        }
    }
}

/// How the active external application was chosen by the host/user.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SelectionOrigin {
    /// Active foreground application reported by the host adapter.
    Foreground,
    /// Application explicitly selected by the user.
    UserSelected,
}

impl SelectionOrigin {
    /// Stable lower-case label.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Foreground => "foreground",
            Self::UserSelected => "user_selected",
        }
    }
}

/// A validated external application provided by the host.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostApplication {
    executable: String,
    role: HostApplicationRole,
    profile_id: Option<String>,
}

impl HostApplication {
    /// Creates a validated application reference from a name or path.
    ///
    /// Only the final path component is kept, ASCII letters are lower-cased,
    /// and path separators/control characters are rejected after normalization.
    pub fn new(executable: impl AsRef<str>, role: HostApplicationRole) -> Result<Self> {
        let executable = normalize_executable(executable.as_ref())?;
        Ok(Self {
            executable,
            role,
            profile_id: None,
        })
    }

    /// Attaches an optional profile identifier (`1..=64` ASCII bytes).
    pub fn with_profile(mut self, profile_id: impl AsRef<str>) -> Result<Self> {
        let profile_id = validate_profile_id(profile_id.as_ref())?;
        self.profile_id = Some(profile_id);
        Ok(self)
    }

    /// Normalized lower-case executable basename.
    pub fn executable(&self) -> &str {
        &self.executable
    }

    /// Role supplied by the host.
    pub fn role(&self) -> HostApplicationRole {
        self.role
    }

    /// Optional profile identifier.
    pub fn profile_id(&self) -> Option<&str> {
        self.profile_id.as_deref()
    }
}

/// One host environment reading. Construct via the builder methods so all
/// application references are normalized before resolution.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EnvironmentObservation {
    /// Monotonic host sequence number (stored in the resolved context).
    pub sequence: u64,
    /// Host timestamp in milliseconds (stored, not compared with wall time).
    pub timestamp_ms: u64,
    /// `true` when Just4Sense is the active native host.
    pub native_just4sense_active: bool,
    /// Foreground external game/program reported by the host adapter.
    pub foreground: Option<HostApplication>,
    /// Explicit user-pinned/selected external game/program.
    pub user_selected: Option<HostApplication>,
}

impl EnvironmentObservation {
    /// Creates an empty observation with sequence and timestamp.
    pub fn new(sequence: u64, timestamp_ms: u64) -> Self {
        Self {
            sequence,
            timestamp_ms,
            native_just4sense_active: false,
            foreground: None,
            user_selected: None,
        }
    }

    /// Sets whether Just4Sense is the active native host.
    pub fn with_native_just4sense(mut self, active: bool) -> Self {
        self.native_just4sense_active = active;
        self
    }

    /// Sets the foreground external application.
    pub fn with_foreground(mut self, application: HostApplication) -> Self {
        self.foreground = Some(application);
        self
    }

    /// Sets the explicitly user-selected external application.
    pub fn with_user_selected(mut self, application: HostApplication) -> Self {
        self.user_selected = Some(application);
        self
    }
}

/// Resolved external application context.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExternalApplication {
    executable: String,
    role: HostApplicationRole,
    origin: SelectionOrigin,
    profile_id: Option<String>,
}

impl ExternalApplication {
    /// Normalized lower-case executable basename.
    pub fn executable(&self) -> &str {
        &self.executable
    }

    /// Role supplied by the host.
    pub fn role(&self) -> HostApplicationRole {
        self.role
    }

    /// Why this application is active.
    pub fn origin(&self) -> SelectionOrigin {
        self.origin
    }

    /// Optional profile identifier.
    pub fn profile_id(&self) -> Option<&str> {
        self.profile_id.as_deref()
    }
}

/// Active environment selected from the host observation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ActiveApplication {
    /// Native Just4Sense host (integrated engine path).
    Just4Sense,
    /// External game or arbitrary user program.
    External(ExternalApplication),
}

/// Neutral, validated environment context for downstream engine modules.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EnvironmentContext {
    /// Host sequence number.
    pub sequence: u64,
    /// Host timestamp in milliseconds.
    pub timestamp_ms: u64,
    /// Selected application, or `None` when nothing is active/known.
    pub active: Option<ActiveApplication>,
}

impl EnvironmentContext {
    /// Creates a context for native Just4Sense without an external observation.
    pub fn native_just4sense(sequence: u64, timestamp_ms: u64) -> Self {
        Self {
            sequence,
            timestamp_ms,
            active: Some(ActiveApplication::Just4Sense),
        }
    }

    /// Returns `true` for the embedded Just4Sense context.
    pub fn is_native_just4sense(&self) -> bool {
        matches!(self.active, Some(ActiveApplication::Just4Sense))
    }

    /// Returns the external application, if one is selected.
    pub fn external(&self) -> Option<&ExternalApplication> {
        match &self.active {
            Some(ActiveApplication::External(application)) => Some(application),
            _ => None,
        }
    }

    /// Stable context key: `"just4sense"`, normalized executable, or `"none"`.
    pub fn context_key(&self) -> &str {
        match &self.active {
            Some(ActiveApplication::Just4Sense) => "just4sense",
            Some(ActiveApplication::External(application)) => &application.executable,
            None => "none",
        }
    }

    /// Serializes the context as strict JSON (hand-written, dependency-free).
    pub fn to_json(&self) -> String {
        let active = match &self.active {
            None => "null".to_string(),
            Some(ActiveApplication::Just4Sense) => {
                "{\"kind\":\"just4sense\",\"native\":true}".to_string()
            }
            Some(ActiveApplication::External(application)) => {
                let profile = match &application.profile_id {
                    Some(profile) => format!("\"{}\"", json_escape(profile)),
                    None => "null".to_string(),
                };
                format!(
                    "{{\"kind\":\"external\",\"executable\":\"{}\",\"role\":\"{}\",\"origin\":\"{}\",\"profile_id\":{}}}",
                    json_escape(&application.executable),
                    application.role.label(),
                    application.origin.label(),
                    profile
                )
            }
        };
        format!(
            "{{\"schema\":\"dsm.env.v1\",\"sequence\":{},\"timestamp_ms\":{},\"active\":{}}}",
            self.sequence, self.timestamp_ms, active
        )
    }
}

/// Resolves one validated host observation using the documented priority.
///
/// The host owns OS/window inspection; this function only applies the neutral
/// priority policy and never starts a process or opens a device.
pub fn resolve_environment(observation: &EnvironmentObservation) -> EnvironmentContext {
    let active = if let Some(application) = &observation.user_selected {
        Some(ActiveApplication::External(ExternalApplication {
            executable: application.executable.clone(),
            role: application.role,
            origin: SelectionOrigin::UserSelected,
            profile_id: application.profile_id.clone(),
        }))
    } else if let Some(application) = &observation.foreground {
        Some(ActiveApplication::External(ExternalApplication {
            executable: application.executable.clone(),
            role: application.role,
            origin: SelectionOrigin::Foreground,
            profile_id: application.profile_id.clone(),
        }))
    } else if observation.native_just4sense_active {
        Some(ActiveApplication::Just4Sense)
    } else {
        None
    };
    EnvironmentContext {
        sequence: observation.sequence,
        timestamp_ms: observation.timestamp_ms,
        active,
    }
}

fn normalize_executable(input: &str) -> Result<String> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err(AudioError::InvalidArgument(
            "executable name must not be empty".into(),
        ));
    }
    if trimmed.chars().any(char::is_control) {
        return Err(AudioError::InvalidArgument(
            "executable name must not contain control characters".into(),
        ));
    }
    let basename = trimmed
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or("")
        .trim();
    if basename.is_empty() || basename == "." || basename == ".." {
        return Err(AudioError::InvalidArgument(format!(
            "executable path {input:?} has no valid basename"
        )));
    }
    if basename.len() > MAX_EXECUTABLE_NAME_BYTES {
        return Err(AudioError::TooLarge(format!(
            "executable basename is {} bytes, limit is {MAX_EXECUTABLE_NAME_BYTES}",
            basename.len()
        )));
    }
    if basename.chars().any(|ch| ch == '/' || ch == '\\') {
        return Err(AudioError::InvalidArgument(
            "executable basename must not contain path separators".into(),
        ));
    }
    let normalized = basename.to_ascii_lowercase();
    if normalized.chars().any(char::is_control) {
        return Err(AudioError::InvalidArgument(
            "executable basename must not contain control characters".into(),
        ));
    }
    Ok(normalized)
}

fn validate_profile_id(input: &str) -> Result<String> {
    let trimmed = input.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_PROFILE_ID_BYTES {
        return Err(AudioError::InvalidArgument(format!(
            "profile_id must be 1..={MAX_PROFILE_ID_BYTES} ASCII bytes"
        )));
    }
    if !trimmed.is_ascii()
        || !trimmed
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
    {
        return Err(AudioError::InvalidArgument(
            "profile_id must contain only ASCII letters, digits, '.', '_' or '-'".into(),
        ));
    }
    Ok(trimmed.to_ascii_lowercase())
}

fn json_escape(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '"' => escaped.push_str("\\\""),
            '\\' => escaped.push_str("\\\\"),
            '\n' => escaped.push_str("\\n"),
            '\r' => escaped.push_str("\\r"),
            '\t' => escaped.push_str("\\t"),
            ch if ch.is_control() => {
                escaped.push_str(&format!("\\u{:04x}", ch as u32));
            }
            ch => escaped.push(ch),
        }
    }
    escaped
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_basenames_and_rejects_bad_applications() {
        let app = HostApplication::new(
            r"C:\Games\Need For Speed\GAME.EXE",
            HostApplicationRole::Game,
        )
        .unwrap();
        assert_eq!(app.executable(), "game.exe");
        assert_eq!(app.role(), HostApplicationRole::Game);
        assert_eq!(app.profile_id(), None);

        let app = HostApplication::new("C:/Tools/Editor.exe", HostApplicationRole::Program)
            .unwrap()
            .with_profile("Editor_Profile-1")
            .unwrap();
        assert_eq!(app.executable(), "editor.exe");
        assert_eq!(app.profile_id(), Some("editor_profile-1"));

        for bad in ["", "   ", r"C:\Games\", "../", "bad\nname.exe"] {
            assert!(matches!(
                HostApplication::new(bad, HostApplicationRole::Program),
                Err(AudioError::InvalidArgument(_))
            ));
        }
        let long = format!("{}.exe", "a".repeat(MAX_EXECUTABLE_NAME_BYTES));
        assert!(matches!(
            HostApplication::new(long, HostApplicationRole::Game),
            Err(AudioError::TooLarge(_))
        ));
        assert!(matches!(
            HostApplication::new("game.exe", HostApplicationRole::Game)
                .unwrap()
                .with_profile("bad profile"),
            Err(AudioError::InvalidArgument(_))
        ));
    }

    #[test]
    fn resolves_priority_between_user_selection_foreground_and_native() {
        let game = HostApplication::new("game.exe", HostApplicationRole::Game)
            .unwrap()
            .with_profile("racing")
            .unwrap();
        let selected = HostApplication::new("tool.exe", HostApplicationRole::Program)
            .unwrap()
            .with_profile("utility")
            .unwrap();

        let selected_observation = EnvironmentObservation::new(7, 1234)
            .with_native_just4sense(true)
            .with_foreground(game.clone())
            .with_user_selected(selected.clone());
        let selected_context = resolve_environment(&selected_observation);
        assert_eq!(selected_context.sequence, 7);
        assert_eq!(selected_context.timestamp_ms, 1234);
        assert!(!selected_context.is_native_just4sense());
        let external = selected_context.external().unwrap();
        assert_eq!(external.executable(), "tool.exe");
        assert_eq!(external.role(), HostApplicationRole::Program);
        assert_eq!(external.origin(), SelectionOrigin::UserSelected);
        assert_eq!(external.profile_id(), Some("utility"));
        assert_eq!(selected_context.context_key(), "tool.exe");

        let foreground_observation = EnvironmentObservation::new(8, 1300)
            .with_native_just4sense(true)
            .with_foreground(game);
        let foreground_context = resolve_environment(&foreground_observation);
        let external = foreground_context.external().unwrap();
        assert_eq!(external.executable(), "game.exe");
        assert_eq!(external.origin(), SelectionOrigin::Foreground);
        assert_eq!(external.profile_id(), Some("racing"));

        let native = resolve_environment(
            &EnvironmentObservation::new(9, 1400).with_native_just4sense(true),
        );
        assert!(native.is_native_just4sense());
        assert_eq!(native.context_key(), "just4sense");
        assert!(native.external().is_none());

        let idle = resolve_environment(&EnvironmentObservation::new(10, 1500));
        assert_eq!(idle.active, None);
        assert_eq!(idle.context_key(), "none");
    }

    #[test]
    fn serializes_strict_context_json() {
        let context = EnvironmentContext::native_just4sense(1, 2);
        assert_eq!(
            context.to_json(),
            "{\"schema\":\"dsm.env.v1\",\"sequence\":1,\"timestamp_ms\":2,\"active\":{\"kind\":\"just4sense\",\"native\":true}}"
        );
        let app = HostApplication::new("game.exe", HostApplicationRole::Game)
            .unwrap()
            .with_profile("race")
            .unwrap();
        let context = resolve_environment(&EnvironmentObservation::new(3, 4).with_foreground(app));
        assert_eq!(
            context.to_json(),
            "{\"schema\":\"dsm.env.v1\",\"sequence\":3,\"timestamp_ms\":4,\"active\":{\"kind\":\"external\",\"executable\":\"game.exe\",\"role\":\"game\",\"origin\":\"foreground\",\"profile_id\":\"race\"}}"
        );
        let idle = resolve_environment(&EnvironmentObservation::new(5, 6));
        assert!(idle.to_json().contains("\"active\":null"));
    }
}
