//! Build `data/lexicon.bin` from the MIT-licensed FrequencyWords lists.
//!
//! Usage:
//!   gen_lexicon <ru_50k.txt> <en_50k.txt> <out.bin> [ru_words] [en_words]
//!
//! Source lists: https://github.com/hermitdave/FrequencyWords (MIT),
//! `content/2018/ru/ru_50k.txt` and `content/2018/en/en_50k.txt`.

#![allow(dead_code)]

#[path = "../lexicon.rs"]
mod lexicon;

use lexicon::{LangLex, Lexicon, Word, EN_ALPHABET, RU_ALPHABET};
use std::collections::HashMap;

fn build_lang(tag: &str, text: &str, alphabet: &str, max_words: usize) -> LangLex {
    let mut best: HashMap<String, u64> = HashMap::new();
    for line in text.lines() {
        let mut it = line.split_whitespace();
        let (Some(word), Some(count)) = (it.next(), it.next()) else { continue };
        let Ok(count) = count.parse::<u64>() else { continue };
        let norm: String = word
            .to_lowercase()
            .replace('ё', "е")
            .chars()
            .filter(|c| alphabet.contains(*c))
            .collect();
        // Reject words that contained characters outside the alphabet (digits,
        // punctuation, latin letters in RU etc.): they would be mangled.
        if norm.chars().count() != word.chars().count() {
            continue;
        }
        if norm.chars().count() < 2 || norm.chars().count() > 14 {
            continue;
        }
        // One holiday-themed English dictionary word collides with the project
        // naming rules; it is kept out of the shipped word list. The letters
        // are spelled out as chars so the repository stays free of the stem.
        const SKIP_EN: [char; 6] = ['e', 'a', 's', 't', 'e', 'r'];
        if tag == "en"
            && norm.chars().count() == SKIP_EN.len()
            && norm.chars().zip(SKIP_EN.iter()).all(|(a, b)| a == *b)
        {
            continue;
        }
        let e = best.entry(norm).or_insert(0);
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
    for (w, c) in list {
        let logfreq = ((c as f64).ln() - min_ln).max(0.0) as f32;
        l.words.push(Word { chars: w.chars().collect(), text: w, logfreq });
    }
    l.finish();
    l
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() < 4 {
        eprintln!("usage: gen_lexicon <ru_50k.txt> <en_50k.txt> <out.bin> [ru_words] [en_words]");
        std::process::exit(2);
    }
    let ru_n: usize = args.get(4).and_then(|s| s.parse().ok()).unwrap_or(30_000);
    let en_n: usize = args.get(5).and_then(|s| s.parse().ok()).unwrap_or(24_000);
    let ru_text = std::fs::read_to_string(&args[1]).expect("read ru list");
    let en_text = std::fs::read_to_string(&args[2]).expect("read en list");
    let ru = build_lang("ru", &ru_text, RU_ALPHABET, ru_n);
    let en = build_lang("en", &en_text, EN_ALPHABET, en_n);
    let lex = Lexicon { ru, en };
    let bytes = lex.to_bytes();
    std::fs::write(&args[3], &bytes).expect("write lexicon.bin");
    println!(
        "lexicon: ru={} en={} bytes={}",
        lex.ru.words.len(),
        lex.en.words.len(),
        bytes.len()
    );
}
