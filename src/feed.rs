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

/// Live streams older than this in a stale cache aren't treated as currently live.
const LIVE_STALE_SECS: i64 = 2 * 3600;
/// Never-visited channels show a "new video" indicator for unwatched uploads within 48 hours.
const NEW_VIDEO_DEFAULT_WINDOW_SECS: i64 = 48 * 3600;
/// Visited channels show a "new video" indicator for unwatched uploads newer than `seen_at`,
/// capped at 7 days so long absences don't light up every channel forever.
const NEW_VIDEO_MAX_WINDOW_SECS: i64 = 7 * 86400;
/// Minimum interval between automatic background channel status refreshes.
const AUTO_STATUS_REFRESH_INTERVAL_SECS: i64 = 5 * 60;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ChannelStatus {
    pub is_live: bool,
    pub live_video_id: Option<String>,
    pub live_title: Option<String>,
    pub new_videos: usize,
    pub latest_video_ts: Option<i64>,
}

impl ChannelStatus {
    pub fn has_new(&self) -> bool {
        self.new_videos > 0
    }
}

static STATUS_GENERATION: AtomicU64 = AtomicU64::new(1);
static LAST_STATUS_REFRESH: AtomicI64 = AtomicI64::new(0);
static STATUS_REFRESHING: AtomicBool = AtomicBool::new(false);

pub fn status_generation() -> u64 {
    STATUS_GENERATION.load(Ordering::Relaxed)
}

pub fn bump_status_generation() {
    STATUS_GENERATION.fetch_add(1, Ordering::Relaxed);
}

pub fn is_status_refreshing() -> bool {
    STATUS_REFRESHING.load(Ordering::Relaxed)
}

fn observed_feed() -> &'static RwLock<HashMap<String, (Vec<VideoItem>, i64)>> {
    static MAP: OnceLock<RwLock<HashMap<String, (Vec<VideoItem>, i64)>>> = OnceLock::new();
    MAP.get_or_init(|| RwLock::new(HashMap::new()))
}

/// Records videos from a subscription feed (account or local) so the sidebar and
/// Channels page can highlight live channels and channels with new uploads immediately.
/// When `full_snapshot` is true, channels absent from `videos` have any previously
/// observed `is_live` flag cleared so ended streams stop showing as live.
pub fn ingest_videos(videos: &[VideoItem], full_snapshot: bool) {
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

    let mut obs = observed_feed().write();
    if full_snapshot {
        for (cid, (existing, fetched_at)) in obs.iter_mut() {
            if !grouped.contains_key(cid) {
                for v in existing.iter_mut() {
                    v.is_live = false;
                }
                *fetched_at = now;
            }
        }
    }
    for (cid, list) in grouped {
        obs.insert(cid, (list, now));
    }
    drop(obs);
    LAST_STATUS_REFRESH.store(now, Ordering::Relaxed);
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
    let now = crate::api::json::now();
    let mut obs = observed_feed().write();
    let entry = obs.entry(channel_id.to_string()).or_insert_with(|| (Vec::new(), now));
    let mut seen: HashSet<String> = vids.iter().map(|v| v.id.clone()).collect();
    let mut merged = vids;
    for old in entry.0.drain(..) {
        if seen.insert(old.id.clone()) {
            merged.push(old);
        }
    }
    entry.0 = merged;
    entry.1 = now;
    drop(obs);
    bump_status_generation();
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
            }
            continue;
        }
        if v.is_upcoming {
            continue;
        }
        if hide_shorts && v.is_short {
            continue;
        }
        if let Some(ts) = v.published_ts {
            st.latest_video_ts = Some(st.latest_video_ts.map_or(ts, |cur| cur.max(ts)));
            if ts > cutoff && !watched_ids.contains(&v.id) {
                st.new_videos += 1;
            }
        }
    }
    st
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
    let watched_ids: HashSet<String> = store::progress_map().into_keys().collect();
    let hide_shorts = store::settings_snapshot().hide_shorts;
    let obs = observed_feed().read();
    let mut out = HashMap::with_capacity(subs.len());

    for sub in &subs {
        let mut videos: Vec<VideoItem> = Vec::new();
        let mut seen_vids: HashSet<String> = HashSet::new();
        let mut fetched_at: i64 = 0;

        if let Some((obs_vids, obs_at)) = obs.get(&sub.channel_id) {
            fetched_at = fetched_at.max(*obs_at);
            for v in obs_vids {
                if seen_vids.insert(v.id.clone()) {
                    videos.push(v.clone());
                }
            }
        }
        if let Some((cached_vids, cache_at)) = store::feed_cache_get(&sub.channel_id) {
            // If `obs` is newer than SQLite cache, don't let stale cache flags resurrect ended streams.
            let cache_is_older = fetched_at > cache_at;
            if fetched_at == 0 {
                fetched_at = cache_at;
            }
            for mut v in cached_vids {
                if seen_vids.insert(v.id.clone()) {
                    if cache_is_older {
                        v.is_live = false;
                    }
                    videos.push(v);
                }
            }
        }
        if videos.is_empty() {
            continue;
        }
        let st = compute_channel_status(
            &videos,
            fetched_at,
            seen_map.get(&sub.channel_id).copied(),
            &watched_ids,
            hide_shorts,
            now,
        );
        if st.is_live || st.has_new() || st.latest_video_ts.is_some() {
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
    if !force && now - LAST_STATUS_REFRESH.load(Ordering::Relaxed) < AUTO_STATUS_REFRESH_INTERVAL_SECS {
        return false;
    }
    if STATUS_REFRESHING.swap(true, Ordering::SeqCst) {
        return false;
    }
    struct Guard;
    impl Drop for Guard {
        fn drop(&mut self) {
            STATUS_REFRESHING.store(false, Ordering::SeqCst);
        }
    }
    let _guard = Guard;

    if crate::api::auth::signed_in() {
        if let Ok((mut vids, _)) = crate::api::auth::subscriptions_videos(2) {
            sort_feed(&mut vids);
            ingest_videos(&vids, true);
            return true;
        }
    }

    let subs = store::subscriptions();
    if subs.is_empty() {
        return false;
    }
    let stale = force
        || subs.iter().any(|s| {
            store::feed_cache_get(&s.channel_id)
                .map(|(_, at)| now - at > 10 * 60)
                .unwrap_or(true)
        });
    if !stale {
        LAST_STATUS_REFRESH.store(now, Ordering::Relaxed);
        bump_status_generation();
        return true;
    }
    let (vids, _) = refresh(None, |_, _| {});
    ingest_videos(&vids, true);
    true
}

pub fn cached_feed(channel_filter: Option<&[String]>) -> (Vec<VideoItem>, Option<i64>) {
    let subs = store::subscriptions();
    let mut all = Vec::new();
    let mut oldest: Option<i64> = None;
    for s in subs {
        if let Some(f) = channel_filter {
            if !f.contains(&s.channel_id) {
                continue;
            }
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
    v.sort_by(|a, b| b.published_ts.unwrap_or(0).cmp(&a.published_ts.unwrap_or(0)));
    let mut seen = std::collections::HashSet::new();
    v.retain(|x| seen.insert(x.id.clone()));
}

fn fetch_channel(sub: &Subscription, full: bool, shorts: bool, live: bool) -> Option<Vec<VideoItem>> {
    let mut out: Vec<VideoItem> = Vec::new();
    let mut ok = false;
    if full {
        if let Ok(p) = innertube::channel(&sub.channel_id, Some(VIDEOS_TAB)) {
            ok = true;
            // refresh name/avatar in subscription list
            if !p.info.name.is_empty() {
                store::subscribe(&sub.channel_id, &p.info.name, p.info.avatar.as_deref());
            }
            let rss_dates = None::<()>;
            let _ = rss_dates;
            out.extend(p.page.items.into_iter().filter_map(|i| match i {
                Item::Video(v) => Some(v),
                _ => None,
            }));
            for (tab, flag) in [(SHORTS_TAB, shorts), (LIVE_TAB, live)] {
                if flag {
                    if let Ok(t) = innertube::channel(&sub.channel_id, Some(tab)) {
                        out.extend(t.page.items.into_iter().filter_map(|i| match i {
                            Item::Video(mut v) => {
                                if v.channel_name.is_empty() {
                                    v.channel_name = sub.name.clone();
                                }
                                v.channel_id.get_or_insert(sub.channel_id.clone());
                                // shorts lack dates; place them by fetch time ordering
                                if v.published_ts.is_none() {
                                    v.published_ts = Some(crate::api::json::now() - 7 * 86400);
                                }
                                Some(v)
                            }
                            _ => None,
                        }));
                    }
                }
            }
        }
    }
    if !ok {
        if let Ok((_, vids)) = services::channel_rss(&sub.channel_id) {
            ok = true;
            out = vids;
            if !shorts {
                out.retain(|v| !v.is_short);
            }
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
    ingest_videos(&feed, filter.is_none());
    (feed, failed.load(Ordering::SeqCst))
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
}
