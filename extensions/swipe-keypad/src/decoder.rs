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
    /// True when the candidate came from the scale/shift-aligned fallback.
    /// Callers must not feed such a match back into the offset adaptation:
    /// its residual is explained by the fit scale, not by a heat-map bias.
    pub aligned: bool,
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

/// Fixed-point scale for prepared ideal paths (key units -> i16). Halves RAM
/// compared with f32 pairs while keeping ~0.0005 key-unit precision.
const PATH_Q: f32 = 2048.0;
const PATH_INV: f32 = 1.0 / PATH_Q;

#[inline]
fn deq(p: (i16, i16)) -> (f32, f32) {
    (p.0 as f32 * PATH_INV, p.1 as f32 * PATH_INV)
}

#[inline]
fn quant(p: (f32, f32)) -> (i16, i16) {
    (
        (p.0 * PATH_Q).round().clamp(i16::MIN as f32, i16::MAX as f32) as i16,
        (p.1 * PATH_Q).round().clamp(i16::MIN as f32, i16::MAX as f32) as i16,
    )
}

/// Precomputed ideal gesture of one word, stored in flat quantized arrays
/// indexed by `word_index * n_points`. Computing these once at startup removes
/// an allocation + resample per candidate from every preview frame.
pub struct PreparedLang {
    pub ideal: Vec<(i16, i16)>,
    pub ideal_norm: Vec<(i16, i16)>,
    pub lengths: Vec<f32>,
    pub groups: Vec<WordGroup>,
    /// Words whose first and last letters share the same key (start/end chord
    /// is zero, e.g. "level", "that", "сейчас"). They cannot use chord-based
    /// alignment and are handled by the start-anchored scale pass instead.
    pub same_end: Vec<u32>,
}

/// Words grouped by (first letter, last letter). Every word in a group shares
/// the same affine alignment derived from the swipe start/end chord, so a
/// gesture drawn off-centre or smaller than the pad still decodes correctly.
pub struct WordGroup {
    pub first: (f32, f32),
    pub last: (f32, f32),
    pub mid: (f32, f32),
    pub chord: f32,
    pub members: Vec<u32>,
}

pub struct Decoder {
    pub lex: Lexicon,
    pub params: HeatmapParams,
    pub n_points: usize,
    prep_ru: PreparedLang,
    prep_en: PreparedLang,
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
        let prep_ru = prepare_lang(&lex.ru, ru_geo, n_points);
        let prep_en = prepare_lang(&lex.en, en_geo, n_points);
        let first_index_ru = build_first_index(&lex.ru);
        let first_index_en = build_first_index(&lex.en);
        Self {
            lex,
            params,
            n_points,
            prep_ru,
            prep_en,
            first_index_ru,
            first_index_en,
            adapt_ru: Adaptation::new(),
            adapt_en: Adaptation::new(),
        }
    }

    /// Frequency prior (negative cost): common words win genuine ties. The
    /// stored log-frequency spans ~0..11, so there is no flat 6.5 cap anymore.
    pub fn frequency_cost(&self, logfreq: f32) -> f32 {
        -self.params.freq_weight * 0.30 * logfreq.max(0.0)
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

    fn score_word(
        &self,
        lex: &LangLex,
        idx: usize,
        prep: &PreparedLang,
        aligned: &[(f32, f32)],
        user_norm: &[(f32, f32)],
        sx: f32,
        sy: f32,
        shape_sigma: f32,
        adapt: &Adaptation,
        ctx_next: Option<&[(u32, f32)]>,
    ) -> f32 {
        let n = self.n_points;
        let base = idx * n;
        let ideal = &prep.ideal[base..base + n];
        let ideal_norm = &prep.ideal_norm[base..base + n];
        let mut loc = 0.0f32;
        for (u, v) in aligned.iter().zip(ideal.iter()) {
            let v = deq(*v);
            let dx = (u.0 - v.0 - adapt.dx) / sx;
            let dy = (u.1 - v.1 - adapt.dy) / sy;
            loc += dx * dx + dy * dy;
        }
        loc = 0.5 * loc / n as f32;
        let mut shape = 0.0f32;
        for (u, v) in user_norm.iter().zip(ideal_norm.iter()) {
            let v = deq(*v);
            shape += ((u.0 - v.0).powi(2) + (u.1 - v.1).powi(2)).sqrt();
        }
        shape /= n as f32;
        let shape_cost = 0.5 * (shape / shape_sigma).powi(2);
        let p0 = aligned[0];
        let pn = aligned[n - 1];
        let i0 = deq(ideal[0]);
        let i1 = deq(ideal[n - 1]);
        let e0 = ((p0.0 - i0.0 - adapt.dx) / sx).powi(2)
            + ((p0.1 - i0.1 - adapt.dy) / sy).powi(2);
        let e1 = ((pn.0 - i1.0 - adapt.dx) / sx).powi(2)
            + ((pn.1 - i1.1 - adapt.dy) / sy).powi(2);
        let endpoint_cost = 0.10 * (e0 + e1);
        let w = &lex.words[idx];
        let freq_cost = self.frequency_cost(w.logfreq);
        let mut bigram_cost = 0.0f32;
        let l = w.chars.len();
        if l >= 2 && !lex.bigrams.is_empty() {
            let mut sum = 0.0f32;
            for i in 1..l {
                sum += lex.bigram_ln(w.chars[i - 1], w.chars[i]);
            }
            let avg = sum / (l - 1) as f32; // <= 0
            // Bigram prior is only a gentle tie-breaker.
            bigram_cost = self.params.bigram_weight * 0.35 * (-avg);
        }
        // Word-level context: boost candidates that commonly follow the
        // previously committed word in open corpora (next-word prediction
        // also improves swipe disambiguation on ambiguous gestures).
        let context_cost = match ctx_next {
            Some(list) => list
                .iter()
                .find(|(id, _)| *id as usize == idx)
                .map(|(_, w)| -self.params.context_weight * (*w))
                .unwrap_or(0.0),
            None => 0.0,
        };
        loc + shape_cost + endpoint_cost + freq_cost + bigram_cost + context_cost
    }

    pub fn decode(&self, canonical: &[(f32, f32)], lang: &str, geo: &Geometry) -> Vec<Candidate> {
        self.decode_with_context(canonical, lang, geo, None)
    }

    /// Like `decode`, with an optional previous word: candidates that commonly
    /// follow it get a bounded language-model boost.
    pub fn decode_with_context(
        &self,
        canonical: &[(f32, f32)],
        lang: &str,
        geo: &Geometry,
        context: Option<&str>,
    ) -> Vec<Candidate> {
        let (lex, prep, first_index) = match lang {
            "ru" => (&self.lex.ru, &self.prep_ru, &self.first_index_ru),
            "en" => (&self.lex.en, &self.prep_en, &self.first_index_en),
            _ => return Vec::new(),
        };
        if canonical.len() < 2 || lex.words.is_empty() {
            return Vec::new();
        }
        let ctx_next: Option<&[(u32, f32)]> = context
            .and_then(|w| lex.find_id(w))
            .and_then(|pid| lex.next_words.get(&pid))
            .map(|v| v.as_slice());
        let adapt = self.adaptation(lang);
        let n = self.n_points;
        let user = resample(canonical, n);
        let user_len = arc_length(canonical);
        let user_norm = normalize_box(&user);
        let p0 = user[0];
        let pn = user[n - 1];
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
        let mut results: Vec<Candidate> = Vec::new();
        let push = |word: &str, score: f32, aligned: bool, results: &mut Vec<Candidate>| {
            results.push(Candidate { word: word.to_string(), score, aligned });
            if results.len() >= 2048 {
                results.sort_by(|a, b| a.score.total_cmp(&b.score));
                results.truncate(128);
            }
        };

        // ---- Pass 1: anchored decode (exact placement) ----
        // Handles centered swipes and words whose first and last letters are
        // the same (their start/end chord is zero, so pass 2 skips them).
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
            let ideal_len = prep.lengths.get(idx).copied().unwrap_or(0.0);
            if (user_len - ideal_len).abs() > tol_abs + tol_frac * ideal_len {
                continue;
            }
            let score = self.score_word(
                lex, idx, prep, &user, &user_norm, sx, sy, shape_sigma, adapt, ctx_next,
            );
            push(&w.text, score, false, &mut results);
        }

        // ---- Pass 2: affine-aligned fallback (off-centre / scaled swipes) ----
        // A finger swipe may cover only part of the pad and/or start between
        // keys. This pass is only needed when the anchored pass is not already
        // confident: exact 1:1 gestures keep their natural interpretation
        // (otherwise frequency alone could prefer a shorter, rescaled word).
        // For every plausible (first letter, last letter) pair we fit a
        // uniform scale + translation that maps the user's start/end chord
        // onto the pair's key centres, then score the aligned gesture normally.
        let anchored_best = results.iter().map(|c| c.score).fold(f32::INFINITY, f32::min);
        let chord_user = ((pn.0 - p0.0).powi(2) + (pn.1 - p0.1).powi(2)).sqrt();
        let need_fallback = results.is_empty() || anchored_best > 0.12;
        let mut aligned: Vec<(f32, f32)> = vec![(0.0, 0.0); n];
        if need_fallback && chord_user >= 0.15 && !prep.groups.is_empty() {
            let mid_user = ((p0.0 + pn.0) * 0.5, (p0.1 + pn.1) * 0.5);
            for group in &prep.groups {
                let s = group.chord / chord_user;
                // Plausible gesture scale (user drew 25%..400% of key scale).
                if !(0.25..=4.0).contains(&s) {
                    continue;
                }
                for (dst, &p) in aligned.iter_mut().zip(user.iter()) {
                    *dst = (
                        (p.0 - mid_user.0) * s + group.mid.0,
                        (p.1 - mid_user.1) * s + group.mid.1,
                    );
                }
                // Cheap endpoint prefilter before scoring group members.
                let a0 = aligned[0];
                let an = aligned[n - 1];
                let e0 = ((a0.0 - group.first.0 - adapt.dx) / sx).powi(2)
                    + ((a0.1 - group.first.1 - adapt.dy) / sy).powi(2);
                let e1 = ((an.0 - group.last.0 - adapt.dx) / sx).powi(2)
                    + ((an.1 - group.last.1 - adapt.dy) / sy).powi(2);
                if e0 + e1 > 36.0 {
                    continue;
                }
                let aligned_len = user_len * s;
                // Mild prior toward natural key-scale swipes: scaling a long
                // zig-zag down to a short 2-letter chord must cost extra.
                let scale_cost = 2.0 * s.ln().powi(2);
                for &wi in &group.members {
                    let idx = wi as usize;
                    let Some(w) = lex.words.get(idx) else { continue };
                    let l = w.chars.len();
                    if l < min_len || l > max_len {
                        continue;
                    }
                    let ideal_len = prep.lengths.get(idx).copied().unwrap_or(0.0);
                    if (aligned_len - ideal_len).abs() > tol_abs + tol_frac * ideal_len {
                        continue;
                    }
                    // Alignment prior: prefer gestures that already fit the
                    // pad 1:1 unless a scaled/shifted interpretation is clearly
                    // better (offsets, not just noise, justify re-scaling).
                    let score = self.score_word(
                        lex, idx, prep, &aligned, &user_norm, sx, sy, shape_sigma, adapt, ctx_next,
                    ) + scale_cost
                        + 0.05;
                    push(&w.text, score, true, &mut results);
                }
            }
        }

        // ---- Pass 3: same-start/end words (zero chord) ----
        // Words like "level", "that", "remember" or "сейчас" start and end on
        // the same key, so chord alignment cannot fit them. Scale the gesture
        // by ideal_length/user_length and anchor its start at the first key;
        // this recovers scaled/shifted loop-shaped swipes without touching the
        // fast anchored path.
        if need_fallback && user_len >= 0.15 && !prep.same_end.is_empty() {
            for &wi in &prep.same_end {
                let idx = wi as usize;
                let Some(w) = lex.words.get(idx) else { continue };
                let l = w.chars.len();
                if l < min_len || l > max_len {
                    continue;
                }
                let ideal_len = prep.lengths.get(idx).copied().unwrap_or(0.0);
                if ideal_len < 0.2 {
                    continue;
                }
                let s = ideal_len / user_len;
                if !(0.25..=4.0).contains(&s) {
                    continue;
                }
                let base = idx * n;
                let first = deq(prep.ideal[base]);
                for (dst, &p) in aligned.iter_mut().zip(user.iter()) {
                    *dst = (
                        (p.0 - p0.0) * s + first.0,
                        (p.1 - p0.1) * s + first.1,
                    );
                }
                let scale_cost = 2.0 * s.ln().powi(2);
                let score = self.score_word(
                    lex, idx, prep, &aligned, &user_norm, sx, sy, shape_sigma, adapt, ctx_next,
                ) + scale_cost
                    + 0.05;
                push(&w.text, score, true, &mut results);
            }
        }

        results.sort_by(|a, b| a.score.total_cmp(&b.score).then_with(|| a.word.cmp(&b.word)));
        let mut out: Vec<Candidate> = Vec::with_capacity(8);
        for c in results {
            if out.iter().any(|o| o.word == c.word) {
                continue;
            }
            out.push(c);
            if out.len() >= 8 {
                break;
            }
        }
        out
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

fn prepare_lang(lex: &LangLex, geo: &Geometry, n_points: usize) -> PreparedLang {
    let count = lex.words.len();
    let mut ideal: Vec<(i16, i16)> = vec![(0, 0); count * n_points];
    let mut ideal_norm: Vec<(i16, i16)> = vec![(0, 0); count * n_points];
    let mut lengths = vec![0.0f32; count];
    let mut groups: Vec<WordGroup> = Vec::new();
    let mut same_end: Vec<u32> = Vec::new();
    let mut group_index: HashMap<(char, char), usize> = HashMap::new();
    let mut centers: Vec<(f32, f32)> = Vec::with_capacity(18);
    for (idx, w) in lex.words.iter().enumerate() {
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
        if !ok || centers.len() < 2 {
            continue;
        }
        lengths[idx] = arc_length(&centers);
        let resampled = resample(&centers, n_points);
        let normalized = normalize_box(&resampled);
        let base = idx * n_points;
        for (k, &p) in resampled.iter().enumerate() {
            ideal[base + k] = quant(p);
        }
        for (k, &p) in normalized.iter().enumerate() {
            ideal_norm[base + k] = quant(p);
        }
        let first = centers[0];
        let last = centers[centers.len() - 1];
        let chord = ((last.0 - first.0).powi(2) + (last.1 - first.1).powi(2)).sqrt();
        if chord < 0.05 {
            same_end.push(idx as u32);
            continue;
        }
        let key = (w.chars[0], *w.chars.last().unwrap());
        let gi = match group_index.get(&key).copied() {
            Some(i) => i,
            None => {
                let i = groups.len();
                groups.push(WordGroup {
                    first,
                    last,
                    mid: ((first.0 + last.0) * 0.5, (first.1 + last.1) * 0.5),
                    chord,
                    members: Vec::new(),
                });
                group_index.insert(key, i);
                i
            }
        };
        groups[gi].members.push(idx as u32);
    }
    PreparedLang { ideal, ideal_norm, lengths, groups, same_end }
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
        let bytes = std::fs::read(path).expect("data/lexicon.bin must be present for tests");
        let lex = Lexicon::from_bytes(&bytes).expect("lexicon");
        let dec = Decoder::new(lex, model.heatmap.clone(), model.decoder.points as usize, &ru, &en);
        Fixture { dec, ru, en }
    }

    /// Apply `x' = scale*x + dx`, `y' = scale*y + dy` to a synthetic gesture.
    fn affine(mut pts: Vec<(f32, f32)>, scale: f32, dx: f32, dy: f32) -> Vec<(f32, f32)> {
        for p in &mut pts {
            p.0 = p.0 * scale + dx;
            p.1 = p.1 * scale + dy;
        }
        pts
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
                // Collinear intermediate points keep key centres as exact
                // vertices (resampling a resampled polyline would cut corners).
                let steps = 16;
                for s in 1..steps {
                    let f = s as f32 / steps as f32;
                    raw.push((prev.0 + (c.0 - prev.0) * f, prev.1 + (c.1 - prev.1) * f));
                }
            }
            raw.push(*c);
        }
        // Gentle perpendicular wobble along arc length (zero at endpoints,
        // grows mid-path like a real finger stroke).
        let total = arc_length(&raw).max(1e-6);
        let mut out: Vec<(f32, f32)> = Vec::with_capacity(raw.len());
        let mut walked = 0.0f32;
        for (i, &p) in raw.iter().enumerate() {
            if i > 0 {
                let prev = raw[i - 1];
                walked += ((p.0 - prev.0).powi(2) + (p.1 - prev.1).powi(2)).sqrt();
            }
            let k = ((walked / total).clamp(0.0, 1.0) * std::f32::consts::PI).sin();
            out.push((p.0 + wobble.0 * k, p.1 + wobble.1 * k));
        }
        out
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
        assert!(fx.dec.lex.ru.len() >= 55_000, "ru words = {}", fx.dec.lex.ru.len());
        assert!(fx.dec.lex.en.len() >= 45_000, "en words = {}", fx.dec.lex.en.len());
        assert!(fx.dec.lex.ru.words.iter().any(|w| w.text == "привет"));
        assert!(fx.dec.lex.ru.words.iter().any(|w| w.text == "ещё"), "ё forms must be kept");
        assert!(fx.dec.lex.en.words.iter().any(|w| w.text == "hello"));
        assert!(fx.dec.lex.ru.words.iter().all(|w| w.chars.iter().all(|c| "абвгдежзийклмнопрстуфхцчшщъыьэюя".contains(*c))));
        assert!(fx.dec.lex.en.words.iter().all(|w| w.chars.iter().all(|c| c.is_ascii_lowercase())));
        // Word-level bigram model: common transitions and prefix completions.
        let of_next = fx.dec.lex.en.predict_next("of", 4);
        assert_eq!(of_next.first().map(|s| s.as_str()), Some("the"), "of -> {of_next:?}");
        let kak_next = fx.dec.lex.ru.predict_next("как", 4);
        assert!(kak_next.iter().any(|w| w == "можно"), "как -> {kak_next:?}");
        let comp = fx.dec.lex.ru.complete_prefix("прив", 4);
        assert_eq!(comp.first().map(|s| s.as_str()), Some("привет"), "прив -> {comp:?}");
        let comp_en = fx.dec.lex.en.complete_prefix("hel", 4);
        assert!(comp_en.iter().any(|w| w == "hello") && comp_en.iter().any(|w| w == "help"), "hel -> {comp_en:?}");
        // Prefix completion treats ё/е as equivalent and returns display spelling.
        let comp_yo = fx.dec.lex.ru.complete_prefix("ещ", 4);
        assert!(comp_yo.iter().any(|w| w == "ещё"), "ещ -> {comp_yo:?}");
        // Context-aware decode runs and keeps the intended word on top.
        let pts = synth("дела", &fx.ru, (0.0, 0.0));
        let with_ctx = fx.dec.decode_with_context(&pts, "ru", &fx.ru, Some("как"));
        assert_eq!(with_ctx.first().map(|c| c.word.as_str()), Some("дела"), "{with_ctx:?}");
    }

    #[test]
    fn synthetic_swipes_decode_ru_and_en() {
        let fx = load();
        for w in [
            "привет", "спасибо", "пожалуйста", "дела", "завтра", "хорошо", "который", "андрей",
            "сегодня", "встреча", "сообщение", "телефон", "работа", "машина",
        ] {
            let top = top(&fx, w, &fx.ru, "ru", (0.0, 0.0));
            assert!(!top.is_empty(), "no candidates for {w}");
            assert_eq!(top[0].word, w, "top for {w}: {:?}", &top[..top.len().min(3)]);
        }
        // English layout: common words, short words and words with repeated
        // letters (double-l / double-e collapse to the same key centre).
        for w in [
            "the", "and", "you", "that", "what", "hello", "thanks", "please", "tomorrow",
            "morning", "keyboard", "swipe", "message", "meeting", "computer", "window", "screen",
            "people", "really", "level", "letter", "coffee", "good", "look", "book",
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
            ("keyboard", (0.07, -0.09)),
            ("the", (0.05, 0.06)),
        ] {
            let (geo, lang) = if w.is_ascii() { (&fx.en, "en") } else { (&fx.ru, "ru") };
            let top = top(&fx, w, geo, lang, wob);
            assert!(top.iter().take(3).any(|c| c.word == w), "top3 for {w}: {:?}", &top[..top.len().min(4)]);
        }
    }

    #[test]
    fn english_affine_swipes_decode_after_scale_and_shift() {
        let fx = load();
        // Real fingers often swipe only part of the touchpad and/or start
        // between keys. Pure QWERTY-mental placement must survive that.
        let transforms = [
            (1.0f32, 0.35f32, 0.25f32),   // translated
            (0.85, 0.60, 0.40),           // 15% smaller, shifted
            (0.75, 0.90, 0.45),           // 25% smaller, shifted diagonally
            (0.70, 0.30, 0.30),           // 30% smaller
        ];
        let words = [
            "hello", "thanks", "please", "tomorrow", "morning", "keyboard", "message",
            "meeting", "computer", "window", "screen", "people", "really", "the", "what", "about",
        ];
        for (scale, dx, dy) in transforms {
            for w in words {
                let pts = affine(synth(w, &fx.en, (0.0, 0.0)), scale, dx, dy);
                let top = fx.dec.decode(&pts, "en", &fx.en);
                // Affine fallback must keep the intended word selectable in
                // the visible candidate strip (very common short words can
                // legitimately win the frequency tie-break).
                assert!(
                    top.iter().take(3).any(|c| c.word == w),
                    "top3 scale={scale} shift=({dx},{dy}) word={w} top={:?}",
                    top.iter().take(4).map(|c| (&c.word, c.score)).collect::<Vec<_>>()
                );
            }
        }
        // With finger wobble the right word must stay in the visible top-3.
        for (scale, dx, dy) in transforms {
            for w in ["hello", "thanks", "please", "tomorrow", "keyboard", "message", "computer"] {
                let pts = affine(synth(w, &fx.en, (0.04, -0.03)), scale, dx, dy);
                let top = fx.dec.decode(&pts, "en", &fx.en);
                assert!(
                    top.iter().take(3).any(|c| c.word == w),
                    "wobble scale={scale} shift=({dx},{dy}) word={w} top={:?}",
                    top.iter().take(4).map(|c| (&c.word, c.score)).collect::<Vec<_>>()
                );
            }
        }
    }

    #[test]
    fn russian_affine_swipes_stay_decodable() {
        let fx = load();
        for (w, scale, dx, dy) in [
            ("привет", 0.80, 0.70, 0.40),
            ("спасибо", 0.75, 0.90, 0.45),
            ("пожалуйста", 0.85, 0.50, 0.30),
            ("сообщение", 0.75, 0.80, 0.50),
        ] {
            let pts = affine(synth(w, &fx.ru, (0.05, -0.04)), scale, dx, dy);
            let top = fx.dec.decode(&pts, "ru", &fx.ru);
            assert!(
                top.iter().take(3).any(|c| c.word == w),
                "scale={scale} word={w} top={:?}",
                top.iter().take(4).map(|c| (&c.word, c.score)).collect::<Vec<_>>()
            );
        }
    }

    #[test]
    fn affine_same_start_end_words_decode() {
        let fx = load();
        for (w, scale, dx, dy) in [
            ("level", 0.75f32, 0.90f32, 0.45f32),
            ("that", 0.75, 0.90, 0.45),
            ("going", 0.80, 0.70, 0.40),
            ("thought", 0.75, 0.90, 0.45),
            ("remember", 0.80, 0.70, 0.40),
            ("tonight", 0.75, 0.90, 0.45),
            ("everyone", 0.80, 0.70, 0.40),
        ] {
            let pts = affine(synth(w, &fx.en, (0.0, 0.0)), scale, dx, dy);
            let top = fx.dec.decode(&pts, "en", &fx.en);
            assert!(
                top.iter().take(3).any(|c| c.word == w),
                "scale={scale} word={w} top={:?}",
                top.iter().take(4).map(|c| (&c.word, c.score)).collect::<Vec<_>>()
            );
        }
        for (w, scale, dx, dy) in [
            ("сейчас", 0.75f32, 0.90f32, 0.45f32),
            ("может", 0.80, 0.70, 0.40),
            ("отлично", 0.75, 0.90, 0.45),
            ("одно", 0.80, 0.70, 0.40),
            ("оно", 0.80, 0.70, 0.40),
        ] {
            let pts = affine(synth(w, &fx.ru, (0.0, 0.0)), scale, dx, dy);
            let top = fx.dec.decode(&pts, "ru", &fx.ru);
            assert!(
                top.iter().take(3).any(|c| c.word == w),
                "scale={scale} word={w} top={:?}",
                top.iter().take(4).map(|c| (&c.word, c.score)).collect::<Vec<_>>()
            );
        }
    }

    #[test]
    fn frequency_prior_is_not_flat_for_top_english_words() {
        let fx = load();
        let find = |word: &str| fx.dec.lex.en.words.iter().find(|w| w.text == word).expect(word);
        let you = find("you");
        let please = find("please");
        let hello = find("hello");
        assert!(you.logfreq > 6.5, "top words must extend past the old 6.5 cap");
        assert!(
            fx.dec.frequency_cost(you.logfreq) < fx.dec.frequency_cost(please.logfreq),
            "more frequent words must receive a strictly better prior cost"
        );
        assert!(fx.dec.frequency_cost(please.logfreq) < fx.dec.frequency_cost(hello.logfreq));
        assert!(fx.dec.frequency_cost(0.0).abs() < 1e-6);
    }

    #[test]
    fn adapt_shifts_heatmap_toward_systematic_offset() {
        let mut fx = load();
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
        let pts = synth("пожалуйста", &fx.ru, (0.04, 0.04));
        let t0 = std::time::Instant::now();
        for _ in 0..20 {
            let _ = fx.dec.decode(&pts, "ru", &fx.ru);
        }
        let per = t0.elapsed().as_secs_f32() / 20.0;
        assert!(per < 0.08, "decode too slow: {per} s");
    }
}
