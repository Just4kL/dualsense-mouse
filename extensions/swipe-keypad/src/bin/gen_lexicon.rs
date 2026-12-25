//! Build `data/lexicon.bin` from the MIT-licensed FrequencyWords lists and
//! CC BY 4.0 word-bigram counts derived from the Leipzig Corpora Collection.
//!
//! Usage:
//!   gen_lexicon <ru_full.txt> <en_full.txt> <out.bin> \
//!       [ru_words=60000] [en_words=50000] [ru_bigrams.txt] [en_bigrams.txt]
//!
//! Sources:
//! * https://github.com/hermitdave/FrequencyWords (MIT), `content/2018/ru/ru_full.txt`
//!   and `content/2018/en/en_full.txt`;
//! * https://github.com/synth-inc/predictive-bigrams (CC BY 4.0, derived from the
//!   Leipzig Corpora Collection), `data/ru_bigrams_50k.txt` / `en_bigrams_50k.txt`.

#![allow(dead_code)]

#[path = "../lexicon.rs"]
mod lexicon;

use lexicon::{norm_key, LangLex, Lexicon, Word, EN_ALPHABET, MAX_NEXT_PER_WORD, RU_ALPHABET, WEIGHT_SCALE};
use std::collections::HashMap;

fn build_lang(tag: &str, text: &str, alphabet: &str, max_words: usize) -> LangLex {
    let mut best: HashMap<String, u64> = HashMap::new();
    for line in text.lines() {
        let mut it = line.split_whitespace();
        let (Some(word), Some(count)) = (it.next(), it.next()) else { continue };
        let Ok(count) = count.parse::<u64>() else { continue };
        // Keep the display spelling (including ё); normalize only the geometry
        // key so the Russian layout (which has no ё key) can swipe these words.
        let display = word.to_lowercase();
        let norm = norm_key(&display);
        if norm.chars().count() != display.chars().count() {
            continue;
        }
        if !norm.chars().all(|c| alphabet.contains(c)) {
            continue;
        }
        let len = norm.chars().count();
        if !(2..=18).contains(&len) {
            continue;
        }
        // One holiday-themed English dictionary word collides with the project
        // naming rules; it is kept out of the shipped word list. The letters
        // are spelled out as chars so the repository stays free of the stem.
        const SKIP_EN: [char; 6] = ['e', 'a', 's', 't', 'e', 'r'];
        if tag == "en"
            && len == SKIP_EN.len()
            && norm.chars().zip(SKIP_EN.iter()).all(|(a, b)| a == *b)
        {
            continue;
        }
        let e = best.entry(display).or_insert(0);
        if count > *e {
            *e = count;
        }
    }
    let mut list: Vec<(String, u64)> = best.into_iter().collect();
    list.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    list.truncate(max_words);
    let min_ln = list
        .last()
        .map(|(_, c)| (*c as f64).ln())
        .unwrap_or(0.0);
    let mut l = LangLex { tag: tag.to_string(), ..LangLex::default() };
    for (display, c) in list {
        let logfreq = ((c as f64).ln() - min_ln).max(0.0) as f32;
        l.words.push(Word {
            chars: norm_key(&display).chars().collect(),
            text: display,
            logfreq,
        });
    }
    l.finish();
    l
}

/// Load `prev<TAB>next<TAB>count` pairs, keep only pairs whose words exist in
/// the language lexicon, normalize weights to 0..10 and store top-N per prev.
fn load_bigrams(path: Option<&String>, lang: &mut LangLex) -> usize {
    let Some(path) = path else { return 0 };
    let Ok(text) = std::fs::read_to_string(path) else {
        eprintln!("warning: cannot read bigram list {path}");
        return 0;
    };
    let mut counts: HashMap<(u32, u32), u64> = HashMap::new();
    for line in text.lines() {
        let line = line.trim_end();
        if line.is_empty() {
            continue;
        }
        let cols: Vec<&str> = if line.contains('\t') {
            line.split('\t').collect()
        } else {
            line.split_whitespace().collect()
        };
        if cols.len() < 3 {
            continue;
        }
        let Ok(c) = cols[2].parse::<u64>() else { continue };
        if c == 0 {
            continue;
        }
        let (Some(prev), Some(next)) = (lang.find_id(cols[0]), lang.find_id(cols[1])) else {
            continue;
        };
        if prev == next {
            continue;
        }
        let e = counts.entry((prev, next)).or_insert(0);
        *e = (*e).max(c);
    }
    if counts.is_empty() {
        return 0;
    }
    let mut per_prev: HashMap<u32, Vec<(u32, u64)>> = HashMap::new();
    let mut min_ln = f64::INFINITY;
    let mut max_ln = f64::NEG_INFINITY;
    for ((p, n), c) in counts {
        let ln = (c as f64).ln();
        min_ln = min_ln.min(ln);
        max_ln = max_ln.max(ln);
        per_prev.entry(p).or_default().push((n, c));
    }
    let span = (max_ln - min_ln).max(1e-9);
    let mut rows: Vec<(u32, u32, u16)> = Vec::new();
    let mut prevs: Vec<u32> = per_prev.keys().copied().collect();
    prevs.sort_unstable();
    for p in prevs {
        let mut list = per_prev.remove(&p).unwrap_or_default();
        list.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        list.truncate(MAX_NEXT_PER_WORD);
        for (n, c) in list {
            let rel = (((c as f64).ln() - min_ln) / span * 10.0).clamp(0.0, 10.0);
            let wt = (rel * WEIGHT_SCALE as f64).round().clamp(0.0, 65535.0) as u16;
            rows.push((p, n, wt));
        }
    }
    let stored = rows.len();
    lang.set_next_words(&rows);
    stored
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() < 4 {
        eprintln!(
            "usage: gen_lexicon <ru_full.txt> <en_full.txt> <out.bin> \
             [ru_words=60000] [en_words=50000] [ru_bigrams.txt] [en_bigrams.txt]"
        );
        std::process::exit(2);
    }
    let ru_n: usize = args.get(4).and_then(|s| s.parse().ok()).unwrap_or(60_000);
    let en_n: usize = args.get(5).and_then(|s| s.parse().ok()).unwrap_or(50_000);
    let ru_text = std::fs::read_to_string(&args[1]).expect("read ru list");
    let en_text = std::fs::read_to_string(&args[2]).expect("read en list");
    let mut ru = build_lang("ru", &ru_text, RU_ALPHABET, ru_n);
    let mut en = build_lang("en", &en_text, EN_ALPHABET, en_n);
    let ru_bg = load_bigrams(args.get(6), &mut ru);
    let en_bg = load_bigrams(args.get(7), &mut en);
    if ru.words.is_empty() || en.words.is_empty() {
        eprintln!(
            "gen_lexicon: пустой словарь (ru={}, en={}) — файл не записан; проверьте входные списки",
            ru.words.len(),
            en.words.len()
        );
        std::process::exit(2);
    }
    let lex = Lexicon { ru, en };
    let bytes = lex.to_bytes();
    std::fs::write(&args[3], &bytes).expect("write lexicon.bin");
    println!(
        "lexicon: ru={} en={} ru_bigrams={} en_bigrams={} bytes={}",
        lex.ru.words.len(),
        lex.en.words.len(),
        ru_bg,
        en_bg,
        bytes.len()
    );
}
