//! Offline ASR wrapper around tinyasr (pure Rust, zero runtime deps,
//! GPL-3.0-or-later; see LICENSE / THIRD_PARTY_NOTICES.txt).
//!
//! Models sit next to the extension executable: `stt.tzf` (INT4 recognizer +
//! end-of-turn head, 38.3 MB), `silero_vad.onnx` (2.2 MB), optional
//! `tinypar.tpar` (0.8 MB paragraph formatter). Nothing is downloaded at
//! runtime and no audio or text leaves this process.

use std::path::Path;

pub const ASR_FILE: &str = "stt.tzf";
pub const VAD_FILE: &str = "silero_vad.onnx";
pub const PARA_FILE: &str = "tinypar.tpar";
pub const MAX_TEXT_CHARS: usize = 4000;

pub struct Asr {
    models: tinyasr::Models,
    language: String,
    /// Command phrases / app names / aliases used for tinyasr context biasing.
    hotwords: Vec<String>,
}

/// STT 0.2.4: short push-to-talk recordings (<= 20 s) are decoded as one
/// full-context piece instead of being cut at pauses by the end-of-turn head.
/// Recording stops on key release, so the last word often has no trailing
/// silence; pad it so the model finishes it cleanly.
const SINGLE_PIECE_MAX_SAMPLES: usize = 20 * 16_000;
const TRAILING_SILENCE_SAMPLES: usize = 3_200; // 0.2 s at 16 kHz

impl Asr {
    pub fn load(dir: &Path, language: &str, hotwords: &[String]) -> Result<Self, String> {
        let asr_path = dir.join(ASR_FILE);
        let vad_path = dir.join(VAD_FILE);
        if !asr_path.is_file() || !vad_path.is_file() {
            return Err(format!(
                "model files not found / не найдены файлы модели ({ASR_FILE}, {VAD_FILE})"
            ));
        }
        let mut models = tinyasr::Models::load_file(&asr_path, &vad_path)
            .map_err(|e| format!("model load failed / модель не загружена: {e}"))?;
        let para = dir.join(PARA_FILE);
        if para.is_file() {
            let _ = models.set_para_file(Some(&para));
        }
        let threads = std::thread::available_parallelism()
            .map(|n| n.get().min(4))
            .unwrap_or(2);
        models.set_threads(threads);
        Ok(Self {
            models,
            language: language.to_string(),
            hotwords: hotwords.to_vec(),
        })
    }

    pub fn version(&self) -> u32 {
        tinyasr::version()
    }

    pub fn model_languages(&self) -> Vec<String> {
        self.models.langs().into_iter().map(str::to_string).collect()
    }

    /// Full-context batched transcription of 16 kHz mono float PCM. Called
    /// only after the microphone has been closed and joined.
    pub fn transcribe(&self, pcm: &[f32]) -> Result<String, String> {
        if pcm.is_empty() {
            return Ok(String::new());
        }
        let langs: Vec<&str> = match self.language.as_str() {
            "en" => vec!["en"],
            "auto" => vec!["ru", "en"],
            _ => vec!["ru"],
        };
        let mut tr = tinyasr::Transcription::new(&self.models, &langs, 4);
        if !self.hotwords.is_empty() {
            let phrases: Vec<&str> = self.hotwords.iter().map(String::as_str).collect();
            tr.set_context_phrases(&phrases, 0.0);
        }
        let single_piece = pcm.len() <= SINGLE_PIECE_MAX_SAMPLES;
        tr.set_single_piece(single_piece);
        // Chunked push keeps temporary memory bounded; the model itself does
        // the framing/VAD and cross-chunk context.
        for chunk in pcm.chunks(16_000) {
            tr.push(chunk);
        }
        // A short trailing silence lets the last word be decoded cleanly
        // (the model writes the final word only once it has heard some
        // silence) without adding much decode time to every command.
        let silence = [0.0f32; 800]; // 50 ms
        for _ in 0..(TRAILING_SILENCE_SAMPLES / silence.len()) {
            tr.push(&silence);
        }
        tr.finish();
        let mut out = String::new();
        let mut first = true;
        while let Some(words) = tr.next() {
            for w in words {
                if !first && !w.join {
                    out.push(' ');
                }
                out.push_str(&w.text);
                first = false;
            }
        }
        Ok(sanitize_text(&out))
    }
}

/// Dictated text is inserted as a single line: control characters/newlines
/// never produce Enter or shortcuts; repeated whitespace collapses; the
/// length is bounded. Empty output means "nothing recognized".
pub fn sanitize_text(s: &str) -> String {
    let mut out = String::new();
    let mut n = 0usize;
    let mut last_space = false;
    for ch in s.chars() {
        if n >= MAX_TEXT_CHARS {
            break;
        }
        if ch.is_control() || ch.is_whitespace() {
            if !out.is_empty() && !last_space {
                out.push(' ');
                last_space = true;
                n += 1;
            }
            continue;
        }
        out.push(ch);
        last_space = false;
        n += 1;
    }
    while out.ends_with(' ') {
        out.pop();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_collapses_whitespace_and_blocks_control_chars() {
        assert_eq!(sanitize_text("  Привет,\r\n\t мир!  "), "Привет, мир!");
        assert_eq!(sanitize_text("a\n\nb\u{0007}c"), "a b c");
        assert_eq!(sanitize_text("\n\t  "), "");
        assert_eq!(sanitize_text("Готово."), "Готово.");
        let long = "я".repeat(MAX_TEXT_CHARS + 50);
        assert_eq!(sanitize_text(&long).chars().count(), MAX_TEXT_CHARS);
    }

    #[test]
    fn sanitize_preserves_punctuation_capitalization_and_quotes() {
        assert_eq!(
            sanitize_text("Привет, это проверка! «Цитата» — ок?"),
            "Привет, это проверка! «Цитата» — ок?"
        );
    }
}
