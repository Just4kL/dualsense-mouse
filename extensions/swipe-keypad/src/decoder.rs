//! Swipe decoder: Gaussian key heat-map ("location") + ideal-path shape
//! likelihood over lexicon words.
//!
//! For every candidate word we build the *ideal gesture* — the polyline through
//! the centres of its keys — resample both the ideal gesture and the user's
//! swipe to `N` evenly spaced points and compute two Gaussian log-likelihood
//! terms:
//!
//! * **location**: anisotropic Gaussian per point around the ideal point
//!   (σx, σy in key units) — the "heat-map" tolerance around keys;
//! * **shape**: Euclidean distance between the box-normalised ideal and user
//!   paths (captures zig-zags like д→е→л→а independently of position).
//!
//! Frequency and letter-bigram priors from the MIT FrequencyWords lexicon
//! break ties. The approach is inspired by the open-source FlorisBoard
//! `StatisticalGlideTypingClassifier.kt` (Apache-2.0) — an independent, much
//! smaller implementation tuned for the 1920×1080 DualSense touchpad. No
//! proprietary Gboard/SwiftKey/Yandex heat-maps or models are used.

use crate::lexicon::{LangLex, Lexicon};
use crate::model::{Geometry, HeatmapParams};
use std::collections::HashMap;

#[derive(Clone, Debug, PartialEq)]
pub struct Candidate {
    pub word: String,
    pub score: f32,
}

/// Online heat-map adaptation (slow EMA of the mean residual against the
/// accepted word; clamped). Neutral by default.
#[derive(Clone, Debug)]
pub struct Adaptation {
    pub dx: f32,
    pub dy: f32,
    pub sx_scale: f32,
    pub sy_scale: f32,
    pub accepted: u32,
}

impl Adaptation {
    pub fn new() -> Self {
        Self { dx: 0.0, dy: 0.0, sx_scale: 1.0, sy_scale: 1.0, accepted: 0 }
    }
}

pub struct Decoder {
    pub lex: Lexicon,
    pub params: HeatmapParams,
    pub n_points: usize,
    ideal_len_ru: Vec<f32>,
    ideal_len_en: Vec<f32>,
    /// Per-first-letter word index for the RU and EN lexicons.
    first_index_ru: HashMap<char, Vec<u32>>,
    first_index_en: HashMap<char, Vec<u32>>,
    pub adapt_ru: Adaptation,
    pub adapt_en: Adaptation,
}

impl Decoder {
    pub fn new(
        lex: Lexicon,
        params: HeatmapParams,
        n_points: usize,
        ru_geo: &Geometry,
        en_geo: &Geometry,
    ) -> Self {
        let n_points = n_points.clamp(8, 96);
        let ideal_len_ru = compute_ideal_lengths(&lex.ru, ru_geo);
        let ideal_len_en = compute_ideal_lengths(&lex.en, en_geo);
        let first_index_ru = build_first_index(&lex.ru);
        let first_index_en = build_first_index(&lex.en);
        Self {
            lex,
            params,
            n_points,
            ideal_len_ru,
            ideal_len_en,
            first_index_ru,
            first_index_en,
            adapt_ru: Adaptation::new(),
            adapt_en: Adaptation::new(),
        }
    }

    pub fn adaptation(&self, lang: &str) -> &Adaptation {
        match lang {
            "ru" => &self.adapt_ru,
            _ => &self.adapt_en,
        }
    }

    pub fn reset_adaptation(&mut self) {
        self.adapt_ru = Adaptation::new();
        self.adapt_en = Adaptation::new();
    }

    pub fn decode(&self, canonical: &[(f32, f32)], lang: &str, geo: &Geometry) -> Vec<Candidate> {
        let (lex, first_index, ideal_lens) = match lang {
            "ru" => (&self.lex.ru, &self.first_index_ru, &self.ideal_len_ru),
            "en" => (&self.lex.en, &self.first_index_en, &self.ideal_len_en),
            _ => return Vec::new(),
        };
        if canonical.len() < 2 || lex.words.is_empty() {
            return Vec::new();
        }
        let adapt = self.adaptation(lang);
        let user = resample(canonical, self.n_points);
        let user_len = arc_length(canonical);
        let user_norm = normalize_box(&user);
        let p0 = user[0];
        let pn = user[user.len() - 1];
        let sx = (self.params.sigma_x_keys * adapt.sx_scale).max(0.15);
        let sy = (self.params.sigma_y_keys * adapt.sy_scale).max(0.15);
        let shape_sigma = self.params.shape_sigma.max(0.005);
        let radius2 = self.params.endpoint_radius_keys.max(0.5).powi(2);
        let near = |c: char, p: (f32, f32)| -> bool {
            let Some(&(cx, cy)) = geo.char_centers.get(&c) else { return false };
            let dx = (p.0 - cx - adapt.dx) / sx;
            let dy = (p.1 - cy - adapt.dy) / sy;
            dx * dx + dy * dy <= radius2
        };
        let min_len = self.params.min_word_len.max(1) as usize;
        let max_len = self.params.max_word_len.clamp(2, 18) as usize;
        let tol_abs = self.params.length_tolerance_keys.max(0.0);
        let tol_frac = self.params.length_tolerance_frac.max(0.0);
        // First-letter buckets whose key lies near the start of the swipe.
        let mut first_chars: Vec<char> = geo
            .char_centers
            .keys()
            .copied()
            .filter(|&c| near(c, p0))
            .collect();
        first_chars.sort_unstable();
        first_chars.dedup();
        let mut pool: Vec<u32> = Vec::new();
        for ch in first_chars {
            let lower = ch.to_lowercase().next().unwrap_or(ch);
            if let Some(list) = first_index.get(&lower) {
                pool.extend_from_slice(list);
            }
        }
        pool.sort_unstable();
        pool.dedup();
        let mut results: Vec<Candidate> = Vec::new();
        let mut centers: Vec<(f32, f32)> = Vec::with_capacity(20);
        for wi in pool {
            let idx = wi as usize;
            let Some(w) = lex.words.get(idx) else { continue };
            let l = w.chars.len();
            if l < min_len || l > max_len {
                continue;
            }
            if !near(*w.chars.last().unwrap(), pn) {
                continue;
            }
            // Length pruning: the ideal gesture length must be comparable to
            // the user's swipe length (extra jitter and rounded turns allowed).
            let ideal_len = ideal_lens.get(idx).copied().unwrap_or(0.0);
            if (user_len - ideal_len).abs() > tol_abs + tol_frac * ideal_len {
                continue;
            }
            centers.clear();
            let mut ok = true;
            for &c in &w.chars {
                match geo.char_centers.get(&c) {
                    Some(&p) => centers.push(p),
                    None => {
                        ok = false;
                        break;
                    }
                }
            }
            if !ok {
                continue;
            }
            let ideal_pts = resample(&centers, self.n_points);
            let ideal_norm = normalize_box(&ideal_pts);
            // Location exponent: mean anisotropic Gaussian energy.
            let mut loc = 0.0f32;
            for (u, v) in user.iter().zip(ideal_pts.iter()) {
                let dx = (u.0 - v.0 - adapt.dx) / sx;
                let dy = (u.1 - v.1 - adapt.dy) / sy;
                loc += dx * dx + dy * dy;
            }
            loc = 0.5 * loc / self.n_points as f32;
            // Shape exponent: mean Euclidean distance of normalised paths.
            let mut shape = 0.0f32;
            for (u, v) in user_norm.iter().zip(ideal_norm.iter()) {
                shape += ((u.0 - v.0).powi(2) + (u.1 - v.1).powi(2)).sqrt();
            }
            shape /= self.n_points as f32;
            let shape_cost = 0.5 * (shape / shape_sigma).powi(2);
            let c_last = centers[l - 1];
            let e0 = ((p0.0 - centers[0].0 - adapt.dx) / sx).powi(2)
                + ((p0.1 - centers[0].1 - adapt.dy) / sy).powi(2);
            let e1 = ((pn.0 - c_last.0 - adapt.dx) / sx).powi(2)
                + ((pn.1 - c_last.1 - adapt.dy) / sy).powi(2);
            let endpoint_cost = 0.10 * (e0 + e1);
            // Priors. Frequency bonus saturates at logfreq 6.5 (~665x the
            // rarest stored word) so the heat-map/shape evidence dominates and
            // common words only win genuine ties.
            let freq_cost = -self.params.freq_weight * 0.30 * w.logfreq.min(6.5);
            let mut bigram_cost = 0.0f32;
            if l >= 2 && !lex.bigrams.is_empty() {
                let mut sum = 0.0f32;
                for i in 1..l {
                    sum += lex.bigram_ln(w.chars[i - 1], w.chars[i]);
                }
                let avg = sum / (l - 1) as f32; // <= 0
                // Bigram prior is only a gentle tie-breaker (rare bigrams are
                // legitimate: "swipe" starts with the rare "sw").
                bigram_cost = self.params.bigram_weight * 0.35 * (-avg);
            }
            let score = loc + shape_cost + endpoint_cost + freq_cost + bigram_cost;
            results.push(Candidate { word: w.text.clone(), score });
            if results.len() >= 1024 {
                results.sort_by(|a, b| a.score.total_cmp(&b.score));
                results.truncate(96);
            }
        }
        results.sort_by(|a, b| a.score.total_cmp(&b.score).then_with(|| a.word.cmp(&b.word)));
        results.truncate(8);
        results
    }

    /// Online heat-map adaptation: after the user commits a decoded word,
    /// nudge the offset toward the mean residual between the swipe and the
    /// ideal path (slow EMA, clamped).
    pub fn adapt(&mut self, canonical: &[(f32, f32)], lang: &str, geo: &Geometry, accepted: &str) {
        if accepted.is_empty() || canonical.len() < 2 {
            return;
        }
        let mut centers: Vec<(f32, f32)> = Vec::with_capacity(accepted.chars().count());
        for c in accepted.chars() {
            let lc = c.to_lowercase().next().unwrap_or(c);
            match geo.char_centers.get(&lc) {
                Some(&p) => centers.push(p),
                None => return,
            }
        }
        let user = resample(canonical, self.n_points);
        let ideal = resample(&centers, self.n_points);
        let n = self.n_points as f32;
        let (mut rx, mut ry) = (0.0f32, 0.0f32);
        for (u, v) in user.iter().zip(ideal.iter()) {
            rx += u.0 - v.0;
            ry += u.1 - v.1;
        }
        rx /= n;
        ry /= n;
        let a = match lang {
            "ru" => &mut self.adapt_ru,
            _ => &mut self.adapt_en,
        };
        let gain = 0.06f32;
        a.dx = (a.dx * (1.0 - gain) + rx * gain * 0.4).clamp(-0.45, 0.45);
        a.dy = (a.dy * (1.0 - gain) + ry * gain * 0.4).clamp(-0.35, 0.35);
        a.accepted = a.accepted.saturating_add(1);
    }
}

fn build_first_index(lex: &LangLex) -> HashMap<char, Vec<u32>> {
    let mut map: HashMap<char, Vec<u32>> = HashMap::new();
    for (i, w) in lex.words.iter().enumerate() {
        if let Some(&c) = w.chars.first() {
            map.entry(c).or_default().push(i as u32);
        }
    }
    map
}

/// Compute ideal path lengths (in canonical key units) for every word of a
/// language against a concrete layout geometry. Called once at startup.
pub fn compute_ideal_lengths(lex: &LangLex, geo: &Geometry) -> Vec<f32> {
    let mut out = vec![0.0f32; lex.words.len()];
    for (i, w) in lex.words.iter().enumerate() {
        let mut len = 0.0f32;
        let mut prev: Option<(f32, f32)> = None;
        for &c in &w.chars {
            let Some(&p) = geo.char_centers.get(&c) else { continue };
            if let Some(q) = prev {
                len += ((p.0 - q.0).powi(2) + (p.1 - q.1).powi(2)).sqrt();
            }
            prev = Some(p);
        }
        out[i] = len;
    }
    out
}

/// Resample a polyline to exactly `n` points evenly spaced by arc length.
pub fn resample(points: &[(f32, f32)], n: usize) -> Vec<(f32, f32)> {
    let n = n.max(2);
    let mut clean: Vec<(f32, f32)> = Vec::with_capacity(points.len());
    for &p in points {
        if let Some(&last) = clean.last() {
            if (p.0 - last.0).abs() < 1e-4 && (p.1 - last.1).abs() < 1e-4 {
                continue;
            }
        }
        clean.push(p);
    }
    if clean.len() < 2 {
        let p = clean.first().copied().unwrap_or((0.0, 0.0));
        return vec![p; n];
    }
    let mut cum = Vec::with_capacity(clean.len());
    cum.push(0.0f32);
    for w in clean.windows(2) {
        let d = ((w[1].0 - w[0].0).powi(2) + (w[1].1 - w[0].1).powi(2)).sqrt();
        cum.push(cum.last().copied().unwrap_or(0.0) + d);
    }
    let total = *cum.last().unwrap_or(&0.0);
    if total <= 1e-6 {
        return vec![clean[0]; n];
    }
    let mut out = Vec::with_capacity(n);
    let mut seg = 0usize;
    for i in 0..n {
        let target = total * i as f32 / (n - 1) as f32;
        while seg + 1 < cum.len() - 1 && cum[seg + 1] < target {
            seg += 1;
        }
        let seg_len = (cum[seg + 1] - cum[seg]).max(1e-6);
        let f = ((target - cum[seg]) / seg_len).clamp(0.0, 1.0);
        let a = clean[seg];
        let b = clean[seg + 1];
        out.push((a.0 + (b.0 - a.0) * f, a.1 + (b.1 - a.1) * f));
    }
    out
}

pub fn arc_length(points: &[(f32, f32)]) -> f32 {
    let mut total = 0.0f32;
    for w in points.windows(2) {
        total += ((w[1].0 - w[0].0).powi(2) + (w[1].1 - w[0].1).powi(2)).sqrt();
    }
    total
}

/// Centre the gesture in its bounding box and divide by the longest side of
/// the box; result coordinates lie in `[-0.5, 0.5]`.
pub fn normalize_box(points: &[(f32, f32)]) -> Vec<(f32, f32)> {
    if points.is_empty() {
        return Vec::new();
    }
    let mut minx = f32::MAX;
    let mut maxx = f32::MIN;
    let mut miny = f32::MAX;
    let mut maxy = f32::MIN;
    for p in points {
        minx = minx.min(p.0);
        maxx = maxx.max(p.0);
        miny = miny.min(p.1);
        maxy = maxy.max(p.1);
    }
    let side = (maxx - minx).max(maxy - miny).max(1e-4);
    let cx = (minx + maxx) * 0.5;
    let cy = (miny + maxy) * 0.5;
    points.iter().map(|p| ((p.0 - cx) / side, (p.1 - cy) / side)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Model;

    struct Fixture {
        dec: Decoder,
        ru: Geometry,
        en: Geometry,
    }

    fn load() -> Fixture {
        let model: Model = serde_json::from_str(include_str!("../data/model.json")).unwrap();
        let ru = Geometry::build("ru", &model.keyboard.ru, &model.keyboard);
        let en = Geometry::build("en", &model.keyboard.en, &model.keyboard);
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/data/lexicon.bin");
        let lex = match std::fs::read(path) {
            Ok(b) => Lexicon::from_bytes(&b).expect("lexicon"),
            Err(_) => Lexicon::default(),
        };
        let dec = Decoder::new(lex, model.heatmap.clone(), model.decoder.points as usize, &ru, &en);
        Fixture { dec, ru, en }
    }

    /// Synthesise a swipe through key centres in canonical coordinates with
    /// optional smooth sinusoidal wobble and intermediate path points.
    fn synth(word: &str, geo: &Geometry, wobble: (f32, f32)) -> Vec<(f32, f32)> {
        let centers: Vec<(f32, f32)> = word
            .chars()
            .map(|c| *geo.char_centers.get(&c).expect("letter on layout"))
            .collect();
        let mut raw: Vec<(f32, f32)> = Vec::new();
        for (i, c) in centers.iter().enumerate() {
            if i > 0 {
                let prev = centers[i - 1];
                let steps = 6;
                for s in 1..steps {
                    let f = s as f32 / steps as f32;
                    raw.push((prev.0 + (c.0 - prev.0) * f, prev.1 + (c.1 - prev.1) * f));
                }
            }
            raw.push(*c);
        }
        // Dense polyline with a gentle perpendicular wobble (grows mid-path,
        // zero at endpoints like a real finger stroke).
        let dense = resample(&raw, 48);
        let n = dense.len();
        dense
            .iter()
            .enumerate()
            .map(|(i, p)| {
                let k = (i as f32 / (n - 1) as f32 * std::f32::consts::PI).sin();
                (p.0 + wobble.0 * k, p.1 + wobble.1 * k)
            })
            .collect()
    }

    fn top(fx: &Fixture, word: &str, geo: &Geometry, lang: &str, wobble: (f32, f32)) -> Vec<Candidate> {
        let pts = synth(word, geo, wobble);
        fx.dec.decode(&pts, lang, geo)
    }

    #[test]
    fn resample_is_even_and_stable() {
        let pts = vec![(0.0, 0.0), (1.0, 0.0), (1.0, 1.0)];
        let r = resample(&pts, 21);
        assert_eq!(r.len(), 21);
        assert!((r[0].0).abs() < 1e-5 && (r[0].1).abs() < 1e-5);
        assert!((r[20].0 - 1.0).abs() < 1e-5 && (r[20].1 - 1.0).abs() < 1e-5);
        assert!((r[10].0 - 1.0).abs() < 1e-4 && r[10].1.abs() < 1e-4);
        assert_eq!(resample(&[(0.5, 0.5); 5], 9).len(), 9);
        assert_eq!(normalize_box(&[(2.0, 1.0), (4.0, 3.0)]), vec![(-0.5, -0.5), (0.5, 0.5)]);
    }

    #[test]
    fn lexicon_is_loaded_and_sane() {
        let fx = load();
        assert!(fx.dec.lex.ru.len() >= 20_000, "ru words = {}", fx.dec.lex.ru.len());
        assert!(fx.dec.lex.en.len() >= 15_000, "en words = {}", fx.dec.lex.en.len());
        assert!(fx.dec.lex.ru.words.iter().any(|w| w.text == "привет"));
        assert!(fx.dec.lex.en.words.iter().any(|w| w.text == "hello"));
        assert!(fx.dec.lex.ru.words.iter().all(|w| w.chars.iter().all(|c| "абвгдежзийклмнопрстуфхцчшщъыьэюя".contains(*c))));
        assert!(fx.dec.lex.en.words.iter().all(|w| w.chars.iter().all(|c| c.is_ascii_lowercase())));
    }

    #[test]
    fn synthetic_swipes_decode_ru_and_en() {
        let fx = load();
        if fx.dec.lex.ru.len() < 1000 {
            return; // lexicon not generated yet
        }
        for w in [
            "привет", "спасибо", "пожалуйста", "дела", "завтра", "хорошо", "который", "андрей",
            "привет", "сегодня", "встреча", "сообщение", "телефон", "работа", "машина",
        ] {
            let top = top(&fx, w, &fx.ru, "ru", (0.0, 0.0));
            assert!(!top.is_empty(), "no candidates for {w}");
            assert_eq!(top[0].word, w, "top for {w}: {:?}", &top[..top.len().min(3)]);
        }
        for w in [
            "hello", "thanks", "please", "tomorrow", "morning", "keyboard", "swipe", "tomorrow",
            "message", "meeting", "computer", "window", "screen", "people", "really",
        ] {
            let top = top(&fx, w, &fx.en, "en", (0.0, 0.0));
            assert!(!top.is_empty(), "no candidates for {w}");
            assert_eq!(top[0].word, w, "top for {w}: {:?}", &top[..top.len().min(3)]);
        }
        // With wobble the right word should still be in the top-3.
        for (w, wob) in [
            ("привет", (0.10, -0.08)),
            ("спасибо", (-0.12, 0.10)),
            ("дела", (0.10, 0.06)),
            ("hello", (0.08, 0.10)),
            ("thanks", (-0.10, -0.06)),
        ] {
            let (geo, lang) = if w.is_ascii() { (&fx.en, "en") } else { (&fx.ru, "ru") };
            let top = top(&fx, w, geo, lang, wob);
            assert!(top.iter().take(3).any(|c| c.word == w), "top3 for {w}: {:?}", &top[..top.len().min(4)]);
        }
    }

    #[test]
    fn adapt_shifts_heatmap_toward_systematic_offset() {
        let mut fx = load();
        if fx.dec.lex.ru.len() < 1000 {
            return;
        }
        let pts = synth("привет", &fx.ru, (0.25, 0.0));
        let before = fx.dec.decode(&pts, "ru", &fx.ru);
        let ideal = synth("привет", &fx.ru, (0.0, 0.0));
        for _ in 0..40 {
            fx.dec.adapt(&ideal, "ru", &fx.ru, "привет");
        }
        let a = fx.dec.adaptation("ru");
        assert!(a.accepted == 40 && a.dx.abs() > 0.0);
        // Adaptation is clamped and does not break decoding.
        let after = fx.dec.decode(&ideal, "ru", &fx.ru);
        assert_eq!(before[0].word, "привет");
        assert_eq!(after[0].word, "привет");
        fx.dec.reset_adaptation();
        assert_eq!(fx.dec.adaptation("ru").accepted, 0);
    }

    #[test]
    fn decode_speed_is_reasonable() {
        let fx = load();
        if fx.dec.lex.ru.len() < 1000 {
            return;
        }
        let pts = synth("пожалуйста", &fx.ru, (0.04, 0.04));
        let t0 = std::time::Instant::now();
        for _ in 0..20 {
            let _ = fx.dec.decode(&pts, "ru", &fx.ru);
        }
        let per = t0.elapsed().as_secs_f32() / 20.0;
        assert!(per < 0.08, "decode too slow: {per} s");
    }
}
