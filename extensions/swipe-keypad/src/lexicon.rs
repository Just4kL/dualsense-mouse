//! Binary frequency lexicon (`data/lexicon.bin`).
//!
//! Built by `gen_lexicon` from the MIT-licensed FrequencyWords lists
//! (`hermitdave/FrequencyWords`, `ru_50k.txt` / `en_50k.txt`). Words are stored
//! lowercase, filtered to the layout alphabet, deduplicated and sorted by
//! descending frequency. Weight is the natural log of frequency relative to
//! the rarest stored word, scaled by 4096 (u16 LE, saturated).
//!
//! Layout (little-endian):
//! ```text
//! magic   [u8;4] = "DSML"
//! version u16    = 1
//! flags   u16    = 0
//! count   u8
//! pad     [u8;3]
//! repeat count times:
//!   tag_len u8, tag [u8]
//!   words   u32
//!   repeat words times:
//!     len u8, weight u16, utf8 [u8; len]
//! ```

use std::collections::HashMap;

pub const LEX_MAGIC: &[u8; 4] = b"DSML";
pub const LEX_VERSION: u16 = 1;
pub const WEIGHT_SCALE: f32 = 4096.0;

pub const RU_ALPHABET: &str = "абвгдежзийклмнопрстуфхцчшщъыьэюя";
pub const EN_ALPHABET: &str = "abcdefghijklmnopqrstuvwxyz";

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
    /// Word indices grouped by first character.
    pub by_first: HashMap<char, Vec<u32>>,
    /// Mean ln P(next | prev) for every character bigram in the word list
    /// (weighted by word frequency). All values are <= 0.
    pub bigrams: HashMap<(char, char), f32>,
}

impl LangLex {
    pub fn finish(&mut self) {
        self.by_first.clear();
        for (i, w) in self.words.iter().enumerate() {
            if let Some(&c) = w.chars.first() {
                self.by_first.entry(c).or_default().push(i as u32);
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
        r.take(3)?;
        let mut lex = Lexicon::default();
        for _ in 0..count {
            let tl = r.u8()? as usize;
            let tag = std::str::from_utf8(r.take(tl)?)
                .map_err(|_| "lexicon: битый тег".to_string())?
                .to_string();
            let n = r.u32()? as usize;
            if n > 200_000 {
                return Err("lexicon: слишком много слов".into());
            }
            let mut l = LangLex { tag: tag.clone(), ..LangLex::default() };
            l.words.reserve(n);
            for _ in 0..n {
                let len = r.u8()? as usize;
                let w = r.u16()?;
                let s = std::str::from_utf8(r.take(len)?)
                    .map_err(|_| "lexicon: битое слово".to_string())?
                    .to_string();
                let chars: Vec<char> = s.chars().collect();
                l.words.push(Word {
                    text: s,
                    chars,
                    logfreq: w as f32 / WEIGHT_SCALE,
                });
            }
            l.finish();
            match tag.as_str() {
                "ru" => lex.ru = l,
                "en" => lex.en = l,
                _ => {}
            }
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
    fn binary_roundtrip() {
        let mut ru = LangLex { tag: "ru".into(), ..LangLex::default() };
        for (i, w) in ["привет", "привет", "мир", "дела"].iter().enumerate() {
            ru.words.push(Word {
                text: w.to_string(),
                chars: w.chars().collect(),
                logfreq: 5.0 - i as f32,
            });
        }
        ru.finish();
        let mut en = LangLex { tag: "en".into(), ..LangLex::default() };
        en.words.push(Word { text: "hello".into(), chars: "hello".chars().collect(), logfreq: 3.0 });
        en.finish();
        let lex = Lexicon { ru, en };
        let bytes = lex.to_bytes();
        let back = Lexicon::from_bytes(&bytes).unwrap();
        assert_eq!(back.ru.words.len(), 4);
        assert_eq!(back.en.words[0].text, "hello");
        assert_eq!(back.ru.words[0].text, "привет");
        assert!(back.ru.bigram_ln('п', 'р') <= 0.0);
        assert!(back.ru.by_first.get(&'п').map(|v| v.len()) == Some(2));
        assert!(Lexicon::from_bytes(b"nope").is_err());
        assert!(Lexicon::from_bytes(&bytes[..bytes.len() - 3]).is_err());
    }
}
