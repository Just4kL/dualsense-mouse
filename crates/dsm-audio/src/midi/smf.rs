//! Standard MIDI File (SMF) reader and writer.
//!
//! Supported:
//! - SMF format 0 and 1 with metrical PPQN division;
//! - channel messages (Note On/Off, poly/channel pressure, Control Change,
//!   Program Change, Pitch Bend), running status on read;
//! - tempo meta events (`FF 51 03`);
//! - other meta and SysEx events are skipped safely (and are not preserved
//!   when a parsed file is written back).
//!
//! Rejected cleanly: SMF format 2, SMPTE time division (negative division),
//! malformed/truncated data, VLQ longer than 4 bytes, files exceeding
//! [`SmfLimits`]. Note On with velocity 0 is normalized to Note Off on read.

use std::fs::File;
use std::io::{BufReader, Read};
use std::path::Path;

use crate::error::{AudioError, Result};
use crate::midi::tempo::TempoMap;

/// Default cap for [`read_smf_file`] (16 MiB).
pub const DEFAULT_MAX_SMF_FILE_BYTES: u64 = 16 * 1024 * 1024;
/// SMF default tempo when no tempo event exists (500 000 µs per quarter = 120 BPM).
pub const DEFAULT_TEMPO_US_PER_QUARTER: u32 = 500_000;
/// Largest value representable by a 4-byte MIDI variable-length quantity.
pub const MAX_VLQ: u32 = 0x0FFF_FFFF;

/// A parsed channel voice message. Channel and data ranges follow MIDI:
/// channel `0..=15`, key/velocity/controller/value/program `0..=127`,
/// pitch bend `0..=16383` with `8192` as center.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChannelMessage {
    /// Note Off.
    NoteOff {
        /// MIDI channel 0..=15.
        channel: u8,
        /// Note number 0..=127.
        key: u8,
        /// Release velocity 0..=127.
        velocity: u8,
    },
    /// Note On. A velocity of 0 is treated as Note Off by the renderer; the
    /// parser already normalizes such events to [`ChannelMessage::NoteOff`].
    NoteOn {
        /// MIDI channel 0..=15.
        channel: u8,
        /// Note number 0..=127.
        key: u8,
        /// Velocity 1..=127 for audible notes.
        velocity: u8,
    },
    /// Polyphonic key pressure (stored, ignored by the built-in synth).
    PolyPressure {
        /// MIDI channel 0..=15.
        channel: u8,
        /// Note number 0..=127.
        key: u8,
        /// Pressure 0..=127.
        pressure: u8,
    },
    /// Control Change.
    ControlChange {
        /// MIDI channel 0..=15.
        channel: u8,
        /// Controller number 0..=127.
        controller: u8,
        /// Controller value 0..=127.
        value: u8,
    },
    /// Program Change.
    ProgramChange {
        /// MIDI channel 0..=15.
        channel: u8,
        /// Program number 0..=127.
        program: u8,
    },
    /// Channel pressure / aftertouch (stored, ignored by the built-in synth).
    ChannelPressure {
        /// MIDI channel 0..=15.
        channel: u8,
        /// Pressure 0..=127.
        pressure: u8,
    },
    /// Pitch Bend; `8192` is center, range 0..=16383 (14-bit).
    PitchBend {
        /// MIDI channel 0..=15.
        channel: u8,
        /// 14-bit bend value.
        value: u16,
    },
}

impl ChannelMessage {
    /// Returns the MIDI channel of the message.
    pub fn channel(&self) -> u8 {
        match *self {
            Self::NoteOff { channel, .. }
            | Self::NoteOn { channel, .. }
            | Self::PolyPressure { channel, .. }
            | Self::ControlChange { channel, .. }
            | Self::ProgramChange { channel, .. }
            | Self::ChannelPressure { channel, .. }
            | Self::PitchBend { channel, .. } => channel,
        }
    }

    /// Validates every field against its MIDI range.
    pub fn validate(&self) -> Result<()> {
        fn check(name: &str, value: u16, max: u16) -> Result<()> {
            if value > max {
                Err(AudioError::InvalidArgument(format!(
                    "{name} {value} is outside the MIDI range 0..={max}"
                )))
            } else {
                Ok(())
            }
        }
        match *self {
            Self::NoteOff {
                channel,
                key,
                velocity,
            } => {
                check("channel", channel as u16, 15)?;
                check("key", key as u16, 127)?;
                check("velocity", velocity as u16, 127)
            }
            Self::NoteOn {
                channel,
                key,
                velocity,
            } => {
                check("channel", channel as u16, 15)?;
                check("key", key as u16, 127)?;
                check("velocity", velocity as u16, 127)
            }
            Self::PolyPressure {
                channel,
                key,
                pressure,
            } => {
                check("channel", channel as u16, 15)?;
                check("key", key as u16, 127)?;
                check("pressure", pressure as u16, 127)
            }
            Self::ControlChange {
                channel,
                controller,
                value,
            } => {
                check("channel", channel as u16, 15)?;
                check("controller", controller as u16, 127)?;
                check("controller value", value as u16, 127)
            }
            Self::ProgramChange { channel, program } => {
                check("channel", channel as u16, 15)?;
                check("program", program as u16, 127)
            }
            Self::ChannelPressure { channel, pressure } => {
                check("channel", channel as u16, 15)?;
                check("pressure", pressure as u16, 127)
            }
            Self::PitchBend { channel, value } => {
                check("channel", channel as u16, 15)?;
                check("pitch bend", value, 16_383)
            }
        }
    }
}

/// Event stored in an SMF track.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SmfEvent {
    /// Channel voice message.
    Channel(ChannelMessage),
    /// Set Tempo meta event, microseconds per quarter note (1..=0xFFFFFF).
    Tempo {
        /// Tempo in microseconds per quarter note.
        microseconds_per_quarter: u32,
    },
}

/// One event at an absolute tick within a track.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TrackEvent {
    /// Absolute tick from the start of the sequence.
    pub tick: u64,
    /// Event payload.
    pub event: SmfEvent,
}

impl TrackEvent {
    /// Creates a track event.
    pub fn new(tick: u64, event: SmfEvent) -> Self {
        Self { tick, event }
    }
}

/// A single SMF track (just the events kept by this engine).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SmfTrack {
    /// Events in this track, not necessarily sorted by tick in memory.
    pub events: Vec<TrackEvent>,
}

impl SmfTrack {
    /// Creates an empty track.
    pub fn new() -> Self {
        Self::default()
    }

    /// Appends an event at an absolute tick.
    pub fn push(&mut self, tick: u64, event: SmfEvent) {
        self.events.push(TrackEvent::new(tick, event));
    }
}

/// In-memory representation of a Standard MIDI File.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Smf {
    /// SMF format: 0 (single track) or 1 (multiple tracks sharing one timeline).
    pub format: u16,
    /// Ticks per quarter note (`1..=32767`).
    pub ppqn: u16,
    /// Tracks in file order.
    pub tracks: Vec<SmfTrack>,
}

/// A channel event merged onto the absolute timeline.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TimedChannelEvent {
    /// Absolute tick.
    pub tick: u64,
    /// Channel message.
    pub message: ChannelMessage,
}

/// Parser limits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SmfLimits {
    /// Maximum number of tracks accepted.
    pub max_tracks: usize,
    /// Maximum number of events encountered across all tracks (including
    /// skipped meta/SysEx events).
    pub max_events: usize,
}

impl Default for SmfLimits {
    fn default() -> Self {
        Self {
            max_tracks: 64,
            max_events: 500_000,
        }
    }
}

impl Smf {
    /// Creates an empty file with validated format and PPQN.
    pub fn new(format: u16, ppqn: u16) -> Result<Self> {
        validate_header(format, ppqn)?;
        Ok(Self {
            format,
            ppqn,
            tracks: Vec::new(),
        })
    }

    /// Largest absolute tick present in any track (0 for an empty file).
    pub fn end_tick(&self) -> u64 {
        self.tracks
            .iter()
            .flat_map(|track| track.events.iter())
            .map(|event| event.tick)
            .max()
            .unwrap_or(0)
    }

    /// Merges channel events from all tracks into one timeline sorted by tick.
    ///
    /// For equal ticks, events keep track order (lower track index first) and
    /// their order inside the track. The sort is stable.
    pub fn channel_events(&self) -> Vec<TimedChannelEvent> {
        let mut merged = Vec::new();
        for track in &self.tracks {
            for event in &track.events {
                if let SmfEvent::Channel(message) = event.event {
                    merged.push(TimedChannelEvent {
                        tick: event.tick,
                        message,
                    });
                }
            }
        }
        merged.sort_by_key(|event| event.tick);
        merged
    }

    /// Builds the tempo map from all tempo events in the file.
    pub fn tempo_map(&self) -> Result<TempoMap> {
        TempoMap::from_smf(self)
    }
}

fn validate_header(format: u16, ppqn: u16) -> Result<()> {
    if format != 0 && format != 1 {
        return Err(AudioError::Unsupported(format!(
            "SMF format {format} is not supported (supported: format 0 and 1)"
        )));
    }
    if ppqn == 0 || ppqn >= 0x8000 {
        return Err(AudioError::InvalidArgument(format!(
            "PPQN {ppqn} is outside the supported range 1..=32767"
        )));
    }
    Ok(())
}

fn validate_event(event: &SmfEvent) -> Result<()> {
    match *event {
        SmfEvent::Channel(message) => message.validate(),
        SmfEvent::Tempo {
            microseconds_per_quarter,
        } => {
            if microseconds_per_quarter == 0 {
                return Err(AudioError::InvalidArgument(
                    "tempo must be greater than zero microseconds per quarter".into(),
                ));
            }
            if microseconds_per_quarter > 0x00FF_FFFF {
                return Err(AudioError::InvalidArgument(format!(
                    "tempo {microseconds_per_quarter} does not fit in the 24-bit SMF tempo field"
                )));
            }
            Ok(())
        }
    }
}

struct SliceReader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> SliceReader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    fn remaining(&self) -> usize {
        self.data.len() - self.pos
    }

    fn read_u8(&mut self, what: &str) -> Result<u8> {
        if self.pos >= self.data.len() {
            return Err(AudioError::Format(format!(
                "unexpected end of SMF while reading {what}"
            )));
        }
        let byte = self.data[self.pos];
        self.pos += 1;
        Ok(byte)
    }

    fn read_bytes(&mut self, len: usize, what: &str) -> Result<&'a [u8]> {
        if len > self.remaining() {
            return Err(AudioError::Format(format!(
                "truncated SMF while reading {what}: need {len} bytes, have {}",
                self.remaining()
            )));
        }
        let start = self.pos;
        self.pos += len;
        Ok(&self.data[start..start + len])
    }

    fn read_u32(&mut self, what: &str) -> Result<u32> {
        let bytes = self.read_bytes(4, what)?;
        Ok(u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }

    fn read_vlq(&mut self, what: &str) -> Result<u32> {
        let mut value = 0_u32;
        for index in 0..4 {
            let byte = self.read_u8(what)?;
            value = (value << 7) | (byte & 0x7F) as u32;
            if byte & 0x80 == 0 {
                return Ok(value);
            }
            if index == 3 {
                break;
            }
        }
        Err(AudioError::Format(format!(
            "VLQ for {what} is longer than 4 bytes"
        )))
    }
}

fn read_data_byte(reader: &mut SliceReader<'_>, what: &str) -> Result<u8> {
    let byte = reader.read_u8(what)?;
    if byte & 0x80 != 0 {
        return Err(AudioError::Format(format!(
            "unexpected status byte 0x{byte:02X} where a data byte was expected ({what})"
        )));
    }
    Ok(byte)
}

fn parse_track(
    bytes: &[u8],
    limits: &SmfLimits,
    total_events: &mut usize,
    track_index: usize,
) -> Result<SmfTrack> {
    let mut reader = SliceReader::new(bytes);
    let mut tick = 0_u64;
    let mut running_status: Option<u8> = None;
    let mut events = Vec::new();

    while reader.remaining() > 0 {
        let delta = reader.read_vlq("delta time")? as u64;
        tick = tick.checked_add(delta).ok_or_else(|| {
            AudioError::Format(format!("tick overflow in track {track_index}"))
        })?;

        *total_events += 1;
        if *total_events > limits.max_events {
            return Err(AudioError::TooLarge(format!(
                "SMF contains more than {} events",
                limits.max_events
            )));
        }

        let first = reader.read_u8("event status")?;
        if first == 0xFF {
            // Meta event.
            let meta_type = reader.read_u8("meta event type")?;
            let len = reader.read_vlq("meta event length")? as usize;
            let payload = reader.read_bytes(len, "meta event payload")?;
            running_status = None;
            match meta_type {
                0x2F => {
                    // End of Track; remaining bytes in the chunk (if any) are ignored.
                    break;
                }
                0x51 => {
                    if len != 3 {
                        return Err(AudioError::Format(format!(
                            "tempo meta event must be 3 bytes, got {len}"
                        )));
                    }
                    let tempo = ((payload[0] as u32) << 16)
                        | ((payload[1] as u32) << 8)
                        | payload[2] as u32;
                    if tempo == 0 {
                        return Err(AudioError::Format(
                            "tempo meta event has zero microseconds per quarter".into(),
                        ));
                    }
                    events.push(TrackEvent::new(
                        tick,
                        SmfEvent::Tempo {
                            microseconds_per_quarter: tempo,
                        },
                    ));
                }
                _ => {
                    // Other meta events are skipped.
                }
            }
        } else if first == 0xF0 || first == 0xF7 {
            // SysEx (F0) or escape (F7): skip payload, clear running status.
            let len = reader.read_vlq("SysEx length")? as usize;
            let _ = reader.read_bytes(len, "SysEx payload")?;
            running_status = None;
        } else {
            let status = if first & 0x80 != 0 {
                if first >= 0xF0 {
                    return Err(AudioError::Format(format!(
                        "unexpected system status byte 0x{first:02X} in track {track_index}"
                    )));
                }
                running_status = Some(first);
                first
            } else {
                running_status.ok_or_else(|| {
                    AudioError::Format(format!(
                        "running status used without a preceding status byte in track {track_index}"
                    ))
                })?
            };

            let kind = status & 0xF0;
            let channel = status & 0x0F;
            let data1 = if first & 0x80 != 0 {
                read_data_byte(&mut reader, "first channel data byte")?
            } else {
                first
            };

            let message = match kind {
                0x80 => {
                    let velocity = read_data_byte(&mut reader, "Note Off velocity")?;
                    ChannelMessage::NoteOff {
                        channel,
                        key: data1,
                        velocity,
                    }
                }
                0x90 => {
                    let velocity = read_data_byte(&mut reader, "Note On velocity")?;
                    if velocity == 0 {
                        ChannelMessage::NoteOff {
                            channel,
                            key: data1,
                            velocity: 0,
                        }
                    } else {
                        ChannelMessage::NoteOn {
                            channel,
                            key: data1,
                            velocity,
                        }
                    }
                }
                0xA0 => {
                    let pressure = read_data_byte(&mut reader, "poly pressure")?;
                    ChannelMessage::PolyPressure {
                        channel,
                        key: data1,
                        pressure,
                    }
                }
                0xB0 => {
                    let value = read_data_byte(&mut reader, "controller value")?;
                    ChannelMessage::ControlChange {
                        channel,
                        controller: data1,
                        value,
                    }
                }
                0xC0 => ChannelMessage::ProgramChange {
                    channel,
                    program: data1,
                },
                0xD0 => ChannelMessage::ChannelPressure {
                    channel,
                    pressure: data1,
                },
                0xE0 => {
                    let msb = read_data_byte(&mut reader, "pitch bend MSB")?;
                    let value = data1 as u16 | ((msb as u16) << 7);
                    ChannelMessage::PitchBend { channel, value }
                }
                _ => unreachable!("channel status nibble is always 0x80..=0xE0"),
            };
            events.push(TrackEvent::new(tick, SmfEvent::Channel(message)));
        }
    }

    Ok(SmfTrack { events })
}

/// Parses SMF bytes with default limits.
pub fn parse_smf(bytes: &[u8]) -> Result<Smf> {
    parse_smf_with_limits(bytes, SmfLimits::default())
}

/// Parses SMF bytes with explicit limits.
pub fn parse_smf_with_limits(bytes: &[u8], limits: SmfLimits) -> Result<Smf> {
    let mut reader = SliceReader::new(bytes);
    let id = reader.read_bytes(4, "MThd header id")?;
    if id != b"MThd" {
        return Err(AudioError::Format(format!(
            "expected 'MThd' header, found {}",
            String::from_utf8_lossy(id)
        )));
    }
    let header_len = reader.read_u32("header length")? as usize;
    if header_len < 6 {
        return Err(AudioError::Format(format!(
            "SMF header chunk is {header_len} bytes, expected at least 6"
        )));
    }
    let header = reader.read_bytes(header_len, "header chunk")?;
    let format = u16::from_be_bytes([header[0], header[1]]);
    let track_count = u16::from_be_bytes([header[2], header[3]]);
    let division = u16::from_be_bytes([header[4], header[5]]);

    if format == 2 {
        return Err(AudioError::Unsupported(
            "SMF format 2 (independent sequences) is not supported".into(),
        ));
    }
    if format != 0 && format != 1 {
        return Err(AudioError::Unsupported(format!(
            "SMF format {format} is not supported (supported: format 0 and 1)"
        )));
    }
    if division & 0x8000 != 0 {
        return Err(AudioError::Unsupported(
            "SMPTE time division in SMF is not supported (only metrical PPQN)".into(),
        ));
    }
    let ppqn = division & 0x7FFF;
    if ppqn == 0 {
        return Err(AudioError::Format("SMF PPQN division is 0".into()));
    }
    if track_count == 0 {
        return Err(AudioError::Format("SMF contains no tracks".into()));
    }
    if format == 0 && track_count != 1 {
        return Err(AudioError::Format(format!(
            "SMF format 0 must contain exactly one track, got {track_count}"
        )));
    }
    if track_count as usize > limits.max_tracks {
        return Err(AudioError::TooLarge(format!(
            "SMF has {track_count} tracks, limit is {}",
            limits.max_tracks
        )));
    }

    let mut tracks = Vec::with_capacity(track_count as usize);
    let mut total_events = 0_usize;
    for track_index in 0..track_count as usize {
        let chunk_id = reader.read_bytes(4, "track chunk id")?;
        if chunk_id != b"MTrk" {
            return Err(AudioError::Format(format!(
                "expected 'MTrk' chunk for track {track_index}, found {}",
                String::from_utf8_lossy(chunk_id)
            )));
        }
        let track_len = reader.read_u32("track chunk length")? as usize;
        let track_bytes = reader.read_bytes(track_len, "track chunk")?;
        let track = parse_track(track_bytes, &limits, &mut total_events, track_index)?;
        tracks.push(track);
    }

    Ok(Smf {
        format,
        ppqn,
        tracks,
    })
}

/// Reads a Standard MIDI File from disk (files larger than 16 MiB are rejected).
pub fn read_smf_file(path: impl AsRef<Path>) -> Result<Smf> {
    let file = File::open(path)?;
    let mut limited = BufReader::new(file).take(DEFAULT_MAX_SMF_FILE_BYTES + 1);
    let mut bytes = Vec::new();
    limited.read_to_end(&mut bytes)?;
    if bytes.len() as u64 > DEFAULT_MAX_SMF_FILE_BYTES {
        return Err(AudioError::TooLarge(format!(
            "SMF file is larger than the {DEFAULT_MAX_SMF_FILE_BYTES}-byte limit"
        )));
    }
    parse_smf(&bytes)
}

fn write_vlq(mut value: u32, out: &mut Vec<u8>) {
    debug_assert!(value <= MAX_VLQ);
    let mut stack = [0u8; 4];
    let mut len = 0_usize;
    stack[len] = (value & 0x7F) as u8;
    len += 1;
    value >>= 7;
    while value > 0 {
        stack[len] = ((value & 0x7F) as u8) | 0x80;
        len += 1;
        value >>= 7;
    }
    for index in (0..len).rev() {
        out.push(stack[index]);
    }
}

fn encode_event(event: &SmfEvent, out: &mut Vec<u8>) -> Result<()> {
    match *event {
        SmfEvent::Tempo {
            microseconds_per_quarter,
        } => {
            if microseconds_per_quarter == 0 || microseconds_per_quarter > 0x00FF_FFFF {
                return Err(AudioError::InvalidArgument(format!(
                    "tempo {microseconds_per_quarter} is outside the 24-bit non-zero SMF range"
                )));
            }
            out.extend_from_slice(&[0xFF, 0x51, 0x03]);
            out.push((microseconds_per_quarter >> 16) as u8);
            out.push((microseconds_per_quarter >> 8) as u8);
            out.push(microseconds_per_quarter as u8);
        }
        SmfEvent::Channel(message) => {
            message.validate()?;
            match message {
                ChannelMessage::NoteOff {
                    channel,
                    key,
                    velocity,
                } => {
                    out.push(0x80 | channel);
                    out.push(key);
                    out.push(velocity);
                }
                ChannelMessage::NoteOn {
                    channel,
                    key,
                    velocity,
                } => {
                    out.push(0x90 | channel);
                    out.push(key);
                    out.push(velocity);
                }
                ChannelMessage::PolyPressure {
                    channel,
                    key,
                    pressure,
                } => {
                    out.push(0xA0 | channel);
                    out.push(key);
                    out.push(pressure);
                }
                ChannelMessage::ControlChange {
                    channel,
                    controller,
                    value,
                } => {
                    out.push(0xB0 | channel);
                    out.push(controller);
                    out.push(value);
                }
                ChannelMessage::ProgramChange { channel, program } => {
                    out.push(0xC0 | channel);
                    out.push(program);
                }
                ChannelMessage::ChannelPressure { channel, pressure } => {
                    out.push(0xD0 | channel);
                    out.push(pressure);
                }
                ChannelMessage::PitchBend { channel, value } => {
                    out.push(0xE0 | channel);
                    out.push((value & 0x7F) as u8);
                    out.push(((value >> 7) & 0x7F) as u8);
                }
            }
        }
    }
    Ok(())
}

/// Serializes an [`Smf`] into Standard MIDI File bytes.
///
/// Events inside each track are sorted by tick (stable); an End of Track meta
/// event is appended automatically. Format 0 requires exactly one track,
/// format 1 requires at least one. Tempo events are written where they are in
/// the model (format 1 convention: tempo track is usually track 0).
pub fn write_smf(smf: &Smf) -> Result<Vec<u8>> {
    validate_header(smf.format, smf.ppqn)?;
    if smf.format == 0 && smf.tracks.len() != 1 {
        return Err(AudioError::InvalidArgument(format!(
            "SMF format 0 requires exactly one track, got {}",
            smf.tracks.len()
        )));
    }
    if smf.format == 1 && smf.tracks.is_empty() {
        return Err(AudioError::InvalidArgument(
            "SMF format 1 requires at least one track".into(),
        ));
    }
    if smf.tracks.len() > u16::MAX as usize {
        return Err(AudioError::TooLarge(format!(
            "{} tracks do not fit in the SMF track count field",
            smf.tracks.len()
        )));
    }

    let mut out = Vec::new();
    out.extend_from_slice(b"MThd");
    out.extend_from_slice(&6u32.to_be_bytes());
    out.extend_from_slice(&smf.format.to_be_bytes());
    out.extend_from_slice(&(smf.tracks.len() as u16).to_be_bytes());
    out.extend_from_slice(&smf.ppqn.to_be_bytes());

    for track in &smf.tracks {
        let mut events: Vec<&TrackEvent> = track.events.iter().collect();
        for event in &events {
            validate_event(&event.event)?;
        }
        events.sort_by_key(|event| event.tick);

        let mut data = Vec::new();
        let mut last_tick = 0_u64;
        for event in events {
            let delta = event.tick - last_tick;
            if delta > MAX_VLQ as u64 {
                return Err(AudioError::TooLarge(format!(
                    "delta of {delta} ticks exceeds the SMF VLQ limit of {MAX_VLQ}"
                )));
            }
            write_vlq(delta as u32, &mut data);
            encode_event(&event.event, &mut data)?;
            last_tick = event.tick;
        }
        // End of Track (delta 0).
        data.extend_from_slice(&[0x00, 0xFF, 0x2F, 0x00]);
        let data_len = u32::try_from(data.len())
            .map_err(|_| AudioError::TooLarge("SMF track exceeds 4 GiB".into()))?;
        out.extend_from_slice(b"MTrk");
        out.extend_from_slice(&data_len.to_be_bytes());
        out.extend_from_slice(&data);
    }

    Ok(out)
}

/// Serializes and writes an SMF file to disk.
pub fn write_smf_file(path: impl AsRef<Path>, smf: &Smf) -> Result<()> {
    let bytes = write_smf(smf)?;
    std::fs::write(path, bytes)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn raw_file(format: u16, division: u16, tracks: &[&[u8]]) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(b"MThd");
        out.extend_from_slice(&6u32.to_be_bytes());
        out.extend_from_slice(&format.to_be_bytes());
        out.extend_from_slice(&(tracks.len() as u16).to_be_bytes());
        out.extend_from_slice(&division.to_be_bytes());
        for track in tracks {
            out.extend_from_slice(b"MTrk");
            out.extend_from_slice(&(track.len() as u32).to_be_bytes());
            out.extend_from_slice(track);
        }
        out
    }

    fn note_on(channel: u8, key: u8, velocity: u8) -> SmfEvent {
        SmfEvent::Channel(ChannelMessage::NoteOn {
            channel,
            key,
            velocity,
        })
    }

    fn note_off(channel: u8, key: u8, velocity: u8) -> SmfEvent {
        SmfEvent::Channel(ChannelMessage::NoteOff {
            channel,
            key,
            velocity,
        })
    }

    #[test]
    fn writer_emits_expected_format0_bytes() {
        let mut smf = Smf::new(0, 480).unwrap();
        let mut track = SmfTrack::new();
        track.push(0, note_on(0, 60, 100));
        track.push(480, note_off(0, 60, 64));
        smf.tracks.push(track);

        let bytes = write_smf(&smf).unwrap();
        let mut expected = Vec::new();
        expected.extend_from_slice(b"MThd");
        expected.extend_from_slice(&6u32.to_be_bytes());
        expected.extend_from_slice(&0u16.to_be_bytes()); // format 0
        expected.extend_from_slice(&1u16.to_be_bytes()); // 1 track
        expected.extend_from_slice(&480u16.to_be_bytes()); // PPQN
        expected.extend_from_slice(b"MTrk");
        expected.extend_from_slice(&13u32.to_be_bytes());
        expected.extend_from_slice(&[
            0x00, 0x90, 0x3C, 0x64, // delta 0, Note On ch0 C4 vel 100
            0x83, 0x60, 0x80, 0x3C, 0x40, // delta 480 (VLQ), Note Off C4 vel 64
            0x00, 0xFF, 0x2F, 0x00, // End of Track
        ]);
        assert_eq!(bytes, expected);
        // Standard MIDI File chunks are big-endian: external players expect
        // `00 00 00 06`, `00 00 00 01` and `01 E0` (480 PPQN), never LE words.
        assert_eq!(
            &bytes[..22],
            b"MThd\x00\x00\x00\x06\x00\x00\x00\x01\x01\xE0MTrk\x00\x00\x00\x0D"
        );
        assert_eq!(parse_smf(&bytes).unwrap(), smf);
    }

    #[test]
    fn parses_running_status_and_normalizes_velocity_zero() {
        let track = [
            0x00, 0x90, 0x3C, 0x40, // tick 0: Note On C4 vel 64 (ch0)
            0x60, 0x3C, 0x00, // tick 96: running status Note On vel 0 -> Note Off
            0x00, 0x80, 0x3C, 0x40, // tick 96: explicit Note Off vel 64
            0x81, 0x00, 0x3E, 0x50, // tick 224: running status 0x80 Note Off key 62 vel 80
            0x00, 0xFF, 0x2F, 0x00,
        ];
        let smf = parse_smf(&raw_file(0, 480, &[&track])).unwrap();
        let events = smf.channel_events();
        assert_eq!(
            events,
            vec![
                TimedChannelEvent {
                    tick: 0,
                    message: ChannelMessage::NoteOn {
                        channel: 0,
                        key: 60,
                        velocity: 64
                    }
                },
                TimedChannelEvent {
                    tick: 96,
                    message: ChannelMessage::NoteOff {
                        channel: 0,
                        key: 60,
                        velocity: 0
                    }
                },
                TimedChannelEvent {
                    tick: 96,
                    message: ChannelMessage::NoteOff {
                        channel: 0,
                        key: 60,
                        velocity: 64
                    }
                },
                TimedChannelEvent {
                    tick: 224,
                    message: ChannelMessage::NoteOff {
                        channel: 0,
                        key: 62,
                        velocity: 80
                    }
                },
            ]
        );
        assert_eq!(smf.tracks[0].events.len(), 4);
    }

    #[test]
    fn parses_all_channel_message_kinds_and_meta_sysex() {
        let mut track = Vec::new();
        // tick 0 tempo 500000 + text meta (ignored)
        track.extend_from_slice(&[0x00, 0xFF, 0x51, 0x03, 0x07, 0xA1, 0x20]);
        track.extend_from_slice(&[0x00, 0xFF, 0x01, 0x03, b'a', b'b', b'c']);
        // tick 0 SysEx length 2 payload AA BB
        track.extend_from_slice(&[0x00, 0xF0, 0x02, 0xAA, 0xBB]);
        // program change, control change, poly pressure, channel pressure, pitch bend
        track.extend_from_slice(&[0x00, 0xC1, 0x21]);
        track.extend_from_slice(&[0x00, 0xB1, 0x07, 0x64]);
        track.extend_from_slice(&[0x00, 0xA1, 0x3C, 0x30]);
        track.extend_from_slice(&[0x00, 0xD1, 0x22]);
        track.extend_from_slice(&[0x00, 0xE1, 0x00, 0x40]);
        track.extend_from_slice(&[0x00, 0xFF, 0x2F, 0x00]);
        let smf = parse_smf(&raw_file(0, 96, &[&track])).unwrap();
        let expected = vec![
            SmfEvent::Tempo {
                microseconds_per_quarter: 500_000,
            },
            SmfEvent::Channel(ChannelMessage::ProgramChange {
                channel: 1,
                program: 0x21,
            }),
            SmfEvent::Channel(ChannelMessage::ControlChange {
                channel: 1,
                controller: 7,
                value: 100,
            }),
            SmfEvent::Channel(ChannelMessage::PolyPressure {
                channel: 1,
                key: 60,
                pressure: 48,
            }),
            SmfEvent::Channel(ChannelMessage::ChannelPressure {
                channel: 1,
                pressure: 34,
            }),
            SmfEvent::Channel(ChannelMessage::PitchBend {
                channel: 1,
                value: 0x2000, // center
            }),
        ];
        let got: Vec<SmfEvent> = smf.tracks[0].events.iter().map(|e| e.event).collect();
        assert_eq!(got, expected);
        assert!(smf.tracks[0].events.iter().all(|e| e.tick == 0));
    }

    #[test]
    fn format1_merges_tracks_stably_and_collects_tempos() {
        let mut smf = Smf::new(1, 480).unwrap();
        let mut tempo_track = SmfTrack::new();
        tempo_track.push(
            0,
            SmfEvent::Tempo {
                microseconds_per_quarter: 500_000,
            },
        );
        tempo_track.push(
            480,
            SmfEvent::Tempo {
                microseconds_per_quarter: 250_000,
            },
        );
        let mut melody = SmfTrack::new();
        melody.push(480, note_on(0, 64, 90));
        melody.push(0, note_on(0, 60, 80)); // deliberately unsorted in memory
        melody.push(960, note_off(0, 64, 0));
        let mut bass = SmfTrack::new();
        bass.push(0, note_on(1, 36, 100));
        bass.push(0, note_on(1, 43, 100));
        smf.tracks = vec![tempo_track, melody, bass];

        // Roundtrip through the writer (which sorts within tracks).
        let bytes = write_smf(&smf).unwrap();
        let parsed = parse_smf(&bytes).unwrap();
        assert_eq!(parsed.format, 1);
        assert_eq!(parsed.ppqn, 480);
        assert_eq!(parsed.tracks.len(), 3);
        // Writer sorts melody track by tick.
        let melody_ticks: Vec<u64> = parsed.tracks[1].events.iter().map(|e| e.tick).collect();
        assert_eq!(melody_ticks, vec![0, 480, 960]);
        // Track 0 (tempo) events come before melody and bass at equal ticks.
        let merged = parsed.channel_events();
        let summary: Vec<(u64, u8, u8)> = merged
            .iter()
            .map(|e| match e.message {
                ChannelMessage::NoteOn { channel, key, .. } => (e.tick, channel, key),
                ChannelMessage::NoteOff { channel, key, .. } => (e.tick, channel, key),
                _ => unreachable!(),
            })
            .collect();
        assert_eq!(
            summary,
            vec![
                (0, 0, 60),
                (0, 1, 36),
                (0, 1, 43),
                (480, 0, 64),
                (960, 0, 64),
            ]
        );
        let map = parsed.tempo_map().unwrap();
        assert_eq!(map.tempo_at_tick(480), 250_000);
        assert_eq!(parsed.end_tick(), 960);
    }

    #[test]
    fn rejects_unsupported_and_malformed_headers() {
        // Format 2 and SMPTE division are unsupported, not format errors.
        let empty_track = [0x00, 0xFF, 0x2F, 0x00];
        let bytes = raw_file(2, 96, &[&empty_track]);
        assert!(matches!(parse_smf(&bytes), Err(AudioError::Unsupported(_))));
        let bytes = raw_file(1, 0xE728, &[&empty_track]); // SMPTE 25 fps / 40 ticks
        assert!(matches!(parse_smf(&bytes), Err(AudioError::Unsupported(_))));
        let bytes = raw_file(3, 96, &[&empty_track]);
        assert!(matches!(parse_smf(&bytes), Err(AudioError::Unsupported(_))));

        // Format 0 with two tracks, zero tracks, zero PPQN are format errors.
        let bytes = raw_file(0, 96, &[&empty_track, &empty_track]);
        assert!(matches!(parse_smf(&bytes), Err(AudioError::Format(_))));
        let bytes = raw_file(1, 96, &[]);
        assert!(matches!(parse_smf(&bytes), Err(AudioError::Format(_))));
        let bytes = raw_file(1, 0, &[&empty_track]);
        assert!(matches!(parse_smf(&bytes), Err(AudioError::Format(_))));

        // Wrong magic, short header, truncated header chunk.
        assert!(matches!(parse_smf(b"MThX\0\0\0\x06\0\0\0\x01\0\x60"), Err(AudioError::Format(_))));
        assert!(matches!(parse_smf(b"short"), Err(AudioError::Format(_))));
        let mut short = b"MThd".to_vec();
        short.extend_from_slice(&4u32.to_be_bytes());
        short.extend_from_slice(&[0, 0, 0, 1]);
        assert!(matches!(parse_smf(&short), Err(AudioError::Format(_))));
        // Header length 8 with 2 extra bytes accepted.
        let mut extra = b"MThd".to_vec();
        extra.extend_from_slice(&8u32.to_be_bytes());
        // Big-endian format 0, 1 track, 96 PPQN, then two padding bytes.
        extra.extend_from_slice(&[0, 0, 0, 1, 0, 96, 0xAA, 0xBB]);
        extra.extend_from_slice(b"MTrk");
        extra.extend_from_slice(&4u32.to_be_bytes());
        extra.extend_from_slice(&empty_track);
        assert_eq!(parse_smf(&extra).unwrap().ppqn, 96);

        // Wrong track chunk id and truncated track chunk.
        let mut bad = raw_file(0, 96, &[&empty_track]);
        let track_pos = bad.windows(4).position(|w| w == b"MTrk").unwrap();
        bad[track_pos] = b'X';
        assert!(matches!(parse_smf(&bad), Err(AudioError::Format(_))));
        let mut bad = raw_file(0, 96, &[&[0x00, 0x90, 0x3C]]);
        let len_pos = bad.windows(4).position(|w| w == b"MTrk").unwrap() + 4;
        bad[len_pos..len_pos + 4].copy_from_slice(&10u32.to_be_bytes());
        assert!(matches!(parse_smf(&bad), Err(AudioError::Format(_))));
    }

    #[test]
    fn rejects_malformed_track_events() {
        let bad_tracks: [(&str, &[u8]); 8] = [
            ("running status without status", &[0x00, 0x3C, 0x40, 0x00, 0xFF, 0x2F, 0x00]),
            ("data byte has high bit", &[0x00, 0x90, 0x3C, 0x80, 0x00, 0xFF, 0x2F, 0x00]),
            ("vlq too long", &[0x81, 0x80, 0x80, 0x80, 0x00, 0xFF, 0x2F, 0x00]),
            ("unexpected system byte", &[0x00, 0xF8, 0x00, 0xFF, 0x2F, 0x00]),
            ("tempo wrong length", &[0x00, 0xFF, 0x51, 0x02, 0x07, 0xA1, 0x00, 0xFF, 0x2F, 0x00]),
            ("tempo zero", &[0x00, 0xFF, 0x51, 0x03, 0x00, 0x00, 0x00, 0x00, 0xFF, 0x2F, 0x00]),
            ("truncated meta payload", &[0x00, 0xFF, 0x01, 0x05, b'a', b'b']),
            ("meta clears running status", &[0x00, 0x90, 0x3C, 0x40, 0x00, 0xFF, 0x01, 0x00, 0x10, 0x3C, 0x40, 0x00, 0xFF, 0x2F, 0x00]),
        ];
        for (name, track) in bad_tracks {
            let bytes = raw_file(0, 96, &[track]);
            let result = parse_smf(&bytes);
            assert!(
                matches!(result, Err(AudioError::Format(_))),
                "{name}: expected Format error, got {result:?}"
            );
        }

        // SysEx also clears running status.
        let track = &[
            0x00, 0xF0, 0x01, 0x7E, // SysEx, clears running status (none was set)
            0x10, 0x90, 0x3C, 0x40, // Note On after delta 16
            0x10, 0xF7, 0x01, 0x00, // escape SysEx, clears running status
            0x10, 0x3C, 0x40, // would need running status -> error
        ];
        assert!(matches!(
            parse_smf(&raw_file(0, 96, &[track])),
            Err(AudioError::Format(_))
        ));
    }

    #[test]
    fn enforces_track_and_event_limits() {
        let track = [
            0x00, 0x90, 0x3C, 0x40,
            0x00, 0x90, 0x3E, 0x40,
            0x00, 0xFF, 0x2F, 0x00,
        ];
        let bytes = raw_file(0, 96, &[&track]);
        assert!(parse_smf(&bytes).is_ok());
        let too_few_events = parse_smf_with_limits(
            &bytes,
            SmfLimits {
                max_tracks: 4,
                max_events: 2,
            },
        );
        assert!(matches!(too_few_events, Err(AudioError::TooLarge(_))));
        let too_few_tracks = parse_smf_with_limits(
            &bytes,
            SmfLimits {
                max_tracks: 0,
                max_events: 100,
            },
        );
        assert!(matches!(too_few_tracks, Err(AudioError::TooLarge(_))));

        // EOT and skipped meta events count towards the event limit.
        let only_eot = raw_file(0, 96, &[&[0x00, 0xFF, 0x2F, 0x00]]);
        assert!(parse_smf(&only_eot).is_ok());
        let limits_zero = SmfLimits {
            max_tracks: 4,
            max_events: 0,
        };
        assert!(matches!(
            parse_smf_with_limits(&only_eot, limits_zero),
            Err(AudioError::TooLarge(_))
        ));
    }

    #[test]
    fn inner_eot_ignores_trailing_track_bytes_and_missing_eot_is_tolerated() {
        let with_trailing = [0x00, 0x90, 0x3C, 0x40, 0x00, 0xFF, 0x2F, 0x00, 0xAA, 0xBB];
        let smf = parse_smf(&raw_file(0, 96, &[&with_trailing])).unwrap();
        assert_eq!(smf.tracks[0].events.len(), 1);

        let no_eot = [0x00, 0x90, 0x3C, 0x40];
        let smf = parse_smf(&raw_file(0, 96, &[&no_eot])).unwrap();
        assert_eq!(smf.tracks[0].events.len(), 1);
    }

    #[test]
    fn writer_validates_model_and_roundtrips_pitch_bend_and_tempo() {
        assert!(matches!(Smf::new(2, 480), Err(AudioError::Unsupported(_))));
        assert!(matches!(Smf::new(0, 0), Err(AudioError::InvalidArgument(_))));
        assert!(matches!(Smf::new(0, 0x8000), Err(AudioError::InvalidArgument(_))));

        // Format 0 must have exactly one track; format 1 must have at least one.
        let mut smf0 = Smf::new(0, 480).unwrap();
        assert!(matches!(write_smf(&smf0), Err(AudioError::InvalidArgument(_))));
        smf0.tracks.push(SmfTrack::new());
        smf0.tracks.push(SmfTrack::new());
        assert!(matches!(write_smf(&smf0), Err(AudioError::InvalidArgument(_))));

        let smf1 = Smf::new(1, 480).unwrap();
        assert!(matches!(write_smf(&smf1), Err(AudioError::InvalidArgument(_))));

        // Valid format 1 with tempo, pitch bend, CC, program, pressure.
        let mut smf = Smf::new(1, 480).unwrap();
        let mut conductor = SmfTrack::new();
        conductor.push(
            0,
            SmfEvent::Tempo {
                microseconds_per_quarter: 400_000,
            },
        );
        let mut channel_track = SmfTrack::new();
        channel_track.push(
            0,
            SmfEvent::Channel(ChannelMessage::ProgramChange {
                channel: 2,
                program: 33,
            }),
        );
        channel_track.push(
            10,
            SmfEvent::Channel(ChannelMessage::PitchBend {
                channel: 2,
                value: 12_345,
            }),
        );
        channel_track.push(
            20,
            SmfEvent::Channel(ChannelMessage::ControlChange {
                channel: 2,
                controller: 64,
                value: 127,
            }),
        );
        channel_track.push(
            30,
            SmfEvent::Channel(ChannelMessage::PolyPressure {
                channel: 2,
                key: 40,
                pressure: 5,
            }),
        );
        channel_track.push(
            40,
            SmfEvent::Channel(ChannelMessage::ChannelPressure {
                channel: 2,
                pressure: 9,
            }),
        );
        channel_track.push(50, note_on(2, 40, 111));
        channel_track.push(500, note_off(2, 40, 1));
        smf.tracks = vec![conductor, channel_track];
        let bytes = write_smf(&smf).unwrap();
        let parsed = parse_smf(&bytes).unwrap();
        assert_eq!(parsed, smf);

        // Invalid values fail before emitting bytes.
        for bad in [
            SmfEvent::Channel(ChannelMessage::NoteOn {
                channel: 16,
                key: 60,
                velocity: 100,
            }),
            SmfEvent::Channel(ChannelMessage::ProgramChange {
                channel: 0,
                program: 128,
            }),
            SmfEvent::Channel(ChannelMessage::PitchBend {
                channel: 0,
                value: 16_384,
            }),
            SmfEvent::Tempo {
                microseconds_per_quarter: 0,
            },
            SmfEvent::Tempo {
                microseconds_per_quarter: 0x0100_0000,
            },
        ] {
            let mut bad_smf = Smf::new(0, 480).unwrap();
            let mut track = SmfTrack::new();
            track.push(0, bad);
            bad_smf.tracks.push(track);
            assert!(
                matches!(write_smf(&bad_smf), Err(AudioError::InvalidArgument(_))),
                "expected InvalidArgument for {bad:?}"
            );
        }

        // Delta larger than the 4-byte VLQ limit fails cleanly.
        let mut huge_delta = Smf::new(0, 480).unwrap();
        let mut track = SmfTrack::new();
        track.push(0, note_on(0, 60, 100));
        track.push(0x1000_0000, note_off(0, 60, 0));
        huge_delta.tracks.push(track);
        assert!(matches!(write_smf(&huge_delta), Err(AudioError::TooLarge(_))));
    }

    #[test]
    fn note_on_velocity_zero_written_explicitly_is_read_back_as_note_off() {
        let mut smf = Smf::new(0, 96).unwrap();
        let mut track = SmfTrack::new();
        track.push(0, note_on(0, 60, 0));
        smf.tracks.push(track);
        let parsed = parse_smf(&write_smf(&smf).unwrap()).unwrap();
        assert_eq!(parsed.tracks[0].events[0].event, note_off(0, 60, 0));
    }

    #[test]
    fn file_roundtrip_via_temp_path() {
        let dir = std::env::temp_dir();
        let path = dir.join(format!(
            "dsm-audio-smf-test-{}-{}.mid",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let mut smf = Smf::new(0, 480).unwrap();
        let mut track = SmfTrack::new();
        track.push(0, note_on(0, 60, 90));
        track.push(240, note_off(0, 60, 0));
        smf.tracks.push(track);
        write_smf_file(&path, &smf).unwrap();
        let parsed = read_smf_file(&path).unwrap();
        let _ = std::fs::remove_file(&path);
        assert_eq!(parsed, smf);
    }
}
