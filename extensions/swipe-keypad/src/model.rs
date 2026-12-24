//! Data model (`data/model.json`) + keyboard geometry shared by the overlay
//! renderer and the swipe decoder.
//!
//! Canonical swipe coordinates: X in `0..NORM_W` (10 "average key widths"
//! across the whole keyboard), Y in `0..H` where each row has height from
//! `row_heights` and gaps are `gap`. Touchpad coordinates 1920x1080 map
//! linearly onto this box: the full pad covers the whole keyboard.

use serde::Deserialize;
use std::collections::HashMap;

pub const NORM_W: f32 = 10.0;

pub const K_SHIFT: &str = "$shift";
pub const K_BACK: &str = "$back";
pub const K_123: &str = "$123";
pub const K_LETTERS: &str = "$letters";
pub const K_LANG: &str = "$lang";
pub const K_SPACE: &str = "$space";
pub const K_PERIOD: &str = "$period";
pub const K_COMMA: &str = "$comma";
pub const K_ENTER: &str = "$enter";

#[derive(Clone, Debug, Deserialize)]
pub struct Model {
    pub version: u32,
    pub transparency_percent: u8,
    pub keyboard: KeyboardModel,
    pub heatmap: HeatmapParams,
    pub decoder: DecoderParams,
    #[serde(default)]
    pub default_suggestions: DefaultSuggestions,
    #[serde(default)]
    pub next_words: HashMap<String, Vec<String>>,
    #[serde(default)]
    pub quick_replies: QuickReplies,
}

#[derive(Clone, Debug, Deserialize)]
pub struct KeyboardModel {
    pub gap: f32,
    pub row_heights: Vec<f32>,
    #[serde(default)]
    pub weights: HashMap<String, f32>,
    pub ru: Vec<Vec<String>>,
    pub en: Vec<Vec<String>>,
    pub sym: Vec<Vec<String>>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct HeatmapParams {
    pub sigma_x_keys: f32,
    pub sigma_y_keys: f32,
    pub shape_sigma: f32,
    pub endpoint_radius_keys: f32,
    pub length_tolerance_keys: f32,
    pub length_tolerance_frac: f32,
    pub freq_weight: f32,
    pub bigram_weight: f32,
    /// Weight of the word-level next-word bigram boost for swipe candidates.
    #[serde(default = "default_context_weight")]
    pub context_weight: f32,
    pub min_word_len: u32,
    pub max_word_len: u32,
}

fn default_context_weight() -> f32 {
    0.12
}

#[derive(Clone, Debug, Deserialize)]
pub struct DecoderParams {
    pub points: u32,
    pub min_path_px: f32,
    pub min_duration_ms: u32,
    pub max_duration_ms: u32,
    pub sample_gap_px: f32,
    pub preview_interval_ms: u32,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct DefaultSuggestions {
    #[serde(default)]
    pub ru: Vec<String>,
    #[serde(default)]
    pub en: Vec<String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct QuickReplies {
    /// Russian/default quick replies (kept under the historical key name).
    #[serde(default)]
    pub default: Vec<String>,
    /// English quick replies shown for the EN layout.
    #[serde(default)]
    pub en_default: Vec<String>,
    #[serde(default)]
    pub after: HashMap<String, Vec<String>>,
}

/// One key with canonical geometry.
#[derive(Clone, Debug)]
pub struct Key {
    pub label: String,
    /// Row index in the layout grid (0 = top letter row).
    pub row: usize,
    pub col: usize,
    pub x0: f32,
    pub y0: f32,
    pub x1: f32,
    pub y1: f32,
}

impl Key {
    pub fn cx(&self) -> f32 {
        (self.x0 + self.x1) * 0.5
    }
    pub fn cy(&self) -> f32 {
        (self.y0 + self.y1) * 0.5
    }
    pub fn is_char(&self) -> bool {
        !self.label.starts_with('$')
    }
}

/// Computed geometry for one layout (`ru`, `en`, `sym`).
#[derive(Clone, Debug)]
pub struct Geometry {
    pub name: String,
    pub keys: Vec<Key>,
    /// rows[r][c] = index into `keys`.
    pub rows: Vec<Vec<usize>>,
    pub height: f32,
    pub gap: f32,
    /// Key centers for alphabetic characters (lowercase).
    pub char_centers: HashMap<char, (f32, f32)>,
}

impl Geometry {
    pub fn build(name: &str, rows: &[Vec<String>], kb: &KeyboardModel) -> Geometry {
        let gap = kb.gap.max(0.0);
        let mut keys: Vec<Key> = Vec::new();
        let mut idx_rows: Vec<Vec<usize>> = Vec::new();
        let mut y = 0.0f32;
        for (r, row) in rows.iter().enumerate() {
            let rh = kb.row_heights.get(r).copied().unwrap_or(1.0).max(0.2);
            let weights: Vec<f32> = row
                .iter()
                .map(|l| kb.weights.get(l).copied().unwrap_or(1.0).max(0.2))
                .collect();
            let total: f32 = weights.iter().sum();
            let total = if total <= 0.0 { 1.0 } else { total };
            let mut x = 0.0f32;
            let mut idx_row = Vec::new();
            for (c, label) in row.iter().enumerate() {
                let w = weights[c] / total * NORM_W;
                let id = keys.len();
                keys.push(Key {
                    label: label.clone(),
                    row: r,
                    col: c,
                    x0: x,
                    y0: y,
                    x1: x + w,
                    y1: y + rh,
                });
                idx_row.push(id);
                x += w;
            }
            idx_rows.push(idx_row);
            y += rh + gap;
        }
        let height = (y - gap).max(0.5);
        let mut char_centers = HashMap::new();
        for k in &keys {
            let mut it = k.label.chars();
            if let (Some(ch), None) = (it.next(), it.next()) {
                if ch.is_alphabetic() {
                    for lc in ch.to_lowercase() {
                        char_centers.entry(lc).or_insert((k.cx(), k.cy()));
                    }
                }
            }
        }
        if let Some(c) = char_centers.get(&'е').copied() {
            char_centers.entry('ё').or_insert(c);
        }
        Geometry {
            name: name.to_string(),
            keys,
            rows: idx_rows,
            height,
            gap,
            char_centers,
        }
    }

    /// Viewport in canonical units for this layout's height.
    pub fn row_count(&self) -> usize {
        self.rows.len()
    }

    /// Key under a canonical point (if any).
    pub fn key_at(&self, x: f32, y: f32) -> Option<usize> {
        self.keys.iter().position(|k| x >= k.x0 && x <= k.x1 && y >= k.y0 && y <= k.y1)
    }

    /// D-pad hop in row/column space: returns key index.
    pub fn hop(&self, from: usize, dir: HopDir) -> Option<usize> {
        let key = self.keys.get(from)?;
        let (r, c) = (key.row, key.col);
        match dir {
            HopDir::Left => {
                if c > 0 {
                    Some(self.rows[r][c - 1])
                } else {
                    None
                }
            }
            HopDir::Right => self.rows[r].get(c + 1).copied(),
            HopDir::Down => {
                if r + 1 < self.rows.len() {
                    Some(self.nearest_in_row(r + 1, key.cx()))
                } else {
                    None
                }
            }
            HopDir::Up => {
                if r > 0 {
                    Some(self.nearest_in_row(r - 1, key.cx()))
                } else {
                    None
                }
            }
        }
    }

    pub fn nearest_in_row(&self, row: usize, x: f32) -> usize {
        let mut best = self.rows[row][0];
        let mut best_d = f32::MAX;
        for &id in &self.rows[row] {
            let d = (self.keys[id].cx() - x).abs();
            if d < best_d {
                best_d = d;
                best = id;
            }
        }
        best
    }

    /// Find a key index by label (first match).
    pub fn find(&self, label: &str) -> Option<usize> {
        self.keys.iter().position(|k| k.label == label)
    }

    /// Map a touchpad point (1920x1080) to canonical coordinates.
    pub fn pad_to_canonical(&self, x: f32, y: f32) -> (f32, f32) {
        let nx = (x / 1920.0).clamp(0.0, 1.0) * NORM_W;
        let ny = (y / 1080.0).clamp(0.0, 1.0) * self.height;
        (nx, ny)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HopDir {
    Left,
    Right,
    Up,
    Down,
}

/// How a key label should be displayed on the overlay.
pub fn key_caption(label: &str) -> &str {
    match label {
        K_SHIFT => "⇧",
        K_BACK => "⌫",
        K_123 => "123",
        K_LETTERS => "АБВ",
        K_LANG => "РУ/EN",
        K_SPACE => "пробел",
        K_PERIOD => ".",
        K_COMMA => ",",
        K_ENTER => "Ввод",
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kb() -> KeyboardModel {
        serde_json::from_str(include_str!("../data/model.json"))
            .map(|m: Model| m.keyboard)
            .unwrap()
    }

    #[test]
    fn geometry_covers_full_width_and_four_rows() {
        let kb = kb();
        for (name, rows) in [("ru", &kb.ru), ("en", &kb.en), ("sym", &kb.sym)] {
            let g = Geometry::build(name, rows, &kb);
            assert_eq!(g.rows.len(), 4);
            assert!((g.height - 4.036).abs() < 0.01, "height={}", g.height);
            for r in &g.rows {
                let first = &g.keys[r[0]];
                let last = &g.keys[*r.last().unwrap()];
                assert!(first.x0.abs() < 1e-4);
                assert!((last.x1 - NORM_W).abs() < 1e-3);
            }
            // Adjacent keys never overlap.
            for r in &g.rows {
                for w in r.windows(2) {
                    assert!(g.keys[w[0]].x1 <= g.keys[w[1]].x0 + 1e-4);
                }
            }
        }
        let ru = Geometry::build("ru", &kb.ru, &kb);
        let o = ru.find("о").expect("о key");
        let f = ru.find("ф").expect("ф key");
        assert_eq!(ru.keys[ru.hop(o, HopDir::Left).unwrap()].label, "р");
        assert_eq!(ru.keys[ru.hop(f, HopDir::Right).unwrap()].label, "ы");
        // Pad corners map to canonical corners.
        let (x, y) = ru.pad_to_canonical(1920.0, 1080.0);
        assert!((x - NORM_W).abs() < 1e-3);
        assert!((y - ru.height).abs() < 1e-3);
        // Key centers are inside their keys.
        let center = ru.char_centers.get(&'а').copied().unwrap();
        let id = ru.key_at(center.0, center.1).unwrap();
        assert_eq!(ru.keys[id].label, "а");
    }
}
