//! Subscription feed: parallel per-channel fetching with caching (like FreeTube's local feed).
use crate::api::types::*;
use crate::api::{innertube, services};
use crate::store::{self, Subscription};
use parking_lot::RwLock;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};

pub const VIDEOS_TAB: &str = "EgZ2aWRlb3PyBgQKAjoA";
pub const SHORTS_TAB: &str = "EgZzaG9ydHPyBgUKA5oBAA==";
pub const LIVE_TAB: &str = "EgdzdHJlYW1z8gYECgJ6AA==";

/// Cached "is live" flags in the feed cache count only this long without a fresher check.
const LIVE_STALE_SECS: i64 = 45 * 60;
/// A live check (probe of the channel's Live tab, or a feed that showed the stream) stays valid this long.
const LIVE_FRESH_SECS: i64 = 20 * 60;
/// Automatic live probes re-check a channel after this long.
const LIVE_RECHECK_SECS: i64 = 6 * 60;
/// Manual refresh (Refresh button, sign-in) re-checks channels immediately.
const LIVE_FORCE_RECHECK_SECS: i64 = 0;
/// Parallel live probes.
const LIVE_PROBE_WORKERS: usize = 12;
/// Without an account, the local feed cache is refreshed in the background when older than this.
const LOCAL_FEED_STALE_SECS: i64 = 30 * 60;
/// Never-visited channels show a "new video" indicator for unwatched uploads within 48 hours.
const NEW_VIDEO_DEFAULT_WINDOW_SECS: i64 = 48 * 3600;
/// Visited channels show a "new video" indicator for unwatched uploads newer than `seen_at`,
/// capped at 7 days so long absences don't light up every channel forever.
const NEW_VIDEO_MAX_WINDOW_SECS: i64 = 7 * 86400;
/// Minimum interval between automatic background channel status refreshes.
const AUTO_STATUS_REFRESH_INTERVAL_SECS: i64 = 5 * 60;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ChannelStatus {
    /// True when the channel has an active livestream or premiere right now.
    pub is_live: bool,
    pub live_video_id: Option<String>,
    pub live_title: Option<String>,
    pub live_viewers: Option<String>,
    pub new_videos: usize,
    pub latest_video_ts: Option<i64>,
    /// True when this channel has been fetched (observed feed or SQLite feed cache),
    /// distinguishing "checked and has 0 videos" from "never checked".
    pub latest_checked: bool,
    /// Scheduled livestreams and upcoming premieres found for this channel.
    pub upcoming_count: usize,
    pub upcoming_video_id: Option<String>,
    pub upcoming_title: Option<String>,
    pub upcoming_ts: Option<i64>,
    /// True when YouTube reports this channel was deleted, terminated, or no longer exists.
    pub is_dead: bool,
    pub dead_reason: Option<String>,
}

impl ChannelStatus {
    pub fn has_new(&self) -> bool {
        self.new_videos > 0
    }

    pub fn has_upcoming(&self) -> bool {
        self.upcoming_count > 0
    }
}

static STATUS_GENERATION: AtomicU64 = AtomicU64::new(1);
static LAST_STATUS_REFRESH: AtomicI64 = AtomicI64::new(0);
static STATUS_REFRESHING: AtomicBool = AtomicBool::new(false);
static LIVE_PROBING: AtomicBool = AtomicBool::new(false);

/// Extracts a compact viewer count (e.g. "1.2K", "1,2N", "452") from YouTube's
/// localized live viewer string ("1.2K watching", "1,2 N người đang xem", "452 đang xem").
pub fn compact_viewers(views_text: &str) -> Option<String> {
    let mut tokens = views_text.split_whitespace();
    let num = tokens.find(|t| t.chars().any(|c| c.is_ascii_digit()))?;
    // Trim trailing punctuation like "," or "."
    let num = num.trim_end_matches(|c: char| !c.is_alphanumeric());
    if num.is_empty() {
        return None;
    }
    // Some locales put a space before the unit ("1,2 N", "1,2 Tr", "1,2 тыс.")
    let unit = tokens.next().filter(|u| {
        let low = u.trim_end_matches('.').to_lowercase();
        matches!(
            low.as_str(),
            "n" | "tr" | "t" | "k" | "m" | "b"
                | "тыс" | "млн" | "млрд" | "тис" | "мың"
                | "bin" | "mn" | "tys" | "mln" | "tsd" | "mio" | "mrd"
                | "mil" | "mi" | "ألف" | "مليون"
        )
    });
    Some(match unit {
        Some(u) => format!("{num}{u}"),
        None => num.to_string(),
    })
}

/// The latest known live and upcoming state of one channel.
#[derive(Clone, Debug)]
struct LiveCheck {
    /// Active livestreams and premieres discovered on the channel's Live/Videos tabs (or feed).
    live: Vec<VideoItem>,
    /// Scheduled livestreams and upcoming premieres discovered on the channel's Live/Videos tabs.
    upcoming: Vec<VideoItem>,
    /// True when `live` and `upcoming` came from an authoritative probe of the channel's
    /// Live and Videos tabs (so empty lists prove the channel is not currently live/upcoming).
    authoritative: bool,
    checked_at: i64,
}

fn live_state() -> &'static RwLock<HashMap<String, LiveCheck>> {
    static MAP: OnceLock<RwLock<HashMap<String, LiveCheck>>> = OnceLock::new();
    MAP.get_or_init(|| RwLock::new(HashMap::new()))
}

fn dead_channels() -> &'static RwLock<HashMap<String, Option<String>>> {
    static MAP: OnceLock<RwLock<HashMap<String, Option<String>>>> = OnceLock::new();
    MAP.get_or_init(|| {
        let loaded = store::kv_get("dead_channels")
            .and_then(|s| serde_json::from_str::<HashMap<String, Option<String>>>(&s).ok())
            .unwrap_or_default();
        RwLock::new(loaded)
    })
}

fn save_dead_channels(map: &HashMap<String, Option<String>>) {
    if let Ok(json) = serde_json::to_string(map) {
        store::kv_set("dead_channels", &json);
    }
}

fn mark_channel_dead(channel_id: &str, reason: Option<String>) {
    if channel_id.is_empty() {
        return;
    }
    let mut map = dead_channels().write();
    if map.get(channel_id) != Some(&reason) {
        map.insert(channel_id.to_string(), reason);
        save_dead_channels(&map);
    }
}

pub fn forget_dead_channel(channel_id: &str) {
    mark_channel_alive(channel_id);
}

fn mark_channel_alive(channel_id: &str) {
    if channel_id.is_empty() {
        return;
    }
    let mut map = dead_channels().write();
    if map.remove(channel_id).is_some() {
        save_dead_channels(&map);
    }
}

/// Records a channel's live and upcoming state. An authoritative check (the channel's own
/// Live & Videos tabs) replaces what was known; a feed that merely shows a live stream can
/// only add to what is known, since a stream missing from a feed page proves nothing.
fn record_live_and_upcoming(
    channel_id: &str,
    live: Vec<VideoItem>,
    upcoming: Option<Vec<VideoItem>>,
    authoritative: bool,
) {
    if channel_id.is_empty()
        || (!authoritative && live.is_empty() && upcoming.is_none())
    {
        return;
    }
    let merge_videos = |incoming: Vec<VideoItem>, existing: Option<&[VideoItem]>| -> Vec<VideoItem> {
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for v in incoming {
            if seen.insert(v.id.clone()) {
                out.push(v);
            }
        }
        if let Some(prev) = existing {
            for v in prev {
                if seen.insert(v.id.clone()) {
                    out.push(v.clone());
                }
            }
        }
        out
    };
    let sig = |list: &[VideoItem]| -> Vec<(String, Option<String>)> {
        list.iter().map(|v| (v.id.clone(), v.views_text.clone())).collect()
    };
    let now = crate::api::json::now();
    let changed = {
        let mut map = live_state().write();
        let prev = map.get(channel_id);
        let prev_live_sig = prev.map(|c| sig(&c.live)).unwrap_or_default();
        let prev_up_len = prev.map_or(0, |c| c.upcoming.len());
        let prev_auth = prev.is_some_and(|c| c.authoritative && now.saturating_sub(c.checked_at) <= LIVE_FRESH_SECS);
        let next_live = if authoritative {
            live
        } else {
            merge_videos(live, prev.map(|c| c.live.as_slice()))
        };
        let next_up = match (authoritative, upcoming) {
            (true, Some(u)) => u,
            (false, Some(u)) => merge_videos(u, prev.map(|c| c.upcoming.as_slice())),
            (_, None) => prev.map(|c| c.upcoming.clone()).unwrap_or_default(),
        };
        let next_auth = authoritative || prev_auth;
        let changed = prev_live_sig != sig(&next_live)
            || prev_up_len != next_up.len()
            || prev.map(|c| c.authoritative) != Some(next_auth);
        map.insert(
            channel_id.to_string(),
            LiveCheck {
                live: next_live,
                upcoming: next_up,
                authoritative: next_auth,
                checked_at: now,
            },
        );
        changed
    };
    if changed {
        bump_status_generation();
    }
}

fn live_from_videos<'a>(videos: impl IntoIterator<Item = &'a VideoItem>) -> Vec<VideoItem> {
    let mut seen = HashSet::new();
    videos
        .into_iter()
        .filter(|v| v.is_live && !v.is_upcoming && seen.insert(v.id.clone()))
        .cloned()
        .collect()
}

pub fn status_generation() -> u64 {
    STATUS_GENERATION.load(Ordering::Relaxed)
}

pub fn bump_status_generation() {
    STATUS_GENERATION.fetch_add(1, Ordering::Relaxed);
}

type ObservedFeedMap = HashMap<String, (Vec<VideoItem>, i64)>;

fn observed_feed() -> &'static RwLock<ObservedFeedMap> {
    static MAP: OnceLock<RwLock<ObservedFeedMap>> = OnceLock::new();
    MAP.get_or_init(|| RwLock::new(HashMap::new()))
}

/// Records videos from a subscription feed (account or local) so the sidebar and
/// Channels page can highlight live channels and channels with new uploads immediately.
pub fn ingest_videos(videos: &[VideoItem]) {
    let subs = store::subscriptions();
    if subs.is_empty() {
        return;
    }
    let now = crate::api::json::now();
    let sub_ids: HashSet<&str> = subs.iter().map(|s| s.channel_id.as_str()).collect();
    let by_name: HashMap<String, &str> = subs
        .iter()
        .filter(|s| !s.name.trim().is_empty())
        .map(|s| (s.name.trim().to_lowercase(), s.channel_id.as_str()))
        .collect();

    let mut grouped: HashMap<String, Vec<VideoItem>> = HashMap::new();
    for v in videos {
        let cid = v
            .channel_id
            .as_deref()
            .filter(|id| sub_ids.contains(id))
            .or_else(|| by_name.get(&v.channel_name.trim().to_lowercase()).copied());
        if let Some(cid) = cid {
            grouped.entry(cid.to_string()).or_default().push(v.clone());
        }
    }

    for (cid, list) in &grouped {
        let live = live_from_videos(list);
        if !live.is_empty() {
            record_live_and_upcoming(cid, live, None, false);
        }
    }
    let mut obs = observed_feed().write();
    for (cid, list) in grouped {
        obs.insert(cid, (list, now));
    }
    drop(obs);
    bump_status_generation();
}

/// Updates live/upload status for a single channel when the user visits its page.
pub fn update_channel_from_items(channel_id: &str, items: &[Item]) {
    if channel_id.is_empty() || !store::is_subscribed(channel_id) {
        return;
    }
    let vids: Vec<VideoItem> = items
        .iter()
        .filter_map(|it| match it {
            Item::Video(v) => Some(v.clone()),
            _ => None,
        })
        .collect();
    if vids.is_empty() {
        return;
    }
    let live = live_from_videos(&vids);
    if !live.is_empty() {
        record_live_and_upcoming(channel_id, live, None, false);
    }
    let now = crate::api::json::now();
    let mut obs = observed_feed().write();
    let entry = obs.entry(channel_id.to_string()).or_insert_with(|| (Vec::new(), now));
    let prev_stale = now.saturating_sub(entry.1) > LIVE_STALE_SECS;
    let mut seen: HashSet<String> = vids.iter().map(|v| v.id.clone()).collect();
    let mut merged = vids;
    for mut old in entry.0.drain(..) {
        if seen.insert(old.id.clone()) {
            // Never revive expired live/upcoming flags when refreshing entry.1 = now
            if prev_stale {
                old.is_live = false;
            }
            if old.is_upcoming && old.published_ts.is_some_and(|ts| ts < now - 3600) {
                old.is_upcoming = false;
            }
            merged.push(old);
        }
    }
    entry.0 = merged;
    entry.1 = now;
    drop(obs);
    bump_status_generation();
}

/// Returns the best known scheduled start timestamp (unix seconds) for an upcoming video.
pub fn upcoming_start_time(v: &VideoItem) -> Option<i64> {
    crate::api::streams::upcoming_slate(&v.id)
        .and_then(|s| s.start_time)
        .or(v.published_ts)
}

/// Returns true when `v` is an upcoming event whose scheduled start time has already passed
/// (and it has not aired or started playing).
pub fn is_overdue_upcoming(v: &VideoItem, now: i64) -> bool {
    v.is_upcoming
        && !crate::api::streams::is_confirmed_not_upcoming(&v.id)
        && upcoming_start_time(v).is_some_and(|ts| ts <= now)
}

/// Returns true only when `v` is genuinely still upcoming (not already aired and not past its start time).
pub fn is_active_upcoming(v: &VideoItem, now: i64) -> bool {
    v.is_upcoming
        && !crate::api::streams::is_confirmed_not_upcoming(&v.id)
        && !upcoming_start_time(v).is_some_and(|ts| ts <= now)
}

/// Ensures an upcoming item from a `lockupViewModel` (which omits `upcomingEventData.startTime`)
/// resolves its `scheduledStartTime` from the Player API (cached per video ID) and clears
/// `is_upcoming` if YouTube confirms the video has already aired.
pub(crate) fn resolve_upcoming_start_time(v: &mut VideoItem) {
    if !v.is_upcoming || v.id.is_empty() {
        return;
    }
    if crate::api::streams::is_confirmed_not_upcoming(&v.id) {
        v.is_upcoming = false;
        return;
    }
    if let Some(slate) = crate::api::streams::upcoming_slate(&v.id) {
        if slate.start_time.is_some() {
            v.published_ts = slate.start_time;
        }
        return;
    }
    if v.published_ts.is_none() && !crate::offline::is_network_offline() {
        if let Some(slate) = crate::api::streams::fetch_web_upcoming_slate(&v.id) {
            if slate.start_time.is_some() {
                v.published_ts = slate.start_time;
            }
        } else if crate::api::streams::is_confirmed_not_upcoming(&v.id) {
            v.is_upcoming = false;
        }
    }
}

/// Pure status computation for a single channel (used by `channel_statuses` and unit tests).
pub(crate) fn compute_channel_status(
    videos: &[VideoItem],
    fetched_at: i64,
    seen_at: Option<i64>,
    watched_ids: &HashSet<String>,
    hide_shorts: bool,
    now: i64,
) -> ChannelStatus {
    let mut st = ChannelStatus::default();
    let live_fresh = now.saturating_sub(fetched_at) <= LIVE_STALE_SECS;
    let cutoff = match seen_at {
        Some(seen) => seen.max(now - NEW_VIDEO_MAX_WINDOW_SECS),
        None => now - NEW_VIDEO_DEFAULT_WINDOW_SECS,
    };

    for v in videos {
        if v.is_live {
            if live_fresh && !st.is_live {
                st.is_live = true;
                st.live_video_id = Some(v.id.clone());
                st.live_title = (!v.title.is_empty()).then(|| v.title.clone());
                st.live_viewers = v.views_text.clone().filter(|s| !s.is_empty());
            }
            continue;
        }
        if v.is_upcoming {
            if crate::api::streams::is_confirmed_not_upcoming(&v.id) {
                // Already aired — fall through so it can be treated as a normal video.
            } else if is_overdue_upcoming(v, now) {
                // Scheduled start time has already passed without going live: hide it.
                continue;
            } else {
                let up_ts = upcoming_start_time(v);
                st.upcoming_count += 1;
                let sooner = match (st.upcoming_ts, up_ts) {
                    (None, Some(_)) => true,
                    (None, None) => st.upcoming_video_id.is_none(),
                    (Some(cur), Some(ts)) => ts < cur,
                    (Some(_), None) => false,
                };
                if sooner {
                    st.upcoming_video_id = Some(v.id.clone());
                    st.upcoming_title = (!v.title.is_empty()).then(|| v.title.clone());
                    st.upcoming_ts = up_ts;
                }
                continue;
            }
        }
        let ts = v.published_ts.or_else(|| {
            v.is_short
                .then(|| crate::api::streams::cached_short_meta(&v.id).and_then(|(_, ts)| ts))
                .flatten()
        });
        if let Some(ts) = ts {
            // Always count Shorts toward latest channel activity (even when hide_shorts is on)
            // so active Shorts-focused channels aren't falsely marked as inactive.
            st.latest_video_ts = Some(st.latest_video_ts.map_or(ts, |cur| cur.max(ts)));
            if !(hide_shorts && v.is_short) && ts > cutoff && !watched_ids.contains(&v.id) {
                st.new_videos += 1;
            }
        }
    }
    st
}

/// Returns the known actively live streams and premieres for a single channel
/// (from the live/videos probe, observed feed, and feed cache), deduplicated by video ID.
pub fn channel_live_videos(channel_id: &str) -> Vec<VideoItem> {
    if crate::incognito::active() || channel_id.is_empty() {
        return Vec::new();
    }
    let now = crate::api::json::now();
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    if let Some(check) = live_state()
        .read()
        .get(channel_id)
        .filter(|c| now.saturating_sub(c.checked_at) <= LIVE_FRESH_SECS)
    {
        for v in &check.live {
            if !v.id.is_empty() && seen.insert(v.id.clone()) {
                out.push(v.clone());
            }
        }
        // An authoritative check proves what is currently live; do not resurface stale cache items.
        if check.authoritative {
            return out;
        }
    }
    let mut push_if_live = |v: &VideoItem| {
        if v.is_live && !v.is_upcoming && seen.insert(v.id.clone()) {
            out.push(v.clone());
        }
    };
    if let Some((obs_vids, obs_at)) = observed_feed().read().get(channel_id)
        && now.saturating_sub(*obs_at) <= LIVE_STALE_SECS
    {
        for v in obs_vids {
            push_if_live(v);
        }
    }
    if let Some((cached_vids, cache_at)) = store::feed_cache_get(channel_id)
        && now.saturating_sub(cache_at) <= LIVE_STALE_SECS
    {
        for v in &cached_vids {
            push_if_live(v);
        }
    }
    out
}

/// Returns the known upcoming premieres / scheduled livestreams for a single channel
/// (from the live-tab/videos-tab probe, observed feed, and feed cache), deduplicated by video ID.
pub fn channel_upcoming(channel_id: &str) -> Vec<VideoItem> {
    if crate::incognito::active() || channel_id.is_empty() {
        return Vec::new();
    }
    let now = crate::api::json::now();
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let mut push_if_upcoming = |v: &VideoItem| {
        if is_active_upcoming(v, now) && seen.insert(v.id.clone()) {
            out.push(v.clone());
        }
    };
    if let Some(check) = live_state()
        .read()
        .get(channel_id)
        .filter(|c| now.saturating_sub(c.checked_at) <= LIVE_FRESH_SECS)
    {
        for v in &check.upcoming {
            push_if_upcoming(v);
        }
        // An authoritative probe checked both Live and Videos tabs; don't resurface canceled/finished cache items.
        if check.authoritative {
            out.sort_by_key(|v| upcoming_start_time(v).unwrap_or(i64::MAX));
            return out;
        }
    }
    if let Some((obs_vids, _)) = observed_feed().read().get(channel_id) {
        for v in obs_vids {
            push_if_upcoming(v);
        }
    }
    if let Some((cached_vids, _)) = store::feed_cache_get(channel_id) {
        for v in &cached_vids {
            push_if_upcoming(v);
        }
    }
    out.sort_by_key(|v| upcoming_start_time(v).unwrap_or(i64::MAX));
    out
}

/// Computes live and new-video indicators for all subscribed channels from in-memory
/// feed observations and the local SQLite feed cache.
pub fn channel_statuses() -> HashMap<String, ChannelStatus> {
    if crate::incognito::active() {
        return HashMap::new();
    }
    let subs = store::subscriptions();
    if subs.is_empty() {
        return HashMap::new();
    }
    let now = crate::api::json::now();
    let seen_map = store::channel_seen_map();
    let watched_ids = store::history_video_ids();
    let cached_feeds = store::feed_cache_all();
    let hide_shorts = store::settings_snapshot().hide_shorts;
    let obs = observed_feed().read();
    let live = live_state().read();
    let dead = dead_channels().read();
    let mut out = HashMap::with_capacity(subs.len());

    for sub in &subs {
        let mut videos: Vec<VideoItem> = Vec::new();
        let mut seen_vids: HashSet<String> = HashSet::new();
        let mut fetched_at: i64 = 0;

        let mut has_data = false;
        let fresh_check = live
            .get(&sub.channel_id)
            .filter(|c| now.saturating_sub(c.checked_at) <= LIVE_FRESH_SECS);
        let auth_upcoming = fresh_check.is_some_and(|c| c.authoritative);
        // Authoritative upcoming items from the channel's Live/Videos tabs must be inserted first
        // so they aren't shadowed by RSS / cached copies of the same video.
        if let Some(check) = fresh_check {
            for v in &check.upcoming {
                if is_active_upcoming(v, now) && seen_vids.insert(v.id.clone()) {
                    videos.push(v.clone());
                }
            }
        }
        if let Some((obs_vids, obs_at)) = obs.get(&sub.channel_id) {
            has_data = true;
            fetched_at = fetched_at.max(*obs_at);
            for v in obs_vids {
                if seen_vids.insert(v.id.clone()) {
                    let mut v = v.clone();
                    if v.is_upcoming && (auth_upcoming || crate::api::streams::is_confirmed_not_upcoming(&v.id)) {
                        v.is_upcoming = false;
                    }
                    videos.push(v);
                }
            }
        }
        if let Some((cached_vids, cache_at)) = cached_feeds.get(&sub.channel_id) {
            let cache_at = *cache_at;
            has_data = true;
            // live flags in the cache only count from the cache's own time
            let cache_is_older = fetched_at > cache_at;
            if fetched_at == 0 {
                fetched_at = cache_at;
            }
            for v in cached_vids {
                if seen_vids.insert(v.id.clone()) {
                    let mut v = v.clone();
                    if cache_is_older && now.saturating_sub(cache_at) > LIVE_STALE_SECS {
                        v.is_live = false;
                    }
                    if v.is_upcoming && (auth_upcoming || crate::api::streams::is_confirmed_not_upcoming(&v.id)) {
                        v.is_upcoming = false;
                    }
                    videos.push(v);
                }
            }
        }
        let mut st = compute_channel_status(
            &videos,
            fetched_at,
            seen_map.get(&sub.channel_id).copied(),
            &watched_ids,
            hide_shorts,
            now,
        );
        st.latest_checked = has_data;
        // a recent live check (Live/Videos tab probe or a feed showing the stream) wins over cached flags
        if let Some(check) = live.get(&sub.channel_id).filter(|c| now.saturating_sub(c.checked_at) <= LIVE_FRESH_SECS) {
            match check.live.first() {
                Some(v) => {
                    st.is_live = true;
                    st.live_video_id = (!v.id.is_empty()).then(|| v.id.clone()).or(st.live_video_id.take());
                    st.live_title = (!v.title.is_empty()).then(|| v.title.clone()).or(st.live_title.take());
                    st.live_viewers = v.views_text.clone().filter(|s| !s.is_empty()).or(st.live_viewers.take());
                }
                None if check.authoritative => {
                    st.is_live = false;
                    st.live_video_id = None;
                    st.live_title = None;
                    st.live_viewers = None;
                }
                None => {}
            }
        }
        if let Some(reason) = dead.get(&sub.channel_id) {
            st.is_dead = true;
            st.dead_reason = reason.clone();
            st.latest_checked = true;
            st.is_live = false;
            st.new_videos = 0;
        }
        if st.is_live || st.has_new() || st.has_upcoming() || st.latest_video_ts.is_some() || st.latest_checked || st.is_dead {
            out.insert(sub.channel_id.clone(), st);
        }
    }
    out
}

/// Sorts subscriptions so live channels appear first, then channels with new videos
/// (most recently uploaded first), then remaining channels alphabetically.
pub fn sort_subscriptions_by_status(subs: &mut [Subscription], statuses: &HashMap<String, ChannelStatus>) {
    subs.sort_by(|a, b| {
        let sa = statuses.get(&a.channel_id);
        let sb = statuses.get(&b.channel_id);
        let rank = |s: Option<&ChannelStatus>| -> u8 {
            match s {
                Some(st) if st.is_live => 0,
                Some(st) if st.has_new() => 1,
                _ => 2,
            }
        };
        rank(sa)
            .cmp(&rank(sb))
            .then_with(|| {
                if rank(sa) == 1 {
                    let ta = sa.and_then(|s| s.latest_video_ts).unwrap_or(0);
                    let tb = sb.and_then(|s| s.latest_video_ts).unwrap_or(0);
                    tb.cmp(&ta)
                } else {
                    std::cmp::Ordering::Equal
                }
            })
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
}

/// Refreshes live and new-video statuses for subscribed channels in the background.
/// Returns `true` when new data was fetched and the UI should redraw.
pub fn refresh_channel_statuses(force: bool) -> bool {
    if crate::incognito::active() {
        return false;
    }
    let now = crate::api::json::now();
    let mut updated = false;
    let due = force || now - LAST_STATUS_REFRESH.load(Ordering::Relaxed) >= AUTO_STATUS_REFRESH_INTERVAL_SECS;
    if due && !STATUS_REFRESHING.swap(true, Ordering::SeqCst) {
        struct Guard;
        impl Drop for Guard {
            fn drop(&mut self) {
                STATUS_REFRESHING.store(false, Ordering::SeqCst);
            }
        }
        let _guard = Guard;
        LAST_STATUS_REFRESH.store(now, Ordering::Relaxed);
        // new uploads: the account's feed when signed in, else the local per-channel feed
        let mut from_account = false;
        if crate::api::auth::signed_in()
            && let Ok((mut vids, _)) = crate::api::auth::subscriptions_videos(2) {
                sort_feed(&mut vids);
                ingest_videos(&vids);
                from_account = true;
                updated = true;
            }
        if !from_account {
            let subs = store::subscriptions();
            let stale = subs.iter().any(|s| {
                store::feed_cache_get(&s.channel_id)
                    .map(|(_, at)| now - at > LOCAL_FEED_STALE_SECS)
                    .unwrap_or(true)
            });
            if !subs.is_empty() && (stale || force) {
                let (vids, _) = refresh(None, |_, _| {});
                ingest_videos(&vids);
            }
            updated = true;
        }
    }
    // live: every channel's own Live tab, since feeds miss long-running and older streams
    if probe_live_channels(force) {
        updated = true;
    }
    updated
}

/// Checks each subscribed channel's Live tab (in parallel) for a stream that is live now.
/// Channels checked recently are skipped. Returns `true` when any channel was checked.
pub fn probe_live_channels(force: bool) -> bool {
    if crate::incognito::active() {
        return false;
    }
    let subs = store::subscriptions();
    if subs.is_empty() {
        return false;
    }
    if LIVE_PROBING.swap(true, Ordering::SeqCst) {
        return false;
    }
    struct Guard;
    impl Drop for Guard {
        fn drop(&mut self) {
            LIVE_PROBING.store(false, Ordering::SeqCst);
        }
    }
    let _guard = Guard;
    let now = crate::api::json::now();
    let recheck = if force { LIVE_FORCE_RECHECK_SECS } else { LIVE_RECHECK_SECS };
    let targets: Vec<String> = {
        let state = live_state().read();
        let mut t: Vec<(i64, String)> = subs
            .into_iter()
            .filter_map(|s| {
                let last = state.get(&s.channel_id).map_or(0, |c| c.checked_at);
                (now.saturating_sub(last) >= recheck).then_some((last, s.channel_id))
            })
            .collect();
        // the longest-unchecked first
        t.sort_by_key(|(last, _)| *last);
        t.into_iter().map(|(_, id)| id).collect()
    };
    if targets.is_empty() {
        return false;
    }
    let targets = Arc::new(targets);
    let next = Arc::new(AtomicUsize::new(0));
    let workers = LIVE_PROBE_WORKERS.min(targets.len());
    let handles: Vec<_> = (0..workers)
        .map(|_| {
            let (targets, next) = (targets.clone(), next.clone());
            std::thread::spawn(move || loop {
                let i = next.fetch_add(1, Ordering::SeqCst);
                let Some(id) = targets.get(i) else { break };
                if crate::incognito::active() {
                    break;
                }
                // a failed request says nothing about the stream: keep what was known
                if let Ok((live, upcoming)) = innertube::channel_live_and_upcoming(id) {
                    record_live_and_upcoming(id, live, Some(upcoming), true);
                }
            })
        })
        .collect();
    for h in handles {
        let _ = h.join();
    }
    bump_status_generation();
    true
}

pub fn cached_feed(channel_filter: Option<&[String]>) -> (Vec<VideoItem>, Option<i64>) {
    let subs = store::subscriptions();
    let mut all = Vec::new();
    let mut oldest: Option<i64> = None;
    for s in subs {
        if let Some(f) = channel_filter
            && !f.contains(&s.channel_id) {
                continue;
            }
        if let Some((vids, at)) = store::feed_cache_get(&s.channel_id) {
            oldest = Some(oldest.map_or(at, |o: i64| o.min(at)));
            all.extend(vids);
        }
    }
    sort_feed(&mut all);
    (all, oldest)
}

pub fn sort_feed(v: &mut Vec<VideoItem>) {
    v.sort_by_key(|a| std::cmp::Reverse(a.published_ts.unwrap_or(0)));
    let mut seen = std::collections::HashSet::new();
    v.retain(|x| seen.insert(x.id.clone()));
}

fn fetch_channel(sub: &Subscription, full: bool, shorts: bool, live: bool) -> Option<Vec<VideoItem>> {
    let mut out: Vec<VideoItem> = Vec::new();
    let mut ok = false;
    if full
        && let Ok(p) = innertube::channel(&sub.channel_id, Some(VIDEOS_TAB)) {
            ok = true;
            // refresh name/avatar in subscription list
            if !p.info.name.is_empty() {
                store::subscribe(&sub.channel_id, &p.info.name, p.info.avatar.as_deref());
            }
            let rss_dates = None::<()>;
            let _ = rss_dates;
            let videos_tab_selected = p.tabs.iter().any(|tb| tb.selected && tb.kind == "videos");
            let mut probe_live: Vec<VideoItem> = Vec::new();
            let mut probe_upcoming: Vec<VideoItem> = Vec::new();
            let mut seen_probe_live = std::collections::HashSet::new();
            let mut seen_probe_upcoming = std::collections::HashSet::new();
            let now = crate::api::json::now();
            let mut checked_live_tab = false;
            for item in p.page.items {
                if let Item::Video(mut v) = item {
                    if v.is_upcoming {
                        resolve_upcoming_start_time(&mut v);
                    }
                    if is_overdue_upcoming(&v, now) {
                        continue;
                    }
                    if videos_tab_selected {
                        if v.is_live && !v.is_upcoming && seen_probe_live.insert(v.id.clone()) {
                            probe_live.push(v.clone());
                        } else if is_active_upcoming(&v, now) && seen_probe_upcoming.insert(v.id.clone()) {
                            probe_upcoming.push(v.clone());
                        }
                    }
                    out.push(v);
                }
            }
            for (tab, flag) in [(SHORTS_TAB, shorts), (LIVE_TAB, live)] {
                if flag
                    && let Ok(mut t) = innertube::channel(&sub.channel_id, Some(tab)) {
                        for it in &mut t.page.items {
                            if let Item::Video(v) = it
                                && v.is_upcoming
                            {
                                resolve_upcoming_start_time(v);
                            }
                        }
                        if tab == LIVE_TAB {
                            checked_live_tab = true;
                            // Only treat LIVE_TAB items as Live-tab entries if YouTube actually selected
                            // the Live/Streams tab (channels without a Live tab fall back to the Home tab).
                            let live_tab_selected = t
                                .tabs
                                .iter()
                                .any(|tb| tb.selected && matches!(tb.kind.as_str(), "streams" | "live"));
                            if live_tab_selected {
                                let videos: Vec<&VideoItem> = t.page.items.iter().filter_map(|i| match i {
                                    Item::Video(v) => Some(v),
                                    _ => None,
                                }).collect();
                                for v in live_from_videos(videos.iter().copied()) {
                                    if seen_probe_live.insert(v.id.clone()) {
                                        probe_live.push(v);
                                    }
                                }
                                for v in videos {
                                    if is_active_upcoming(v, now) && seen_probe_upcoming.insert(v.id.clone()) {
                                        probe_upcoming.push(v.clone());
                                    }
                                }
                            }
                        }
                        out.extend(t.page.items.into_iter().filter_map(|i| match i {
                            Item::Video(mut v) => {
                                if is_overdue_upcoming(&v, now) {
                                    return None;
                                }
                                if v.channel_name.is_empty() {
                                    v.channel_name = sub.name.clone();
                                }
                                v.channel_id.get_or_insert(sub.channel_id.clone());
                                // shorts lack dates; place them by fetch time ordering (never overwrite upcoming videos)
                                if v.published_ts.is_none() && !v.is_upcoming {
                                    v.published_ts = Some(crate::api::json::now() - 7 * 86400);
                                }
                                Some(v)
                            }
                            _ => None,
                        }));
                    }
            }
            if videos_tab_selected && checked_live_tab {
                record_live_and_upcoming(&sub.channel_id, probe_live, Some(probe_upcoming), true);
            } else if videos_tab_selected && (!probe_live.is_empty() || !probe_upcoming.is_empty()) {
                record_live_and_upcoming(&sub.channel_id, probe_live, Some(probe_upcoming), false);
            }
        }
    if !ok
        && let Ok((_, vids)) = services::channel_rss(&sub.channel_id) {
            ok = true;
            out = vids;
            if !shorts {
                out.retain(|v| !v.is_short);
            }
        }
    if !ok {
        return None;
    }
    for v in out.iter_mut() {
        if v.channel_name.is_empty() {
            v.channel_name = sub.name.clone();
        }
        v.channel_id.get_or_insert(sub.channel_id.clone());
        if v.channel_avatar.is_none() {
            v.channel_avatar = sub.avatar.clone();
        }
    }
    Some(out)
}

/// Refreshes the feed for all (or filtered) subscriptions. `progress(done, total)` is called from worker threads.
pub fn refresh(channel_filter: Option<Vec<String>>, progress: impl Fn(usize, usize) + Send + Sync + 'static) -> (Vec<VideoItem>, usize) {
    let s = store::settings_snapshot();
    let full = s.feed_source != "rss";
    let (shorts, live) = (s.feed_include_shorts && !s.hide_shorts, s.feed_include_live);
    let subs: Vec<Subscription> = store::subscriptions()
        .into_iter()
        .filter(|x| channel_filter.as_ref().map(|f| f.contains(&x.channel_id)).unwrap_or(true))
        .collect();
    let total = subs.len();
    let subs = Arc::new(subs);
    let next = Arc::new(AtomicUsize::new(0));
    let done = Arc::new(AtomicUsize::new(0));
    let failed = Arc::new(AtomicUsize::new(0));
    let progress = Arc::new(progress);
    let workers = 8.min(total.max(1));
    let mut handles = Vec::new();
    for _ in 0..workers {
        let (subs, next, done, failed, progress) = (subs.clone(), next.clone(), done.clone(), failed.clone(), progress.clone());
        handles.push(std::thread::spawn(move || {
            loop {
                let i = next.fetch_add(1, Ordering::SeqCst);
                let Some(sub) = subs.get(i) else { break };
                match fetch_channel(sub, full, shorts, live) {
                    Some(v) => store::feed_cache_put(&sub.channel_id, &v),
                    None => {
                        failed.fetch_add(1, Ordering::SeqCst);
                    }
                }
                let d = done.fetch_add(1, Ordering::SeqCst) + 1;
                progress(d, total);
            }
        }));
    }
    for h in handles {
        let _ = h.join();
    }
    let filter = channel_filter.as_deref();
    let (feed, _) = cached_feed(filter);
    ingest_videos(&feed);
    (feed, failed.load(Ordering::SeqCst))
}

/// Scans all subscribed channels in parallel to find each channel's most recent upload date.
/// Uses YouTube's lightweight RSS feed first and falls back to the channel's Videos tab via Innertube.
/// Results are saved in the SQLite feed cache so `channel_statuses()` reflects them immediately
/// and across restarts. Returns `(checked_ok, failed)`.
pub fn scan_channel_activity(progress: impl Fn(usize, usize) + Send + Sync + 'static) -> (usize, usize) {
    if crate::incognito::active() {
        return (0, 0);
    }
    let subs = store::subscriptions();
    let total = subs.len();
    if total == 0 {
        return (0, 0);
    }
    let subs = Arc::new(subs);
    let next = Arc::new(AtomicUsize::new(0));
    let done = Arc::new(AtomicUsize::new(0));
    let ok_count = Arc::new(AtomicUsize::new(0));
    let failed = Arc::new(AtomicUsize::new(0));
    let progress = Arc::new(progress);
    let workers = 8.min(total);
    let mut handles = Vec::with_capacity(workers);
    for _ in 0..workers {
        let (subs, next, done, ok_count, failed, progress) = (
            subs.clone(),
            next.clone(),
            done.clone(),
            ok_count.clone(),
            failed.clone(),
            progress.clone(),
        );
        handles.push(std::thread::spawn(move || loop {
            let i = next.fetch_add(1, Ordering::SeqCst);
            let Some(sub) = subs.get(i) else { break };
            if crate::incognito::active() {
                break;
            }
            let (probe, from_rss) = match services::channel_rss(&sub.channel_id) {
                Ok((_, vids)) if !vids.is_empty() => (innertube::ChannelProbe::Active(vids), true),
                _ => (innertube::probe_channel_videos(&sub.channel_id, VIDEOS_TAB), false),
            };
            match probe {
                innertube::ChannelProbe::Active(mut vids) => {
                    mark_channel_alive(&sub.channel_id);
                    // RSS already includes Shorts with exact dates; when falling back to Videos tab,
                    // also check the newest Short on the Shorts tab so Shorts-only channels count as active.
                    if !from_rss
                        && let Ok(sp) = innertube::channel(&sub.channel_id, Some(SHORTS_TAB))
                        && let Some(mut newest_short) = sp.page.items.into_iter().find_map(|i| match i {
                            Item::Video(v) => Some(v),
                            _ => None,
                        })
                    {
                        if newest_short.published_ts.is_none()
                            && let Some((vw, Some(ts))) = crate::api::streams::probe_short_meta(&newest_short.id)
                        {
                            newest_short.published_ts = Some(ts);
                            if newest_short.views_text.is_none() {
                                newest_short.views_text = vw;
                            }
                        }
                        if newest_short.published_ts.is_some() {
                            vids.push(newest_short);
                        }
                    }
                    for v in vids.iter_mut() {
                        if v.channel_name.is_empty() {
                            v.channel_name = sub.name.clone();
                        }
                        v.channel_id.get_or_insert(sub.channel_id.clone());
                        if v.channel_avatar.is_none() {
                            v.channel_avatar = sub.avatar.clone();
                        }
                    }
                    store::feed_cache_put(&sub.channel_id, &vids);
                    ok_count.fetch_add(1, Ordering::Relaxed);
                }
                innertube::ChannelProbe::Dead(reason) => {
                    mark_channel_dead(&sub.channel_id, reason);
                    ok_count.fetch_add(1, Ordering::Relaxed);
                }
                innertube::ChannelProbe::Error => {
                    failed.fetch_add(1, Ordering::Relaxed);
                }
            }
            let d = done.fetch_add(1, Ordering::SeqCst) + 1;
            progress(d, total);
        }));
    }
    for h in handles {
        let _ = h.join();
    }
    bump_status_generation();
    (ok_count.load(Ordering::Relaxed), failed.load(Ordering::Relaxed))
}

#[cfg(test)]
mod channel_status_tests {
    use super::*;

    fn video(id: &str, age_secs: i64, now: i64) -> VideoItem {
        VideoItem {
            id: id.to_string(),
            title: format!("Title {id}"),
            published_ts: Some(now - age_secs),
            ..Default::default()
        }
    }

    #[test]
    fn detects_live_and_new_videos_and_clears_when_seen_or_watched() {
        let now = 1_750_000_000;
        let mut live = video("live1", 60, now);
        live.is_live = true;
        live.title = "Coding Live".into();
        let fresh = video("v1", 3600, now);
        let old = video("v2", 5 * 86400, now);
        let mut upcoming = video("up1", -3600, now);
        upcoming.is_upcoming = true;

        let watched = HashSet::new();
        let st = compute_channel_status(&[live.clone(), fresh.clone(), old.clone(), upcoming.clone()], now - 60, None, &watched, false, now);
        assert!(st.is_live);
        assert_eq!(st.live_video_id.as_deref(), Some("live1"));
        assert_eq!(st.live_title.as_deref(), Some("Coding Live"));
        assert_eq!(st.new_videos, 1);

        // Visiting the channel clears the new-video count while keeping live active.
        let st_seen = compute_channel_status(&[live.clone(), fresh.clone(), old.clone()], now - 60, Some(now - 600), &watched, false, now);
        assert!(st_seen.is_live);
        assert_eq!(st_seen.new_videos, 0);

        // Watching the new video also clears the new-video count.
        let mut watched = HashSet::new();
        watched.insert("v1".to_string());
        let st_watched = compute_channel_status(&[fresh.clone(), old.clone()], now - 60, None, &watched, false, now);
        assert!(!st_watched.is_live);
        assert_eq!(st_watched.new_videos, 0);

        // Stale cache (> 2h old) does not falsely report a channel as live.
        let st_stale = compute_channel_status(&[live], now - 3 * 3600, None, &HashSet::new(), false, now);
        assert!(!st_stale.is_live);
    }

    #[test]
    fn respects_hide_shorts_and_sorts_live_then_new_then_name() {
        let now = 1_750_000_000;
        let mut short = video("s1", 600, now);
        short.is_short = true;
        let st_shown = compute_channel_status(&[short.clone()], now, None, &HashSet::new(), false, now);
        assert_eq!(st_shown.new_videos, 1);
        let st_hidden = compute_channel_status(&[short], now, None, &HashSet::new(), true, now);
        assert_eq!(st_hidden.new_videos, 0);

        let mut subs = vec![
            Subscription { channel_id: "c_plain".into(), name: "Alpha".into(), avatar: None },
            Subscription { channel_id: "c_new_old".into(), name: "Beta".into(), avatar: None },
            Subscription { channel_id: "c_live".into(), name: "Zeta".into(), avatar: None },
            Subscription { channel_id: "c_new_fresh".into(), name: "Gamma".into(), avatar: None },
        ];
        let mut statuses = HashMap::new();
        statuses.insert("c_live".into(), ChannelStatus { is_live: true, ..Default::default() });
        statuses.insert("c_new_old".into(), ChannelStatus { new_videos: 1, latest_video_ts: Some(now - 7200), ..Default::default() });
        statuses.insert("c_new_fresh".into(), ChannelStatus { new_videos: 2, latest_video_ts: Some(now - 600), ..Default::default() });

        sort_subscriptions_by_status(&mut subs, &statuses);
        let order: Vec<&str> = subs.iter().map(|s| s.channel_id.as_str()).collect();
        assert_eq!(order, vec!["c_live", "c_new_fresh", "c_new_old", "c_plain"]);
    }

    #[test]
    fn authoritative_live_state_supports_multiple_streams_and_clears_ended_streams() {
        let cid = "UC_audit_multi_live_test";
        let now = crate::api::json::now();
        let mut s1 = video("live_a", 10, now);
        s1.is_live = true;
        let mut s2 = video("live_b", 20, now);
        s2.is_live = true;

        // Seed observed_feed with a live stream
        observed_feed().write().insert(cid.to_string(), (vec![s1.clone()], now));

        // Authoritative probe sees two simultaneous streams
        record_live_and_upcoming(cid, vec![s1.clone(), s2.clone()], Some(vec![]), true);
        let active = channel_live_videos(cid);
        let ids: Vec<&str> = active.iter().map(|v| v.id.as_str()).collect();
        assert_eq!(ids, vec!["live_a", "live_b"]);

        // Later authoritative probe confirms all streams ended: stale observed_feed must NOT resurface them
        record_live_and_upcoming(cid, vec![], Some(vec![]), true);
        assert!(channel_live_videos(cid).is_empty());

        // Cleanup global state used by this test
        live_state().write().remove(cid);
        observed_feed().write().remove(cid);
    }

    #[test]
    fn merges_premiering_into_live_and_all_upcoming_into_scheduled_live() {
        let now = 1_750_000_000;
        let mut prem_live = video("prem_now", 30, now);
        prem_live.is_live = true;
        prem_live.is_premiere = true;

        let mut up_prem = video("up_prem", -7200, now);
        up_prem.is_upcoming = true;
        up_prem.is_premiere = true;

        let mut up_live = video("up_live", -1800, now);
        up_live.is_upcoming = true;
        up_live.is_premiere = false;

        let st = compute_channel_status(
            &[prem_live, up_prem, up_live],
            now,
            None,
            &HashSet::new(),
            false,
            now,
        );
        assert!(st.is_live);
        assert_eq!(st.live_video_id.as_deref(), Some("prem_now"));
        assert_eq!(st.upcoming_count, 2);
        // Soonest upcoming event across both scheduled live and upcoming premiere is chosen
        assert_eq!(st.upcoming_video_id.as_deref(), Some("up_live"));
        assert_eq!(st.upcoming_ts, Some(now + 1800));
    }

    #[test]
    fn hides_overdue_upcoming_and_unmarks_confirmed_aired_videos() {
        let now = crate::api::json::now();
        // Overdue scheduled livestream (start_time 9h in the past, like eMrhh_IxRd8)
        let mut overdue = video("overdue_live_test", 9 * 3600, now);
        overdue.is_upcoming = true;

        // Already-aired premiere with stale is_upcoming=true from cache (like VBlcb4H3fdY)
        let mut aired = video("aired_prem_test", 3600, now);
        aired.is_upcoming = true;
        crate::api::streams::mark_not_upcoming(&aired.id);

        // Legitimate future upcoming event (1h in the future)
        let mut future_up = video("future_up_test", -3600, now);
        future_up.is_upcoming = true;

        assert!(is_overdue_upcoming(&overdue, now));
        assert!(!is_active_upcoming(&overdue, now));
        assert!(!is_overdue_upcoming(&aired, now));
        assert!(!is_active_upcoming(&aired, now));
        assert!(is_active_upcoming(&future_up, now));

        let st = compute_channel_status(
            &[overdue.clone(), aired.clone(), future_up.clone()],
            now,
            None,
            &HashSet::new(),
            false,
            now,
        );
        // Only the future upcoming event counts toward upcoming_count
        assert_eq!(st.upcoming_count, 1);
        assert_eq!(st.upcoming_video_id.as_deref(), Some("future_up_test"));
        // The already-aired video is counted as a normal video, while the overdue event is ignored
        assert_eq!(st.new_videos, 1);

        // Overdue upcoming events are filtered out globally; already-aired videos are NOT filtered out
        let settings = store::Settings::default();
        assert!(store::is_filtered(&overdue, &settings));
        assert!(!store::is_filtered(&aired, &settings));
        assert!(!store::is_filtered(&future_up, &settings));
    }
}
