//! Animated UI skins ("skins" like classic WinAMP, but declarative and safe).
//!
//! A skin is a strict JSON manifest (`skin.json`) plus inert assets (sanitised
//! SVG / raster images). No executable code, HTML, network URLs or scripts are
//! accepted. The trusted frontend runtime (`src/ui/skins.js`) renders layers
//! and reactions from the manifest; the Audio Engine renders the skin
//! soundscape (ambient, UI sounds, spatial reactions, splash, power on/off).

use std::collections::BTreeMap;
use std::fs;
use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};

use dsm_audio::{AudioBuffer, Limiter};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

pub const SKIN_SCHEMA_VERSION: u32 = 1;
pub const DEFAULT_SKIN_ID: &str = "default";
pub const BUILTIN_SKIN_ID: &str = "vice-pastel";
pub const BUILTIN_SKIN_IDS: [&str; 2] = ["vice-pastel", "aurora-glass"];
pub const MAX_SKIN_ZIP_BYTES: usize = 8 * 1024 * 1024;
pub const MAX_SKIN_UNPACKED_BYTES: usize = 12 * 1024 * 1024;
pub const MAX_SKIN_FILES: usize = 48;
pub const MAX_SKIN_ASSET_BYTES: usize = 3 * 1024 * 1024;
pub const MAX_SKIN_LAYERS: usize = 24;
pub const MAX_SKIN_REACTIONS: usize = 32;
pub const MAX_SKIN_SVG_BYTES: usize = 1024 * 1024;
pub const MAX_RASTER_PIXELS: u64 = 16_000_000;

const BUILTIN_MANIFEST: &str = include_str!("../assets/skins/vice-pastel/skin.json");
const BUILTIN_PALMS: &str = include_str!("../assets/skins/vice-pastel/palms.svg");
const BUILTIN_CRUISER: &str = include_str!("../assets/skins/vice-pastel/cruiser.svg");
const BUILTIN_SIGN: &str = include_str!("../assets/skins/vice-pastel/vice-sign.svg");
const BUILTIN_AURORA_MANIFEST: &str = include_str!("../assets/skins/aurora-glass/skin.json");
const BUILTIN_AURORA_ORB: &str = include_str!("../assets/skins/aurora-glass/aurora-orb.svg");

pub const LAYER_KINDS: [&str; 12] = [
    "sky", "sun", "clouds", "ocean", "grid", "palms", "image", "particles", "scanlines",
    "vignette", "aurora", "glow",
];
pub const BLEND_MODES: [&str; 4] = ["normal", "screen", "overlay", "soft-light"];
pub const REACTION_TRIGGERS: [&str; 21] = [
    "button-cross",
    "button-circle",
    "button-triangle",
    "button-square",
    "button-l1",
    "button-r1",
    "button-l2",
    "button-r2",
    "button-any",
    "stick-left",
    "stick-right",
    "screen-change",
    "hover",
    "click",
    "battery-low",
    "charging",
    "startup",
    "power-on",
    "power-off",
    "ambient",
    "idle",
];
pub const REACTION_EFFECTS: [&str; 9] = [
    "ripple",
    "glow-pulse",
    "parallax-tilt",
    "color-flash",
    "particle-burst",
    "palm-sway",
    "screen-shimmer",
    "scan-sweep",
    "neon-flicker",
];
pub const AUDIO_STYLES: [&str; 8] = [
    "vice-sunset", "vice-splash", "vice-power-on", "vice-power-off",
    "aurora-flow", "aurora-splash", "aurora-power-on", "aurora-power-off",
];

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct SkinPalette {
    pub bg: String,
    pub bg2: String,
    pub surface: String,
    pub accent: String,
    pub accent2: String,
    pub text: String,
    pub muted: String,
    pub glow: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct SkinLayer {
    pub id: String,
    pub kind: String,
    pub depth: f32,
    pub opacity: f32,
    pub speed: f32,
    #[serde(default)]
    pub color_a: Option<String>,
    #[serde(default)]
    pub color_b: Option<String>,
    #[serde(default)]
    pub color_c: Option<String>,
    #[serde(default)]
    pub asset: Option<String>,
    #[serde(default)]
    pub blend: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct SkinReaction {
    pub trigger: String,
    pub effect: String,
    #[serde(default)]
    pub target: Option<String>,
    #[serde(default = "default_strength")]
    pub strength: f32,
}

fn default_strength() -> f32 {
    1.0
}

fn default_true() -> bool {
    true
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct SkinAudio {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub ambient: Option<String>,
    #[serde(default = "default_true")]
    pub ui: bool,
    #[serde(default = "default_true")]
    pub spatial: bool,
    #[serde(default)]
    pub splash: Option<String>,
    #[serde(default)]
    pub power_on: Option<String>,
    #[serde(default)]
    pub power_off: Option<String>,
    #[serde(default)]
    pub bpm: Option<u16>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct SkinManifest {
    pub schema_version: u32,
    pub id: String,
    pub name: String,
    pub version: String,
    pub author: String,
    #[serde(default)]
    pub description_ru: String,
    #[serde(default)]
    pub description_en: String,
    pub license: String,
    #[serde(default)]
    pub min_app_version: Option<String>,
    pub palette: SkinPalette,
    pub layers: Vec<SkinLayer>,
    pub reactions: Vec<SkinReaction>,
    #[serde(default)]
    pub audio: Option<SkinAudio>,
}

#[derive(Clone, Debug)]
pub struct SkinSummary {
    pub manifest: SkinManifest,
    pub builtin: bool,
}

fn valid_slug(id: &str) -> bool {
    let b = id.as_bytes();
    !b.is_empty()
        && b.len() <= 32
        && b[0].is_ascii_lowercase()
        && b.iter()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'-')
}

fn valid_version(v: &str) -> bool {
    !v.is_empty()
        && v.len() <= 24
        && v.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-' || c == '_')
}

fn valid_hex_color(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 7 && b[0] == b'#' && b[1..].iter().all(|c| c.is_ascii_hexdigit())
}

fn valid_asset_name(name: &str) -> bool {
    let b = name.as_bytes();
    !b.is_empty()
        && b.len() <= 80
        && b[0].is_ascii_lowercase()
        && b.iter()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'.' || *c == b'-' || *c == b'_')
        && !name.contains("..")
        && match name.rsplit_once('.') {
            Some((stem, ext)) => {
                !stem.is_empty()
                    && matches!(ext, "svg" | "png" | "gif" | "webp")
            }
            None => false,
        }
}

fn valid_text(s: &str, max: usize) -> bool {
    !s.is_empty() && s.chars().count() <= max && !s.chars().any(|c| c.is_control())
}

impl SkinManifest {
    pub fn validate(&self) -> Result<(), String> {
        if self.schema_version != SKIN_SCHEMA_VERSION {
            return Err(format!(
                "Неподдерживаемая версия схемы шкурки: {} (нужна {SKIN_SCHEMA_VERSION})",
                self.schema_version
            ));
        }
        if !valid_slug(&self.id) {
            return Err("id шкурки: допустимы a-z, 0-9 и дефис (2..=32)".into());
        }
        if self.id == DEFAULT_SKIN_ID {
            return Err("id 'default' зарезервирован".into());
        }
        if !valid_text(&self.name, 60) || !valid_version(&self.version) || !valid_text(&self.author, 60)
            || !valid_text(&self.license, 80)
        {
            return Err("Некорректные name/version/author/license шкурки".into());
        }
        if self.description_ru.chars().count() > 240 || self.description_en.chars().count() > 240 {
            return Err("Описание шкурки длиннее 240 символов".into());
        }
        if let Some(v) = &self.min_app_version {
            if !valid_version(v) {
                return Err("Некорректный min_app_version".into());
            }
        }
        for (name, color) in [
            ("bg", &self.palette.bg),
            ("bg2", &self.palette.bg2),
            ("surface", &self.palette.surface),
            ("accent", &self.palette.accent),
            ("accent2", &self.palette.accent2),
            ("text", &self.palette.text),
            ("muted", &self.palette.muted),
            ("glow", &self.palette.glow),
        ] {
            if !valid_hex_color(color) {
                return Err(format!("Цвет палитры {name} должен быть #RRGGBB"));
            }
        }
        if self.layers.is_empty() || self.layers.len() > MAX_SKIN_LAYERS {
            return Err(format!("Слоёв шкурки должно быть 1..={MAX_SKIN_LAYERS}"));
        }
        let mut ids = Vec::new();
        let mut assets = BTreeMap::new();
        for (i, layer) in self.layers.iter().enumerate() {
            if !valid_slug(&layer.id) || ids.contains(&layer.id) {
                return Err(format!("Слой {i}: некорректный или повторный id"));
            }
            ids.push(layer.id.clone());
            if !LAYER_KINDS.contains(&layer.kind.as_str()) {
                return Err(format!("Слой {}: неизвестный тип {:?}", layer.id, layer.kind));
            }
            if !layer.depth.is_finite() || !(-1.0..=2.5).contains(&layer.depth) {
                return Err(format!("Слой {}: depth вне -1..2.5", layer.id));
            }
            if !layer.opacity.is_finite() || !(0.0..=1.0).contains(&layer.opacity) {
                return Err(format!("Слой {}: opacity вне 0..1", layer.id));
            }
            if !layer.speed.is_finite() || !(0.0..=4.0).contains(&layer.speed) {
                return Err(format!("Слой {}: speed вне 0..4", layer.id));
            }
            for color in [&layer.color_a, &layer.color_b, &layer.color_c].into_iter().flatten() {
                if !valid_hex_color(color) {
                    return Err(format!("Слой {}: цвет должен быть #RRGGBB", layer.id));
                }
            }
            if let Some(blend) = &layer.blend {
                if !BLEND_MODES.contains(&blend.as_str()) {
                    return Err(format!("Слой {}: неизвестный blend {:?}", layer.id, blend));
                }
            }
            match &layer.asset {
                Some(name) => {
                    if !valid_asset_name(name) {
                        return Err(format!("Слой {}: недопустимый путь ассета {:?}", layer.id, name));
                    }
                    assets.insert(name.clone(), ());
                }
                None if layer.kind == "image" => {
                    return Err(format!("Слой {}: kind=image требует asset", layer.id));
                }
                None => {}
            }
        }
        if self.reactions.len() > MAX_SKIN_REACTIONS {
            return Err(format!("Реакций должно быть не больше {MAX_SKIN_REACTIONS}"));
        }
        for (i, reaction) in self.reactions.iter().enumerate() {
            if !REACTION_TRIGGERS.contains(&reaction.trigger.as_str()) {
                return Err(format!("Реакция {i}: неизвестный триггер {:?}", reaction.trigger));
            }
            if !REACTION_EFFECTS.contains(&reaction.effect.as_str()) {
                return Err(format!("Реакция {i}: неизвестный эффект {:?}", reaction.effect));
            }
            if let Some(target) = &reaction.target {
                if !ids.contains(target) {
                    return Err(format!("Реакция {i}: цель {target:?} не найдена среди слоёв"));
                }
            }
            if !reaction.strength.is_finite() || !(0.0..=2.0).contains(&reaction.strength) {
                return Err(format!("Реакция {i}: strength вне 0..2"));
            }
        }
        if let Some(audio) = &self.audio {
            for (name, style) in [
                ("ambient", &audio.ambient),
                ("splash", &audio.splash),
                ("power_on", &audio.power_on),
                ("power_off", &audio.power_off),
            ] {
                if let Some(style) = style {
                    if !AUDIO_STYLES.contains(&style.as_str()) {
                        return Err(format!("audio.{name}: неизвестный стиль {style:?}"));
                    }
                }
            }
            if let Some(bpm) = audio.bpm {
                if !(40..=220).contains(&bpm) {
                    return Err("audio.bpm вне 40..220".into());
                }
            }
        }
        Ok(())
    }

    pub fn asset_names(&self) -> Vec<String> {
        let mut out: Vec<String> = self
            .layers
            .iter()
            .filter_map(|l| l.asset.clone())
            .collect();
        out.sort();
        out.dedup();
        out
    }
}

pub fn is_builtin_skin(id: &str) -> bool {
    BUILTIN_SKIN_IDS.contains(&id)
}

pub fn builtin_manifest_for(id: &str) -> Result<SkinManifest, String> {
    let raw = match id {
        "vice-pastel" => BUILTIN_MANIFEST,
        "aurora-glass" => BUILTIN_AURORA_MANIFEST,
        _ => return Err(format!("Встроенная шкурка {id:?} не найдена")),
    };
    let m: SkinManifest = serde_json::from_str(raw)
        .map_err(|e| format!("Встроенная шкурка {id:?} повреждена: {e}"))?;
    m.validate()?;
    Ok(m)
}

pub fn builtin_manifest() -> Result<SkinManifest, String> {
    builtin_manifest_for(BUILTIN_SKIN_ID)
}

pub fn builtin_manifests() -> Vec<SkinManifest> {
    BUILTIN_SKIN_IDS
        .iter()
        .filter_map(|id| builtin_manifest_for(id).ok())
        .collect()
}

pub fn builtin_asset(id: &str, name: &str) -> Option<(String, Vec<u8>)> {
    let mime = "image/svg+xml; charset=utf-8";
    match (id, name) {
        ("vice-pastel", "palms.svg") => Some((mime.into(), BUILTIN_PALMS.as_bytes().to_vec())),
        ("vice-pastel", "cruiser.svg") => Some((mime.into(), BUILTIN_CRUISER.as_bytes().to_vec())),
        ("vice-pastel", "vice-sign.svg") => Some((mime.into(), BUILTIN_SIGN.as_bytes().to_vec())),
        ("aurora-glass", "aurora-orb.svg") => Some((mime.into(), BUILTIN_AURORA_ORB.as_bytes().to_vec())),
        _ => None,
    }
}

pub fn skins_root() -> PathBuf {
    crate::v2config::data_dir().join("skins")
}

fn mime_for_asset(name: &str) -> Option<&'static str> {
    name.rsplit_once('.').and_then(|(_, ext)| match ext {
        "svg" => Some("image/svg+xml; charset=utf-8"),
        "png" => Some("image/png"),
        "gif" => Some("image/gif"),
        "webp" => Some("image/webp"),
        _ => None,
    })
}

// ---------------------------------------------------------------------------
// Strict SVG sanitiser (allowlist, fail-closed; no XML parser dependency)
// ---------------------------------------------------------------------------

const SVG_TAGS: &[&str] = &[
    "svg", "g", "defs", "desc", "title", "path", "rect", "circle", "ellipse", "line",
    "polyline", "polygon", "lineargradient", "radialgradient", "stop", "clippath", "mask",
    "use", "symbol", "filter", "fegaussianblur", "femerge", "femergenode", "fecolormatrix",
    "feoffset", "feblend", "feflood", "fecomposite", "text", "tspan", "animate",
    "animatetransform", "animatemotion",
];

fn sanitize_svg(input: &[u8]) -> Result<String, String> {
    if input.is_empty() || input.len() > MAX_SKIN_SVG_BYTES {
        return Err("SVG пустой или больше 1 МБ".into());
    }
    let text = std::str::from_utf8(input).map_err(|_| "SVG не в UTF-8".to_string())?;
    if text.contains('\0') {
        return Err("SVG содержит NUL".into());
    }
    let lower = text.to_ascii_lowercase();
    for banned in [
        "<!doctype", "<!entity", "<?xml-stylesheet", "<script", "<foreignobject", "<iframe",
        "<object", "<embed", "<audio", "<video", "<canvas", "<link", "<meta", "<base",
        "javascript:", "vbscript:", "data:text/html", "expression(", "@import", "behavior:",
    ] {
        if lower.contains(banned) {
            return Err(format!("SVG содержит запрещённую конструкцию {banned:?}"));
        }
    }
    let bytes = text.as_bytes();
    let mut i = 0usize;
    let mut out = String::with_capacity(text.len());
    let mut stack: Vec<String> = Vec::new();
    let mut root_seen = false;
    while i < bytes.len() {
        if bytes[i] != b'<' {
            if bytes[i] == b'>' {
                return Err("SVG: '>' вне тега".into());
            }
            let start = i;
            while i < bytes.len() && bytes[i] != b'<' {
                i += 1;
            }
            out.push_str(&text[start..i]);
            continue;
        }
        if text[i..].starts_with("<!--") {
            let end = text[i + 4..].find("-->").ok_or_else(|| "SVG: незакрытый комментарий".to_string())?;
            i += 4 + end + 3;
            continue;
        }
        if text[i..].starts_with("<?xml") {
            let end = text[i..].find("?>").ok_or_else(|| "SVG: незакрытый XML-заголовок".to_string())?;
            if i != 0 || root_seen {
                return Err("SVG: XML-заголовок допустим только в начале".into());
            }
            out.push_str(&text[i..i + end + 2]);
            i += end + 2;
            continue;
        }
        if text[i..].starts_with("<!") || text[i..].starts_with("<?") {
            return Err("SVG: обработка инструкций запрещена".into());
        }
        let end = text[i..].find('>').ok_or_else(|| "SVG: незакрытый тег".to_string())?;
        let raw = &text[i + 1..i + end];
        i += end + 1;
        let trimmed = raw.trim();
        let closing = trimmed.starts_with('/');
        let self_closing = trimmed.ends_with('/');
        let inner = if closing {
            &trimmed[1..trimmed.len().saturating_sub(0)]
        } else if self_closing {
            &trimmed[..trimmed.len() - 1]
        } else {
            trimmed
        };
        let inner = inner.trim();
        let mut name_end = 0;
        for (idx, ch) in inner.char_indices() {
            if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' || ch == ':' {
                name_end = idx + ch.len_utf8();
            } else {
                break;
            }
        }
        let name = inner[..name_end].to_ascii_lowercase();
        if name.is_empty() || !SVG_TAGS.contains(&name.as_str()) {
            return Err(format!("SVG: тег <{name}> не разрешён"));
        }
        if closing {
            if name_end != inner.len() {
                return Err("SVG: атрибуты у закрывающего тега".into());
            }
            let top = stack.pop().ok_or_else(|| "SVG: лишний закрывающий тег".to_string())?;
            if top != name {
                return Err(format!("SVG: несовпадение тегов </{name}> и <{top}>"));
            }
            out.push_str(&text[i - end - 1..i]);
            continue;
        }
        if name == "svg" {
            if root_seen || !stack.is_empty() {
                return Err("SVG: вложенный <svg> запрещён".into());
            }
            root_seen = true;
        } else if !root_seen {
            return Err("SVG: корневой элемент должен быть <svg>".into());
        }
        // Attribute validation: split the remainder after the tag name.
        let attrs = &inner[name_end..];
        validate_svg_attrs(attrs)?;
        if !self_closing {
            stack.push(name);
        }
        out.push_str(&text[i - end - 1..i]);
    }
    if !root_seen || !stack.is_empty() {
        return Err("SVG: незакрытые теги или нет корня <svg>".into());
    }
    Ok(out)
}

fn validate_svg_attrs(attrs: &str) -> Result<(), String> {
    let b = attrs.as_bytes();
    let mut i = 0usize;
    while i < b.len() {
        while i < b.len() && b[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= b.len() {
            break;
        }
        let start = i;
        while i < b.len() && (b[i].is_ascii_alphanumeric() || matches!(b[i], b':' | b'-' | b'_')) {
            i += 1;
        }
        if i == start {
            return Err("SVG: некорректное имя атрибута".into());
        }
        let name = attrs[start..i].to_ascii_lowercase();
        if name.starts_with("on") || name == "style" || name == "src" || name == "formaction" {
            return Err(format!("SVG: атрибут {name:?} запрещён"));
        }
        while i < b.len() && b[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= b.len() || b[i] != b'=' {
            return Err(format!("SVG: атрибут {name:?} без значения"));
        }
        i += 1;
        while i < b.len() && b[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= b.len() || (b[i] != b'"' && b[i] != b'\'') {
            return Err(format!("SVG: значение {name:?} не в кавычках"));
        }
        let quote = b[i];
        i += 1;
        let vstart = i;
        while i < b.len() && b[i] != quote {
            i += 1;
        }
        if i >= b.len() {
            return Err("SVG: незакрытая кавычка атрибута".into());
        }
        let value = &attrs[vstart..i];
        let vlow = value.to_ascii_lowercase();
        let is_xmlns = (name == "xmlns" && value == "http://www.w3.org/2000/svg")
            || (name == "xmlns:xlink" && value == "http://www.w3.org/1999/xlink");
        if name == "xmlns" || name == "xmlns:xlink" {
            if !is_xmlns {
                return Err(format!("SVG: недопустимый {name}"));
            }
        } else {
            for banned in ["javascript:", "vbscript:", "data:", "http://", "https://", "//", "expression(", "@import"] {
                if vlow.contains(banned) {
                    return Err(format!("SVG: недопустимое значение атрибута {name:?}"));
                }
            }
            if vlow.contains("url(") && !vlow.contains("url(#") {
                return Err(format!("SVG: внешний url() в атрибуте {name:?}"));
            }
            if matches!(name.as_str(), "href" | "xlink:href") && !value.starts_with('#') {
                return Err("SVG: ссылки допустимы только локальные (#id)".into());
            }
        }
        i += 1;
    }
    Ok(())
}

fn validate_raster(name: &str, bytes: &[u8]) -> Result<(), String> {
    if bytes.is_empty() || bytes.len() > MAX_SKIN_ASSET_BYTES {
        return Err(format!("Ассет {name}: пустой или больше 3 МБ"));
    }
    if name.ends_with(".png") {
        if bytes.len() < 24 || &bytes[..8] != b"\x89PNG\r\n\x1a\n" {
            return Err(format!("Ассет {name}: не PNG"));
        }
        let w = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]) as u64;
        let h = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]) as u64;
        if w == 0 || h == 0 || w.saturating_mul(h) > MAX_RASTER_PIXELS {
            return Err(format!("Ассет {name}: недопустимые размеры PNG"));
        }
    } else if name.ends_with(".gif") {
        if bytes.len() < 10 || (&bytes[..6] != b"GIF87a" && &bytes[..6] != b"GIF89a") {
            return Err(format!("Ассет {name}: не GIF"));
        }
        let w = u16::from_le_bytes([bytes[6], bytes[7]]) as u64;
        let h = u16::from_le_bytes([bytes[8], bytes[9]]) as u64;
        if w == 0 || h == 0 || w.saturating_mul(h) > MAX_RASTER_PIXELS {
            return Err(format!("Ассет {name}: недопустимые размеры GIF"));
        }
    } else if name.ends_with(".webp") {
        if bytes.len() < 16 || &bytes[..4] != b"RIFF" || &bytes[8..12] != b"WEBP" {
            return Err(format!("Ассет {name}: не WebP"));
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Installed skins / packages
// ---------------------------------------------------------------------------

fn load_installed_at(root: &Path) -> Vec<SkinSummary> {
    let mut out = Vec::new();
    let Ok(rd) = fs::read_dir(root) else {
        return out;
    };
    for entry in rd.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let Some(dir_name) = path.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        if dir_name.starts_with('.') || !valid_slug(dir_name) {
            continue;
        }
        let manifest_path = path.join("skin.json");
        let Ok(text) = fs::read_to_string(&manifest_path) else {
            continue;
        };
        let Ok(manifest) = serde_json::from_str::<SkinManifest>(&text) else {
            continue;
        };
        if manifest.validate().is_err() || manifest.id != dir_name {
            continue;
        }
        out.push(SkinSummary { manifest, builtin: false });
    }
    out.sort_by(|a, b| a.manifest.name.cmp(&b.manifest.name));
    out
}

pub fn list_skins() -> Vec<SkinSummary> {
    let mut out: Vec<SkinSummary> = builtin_manifests()
        .into_iter()
        .map(|manifest| SkinSummary { manifest, builtin: true })
        .collect();
    out.extend(load_installed_at(&skins_root()));
    out
}

pub fn find_skin(id: &str) -> Result<(SkinSummary, Option<PathBuf>), String> {
    find_skin_at(&skins_root(), id)
}

fn find_skin_at(root: &Path, id: &str) -> Result<(SkinSummary, Option<PathBuf>), String> {
    if is_builtin_skin(id) {
        let m = builtin_manifest_for(id)?;
        return Ok((SkinSummary { manifest: m, builtin: true }, None));
    }
    if !valid_slug(id) {
        return Err("Некорректный id шкурки".into());
    }
    let dir = root.join(id);
    let text = fs::read_to_string(dir.join("skin.json"))
        .map_err(|_| format!("Шкурка {id:?} не установлена"))?;
    let manifest: SkinManifest = serde_json::from_str(&text)
        .map_err(|e| format!("Манифест шкурки {id:?} повреждён: {e}"))?;
    manifest.validate()?;
    if manifest.id != id {
        return Err("id в манифесте не совпадает с каталогом".into());
    }
    Ok((SkinSummary { manifest, builtin: false }, Some(dir)))
}

pub fn catalog_json(active: &str, skin_sounds: bool, skin_volume: u8) -> Value {
    catalog_json_at(&skins_root(), active, skin_sounds, skin_volume)
}

fn catalog_json_at(root: &Path, active: &str, skin_sounds: bool, skin_volume: u8) -> Value {
    let mut skins = Vec::new();
    for m in builtin_manifests() {
        skins.push(summary_json(&m, true, active == m.id));
    }
    for item in load_installed_at(root) {
        skins.push(summary_json(&item.manifest, false, active == item.manifest.id));
    }
    let active_valid = active == DEFAULT_SKIN_ID || skins.iter().any(|s| s["id"] == active);
    json!({
        "ok": true,
        "active": if active_valid { active } else { DEFAULT_SKIN_ID },
        "configured": active,
        "skin_sounds": skin_sounds,
        "skin_volume": skin_volume.min(100),
        "skins": skins,
        "workshop": {
            "available": false,
            "note": "Steam Workshop UGC API подключается при сборке с AppID (docs/STEAM-WORKSHOP.md); пока доступен импорт ZIP.",
            "note_ru": "Steam Workshop UGC API подключается при сборке с AppID (docs/STEAM-WORKSHOP.md); пока доступен импорт ZIP.",
            "note_en": "Steam Workshop UGC API is enabled in builds with an AppID (docs/STEAM-WORKSHOP.md); ZIP import is available now."
        }
    })
}

fn summary_json(m: &SkinManifest, builtin: bool, active: bool) -> Value {
    json!({
        "id": m.id,
        "name": m.name,
        "version": m.version,
        "author": m.author,
        "license": m.license,
        "description_ru": m.description_ru,
        "description_en": m.description_en,
        "builtin": builtin,
        "active": active,
        "manifest": m,
    })
}

pub fn active_manifest_json(active: &str) -> Value {
    if active == DEFAULT_SKIN_ID {
        return json!({"ok": true, "id": DEFAULT_SKIN_ID, "active": false});
    }
    match find_skin(active) {
        Ok((summary, _)) => json!({
            "ok": true,
            "id": summary.manifest.id,
            "active": true,
            "builtin": summary.builtin,
            "manifest": summary.manifest,
            "asset_base": format!("/api/skins/asset/{}", active),
        }),
        Err(_) => json!({"ok": true, "id": DEFAULT_SKIN_ID, "active": false}),
    }
}

pub fn asset_bytes(id: &str, name: &str) -> Result<(String, Vec<u8>), String> {
    asset_bytes_at(&skins_root(), id, name)
}

fn asset_bytes_at(root: &Path, id: &str, name: &str) -> Result<(String, Vec<u8>), String> {
    if !valid_slug(id) || !valid_asset_name(name) {
        return Err("Некорректный путь ассета".into());
    }
    let mime = mime_for_asset(name).ok_or_else(|| "Тип ассета не разрешён".to_string())?;
    if is_builtin_skin(id) {
        return builtin_asset(id, name).ok_or_else(|| "Ассет не найден".to_string());
    }
    let dir = root.join(id);
    let skin = find_skin_at(root, id)?.0;
    if !skin.manifest.asset_names().iter().any(|n| n == name) {
        return Err("Ассет не объявлен в манифесте".into());
    }
    let path = dir.join(name);
    let meta = fs::symlink_metadata(&path).map_err(|_| "Ассет не найден".to_string())?;
    if !meta.is_file() || meta.file_type().is_symlink() {
        return Err("Ассет не найден".into());
    }
    let bytes = fs::read(&path).map_err(|_| "Ассет не читается".to_string())?;
    if bytes.len() > MAX_SKIN_ASSET_BYTES {
        return Err("Ассет слишком большой".into());
    }
    Ok((mime.to_string(), bytes))
}

pub fn import_zip(bytes: &[u8]) -> Result<SkinManifest, String> {
    import_zip_at(&skins_root(), bytes)
}

fn import_zip_at(root: &Path, bytes: &[u8]) -> Result<SkinManifest, String> {
    if bytes.is_empty() || bytes.len() > MAX_SKIN_ZIP_BYTES {
        return Err("ZIP пустой или больше 8 МБ".into());
    }
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes))
        .map_err(|e| format!("Некорректный ZIP: {e}"))?;
    if archive.len() == 0 || archive.len() > MAX_SKIN_FILES + 1 {
        return Err(format!("В пакете должно быть не больше {} файлов", MAX_SKIN_FILES + 1));
    }
    let mut files: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    let mut unpacked = 0usize;
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i).map_err(|e| format!("ZIP: {e}"))?;
        let raw_name = entry.name().map_err(|e| format!("ZIP имя: {e}"))?.to_string();
        if raw_name.ends_with('/') {
            return Err("Папки внутри ZIP не допускаются".into());
        }
        if raw_name.contains('\\') || raw_name.contains('/') || raw_name.contains(':') || raw_name.contains("..") {
            return Err(format!("Недопустимый путь в ZIP: {raw_name:?}"));
        }
        let name = raw_name.to_ascii_lowercase();
        if name != "skin.json" && !valid_asset_name(&name) {
            return Err(format!("Файл {name:?} не разрешён в шкурке"));
        }
        if files.contains_key(&name) {
            return Err(format!("Дубликат файла {name:?} в ZIP"));
        }
        if entry.is_dir() || entry.is_symlink() || entry.size() as usize > MAX_SKIN_ASSET_BYTES {
            return Err(format!("Файл {name:?} недопустим или слишком большой"));
        }
        let limit = if name == "skin.json" { 256 * 1024 } else { MAX_SKIN_ASSET_BYTES };
        let mut data = Vec::new();
        entry
            .by_ref()
            .take(limit as u64 + 1)
            .read_to_end(&mut data)
            .map_err(|e| format!("Ошибка чтения ZIP: {e}"))?;
        if data.len() > limit {
            return Err("Файл в ZIP больше допустимого размера".into());
        }
        unpacked = unpacked.saturating_add(data.len());
        if unpacked > MAX_SKIN_UNPACKED_BYTES {
            return Err("Распакованный пакет больше 12 МБ".into());
        }
        files.insert(name, data);
    }
    let manifest_bytes = files.remove("skin.json").ok_or_else(|| "В ZIP нет skin.json".to_string())?;
    let manifest: SkinManifest = serde_json::from_slice(&manifest_bytes)
        .map_err(|e| format!("Некорректный skin.json: {e}"))?;
    manifest.validate()?;
    if is_builtin_skin(&manifest.id) {
        return Err("id встроенной шкурки нельзя переопределить".into());
    }
    let declared = manifest.asset_names();
    for name in &declared {
        if !files.contains_key(name) {
            return Err(format!("В пакете нет объявленного ассета {name:?}"));
        }
    }
    for name in files.keys() {
        if !declared.iter().any(|d| d == name) {
            return Err(format!("Файл {name:?} не используется в манифесте"));
        }
    }
    // Validate and sanitize every asset before touching the skins directory.
    let mut processed: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    for name in &declared {
        let data = files.get(name).expect("checked above");
        if name.ends_with(".svg") {
            let clean = sanitize_svg(data)?;
            processed.insert(name.clone(), clean.into_bytes());
        } else {
            validate_raster(name, data)?;
            processed.insert(name.clone(), data.clone());
        }
    }
    fs::create_dir_all(root).map_err(|e| format!("Каталог шкурок недоступен: {e}"))?;
    let temp = root.join(format!(".tmp-{}-{}", manifest.id, std::process::id()));
    let target = root.join(&manifest.id);
    let backup = root.join(format!(".old-{}-{}", manifest.id, std::process::id()));
    let _ = fs::remove_dir_all(&temp);
    let _ = fs::remove_dir_all(&backup);
    fs::create_dir_all(&temp).map_err(|e| format!("Временный каталог: {e}"))?;
    let write_result = (|| -> Result<(), String> {
        let pretty = serde_json::to_vec_pretty(&manifest).map_err(|e| format!("manifest: {e}"))?;
        fs::write(temp.join("skin.json"), pretty).map_err(|e| format!("запись skin.json: {e}"))?;
        for (name, data) in &processed {
            fs::write(temp.join(name), data).map_err(|e| format!("запись {name}: {e}"))?;
        }
        Ok(())
    })();
    if let Err(e) = write_result {
        let _ = fs::remove_dir_all(&temp);
        return Err(e);
    }
    if target.exists() {
        fs::rename(&target, &backup).map_err(|e| format!("Замена шкурки: {e}"))?;
    }
    if let Err(e) = fs::rename(&temp, &target) {
        let _ = fs::rename(&backup, &target);
        let _ = fs::remove_dir_all(&temp);
        return Err(format!("Установка шкурки: {e}"));
    }
    let _ = fs::remove_dir_all(&backup);
    Ok(manifest)
}

pub fn delete_skin(id: &str) -> Result<(), String> {
    delete_skin_at(&skins_root(), id)
}

fn delete_skin_at(root: &Path, id: &str) -> Result<(), String> {
    if id == DEFAULT_SKIN_ID || is_builtin_skin(id) {
        return Err("Встроенную шкурку удалить нельзя".into());
    }
    if !valid_slug(id) {
        return Err("Некорректный id шкурки".into());
    }
    let dir = root.join(id);
    if !dir.is_dir() {
        return Err("Шкурка не установлена".into());
    }
    fs::remove_dir_all(&dir).map_err(|e| format!("Удаление шкурки: {e}"))
}

// ---------------------------------------------------------------------------
// Audio Engine soundscape for skins (original procedural sounds)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SkinSoundKind {
    Ambient,
    AmbientStop,
    Splash,
    PowerOn,
    PowerOff,
    Click,
    Hover,
    Transition,
    Error,
    Spatial,
}

impl SkinSoundKind {
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim() {
            "ambient" => Some(Self::Ambient),
            "ambient-stop" | "ambient_stop" => Some(Self::AmbientStop),
            "splash" => Some(Self::Splash),
            "power-on" | "power_on" => Some(Self::PowerOn),
            "power-off" | "power_off" => Some(Self::PowerOff),
            "click" => Some(Self::Click),
            "hover" => Some(Self::Hover),
            "transition" => Some(Self::Transition),
            "error" => Some(Self::Error),
            "spatial" => Some(Self::Spatial),
            _ => None,
        }
    }

    pub const fn id(self) -> &'static str {
        match self {
            Self::Ambient => "ambient",
            Self::AmbientStop => "ambient-stop",
            Self::Splash => "splash",
            Self::PowerOn => "power-on",
            Self::PowerOff => "power-off",
            Self::Click => "click",
            Self::Hover => "hover",
            Self::Transition => "transition",
            Self::Error => "error",
            Self::Spatial => "spatial",
        }
    }
}

/// Resolves the audio style a skin declares for a soundscape event.
/// `None` means "no skin style" (default Audio Engine timbre) ? UI and
/// spatial sounds always use the shared timbre, as do skins without audio.
pub fn sound_style_for(active: &str, kind: SkinSoundKind) -> Option<String> {
    if active == DEFAULT_SKIN_ID {
        return None;
    }
    let manifest = if is_builtin_skin(active) {
        builtin_manifest_for(active).ok()?
    } else {
        find_skin(active).ok()?.0.manifest
    };
    let audio = manifest.audio?;
    if !audio.enabled {
        return None;
    }
    let style = match kind {
        SkinSoundKind::Ambient => audio.ambient?,
        SkinSoundKind::Splash => audio.splash?,
        SkinSoundKind::PowerOn => audio.power_on?,
        SkinSoundKind::PowerOff => audio.power_off?,
        _ => return None,
    };
    Some(style)
}

const SKIN_SOUND_RATE: u32 = 48_000;

struct Rng(u64);
impl Rng {
    fn new(seed: u64) -> Self {
        Self(seed ^ 0x9E37_79B9_7F4A_7C15)
    }
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    fn unit(&mut self) -> f32 {
        ((self.next() >> 40) as f32) / ((1u64 << 24) as f32)
    }
    fn signed(&mut self) -> f32 {
        self.unit() * 2.0 - 1.0
    }
}

fn pan_gains(pan: f32) -> (f32, f32) {
    let p = (pan.clamp(-1.0, 1.0) + 1.0) * std::f32::consts::FRAC_PI_4;
    (p.cos(), p.sin())
}

fn wave_sample(wave: u8, phase: f32) -> f32 {
    let p = phase - phase.floor();
    match wave {
        0 => (std::f32::consts::TAU * p).sin(),
        1 => 1.0 - 4.0 * (p - 0.5).abs(),
        2 => 2.0 * p - 1.0,
        3 => if p < 0.5 { 0.8 } else { -0.8 },
        4 => (std::f32::consts::TAU * p).sin() + 0.35 * (std::f32::consts::TAU * p * 2.01).sin(),
        _ => (std::f32::consts::TAU * p).sin(),
    }
}

#[allow(clippy::too_many_arguments)]
fn add_tone(
    out: &mut [f32],
    frames: usize,
    rate: u32,
    start_sec: f32,
    dur_sec: f32,
    f0: f32,
    f1: f32,
    amp: f32,
    pan: f32,
    wave: u8,
    attack_sec: f32,
    release_sec: f32,
) {
    if dur_sec <= 0.0 || amp <= 0.0 || frames == 0 {
        return;
    }
    let start = (start_sec.max(0.0) * rate as f32).round() as usize;
    let total = (dur_sec * rate as f32).round().max(1.0) as usize;
    let attack = (attack_sec.max(0.0005) * rate as f32).round().max(1.0) as usize;
    let release = (release_sec.max(0.0005) * rate as f32).round().max(1.0) as usize;
    let (gl, gr) = pan_gains(pan);
    let mut phase = 0.0f32;
    for i in 0..total {
        let idx = start + i;
        if idx >= frames {
            break;
        }
        let t = i as f32 / total as f32;
        let freq = if f1 > 0.0 && f0 > 0.0 {
            f0 * (f1 / f0).powf(t)
        } else {
            f0
        };
        phase += freq / rate as f32;
        let mut env = 1.0f32;
        if i < attack {
            env *= i as f32 / attack as f32;
        }
        if i + release > total {
            let left = total.saturating_sub(i);
            env *= left as f32 / release as f32;
        }
        let s = wave_sample(wave, phase) * amp * env;
        out[idx * 2] += s * gl;
        out[idx * 2 + 1] += s * gr;
    }
}

fn add_noise_bed(
    out: &mut [f32],
    frames: usize,
    _rate: u32,
    amp: f32,
    seed: u64,
    loop_periodic: bool,
) {
    if frames == 0 || amp <= 0.0 {
        return;
    }
    let mut rng = Rng::new(seed);
    let mut lp_l = 0.0f32;
    let mut lp_r = 0.0f32;
    let alpha = 0.055f32;
    for i in 0..frames {
        let t = i as f32 / frames as f32;
        let env = if loop_periodic {
            let s = (std::f32::consts::TAU * 2.0 * t).sin();
            s * s
        } else {
            let edge = 0.12f32;
            (t / edge).min(1.0).min(((1.0 - t) / edge).max(0.0))
        };
        lp_l += alpha * (rng.signed() - lp_l);
        lp_r += alpha * (rng.signed() - lp_r);
        out[i * 2] += lp_l * amp * env;
        out[i * 2 + 1] += lp_r * amp * env;
    }
}

fn finalize_sound(samples: Vec<f32>, gain: f32) -> Result<AudioBuffer, String> {
    let frames = samples.len() / 2;
    if frames == 0 {
        return Err("Пустой звук".into());
    }
    let mut clean = samples;
    for s in &mut clean {
        if !s.is_finite() {
            *s = 0.0;
        }
    }
    let raw = AudioBuffer::stereo(SKIN_SOUND_RATE, clean).map_err(|e| e.to_string())?;
    let mastered = Limiter::safe_master()
        .process(&raw, gain)
        .map_err(|e| e.to_string())?;
    Ok(mastered)
}

/// Renders an original skin sound offline with the Audio Engine primitives.
pub fn render_skin_sound(kind: SkinSoundKind, pan: f32) -> Result<AudioBuffer, String> {
    render_skin_sound_styled(kind, pan, None)
}

/// Like [`render_skin_sound`], with an optional manifest audio style
/// (`vice-sunset`, `aurora-flow`, `aurora-splash`, …). Unknown styles fail closed.
pub fn render_skin_sound_styled(
    kind: SkinSoundKind,
    pan: f32,
    style: Option<&str>,
) -> Result<AudioBuffer, String> {
    let style = style.map(str::trim).filter(|s| !s.is_empty());
    if let Some(s) = style {
        if !AUDIO_STYLES.contains(&s) {
            return Err(format!("Неизвестный стиль звука шкурки {s:?}"));
        }
    }
    match (kind, style) {
        (SkinSoundKind::Ambient, Some("aurora-flow")) => render_aurora_ambient(),
        (SkinSoundKind::Splash, Some("aurora-splash")) => render_aurora_splash(pan),
        (SkinSoundKind::PowerOn, Some("aurora-power-on")) => render_aurora_power_on(pan),
        (SkinSoundKind::PowerOff, Some("aurora-power-off")) => render_aurora_power_off(pan),
        _ => render_skin_sound_vice(kind, pan),
    }
}

fn render_skin_sound_vice(kind: SkinSoundKind, pan: f32) -> Result<AudioBuffer, String> {
    let rate = SKIN_SOUND_RATE;
    let pan = if pan.is_finite() { pan.clamp(-1.0, 1.0) } else { 0.0 };
    match kind {
        SkinSoundKind::AmbientStop => Err("ambient-stop останавливает эмбиент".into()),
        SkinSoundKind::Click | SkinSoundKind::Hover | SkinSoundKind::Spatial => {
            let frames = (if kind == SkinSoundKind::Hover { 0.07 } else { 0.11 } * rate as f32) as usize;
            let mut out = vec![0.0f32; frames * 2];
            let (f0, f1, amp) = match kind {
                SkinSoundKind::Hover => (1320.0, 1560.0, 0.09),
                SkinSoundKind::Spatial => (740.0, 990.0, 0.16),
                _ => (880.0, 1320.0, 0.18),
            };
            add_tone(&mut out, frames, rate, 0.0, 0.085, f0, f1, amp, pan, 4, 0.002, 0.06);
            add_tone(&mut out, frames, rate, 0.0, 0.035, 1760.0, 1760.0, amp * 0.25, pan, 0, 0.001, 0.025);
            finalize_sound(out, 0.8)
        }
        SkinSoundKind::Transition => {
            let frames = (0.55 * rate as f32) as usize;
            let mut out = vec![0.0f32; frames * 2];
            for (i, f) in [523.25f32, 659.25, 783.99, 1046.5].iter().enumerate() {
                add_tone(&mut out, frames, rate, i as f32 * 0.075, 0.28, *f, *f, 0.11, pan * 0.6 + (i as f32 - 1.5) * 0.2, 4, 0.004, 0.22);
            }
            finalize_sound(out, 0.8)
        }
        SkinSoundKind::Error => {
            let frames = (0.3 * rate as f32) as usize;
            let mut out = vec![0.0f32; frames * 2];
            add_tone(&mut out, frames, rate, 0.0, 0.12, 196.0, 170.0, 0.16, pan, 3, 0.004, 0.06);
            add_tone(&mut out, frames, rate, 0.13, 0.12, 164.0, 140.0, 0.15, pan, 3, 0.004, 0.06);
            finalize_sound(out, 0.8)
        }
        SkinSoundKind::PowerOn => {
            let frames = (1.25 * rate as f32) as usize;
            let mut out = vec![0.0f32; frames * 2];
            add_tone(&mut out, frames, rate, 0.0, 0.8, 70.0, 520.0, 0.14, 0.0, 2, 0.08, 0.3);
            for (i, f) in [220.0f32, 277.18, 329.63, 440.0].iter().enumerate() {
                add_tone(&mut out, frames, rate, 0.12 + i as f32 * 0.03, 0.75, *f, *f * 1.002, 0.07, (i as f32 - 1.5) * 0.25, 1, 0.12, 0.45);
            }
            add_tone(&mut out, frames, rate, 0.62, 0.5, 880.0, 880.0, 0.12, 0.2, 4, 0.004, 0.42);
            add_tone(&mut out, frames, rate, 0.72, 0.42, 1318.5, 1318.5, 0.075, -0.2, 4, 0.004, 0.36);
            finalize_sound(out, 0.85)
        }
        SkinSoundKind::PowerOff => {
            let frames = (1.05 * rate as f32) as usize;
            let mut out = vec![0.0f32; frames * 2];
            add_tone(&mut out, frames, rate, 0.0, 0.8, 600.0, 70.0, 0.15, 0.0, 1, 0.01, 0.5);
            add_tone(&mut out, frames, rate, 0.0, 0.9, 90.0, 42.0, 0.16, 0.0, 0, 0.01, 0.7);
            add_tone(&mut out, frames, rate, 0.0, 0.25, 330.0, 220.0, 0.07, 0.15, 4, 0.005, 0.2);
            finalize_sound(out, 0.8)
        }
        SkinSoundKind::Splash => {
            let frames = (3.6 * rate as f32) as usize;
            let mut out = vec![0.0f32; frames * 2];
            let chords: [&[f32]; 4] = [
                &[174.61, 220.0, 261.63, 329.63],
                &[233.08, 293.66, 349.23, 440.0],
                &[261.63, 329.63, 392.0, 493.88],
                &[174.61, 220.0, 261.63, 392.0],
            ];
            for (c, notes) in chords.iter().enumerate() {
                for (n, f) in notes.iter().enumerate() {
                    add_tone(&mut out, frames, rate, c as f32 * 0.82, 0.95, *f, *f, 0.05, (n as f32 - 1.5) * 0.3, 1, 0.16, 0.35);
                }
            }
            let arp = [349.23f32, 392.0, 440.0, 523.25, 587.33, 698.46, 783.99, 880.0, 1046.5, 1174.66, 1396.91, 1567.98];
            for (i, f) in arp.iter().enumerate() {
                add_tone(&mut out, frames, rate, 0.08 + i as f32 * 0.19, 0.42, *f, *f, 0.085, ((i as f32 * 0.7) % 1.6) - 0.8, 4, 0.004, 0.34);
            }
            add_tone(&mut out, frames, rate, 0.0, 2.8, 55.0, 110.0, 0.12, 0.0, 0, 0.6, 1.2);
            add_tone(&mut out, frames, rate, 2.35, 0.9, 1760.0, 1760.0, 0.065, 0.25, 4, 0.004, 0.8);
            add_tone(&mut out, frames, rate, 2.5, 0.8, 2217.46, 2217.46, 0.05, -0.25, 4, 0.004, 0.7);
            finalize_sound(out, 0.9)
        }
        SkinSoundKind::Ambient => {
            // 8 bars at 96 BPM = 20 s seamless loop: pads + soft arpeggio + ocean noise.
            let loop_frames = (8.0 * 4.0 * 60.0 / 96.0 * rate as f32).round() as usize;
            let mut out = vec![0.0f32; loop_frames * 2];
            let chords: [&[f32]; 4] = [
                &[174.61, 220.0, 261.63, 329.63],
                &[146.83, 174.61, 220.0, 261.63],
                &[233.08, 293.66, 349.23, 440.0],
                &[130.81, 164.81, 196.0, 220.0],
            ];
            let sec_per_chord = 5.0f32;
            for (c, notes) in chords.iter().enumerate() {
                let start = c as f32 * sec_per_chord;
                for (n, f) in notes.iter().enumerate() {
                    let mut temp = vec![0.0f32; out.len()];
                    add_tone(&mut temp, loop_frames, rate, 0.0, sec_per_chord - 0.1, *f, *f, 0.055, (n as f32 - 1.5) * 0.35, 1, 0.45, 1.2);
                    let offset = (start * rate as f32).round() as usize;
                    for i in 0..loop_frames {
                        let src = i;
                        if temp[src * 2] != 0.0 || temp[src * 2 + 1] != 0.0 {
                            let dst = (offset + i) % loop_frames;
                            out[dst * 2] += temp[src * 2];
                            out[dst * 2 + 1] += temp[src * 2 + 1];
                        }
                    }
                }
                add_tone(&mut out, loop_frames, rate, start, sec_per_chord - 0.2, notes[0] * 0.5, notes[0] * 0.5, 0.065, 0.0, 0, 0.3, 1.0);
                // Gentle arpeggio, 8 eighth notes per chord (8th at 96 BPM = 0.3125 s).
                for step in 0..8 {
                    let f = notes[step % notes.len()] * if step >= 4 { 2.0 } else { 1.0 };
                    let t = start + step as f32 * 0.3125;
                    let pan = if step % 2 == 0 { -0.35 } else { 0.35 };
                    add_tone(&mut out, loop_frames, rate, t, 0.32, f, f, 0.032, pan, 4, 0.005, 0.26);
                }
            }
            add_noise_bed(&mut out, loop_frames, rate, 0.055, 0x5649_4345, true);
            finalize_sound(out, 0.85)
        }
    }
}

fn render_aurora_ambient() -> Result<AudioBuffer, String> {
    let rate = SKIN_SOUND_RATE;
    let loop_frames = (8.0 * 4.0 * 60.0 / 96.0 * rate as f32).round() as usize;
    let mut out = vec![0.0f32; loop_frames * 2];
    let chords: [&[f32]; 4] = [
        &[261.63, 329.63, 392.0, 493.88],
        &[220.0, 261.63, 329.63, 392.0],
        &[174.61, 220.0, 261.63, 329.63],
        &[196.0, 246.94, 293.66, 329.63],
    ];
    let sec_per_chord = 5.0f32;
    for (c, notes) in chords.iter().enumerate() {
        let start = c as f32 * sec_per_chord;
        for (n, f) in notes.iter().enumerate() {
            let mut temp = vec![0.0f32; out.len()];
            add_tone(&mut temp, loop_frames, rate, 0.0, sec_per_chord - 0.1, *f, *f, 0.034, (n as f32 - 1.5) * 0.38, 4, 0.55, 1.3);
            let offset = (start * rate as f32).round() as usize;
            for i in 0..loop_frames {
                if temp[i * 2] != 0.0 || temp[i * 2 + 1] != 0.0 {
                    let dst = (offset + i) % loop_frames;
                    out[dst * 2] += temp[i * 2];
                    out[dst * 2 + 1] += temp[i * 2 + 1];
                }
            }
        }
        let sub = notes[0] * 0.5;
        add_tone(&mut out, loop_frames, rate, start, sec_per_chord - 0.2, sub, sub, 0.055, 0.0, 0, 0.35, 1.1);
        for step in 0..8 {
            let f = notes[(step + c) % notes.len()] * if step % 4 == 3 { 4.0 } else { 2.0 };
            let t = start + step as f32 * 0.3125;
            let pan = if step % 2 == 0 { -0.45 } else { 0.45 };
            add_tone(&mut out, loop_frames, rate, t, 0.4, f, f, 0.022, pan, 4, 0.004, 0.34);
        }
        // Two glassy high sparkles per chord.
        for (k, mul) in [1.0f32, 1.5].iter().enumerate() {
            let f = notes[notes.len() - 1] * 4.0 * mul;
            add_tone(&mut out, loop_frames, rate, start + 1.25 + k as f32 * 2.1, 0.42, f, f, 0.014, if k == 0 { 0.55 } else { -0.55 }, 4, 0.004, 0.36);
        }
    }
    add_noise_bed(&mut out, loop_frames, rate, 0.04, 0x4155_524F, true);
    finalize_sound(out, 0.85)
}

fn render_aurora_splash(pan: f32) -> Result<AudioBuffer, String> {
    let rate = SKIN_SOUND_RATE;
    let frames = (3.4 * rate as f32) as usize;
    let mut out = vec![0.0f32; frames * 2];
    for (n, f) in [261.63f32, 329.63, 392.0, 493.88, 587.33].iter().enumerate() {
        add_tone(&mut out, frames, rate, 0.0, 2.9, *f, *f, 0.042, (n as f32 - 2.0) * 0.26, 1, 0.35, 1.2);
    }
    let arp = [523.25f32, 659.25, 783.99, 987.77, 1174.66, 1318.51, 1567.98, 1975.53, 2349.32];
    for (i, f) in arp.iter().enumerate() {
        add_tone(&mut out, frames, rate, 0.06 + i as f32 * 0.165, 0.5, *f, *f, 0.07, pan * 0.4 + if i % 2 == 0 { -0.35 } else { 0.35 }, 4, 0.003, 0.4);
    }
    add_tone(&mut out, frames, rate, 0.0, 2.6, 60.0, 110.0, 0.09, 0.0, 0, 0.6, 1.2);
    add_tone(&mut out, frames, rate, 2.15, 0.85, 2637.02, 2637.02, 0.045, 0.3, 4, 0.003, 0.75);
    add_tone(&mut out, frames, rate, 2.3, 0.75, 3135.96, 3135.96, 0.03, -0.3, 4, 0.003, 0.65);
    finalize_sound(out, 0.9)
}

fn render_aurora_power_on(pan: f32) -> Result<AudioBuffer, String> {
    let rate = SKIN_SOUND_RATE;
    let frames = (1.25 * rate as f32) as usize;
    let mut out = vec![0.0f32; frames * 2];
    for (i, f) in [392.0f32, 523.25, 659.25, 783.99, 1046.5].iter().enumerate() {
        add_tone(&mut out, frames, rate, i as f32 * 0.065, 0.62, *f, *f * 1.002, 0.075, pan * 0.3 + (i as f32 - 2.0) * 0.18, 4, 0.005, 0.5);
    }
    add_tone(&mut out, frames, rate, 0.0, 0.85, 80.0, 420.0, 0.08, 0.0, 1, 0.12, 0.4);
    for (n, f) in [130.81f32, 164.81, 196.0, 261.63].iter().enumerate() {
        add_tone(&mut out, frames, rate, 0.12, 0.8, *f, *f, 0.05, (n as f32 - 1.5) * 0.25, 0, 0.2, 0.5);
    }
    finalize_sound(out, 0.85)
}

fn render_aurora_power_off(pan: f32) -> Result<AudioBuffer, String> {
    let rate = SKIN_SOUND_RATE;
    let frames = (1.05 * rate as f32) as usize;
    let mut out = vec![0.0f32; frames * 2];
    for (i, f) in [1046.5f32, 783.99, 659.25, 523.25, 392.0].iter().enumerate() {
        add_tone(&mut out, frames, rate, i as f32 * 0.09, 0.5, *f, *f * 0.998, 0.07, pan * 0.3 + (2.0 - i as f32) * 0.18, 4, 0.004, 0.42);
    }
    add_tone(&mut out, frames, rate, 0.0, 0.9, 90.0, 42.0, 0.12, 0.0, 0, 0.02, 0.7);
    finalize_sound(out, 0.8)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_root(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("dsm_skins_test_{tag}_{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    fn test_skin_json(id: &str) -> String {
        format!(
            r##"{{
              "schema_version":1,"id":"{id}","name":"Test Skin","version":"1.0.0","author":"QA","license":"MIT",
              "palette":{{"bg":"#101020","bg2":"#202040","surface":"#181830","accent":"#FF7EB6","accent2":"#5CE1E6","text":"#FFFFFF","muted":"#CCCCCC","glow":"#FFAA88"}},
              "layers":[{{"id":"sky","kind":"sky","depth":0.1,"opacity":1.0,"speed":0.4,"color_a":"#223355","color_b":"#FFAA88"}}],
              "reactions":[{{"trigger":"button-any","effect":"ripple","strength":0.8}}]
            }}"##
        )
    }

    fn make_zip(files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut out = Cursor::new(Vec::new());
        {
            let mut writer = zip::ZipWriter::new(&mut out);
            let opts = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Stored);
            for (name, data) in files {
                writer.start_file(*name, opts).unwrap();
                std::io::Write::write_all(&mut writer, data).unwrap();
            }
            writer.finish().unwrap();
        }
        out.into_inner()
    }

    #[test]
    fn builtin_manifest_is_valid_and_original_assets_are_safe() {
        let all = builtin_manifests();
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].id, "vice-pastel");
        assert_eq!(all[1].id, "aurora-glass");
        for m in &all {
            assert!(m.layers.len() >= 8, "{}", m.id);
            assert!(m.audio.is_some(), "{}", m.id);
            for name in m.asset_names() {
                let (_, bytes) = builtin_asset(&m.id, &name).expect("builtin asset");
                let clean = sanitize_svg(&bytes).expect("builtin svg sanitises");
                assert!(clean.contains("<svg"));
            }
        }
        let v = builtin_manifest().unwrap();
        assert_eq!(v.id, BUILTIN_SKIN_ID);
    }

    #[test]
    fn svg_sanitiser_rejects_dangerous_payloads_and_accepts_safe_svg() {
        let good = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 10 10"><defs><linearGradient id="g"><stop offset="0" stop-color="#fff"/></linearGradient></defs><rect width="10" height="10" fill="url(#g)"/></svg>"##;
        assert!(sanitize_svg(good).is_ok());
        for bad in [
            r#"<svg xmlns="http://www.w3.org/2000/svg"><script>alert(1)</script></svg>"#,
            r#"<svg xmlns="http://www.w3.org/2000/svg"><rect onload="alert(1)"/></svg>"#,
            r#"<svg xmlns="http://www.w3.org/2000/svg"><foreignObject><body/></foreignObject></svg>"#,
            r#"<!DOCTYPE svg [<!ENTITY x "y">]><svg xmlns="http://www.w3.org/2000/svg"/> "#,
            r#"<svg xmlns="http://www.w3.org/2000/svg"><image href="https://evil.example/x.png"/></svg>"#,
            r#"<svg xmlns="http://www.w3.org/2000/svg"><rect style="fill:url(https://evil)"/></svg>"#,
        ] {
            assert!(sanitize_svg(bad.as_bytes()).is_err(), "must reject: {bad}");
        }
    }

    #[test]
    fn import_roundtrip_catalog_asset_and_delete() {
        let root = temp_root("import");
        let manifest = test_skin_json("qa-skin");
        let zip_bytes = make_zip(&[("skin.json", manifest.as_bytes())]);
        let m = import_zip_at(&root, &zip_bytes).unwrap();
        assert_eq!(m.id, "qa-skin");
        let cat = catalog_json_at(&root, "qa-skin", true, 60);
        assert_eq!(cat["active"], "qa-skin");
        assert!(cat["skins"].as_array().unwrap().iter().any(|s| s["id"] == "qa-skin" && s["active"] == true));
        assert!(asset_bytes_at(&root, "qa-skin", "palms.svg").is_err());
        let (_, icon) = builtin_asset(BUILTIN_SKIN_ID, "palms.svg").unwrap();
        assert_eq!(asset_bytes_at(&root, BUILTIN_SKIN_ID, "palms.svg").unwrap().1, icon);
        delete_skin_at(&root, "qa-skin").unwrap();
        assert!(find_skin_at(&root, "qa-skin").is_err());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn import_rejects_zip_slip_executables_and_bad_svg() {
        let root = temp_root("badzip");
        let manifest = test_skin_json("bad-skin");
        let cases: Vec<Vec<(&str, Vec<u8>)>> = vec![
            vec![("skin.json", manifest.clone().into_bytes()), ("../evil.txt", b"x".to_vec())],
            vec![("skin.json", manifest.clone().into_bytes()), ("payload.exe", b"MZ".to_vec())],
            vec![("skin.json", manifest.clone().into_bytes()), ("bad.svg", b"<svg><script>alert(1)</script></svg>".to_vec())],
            vec![("skin.json", b"{}".to_vec())],
        ];
        for files in cases {
            let refs: Vec<(&str, &[u8])> = files.iter().map(|(n, d)| (*n, d.as_slice())).collect();
            assert!(import_zip_at(&root, &make_zip(&refs)).is_err());
        }
        assert!(!root.join("bad-skin").exists());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn skin_sounds_are_deterministic_and_bounded() {
        for kind in [
            SkinSoundKind::Click,
            SkinSoundKind::Hover,
            SkinSoundKind::Transition,
            SkinSoundKind::Error,
            SkinSoundKind::PowerOn,
            SkinSoundKind::PowerOff,
            SkinSoundKind::Splash,
            SkinSoundKind::Spatial,
        ] {
            let a = render_skin_sound(kind, 0.35).unwrap();
            let b = render_skin_sound(kind, 0.35).unwrap();
            assert_eq!(a.samples(), b.samples(), "{} must be deterministic", kind.id());
            assert_eq!(a.sample_rate(), SKIN_SOUND_RATE);
            assert_eq!(a.channels(), 2);
            assert!(a.duration_seconds() > 0.04 && a.duration_seconds() < 5.0, "{}", kind.id());
            assert!(a.peak() > 0.01 && a.peak() <= 0.98, "{} peak {}", kind.id(), a.peak());
            assert!(a.samples().iter().all(|s| s.is_finite()));
        }
        let a1 = render_skin_sound(SkinSoundKind::Ambient, 0.0).unwrap();
        let a2 = render_skin_sound(SkinSoundKind::Ambient, 0.0).unwrap();
        assert_eq!(a1.samples(), a2.samples());
        assert!((a1.duration_seconds() - 20.0).abs() < 0.02);
        assert!(a1.peak() > 0.02 && a1.peak() <= 0.98);
        // Loop seam: both ends are finite and quiet-enough, no NaN.
        let s = a1.samples();
        assert!(s[0].abs() < 0.5 && s[1].abs() < 0.5);
        assert!(s[s.len() - 2].abs() < 0.5 && s[s.len() - 1].abs() < 0.5);

        // Aurora style set: deterministic, bounded, distinct from vice.
        for (kind, style) in [
            (SkinSoundKind::Ambient, "aurora-flow"),
            (SkinSoundKind::Splash, "aurora-splash"),
            (SkinSoundKind::PowerOn, "aurora-power-on"),
            (SkinSoundKind::PowerOff, "aurora-power-off"),
        ] {
            let x = render_skin_sound_styled(kind, 0.2, Some(style)).unwrap();
            let y = render_skin_sound_styled(kind, 0.2, Some(style)).unwrap();
            assert_eq!(x.samples(), y.samples(), "{style} deterministic");
            assert!(x.peak() > 0.01 && x.peak() <= 0.98, "{style} peak {}", x.peak());
            assert!(x.samples().iter().all(|v| v.is_finite()));
            assert!(x.duration_seconds() > 0.05);
        }
        let flow = render_skin_sound_styled(SkinSoundKind::Ambient, 0.0, Some("aurora-flow")).unwrap();
        assert!((flow.duration_seconds() - 20.0).abs() < 0.02);
        assert_ne!(flow.samples(), a1.samples());
        assert!(render_skin_sound_styled(SkinSoundKind::Click, 0.0, Some("bogus")).is_err());

        // Style resolution follows the active skin manifest.
        assert_eq!(sound_style_for("vice-pastel", SkinSoundKind::Ambient).as_deref(), Some("vice-sunset"));
        assert_eq!(sound_style_for("aurora-glass", SkinSoundKind::Ambient).as_deref(), Some("aurora-flow"));
        assert_eq!(sound_style_for("aurora-glass", SkinSoundKind::Splash).as_deref(), Some("aurora-splash"));
        assert_eq!(sound_style_for("aurora-glass", SkinSoundKind::PowerOn).as_deref(), Some("aurora-power-on"));
        assert_eq!(sound_style_for("aurora-glass", SkinSoundKind::PowerOff).as_deref(), Some("aurora-power-off"));
        assert!(sound_style_for("aurora-glass", SkinSoundKind::Click).is_none());
        assert!(sound_style_for("default", SkinSoundKind::Ambient).is_none());
        assert!(sound_style_for("no-such-skin", SkinSoundKind::Ambient).is_none());
    }
}
