//! Free translation via Google Translate (`gtx`) and Microsoft / Bing Translator (Edge endpoint),
//! routed through `crate::api::http` so proxy and IPv4-only settings apply.
use crate::api::http;
use crate::i18n::AppLanguage;
use anyhow::{Result, anyhow};
use parking_lot::Mutex;
use serde_json::{Value, json};
use std::time::{Duration, Instant};

pub const ENGINES: &[(&str, &str)] = &[
    ("google", "Google Translate"),
    ("bing", "Microsoft / Bing"),
];

/// Maximum characters per single HTTP GET query for Google Translate.
const MAX_CHUNK_CHARS: usize = 1600;
/// Maximum characters per POST request for Microsoft / Bing Translator.
const MAX_BING_CHUNK_CHARS: usize = 4000;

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

/// Normalizes a `locale::LANGUAGES` code to a Google Translate `tl` code.
fn normalize_gt_code(code: &'static str) -> &'static str {
    match code {
        "en-GB" | "en-IN" => "en",
        "es-419" => "es",
        "fr-CA" => "fr",
        "pt-PT" => "pt",
        "zh-HK" => "zh-TW",
        other => other,
    }
}

fn resolve_target(cfg: &str) -> (&'static str, &'static str) {
    let cfg = cfg.trim();
    if !cfg.is_empty() && cfg != crate::locale::AUTO_TRANSLATE_LANG {
        if let Some(&(code, name)) = crate::locale::LANGUAGES.iter().find(|&&(c, _)| c == cfg) {
            return (normalize_gt_code(code), name);
        }
    }
    let lang = crate::i18n::language();
    (target_code(lang), target_name(lang))
}

/// Returns `(gt_code, display_name)` for the user's configured source language
/// (`("auto", "Auto-detect")` by default).
pub fn configured_source() -> (&'static str, &'static str) {
    let cfg = crate::store::settings_snapshot().translate_source_lang.clone();
    let cfg = cfg.trim();
    if !cfg.is_empty() && cfg != crate::locale::AUTO_TRANSLATE_LANG {
        if let Some(&(code, name)) = crate::locale::LANGUAGES.iter().find(|&&(c, _)| c == cfg) {
            return (normalize_gt_code(code), name);
        }
    }
    (crate::locale::AUTO_TRANSLATE_LANG, "Auto-detect")
}

/// Returns `(gt_code, display_name)` for the user's configured general translation target language.
/// Falls back to the current app language when set to `"auto"`.
pub fn configured_target() -> (&'static str, &'static str) {
    let cfg = crate::store::settings_snapshot().translate_lang.clone();
    resolve_target(&cfg)
}

/// Returns `(gt_code, display_name)` for real-time subtitle translation (independent of `translate_lang`).
/// Falls back to the current app language when set to `"auto"`.
pub fn configured_sub_target() -> (&'static str, &'static str) {
    let cfg = crate::store::settings_snapshot().sub_translate_lang.clone();
    resolve_target(&cfg)
}

/// Returns `(gt_code, display_name)` for live chat translation (independent of general & subtitle translation).
/// Falls back to the current app language when set to `"auto"`.
pub fn configured_chat_target() -> (&'static str, &'static str) {
    let cfg = crate::store::settings_snapshot().chat_translate_lang.clone();
    resolve_target(&cfg)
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
        let mut end = rest.len();
        let mut last_newline = None;
        let mut last_space = None;
        for (count, (idx, ch)) in rest.char_indices().enumerate() {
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

/// Translates `text` from `source_lang` (`"auto"` for auto-detect) into `target_lang` via Google Translate (`gtx`).
fn translate_google(text: &str, source_lang: &str, target_lang: &str) -> Result<String> {
    let sl = if source_lang.is_empty() { "auto" } else { source_lang };
    let mut result = String::new();
    for chunk in split_chunks(text, MAX_CHUNK_CHARS) {
        if chunk.trim().is_empty() {
            result.push_str(chunk);
            continue;
        }
        let url = format!(
            "https://translate.googleapis.com/translate_a/single?client=gtx&sl={}&tl={}&dt=t&q={}",
            http::urlencode(sl),
            http::urlencode(target_lang),
            http::urlencode(chunk),
        );
        let json = http::get_json(&url)?;
        let translated = parse_gtx_response(&json)?;
        result.push_str(&translated);
    }
    Ok(result)
}

fn normalize_bing_code(code: &str) -> &str {
    match code {
        "zh-CN" => "zh-Hans",
        "zh-TW" | "zh-HK" => "zh-Hant",
        "iw" => "he",
        "no" => "nb",
        other => other,
    }
}

fn edge_auth_token(force_refresh: bool) -> Result<String> {
    static CACHE: std::sync::LazyLock<Mutex<Option<(String, Instant)>>> = std::sync::LazyLock::new(Default::default);
    if !force_refresh {
        let g = CACHE.lock();
        if let Some((tok, at)) = g.as_ref()
            && at.elapsed() < Duration::from_secs(8 * 60)
        {
            return Ok(tok.clone());
        }
    }
    let tok = http::get_text("https://edge.microsoft.com/translate/auth")?.trim().to_string();
    if tok.is_empty() {
        return Err(anyhow!("Empty Edge translation auth token"));
    }
    *CACHE.lock() = Some((tok.clone(), Instant::now()));
    Ok(tok)
}

fn parse_bing_response(value: &Value) -> Result<String> {
    let translated = value
        .get(0)
        .and_then(|v| v.get("translations"))
        .and_then(Value::as_array)
        .and_then(|arr| arr.first())
        .and_then(|t| t.get("text"))
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow!("Unexpected Bing translation response"))?;
    Ok(translated.to_string())
}

/// Translates `text` from `source_lang` (`"auto"` or `""` for auto-detect) into `target_lang` via Microsoft / Bing Translator (Edge endpoint).
fn translate_bing(text: &str, source_lang: &str, target_lang: &str) -> Result<String> {
    let bing_from = if source_lang.is_empty() || source_lang == crate::locale::AUTO_TRANSLATE_LANG {
        ""
    } else {
        normalize_bing_code(source_lang)
    };
    let bing_to = normalize_bing_code(target_lang);
    let url = format!(
        "https://api-edge.cognitive.microsofttranslator.com/translate?from={}&to={}&api-version=3.0",
        http::urlencode(bing_from),
        http::urlencode(bing_to),
    );
    let mut token = edge_auth_token(false)?;
    let mut result = String::new();
    for chunk in split_chunks(text, MAX_BING_CHUNK_CHARS) {
        if chunk.trim().is_empty() {
            result.push_str(chunk);
            continue;
        }
        let body = json!([{ "Text": chunk }]);
        let auth = format!("Bearer {token}");
        let resp = match http::post_json(&url, &body, &[("Authorization", &auth)]) {
            Ok(v) => v,
            Err(_) => {
                // Token may have expired early; refresh once and retry.
                token = edge_auth_token(true)?;
                let auth2 = format!("Bearer {token}");
                http::post_json(&url, &body, &[("Authorization", &auth2)])?
            }
        };
        result.push_str(&parse_bing_response(&resp)?);
    }
    Ok(result)
}

/// Normalizes an arbitrary BCP-47 / YouTube caption language code into a valid
/// translation source code (or `"auto"` when empty/unknown).
pub fn normalize_source_code(code: &str) -> String {
    let trimmed = code.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case(crate::locale::AUTO_TRANSLATE_LANG) {
        return crate::locale::AUTO_TRANSLATE_LANG.to_string();
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("zh-hans") || lower == "zh-cn" || lower == "zh-sg" {
        return "zh-CN".to_string();
    }
    if lower.starts_with("zh-hant") || lower == "zh-tw" || lower == "zh-hk" {
        return "zh-TW".to_string();
    }
    if let Some((base, _)) = trimmed.split_once(['-', '_']) {
        if !base.is_empty() && base.chars().all(|c| c.is_ascii_alphabetic()) {
            return base.to_ascii_lowercase();
        }
    }
    if trimmed.chars().all(|c| c.is_ascii_alphabetic()) {
        lower
    } else {
        crate::locale::AUTO_TRANSLATE_LANG.to_string()
    }
}

/// Translates `text` from an explicit `source_lang` (`"auto"` for auto-detect) into
/// `target_lang` using `engine` (`"google"` or `"bing"`), falling back to the other engine on error.
pub fn translate_with_source_and_engine(
    text: &str,
    source_lang: &str,
    target_lang: &str,
    engine: &str,
) -> Result<String> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Ok(String::new());
    }
    let src = if source_lang.is_empty() {
        crate::locale::AUTO_TRANSLATE_LANG
    } else {
        source_lang
    };
    if engine == "bing" {
        translate_bing(text, src, target_lang).or_else(|_| translate_google(text, src, target_lang))
    } else {
        translate_google(text, src, target_lang).or_else(|_| translate_bing(text, src, target_lang))
    }
}

/// Translates `text` into `target_lang` using auto-detected source language and the specified
/// `engine` (`"google"` or `"bing"`), automatically falling back to the other engine if the primary fails.
pub fn translate_with_engine(text: &str, target_lang: &str, engine: &str) -> Result<String> {
    translate_with_source_and_engine(text, crate::locale::AUTO_TRANSLATE_LANG, target_lang, engine)
}

/// Translates `text` into `target_lang` using the user's configured general source language
/// and engine, automatically falling back to the other engine if the primary fails.
pub fn translate(text: &str, target_lang: &str) -> Result<String> {
    let engine = crate::store::settings_snapshot().translate_engine.clone();
    let source_lang = configured_source().0;
    translate_with_source_and_engine(text, source_lang, target_lang, &engine)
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

