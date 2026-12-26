//! Dedicated Offline Video Library — completely separate from the Downloads manager.
//!
//! Saves videos into the user's configured `offline_dir` at their chosen `offline_quality`
//! (`low` = 360p, `medium` = 720p, `high` = 1080p, `max` = best available), caches thumbnails
//! locally so the Offline page renders with zero internet, and persists the library in SQLite KV.
use crate::api::types::VideoItem;
use crate::i18n::{t as translate, tf};
use crate::store;
use crate::ui::toast;
use gpui_kit::*;
use parking_lot::Mutex;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// Quality presets shown in Settings → Offline.
pub const QUALITIES: &[(&str, &str)] = &[
    ("low", "Low (360p)"),
    ("medium", "Medium (720p)"),
    ("high", "High (1080p)"),
    ("max", "Maximum"),
];

pub fn quality_format(q: &str) -> &'static str {
    match q {
        "low" => "360",
        "medium" => "720",
        "max" => "best",
        _ => "1080",
    }
}

pub fn quality_label(q: &str) -> &'static str {
    QUALITIES
        .iter()
        .find(|&&(k, _)| k == q)
        .map(|&(_, l)| l)
        .unwrap_or("High (1080p)")
}

/// Short quality tag shown on thumbnail badges and compact menus.
pub fn quality_short_label(q: &str) -> &'static str {
    match q {
        "low" => "360p",
        "medium" => "720p",
        "max" => "Max",
        _ => "1080p",
    }
}

static OFFLINE_INDEX: std::sync::LazyLock<Mutex<std::collections::HashMap<String, (String, String, VideoItem, Option<String>)>>> =
    std::sync::LazyLock::new(Default::default);

fn sync_index(items: &[OfflineItem]) {
    let mut map = OFFLINE_INDEX.lock();
    map.clear();
    for it in items {
        if let OfflineStatus::Ready(path) = &it.status
            && Path::new(path).is_file()
        {
            let thumb = it.local_thumb.clone().filter(|p| Path::new(p).is_file());
            map.insert(it.video.id.clone(), (path.clone(), it.quality.clone(), it.video.clone(), thumb));
        }
    }
}

/// Fast O(1) in-memory lookup returning `(file_path, quality_key, video_item)` if `video_id`
/// has a saved offline copy and offline viewing is enabled (no disk I/O in render hot paths).
pub fn info_for(id: &str) -> Option<(String, String, VideoItem)> {
    if !store::settings_snapshot().offline_enabled {
        return None;
    }
    let (path, quality, video, _) = OFFLINE_INDEX.lock().get(id).cloned()?;
    Some((path, quality, video))
}

/// Returns the locally cached thumbnail file path for a saved offline video (in-memory index).
pub fn local_thumb_for(id: &str) -> Option<String> {
    if !store::settings_snapshot().offline_enabled {
        return None;
    }
    OFFLINE_INDEX.lock().get(id).and_then(|e| e.3.clone())
}

#[derive(Default, Clone, Copy)]
pub struct NetworkStatus;
impl Global for NetworkStatus {}

static NETWORK_OFFLINE: AtomicBool = AtomicBool::new(false);
static NET_MONITOR_STARTED: AtomicBool = AtomicBool::new(false);
static NET_UI_WATCHER_STARTED: AtomicBool = AtomicBool::new(false);

/// Returns `true` when the last connectivity check or request indicated no internet access.
pub fn is_network_offline() -> bool {
    NETWORK_OFFLINE.load(Ordering::Relaxed)
}

/// Updates the cached offline network state immediately (called by playback/page loaders).
pub fn set_network_offline(offline: bool) {
    NETWORK_OFFLINE.store(offline, Ordering::Relaxed);
}

fn probe_online() -> bool {
    crate::api::http::probe_connectivity()
}

/// Triggers an immediate one-shot connectivity check on a background thread.
pub fn recheck_network() {
    let _ = std::thread::Builder::new().name("offline-net-recheck".into()).spawn(|| {
        let online = probe_online();
        NETWORK_OFFLINE.store(!online, Ordering::Relaxed);
    });
}

fn start_network_monitor() {
    if NET_MONITOR_STARTED.swap(true, Ordering::SeqCst) {
        return;
    }
    let _ = std::thread::Builder::new().name("offline-net-probe".into()).spawn(|| {
        loop {
            let online = probe_online();
            NETWORK_OFFLINE.store(!online, Ordering::Relaxed);
            std::thread::sleep(std::time::Duration::from_secs(5));
        }
    });
}

fn start_network_ui_watcher(cx: &mut App) {
    if NET_UI_WATCHER_STARTED.swap(true, Ordering::SeqCst) {
        return;
    }
    cx.set_global(NetworkStatus);
    cx.spawn(async move |cx| {
        let mut last = is_network_offline();
        loop {
            cx.background_executor().timer(std::time::Duration::from_secs(2)).await;
            let now = is_network_offline();
            if now != last {
                last = now;
                cx.update(|cx| {
                    cx.set_global(NetworkStatus);
                    crate::ui::app::refresh_all_pages(cx);
                });
            }
        }
    })
    .detach();
}

#[derive(Clone, Debug, PartialEq)]
pub enum OfflineStatus {
    Queued,
    Downloading,
    Ready(String),
    Failed(String),
    Cancelled,
}

#[derive(Clone)]
pub struct OfflineItem {
    pub id: u64,
    pub video: VideoItem,
    pub quality: String,
    pub status: OfflineStatus,
    pub progress: f32,
    pub detail: String,
    pub local_thumb: Option<String>,
    pub size_bytes: u64,
    pub cancel: Arc<AtomicBool>,
}

#[derive(Default)]
pub struct OfflineLibrary {
    pub items: Arc<Mutex<Vec<OfflineItem>>>,
    next: u64,
    ticking: bool,
}

impl Global for OfflineLibrary {}

#[derive(serde::Serialize, serde::Deserialize)]
struct StoredOfflineItem {
    video: VideoItem,
    quality: String,
    path: String,
    #[serde(default)]
    local_thumb: Option<String>,
    #[serde(default)]
    size_bytes: u64,
}

pub fn offline_dir() -> PathBuf {
    // Portable mode (`streamtube.portable` beside exe): locked to `<exe_dir>/offline`.
    if let Some(root) = store::portable_root_dir() {
        return root.join("offline");
    }
    let configured = store::settings_snapshot().offline_dir.clone();
    if configured.trim().is_empty() {
        store::data_dir().join("offline")
    } else {
        PathBuf::from(configured)
    }
}

pub fn load_library(cx: &mut App) {
    start_network_monitor();
    start_network_ui_watcher(cx);
    let raw = store::kv_get("offline_library").unwrap_or_default();
    let stored: Vec<StoredOfflineItem> = serde_json::from_str(&raw).unwrap_or_default();
    let cur_dir = offline_dir();
    let portable = store::is_portable();
    let lib = cx.default_global::<OfflineLibrary>();
    let mut items = lib.items.lock();
    items.clear();
    let mut next = 1u64;
    for s in stored {
        let resolved_path = if Path::new(&s.path).is_file() {
            s.path
        } else if portable
            && let Some(fname) = Path::new(&s.path).file_name()
            && cur_dir.join(fname).is_file()
        {
            cur_dir.join(fname).to_string_lossy().into_owned()
        } else {
            continue;
        };
        let size_bytes = std::fs::metadata(&resolved_path).map(|m| m.len()).unwrap_or(s.size_bytes);
        let local_thumb = s.local_thumb.and_then(|p| {
            if Path::new(&p).is_file() {
                Some(p)
            } else if portable
                && let Some(fname) = Path::new(&p).file_name()
                && cur_dir.join("thumbs").join(fname).is_file()
            {
                Some(cur_dir.join("thumbs").join(fname).to_string_lossy().into_owned())
            } else {
                None
            }
        });
        items.push(OfflineItem {
            id: next,
            video: s.video,
            quality: s.quality,
            status: OfflineStatus::Ready(resolved_path),
            progress: 1.0,
            detail: String::new(),
            local_thumb,
            size_bytes,
            cancel: Arc::new(AtomicBool::new(false)),
        });
        next += 1;
    }
    sync_index(&items);
    drop(items);
    lib.next = next;
}

fn save_library(cx: &App) {
    let Some(lib) = cx.try_global::<OfflineLibrary>() else { return };
    let items = lib.items.lock();
    sync_index(&items);
    let stored: Vec<StoredOfflineItem> = items
        .iter()
        .filter_map(|it| match &it.status {
            OfflineStatus::Ready(path) if Path::new(path).is_file() => Some(StoredOfflineItem {
                video: it.video.clone(),
                quality: it.quality.clone(),
                path: path.clone(),
                local_thumb: it.local_thumb.clone(),
                size_bytes: it.size_bytes,
            }),
            _ => None,
        })
        .collect();
    if let Ok(json) = serde_json::to_string(&stored) {
        store::kv_set("offline_library", &json);
    }
}

/// State of `video_id` in the Offline library (pure in-memory, no disk stat in render):
/// - `Some(true)`: saved and ready
/// - `Some(false)`: queued or currently saving
/// - `None`: not saved offline
pub fn video_state(id: &str, cx: &App) -> Option<bool> {
    if !store::settings_snapshot().offline_enabled {
        return None;
    }
    if OFFLINE_INDEX.lock().contains_key(id) {
        return Some(true);
    }
    let lib = cx.try_global::<OfflineLibrary>()?;
    let items = lib.items.lock();
    let mut state = None;
    for it in items.iter().rev().filter(|it| it.video.id == id) {
        match &it.status {
            OfflineStatus::Ready(_) => return Some(true),
            OfflineStatus::Queued | OfflineStatus::Downloading => state = Some(false),
            _ => {}
        }
    }
    state
}

/// Returns `(file_path, video_item)` if `video_id` is saved offline and present on disk.
pub fn local_media_for(id: &str, cx: &App) -> Option<(String, VideoItem)> {
    if !store::settings_snapshot().offline_enabled {
        return None;
    }
    let lib = cx.try_global::<OfflineLibrary>()?;
    let items = lib.items.lock();
    for it in items.iter().rev().filter(|it| it.video.id == id) {
        if let OfflineStatus::Ready(path) = &it.status
            && Path::new(path).is_file()
        {
            return Some((path.clone(), it.video.clone()));
        }
    }
    None
}

/// All ready offline videos currently on disk (newest first, deduplicated by video ID).
pub fn ready_videos(cx: &App) -> Vec<(VideoItem, String)> {
    if !store::settings_snapshot().offline_enabled {
        return Vec::new();
    }
    let Some(lib) = cx.try_global::<OfflineLibrary>() else {
        return Vec::new();
    };
    let items = lib.items.lock();
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for it in items.iter().rev() {
        if let OfflineStatus::Ready(path) = &it.status
            && Path::new(path).is_file()
            && seen.insert(it.video.id.clone())
        {
            out.push((it.video.clone(), path.clone()));
        }
    }
    out
}

/// Total disk space (bytes) used by ready offline videos.
pub fn total_bytes(cx: &App) -> u64 {
    let Some(lib) = cx.try_global::<OfflineLibrary>() else { return 0 };
    lib.items
        .lock()
        .iter()
        .filter(|it| matches!(it.status, OfflineStatus::Ready(_)))
        .map(|it| it.size_bytes)
        .sum()
}

/// Finds sidecar `.srt` / `.vtt` subtitle files saved next to an offline video file.
pub fn local_subtitles_for(media_path: &str) -> Vec<String> {
    let p = Path::new(media_path);
    let (Some(dir), Some(stem)) = (p.parent(), p.file_stem().and_then(|s| s.to_str())) else {
        return Vec::new();
    };
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut subs = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let ext = path.extension().and_then(|e| e.to_str()).unwrap_or_default().to_ascii_lowercase();
        if ext != "srt" && ext != "vtt" {
            continue;
        }
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if name.starts_with(stem) && name.len() > stem.len() && name.as_bytes()[stem.len()] == b'.' {
            subs.push(path.to_string_lossy().into_owned());
        }
    }
    subs.sort();
    subs
}

/// Downloads a video's thumbnail into `<offline_dir>/thumbs/<id>.jpg` so offline cards
/// display thumbnails even without internet access.
fn cache_thumbnail(video: &VideoItem, dir: &Path) -> Option<String> {
    let url = if video.thumbnail.is_empty() {
        crate::api::innertube::default_thumb(&video.id)
    } else {
        video.thumbnail.clone()
    };
    let thumbs_dir = dir.join("thumbs");
    std::fs::create_dir_all(&thumbs_dir).ok()?;
    let dest = thumbs_dir.join(format!("{}.jpg", crate::downloads::safe_file_id(&video.id)));
    if dest.is_file() {
        return Some(dest.to_string_lossy().into_owned());
    }
    let bytes = crate::api::http::get_image_bytes(&url).ok()?;
    if bytes.is_empty() {
        return None;
    }
    std::fs::write(&dest, bytes).ok()?;
    Some(dest.to_string_lossy().into_owned())
}

/// Saves a video into the dedicated Offline library using the user's configured
/// `offline_dir` and `offline_quality`.
pub fn save_video(video: VideoItem, cx: &mut App) {
    let s = store::settings_snapshot();
    if !s.offline_enabled {
        toast(cx, translate("Offline viewing is turned off in Settings"));
        return;
    }
    if video.is_live {
        toast(cx, translate("Live streams cannot be saved for offline viewing"));
        return;
    }
    match video_state(&video.id, cx) {
        Some(true) => {
            toast(cx, translate("Already saved for offline viewing"));
            return;
        }
        Some(false) => {
            toast(cx, translate("Already saving for offline viewing…"));
            return;
        }
        None => {}
    }

    let stats = storage_stats(cx);
    if stats.is_disk_locked(s.offline_lock_percent) {
        toast(
            cx,
            tf!(
                "Offline saving is locked: drive reached {0}% ({1} free)",
                format!("{:.1}", stats.used_percent()),
                format_gb(stats.disk_free_bytes)
            ),
        );
        return;
    }

    let quality = s.offline_quality.clone();
    let format = quality_format(&quality).to_string();
    let dir = offline_dir();
    let cancel = Arc::new(AtomicBool::new(false));
    let lib = cx.default_global::<OfflineLibrary>();
    lib.next += 1;
    let id = lib.next;
    let item = OfflineItem {
        id,
        video: video.clone(),
        quality: quality.clone(),
        status: OfflineStatus::Queued,
        progress: 0.0,
        detail: String::new(),
        local_thumb: None,
        size_bytes: 0,
        cancel: cancel.clone(),
    };
    let items_arc = lib.items.clone();
    items_arc.lock().push(item);
    let stats = storage_stats(cx);
    if stats.is_disk_nearly_full(s.offline_warn_percent) {
        toast(
            cx,
            tf!(
                "Storage drive is nearly full ({0}% used, {1} free)",
                format!("{:.1}", stats.used_percent()),
                format_gb(stats.disk_free_bytes)
            ),
        );
    } else {
        toast(cx, tf!("Saving for offline: {0}", video.title));
    }
    cx.refresh_windows();

    let (done_tx, done_rx) = futures::channel::oneshot::channel::<Result<String, String>>();
    let title_done = video.title.clone();
    cx.spawn(async move |cx| {
        if let Ok(res) = done_rx.await {
            cx.update(|cx| {
                save_library(cx);
                match res {
                    Ok(_) => toast(cx, tf!("Saved for offline: {0}", title_done)),
                    Err(e) if e != "cancelled" => toast(cx, tf!("Offline save failed: {0}", e)),
                    Err(_) => {}
                }
                cx.refresh_windows();
            });
        }
    })
    .detach();

    std::thread::spawn(move || {
        let update = |f: &dyn Fn(&mut OfflineItem)| {
            if let Some(it) = items_arc.lock().iter_mut().find(|it| it.id == id) {
                f(it);
            }
        };
        // At most 2 concurrent offline saves to keep playback smooth.
        loop {
            if cancel.load(Ordering::SeqCst) {
                update(&|it| it.status = OfflineStatus::Cancelled);
                let _ = done_tx.send(Err("cancelled".into()));
                return;
            }
            let running = items_arc
                .lock()
                .iter()
                .filter(|it| matches!(it.status, OfflineStatus::Downloading))
                .count();
            if running < 2 {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(400));
        }
        update(&|it| it.status = OfflineStatus::Downloading);
        let local_thumb = cache_thumbnail(&video, &dir);
        if let Some(th) = &local_thumb {
            let th = th.clone();
            update(&|it| it.local_thumb = Some(th.clone()));
        }
        let res = crate::downloads::download_media_to_dir(&video, &format, &dir, &cancel, &|p, detail| {
            update(&|it| {
                it.progress = p;
                it.detail = detail.to_string();
            });
        });
        match res {
            Ok(path) => {
                let size_bytes = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
                update(&|it| {
                    it.status = OfflineStatus::Ready(path.clone());
                    it.progress = 1.0;
                    it.size_bytes = size_bytes;
                });
                let _ = done_tx.send(Ok(path));
            }
            Err(_) if cancel.load(Ordering::SeqCst) => {
                update(&|it| it.status = OfflineStatus::Cancelled);
                let _ = done_tx.send(Err("cancelled".into()));
            }
            Err(e) => {
                let msg = e.to_string();
                update(&|it| it.status = OfflineStatus::Failed(msg.clone()));
                let _ = done_tx.send(Err(msg));
            }
        }
    });

    ensure_ticking(cx);
}

fn ensure_ticking(cx: &mut App) {
    if cx.default_global::<OfflineLibrary>().ticking {
        return;
    }
    cx.default_global::<OfflineLibrary>().ticking = true;
    cx.spawn(async move |cx| {
        loop {
            cx.background_executor().timer(std::time::Duration::from_millis(500)).await;
            let active = cx.update(|cx| {
                cx.refresh_windows();
                let lib = cx.default_global::<OfflineLibrary>();
                let active = lib
                    .items
                    .lock()
                    .iter()
                    .any(|it| matches!(it.status, OfflineStatus::Queued | OfflineStatus::Downloading));
                if !active {
                    lib.ticking = false;
                    save_library(cx);
                }
                active
            });
            if !active {
                break;
            }
        }
    })
    .detach();
}

pub fn cancel(id: u64, cx: &mut App) {
    if let Some(lib) = cx.try_global::<OfflineLibrary>() {
        let mut items = lib.items.lock();
        if let Some(it) = items.iter_mut().find(|it| it.id == id) {
            it.cancel.store(true, Ordering::SeqCst);
            it.status = OfflineStatus::Cancelled;
        }
    }
    cx.refresh_windows();
}

pub fn delete(id: u64, cx: &mut App) {
    if let Some(lib) = cx.try_global::<OfflineLibrary>() {
        let mut items = lib.items.lock();
        if let Some(pos) = items.iter().position(|it| it.id == id) {
            let it = items.remove(pos);
            it.cancel.store(true, Ordering::SeqCst);
            if let OfflineStatus::Ready(path) = it.status {
                for sub in local_subtitles_for(&path) {
                    let _ = std::fs::remove_file(sub);
                }
                let _ = std::fs::remove_file(&path);
            }
            if let Some(thumb) = it.local_thumb {
                let _ = std::fs::remove_file(thumb);
            }
        }
    }
    save_library(cx);
    cx.refresh_windows();
}

pub fn remove(id: u64, cx: &mut App) {
    if let Some(lib) = cx.try_global::<OfflineLibrary>() {
        lib.items.lock().retain(|it| it.id != id);
    }
    save_library(cx);
    cx.refresh_windows();
}

pub fn clear_all(cx: &mut App) {
    if let Some(lib) = cx.try_global::<OfflineLibrary>() {
        let mut items = lib.items.lock();
        let mut kept = Vec::new();
        for it in items.drain(..) {
            if matches!(it.status, OfflineStatus::Queued | OfflineStatus::Downloading) {
                kept.push(it);
            } else {
                if let OfflineStatus::Ready(path) = it.status {
                    for sub in local_subtitles_for(&path) {
                        let _ = std::fs::remove_file(sub);
                    }
                    let _ = std::fs::remove_file(path);
                }
                if let Some(thumb) = it.local_thumb {
                    let _ = std::fs::remove_file(thumb);
                }
            }
        }
        *items = kept;
    }
    save_library(cx);
    cx.refresh_windows();
}

fn move_file_cross_device(src: &Path, dst: &Path) -> std::io::Result<()> {
    if src == dst {
        return Ok(());
    }
    if let Some(parent) = dst.parent() {
        std::fs::create_dir_all(parent)?;
    }
    match std::fs::rename(src, dst) {
        Ok(()) => Ok(()),
        Err(_) => {
            std::fs::copy(src, dst)?;
            let _ = std::fs::remove_file(src);
            Ok(())
        }
    }
}

/// Deletes all existing offline videos at the old folder and switches `offline_dir` to `new_dir`.
pub fn delete_all_and_set_dir(new_dir: String, cx: &mut App) {
    clear_all(cx);
    store::update_settings(|s| s.offline_dir = new_dir);
    toast(cx, translate("Deleted old offline videos and updated folder"));
    cx.refresh_windows();
}

/// Moves all saved offline videos (including sidecar subtitles and cached thumbnails)
/// into `new_dir` in the background, then updates `offline_dir` and stored paths.
pub fn move_all_to_dir(new_dir: String, cx: &mut App) {
    let dest_dir = PathBuf::from(&new_dir);
    let jobs: Vec<(u64, String, Option<String>)> = cx
        .try_global::<OfflineLibrary>()
        .map(|lib| {
            lib.items
                .lock()
                .iter()
                .filter_map(|it| match &it.status {
                    OfflineStatus::Ready(path) if Path::new(path).is_file() => {
                        Some((it.id, path.clone(), it.local_thumb.clone()))
                    }
                    _ => None,
                })
                .collect()
        })
        .unwrap_or_default();

    store::update_settings(|s| s.offline_dir = new_dir);
    if jobs.is_empty() {
        cx.refresh_windows();
        return;
    }
    toast(cx, translate("Moving offline videos…"));
    cx.refresh_windows();

    cx.spawn(async move |cx| {
        let moved = crate::ui::blocking(move || {
            let _ = std::fs::create_dir_all(&dest_dir);
            let thumbs_dir = dest_dir.join("thumbs");
            let mut results: Vec<(u64, Option<String>, Option<String>)> = Vec::with_capacity(jobs.len());
            let mut ok_count = 0usize;
            for (id, old_path, old_thumb) in jobs {
                let src = Path::new(&old_path);
                let Some(fname) = src.file_name() else {
                    continue;
                };
                let dst = dest_dir.join(fname);
                let new_media = if move_file_cross_device(src, &dst).is_ok() {
                    ok_count += 1;
                    for sub in local_subtitles_for(&old_path) {
                        let sub_src = Path::new(&sub);
                        if let Some(sf) = sub_src.file_name() {
                            let _ = move_file_cross_device(sub_src, &dest_dir.join(sf));
                        }
                    }
                    Some(dst.to_string_lossy().into_owned())
                } else {
                    None
                };
                let new_thumb = old_thumb.and_then(|th| {
                    let th_src = Path::new(&th);
                    if !th_src.is_file() {
                        return None;
                    }
                    let tf = th_src.file_name()?;
                    let th_dst = thumbs_dir.join(tf);
                    if move_file_cross_device(th_src, &th_dst).is_ok() {
                        Some(th_dst.to_string_lossy().into_owned())
                    } else {
                        Some(th)
                    }
                });
                results.push((id, new_media, new_thumb));
            }
            (ok_count, results)
        })
        .await;

        cx.update(|cx| {
            let (ok_count, results) = moved;
            if let Some(lib) = cx.try_global::<OfflineLibrary>() {
                let mut items = lib.items.lock();
                for (id, new_media, new_thumb) in results {
                    if let Some(it) = items.iter_mut().find(|it| it.id == id) {
                        if let Some(path) = new_media {
                            it.status = OfflineStatus::Ready(path);
                        }
                        if new_thumb.is_some() {
                            it.local_thumb = new_thumb;
                        }
                    }
                }
            }
            save_library(cx);
            toast(cx, tf!("Moved {0} offline videos to new folder", ok_count));
            cx.refresh_windows();
        });
    })
    .detach();
}

pub fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.2} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.0} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}

pub fn format_gb(bytes: u64) -> String {
    const GB: f64 = 1024.0 * 1024.0 * 1024.0;
    let gb = bytes as f64 / GB;
    if gb >= 100.0 {
        format!("{gb:.1} GB")
    } else {
        format!("{gb:.2} GB")
    }
}

pub fn format_pct(part: u64, total: u64) -> String {
    if total == 0 {
        return "0%".into();
    }
    let pct = (part as f64 / total as f64) * 100.0;
    if pct >= 99.95 {
        "100%".into()
    } else if pct == 0.0 {
        "0%".into()
    } else if pct < 1.0 {
        format!("{pct:.2}%")
    } else {
        format!("{pct:.1}%")
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct StorageStats {
    pub offline_bytes: u64,
    pub disk_total_bytes: u64,
    pub disk_free_bytes: u64,
    pub disk_other_used_bytes: u64,
}

impl StorageStats {
    pub fn used_percent(&self) -> f64 {
        if self.disk_total_bytes == 0 {
            return 0.0;
        }
        let used = self.disk_total_bytes.saturating_sub(self.disk_free_bytes);
        (used as f64 / self.disk_total_bytes as f64) * 100.0
    }

    pub fn is_disk_nearly_full(&self, threshold_pct: u8) -> bool {
        threshold_pct > 0 && self.disk_total_bytes > 0 && self.used_percent() >= threshold_pct as f64
    }

    pub fn is_disk_locked(&self, lock_pct: u8) -> bool {
        lock_pct > 0 && self.disk_total_bytes > 0 && self.used_percent() >= lock_pct as f64
    }
}

/// Returns `true` when offline saving is locked because the storage drive reached `offline_lock_percent`.
pub fn is_save_locked(cx: &App) -> bool {
    let s = store::settings_snapshot();
    s.offline_enabled && storage_stats(cx).is_disk_locked(s.offline_lock_percent)
}

#[cfg(windows)]
fn query_disk_space(path: &Path) -> Option<(u64, u64)> {
    use std::os::windows::ffi::OsStrExt;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetDiskFreeSpaceExW(
            lp_directory_name: *const u16,
            lp_free_bytes_available_to_caller: *mut u64,
            lp_total_number_of_bytes: *mut u64,
            lp_total_number_of_free_bytes: *mut u64,
        ) -> i32;
    }
    let probe = path.ancestors().find(|p| p.exists()).unwrap_or(path);
    let wide: Vec<u16> = probe.as_os_str().encode_wide().chain([0]).collect();
    let mut avail = 0u64;
    let mut total = 0u64;
    let mut free = 0u64;
    let ok = unsafe { GetDiskFreeSpaceExW(wide.as_ptr(), &mut avail, &mut total, &mut free) };
    (ok != 0 && total > 0).then_some((total, avail))
}

#[cfg(not(windows))]
fn query_disk_space(path: &Path) -> Option<(u64, u64)> {
    let probe = path.ancestors().find(|p| p.exists()).unwrap_or(path);
    let mut cmd = std::process::Command::new("df");
    cmd.args(["-Pk"]).arg(probe);
    let out = crate::api::http::output_with_timeout(&mut cmd, std::time::Duration::from_secs(3)).ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let line = text.lines().nth(1)?;
    // POSIX `df -Pk`: Filesystem 1024-blocks Used Available Capacity Mounted
    let mut parts = line.split_whitespace();
    let _fs = parts.next()?;
    let total_kb: u64 = parts.next()?.parse().ok()?;
    let _used = parts.next()?;
    let avail_kb: u64 = parts.next()?.parse().ok()?;
    let total = total_kb.saturating_mul(1024);
    let avail = avail_kb.saturating_mul(1024);
    (total > 0).then_some((total, avail))
}

fn cached_disk_space(dir: &Path) -> Option<(u64, u64)> {
    type Entry = (PathBuf, std::time::Instant, Option<(u64, u64)>);
    static CACHE: std::sync::LazyLock<Mutex<Option<Entry>>> = std::sync::LazyLock::new(Default::default);
    static REFRESHING: AtomicBool = AtomicBool::new(false);
    let (cached_val, needs_refresh) = {
        let g = CACHE.lock();
        match g.as_ref() {
            Some((cached_dir, at, val)) if cached_dir == dir => {
                (*val, at.elapsed() >= std::time::Duration::from_secs(5))
            }
            Some((_, _, val)) => (*val, true),
            None => (None, true),
        }
    };
    if needs_refresh && !REFRESHING.swap(true, Ordering::AcqRel) {
        let dir_owned = dir.to_path_buf();
        let _ = std::thread::Builder::new().name("offline-disk-space".into()).spawn(move || {
            let val = query_disk_space(&dir_owned);
            *CACHE.lock() = Some((dir_owned, std::time::Instant::now(), val));
            REFRESHING.store(false, Ordering::Release);
        });
    }
    cached_val
}

/// Returns offline storage and host drive capacity statistics for `offline_dir()`.
pub fn storage_stats(cx: &App) -> StorageStats {
    let dir = offline_dir();
    let offline_bytes = total_bytes(cx);
    let (disk_total_bytes, disk_free_bytes) = cached_disk_space(&dir).unwrap_or((0, 0));
    let disk_other_used_bytes = disk_total_bytes
        .saturating_sub(disk_free_bytes)
        .saturating_sub(offline_bytes);
    StorageStats {
        offline_bytes,
        disk_total_bytes,
        disk_free_bytes,
        disk_other_used_bytes,
    }
}

