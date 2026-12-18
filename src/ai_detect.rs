//! Automatic detection and tagging of AI-generated, AI-assisted, and suspected AI videos.
use crate::api::types::{VideoItem, WatchInfo};
use parking_lot::RwLock;
use serde_json::Value;
use std::collections::HashMap;
use std::sync::OnceLock;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AiStatus {
    /// Clearly AI-generated content (e.g. `[AI]`, `#aigenerated`, `AI cover`, `Phim AI`).
    Ai,
    /// Uses AI tools, AI voice/dubbing, or carries YouTube's official AI disclosure.
    UsesAi,
    /// Indirect heuristic cues suggesting synthetic/AI-generated content.
    Suspected,
}

impl AiStatus {
    /// Compact label for the thumbnail corner pill.
    pub fn short_label(self) -> &'static str {
        match self {
            Self::Ai => "AI",
            Self::UsesAi => "Uses AI",
            Self::Suspected => "AI?",
        }
    }

    /// Full label for search rows, watch page, and tooltips.
    pub fn full_label(self) -> &'static str {
        match self {
            Self::Ai => "AI-generated",
            Self::UsesAi => "Uses AI",
            Self::Suspected => "Suspected AI",
        }
    }

    /// Distinct accent color (RGB hex): purple for AI, blue for Uses AI, amber for Suspected AI.
    pub fn color_hex(self) -> u32 {
        match self {
            Self::Ai => 0x9333ea,
            Self::UsesAi => 0x2563eb,
            Self::Suspected => 0xd97706,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AiDetection {
    pub status: AiStatus,
    /// Short human-readable cue that triggered this classification.
    pub signal: String,
}

fn probe_cache() -> &'static RwLock<HashMap<String, Option<AiDetection>>> {
    static CACHE: OnceLock<RwLock<HashMap<String, Option<AiDetection>>>> = OnceLock::new();
    CACHE.get_or_init(|| RwLock::new(HashMap::new()))
}

pub fn cached_probe(video_id: &str) -> Option<Option<AiDetection>> {
    probe_cache().read().get(video_id).cloned()
}

fn store_probe(video_id: &str, det: Option<AiDetection>) {
    let mut cache = probe_cache().write();
    if cache.len() >= 3000 {
        cache.clear();
    }
    cache.insert(video_id.to_string(), det);
}

/// Records AI detection from a full `/next` watch response (both YouTube's
/// `howThisWasMadeSectionViewModel` disclosure and the full video description).
pub fn record_from_watch(w: &WatchInfo, panels: &Value) {
    let det = detect_disclosure_in_next(panels)
        .or_else(|| detect_fields(&w.title, &w.channel.name, &w.description));
    store_probe(&w.id, det);
}

fn value_text(v: Option<&Value>) -> Option<String> {
    let v = v?;
    if let Some(s) = v.get("content").and_then(Value::as_str) {
        if !s.is_empty() {
            return Some(s.to_string());
        }
    }
    if let Some(s) = v.get("simpleText").and_then(Value::as_str) {
        if !s.is_empty() {
            return Some(s.to_string());
        }
    }
    if let Some(runs) = v.get("runs").and_then(Value::as_array) {
        let joined: String = runs.iter().filter_map(|r| r.get("text").and_then(Value::as_str)).collect();
        if !joined.is_empty() {
            return Some(joined);
        }
    }
    None
}

/// Extracts description text from a `/next` payload.
pub fn extract_description_from_next(root: &Value) -> String {
    if let Some(sec) = find_key(root, "videoSecondaryInfoRenderer") {
        if let Some(s) = value_text(sec.get("attributedDescription")).or_else(|| value_text(sec.get("description"))) {
            return s;
        }
    }
    if let Some(body) = find_key(root, "expandableVideoDescriptionBodyRenderer") {
        if let Some(s) = value_text(body.get("attributedDescriptionBodyText")) {
            return s;
        }
    }
    if let Some(s) = value_text(find_key(root, "attributedDescription")) {
        return s;
    }
    if let Some(s) = value_text(find_key(root, "attributedDescriptionBodyText")) {
        return s;
    }
    String::new()
}

fn extract_title_and_channel_from_next(root: &Value) -> (Option<String>, Option<String>) {
    let title = find_key(root, "videoPrimaryInfoRenderer").and_then(|p| value_text(p.get("title")));
    let channel = find_key(root, "videoSecondaryInfoRenderer")
        .and_then(|sec| sec.pointer("/owner/videoOwnerRenderer"))
        .and_then(|o| value_text(o.get("title")).or_else(|| value_text(o.get("attributedTitle"))));
    (title, channel)
}

/// Whether `v` should be probed in the background for YouTube's official AI
/// disclosure and full description (not yet cached and not already confirmed locally).
pub fn needs_probe(v: &VideoItem) -> bool {
    if v.id.is_empty() || v.is_live || v.is_upcoming || cached_probe(&v.id).is_some() {
        return false;
    }
    !matches!(
        detect_fields(&v.title, &v.channel_name, v.description_snippet.as_deref().unwrap_or("")).map(|d| d.status),
        Some(AiStatus::Ai | AiStatus::UsesAi)
    )
}

/// Performs a background `/next` probe for `video_id` and caches the result.
/// Returns `Some(det)` when newly detected, `None` when clean or on network error.
pub fn probe_video(video_id: &str, title: &str, channel: &str) -> Option<AiDetection> {
    if let Some(cached) = cached_probe(video_id) {
        return cached;
    }
    let val = crate::api::innertube::ai_probe_next(video_id).ok()?;
    let desc = extract_description_from_next(&val);
    let (next_title, next_channel) = extract_title_and_channel_from_next(&val);
    let eff_title = next_title.as_deref().unwrap_or(title);
    let eff_channel = if !channel.is_empty() {
        channel
    } else {
        next_channel.as_deref().unwrap_or("")
    };
    let det = detect_disclosure_in_next(&val).or_else(|| detect_fields(eff_title, eff_channel, &desc));
    store_probe(video_id, det.clone());
    det
}

fn find_key<'a>(v: &'a Value, key: &str) -> Option<&'a Value> {
    match v {
        Value::Object(map) => {
            if let Some(val) = map.get(key) {
                return Some(val);
            }
            for val in map.values() {
                if let Some(found) = find_key(val, key) {
                    return Some(found);
                }
            }
            None
        }
        Value::Array(arr) => arr.iter().find_map(|item| find_key(item, key)),
        _ => None,
    }
}

pub fn detect_disclosure_in_next(root: &Value) -> Option<AiDetection> {
    let section = find_key(root, "howThisWasMadeSectionViewModel")?;
    let blob = section.to_string().to_lowercase();
    // YouTube Help articles for "Altered or synthetic content" disclosure: 14328491 / 15447836.
    let is_ai_disclosure = blob.contains("answer/14328491")
        || blob.contains("answer/15447836")
        || blob.contains("altered or synthetic")
        || blob.contains("made with ai")
        || blob.contains("ai-generated")
        || blob.contains("trí tuệ nhân tạo")
        || blob.contains("biến đổi hoặc tổng hợp")
        || blob.contains("nội dung tổng hợp");
    if is_ai_disclosure {
        return Some(AiDetection {
            status: AiStatus::UsesAi,
            signal: "YouTube AI disclosure".into(),
        });
    }
    if blob.contains("auto-dubbed") || blob.contains("auto dubbed") || blob.contains("lồng tiếng tự động") {
        return Some(AiDetection {
            status: AiStatus::UsesAi,
            signal: "Auto-dubbed".into(),
        });
    }
    None
}

/// Detects AI status for a feed/search video card.
pub fn detect_video(v: &VideoItem) -> Option<AiDetection> {
    if let Some(Some(det)) = cached_probe(&v.id) {
        return Some(det);
    }
    detect_fields(&v.title, &v.channel_name, v.description_snippet.as_deref().unwrap_or(""))
}

/// Detects AI status for a loaded watch page (also considers full description + YouTube disclosure).
pub fn detect_watch(w: &WatchInfo) -> Option<AiDetection> {
    if let Some(Some(det)) = cached_probe(&w.id) {
        return Some(det);
    }
    detect_fields(&w.title, &w.channel.name, &w.description)
}

/// Word-boundary substring match (case-insensitive; caller passes lowercased text & needle).
fn contains_phrase(haystack: &str, needle: &str) -> bool {
    if needle.is_empty() || haystack.len() < needle.len() {
        return false;
    }
    let mut start = 0;
    while let Some(pos) = haystack[start..].find(needle) {
        let abs = start + pos;
        let end = abs + needle.len();
        let left_ok = haystack[..abs].chars().next_back().is_none_or(|c| !c.is_alphanumeric());
        let right_ok = haystack[end..].chars().next().is_none_or(|c| !c.is_alphanumeric());
        if left_ok && right_ok {
            return true;
        }
        start = abs + haystack[abs..].chars().next().map_or(1, char::len_utf8);
    }
    false
}

/// Case-sensitive word-boundary match for uppercase `"AI"` (distinguishes English/tech "AI"
/// from the Vietnamese pronoun "ai" / "Ai" meaning "who", e.g. "Ai là triệu phú").
fn contains_uppercase_ai(text: &str) -> bool {
    contains_phrase(text, "AI") || contains_phrase(text, "A.I.")
}

/// Whether the video looks like tech/news/educational commentary *about* AI rather than AI-generated media.
fn is_discussion_or_tutorial(title_lower: &str, channel_lower: &str) -> bool {
    const TECH_TERMS: &[&str] = &[
        "tutorial",
        "explained",
        "review",
        "benchmark",
        "comparison",
        "vs ",
        " vs",
        "course",
        "coding",
        "programming",
        "developer",
        "news",
        "podcast",
        "interview",
        "keynote",
        "announcement",
        "llm",
        "chatgpt",
        "claude",
        "gemini",
        "openai",
        "anthropic",
        "deepseek",
        "copilot",
        "agent",
        "hướng dẫn",
        "tin tức",
        "lập trình",
        "đánh giá",
        "so sánh",
        "kiến thức",
        "phân tích",
        "giải thích",
    ];
    TECH_TERMS.iter().any(|t| contains_phrase(title_lower, t) || contains_phrase(channel_lower, t))
}

pub fn detect_fields(title: &str, channel: &str, description: &str) -> Option<AiDetection> {
    let title_l = title.to_lowercase();
    let chan_l = channel.to_lowercase();
    let desc_l = description.to_lowercase();
    let title_has_caps_ai = contains_uppercase_ai(title);
    let desc_has_caps_ai = contains_uppercase_ai(description);
    let discussion = is_discussion_or_tutorial(&title_l, &chan_l);

    // 1. Explicit AI-generated tags & phrases
    const AI_MARKERS: &[&str] = &[
        "[ai]",
        "(ai)",
        "【ai】",
        "#ai",
        "#aigenerated",
        "#aivideo",
        "#aifilm",
        "#aimusic",
        "#aiart",
        "#aislop",
        "#aicover",
        "#aianimation",
        "#aishorts",
        "#aistory",
    ];
    for &marker in AI_MARKERS {
        let hit = if marker.starts_with('#') {
            contains_phrase(&title_l, marker) || contains_phrase(&desc_l, marker)
        } else {
            title_l.contains(marker) || desc_l.contains(marker)
        };
        if hit && (!discussion || marker != "#ai") {
            return Some(AiDetection { status: AiStatus::Ai, signal: marker.to_string() });
        }
    }

    const AI_PHRASES: &[&str] = &[
        "ai generated",
        "ai-generated",
        "generated by ai",
        "generated with ai",
        "made by ai",
        "created by ai",
        "100% ai",
        "fully ai",
        "pure ai",
        "ai slop",
        "ai film",
        "ai movie",
        "ai video",
        "ai short",
        "ai trailer",
        "ai animation",
        "ai anime",
        "ai cartoon",
        "ai music",
        "ai song",
        "ai cover",
        "ai art",
        "ai story",
        "ai stories",
        "video ai",
        "hoạt hình ai",
        "cover ai",
        "toàn bộ bằng ai",
    ];
    for &phrase in AI_PHRASES {
        if contains_phrase(&title_l, phrase) || contains_phrase(&desc_l, phrase) {
            if discussion && matches!(phrase, "ai video" | "ai music" | "ai art" | "video ai") {
                continue;
            }
            return Some(AiDetection { status: AiStatus::Ai, signal: phrase.to_string() });
        }
    }

    // Vietnamese phrases where lowercase "ai" can mean "who": require uppercase "AI" in the same field.
    const VI_AI_PHRASES: &[&str] = &[
        "phim ai",
        "nhạc ai",
        "ảnh ai",
        "truyện ai",
        "tạo bởi ai",
        "làm bởi ai",
        "ai vẽ",
        "ai hát",
        "ai sáng tác",
        "ai kể chuyện",
    ];
    for &phrase in VI_AI_PHRASES {
        let hit = (title_has_caps_ai && contains_phrase(&title_l, phrase))
            || (desc_has_caps_ai && contains_phrase(&desc_l, phrase));
        if hit {
            if discussion && matches!(phrase, "nhạc ai" | "ảnh ai") {
                continue;
            }
            return Some(AiDetection { status: AiStatus::Ai, signal: phrase.to_string() });
        }
    }

    const AI_CHANNEL_BRANDS: &[&str] = &[
        "ai films",
        "ai movies",
        "ai music",
        "ai covers",
        "ai art",
        "ai stories",
        "ai shorts",
        "ai animation",
        "ai videos",
        "ai slop",
        "cinema ai",
        "music ai",
        "stories ai",
        "nhạc ai",
        "phim ai",
        "truyện ai",
        "video ai",
    ];
    if !discussion {
        for &brand in AI_CHANNEL_BRANDS {
            if contains_phrase(&chan_l, brand) {
                return Some(AiDetection { status: AiStatus::Ai, signal: channel.trim().to_string() });
            }
        }
    }

    // 2. Explicit "Uses AI" disclosures, AI voice/dubbing, or generative media tools
    const USES_AI_PHRASES: &[&str] = &[
        "made with ai",
        "created with ai",
        "using ai",
        "powered by ai",
        "assisted by ai",
        "enhanced with ai",
        "upscaled with ai",
        "restored with ai",
        "ai voice",
        "ai dub",
        "ai dubbed",
        "ai narration",
        "ai narrator",
        "voice clone",
        "voice cloning",
        "deepfake",
        "face swap",
        "faceswap",
        "auto-dubbed",
        "auto dubbed",
        "tạo bằng ai",
        "làm bằng ai",
        "lồng tiếng ai",
        "đọc bằng ai",
        "ghép mặt ai",
        "phục chế bằng ai",
        "lồng tiếng tự động",
    ];
    for &phrase in USES_AI_PHRASES {
        if contains_phrase(&title_l, phrase) || contains_phrase(&desc_l, phrase) {
            if discussion && phrase == "using ai" {
                continue;
            }
            return Some(AiDetection { status: AiStatus::UsesAi, signal: phrase.to_string() });
        }
    }
    const VI_USES_AI_PHRASES: &[&str] = &["dùng ai", "sử dụng ai", "giọng ai"];
    for &phrase in VI_USES_AI_PHRASES {
        let hit = (title_has_caps_ai && contains_phrase(&title_l, phrase))
            || (desc_has_caps_ai && contains_phrase(&desc_l, phrase));
        if hit {
            if discussion && matches!(phrase, "dùng ai" | "sử dụng ai") {
                continue;
            }
            return Some(AiDetection { status: AiStatus::UsesAi, signal: phrase.to_string() });
        }
    }

    const AI_TOOLS: &[(&str, &str)] = &[
        ("midjourney", "Midjourney"),
        ("runway gen", "Runway"),
        ("runwayml", "RunwayML"),
        ("kling ai", "Kling AI"),
        ("klingai", "Kling AI"),
        ("hailuo", "Hailuo AI"),
        ("pika labs", "Pika Labs"),
        ("pikalabs", "Pika Labs"),
        ("luma dream machine", "Luma Dream Machine"),
        ("suno ai", "Suno AI"),
        ("suno.ai", "Suno AI"),
        ("suno.com", "Suno AI"),
        ("udio", "Udio"),
        ("elevenlabs", "ElevenLabs"),
        ("eleven labs", "ElevenLabs"),
        ("heygen", "HeyGen"),
        ("synthesia", "Synthesia"),
        ("stable diffusion", "Stable Diffusion"),
        ("comfyui", "ComfyUI"),
        ("veo 2", "Google Veo"),
        ("veo 3", "Google Veo"),
        ("google veo", "Google Veo"),
        ("ideogram", "Ideogram"),
        ("leonardo ai", "Leonardo AI"),
        ("leonardo.ai", "Leonardo AI"),
        ("topaz video ai", "Topaz Video AI"),
        ("sora", "Sora"),
        ("krea ai", "Krea AI"),
    ];
    if !discussion {
        for &(needle, label) in AI_TOOLS {
            if contains_phrase(&title_l, needle) || contains_phrase(&desc_l, needle) {
                return Some(AiDetection { status: AiStatus::UsesAi, signal: label.to_string() });
            }
        }
        // Standalone uppercase "AI" paired with a media/creative genre word in the title
        // (e.g. "Nhạc Bolero AI", "Lofi AI Beats", without false-matching Vietnamese "ai" = "who").
        if title_has_caps_ai {
            const MEDIA_GENRES: &[&str] = &[
                "music",
                "song",
                "cover",
                "remix",
                "lofi",
                "lo-fi",
                "bolero",
                "film",
                "movie",
                "trailer",
                "animation",
                "anime",
                "cartoon",
                "short",
                "story",
                "stories",
                "art",
                "nhạc",
                "ca nhạc",
                "phim",
                "hoạt hình",
                "truyện",
                "kể chuyện",
                "ảnh",
                "clip",
                "hát",
                "vẽ",
            ];
            if MEDIA_GENRES.iter().any(|g| contains_phrase(&title_l, g)) {
                return Some(AiDetection { status: AiStatus::Ai, signal: "AI".into() });
            }
        }
    }

    // 3. Suspected AI (indirect synthetic/AI-slop heuristics)
    if !discussion {
        const SUSPECTED_PHRASES: &[&str] = &[
            "text to video",
            "text-to-video",
            "image to video",
            "image-to-video",
            "img2vid",
            "txt2vid",
            "prompt to video",
            "hyperrealistic",
            "hyper-realistic",
            "super panavision",
            "panavision 70",
            "reimagined in 1950",
            "reimagined in 1980",
            "reimagined as",
            "as a 1950s",
            "as a 1980s",
            "as a 1990s",
            "dark fantasy 1980s",
            "synthetic voice",
            "giọng đọc tự động",
            "kể chuyện tự động",
        ];
        for &phrase in SUSPECTED_PHRASES {
            if contains_phrase(&title_l, phrase) || contains_phrase(&desc_l, phrase) {
                return Some(AiDetection { status: AiStatus::Suspected, signal: phrase.to_string() });
            }
        }
        // Channel name explicitly starting/ending with standalone "AI" (outside tech/news context)
        let trimmed = chan_l.trim();
        if trimmed.ends_with(" ai") || trimmed.starts_with("ai ") || trimmed == "ai" {
            return Some(AiDetection { status: AiStatus::Suspected, signal: channel.trim().to_string() });
        }
    }

    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn detects_ai_uses_ai_and_suspected_videos() {
        assert_eq!(
            detect_fields("[AI] Cyberpunk Trailer", "Random", "").map(|d| d.status),
            Some(AiStatus::Ai)
        );
        assert_eq!(
            detect_fields("Nhạc Bolero AI hay nhất", "Kênh Nhạc", "").map(|d| d.status),
            Some(AiStatus::Ai)
        );
        assert_eq!(
            detect_fields("Short sci-fi film", "Studio", "Created using Midjourney and ElevenLabs").map(|d| d.status),
            Some(AiStatus::UsesAi)
        );
        assert_eq!(
            detect_fields("Kể chuyện đêm khuya (giọng AI)", "Truyện", "").map(|d| d.status),
            Some(AiStatus::UsesAi)
        );
        assert_eq!(
            detect_fields("Lord of the Rings - 1950's Super Panavision 70", "Cinema", "").map(|d| d.status),
            Some(AiStatus::Suspected)
        );
        assert_eq!(
            detect_fields("Relaxing Rain", "Dreamscape AI", "").map(|d| d.status),
            Some(AiStatus::Suspected)
        );
    }

    #[test]
    fn avoids_false_positives_on_normal_and_tech_videos() {
        assert_eq!(detect_fields("Vietnam travel vlog - Paid $5 for Pho", "Daily Train", "Bài hát hay quá"), None);
        assert_eq!(detect_fields("Ai là triệu phú - Tập mới nhất", "VTV3", "Giọng ai hát hay thế?"), None);
        assert_eq!(detect_fields("Ai hát bài này vậy?", "Âm nhạc", "Không ai biết"), None);
        assert_eq!(detect_fields("AI News Today: ChatGPT vs Claude benchmark", "AI Explained", ""), None);
        assert_eq!(detect_fields("Hướng dẫn lập trình AI với Rust", "Dev VN", "So sánh các mô hình"), None);
        assert_eq!(detect_fields("Sora vs Runway Gen-3 Review & Comparison", "Tech Review", ""), None);
    }

    #[test]
    fn detects_youtube_official_ai_disclosure_in_next_json() {
        let payload = json!({
            "engagementPanels": [{
                "engagementPanelSectionListRenderer": {
                    "content": {
                        "howThisWasMadeSectionViewModel": {
                            "bodyHeader": { "runs": [{ "text": "Altered or synthetic content" }] },
                            "endpoint": { "commandMetadata": { "webCommandMetadata": { "url": "https://support.google.com/youtube/answer/15447836" } } }
                        }
                    }
                }
            }]
        });
        let det = detect_disclosure_in_next(&payload).unwrap();
        assert_eq!(det.status, AiStatus::UsesAi);
        assert_eq!(det.signal, "YouTube AI disclosure");

        let with_desc = json!({
            "contents": {
                "twoColumnWatchNextResults": {
                    "results": {
                        "results": {
                            "contents": [{
                                "videoSecondaryInfoRenderer": {
                                    "attributedDescription": { "content": "Visuals created with Midjourney and Runway Gen-3." }
                                }
                            }]
                        }
                    }
                }
            }
        });
        let desc = extract_description_from_next(&with_desc);
        assert_eq!(
            detect_fields("A Quiet Evening", "Creator", &desc).map(|d| d.status),
            Some(AiStatus::UsesAi)
        );
    }
}

