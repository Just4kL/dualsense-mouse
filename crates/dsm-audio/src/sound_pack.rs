//! Data-only user sound packs for short, explicitly selected event cues.
//!
//! A pack contains a small UTF-8 manifest and user-supplied WAV files. It does
//! not load executable plugins, inspect games, or infer events from audio.
//! The host chooses a semantic event ID and asks the pack to prepare its cue
//! for playback.
//!
//! Manifest format:
//!
//! ```text
//! [pack]
//! id = my.menu
//! name = My Menu Sounds
//! version = 1
//!
//! [cue ui.move]
//! sample = sounds/move.wav
//! gain = 0.65
//!
//! [cue game.racing.shift]
//! sample = sounds/shift.wav
//! ```
//!
//! Sample paths are relative to the manifest directory, must stay inside that
//! directory, and currently support WAV only. Packs should contain assets the
//! pack author is permitted to use; files are loaded locally and are not copied
//! into the crate or release.

use std::collections::BTreeMap;
use std::fs;
use std::io::Read;
use std::mem::size_of;
use std::path::{Component, Path};

use crate::buffer::AudioBuffer;
use crate::error::{AudioError, Result};
use crate::flac::{decode_flac_with_options, read_flac_info, FlacDecodeOptions};
use crate::wav::{read_wav_with_options, WavReadOptions};

/// Largest accepted sound-pack manifest (256 KiB).
pub const MAX_SOUND_PACK_MANIFEST_BYTES: u64 = 256 * 1024;
/// Maximum number of cue entries in one pack.
pub const MAX_SOUND_PACK_CUES: usize = 128;
/// Largest WAV file accepted for one cue (8 MiB).
pub const MAX_SOUND_PACK_CUE_FILE_BYTES: u64 = 8 * 1024 * 1024;
/// Maximum decoded PCM memory retained by one loaded pack (128 MiB).
pub const MAX_SOUND_PACK_DECODED_BYTES: usize = 128 * 1024 * 1024;
/// Maximum duration of one short-form event cue.
pub const MAX_SOUND_CUE_DURATION_SECONDS: f64 = 30.0;
/// Maximum source rate accepted for a cue.
pub const MAX_SOUND_CUE_SAMPLE_RATE: u32 = 192_000;

const MAX_PACK_ID_BYTES: usize = 64;
const MAX_EVENT_ID_BYTES: usize = 96;
const MAX_PACK_NAME_BYTES: usize = 128;
const MAX_PACK_METADATA_BYTES: usize = 256;

/// Stable metadata declared by a sound-pack manifest.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SoundPackInfo {
    id: String,
    name: String,
    version: u16,
    provenance: Option<String>,
    license: Option<String>,
}

impl SoundPackInfo {
    /// Stable, lower-case pack identifier.
    pub fn id(&self) -> &str {
        &self.id
    }

    /// User-facing pack name.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Manifest format version (currently `1`).
    pub fn version(&self) -> u16 {
        self.version
    }

    /// Optional user-declared source/provenance note.
    pub fn provenance(&self) -> Option<&str> {
        self.provenance.as_deref()
    }

    /// Optional user-declared license or usage restriction.
    pub fn license(&self) -> Option<&str> {
        self.license.as_deref()
    }
}

/// One prepared event cue loaded from a user WAV file.
#[derive(Clone, Debug, PartialEq)]
pub struct SoundCue {
    event_id: String,
    sample: AudioBuffer,
    gain: f32,
}

impl SoundCue {
    /// Event ID selected by the host, such as `ui.move` or
    /// `game.racing.drift_start`.
    pub fn event_id(&self) -> &str {
        &self.event_id
    }

    /// Source PCM as decoded from the pack.
    pub fn sample(&self) -> &AudioBuffer {
        &self.sample
    }

    /// Pack-level linear gain (`0.0..=1.0`).
    pub fn gain(&self) -> f32 {
        self.gain
    }

    /// Creates a playback-ready copy with pack gain and a conservative
    /// `0.95` sample-peak ceiling. Call on a control/preparation thread, not
    /// from a real-time render callback.
    pub fn render(&self) -> Result<AudioBuffer> {
        let peak = self.sample.peak();
        let ceiling_gain = if peak > 0.95 { 0.95 / peak } else { 1.0 };
        let scale = self.gain * ceiling_gain;
        let samples = self
            .sample
            .samples()
            .iter()
            .map(|&sample| sample * scale)
            .collect();
        AudioBuffer::new(self.sample.sample_rate(), self.sample.channels(), samples)
    }
}

/// A bounded, data-only collection of user-provided event sounds.
#[derive(Clone, Debug, PartialEq)]
pub struct SoundPack {
    info: SoundPackInfo,
    cues: BTreeMap<String, SoundCue>,
}

impl SoundPack {
    /// Loads a sound pack from a UTF-8 manifest.
    ///
    /// Cue files are resolved relative to the manifest's directory. Absolute
    /// paths, parent traversal, files outside the pack directory, symlink cue
    /// files, unsupported formats, oversized files and malformed metadata are
    /// rejected before a cue can be selected.
    pub fn load_manifest(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref();
        let metadata = fs::metadata(path)?;
        if metadata.len() > MAX_SOUND_PACK_MANIFEST_BYTES {
            return Err(AudioError::TooLarge(format!(
                "sound-pack manifest is {} bytes, limit is {MAX_SOUND_PACK_MANIFEST_BYTES}",
                metadata.len()
            )));
        }
        let mut file = fs::File::open(path)?;
        let mut bytes = Vec::new();
        file.by_ref()
            .take(MAX_SOUND_PACK_MANIFEST_BYTES + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() as u64 > MAX_SOUND_PACK_MANIFEST_BYTES {
            return Err(AudioError::TooLarge(format!(
                "sound-pack manifest exceeds {MAX_SOUND_PACK_MANIFEST_BYTES} bytes"
            )));
        }
        let text = String::from_utf8(bytes).map_err(|err| {
            AudioError::Format(format!(
                "sound-pack manifest {} is not valid UTF-8: {err}",
                path.display()
            ))
        })?;
        let root = path
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .canonicalize()?;
        let (info, cue_builders) = parse_manifest(&text)?;

        if cue_builders.is_empty() {
            return Err(AudioError::Format(
                "sound-pack manifest defines no cues".into(),
            ));
        }
        if cue_builders.len() > MAX_SOUND_PACK_CUES {
            return Err(AudioError::TooLarge(format!(
                "sound pack defines {} cues, limit is {MAX_SOUND_PACK_CUES}",
                cue_builders.len()
            )));
        }

        let mut cues = BTreeMap::new();
        let mut decoded_bytes = 0usize;
        for builder in cue_builders {
            let remaining_bytes = MAX_SOUND_PACK_DECODED_BYTES - decoded_bytes;
            let sample = load_cue_sample(&root, &builder.sample, remaining_bytes)?;
            let cue_bytes = sample
                .samples()
                .len()
                .checked_mul(size_of::<f32>())
                .ok_or_else(|| AudioError::TooLarge("decoded cue size overflow".into()))?;
            decoded_bytes = decoded_bytes
                .checked_add(cue_bytes)
                .ok_or_else(|| AudioError::TooLarge("decoded sound-pack size overflow".into()))?;
            if decoded_bytes > MAX_SOUND_PACK_DECODED_BYTES {
                return Err(AudioError::TooLarge(format!(
                    "decoded sound pack exceeds {MAX_SOUND_PACK_DECODED_BYTES} bytes"
                )));
            }

            let cue = SoundCue {
                event_id: builder.event_id.clone(),
                sample,
                gain: builder.gain.unwrap_or(1.0),
            };
            if cues.insert(builder.event_id.clone(), cue).is_some() {
                return Err(AudioError::Format(format!(
                    "sound-pack manifest defines cue '{}' more than once",
                    builder.event_id
                )));
            }
        }

        Ok(Self { info, cues })
    }

    /// Pack metadata.
    pub fn info(&self) -> &SoundPackInfo {
        &self.info
    }

    /// Number of loaded cues.
    pub fn len(&self) -> usize {
        self.cues.len()
    }

    /// True when the pack contains no cues.
    pub fn is_empty(&self) -> bool {
        self.cues.is_empty()
    }

    /// Looks up a cue by its explicit semantic event ID.
    pub fn cue(&self, event_id: &str) -> Option<&SoundCue> {
        self.cues.get(event_id)
    }

    /// Iterates over cues in stable event-ID order.
    pub fn iter(&self) -> impl Iterator<Item = (&str, &SoundCue)> {
        self.cues
            .iter()
            .map(|(event_id, cue)| (event_id.as_str(), cue))
    }

    /// Renders one selected cue, or returns `None` when the pack does not map
    /// the requested event. This does not open an output device.
    pub fn render_event(&self, event_id: &str) -> Result<Option<AudioBuffer>> {
        self.cue(event_id).map(SoundCue::render).transpose()
    }
}

enum PendingSection {
    Pack(PackBuilder),
    Cue(CueBuilder),
}

struct PackBuilder {
    line: usize,
    id: Option<String>,
    name: Option<String>,
    version: Option<u16>,
    provenance: Option<String>,
    license: Option<String>,
}

struct CueBuilder {
    line: usize,
    event_id: String,
    sample: Option<String>,
    gain: Option<f32>,
}

impl PackBuilder {
    fn new(line: usize) -> Self {
        Self {
            line,
            id: None,
            name: None,
            version: None,
            provenance: None,
            license: None,
        }
    }

    fn set(&mut self, key: &str, value: &str, line: usize) -> Result<()> {
        match key {
            "id" => set_string_once(&mut self.id, key, value, line),
            "name" => set_string_once(&mut self.name, key, value, line),
            "version" => {
                set_once(&mut self.version, key, value.parse::<u16>().ok(), line)
            }
            "provenance" => set_string_once(&mut self.provenance, key, value, line),
            "license" => set_string_once(&mut self.license, key, value, line),
            _ => Err(unknown_key("pack", key, line)),
        }
    }

    fn build(self) -> Result<SoundPackInfo> {
        let id = self.id.ok_or_else(|| missing_key("pack", "id", self.line))?;
        let name = self
            .name
            .ok_or_else(|| missing_key("pack", "name", self.line))?;
        let version = self
            .version
            .ok_or_else(|| missing_key("pack", "version", self.line))?;
        let provenance = validate_optional_metadata(self.provenance, "provenance", self.line)?;
        let license = validate_optional_metadata(self.license, "license", self.line)?;

        if !valid_identifier(&id, MAX_PACK_ID_BYTES) {
            return Err(AudioError::Format(format!(
                "sound-pack manifest line {}: pack id must be a lower-case ASCII identifier",
                self.line
            )));
        }
        if name.trim().is_empty()
            || name.len() > MAX_PACK_NAME_BYTES
            || name.chars().any(char::is_control)
        {
            return Err(AudioError::Format(format!(
                "sound-pack manifest line {}: pack name must be 1..={MAX_PACK_NAME_BYTES} printable bytes",
                self.line
            )));
        }
        if version != 1 {
            return Err(AudioError::Unsupported(format!(
                "sound-pack manifest version {version} is not supported (expected 1)"
            )));
        }

        Ok(SoundPackInfo {
            id,
            name,
            version,
            provenance,
            license,
        })
    }
}

impl CueBuilder {
    fn new(line: usize, event_id: String) -> Self {
        Self {
            line,
            event_id,
            sample: None,
            gain: None,
        }
    }

    fn set(&mut self, key: &str, value: &str, line: usize) -> Result<()> {
        match key {
            "sample" => set_string_once(&mut self.sample, key, value, line),
            "gain" => {
                if self.gain.is_some() {
                    return Err(duplicate_key(key, line));
                }
                let gain = value.parse::<f32>().map_err(|_| {
                    AudioError::Format(format!(
                        "sound-pack manifest line {line}: invalid number {value:?} for '{key}'"
                    ))
                })?;
                if !gain.is_finite() || !(0.0..=1.0).contains(&gain) {
                    return Err(AudioError::Format(format!(
                        "sound-pack manifest line {line}: gain must be finite and in 0.0..=1.0"
                    )));
                }
                self.gain = Some(gain);
                Ok(())
            }
            _ => Err(unknown_key("cue", key, line)),
        }
    }

    fn build(self) -> Result<PendingCue> {
        let sample = self
            .sample
            .ok_or_else(|| missing_key("cue", "sample", self.line))?;
        Ok(PendingCue {
            event_id: self.event_id,
            sample,
            gain: self.gain,
        })
    }
}

struct PendingCue {
    event_id: String,
    sample: String,
    gain: Option<f32>,
}

fn parse_manifest(text: &str) -> Result<(SoundPackInfo, Vec<PendingCue>)> {
    let mut current: Option<PendingSection> = None;
    let mut info: Option<SoundPackInfo> = None;
    let mut cues = Vec::new();

    for (index, raw_line) in text.lines().enumerate() {
        let line_number = index + 1;
        let line = raw_line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }

        if line.starts_with('[') && line.ends_with(']') {
            finish_section(current.take(), &mut info, &mut cues)?;
            let title = line[1..line.len() - 1].trim();
            if title.eq_ignore_ascii_case("pack") {
                if info.is_some() {
                    return Err(AudioError::Format(format!(
                        "sound-pack manifest line {line_number}: duplicate [pack] section"
                    )));
                }
                current = Some(PendingSection::Pack(PackBuilder::new(line_number)));
            } else if let Some(event_id) = title.strip_prefix("cue ") {
                if info.is_none() {
                    return Err(AudioError::Format(format!(
                        "sound-pack manifest line {line_number}: [pack] must appear before cue sections"
                    )));
                }
                let event_id = event_id.trim().to_owned();
                if !valid_identifier(&event_id, MAX_EVENT_ID_BYTES) {
                    return Err(AudioError::Format(format!(
                        "sound-pack manifest line {line_number}: invalid cue event id {event_id:?}"
                    )));
                }
                if cues.len() >= MAX_SOUND_PACK_CUES {
                    return Err(AudioError::TooLarge(format!(
                        "sound pack exceeds {MAX_SOUND_PACK_CUES} cues"
                    )));
                }
                current = Some(PendingSection::Cue(CueBuilder::new(line_number, event_id)));
            } else {
                return Err(AudioError::Format(format!(
                    "sound-pack manifest line {line_number}: expected [pack] or [cue event.id]"
                )));
            }
            continue;
        }

        let (key, value) = line.split_once('=').ok_or_else(|| {
            AudioError::Format(format!(
                "sound-pack manifest line {line_number}: expected 'key = value'"
            ))
        })?;
        let key = key.trim().to_ascii_lowercase();
        let value = value.trim();
        if key.is_empty() || value.is_empty() {
            return Err(AudioError::Format(format!(
                "sound-pack manifest line {line_number}: key and value must be non-empty"
            )));
        }
        match current.as_mut() {
            Some(PendingSection::Pack(section)) => section.set(&key, value, line_number)?,
            Some(PendingSection::Cue(section)) => section.set(&key, value, line_number)?,
            None => {
                return Err(AudioError::Format(format!(
                    "sound-pack manifest line {line_number}: key/value appears outside a section"
                )))
            }
        }
    }

    finish_section(current, &mut info, &mut cues)?;
    let info = info.ok_or_else(|| AudioError::Format("missing [pack] section".into()))?;
    Ok((info, cues))
}

fn finish_section(
    section: Option<PendingSection>,
    info: &mut Option<SoundPackInfo>,
    cues: &mut Vec<PendingCue>,
) -> Result<()> {
    match section {
        Some(PendingSection::Pack(builder)) => {
            if info.is_some() {
                return Err(AudioError::Format(
                    "sound-pack manifest defines [pack] more than once".into(),
                ));
            }
            *info = Some(builder.build()?);
        }
        Some(PendingSection::Cue(builder)) => cues.push(builder.build()?),
        None => {}
    }
    Ok(())
}

fn load_cue_sample(root: &Path, sample: &str, remaining_bytes: usize) -> Result<AudioBuffer> {
    let relative = Path::new(sample);
    if relative.is_absolute()
        || relative.components().any(|component| {
            !matches!(component, Component::Normal(_))
        })
    {
        return Err(AudioError::Format(format!(
            "sound-pack sample path {sample:?} must be a relative path inside the pack"
        )));
    }
    let extension = relative
        .extension()
        .and_then(|extension| extension.to_str())
        .map(str::to_ascii_lowercase);
    if !matches!(extension.as_deref(), Some("wav" | "flac")) {
        return Err(AudioError::Unsupported(format!(
            "sound-pack sample {sample:?}: only WAV and native FLAC cues are supported"
        )));
    }

    let path = root.join(relative);
    let metadata = fs::symlink_metadata(&path).map_err(|err| {
        AudioError::Format(format!("cannot access sound-pack sample {sample:?}: {err}"))
    })?;
    if metadata.file_type().is_symlink() || !metadata.is_file() {
        return Err(AudioError::Format(format!(
            "sound-pack sample {sample:?} must be a regular, non-symlink file"
        )));
    }
    if metadata.len() > MAX_SOUND_PACK_CUE_FILE_BYTES {
        return Err(AudioError::TooLarge(format!(
            "sound-pack sample {sample:?} is {} bytes, limit is {MAX_SOUND_PACK_CUE_FILE_BYTES}",
            metadata.len()
        )));
    }

    let canonical = path.canonicalize().map_err(|err| {
        AudioError::Format(format!("cannot resolve sound-pack sample {sample:?}: {err}"))
    })?;
    if !canonical.starts_with(root) {
        return Err(AudioError::Format(format!(
            "sound-pack sample {sample:?} resolves outside the pack directory"
        )));
    }

    let mut file = fs::File::open(&canonical)?;
    let mut bytes = Vec::new();
    file.by_ref()
        .take(MAX_SOUND_PACK_CUE_FILE_BYTES + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_SOUND_PACK_CUE_FILE_BYTES {
        return Err(AudioError::TooLarge(format!(
            "sound-pack sample {sample:?} exceeds {MAX_SOUND_PACK_CUE_FILE_BYTES} bytes"
        )));
    }
    let buffer = match extension.as_deref() {
        Some("wav") => read_wav_with_options(
            bytes.as_slice(),
            WavReadOptions::with_max_data_bytes(MAX_SOUND_PACK_CUE_FILE_BYTES),
        )?,
        Some("flac") => {
            let info = read_flac_info(&bytes)?;
            if info.sample_rate > MAX_SOUND_CUE_SAMPLE_RATE {
                return Err(AudioError::Unsupported(format!(
                    "sound-pack sample {sample:?} uses {} Hz, limit is {MAX_SOUND_CUE_SAMPLE_RATE} Hz",
                    info.sample_rate
                )));
            }
            if let Some(frames) = info.total_samples {
                if usize::try_from(frames)
                    .ok()
                    .and_then(|frames| frames.checked_mul(info.channels as usize))
                    .and_then(|samples| samples.checked_mul(size_of::<f32>()))
                    .is_some_and(|decoded_bytes| decoded_bytes > remaining_bytes)
                {
                    return Err(AudioError::TooLarge(format!(
                        "sound-pack FLAC sample {sample:?} exceeds the remaining decoded-memory budget"
                    )));
                }
            }
            let max_decoded_samples = remaining_bytes / size_of::<f32>();
            if max_decoded_samples == 0 {
                return Err(AudioError::TooLarge(
                    "sound pack reached its decoded-memory limit".into(),
                ));
            }
            decode_flac_with_options(
                &bytes,
                FlacDecodeOptions::with_max_decoded_samples(max_decoded_samples),
            )?
            .audio
        }
        _ => unreachable!("extension was validated above"),
    };
    if buffer.is_empty() {
        return Err(AudioError::Format(format!(
            "sound-pack sample {sample:?} is empty"
        )));
    }
    if buffer.sample_rate() > MAX_SOUND_CUE_SAMPLE_RATE {
        return Err(AudioError::Unsupported(format!(
            "sound-pack sample {sample:?} uses {} Hz, limit is {MAX_SOUND_CUE_SAMPLE_RATE} Hz",
            buffer.sample_rate()
        )));
    }
    if buffer.duration_seconds() > MAX_SOUND_CUE_DURATION_SECONDS {
        return Err(AudioError::TooLarge(format!(
            "sound-pack sample {sample:?} is {:.2} seconds, limit is {MAX_SOUND_CUE_DURATION_SECONDS:.0} seconds",
            buffer.duration_seconds()
        )));
    }
    Ok(buffer)
}

fn valid_identifier(value: &str, max_bytes: usize) -> bool {
    if value.is_empty() || value.len() > max_bytes || !value.is_ascii() {
        return false;
    }
    value.split('.').all(|segment| {
        let bytes = segment.as_bytes();
        !bytes.is_empty()
            && bytes.first().is_some_and(u8::is_ascii_alphanumeric)
            && bytes.last().is_some_and(u8::is_ascii_alphanumeric)
            && bytes
                .iter()
                .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'-' | b'_'))
    })
}

fn set_string_once(slot: &mut Option<String>, key: &str, value: &str, line: usize) -> Result<()> {
    if slot.is_some() {
        return Err(duplicate_key(key, line));
    }
    *slot = Some(value.to_owned());
    Ok(())
}

fn validate_optional_metadata(
    value: Option<String>,
    key: &str,
    line: usize,
) -> Result<Option<String>> {
    if let Some(value) = &value {
        if value.trim().is_empty()
            || value.len() > MAX_PACK_METADATA_BYTES
            || value.chars().any(char::is_control)
        {
            return Err(AudioError::Format(format!(
                "sound-pack manifest line {line}: '{key}' must be 1..={MAX_PACK_METADATA_BYTES} printable bytes"
            )));
        }
    }
    Ok(value)
}

fn set_once<T>(
    slot: &mut Option<T>,
    key: &str,
    parsed: Option<T>,
    line: usize,
) -> Result<()> {
    if slot.is_some() {
        return Err(duplicate_key(key, line));
    }
    *slot = Some(parsed.ok_or_else(|| {
        AudioError::Format(format!(
            "sound-pack manifest line {line}: invalid value for '{key}'"
        ))
    })?);
    Ok(())
}

fn duplicate_key(key: &str, line: usize) -> AudioError {
    AudioError::Format(format!(
        "sound-pack manifest line {line}: duplicate key '{key}' in one section"
    ))
}

fn unknown_key(section: &str, key: &str, line: usize) -> AudioError {
    AudioError::Format(format!(
        "sound-pack manifest line {line}: unknown {section} key '{key}'"
    ))
}

fn missing_key(section: &str, key: &str, line: usize) -> AudioError {
    AudioError::Format(format!(
        "sound-pack manifest {section} section at line {line} is missing '{key}'"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::flac::encode_flac;
    use crate::sample::SampleFormat;
    use crate::wav::{encode_wav, WavWriteOptions};
    use std::path::PathBuf;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            let path = std::env::temp_dir().join(format!(
                "dsm-audio-sound-pack-{tag}-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn write_wav(dir: &Path, relative: &str, buffer: &AudioBuffer, format: SampleFormat) {
        let path = dir.join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let bytes = encode_wav(buffer, format, WavWriteOptions::default()).unwrap();
        fs::write(path, bytes).unwrap();
    }

    fn write_manifest(dir: &Path, contents: &str) -> PathBuf {
        let path = dir.join("soundpack.txt");
        fs::write(&path, contents).unwrap();
        path
    }

    const HEADER: &str = "[pack]\nid = test.menu\nname = Test Menu Sounds\nversion = 1\nprovenance = generated test fixture\nlicense = internal test-only\n\n";

    #[test]
    fn loads_user_cues_and_prepares_bounded_playback_buffers() {
        let dir = TempDir::new("load");
        write_wav(
            dir.path(),
            "sounds/move.wav",
            &AudioBuffer::mono(48_000, vec![0.4, -0.4, 0.2]).unwrap(),
            SampleFormat::I16,
        );
        let manifest = format!(
            "{HEADER}[cue ui.move]\nsample = sounds/move.wav\ngain = 0.5\n"
        );
        let pack = SoundPack::load_manifest(write_manifest(dir.path(), &manifest)).unwrap();

        assert_eq!(pack.info().id(), "test.menu");
        assert_eq!(pack.info().name(), "Test Menu Sounds");
        assert_eq!(pack.info().version(), 1);
        assert_eq!(pack.info().provenance(), Some("generated test fixture"));
        assert_eq!(pack.info().license(), Some("internal test-only"));
        assert_eq!(pack.len(), 1);
        assert_eq!(pack.cue("ui.move").unwrap().gain(), 0.5);
        assert!(pack.cue("ui.confirm").is_none());
        let rendered = pack.render_event("ui.move").unwrap().unwrap();
        assert_eq!(rendered.sample_rate(), 48_000);
        assert_eq!(rendered.channels(), 1);
        assert!((rendered.samples()[0] - 0.2).abs() < 0.0001);
        assert!(pack.render_event("ui.confirm").unwrap().is_none());
    }

    #[test]
    fn rendered_cue_applies_a_safe_peak_ceiling() {
        let dir = TempDir::new("peak");
        write_wav(
            dir.path(),
            "hot.wav",
            &AudioBuffer::mono(48_000, vec![1.2, -1.2, 0.2]).unwrap(),
            SampleFormat::F32,
        );
        let manifest = format!("{HEADER}[cue ui.confirm]\nsample = hot.wav\n");
        let pack = SoundPack::load_manifest(write_manifest(dir.path(), &manifest)).unwrap();
        let rendered = pack.render_event("ui.confirm").unwrap().unwrap();
        assert!(rendered.peak() <= 0.95001, "peak {}", rendered.peak());
    }

    #[test]
    fn loads_native_flac_cues() {
        let dir = TempDir::new("flac");
        let source = AudioBuffer::mono(44_100, vec![0.1, -0.1, 0.3, -0.3]).unwrap();
        let flac = encode_flac(&source).unwrap();
        fs::write(dir.path().join("cue.flac"), flac).unwrap();
        let manifest = format!("{HEADER}[cue ui.confirm]\nsample = cue.flac\n");
        let pack = SoundPack::load_manifest(write_manifest(dir.path(), &manifest)).unwrap();
        let cue = pack.cue("ui.confirm").unwrap();

        assert_eq!(cue.sample().sample_rate(), 44_100);
        assert_eq!(cue.sample().channels(), 1);
        assert_eq!(cue.sample().frames(), source.frames());
        assert!(cue
            .sample()
            .samples()
            .iter()
            .zip(source.samples())
            .all(|(&actual, &expected)| (actual - expected).abs() < 0.0001));
    }

    #[test]
    fn rejects_unsafe_paths_unknown_keys_duplicates_and_bad_gain() {
        let dir = TempDir::new("reject");
        write_wav(
            dir.path(),
            "tone.wav",
            &AudioBuffer::mono(48_000, vec![0.1, -0.1]).unwrap(),
            SampleFormat::I16,
        );
        let cases = [
            (
                "parent traversal",
                format!("{HEADER}[cue ui.move]\nsample = ../tone.wav\n"),
            ),
            (
                "absolute path",
                format!("{HEADER}[cue ui.move]\nsample = C:/outside.wav\n"),
            ),
            (
                "unsupported file type",
                format!("{HEADER}[cue ui.move]\nsample = tone.mp3\n"),
            ),
            (
                "unknown key",
                format!("{HEADER}[cue ui.move]\nsample = tone.wav\ncommand = run\n"),
            ),
            (
                "duplicate key",
                format!("{HEADER}[cue ui.move]\nsample = tone.wav\ngain = 0.5\ngain = 0.4\n"),
            ),
            (
                "invalid gain",
                format!("{HEADER}[cue ui.move]\nsample = tone.wav\ngain = NaN\n"),
            ),
        ];
        let manifest_path = dir.path().join("soundpack.txt");
        for (name, contents) in cases {
            fs::write(&manifest_path, contents).unwrap();
            assert!(
                SoundPack::load_manifest(&manifest_path).is_err(),
                "{name} should be rejected"
            );
        }
    }

    #[test]
    fn rejects_duplicate_event_ids_and_missing_pack_metadata() {
        let dir = TempDir::new("duplicate");
        write_wav(
            dir.path(),
            "tone.wav",
            &AudioBuffer::mono(48_000, vec![0.1, -0.1]).unwrap(),
            SampleFormat::I16,
        );
        let duplicate = format!(
            "{HEADER}[cue ui.move]\nsample = tone.wav\n\n[cue ui.move]\nsample = tone.wav\n"
        );
        let manifest_path = write_manifest(dir.path(), &duplicate);
        assert!(matches!(
            SoundPack::load_manifest(&manifest_path),
            Err(AudioError::Format(_))
        ));

        fs::write(
            &manifest_path,
            "[pack]\nid = test.menu\nversion = 1\n\n[cue ui.move]\nsample = tone.wav\n",
        )
        .unwrap();
        assert!(matches!(
            SoundPack::load_manifest(&manifest_path),
            Err(AudioError::Format(_))
        ));
    }

    #[test]
    fn enforces_manifest_size_limit() {
        let dir = TempDir::new("size");
        let path = dir.path().join("soundpack.txt");
        let oversized = format!("#{}", "x".repeat(MAX_SOUND_PACK_MANIFEST_BYTES as usize));
        fs::write(&path, oversized).unwrap();
        assert!(matches!(
            SoundPack::load_manifest(&path),
            Err(AudioError::TooLarge(_))
        ));
    }
}
