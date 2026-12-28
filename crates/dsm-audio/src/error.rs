//! Error type shared by the audio engine core.

use std::fmt;
use std::io;

/// Errors returned by the audio engine core.
#[derive(Debug)]
pub enum AudioError {
    /// Underlying I/O failure.
    Io(io::Error),
    /// Input is malformed (bad WAV/MIDI structure, wrong byte count, ...).
    Format(String),
    /// Input is well-formed but uses a feature this engine does not support.
    Unsupported(String),
    /// A limit or numeric range would be exceeded.
    TooLarge(String),
    /// Invalid argument passed to an engine function.
    InvalidArgument(String),
    /// Audio output device/stream failure (WASAPI, playback thread, ...).
    Output(String),
}

impl fmt::Display for AudioError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(err) => write!(f, "I/O error: {err}"),
            Self::Format(msg) => write!(f, "invalid format: {msg}"),
            Self::Unsupported(msg) => write!(f, "unsupported: {msg}"),
            Self::TooLarge(msg) => write!(f, "too large: {msg}"),
            Self::InvalidArgument(msg) => write!(f, "invalid argument: {msg}"),
            Self::Output(msg) => write!(f, "audio output error: {msg}"),
        }
    }
}

impl std::error::Error for AudioError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(err) => Some(err),
            _ => None,
        }
    }
}

impl From<io::Error> for AudioError {
    fn from(err: io::Error) -> Self {
        Self::Io(err)
    }
}

/// Convenience result alias used across the crate.
pub type Result<T> = std::result::Result<T, AudioError>;
