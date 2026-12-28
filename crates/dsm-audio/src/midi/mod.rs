//! Standard MIDI File parsing/writing and tempo/tick conversion.

pub mod smf;
pub mod tempo;

pub use smf::{
    parse_smf, parse_smf_with_limits, read_smf_file, write_smf, write_smf_file, ChannelMessage,
    Smf, SmfEvent, SmfLimits, SmfTrack, TimedChannelEvent, TrackEvent, DEFAULT_MAX_SMF_FILE_BYTES,
    DEFAULT_TEMPO_US_PER_QUARTER, MAX_VLQ,
};
pub use tempo::{TempoMap, TempoPoint};
