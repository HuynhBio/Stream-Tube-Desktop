//! Stream extraction: yt-dlp for playable formats, the ANDROID_VR Innertube client
//! for fast metadata (storyboards, captions), with an in-memory cache and prefetch.
use super::http;
use super::json::*;
use super::types::*;
use anyhow::{Result, anyhow};
use serde_json::{Value, json};
use std::process::Command;
use url::Url;

const VR_VERSION: &str = "1.65.10";
const VR_UA: &str = "com.google.android.apps.youtube.vr.oculus/1.65.10 (Linux; U; Android 12L; eureka-user Build/SQ3A.220605.009.A1) gzip";

/// Resolves playable streams for a video (cached for a few hours).
///
/// YouTube now cuts anonymous Innertube stream URLs off after ~1 MB unless the
/// request carries a PO token, so in "auto" mode yt-dlp provides the formats
/// while the fast Innertube call contributes storyboards and captions.
pub fn get_streams(video_id: &str) -> Result<StreamInfo> {
    if let Some(info) = cache_get(video_id) {
        return Ok(info);
    }
    // join an in-flight prefetch for the same video instead of starting another
    let lock = inflight_lock(video_id);
    let _g = lock.lock();
    if let Some(info) = cache_get(video_id) {
        return Ok(info);
    }
    let info = resolve(video_id)?;
    cache_put(video_id, &info);
    Ok(info)
}

/// Starts resolving streams in the background (e.g. when hovering a thumbnail).
pub fn prefetch(video_id: &str) {
    if cache_get(video_id).is_some() {
        return;
    }
    let id = video_id.to_string();
    std::thread::spawn(move || {
        let _ = get_streams(&id);
    });
}

/// Prefetches after the pointer rests on a thumbnail for a moment, using a single
/// persistent worker thread instead of spawning a new OS thread on every hover event.
pub fn prefetch_on_hover(video_id: &str) {
    use parking_lot::{Condvar, Mutex};
    use std::sync::OnceLock;
    use std::time::{Duration, Instant};

    struct HoverSlot {
        seq: u64,
        target: Option<(String, Instant)>,
    }
    static HOVER: OnceLock<(Mutex<HoverSlot>, Condvar)> = OnceLock::new();
    let (mu, cv) = HOVER.get_or_init(|| {
        let pair = (Mutex::new(HoverSlot { seq: 0, target: None }), Condvar::new());
        // Spawn the single debouncer thread lazily once.
        let _ = std::thread::Builder::new().name("hover-prefetch".into()).spawn(|| {
            let (mu, cv) = HOVER.get().unwrap();
            let mut slot = mu.lock();
            loop {
                let Some((id, deadline)) = slot.target.clone() else {
                    cv.wait(&mut slot);
                    continue;
                };
                let seq = slot.seq;
                let now = Instant::now();
                if now < deadline {
                    cv.wait_until(&mut slot, deadline);
                    continue;
                }
                if slot.seq == seq {
                    slot.target = None;
                    drop(slot);
                    prefetch(&id);
                    slot = mu.lock();
                }
            }
        });
        pair
    });
    if cache_get(video_id).is_some() {
        return;
    }
    let mut slot = mu.lock();
    slot.seq = slot.seq.wrapping_add(1);
    slot.target = Some((video_id.to_string(), Instant::now() + Duration::from_millis(400)));
    cv.notify_one();
}

fn resolve(video_id: &str) -> Result<StreamInfo> {
    let res = resolve_once(video_id);
    match res {
        Err(e) if bot_check(&format!("{e:#}")) => with_other_family(video_id, e),
        other => other,
    }
}

/// "Sign in to confirm you're not a bot": YouTube flagged this network's address.
fn bot_check(error: &str) -> bool {
    error.to_ascii_lowercase().contains("not a bot")
}

/// YouTube's bot check is per address: on some networks it refuses a video over
/// IPv6 and plays it over IPv4, or the other way round. Tries the other family
/// once; when that plays, the rest of the session stays on it.
fn with_other_family(video_id: &str, first: anyhow::Error) -> Result<StreamInfo> {
    // one switch at a time: a second resolution refused the same way waits, then
    // finds the family already switched and tries it as is
    static SWITCHING: parking_lot::Mutex<()> = parking_lot::Mutex::new(());
    let before = http::family(&crate::store::settings_snapshot());
    let _guard = SWITCHING.lock();
    if http::family(&crate::store::settings_snapshot()) != before {
        return resolve_once(video_id).map_err(|_| first);
    }
    if !http::switch_family() {
        return Err(first);
    }
    let after = http::family(&crate::store::settings_snapshot());
    match resolve_once(video_id) {
        Ok(info) => {
            eprintln!("[streams] bot check on {before:?}; {video_id} plays on {after:?}, which new requests now use");
            Ok(info)
        }
        Err(e) => {
            http::switch_family();
            if crate::perf::on() {
                eprintln!("[streams] {after:?} refused {video_id} too: {e:#}");
            }
            Err(first)
        }
    }
}

fn resolve_once(video_id: &str) -> Result<StreamInfo> {
    let res = resolve_anonymous(video_id);
    let res = match res {
        // the TV client answers live streams without an HLS manifest, and live
        // playback needs one: "No playable stream found" (#268)
        Ok(info) if info.is_live && info.hls_url.is_none() => visionos(video_id)
            .or_else(|_| ios(video_id))
            .ok()
            .filter(|i| i.hls_url.is_some())
            .map(Ok)
            .unwrap_or(Ok(info)),
        other => other,
    };
    let mut res = with_sign_in_fallback(video_id, res);
    if let Ok(info) = &mut res {
        clear_upcoming_slate(video_id);
        ensure_hls_variants(video_id, info);
    }
    res
}

fn resolve_anonymous(video_id: &str) -> Result<StreamInfo> {
    let mode = crate::store::settings_snapshot().stream_backend.clone();
    let fallback_ytdlp = |first_err: anyhow::Error| -> Result<StreamInfo> {
        if is_live_stream_offline(&first_err) {
            if upcoming_slate(video_id).is_none_or(|s| s.start_time.is_none() || s.subtitle_text.is_none()) {
                let _ = fetch_web_upcoming_slate(video_id);
            }
            return Err(first_err);
        }
        if ytdlp_path().is_none() {
            return Err(first_err);
        }
        ytdlp_streams(video_id).map_err(|e2| anyhow!("{first_err}\n{e2}"))
    };
    match mode.as_str() {
        "ytdlp" => ytdlp_streams(video_id),
        "tv" => tv(video_id)
            .or_else(|e| visionos(video_id).map_err(|e2| anyhow!("{e}\n{e2}")))
            .or_else(|e| ios(video_id).map_err(|e2| anyhow!("{e}\n{e2}")))
            .or_else(fallback_ytdlp),
        // a chosen client first, the other built-in one if it fails
        "visionos" | "innertube" => visionos(video_id)
            .or_else(|e| ios(video_id).map_err(|e2| anyhow!("{e}\n{e2}")))
            .or_else(|e| android_vr(video_id).map_err(|e2| anyhow!("{e}\n{e2}")))
            .or_else(fallback_ytdlp),
        "android_vr" => android_vr(video_id)
            .and_then(|i| if i.video.is_empty() && i.hls_url.is_none() { Err(anyhow!("Android VR returned no playable formats")) } else { Ok(i) })
            .or_else(|e| visionos(video_id).map_err(|e2| anyhow!("{e}\n{e2}")))
            .or_else(|e| ios(video_id).map_err(|e2| anyhow!("{e}\n{e2}")))
            .or_else(fallback_ytdlp),
        _ => {
            // The visionOS client hands out an HLS manifest that needs neither a
            // PO token nor JS challenge solving: fast, and works signed out.
            // Signed in, the TV client plays as the account (no bot check, and
            // age-restricted videos play), but YouTube refuses its stream URLs
            // for the first few seconds after handing them out, so it steps in
            // only when visionOS fails. The view reaches the account either way.
            // Anonymous, it is one more fallback further down.
            let signed_in = crate::api::auth::signed_in();
            // "Prefer AV1" cannot be honored by the Apple clients: their HLS
            // manifests carry AVC/HEVC variants only. Signed out, Android VR
            // returns adaptive formats, AV1 included, so ask it first. Signed in,
            // keep the account path below: the TV client plays as the account.
            // A non-AV1 answer is kept and reused later instead of asking twice.
            let mut av1_probe: Option<Result<StreamInfo>> = None;
            if !signed_in && crate::store::settings_snapshot().codec_pref == "av1" {
                match android_vr(video_id) {
                    Ok(info) if has_video_codec(&info, "av1") => return Ok(info),
                    other => av1_probe = Some(other),
                }
            }
            let t = std::time::Instant::now();
            let vision = visionos(video_id);
            if crate::perf::on() {
                match &vision {
                    Ok(i) => eprintln!("[streams] visionos ok in {:?}: {} variants, hls={:?}", t.elapsed(), i.video.len(), i.hls_url.as_deref().map(|u| &u[..u.len().min(80)])),
                    Err(e) => eprintln!("[streams] visionos failed in {:?}: {e}", t.elapsed()),
                }
            }
            let mut vision_err = match vision {
                Ok(info) => return Ok(info),
                Err(e) if is_live_stream_offline(&e) => {
                    if upcoming_slate(video_id).is_none_or(|s| s.start_time.is_none() || s.subtitle_text.is_none()) {
                        let _ = fetch_web_upcoming_slate(video_id);
                    }
                    return Err(e);
                }
                Err(e) => e,
            };
            if signed_in {
                match tv(video_id) {
                    Ok(info) => return Ok(info),
                    Err(e) => {
                        if crate::perf::on() {
                            eprintln!("[streams] tv failed: {e}");
                        }
                        vision_err = anyhow!("{vision_err}\n{e}");
                    }
                }
            }
            // videos made for kids (YouTube Kids) are refused to visionOS and
            // Android VR, but the iOS client serves the same kind of HLS manifest
            let vision_err = match ios(video_id) {
                Ok(info) => return Ok(info),
                Err(e) => anyhow!("{vision_err}\n{e}"),
            };
            // the Android client often serves only the 360p muxed file: keep that
            // as a last resort behind TV, yt-dlp and Android VR
            let (android_low, vision_err) = match android(video_id) {
                Ok(info) if !info.video.is_empty() || info.hls_url.is_some() => return Ok(info),
                Ok(info) => (Some(info), vision_err),
                Err(e) => (None, anyhow!("{vision_err}\n{e}")),
            };
            let vision_err = if signed_in {
                vision_err
            } else {
                match tv(video_id) {
                    Ok(info) => return Ok(info),
                    Err(e) => anyhow!("{vision_err}\n{e}"),
                }
            };
            let id = video_id.to_string();
            let vr = std::thread::spawn(move || av1_probe.unwrap_or_else(|| android_vr(&id)));
            let yd = ytdlp_streams(video_id);
            let vr = vr.join().unwrap_or_else(|_| Err(anyhow!("innertube thread panicked")));
            match (yd, vr) {
                (Ok(mut y), Ok(v)) => {
                    if y.storyboard.is_none() {
                        y.storyboard = v.storyboard;
                    }
                    if !v.captions.is_empty() {
                        y.captions = v.captions;
                    }
                    Ok(y)
                }
                (Ok(y), Err(_)) => Ok(y),
                // without yt-dlp, Innertube formats are the best we have
                (Err(_), Ok(v)) if !v.video.is_empty() || v.hls_url.is_some() => Ok(v),
                (Err(e1), Ok(_)) => Err(anyhow!("{vision_err}\nyt-dlp: {e1}")),
                (Err(e1), Err(e2)) => Err(anyhow!("{vision_err}\nyt-dlp: {e1}\nInnertube: {e2}")),
            }
            .or_else(|e| android_low.ok_or(e))
        }
    }
}

type Cache = std::collections::HashMap<String, (StreamInfo, std::time::Instant)>;

fn cache() -> &'static parking_lot::Mutex<Cache> {
    static C: std::sync::OnceLock<parking_lot::Mutex<Cache>> = std::sync::OnceLock::new();
    C.get_or_init(Default::default)
}

fn quality_cache() -> &'static parking_lot::Mutex<std::collections::HashMap<String, String>> {
    static Q: std::sync::OnceLock<parking_lot::Mutex<std::collections::HashMap<String, String>>> = std::sync::OnceLock::new();
    Q.get_or_init(Default::default)
}

fn format_quality_height(h: u32) -> String {
    if h >= 4320 {
        "8K".into()
    } else if h >= 2160 {
        "4K".into()
    } else {
        format!("{h}p")
    }
}

/// Highest playable video resolution label (e.g. "4K", "1440p", "1080p") in `info`.
pub fn max_quality_from_info(info: &StreamInfo) -> Option<String> {
    let max_h = info
        .video
        .iter()
        .chain(info.muxed.iter())
        .map(|f| f.height)
        .max()
        .filter(|&h| h > 0)?;
    Some(format_quality_height(max_h))
}

/// Fast O(1) lookup for a video's highest playable online resolution, if already known.
pub fn cached_max_quality(id: &str) -> Option<String> {
    if let Some(q) = quality_cache().lock().get(id).cloned() {
        return Some(q);
    }
    if let Some(info) = cache_get(id)
        && let Some(q) = max_quality_from_info(&info)
    {
        quality_cache().lock().insert(id.to_string(), q.clone());
        return Some(q);
    }
    None
}

/// Lightweight background probe to discover a video's highest playable online quality.
pub fn probe_max_quality(video_id: &str) -> Option<String> {
    if let Some(q) = cached_max_quality(video_id) {
        return Some(q);
    }
    if crate::offline::is_network_offline() {
        return None;
    }
    let info = android_vr(video_id)
        .ok()
        .filter(|i| !i.video.is_empty() || !i.muxed.is_empty())
        .or_else(|| {
            let mut v = visionos(video_id).ok()?;
            ensure_hls_variants(video_id, &mut v);
            Some(v)
        })?;
    let q = max_quality_from_info(&info)?;
    let mut qc = quality_cache().lock();
    if qc.len() >= 4000 {
        qc.clear();
    }
    qc.insert(video_id.to_string(), q.clone());
    Some(q)
}

const CACHE_TTL: std::time::Duration = std::time::Duration::from_secs(4 * 3600);

fn cache_get(id: &str) -> Option<StreamInfo> {
    if crate::incognito::active() {
        return None;
    }
    let c = cache().lock();
    c.get(id).filter(|(_, t)| t.elapsed() < CACHE_TTL && !c.is_empty()).map(|(i, _)| i.clone())
}

fn cache_put(id: &str, info: &StreamInfo) {
    if info.is_live || crate::incognito::active() {
        return; // live manifests expire quickly; incognito never populates shared cache
    }
    if let Some(q) = max_quality_from_info(info) {
        quality_cache().lock().insert(id.to_string(), q);
    }
    let mut c = cache().lock();
    c.retain(|_, (_, t)| t.elapsed() < CACHE_TTL);
    c.insert(id.to_string(), (info.clone(), std::time::Instant::now()));
}

/// Removes a cached entry (e.g. after its URLs failed to play).
/// Forgets every resolved stream (after switching the playback client).
fn short_meta_cache() -> &'static parking_lot::Mutex<std::collections::HashMap<String, (Option<String>, Option<i64>)>> {
    static C: std::sync::OnceLock<parking_lot::Mutex<std::collections::HashMap<String, (Option<String>, Option<i64>)>>> =
        std::sync::OnceLock::new();
    C.get_or_init(Default::default)
}

/// Fast O(1) lookup for a Short's cached `(views_text, published_ts)`.
pub fn cached_short_meta(id: &str) -> Option<(Option<String>, Option<i64>)> {
    short_meta_cache().lock().get(id).cloned()
}

/// Lightweight background probe to fetch a Short's upload timestamp and view count.
pub fn probe_short_meta(video_id: &str) -> Option<(Option<String>, Option<i64>)> {
    if let Some(m) = cached_short_meta(video_id) {
        return Some(m);
    }
    if crate::offline::is_network_offline() {
        return None;
    }
    let s = crate::store::settings_snapshot();
    let body = json!({
        "videoId": video_id,
        "contentCheckOk": true,
        "racyCheckOk": true,
        "context": { "client": {
            "clientName": "WEB",
            "clientVersion": "2.20260101.00.00",
            "hl": s.language,
            "gl": s.region,
        }},
    });
    let headers = [
        ("User-Agent", crate::api::http::BROWSER_UA),
        ("X-YouTube-Client-Name", "1"),
        ("X-YouTube-Client-Version", "2.20260101.00.00"),
        ("Origin", "https://www.youtube.com"),
    ];
    let r = http::post_json("https://www.youtube.com/youtubei/v1/player?prettyPrint=false", &body, &headers).ok()?;
    let pub_ts = r
        .pointer("/microformat/playerMicroformatRenderer/publishDate")
        .or_else(|| r.pointer("/microformat/playerMicroformatRenderer/uploadDate"))
        .and_then(Value::as_str)
        .and_then(|d| {
            chrono::DateTime::parse_from_rfc3339(d)
                .ok()
                .map(|dt| dt.timestamp())
                .or_else(|| {
                    chrono::NaiveDate::parse_from_str(d, "%Y-%m-%d")
                        .ok()
                        .and_then(|nd| nd.and_hms_opt(12, 0, 0))
                        .map(|ndt| ndt.and_utc().timestamp())
                })
        });
    let views = r
        .pointer("/videoDetails/viewCount")
        .and_then(Value::as_str)
        .and_then(|v| v.parse::<u64>().ok())
        .map(|n| format!("{} {}", compact_number(n), crate::i18n::t("views")));
    let meta = (views, pub_ts);
    let mut cache = short_meta_cache().lock();
    if cache.len() >= 4000 {
        cache.clear();
    }
    cache.insert(video_id.to_string(), meta.clone());
    Some(meta)
}

fn upcoming_cache() -> &'static parking_lot::Mutex<std::collections::HashMap<String, UpcomingSlate>> {
    static C: std::sync::OnceLock<parking_lot::Mutex<std::collections::HashMap<String, UpcomingSlate>>> = std::sync::OnceLock::new();
    C.get_or_init(Default::default)
}

fn not_upcoming_cache() -> &'static parking_lot::Mutex<std::collections::HashSet<String>> {
    static C: std::sync::OnceLock<parking_lot::Mutex<std::collections::HashSet<String>>> = std::sync::OnceLock::new();
    C.get_or_init(Default::default)
}

/// Returns the cached upcoming-stream slate for `id`, if YouTube reported `LIVE_STREAM_OFFLINE`.
pub fn upcoming_slate(id: &str) -> Option<UpcomingSlate> {
    upcoming_cache().lock().get(id).cloned()
}

/// Returns true if the Player API already confirmed that `id` is NOT (or no longer) upcoming.
pub fn is_confirmed_not_upcoming(id: &str) -> bool {
    not_upcoming_cache().lock().contains(id)
}

/// Records that `id` has already aired / is no longer upcoming, evicting any stale upcoming slate.
pub fn mark_not_upcoming(id: &str) {
    if id.is_empty() {
        return;
    }
    upcoming_cache().lock().remove(id);
    let mut set = not_upcoming_cache().lock();
    if set.len() > 1000 {
        set.clear();
    }
    set.insert(id.to_string());
}

/// Removes a cached upcoming-stream slate once a video becomes playable.
pub fn clear_upcoming_slate(id: &str) {
    mark_not_upcoming(id);
}

fn store_upcoming_slate(id: &str, slate: UpcomingSlate) {
    not_upcoming_cache().lock().remove(id);
    let mut map = upcoming_cache().lock();
    if map.len() > 200 {
        map.clear();
    }
    let replace = match map.get(id) {
        None => true,
        Some(prev) => (slate.start_time.is_some() && prev.start_time.is_none())
            || (slate.subtitle_text.is_some() && prev.subtitle_text.is_none())
            || (slate.is_premiere && !prev.is_premiere),
    };
    if replace {
        map.insert(id.to_string(), slate);
    }
}

/// Returns true when a `/youtubei/v1/player` response carries valid `videoDetails`
/// and proves the video is no longer upcoming (already aired, live, or ended).
fn player_confirms_not_upcoming(r: &Value) -> bool {
    r.pointer("/videoDetails/videoId").and_then(Value::as_str).is_some()
        && parse_upcoming_slate(r, None).is_none()
}

fn parse_upcoming_slate(r: &Value, fallback_id: Option<&str>) -> Option<UpcomingSlate> {
    let status = r.pointer("/playabilityStatus/status").and_then(Value::as_str).unwrap_or("");
    let slate = r.pointer("/playabilityStatus/liveStreamability/liveStreamabilityRenderer/offlineSlate/liveStreamOfflineSlateRenderer");
    let is_upcoming_detail = r.pointer("/videoDetails/isUpcoming").and_then(Value::as_bool).unwrap_or(false);
    if status != "LIVE_STREAM_OFFLINE" && slate.is_none() && !is_upcoming_detail {
        return None;
    }
    let vid = r
        .pointer("/videoDetails/videoId")
        .and_then(Value::as_str)
        .or(fallback_id)
        .unwrap_or("");
    let start_time = slate
        .and_then(|s| s.get("scheduledStartTime"))
        .and_then(|v| v.as_str().and_then(|x| x.parse::<i64>().ok()).or_else(|| v.as_i64()))
        .or_else(|| {
            r.pointer("/microformat/playerMicroformatRenderer/liveBroadcastDetails/startTimestamp")
                .and_then(Value::as_str)
                .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
                .map(|dt| dt.timestamp())
        });
    let reason = r
        .pointer("/playabilityStatus/reason")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let main_text = slate
        .and_then(|s| s.get("mainText"))
        .map(text)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .or(reason);
    let subtitle_text = slate
        .and_then(|s| s.get("subtitleText"))
        .map(text)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let thumbnail = slate
        .and_then(|s| s.get("thumbnail"))
        .and_then(best_thumb)
        .or_else(|| r.pointer("/videoDetails/thumbnail").and_then(best_thumb))
        .unwrap_or_else(|| if !vid.is_empty() { super::innertube::default_thumb(vid) } else { String::new() });
    // Language-independent check: a Premiere is a pre-uploaded video with known lengthSeconds > 0,
    // whereas a scheduled livestream has lengthSeconds == 0 (or absent). Fall back to slate text.
    let length_secs = r
        .pointer("/videoDetails/lengthSeconds")
        .and_then(|v| v.as_str().and_then(|x| x.parse::<u64>().ok()).or_else(|| v.as_u64()));
    let is_premiere = length_secs.is_some_and(|secs| secs > 0)
        || main_text.as_deref().is_some_and(super::innertube::is_premiere_label)
        || subtitle_text.as_deref().is_some_and(super::innertube::is_premiere_label);
    Some(UpcomingSlate {
        start_time,
        main_text,
        subtitle_text,
        thumbnail,
        is_premiere,
    })
}

pub fn fetch_web_upcoming_slate(video_id: &str) -> Option<UpcomingSlate> {
    let s = crate::store::settings_snapshot();
    let utc_offset_minutes = chrono::Local::now().offset().local_minus_utc() / 60;
    let body = json!({
        "videoId": video_id,
        "contentCheckOk": true,
        "racyCheckOk": true,
        "context": { "client": {
            "clientName": "WEB",
            "clientVersion": super::innertube::WEB_VERSION,
            "hl": s.language,
            "gl": s.region,
            "utcOffsetMinutes": utc_offset_minutes,
        }},
    });
    let headers = [
        ("User-Agent", crate::api::http::BROWSER_UA),
        ("X-YouTube-Client-Name", "1"),
        ("X-YouTube-Client-Version", super::innertube::WEB_VERSION),
        ("Origin", "https://www.youtube.com"),
    ];
    let r = http::post_json("https://www.youtube.com/youtubei/v1/player?prettyPrint=false", &body, &headers).ok()?;
    if let Some(slate) = parse_upcoming_slate(&r, Some(video_id)) {
        store_upcoming_slate(video_id, slate.clone());
        Some(slate)
    } else {
        if player_confirms_not_upcoming(&r) {
            mark_not_upcoming(video_id);
        }
        None
    }
}

fn is_live_stream_offline(err: &anyhow::Error) -> bool {
    err.to_string().contains("LIVE_STREAM_OFFLINE")
}

pub fn clear_cache() {
    cache().lock().clear();
    upcoming_cache().lock().clear();
    quality_cache().lock().clear();
    short_meta_cache().lock().clear();
    crate::player::shorts_preload::clear();
    crate::player::proxy::clear_caches();
}

pub fn invalidate(id: &str) {
    cache().lock().remove(id);
    upcoming_cache().lock().remove(id);
}

fn inflight_lock(id: &str) -> std::sync::Arc<parking_lot::Mutex<()>> {
    static L: std::sync::OnceLock<parking_lot::Mutex<std::collections::HashMap<String, std::sync::Arc<parking_lot::Mutex<()>>>>> =
        std::sync::OnceLock::new();
    let mut m = L.get_or_init(Default::default).lock();
    if m.len() > 200 {
        m.retain(|_, v| std::sync::Arc::strong_count(v) > 1);
    }
    m.entry(id.to_string()).or_default().clone()
}

/// Anonymous visitor id. Player requests carrying one are far less likely to be
/// answered with "Sign in to confirm you're not a bot". Cached for the session.
pub fn visitor_data() -> Option<String> {
    use parking_lot::Mutex;
    static VD: Mutex<Option<(String, std::time::Instant)>> = Mutex::new(None);
    if let Some((v, t)) = VD.lock().clone()
        && t.elapsed() < std::time::Duration::from_secs(6 * 3600) {
            return Some(v);
        }
    let body = json!({ "context": { "client": { "clientName": "WEB", "clientVersion": crate::api::innertube::WEB_VERSION, "hl": "en", "gl": "US" } } });
    let r = http::post_json("https://www.youtube.com/youtubei/v1/visitor_id?prettyPrint=false", &body, &[]).ok()?;
    let v = r.pointer("/responseContext/visitorData")?.as_str()?.to_string();
    *VD.lock() = Some((v.clone(), std::time::Instant::now()));
    Some(v)
}

const VISION_VERSION: &str = "1.02";
const VISION_UA: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 15_7_3) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/26.0 Safari/605.1.15";

const IOS_VERSION: &str = "20.10.4";
const IOS_UA: &str = "com.google.ios.youtube/20.10.4 (iPhone16,2; U; CPU iOS 18_3_2 like Mac OS X;)";

/// An Apple Innertube client whose player response carries a usable HLS manifest.
struct HlsClient {
    label: &'static str,
    source: &'static str,
    id: &'static str,
    version: &'static str,
    ua: &'static str,
    client: Value,
    /// iOS leaves the HLS manifest out of responses tied to the app's visitor id
    visitor: bool,
}

/// visionOS client: metadata, captions and storyboard from the player
/// response, playback from its HLS manifest (variants up to 4K with separate
/// audio renditions).
fn visionos(video_id: &str) -> Result<StreamInfo> {
    hls_client(video_id, HlsClient {
        label: "visionOS",
        source: "visionos",
        id: "101",
        version: VISION_VERSION,
        ua: VISION_UA,
        client: json!({
            "clientName": "VISIONOS", "clientVersion": VISION_VERSION,
            "deviceMake": "Apple", "deviceModel": "RealityDevice17,1",
            "osName": "visionOS", "osVersion": "26.5.23O471",
        }),
        visitor: true,
    })
}

/// iOS client: the same HLS playback as visionOS, and it also plays videos
/// made for kids, which visionOS and Android VR refuse.
/// The iOS client's HLS master playlist for a video (used to download videos
/// made for kids, which yt-dlp gets no formats for).
pub fn ios_hls_manifest(video_id: &str) -> Result<String> {
    ios(video_id)?.hls_url.ok_or_else(|| anyhow!("iOS: no HLS manifest"))
}

fn ios(video_id: &str) -> Result<StreamInfo> {
    hls_client(video_id, HlsClient {
        label: "iOS",
        source: "ios",
        id: "5",
        version: IOS_VERSION,
        ua: IOS_UA,
        client: json!({
            "clientName": "IOS", "clientVersion": IOS_VERSION,
            "deviceMake": "Apple", "deviceModel": "iPhone16,2",
            "osName": "iPhone", "osVersion": "18.3.2.22D82",
        }),
        visitor: false,
    })
}

/// The visitor id that last got the iOS client an HLS manifest. YouTube puts
/// some visitors in a SABR-only experiment that leaves the manifest out, so a
/// visitor that works is kept.
static IOS_VISITOR: parking_lot::Mutex<String> = parking_lot::Mutex::new(String::new());

fn hls_client(video_id: &str, c: HlsClient) -> Result<StreamInfo> {
    let s = crate::store::settings_snapshot();
    let label = c.label;
    let call = |vd: &str| -> Result<Value> {
        let mut client = c.client.clone();
        client["userAgent"] = json!(c.ua);
        client["hl"] = json!(s.language);
        client["gl"] = json!(s.region);
        if !vd.is_empty() {
            client["visitorData"] = json!(vd);
        }
        let body = json!({
            "videoId": video_id,
            "contentCheckOk": true,
            "racyCheckOk": true,
            "context": { "client": client }
        });
        let mut headers = vec![
            ("User-Agent", c.ua),
            ("X-YouTube-Client-Name", c.id),
            ("X-YouTube-Client-Version", c.version),
            ("Origin", "https://www.youtube.com"),
        ];
        if !vd.is_empty() {
            headers.push(("X-Goog-Visitor-Id", vd));
        }
        let r = http::post_json("https://www.youtube.com/youtubei/v1/player?prettyPrint=false", &body, &headers)?;
        if let Some(err) = playability_error(&r, Some(label)) {
            return Err(err);
        }
        Ok(r)
    };
    let has_hls = |r: &Value| r.pointer("/streamingData/hlsManifestUrl").is_some();
    let r = if c.visitor {
        call(&visitor_data().unwrap_or_default())?
    } else {
        // Try the kept visitor first, then at most one fresh visitor so SABR-only
        // or restricted videos do not burn 5 sequential HTTP POSTs before fallback.
        let mut last = None;
        for attempt in 0..2 {
            let kept = IOS_VISITOR.lock().clone();
            let vd = if attempt == 0 && !kept.is_empty() { kept.clone() } else { String::new() };
            let r = call(&vd)?;
            if has_hls(&r) {
                if vd.is_empty()
                    && let Some(v) = r.pointer("/responseContext/visitorData").and_then(Value::as_str) {
                        *IOS_VISITOR.lock() = v.to_string();
                    }
                last = Some(r);
                break;
            }
            if !kept.is_empty() && vd == kept {
                IOS_VISITOR.lock().clear();
            }
            last = Some(r);
            if vd.is_empty() {
                break;
            }
        }
        last.ok_or_else(|| anyhow!("{label}: no response"))?
    };
    let mut info = parse_player(&r);
    let hls = info.hls_url.clone().ok_or_else(|| anyhow!("{label}: no HLS manifest"))?;
    // adaptive URLs from this client need a PO token; only the HLS path is usable
    info.audio.clear();
    info.muxed.clear();
    let (video, audio, hls_orig_lang) = match hls_variants(video_id, &hls, !info.is_live) {
        Ok(v) => v,
        // a manifest whose audio playlist is gone plays without sound: try another client
        Err(e) if e.to_string().starts_with("HLS audio") => return Err(anyhow!("{label}: {e}")),
        Err(_) => Default::default(),
    };
    info.video = video;
    // audio renditions (dubbed tracks): only names, the proxy picks the playlist
    info.audio = audio;
    if info.original_language.is_none() {
        info.original_language = hls_orig_lang;
    }
    info.hls_only = true;
    info.source = c.source;
    Ok(info)
}

/// Populates `info.video` (and `info.audio` / `info.original_language`) from `info.hls_url`
/// whenever playback uses HLS (e.g. live streams or HLS-only VOD responses from TV, Android,
/// Android VR, or yt-dlp) and no direct video variants were parsed yet, so the Quality menu
/// lists every available resolution and `playback_stream()` routes through the HLS proxy.
fn ensure_hls_variants(video_id: &str, info: &mut StreamInfo) {
    let had_no_direct_video = info.video.is_empty() && info.muxed.is_empty();
    let uses_hls = info.is_live || info.hls_only || had_no_direct_video;
    if !uses_hls || !info.video.is_empty() {
        return;
    }
    let Some(hls) = info.hls_url.clone() else { return };
    if !info.is_live && had_no_direct_video {
        info.hls_only = true;
    }
    if let Ok((video, audio, orig_lang)) = hls_variants(video_id, &hls, !info.is_live) {
        if !video.is_empty() {
            info.video = video;
        }
        if info.audio.is_empty() && !audio.is_empty() {
            info.audio = audio;
        }
        if info.original_language.is_none() {
            info.original_language = orig_lang;
        }
    }
}

/// Parses an HLS master playlist's video variants and audio renditions.
fn parse_hls_master(text: &str) -> (Vec<StreamFormat>, Vec<StreamFormat>, Option<String>) {
    let attr = |l: &str, k: &str| -> Option<String> {
        let rest = l.split(&format!("{k}=")).nth(1)?;
        Some(if let Some(q) = rest.strip_prefix('"') { q.split('"').next()?.to_string() } else { rest.split(',').next()?.trim().to_string() })
    };
    let mut out: Vec<StreamFormat> = Vec::new();
    let mut audio: Vec<StreamFormat> = Vec::new();
    let mut hls_orig_lang: Option<String> = None;
    let mut lines = text.lines();
    while let Some(raw) = lines.next() {
        let l = raw.trim();
        if l.starts_with("#EXT-X-MEDIA") && l.contains("TYPE=AUDIO") {
            let lang_code = attr(l, "LANGUAGE").and_then(|c| clean_lang(&c)).unwrap_or_default();
            let media_name = hls_media_name(l);
            let is_orig = l.contains("acont=original")
                || l.contains("acont%3Doriginal")
                || media_name.as_deref().map(is_original_audio_label).unwrap_or(false);
            if is_orig && !lang_code.is_empty() && hls_orig_lang.is_none() {
                hls_orig_lang = Some(lang_code.clone());
            }
            if let Some(name) = media_name
                && !audio.iter().any(|a| a.audio_language.as_deref() == Some(name.as_str())) {
                    audio.push(StreamFormat {
                        mime: "audio/hls".into(),
                        is_audio: true,
                        audio_default: is_orig,
                        // the rendition's language code
                        quality_label: lang_code.clone(),
                        audio_language: Some(name),
                        audio_lang_code: (!lang_code.is_empty()).then_some(lang_code),
                        ..Default::default()
                    });
                }
            continue;
        }
        if !l.starts_with("#EXT-X-STREAM-INF") {
            continue;
        }
        let Some(url) = lines.by_ref().map(str::trim).find(|u| !u.is_empty() && !u.starts_with('#')) else { break };
        let (w, h) = attr(l, "RESOLUTION")
            .and_then(|r| {
                let (w, h) = r.split_once('x').or_else(|| r.split_once('X'))?;
                Some((w.trim().parse().ok()?, h.trim().parse().ok()?))
            })
            .unwrap_or((0, 0));
        let fps = attr(l, "FRAME-RATE").and_then(|f| f.parse::<f64>().ok()).unwrap_or(0.0).round() as u32;
        let bitrate = attr(l, "BANDWIDTH").and_then(|b| b.parse().ok()).unwrap_or(0);
        let class = quality_class(w, h);
        let codecs = attr(l, "CODECS").unwrap_or_default();
        // one entry per quality: keep SDR over HDR, then the higher-bitrate variant
        if let Some(e) = out.iter_mut().find(|e| quality_class(e.width, e.height) == class && e.fps == fps) {
            let key = |c: &str, b: u64| (!is_hdr_codecs(c), b);
            if key(&codecs, bitrate) > key(&e.codecs, e.bitrate) {
                e.bitrate = bitrate;
                e.url = url.to_string();
                e.codecs = codecs;
            }
            continue;
        }
        out.push(StreamFormat {
            itag: 0,
            url: url.to_string(),
            mime: "application/vnd.apple.mpegurl".into(),
            codecs,
            bitrate,
            width: w,
            height: h,
            fps,
            quality_label: format!("{class}p{}", if fps > 30 { fps.to_string() } else { String::new() }),
            ..Default::default()
        });
    }
    let orig_lang = hls_orig_lang.or_else(|| {
        audio
            .iter()
            .find(|a| a.audio_default && !a.quality_label.is_empty())
            .or_else(|| {
                if audio.len() == 1 {
                    audio.first().filter(|a| !a.quality_label.is_empty())
                } else {
                    None
                }
            })
            .map(|a| a.quality_label.clone())
    });
    if audio.len() < 2 {
        audio.clear();
    }
    (out, audio, orig_lang)
}

/// The variants of an HLS master playlist, as formats for the quality menu,
/// plus its audio renditions (one per language, `audio_language` = display name).
fn hls_variants(video_id: &str, master_url: &str, vod: bool) -> Result<(Vec<StreamFormat>, Vec<StreamFormat>, Option<String>)> {
    let text = if let Some(cached) = vod.then(|| crate::player::proxy::cached_vod_playlist(master_url)).flatten() {
        cached.to_string()
    } else {
        http::get_text(master_url).or_else(|first| {
            if vod {
                Err(first)
            } else {
                // Live manifests occasionally fail on the first fetch; retry once so the quality menu still fills.
                std::thread::sleep(std::time::Duration::from_millis(150));
                http::get_text(master_url)
            }
        })?
    };
    if vod && text.contains("#EXT-X-STREAM-INF:") {
        crate::player::proxy::remember_vod_playlist(master_url, text.as_str().into());
    }
    crate::player::shorts_preload::remember_master(video_id, master_url, &text);
    let (out, audio, orig_lang) = parse_hls_master(&text);
    if vod {
        // YouTube sometimes serves a manifest whose audio playlists answer 404; mpv
        // then plays the picture silently
        let media: Vec<&str> = text.lines().filter(|l| l.starts_with("#EXT-X-MEDIA") && l.contains("TYPE=AUDIO") && l.contains("URI=\"")).collect();
        let probe = media
            .iter()
            .find(|l| l.contains("acont=original") || l.contains("acont%3Doriginal"))
            .or(media.first())
            .and_then(|l| l.split("URI=\"").nth(1)?.split('"').next());
        if let Some(uri) = probe {
            let resolved = if uri.starts_with("http://") || uri.starts_with("https://") {
                uri.to_string()
            } else {
                url::Url::parse(master_url)
                    .ok()
                    .and_then(|b| b.join(uri).ok())
                    .map(String::from)
                    .unwrap_or_else(|| uri.to_string())
            };
            match http::get_text(&resolved) {
                Ok(body) => {
                    // Cache the probed audio playlist so the local proxy serves it directly
                    // instead of fetching the same audio playlist a 2nd/3rd time (#711, #712).
                    crate::player::proxy::remember_vod_playlist(&resolved, body.into());
                }
                Err(e) => {
                    eprintln!("[streams] {video_id}: HLS audio playlist unusable: {e}");
                    return Err(anyhow!("HLS audio playlist unavailable"));
                }
            }
        }
    }
    Ok((out, audio, orig_lang))
}

/// NAME="..." of an #EXT-X-MEDIA line.
pub fn hls_media_name(l: &str) -> Option<String> {
    let rest = l.split(",NAME=\"").nth(1).or_else(|| l.split(":NAME=\"").nth(1))?;
    Some(rest.split('"').next()?.to_string())
}

/// Which HLS audio rendition to play: the user's pick, else the original
/// (when forced) or the interface-language dub, else the original.
pub fn hls_audio_choice(info: &StreamInfo, picked: Option<&str>) -> Option<String> {
    if info.audio.is_empty() {
        return None;
    }
    if let Some(p) = picked {
        return Some(p.to_string());
    }
    let st = crate::store::settings_snapshot();
    let original = info.audio.iter().find(|a| a.audio_default).and_then(|a| a.audio_language.clone());
    if !st.original_audio {
        let lang = st.language.to_lowercase();
        if let Some(a) = info.audio.iter().find(|a| {
            let code = a.quality_label.to_lowercase();
            !lang.is_empty() && (code == lang || code.starts_with(&format!("{lang}-")))
        }) {
            return a.audio_language.clone();
        }
    }
    original
}

fn android_vr(video_id: &str) -> Result<StreamInfo> {
    let s = crate::store::settings_snapshot();
    let vd = visitor_data().unwrap_or_default();
    let body = json!({
        "videoId": video_id,
        "contentCheckOk": true,
        "racyCheckOk": true,
        "context": { "client": {
            "clientName": "ANDROID_VR", "clientVersion": VR_VERSION,
            "deviceMake": "Oculus", "deviceModel": "Quest 3",
            "androidSdkVersion": 32, "osName": "Android", "osVersion": "12L",
            "hl": s.language, "gl": s.region, "visitorData": vd
        }}
    });
    let r = http::post_json(
        "https://www.youtube.com/youtubei/v1/player?prettyPrint=false",
        &body,
        &[("User-Agent", VR_UA), ("X-YouTube-Client-Name", "28"), ("X-YouTube-Client-Version", VR_VERSION), ("X-Goog-Visitor-Id", &vd)],
    )?;
    if let Some(err) = playability_error(&r, None) {
        return Err(err);
    }
    let mut info = parse_player(&r);
    info.source = "innertube";
    if !info.video.is_empty() && info.audio.is_empty() && info.muxed.is_empty() && info.hls_url.is_none() {
        eprintln!("[streams] Android VR: {video_id} has {} video formats but no audio", info.video.len());
        return Err(anyhow!("Android VR: no audio formats"));
    }
    Ok(info)
}

const ANDROID_VERSION: &str = "20.10.38";
const ANDROID_UA: &str = "com.google.android.youtube/20.10.38 (Linux; U; Android 11) gzip";

/// The YouTube Android app. Since late 2026 it is the one anonymous client still
/// served videos made for kids (iOS and visionOS get no manifest), though only
/// as a 360p file with sound.
fn android(video_id: &str) -> Result<StreamInfo> {
    let s = crate::store::settings_snapshot();
    let vd = visitor_data().unwrap_or_default();
    let body = json!({
        "videoId": video_id,
        "contentCheckOk": true,
        "racyCheckOk": true,
        "context": { "client": {
            "clientName": "ANDROID", "clientVersion": ANDROID_VERSION,
            "androidSdkVersion": 30, "osName": "Android", "osVersion": "11",
            "hl": s.language, "gl": s.region, "visitorData": vd
        }}
    });
    let r = http::post_json(
        "https://www.youtube.com/youtubei/v1/player?prettyPrint=false",
        &body,
        &[("User-Agent", ANDROID_UA), ("X-YouTube-Client-Name", "3"), ("X-YouTube-Client-Version", ANDROID_VERSION), ("X-Goog-Visitor-Id", &vd)],
    )?;
    if let Some(err) = playability_error(&r, Some("Android")) {
        return Err(err);
    }
    let mut info = parse_player(&r);
    // its separate video and audio need a PO token; the muxed file doesn't
    info.video.clear();
    info.audio.clear();
    info.source = "android";
    if info.muxed.is_empty() && info.hls_url.is_none() {
        return Err(anyhow!("Android: no playable formats"));
    }
    Ok(info)
}

pub(crate) const TV5_VERSION: &str = "5.20251120";
const TV5_UA: &str = "Mozilla/5.0 (SMART-TV; Linux; Tizen 2.4.0) AppleWebKit/538.1 (KHTML, like Gecko) Version/2.4.0 TV Safari/538.1";

/// TV client, as an older Samsung TV app build (the current 7.x build answers
/// "The page needs to be reloaded" outside the real app). It is the one client
/// that accepts the TV sign-in's token: signed in, YouTube skips the "not a bot"
/// check, plays age-restricted videos and counts the view for the account.
/// Its stream URLs carry `n` and signature challenges that `jsc` solves.
fn tv(video_id: &str) -> Result<StreamInfo> {
    let rt = crate::api::jsc::runtime();
    let token = crate::api::auth::access_token();
    let label = if token.is_some() { "TV (signed in)" } else { "TV" };
    let player = crate::api::jsc::player().map_err(|e| anyhow!("{label}: player script: {e}"))?;
    let t = std::time::Instant::now();
    let mut r = tv_player_response(video_id, token.as_deref(), player.sts)?;
    if let Some(err) = playability_error(&r, Some(label)) {
        return Err(err);
    }
    unlock_stream_urls(&mut r, &player).map_err(|e| anyhow!("{label}: {e}"))?;
    let mut info = parse_player(&r);
    info.source = if token.is_some() { "tv-account" } else { "tv" };
    if crate::perf::on() {
        eprintln!("[streams] {label} ok in {:?} via {}: {} video, {} audio formats", t.elapsed(), rt.describe(), info.video.len(), info.audio.len());
    }
    if info.video.is_empty() && info.muxed.is_empty() && info.hls_url.is_none() {
        return Err(anyhow!("{label}: no playable formats"));
    }
    if !info.video.is_empty() && info.audio.is_empty() && info.muxed.is_empty() && info.hls_url.is_none() {
        eprintln!("[streams] {label}: {video_id} has {} video formats but no audio", info.video.len());
        return Err(anyhow!("{label}: no audio formats"));
    }
    Ok(info)
}

/// The TV client's player response, as the account when a token is given.
/// Besides formats it carries the `playbackTracking` URLs the account's watch
/// history is reported to.
pub(crate) fn tv_player_response(video_id: &str, token: Option<&str>, sts: Option<u64>) -> Result<Value> {
    let s = crate::store::settings_snapshot();
    let vd = if token.is_none() {
        visitor_data().unwrap_or_default()
    } else {
        String::new()
    };
    let mut client = json!({
        "clientName": "TVHTML5", "clientVersion": TV5_VERSION,
        "deviceMake": "Samsung", "deviceModel": "UKS9800",
        "osName": "Tizen", "osVersion": "2.4.0",
        "userAgent": TV5_UA,
        "hl": s.language, "gl": s.region
    });
    if !vd.is_empty() {
        client["visitorData"] = json!(vd);
    }
    let body = json!({
        "videoId": video_id,
        "contentCheckOk": true,
        "racyCheckOk": true,
        "context": { "client": client },
        "playbackContext": { "contentPlaybackContext": { "signatureTimestamp": sts } }
    });
    let auth = token.map(|t| format!("Bearer {t}"));
    let mut headers = vec![
        ("User-Agent", TV5_UA),
        ("X-YouTube-Client-Name", "7"),
        ("X-YouTube-Client-Version", TV5_VERSION),
        ("Origin", "https://www.youtube.com"),
    ];
    if !vd.is_empty() {
        headers.push(("X-Goog-Visitor-Id", &vd));
    }
    if let Some(a) = &auth {
        headers.push(("Authorization", a));
    }
    http::post_json("https://www.youtube.com/youtubei/v1/player?prettyPrint=false", &body, &headers)
}

struct UnlockEntry {
    url: Url,
    n: Option<String>,
    sig: Option<(String, String)>,
}

fn parse_unlock_entry(f: &Value) -> Option<UnlockEntry> {
    let (url, sig) = match f.get("url").and_then(Value::as_str) {
        Some(u) => (u.to_string(), None),
        None => {
            let cipher = f.get("signatureCipher").and_then(Value::as_str)?;
            let q: std::collections::HashMap<String, String> =
                url::form_urlencoded::parse(cipher.as_bytes()).map(|(k, v)| (k.into_owned(), v.into_owned())).collect();
            let url = q.get("url")?.clone();
            let s = q.get("s")?.clone();
            let sp = q.get("sp").cloned().unwrap_or_else(|| "signature".into());
            (url, Some((s, sp)))
        }
    };
    let url = Url::parse(&url).ok()?;
    let n = url.query_pairs().find(|(k, _)| k == "n").map(|(_, v)| v.into_owned());
    Some(UnlockEntry { url, n, sig })
}

fn apply_solved_challenges(
    r: &mut Value,
    lists: &[&str],
    entries: Vec<Vec<Option<UnlockEntry>>>,
    solved: &crate::api::jsc::Solved,
) {
    for (list, entries) in lists.iter().zip(entries) {
        let Some(fs) = r.pointer_mut(&format!("/streamingData/{list}")).and_then(Value::as_array_mut) else { continue };
        for (f, e) in fs.iter_mut().zip(entries) {
            let Some(mut e) = e else { continue };
            let n_ok = match &e.n {
                Some(c) => match solved.n.get(c) {
                    Some(v) => {
                        let pairs: Vec<(String, String)> = e
                            .url
                            .query_pairs()
                            .map(|(k, val)| if k == "n" { (k.into_owned(), v.clone()) } else { (k.into_owned(), val.into_owned()) })
                            .collect();
                        e.url.query_pairs_mut().clear().extend_pairs(pairs);
                        true
                    }
                    None => false,
                },
                None => true,
            };
            let sig_ok = match &e.sig {
                Some((c, sp)) => match solved.sig.get(c) {
                    Some(v) => {
                        e.url.query_pairs_mut().append_pair(sp, v);
                        true
                    }
                    None => false,
                },
                None => true,
            };
            if let Some(obj) = f.as_object_mut() {
                // Both `n` and `signatureCipher` must be solved: YouTube answers unsolved `n`
                // URLs on TVHTML5 with HTTP 403, so keeping broken URLs would suppress fallback
                // to visionOS / iOS / yt-dlp and stall playback.
                if n_ok && sig_ok {
                    obj.insert("url".into(), json!(e.url.as_str()));
                } else {
                    eprintln!(
                        "[streams] dropped itag {} ({}): unsolved {}",
                        obj.get("itag").and_then(Value::as_u64).unwrap_or(0),
                        if obj.get("mimeType").and_then(Value::as_str).is_some_and(|m| m.starts_with("audio")) { "audio" } else { "video" },
                        match (n_ok, sig_ok) {
                            (false, false) => "n and signature challenges",
                            (false, true) => "n challenge",
                            _ => "signature challenge",
                        }
                    );
                    obj.remove("url");
                }
            }
        }
    }
}

/// Gives every format a usable `url`: solves the `n` parameter and, for formats
/// that only come as a `signatureCipher`, the signature. Formats whose challenge
/// could not be solved lose their URL and are skipped by `parse_format`.
fn unlock_stream_urls(r: &mut Value, player: &crate::api::jsc::Player) -> Result<()> {
    let lists = ["adaptiveFormats", "formats"];
    let mut entries: Vec<Vec<Option<UnlockEntry>>> = Vec::new();
    for list in lists {
        let fs = r.pointer(&format!("/streamingData/{list}")).and_then(Value::as_array).cloned().unwrap_or_default();
        entries.push(fs.iter().map(parse_unlock_entry).collect());
    }
    let n: Vec<String> = entries.iter().flatten().flatten().filter_map(|e| e.n.clone()).collect();
    let sig: Vec<String> = entries.iter().flatten().flatten().filter_map(|e| e.sig.as_ref().map(|s| s.0.clone())).collect();
    let solved = if n.is_empty() && sig.is_empty() { Default::default() } else { crate::api::jsc::solve(player, &n, &sig)? };
    apply_solved_challenges(r, &lists, entries, &solved);
    Ok(())
}

/// Returns an error when YouTube's `playabilityStatus` is not `OK`.
/// Keeps the machine-readable `status` (such as `LOGIN_REQUIRED`) alongside a
/// localized `reason` so `needs_sign_in` still triggers for non-English locales.
fn playability_error(r: &Value, label: Option<&str>) -> Option<anyhow::Error> {
    let status = r.pointer("/playabilityStatus/status").and_then(Value::as_str).unwrap_or("");
    if status == "OK" {
        return None;
    }
    if status == "LIVE_STREAM_OFFLINE"
        && let Some(vid) = r.pointer("/videoDetails/videoId").and_then(Value::as_str)
        && let Some(slate) = parse_upcoming_slate(r, Some(vid))
    {
        store_upcoming_slate(vid, slate);
    }
    let reason = r.pointer("/playabilityStatus/reason").and_then(Value::as_str).unwrap_or("");
    let detail = match (status.is_empty(), reason.is_empty()) {
        (_, true) => status.to_string(),
        (true, false) => reason.to_string(),
        (false, false) if reason.eq_ignore_ascii_case(status) => reason.to_string(),
        (false, false) => format!("{reason} ({status})"),
    };
    Some(match label {
        Some(l) => anyhow!("{l}: {detail}"),
        None => anyhow!("{detail}"),
    })
}

/// Extracts the exact byte size from a `googlevideo.com` URL's signed `clen` query parameter.
pub(crate) fn url_clen(raw_url: &str) -> Option<u64> {
    let (_, query) = raw_url.split_once('?')?;
    let query = query.split('#').next().unwrap_or(query);
    query
        .split('&')
        .find_map(|kv| kv.strip_prefix("clen="))
        .and_then(|v| v.parse::<u64>().ok())
        .filter(|&n| n > 0)
}

fn parse_format(f: &Value) -> Option<StreamFormat> {
    let url = f.get("url")?.as_str()?.to_string();
    let content_length = f
        .get("contentLength")
        .and_then(Value::as_str)
        .and_then(|c| c.parse::<u64>().ok())
        .filter(|&n| n > 0)
        .or_else(|| url_clen(&url));
    let mime_full = f.get("mimeType").and_then(Value::as_str).unwrap_or("");
    let (mime, codecs) = match mime_full.split_once(';') {
        Some((m, c)) => (
            m.trim().to_string(),
            c.trim().trim_start_matches("codecs=").trim_matches('"').to_string(),
        ),
        None => (mime_full.to_string(), String::new()),
    };
    let is_audio = mime.starts_with("audio");
    Some(StreamFormat {
        itag: f.get("itag").and_then(Value::as_u64).unwrap_or(0) as u32,
        url,
        is_audio,
        bitrate: f.get("bitrate").and_then(Value::as_u64).unwrap_or(0),
        width: f.get("width").and_then(Value::as_u64).unwrap_or(0) as u32,
        height: f.get("height").and_then(Value::as_u64).unwrap_or(0) as u32,
        fps: f.get("fps").and_then(Value::as_u64).unwrap_or(0) as u32,
        quality_label: f.get("qualityLabel").and_then(Value::as_str).unwrap_or("").to_string(),
        audio_language: f
            .pointer("/audioTrack/displayName")
            .and_then(Value::as_str)
            .map(str::to_string),
        audio_lang_code: f
            .pointer("/audioTrack/id")
            .and_then(Value::as_str)
            .and_then(|id| id.split('.').next())
            .and_then(clean_lang),
        audio_default: f.pointer("/audioTrack/audioIsDefault").and_then(Value::as_bool).unwrap_or(true),
        content_length,
        is_muxed: false,
        mime,
        codecs,
    })
}

/// Returns true if an audio track display name marks YouTube's original track
/// across localized UI languages (English, Turkish, Russian, CJK, Arabic, etc.).
pub fn is_original_audio_label(name: &str) -> bool {
    let lower = name.to_lowercase();
    lower.contains("original")
        || lower.contains("orijinal")
        || lower.contains("(orig)")
        || lower.contains("оригинал")
        || lower.contains("原声")
        || lower.contains("オリジナル")
        || lower.contains("원본")
        || lower.contains("الأصلية")
}

/// Validates and normalizes an ISO language code, rejecting placeholders like `"und"` or `"zxx"`.
fn clean_lang(code: &str) -> Option<String> {
    let c = code.trim().trim_end_matches("-orig").trim();
    if c.is_empty() {
        return None;
    }
    let low = c.to_ascii_lowercase();
    if matches!(low.as_str(), "und" | "zxx" | "mul" | "qaa" | "none" | "unknown") {
        return None;
    }
    Some(c.to_string())
}

fn extract_xtag_lang(xtags: &str) -> Option<String> {
    xtags
        .split(':')
        .find_map(|part| part.strip_prefix("lang="))
        .and_then(clean_lang)
}

fn extract_innertube_original_lang(r: &Value) -> Option<String> {
    if let Some(sd) = r.get("streamingData") {
        let formats = sd
            .get("adaptiveFormats")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .chain(sd.get("formats").and_then(Value::as_array).into_iter().flatten());

        let mut default_lang: Option<String> = None;
        for f in formats {
            let mime = f.get("mimeType").and_then(Value::as_str).unwrap_or("");
            if !mime.starts_with("audio") {
                continue;
            }
            let xtags = f.get("xtags").and_then(Value::as_str).unwrap_or("");
            let track_id = f.pointer("/audioTrack/id").and_then(Value::as_str).unwrap_or("");
            let display = f.pointer("/audioTrack/displayName").and_then(Value::as_str).unwrap_or("");
            let is_default = f.pointer("/audioTrack/audioIsDefault").and_then(Value::as_bool).unwrap_or(false);
            let is_auto_dub = f.pointer("/audioTrack/isAutoDubbed").and_then(Value::as_bool).unwrap_or(false);

            let lang = track_id
                .split('.')
                .next()
                .and_then(clean_lang)
                .or_else(|| extract_xtag_lang(xtags));

            let Some(lang) = lang else { continue };

            if xtags.contains("acont=original")
                || is_original_audio_label(display)
                || track_id.ends_with(".4")
            {
                return Some(lang);
            }
            if is_default && !is_auto_dub && default_lang.is_none() {
                default_lang = Some(lang);
            }
        }
        if default_lang.is_some() {
            return default_lang;
        }
    }

    if let Some(tracks) = r
        .pointer("/captions/playerCaptionsTracklistRenderer/audioTracks")
        .and_then(Value::as_array)
    {
        // Prefer canonical original audio track (suffix ".4") over localized defaultAudioTrackIndex
        if let Some(lang) = tracks.iter().find_map(|tr| {
            let id = tr.get("audioTrackId").and_then(Value::as_str)?;
            id.ends_with(".4").then(|| id.split('.').next()).flatten().and_then(clean_lang)
        }) {
            return Some(lang);
        }
        if tracks.len() == 1
            && let Some(lang) = tracks[0]
                .get("audioTrackId")
                .and_then(Value::as_str)
                .and_then(|id| id.split('.').next())
                .and_then(clean_lang)
            {
                return Some(lang);
            }
    }
    None
}

fn parse_endscreen(r: &Value) -> Vec<EndScreenElement> {
    let Some(elements) = r.pointer("/endscreen/endscreenRenderer/elements").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in elements {
        let Some(el) = item.get("endscreenElementRenderer") else { continue };
        let style = s(el, "/style").unwrap_or_default();
        let left = el.get("left").and_then(Value::as_f64).unwrap_or(0.0) as f32;
        let top = el.get("top").and_then(Value::as_f64).unwrap_or(0.0) as f32;
        let width = el.get("width").and_then(Value::as_f64).unwrap_or(0.0) as f32;
        let aspect_ratio = el.get("aspectRatio").and_then(Value::as_f64).unwrap_or(16.0 / 9.0) as f32;
        let start_ms = el.get("startMs").and_then(|v| v.as_str().and_then(|x| x.parse::<f64>().ok()).or_else(|| v.as_f64())).unwrap_or(0.0);
        let end_ms = el.get("endMs").and_then(|v| v.as_str().and_then(|x| x.parse::<f64>().ok()).or_else(|| v.as_f64())).unwrap_or(0.0);
        if width <= 0.0 || end_ms <= start_ms {
            continue;
        }
        let title = el.get("title").map(text).unwrap_or_default();
        let image = el
            .pointer("/image/thumbnails")
            .and_then(Value::as_array)
            .and_then(|ts| ts.last())
            .and_then(|t| s(t, "/url"));
        let target = if let Some(vid) = s(el, "/endpoint/watchEndpoint/videoId") {
            let pid = s(el, "/endpoint/watchEndpoint/playlistId");
            if style == "PLAYLIST" {
                pid.map(|id| EndScreenTarget::Playlist { id, video_id: Some(vid) })
            } else {
                Some(EndScreenTarget::Video { id: vid, playlist_id: pid })
            }
        } else if let Some(pid) = s(el, "/endpoint/watchPlaylistEndpoint/playlistId") {
            Some(EndScreenTarget::Playlist { id: pid, video_id: None })
        } else if let Some(cid) = s(el, "/endpoint/browseEndpoint/browseId") {
            if cid.starts_with("VL") {
                Some(EndScreenTarget::Playlist { id: cid.trim_start_matches("VL").to_string(), video_id: None })
            } else {
                Some(EndScreenTarget::Channel { id: cid })
            }
        } else {
            None
        };
        if target.is_none() {
            continue;
        }
        out.push(EndScreenElement {
            style,
            title,
            image,
            left,
            top,
            width,
            aspect_ratio: aspect_ratio.max(0.25),
            start_secs: start_ms / 1000.0,
            end_secs: end_ms / 1000.0,
            target,
        });
    }
    out
}

/// Fetches end-screen cards from the web player endpoint when the stream client
/// didn't include them (#334).
pub fn fetch_endscreen(video_id: &str) -> Vec<EndScreenElement> {
    let s = crate::store::settings_snapshot();
    let utc_offset_minutes = chrono::Local::now().offset().local_minus_utc() / 60;
    let body = json!({
        "videoId": video_id,
        "contentCheckOk": true,
        "racyCheckOk": true,
        "context": { "client": {
            "clientName": "WEB",
            "clientVersion": super::innertube::WEB_VERSION,
            "hl": s.language,
            "gl": s.region,
            "utcOffsetMinutes": utc_offset_minutes,
        }},
    });
    let headers = [
        ("User-Agent", crate::api::http::BROWSER_UA),
        ("X-YouTube-Client-Name", "1"),
        ("X-YouTube-Client-Version", super::innertube::WEB_VERSION),
        ("Origin", "https://www.youtube.com"),
    ];
    http::post_json("https://www.youtube.com/youtubei/v1/player?prettyPrint=false", &body, &headers)
        .map(|r| parse_endscreen(&r))
        .unwrap_or_default()
}

fn parse_player(r: &Value) -> StreamInfo {
    let vd = r.get("videoDetails").cloned().unwrap_or(Value::Null);
    let sd = r.get("streamingData").cloned().unwrap_or(Value::Null);
    let length_secs: u64 = s(&vd, "/lengthSeconds").and_then(|x| x.parse().ok()).unwrap_or(0);
    let is_live = vd.get("isLive").and_then(Value::as_bool).unwrap_or(false);
    // An active Premiere has isLive == true with a known uploaded duration > 0;
    // regular active livestreams report lengthSeconds == 0.
    let is_premiere = is_live && length_secs > 0;
    let mut info = StreamInfo {
        id: s(&vd, "/videoId").unwrap_or_default(),
        title: s(&vd, "/title").unwrap_or_default(),
        author: s(&vd, "/author").unwrap_or_default(),
        channel_id: s(&vd, "/channelId").unwrap_or_default(),
        length_secs,
        view_count: s(&vd, "/viewCount").and_then(|x| x.parse().ok()),
        description: s(&vd, "/shortDescription").unwrap_or_default(),
        is_live,
        is_premiere,
        hls_url: s(&sd, "/hlsManifestUrl"),
        loudness_db: r.pointer("/playerConfig/audioConfig/loudnessDb").and_then(Value::as_f64),
        endscreen: parse_endscreen(r),
        ..Default::default()
    };
    for f in sd.get("adaptiveFormats").and_then(Value::as_array).into_iter().flatten() {
        if let Some(sf) = parse_format(f) {
            if sf.is_audio {
                info.audio.push(sf);
            } else {
                info.video.push(sf);
            }
        }
    }
    for f in sd.get("formats").and_then(Value::as_array).into_iter().flatten() {
        if let Some(mut sf) = parse_format(f) {
            sf.is_muxed = true;
            info.muxed.push(sf);
        }
    }
    for t in r
        .pointer("/captions/playerCaptionsTracklistRenderer/captionTracks")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let url = s(t, "/baseUrl").unwrap_or_default();
        if url.is_empty() {
            continue;
        }
        let base = strip_query_param(&url, "fmt");
        let sep = if base.contains('?') { '&' } else { '?' };
        info.captions.push(CaptionTrack {
            lang: s(t, "/languageCode").unwrap_or_default(),
            name: t.get("name").map(text).unwrap_or_default(),
            json3_url: Some(format!("{base}{sep}fmt=json3")),
            srv3_url: Some(format!("{base}{sep}fmt=srv3")),
            url: format!("{base}{sep}fmt=vtt"),
            auto: t.get("kind").and_then(Value::as_str) == Some("asr"),
        });
    }
    info.original_language = extract_innertube_original_lang(r);
    let def_audio_idx = r
        .pointer("/captions/playerCaptionsTracklistRenderer/defaultAudioTrackIndex")
        .and_then(Value::as_u64)
        .unwrap_or(0) as usize;
    info.default_caption_index = r
        .pointer("/captions/playerCaptionsTracklistRenderer/audioTracks")
        .and_then(Value::as_array)
        .and_then(|tracks| {
            let orig_track = tracks
                .iter()
                .find(|tr| tr.get("audioTrackId").and_then(Value::as_str).map(|id| id.ends_with(".4")).unwrap_or(false))
                .or_else(|| {
                    info.original_language.as_deref().and_then(|orig| {
                        tracks.iter().find(|tr| {
                            tr.get("audioTrackId")
                                .and_then(Value::as_str)
                                .and_then(|id| id.split('.').next())
                                .map(|l| l.eq_ignore_ascii_case(orig))
                                .unwrap_or(false)
                        })
                    })
                })
                .or_else(|| tracks.get(def_audio_idx));
            orig_track
                .and_then(|tr| tr.get("defaultCaptionTrackIndex"))
                .and_then(Value::as_u64)
                .map(|i| i as usize)
                .filter(|&i| i < info.captions.len())
        });
    if let Some(spec) = r
        .pointer("/storyboards/playerStoryboardSpecRenderer/spec")
        .and_then(Value::as_str)
    {
        info.storyboard = parse_storyboard(spec);
    }
    sort_formats(&mut info);
    info
}

/// spec: "base|w#h#count#cols#rows#interval#name#sigh|..."
pub fn parse_storyboard(spec: &str) -> Option<Storyboard> {
    let mut parts = spec.split('|');
    let base = parts.next()?;
    let levels: Vec<&str> = parts.collect();
    // pick the highest-resolution level (last)
    let (li, lvl) = levels.iter().enumerate().next_back()?;
    let f: Vec<&str> = lvl.split('#').collect();
    if f.len() < 8 {
        return None;
    }
    let url = base
        .replace("$L", &li.to_string())
        .replace("$N", f[6])
        + &format!("&sigh={}", f[7]);
    Some(Storyboard {
        url_template: url,
        width: f[0].parse().ok()?,
        height: f[1].parse().ok()?,
        count: f[2].parse().ok()?,
        cols: f[3].parse().ok()?,
        rows: f[4].parse().ok()?,
        interval_ms: f[5].parse().ok()?,
    })
}

fn sort_formats(info: &mut StreamInfo) {
    info.video.sort_by_key(|a| std::cmp::Reverse((a.height, a.fps, a.bitrate)));
    info.audio.sort_by_key(|a| std::cmp::Reverse(a.bitrate));
}

static YTDLP_CACHED: parking_lot::Mutex<Option<(String, Option<String>)>> = parking_lot::Mutex::new(None);

/// Forget where yt-dlp was (or wasn't) found, e.g. after fetching it.
pub fn reset_ytdlp_cache() {
    *YTDLP_CACHED.lock() = None;
}

pub fn ytdlp_path() -> Option<String> {
    static CACHED: &parking_lot::Mutex<Option<(String, Option<String>)>> = &YTDLP_CACHED;
    let custom = crate::store::settings_snapshot().ytdlp_path.clone();
    if let Some((key, Some(path))) = CACHED.lock().clone()
        && key == custom
    {
        // Re-check explicit file paths so removing yt-dlp is detected; bare command names stay cached.
        let still_valid = (!path.contains('/') && !path.contains('\\')) || std::path::Path::new(&path).is_file();
        if still_valid {
            return Some(path);
        }
    }
    let found = find_ytdlp(&custom);
    // Never cache `None` so installing yt-dlp while the app is running works without restart (#633).
    if found.is_some() {
        *CACHED.lock() = Some((custom, found.clone()));
    } else {
        *CACHED.lock() = None;
    }
    found
}

fn find_ytdlp(custom: &str) -> Option<String> {
    let exe = if cfg!(windows) { "yt-dlp.exe" } else { "yt-dlp" };
    let mut candidates: Vec<String> = Vec::new();
    let custom = custom.trim();
    if !custom.is_empty() {
        let p = std::path::Path::new(custom);
        if p.is_dir() {
            candidates.push(p.join(exe).to_string_lossy().into_owned());
        } else {
            candidates.push(custom.to_string());
        }
    }
    let exe_dir = std::env::current_exe().ok().and_then(|e| e.parent().map(|p| p.to_path_buf()));
    let push_exe_dir = |list: &mut Vec<String>| {
        if let Some(d) = &exe_dir {
            for p in [d.join("yt-dlp").join(exe), d.join(exe)] {
                if p.is_file() {
                    list.push(p.to_string_lossy().into_owned());
                }
            }
        }
    };
    let push_data_dir = |list: &mut Vec<String>| {
        for p in [crate::store::data_dir().join(exe), crate::store::data_dir().join("yt-dlp").join(exe)] {
            if p.is_file() {
                list.push(p.to_string_lossy().into_owned());
            }
        }
    };
    let push_common_install_dirs = |list: &mut Vec<String>| {
        #[cfg(windows)]
        {
            if let Some(local) = std::env::var_os("LOCALAPPDATA") {
                let l = std::path::PathBuf::from(local);
                for p in [
                    l.join("Microsoft").join("WinGet").join("Links").join(exe),
                    l.join("Programs").join("yt-dlp").join(exe),
                ] {
                    if p.is_file() {
                        list.push(p.to_string_lossy().into_owned());
                    }
                }
            }
            if let Some(home) = std::env::var_os("USERPROFILE") {
                let p = std::path::PathBuf::from(home).join("scoop").join("shims").join(exe);
                if p.is_file() {
                    list.push(p.to_string_lossy().into_owned());
                }
            }
            if let Some(pd) = std::env::var_os("ProgramData") {
                let p = std::path::PathBuf::from(pd).join("chocolatey").join("bin").join(exe);
                if p.is_file() {
                    list.push(p.to_string_lossy().into_owned());
                }
            }
        }
        #[cfg(unix)]
        {
            if let Some(home) = std::env::var_os("HOME") {
                let h = std::path::PathBuf::from(home);
                for p in [h.join(".local/bin").join(exe), h.join("bin").join(exe)] {
                    if p.is_file() {
                        list.push(p.to_string_lossy().into_owned());
                    }
                }
            }
            for dir in ["/usr/local/bin", "/usr/bin", "/opt/homebrew/bin"] {
                let p = std::path::Path::new(dir).join(exe);
                if p.is_file() {
                    list.push(p.to_string_lossy().into_owned());
                }
            }
        }
    };
    if crate::store::is_portable() {
        // Portable mode: prefer the executable directory first, then data dir, then system PATH.
        push_exe_dir(&mut candidates);
        push_data_dir(&mut candidates);
        candidates.push("yt-dlp".into());
        push_common_install_dirs(&mut candidates);
    } else {
        // Standard mode: prefer system PATH first, then common install dirs, app data dir, executable dir.
        candidates.push("yt-dlp".into());
        push_common_install_dirs(&mut candidates);
        push_data_dir(&mut candidates);
        push_exe_dir(&mut candidates);
    }
    for c in candidates {
        // Avoid spawning a cold PyInstaller `yt-dlp --version` process (1.5-3.5s on Windows)
        // when the binary file can be verified directly on disk or on PATH.
        if c.contains('/') || c.contains('\\') {
            if std::path::Path::new(&c).is_file() {
                return Some(c);
            }
            continue;
        }
        if let Some(resolved) = resolve_executable_on_path(&c) {
            return Some(resolved);
        }
        let mut cmd = Command::new(&c);
        cmd.arg("--version");
        hide_window(&mut cmd);
        if http::output_with_timeout(&mut cmd, std::time::Duration::from_secs(5))
            .map(|o| o.status.success())
            .unwrap_or(false)
        {
            return Some(c);
        }
    }
    None
}

fn strip_query_param(raw: &str, key: &str) -> String {
    let Ok(mut parsed) = Url::parse(raw) else {
        return raw.replace(&format!("&{key}=srv3"), "").replace(&format!("?{key}=srv3&"), "?");
    };
    let pairs: Vec<(String, String)> = parsed
        .query_pairs()
        .filter(|(k, _)| k != key)
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();
    parsed.query_pairs_mut().clear().extend_pairs(pairs);
    if parsed.query().is_some_and(str::is_empty) {
        parsed.set_query(None);
    }
    parsed.into()
}

fn resolve_executable_on_path(cmd_name: &str) -> Option<String> {
    let path_var = std::env::var_os("PATH")?;
    // On Windows only resolve real `.exe` binaries (never `.cmd`/`.bat` batch scripts)
    // and ignore empty/relative PATH segments that resolve into the current directory.
    let extensions: &[&str] = if cfg!(windows) { &[".exe"] } else { &[""] };
    for dir in std::env::split_paths(&path_var) {
        if dir.as_os_str().is_empty() || !dir.is_absolute() {
            continue;
        }
        for ext in extensions {
            let candidate = if ext.is_empty() {
                dir.join(cmd_name)
            } else {
                dir.join(format!("{cmd_name}{ext}"))
            };
            if candidate.is_file() {
                return Some(candidate.to_string_lossy().into_owned());
            }
        }
    }
    None
}

pub fn hide_window(cmd: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let _ = cmd;
}

pub fn ytdlp_streams(video_id: &str) -> Result<StreamInfo> {
    ytdlp_streams_with(video_id, None)
}

/// Whether YouTube refused an anonymous caller: a bot check, an age check, or
/// a video only signed-in viewers may see.
pub(crate) fn verification_requested(error: &str) -> bool {
    let e = error.to_ascii_lowercase();
    e.contains("not a bot")
        || e.contains("confirm your age")
        || e.contains("login_required")
        || e.contains("age_check_required")
}

pub(crate) fn needs_sign_in(error: &str) -> bool {
    let e = error.to_ascii_lowercase();
    verification_requested(&e) || e.contains("sign in to") || e.contains("age-restricted") || e.contains("--cookies")
}

/// yt-dlp with the browser sign-in's cookies, for videos YouTube only plays to a
/// signed-in account. None when the browser sign-in isn't connected.
fn ytdlp_signed_in(video_id: &str) -> Option<Result<StreamInfo>> {
    let cookies = crate::api::web::write_cookies_file()?;
    Some(ytdlp_streams_with(video_id, Some(cookies.as_ref())))
}

/// Retries a resolution YouTube refused to an anonymous caller with the account.
fn with_sign_in_fallback(video_id: &str, res: Result<StreamInfo>) -> Result<StreamInfo> {
    match res {
        Err(e) if needs_sign_in(&format!("{e:#}")) => match ytdlp_signed_in(video_id) {
            Some(Ok(info)) => Ok(info),
            Some(Err(e2)) => Err(anyhow!("{e}\nyt-dlp (signed in): {e2}")),
            None if crate::api::auth::signed_in() => Err(anyhow!(
                "{e}\nYouTube wants a signed-in viewer for this video, and playing it with your account failed. Connect a browser session under “YouTube watch history” in Settings and Stream Tube will play it with your account through yt-dlp."
            )),
            None => Err(e),
        },
        other => other,
    }
}

fn ytdlp_streams_with(video_id: &str, cookies: Option<&std::path::Path>) -> Result<StreamInfo> {
    let bin = ytdlp_path().ok_or_else(|| anyhow!("yt-dlp not found (install it or set its path in Settings)"))?;
    let mut cmd = Command::new(bin);
    // The app chooses its own tracks. Request the inventory even when
    // yt-dlp cannot choose a default download format. Keep warnings enabled
    // so downgraded sign-in/age warnings are preserved on stderr for cookie fallback.
    cmd.args([
        "-J",
        "--ignore-no-formats-error",
        "--no-playlist",
        "--no-color",
        "--socket-timeout",
        "10",
    ]);
    if let Some(c) = cookies {
        cmd.arg("--cookies").arg(c);
    }
    if let Some(p) = crate::store::proxy_setting() {
        cmd.arg("--proxy").arg(p);
    }
    if let Some(flag) = http::ytdlp_family_arg() {
        cmd.arg(flag);
    }
    cmd.args(crate::api::jsc::ytdlp_runtime_args());
    cmd.env("PYTHONIOENCODING", "utf-8");
    cmd.arg(format!("https://www.youtube.com/watch?v={video_id}"));
    hide_window(&mut cmd);
    let out = http::output_with_timeout(&mut cmd, std::time::Duration::from_secs(45))?;
    let result = ytdlp_inventory(video_id, &out);
    if result.is_err() && crate::downloads::retry_with_ios(&String::from_utf8_lossy(&out.stderr)) {
        let mut retry = Command::new(cmd.get_program());
        retry.args(cmd.get_args()).arg("--extractor-args").arg(crate::downloads::YTDLP_IOS);
        retry.env("PYTHONIOENCODING", "utf-8");
        hide_window(&mut retry);
        if let Ok(o) = http::output_with_timeout(&mut retry, std::time::Duration::from_secs(45))
            && let Ok(info) = ytdlp_inventory(video_id, &o) {
                return Ok(info);
            }
    }
    result
}

fn ytdlp_inventory(video_id: &str, out: &std::process::Output) -> Result<StreamInfo> {
    let stderr = String::from_utf8_lossy(&out.stderr);
    if !out.status.success() {
        return Err(anyhow!("{}", stderr.lines().last().unwrap_or("yt-dlp failed")));
    }
    let v: Value = serde_json::from_slice(&out.stdout)?;
    let length_secs = v.get("duration").and_then(Value::as_f64).unwrap_or(0.0) as u64;
    let is_live = v.get("is_live").and_then(Value::as_bool).unwrap_or(false);
    let mut info = StreamInfo {
        id: video_id.to_string(),
        title: s(&v, "/title").unwrap_or_default(),
        author: s(&v, "/channel").or_else(|| s(&v, "/uploader")).unwrap_or_default(),
        channel_id: s(&v, "/channel_id").unwrap_or_default(),
        length_secs,
        view_count: v.get("view_count").and_then(Value::as_u64),
        description: s(&v, "/description").unwrap_or_default(),
        is_live,
        is_premiere: is_live && length_secs > 0,
        source: "yt-dlp",
        ..Default::default()
    };
    let mut hls_master: Option<String> = None;
    let mut hls_fallback_url: Option<String> = None;
    let mut hls_fallback_video: Vec<StreamFormat> = Vec::new();
    for f in v.get("formats").and_then(Value::as_array).into_iter().flatten() {
        let Some(url) = s(f, "/url") else { continue };
        let proto = s(f, "/protocol").unwrap_or_default();
        let vcodec = s(f, "/vcodec").unwrap_or_else(|| "none".into());
        let acodec = s(f, "/acodec").unwrap_or_else(|| "none".into());
        if (vcodec == "none" && acodec == "none") || f.get("has_drm").and_then(Value::as_bool) == Some(true) {
            continue;
        }
        if proto.contains("m3u8") {
            if hls_master.is_none() {
                hls_master = s(f, "/manifest_url");
            }
            if hls_fallback_url.is_none() {
                hls_fallback_url = Some(url.clone());
            }
            let height = f.get("height").and_then(Value::as_u64).unwrap_or(0) as u32;
            if vcodec != "none" && height > 0 {
                let width = f.get("width").and_then(Value::as_u64).unwrap_or(0) as u32;
                let fps = f.get("fps").and_then(Value::as_f64).unwrap_or(0.0).round() as u32;
                hls_fallback_video.push(StreamFormat {
                    itag: s(f, "/format_id").and_then(|x| x.split('-').next().and_then(|n| n.parse().ok())).unwrap_or(0),
                    url,
                    mime: "application/vnd.apple.mpegurl".into(),
                    codecs: vcodec,
                    bitrate: (f.get("tbr").and_then(Value::as_f64).unwrap_or(0.0) * 1000.0) as u64,
                    width,
                    height,
                    fps,
                    quality_label: format!("{height}p{}", if fps > 30 { fps.to_string() } else { String::new() }),
                    ..Default::default()
                });
            }
            continue;
        }
        if proto != "https" && proto != "http" {
            continue;
        }
        let height = f.get("height").and_then(Value::as_u64).unwrap_or(0) as u32;
        let content_length = f
            .get("filesize")
            .and_then(Value::as_u64)
            .filter(|&n| n > 0)
            .or_else(|| url_clen(&url));
        let sf = StreamFormat {
            itag: s(f, "/format_id").and_then(|x| x.split('-').next().and_then(|n| n.parse().ok())).unwrap_or(0),
            url,
            mime: format!("{}/{}", if vcodec == "none" { "audio" } else { "video" }, s(f, "/ext").unwrap_or_default()),
            codecs: if vcodec == "none" { acodec.clone() } else { vcodec.clone() },
            bitrate: (f.get("tbr").and_then(Value::as_f64).unwrap_or(0.0) * 1000.0) as u64,
            width: f.get("width").and_then(Value::as_u64).unwrap_or(0) as u32,
            height,
            fps: f.get("fps").and_then(Value::as_f64).unwrap_or(0.0) as u32,
            quality_label: if height > 0 { format!("{height}p") } else { String::new() },
            audio_language: s(f, "/language"),
            audio_lang_code: s(f, "/language").and_then(|c| clean_lang(&c)),
            audio_default: f.get("language_preference").and_then(Value::as_i64).unwrap_or(0) >= 0,
            content_length,
            is_audio: vcodec == "none",
            is_muxed: vcodec != "none" && acodec != "none",
        };
        if sf.is_muxed {
            info.muxed.push(sf);
        } else if sf.is_audio {
            info.audio.push(sf);
        } else {
            info.video.push(sf);
        }
    }
    if info.hls_url.is_none() {
        info.hls_url = hls_master.or(hls_fallback_url);
    }
    let had_no_direct_video = info.video.is_empty() && info.muxed.is_empty();
    ensure_hls_variants(video_id, &mut info);
    if info.video.is_empty() && !hls_fallback_video.is_empty() {
        if !info.is_live && had_no_direct_video && info.hls_url.is_some() {
            info.hls_only = true;
        }
        info.video = hls_fallback_video;
    }
    if info.video.is_empty() && info.muxed.is_empty() && info.audio.is_empty() && info.hls_url.is_none() {
        if let Some(reason) = stderr.lines().rev().find(|line| needs_sign_in(line)) {
            return Err(anyhow!("{reason}"));
        }
        return Err(anyhow!("No playable stream found"));
    }
    for (tracks, auto) in [(&v["subtitles"], false), (&v["automatic_captions"], true)] {
        if let Some(m) = tracks.as_object() {
            for (code, list) in m {
                let by_ext = |ext: &str| list.as_array()?.iter().find(|item| item["ext"] == ext);
                if let Some(vtt) = by_ext("vtt") {
                    // Keep actual tracks, including multiple ASR languages. A timedtext
                    // URL with tlang requests an on-demand translation of another track.
                    let url = s(vtt, "/url").unwrap_or_default();
                    if auto && url.split(['?', '&']).any(|p| p.starts_with("tlang=")) {
                        continue;
                    }
                    if auto && !code.ends_with("-orig") && m.contains_key(&format!("{code}-orig")) {
                        continue;
                    }
                    info.captions.push(CaptionTrack {
                        lang: code.clone(),
                        name: s(vtt, "/name").unwrap_or(code.clone()),
                        url,
                        json3_url: by_ext("json3").and_then(|item| s(item, "/url")),
                        srv3_url: by_ext("srv3").and_then(|item| s(item, "/url")),
                        auto,
                    });
                }
            }
        }
    }
    info.original_language = s(&v, "/language")
        .and_then(|l| clean_lang(&l))
        .or_else(|| {
            v.get("formats")
                .and_then(Value::as_array)
                .and_then(|fmts| {
                    fmts.iter()
                        .filter(|f| {
                            s(f, "/vcodec").as_deref() == Some("none")
                                && s(f, "/language").and_then(|l| clean_lang(&l)).is_some()
                        })
                        .max_by_key(|f| f.get("language_preference").and_then(Value::as_i64).unwrap_or(i64::MIN))
                        .and_then(|f| s(f, "/language"))
                        .and_then(|l| clean_lang(&l))
                })
        })
        .or_else(|| {
            info.captions
                .iter()
                .find(|c| c.auto && c.lang.ends_with("-orig"))
                .and_then(|c| clean_lang(&c.lang))
        });
    sort_formats(&mut info);
    Ok(info)
}

/// Selects the best video + audio pair for a max height and codec preference.
/// YouTube-style quality class ("1080p") for a format, independent of aspect ratio:
/// 1920x960 (2:1) and 1080x1920 (vertical) are both 1080p.
pub fn quality_class(width: u32, height: u32) -> u32 {
    const LADDER: [u32; 9] = [144, 240, 360, 480, 720, 1080, 1440, 2160, 4320];
    let (short, long) = (width.min(height), width.max(height));
    let eq = if width == 0 { height } else { short.max(long * 9 / 16) };
    LADDER.iter().copied().min_by_key(|l| (*l as i64 - eq as i64).abs()).unwrap_or(eq)
}

pub fn fmt_class(f: &StreamFormat) -> u32 {
    quality_class(f.width, f.height)
}

pub fn is_avc(codecs: &str) -> bool {
    codecs.to_ascii_lowercase().split(',').map(str::trim).any(|c| c.starts_with("avc1") || c.starts_with("avc3") || c == "h264")
}

/// Whether any video format (adaptive or muxed) uses the given codec family.
fn has_video_codec(info: &StreamInfo, codec: &str) -> bool {
    let check = |f: &StreamFormat| {
        let c = f.codecs.to_ascii_lowercase();
        match codec {
            "av1" => c.starts_with("av01") || c == "av1",
            "vp9" => c.starts_with("vp9") || c.starts_with("vp09"),
            "h264" => is_avc(&c),
            _ => false,
        }
    };
    match codec {
        // Muxed YouTube formats are AVC only; AV1 and VP9 arrive as adaptive streams.
        "h264" => info.video.iter().chain(&info.muxed).any(check),
        _ => info.video.iter().any(check),
    }
}

/// Whether a codecs string (one codec or an HLS `CODECS` list) is HDR video:
/// VP9 profile 2 or 10-bit AV1. These look washed out here because the software
/// render path converts them to RGB without tone mapping, so SDR is preferred.
pub fn is_hdr_codecs(codecs: &str) -> bool {
    codecs.to_lowercase().split(',').map(str::trim).any(|c| {
        c.starts_with("vp9.2") || c.starts_with("vp09.02") || (c.starts_with("av01") && c.split('.').nth(3) == Some("10"))
    })
}

/// True when `f` is one of YouTube's dedicated Enhanced Bitrate / Premium video
/// streams (VP9 itag 616 for 1080p30, itag 356 for 1080p60, or labeled "Premium").
fn is_premium_enhanced_bitrate(f: &StreamFormat) -> bool {
    matches!(f.itag, 616 | 356) || f.quality_label.to_ascii_lowercase().contains("premium")
}

fn pick_video_with_enhanced<'a>(
    videos: &'a [StreamFormat],
    max_height: u32,
    codec_pref: &str,
    enhanced: bool,
) -> Option<&'a StreamFormat> {
    let codec_rank = |f: &StreamFormat| -> u32 {
        let c = f.codecs.to_lowercase();
        let kind = if c.starts_with("av01") {
            "av1"
        } else if c.starts_with("vp9") || c.starts_with("vp09") {
            "vp9"
        } else {
            "h264"
        };
        match (codec_pref, kind) {
            ("av1", "av1") | ("vp9", "vp9") | ("h264", "h264") => 3,
            (_, "vp9") => 2,
            (_, "h264") => 1,
            _ => 0,
        }
    };
    let sdr = |f: &StreamFormat| -> u8 { (!is_hdr_codecs(&f.codecs)) as u8 };
    // "Enhanced bitrate": prefer YouTube's dedicated Premium Enhanced Bitrate
    // stream when offered, while still respecting the user's codec preference
    // among standard streams (so less-efficient H.264 with a higher raw bitrate
    // never overrides VP9/AV1 at 1080p60).
    videos
        .iter()
        .filter(|f| max_height == 0 || fmt_class(f) <= max_height)
        .max_by_key(|f| {
            let premium = (enhanced && is_premium_enhanced_bitrate(f)) as u8;
            (fmt_class(f), sdr(f), f.fps, premium, codec_rank(f), f.bitrate as u32 / 1000)
        })
        .or_else(|| videos.iter().min_by_key(|f| fmt_class(f)))
}

pub fn pick_formats<'a>(
    info: &'a StreamInfo,
    max_height: u32,
    codec_pref: &str,
    audio_lang: Option<&str>,
) -> (Option<&'a StreamFormat>, Option<&'a StreamFormat>) {
    let st = crate::store::settings_snapshot();
    let video = pick_video_with_enhanced(&info.video, max_height, codec_pref, st.enhanced_bitrate);
    let audio = {
        let mut cands: Vec<&StreamFormat> = info.audio.iter().collect();
        if let Some(lang) = audio_lang {
            let l: Vec<&StreamFormat> = cands.iter().copied().filter(|a| a.audio_language.as_deref() == Some(lang)).collect();
            if !l.is_empty() {
                cands = l;
            }
        } else if !st.original_audio {
            let lang_low = st.language.to_ascii_lowercase();
            let lang_prefix = format!("{lang_low}-");
            let matches_ui_lang = |a: &&StreamFormat| {
                a.audio_lang_code.as_deref().is_some_and(|c| {
                    let cl = c.to_ascii_lowercase();
                    cl == lang_low || cl.starts_with(&lang_prefix)
                }) || a.audio_language.as_deref().is_some_and(|l| {
                    let ll = l.to_ascii_lowercase();
                    ll == lang_low || ll.starts_with(&lang_prefix)
                })
            };
            if cands.iter().any(matches_ui_lang) {
                // dubbed track in the interface language when the original isn't forced
                cands.retain(|a| matches_ui_lang(&a));
            } else {
                let d: Vec<&StreamFormat> = cands.iter().copied().filter(|a| a.audio_default).collect();
                if !d.is_empty() {
                    cands = d;
                }
            }
        } else {
            let d: Vec<&StreamFormat> = cands.iter().copied().filter(|a| a.audio_default).collect();
            if !d.is_empty() {
                cands = d;
            }
        }
        // prefer opus, then highest bitrate
        cands.into_iter().max_by_key(|a| (a.codecs.contains("opus") as u8, a.bitrate))
    };
    (video, audio)
}

pub enum PlaybackStream<'a> {
    Hls(&'a str),
    Muxed(&'a StreamFormat),
    Adaptive(Option<&'a StreamFormat>, Option<&'a StreamFormat>),
}

/// Pick the same media for background preloading and for the subsequent loadfile.
pub fn playback_stream<'a>(
    info: &'a StreamInfo,
    quality: u32,
    codec: &str,
    language: Option<&str>,
    audio_only: bool,
    prefer_avc: bool,
) -> Option<PlaybackStream<'a>> {
    if info.hls_only || info.is_live || (info.video.is_empty() && info.muxed.is_empty()) {
        return info.hls_url.as_deref().map(PlaybackStream::Hls);
    }
    let (video, audio) = pick_formats(info, quality, codec, language);
    let best_variant = |formats: &'a [StreamFormat]| {
        formats.iter()
            .filter(|f| quality == 0 || fmt_class(f) <= quality)
            .max_by_key(|f| (prefer_avc && is_avc(&f.codecs), fmt_class(f), f.fps, f.bitrate))
    };
    let video = if prefer_avc { best_variant(&info.video).or(video) } else { video };
    let video = video.filter(|_| !audio_only);
    if video.is_none() && (!audio_only || audio.is_none()) {
        // Some responses have separate audio and muxed video, with no video-only track.
        return best_variant(&info.muxed)
            .or_else(|| info.muxed.iter().min_by_key(|f| fmt_class(f)))
            .map(PlaybackStream::Muxed);
    }
    if video.is_some() && audio.is_none() && !audio_only {
        // a video-only URL plays silently: prefer a file with sound
        let fallback = best_variant(&info.muxed)
            .or_else(|| info.muxed.iter().min_by_key(|f| fmt_class(f)))
            .map(PlaybackStream::Muxed)
            .or_else(|| info.hls_url.as_deref().map(PlaybackStream::Hls));
        eprintln!("[streams] {}: no audio format for {}; falling back to {}", info.source, info.id, match &fallback {
            Some(PlaybackStream::Muxed(_)) => "a muxed format",
            Some(PlaybackStream::Hls(_)) => "the HLS manifest",
            _ => "video only (silent)",
        });
        if fallback.is_some() {
            return fallback;
        }
    }
    Some(PlaybackStream::Adaptive(video, audio))
}

/// Builds a URL mpv can play: EDL combining separate video & audio streams.
pub fn mpv_source(video: Option<&StreamFormat>, audio: Option<&StreamFormat>, duration: u64) -> Option<String> {
    let _ = duration;
    let edl_part = |u: &str| format!("%{}%{}", u.len(), u);
    let local = |f: &StreamFormat| crate::player::proxy::local_url(&f.url, f.content_length, &f.mime);
    match (video, audio) {
        (Some(v), Some(a)) => Some(format!(
            "edl://!no_clip;!no_chapters;{};!new_stream;!no_clip;!no_chapters;{}",
            edl_part(&local(v)),
            edl_part(&local(a))
        )),
        (Some(v), None) => Some(local(v)),
        (None, Some(a)) => Some(local(a)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    /// STREAMTUBE_TEST_VIDEO=<id refused over one family> STREAMTUBE_TEST_IPV4_ONLY=0|1
    #[test]
    #[ignore]
    fn live_bot_check_switches_family() {
        let id = std::env::var("STREAMTUBE_TEST_VIDEO").expect("STREAMTUBE_TEST_VIDEO");
        let v4 = std::env::var("STREAMTUBE_TEST_IPV4_ONLY").is_ok_and(|v| v == "1");
        crate::store::update_settings(|s| {
            s.ipv4_only = v4;
            s.stream_backend = "auto".into();
        });
        let start = http::family(&crate::store::settings_snapshot());
        let first = resolve_once(&id);
        eprintln!("{start:?} alone: {}", match &first { Ok(_) => "ok".to_string(), Err(e) => format!("{e:#}").lines().next().unwrap_or("").to_string() });
        let info = resolve(&id).expect("resolves with the family switch");
        let now = http::family(&crate::store::settings_snapshot());
        eprintln!("resolved via {} on {now:?}", info.source);
        let url = info.hls_url.clone().or_else(|| info.video.first().map(|f| f.url.clone())).expect("a stream url");
        let fam = http::family_of_url(&url);
        eprintln!("stream url bound to {fam:?}");
        let r = crate::player::proxy::agent(&url).get(&url).header("User-Agent", http::BROWSER_UA).header("Range", "bytes=0-1023").call().expect("fetch");
        eprintln!("fetch status {}", r.status());
        assert!(r.status().as_u16() < 400);
        if first.is_err() {
            assert_ne!(start, now, "the family stays switched after it worked");
        }
    }

    #[test]
    #[ignore]
    fn live_streams() {
        let id = std::env::var("VID").unwrap_or_else(|_| "dQw4w9WgXcQ".into());
        if let Err(e) = android_vr(&id) {
            println!("android_vr error: {e}");
        }
        let s = get_streams(&id).unwrap();
        println!("heights: {:?}", s.video.iter().map(|v| v.height).collect::<Vec<_>>());
        println!("{} via {} v={} a={} subs={} sb={:?}", s.title, s.source, s.video.len(), s.audio.len(), s.captions.len(), s.storyboard);
        let (v, a) = pick_formats(&s, 1080, "vp9", None);
        println!("{:?} {:?}", v.map(|v| (&v.quality_label, &v.codecs)), a.map(|a| &a.codecs));
        // HLS sources carry their audio in the manifest
        assert!(v.is_some() && (a.is_some() || s.hls_only));
        // direct URLs must actually serve data (a TV URL with an unsolved challenge gets 403)
        if let Some(v) = v.filter(|v| !s.hls_only && v.url.starts_with("https://")) {
            let bytes = http::get_bytes(&format!("{}&range=0-1000000", v.url), &[]).unwrap();
            println!("downloaded {} bytes", bytes.len());
            assert!(bytes.len() > 500_000);
        }
    }

    /// Per-client inventory and playback choice: VID=<id> cargo test repro_no_audio -- --ignored --nocapture
    #[test]
    #[ignore]
    fn repro_no_audio() {
        let id = std::env::var("VID").unwrap_or_else(|_| "AHVYWlSPz7E".into());
        crate::store::update_settings(|s| s.stream_backend = "auto".into());
        let show = |n: &str, r: &Result<StreamInfo>| match r {
            Ok(i) => println!("[{n}] src={} hls_only={} live={} video={} audio={} muxed={} hls={}", i.source, i.hls_only, i.is_live, i.video.len(), i.audio.len(), i.muxed.len(), i.hls_url.is_some()),
            Err(e) => println!("[{n}] ERR {}", format!("{e:#}").replace('\n', " | ")),
        };
        show("visionos", &visionos(&id));
        show("ios", &ios(&id));
        show("android", &android(&id));
        show("android_vr", &android_vr(&id));
        show("tv", &tv(&id));
        show("ytdlp", &ytdlp_streams(&id));
        let r = get_streams(&id);
        show("get_streams", &r);
        if let Ok(i) = &r {
            for q in [0, 1080, 720] {
                let p = playback_stream(i, q, "vp9", None, false, false);
                println!("q={q} -> {}", match p {
                    Some(PlaybackStream::Hls(_)) => "Hls".to_string(),
                    Some(PlaybackStream::Muxed(m)) => format!("Muxed itag {}", m.itag),
                    Some(PlaybackStream::Adaptive(v, a)) => format!("Adaptive v={} a={}", v.is_some(), a.is_some()),
                    None => "None".into(),
                });
            }
        }
    }

    #[test]
    fn reads_static_loudness_from_player_config() {
        let r = serde_json::json!({
            "playerConfig": {"audioConfig": {"loudnessDb": 7.57, "perceptualLoudnessDb": -13.43}},
            "streamingData": {"adaptiveFormats": [], "formats": []}
        });
        assert_eq!(parse_player(&r).loudness_db, Some(7.57));
        let r = serde_json::json!({"playerConfig": {"audioConfig": {}}, "streamingData": {}});
        assert_eq!(parse_player(&r).loudness_db, None);
    }

    #[test]
    fn hdr_codecs() {
        // yt-dlp names, Innertube/HLS names and HLS lists with audio
        for hdr in ["vp9.2", "vp09.02.51.10.01.09.18.09.00", "av01.0.08M.10.0.110.09.18.09.0", "vp09.02.40.10.01.09.18.09.00,mp4a.40.2"] {
            assert!(is_hdr_codecs(hdr), "{hdr}");
        }
        for sdr in ["vp9", "vp09.00.40.08", "av01.0.08M.08", "avc1.640028", "avc1.4D401F,mp4a.40.2", ""] {
            assert!(!is_hdr_codecs(sdr), "{sdr}");
        }
    }

    #[test]
    fn codec_families_cover_adaptive_video_and_muxed_h264() {
        let mut info = StreamInfo::default();
        info.video.push(StreamFormat { codecs: "av01.0.08M.08".into(), ..Default::default() });
        assert!(has_video_codec(&info, "av1"));
        assert!(!has_video_codec(&info, "vp9"));

        info.video[0].codecs = "vp09.00.40.08".into();
        assert!(has_video_codec(&info, "vp9"));
        assert!(!has_video_codec(&info, "av1"));

        info.video.clear();
        info.muxed.push(StreamFormat { codecs: "avc1.640028".into(), ..Default::default() });
        assert!(has_video_codec(&info, "h264"));
        // YouTube does not serve AV1 or VP9 in muxed formats, so those are
        // adaptive-only on purpose rather than scanning muxed entries.
        info.muxed.push(StreamFormat { codecs: "av01.0.08M.08".into(), ..Default::default() });
        assert!(!has_video_codec(&info, "av1"));
        assert!(!has_video_codec(&info, "vp9"));
    }

    #[test]
    fn av1_preference_picks_av1_over_vp9_at_the_same_quality() {
        let mut info = StreamInfo::default();
        info.video.push(StreamFormat {
            codecs: "vp09.00.40.08".into(),
            width: 1920,
            height: 1080,
            fps: 60,
            bitrate: 5_000_000,
            ..Default::default()
        });
        info.video.push(StreamFormat {
            codecs: "av01.0.08M.08".into(),
            width: 1920,
            height: 1080,
            fps: 60,
            bitrate: 4_000_000,
            ..Default::default()
        });
        let (video, _) = pick_formats(&info, 1080, "av1", None);
        assert_eq!(video.unwrap().codecs, "av01.0.08M.08");
    }

    #[test]
    fn enhanced_bitrate_does_not_pick_h264_over_vp9_or_av1_at_1080p60() {
        let formats = vec![
            StreamFormat {
                itag: 299,
                codecs: "avc1.64002a".into(),
                width: 1920,
                height: 1080,
                fps: 60,
                bitrate: 5_800_000,
                quality_label: "1080p60".into(),
                ..Default::default()
            },
            StreamFormat {
                itag: 303,
                codecs: "vp09.00.41.08".into(),
                width: 1920,
                height: 1080,
                fps: 60,
                bitrate: 3_600_000,
                quality_label: "1080p60".into(),
                ..Default::default()
            },
            StreamFormat {
                itag: 399,
                codecs: "av01.0.09M.08".into(),
                width: 1920,
                height: 1080,
                fps: 60,
                bitrate: 2_500_000,
                quality_label: "1080p60".into(),
                ..Default::default()
            },
        ];
        assert_eq!(pick_video_with_enhanced(&formats, 1080, "vp9", true).unwrap().itag, 303);
        assert_eq!(pick_video_with_enhanced(&formats, 1080, "av1", true).unwrap().itag, 399);
        assert_eq!(pick_video_with_enhanced(&formats, 1080, "h264", true).unwrap().itag, 299);
    }

    #[test]
    fn enhanced_bitrate_picks_actual_premium_stream_when_available() {
        let formats = vec![
            StreamFormat {
                itag: 137,
                codecs: "avc1.640028".into(),
                width: 1920,
                height: 1080,
                fps: 30,
                bitrate: 4_200_000,
                quality_label: "1080p".into(),
                ..Default::default()
            },
            StreamFormat {
                itag: 399,
                codecs: "av01.0.08M.08".into(),
                width: 1920,
                height: 1080,
                fps: 30,
                bitrate: 1_800_000,
                quality_label: "1080p".into(),
                ..Default::default()
            },
            StreamFormat {
                itag: 616,
                codecs: "vp09.00.40.08".into(),
                width: 1920,
                height: 1080,
                fps: 30,
                bitrate: 4_800_000,
                quality_label: "1080p Premium".into(),
                ..Default::default()
            },
        ];
        assert_eq!(pick_video_with_enhanced(&formats, 1080, "av1", true).unwrap().itag, 616);
        assert_eq!(pick_video_with_enhanced(&formats, 1080, "av1", false).unwrap().itag, 399);
    }
}

#[cfg(test)]
mod sb_tests {
    use super::*;
    #[test]
    #[ignore]
    fn live_storyboard() {
        let s = get_streams("dQw4w9WgXcQ").unwrap();
        let sb = s.storyboard.expect("no storyboard");
        let (url, c, r) = sb.frame_at(60.0, s.length_secs as f64).unwrap();
        println!("{url} {c} {r}");
        let (st, b) = match crate::api::http::get_bytes(&url, &[]) { Ok(b) => (200, b.len()), Err(e) => { println!("{e}"); (0, 0) } };
        println!("status {st} bytes {b}");
        assert!(b > 1000);
    }
}

#[cfg(test)]
mod ua_tests {
    use super::*;
    #[test]
    #[ignore]
    fn live_audio_formats() {
        let id = std::env::var("VID").unwrap_or_else(|_| "q0aFOxT6TNw".into());
        let s = android_vr(&id).unwrap();
        let agent = ureq::Agent::config_builder().http_status_as_error(false).build().new_agent();
        for (a, rg) in s.audio.iter().flat_map(|a| ["bytes=0-1000", "bytes=0-524287", "bytes=0-1048575", "bytes=1048576-2097151"].into_iter().map(move |r| (a, r))) {
            let r = agent.get(&a.url).header("User-Agent", http::BROWSER_UA).header("Range", rg).call().unwrap();
            print!("{rg} ");
            let itag = a.url.split("itag=").nth(1).and_then(|x| x.split('&').next()).unwrap_or("?");
            println!("itag {itag} {} {} br={} default={} lang={:?} drc={} -> {}", a.mime, a.codecs, a.bitrate, a.audio_default, a.audio_language, a.url.contains("drc"), r.status());
        }
    }

    #[test]
    #[ignore]
    fn live_parallel() {
        let id = std::env::var("VID").unwrap_or_else(|_| "q0aFOxT6TNw".into());
        let s = android_vr(&id).unwrap();
        let (v, a) = pick_formats(&s, 1080, "vp9", None);
        let urls = vec![v.unwrap().url.clone(), a.unwrap().url.clone(), v.unwrap().url.clone()];
        let hs: Vec<_> = urls.into_iter().enumerate().map(|(k, u)| std::thread::spawn(move || {
            let agent = ureq::Agent::config_builder().http_status_as_error(false).build().new_agent();
            for i in 0..3u64 {
                let r = agent.get(&u).header("User-Agent", http::BROWSER_UA).header("Range", &format!("bytes={}-{}", i * 1048576, i * 1048576 + 1048575)).call().unwrap();
                let st = r.status();
                let _ = r.into_body().with_config().limit(u64::MAX).read_to_vec();
                println!("stream{k} #{i}: {st}");
            }
        })).collect();
        for h in hs { h.join().unwrap(); }
    }

    #[test]
    #[ignore]
    fn live_url_access() {
        let id = std::env::var("VID").unwrap_or_else(|_| "q0aFOxT6TNw".into());
        let s = android_vr(&id).unwrap();
        let f = &s.video[0];
        std::fs::write(std::env::temp_dir().join("ft_url.txt"), &f.url).ok();
        for (name, ua) in [("browser", http::BROWSER_UA), ("vr", VR_UA)] {
            let s = android_vr(&id).unwrap();
            let f = &s.video[0];
            let agent = ureq::Agent::config_builder().http_status_as_error(false).build().new_agent();
            for i in 0..4u64 {
                let r = agent.get(&f.url).header("User-Agent", ua).header("Range", &format!("bytes={}-{}", i * 1048576, i * 1048576 + 1048575)).call().unwrap();
                let st = r.status();
                let _ = r.into_body().read_to_vec();
                println!("{name} #{i}: {st}");
            }
        }
    }
}


#[cfg(test)]
mod kids_tests {
    /// A video made for kids (YouTube Kids) resolves and its HLS segments download.
    #[test]
    #[ignore]
    fn live_made_for_kids() {
        let info = super::resolve("e_04ZrNroTo").unwrap();
        println!("source={} variants={} hls={}", info.source, info.video.len(), info.hls_url.is_some());
        if info.source == "android" {
            // YouTube stopped giving iOS a manifest for these: a 360p file with sound
            let m = info.muxed.first().expect("muxed format");
            let bytes = super::http::get_bytes(&format!("{}&range=0-200000", m.url), &[]).unwrap();
            assert!(bytes.len() > 100_000, "{}", bytes.len());
            return;
        }
        assert!(info.hls_only && !info.video.is_empty());
        let best = info.video.iter().max_by_key(|f| f.height).unwrap();
        assert!(best.height >= 720, "{}", best.height);
        let pl = super::http::get_text(&best.url).unwrap();
        let seg = pl.lines().find(|l| !l.is_empty() && !l.starts_with('#')).unwrap();
        let bytes = super::http::get_bytes(seg, &[]).unwrap();
        println!("first segment {} bytes", bytes.len());
        assert!(bytes.len() > 100_000);
        // a regular video still goes through visionOS
        let regular = super::resolve("dQw4w9WgXcQ").unwrap();
        assert_eq!(regular.source, "visionos");
    }
}

#[cfg(test)]
mod playability_tests {
    use super::{needs_sign_in, playability_error};
    use serde_json::json;

    #[test]
    fn localized_login_required_triggers_sign_in_fallback() {
        let ru = json!({
            "playabilityStatus": {
                "status": "LOGIN_REQUIRED",
                "reason": "Войдите в аккаунт, чтобы подтвердить, что вы не бот"
            }
        });
        let err = playability_error(&ru, Some("visionOS")).unwrap().to_string();
        assert!(err.contains("Войдите в аккаунт"), "keeps localized reason: {err}");
        assert!(needs_sign_in(&err), "must match LOGIN_REQUIRED: {err}");

        let age = json!({
            "playabilityStatus": {
                "status": "AGE_CHECK_REQUIRED",
                "reason": "Подтвердите свой возраст"
            }
        });
        let err = playability_error(&age, None).unwrap().to_string();
        assert!(needs_sign_in(&err), "must match AGE_CHECK_REQUIRED: {err}");
    }

    #[test]
    fn ok_playability_has_no_error() {
        let ok = json!({ "playabilityStatus": { "status": "OK" } });
        assert!(playability_error(&ok, Some("visionOS")).is_none());
    }
}


#[cfg(test)]
mod hls_live_quality_tests {
    use super::parse_hls_master;

    #[test]
    fn parses_live_hls_master_variants_for_quality_menu() {
        let master = "\
#EXTM3U\r\n\
#EXT-X-INDEPENDENT-SEGMENTS\r\n\
#EXT-X-STREAM-INF:BANDWIDTH=353839,CODECS=\"avc1.4d4015,mp4a.40.2\",RESOLUTION=426x240,FRAME-RATE=30\r\n\
https://manifest.googlevideo.com/api/manifest/hls_playlist/240\r\n\
#EXT-X-STREAM-INF:BANDWIDTH=1246539,CODECS=\"avc1.4d401f,mp4a.40.2\",RESOLUTION=854x480,FRAME-RATE=30\r\n\
\r\n\
https://manifest.googlevideo.com/api/manifest/hls_playlist/480\r\n\
#EXT-X-STREAM-INF:BANDWIDTH=2558734,CODECS=\"avc1.4d401f,mp4a.40.2\",RESOLUTION=1280x720,FRAME-RATE=59.94\r\n\
https://manifest.googlevideo.com/api/manifest/hls_playlist/720p60\r\n\
#EXT-X-STREAM-INF:BANDWIDTH=4949576,CODECS=\"avc1.640028,mp4a.40.2\",RESOLUTION=1920x1080,FRAME-RATE=60\r\n\
https://manifest.googlevideo.com/api/manifest/hls_playlist/1080p60\r\n";

        let (variants, audio, _) = parse_hls_master(master);
        assert!(audio.is_empty());
        let heights: Vec<(u32, u32)> = variants.iter().map(|v| (v.height, v.fps)).collect();
        assert_eq!(heights, vec![(240, 30), (480, 30), (720, 60), (1080, 60)]);
        assert_eq!(variants[1].url, "https://manifest.googlevideo.com/api/manifest/hls_playlist/480");
    }
}

#[cfg(test)]
mod upcoming_slate_tests {
    use super::parse_upcoming_slate;
    use serde_json::json;

    #[test]
    fn distinguishes_premiere_and_scheduled_live_by_length_seconds() {
        let premiere = json!({
            "playabilityStatus": {
                "status": "LIVE_STREAM_OFFLINE",
                "liveStreamability": { "liveStreamabilityRenderer": { "offlineSlate": { "liveStreamOfflineSlateRenderer": {
                    "scheduledStartTime": "1999999999",
                    "mainText": { "simpleText": "Sắp công chiếu" }
                }}}}
            },
            "videoDetails": { "videoId": "prem1234567", "isUpcoming": true, "lengthSeconds": "615" }
        });
        let slate = parse_upcoming_slate(&premiere, None).unwrap();
        assert!(slate.is_premiere, "lengthSeconds > 0 must classify as Premiere");
        assert_eq!(slate.start_time, Some(1999999999));

        let scheduled_live = json!({
            "playabilityStatus": {
                "status": "LIVE_STREAM_OFFLINE",
                "liveStreamability": { "liveStreamabilityRenderer": { "offlineSlate": { "liveStreamOfflineSlateRenderer": {
                    "scheduledStartTime": "1999999999",
                    "mainText": { "simpleText": "Sắp công chiếu" },
                    "subtitleText": { "simpleText": "20 thg 12, 20:00" }
                }}}}
            },
            "videoDetails": { "videoId": "live1234567", "isUpcoming": true, "lengthSeconds": "0" }
        });
        let slate = parse_upcoming_slate(&scheduled_live, None).unwrap();
        assert!(!slate.is_premiere, "lengthSeconds == 0 with generic Vietnamese label must classify as Scheduled Live");
    }

    #[test]
    fn parse_player_distinguishes_active_premiere_live_and_vod_and_clears_slate() {
        let active_premiere = json!({
            "videoDetails": { "videoId": "p1", "isLive": true, "lengthSeconds": "300" }
        });
        let info = super::parse_player(&active_premiere);
        assert!(info.is_live && info.is_premiere);

        let active_live = json!({
            "videoDetails": { "videoId": "l1", "isLive": true, "lengthSeconds": "0" }
        });
        let info = super::parse_player(&active_live);
        assert!(info.is_live && !info.is_premiere);

        let finished_vod = json!({
            "videoDetails": { "videoId": "v1", "isLive": false, "lengthSeconds": "300" }
        });
        let info = super::parse_player(&finished_vod);
        assert!(!info.is_live && !info.is_premiere);

        super::store_upcoming_slate(
            "clear_test_id",
            crate::api::types::UpcomingSlate {
                start_time: Some(1999999999),
                is_premiere: true,
                ..Default::default()
            },
        );
        assert!(super::upcoming_slate("clear_test_id").is_some());
        super::clear_upcoming_slate("clear_test_id");
        assert!(super::upcoming_slate("clear_test_id").is_none());
        assert!(super::is_confirmed_not_upcoming("clear_test_id"));
    }

    #[test]
    fn confirms_aired_premiere_is_not_upcoming_while_offline_overdue_still_parses_slate() {
        // Real payload shape of an already-aired premiere (e.g. VBlcb4H3fdY)
        let aired = json!({
            "playabilityStatus": { "status": "UNPLAYABLE", "reason": "The page needs to be reloaded." },
            "videoDetails": { "videoId": "VBlcb4H3fdY", "lengthSeconds": "850", "isLiveContent": false },
            "microformat": { "playerMicroformatRenderer": { "liveBroadcastDetails": {
                "isLiveNow": false,
                "startTimestamp": "2026-12-20T12:00:08+00:00",
                "endTimestamp": "2026-12-20T12:16:17+00:00"
            }}}
        });
        assert!(super::parse_upcoming_slate(&aired, Some("VBlcb4H3fdY")).is_none());
        assert!(super::player_confirms_not_upcoming(&aired));

        // Real payload shape of an overdue scheduled livestream (e.g. eMrhh_IxRd8)
        let overdue = json!({
            "playabilityStatus": {
                "status": "LIVE_STREAM_OFFLINE",
                "liveStreamability": { "liveStreamabilityRenderer": { "offlineSlate": { "liveStreamOfflineSlateRenderer": {
                    "scheduledStartTime": "1797739300",
                    "mainText": { "runs": [{ "text": "Waiting for " }, { "text": "Channel" }] }
                }}}}
            },
            "videoDetails": { "videoId": "eMrhh_IxRd8", "lengthSeconds": "0", "isLiveContent": true, "isUpcoming": true }
        });
        let slate = super::parse_upcoming_slate(&overdue, Some("eMrhh_IxRd8")).unwrap();
        assert_eq!(slate.start_time, Some(1797739300));
        assert!(!super::player_confirms_not_upcoming(&overdue));
    }

    #[test]
    fn unlock_challenges_keeps_fully_solved_formats_and_drops_unsolved_n_or_sig() {
        let mut r = json!({
            "streamingData": {
                "adaptiveFormats": [
                    {
                        "itag": 137,
                        "mimeType": "video/mp4; codecs=\"avc1.640028\"",
                        "signatureCipher": "s=SIG_OK&sp=sig&url=https%3A%2F%2Fr1.googlevideo.com%2Fvideoplayback%3Fn%3DN_OK%26clen%3D998877"
                    },
                    {
                        "itag": 248,
                        "mimeType": "video/webm; codecs=\"vp9\"",
                        "signatureCipher": "s=SIG_OK&sp=sig&url=https%3A%2F%2Fr1.googlevideo.com%2Fvideoplayback%3Fn%3DN_MISSING"
                    },
                    {
                        "itag": 140,
                        "mimeType": "audio/mp4; codecs=\"mp4a.40.2\"",
                        "url": "https://r1.googlevideo.com/videoplayback?n=N_OK&clen=112233"
                    }
                ],
                "formats": []
            }
        });
        let lists = ["adaptiveFormats", "formats"];
        let entries: Vec<Vec<Option<super::UnlockEntry>>> = lists
            .iter()
            .map(|list| {
                r.pointer(&format!("/streamingData/{list}"))
                    .and_then(serde_json::Value::as_array)
                    .cloned()
                    .unwrap_or_default()
                    .iter()
                    .map(super::parse_unlock_entry)
                    .collect()
            })
            .collect();
        let mut solved = crate::api::jsc::Solved::default();
        solved.sig.insert("SIG_OK".into(), "DECODED_SIG".into());
        solved.n.insert("N_OK".into(), "DECODED_N".into());
        super::apply_solved_challenges(&mut r, &lists, entries, &solved);

        let info = super::parse_player(&r);
        assert_eq!(info.video.len(), 1, "only itag 137 with both n and sig solved must be kept");
        assert_eq!(info.video[0].itag, 137);
        assert!(info.video[0].url.contains("sig=DECODED_SIG"));
        assert!(info.video[0].url.contains("n=DECODED_N"));
        assert_eq!(info.video[0].content_length, Some(998877), "parse_format should fall back to signed clen query param");
        assert_eq!(info.audio.len(), 1, "audio format with solved n must be kept");
        assert_eq!(info.audio[0].itag, 140);
        assert!(info.audio[0].url.contains("n=DECODED_N"));
        assert_eq!(info.audio[0].content_length, Some(112233));
    }

    #[test]
    fn url_clen_and_ytdlp_inventory_handle_clen_and_hls_only_vods() {
        #[cfg(windows)]
        fn ok_status() -> std::process::ExitStatus {
            use std::os::windows::process::ExitStatusExt;
            std::process::ExitStatus::from_raw(0)
        }
        #[cfg(unix)]
        fn ok_status() -> std::process::ExitStatus {
            use std::os::unix::process::ExitStatusExt;
            std::process::ExitStatus::from_raw(0)
        }

        assert_eq!(
            super::url_clen("https://rr2---sn-abc.googlevideo.com/videoplayback?expire=1&clen=48291023&mime=video%2Fmp4#frag"),
            Some(48291023)
        );
        assert_eq!(super::url_clen("https://rr2.googlevideo.com/videoplayback?clen=0"), None);
        assert_eq!(super::url_clen("https://rr2.googlevideo.com/videoplayback?itag=140"), None);

        // 1) Adaptive DASH JSON from yt-dlp with `filesize: null` must populate `content_length` from `&clen=`.
        let dash_json = serde_json::to_vec(&json!({
            "title": "Test DASH",
            "channel": "Author",
            "channel_id": "UC123",
            "duration": 120.0,
            "is_live": false,
            "formats": [
                {
                    "format_id": "248",
                    "url": "https://rr1.googlevideo.com/videoplayback?itag=248&clen=55443322",
                    "protocol": "https",
                    "ext": "webm",
                    "vcodec": "vp9",
                    "acodec": "none",
                    "width": 1920,
                    "height": 1080,
                    "fps": 30.0,
                    "tbr": 2500.0,
                    "filesize": null
                },
                {
                    "format_id": "251",
                    "url": "https://rr1.googlevideo.com/videoplayback?itag=251&clen=2211000",
                    "protocol": "https",
                    "ext": "webm",
                    "vcodec": "none",
                    "acodec": "opus",
                    "tbr": 160.0,
                    "filesize": null
                }
            ]
        }))
        .unwrap();
        let dash_out = std::process::Output {
            status: ok_status(),
            stdout: dash_json,
            stderr: Vec::new(),
        };
        let dash_info = super::ytdlp_inventory("vid_dash", &dash_out).unwrap();
        assert!(!dash_info.hls_only);
        assert_eq!(dash_info.video[0].content_length, Some(55443322));
        assert_eq!(dash_info.audio[0].content_length, Some(2211000));

        // 2) HLS-only VOD JSON from yt-dlp (m3u8 formats only, no direct https video) must set `hls_only = true`
        // so `playback_stream()` chooses `PlaybackStream::Hls` instead of sending `.m3u8` to Adaptive EDL `/s/{id}`.
        let master_url = "https://manifest.googlevideo.com/api/manifest/hls_variant/test_vod_master.m3u8";
        crate::player::proxy::remember_vod_playlist(
            master_url,
            "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=3200000,RESOLUTION=1920x1080,FRAME-RATE=30.0,CODECS=\"avc1.640028,mp4a.40.2\"\nhttps://manifest.googlevideo.com/rendition_1080.m3u8\n"
                .into(),
        );
        let hls_json = serde_json::to_vec(&json!({
            "title": "Test HLS VOD",
            "duration": 90.0,
            "is_live": false,
            "formats": [
                {
                    "format_id": "96",
                    "url": "https://manifest.googlevideo.com/rendition_1080.m3u8",
                    "manifest_url": master_url,
                    "protocol": "m3u8_native",
                    "ext": "mp4",
                    "vcodec": "avc1.640028",
                    "acodec": "mp4a.40.2",
                    "width": 1920,
                    "height": 1080,
                    "fps": 30.0,
                    "tbr": 3200.0
                }
            ]
        }))
        .unwrap();
        let hls_out = std::process::Output {
            status: ok_status(),
            stdout: hls_json,
            stderr: Vec::new(),
        };
        let hls_info = super::ytdlp_inventory("vid_hls", &hls_out).unwrap();
        assert!(hls_info.hls_only, "m3u8-only VOD must be marked hls_only");
        assert!(!hls_info.video.is_empty(), "quality menu variants must still be populated");
        let chosen = super::playback_stream(&hls_info, 1080, "h264", None, false, false);
        assert!(
            matches!(chosen, Some(super::PlaybackStream::Hls(u)) if u == master_url),
            "must route through PlaybackStream::Hls instead of Adaptive EDL"
        );
    }
}
