//! Binary frequency lexicon (`data/lexicon.bin`) with word-level next-word
//! bigrams.
//!
//! Built by `gen_lexicon` from the MIT-licensed FrequencyWords lists
//! (`hermitdave/FrequencyWords`) and CC BY 4.0 word-bigram counts derived from
//! the Leipzig Corpora Collection (`synth-inc/predictive-bigrams`). Words are
//! stored lowercase, filtered to the layout alphabet, deduplicated and sorted
//! by descending frequency. `Word::text` keeps the display spelling (including
//! `ё`), while `Word::chars` are normalized (`ё` -> `е`) for swipe geometry.
//! Weight is the natural log of frequency relative to the rarest stored word,
//! scaled by 4096 (u16 LE, saturated).
//!
//! Layout (little-endian):
//! ```text
//! magic   [u8;4] = "DSML"
//! version u16    = 2
//! flags   u16    = 0
//! count   u8
//! pad     [u8;3]
//! repeat count times:
//!   tag_len u8, tag [u8]
//!   words   u32
//!   repeat words times:
//!     len u8, weight u16, utf8 [u8; len]
//!   bigrams u32
//!   repeat bigrams times (sorted by prev word, descending weight):
//!     prev u32, next u32, weight u16
//! ```

use std::collections::HashMap;

pub const LEX_MAGIC: &[u8; 4] = b"DSML";
pub const LEX_VERSION: u16 = 2;
pub const WEIGHT_SCALE: f32 = 4096.0;
/// Next-word list kept per context word (top 8 by corpus count).
pub const MAX_NEXT_PER_WORD: usize = 8;

pub const RU_ALPHABET: &str = "абвгдежзийклмнопрстуфхцчшщъыьэюя";
pub const EN_ALPHABET: &str = "abcdefghijklmnopqrstuvwxyz";

/// Lowercases and maps `ё` -> `е` so lookup/prefix matching works with the
/// Russian layout (which has no dedicated `ё` key).
pub fn norm_key(s: &str) -> String {
    s.to_lowercase().replace('ё', "е")
}

#[derive(Clone, Debug)]
pub struct Word {
    pub text: String,
    pub chars: Vec<char>,
    /// ln(freq) relative to the rarest stored word (>= 0).
    pub logfreq: f32,
}

#[derive(Clone, Debug, Default)]
pub struct LangLex {
    pub tag: String,
    pub words: Vec<Word>,
    /// Word indices grouped by first character (in frequency order).
    pub by_first: HashMap<char, Vec<u32>>,
    /// Mean ln P(next | prev) for every character bigram in the word list
    /// (weighted by word frequency). All values are <= 0.
    pub bigrams: HashMap<(char, char), f32>,
    /// Exact display spelling -> word index.
    pub by_text: HashMap<String, u32>,
    /// Normalized spelling (`ё` -> `е`) -> highest-frequency word index (only
    /// entries whose display spelling differs from the normalized one).
    pub by_norm: HashMap<String, u32>,
    /// Word-level next-word bigrams: prev word id -> [(next id, ln count
    /// weight)] sorted by descending corpus count.
    pub next_words: HashMap<u32, Vec<(u32, f32)>>,
}

impl LangLex {
    pub fn finish(&mut self) {
        self.by_first.clear();
        self.by_text.clear();
        self.by_norm.clear();
        for (i, w) in self.words.iter().enumerate() {
            if let Some(&c) = w.chars.first() {
                self.by_first.entry(c).or_default().push(i as u32);
            }
            let lc = w.text.to_lowercase();
            self.by_text.entry(lc.clone()).or_insert(i as u32);
            let nk = norm_key(&w.text);
            if nk != lc {
                self.by_norm.entry(nk).or_insert(i as u32);
            }
        }
        // Conditional bigram statistics: count(prev,next) / count(prev...).
        let mut uni: HashMap<char, f64> = HashMap::new();
        let mut bi: HashMap<(char, char), f64> = HashMap::new();
        for w in &self.words {
            let f = (w.logfreq.max(0.0)).exp() as f64;
            for (i, &c) in w.chars.iter().enumerate() {
                uni.entry(c).or_insert(0.0);
                if i > 0 {
                    let p = w.chars[i - 1];
                    *uni.entry(p).or_insert(0.0) += f;
                    *bi.entry((p, c)).or_insert(0.0) += f;
                }
            }
        }
        // Occasional rare bigrams are smoothed with a floor.
        let total: f64 = uni.values().sum::<f64>().max(1.0);
        let floor = total * 1e-7;
        self.bigrams = bi
            .into_iter()
            .map(|((p, c), n)| {
                let denom = uni.get(&p).copied().unwrap_or(total) + floor * 30.0;
                ((p, c), ((n + floor) / denom).ln() as f32)
            })
            .collect();
    }

    pub fn bigram_ln(&self, p: char, c: char) -> f32 {
        // Unknown bigram: very unlikely but finite.
        self.bigrams.get(&(p, c)).copied().unwrap_or(-9.0)
    }

    pub fn len(&self) -> usize {
        self.words.len()
    }

    /// Resolve a committed/typed word to a lexicon word id. Exact display
    /// spelling wins; otherwise a normalized (`ё` -> `е`) match is tried.
    pub fn find_id(&self, word: &str) -> Option<u32> {
        let lc = word.to_lowercase();
        if let Some(&id) = self.by_text.get(&lc) {
            return Some(id);
        }
        let nk = norm_key(word);
        if let Some(&id) = self.by_text.get(&nk) {
            return Some(id);
        }
        self.by_norm.get(&nk).copied()
    }

    /// Populate word-level bigram transitions (used by the binary loader and
    /// tests). Rows are sorted per context word and capped.
    pub fn set_next_words(&mut self, rows: &[(u32, u32, u16)]) {
        let mut map: HashMap<u32, Vec<(u32, f32)>> = HashMap::new();
        let n = self.words.len() as u32;
        for &(prev, next, weight) in rows {
            if prev >= n || next >= n {
                continue;
            }
            map.entry(prev)
                .or_default()
                .push((next, weight as f32 / WEIGHT_SCALE));
        }
        for v in map.values_mut() {
            v.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
            // Merge duplicate next ids (keep the highest weight).
            let mut dedup: Vec<(u32, f32)> = Vec::with_capacity(v.len().min(MAX_NEXT_PER_WORD));
            for &(id, w) in v.iter() {
                if dedup.iter().any(|(d, _)| *d == id) {
                    continue;
                }
                dedup.push((id, w));
                if dedup.len() >= MAX_NEXT_PER_WORD {
                    break;
                }
            }
            *v = dedup;
        }
        self.next_words = map;
    }

    /// Most likely next words after `word` according to the word-bigram
    /// corpus, in descending order.
    pub fn predict_next(&self, word: &str, limit: usize) -> Vec<String> {
        let Some(pid) = self.find_id(word) else {
            return Vec::new();
        };
        let Some(list) = self.next_words.get(&pid) else {
            return Vec::new();
        };
        list.iter()
            .filter_map(|&(id, _)| self.words.get(id as usize).map(|w| w.text.clone()))
            .take(limit)
            .collect()
    }

    /// Frequency-ordered word completions for a manually typed prefix. `ё` and
    /// `е` are treated as interchangeable (layout has no `ё` key).
    pub fn complete_prefix(&self, prefix: &str, limit: usize) -> Vec<String> {
        let norm = norm_key(prefix.trim());
        if norm.is_empty() || limit == 0 {
            return Vec::new();
        }
        let pchars: Vec<char> = norm.chars().collect();
        let Some(&first) = pchars.first() else {
            return Vec::new();
        };
        let Some(list) = self.by_first.get(&first) else {
            return Vec::new();
        };
        let mut out = Vec::with_capacity(limit);
        for &id in list {
            let Some(w) = self.words.get(id as usize) else { continue };
            if w.chars.len() <= pchars.len() && w.chars == pchars {
                continue; // exact word already typed; do not duplicate it
            }
            if w.chars.starts_with(&pchars) {
                out.push(w.text.clone());
                if out.len() >= limit {
                    break;
                }
            }
        }
        out
    }
}

#[derive(Clone, Debug, Default)]
pub struct Lexicon {
    pub ru: LangLex,
    pub en: LangLex,
}

impl Lexicon {
    pub fn lang(&self, tag: &str) -> Option<&LangLex> {
        match tag {
            "ru" => Some(&self.ru),
            "en" => Some(&self.en),
            _ => None,
        }
    }

    pub fn predict_next(&self, lang: &str, word: &str, limit: usize) -> Vec<String> {
        self.lang(lang)
            .map(|l| l.predict_next(word, limit))
            .unwrap_or_default()
    }

    pub fn complete_prefix(&self, lang: &str, prefix: &str, limit: usize) -> Vec<String> {
        self.lang(lang)
            .map(|l| l.complete_prefix(prefix, limit))
            .unwrap_or_default()
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(LEX_MAGIC);
        out.extend_from_slice(&LEX_VERSION.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        let langs = [&self.ru, &self.en];
        out.push(langs.len() as u8);
        out.extend_from_slice(&[0u8; 3]);
        for l in langs {
            out.push(l.tag.len() as u8);
            out.extend_from_slice(l.tag.as_bytes());
            out.extend_from_slice(&(l.words.len() as u32).to_le_bytes());
            for w in &l.words {
                let bytes = w.text.as_bytes();
                out.push(bytes.len() as u8);
                let wt = (w.logfreq.max(0.0) * WEIGHT_SCALE).round().clamp(0.0, 65535.0) as u16;
                out.extend_from_slice(&wt.to_le_bytes());
                out.extend_from_slice(bytes);
            }
            let mut prevs: Vec<u32> = l.next_words.keys().copied().collect();
            prevs.sort_unstable();
            let mut rows: Vec<(u32, u32, u16)> = Vec::new();
            for p in prevs {
                if let Some(list) = l.next_words.get(&p) {
                    for &(n, w) in list {
                        let wt = (w.max(0.0) * WEIGHT_SCALE).round().clamp(0.0, 65535.0) as u16;
                        rows.push((p, n, wt));
                    }
                }
            }
            out.extend_from_slice(&(rows.len() as u32).to_le_bytes());
            for (p, n, w) in rows {
                out.extend_from_slice(&p.to_le_bytes());
                out.extend_from_slice(&n.to_le_bytes());
                out.extend_from_slice(&w.to_le_bytes());
            }
        }
        out
    }

    pub fn from_bytes(data: &[u8]) -> Result<Lexicon, String> {
        let mut r = Reader { data, pos: 0 };
        if r.take(4)? != LEX_MAGIC {
            return Err("lexicon: неверная сигнатура".into());
        }
        let ver = r.u16()?;
        if ver != LEX_VERSION {
            return Err(format!("lexicon: неподдерживаемая версия {ver}"));
        }
        let _flags = r.u16()?;
        let count = r.u8()?;
        if count == 0 {
            return Err("lexicon: пустой файл — нет ни одного языка".into());
        }
        if count > 8 {
            return Err("lexicon: слишком много языков".into());
        }
        r.take(3)?;
        let mut lex = Lexicon::default();
        let mut seen_ru = false;
        let mut seen_en = false;
        for _ in 0..count {
            let tl = r.u8()? as usize;
            let tag = std::str::from_utf8(r.take(tl)?)
                .map_err(|_| "lexicon: битый тег".to_string())?
                .to_string();
            let n = r.u32()? as usize;
            if n == 0 {
                return Err(format!("lexicon: пустой словарь языка {tag:?}"));
            }
            if n > 200_000 {
                return Err("lexicon: слишком много слов".into());
            }
            let mut l = LangLex { tag: tag.clone(), ..LangLex::default() };
            l.words.reserve(n);
            for _ in 0..n {
                let len = r.u8()? as usize;
                if len == 0 {
                    return Err("lexicon: пустое слово".into());
                }
                let w = r.u16()?;
                let s = std::str::from_utf8(r.take(len)?)
                    .map_err(|_| "lexicon: битое слово".to_string())?
                    .to_string();
                // Display spelling keeps ё, swipe geometry uses normalized
                // chars (ё -> е) because the Russian layout has no ё key.
                let chars: Vec<char> = norm_key(&s).chars().collect();
                l.words.push(Word {
                    text: s,
                    chars,
                    logfreq: w as f32 / WEIGHT_SCALE,
                });
            }
            l.finish();
            let bigram_count = r.u32()? as usize;
            if bigram_count > 2_000_000 {
                return Err("lexicon: слишком много биграмм".into());
            }
            let mut rows: Vec<(u32, u32, u16)> = Vec::with_capacity(bigram_count);
            for _ in 0..bigram_count {
                let prev = r.u32()?;
                let next = r.u32()?;
                let weight = r.u16()?;
                rows.push((prev, next, weight));
            }
            l.set_next_words(&rows);
            match tag.as_str() {
                "ru" => {
                    if seen_ru {
                        return Err("lexicon: язык ru указан дважды".into());
                    }
                    seen_ru = true;
                    lex.ru = l;
                }
                "en" => {
                    if seen_en {
                        return Err("lexicon: язык en указан дважды".into());
                    }
                    seen_en = true;
                    lex.en = l;
                }
                other => {
                    return Err(format!("lexicon: неизвестный язык {other:?}"));
                }
            }
        }
        if !seen_ru || !seen_en {
            return Err("lexicon: нужны оба словаря — ru и en".into());
        }
        if r.pos != data.len() {
            return Err("lexicon: лишние данные в конце файла".into());
        }
        Ok(lex)
    }
}

struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], String> {
        let end = self.pos.checked_add(n).ok_or_else(|| "lexicon: переполнение".to_string())?;
        if end > self.data.len() {
            return Err("lexicon: файл обрезан".into());
        }
        let s = &self.data[self.pos..end];
        self.pos = end;
        Ok(s)
    }
    fn u8(&mut self) -> Result<u8, String> {
        Ok(self.take(1)?[0])
    }
    fn u16(&mut self) -> Result<u16, String> {
        let b = self.take(2)?;
        Ok(u16::from_le_bytes([b[0], b[1]]))
    }
    fn u32(&mut self) -> Result<u32, String> {
        let b = self.take(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn binary_roundtrip_with_bigrams_and_yo_forms() {
        let mut ru = LangLex { tag: "ru".into(), ..LangLex::default() };
        for (i, w) in ["привет", "мир", "дела", "ещё"].iter().enumerate() {
            ru.words.push(Word {
                text: w.to_string(),
                chars: norm_key(w).chars().collect(),
                logfreq: 5.0 - i as f32,
            });
        }
        ru.finish();
        // "привет" -> "дела" (strong), "мир" (weak); "ещё" -> "мир".
        ru.set_next_words(&[(0, 2, 4096), (0, 1, 2048), (3, 1, 1024)]);
        let mut en = LangLex { tag: "en".into(), ..LangLex::default() };
        for (i, w) in ["hello", "help", "world"].iter().enumerate() {
            en.words.push(Word {
                text: (*w).into(),
                chars: w.chars().collect(),
                logfreq: 4.0 - i as f32,
            });
        }
        en.finish();
        en.set_next_words(&[(0, 2, 3000), (1, 0, 1000)]);
        let lex = Lexicon { ru, en };
        let bytes = lex.to_bytes();
        assert_eq!(&bytes[..4], LEX_MAGIC);
        assert_eq!(u16::from_le_bytes([bytes[4], bytes[5]]), 2);
        let back = Lexicon::from_bytes(&bytes).unwrap();
        assert_eq!(back.ru.words.len(), 4);
        assert_eq!(back.en.words[0].text, "hello");
        assert_eq!(back.ru.words[0].text, "привет");
        assert!(back.ru.bigram_ln('п', 'р') <= 0.0);
        assert_eq!(back.ru.by_first.get(&'п').map(|v| v.len()), Some(1));
        // Word-level next-word predictions survive the binary roundtrip.
        assert_eq!(back.ru.predict_next("привет", 4), vec!["дела", "мир"]);
        assert_eq!(back.ru.predict_next("ещё", 4), vec!["мир"]);
        assert_eq!(back.en.predict_next("hello", 4), vec!["world"]);
        // ё/е lookup and prefix completion (layout has no ё key).
        assert_eq!(back.ru.find_id("еще"), Some(3));
        assert_eq!(back.ru.find_id("ЕЩЁ"), Some(3));
        assert_eq!(back.ru.complete_prefix("пр", 4), vec!["привет"]);
        assert_eq!(back.ru.complete_prefix("ещ", 4), vec!["ещё"]);
        assert_eq!(back.en.complete_prefix("hel", 4), vec!["hello", "help"]);
        assert!(back.en.complete_prefix("hello", 4).is_empty());
        assert!(Lexicon::from_bytes(b"nope").is_err());
        assert!(Lexicon::from_bytes(&bytes[..bytes.len() - 3]).is_err());
        // Version 1 files are rejected explicitly.
        let mut old = bytes.clone();
        old[4] = 1;
        old[5] = 0;
        assert!(Lexicon::from_bytes(&old).is_err());
    }

    /// Minimal v2 container builder for malformed-input tests.
    fn raw_lex(langs: &[(&str, &[(&str, u16)])]) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(LEX_MAGIC);
        out.extend_from_slice(&LEX_VERSION.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.push(langs.len() as u8);
        out.extend_from_slice(&[0u8; 3]);
        for (tag, words) in langs {
            out.push(tag.len() as u8);
            out.extend_from_slice(tag.as_bytes());
            out.extend_from_slice(&(words.len() as u32).to_le_bytes());
            for (w, wt) in words.iter() {
                out.push(w.len() as u8);
                out.extend_from_slice(&wt.to_le_bytes());
                out.extend_from_slice(w.as_bytes());
            }
            out.extend_from_slice(&0u32.to_le_bytes());
        }
        out
    }

    #[test]
    fn rejects_empty_zero_language_one_language_unknown_duplicate_and_trailing() {
        // Zero languages / completely empty file.
        let err = Lexicon::from_bytes(&[]).unwrap_err();
        assert!(err.contains("обрезан") || err.contains("сигнатура"), "{err}");
        let err = Lexicon::from_bytes(&raw_lex(&[])).unwrap_err();
        assert!(err.contains("пустой"), "{err}");
        // One-language lexicons are not usable (RU-only or EN-only).
        let err = Lexicon::from_bytes(&raw_lex(&[("ru", &[("привет", 100)])])).unwrap_err();
        assert!(err.contains("ru") && err.contains("en"), "{err}");
        let err = Lexicon::from_bytes(&raw_lex(&[("en", &[("hello", 100)])])).unwrap_err();
        assert!(err.contains("ru") && err.contains("en"), "{err}");
        // Language present with zero words.
        let err = Lexicon::from_bytes(&raw_lex(&[("ru", &[]), ("en", &[("hello", 100)])])).unwrap_err();
        assert!(err.contains("пустой словарь"), "{err}");
        // Unknown or duplicate language tags.
        let err = Lexicon::from_bytes(&raw_lex(&[
            ("ru", &[("привет", 100)]),
            ("en", &[("hello", 100)]),
            ("de", &[("hallo", 100)]),
        ]))
        .unwrap_err();
        assert!(err.contains("неизвестный"), "{err}");
        let err = Lexicon::from_bytes(&raw_lex(&[
            ("ru", &[("привет", 100)]),
            ("ru", &[("мир", 50)]),
            ("en", &[("hello", 100)]),
        ]))
        .unwrap_err();
        assert!(err.contains("дважды"), "{err}");
        // Trailing garbage after the last language block.
        let mut good = raw_lex(&[("ru", &[("привет", 100)]), ("en", &[("hello", 100)])]);
        let back = Lexicon::from_bytes(&good).expect("two non-empty languages are accepted");
        assert_eq!(back.ru.len(), 1);
        assert_eq!(back.en.len(), 1);
        good.push(0);
        let err = Lexicon::from_bytes(&good).unwrap_err();
        assert!(err.contains("лишние"), "{err}");
        // Serializing a lexicon with an empty language produces a file that
        // the loader now rejects.
        let ru_only = Lexicon {
            ru: back.ru.clone(),
            en: LangLex { tag: "en".into(), ..LangLex::default() },
        };
        assert!(Lexicon::from_bytes(&ru_only.to_bytes()).is_err());
    }
}
