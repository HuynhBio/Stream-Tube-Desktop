//! Free comment translation via Google Translate's public `gtx` endpoint,
//! routed through `crate::api::http` so proxy and IPv4-only settings apply.
use crate::api::http;
use crate::i18n::AppLanguage;
use anyhow::{Result, anyhow};
use serde_json::Value;

/// Maximum characters per single HTTP GET query to stay well under URL length limits.
const MAX_CHUNK_CHARS: usize = 1600;

/// Normalizes `AppLanguage` to a Google Translate `tl` language code.
pub fn target_code(lang: AppLanguage) -> &'static str {
    match lang {
        AppLanguage::SpanishLatinAmerica => "es",
        other => other.code(),
    }
}

/// Native display name of `lang` (e.g. "Tiếng Việt", "English", "日本語").
pub fn target_name(lang: AppLanguage) -> &'static str {
    AppLanguage::OPTIONS
        .iter()
        .find(|(l, _)| *l == lang)
        .map(|(_, name)| *name)
        .unwrap_or("English")
}

/// Returns true if `text` contains at least one alphabetic character worth translating.
pub fn is_translatable(text: &str) -> bool {
    text.chars().any(|c| c.is_alphabetic())
}

/// Splits long text into chunks of at most `MAX_CHUNK_CHARS`, preferring line or word boundaries.
fn split_chunks(text: &str, max_chars: usize) -> Vec<&str> {
    if text.chars().count() <= max_chars {
        return vec![text];
    }
    let mut chunks = Vec::new();
    let mut start = 0;
    while start < text.len() {
        let rest = &text[start..];
        let mut count = 0;
        let mut end = rest.len();
        let mut last_newline = None;
        let mut last_space = None;
        for (idx, ch) in rest.char_indices() {
            if count >= max_chars {
                end = last_newline
                    .filter(|&p| p > 0)
                    .or_else(|| last_space.filter(|&p| p > 0))
                    .unwrap_or(idx);
                break;
            }
            if ch == '\n' {
                last_newline = Some(idx + ch.len_utf8());
            } else if ch.is_whitespace() {
                last_space = Some(idx + ch.len_utf8());
            }
            count += 1;
        }
        if end == 0 {
            end = rest.chars().next().map(|c| c.len_utf8()).unwrap_or(rest.len());
        }
        chunks.push(&rest[..end]);
        start += end;
    }
    chunks
}

/// Extracts the translated text from Google Translate's `translate_a/single` JSON response.
fn parse_gtx_response(value: &Value) -> Result<String> {
    let segments = value
        .get(0)
        .and_then(Value::as_array)
        .ok_or_else(|| anyhow!("Unexpected translation response"))?;
    let mut out = String::new();
    for seg in segments {
        if let Some(piece) = seg.get(0).and_then(Value::as_str) {
            out.push_str(piece);
        }
    }
    if out.is_empty() {
        return Err(anyhow!("Empty translation response"));
    }
    Ok(out)
}

/// Translates `text` into `target_lang` (auto-detecting the source language).
pub fn translate(text: &str, target_lang: &str) -> Result<String> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Ok(String::new());
    }
    let mut result = String::new();
    for chunk in split_chunks(text, MAX_CHUNK_CHARS) {
        if chunk.trim().is_empty() {
            result.push_str(chunk);
            continue;
        }
        let url = format!(
            "https://translate.googleapis.com/translate_a/single?client=gtx&sl=auto&tl={}&dt=t&q={}",
            http::urlencode(target_lang),
            http::urlencode(chunk),
        );
        let json = http::get_json(&url)?;
        let translated = parse_gtx_response(&json)?;
        result.push_str(&translated);
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_multi_segment_gtx_response() {
        let resp = json!([
            [
                ["Xin chào thế giới!\n", "Hello world!\n", null, null, 10],
                ["Video rất hay.", "Great video.", null, null, 10]
            ],
            null,
            "en"
        ]);
        let out = parse_gtx_response(&resp).unwrap();
        assert_eq!(out, "Xin chào thế giới!\nVideo rất hay.");
    }

    #[test]
    fn splits_long_text_without_losing_content() {
        let text = "Line one with some words.\nLine two with more words.\nLine three ends here.";
        let chunks = split_chunks(text, 30);
        assert!(chunks.len() >= 2);
        assert_eq!(chunks.concat(), text);
    }

    #[test]
    fn detects_translatable_text() {
        assert!(is_translatable("Hello 1:23"));
        assert!(is_translatable("日本語コメント"));
        assert!(!is_translatable("1:23 😂🔥"));
        assert!(!is_translatable("   "));
    }
}

