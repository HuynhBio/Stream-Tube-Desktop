//! Innertube (YouTube internal API) client: search, browse, watch-next, comments, resolve.
use super::http;
use super::json::*;
use super::types::*;
use anyhow::{Result, anyhow};
use serde_json::{Value, json};

const BASE: &str = "https://www.youtube.com/youtubei/v1";
pub const WEB_VERSION: &str = "2.20251120.01.00";

fn region() -> (String, String) {
    let s = crate::store::settings_snapshot();
    (s.language.clone(), s.region.clone())
}

fn web_context() -> Value {
    let (hl, gl) = region();
    json!({ "client": { "clientName": "WEB", "clientVersion": WEB_VERSION, "hl": hl, "gl": gl } })
}

pub fn call(endpoint: &str, body: Value) -> Result<Value> {
    call_with_context(endpoint, body, web_context())
}

/// Fetches `/next` for background AI disclosure and description inspection.
pub fn ai_probe_next(video_id: &str) -> Result<Value> {
    call("next", json!({ "videoId": video_id, "contentCheckOk": true, "racyCheckOk": true }))
}

fn call_with_context(endpoint: &str, mut body: Value, context: Value) -> Result<Value> {
    body["context"] = context;
    http::post_json(
        &format!("{BASE}/{endpoint}?prettyPrint=false"),
        &body,
        &[
            ("X-YouTube-Client-Name", "1"),
            ("X-YouTube-Client-Version", WEB_VERSION),
            ("Origin", "https://www.youtube.com"),
        ],
    )
}

// ───────────────────────── item parsing ─────────────────────────

/// Walks any Innertube response and collects every recognizable item plus the last continuation token.
pub fn collect_items(v: &Value) -> Page {
    collect_items_with_video_nodes(v, |_, _| {})
}

pub(super) fn collect_items_with_video_nodes(v: &Value, mut node: impl FnMut(&VideoItem, &Value)) -> Page {
    let mut page = Page::default();
    walk_items(v, &mut page, &mut node);
    for item in &mut page.items {
        match item {
            Item::Video(v) => {
                crate::api::json::one_line(&mut v.title);
                crate::api::json::one_line(&mut v.channel_name);
            }
            Item::Channel(c) => crate::api::json::one_line(&mut c.name),
            Item::Playlist(p) => {
                crate::api::json::one_line(&mut p.title);
                if let Some(name) = p.channel_name.as_mut() {
                    crate::api::json::one_line(name);
                }
            }
        }
    }
    page
}

fn walk_items(v: &Value, page: &mut Page, node: &mut impl FnMut(&VideoItem, &Value)) {
    match v {
        Value::Object(m) => {
            for (k, c) in m {
                if AD_RENDERERS.contains(&k.as_str()) {
                    continue;
                }
                match k.as_str() {
                    "videoRenderer" | "compactVideoRenderer" | "gridVideoRenderer" | "playlistVideoRenderer"
                    | "playlistPanelVideoRenderer" | "videoWithContextRenderer" => {
                        if let Some(mut vi) = parse_video_renderer(c) {
                            vi.feedback_token = super::json::feedback_token(c, &["NOT_INTERESTED"]);
                            node(&vi, c);
                            page.items.push(Item::Video(vi));
                        }
                    }
                    "reelItemRenderer" => {
                        if let Some(mut vi) = parse_reel_item(c) {
                            vi.feedback_token = super::json::feedback_token(c, &["NOT_INTERESTED"]);
                            node(&vi, c);
                            page.items.push(Item::Video(vi));
                        }
                    }
                    "shortsLockupViewModel" => {
                        if let Some(mut vi) = parse_shorts_lockup(c) {
                            vi.feedback_token = super::json::feedback_token(c, &["NOT_INTERESTED"]);
                            node(&vi, c);
                            page.items.push(Item::Video(vi));
                        }
                    }
                    "tileRenderer" => {
                        if let Some(mut v) = parse_tile(c) {
                            v.feedback_token = super::json::feedback_token(c, &["NOT_INTERESTED"]);
                            node(&v, c);
                            page.items.push(Item::Video(v));
                        }
                    }
                    "nextContinuationData" => {
                        if let Some(t) = c.get("continuation").and_then(Value::as_str) {
                            page.continuation = Some(t.to_string());
                        }
                    }
                    "lockupViewModel" => {
                        if let Some(mut it) = parse_lockup(c) {
                            if let Item::Video(video) = &mut it {
                                video.feedback_token = super::json::feedback_token(c, &["NOT_INTERESTED"]);
                                node(video, c);
                            }
                            page.items.push(it);
                        }
                    }
                    "channelRenderer" | "gridChannelRenderer" => {
                        if let Some(ch) = parse_channel_renderer(c) {
                            page.items.push(Item::Channel(ch));
                        }
                    }
                    "playlistRenderer" | "gridPlaylistRenderer" | "radioRenderer" | "compactPlaylistRenderer" | "gridShowRenderer" => {
                        if let Some(p) = parse_playlist_renderer(c) {
                            page.items.push(Item::Playlist(p));
                        }
                    }
                    "continuationItemRenderer" => {
                        if let Some(t) = continuation_token(c) {
                            page.continuation = Some(t);
                        }
                    }
                    // the newer form (playlists since late 2026):
                    // { trigger, continuationCommand: { innertubeCommand: { continuationCommand: { token } } } }
                    "continuationItemViewModel" => {
                        let mut tokens = Vec::new();
                        if let Some(cmd) = c.get("continuationCommand") {
                            find_all(cmd, "token", &mut tokens);
                        }
                        if let Some(t) = tokens.iter().find_map(|x| x.as_str()) {
                            page.continuation = Some(t.to_string());
                        }
                    }
                    // Skip noisy sections that duplicate items or are UI chrome.
                    "frameworkUpdates" | "topbar" | "header" | "engagementPanels" | "playerOverlays" | "menu"
                    | "endScreen" | "onResponseReceivedCommands" => {}
                    _ => walk_items(c, page, node),
                }
            }
        }
        Value::Array(a) => a.iter().for_each(|c| walk_items(c, page, node)),
        _ => {}
    }
}

pub fn continuation_token(c: &Value) -> Option<String> {
    c.pointer("/continuationEndpoint/continuationCommand/token")
        .or_else(|| c.pointer("/button/buttonRenderer/command/continuationCommand/token"))
        .or_else(|| find(c, "continuationCommand").and_then(|x| x.get("token")))
        .and_then(Value::as_str)
        .map(str::to_string)
}

/// Returns true when a metadata snippet is a view count or live viewer count
/// (in English or any localized YouTube UI language).
fn is_views_label(text: &str) -> bool {
    let low = text.to_lowercase();
    low.contains("view")
        || low.contains("watching")
        || low.contains("waiting")
        || low.contains("lượt xem")
        || low.contains("đang xem")
        || low.contains("đang chờ")
        || low.contains("просмотр")
        || low.contains("смотрят")
        || low.contains("зрител")
        || low.contains("ожида")
        || low.contains("перегляд")
        || low.contains("дивляться")
        || low.contains("глядач")
        || low.contains("очіку")
        || low.contains("қаралым")
        || low.contains("көріп")
        || low.contains("күтуде")
        || low.contains("baxış")
        || low.contains("izləyir")
        || low.contains("gözləyir")
        || low.contains("視聴")
        || low.contains("待機")
        || low.contains("次观看")
        || low.contains("次觀看")
        || low.contains("正在观看")
        || low.contains("正在觀看")
        || low.contains("等候")
        || low.contains("等待")
        || low.contains("visualizaç")
        || low.contains("assistindo")
        || low.contains("aguardando")
        || low.contains("vistas")
        || low.contains("viendo")
        || low.contains("mirando")
        || low.contains("espectador")
        || low.contains("vues")
        || low.contains("spectateur")
        || low.contains("regarde")
        || low.contains("aufrufe")
        || low.contains("zuschauer")
        || low.contains("schauen")
        || low.contains("görüntüleme")
        || low.contains("izliyor")
        || low.contains("bekliyor")
        || low.contains("wyświetle")
        || low.contains("ogląda")
        || low.contains("oczekuj")
        || low.contains("مشاهدة")
        || low.contains("يشاهد")
        || low.contains("انتظار")
        || low.contains("조회수")
        || low.contains("시청 중")
        || low.contains("대기 중")
        || low.contains("visualizz")
        || low.contains("weergave")
        || low.contains("kijkers")
        || low.contains("ditonton")
        || low.contains("menonton")
        || low.contains("menunggu")
        || low.contains("การดู")
        || low.contains("กำลังดู")
        || low.contains("व्यू")
        || low.contains("देख रहे")
        || low.contains("visningar")
        || low.contains("visninger")
        || low.contains("katselukertaa")
        || low.contains("zhlédnutí")
        || low.contains("megtekintés")
        || low.contains("vizionări")
        || low.contains("προβολές")
        || low.contains("צפיות")
        || low.contains("tontonan")
}

/// True when `text` is a bare compact number such as "1B", "1.2M", "543".
fn is_compact_number(text: &str) -> bool {
    let t = text.trim();
    !t.is_empty()
        && t.chars().any(|c| c.is_ascii_digit())
        && t.chars().all(|c| c.is_ascii_digit() || matches!(c, '.' | ',' | ' ' | '\u{a0}' | 'K' | 'M' | 'B' | 'k' | 'm' | 'b'))
}

/// True when `text` looks like a localized subscriber count in a channel page header.
fn is_subscribers_label(text: &str) -> bool {
    let low = text.to_lowercase();
    low.contains("subscriber")
        || low.contains("đăng ký")
        || low.contains("подписчик")
        || low.contains("підписник")
        || low.contains("жазылушы")
        || low.contains("abunəçi")
        || low.contains("abone")
        || low.contains("abonnent")
        || low.contains("abonné")
        || low.contains("suscriptor")
        || low.contains("inscrito")
        || low.contains("subskrybent")
        || low.contains("登録者")
        || low.contains("订阅者")
        || low.contains("訂閱者")
        || low.contains("구독자")
        || low.contains("مشترك")
        || low.contains("iscritt")
        || low.contains("abonnee")
        || low.contains("ผู้ติดตาม")
}

/// True when `text` looks like a localized video count in a channel page header.
fn is_video_count_label(text: &str) -> bool {
    let low = text.to_lowercase();
    low.contains("video")
        || low.contains("vidéo")
        || low.contains("vídeo")
        || low.contains("видео")
        || low.contains("відео")
        || low.contains("бейне")
        || low.contains("film")
        || low.contains("動画")
        || low.contains("视频")
        || low.contains("影片")
        || low.contains("동영상")
        || low.contains("فيديو")
        || low.contains("วิดีโอ")
}

/// Extracts all avatar URLs from a YouTube `avatarStackViewModel` (collaborative videos).
fn extract_avatar_stack(node: &Value) -> Vec<String> {
    let Some(stack) = find(node, "avatarStackViewModel") else {
        return Vec::new();
    };
    let Some(avatars) = stack.get("avatars").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for av in avatars {
        let url = av
            .pointer("/avatarViewModel/image")
            .and_then(small_thumb)
            .or_else(|| {
                av.pointer("/avatarViewModel/image/sources/0/url")
                    .and_then(Value::as_str)
                    .map(|u| if u.starts_with("//") { format!("https:{u}") } else { u.to_string() })
            });
        if let Some(u) = url
            && !u.is_empty()
            && !out.contains(&u)
        {
            out.push(u);
        }
    }
    out
}

/// TV client tiles (home / subscriptions feeds of a signed-in account).
pub(crate) fn parse_tile(t: &Value) -> Option<VideoItem> {
    if is_ad(t) {
        return None;
    }
    let ctype = t.get("contentType").and_then(Value::as_str).unwrap_or("");
    if !ctype.is_empty() && ctype != "TILE_CONTENT_TYPE_VIDEO" {
        return None;
    }
    let id = t
        .get("contentId")
        .and_then(Value::as_str)
        .or_else(|| t.pointer("/onSelectCommand/watchEndpoint/videoId").and_then(Value::as_str))?
        .to_string();
    let meta = t.pointer("/metadata/tileMetadataRenderer")?;
    let title = meta.get("title").map(text).unwrap_or_default();
    let images = t.pointer("/header/tileHeaderRenderer/thumbnail");
    let thumbnail = images.and_then(best_thumb).unwrap_or_else(|| default_thumb(&id));
    let mut overlays = Vec::new();
    find_all(t, "thumbnailOverlayTimeStatusRenderer", &mut overlays);
    let badge = overlays.first().and_then(|o| o.get("text")).map(text);
    let hard_upcoming = has_upcoming_marker(t);
    let is_live = !hard_upcoming && (overlays.iter().any(|o| o.get("style").and_then(Value::as_str) == Some("LIVE"))
        || has_live_marker(t)
        || badge.as_deref().is_some_and(is_live_label));
    let is_upcoming = hard_upcoming || (!is_live && badge.as_deref().is_some_and(is_upcoming_label));
    let mut parts: Vec<String> = Vec::new();
    let mut channel_id = None;
    for line in meta.get("lines").and_then(Value::as_array).into_iter().flatten() {
        for item in line.pointer("/lineRenderer/items").and_then(Value::as_array).into_iter().flatten() {
            let r = item.get("lineItemRenderer").unwrap_or(item);
            let tx = r.get("text").map(text).unwrap_or_default();
            if channel_id.is_none() {
                channel_id = find(r, "browseEndpoint").and_then(|b| b.get("browseId")).and_then(Value::as_str).map(str::to_string);
            }
            let tx = tx.trim().trim_matches('•').trim().to_string();
            if !tx.is_empty() {
                parts.push(tx);
            }
        }
    }
    if channel_id.is_none() {
        let mut eps = Vec::new();
        find_all(t, "browseEndpoint", &mut eps);
        channel_id = eps.iter().filter_map(|b| b.get("browseId").and_then(Value::as_str)).find(|b| b.starts_with("UC")).map(str::to_string);
    }
    // in any language: the date is the part that reads as a relative time, the
    // views the other part that starts with a number, and the channel comes first
    let published = parts
        .iter()
        .find(|p| p.to_lowercase().contains("ago") || p.to_lowercase().contains("streamed"))
        .or_else(|| parts.iter().find(|p| crate::api::json::parse_relative_time(p).is_some()))
        .cloned();
    let views = parts
        .iter()
        .find(|p| is_views_label(p))
        .or_else(|| {
            parts.iter().skip(1).find(|p| Some(*p) != published.as_ref() && p.chars().next().is_some_and(|c| c.is_ascii_digit()))
        })
        .cloned();
    let channel_name = parts.iter().find(|p| Some(*p) != views.as_ref() && Some(*p) != published.as_ref()).cloned().unwrap_or_default();
    let duration_secs = badge.as_deref().and_then(parse_duration);
    let is_upcoming = is_upcoming
        || (!is_live && published.is_none() && parts.iter().any(|p| is_upcoming_label(p)));
    let is_premiere = (is_upcoming || is_live)
        && (badge.as_deref().is_some_and(is_premiere_label)
            || parts.iter().any(|p| is_premiere_label(p))
            || (is_upcoming && duration_secs.is_some_and(|secs| secs > 0)));
    // A show (podcast, series) is a tile too: it opens a playlist, its badge counts
    // episodes instead of giving a length, its title is the show's name and its two lines
    // are the latest episode and the channel. Show that episode like a video, with the
    // show and its size where the views would be.
    // Two kinds: a show page ("VL" + a playlist id), or the latest episode played with
    // the show's own list ("OL…"), which is what YouTube runs for recommended shows.
    let show_playlist = t
        .pointer("/onSelectCommand/browseEndpoint/browseId")
        .and_then(Value::as_str)
        .and_then(|b| b.strip_prefix("VL"))
        .or_else(|| t.pointer("/onSelectCommand/watchEndpoint/playlistId").and_then(Value::as_str).filter(|p| p.starts_with("OL")))
        .map(str::to_string);
    let is_show = show_playlist.is_some();
    let (title, channel_name, views) = if is_show && parts.len() == 2 && views.is_none() && published.is_none() {
        let size = badge.clone().filter(|_| duration_secs.is_none());
        let note = [Some(title), size].into_iter().flatten().collect::<Vec<_>>().join(" • ");
        (parts[0].clone(), parts[1].clone(), Some(note))
    } else {
        (title, channel_name, views)
    };
    Some(VideoItem {
        id,
        title,
        thumbnail,
        compact_thumbnail: images.and_then(compact_thumb),
        channel_name,
        channel_id,
        duration_text: badge.filter(|_| duration_secs.is_some()),
        duration_secs,
        views_text: views,
        published_text: published,
        is_live,
        is_upcoming,
        is_premiere,
        playlist_id: show_playlist,
        is_members_only: crate::api::json::is_members_only(t),
        ..Default::default()
    })
}

fn parse_video_renderer(r: &Value) -> Option<VideoItem> {
    if is_ad(r) || r.get("isPlayable").and_then(Value::as_bool) == Some(false) {
        return None;
    }
    let id = r.get("videoId")?.as_str()?.to_string();
    let title = opt_text(r.get("title")).or_else(|| opt_text(r.get("headline"))).unwrap_or_default();
    let owner = r
        .get("ownerText")
        .or_else(|| r.get("longBylineText"))
        .or_else(|| r.get("shortBylineText"));
    let channel_name = owner.map(text).unwrap_or_default();
    let channel_id = owner
        .and_then(|o| o.pointer("/runs/0/navigationEndpoint/browseEndpoint/browseId"))
        .and_then(Value::as_str)
        .map(str::to_string);
    let duration_text = opt_text(r.get("lengthText"));
    let mut ov = Vec::new();
    find_all(r, "thumbnailOverlayTimeStatusRenderer", &mut ov);
    let overlay_text = ov.first().and_then(|o| opt_text(o.get("text")));
    let effective_duration_text = duration_text.clone().or_else(|| overlay_text.clone());
    let mut meta_badges = Vec::new();
    if let Some(b) = r.get("badges") {
        find_all(b, "metadataBadgeRenderer", &mut meta_badges);
    }
    let badge_labels: Vec<String> = meta_badges
        .iter()
        .filter_map(|b| opt_text(b.get("label")))
        .collect();
    let badge_has_live = meta_badges.iter().any(|b| {
        b.get("style")
            .and_then(Value::as_str)
            .is_some_and(|s| s.contains("LIVE_NOW"))
            || opt_text(b.get("label")).as_deref().is_some_and(is_live_label)
    });
    let badge_has_upcoming = meta_badges.iter().any(|b| {
        b.get("style")
            .and_then(Value::as_str)
            .is_some_and(|s| s.contains("UPCOMING"))
            || opt_text(b.get("label")).as_deref().is_some_and(is_upcoming_label)
    });
    let upcoming_ts = r
        .pointer("/upcomingEventData/startTime")
        .and_then(|v| v.as_str().and_then(|s| s.parse::<i64>().ok()).or_else(|| v.as_i64()));
    let upcoming_event_text = opt_text(r.pointer("/upcomingEventData/upcomingEventText"));
    let duration_secs = effective_duration_text.as_deref().and_then(parse_duration);
    let published_text = opt_text(r.get("publishedTimeText"));
    let hard_upcoming = r.get("upcomingEventData").is_some()
        || badge_has_upcoming
        || has_upcoming_marker(r);
    let is_live = !hard_upcoming
        && (badge_has_live
            || has_live_marker(r)
            || overlay_text.as_deref().is_some_and(is_live_label)
            || duration_text.as_deref().is_some_and(is_live_label));
    let is_upcoming = hard_upcoming
        || (!is_live
            && (overlay_text.as_deref().is_some_and(is_upcoming_label)
                || duration_text.as_deref().is_some_and(is_upcoming_label)
                || (published_text.as_deref().and_then(parse_relative_time).is_none()
                    && published_text.as_deref().is_some_and(is_upcoming_label))));
    let is_premiere = (is_upcoming || is_live)
        && (badge_labels.iter().any(|b| is_premiere_label(b))
            || overlay_text.as_deref().is_some_and(is_premiere_label)
            || duration_text.as_deref().is_some_and(is_premiere_label)
            || published_text.as_deref().is_some_and(is_premiere_label)
            || upcoming_event_text.as_deref().is_some_and(is_premiere_label)
            || (is_upcoming && duration_secs.is_some_and(|secs| secs > 0)));
    let duration_text = effective_duration_text;
    let views_text = opt_text(r.get("shortViewCountText")).or_else(|| opt_text(r.get("viewCountText")));
    let snippet = r
        .pointer("/detailedMetadataSnippets/0/snippetText")
        .map(text)
        .or_else(|| opt_text(r.get("descriptionSnippet")));
    let channel_avatars = r
        .get("channelThumbnailSupportedRenderers")
        .map(extract_avatar_stack)
        .unwrap_or_default();
    let avatar = r
        .pointer("/channelThumbnailSupportedRenderers/channelThumbnailWithLinkRenderer/thumbnail")
        .or_else(|| r.get("channelThumbnail"))
        .and_then(small_thumb)
        .or_else(|| channel_avatars.first().cloned());
    let is_short = r
        .pointer("/navigationEndpoint/reelWatchEndpoint")
        .is_some();
    Some(VideoItem {
        thumbnail: r.get("thumbnail").and_then(best_thumb).unwrap_or_else(|| default_thumb(&id)),
        compact_thumbnail: r.get("thumbnail").and_then(compact_thumb),
        published_ts: upcoming_ts.or_else(|| published_text.as_deref().and_then(parse_relative_time)),
        id,
        title,
        channel_name,
        channel_id,
        channel_avatar: avatar,
        channel_avatars,
        duration_text: if is_live { None } else { duration_text },
        duration_secs,
        views_text,
        published_text,
        description_snippet: snippet.filter(|s| !s.is_empty()),
        is_live,
        is_short,
        is_upcoming,
        is_premiere,
        playlist_id: None,
        is_members_only: crate::api::json::is_members_only(r),
        feedback_token: None,
    })
}

/// YouTube's own "LIVE" badge text in the languages the app ships, for responses
/// that carry no style/icon marker. Matched whole (trimmed, case-insensitive).
fn is_live_label(text: &str) -> bool {
    const LABELS: &[&str] = &[
        "live", "live now", "trực tiếp", "đang trực tiếp", "en vivo", "en directo", "en direct", "ao vivo", "direkt",
        "na żywo", "в эфире", "прямой эфир", "наживо", "у ефірі", "прямий ефір", "canlı", "тікелей эфир", "тікелей таратым",
        "ライブ", "ライブ配信中", "プレミア公開中", "直播", "直播中", "正在直播", "正在首播", "مباشر", "بث مباشر",
        "premiering now", "đang công chiếu",
    ];
    let t = text.trim().trim_start_matches('●').trim().to_lowercase();
    !t.is_empty() && LABELS.contains(&t.as_str())
}

fn is_upcoming_label(text: &str) -> bool {
    const LABELS: &[&str] = &[
        "upcoming", "premieres", "scheduled",
        "sắp diễn ra", "sắp ra mắt", "sắp công chiếu", "sắp phát trực tiếp", "đã lên lịch",
        "próximamente", "próximo", "à venir", "em breve", "demnächst",
        "wkrótce", "скоро", "незабаром", "yakında", "жақында", "tezliklə", "近日公開", "即将推出", "即將推出", "قريبًا",
    ];
    let t = text.trim().to_lowercase();
    if t.is_empty()
        || t.contains("premiered")
        || t.contains("đã công chiếu")
        || t.contains("streamed")
        || t.contains("ago")
        || t.contains("trước")
    {
        return false;
    }
    if t.starts_with("scheduled ")
        || t.starts_with("premieres ")
        || t.starts_with("live on ")
        || t.starts_with("live in ")
        || t.starts_with("công chiếu ")
        || t.starts_with("sắp công chiếu ")
        || t.starts_with("đã lên lịch ")
        || t.starts_with("lên lịch ")
        || t.starts_with("phát trực tiếp vào ")
        || t.starts_with("phát trực tiếp sau ")
        || t.starts_with("trực tiếp vào ")
        || t.starts_with("trực tiếp sau ")
    {
        return true;
    }
    !t.is_empty() && LABELS.contains(&t.as_str())
}

pub(crate) fn is_premiere_label(text: &str) -> bool {
    let t = text.trim().to_lowercase();
    // In Vietnamese, YouTube translates generic "UPCOMING" as "Sắp công chiếu" even on
    // scheduled livestreams, so don't treat "sắp công chiếu" alone as a Premiere marker.
    if t.is_empty() || t == "sắp công chiếu" {
        return false;
    }
    // Past-tense premiered VODs ("Premiered Dec 10, 2025", "Đã công chiếu vào ...")
    // are regular uploaded videos now, not active/upcoming Premieres.
    if t.contains("premiered")
        || t.contains("đã công chiếu")
        || t.contains("estrenado")
        || t.contains("estreou")
        || t.contains("премьера состоялась")
        || t.contains("прем'єра відбулася")
        || t.contains("プレミア公開済み")
        || t.contains("已首播")
        || t.contains("首播时间")
        || t.contains("首播時間")
    {
        return false;
    }
    t.contains("premiere")
        || t.contains("premiering")
        || t.contains("công chiếu")
        || t.contains("première")
        || t.contains("estrena")
        || t.contains("estreia")
        || t.contains("премьера")
        || t.contains("прем'єра")
        || t.contains("プレミア")
        || t.contains("首播")
        || t.contains("prömiyer")
        || t.contains("premyera")
        || t.contains("العرض الأول")
}

/// Returns true when a view-count snippet indicates viewers waiting for an upcoming event.
fn is_waiting_label(text: &str) -> bool {
    let l = text.to_lowercase();
    l.contains("waiting")
        || l.contains("đang chờ")
        || l.contains("ожида")
        || l.contains("очіку")
        || l.contains("күтуде")
        || l.contains("gözləyir")
        || l.contains("待機")
        || l.contains("等候")
        || l.contains("等待")
        || l.contains("aguardando")
        || l.contains("esperando")
        || l.contains("en attente")
        || l.contains("wartet")
        || l.contains("warten")
        || l.contains("bekliyor")
        || l.contains("oczekuj")
        || l.contains("انتظار")
}

/// Language-independent upcoming markers inside a video renderer / tile / lockup:
/// upcomingEventData, an UPCOMING time-status overlay, or an UPCOMING thumbnail badge style.
fn has_upcoming_marker(v: &Value) -> bool {
    if v.get("upcomingEventData").is_some() {
        return true;
    }
    let mut overlays = Vec::new();
    find_all(v, "thumbnailOverlayTimeStatusRenderer", &mut overlays);
    if overlays.iter().any(|o| o.get("style").and_then(Value::as_str) == Some("UPCOMING")) {
        return true;
    }
    let mut badges = Vec::new();
    find_all(v, "thumbnailBadgeViewModel", &mut badges);
    badges.iter().any(|b| {
        b.get("badgeStyle")
            .and_then(Value::as_str)
            .is_some_and(|s| s.contains("UPCOMING"))
    })
}

/// A thumbnail badge drawn as YouTube's red LIVE badge (by style or icon, in any language).
fn badge_is_live(b: &Value) -> bool {
    let style = b.get("badgeStyle").and_then(Value::as_str).unwrap_or("");
    if style.contains("LIVE") {
        return true;
    }
    let mut names = Vec::new();
    find_all(b, "imageName", &mut names);
    names.iter().filter_map(|n| n.as_str()).any(|n| n.eq_ignore_ascii_case("LIVE") || n.eq_ignore_ascii_case("LIVE_STREAM"))
}

/// Language-independent live markers inside a video renderer / tile / lockup thumbnail:
/// the time-status overlay styled LIVE, a LIVE_NOW metadata badge, or a LIVE thumbnail badge.
fn has_live_marker(v: &Value) -> bool {
    let mut overlays = Vec::new();
    find_all(v, "thumbnailOverlayTimeStatusRenderer", &mut overlays);
    if overlays.iter().any(|o| o.get("style").and_then(Value::as_str) == Some("LIVE")) {
        return true;
    }
    let mut badges = Vec::new();
    find_all(v, "metadataBadgeRenderer", &mut badges);
    if badges.iter().any(|b| b.get("style").and_then(Value::as_str).is_some_and(|s| s.contains("LIVE_NOW"))) {
        return true;
    }
    let mut thumb_badges = Vec::new();
    find_all(v, "thumbnailBadgeViewModel", &mut thumb_badges);
    thumb_badges.into_iter().any(badge_is_live)
}

/// Whether a channel is live right now, and with which video: (video id, title).
/// One request to the channel's Live tab. Checks the page header's avatar (YouTube rings
/// it while the channel streams) and the tab's items, without relying on badge text.
#[allow(dead_code)]
pub fn channel_live_now(channel_id: &str) -> Result<Option<(String, String)>> {
    let r = browse(channel_id, Some(crate::feed::LIVE_TAB))?;
    let mut header_live_id: Option<String> = None;
    let mut header_live = false;
    if let Some(header) = r.get("header") {
        let mut avatars = Vec::new();
        find_all(header, "decoratedAvatarViewModel", &mut avatars);
        for a in avatars {
            if a.get("liveData").and_then(Value::as_object).is_some_and(|o| !o.is_empty()) {
                header_live = true;
                header_live_id = find(a, "watchEndpoint")
                    .and_then(|w| w.get("videoId"))
                    .and_then(Value::as_str)
                    .filter(|id| is_video_id(id))
                    .map(str::to_string);
                break;
            }
        }
    }
    let page = collect_items(&r);
    let live_item = page.items.iter().find_map(|i| match i {
        Item::Video(v) if v.is_live && !v.is_upcoming => Some(v),
        _ => None,
    });
    if let Some(v) = live_item {
        let mut title = v.title.clone();
        crate::api::json::one_line(&mut title);
        return Ok(Some((v.id.clone(), title)));
    }
    if header_live {
        let id = header_live_id.unwrap_or_default();
        let title = page
            .items
            .iter()
            .find_map(|i| match i {
                Item::Video(v) if !id.is_empty() && v.id == id => Some(v.title.clone()),
                _ => None,
            })
            .unwrap_or_default();
        return Ok(Some((id, title)));
    }
    Ok(None)
}

pub fn default_thumb(id: &str) -> String {
    format!("https://i.ytimg.com/vi/{id}/hqdefault.jpg")
}

fn parse_reel_item(r: &Value) -> Option<VideoItem> {
    let id = r.get("videoId")?.as_str()?.to_string();
    Some(VideoItem {
        title: opt_text(r.get("headline")).unwrap_or_default(),
        thumbnail: format!("https://i.ytimg.com/vi/{id}/oar2.jpg"),
        views_text: opt_text(r.get("viewCountText")),
        id,
        is_short: true,
        ..Default::default()
    })
}

fn parse_shorts_lockup(r: &Value) -> Option<VideoItem> {
    let id = r
        .pointer("/onTap/innertubeCommand/reelWatchEndpoint/videoId")
        .and_then(Value::as_str)
        .map(str::to_string)
        .or_else(|| {
            r.get("entityId")
                .and_then(Value::as_str)
                .map(|e| e.trim_start_matches("shorts-shelf-item-").to_string())
        })?;
    let title = r
        .pointer("/overlayMetadata/primaryText/content")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let views = s(r, "/overlayMetadata/secondaryText/content");
    Some(VideoItem {
        thumbnail: r
            .pointer("/thumbnail")
            .and_then(best_thumb)
            .unwrap_or_else(|| format!("https://i.ytimg.com/vi/{id}/oar2.jpg")),
        id,
        title,
        views_text: views,
        is_short: true,
        ..Default::default()
    })
}

fn parse_lockup(l: &Value) -> Option<Item> {
    if is_ad(l) {
        return None;
    }
    let id = l.get("contentId")?.as_str()?.to_string();
    let ctype = l.get("contentType").and_then(Value::as_str).unwrap_or("");
    let meta = l.pointer("/metadata/lockupMetadataViewModel")?;
    let title = meta.pointer("/title/content").and_then(Value::as_str).unwrap_or("").to_string();
    let thumb_vm = l
        .pointer("/contentImage/thumbnailViewModel")
        .or_else(|| l.pointer("/contentImage/collectionThumbnailViewModel/primaryThumbnail/thumbnailViewModel"));
    let images = thumb_vm.and_then(|t| t.get("image"));
    let thumbnail = images.and_then(best_thumb);
    // badges (duration / LIVE / "N videos")
    let mut badge_texts = Vec::new();
    // language-independent: the badge style / icon, not its text ("LIVE", "TRỰC TIẾP", "EN VIVO"…)
    let mut badge_live = false;
    if let Some(t) = thumb_vm {
        let mut found = Vec::new();
        find_all(t, "thumbnailBadgeViewModel", &mut found);
        for b in found {
            if badge_is_live(b) {
                badge_live = true;
            }
            if let Some(tx) = b.get("text").and_then(Value::as_str) {
                badge_texts.push(tx.to_string());
            }
        }
        if has_live_marker(t) {
            badge_live = true;
        }
    }
    // metadata rows
    let mut channel_name = None;
    let mut channel_id = None;
    let mut views = None;
    let mut published = None;
    let mut others = Vec::new();
    let mut row_count = 0usize;
    if let Some(rows) = meta
        .pointer("/metadata/contentMetadataViewModel/metadataRows")
        .and_then(Value::as_array)
    {
        row_count = rows.len();
        for row in rows {
            for part in row.get("metadataParts").and_then(Value::as_array).into_iter().flatten() {
                let Some(tx) = part.pointer("/text/content").and_then(Value::as_str) else { continue };
                let tx = tx.trim().to_string();
                if tx.is_empty() {
                    continue;
                }
                let browse = find(part, "browseEndpoint")
                    .and_then(|b| b.get("browseId"))
                    .and_then(Value::as_str);
                let low = tx.to_lowercase();
                if let Some(b) = browse.filter(|b| b.starts_with("UC")) {
                    channel_name = Some(tx);
                    channel_id = Some(b.to_string());
                } else if is_views_label(&tx) {
                    views = Some(tx);
                } else if low.contains("ago")
                    || low.contains("streamed")
                    || low.contains("premiere")
                    || low.contains("scheduled")
                    || is_upcoming_label(&tx)
                    || parse_relative_time(&tx).is_some()
                {
                    published = Some(tx);
                } else {
                    others.push(tx);
                }
            }
        }
    }
    if channel_id.is_none() {
        channel_id = meta
            .pointer("/image/decoratedAvatarViewModel/rendererContext/commandContext/onTap/innertubeCommand/browseEndpoint/browseId")
            .and_then(Value::as_str)
            .map(str::to_string);
    }
    let channel_avatars = meta
        .get("image")
        .map(extract_avatar_stack)
        .unwrap_or_default();
    let avatar = meta
        .pointer("/image/decoratedAvatarViewModel/avatar/avatarViewModel/image")
        .and_then(small_thumb)
        .or_else(|| channel_avatars.first().cloned());
    if channel_id.is_none() {
        // TV lockups keep the channel link in the long-press menu
        let mut eps = Vec::new();
        find_all(l, "browseEndpoint", &mut eps);
        channel_id = eps
            .iter()
            .filter_map(|b| b.get("browseId").and_then(Value::as_str))
            .find(|b| b.starts_with("UC"))
            .map(str::to_string);
    }
    let published = published.or_else(|| others.iter().find(|o| parse_relative_time(o).is_some()).cloned());
    if views.is_none() {
        // Prefer pure compact counts ("1.2M", "1B") before falling back to a digit-containing part.
        views = others
            .iter()
            .filter(|o| Some(*o) != published.as_ref() && Some(*o) != channel_name.as_ref())
            .find(|o| is_compact_number(o))
            .cloned();
    }
    if channel_name.is_none() {
        // On a channel's own Videos tab, metadataRows has only 1 row ([views, published]) and no
        // channel name; avoid mistaking a numeric view-count string in an unlisted locale for the channel.
        let single_row_meta = row_count <= 1 && (published.is_some() || views.is_some());
        channel_name = others
            .iter()
            .find(|o| {
                Some(*o) != published.as_ref()
                    && Some(*o) != views.as_ref()
                    && !is_views_label(o)
                    && !is_compact_number(o)
                    && !(single_row_meta && views.is_none() && o.chars().any(|c| c.is_numeric()))
            })
            .cloned();
    }
    match ctype {
        "LOCKUP_CONTENT_TYPE_VIDEO" | "LOCKUP_CONTENT_TYPE_MUSIC" | "LOCKUP_CONTENT_TYPE_SHORT" => {
            let is_short = ctype == "LOCKUP_CONTENT_TYPE_SHORT";
            let meta_upcoming = published.as_deref().and_then(parse_relative_time).is_none()
                && (published.as_deref().is_some_and(|p| {
                    let l = p.to_lowercase();
                    let is_past = l.contains("premiered")
                        || l.contains("đã công chiếu")
                        || l.contains("ago")
                        || l.contains("trước")
                        || l.contains("streamed");
                    !is_past
                        && (is_upcoming_label(p)
                            || l.contains("scheduled")
                            || l.contains("premieres")
                            || l.contains("sắp công chiếu")
                            || l.contains("đã lên lịch")
                            || l.contains("sắp diễn ra"))
                }) || views.as_deref().is_some_and(is_waiting_label)
                    || others.iter().any(|o| is_upcoming_label(o)));
            let hard_upcoming = has_upcoming_marker(l);
            let duration_text = badge_texts.iter().find(|b| parse_duration(b).is_some()).cloned();
            let duration_secs = duration_text.as_deref().and_then(parse_duration);
            let is_live = !hard_upcoming && (badge_live || badge_texts.iter().any(|b| is_live_label(b)));
            let is_upcoming = hard_upcoming
                || (!is_live && (badge_texts.iter().any(|b| is_upcoming_label(b)) || meta_upcoming));
            let is_premiere = (is_upcoming || is_live)
                && (badge_texts.iter().any(|b| is_premiere_label(b))
                    || published.as_deref().is_some_and(is_premiere_label)
                    || others.iter().any(|o| is_premiere_label(o))
                    || (is_upcoming && duration_secs.is_some_and(|secs| secs > 0)));
            let views = views.or_else(|| {
                // compact form "1B" with PLAY_ARROW icon, or another language: no "views" word;
                // pick the numeric-ish part that isn't the date or the channel
                others
                    .iter()
                    .filter(|o| Some(*o) != published.as_ref() && Some(*o) != channel_name.as_ref())
                    .find(|o| o.chars().any(|c| c.is_numeric()))
                    .cloned()
            });
            let views = views.map(|v| {
                if is_compact_number(&v) {
                    format!("{v} {}", crate::i18n::t("views"))
                } else {
                    v
                }
            });
            Some(Item::Video(VideoItem {
                thumbnail: thumbnail.unwrap_or_else(|| default_thumb(&id)),
                compact_thumbnail: images.and_then(compact_thumb),
                duration_secs,
                duration_text,
                published_ts: if is_upcoming {
                    find(l, "upcomingEventData")
                        .and_then(|u| u.get("startTime"))
                        .and_then(|v| v.as_str().and_then(|s| s.parse::<i64>().ok()).or_else(|| v.as_i64()))
                } else {
                    None
                }
                .or_else(|| published.as_deref().and_then(parse_relative_time)),
                published_text: published,
                views_text: views,
                channel_name: channel_name.unwrap_or_default(),
                channel_id,
                channel_avatar: avatar,
                channel_avatars,
                title,
                id,
                is_live,
                is_upcoming,
                is_short,
                is_premiere,
                is_members_only: crate::api::json::is_members_only(l),
                ..Default::default()
            }))
        }
        "LOCKUP_CONTENT_TYPE_PLAYLIST" | "LOCKUP_CONTENT_TYPE_PODCAST" | "LOCKUP_CONTENT_TYPE_ALBUM" | "LOCKUP_CONTENT_TYPE_COURSE" | "LOCKUP_CONTENT_TYPE_SHOW" => {
            let first_video_id = find(l, "watchEndpoint")
                .and_then(|w| w.get("videoId"))
                .and_then(Value::as_str)
                .map(str::to_string);
            Some(Item::Playlist(PlaylistItem {
                id,
                title,
                thumbnail,
                channel_name,
                channel_id,
                video_count_text: badge_texts.first().cloned(),
                first_video_id,
            }))
        }
        "LOCKUP_CONTENT_TYPE_CHANNEL" => Some(Item::Channel(ChannelItem {
            id,
            name: title,
            avatar: thumbnail,
            ..Default::default()
        })),
        _ => None,
    }
}

fn parse_channel_renderer(r: &Value) -> Option<ChannelItem> {
    let id = r.get("channelId")?.as_str()?.to_string();
    // In search results "subscriberCountText" often holds the handle and "videoCountText" holds subscribers.
    let a = opt_text(r.get("subscriberCountText"));
    let b = opt_text(r.get("videoCountText"));
    let (handle, subs) = match (&a, &b) {
        (Some(x), y) if x.starts_with('@') => (Some(x.clone()), y.clone()),
        _ => (None, a.clone()),
    };
    Some(ChannelItem {
        id,
        name: opt_text(r.get("title")).unwrap_or_default(),
        avatar: r.get("thumbnail").and_then(best_thumb),
        avatars: Vec::new(),
        handle,
        subscribers_text: subs,
        video_count_text: if a.as_deref().map(|x| x.starts_with('@')).unwrap_or(false) { None } else { b },
        description: opt_text(r.get("descriptionSnippet")),
    })
}

fn parse_playlist_renderer(r: &Value) -> Option<PlaylistItem> {
    let id = r.get("playlistId").and_then(Value::as_str).or_else(|| {
        r.pointer("/navigationEndpoint/browseEndpoint/browseId")?
            .as_str()?
            .strip_prefix("VL")
            .filter(|id| !id.is_empty())
    })?.to_string();
    let thumbnail = r
        .pointer("/thumbnails/0")
        .and_then(best_thumb)
        .or_else(|| r.get("thumbnail").and_then(best_thumb))
        .or_else(|| r.pointer("/thumbnailRenderer/playlistVideoThumbnailRenderer/thumbnail").and_then(best_thumb))
        .or_else(|| r.pointer("/thumbnailRenderer/showCustomThumbnailRenderer/thumbnail").and_then(best_thumb));
    let owner = r.get("longBylineText").or_else(|| r.get("shortBylineText"));
    Some(PlaylistItem {
        id,
        title: opt_text(r.get("title")).unwrap_or_default(),
        thumbnail,
        channel_name: owner.map(text),
        channel_id: owner
            .and_then(|o| o.pointer("/runs/0/navigationEndpoint/browseEndpoint/browseId"))
            .and_then(Value::as_str)
            .map(str::to_string),
        video_count_text: opt_text(r.get("videoCountText"))
            .or_else(|| opt_text(r.get("videoCountShortText")))
            .or_else(|| opt_text(find(r.get("thumbnailOverlays")?, "thumbnailOverlayBottomPanelRenderer")?.get("text")))
            .or_else(|| r.get("videoCount").and_then(Value::as_str).map(|c| format!("{c} videos"))),
        first_video_id: r
            .pointer("/navigationEndpoint/watchEndpoint/videoId")
            .and_then(Value::as_str)
            .map(str::to_string),
    })
}

// ───────────────────────── search ─────────────────────────

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SearchFilter {
    /// 0 relevance, 1 rating, 2 upload date, 3 view count
    pub sort: u8,
    /// 0 any, 1 hour, 2 today, 3 week, 4 month, 5 year
    pub date: u8,
    /// 0 any, 1 video, 2 channel, 3 playlist, 4 movie
    pub kind: u8,
    /// 0 any, 1 short (<4m), 2 long (>20m), 3 medium (4–20m)
    pub duration: u8,
    pub hd: bool,
    pub subtitles: bool,
    pub creative_commons: bool,
    pub live: bool,
    pub four_k: bool,
    pub hdr: bool,
}

impl SearchFilter {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }

    /// Encodes the protobuf `sp` parameter.
    pub fn encode(&self) -> Option<String> {
        if self.is_default() {
            return None;
        }
        fn varint(out: &mut Vec<u8>, mut v: u64) {
            loop {
                let b = (v & 0x7f) as u8;
                v >>= 7;
                if v == 0 {
                    out.push(b);
                    break;
                }
                out.push(b | 0x80);
            }
        }
        fn field(out: &mut Vec<u8>, num: u64, v: u64) {
            varint(out, num << 3);
            varint(out, v);
        }
        let mut filters = Vec::new();
        if self.date > 0 { field(&mut filters, 1, self.date as u64); }
        if self.kind > 0 { field(&mut filters, 2, self.kind as u64); }
        if self.duration > 0 { field(&mut filters, 3, self.duration as u64); }
        if self.hd { field(&mut filters, 4, 1); }
        if self.subtitles { field(&mut filters, 5, 1); }
        if self.creative_commons { field(&mut filters, 6, 1); }
        if self.live { field(&mut filters, 8, 1); }
        if self.four_k { field(&mut filters, 14, 1); }
        if self.hdr { field(&mut filters, 25, 1); }
        let mut out = Vec::new();
        if self.sort > 0 { field(&mut out, 1, self.sort as u64); }
        if !filters.is_empty() {
            varint(&mut out, (2 << 3) | 2);
            varint(&mut out, filters.len() as u64);
            out.extend(filters);
        }
        use base64::Engine;
        Some(base64::engine::general_purpose::STANDARD.encode(out))
    }
}

pub fn search(query: &str, filter: &SearchFilter) -> Result<Page> {
    let mut body = json!({ "query": query });
    if let Some(p) = filter.encode() {
        body["params"] = json!(p);
    }
    let r = call("search", body)?;
    Ok(collect_items(&r))
}

pub fn search_continue(token: &str) -> Result<Page> {
    let r = call("search", json!({ "continuation": token }))?;
    Ok(search_continuation_page(&r))
}

fn search_continuation_page(response: &Value) -> Page {
    let mut page = collect_items(response);
    if let Some(commands) = response.get("onResponseReceivedCommands").and_then(Value::as_array) {
        for items in commands
            .iter()
            .filter_map(|command| command.pointer("/appendContinuationItemsAction/continuationItems"))
        {
            walk_items(items, &mut page, &mut |_, _| {});
        }
    }
    page
}

/// The Shorts player's own feed: a fresh, varied sequence each time.
/// `token` is `None` for the first page, then the returned continuation.
/// Items only carry ids; titles and channels come from `watch_next` when played.
/// The Shorts feed. With the browser sign-in it is the account's own Shorts
/// recommendations; otherwise it starts from `seed` (a Short from the local
/// history) so YouTube follows on from what was watched, or from nothing.
pub fn shorts_feed(token: Option<&str>, seed: Option<&str>) -> Result<(Vec<VideoItem>, Option<String>)> {
    let personal = crate::api::web::connected();
    let call = |ep: &str, body: Value| if personal { crate::api::web::web_call(ep, body) } else { call(ep, body) };
    let mut ids: Vec<String> = Vec::new();
    let seq = match token {
        Some(t) => t.to_string(),
        // a sequence that follows on from a Short: protobuf { 1: video id }
        None if seed.is_some() && !personal => {
            use base64::Engine;
            let id = seed.unwrap_or_default();
            let mut pb = vec![0x0a, id.len() as u8];
            pb.extend(id.as_bytes());
            base64::engine::general_purpose::URL_SAFE.encode(&pb)
        }
        None => {
            let body = json!({ "params": "CA8%3D", "disablePlayerResponse": true, "inputType": "REEL_WATCH_INPUT_TYPE_SEEDLESS" });
            let r = call("reel/reel_item_watch", body)?;
            let token = r.get("sequenceContinuation").and_then(Value::as_str).ok_or_else(|| anyhow!("no shorts sequence"))?.to_owned();
            if let Some(id) = r.pointer("/replacementEndpoint/reelWatchEndpoint/videoId").and_then(Value::as_str).filter(|id| !id.is_empty()) {
                // The seed is already playable. The page can request the sequence after showing it.
                let first = VideoItem { id: id.to_owned(), thumbnail: default_thumb(id), is_short: true, ..Default::default() };
                return Ok((vec![first], Some(token)));
            }
            token
        }
    };
    let s = call("reel/reel_watch_sequence", json!({ "sequenceParams": seq }))?;
    for e in s.get("entries").and_then(Value::as_array).into_iter().flatten() {
        if let Some(id) = e.pointer("/command/reelWatchEndpoint/videoId").and_then(Value::as_str)
            && !ids.iter().any(|x| x == id) {
                ids.push(id.to_string());
            }
    }
    let cont = s.pointer("/continuationEndpoint/continuationCommand/token").and_then(Value::as_str).map(str::to_string);
    let items = ids
        .into_iter()
        .map(|id| VideoItem { thumbnail: default_thumb(&id), id, is_short: true, ..Default::default() })
        .collect();
    Ok((items, cont))
}

pub fn suggestions(query: &str) -> Result<Vec<String>> {
    let (hl, gl) = region();
    let q = http::urlencode(query);
    // the endpoint youtube.com itself uses; answers with JSONP
    let yt = http::get_text(&format!(
        "https://suggestqueries-clients6.youtube.com/complete/search?client=youtube&ds=yt&hl={hl}&gl={gl}&q={q}"
    ))
    .ok()
    .and_then(|t| parse_suggestions_jsonp(&t));
    if let Some(v) = yt.filter(|v| !v.is_empty()) {
        return Ok(v);
    }
    let v = http::get_json(&format!("https://suggestqueries.google.com/complete/search?client=firefox&ds=yt&hl={hl}&gl={gl}&q={q}"))?;
    Ok(v.get(1)
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect())
        .unwrap_or_default())
}

/// `window.google.ac.h(["q",[["sugg",0,[..]],..],{..}])` -> the suggestion strings.
fn parse_suggestions_jsonp(t: &str) -> Option<Vec<String>> {
    let start = t.find('(')? + 1;
    let end = t.rfind(')')?;
    let v: Value = serde_json::from_str(t.get(start..end)?).ok()?;
    Some(
        v.get(1)?
            .as_array()?
            .iter()
            .filter_map(|e| e.get(0).and_then(Value::as_str).or_else(|| e.as_str()).map(str::to_string))
            .collect(),
    )
}

#[cfg(test)]
mod suggest_tests {
    #[test]
    fn jsonp() {
        let t = r#"window.google.ac.h(["lofi",[["lofi",0,[512]],["lofi girl",0,[512,433]]],{"k":1}])"#;
        assert_eq!(super::parse_suggestions_jsonp(t).unwrap(), vec!["lofi", "lofi girl"]);
    }

    #[test]
    #[ignore]
    fn live() {
        let v = super::suggestions("lofi").unwrap();
        assert!(!v.is_empty(), "{v:?}");
    }
}

// ───────────────────────── browse ─────────────────────────

pub fn browse(browse_id: &str, params: Option<&str>) -> Result<Value> {
    let mut body = json!({ "browseId": browse_id });
    if let Some(p) = params {
        body["params"] = json!(p);
    }
    call("browse", body)
}

pub fn browse_continue(token: &str) -> Result<Page> {
    let r = call("browse", json!({ "continuation": token }))?;
    Ok(collect_items(&r))
}

/// Resolves a YouTube URL (/@handle, /c/name, /channel/UC.., /playlist?list=, /watch?v=) via the API.
pub fn resolve_url(url: &str) -> Result<ResolvedUrl> {
    let r = call("navigation/resolve_url", json!({ "url": url }))?;
    let ep = r.get("endpoint").ok_or_else(|| anyhow!("unresolvable url"))?;
    if let Some(id) = ep.pointer("/browseEndpoint/browseId").and_then(Value::as_str) {
        if let Some(pl) = id.strip_prefix("VL") {
            return Ok(ResolvedUrl::Playlist(pl.to_string()));
        }
        return Ok(ResolvedUrl::Channel(id.to_string()));
    }
    if let Some(id) = ep.pointer("/watchEndpoint/videoId").and_then(Value::as_str) {
        return Ok(ResolvedUrl::Video(id.to_string()));
    }
    Err(anyhow!("unsupported url"))
}

#[derive(Clone, Debug, PartialEq)]
pub enum ResolvedUrl {
    Video(String),
    Channel(String),
    Playlist(String),
}

fn is_video_id(id: &str) -> bool {
    id.len() == 11 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn is_browse_id(id: &str) -> bool {
    (2..=64).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// Fast local parse of common URL shapes before falling back to resolve_url.
pub fn parse_youtube_url(input: &str) -> Option<ResolvedUrl> {
    let s = input.trim();
    if !s.contains("youtu") {
        return None;
    }
    let get_param = |name: &str| -> Option<String> {
        let q = s.split_once('?')?.1;
        q.split('&').find_map(|kv| {
            let (k, v) = kv.split_once('=')?;
            (k == name).then(|| v.split('#').next().unwrap_or(v).to_string())
        })
    };
    if let Some(rest) = s.split("youtu.be/").nth(1) {
        let id: String = rest.chars().take(11).collect();
        if is_video_id(&id) {
            return Some(ResolvedUrl::Video(id));
        }
    }
    for marker in ["/shorts/", "/live/", "/embed/"] {
        if let Some(rest) = s.split(marker).nth(1) {
            let id: String = rest.chars().take(11).collect();
            if is_video_id(&id) {
                return Some(ResolvedUrl::Video(id));
            }
        }
    }
    if let Some(v) = get_param("v").filter(|v| is_video_id(v)) {
        return Some(ResolvedUrl::Video(v));
    }
    // links can come from any web page (streamtube: links), so only take IDs
    // made of the characters YouTube uses
    if let Some(l) = get_param("list").filter(|l| is_browse_id(l)) {
        return Some(ResolvedUrl::Playlist(l));
    }
    if let Some(rest) = s.split("/channel/").nth(1) {
        let id: String = rest.chars().take_while(|c| *c != '/' && *c != '?' && *c != '#').collect();
        if id.starts_with("UC") && is_browse_id(&id) {
            return Some(ResolvedUrl::Channel(id));
        }
    }
    None
}

pub fn channel(channel_id: &str, tab_params: Option<&str>) -> Result<ChannelPage> {
    let r = browse(channel_id, tab_params)?;
    let mut info = ChannelItem { id: channel_id.to_string(), ..Default::default() };
    if let Some(md) = r.pointer("/metadata/channelMetadataRenderer") {
        info.name = s(md, "/title").unwrap_or_default();
        crate::api::json::one_line(&mut info.name);
        info.description = s(md, "/description");
        info.avatar = md.get("avatar").and_then(best_thumb);
        if let Some(ext) = s(md, "/externalId") {
            info.id = ext;
        }
        info.handle = s(md, "/vanityChannelUrl").and_then(|u| u.rsplit('/').next().map(str::to_string));
    }
    let mut banner = None;
    if let Some(ph) = r.pointer("/header/pageHeaderRenderer/content/pageHeaderViewModel") {
        if info.name.is_empty() {
            info.name = s(ph, "/title/dynamicTextViewModel/text/content").unwrap_or_default();
        }
        if info.avatar.is_none() {
            info.avatar = ph
                .pointer("/image/decoratedAvatarViewModel/avatar/avatarViewModel/image")
                .and_then(best_thumb);
        }
        banner = ph.pointer("/banner/imageBannerViewModel/image").and_then(best_thumb);
        if let Some(rows) = ph.pointer("/metadata/contentMetadataViewModel/metadataRows").and_then(Value::as_array) {
            let mut numeric_parts: Vec<String> = Vec::new();
            for row in rows {
                for part in row.get("metadataParts").and_then(Value::as_array).into_iter().flatten() {
                    if let Some(t) = part.pointer("/text/content").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) {
                        if t.starts_with('@') {
                            info.handle = Some(t.to_string());
                        } else if is_subscribers_label(t) {
                            info.subscribers_text = Some(t.to_string());
                        } else if is_video_count_label(t) {
                            info.video_count_text = Some(t.to_string());
                        } else if t.chars().any(|c| c.is_numeric()) {
                            numeric_parts.push(t.to_string());
                        }
                    }
                }
            }
            // Positional fallback for any unlisted YouTube language: [subscribers, videos]
            let mut rest = numeric_parts.into_iter();
            if info.subscribers_text.is_none() {
                info.subscribers_text = rest.next();
            }
            if info.video_count_text.is_none() {
                info.video_count_text = rest.next();
            }
        }
    } else if let Some(c4) = r.pointer("/header/c4TabbedHeaderRenderer") {
        banner = c4.get("banner").and_then(best_thumb);
        info.subscribers_text = opt_text(c4.get("subscriberCountText"));
    }
    let mut tabs = Vec::new();
    let mut page = Page::default();
    let mut sort_chips = Vec::new();
    let mut selected_kind: Option<String> = None;
    if let Some(arr) = r.pointer("/contents/twoColumnBrowseResultsRenderer/tabs").and_then(Value::as_array) {
        for t in arr {
            let tr = t.get("tabRenderer").or_else(|| t.get("expandableTabRenderer"));
            let Some(tr) = tr else { continue };
            let title = s(tr, "/title").unwrap_or_default();
            let selected = tr.get("selected").and_then(Value::as_bool).unwrap_or(false);
            let params = s(tr, "/endpoint/browseEndpoint/params");
            let kind = tab_kind(tr, &title);
            if selected
                && let Some(content) = tr.get("content") {
                    page = collect_items(content);
                    sort_chips = parse_sort_chips(content);
                    selected_kind = Some(kind.clone());
                }
            if !title.is_empty() {
                tabs.push(ChannelTab { title, kind, params, selected });
            }
        }
    }
    // Fill channel info on videos that lack it, and normalize premiere/live kind from the selected tab.
    for it in page.items.iter_mut() {
        if let Item::Video(v) = it {
            if v.channel_name.is_empty() {
                v.channel_name = info.name.clone();
            }
            if v.channel_id.is_none() {
                v.channel_id = Some(info.id.clone());
            }
            if v.channel_avatar.is_none() {
                v.channel_avatar = info.avatar.clone();
            }
            match selected_kind.as_deref() {
                Some("streams" | "live") if v.is_upcoming => {
                    v.is_premiere = false;
                }
                Some("videos") if v.is_upcoming || v.is_live => {
                    v.is_premiere = true;
                }
                _ => {}
            }
            if v.is_upcoming {
                if crate::api::streams::is_confirmed_not_upcoming(&v.id) {
                    v.is_upcoming = false;
                } else if v.published_ts.is_none() {
                    v.published_ts = crate::api::streams::upcoming_slate(&v.id).and_then(|s| s.start_time);
                }
            }
        }
    }
    Ok(ChannelPage { info, banner, tabs, page, sort_chips })
}

/// The Latest / Popular / Oldest chips over a channel's videos, live or Shorts grid.
fn parse_sort_chips(content: &Value) -> Vec<SortChip> {
    let mut out = Vec::new();
    let mut chips = Vec::new();
    find_all(content, "chipViewModel", &mut chips);
    for c in chips {
        let title = s(c, "/text").unwrap_or_default();
        let mut tokens = Vec::new();
        if let Some(cmd) = c.get("tapCommand") {
            find_all(cmd, "token", &mut tokens);
        }
        if let (false, Some(token)) = (title.is_empty(), tokens.iter().find_map(|t| t.as_str())) {
            out.push(SortChip { title, token: token.to_string(), selected: c.get("selected").and_then(Value::as_bool).unwrap_or(false) });
        }
    }
    if out.is_empty() {
        // the older form
        let mut chips = Vec::new();
        find_all(content, "chipCloudChipRenderer", &mut chips);
        for c in chips {
            let title = opt_text(c.get("text")).unwrap_or_default();
            let token = c.pointer("/navigationEndpoint/continuationCommand/token").and_then(Value::as_str);
            if let (false, Some(token)) = (title.is_empty(), token) {
                out.push(SortChip { title, token: token.to_string(), selected: c.get("isSelected").and_then(Value::as_bool).unwrap_or(false) });
            }
        }
    }
    out
}

/// A channel tab's kind from its URL ("/@name/videos" -> "videos"). Titles follow
/// the content language ("Videolar", "Видео"), so they can't tell tabs apart.
fn tab_kind(tab: &Value, title: &str) -> String {
    s(tab, "/endpoint/commandMetadata/webCommandMetadata/url")
        .and_then(|u| u.split('?').next().and_then(|p| p.rsplit('/').next()).map(str::to_ascii_lowercase))
        .filter(|k| !k.is_empty() && !k.starts_with('@') && !k.starts_with("uc"))
        .unwrap_or_else(|| match title {
            "Home" => "featured".into(),
            "Live" => "streams".into(),
            other => other.to_ascii_lowercase(),
        })
}

/// Extracts the selected tab's kind and content from a channel browse response.
fn selected_tab(r: &Value) -> Option<(String, &Value)> {
    let arr = r.pointer("/contents/twoColumnBrowseResultsRenderer/tabs")?.as_array()?;
    let tr = arr
        .iter()
        .filter_map(|t| t.get("tabRenderer").or_else(|| t.get("expandableTabRenderer")))
        .find(|tr| tr.get("selected").and_then(Value::as_bool).unwrap_or(false))?;
    let title = s(tr, "/title").unwrap_or_default();
    let content = tr.get("content")?;
    Some((tab_kind(tr, &title), content))
}

/// Fetches the current live viewer count text (e.g. "1,234 watching now") for an active stream.
pub fn live_viewer_count(video_id: &str) -> Option<String> {
    let r = ai_probe_next(video_id).ok()?;
    let mut primaries = Vec::new();
    find_all(&r, "videoPrimaryInfoRenderer", &mut primaries);
    let p = primaries.first()?;
    opt_text(p.pointer("/viewCount/videoViewCountRenderer/viewCount"))
        .or_else(|| opt_text(p.pointer("/viewCount/videoViewCountRenderer/shortViewCount")))
        .filter(|s| !s.trim().is_empty())
}

/// Checks a channel's Live tab (for active livestreams & scheduled streams) and
/// Videos tab (for active premieres & upcoming premieres) so all live and upcoming
/// broadcasts are detected and merged into `(live, upcoming)`.
pub fn channel_live_and_upcoming(channel_id: &str) -> Result<(Vec<VideoItem>, Vec<VideoItem>)> {
    let r_live = browse(channel_id, Some(crate::feed::LIVE_TAB))?;
    let now = crate::api::json::now();
    let mut live = Vec::new();
    let mut upcoming = Vec::new();
    let mut seen_live = std::collections::HashSet::new();
    let mut seen_upcoming = std::collections::HashSet::new();
    // Only trust LIVE_TAB results when YouTube actually selected the Live/Streams tab;
    // channels without a Live tab fall back to the Home ("featured") tab.
    if let Some((kind, content)) = selected_tab(&r_live)
        && matches!(kind.as_str(), "streams" | "live")
    {
        let page_live = collect_items(content);
        for it in page_live.items {
            if let Item::Video(mut v) = it {
                if v.channel_id.as_deref().is_some_and(|cid| cid != channel_id) {
                    continue;
                }
                if v.is_live && !v.is_upcoming {
                    if seen_live.insert(v.id.clone()) {
                        crate::api::json::one_line(&mut v.title);
                        live.push(v);
                    }
                } else if v.is_upcoming && seen_upcoming.insert(v.id.clone()) {
                    v.is_premiere = false;
                    crate::feed::resolve_upcoming_start_time(&mut v);
                    if crate::feed::is_active_upcoming(&v, now) {
                        upcoming.push(v);
                    }
                }
            }
        }
    }
    // Premieres uploaded as regular videos live on the Videos tab, not the Live tab.
    if let Ok(r_videos) = browse(channel_id, Some(crate::feed::VIDEOS_TAB))
        && let Some((kind, content)) = selected_tab(&r_videos)
        && kind == "videos"
    {
        let page_videos = collect_items(content);
        for it in page_videos.items {
            if let Item::Video(mut v) = it {
                if v.channel_id.as_deref().is_some_and(|cid| cid != channel_id) {
                    continue;
                }
                if v.is_live && !v.is_upcoming {
                    if seen_live.insert(v.id.clone()) {
                        crate::api::json::one_line(&mut v.title);
                        v.is_premiere = true;
                        live.push(v);
                    }
                } else if v.is_upcoming && seen_upcoming.insert(v.id.clone()) {
                    v.is_premiere = true;
                    crate::feed::resolve_upcoming_start_time(&mut v);
                    if crate::feed::is_active_upcoming(&v, now) {
                        upcoming.push(v);
                    }
                }
            }
        }
    }
    Ok((live, upcoming))
}

/// Result of checking a channel's existence and latest uploads.
pub enum ChannelProbe {
    /// Channel exists and returned its videos (empty if it has never uploaded).
    Active(Vec<VideoItem>),
    /// Channel was deleted, terminated, or does not exist (with optional YouTube reason).
    Dead(Option<String>),
    /// Temporary network or server error; channel state is unknown.
    Error,
}

/// Checks whether a channel still exists and returns its latest videos tab items.
/// Detects terminated/deleted channels via YouTube's language-independent `alertRenderer`
/// `type == "ERROR"` or missing channel metadata/header/tabs.
pub fn probe_channel_videos(channel_id: &str, videos_tab: &str) -> ChannelProbe {
    let r = match browse(channel_id, Some(videos_tab)) {
        Ok(r) => r,
        Err(e) => {
            let msg = e.to_string();
            return if msg.contains("HTTP 404") || msg.contains("404 Not Found") {
                ChannelProbe::Dead(None)
            } else {
                ChannelProbe::Error
            };
        }
    };
    if let Some(alerts) = r.get("alerts").and_then(Value::as_array) {
        for alert in alerts {
            let ar = alert.get("alertRenderer").or_else(|| alert.get("alertWithButtonRenderer"));
            if let Some(ar) = ar
                && ar.get("type").and_then(Value::as_str) == Some("ERROR")
            {
                let reason = opt_text(ar.get("text"));
                return ChannelProbe::Dead(reason);
            }
        }
    }
    let has_meta = r.pointer("/metadata/channelMetadataRenderer").is_some();
    let has_header = r.pointer("/header/pageHeaderRenderer").is_some()
        || r.pointer("/header/c4TabbedHeaderRenderer").is_some();
    let has_tabs = r.pointer("/contents/twoColumnBrowseResultsRenderer/tabs").is_some();
    if !has_meta && !has_header && !has_tabs {
        return ChannelProbe::Dead(None);
    }
    let mut vids = Vec::new();
    if let Some(arr) = r.pointer("/contents/twoColumnBrowseResultsRenderer/tabs").and_then(Value::as_array) {
        for t in arr {
            let tr = t.get("tabRenderer").or_else(|| t.get("expandableTabRenderer"));
            let Some(tr) = tr else { continue };
            if tr.get("selected").and_then(Value::as_bool).unwrap_or(false)
                && let Some(content) = tr.get("content")
            {
                let page = collect_items(content);
                vids.extend(page.items.into_iter().filter_map(|it| match it {
                    Item::Video(v) => Some(v),
                    _ => None,
                }));
            }
        }
    }
    ChannelProbe::Active(vids)
}

/// Just a channel's avatar, for feeds whose items don't include one.
pub fn channel_avatar(channel_id: &str) -> Result<Option<String>> {
    let r = browse(channel_id, None)?;
    Ok(r
        .pointer("/metadata/channelMetadataRenderer/avatar")
        .and_then(small_thumb)
        .or_else(|| {
            r.pointer("/header/pageHeaderRenderer/content/pageHeaderViewModel/image/decoratedAvatarViewModel/avatar/avatarViewModel/image")
                .and_then(small_thumb)
        }))
}

/// Finds a channel by its exact display name: (channel id, avatar).
pub fn channel_by_name(name: &str) -> Result<Option<(String, Option<String>)>> {
    let page = search(name, &SearchFilter { kind: 2, ..Default::default() })?;
    let want = name.trim().to_lowercase();
    Ok(page.items.into_iter().find_map(|i| match i {
        Item::Channel(c) if c.name.trim().to_lowercase() == want => Some((c.id, c.avatar)),
        _ => None,
    }))
}

/// Searches within a channel.
pub fn channel_search(channel_id: &str, query: &str) -> Result<Page> {
    let r = call("browse", json!({ "browseId": channel_id, "params": "EgZzZWFyY2jyBgQKAloA", "query": query }))?;
    Ok(collect_items(&r))
}

pub fn playlist(playlist_id: &str) -> Result<PlaylistPage> {
    let r = browse(&format!("VL{playlist_id}"), None)?;
    let content = r.get("contents").cloned().unwrap_or(Value::Null);
    let page = collect_items(&content);
    let mut info = PlaylistItem { id: playlist_id.to_string(), ..Default::default() };
    if let Some(md) = r.pointer("/metadata/playlistMetadataRenderer") {
        info.title = s(md, "/title").unwrap_or_default();
    }
    let mut description = None;
    if let Some(h) = r.pointer("/header/pageHeaderRenderer") {
        if info.title.is_empty() {
            info.title = s(h, "/pageTitle").unwrap_or_default();
        }
        let mut parts = Vec::new();
        find_all(h, "metadataParts", &mut parts);
        for arr in parts.iter().filter_map(|p| p.as_array()) {
            for p in arr {
                if let Some(t) = p.pointer("/text/content").and_then(Value::as_str) {
                    if t.to_lowercase().contains("video") {
                        info.video_count_text = Some(t.to_string());
                    }
                    if let Some(b) = find(p, "browseEndpoint").and_then(|b| b.get("browseId")).and_then(Value::as_str)
                        && b.starts_with("UC") {
                            info.channel_id = Some(b.to_string());
                            info.channel_name = Some(t.trim_start_matches("by ").to_string());
                        }
                }
            }
        }
        description = find(h, "descriptionPreviewViewModel")
            .and_then(|d| d.pointer("/description/content"))
            .and_then(Value::as_str)
            .map(str::to_string);
    } else if let Some(h) = r.pointer("/header/playlistHeaderRenderer") {
        info.video_count_text = opt_text(h.get("numVideosText"));
        info.channel_name = opt_text(h.get("ownerText"));
        description = opt_text(h.get("descriptionText"));
    }
    let videos: Vec<VideoItem> = page.items.into_iter().filter_map(|i| match i {
        Item::Video(v) => Some(v),
        _ => None,
    }).collect();
    info.thumbnail = videos.first().map(|v| v.thumbnail.clone());
    info.first_video_id = videos.first().map(|v| v.id.clone());
    Ok(PlaylistPage { info, description, videos, continuation: page.continuation })
}

/// Upper bound on continuation requests for one playlist (~10,000 videos).
pub const MAX_PLAYLIST_PAGES: usize = 100;

/// Fetches one continuation page of a playlist and extracts its videos.
pub fn playlist_continue(token: &str, authed: bool) -> Result<(Vec<VideoItem>, Option<String>)> {
    let fetch = || if authed { super::auth::browse_continue(token) } else { browse_continue(token) };
    let page = fetch().or_else(|_| fetch())?;
    let videos = page
        .items
        .into_iter()
        .filter_map(|i| match i {
            Item::Video(v) => Some(v),
            _ => None,
        })
        .collect();
    Ok((videos, page.continuation))
}

/// Appends videos whose id is not already present in `target`, returning how many were added.
pub fn append_unique_videos(target: &mut Vec<VideoItem>, incoming: Vec<VideoItem>) -> usize {
    let mut seen: std::collections::HashSet<String> = target.iter().map(|v| v.id.clone()).collect();
    let before = target.len();
    for v in incoming {
        if seen.insert(v.id.clone()) {
            target.push(v);
        }
    }
    target.len() - before
}

/// Tracks playlist continuation tokens while guarding against empty, repeated,
/// or cyclic tokens and capping the total number of pages fetched.
pub struct PlaylistPager {
    next: Option<String>,
    seen_tokens: std::collections::HashSet<String>,
    pages_loaded: usize,
    max_pages: usize,
}

impl PlaylistPager {
    pub fn new(first: Option<String>, max_pages: usize) -> Self {
        Self {
            next: first.filter(|t| !t.is_empty()),
            seen_tokens: std::collections::HashSet::new(),
            pages_loaded: 0,
            max_pages,
        }
    }

    pub fn take_next(&mut self) -> Option<String> {
        if self.pages_loaded >= self.max_pages {
            self.next = None;
            return None;
        }
        let tok = self.next.take().filter(|t| !t.is_empty())?;
        if !self.seen_tokens.insert(tok.clone()) {
            return None;
        }
        self.pages_loaded += 1;
        Some(tok)
    }

    pub fn advance(&mut self, next: Option<String>) {
        if self.pages_loaded >= self.max_pages {
            self.next = None;
            return;
        }
        self.next = next.filter(|t| !t.is_empty() && !self.seen_tokens.contains(t));
    }

    pub fn next_token(&self) -> Option<&str> {
        (self.pages_loaded < self.max_pages).then_some(self.next.as_deref()).flatten()
    }
}

// ───────────────────────── watch / next ─────────────────────────

fn percent_decode_url_param(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = ((bytes[i + 1] as char).to_digit(16), (bytes[i + 2] as char).to_digit(16))
        {
            out.push(((hi << 4) | lo) as u8);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|_| s.to_string())
}

fn unwrap_youtube_redirect(raw: &str) -> String {
    let s = raw.trim();
    let query = s
        .strip_prefix("https://www.youtube.com/redirect?")
        .or_else(|| s.strip_prefix("http://www.youtube.com/redirect?"))
        .or_else(|| s.strip_prefix("https://youtube.com/redirect?"))
        .or_else(|| s.strip_prefix("http://youtube.com/redirect?"))
        .or_else(|| s.strip_prefix("/redirect?"));
    if let Some(q) = query {
        for kv in q.split('&') {
            if let Some(val) = kv.strip_prefix("q=") {
                let decoded = percent_decode_url_param(val);
                if !decoded.is_empty() {
                    return decoded;
                }
            }
        }
    }
    s.to_string()
}

fn description_link_url(command: &Value) -> Option<String> {
    if let Some(watch) = command.get("watchEndpoint") {
        let id = watch.get("videoId")?.as_str().filter(|id| is_video_id(id))?;
        let mut url = format!("https://www.youtube.com/watch?v={id}");
        if let Some(list) = watch.get("playlistId").and_then(Value::as_str).filter(|id| is_browse_id(id)) {
            url.push_str("&list=");
            url.push_str(list);
        }
        if let Some(start) = watch.get("startTimeSeconds").and_then(Value::as_u64).filter(|&start| start > 0) {
            url.push_str("&t=");
            url.push_str(&start.to_string());
        }
        return Some(url);
    }
    if let Some(raw) = command.pointer("/urlEndpoint/url").and_then(Value::as_str) {
        let target = unwrap_youtube_redirect(raw);
        return crate::ui::is_web_url(&target).then_some(target);
    }
    let browse = command.pointer("/browseEndpoint/browseId")?.as_str()?;
    if let Some(list) = browse.strip_prefix("VL").filter(|id| is_browse_id(id)) {
        Some(format!("https://www.youtube.com/playlist?list={list}"))
    } else if browse.starts_with("UC") && is_browse_id(browse) {
        Some(format!("https://www.youtube.com/channel/{browse}"))
    } else {
        None
    }
}

fn description_links(attributed: &Value, text: &str) -> Vec<DescriptionLink> {
    let Some(runs) = attributed.get("commandRuns").and_then(Value::as_array) else { return Vec::new() };
    // YouTube counts UTF-16 code units. A span cannot split a surrogate pair.
    let offsets: Vec<_> = text
        .char_indices()
        .flat_map(|(byte, c)| [Some(byte), None].into_iter().take(c.len_utf16()))
        .chain([Some(text.len())])
        .collect();
    let mut links: Vec<_> = runs
        .iter()
        .filter_map(|run| {
            let start = usize::try_from(run.get("startIndex").map_or(Some(0), Value::as_u64)?).ok()?;
            let length = usize::try_from(run.get("length")?.as_u64()?).ok()?;
            let start_byte = (*offsets.get(start)?)?;
            let end_byte = (*offsets.get(start.checked_add(length)?)?)?;
            if start_byte == end_byte {
                return None;
            }
            let url = description_link_url(run.pointer("/onTap/innertubeCommand")?)?;
            Some(DescriptionLink { range: start_byte..end_byte, url })
        })
        .collect();
    links.sort_by_key(|link| link.range.start);
    let mut end = 0;
    links.retain(|link| {
        if link.range.start < end {
            return false;
        }
        end = link.range.end;
        true
    });
    links
}

/// The watch page's details, with an "Up next" column even when YouTube sends
/// none: it does that for some videos, often past live streams with a chat
/// replay (#350), and then the channel's latest uploads stand in, so autoplay
/// still has a next video. (Recommendations use `watch_next`: they want only
/// YouTube's own related videos.)
pub fn watch_page(video_id: &str, playlist_id: Option<&str>) -> Result<WatchInfo> {
    let mut w = watch_next(video_id, playlist_id)?;
    if w.related.is_empty() && !w.channel.id.is_empty()
        && let Ok(uploads) = channel(&w.channel.id, Some(crate::feed::VIDEOS_TAB)) {
            w.related = uploads
                .page
                .items
                .into_iter()
                .filter(|item| matches!(item, Item::Video(v) if v.id != video_id))
                .collect();
        }
    Ok(w)
}

pub fn watch_next(video_id: &str, playlist_id: Option<&str>) -> Result<WatchInfo> {
    let mut body = json!({ "videoId": video_id, "contentCheckOk": true, "racyCheckOk": true });
    if let Some(p) = playlist_id {
        body["playlistId"] = json!(p);
    }
    let r = call("next", body)?;
    let mut w = WatchInfo { id: video_id.to_string(), ..Default::default() };
    let results = r.pointer("/contents/twoColumnWatchNextResults").cloned().unwrap_or(Value::Null);
    if let Some(p) = find(&results, "videoPrimaryInfoRenderer") {
        w.title = opt_text(p.get("title")).unwrap_or_default();
        w.views_text = p
            .pointer("/viewCount/videoViewCountRenderer/viewCount")
            .map(text)
            .unwrap_or_default();
        w.date_text = opt_text(p.get("dateText")).unwrap_or_default();
        w.is_live = p
            .pointer("/viewCount/videoViewCountRenderer/isLive")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let badge_premiere = p.get("badges").is_some_and(|b| {
            let mut m = Vec::new();
            find_all(b, "metadataBadgeRenderer", &mut m);
            m.iter().any(|badge| opt_text(badge.get("label")).as_deref().is_some_and(is_premiere_label))
        });
        w.is_premiere = is_premiere_label(&w.date_text) || badge_premiere;
        if let Some(like) = find(p, "likeButtonViewModel") {
            w.likes_text = find(like, "defaultButtonViewModel")
                .and_then(|b| b.pointer("/buttonViewModel/title"))
                .and_then(Value::as_str)
                .map(str::to_string);
        }
    }
    if let Some(sec) = find(&results, "videoSecondaryInfoRenderer") {
        if let Some(o) = sec.pointer("/owner/videoOwnerRenderer") {
            w.channel.name = opt_text(o.get("title")).unwrap_or_default();
            w.channel.id = o
                .pointer("/navigationEndpoint/browseEndpoint/browseId")
                .or_else(|| o.pointer("/title/runs/0/navigationEndpoint/browseEndpoint/browseId"))
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            w.channel.avatar = o.get("thumbnail").and_then(best_thumb);
            w.channel.subscribers_text = opt_text(o.get("subscriberCountText"));
            // collaborations: "A and B", with the channels listed in a dialog
            if w.channel.name.is_empty()
                && let Some(t) = o.pointer("/attributedTitle/content").and_then(Value::as_str) {
                    w.channel.name = t.to_string();
                }
            if w.channel.id.is_empty() || w.channel.avatar.is_none() {
                let mut list = Vec::new();
                find_all(o, "listItemViewModel", &mut list);
                if let Some(first) = list.first() {
                    if w.channel.id.is_empty() {
                        w.channel.id = find(first, "browseEndpoint")
                            .and_then(|b| b.get("browseId"))
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_string();
                    }
                    if w.channel.subscribers_text.is_none() {
                        w.channel.subscribers_text = first
                            .pointer("/subtitle/content")
                            .and_then(Value::as_str)
                            .and_then(|s| s.split('\u{2022}').nth(1))
                            .map(|s| s.chars().filter(|c| !('\u{2066}'..='\u{2069}').contains(c) && *c != '\u{200e}').collect::<String>().trim().to_string())
                            .filter(|s| !s.is_empty());
                    }
                }
                w.channel.avatars = extract_avatar_stack(o);
                if w.channel.avatar.is_none() {
                    w.channel.avatar = w.channel.avatars.first().cloned().or_else(|| {
                        o.pointer("/avatarStack/avatarStackViewModel/avatars/0/avatarViewModel/image/sources/0/url")
                            .and_then(Value::as_str)
                            .map(|u| if u.starts_with("//") { format!("https:{u}") } else { u.to_string() })
                    });
                }
            }
        }
        if let Some((attributed, content)) = sec.get("attributedDescription").and_then(|d| Some((d, d.get("content")?.as_str()?))) {
            w.description = content.to_string();
            w.description_links = description_links(attributed, content);
        } else {
            w.description = opt_text(sec.get("description")).unwrap_or_default();
        }
    }
    // Related
    if let Some(sr) = results.pointer("/secondaryResults") {
        let page = collect_items(sr);
        w.related = page.items;
        w.related_continuation = page.continuation;
    }
    // Comments token
    let mut sections = Vec::new();
    find_all(&results, "itemSectionRenderer", &mut sections);
    for sec in sections {
        if sec.get("sectionIdentifier").and_then(Value::as_str) == Some("comment-item-section") {
            w.comments_token = sec.pointer("/contents/0/continuationItemRenderer").and_then(continuation_token);
        }
    }
    if let Some(panels) = r.get("engagementPanels")
        && let Some(items) = find(panels, "sortFilterSubMenuRenderer").and_then(|m| m.get("subMenuItems")).and_then(Value::as_array) {
            let tok = |i: usize| {
                items
                    .get(i)
                    .and_then(|x| x.pointer("/serviceEndpoint/continuationCommand/token"))
                    .and_then(Value::as_str)
                    .map(str::to_string)
            };
            w.comments_sort = (tok(0), tok(1));
        }
    if let Some(lc) = find(&r, "liveChatRenderer").filter(|lc| !lc.get("isReplay").and_then(Value::as_bool).unwrap_or(false)) {
        // Only the main token works on its own; "Top chat" and "Live chat" differ
        // by one flag inside it (field 1 = 4 for top, 1 for everything).
        let first = lc.pointer("/continuations/0/reloadContinuationData/continuation").and_then(Value::as_str).map(str::to_string);
        let top = first.clone();
        let all = first.map(|t| t.replacen("ggEMCAQY", "ggEMCAEY", 1));
        if let (Some(t), Some(a)) = (top, all) {
            w.live_chat = Some((t, a));
        }
    }
    if let Some(cnt) = find(&results, "commentsEntryPointHeaderRenderer") {
        w.comment_count_text = opt_text(cnt.get("commentCount"));
    }
    // Chapters from player bar markers
    let mut chapters = Vec::new();
    let mut found = Vec::new();
    find_all(&r, "chapterRenderer", &mut found);
    for c in found {
        let start = c.get("timeRangeStartMillis").and_then(Value::as_f64).unwrap_or(0.0) / 1000.0;
        chapters.push(Chapter {
            title: opt_text(c.get("title")).unwrap_or_default(),
            start,
            thumbnail: c.get("thumbnail").and_then(best_thumb),
        });
    }
    if chapters.is_empty() {
        let mut m = Vec::new();
        find_all(&r, "macroMarkersListItemRenderer", &mut m);
        for c in m {
            let t = opt_text(c.get("timeDescription")).and_then(|t| parse_duration(&t));
            if let Some(t) = t {
                chapters.push(Chapter {
                    title: opt_text(c.get("title")).unwrap_or_default(),
                    start: t as f64,
                    thumbnail: c.get("thumbnail").and_then(best_thumb),
                });
            }
        }
        // macro markers may include "key moments" duplicates; keep unique sorted
        chapters.sort_by(|a, b| a.start.partial_cmp(&b.start).unwrap());
        chapters.dedup_by(|a, b| a.start == b.start);
    }
    if chapters.is_empty() {
        chapters = chapters_from_description(&w.description);
    }
    w.chapters = chapters;
    w.music_tracks = extract_music_tracks(&r);
    // "Most replayed" heatmap
    let mut lists = Vec::new();
    find_all(&r, "macroMarkersListEntity", &mut lists);
    for l in lists {
        if l.pointer("/markersList/markerType").and_then(Value::as_str) != Some("MARKER_TYPE_HEATMAP") {
            continue;
        }
        let num = |v: Option<&Value>| v.and_then(|x| x.as_str().and_then(|s| s.parse::<f64>().ok()).or_else(|| x.as_f64())).unwrap_or(0.0);
        for m in l.pointer("/markersList/markers").and_then(Value::as_array).into_iter().flatten() {
            w.heatmap.push((
                num(m.get("startMillis")) / 1000.0,
                num(m.get("durationMillis")) / 1000.0,
                num(m.get("intensityScoreNormalized")) as f32,
            ));
        }
        break;
    }
    // Playlist panel
    if let Some(pl) = results.pointer("/playlist/playlist") {
        let page = collect_items(pl.get("contents").unwrap_or(&Value::Null));
        w.playlist = Some(WatchPlaylist {
            id: s(pl, "/playlistId").unwrap_or_default(),
            title: s(pl, "/title").unwrap_or_default(),
            items: page.items.into_iter().filter_map(|i| match i {
                Item::Video(v) => Some(v),
                _ => None,
            }).collect(),
        });
    }
    if crate::store::settings_snapshot().original_video_titles
        && let Ok(title) = original_video_title(video_id) {
            w.title = title;
        }
    crate::api::json::one_line(&mut w.title);
    crate::api::json::one_line(&mut w.channel.name);
    crate::ai_detect::record_from_watch(&w, r.get("engagementPanels").unwrap_or(&Value::Null));
    Ok(w)
}

fn original_video_title(video_id: &str) -> Result<String> {
    let response = call_with_context(
        "player",
        json!({ "videoId": video_id }),
        json!({ "client": { "clientName": "WEB", "clientVersion": WEB_VERSION } }),
    )?;
    let details = response.get("videoDetails").ok_or_else(|| anyhow!("Missing video details"))?;
    anyhow::ensure!(details.get("videoId").and_then(Value::as_str) == Some(video_id), "Unexpected video ID");
    details.get("title").and_then(Value::as_str).filter(|title| !title.trim().is_empty())
        .map(str::to_owned).ok_or_else(|| anyhow!("Missing original video title"))
}

#[cfg(test)]
mod original_title_tests {
    use super::*;

    #[test]
    #[ignore = "calls YouTube for the video reported in #120"]
    fn original_titles_preserve_the_reported_english_title_in_russian() {
        let id = "hJEmt03Rz1c";
        crate::store::init();
        crate::store::update_settings(|s| {
            s.language = "ru".into();
            s.region = "US".into();
            s.original_video_titles = false;
        });
        assert_eq!(watch_next(id, None).unwrap().title, "Диета без английского");
        crate::store::update_settings(|s| s.original_video_titles = true);
        assert_eq!(watch_next(id, None).unwrap().title, "The No English Diet");
    }
}

pub fn related_continue(token: &str) -> Result<Page> {
    let r = call("next", json!({ "continuation": token }))?;
    Ok(collect_items(&r))
}

/// Parses "0:00 Intro" style lines from a description.
pub fn chapters_from_description(desc: &str) -> Vec<Chapter> {
    let mut out = Vec::new();
    for line in desc.lines() {
        let line = line.trim();
        let mut ts_end = None;
        for (i, w) in line.split_whitespace().enumerate() {
            let w2 = w.trim_matches(|c: char| c == '(' || c == ')' || c == '[' || c == ']' || c == '-');
            if w2.contains(':') && parse_duration(w2).is_some() {
                ts_end = Some((i, parse_duration(w2).unwrap()));
                break;
            }
            if i > 1 {
                break;
            }
        }
        if let Some((idx, secs)) = ts_end {
            let title: String = line
                .split_whitespace()
                .enumerate()
                .filter(|(i, _)| *i != idx)
                .map(|(_, w)| w)
                .collect::<Vec<_>>()
                .join(" ")
                .trim_start_matches(|c: char| c == '-' || c == '–' || c == ':' || c == '|' || c.is_whitespace())
                .to_string();
            out.push(Chapter { title, start: secs as f64, thumbnail: None });
        }
    }
    if out.len() >= 3 && out[0].start == 0.0 { out } else { Vec::new() }
}

/// Extracts "Music in this video" tracks returned by YouTube Content ID in `/next`
/// (supports `videoAttributeViewModel`, 2026 `cardViewModel` music/album hero cards,
/// and classic `carouselLockupRenderer`).
fn extract_music_tracks(r: &Value) -> Vec<MusicTrack> {
    let mut out: Vec<MusicTrack> = Vec::new();
    let mut seen = std::collections::HashSet::<(String, String)>::new();
    let mut push_unique = |track: MusicTrack| {
        let title = track.title.trim().to_string();
        let artist = track.artist.trim().to_string();
        if title.is_empty() {
            return;
        }
        let key = (title.to_ascii_lowercase(), artist.to_ascii_lowercase());
        if seen.insert(key) {
            out.push(MusicTrack {
                title,
                artist,
                album: track.album.map(|a| a.trim().to_string()).filter(|a| !a.is_empty()),
                thumbnail: track.thumbnail.filter(|u| !u.is_empty()),
                video_id: track.video_id.filter(|id| is_video_id(id)),
            });
        }
    };

    // 1. Modern structured description: `videoAttributeViewModel` cards
    let mut attrs = Vec::new();
    find_all(r, "videoAttributeViewModel", &mut attrs);
    for a in attrs {
        let title = a
            .get("title")
            .and_then(|v| v.as_str().or_else(|| v.get("content").and_then(Value::as_str)))
            .unwrap_or_default();
        let artist = a
            .get("subtitle")
            .and_then(|v| v.as_str().or_else(|| v.get("content").and_then(Value::as_str)))
            .unwrap_or_default();
        if title.is_empty() || artist.is_empty() {
            continue;
        }
        let album = a
            .pointer("/secondarySubtitle/content")
            .and_then(Value::as_str)
            .or_else(|| a.get("secondarySubtitle").and_then(Value::as_str))
            .map(str::to_string);
        let thumbnail = a
            .pointer("/image/sources")
            .and_then(Value::as_array)
            .and_then(|arr| arr.last())
            .and_then(|src| src.get("url"))
            .and_then(Value::as_str)
            .map(str::to_string);
        let video_id = a
            .pointer("/onTap/innertubeCommand/watchEndpoint/videoId")
            .and_then(Value::as_str)
            .map(str::to_string);
        push_unique(MusicTrack {
            title: title.to_string(),
            artist: artist.to_string(),
            album,
            thumbnail,
            video_id,
        });
    }

    // 2. 2026 structured description: `cardViewModel` music/album hero cards
    let mut cards = Vec::new();
    find_all(r, "cardViewModel", &mut cards);
    for c in cards {
        let a11y = c.get("accessibilityId").and_then(Value::as_str).unwrap_or_default();
        let icon_name = c
            .pointer("/bodyContent/heroCardBodyViewModel/topContent/thumbnailBadgeViewModel/icon/sources/0/clientResource/imageName")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let is_music = a11y.to_ascii_lowercase().contains("music")
            || icon_name.contains("AUDIO")
            || icon_name.contains("MUSIC");
        if !is_music {
            continue;
        }
        let mut meta_nodes = Vec::new();
        find_all(c, "contentMetadataViewModel", &mut meta_nodes);
        let rows: Vec<String> = meta_nodes
            .into_iter()
            .flat_map(|m| m.get("metadataRows").and_then(Value::as_array).into_iter().flatten())
            .filter_map(|row| {
                let parts: Vec<&str> = row
                    .get("metadataParts")
                    .and_then(Value::as_array)?
                    .iter()
                    .filter_map(|p| p.pointer("/text/content").and_then(Value::as_str))
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .collect();
                (!parts.is_empty()).then(|| parts.join(" · "))
            })
            .collect();
        let Some(title) = rows.first().cloned() else { continue };
        let artist = rows.get(1).cloned().unwrap_or_default();
        let badge = c
            .pointer("/bodyContent/heroCardBodyViewModel/topContent/thumbnailBadgeViewModel/text")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let album = rows.get(2).cloned().or(badge);
        let thumbnail = c
            .pointer("/background/heroCardBackgroundViewModel/image/sources")
            .and_then(Value::as_array)
            .and_then(|arr| arr.last())
            .and_then(|src| src.get("url"))
            .and_then(Value::as_str)
            .map(str::to_string);
        let video_id = c
            .pointer("/rendererContext/commandContext/onTap/innertubeCommand/watchEndpoint/videoId")
            .and_then(Value::as_str)
            .map(str::to_string);
        push_unique(MusicTrack { title, artist, album, thumbnail, video_id });
    }

    // 2. Classic `carouselLockupRenderer` (Music in this video)
    let mut lockups = Vec::new();
    find_all(r, "carouselLockupRenderer", &mut lockups);
    for l in lockups {
        let cv = l.pointer("/videoLockup/compactVideoRenderer");
        let mut title = cv.and_then(|v| opt_text(v.get("title"))).unwrap_or_default();
        let mut artist = cv.and_then(|v| opt_text(v.get("shortBylineText"))).unwrap_or_default();
        let mut album = None;
        let thumbnail = cv.and_then(|v| v.get("thumbnail")).and_then(best_thumb);
        let video_id = cv.and_then(|v| v.get("videoId")).and_then(Value::as_str).map(str::to_string);
        if let Some(rows) = l.get("infoRows").and_then(Value::as_array) {
            for (idx, row) in rows.iter().enumerate() {
                let Some(ir) = row.get("infoRowRenderer") else { continue };
                let val = opt_text(ir.get("defaultMetadata"))
                    .or_else(|| opt_text(ir.get("expandedMetadata")))
                    .unwrap_or_default();
                if val.is_empty() {
                    continue;
                }
                let heading = opt_text(ir.get("title")).unwrap_or_default().to_ascii_lowercase();
                if title.is_empty() && (idx == 0 || heading.contains("song")) {
                    title = val;
                } else if artist.is_empty() && (idx == 1 || heading.contains("artist")) {
                    artist = val;
                } else if album.is_none() && (idx == 2 || heading.contains("album")) {
                    album = Some(val);
                }
            }
        }
        if !title.is_empty() {
            push_unique(MusicTrack { title, artist, album, thumbnail, video_id });
        }
    }

    out
}

// ───────────────────────── comments ─────────────────────────

/// Channel (custom) emojis in a comment's text. Standard emojis are left alone:
/// they're already Unicode characters in the text.
fn comment_emojis(props: &Value) -> Vec<(String, String)> {
    let Some(content) = props.pointer("/content/content").and_then(Value::as_str) else { return Vec::new() };
    let Some(runs) = props.pointer("/content/attachmentRuns").and_then(Value::as_array) else { return Vec::new() };
    // run offsets count UTF-16 units
    let units: Vec<u16> = content.encode_utf16().collect();
    let mut out: Vec<(String, String)> = Vec::new();
    for r in runs {
        let Some(url) = r.pointer("/element/type/imageType/image/sources/0/url").and_then(Value::as_str) else { continue };
        if url.contains("/s/gaming/emoji/") {
            continue;
        }
        let start = r.get("startIndex").and_then(Value::as_u64).unwrap_or(0) as usize;
        let len = r.get("length").and_then(Value::as_u64).unwrap_or(0) as usize;
        let Some(span) = units.get(start..start + len) else { continue };
        let code = String::from_utf16_lossy(span);
        if code.trim().is_empty() || out.iter().any(|(c, _)| *c == code) {
            continue;
        }
        // sharper than the 16px default, drawn at text size
        let url = match url.rsplit_once('=') {
            Some((base, _)) if url.contains("googleusercontent.com") || url.contains("ggpht.com") => format!("{base}=w40-h40-c-k-nd"),
            _ => url.to_string(),
        };
        out.push((code, url));
    }
    out
}

pub fn comments(token: &str) -> Result<CommentPage> {
    let r = call("next", json!({ "continuation": token }))?;
    Ok(parse_comments(&r))
}

pub(crate) fn account_comments(token: &str) -> Result<CommentPage> {
    if let Some(account) = super::web::session_identity()
        && let Ok(response) = super::web::web_call_for_session(&account, "next", json!({ "continuation": token })) {
            let mut page = parse_comments(&response);
            page.account = Some(account);
            return Ok(page);
        }
    comments(token)
}

pub(crate) fn post_comment(account: &std::sync::Arc<()>, params: &str, text: &str) -> Result<()> {
    let text = text.trim();
    anyhow::ensure!(!text.is_empty(), "Enter a comment first");
    let response = super::web::web_call_for_session(
        account, "comment/create_comment", json!({ "createCommentParams": params, "commentText": text }),
    )?;
    anyhow::ensure!(response.get("error").is_none(), "YouTube refused the comment");
    Ok(())
}

/// Posts a reply. youtube.com's reply box sends its `createReplyParams` to
/// `create_comment_reply`; params from an older reply box, which carried
/// `createCommentParams`, still go to `create_comment`.
pub(crate) fn post_reply(account: &std::sync::Arc<()>, params: &str, text: &str) -> Result<()> {
    let text = text.trim();
    anyhow::ensure!(!text.is_empty(), "Enter a comment first");
    let response = super::web::web_call_for_session(
        account, "comment/create_comment_reply", json!({ "createReplyParams": params, "commentText": text }),
    );
    match response {
        Ok(r) if r.get("error").is_none() => Ok(()),
        _ => post_comment(account, params, text),
    }
}

pub(crate) fn react_to_comment(account: &std::sync::Arc<()>, actions: &[String]) -> Result<()> {
    anyhow::ensure!(!actions.is_empty(), "This comment has no reaction command");
    let response = super::web::web_call_for_session(account, "comment/perform_comment_action", json!({ "actions": actions }))?;
    anyhow::ensure!(response.get("error").is_none(), "YouTube refused the reaction");
    Ok(())
}

/// What a comment's reply box posts with: the reply button's `createReplyParams` (the
/// Reply button never showed while only `createCommentParams` was looked for).
fn reply_params(node: &Value) -> Option<String> {
    find(node, "createCommentReplyEndpoint")
        .and_then(|e| e.get("createReplyParams"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or_else(|| create_comment_params(node))
}

fn create_comment_params(node: &Value) -> Option<String> {
    find(node, "createCommentEndpoint")?.get("createCommentParams")?.as_str().filter(|s| !s.is_empty()).map(str::to_owned)
}

fn reaction_actions(node: Option<&Value>) -> Vec<String> {
    let Some(endpoint) = node.and_then(|n| find(n, "performCommentActionEndpoint")) else { return Vec::new() };
    if let Some(actions) = endpoint.get("actions").and_then(Value::as_array) {
        return actions.iter().filter_map(Value::as_str).map(str::to_owned).collect();
    }
    endpoint.get("action").and_then(Value::as_str).map(str::to_owned).into_iter().collect()
}

fn parse_comments(r: &Value) -> CommentPage {
    let mut page = CommentPage::default();
    // entity payloads
    let mut payloads = std::collections::HashMap::new();
    let mut toolbar_states = std::collections::HashMap::new();
    let mut toolbar_surfaces = std::collections::HashMap::new();
    let mut surfaces = std::collections::HashMap::new();
    if let Some(muts) = r.pointer("/frameworkUpdates/entityBatchUpdate/mutations").and_then(Value::as_array) {
        for m in muts {
            let key = m.get("entityKey").and_then(Value::as_str).unwrap_or_default().to_string();
            if let Some(p) = m.pointer("/payload/commentEntityPayload") {
                payloads.insert(key, p.clone());
            } else if let Some(p) = m.pointer("/payload/engagementToolbarStateEntityPayload") {
                toolbar_states.insert(key, p.clone());
            } else if let Some(p) = m.pointer("/payload/engagementToolbarSurfaceEntityPayload") {
                toolbar_surfaces.insert(key, p.clone());
            } else if let Some(p) = m.pointer("/payload/commentSurfaceEntityPayload") {
                surfaces.insert(key, p.clone());
            }
        }
    }
    let mut lists = Vec::new();
    for key in ["onResponseReceivedEndpoints", "onResponseReceivedActions"] {
        if let Some(arr) = r.get(key).and_then(Value::as_array) {
            for e in arr {
                for k in ["reloadContinuationItemsCommand", "appendContinuationItemsAction"] {
                    if let Some(items) = e.pointer(&format!("/{k}/continuationItems")).and_then(Value::as_array) {
                        lists.extend(items.iter().cloned());
                    }
                }
            }
        }
    }
    for it in &lists {
        if let Some(h) = it.get("commentsHeaderRenderer") {
            page.count_text = opt_text(h.get("countText"));
            page.create_params = h.get("createRenderer").and_then(create_comment_params);
            if let Some(items) = h
                .pointer("/sortMenu/sortFilterSubMenuRenderer/subMenuItems")
                .and_then(Value::as_array)
            {
                page.sort_top_token = items
                    .first()
                    .and_then(|i| i.pointer("/serviceEndpoint/continuationCommand/token"))
                    .and_then(Value::as_str)
                    .map(str::to_string);
                page.sort_new_token = items
                    .get(1)
                    .and_then(|i| i.pointer("/serviceEndpoint/continuationCommand/token"))
                    .and_then(Value::as_str)
                    .map(str::to_string);
            }
        }
        let (vm, thread) = if let Some(t) = it.get("commentThreadRenderer") {
            (t.get("commentViewModel").map(|c| c.get("commentViewModel").unwrap_or(c)), Some(t))
        } else if let Some(c) = it.get("commentViewModel") {
            (Some(c), None)
        } else {
            (None, None)
        };
        if let Some(vm) = vm {
            let key = vm.get("commentKey").and_then(Value::as_str).unwrap_or_default();
            if let Some(p) = payloads.get(key) {
                let props = p.get("properties").cloned().unwrap_or(Value::Null);
                let author = p.get("author").cloned().unwrap_or(Value::Null);
                let toolbar = p.get("toolbar").cloned().unwrap_or(Value::Null);
                let state_key = vm.get("toolbarStateKey").and_then(Value::as_str).unwrap_or_default();
                let state = toolbar_states.get(state_key);
                let hearted = state
                    .and_then(|s| s.get("heartState"))
                    .and_then(Value::as_str)
                    .map(|s| s.contains("HEARTED") && !s.contains("UNHEARTED"))
                    .unwrap_or(false);
                let liked = state.and_then(|s| s.get("likeState")).and_then(Value::as_str) == Some("TOOLBAR_LIKE_STATE_LIKED");
                let surface = vm.get("toolbarSurfaceKey").and_then(Value::as_str).and_then(|key| toolbar_surfaces.get(key));
                let actions = CommentActions {
                    like: reaction_actions(surface.and_then(|s| s.get("likeCommand"))),
                    unlike: reaction_actions(surface.and_then(|s| s.get("unlikeCommand"))),
                    reply: surface.and_then(|s| s.get("replyCommand")).and_then(reply_params),
                    liked,
                    unliked_count: s(&toolbar, "/likeCountNotliked").unwrap_or_default().trim().to_string(),
                    liked_count: s(&toolbar, "/likeCountLiked").unwrap_or_default().trim().to_string(),
                };
                let replies_token = thread
                    .and_then(|t| t.pointer("/replies/commentRepliesRenderer/contents"))
                    .and_then(Value::as_array)
                    .and_then(|a| a.iter().find_map(|c| c.get("continuationItemRenderer")))
                    .and_then(continuation_token);
                page.comments.push(Comment {
                    id: s(&props, "/commentId").unwrap_or_default(),
                    author: s(&author, "/displayName").unwrap_or_default(),
                    author_id: s(&author, "/channelId"),
                    author_avatar: s(&author, "/avatarThumbnailUrl"),
                    text: s(&props, "/content/content").unwrap_or_default(),
                    published: s(&props, "/publishedTime").unwrap_or_default(),
                    likes: if liked { actions.liked_count.clone() } else { actions.unliked_count.clone() },
                    reply_count: s(&toolbar, "/replyCount").unwrap_or_default(),
                    replies_token,
                    is_creator: author.get("isCreator").and_then(Value::as_bool).unwrap_or(false),
                    is_verified: author.get("isVerified").and_then(Value::as_bool).unwrap_or(false),
                    is_pinned: vm.get("pinnedText").is_some(),
                    hearted,
                    actions,
                    emojis: comment_emojis(&props),
                    image: vm
                        .get("commentSurfaceKey")
                        .and_then(Value::as_str)
                        .and_then(|k| surfaces.get(k))
                        .and_then(|s| s.pointer("/imageAttachmentViewModel/commentImageAttachmentViewModel"))
                        .and_then(|a| {
                            let url = a.pointer("/image/sources/0/url")?.as_str()?.to_string();
                            let ratio = a.get("aspectRatio").and_then(Value::as_f64).unwrap_or(1.0) as f32;
                            Some((url, ratio.clamp(0.2, 5.0)))
                        }),
                });
            }
        }
        if let Some(c) = it.get("continuationItemRenderer") {
            page.continuation = continuation_token(c);
        }
    }
    page
}

// ───────────────────────── home / explore ─────────────────────────

/// Category "explore" channels (YouTube removed the Trending page in 2025).
pub const EXPLORE: &[(&str, &str)] = &[
    ("Music", "UC-9-kyTW8ZkZNDHQJ6FgpwQ"),
    ("Gaming", "UCOpNcN46UbXVtpKMrmU4Abg"),
    ("News", "UCYfdidRxbB8Qhf0Nx7ioOYw"),
    ("Sports", "UCEgdi0XIXXZ-qJOFPf4JSKw"),
    ("Live", "UC4R8DWoMoI7CAwX8_LjQHig"),
    ("Fashion & Beauty", "UCrpQ4p1Ql_hG8rKXIKM1MOQ"),
    ("Learning", "UCtFRv9O2AHqOZjjynzrv-xg"),
];

pub fn explore(channel_id: &str) -> Result<Page> {
    let r = browse(channel_id, None)?;
    Ok(collect_items(&r))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn comment_controls_use_the_commands_youtube_returns() {
        let response = json!({
            "onResponseReceivedEndpoints": [{
                "reloadContinuationItemsCommand": { "continuationItems": [
                    { "commentsHeaderRenderer": { "createRenderer": { "commentSimpleboxRenderer": {
                        "submitButton": { "buttonRenderer": { "serviceEndpoint": {
                            "createCommentEndpoint": { "createCommentParams": "new-comment" }
                        } } }
                    } } } },
                    { "commentViewModel": { "commentKey": "comment", "toolbarStateKey": "state", "toolbarSurfaceKey": "actions" } }
                ] }
            }],
            "frameworkUpdates": { "entityBatchUpdate": { "mutations": [
                { "entityKey": "comment", "payload": { "commentEntityPayload": {
                    "properties": { "commentId": "id", "content": { "content": "hello" } },
                    "toolbar": { "likeCountNotliked": "1", "likeCountLiked": "2" }
                } } },
                { "entityKey": "state", "payload": { "engagementToolbarStateEntityPayload": { "likeState": "TOOLBAR_LIKE_STATE_LIKED" } } },
                { "entityKey": "actions", "payload": { "engagementToolbarSurfaceEntityPayload": {
                    "likeCommand": { "performCommentActionEndpoint": { "action": "like" } },
                    "unlikeCommand": { "performCommentActionEndpoint": { "actions": ["unlike"] } },
                    "replyCommand": { "openPopupAction": { "popup": { "commentReplyDialogRenderer": {
                        "replyButton": { "buttonRenderer": { "serviceEndpoint": {
                            "createCommentEndpoint": { "createCommentParams": "reply" }
                        } } }
                    } } } }
                } } }
            ] } }
        });
        let page = parse_comments(&response);
        assert_eq!(page.create_params.as_deref(), Some("new-comment"));
        let comment = &page.comments[0];
        assert_eq!(comment.id, "id");
        assert_eq!(comment.likes, "2");
        assert!(comment.actions.liked);
        assert_eq!(comment.actions.like, ["like"]);
        assert_eq!(comment.actions.unlike, ["unlike"]);
        assert_eq!(comment.actions.reply.as_deref(), Some("reply"));
        assert!(page.account.is_none());
        // youtube.com's reply dialog: its button creates a reply, not a comment
        let dialog = json!({ "innertubeCommand": { "createCommentReplyDialogEndpoint": { "dialog": { "commentReplyDialogRenderer": {
            "replyButton": { "buttonRenderer": { "serviceEndpoint": { "createCommentReplyEndpoint": { "createReplyParams": "reply-params" } } } }
        } } } } });
        assert_eq!(reply_params(&dialog).as_deref(), Some("reply-params"));
    }

    fn lockup(id: &str, title: &str) -> Value {
        json!({ "lockupViewModel": {
            "contentId": id, "contentType": "LOCKUP_CONTENT_TYPE_VIDEO",
            "metadata": { "lockupMetadataViewModel": { "title": { "content": title } } }
        }})
    }

    #[test]
    fn ads_are_skipped() {
        let mut ad_lockup = lockup("adVid000001", "Buy now");
        ad_lockup["lockupViewModel"]["rendererContext"] = json!({ "loggingContext": { "adClientParams": { "x": 1 } } });
        let feed = json!({ "contents": [
            { "richItemRenderer": { "content": lockup("realVid0001", "A real video") } },
            // the home feed's in-feed ad slot
            { "richItemRenderer": { "content": { "adSlotRenderer": { "fulfillmentContent": { "fulfilledLayout": {
                "inFeedAdLayoutRenderer": { "renderingContent": lockup("adVid000002", "OLX") } } } } } } },
            // an ad drawn as a plain lockup, recognisable only by its ad fields
            { "richItemRenderer": { "content": ad_lockup } },
            // search: promoted video and a regular one marked with an ad badge
            { "searchPyvRenderer": { "ads": [{ "videoRenderer": { "videoId": "adVid000003", "title": { "simpleText": "Ad" } } }] } },
            { "videoRenderer": { "videoId": "adVid000004", "title": { "simpleText": "Sponsored" },
                "badges": [{ "metadataBadgeRenderer": { "style": "BADGE_STYLE_TYPE_AD", "label": "Ad" } }] } },
            { "videoRenderer": { "videoId": "realVid0002", "title": { "simpleText": "Another real one" },
                "badges": [{ "metadataBadgeRenderer": { "style": "BADGE_STYLE_TYPE_SIMPLE", "label": "New" } }] } },
        ]});
        let ids: Vec<String> = collect_items(&feed).items.iter().filter_map(|i| i.as_video().map(|v| v.id.clone())).collect();
        assert_eq!(ids, vec!["realVid0001", "realVid0002"]);
    }

    #[test]
    fn filter_encoding() {
        let f = SearchFilter { kind: 1, ..Default::default() };
        assert_eq!(f.encode().unwrap(), "EgIQAQ==");
        let f = SearchFilter { sort: 2, ..Default::default() };
        assert_eq!(f.encode().unwrap(), "CAI=");
    }

    #[test]
    fn search_continuation_reads_appended_results_and_next_token() {
        let response = json!({ "onResponseReceivedCommands": [
            { "unrelatedCommand": { "videoRenderer": { "videoId": "ignored" } } },
            { "appendContinuationItemsAction": { "continuationItems": [
                { "itemSectionRenderer": { "contents": [
                    { "videoRenderer": { "videoId": "page-two", "title": { "simpleText": "Second page" } } }
                ] } },
                { "continuationItemRenderer": { "continuationEndpoint": {
                    "continuationCommand": { "token": "page-three" }
                } } }
            ] } }
        ] });
        let page = search_continuation_page(&response);
        assert_eq!(page.items.len(), 1);
        assert_eq!(page.items[0].as_video().unwrap().id, "page-two");
        assert_eq!(page.continuation.as_deref(), Some("page-three"));
    }

    #[test]
    fn url_parse() {
        assert_eq!(parse_youtube_url("https://youtu.be/dQw4w9WgXcQ?t=1"), Some(ResolvedUrl::Video("dQw4w9WgXcQ".into())));
        assert_eq!(parse_youtube_url("https://www.youtube.com/watch?v=dQw4w9WgXcQ&list=x"), Some(ResolvedUrl::Video("dQw4w9WgXcQ".into())));
        assert_eq!(parse_youtube_url("https://www.youtube.com/shorts/oImytUi5y-w"), Some(ResolvedUrl::Video("oImytUi5y-w".into())));
    }

    fn description_run(start: u64, length: u64, command: Value) -> Value {
        json!({ "startIndex": start, "length": length, "onTap": { "innertubeCommand": command } })
    }

    #[test]
    fn description_metadata_keeps_link_labels_and_destinations() {
        let text = "🎬 Video | List | Channel";
        let runs = json!({ "commandRuns": [
            description_run(3, 5, json!({ "watchEndpoint": { "videoId": "_0do0jAoJt8", "playlistId": "PLExample", "startTimeSeconds": 42 } })),
            description_run(11, 4, json!({ "browseEndpoint": { "browseId": "VLPLExample" } })),
            description_run(18, 7, json!({ "browseEndpoint": { "browseId": "UCExample" } })),
        ] });
        let links = description_links(&runs, text);
        let links: Vec<_> = links.iter().map(|link| (&text[link.range.clone()], link.url.as_str())).collect();
        assert_eq!(links, [
            ("Video", "https://www.youtube.com/watch?v=_0do0jAoJt8&list=PLExample&t=42"),
            ("List", "https://www.youtube.com/playlist?list=PLExample"),
            ("Channel", "https://www.youtube.com/channel/UCExample"),
        ]);
    }

    #[test]
    fn description_metadata_ignores_invalid_and_overlapping_runs() {
        let text = "🎬 Video";
        let watch = json!({ "watchEndpoint": { "videoId": "_0do0jAoJt8" } });
        let runs = json!({ "commandRuns": [
            description_run(1, 1, watch.clone()),
            description_run(3, u64::MAX, watch.clone()),
            description_run(3, 0, watch.clone()),
            description_run(3, 5, json!({ "urlEndpoint": { "url": "file:///example" } })),
            description_run(3, 5, json!({ "browseEndpoint": { "browseId": "VLPLExample&extra=true" } })),
            description_run(4, 3, watch.clone()),
            description_run(3, 5, watch),
        ] });
        let links = description_links(&runs, text);
        assert_eq!(links.len(), 1);
        assert_eq!(&text[links[0].range.clone()], "Video");
    }

    #[test]
    fn members_only_badge_in_any_language() {
        // web lockup (channel Videos tab / playlists), label in the account's language
        let lockup = json!({ "lockupViewModel": {
            "contentId": "abc", "contentType": "LOCKUP_CONTENT_TYPE_VIDEO",
            "metadata": { "lockupMetadataViewModel": { "title": { "content": "T" },
                "metadata": { "contentMetadataViewModel": { "metadataRows": [
                    { "badges": [{ "badgeViewModel": { "badgeText": "Endast medlemmar", "badgeStyle": "BADGE_MEMBERS_ONLY", "iconName": "SPONSORSHIP_STAR" } }] }
                ] } } } } } });
        // TV tile (signed-in feeds, playlists)
        let tile = json!({ "tileRenderer": {
            "contentId": "def", "contentType": "TILE_CONTENT_TYPE_VIDEO",
            "metadata": { "tileMetadataRenderer": { "title": { "simpleText": "T" }, "lines": [
                { "lineRenderer": { "items": [{ "lineItemRenderer": { "badge": { "metadataBadgeRenderer": {
                    "style": "BADGE_STYLE_TYPE_MEMBERS_ONLY", "label": "Endast medlemmar", "icon": { "iconType": "SPONSORSHIP_STAR" } } } } }] } }
            ] } } } });
        let plain = json!({ "videoRenderer": { "videoId": "ghi", "title": { "simpleText": "T" } } });
        let items = collect_items(&json!({ "contents": [lockup, tile, plain] })).items;
        let flags: Vec<_> = items.iter().filter_map(|i| i.as_video()).map(|v| (v.id.as_str(), v.is_members_only)).collect();
        assert_eq!(flags, [("abc", true), ("def", true), ("ghi", false)]);
    }

    #[test]
    #[ignore]
    fn live_search() {
        let mut page = search("rust programming", &SearchFilter::default()).unwrap();
        let mut seen = std::collections::HashSet::new();
        for number in 1..=3 {
            let before = seen.len();
            for video in page.items.iter().filter_map(Item::as_video).filter(|v| !v.is_short) {
                assert!(!video.title.is_empty());
                seen.insert(video.id.clone());
            }
            let added = seen.len() - before;
            println!("Page {number}: {added} new videos");
            assert!(added > 5);
            if number < 3 {
                page = search_continue(page.continuation.as_deref().unwrap()).unwrap();
            }
        }
    }

    /// A past live stream YouTube sends no "Up next" for (#350): the channel's
    /// uploads stand in.
    #[test]
    #[ignore]
    fn live_watch_without_related() {
        let w = watch_page("1dMuR5g0rlI", None).unwrap();
        println!("{} related", w.related.len());
        assert!(!w.related.is_empty());
        assert!(w.related.iter().all(|i| !matches!(i, Item::Video(v) if v.id == "1dMuR5g0rlI")));
    }

    #[test]
    #[ignore]
    fn live_watch() {
        let w = watch_next("dQw4w9WgXcQ", None).unwrap();
        println!("{} | {} | {:?} | {} related | likes {:?} | chapters {}", w.title, w.channel.name, w.channel.subscribers_text, w.related.len(), w.likes_text, w.chapters.len());
        assert!(!w.title.is_empty());
        assert!(w.related.len() > 3);
        let c = comments(w.comments_token.as_ref().unwrap()).unwrap();
        println!("{} comments, first: {:?}", c.comments.len(), c.comments.first());
        assert!(c.comments.len() > 5);
        let first_with_replies = c.comments.iter().find(|c| c.replies_token.is_some()).unwrap();
        let replies = comments(first_with_replies.replies_token.as_ref().unwrap()).unwrap();
        assert!(!replies.comments.is_empty());
    }

    #[test]
    #[ignore]
    fn live_channel_playlist() {
        let c = channel("UCsBjURrPoezykLs9EqgamOA", None).unwrap();
        println!("{:?} tabs={:?}", c.info, c.tabs.iter().map(|t| &t.title).collect::<Vec<_>>());
        let vt = c.tabs.iter().find(|t| t.kind == "videos").unwrap();
        let v = channel("UCsBjURrPoezykLs9EqgamOA", vt.params.as_deref()).unwrap();
        assert!(v.page.items.len() > 10);
        println!("{:#?}", v.page.items[0]);
        let p = playlist("PLBCF2DAC6FFB574DE").unwrap();
        println!("{:?} {}", p.info, p.videos.len());
        assert!(!p.videos.is_empty());
        for (name, id) in EXPLORE {
            let e = explore(id).map(|p| p.items.len()).unwrap_or(0);
            println!("explore {name}: {e}");
        }
    }
}

#[cfg(test)]
mod chapter_tests {
    use super::*;
    #[test]
    #[ignore]
    fn live_chapters() {
        for q in ["bayes theorem in artificial intelligence sudhakar atchala", "iphone 17 pro review", "rust tutorial full course"] {
            let p = search(q, &SearchFilter::default()).unwrap();
            for it in p.items.iter().take(4) {
                if let Item::Video(v) = it {
                    let w = watch_next(&v.id, None).unwrap();
                    println!("{} [{}] chapters={} first={:?}", v.title, v.id, w.chapters.len(), w.chapters.get(1).map(|c| (&c.title, c.start)));
                }
            }
        }
    }
}

#[cfg(test)]
mod tv_parse_tests {
    use super::*;
    #[test]
    #[ignore]
    fn parse_tv_file() {
        let path = std::env::var("TVJSON").unwrap();
        let v: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        let p = collect_items(&v);
        for it in p.items.iter().take(6) {
            if let Item::Video(v) = it {
                println!("{} | {} | {:?} | {:?} | {:?} | {:?}", v.id, v.title, v.channel_name, v.channel_id, v.views_text, v.duration_text);
            }
        }
        println!("items={} cont={}", p.items.len(), p.continuation.is_some());
    }
}

// ───────────────────────── live chat ─────────────────────────

fn chat_text(msg: Option<&Value>) -> String {
    let Some(runs) = msg.and_then(|m| m.get("runs")).and_then(Value::as_array) else {
        return msg.map(text).unwrap_or_default();
    };
    let mut out = String::new();
    for r in runs {
        if let Some(t) = r.get("text").and_then(Value::as_str) {
            out.push_str(t);
        } else if let Some(e) = r.get("emoji") {
            let custom = e.get("isCustomEmoji").and_then(Value::as_bool).unwrap_or(false);
            let s = if custom {
                e.pointer("/shortcuts/0").and_then(Value::as_str)
            } else {
                e.get("emojiId").and_then(Value::as_str)
            };
            out.push_str(s.unwrap_or(""));
        }
    }
    out
}

fn chat_message(item: &Value) -> Option<ChatMessage> {
    let (r, paid) = if let Some(r) = item.get("liveChatTextMessageRenderer") {
        (r, None)
    } else {
        let r = item.get("liveChatPaidMessageRenderer")?;
        (r, opt_text(r.get("purchaseAmountText")))
    };
    let mut role = ChatRole::Viewer;
    let mut verified = false;
    for b in r.get("authorBadges").and_then(Value::as_array).into_iter().flatten() {
        let b = b.get("liveChatAuthorBadgeRenderer").unwrap_or(b);
        match b.pointer("/icon/iconType").and_then(Value::as_str) {
            Some("OWNER") => role = ChatRole::Owner,
            Some("MODERATOR") if role != ChatRole::Owner => role = ChatRole::Moderator,
            Some("VERIFIED") => verified = true,
            None if b.get("customThumbnail").is_some() && role == ChatRole::Viewer => role = ChatRole::Member,
            _ => {}
        }
    }
    Some(ChatMessage {
        id: r.get("id").and_then(Value::as_str).unwrap_or_default().to_string(),
        author: opt_text(r.get("authorName")).unwrap_or_default(),
        author_photo: r.get("authorPhoto").and_then(best_thumb),
        text: chat_text(r.get("message")),
        role,
        verified,
        paid,
    })
}

/// One poll of a live chat. Reading needs no account.
pub fn live_chat(token: &str) -> Result<ChatBatch> {
    let r = call("live_chat/get_live_chat", json!({ "continuation": token }))?;
    let c = r.pointer("/continuationContents/liveChatContinuation").ok_or_else(|| anyhow!("chat has ended"))?;
    let mut batch = ChatBatch { timeout_ms: 5000, ..Default::default() };
    for a in c.get("actions").and_then(Value::as_array).into_iter().flatten() {
        if let Some(m) = a.pointer("/addChatItemAction/item").and_then(chat_message) {
            batch.messages.push(m);
        }
    }
    if let Some(next) = c.pointer("/continuations/0").and_then(Value::as_object).and_then(|o| o.values().next()) {
        batch.next = next.get("continuation").and_then(Value::as_str).map(str::to_string);
        batch.timeout_ms = next.get("timeoutMs").and_then(Value::as_u64).unwrap_or(5000);
    }
    Ok(batch)
}

#[cfg(test)]
mod heatmap_tests {
    #[test]
    #[ignore]
    fn live_heatmap() {
        for id in ["dQw4w9WgXcQ", "kJQP7kiw5Fk", "LXb3EKWsInQ"] {
            let w = super::watch_next(id, None).unwrap();
            println!("{id}: heatmap={} chapters={}", w.heatmap.len(), w.chapters.len());
        }
    }
}

#[cfg(test)]
mod tile_tests {
    use serde_json::json;

    /// A show from the account's home feed: the tile's title is the show, the lines are the
    /// latest episode and the channel, and the badge counts episodes.
    #[test]
    fn a_show_tile_reads_as_its_latest_episode() {
        let tile = json!({
            "contentType": "TILE_CONTENT_TYPE_VIDEO",
            "contentId": "rTjvNXrxtas",
            "onSelectCommand": { "browseEndpoint": { "browseId": "VLPLgZ8mBDMf-VTsBkM3YatTRCblZjbIBN0Q" } },
            "header": { "tileHeaderRenderer": { "thumbnailOverlays": [
                { "thumbnailOverlayTimeStatusRenderer": { "text": { "runs": [{ "text": "13" }, { "text": " episodes" }] } } }
            ] } },
            "metadata": { "tileMetadataRenderer": {
                "title": { "simpleText": "Point" },
                "lines": [
                    { "lineRenderer": { "items": [{ "lineItemRenderer": { "text": { "simpleText": "Episode two" } } }] } },
                    { "lineRenderer": { "items": [{ "lineItemRenderer": { "text": { "simpleText": "Some Channel" } } }] } }
                ]
            } }
        });
        let v = super::parse_tile(&tile).unwrap();
        assert_eq!(v.title, "Episode two");
        assert_eq!(v.channel_name, "Some Channel");
        assert_eq!(v.views_text.as_deref(), Some("Point • 13 episodes"));
        assert!(v.duration_text.is_none());
        // opening the card shows the show's playlist, without the "VL" of the browse id
        assert_eq!(v.playlist_id.as_deref(), Some("PLgZ8mBDMf-VTsBkM3YatTRCblZjbIBN0Q"));
    }

    /// Some shows play their latest episode together with the show's own list.
    #[test]
    fn a_show_that_plays_its_own_list_keeps_that_list() {
        let line = |t: &str| json!({ "lineRenderer": { "items": [{ "lineItemRenderer": { "text": { "simpleText": t } } }] } });
        let tile = json!({
            "contentType": "TILE_CONTENT_TYPE_VIDEO",
            "contentId": "9DCrS24Zk-g",
            "onSelectCommand": { "watchEndpoint": { "videoId": "9DCrS24Zk-g", "playlistId": "OLa8Qyc44XfVYUHLvQqGvlBHDYTk1cx-n6Q" } },
            "header": { "tileHeaderRenderer": { "thumbnailOverlays": [
                { "thumbnailOverlayTimeStatusRenderer": { "text": { "runs": [{ "text": "49" }, { "text": " episodes" }] } } }
            ] } },
            "metadata": { "tileMetadataRenderer": { "title": { "simpleText": "A show" }, "lines": [line("Episode"), line("Channel")] } }
        });
        let v = super::parse_tile(&tile).unwrap();
        assert_eq!(v.title, "Episode");
        assert_eq!(v.channel_name, "Channel");
        assert_eq!(v.views_text.as_deref(), Some("A show • 49 episodes"));
        assert_eq!(v.playlist_id.as_deref(), Some("OLa8Qyc44XfVYUHLvQqGvlBHDYTk1cx-n6Q"));
    }

    /// An ordinary tile keeps its own title, channel, views and date.
    #[test]
    fn a_video_tile_is_unchanged() {
        let line = |t: &str| json!({ "lineRenderer": { "items": [{ "lineItemRenderer": { "text": { "simpleText": t } } }] } });
        let tile = json!({
            "contentType": "TILE_CONTENT_TYPE_VIDEO",
            "contentId": "abc",
            "onSelectCommand": { "watchEndpoint": { "videoId": "abc" } },
            "metadata": { "tileMetadataRenderer": { "title": { "simpleText": "A video" }, "lines": [line("Some Channel"), line("340K views"), line("4 days ago")] } }
        });
        let v = super::parse_tile(&tile).unwrap();
        assert_eq!(v.title, "A video");
        assert_eq!(v.channel_name, "Some Channel");
        assert_eq!(v.views_text.as_deref(), Some("340K views"));
        assert_eq!(v.published_text.as_deref(), Some("4 days ago"));
        assert!(v.playlist_id.is_none());
    }
}

#[cfg(test)]
mod long_playlist_tests {
    use super::*;

    fn video(id: &str) -> VideoItem {
        VideoItem { id: id.to_string(), ..Default::default() }
    }

    #[test]
    fn pager_drains_pages_and_deduplicates_videos() {
        let mut pager = PlaylistPager::new(Some("p2".into()), 10);
        let mut vids = vec![video("v1"), video("v2")];
        let pages: std::collections::HashMap<&str, (Vec<VideoItem>, Option<&str>)> = [
            ("p2", (vec![video("v2"), video("v3")], Some("p3"))),
            ("p3", (vec![video("v4")], None)),
        ]
        .into_iter()
        .collect();
        while let Some(tok) = pager.take_next() {
            let (batch, next) = pages.get(tok.as_str()).cloned().unwrap();
            append_unique_videos(&mut vids, batch);
            pager.advance(next.map(str::to_string));
        }
        let ids: Vec<&str> = vids.iter().map(|v| v.id.as_str()).collect();
        assert_eq!(ids, vec!["v1", "v2", "v3", "v4"]);
        assert_eq!(pager.next_token(), None);
    }

    #[test]
    fn pager_stops_on_duplicate_or_cyclic_tokens_and_empty_tokens() {
        let mut pager = PlaylistPager::new(Some("t1".into()), 10);
        assert_eq!(pager.take_next().as_deref(), Some("t1"));
        pager.advance(Some("t2".into()));
        assert_eq!(pager.take_next().as_deref(), Some("t2"));
        // cycle back to t1 must terminate immediately
        pager.advance(Some("t1".into()));
        assert_eq!(pager.next_token(), None);
        assert_eq!(pager.take_next(), None);

        let mut empty = PlaylistPager::new(Some(String::new()), 10);
        assert_eq!(empty.take_next(), None);
    }

    #[test]
    fn pager_respects_max_pages_cap() {
        let mut pager = PlaylistPager::new(Some("p1".into()), 2);
        assert_eq!(pager.take_next().as_deref(), Some("p1"));
        pager.advance(Some("p2".into()));
        assert_eq!(pager.take_next().as_deref(), Some("p2"));
        pager.advance(Some("p3".into()));
        assert_eq!(pager.next_token(), None);
        assert_eq!(pager.take_next(), None);
    }

    #[test]
    #[ignore = "network"]
    fn long_playlists_load_and_watch_next_sends_a_window() {
        let pid = "UUX6OQ3DkcsbYNE6H8uQQuVA";
        let mut page = super::playlist(pid).unwrap();
        let mut vids = page.videos.clone();
        while vids.len() < 420 {
            let Some(t) = page.continuation.take() else { break };
            let p = super::browse_continue(&t).unwrap();
            vids.extend(p.items.into_iter().filter_map(|i| i.as_video().cloned()));
            page.continuation = p.continuation;
        }
        eprintln!("loaded {}", vids.len());
        // playlists page past their first 100 videos
        assert!(vids.len() > 300, "only {} videos", vids.len());
        for at in [0usize, 150, 298, 350] {
            let Some(v) = vids.get(at) else { continue };
            let w = super::watch_next(&v.id, Some(pid)).unwrap();
            let items = w.playlist.map(|p| p.items).unwrap_or_default();
            let first = items.first().and_then(|f| vids.iter().position(|x| x.id == f.id));
            let last = items.last().and_then(|f| vids.iter().position(|x| x.id == f.id));
            let me = items.iter().position(|x| x.id == v.id);
            eprintln!("at {at}: window {} items, first={first:?} last={last:?} me={me:?}", items.len());
        }
    }
}

#[cfg(test)]
mod channel_tab_tests {
    use super::{Item, collect_items, json};

    #[test]
    fn channel_show_cards_keep_the_playlist_id_and_episode_count() {
        let page = collect_items(&json!({
            "richGridRenderer": {
                "contents": [{ "richItemRenderer": { "content": { "gridShowRenderer": {
                    "title": {"simpleText": "Creator show"},
                    "navigationEndpoint": { "browseEndpoint": { "browseId": "VLPLExampleShow" } },
                    "thumbnailRenderer": { "showCustomThumbnailRenderer": { "thumbnail": { "thumbnails": [{
                        "url": "https://i.ytimg.com/vi/example/hqdefault.jpg", "width": 480, "height": 270
                    }] } } },
                    "longBylineText": { "runs": [{ "text": "Creator" }] },
                    "thumbnailOverlays": [{ "thumbnailOverlayBottomPanelRenderer": {
                        "text": { "runs": [{ "text": "7" }, { "text": " episodes" }] }
                    } }]
                } } } }]
            }
        }));
        let [Item::Playlist(show)] = page.items.as_slice() else { panic!("missing show card") };
        assert_eq!(show.id, "PLExampleShow");
        assert_eq!(show.title, "Creator show");
        assert_eq!(show.channel_name.as_deref(), Some("Creator"));
        assert_eq!(show.video_count_text.as_deref(), Some("7 episodes"));
        assert_eq!(show.thumbnail.as_deref(), Some("https://i.ytimg.com/vi/example/hqdefault.jpg"));
    }

    #[test]
    #[ignore = "network"]
    fn channel_show_tabs_open_episode_lists() {
        for id in ["UCGGZ_POGmIWG1pQXTDzQv-g", "UCPD_bxCRGpmmeQcbe2kpPaA"] {
            let channel = super::channel(id, Some(crate::feed::VIDEOS_TAB)).unwrap();
            let tab = channel.tabs.iter().find(|tab| tab.kind == "shows").expect("shows tab");
            let page = super::channel(id, tab.params.as_deref()).unwrap();
            let show = page.page.items.iter().find_map(|item| {
                if let Item::Playlist(show) = item { Some(show) } else { None }
            }).expect("show card");
            let episodes = super::playlist(&show.id).unwrap().videos;
            eprintln!("{}: {} ({} episodes loaded)", channel.info.name, show.title, episodes.len());
            assert!(!episodes.is_empty());
        }
    }

    /// Tabs are told apart by kind in any content language.
    #[test]
    #[ignore = "network"]
    fn channel_tabs_have_kinds_in_other_languages() {
        crate::store::update_settings(|s| s.language = "tr".into());
        let page = super::channel("UCBJycsmduvYEL83R_U4JriQ", None).unwrap();
        crate::store::update_settings(|s| s.language = "en".into());
        let kinds: Vec<_> = page.tabs.iter().map(|t| (t.title.clone(), t.kind.clone())).collect();
        eprintln!("{kinds:?}");
        for k in ["featured", "videos", "shorts", "playlists"] {
            assert!(kinds.iter().any(|(_, kind)| kind == k), "no {k} tab in {kinds:?}");
        }
    }
}


#[cfg(test)]
mod live_detection_tests {
    use super::*;

    fn lockup(badge_text: &str, badge_style: &str) -> Value {
        json!({
            "contentId": "abcdefghijk",
            "contentType": "LOCKUP_CONTENT_TYPE_VIDEO",
            "contentImage": { "thumbnailViewModel": {
                "image": { "sources": [{ "url": "https://i.ytimg.com/vi/abcdefghijk/hqdefault.jpg", "width": 480, "height": 270 }] },
                "overlays": [{ "thumbnailBottomOverlayViewModel": { "badges": [{ "thumbnailBadgeViewModel": {
                    "text": badge_text,
                    "badgeStyle": badge_style
                }}]}}]
            }},
            "metadata": { "lockupMetadataViewModel": { "title": { "content": "Stream" } } }
        })
    }

    fn video(item: Option<Item>) -> VideoItem {
        match item {
            Some(Item::Video(v)) => v,
            _ => panic!("not a video"),
        }
    }

    /// The Live tab's lockups say "TRỰC TIẾP" in Vietnamese, "EN VIVO" in Spanish…:
    /// the badge style marks them live in every language.
    #[test]
    fn lockup_live_badge_is_detected_in_any_language() {
        for text in ["LIVE", "TRỰC TIẾP", "EN VIVO", "直播", "BADGE TEXT IN ANY LANGUAGE"] {
            let v = video(parse_lockup(&lockup(text, "THUMBNAIL_OVERLAY_BADGE_STYLE_LIVE")));
            assert!(v.is_live, "{text} should be live");
            assert!(!v.is_upcoming);
        }
        // the text alone still counts when a response carries no style
        let v = video(parse_lockup(&lockup("TRỰC TIẾP", "THUMBNAIL_OVERLAY_BADGE_STYLE_DEFAULT")));
        assert!(v.is_live);
        // a past stream's length and an upcoming stream are not live
        let v = video(parse_lockup(&lockup("1:02:03", "THUMBNAIL_OVERLAY_BADGE_STYLE_DEFAULT")));
        assert!(!v.is_live);
        let v = video(parse_lockup(&lockup("SẮP DIỄN RA", "THUMBNAIL_OVERLAY_BADGE_STYLE_DEFAULT")));
        assert!(!v.is_live);
        assert!(v.is_upcoming);
    }

    #[test]
    fn video_renderer_and_tv_tile_live_markers_ignore_language() {
        let r = json!({
            "videoId": "abcdefghijk",
            "title": { "runs": [{ "text": "Stream" }] },
            "thumbnailOverlays": [{ "thumbnailOverlayTimeStatusRenderer": { "text": { "simpleText": "TRỰC TIẾP" }, "style": "LIVE" } }]
        });
        assert!(parse_video_renderer(&r).unwrap().is_live);
        let upcoming = json!({
            "videoId": "abcdefghijk",
            "title": { "runs": [{ "text": "Soon" }] },
            "upcomingEventData": { "startTime": "1999999999" },
            "thumbnailOverlays": [{ "thumbnailOverlayTimeStatusRenderer": { "text": { "simpleText": "UPCOMING" }, "style": "UPCOMING" } }]
        });
        let v = parse_video_renderer(&upcoming).unwrap();
        assert!(!v.is_live && v.is_upcoming);
        let tile = json!({
            "contentId": "abcdefghijk",
            "contentType": "TILE_CONTENT_TYPE_VIDEO",
            "metadata": { "tileMetadataRenderer": { "title": { "simpleText": "Stream" } } },
            "header": { "tileHeaderRenderer": { "thumbnailOverlays": [{ "thumbnailOverlayTimeStatusRenderer": { "text": { "simpleText": "TRỰC TIẾP" }, "style": "LIVE" } }] } }
        });
        assert!(parse_tile(&tile).unwrap().is_live);
    }

    #[test]
    fn distinguishes_upcoming_premiere_and_scheduled_live() {
        // Upcoming Premiere with known duration even when badge is generic Vietnamese "SẮP CÔNG CHIẾU"
        let premiere_with_len = json!({
            "videoId": "prem1234567",
            "title": { "runs": [{ "text": "MV Premiere" }] },
            "lengthText": { "simpleText": "4:20" },
            "upcomingEventData": { "startTime": "1999999999" },
            "thumbnailOverlays": [{ "thumbnailOverlayTimeStatusRenderer": { "text": { "simpleText": "SẮP CÔNG CHIẾU" }, "style": "UPCOMING" } }]
        });
        let vp = parse_video_renderer(&premiere_with_len).unwrap();
        assert!(vp.is_upcoming && vp.is_premiere);

        // Upcoming Premiere with localized premiere schedule in publishedTimeText
        let premiere_with_pub = json!({
            "videoId": "prem7654321",
            "title": { "runs": [{ "text": "Episode 1" }] },
            "publishedTimeText": { "simpleText": "Công chiếu vào 20:00, 20 thg 12" },
            "upcomingEventData": { "startTime": "1999999999" }
        });
        let vp2 = parse_video_renderer(&premiere_with_pub).unwrap();
        assert!(vp2.is_upcoming && vp2.is_premiere);

        // Scheduled live in Vietnamese with generic "Sắp công chiếu" badge and no duration
        let vi_live = json!({
            "videoId": "live1234567",
            "title": { "runs": [{ "text": "Livestream" }] },
            "upcomingEventData": { "startTime": "1999999999" },
            "thumbnailOverlays": [{ "thumbnailOverlayTimeStatusRenderer": { "text": { "simpleText": "Sắp công chiếu" }, "style": "UPCOMING" } }]
        });
        let vl = parse_video_renderer(&vi_live).unwrap();
        assert!(vl.is_upcoming && !vl.is_premiere);
    }

    #[test]
    fn selected_tab_distinguishes_home_fallback_from_live_tab() {
        let fallback_home = json!({
            "contents": { "twoColumnBrowseResultsRenderer": { "tabs": [
                { "tabRenderer": {
                    "title": "Home",
                    "selected": true,
                    "endpoint": { "commandMetadata": { "webCommandMetadata": { "url": "/@example/featured" } } },
                    "content": { "sectionListRenderer": {} }
                }},
                { "tabRenderer": {
                    "title": "Videos",
                    "selected": false,
                    "endpoint": { "commandMetadata": { "webCommandMetadata": { "url": "/@example/videos" } } }
                }}
            ]}}
        });
        let (kind, _) = selected_tab(&fallback_home).unwrap();
        assert_eq!(kind, "featured");
    }

    #[test]
    fn past_premiered_vods_are_not_marked_as_premiere_and_active_premiering_with_length_is_detected() {
        assert!(!is_premiere_label("Premiered Dec 10, 2025"));
        assert!(!is_premiere_label("Đã công chiếu vào 10 thg 12, 2025"));
        assert!(!is_premiere_label("Sắp công chiếu"));
        assert!(is_premiere_label("Premiering now"));
        assert!(is_premiere_label("Đang công chiếu"));
        assert!(is_premiere_label("Công chiếu vào 20:00"));

        // Actively premiering video carrying both lengthText and PREMIERING NOW overlay
        let premiering = json!({
            "videoId": "actprem1234",
            "title": { "runs": [{ "text": "New MV" }] },
            "lengthText": { "simpleText": "4:20" },
            "thumbnailOverlays": [{ "thumbnailOverlayTimeStatusRenderer": { "text": { "simpleText": "Đang công chiếu" }, "style": "LIVE" } }]
        });
        let v = parse_video_renderer(&premiering).unwrap();
        assert!(v.is_live && v.is_premiere && !v.is_upcoming);

        // Lockup with Vietnamese "Công chiếu vào ..." metadata and no hard_upcoming marker
        let vi_lockup = json!({
            "contentId": "upvi1234567",
            "contentType": "LOCKUP_CONTENT_TYPE_VIDEO",
            "metadata": { "lockupMetadataViewModel": {
                "title": { "content": "Tập 1" },
                "metadata": { "contentMetadataViewModel": { "metadataRows": [
                    { "metadataParts": [{ "text": { "content": "Công chiếu vào 20:00" } }] },
                    { "metadataParts": [{ "text": { "content": "500 待機中" } }] }
                ]}}
            }}
        });
        let vl = video(parse_lockup(&vi_lockup));
        assert!(vl.is_upcoming && vl.is_premiere && !vl.is_live);
    }

    #[test]
    fn non_english_lockup_metadata_avatar_stack_external_links_and_unplayable_filter() {
        // BR-01: Turkish & Korean channel-page lockups do not put view counts into channel_name
        let tr_lockup = json!({
            "contentId": "trvid123456",
            "contentType": "LOCKUP_CONTENT_TYPE_VIDEO",
            "metadata": { "lockupMetadataViewModel": {
                "title": { "content": "Video" },
                "image": { "avatarStackViewModel": { "avatars": [
                    { "avatarViewModel": { "image": { "sources": [{ "url": "https://yt3.ggpht.com/a1" }] } } },
                    { "avatarViewModel": { "image": { "sources": [{ "url": "https://yt3.ggpht.com/a2" }] } } }
                ]}},
                "metadata": { "contentMetadataViewModel": { "metadataRows": [
                    { "metadataParts": [
                        { "text": { "content": "12 B görüntüleme" } },
                        { "text": { "content": "3 gün önce" } }
                    ]}
                ]}}
            }}
        });
        let vt = video(parse_lockup(&tr_lockup));
        assert_eq!(vt.channel_name, "");
        assert_eq!(vt.views_text.as_deref(), Some("12 B görüntüleme"));
        assert_eq!(vt.published_text.as_deref(), Some("3 gün önce"));
        // BR-02: avatarStackViewModel populates channel_avatars & fallback channel_avatar
        assert_eq!(vt.channel_avatars, vec!["https://yt3.ggpht.com/a1", "https://yt3.ggpht.com/a2"]);
        assert_eq!(vt.channel_avatar.as_deref(), Some("https://yt3.ggpht.com/a1"));

        // BR-04: external urlEndpoint + YouTube redirect unwrapping, while rejecting file:///
        let redirect = json!({ "urlEndpoint": { "url": "https://www.youtube.com/redirect?event=video_description&q=https%3A%2F%2Fexample.com%2Fdocs%3Fa%3D1" } });
        assert_eq!(description_link_url(&redirect).as_deref(), Some("https://example.com/docs?a=1"));
        let unsafe_url = json!({ "urlEndpoint": { "url": "file:///C:/Windows/System32/calc.exe" } });
        assert_eq!(description_link_url(&unsafe_url), None);

        // PB-11: unplayable playlist entries are filtered out
        let unplayable = json!({
            "videoId": "priv1234567",
            "title": { "simpleText": "[Private video]" },
            "isPlayable": false
        });
        assert!(parse_video_renderer(&unplayable).is_none());
    }
}
