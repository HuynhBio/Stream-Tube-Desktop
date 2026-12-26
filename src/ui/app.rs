//! Application shell: routing, top bar, sidebar, overlays, keyboard shortcuts.
use super::pages::*;
use crate::i18n::{t, tf};
use super::*;
use crate::api::innertube;
use crate::api::{auth, types::{PlaylistItem, VideoItem}};
use crate::player::controller::{KeyboardFeedback, Player, new_tab_player, new_tab_player_with_incognito, player, set_active_player};
use crate::player::view::PlayerView;
use crate::store;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::tooltip::Tooltip;

// ───────────────────────── routes ─────────────────────────

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum Route {
    Home,
    Explore(usize),
    Shorts(Option<String>),
    Subscriptions,
    Channels,
    History,
    Library,
    LocalPlaylist(i64),
    Playlist(String),
    Search(String),
    Channel(String),
    Watch { id: String, playlist: Option<String>, start: Option<f64> },
    Settings,
    Downloads,
    Offline,
}

impl Route {
    fn title(&self) -> String {
        match self {
            Route::Home => t("Home").into(),
            Route::Explore(i) => innertube::EXPLORE.get(*i).map(|e| t(e.0).to_string()).unwrap_or_default(),
            Route::Shorts(_) => "Shorts".into(),
            Route::Subscriptions => t("Subscriptions").into(),
            Route::Channels => t("Channels").into(),
            Route::History => t("History").into(),
            Route::Library => t("Playlists").into(),
            Route::LocalPlaylist(_) | Route::Playlist(_) => t("Playlist").into(),
            Route::Search(q) => q.clone(),
            Route::Channel(_) => t("Channel").into(),
            Route::Watch { .. } => t("Watch").into(),
            Route::Settings => t("Settings").into(),
            Route::Downloads => t("Downloads").into(),
            Route::Offline => t("Offline videos").into(),
        }
    }
}

#[derive(Clone, Copy, Default)]
pub struct UiState {
    pub fullscreen: bool,
    /// the Shorts page is showing
    pub shorts: bool,
    /// fullscreen layout inside the window, without OS fullscreen
    pub windowed: bool,
    pub sidebar_open: bool,
    pub tab_bar_open: bool,
    /// the menu drawer is open over the page (the player dims under its scrim)
    pub drawer_open: bool,
    /// the menu drawer is playing its slide-out closing animation
    pub drawer_closing: bool,
    /// generation incremented on every drawer open/close transition
    pub drawer_anim_gen: u64,
    pub content_width: Pixels,
    pub viewport: Size<Pixels>,
}
impl Global for UiState {}

const EXPANDED_SIDEBAR_WIDTH: f32 = 232.0;
const COLLAPSED_SIDEBAR_WIDTH: f32 = 88.0;
/// youtube.com's menu breakpoints: narrower than the first, the menu shrinks to the rail;
/// narrower than the second it is hidden. Either way the menu button then slides the
/// full menu over the page, as it does on watch pages.
const RAIL_BELOW: f32 = 1000.0;
const NO_SIDEBAR_BELOW: f32 = 800.0;
pub const TAB_BAR_HEIGHT: f32 = 38.0;

pub struct AppHandle(pub WeakEntity<AppView>);
impl Global for AppHandle {}

/// Every open main application window (excluding PiP), for multi-window routing,
/// tab merging/detaching, and clean shutdown when the last main window closes.
#[derive(Default)]
struct WindowRegistry {
    windows: Vec<(WindowId, AnyWindowHandle, WeakEntity<AppView>)>,
}
impl Global for WindowRegistry {}

fn register_window(window: &Window, app: WeakEntity<AppView>, cx: &mut App) {
    let handle = window.window_handle();
    let id = handle.window_id();
    let reg = cx.default_global::<WindowRegistry>();
    reg.windows.retain(|(wid, _, w)| *wid != id && w.upgrade().is_some());
    reg.windows.push((id, handle, app.clone()));
    cx.set_global(AppHandle(app));
}

pub(crate) fn app_for_window(window: &Window, cx: &App) -> Option<Entity<AppView>> {
    let id = window.window_handle().window_id();
    if let Some(reg) = cx.try_global::<WindowRegistry>()
        && let Some((_, _, weak)) = reg.windows.iter().find(|(wid, _, _)| *wid == id)
            && let Some(app) = weak.upgrade() {
                return Some(app);
            }
    cx.try_global::<AppHandle>().and_then(|h| h.0.upgrade())
}

pub(crate) fn main_window_count(cx: &App) -> usize {
    cx.try_global::<WindowRegistry>()
        .map(|reg| reg.windows.iter().filter(|(_, _, w)| w.upgrade().is_some()).count())
        .unwrap_or(0)
}

/// Returns the main window handle that owns `player` (matching either its window
/// player or one of its tabs), preferring the most recently active window.
pub(crate) fn window_owning_player(player: &Entity<Player>, cx: &App) -> Option<AnyWindowHandle> {
    let reg = cx.try_global::<WindowRegistry>()?;
    reg.windows.iter().rev().find_map(|(_, handle, weak)| {
        let app = weak.upgrade()?;
        let a = app.read(cx);
        let owns = &a.window_player == player
            || a.tabs.iter().any(|t| t.player.as_ref() == Some(player));
        owns.then_some(*handle)
    })
}

pub fn window_closed(id: WindowId, cx: &mut App) {
    crate::ui::slot::remove_window(id, cx);
    CONTROL_RECTS.with(|r| {
        r.borrow_mut().remove(&id);
    });
    TAB_RECTS.with(|r| {
        r.borrow_mut().remove(&id);
    });
    {
        let mut drag = ACTIVE_TAB_DRAG.lock();
        if drag.as_ref().is_some_and(|d| d.source_window == id) {
            *drag = None;
        }
    }
    {
        let mut pending = PENDING_CROSS_WINDOW_DROP.lock();
        if pending.as_ref().is_some_and(|p| p.source_window == id) {
            *pending = None;
        }
    }
    let closed_app = if cx.has_global::<WindowRegistry>() {
        let reg = cx.global_mut::<WindowRegistry>();
        let mut removed = None;
        reg.windows.retain(|(wid, _, w)| {
            if *wid == id {
                removed = w.upgrade();
                false
            } else {
                w.upgrade().is_some()
            }
        });
        removed
    } else {
        None
    };
    let all_remaining: Vec<(WeakEntity<AppView>, Entity<AppView>)> = cx
        .try_global::<WindowRegistry>()
        .map(|reg| {
            reg.windows
                .iter()
                .filter_map(|(_, _, w)| w.upgrade().map(|e| (w.clone(), e)))
                .collect()
        })
        .unwrap_or_default();
    if let Some(app) = closed_app {
        let (win_player, tab_players) = {
            let a = app.read(cx);
            if all_remaining.is_empty() {
                a.record_session();
            }
            let tps: Vec<Entity<Player>> = a.tabs.iter().filter_map(|t| t.player.clone()).collect();
            (a.window_player.clone(), tps)
        };
        // Release players belonging to this closed window unless another window now owns them.
        if !all_remaining.is_empty() {
            let mut owned_players: Vec<Entity<Player>> = Vec::new();
            for (_, other) in &all_remaining {
                let a = other.read(cx);
                owned_players.push(a.window_player.clone());
                for t in &a.tabs {
                    if let Some(p) = &t.player {
                        owned_players.push(p.clone());
                    }
                }
            }
            for p in tab_players {
                if p != win_player && !owned_players.contains(&p) {
                    p.update(cx, |pl, cx| pl.release_tab_engine(cx));
                }
            }
            if !owned_players.contains(&win_player) {
                win_player.update(cx, |pl, cx| pl.release_tab_engine(cx));
            }
        }
    }
    if let Some((weak, next_app)) = all_remaining.last() {
        cx.set_global(AppHandle(weak.clone()));
        let (next_player, next_incog) = {
            let a = next_app.read(cx);
            (a.current_player(cx), a.tabs.get(a.active_tab).is_some_and(|t| t.incognito))
        };
        set_active_player(next_player, cx);
        crate::incognito::set_tab(next_incog);
        for (_, other) in &all_remaining {
            other.update(cx, |_, cx| cx.notify());
        }
    } else {
        crate::incognito::set_tab(false);
    }
    crate::idle_inhibit::remove_window(cx, id);
}

/// Live tab payload transferred between windows without reloading the page or stopping playback.
struct TransferredTab {
    route: Route,
    page: Option<AnyView>,
    history: Vec<(Route, AnyView)>,
    forward: Vec<(Route, AnyView)>,
    playback: Option<(String, Vec<crate::api::types::VideoItem>, Option<usize>, f64)>,
    incognito: bool,
    player: Option<Entity<Player>>,
}

impl TransferredTab {
    fn fresh(route: Route, incognito: bool) -> Self {
        Self {
            route,
            page: None,
            history: Vec::new(),
            forward: Vec::new(),
            playback: None,
            incognito,
            player: None,
        }
    }
}

/// Opens a new Stream Tube window at `route` (optionally incognito).
pub fn open_new_window(route: Route, incognito: bool, bounds: Option<WindowBounds>, cx: &mut App) {
    open_window_with_tab(TransferredTab::fresh(route, incognito), bounds, None, cx);
}

/// Opens a new Stream Tube window matching the exact size (and maximized state) of `source`.
pub fn open_new_window_from(route: Route, incognito: bool, source: &Window, cx: &mut App) {
    let (bounds, display_id) = placement_matching_window(source, cx);
    open_window_with_tab(TransferredTab::fresh(route, incognito), Some(bounds), display_id, cx);
}

/// Opens a new Stream Tube window playing a saved offline video directly, matching `source`'s size.
pub fn open_new_window_offline(video: VideoItem, path: String, source: &Window, cx: &mut App) {
    let id = video.id.clone();
    let p = new_tab_player(cx);
    p.update(cx, |pl, cx| {
        pl.reset_queue();
        pl.play_offline(video, path, false, None, cx);
    });
    let mut transferred = TransferredTab::fresh(Route::Watch { id, playlist: None, start: None }, false);
    transferred.player = Some(p);
    let (bounds, display_id) = placement_matching_window(source, cx);
    open_window_with_tab(transferred, Some(bounds), display_id, cx);
}

fn clamp_window_to_visible(bounds: Bounds<Pixels>, visible: Bounds<Pixels>) -> Bounds<Pixels> {
    let w = bounds.size.width.min(visible.size.width).max(px(720.).min(visible.size.width));
    let h = bounds.size.height.min(visible.size.height).max(px(480.).min(visible.size.height));
    let max_x = (visible.right() - w).max(visible.left());
    let max_y = (visible.bottom() - h).max(visible.top());
    let x = bounds.origin.x.clamp(visible.left(), max_x);
    let y = bounds.origin.y.clamp(visible.top(), max_y);
    Bounds::new(point(x, y), size(w, h))
}

/// Computes placement for a new window matching `source`'s exact size (and maximized state),
/// staying strictly inside its display's visible area.
fn placement_matching_window(source: &Window, cx: &App) -> (WindowBounds, Option<DisplayId>) {
    let display = source.display(cx).or_else(|| cx.primary_display());
    let display_id = display.as_ref().map(|d| d.id());
    let visible = display.as_ref().map(|d| d.visible_bounds());
    let cur = source.window_bounds();
    let next = if source.is_maximized() {
        let b = cur.get_bounds();
        WindowBounds::Maximized(match visible {
            Some(v) => clamp_window_to_visible(b, v),
            None => b,
        })
    } else {
        let b = cur.get_bounds();
        let raw = Bounds::new(point(b.origin.x + px(28.), b.origin.y + px(28.)), b.size);
        WindowBounds::Windowed(match visible {
            Some(v) => clamp_window_to_visible(raw, v),
            None => raw,
        })
    };
    (next, display_id)
}

/// Opens a new Stream Tube window carrying a live `TransferredTab` without reloading it.
fn open_window_with_tab(
    transferred: TransferredTab,
    bounds: Option<WindowBounds>,
    explicit_display: Option<DisplayId>,
    cx: &mut App,
) {
    let (window_bounds, display_id) = if let Some(b) = bounds {
        let display = explicit_display
            .and_then(|id| cx.displays().into_iter().find(|d| d.id() == id))
            .or_else(|| {
                let rect = b.get_bounds();
                cx.displays().into_iter().find(|d| d.bounds().intersects(&rect))
            })
            .or_else(|| cx.primary_display());
        let clamped = match (b, display.as_ref().map(|d| d.visible_bounds())) {
            (WindowBounds::Windowed(r), Some(v)) => WindowBounds::Windowed(clamp_window_to_visible(r, v)),
            (other, _) => other,
        };
        (clamped, explicit_display.or_else(|| display.map(|d| d.id())))
    } else if let Some(active) = cx.active_window()
        && let Ok(pair) = active.update(cx, |_, window, cx| placement_matching_window(window, cx))
    {
        pair
    } else {
        let (base, disp) = crate::saved_window_placement(cx);
        let visible = disp
            .and_then(|id| cx.displays().into_iter().find(|d| d.id() == id))
            .or_else(|| cx.primary_display())
            .map(|d| d.visible_bounds());
        let cascaded = match base {
            WindowBounds::Windowed(b) => {
                let raw = Bounds::new(point(b.origin.x + px(28.), b.origin.y + px(28.)), b.size);
                WindowBounds::Windowed(match visible {
                    Some(v) => clamp_window_to_visible(raw, v),
                    None => raw,
                })
            }
            WindowBounds::Maximized(b) => WindowBounds::Maximized(match visible {
                Some(v) => clamp_window_to_visible(b, v),
                None => b,
            }),
            other => other,
        };
        (cascaded, disp)
    };
    let opts = WindowOptions {
        app_id: Some("streamtube".into()),
        window_bounds: Some(window_bounds),
        display_id,
        titlebar: Some(TitlebarOptions {
            title: Some("Stream Tube".into()),
            appears_transparent: true,
            ..Default::default()
        }),
        window_decorations: Some(WindowDecorations::Client),
        window_min_size: Some(size(px(720.), px(480.))),
        inactive_frame_interval: None,
        low_power_frame_interval: None,
        ..Default::default()
    };
    let mut transferred = Some(transferred);
    let _ = gpui_kit::open_window(opts, cx, |window, cx| {
        apply_theme(Some(window), cx);
        let tab = transferred.take().unwrap_or_else(|| TransferredTab::fresh(Route::Home, false));
        let app = cx.new(|cx| AppView::new_in_window(window, tab, false, cx));
        cx.new(|_| Shell::new(app))
    });
    // Notify existing windows (deferred so calling this from inside an `AppView`
    // callback such as `Ctrl+N` in `on_key` never re-enters that `AppView`).
    cx.defer(|cx| {
        if let Some(reg) = cx.try_global::<WindowRegistry>() {
            let apps: Vec<Entity<AppView>> = reg.windows.iter().filter_map(|(_, _, w)| w.upgrade()).collect();
            for a in apps {
                a.update(cx, |_, cx| cx.notify());
            }
        }
    });
}

type TabRectEntry = (Option<Bounds<Pixels>>, Vec<(u64, Bounds<Pixels>)>);
type TabRectsMap = std::collections::HashMap<WindowId, TabRectEntry>;

// Per-window recorded tab strip bounds and individual `(tab_id, bounds)` rects
// for live tab reordering and pixel-accurate cross-window merge insertion.
thread_local! {
    static TAB_RECTS: std::cell::RefCell<TabRectsMap> = Default::default();
}

/// Current browser-style drag intent determined live from cursor position & window Z-order.
#[derive(Clone)]
enum TabDragIntent {
    /// Moving horizontally within the source window's tab bar (live-reorders as you drag).
    Reorder,
    /// Hovering over another open Stream Tube window (shows live insertion bar in that window).
    Merge {
        target_window: WindowId,
        target_app: WeakEntity<AppView>,
        insert_index: usize,
    },
    /// Dragged out of the tab bar / onto the desktop to tear off into a new window.
    Detach,
}

/// Active browser-style tab drag state shared across windows.
/// Driven directly by mouse down/move/up with OS mouse capture (Win32 `SetCapture` / X11 grab),
/// bypassing GPUI's intra-window `on_drag`/`on_drop` so live reorder, cross-window hover
/// indicators, and desktop detach work seamlessly even while video is playing.
#[derive(Clone)]
struct TabDragState {
    source_window: WindowId,
    source_app: WeakEntity<AppView>,
    tab_id: u64,
    label: String,
    icon_name: &'static str,
    incognito: bool,
    start_pos: Point<Pixels>,
    current_pos: Point<Pixels>,
    /// True once cursor moved past the 6px drag threshold (so normal clicks stay instant).
    active: bool,
    intent: TabDragIntent,
}

static ACTIVE_TAB_DRAG: std::sync::LazyLock<parking_lot::Mutex<Option<TabDragState>>> =
    std::sync::LazyLock::new(Default::default);

/// On Wayland, compositors hide global window coordinates (`origin == (0, 0)`) and hold an
/// implicit pointer grab on the source window until mouse release. Right after `MouseUp` on
/// the source window, Wayland sends `wl_pointer::Enter` (`MouseMoveEvent`) to whichever window
/// is under the pointer. We park the drop briefly (~100ms) so another Stream Tube window can
/// claim it at the exact cursor position; if none claims it, the source window detaches it.
#[derive(Clone)]
struct PendingCrossWindowDrop {
    source_window: WindowId,
    source_handle: AnyWindowHandle,
    source_app: WeakEntity<AppView>,
    tab_id: u64,
    created_at: std::time::Instant,
}

static PENDING_CROSS_WINDOW_DROP: std::sync::LazyLock<parking_lot::Mutex<Option<PendingCrossWindowDrop>>> =
    std::sync::LazyLock::new(Default::default);

fn is_wayland_window(window: &Window) -> bool {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    HasWindowHandle::window_handle(window)
        .map(|h| matches!(h.as_raw(), RawWindowHandle::Wayland(_)))
        .unwrap_or(false)
}

pub(crate) fn is_dragging_tab() -> bool {
    ACTIVE_TAB_DRAG.lock().as_ref().is_some_and(|d| d.active)
}

fn has_tab_drag_for(wid: WindowId) -> bool {
    ACTIVE_TAB_DRAG.lock().as_ref().is_some_and(|d| d.source_window == wid)
}

fn dragging_tab_id(wid: WindowId) -> Option<u64> {
    ACTIVE_TAB_DRAG
        .lock()
        .as_ref()
        .filter(|d| d.active && d.source_window == wid)
        .map(|d| d.tab_id)
}

fn merge_target_for_window(wid: WindowId) -> Option<usize> {
    ACTIVE_TAB_DRAG.lock().as_ref().and_then(|d| {
        if !d.active {
            return None;
        }
        match &d.intent {
            TabDragIntent::Merge { target_window, insert_index, .. } if *target_window == wid => Some(*insert_index),
            _ => None,
        }
    })
}

fn cancel_tab_drag(cx: &mut App) {
    let old = ACTIVE_TAB_DRAG.lock().take();
    if let Some(d) = old {
        if let TabDragIntent::Merge { target_app, .. } = d.intent
            && let Some(app) = target_app.upgrade() {
                app.update(cx, |_, cx| cx.notify());
            }
        if let Some(app) = d.source_app.upgrade() {
            app.update(cx, |_, cx| cx.notify());
        }
    }
}

/// Moves `id` to the back of `WindowRegistry` so the list reflects most-recently-active Z-order.
fn touch_window_z_order(id: WindowId, cx: &mut App) {
    if cx.has_global::<WindowRegistry>() {
        let reg = cx.global_mut::<WindowRegistry>();
        if reg.windows.last().is_some_and(|(wid, _, _)| *wid == id) {
            return;
        }
        if let Some(pos) = reg.windows.iter().position(|(wid, _, _)| *wid == id) {
            let entry = reg.windows.remove(pos);
            reg.windows.push(entry);
        }
    }
}

/// Computes the exact insertion index in `wid`'s tab strip for a window-local cursor position.
fn compute_tab_insert_index(wid: WindowId, local_pos: Point<Pixels>, tab_count: usize) -> usize {
    TAB_RECTS.with(|r| {
        let r = r.borrow();
        let Some((strip_bounds, tabs)) = r.get(&wid) else {
            return tab_count;
        };
        let near_bar = strip_bounds.map_or(local_pos.y <= px(56. + TAB_BAR_HEIGHT + 44.), |sb| {
            local_pos.y <= sb.bottom() + px(44.)
        });
        if !near_bar || tabs.is_empty() {
            return tab_count;
        }
        for (i, (_, b)) in tabs.iter().enumerate() {
            if local_pos.x < b.center().x {
                return i;
            }
        }
        tab_count
    })
}

#[cfg(windows)]
fn hwnd_of(window: &Window) -> Option<isize> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    match HasWindowHandle::window_handle(window).ok()?.as_raw() {
        RawWindowHandle::Win32(w) => Some(w.hwnd.get()),
        _ => None,
    }
}

type TargetWindowHit = (WindowId, AnyWindowHandle, Entity<AppView>, Point<Pixels>);

/// Finds the topmost other Stream Tube window directly under the mouse cursor, respecting
/// real OS window Z-order, minimized state, and third-party windows in front.
/// Returns `(logical_screen_pos, Option<(target_wid, target_handle, target_app, target_local_pos)>)`.
fn find_target_window_under_cursor(
    source_window: WindowId,
    local_pos: Point<Pixels>,
    window: &Window,
    cx: &mut App,
) -> (Point<Pixels>, Option<TargetWindowHit>) {
    let screen_pos = window.window_bounds().get_bounds().origin + local_pos;
    let others: Vec<(WindowId, AnyWindowHandle, Entity<AppView>)> = cx
        .try_global::<WindowRegistry>()
        .map(|reg| {
            reg.windows
                .iter()
                .rev()
                .filter(|(wid, _, _)| *wid != source_window)
                .filter_map(|(wid, handle, weak)| weak.upgrade().map(|app| (*wid, *handle, app)))
                .collect()
        })
        .unwrap_or_default();

    if others.is_empty() {
        return (screen_pos, None);
    }

    #[cfg(windows)]
    {
        use windows::Win32::Foundation::{HWND, POINT};
        use windows::Win32::UI::WindowsAndMessaging::{GA_ROOT, GetAncestor, GetCursorPos, WindowFromPoint};
        #[link(name = "user32")]
        unsafe extern "system" {
            fn ScreenToClient(hwnd: isize, lp_point: *mut POINT) -> i32;
        }
        let mut pt = POINT { x: 0, y: 0 };
        if unsafe { GetCursorPos(&mut pt) }.is_ok() {
            let under = unsafe { WindowFromPoint(pt) };
            let root = if under.0.is_null() {
                HWND(std::ptr::null_mut())
            } else {
                unsafe { GetAncestor(under, GA_ROOT) }
            };
            let top_hwnd = root.0 as isize;
            if top_hwnd != 0 {
                // If cursor is over our own window (on top), never steal into a window behind it.
                if hwnd_of(window) == Some(top_hwnd) {
                    return (screen_pos, None);
                }
                for (wid, handle, app) in others {
                    let matched = handle
                        .update(cx, |_, w, _| {
                            if window_minimized(w) || hwnd_of(w) != Some(top_hwnd) {
                                return None;
                            }
                            let mut client_pt = pt;
                            unsafe { ScreenToClient(top_hwnd, &mut client_pt) };
                            let scale = w.scale_factor().max(0.5);
                            Some(point(px(client_pt.x as f32 / scale), px(client_pt.y as f32 / scale)))
                        })
                        .ok()
                        .flatten();
                    if let Some(target_local) = matched {
                        return (screen_pos, Some((wid, handle, app, target_local)));
                    }
                }
            }
            // Topmost window under cursor is either desktop or another application.
            return (screen_pos, None);
        }
    }

    // Wayland does not expose global window coordinates (`origin` is always `(0, 0)`),
    // so cross-window hit-testing uses `PENDING_CROSS_WINDOW_DROP` on pointer release instead.
    if is_wayland_window(window) {
        return (screen_pos, None);
    }

    // Fallback (X11): if cursor is inside the focused source window, don't merge into a window behind it.
    let inside_self = Bounds::new(Point::default(), window.viewport_size()).contains(&local_pos);
    if inside_self && window.is_window_active() {
        return (screen_pos, None);
    }
    for (wid, handle, app) in others {
        let hit = handle
            .update(cx, |_, w, _| {
                let b = w.window_bounds().get_bounds();
                b.contains(&screen_pos).then(|| screen_pos - b.origin)
            })
            .ok()
            .flatten();
        if let Some(target_local) = hit {
            return (screen_pos, Some((wid, handle, app, target_local)));
        }
    }
    (screen_pos, None)
}

pub(crate) fn shortcut_key(key: &str) -> &str {
    crate::shortcuts::normalize_key_name(key)
}

#[cfg(test)]
mod shortcut_tests {
    use super::shortcut_key;

    #[::core::prelude::v1::test]
    fn accepts_russian_shortcut_keys() {
        assert_eq!(shortcut_key("л"), "k");
        assert_eq!(shortcut_key("Ш"), "i");
        assert_eq!(shortcut_key("е"), "t");
        assert_eq!(shortcut_key("б"), ",");
        assert_eq!(shortcut_key("Ю"), ">");
        assert_eq!(shortcut_key("э"), "'");
        assert_eq!(shortcut_key("left"), "left");
        assert_eq!(shortcut_key("m"), "m");
    }
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
struct SavedTab {
    route: Route,
    #[serde(default)]
    pinned: bool,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
struct SavedSession {
    tabs: Vec<SavedTab>,
    active_tab: usize,
}

fn sanitize_session_route(route: &Route) -> Option<Route> {
    match route {
        Route::Settings => None,
        Route::Watch { id, playlist, .. } => Some(Route::Watch {
            id: id.clone(),
            playlist: playlist.clone(),
            start: None,
        }),
        other => Some(other.clone()),
    }
}

/// Loads the saved tab session from before shutdown (excluding Settings and Incognito tabs),
/// falling back to the legacy single `last_route` entry if present.
fn load_last_session() -> Option<SavedSession> {
    if let Some(raw) = store::kv_get("last_session")
        && let Ok(mut session) = serde_json::from_str::<SavedSession>(&raw)
    {
        session.tabs.retain(|t| !matches!(t.route, Route::Settings));
        if !session.tabs.is_empty() {
            session.active_tab = session.active_tab.min(session.tabs.len() - 1);
            return Some(session);
        }
    }
    let raw = store::kv_get("last_route")?;
    let route: Route = serde_json::from_str(&raw).ok()?;
    let route = sanitize_session_route(&route)?;
    Some(SavedSession {
        tabs: vec![SavedTab { route, pinned: false }],
        active_tab: 0,
    })
}

/// The page a YouTube (or `streamtube:`) link opens, if it's one we understand.
pub fn route_from_link(arg: &str) -> Option<Route> {
    let arg = crate::links::normalize(arg);
    let search_arg = arg
        .contains("/results?")
        .then(|| arg.split(['?', '&']).find_map(|kv| kv.strip_prefix("search_query=")))
        .flatten()
        .map(|q| crate::api::http::urldecode(&q.replace('+', " ")))
        .filter(|q| !q.trim().is_empty());
    let param = |key: &str| {
        arg.split(['?', '&', '#']).skip(1).find_map(|kv| kv.strip_prefix(key).and_then(|v| v.strip_prefix('='))).map(str::to_string)
    };
    search_arg.map(Route::Search).or_else(|| {
        innertube::parse_youtube_url(&arg).map(|r| match r {
            // a shared position (t=90, t=1m30s) and the playlist it's played from
            innertube::ResolvedUrl::Video(id) => Route::Watch {
                id,
                playlist: param("list").filter(|l| !l.is_empty()),
                start: param("t").or_else(|| param("start")).and_then(|t| parse_link_time(&t)).filter(|t| *t > 0.0),
            },
            innertube::ResolvedUrl::Channel(id) => Route::Channel(id),
            innertube::ResolvedUrl::Playlist(id) => Route::Playlist(id),
        })
    })
}

/// "90", "90s", "1m30s" or "1h2m3s" in seconds.
fn parse_link_time(t: &str) -> Option<f64> {
    if let Ok(s) = t.trim_end_matches('s').parse::<f64>() {
        return Some(s);
    }
    let (mut total, mut num) = (0.0, String::new());
    for c in t.chars() {
        if c.is_ascii_digit() || c == '.' {
            num.push(c);
        } else {
            let n: f64 = num.parse().ok()?;
            num.clear();
            total += n * match c {
                'h' => 3600.0,
                'm' => 60.0,
                's' => 1.0,
                _ => return None,
            };
        }
    }
    (num.is_empty()).then_some(total)
}

#[cfg(test)]
mod link_tests {
    use super::{Route, parse_link_time, route_from_link};

    #[test]
    fn links_keep_time_and_playlist() {
        let r = route_from_link("streamtube://open?url=https%3A%2F%2Fwww.youtube.com%2Fwatch%3Fv%3DdQw4w9WgXcQ%26t%3D1m30s%26list%3DPL123");
        assert!(matches!(r, Some(Route::Watch { ref id, playlist: Some(ref l), start: Some(s) }) if id == "dQw4w9WgXcQ" && l == "PL123" && s == 90.0), "{r:?}");
        let r = route_from_link("https://youtu.be/dQw4w9WgXcQ?t=42");
        assert!(matches!(r, Some(Route::Watch { start: Some(s), playlist: None, .. }) if s == 42.0), "{r:?}");
        let r = route_from_link("https://www.youtube.com/watch?v=dQw4w9WgXcQ");
        assert!(matches!(r, Some(Route::Watch { start: None, playlist: None, .. })), "{r:?}");
        assert_eq!(parse_link_time("1h2m3s"), Some(3723.0));
        assert_eq!(parse_link_time("abc"), None);
    }
}

#[cfg(test)]
mod miniplayer_tests {
    use super::{Route, stop_on_leave_needed, stops_closed_tab, stops_instead_of_miniplayer};

    #[test]
    fn leaving_a_video_stops_only_when_the_miniplayer_is_off() {
        let watch = Route::Watch { id: "video".into(), playlist: None, start: None };
        let shorts = Route::Shorts(None);
        assert!(!stops_instead_of_miniplayer(true, &watch, &Route::Home));
        assert!(stops_instead_of_miniplayer(false, &watch, &Route::Home));
        assert!(!stops_instead_of_miniplayer(false, &watch, &watch));
        assert!(!stops_instead_of_miniplayer(false, &watch, &shorts));
        assert!(!stops_instead_of_miniplayer(false, &Route::Home, &Route::Home));
    }

    #[test]
    fn explicit_miniplayer_pip_and_music_keep_playing() {
        let watch = Route::Watch { id: "video".into(), playlist: None, start: None };
        assert!(stop_on_leave_needed(false, false, false, false, &watch, &Route::Home));
        assert!(!stop_on_leave_needed(false, true, false, false, &watch, &Route::Home));
        assert!(!stop_on_leave_needed(false, false, true, false, &watch, &Route::Home));
        assert!(!stop_on_leave_needed(false, false, false, true, &watch, &Route::Home));
        assert!(!stop_on_leave_needed(true, false, false, false, &watch, &Route::Home));
        assert!(!stop_on_leave_needed(false, false, false, false, &watch, &watch));
    }

    #[test]
    fn closing_a_background_video_tab_stops_only_the_shared_video() {
        let watch = Route::Watch { id: "video".into(), playlist: None, start: None };
        assert!(stops_closed_tab(false, &Route::Home, Some("video"), Some("video")));
        assert!(!stops_closed_tab(true, &Route::Home, Some("video"), Some("video")));
        assert!(!stops_closed_tab(false, &watch, Some("video"), Some("video")));
        assert!(!stops_closed_tab(false, &Route::Home, Some("video"), Some("other")));
        assert!(!stops_closed_tab(false, &Route::Home, None, Some("video")));
    }

    #[test]
    fn forward_from_a_video_uses_the_same_stop_rule() {
        let watch = Route::Watch { id: "video".into(), playlist: None, start: None };
        assert!(stop_on_leave_needed(false, false, false, false, &watch, &Route::Home));
        assert!(!stop_on_leave_needed(true, false, false, false, &watch, &Route::Home));
        assert!(!stop_on_leave_needed(false, false, false, false, &Route::Home, &watch));
    }
}

pub fn navigate(route: Route, window: &mut Window, cx: &mut App) {
    // Ctrl+click (Cmd+click) on any card or link opens it in a new tab, like a browser
    if window.modifiers().secondary(cx) {
        open_in_new_tab(route, false, window, cx);
        return;
    }
    navigate_in_current_tab(route, window, cx);
}

pub(crate) fn navigate_in_current_tab(route: Route, window: &mut Window, cx: &mut App) {
    if let Some(app) = app_for_window(window, cx) {
        app.update(cx, |a, cx| a.go(route, window, cx));
    }
}

/// Back to the full player of `player` (the mini player's or picture-in-picture's
/// expand): in the tab that plays it, when that is another tab, instead of opening
/// its video again in the current one, which left two tabs with the same video (#584).
pub(crate) fn return_to_player_tab(route: Route, player: &Entity<Player>, window: &mut Window, cx: &mut App) {
    let Some(app) = app_for_window(window, cx) else { return };
    let video = match &route {
        Route::Watch { id, .. } => Some(id.clone()),
        Route::Shorts(id) => id.clone(),
        _ => None,
    };
    fn already_on_video(r: &Route, target: &Route) -> bool {
        match (r, target) {
            (Route::Watch { id: a, .. }, Route::Watch { id: b, .. }) => a == b,
            (Route::Shorts(Some(a)), Route::Shorts(Some(b))) => a == b,
            _ => r == target,
        }
    }
    app.update(cx, |a, cx| {
        let owns = |t: &Tab| t.player.as_ref() == Some(player) || video.as_ref().is_some_and(|v| matches!(&t.route, Route::Watch { id, .. } if id == v));
        let current_owns = a.tabs.get(a.active_tab).and_then(|t| t.player.as_ref()) == Some(player)
            || video.as_ref().is_some_and(|v| matches!(&a.route, Route::Watch { id, .. } if id == v));
        if !current_owns
            && let Some(i) = (0..a.tabs.len()).find(|&i| i != a.active_tab && owns(&a.tabs[i])) {
                a.switch_tab(i, window, cx);
                if already_on_video(&a.route, &route) {
                    a.scroll_watch_to_top(cx);
                    cx.notify();
                    return;
                }
            }
        if already_on_video(&a.route, &route) {
            a.scroll_watch_to_top(cx);
            cx.notify();
            return;
        }
        a.go(route, window, cx);
    });
}

/// Updates whether the active `WatchPage`'s video player has scrolled fully out of view.
/// Resets any manual dismissal once the video comes back into view.
pub(crate) fn set_watch_scrolled_out(window: &mut Window, page_id: EntityId, out_of_view: bool, cx: &mut App) {
    let Some(app) = app_for_window(window, cx) else { return };
    let needs_update = {
        let a = app.read(cx);
        if a.page.entity_id() != page_id {
            false
        } else if a.watch_mini_page != Some(page_id) {
            out_of_view
        } else {
            a.watch_scrolled_out != out_of_view || (!out_of_view && a.watch_mini_dismissed)
        }
    };
    if !needs_update {
        return;
    }
    cx.defer(move |cx| {
        app.update(cx, |a, cx| {
            if a.page.entity_id() != page_id {
                return;
            }
            a.watch_mini_page = Some(page_id);
            a.watch_scrolled_out = out_of_view;
            if !out_of_view {
                a.watch_mini_dismissed = false;
            }
            cx.notify();
        });
    });
}

/// Closes the watch-page scroll mini player without stopping playback.
/// Returns `true` if a scroll mini player was active and dismissed; `false` otherwise
/// so normal mini-player close continues to stop playback.
pub(crate) fn dismiss_scroll_mini_player(window: &Window, cx: &mut App) -> bool {
    let Some(app) = app_for_window(window, cx) else { return false };
    app.update(cx, |a, cx| {
        if !a.watch_scroll_mini_active(cx) {
            return false;
        }
        a.watch_mini_dismissed = true;
        a.mini_visible = false;
        cx.notify();
        true
    })
}

/// Opens a page in a new tab, in the background unless `switch` is set.
/// youtube.com stops a Short when you leave the Shorts page (for anything but a
/// video): it doesn't play on in the mini player.
fn pause_short_on_leave(old: &Route, new: &Route, cx: &mut App) {
    if matches!(old, Route::Shorts(_)) && !matches!(new, Route::Shorts(_) | Route::Watch { .. }) {
        player(cx).update(cx, |p, cx| {
            if p.video.as_ref().is_some_and(|v| v.is_short) && !p.paused {
                p.set_paused(true, cx);
                cx.notify();
            }
        });
    }
}

/// Whether leaving `from` for `to` stops the video instead of keeping it in the
/// mini player (#282).
fn stops_instead_of_miniplayer(miniplayer: bool, from: &Route, to: &Route) -> bool {
    !miniplayer && matches!(from, Route::Watch { .. }) && !matches!(to, Route::Watch { .. } | Route::Shorts(_))
}

/// The explicit Miniplayer action and an open PiP window are requests to keep
/// the video, so automatic navigation must not undo them. Music mode replaces
/// the mini player with its own bar and keeps playing too.
fn stop_on_leave_needed(miniplayer: bool, explicit: bool, pip: bool, music: bool, from: &Route, to: &Route) -> bool {
    !explicit && !pip && !music && stops_instead_of_miniplayer(miniplayer, from, to)
}

/// Closing a tab stops its video only when that tab owns the video the shared
/// player is showing and no video page is on screen (a neighbouring watch tab
/// keeps its own video).
fn stops_closed_tab(miniplayer: bool, active: &Route, closed_video: Option<&str>, playing: Option<&str>) -> bool {
    !miniplayer
        && !matches!(active, Route::Watch { .. } | Route::Shorts(_))
        && closed_video.is_some()
        && closed_video == playing
}

/// Whether the watch page for `video_id` is the page on screen (not one kept in
/// the back history while the video plays in the mini player).
pub(crate) fn showing_watch_page(video_id: &str, cx: &App) -> bool {
    cx.try_global::<AppHandle>()
        .and_then(|h| h.0.upgrade())
        .is_some_and(|app| matches!(&app.read(cx).route, Route::Watch { id, .. } if id == video_id))
}

/// Video and channel titles seen this session, by id, for tab labels.
static KNOWN_TITLES: std::sync::LazyLock<parking_lot::Mutex<std::collections::HashMap<String, String>>> =
    std::sync::LazyLock::new(Default::default);

pub(crate) fn remember_title(id: &str, title: &str) {
    if id.is_empty() || title.trim().is_empty() {
        return;
    }
    let mut titles = KNOWN_TITLES.lock();
    if titles.get(id).map(String::as_str) != Some(title) {
        titles.insert(id.to_owned(), title.to_owned());
    }
}

fn known_title(id: &str) -> Option<String> {
    KNOWN_TITLES.lock().get(id).cloned()
}

/// Starts moving the mini player from a press on its video, once the pointer has
/// moved (the window-wide drag layer follows the pointer from there). Before, only
/// the title strip under the video could be dragged.
pub(crate) fn begin_mini_drag(start: Point<Pixels>, cx: &mut App) {
    if let Some(app) = cx.try_global::<AppHandle>().and_then(|h| h.0.upgrade()) {
        app.update(cx, |a, cx| {
            if a.mini_drag.is_none() {
                let (right, bottom, w) = a.mini_geom;
                a.mini_drag = Some(MiniDrag { resize: false, start, right, bottom, w, moved: true, from_video: true });
                cx.notify();
            }
        });
    }
}

pub fn open_in_new_tab(route: Route, switch: bool, window: &mut Window, cx: &mut App) {
    if let Some(app) = app_for_window(window, cx) {
        app.update(cx, |a, cx| a.new_tab(route, switch, window, cx));
    }
}

pub fn open_in_incognito_tab(route: Route, switch: bool, window: &mut Window, cx: &mut App) {
    if let Some(app) = app_for_window(window, cx) {
        app.update(cx, |a, cx| a.new_incognito_tab(route, switch, window, cx));
    }
}

/// Opens a saved offline video in a new normal or incognito tab and plays it offline immediately.
pub fn open_in_new_tab_offline(video: VideoItem, path: String, incognito: bool, window: &mut Window, cx: &mut App) {
    let Some(app) = app_for_window(window, cx) else { return };
    let id = video.id.clone();
    let route = Route::Watch { id, playlist: None, start: None };
    app.update(cx, |a, cx| {
        cx.set_global(OpenMenu(None));
        if a.tabs.len() >= MAX_TABS {
            toast(cx, tf!("You can have up to {0} tabs open", MAX_TABS));
            return;
        }
        let tab_id = a.next_tab_id;
        a.next_tab_id += 1;
        let at = a.active_tab + 1;
        let prev_incog = a.tabs.get(a.active_tab).is_some_and(|t| t.incognito);
        let is_incog = incognito || prev_incog;
        let tab = if is_incog { Tab::new_incognito(tab_id, route) } else { Tab::new(tab_id, route, false) };
        a.tabs.insert(at, tab);
        if is_incog && !prev_incog {
            crate::incognito::set_tab(true);
        }
        let p = new_tab_player_with_incognito(is_incog, cx);
        p.update(cx, |pl, cx| {
            pl.reset_queue();
            pl.play_offline(video, path, false, None, cx);
        });
        if is_incog && !prev_incog {
            crate::incognito::set_tab(false);
        }
        a.switch_tab_with_player(at, Some(p), window, cx);
    });
}

pub fn go_back(window: &mut Window, cx: &mut App) {
    if let Some(app) = app_for_window(window, cx) {
        app.update(cx, |a, cx| a.back(window, cx));
    }
}

/// Leaves the watch page while keeping playback (mini player).
pub fn go_back_keep_playing(window: &mut Window, cx: &mut App) {
    exit_fullscreen(window, cx);
    if let Some(app) = app_for_window(window, cx) {
        app.update(cx, |a, cx| a.leave_to_mini_player(window, cx));
    }
}

pub fn toggle_fullscreen(window: &mut Window, cx: &mut App) {
    window.toggle_fullscreen();
    let ui = cx.global_mut::<UiState>();
    if ui.windowed {
        // windowed fullscreen -> real fullscreen, the layout stays the same
        ui.windowed = false;
    } else {
        ui.fullscreen = !ui.fullscreen;
    }
    cx.refresh_windows();
}

pub fn toggle_theater_mode(cx: &mut App) {
    store::update_settings(|settings| settings.theater_mode = !settings.theater_mode);
    cx.refresh_windows();
}

/// The player fills the whole window (no top bar, sidebar or page) without going
/// to OS fullscreen, like the "Windowed FullScreen" browser extension.
pub fn toggle_windowed_fullscreen(window: &mut Window, cx: &mut App) {
    let ui = cx.global_mut::<UiState>();
    if ui.windowed {
        ui.windowed = false;
        ui.fullscreen = false;
    } else if ui.fullscreen {
        // real fullscreen -> windowed fullscreen
        window.toggle_fullscreen();
        ui.windowed = true;
    } else {
        ui.fullscreen = true;
        ui.windowed = true;
    }
    cx.refresh_windows();
}

/// Leaves either kind of fullscreen.
pub fn exit_fullscreen(window: &mut Window, cx: &mut App) {
    let ui = cx.global_mut::<UiState>();
    if ui.windowed {
        ui.windowed = false;
        ui.fullscreen = false;
        cx.refresh_windows();
    } else if ui.fullscreen {
        toggle_fullscreen(window, cx);
    }
}

/// Called by the player when the queue advances so the watch page follows.
pub fn sync_watch_route(id: String, cx: &mut App) {
    if let Some(app) = cx.try_global::<AppHandle>().and_then(|h| h.0.upgrade()) {
        app.update(cx, |a, cx| {
            if let Route::Watch { .. } = a.route {
                a.pending_watch_sync = Some(id);
                cx.notify();
            }
        });
    }
}

pub fn is_current_page(page: EntityId, cx: &App) -> bool {
    cx.try_global::<AppHandle>().and_then(|h| h.0.upgrade()).is_some_and(|app| app.read(cx).page.entity_id() == page)
}

pub fn has_autoplay_next(cx: &App) -> bool {
    player(cx).read(cx).autoplay_next.is_some()
}

fn next_video_route(p: &Entity<Player>, cx: &mut App) -> Option<Route> {
    let (pos, len, loop_queue) = {
        let pl = p.read(cx);
        (pl.queue_pos, pl.queue.len(), pl.loop_queue)
    };
    if let Some(i) = pos {
        if i + 1 < len {
            p.update(cx, |p, cx| p.play_queue_index(i + 1, cx));
            return None;
        }
        if loop_queue && len > 0 {
            p.update(cx, |p, cx| p.play_queue_index(0, cx));
            return None;
        }
    }
    p.read(cx)
        .autoplay_next
        .clone()
        .map(|v| Route::Watch { id: v.id, playlist: None, start: None })
}

fn prev_video_route(p: &Entity<Player>, cx: &mut App) -> Option<Route> {
    if let Some(i) = p.read(cx).queue_pos.filter(|i| *i > 0) {
        p.update(cx, |p, cx| p.play_queue_index(i - 1, cx));
        return None;
    }
    match p.update(cx, |p, _| p.take_played_before()) {
        Some(v) => Some(Route::Watch { id: v.id, playlist: None, start: None }),
        None => {
            p.update(cx, |p, cx| {
                p.seek_to(0.0);
                cx.notify();
            });
            None
        }
    }
}

pub fn play_next(window: &mut Window, cx: &mut App) {
    let p = player(cx);
    if let Some(route) = next_video_route(&p, cx) {
        navigate(route, window, cx);
    }
}

/// The previous queue item, else the video watched before this one, else the
/// start of this one.
pub fn play_previous(window: &mut Window, cx: &mut App) {
    let p = player(cx);
    if let Some(route) = prev_video_route(&p, cx) {
        navigate(route, window, cx);
    }
}

// ───────────────────────── menus & dialogs ─────────────────────────

#[derive(Clone)]
pub struct MenuItem {
    pub icon: &'static str,
    pub label: SharedString,
    pub action: WindowAction,
    /// an on/off item: the player menu shows a checkbox at the end of the row
    pub checked: Option<bool>,
    /// a line above this item separates menu groups
    pub divider: bool,
    /// opens another menu: drawn with a chevron at the end
    pub submenu: bool,
    /// cascading submenu shown automatically on hover
    pub submenu_items: Option<Vec<MenuItem>>,
}

fn language_menu_items<F>(
    primary_langs: &'static [(&'static str, &'static str)],
    cur_cfg: &str,
    first_divider: bool,
    on_pick: F,
) -> Vec<MenuItem>
where
    F: Fn(&'static str, &mut Window, &mut App) + Clone + 'static,
{
    let mut items = Vec::new();
    for (i, &(code, name)) in primary_langs.iter().enumerate() {
        let active = cur_cfg == code || (cur_cfg.is_empty() && code == crate::locale::AUTO_TRANSLATE_LANG);
        let on_pick = on_pick.clone();
        let item = MenuItem::new(
            if active { "check" } else { "globe" },
            t(name),
            move |window, cx| on_pick(code, window, cx),
        );
        items.push(if first_divider && i == 0 { item.divider(true) } else { item });
    }
    let other_langs = crate::locale::other_translation_languages();
    let other_active = other_langs.iter().any(|&(code, _)| cur_cfg == code);
    let other_items: Vec<MenuItem> = other_langs
        .iter()
        .map(|&(code, name)| {
            let active = cur_cfg == code;
            let on_pick = on_pick.clone();
            MenuItem::new(
                if active { "check" } else { "globe" },
                t(name),
                move |window, cx| on_pick(code, window, cx),
            )
        })
        .collect();
    items.push(
        MenuItem::new(
            if other_active { "check" } else { "globe" },
            t("Other languages"),
            |_, _| {},
        )
        .divider(true)
        .with_submenu(other_items),
    );
    items
}

/// Builds menu items for choosing a translation target language: app-supported
/// languages at the top level, with all remaining languages grouped into an
/// "Other languages" submenu.
pub(crate) fn translation_language_menu_items<F>(
    cur_cfg: &str,
    first_divider: bool,
    on_pick: F,
) -> Vec<MenuItem>
where
    F: Fn(&'static str, &mut Window, &mut App) + Clone + 'static,
{
    language_menu_items(crate::locale::app_translation_languages(), cur_cfg, first_divider, on_pick)
}

/// Builds flat submenu items (for 1-level hover submenus): `primary_langs` first,
/// followed by a divider and `other_translation_languages()`.
fn flat_language_submenu_items<F>(
    primary_langs: &'static [(&'static str, &'static str)],
    cur_cfg: &str,
    on_pick: F,
) -> Vec<MenuItem>
where
    F: Fn(&'static str, &mut Window, &mut App) + Clone + 'static,
{
    let mut items = Vec::new();
    for &(code, name) in primary_langs {
        let active = cur_cfg == code || (cur_cfg.is_empty() && code == crate::locale::AUTO_TRANSLATE_LANG);
        let on_pick = on_pick.clone();
        items.push(MenuItem::new(
            if active { "check" } else { "globe" },
            t(name),
            move |window, cx| on_pick(code, window, cx),
        ));
    }
    for (i, &(code, name)) in crate::locale::other_translation_languages().iter().enumerate() {
        let active = cur_cfg == code;
        let on_pick = on_pick.clone();
        let item = MenuItem::new(
            if active { "check" } else { "globe" },
            t(name),
            move |window, cx| on_pick(code, window, cx),
        );
        items.push(if i == 0 { item.divider(true) } else { item });
    }
    items
}

/// Builds menu items for choosing a translation source language (`Auto-detect` +
/// app-supported languages at the top level, remaining languages under "Other languages").
pub(crate) fn source_language_menu_items<F>(
    cur_cfg: &str,
    first_divider: bool,
    on_pick: F,
) -> Vec<MenuItem>
where
    F: Fn(&'static str, &mut Window, &mut App) + Clone + 'static,
{
    language_menu_items(crate::locale::app_source_languages(), cur_cfg, first_divider, on_pick)
}

impl MenuItem {
    pub fn new(icon: &'static str, label: impl Into<SharedString>, f: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        Self { icon, label: label.into(), action: Arc::new(f), checked: None, divider: false, submenu: false, submenu_items: None }
    }

    pub fn submenu(mut self) -> Self {
        self.submenu = true;
        self
    }

    pub fn with_submenu(mut self, items: Vec<MenuItem>) -> Self {
        self.submenu = true;
        self.submenu_items = Some(items);
        self
    }

    pub fn checked(mut self, on: bool) -> Self {
        self.checked = Some(on);
        self
    }

    pub fn divider(mut self, on: bool) -> Self {
        self.divider = on;
        self
    }
}

#[derive(Clone)]
pub enum MenuContent {
    Items(Vec<MenuItem>),
    /// the video's right-click menu, drawn like youtube.com's player menu
    Player(Vec<MenuItem>),
    View(AnyView),
}

#[derive(Default)]
pub struct OpenMenu(pub Option<(Point<Pixels>, MenuContent)>);
impl Global for OpenMenu {}

#[derive(Default)]
pub struct OpenSubmenu(pub Option<(usize, Point<Pixels>, Vec<MenuItem>)>);
impl Global for OpenSubmenu {}

thread_local! {
    static MENU_ROW_BOUNDS: std::cell::RefCell<std::collections::HashMap<usize, Bounds<Pixels>>> = Default::default();
}

/// The window a menu was opened in: the floating picture-in-picture window draws
/// its own menus, at the pointer, instead of the main window drawing them (#280).
#[derive(Default)]
pub struct MenuWindow(pub Option<AnyWindowHandle>);
impl Global for MenuWindow {}

pub fn open_menu(pos: Point<Pixels>, items: Vec<MenuItem>, window: &mut Window, cx: &mut App) {
    MENU_ROW_BOUNDS.with(|m| m.borrow_mut().clear());
    cx.set_global(OpenSubmenu(None));
    cx.set_global(MenuWindow(Some(window.window_handle())));
    cx.set_global(OpenMenu(Some((pos, MenuContent::Items(items)))));
    cx.refresh_windows();
}

/// Opens the video's right-click menu, styled like youtube.com's player menu.
pub fn open_player_menu(pos: Point<Pixels>, items: Vec<MenuItem>, window: &mut Window, cx: &mut App) {
    MENU_ROW_BOUNDS.with(|m| m.borrow_mut().clear());
    cx.set_global(OpenSubmenu(None));
    cx.set_global(MenuWindow(Some(window.window_handle())));
    cx.set_global(OpenMenu(Some((pos, MenuContent::Player(items)))));
    cx.refresh_windows();
}

/// Whether `window` draws the open menu: the one it was opened in, or the main
/// window when that isn't known.
fn menu_belongs_to(window: &Window, cx: &App) -> bool {
    match cx.try_global::<MenuWindow>().and_then(|m| m.0) {
        Some(owner) => owner == window.window_handle(),
        None => Some(window.window_handle()) != crate::ui::pip::handle(cx),
    }
}

type TextSubmitAction = Arc<dyn Fn(String, &mut Window, &mut App)>;

pub enum Dialog {
    SignIn,
    /// signing in to youtube.com in a browser, so watches reach the account
    WebSignIn,
    SaveToPlaylist(Box<VideoItem>),
    TextPrompt { title: String, placeholder: String, on_submit: TextSubmitAction },
    Confirm { title: String, body: String, confirm: String, on_confirm: WindowAction },
    /// changing offline storage folder when existing offline videos are present
    OfflineDirChange { new_dir: String, count: usize },
}

/// State of the TV device-code sign-in shown in the sign-in dialog.
#[derive(Default)]
pub struct LoginFlow {
    code: Option<crate::api::auth::DeviceCode>,
    error: Option<String>,
    attempt: u64,
}

/// State of the browser sign-in dialog.
#[derive(Default)]
pub struct WebLoginFlow {
    error: Option<String>,
    browser: Option<String>,
    cancel: Option<Arc<std::sync::atomic::AtomicBool>>,
    channel_ready: Arc<std::sync::atomic::AtomicBool>,
    channel_confirmed: Arc<std::sync::atomic::AtomicBool>,
    attempt: u64,
}

pub fn open_web_sign_in(cx: &mut App) {
    if let Some(app) = cx.try_global::<AppHandle>().and_then(|h| h.0.upgrade()) {
        app.update(cx, |a, cx| a.start_web_sign_in(cx));
    }
}

/// Connects the browser session from a cookies.txt file the user picks.
pub fn import_web_cookies(cx: &mut App) {
    let rx = cx.prompt_for_paths(PathPromptOptions { files: true, directories: false, multiple: false, prompt: Some("Use cookies".into()) });
    cx.spawn(async move |cx| {
        let Ok(Ok(Some(paths))) = rx.await else { return };
        let Some(path) = paths.into_iter().next() else { return };
        let res = blocking(move || crate::api::web::import_cookies_txt(&path)).await;
        cx.update(|cx| {
            if let Some(app) = cx.try_global::<AppHandle>().and_then(|h| h.0.upgrade()) {
                app.update(cx, |a, cx| {
                    if matches!(a.dialog, Some(Dialog::WebSignIn)) {
                        if let Some(c) = a.web_login.cancel.take() {
                            c.store(true, std::sync::atomic::Ordering::Relaxed);
                        }
                        a.dialog = None;
                    }
                    cx.notify();
                });
            }
            match res {
                Ok(name) => {
                    toast(cx, tf!("Connected as {0}. What you watch now shows in your YouTube history.", name));
                    super::history::refresh_current(cx, false);
                }
                Err(e) => toast(cx, crate::ui::friendly_error(&format!("{e:#}"))),
            }
            cx.refresh_windows();
        });
    })
    .detach();
}

pub fn disconnect_web(cx: &mut App) {
    crate::api::web::disconnect();
    super::history::refresh_current(cx, false);
    toast(cx, t("Browser sign-in disconnected"));
    cx.refresh_windows();
}

pub fn open_sign_in(_window: &mut Window, cx: &mut App) {
    if let Some(app) = cx.try_global::<AppHandle>().and_then(|h| h.0.upgrade()) {
        app.update(cx, |a, cx| a.start_sign_in(cx));
    }
}

pub fn sign_out(cx: &mut App) {
    crate::api::auth::sign_out();
    super::history::refresh_current(cx, false);
    toast(cx, t("Signed out"));
    if let Some(app) = cx.try_global::<AppHandle>().and_then(|h| h.0.upgrade()) {
        app.update(cx, |a, cx| {
            a.reload_page = true;
            cx.notify();
        });
    }
}

pub fn set_incognito(on: bool, cx: &mut App) {
    if let Some(app) = cx.try_global::<AppHandle>().and_then(|h| h.0.upgrade()) {
        app.update(cx, |a, cx| a.set_incognito_mode(on, cx));
    }
}

/// The avatar menu, like youtube.com's.
fn open_account_menu(pos: Point<Pixels>, window: &mut Window, cx: &mut App) {
    let acc = crate::api::auth::account().unwrap_or_default();
    let label = match &acc.handle {
        Some(h) => format!("{}  ·  {}", acc.name, h),
        None => acc.name.clone(),
    };
    let handle = acc.handle.clone();
    let items = vec![
        MenuItem::new("circle-user", label, |_, _| {}),
        MenuItem::new("users", t("Switch account"), move |window, cx| open_account_switcher(pos, window, cx)).submenu(),
        MenuItem::new("square-user", t("Your channel"), move |_, cx| {
            let Some(h) = handle.clone() else {
                toast(cx, t("Channel handle unknown"));
                return;
            };
            let url = format!("https://www.youtube.com/{}", if h.starts_with('@') { h } else { format!("@{h}") });
            cx.spawn(async move |cx| {
                let res = blocking(move || innertube::resolve_url(&url)).await;
                cx.update(|cx| match res {
                    Ok(innertube::ResolvedUrl::Channel(id)) => {
                        if let Some(w) = cx.active_window() {
                            let _ = w.update(cx, |_, window, cx| navigate(Route::Channel(id), window, cx));
                        }
                    }
                    _ => toast(cx, t("Could not open your channel")),
                });
            })
            .detach();
        }),
        MenuItem::new("history", t("History"), |window, cx| navigate(Route::History, window, cx)),
        MenuItem::new("list-video", t("Playlists"), |window, cx| navigate(Route::Library, window, cx)),
        MenuItem::new("download", t("Downloads"), |window, cx| navigate(Route::Downloads, window, cx)),
        MenuItem::new("settings", t("Settings"), |window, cx| navigate(Route::Settings, window, cx)),
        MenuItem::new("refresh-cw", t("Sync subscriptions"), |_, cx| {
            cx.spawn(async move |cx| {
                let res = blocking(crate::api::auth::sync_subscriptions).await;
                cx.update(|cx| {
                    match res {
                        Ok((0, 0)) => toast(cx, t("Subscriptions are up to date")),
                        Ok((added, 0)) => toast(cx, tf!("Added {0} subscriptions", added)),
                        Ok((added, removed)) => toast(cx, tf!("Added {0} subscriptions, removed {1} from the previous account", added, removed)),
                        Err(e) => toast(cx, crate::ui::friendly_error(&e.to_string())),
                    }
                    cx.refresh_windows();
                });
            })
            .detach();
        }),
        MenuItem::new("link", t("Open YouTube link"), |window, cx| open_link_dialog(window, cx)),
        MenuItem::new("app-window", t("New window"), |window, cx| open_new_window_from(Route::Home, false, window, cx)),
        MenuItem::new("incognito", t("New incognito tab"), |window, cx| open_in_incognito_tab(Route::Home, true, window, cx)),
        MenuItem::new("incognito", t("Turn on Incognito"), |_, cx| set_incognito(true, cx)),
        MenuItem::new("log-out", t("Sign out"), |_, cx| sign_out(cx)),
    ];
    open_menu(pos, items, window, cx);
}

/// youtube.com's "Switch account" page of the avatar menu: back to the menu,
/// the accounts on this device (the active one ticked), Add account, Sign out.
fn open_account_switcher(pos: Point<Pixels>, window: &mut Window, cx: &mut App) {
    let label = |a: &crate::api::auth::Account| match &a.handle {
        Some(h) if !h.is_empty() => format!("{}  ·  {}", a.name, h),
        _ => a.name.clone(),
    };
    let mut items = vec![MenuItem::new("arrow-left", t("Accounts"), move |window, cx| open_account_menu(pos, window, cx))];
    let mut first = true;
    if let Some(current) = crate::api::auth::account() {
        items.push(MenuItem::new("check", label(&current), |_, _| {}).divider(true));
        first = false;
    }
    for (i, other) in crate::api::auth::other_accounts().iter().enumerate() {
        let item = MenuItem::new("circle-user", label(other), move |_, cx| switch_account(i, cx));
        items.push(if first { item.divider(true) } else { item });
        first = false;
    }
    items.push(MenuItem::new("user-plus", t("Add account"), open_sign_in).divider(true));
    items.push(MenuItem::new("log-out", t("Sign out"), |_, cx| sign_out(cx)));
    open_menu(pos, items, window, cx);
}

fn switch_account(index: usize, cx: &mut App) {
    let Some(acc) = crate::api::auth::switch_to(index) else { return };
    toast(cx, tf!("Switched to {0}", acc.name));
    after_account_change(cx);
}

/// What signing in does, minus the sign-in: the page, history and the local
/// subscription list follow the newly active account.
fn after_account_change(cx: &mut App) {
    super::history::refresh_current(cx, false);
    if let Some(app) = cx.try_global::<AppHandle>().and_then(|h| h.0.upgrade()) {
        app.update(cx, |a, cx| {
            a.reload_page = true;
            cx.notify();
        });
    }
    cx.spawn(async move |cx| {
        let _ = blocking(crate::api::auth::sync_search_history).await;
        let res = blocking(crate::api::auth::sync_subscriptions).await;
        if res.is_ok() {
            let _ = blocking(|| crate::feed::refresh_channel_statuses(true)).await;
        }
        cx.update(|cx| {
            if res.is_ok() {
                store::kv_set("subs_synced_at", &crate::api::json::now().to_string());
                if let Some(app) = cx.try_global::<AppHandle>().and_then(|h| h.0.upgrade()) {
                    app.update(cx, |a, cx| {
                        a.reload_page = true;
                        cx.notify();
                    });
                }
            }
        });
    })
    .detach();
}

pub fn open_save_dialog(v: VideoItem, window: &mut Window, cx: &mut App) {
    if crate::incognito::active() {
        toast(cx, t("Turn off Incognito to save videos to playlists"));
        return;
    }
    open_dialog(Dialog::SaveToPlaylist(Box::new(v)), window, cx);
}

/// The signed-in account's Favorites playlist id, once its playlists have loaded.
pub fn account_favorites_id(cx: &App) -> Option<String> {
    let app = cx.try_global::<AppHandle>()?.0.upgrade()?;
    app.read(cx).yt_playlists.as_deref().and_then(account_favorites).map(|p| p.id.clone())
}

fn account_favorites(playlists: &[PlaylistItem]) -> Option<&PlaylistItem> {
    playlists.iter().find(|p| p.id.starts_with("FL")).or_else(|| {
        playlists.iter().find(|p| !p.id.is_empty() && !matches!(p.id.as_str(), "LL" | "WL") && p.title.trim().eq_ignore_ascii_case("Favorites"))
    })
}

struct FavoriteMembership {
    playlist: String,
    video: String,
    contains: Option<bool>,
    pending: bool,
    request: std::sync::Arc<()>,
}

#[cfg(test)]
mod favorite_playlist_tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn account_favorites_prefers_legacy_ids_and_excludes_built_in_lists() {
        let playlist = |id: &str, title: &str| PlaylistItem { id: id.into(), title: title.into(), ..Default::default() };
        let candidates = [playlist("LL", "Favorites"), playlist("PLcustom", "Favorites"), playlist("FLlegacy", "Избранное")];
        assert_eq!(account_favorites(&candidates).unwrap().id, "FLlegacy");
        assert_eq!(account_favorites(&candidates[..2]).unwrap().id, "PLcustom");
        assert!(account_favorites(&candidates[..1]).is_none());
    }
}

pub fn open_dialog(d: Dialog, window: &mut Window, cx: &mut App) {
    open_dialog_with_input(d, "", window, cx);
}

fn open_dialog_with_input(d: Dialog, initial: &str, window: &mut Window, cx: &mut App) {
    if let Some(app) = app_for_window(window, cx) {
        app.update(cx, |a, cx| {
            a.dialog_input.update(cx, |i, cx| i.set_value(initial.to_string(), window, cx));
            if let Dialog::TextPrompt { placeholder, .. } = &d {
                a.dialog_input.update(cx, |input, cx| input.set_placeholder(t(placeholder).to_string(), window, cx));
                let fh = a.dialog_input.read(cx).focus_handle(cx);
                window.focus(&fh, cx);
            }
            a.dialog = Some(d);
            cx.notify();
        });
    }
}

/// Opens the "Open YouTube link" dialog, automatically pre-filling any YouTube URL
/// currently on the clipboard so users can press Enter immediately.
pub fn open_link_dialog(window: &mut Window, cx: &mut App) {
    let initial = clipboard_youtube_link(cx);
    open_dialog_with_input(open_link_prompt(), &initial, window, cx);
}

fn clipboard_youtube_link(cx: &App) -> String {
    cx.read_from_clipboard()
        .and_then(|item| item.text())
        .map(|s| s.trim().to_string())
        .filter(|s| {
            route_from_link(s).is_some()
                || s.contains("youtube.com/")
                || s.contains("youtu.be/")
                || s.starts_with("streamtube:")
        })
        .unwrap_or_default()
}

fn open_link_prompt() -> Dialog {
    Dialog::TextPrompt {
        title: "Open YouTube link".into(),
        placeholder: "Paste a YouTube link or video ID…".into(),
        on_submit: Arc::new(|input, window, cx| {
            // Defer so `app.update` runs after the dialog's own `AppView` borrow ends
            // (avoids a re-entrant entity update panic on Enter / button click).
            window.defer(cx, move |window, cx| {
                if let Some(app) = app_for_window(window, cx) {
                    app.update(cx, |a, cx| a.open_youtube_link(input, window, cx));
                }
            });
        }),
    }
}

pub fn prompt_text(title: &str, placeholder: &str, window: &mut Window, cx: &mut App, f: impl Fn(String, &mut Window, &mut App) + 'static) {
    open_dialog(
        Dialog::TextPrompt { title: title.into(), placeholder: placeholder.into(), on_submit: Arc::new(f) },
        window,
        cx,
    );
}

pub fn confirm(title: &str, body: &str, confirm: &str, window: &mut Window, cx: &mut App, f: impl Fn(&mut Window, &mut App) + 'static) {
    open_dialog(
        Dialog::Confirm { title: title.into(), body: body.into(), confirm: confirm.into(), on_confirm: Arc::new(f) },
        window,
        cx,
    );
}

// ───────────────────────── AppView ─────────────────────────

/// A tab that isn't the one shown. The shown tab lives in AppView's own
/// route/page/history fields; switching swaps them with one of these.
#[derive(Clone)]
struct Tab {
    id: u64,
    route: Route,
    /// built the first time the tab is shown, so a video opened in the
    /// background doesn't start playing on its own
    page: Option<AnyView>,
    history: Vec<(Route, AnyView)>,
    forward: Vec<(Route, AnyView)>,
    /// the queue and position of the video this tab was playing when it was
    /// left, so coming back resumes it with its queue (one player is shared)
    playback: Option<(String, Vec<crate::api::types::VideoItem>, Option<usize>, f64)>,
    pinned: bool,
    incognito: bool,
    player: Option<Entity<Player>>,
    last_active: std::time::Instant,
}

impl Tab {
    fn new(id: u64, route: Route, pinned: bool) -> Self {
        Self {
            id, route, pinned,
            incognito: false,
            page: None,
            history: Vec::new(),
            forward: Vec::new(),
            playback: None,
            player: None,
            last_active: std::time::Instant::now(),
        }
    }

    fn new_incognito(id: u64, route: Route) -> Self {
        Self {
            incognito: true,
            ..Self::new(id, route, false)
        }
    }
}

/// At most this many tabs; more would only hold pages nobody looks at.
const MAX_TABS: usize = 12;
const MAX_BACKGROUND_PLAYERS: usize = 2;

#[cfg(all(test, windows))]
mod tab_playback_smoke {
    use super::*;
    use std::cell::RefCell;
    use std::rc::Rc;
    use std::time::Duration;

    async fn wait_for_playback(playback: &Entity<Player>, at: f64, cx: &mut AsyncApp) -> anyhow::Result<()> {
        for _ in 0..100 {
            let position = cx.update(|cx| playback.read(cx).time);
            if position > at { return Ok(()); }
            cx.background_executor().timer(Duration::from_millis(150)).await;
        }
        anyhow::bail!("The test video did not reach {at}s");
    }

    #[::core::prelude::v1::test]
    #[ignore = "starts native windows and plays public YouTube videos"]
    fn tabs_keep_playing_and_pip_stays_with_its_tab() {
        assert!(std::env::var_os("STREAMTUBE_DATA_DIR").is_some(), "use a dedicated test profile");
        crate::store::init();
        crate::store::update_settings(|s| {
            s.independent_tab_playback = true;
            s.start_page = "history".into();
            s.volume = 0.;
            s.sponsorblock = false;
            s.default_quality = 360;
        });
        let result = Rc::new(RefCell::new(Err(anyhow::anyhow!("test did not finish"))));
        let finished = result.clone();
        gpui_kit::application().with_assets(crate::assets::Assets).run(move |cx| {
            gpui_kit::init(cx);
            crate::ui::apply_theme(None, cx);
            crate::player::preview::init(cx);
            crate::player::controller::init(cx);
            let (window, app) = gpui_kit::open_window(WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::new(point(px(-10000.), px(-10000.)), size(px(720.), px(480.))))),
                show: true, focus: false, ..Default::default()
            }, cx, |window, cx| cx.new(|cx| AppView::new(window, cx))).unwrap();
            let watch = |id: &str| Route::Watch { id: id.to_owned(), playlist: None, start: Some(0.) };
            window.update(cx, |_, w, cx| app.update(cx, |app, cx| app.go(watch("dQw4w9WgXcQ"), w, cx))).unwrap();
            let first = player(cx);
            cx.spawn(async move |cx| {
                let result = async {
                    wait_for_playback(&first, 0.5, cx).await?;
                    let (first_time, second) = cx.update(|cx| {
                        let first_time = first.read(cx).time;
                        window.update(cx, |_, w, cx| app.update(cx, |app, cx| app.new_tab(watch("9bZkp7q19f0"), true, w, cx))).unwrap();
                        (first_time, player(cx))
                    });
                    wait_for_playback(&second, 0.5, cx).await?;
                    wait_for_playback(&first, first_time + 0.5, cx).await?;
                    cx.update(|cx| {
                        anyhow::ensure!(first != second, "tabs reused one player");
                        anyhow::ensure!(first.read(cx).mpv().and_then(|p| p.get_string("vid")).as_deref() == Some("no"), "background player still decodes video");
                        window.update(cx, |_, w, cx| app.update(cx, |app, cx| app.switch_tab(0, w, cx)))?;
                        crate::ui::pip::open(cx);
                        window.update(cx, |_, w, cx| app.update(cx, |app, cx| app.switch_tab(1, w, cx)))?;
                        anyhow::ensure!(crate::ui::pip::owner(cx).as_ref() == Some(&first), "PiP switched to the active tab");
                        window.update(cx, |_, w, cx| app.update(cx, |app, cx| {
                            app.new_tab(watch("dQw4w9WgXcQ"), true, w, cx);
                            app.new_tab(watch("9bZkp7q19f0"), true, w, cx);
                        }))?;
                        let engines = crate::player::controller::tab_players(cx).iter().filter(|p| p.read(cx).has_engine()).count();
                        anyhow::ensure!(engines == 3, "expected three live players, got {engines}");
                        anyhow::ensure!(!second.read(cx).has_engine(), "old background player was not released");
                        anyhow::Result::<()>::Ok(())
                    })?;
                    Ok(())
                }.await;
                cx.update(|cx| { *finished.borrow_mut() = result; cx.quit(); });
            }).detach();
        });
        result.borrow_mut().as_mut().unwrap();
    }
}

#[cfg(all(test, windows))]
mod watch_page_live {
    use super::*;
    use std::cell::RefCell;
    use std::rc::Rc;
    use std::time::Duration;

    /// Opens the app off screen with a test profile, runs `body`, and returns its result.
    pub(super) fn run_app(size: Size<Pixels>, setup: impl FnOnce(&mut store::Settings), body: impl AsyncFnOnce(AnyWindowHandle, Entity<AppView>, &mut AsyncApp) -> anyhow::Result<()> + 'static) {
        assert!(std::env::var_os("STREAMTUBE_DATA_DIR").is_some(), "use a dedicated test profile");
        crate::store::init();
        crate::store::update_settings(|s| {
            s.volume = 0.;
            s.sponsorblock = false;
            s.default_quality = 360;
            setup(s);
        });
        let result = Rc::new(RefCell::new(Err(anyhow::anyhow!("test did not finish"))));
        let finished = result.clone();
        gpui_kit::application().with_assets(crate::assets::Assets).run(move |cx| {
            gpui_kit::init(cx);
            crate::ui::apply_theme(None, cx);
            crate::player::preview::init(cx);
            crate::player::controller::init(cx);
            let (window, app) = gpui_kit::open_window(WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::new(point(px(-10000.), px(-10000.)), size))),
                show: true, focus: false, ..Default::default()
            }, cx, |window, cx| cx.new(|cx| AppView::new(window, cx))).unwrap();
            cx.spawn(async move |cx| {
                let r = body(window, app, cx).await;
                cx.update(|cx| { *finished.borrow_mut() = r; cx.quit(); });
            }).detach();
        });
        result.borrow_mut().as_mut().unwrap();
    }

    /// #586: a window minimized long enough to stop decoding keeps its last picture,
    /// and video comes back when it is restored.
    #[::core::prelude::v1::test]
    #[ignore = "starts a native window and plays a public YouTube video"]
    fn a_restored_window_shows_its_last_picture_while_video_resumes() {
        run_app(size(px(1280.), px(800.)), |s| s.background_play = true, async move |window, app, cx| {
            window.update(cx, |_, w, cx| app.update(cx, |app, cx| app.go(Route::Watch { id: "dQw4w9WgXcQ".into(), playlist: None, start: Some(5.) }, w, cx)))?;
            let p = cx.update(|cx| player(cx));
            let mut frames = false;
            for _ in 0..150 {
                cx.background_executor().timer(Duration::from_millis(150)).await;
                if cx.update(|cx| p.read(cx).has_frame() && p.read(cx).time > 6.) { frames = true; break; }
            }
            anyhow::ensure!(frames, "no picture before minimizing");
            cx.update(|cx| p.update(cx, |p, cx| p.hide_window_now(true, cx)));
            cx.background_executor().timer(Duration::from_millis(1500)).await;
            let (vid, kept, t0) = cx.update(|cx| (p.read(cx).mpv().and_then(|m| m.get_string("vid")), p.read(cx).has_frame(), p.read(cx).time));
            anyhow::ensure!(vid.as_deref() == Some("no"), "video decoding did not stop while hidden: vid={vid:?}");
            anyhow::ensure!(kept, "the last picture was dropped while hidden");
            let before = cx.update(|cx| p.read(cx).mpv().map(|m| m.presented_frames()).unwrap_or(0));
            cx.update(|cx| p.update(cx, |p, cx| p.hide_window_now(false, cx)));
            anyhow::ensure!(cx.update(|cx| p.read(cx).has_frame()), "no picture to show right after restoring");
            for _ in 0..100 {
                cx.background_executor().timer(Duration::from_millis(100)).await;
                let (now, time) = cx.update(|cx| (p.read(cx).mpv().map(|m| m.presented_frames()).unwrap_or(0), p.read(cx).time));
                if now > before + 5 && time > t0 {
                    eprintln!("video back after restore: {} new frames", now - before);
                    return Ok(());
                }
            }
            anyhow::bail!("video did not come back after restoring")
        });
    }

    fn expand_from_another_tab(independent: bool) {
        run_app(size(px(1280.), px(800.)), move |s| s.independent_tab_playback = independent, async move |window, app, cx| {
            let watch = Route::Watch { id: "dQw4w9WgXcQ".into(), playlist: None, start: Some(5.) };
            window.update(cx, |_, w, cx| app.update(cx, |app, cx| app.go(watch.clone(), w, cx)))?;
            let p = cx.update(|cx| player(cx));
            for _ in 0..100 {
                cx.background_executor().timer(Duration::from_millis(150)).await;
                if cx.update(|cx| p.read(cx).time > 5.5) { break; }
            }
            window.update(cx, |_, w, cx| app.update(cx, |app, cx| app.new_tab(Route::Home, true, w, cx)))?;
            cx.background_executor().timer(Duration::from_millis(500)).await;
            // the mini player's expand
            window.update(cx, |_, w, cx| super::return_to_player_tab(watch.clone(), &p, w, cx))?;
            cx.background_executor().timer(Duration::from_millis(300)).await;
            cx.update(|cx| {
                let a = app.read(cx);
                anyhow::ensure!(a.tabs.len() == 2, "expected two tabs, got {}", a.tabs.len());
                anyhow::ensure!(a.active_tab == 0, "did not go back to the video's tab (active {})", a.active_tab);
                anyhow::ensure!(matches!(&a.route, Route::Watch { id, .. } if id == "dQw4w9WgXcQ"), "the video's tab shows {:?}", a.route);
                anyhow::ensure!(a.tabs[1].route == Route::Home, "the other tab was overwritten with {:?}", a.tabs[1].route);
                Ok(())
            })
        });
    }

    /// #584: expanding the mini player goes back to the tab that plays it.
    #[::core::prelude::v1::test]
    #[ignore = "starts a native window and plays a public YouTube video"]
    fn expanding_the_mini_player_returns_to_its_tab() {
        expand_from_another_tab(false);
    }

    #[::core::prelude::v1::test]
    #[ignore = "starts a native window and plays a public YouTube video"]
    fn expanding_the_mini_player_returns_to_its_tab_with_independent_playback() {
        expand_from_another_tab(true);
    }

    fn history_count() -> i64 {
        store::db().lock().query_row("SELECT COUNT(*) FROM history", [], |r| r.get(0)).unwrap_or(-1)
    }

    /// #503: confirming "Clear all watch history" (its action refreshes every page)
    /// clears it without closing the app.
    #[::core::prelude::v1::test]
    #[ignore = "starts a native window"]
    fn clearing_the_watch_history_from_its_dialog_keeps_the_app_running() {
        run_app(size(px(1280.), px(800.)), |_| {}, async move |window, app, cx| {
            store::history_add(&crate::api::types::VideoItem { id: "dQw4w9WgXcQ".into(), title: "test".into(), ..Default::default() });
            anyhow::ensure!(history_count() > 0, "could not add a history entry");
            window.update(cx, |_, w, cx| app.update(cx, |app, cx| app.go(Route::History, w, cx)))?;
            cx.background_executor().timer(Duration::from_millis(300)).await;
            window.update(cx, |_, w, cx| {
                super::confirm("Clear watch history?", "", "Clear", w, cx, |_, cx| {
                    store::history_clear();
                    super::refresh_all_pages(cx);
                })
            })?;
            // the button, inside the app view's update, as a click runs it
            window.update(cx, |_, w, cx| app.update(cx, |app, cx| app.confirm_dialog(w, cx)))?;
            cx.background_executor().timer(Duration::from_millis(300)).await;
            anyhow::ensure!(history_count() == 0, "the watch history is still there");
            Ok(())
        });
    }

    #[cfg(windows)]
    fn hwnd_state(window: &Window) -> Option<(bool, bool)> {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        #[link(name = "user32")]
        unsafe extern "system" {
            fn IsWindowVisible(hwnd: isize) -> i32;
            fn IsIconic(hwnd: isize) -> i32;
        }
        let RawWindowHandle::Win32(h) = HasWindowHandle::window_handle(window).ok()?.as_raw() else { return None };
        let hwnd = h.hwnd.get();
        Some(unsafe { (IsWindowVisible(hwnd) != 0, IsIconic(hwnd) != 0) })
    }

    /// #308: the picture-in-picture window stays on screen when the main window is
    /// minimized (as automatic picture-in-picture expects).
    #[::core::prelude::v1::test]
    #[ignore = "starts native windows and plays a public YouTube video"]
    fn picture_in_picture_stays_when_the_main_window_is_minimized() {
        run_app(size(px(1280.), px(800.)), |s| { s.background_play = true; s.auto_pip = false; }, async move |window, app, cx| {
            window.update(cx, |_, w, cx| app.update(cx, |app, cx| app.go(Route::Watch { id: "dQw4w9WgXcQ".into(), playlist: None, start: Some(5.) }, w, cx)))?;
            let p = cx.update(|cx| player(cx));
            for _ in 0..100 {
                cx.background_executor().timer(Duration::from_millis(150)).await;
                if cx.update(|cx| p.read(cx).time > 5.5) { break; }
            }
            cx.update(crate::ui::pip::open);
            cx.background_executor().timer(Duration::from_millis(800)).await;
            let pip = cx.update(|cx| crate::ui::pip::handle(cx)).ok_or_else(|| anyhow::anyhow!("no picture-in-picture window"))?;
            window.update(cx, |_, w, _| w.minimize_window())?;
            cx.background_executor().timer(Duration::from_millis(1200)).await;
            let main = window.update(cx, |_, w, _| hwnd_state(w))?;
            let state = pip.update(cx, |_, w, _| hwnd_state(w))?;
            eprintln!("main (visible, minimized) {main:?}, picture-in-picture {state:?}");
            anyhow::ensure!(main.is_some_and(|m| m.1), "the main window did not minimize");
            anyhow::ensure!(state == Some((true, false)), "picture-in-picture went away with the main window: {state:?}");
            Ok(())
        });
    }

    /// #574: a very long query stays inside the search box: the window's buttons
    /// keep their place at the right edge.
    #[::core::prelude::v1::test]
    #[ignore = "starts a native window"]
    fn a_long_search_query_stays_inside_the_search_box() {
        run_app(size(px(1100.), px(700.)), |_| {}, async move |window, app, cx| {
            cx.background_executor().timer(Duration::from_millis(500)).await;
            let close_right = |cx: &mut AsyncApp| -> anyhow::Result<(Pixels, Pixels)> {
                window.update(cx, |_, w, _| w.refresh())?;
                let viewport = window.update(cx, |_, w, _| w.viewport_size())?;
                let wid = window.window_id();
                let close = CONTROL_RECTS.with(|r| {
                    let r = r.borrow();
                    let Some((a, b)) = r.get(&wid) else { return px(0.) };
                    a.iter().chain(b.iter()).filter(|(a, _)| *a == WindowControlArea::Close).map(|(_, b)| b.right()).fold(px(0.), |a, b| a.max(b))
                });
                Ok((close, viewport.width))
            };
            let (before, width) = close_right(cx)?;
            let long = "a very long search query that keeps going ".repeat(12);
            window.update(cx, |_, w, cx| app.update(cx, |a, cx| a.search.update(cx, |s, cx| s.set_value(long.clone(), w, cx))))?;
            cx.background_executor().timer(Duration::from_millis(400)).await;
            let (after, _) = close_right(cx)?;
            eprintln!("close button right edge: {before:?} -> {after:?} (window {width:?})");
            anyhow::ensure!(before > px(0.), "no close button found");
            anyhow::ensure!(after <= width + px(1.) && (after - before).abs() < px(1.), "the long query pushed the window buttons from {before:?} to {after:?}");
            Ok(())
        });
    }

    /// #310: at 2x the sound keeps playing (audio track on, not muted, its clock moving).
    #[::core::prelude::v1::test]
    #[ignore = "starts a native window and plays a public YouTube video"]
    fn sound_keeps_playing_at_double_speed() {
        run_app(size(px(1280.), px(800.)), |s| s.volume = 40., async move |window, app, cx| {
            window.update(cx, |_, w, cx| app.update(cx, |app, cx| app.go(Route::Watch { id: "dQw4w9WgXcQ".into(), playlist: None, start: Some(20.) }, w, cx)))?;
            let p = cx.update(|cx| player(cx));
            for _ in 0..100 {
                cx.background_executor().timer(Duration::from_millis(150)).await;
                if cx.update(|cx| p.read(cx).time > 20.5) { break; }
            }
            cx.update(|cx| p.update(cx, |p, _| p.set_speed(2.0)));
            let audio = |cx: &mut AsyncApp| cx.update(|cx| p.read(cx).mpv().map(|m| (m.get_string("aid"), m.get_string("mute"), m.get_f64("audio-pts"), m.get_f64("speed"), m.get_string("current-ao"))));
            cx.background_executor().timer(Duration::from_millis(1500)).await;
            let a = audio(cx).ok_or_else(|| anyhow::anyhow!("no player"))?;
            cx.background_executor().timer(Duration::from_millis(2000)).await;
            let b = audio(cx).ok_or_else(|| anyhow::anyhow!("no player"))?;
            eprintln!("at 2x: {a:?} -> {b:?}");
            anyhow::ensure!(b.3 == Some(2.0), "speed is {:?}", b.3);
            anyhow::ensure!(b.0.as_deref().is_some_and(|aid| aid != "no"), "the audio track was turned off: {:?}", b.0);
            anyhow::ensure!(b.1.as_deref() == Some("no"), "muted at 2x");
            let moved = b.2.zip(a.2).map(|(b, a)| b - a).unwrap_or(0.);
            anyhow::ensure!(moved > 3.0, "the audio clock moved {moved:.2}s in 2s at 2x");
            Ok(())
        });
    }

    /// #505: in one column the comments fold into a card, so scrolling down loads
    /// more of Up Next instead of more comments.
    #[::core::prelude::v1::test]
    #[ignore = "starts a native window and opens a public YouTube video"]
    fn a_narrow_watch_page_keeps_up_next_above_the_comments() {
        run_app(size(px(760.), px(800.)), |_| {}, async move |window, app, cx| {
            // the profile may restore a bigger window: make it one column
            window.update(cx, |_, w, _| w.resize(size(px(760.), px(800.))))?;
            cx.background_executor().timer(Duration::from_millis(400)).await;
            window.update(cx, |_, w, cx| app.update(cx, |app, cx| app.go(Route::Watch { id: "dQw4w9WgXcQ".into(), playlist: None, start: None }, w, cx)))?;
            let page = |cx: &mut AsyncApp| cx.update(|cx| app.read(cx).page.clone().downcast::<crate::ui::pages::watch::WatchPage>().ok());
            let mut first = None;
            for _ in 0..150 {
                cx.background_executor().timer(Duration::from_millis(150)).await;
                let Some(pg) = page(cx) else { continue };
                let st = cx.update(|cx| pg.read(cx).narrow_state());
                if st.2 > 0 && st.3 > 0 { first = Some(st); break; }
            }
            let (narrow, open, comments, related) = first.ok_or_else(|| anyhow::anyhow!("comments and Up Next did not load"))?;
            let viewport = window.update(cx, |_, w, _| w.viewport_size())?;
            anyhow::ensure!(narrow && !open, "expected folded comments in one column, got narrow={narrow} open={open} (window {viewport:?})");
            let pg = page(cx).unwrap();
            for _ in 0..6 {
                cx.update(|cx| pg.read(cx).scroll_to_bottom());
                window.update(cx, |_, w, _| w.refresh())?;
                cx.background_executor().timer(Duration::from_millis(1200)).await;
            }
            let (_, _, comments_after, related_after) = cx.update(|cx| pg.read(cx).narrow_state());
            eprintln!("comments {comments} -> {comments_after}, Up Next {related} -> {related_after}");
            anyhow::ensure!(comments_after == comments, "folded comments kept loading ({comments} -> {comments_after})");
            anyhow::ensure!(related_after > related, "scrolling down did not load more of Up Next ({related} -> {related_after})");
            Ok(())
        });
    }

    /// #529: in the normal (not theater) layout the live chat is as tall as the
    /// player, so its list scrolls and its input stays on screen.
    #[::core::prelude::v1::test]
    #[ignore = "starts a native window and opens a public YouTube live stream"]
    fn live_chat_fits_beside_the_player_and_scrolls() {
        let id = std::env::var("STREAMTUBE_TEST_LIVE").unwrap_or_else(|_| "jfKfPfyJRdk".into());
        run_app(size(px(1400.), px(900.)), |s| s.theater_mode = false, async move |window, app, cx| {
            window.update(cx, |_, w, cx| app.update(cx, |app, cx| app.go(Route::Watch { id: id.clone(), playlist: None, start: None }, w, cx)))?;
            for _ in 0..200 {
                cx.background_executor().timer(Duration::from_millis(150)).await;
                let layout = cx.update(|cx| {
                    let page = app.read(cx).page.clone().downcast::<crate::ui::pages::watch::WatchPage>().ok()?;
                    page.read(cx).chat_layout()
                });
                let Some((bounds, max, n, _offset)) = layout else { continue };
                // wait for a scrollable amount of messages and a laid-out frame
                if n < 25 || bounds.size.height <= px(0.) {
                    eprintln!("waiting: {n} messages, list {:?}, can scroll {:?}", bounds.size, max);
                    continue;
                }
                let viewport = cx.update(|cx| window.update(cx, |_, w, _| w.viewport_size()))?;
                let max = size(max.x, max.y);
                eprintln!("chat list {:?}, can scroll {:?}, window {:?}", bounds, max, viewport);
                anyhow::ensure!(bounds.size.height < viewport.height, "the chat list is taller than the window: {:?}", bounds.size.height);
                anyhow::ensure!(max.height > px(0.), "the chat list does not scroll ({n} messages)");
                // like youtube.com: it opens on the newest messages, at the bottom
                cx.background_executor().timer(Duration::from_millis(600)).await;
                let offset = cx.update(|cx| app.read(cx).page.clone().downcast::<crate::ui::pages::watch::WatchPage>().ok().and_then(|p| p.read(cx).chat_layout()).map(|l| (l.1.y, l.3)));
                eprintln!("scroll position {offset:?} (first read {offset_first:?})", offset_first = offset);
                let (max_y, y) = offset.ok_or_else(|| anyhow::anyhow!("chat went away"))?;
                anyhow::ensure!((-y - max_y).abs() < px(40.), "the chat is not at its newest messages: at {:?} of {:?}", -y, max_y);
                return Ok(());
            }
            anyhow::bail!("the live chat did not load")
        });
    }
}

#[derive(Clone)]
struct SidebarData {
    key: (u64, u64),
    /// the protected lists only (Watch later, Favorites)
    playlists: Vec<store::LocalPlaylist>,
    subs: Vec<store::Subscription>,
    statuses: std::collections::HashMap<String, crate::feed::ChannelStatus>,
}

// GPUI copies a cached view's hitboxes into frames that reuse it, but not its
// window-control regions. While a video plays only the player redraws and the
// cached `AppView` is reused, so the top bar's drag gaps and caption buttons
// dropped out of the frame: the window couldn't be moved until something
// redrew the page (#286). The top bar records where its regions are, and
// `Shell`, which renders every frame, adds them again over it.
type ControlRectEntry = (Vec<(WindowControlArea, Bounds<Pixels>)>, Vec<(WindowControlArea, Bounds<Pixels>)>);
type ControlRectsMap = std::collections::HashMap<WindowId, ControlRectEntry>;

thread_local! {
    static CONTROL_RECTS: std::cell::RefCell<ControlRectsMap> = std::cell::RefCell::new(std::collections::HashMap::new());
}

/// Fills its parent and records it as a window-control region for `Shell`.
fn control_rect(area: WindowControlArea) -> impl IntoElement {
    canvas(
        move |bounds, window, _| {
            let wid = window.window_handle().window_id();
            let moved = CONTROL_RECTS.with(|r| {
                let mut map = r.borrow_mut();
                let entry = map.entry(wid).or_default();
                entry.0.push((area, bounds));
                // `Shell` drew last frame's regions: draw again when they moved
                let i = entry.0.len() - 1;
                entry.1.get(i) != Some(&(area, bounds))
            });
            if moved {
                window.refresh();
            }
        },
        |_, _, _, _| {},
    )
    .absolute()
    .size_full()
}

fn control_overlays(window: &Window) -> Vec<AnyElement> {
    if !cfg!(windows) {
        return Vec::new();
    }
    let wid = window.window_handle().window_id();
    CONTROL_RECTS.with(|r| {
        let mut map = r.borrow_mut();
        let Some(entry) = map.get_mut(&wid) else {
            return Vec::new();
        };
        entry.1 = entry.0.clone();
        entry
            .1
            .iter()
            .enumerate()
            .map(|(i, (area, b))| {
                div()
                    .id(("win-area", i))
                    .absolute()
                    .left(b.origin.x)
                    .top(b.origin.y)
                    .w(b.size.width)
                    .h(b.size.height)
                    .window_control_area(*area)
                    .into_any_element()
            })
            .collect()
    })
}

struct SelectionTranslatePopup {
    source: String,
    source_name: String,
    target_name: String,
    loading: bool,
    translated: Option<String>,
    error: Option<String>,
    serial: u64,
}

/// Translates highlighted/selected text and displays the result in a floating
/// popup at the top-right corner of the active window.
pub fn translate_selection(text: String, window: &mut Window, cx: &mut App) {
    let trimmed = text.trim().to_string();
    if trimmed.is_empty() {
        return;
    }
    if let Some(app) = app_for_window(window, cx) {
        app.update(cx, |a, cx| a.start_selection_translate(trimmed, cx));
    }
}

/// The window's root. GPUI renders the root view on every frame it draws, and a
/// view that notifies dirties all views above it, so the players live here, beside
/// the (cached) `AppView` instead of inside it: a video frame re-renders this thin
/// view and the player, while the page, sidebar and top bar are reused as drawn.
pub struct Shell {
    app: Entity<AppView>,
}

impl Shell {
    pub fn new(app: Entity<AppView>) -> Self {
        Self { app }
    }
}

impl Render for Shell {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        crate::display::mark_drawn();
        let rem = ui_rem_size();
        if (f32::from(window.rem_size()) - f32::from(rem)).abs() > 0.01 {
            window.set_rem_size(rem);
        }
        let wid = window.window_handle().window_id();
        if window.is_window_active() {
            touch_window_z_order(wid, cx);
        }
        let a = self.app.read(cx);
        let music = super::music::state(cx);
        // music mode's "Now playing" shows the cover art unless the video is asked
        // for (fullscreen always shows the video)
        let scroll_mini = a.watch_scroll_mini_active(cx);
        let has_slot = match a.route {
            Route::Watch { .. } => (!music.on || music.video || cx.global::<UiState>().fullscreen) && !scroll_mini,
            Route::Shorts(_) => true,
            _ => false,
        };
        let clip = cx.global::<crate::ui::slot::PageClip>().for_window(window);
        let main = has_slot.then(|| crate::ui::pip::main_surface(&a.main_view, window, cx).clip(clip.clone()));
        // only over a thumbnail drawn on this page (the slot is cleared when a
        // preview stops or moves to another video)
        let preview = (crate::player::preview::showing(cx).is_some() && cx.global::<crate::player::preview::PreviewSlot>().0.get().is_some()).then(|| {
            let slot = cx.global::<crate::player::preview::PreviewSlot>().0.clone();
            crate::ui::slot::SlotFollower::with_slot(slot, AnyView::from(a.preview_view.clone())).clip(clip.clone())
        });
        // the same conditions as `AppView::render_mini_player` (fullscreen is a watch page)
        // in music mode the bar along the bottom takes the mini player's place
        let mini_player = a.current_player(cx);
        let mini = (!has_slot && !music.on && AppView::mini_video(mini_player.read(cx)).is_some()).then(|| {
            let slot = cx.global::<crate::ui::slot::MiniSlot>().for_window(window);
            crate::ui::slot::SlotFollower::with_slot(slot, a.mini_view.clone())
        });
        let app_for_drag = self.app.clone();
        let drag_overlay = has_tab_drag_for(wid).then(|| {
            let drag = ACTIVE_TAB_DRAG.lock().clone();
            let app_move = app_for_drag.clone();
            let app_up = app_for_drag.clone();
            let app_up_out = app_for_drag.clone();
            let p = pal(cx);
            let incog_color: Hsla = rgb(0xa855f7).into();
            let is_active = drag.as_ref().is_some_and(|d| d.active);
            let ghost = drag.filter(|d| d.active).map(|d| {
                let is_detach = matches!(d.intent, TabDragIntent::Detach);
                let is_merge = matches!(d.intent, TabDragIntent::Merge { .. });
                let border_col = if d.incognito {
                    incog_color
                } else if is_merge {
                    rgb(0x22c55e).into()
                } else {
                    p.accent
                };
                div()
                    .absolute()
                    .left((d.current_pos.x - px(90.)).max(px(4.)))
                    .top((d.current_pos.y - px(16.)).max(px(4.)))
                    .flex()
                    .items_center()
                    .gap_2()
                    .h(px(34.))
                    .max_w(px(280.))
                    .px_3()
                    .rounded_lg()
                    .bg(p.surface2)
                    .border_1()
                    .border_color(border_col)
                    .shadow_xl()
                    .child(
                        icon(if d.incognito { "incognito" } else { d.icon_name })
                            .size_4()
                            .text_color(if d.incognito { incog_color } else { p.accent }),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_sm()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(p.text)
                            .child(d.label),
                    )
                    .when(is_detach, |el| {
                        el.child(
                            div()
                                .flex()
                                .flex_none()
                                .items_center()
                                .gap_1()
                                .px_1p5()
                                .py_0p5()
                                .rounded_md()
                                .bg(p.accent.opacity(0.18))
                                .text_xs()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(p.accent)
                                .child(icon("app-window").size_3().text_color(p.accent))
                                .child(t("New window")),
                        )
                    })
                    .when(is_merge, |el| {
                        let green: Hsla = rgb(0x22c55e).into();
                        el.child(
                            div()
                                .flex()
                                .flex_none()
                                .items_center()
                                .gap_1()
                                .px_1p5()
                                .py_0p5()
                                .rounded_md()
                                .bg(green.opacity(0.18))
                                .text_xs()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(green)
                                .child(icon("plus").size_3().text_color(green)),
                        )
                    })
            });
            div()
                .id("tab-drag-overlay")
                .absolute()
                .inset_0()
                .occlude()
                .when(is_active, |d| d.cursor(CursorStyle::ClosedHand))
                .on_mouse_move(move |ev: &MouseMoveEvent, window, cx| {
                    app_move.update(cx, |a, cx| a.update_tab_drag(ev.position, ev.pressed_button, window, cx));
                })
                .on_mouse_up(MouseButton::Left, move |ev: &MouseUpEvent, window, cx| {
                    app_up.update(cx, |a, cx| a.finish_tab_drag(ev.position, window, cx));
                })
                .on_mouse_up_out(MouseButton::Left, move |ev: &MouseUpEvent, window, cx| {
                    app_up_out.update(cx, |a, cx| a.finish_tab_drag(ev.position, window, cx));
                })
                .children(ghost)
        });
        let app_root_move = self.app.clone();
        let app_root_up = self.app.clone();
        let app_root_up_out = self.app.clone();
        div()
            .image_cache(a.images.clone())
            .size_full()
            .relative()
            .on_mouse_move(move |ev: &MouseMoveEvent, window, cx| {
                let pending = {
                    let mut guard = PENDING_CROSS_WINDOW_DROP.lock();
                    if guard.as_ref().is_some_and(|p| p.source_window != wid && p.created_at.elapsed() < std::time::Duration::from_millis(250)) {
                        guard.take()
                    } else {
                        None
                    }
                };
                if let Some(p) = pending {
                    app_root_move.update(cx, |dst, cx| dst.claim_pending_drop(p, ev.position, window, cx));
                }
            })
            .on_mouse_up(MouseButton::Left, move |ev: &MouseUpEvent, window, cx| {
                if has_tab_drag_for(wid) {
                    app_root_up.update(cx, |a, cx| a.finish_tab_drag(ev.position, window, cx));
                }
            })
            .on_mouse_up_out(MouseButton::Left, move |ev: &MouseUpEvent, window, cx| {
                if has_tab_drag_for(wid) {
                    app_root_up_out.update(cx, |a, cx| a.finish_tab_drag(ev.position, window, cx));
                }
            })
            .child(AnyView::from(self.app.clone()).cached(StyleRefinement::default().size_full()))
            .children(control_overlays(window))
            .children(main)
            .children(preview)
            .children(mini)
            .children(drag_overlay)
    }
}

pub struct AppView {
    window_id: WindowId,
    /// This window's own default player (primary window uses the global player;
    /// secondary windows get their own independent Player so multiple windows can run side by side).
    window_player: Entity<Player>,
    /// every tab in order; the entry at `active_tab` is a placeholder for the
    /// tab shown through the fields below
    tabs: Vec<Tab>,
    active_tab: usize,
    next_tab_id: u64,
    /// Number of consecutive background tabs opened from the current page/tab,
    /// so each new background tab lines up in open order after `active_tab`.
    bg_tab_run: usize,
    independent_tab_playback: bool,
    pub route: Route,
    /// space is down: released quickly it toggles pause, held it plays at 2x
    space_down: bool,
    page: AnyView,
    pub history: Vec<(Route, AnyView)>,
    forward: Vec<(Route, AnyView)>,
    search: Entity<InputState>,
    suggestions: Vec<String>,
    history_suggestions: Vec<String>,
    show_suggestions: bool,
    /// Expanded search bar overlay when the window is narrow (compact search mode).
    search_overlay_open: bool,
    suggestion_serial: u64,
    sel_suggestion: Option<usize>,
    ignore_search_change: bool,
    /// To notify the changed text is because of "up/down" key, not user input
    mini_view: Entity<PlayerView>,
    /// The player bar in music mode
    music_bar: Entity<super::music::MusicBar>,
    /// Mini player placement: distance from the window's right and bottom edges, and width
    mini_geom: (f32, f32, f32),
    /// Whether the mini player was visible on the previous render; used to reset
    /// its position to the bottom-right corner every time it appears.
    mini_visible: bool,
    /// Generation bumped each time the mini player appears so its entrance replays cleanly.
    mini_anim_gen: u64,
    /// Watch-page entity for which `watch_scrolled_out` / `watch_mini_dismissed` apply.
    watch_mini_page: Option<EntityId>,
    /// True while the active watch page's video player is scrolled fully out of view.
    watch_scrolled_out: bool,
    /// True after the user closes the scroll mini player with X; cleared once the video
    /// comes back into view.
    watch_mini_dismissed: bool,
    mini_drag: Option<MiniDrag>,
    /// the last press on the mini player's title moved it (so its click doesn't open the video)
    mini_dragged: bool,
    /// the user asked for the mini player explicitly; automatic navigation must
    /// not stop that video while the setting would otherwise do so
    explicit_miniplayer: bool,
    main_view: Entity<PlayerView>,
    player_observer: Subscription,
    preview_view: Entity<crate::player::preview::PreviewView>,
    /// bounded cache for every thumbnail and avatar in this window
    images: Entity<crate::ui::image_cache::LruImageCache>,
    /// sidebar lists read from the database, refreshed when `store::generation` moves
    sidebar_cache: Option<SidebarData>,
    last_bounds_save: std::time::Instant,
    /// Tracks whether this window is currently reported visible by the OS/compositor.
    window_visible: bool,
    /// True while this window has actively auto-paused its owned players (edge-triggered
    /// so manual user Play/Pause via media keys is never fought by the occlusion watcher).
    auto_pause_active: bool,
    /// Lightweight periodic watcher active only while this window is unfocused and
    /// `pause_when_unfocused` is enabled, to detect other windows covering/uncovering it.
    occlusion_watch: Option<Task<()>>,
    dialog: Option<Dialog>,
    /// the signed-in account's playlists for the Save dialog (None while loading)
    yt_playlists: Option<Vec<PlaylistItem>>,
    yt_playlist_session: Option<std::sync::Arc<()>>,
    favorite_membership: Option<FavoriteMembership>,
    /// the video whose YouTube playlists were checked for it in the Save dialog
    yt_membership_for: Option<String>,
    /// account playlists a video was saved to or removed from in the Save dialog,
    /// by (playlist, video): (saved, request pending)
    yt_saved: std::collections::HashMap<(String, String), (bool, bool)>,
    dialog_input: Entity<InputState>,
    focus: FocusHandle,
    pending_watch_sync: Option<String>,
    login: LoginFlow,
    web_login: WebLoginFlow,
    reload_page: bool,
    rebuild_page: bool,
    /// slide-over sidebar on the watch page
    drawer_open: bool,
    /// true while the drawer's closing slide-out animation is still running
    drawer_closing: bool,
    /// incremented on each drawer open/close so GPUI starts a fresh animation
    drawer_anim_gen: u64,
    /// starting progress (0..=1) of the active drawer animation
    drawer_anim_from: f32,
    /// current visual progress (0..=1) of the drawer for seamless mid-flight reversal
    drawer_progress: std::rc::Rc<std::cell::Cell<f32>>,
    /// current visual width of the persistent sidebar
    sidebar_width: std::rc::Rc<std::cell::Cell<f32>>,
    sidebar_anim_from: f32,
    sidebar_anim_to: f32,
    sidebar_anim_gen: u64,
    sidebar_animating: bool,
    /// sidebar subscriptions list: all channels instead of the first few
    subs_expanded: bool,
    /// downloads dropdown under the topbar button
    dl_panel: bool,
    translate_popup: Option<SelectionTranslatePopup>,
    translate_serial: u64,
    _subs: Vec<Subscription>,
    had_mini_video: bool,
}

impl AppView {
    /// Leaves the watch page for the page before it, the video playing on in the
    /// mini player. Earlier watch pages (videos picked from "Up next") are
    /// skipped: going back to one would load that video instead (#321).
    fn leave_to_mini_player(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.explicit_miniplayer = true;
        while matches!(self.history.last(), Some((Route::Watch { .. } | Route::Shorts(_), _))) {
            self.history.pop();
        }
        if self.history.is_empty() {
            self.go_inner(Route::Home, true, window, cx);
        } else {
            self.back_inner(true, window, cx);
        }
    }

    /// A video page on screen ends the explicit mini-player session: leaving that
    /// page again follows the setting again.
    fn note_video_page(&mut self) {
        if matches!(self.route, Route::Watch { .. } | Route::Shorts(_)) {
            self.explicit_miniplayer = false;
        }
    }

    /// Remembers the video the active tab was watching, so closing the tab can
    /// stop it when it is still playing in the mini player (#282).
    fn remember_tab_video(&mut self, video_id: &str, cx: &mut Context<Self>) {
        let pl = player(cx).read(cx);
        let playback = pl.video.as_ref().filter(|v| v.id == video_id).map(|v| (v.id.clone(), pl.queue.clone(), pl.queue_pos, pl.time));
        self.tabs[self.active_tab].playback = playback;
    }

    /// Stops the video instead of leaving it in the mini player when the user
    /// turned that behavior off (#282). An explicit mini player, an open PiP
    /// window and music mode are left alone.
    fn stop_on_leave(&mut self, from: &Route, to: &Route, cx: &mut Context<Self>) {
        let p = player(cx);
        let pip = crate::ui::pip::owner(cx).as_ref() == Some(&p);
        let music = super::music::on(cx);
        if !stop_on_leave_needed(
            store::settings_snapshot().miniplayer_on_leave,
            self.explicit_miniplayer,
            pip,
            music,
            from,
            to,
        ) {
            return;
        }
        self.stop_shared_video(cx);
    }

    /// Stops the shared player, closing its PiP window first.
    fn stop_shared_video(&mut self, cx: &mut Context<Self>) {
        let p = player(cx);
        if p.read(cx).video.is_none() {
            return;
        }
        if crate::ui::pip::owner(cx).as_ref() == Some(&p)
            && let Some(pip) = crate::ui::pip::handle(cx) {
                let _ = pip.update(cx, |_, window, cx| crate::ui::pip::close(window, cx));
            }
        p.update(cx, |p, cx| p.stop(cx));
        self.explicit_miniplayer = false;
    }

    fn mini_video(player: &Player) -> Option<&VideoItem> {
        // a finished video leaves the mini player, unless autoplay is about to play
        // the next one in it; a paused Short (left on the Shorts page) isn't shown
        let continues = player.autoplay_next.is_some() && store::settings_snapshot().autoplay_next;
        player.video.as_ref().filter(|v| (!player.eof || continues) && !(v.is_short && player.paused))
    }

    /// When a video ends while another page is open, the next one plays in the mini
    /// player, like youtube.com; the watch page handles it while it's on screen.
    fn autoplay_in_mini_player(&mut self, playback: Entity<Player>, cx: &mut Context<Self>) {
        if matches!(self.route, Route::Watch { .. } | Route::Shorts(_)) || player(cx) != playback {
            return;
        }
        if !store::settings_snapshot().autoplay_next {
            return;
        }
        let p = playback.read(cx);
        let (Some(next), Some(finished)) = (p.autoplay_next.clone(), p.video.as_ref().map(|v| v.id.clone())) else { return };
        toast(cx, tf!("Up next: {0}", next.title));
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(std::time::Duration::from_millis(1500)).await;
            let _ = this.update(cx, |this, cx| {
                let p = playback.read(cx);
                let still_ended = player(cx) == playback && p.eof && p.video.as_ref().is_some_and(|v| v.id == finished);
                if still_ended && !matches!(this.route, Route::Watch { .. } | Route::Shorts(_)) {
                    crate::ui::pages::watch::play_in_mini_player(playback.clone(), next, cx);
                }
            });
        })
        .detach();
    }

    fn observe_current_player(player: &Entity<Player>, cx: &mut Context<Self>) -> Subscription {
        let ended = cx.subscribe(player, |this: &mut Self, player, event: &crate::player::controller::PlayerEvent, cx| {
            if matches!(event, crate::player::controller::PlayerEvent::Ended) {
                this.autoplay_in_mini_player(player, cx);
            }
        });
        let observed = cx.observe(player, |this: &mut Self, player, cx| {
            let has_mini_video = Self::mini_video(player.read(cx)).is_some();
            if has_mini_video != this.had_mini_video {
                this.had_mini_video = has_mini_video;
                if !has_mini_video && this.mini_drag.is_some() {
                    this.end_mini_drag(cx);
                    this.mini_dragged = false;
                } else {
                    cx.notify();
                }
            }
        });
        Subscription::join(observed, ended)
    }

    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let arg_route = route_from_link(&std::env::args().nth(1).unwrap_or_default());
        let restored = if arg_route.is_none() && store::settings_snapshot().start_page == "last" {
            load_last_session()
        } else {
            None
        };
        let start = arg_route.unwrap_or_else(|| {
            if let Some(session) = &restored {
                session.tabs[session.active_tab].route.clone()
            } else {
                match store::settings_snapshot().start_page.as_str() {
                    "subscriptions" => Route::Subscriptions,
                    "history" => Route::History,
                    _ => Route::Home,
                }
            }
        });
        let mut app = Self::new_in_window(window, TransferredTab::fresh(start, false), true, cx);
        if let Some(session) = restored {
            app.apply_restored_session(session);
        }
        app
    }

    fn apply_restored_session(&mut self, session: SavedSession) {
        let mut tabs = Vec::new();
        let mut next_id = 1u64;
        for saved in session.tabs.into_iter().take(MAX_TABS) {
            tabs.push(Tab::new(next_id, saved.route, saved.pinned));
            next_id += 1;
        }
        if tabs.is_empty() {
            return;
        }
        let active = session.active_tab.min(tabs.len() - 1);
        if self.independent_tab_playback {
            tabs[active].player = Some(self.window_player.clone());
        }
        self.tabs = tabs;
        self.active_tab = active;
        self.next_tab_id = next_id;
    }

    /// Saves all open non-incognito tabs (excluding Settings) and the active tab index
    /// so "Restore previous session" brings back the exact pre-close state on next launch.
    fn record_session(&self) {
        if crate::incognito::global_active() {
            return;
        }
        let mut saved_tabs = Vec::new();
        let mut saved_active: Option<usize> = None;
        for (i, t) in self.tabs.iter().enumerate() {
            if t.incognito {
                continue;
            }
            let route = if i == self.active_tab { &self.route } else { &t.route };
            let Some(clean) = sanitize_session_route(route) else {
                continue;
            };
            if i == self.active_tab {
                saved_active = Some(saved_tabs.len());
            }
            saved_tabs.push(SavedTab {
                route: clean,
                pinned: t.pinned,
            });
        }
        let active_tab = saved_active.unwrap_or_else(|| saved_tabs.len().saturating_sub(1));
        let session = SavedSession { tabs: saved_tabs, active_tab };
        if let Ok(json) = serde_json::to_string(&session) {
            store::kv_set("last_session", &json);
        }
    }

    fn current_player(&self, _cx: &App) -> Entity<Player> {
        if self.independent_tab_playback
            && let Some(p) = self.tabs.get(self.active_tab).and_then(|t| t.player.clone()) {
                return p;
            }
        self.window_player.clone()
    }

    /// Returns all unique players owned by THIS window (its window player plus every tab's player),
    /// ensuring multi-window minimize/occlusion never affects other open windows.
    fn owned_players(&self) -> Vec<Entity<Player>> {
        let mut out = vec![self.window_player.clone()];
        for t in &self.tabs {
            if let Some(p) = &t.player
                && !out.contains(p)
            {
                out.push(p.clone());
            }
        }
        out
    }

    /// Evaluates whether this window's players should be auto-paused (minimized or truly
    /// covered by another window) and transitions edge-triggered pause/resume cleanly.
    /// Never auto-pauses when in Music mode (`music::on`) or `audio_only`, and never touches
    /// players owned by other windows or active PiP.
    fn sync_auto_pause(&mut self, window: &Window, auto_pip: Option<&Entity<Player>>, cx: &mut App) {
        let s = store::settings_snapshot();
        let has_pip = crate::ui::pip::handle(cx).is_some();
        let music_on = super::music::on(cx);
        let minimized = !self.window_visible && window_minimized(window);
        let occluded = if s.pause_when_unfocused && !has_pip {
            minimized || window_occluded(window, self.window_visible)
        } else {
            false
        };
        let should_pause = !music_on
            && ((s.pause_when_unfocused && !has_pip && occluded)
                || (!s.background_play && minimized));

        let players = self.owned_players();
        if should_pause {
            if !self.auto_pause_active {
                let pip_owner = crate::ui::pip::owner(cx);
                for pl in &players {
                    if pip_owner.as_ref() == Some(pl) || auto_pip == Some(pl) {
                        continue;
                    }
                    pl.update(cx, |p, cx| {
                        let _ = p.auto_pause(cx);
                    });
                }
                self.auto_pause_active = true;
            }
        } else if self.auto_pause_active {
            self.auto_pause_active = false;
            for pl in &players {
                pl.update(cx, |p, cx| p.auto_resume(cx));
            }
        }
    }

    /// Starts a lightweight 500ms watcher while this window is unfocused so dragging or
    /// maximizing another window over Stream Tube (or uncovering it back to split-screen)
    /// pauses and resumes automatically without requiring a focus change on this window.
    fn start_occlusion_watch(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !store::settings_snapshot().pause_when_unfocused || self.occlusion_watch.is_some() {
            return;
        }
        let handle = window.window_handle();
        self.occlusion_watch = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(500))
                    .await;
                let keep_going = this
                    .update(cx, |this, cx| {
                        let mut alive = false;
                        let _ = handle.update(cx, |_, window, cx| {
                            let s = store::settings_snapshot();
                            if !s.pause_when_unfocused || window.is_window_active() {
                                this.sync_auto_pause(window, None, cx);
                                return;
                            }
                            this.sync_auto_pause(window, None, cx);
                            alive = true;
                        });
                        if !alive {
                            this.occlusion_watch = None;
                        }
                        alive
                    })
                    .unwrap_or(false);
                if !keep_going {
                    break;
                }
            }
        }));
    }

    fn bind_window_player(&mut self, p: Entity<Player>, cx: &mut Context<Self>) {
        self.window_player = p.clone();
        set_active_player(p.clone(), cx);
        p.update(cx, |pl, cx| {
            pl.set_window_hidden(false, cx);
            pl.set_foreground(true, cx);
        });
        self.had_mini_video = Self::mini_video(p.read(cx)).is_some();
        self.player_observer = Self::observe_current_player(&p, cx);
        self.main_view = cx.new(|cx| PlayerView::new(p.clone(), false, cx));
        self.mini_view = cx.new(|cx| PlayerView::new(p, true, cx));
    }

    fn new_in_window(window: &mut Window, initial: TransferredTab, is_primary: bool, cx: &mut Context<Self>) -> Self {
        let start = initial.route;
        let initial_incognito = initial.incognito;
        let window_id = window.window_handle().window_id();
        register_window(window, cx.entity().downgrade(), cx);
        if is_primary {
            crate::idle_inhibit::set_main_window(cx, window);
            let sidebar_open = store::kv_get("sidebar_open").and_then(|s| s.parse().ok()).unwrap_or(true);
            cx.set_global(UiState { sidebar_open, ..Default::default() });
            cx.set_global(OpenMenu::default());
            cx.set_global(OpenSubmenu::default());
            crate::downloads::load_history(cx);
            crate::offline::load_library(cx);
            cx.set_global(crate::ui::cards::Watched(store::progress_map()));
        }
        let search = cx.new(|cx| InputState::new(window, cx).placeholder(t("Search or paste a YouTube link")));
        let dialog_input = cx.new(|cx| InputState::new(window, cx));
        let mut subs = Vec::new();
        subs.push(cx.subscribe_in(&search, window, |this: &mut Self, state, ev: &InputEvent, window, cx| match ev {
            InputEvent::PressEnter { .. } => {
                let q = if let Some(i) = this.sel_suggestion {
                    this.all_suggestions().get(i).cloned().unwrap_or_default()
                } else {
                    state.read(cx).value().to_string()
                };
                this.submit_search(q, window, cx);
            }
            InputEvent::Change => {
                if this.ignore_search_change {
                    this.ignore_search_change = false;
                    return;
                }
                this.sel_suggestion = None;
                let q = state.read(cx).value().to_string();
                this.update_suggestions(q, cx);
            }
            InputEvent::Focus => {
                this.show_suggestions = true;
                let q = state.read(cx).value().to_string();
                this.update_suggestions(q, cx);
            }
            InputEvent::Blur => {
                // delay so clicks on suggestions register
                cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(std::time::Duration::from_millis(200)).await;
                    let _ = this.update(cx, |a, cx| {
                        a.show_suggestions = false;
                        cx.notify();
                    });
                })
                .detach();
            }
        }));
        subs.push(cx.subscribe_in(&dialog_input, window, |this: &mut Self, state, ev: &InputEvent, window, cx| {
            if let InputEvent::PressEnter { .. } = ev {
                let v = state.read(cx).value().to_string();
                if let Some(Dialog::TextPrompt { on_submit, .. }) = this.dialog.take()
                    && !v.trim().is_empty() {
                        on_submit(v.trim().to_string(), window, cx);
                    }
                cx.notify();
            }
        }));
        let p = if let Some(tp) = initial.player {
            set_active_player(tp.clone(), cx);
            tp.update(cx, |pl, cx| {
                pl.set_window_hidden(false, cx);
                pl.set_foreground(true, cx);
            });
            tp
        } else if is_primary {
            player(cx)
        } else {
            let wp = new_tab_player_with_incognito(initial_incognito, cx);
            set_active_player(wp.clone(), cx);
            wp
        };
        crate::incognito::set_tab(initial_incognito);
        // Only re-render the shell when the mini player's video changes; the player
        // views are drawn outside it (see `Shell`) and re-render themselves per frame.
        let player_observer = Self::observe_current_player(&p, cx);
        // The shell is a cached view: it re-renders when it or a view inside it notifies,
        // and when one of the globals it draws from changes.
        subs.push(cx.observe_global::<Pal>(|_, cx| cx.notify()));
        subs.push(cx.observe_global::<UiState>(|_, cx| cx.notify()));
        subs.push(cx.observe_global::<OpenMenu>(|_, cx| cx.notify()));
        subs.push(cx.observe_global::<OpenSubmenu>(|_, cx| cx.notify()));
        subs.push(cx.observe_global::<Toasts>(|_, cx| cx.notify()));
        subs.push(cx.observe_global::<crate::downloads::Downloads>(|_, cx| cx.notify()));
        subs.push(cx.observe_global::<crate::offline::OfflineLibrary>(|_, cx| cx.notify()));
        subs.push(cx.observe_global::<crate::offline::NetworkStatus>(|_, cx| cx.notify()));
        subs.push(cx.observe_global::<crate::ui::pip::PipWindow>(|_, cx| cx.notify()));
        crate::ui::pip::set_main_display(window, cx);
        subs.push(cx.observe_window_bounds(window, |this: &mut Self, window, cx| {
            if !window_minimized(window) {
                crate::ui::pip::set_main_display(window, cx);
                // persist placement at most twice a second while the user drags/resizes
                if this.last_bounds_save.elapsed() > std::time::Duration::from_millis(500) {
                    this.last_bounds_save = std::time::Instant::now();
                    crate::save_window_bounds(window, cx);
                }
            }
        }));
        // "Background play" off: pause when this window is minimized, resume when restored.
        // "Pause when minimized or unfocused" on: also pause whenever another window actually
        // covers this window (leaving side-by-side split-screen & dual-monitor playback alone),
        // and resume when uncovered or brought back to the front.
        // A hold-for-2x can't outlive the window losing focus (the key/button release goes elsewhere).
        subs.push(cx.observe_window_activation(window, move |this: &mut Self, window, cx| {
            if window.is_window_active() {
                crate::ui::pip::set_main_display(window, cx);
                this.occlusion_watch = None;
                cx.set_global(AppHandle(cx.entity().downgrade()));
                let active_player = this.current_player(cx);
                set_active_player(active_player, cx);
                let tab_incog = this.tabs.get(this.active_tab).is_some_and(|t| t.incognito);
                if crate::incognito::set_tab(tab_incog) {
                    this.sidebar_cache = None;
                }
                super::history::refresh_current(cx, false);
                this.sync_auto_pause(window, None, cx);
                cx.notify();
            } else {
                this.space_down = false;
                let cur = this.current_player(cx);
                cur.update(cx, |p, cx| {
                    p.end_boost();
                    cx.notify();
                });
                this.sync_auto_pause(window, None, cx);
                this.start_occlusion_watch(window, cx);
            }
        }));
        let vis_app = cx.entity().downgrade();
        subs.push(window.observe_window_visibility(move |vis, window, cx| {
            crate::idle_inhibit::set_window_visible(cx, window.window_handle().window_id(), vis.is_visible());
            // automatic picture-in-picture on minimize (deferred: it opens or closes
            // another window); its player keeps playing below
            let minimized = !vis.is_visible() && window_minimized(window);
            let auto_pip = minimized.then(|| crate::ui::pip::auto_pip_player(cx)).flatten();
            if minimized || vis.is_visible() {
                cx.defer(move |cx| crate::ui::pip::main_window_minimized(minimized, cx));
            }
            // minimized or in the tray, nobody sees the video: stop decoding it (audio
            // and a picture-in-picture window go on), scoped only to THIS window's players.
            let hidden = cfg!(windows) && minimized;
            let _ = vis_app.update(cx, |this, cx| {
                this.window_visible = vis.is_visible();
                for pl in this.owned_players() {
                    pl.update(cx, |p, cx| p.set_window_hidden(hidden, cx));
                }
                this.sync_auto_pause(window, auto_pip.as_ref(), cx);
            });
        }));
        subs.push(cx.observe_window_appearance(window, |_, window, cx| {
            if store::settings_snapshot().theme == "system" {
                apply_theme(Some(window), cx);
            }
        }));
        window.on_window_should_close(cx, |window, cx| {
            crate::save_window_bounds(window, cx);
            if let Some(app) = app_for_window(window, cx) {
                app.read(cx).record_session();
            }
            !(main_window_count(cx) <= 1 && hide_to_tray(window))
        });
        let mini_view = cx.new(|cx| PlayerView::new(p.clone(), true, cx));
        if is_primary {
            super::music::init(cx);
        }
        let music_bar = cx.new(super::music::MusicBar::new);
        subs.push(cx.observe_global::<super::music::MusicMode>(|this: &mut Self, cx| {
            if super::music::on(cx) && this.auto_pause_active {
                this.auto_pause_active = false;
                for pl in this.owned_players() {
                    pl.update(cx, |p, cx| p.auto_resume(cx));
                }
            }
            cx.notify();
        }));
        let main_view = cx.new(|cx| PlayerView::new(p.clone(), false, cx));
        let preview_view = cx.new(crate::player::preview::PreviewView::new);
        let images = crate::ui::image_cache::init(cx);
        // re-render (to add or drop the preview layer) only when a preview starts or ends
        subs.push(cx.subscribe(&crate::player::preview::preview(cx), |this, _, event, cx| {
            if matches!(event, crate::player::preview::PreviewEvent::TargetChanged) {
                // Repaint the cached page once so the hovered thumbnail records its bounds.
                App::notify(cx, this.page.entity_id());
            }
            cx.notify();
        }));
        if is_primary {
            cx.set_global(crate::ui::slot::PlayerSlot::default());
            cx.set_global(crate::ui::slot::MiniSlot::default());
            cx.set_global(crate::ui::slot::PageClip::default());
        }
        crate::perf::mark("app shell");
        let reused_page = initial.page.is_some();
        let page = initial.page.unwrap_or_else(|| build_page(&start, window, cx));
        if reused_page {
            // Invalidate the cached page so `player_slot` re-runs its prepaint canvas in this new window.
            App::notify(cx, page.entity_id());
        }
        window.set_window_title(&format!("{} - Stream Tube", start.title()));
        if is_primary {
            super::history::refresh_current(cx, false);
            cx.spawn(async move |this, cx| loop {
                cx.background_executor().timer(super::history::REFRESH_INTERVAL).await;
                if this.update(cx, |_, cx| super::history::refresh_current(cx, false)).is_err() {
                    break;
                }
            }).detach();
            crate::perf::mark("start page");
        }
        if let Route::Search(q) = &start {
            let q = q.clone();
            search.update(cx, |st, cx| st.set_value(q, window, cx));
        }
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        if is_primary {
            // keep the local subscription list (sidebar, local feed) in step with the
            // account: immediately when it's empty, otherwise once a day
            if crate::api::auth::signed_in() {
                cx.spawn(async move |_, _| {
                    let _ = blocking(crate::api::auth::sync_search_history).await;
                }).detach();
                let last = store::kv_get("subs_synced_at").and_then(|s| s.parse::<i64>().ok()).unwrap_or(0);
                if store::subscriptions().is_empty() || crate::api::json::now() - last > 24 * 3600 {
                    cx.spawn(async move |this, cx| {
                        let res = blocking(crate::api::auth::sync_subscriptions).await;
                        if res.is_ok() {
                            store::kv_set("subs_synced_at", &crate::api::json::now().to_string());
                            let _ = blocking(|| crate::feed::refresh_channel_statuses(true)).await;
                        }
                        let _ = this.update(cx, |_, cx| cx.notify());
                    })
                    .detach();
                }
            }
            // Keep subscribed channel live & new-video indicators fresh on startup and periodically.
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(std::time::Duration::from_secs(2)).await;
                loop {
                    if !crate::incognito::active() && (crate::api::auth::signed_in() || !store::subscriptions().is_empty()) {
                        let updated = blocking(|| crate::feed::refresh_channel_statuses(false)).await;
                        if updated {
                            let _ = this.update(cx, |_, cx| cx.notify());
                        }
                    }
                    cx.background_executor().timer(std::time::Duration::from_secs(2 * 60)).await;
                    if this.upgrade().is_none() {
                        break;
                    }
                }
            })
            .detach();
        }
        let pinned_routes: Vec<Route> = if is_primary {
            store::kv_get("pinned_tabs")
                .and_then(|s| serde_json::from_str(&s).ok())
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        let mut tabs: Vec<Tab> = Vec::new();
        let independent_tab_playback = store::settings_snapshot().independent_tab_playback;
        let mut next_tab_id = 1u64;
        for r in pinned_routes.into_iter().take(MAX_TABS.saturating_sub(1)) {
            tabs.push(Tab::new(next_tab_id, r, true));
            next_tab_id += 1;
        }
        let active_tab = tabs.len();
        let mut first = if initial_incognito {
            Tab::new_incognito(next_tab_id, start.clone())
        } else {
            Tab::new(next_tab_id, start.clone(), false)
        };
        first.playback = initial.playback;
        if independent_tab_playback { first.player = Some(p.clone()); }
        tabs.push(first);
        next_tab_id += 1;
        Self {
            window_id,
            window_player: p,
            tabs,
            active_tab,
            next_tab_id,
            bg_tab_run: 0,
            independent_tab_playback,
            had_mini_video: false,
            route: start,
            page,
            history: initial.history,
            forward: initial.forward,
            search,
            suggestions: Vec::new(),
            history_suggestions: Vec::new(),
            show_suggestions: false,
            search_overlay_open: false,
            suggestion_serial: 0,
            sel_suggestion: None,
            ignore_search_change: false,
            mini_view,
            music_bar,
            mini_geom: load_mini_geom(),
            mini_visible: false,
            mini_anim_gen: 0,
            watch_mini_page: None,
            watch_scrolled_out: false,
            watch_mini_dismissed: false,
            mini_drag: None,
            mini_dragged: false,
            explicit_miniplayer: false,
            main_view,
            player_observer,
            preview_view,
            images,
            sidebar_cache: None,
            last_bounds_save: std::time::Instant::now(),
            window_visible: true,
            auto_pause_active: false,
            occlusion_watch: None,
            dialog: None,
            yt_playlists: None,
            yt_playlist_session: None,
            favorite_membership: None,
            yt_membership_for: None,
            yt_saved: Default::default(),
            dialog_input,
            focus,
            pending_watch_sync: None,
            login: LoginFlow::default(),
            web_login: WebLoginFlow::default(),
            reload_page: false,
            rebuild_page: false,
            drawer_open: false,
            drawer_closing: false,
            drawer_anim_gen: 0,
            drawer_anim_from: 0.0,
            drawer_progress: std::rc::Rc::new(std::cell::Cell::new(0.0)),
            sidebar_width: std::rc::Rc::new(std::cell::Cell::new(if cx.global::<UiState>().sidebar_open {
                EXPANDED_SIDEBAR_WIDTH
            } else {
                COLLAPSED_SIDEBAR_WIDTH
            })),
            sidebar_anim_from: EXPANDED_SIDEBAR_WIDTH,
            sidebar_anim_to: EXPANDED_SIDEBAR_WIDTH,
            sidebar_anim_gen: 0,
            sidebar_animating: false,
            subs_expanded: false,
            dl_panel: false,
            translate_popup: None,
            translate_serial: 0,
            space_down: false,
            _subs: subs,
        }
    }

    fn sign_in_pending(&self, attempt: u64) -> bool {
        self.login.attempt == attempt && matches!(self.dialog, Some(Dialog::SignIn))
    }

    fn open_sign_in_browser(&self, cx: &mut Context<Self>) {
        let Some(code) = &self.login.code else { return };
        let url = code.sign_in_url();
        let attempt = self.login.attempt;
        cx.spawn(async move |this, cx| {
            if let Err(error) = blocking(move || open::that_detached(url.as_str())).await {
                let _ = this.update(cx, |this, cx| {
                    if this.sign_in_pending(attempt) {
                        toast(cx, tf!("Could not open link: {0}", crate::ui::friendly_error(&error.to_string())));
                    }
                });
            }
        })
        .detach();
    }

    fn start_sign_in(&mut self, cx: &mut Context<Self>) {
        use crate::api::auth::{self, PollResult};
        use std::time::{Duration, Instant};
        self.login.attempt += 1;
        let attempt = self.login.attempt;
        self.login.code = None;
        self.login.error = None;
        self.dialog = Some(Dialog::SignIn);
        cx.notify();
        cx.spawn(async move |this, cx| {
            let fail = |this: &WeakEntity<Self>, cx: &mut AsyncApp, msg: String| {
                let _ = this.update(cx, |t, cx| {
                    if t.sign_in_pending(attempt) {
                        t.login.error = Some(msg);
                        cx.notify();
                    }
                });
            };
            let dc = match blocking(auth::start_login).await {
                Ok(dc) => dc,
                Err(e) => return fail(&this, cx, crate::ui::friendly_error(&e.to_string())),
            };
            let deadline = Instant::now() + Duration::from_secs(dc.expires_in);
            let mut interval = dc.interval.max(3);
            let started = this
                .update(cx, |t, cx| {
                    if !t.sign_in_pending(attempt) {
                        return false;
                    }
                    t.login.code = Some(dc.clone());
                    t.open_sign_in_browser(cx);
                    cx.notify();
                    true
                })
                .unwrap_or(false);
            if !started {
                return;
            }
            let mut errors = 0;
            loop {
                cx.background_executor().timer(Duration::from_secs(interval)).await;
                let waiting = this
                    .update(cx, |t, _| t.sign_in_pending(attempt))
                    .unwrap_or(false);
                if !waiting {
                    return;
                }
                if Instant::now() > deadline {
                    return fail(&this, cx, t("The code expired. Try again.").into());
                }
                let d = dc.clone();
                match blocking(move || auth::poll_login(&d)).await {
                    Ok(PollResult::Pending) => errors = 0,
                    Ok(PollResult::SlowDown) => interval += 2,
                    Ok(PollResult::Approved(grant)) => {
                        let activated = this
                            .update(cx, |t, cx| {
                                if !t.sign_in_pending(attempt) {
                                    return false;
                                }
                                let acc = grant.activate();
                                t.dialog = None;
                                t.login.code = None;
                                t.reload_page = true;
                                toast(cx, tf!("Signed in as {0}", acc.name));
                                cx.notify();
                                true
                            })
                            .unwrap_or(false);
                        if !activated {
                            return;
                        }
                        // bring the account's history and subscriptions to this device
                        cx.update(|cx| super::history::refresh_current(cx, false));
                        let _ = blocking(auth::sync_search_history).await;
                        let res = blocking(auth::sync_subscriptions).await;
                        let _ = blocking(|| crate::feed::refresh_channel_statuses(true)).await;
                        let _ = this.update(cx, |t, cx| {
                            if let Ok((added, removed)) = res {
                                if added > 0 {
                                    toast(cx, tf!("Added {0} subscriptions from your account", added));
                                }
                                if added > 0 || removed > 0 {
                                    t.reload_page = true;
                                    cx.notify();
                                }
                            }
                        });
                        return;
                    }
                    Err(e) => {
                        let msg = e.to_string();
                        // network hiccups don't end the sign-in; a refusal from Google does
                        errors += 1;
                        let refused = msg.contains("expired") || msg.contains("cancelled") || msg.contains("failed");
                        if !refused && errors < 4 {
                            continue;
                        }
                        return fail(&this, cx, crate::ui::friendly_error(&msg));
                    }
                }
            }
        })
        .detach();
    }

    fn start_web_sign_in(&mut self, cx: &mut Context<Self>) {
        use std::sync::atomic::{AtomicBool, Ordering};
        if let Some(c) = self.web_login.cancel.take() {
            c.store(true, Ordering::Relaxed);
        }
        self.web_login.attempt += 1;
        let attempt = self.web_login.attempt;
        let cancel = Arc::new(AtomicBool::new(false));
        self.web_login.cancel = Some(cancel.clone());
        let ready = Arc::new(AtomicBool::new(false));
        self.web_login.channel_ready = ready.clone();
        let confirmed = Arc::new(AtomicBool::new(false));
        self.web_login.channel_confirmed = confirmed.clone();
        self.web_login.error = None;
        self.web_login.browser = crate::api::web::browser_name();
        self.dialog = Some(Dialog::WebSignIn);
        cx.notify();
        // closing the dialog any way at all stops the sign-in and closes the browser
        let watch = cancel.clone();
        let channel_ready = ready.clone();
        cx.spawn(async move |this, cx| {
            let mut showed_channel = false;
            loop {
                cx.background_executor().timer(std::time::Duration::from_millis(700)).await;
                if watch.load(Ordering::Relaxed) { return; }
                let changed = !showed_channel && channel_ready.load(Ordering::Relaxed);
                let open = this.update(cx, |t, cx| {
                    let open = t.web_login.attempt == attempt && matches!(t.dialog, Some(Dialog::WebSignIn));
                    if open && changed { cx.notify(); }
                    open
                }).unwrap_or(false);
                if !open {
                    watch.store(true, Ordering::Relaxed);
                    return;
                }
                showed_channel |= changed;
            }
        })
        .detach();
        cx.spawn(async move |this, cx| {
            let c2 = cancel.clone();
            let res = blocking(move || crate::api::web::browser_sign_in(c2, ready, confirmed)).await;
            let _ = this.update(cx, |t, cx| {
                if t.web_login.attempt != attempt {
                    return;
                }
                t.web_login.cancel = None;
                match res {
                    Ok(name) => {
                        if matches!(t.dialog, Some(Dialog::WebSignIn)) {
                            t.dialog = None;
                        }
                        toast(cx, tf!("Connected as {0}. What you watch now shows in your YouTube history.", name));
                        super::history::refresh_current(cx, false);
                        cx.refresh_windows();
                    }
                    Err(e) => {
                        if !cancel.load(Ordering::Relaxed) {
                            t.web_login.error = Some(crate::ui::friendly_error(&format!("{e:#}")));
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn render_web_sign_in(&self, cx: &mut Context<Self>) -> AnyElement {
        use std::sync::atomic::Ordering;
        let p = pal(cx);
        let browser = self.web_login.browser.clone().unwrap_or_else(|| "browser".into());
        let mut col = div().flex().flex_col().gap_4().child(
            div()
                .flex()
                .items_center()
                .gap_3()
                .child(icon("history").size_6().text_color(p.text))
                .child(div().text_lg().font_weight(FontWeight::SEMIBOLD).text_color(p.text).child(t("Connect your YouTube history"))),
        );
        let cookies_link = div()
            .id("wsi-cookies")
            .text_xs()
            .text_color(p.link)
            .cursor_pointer()
            .hover(|s| s.underline())
            .child(t("Use a cookies.txt file instead"))
            .on_click(|_, _, cx| import_web_cookies(cx));
        let cancel = pill("wsi-cancel", None, "Cancel", cx).on_click(cx.listener(|this, _, _, cx| {
            if let Some(c) = this.web_login.cancel.take() {
                c.store(true, std::sync::atomic::Ordering::Relaxed);
            }
            this.dialog = None;
            cx.notify();
        }));
        if let Some(err) = &self.web_login.error {
            col = col.child(div().text_sm().text_color(p.text2).child(err.clone())).child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(cookies_link)
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .child(cancel)
                            .child(pill("wsi-retry", Some("refresh-cw"), "Try again", cx).on_click(cx.listener(|this, _, _, cx| this.start_web_sign_in(cx)))),
                    ),
            );
        } else if self.web_login.channel_ready.load(Ordering::Relaxed) {
            let confirmed = self.web_login.channel_confirmed.load(Ordering::Relaxed);
            col = col
                .child(div().text_sm().text_color(p.text2).child(t(
                    "In the browser, open your YouTube profile menu and choose the channel for your watch history.",
                )))
                .child(div().flex().flex_wrap().justify_end().gap_2().child(cancel).child(
                    pill("wsi-use-channel", None, if confirmed { "Waiting for sign-in…" } else { "Use current YouTube channel" }, cx)
                        .when(!confirmed, |button| button.on_click(cx.listener(|this, _, _, cx| {
                            this.web_login.channel_confirmed.store(true, Ordering::Relaxed);
                            cx.notify();
                        }))),
                ));
        } else {
            col = col
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .text_sm()
                        .text_color(p.text2)
                        .child(tf!("Sign in to YouTube in the {0} window that opened.", browser))
                        .child(
                            div()
                                .text_xs()
                                .text_color(p.text3)
                                .child(t("Videos you watch in Stream Tube then show in your YouTube history, and your phone and TV resume them where you stopped. The window uses its own empty profile, which is deleted afterwards.")),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(p.text3)
                                .child(t("If Google says the browser or app may not be secure, use a cookies.txt file exported from a browser where you're signed in.")),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(div().flex().items_center().gap_2().child(spinner(cx)).child(div().text_xs().text_color(p.text3).child(t("Waiting for sign-in…"))))
                        .child(cancel),
                )
                .child(cookies_link);
        }
        col.into_any_element()
    }

    fn render_sign_in(&self, cx: &mut Context<Self>) -> AnyElement {
        let p = pal(cx);
        let cancel = pill("si-cancel", None, "Cancel", cx).on_click(cx.listener(|this, _, _, cx| {
            this.dialog = None;
            cx.notify();
        }));
        let mut col = div().flex().flex_col().gap_4().child(
            div()
                .flex()
                .items_center()
                .gap_3()
                .child(icon("circle-user").size_6().text_color(p.text))
                .child(div().text_lg().font_weight(FontWeight::SEMIBOLD).text_color(p.text).child(t("Sign in to YouTube"))),
        );
        if let Some(err) = &self.login.error {
            col = col.child(div().text_sm().text_color(p.text2).child(err.clone())).child(
                div()
                    .flex()
                    .flex_wrap()
                    .justify_end()
                    .gap_2()
                    .child(cancel)
                    .child(pill("si-retry", Some("refresh-cw"), "Try again", cx).on_click(cx.listener(|this, _, _, cx| this.start_sign_in(cx)))),
            );
        } else if let Some(dc) = &self.login.code {
            let code = dc.user_code.clone();
            col = col
                .child(div().text_sm().text_color(p.text2).child(t("Google opened in your browser with this code filled in. Pick your account and allow access.")))
                .child(
                    div()
                        .id("si-code")
                        .flex()
                        .items_center()
                        .justify_center()
                        .py_4()
                        .rounded_lg()
                        .border_1()
                        .border_color(p.border)
                        .bg(p.bg)
                        .cursor_pointer()
                        .hover(move |s| s.bg(p.hover))
                        .text_2xl()
                        .font_weight(FontWeight::BOLD)
                        .text_color(p.text)
                        .child(code.clone())
                        .on_click(move |_, _, cx| copy_to_clipboard(code.clone(), cx)),
                )
                .child(div().text_xs().text_color(p.text3).child(tf!(
                    "On another device, go to {0} and enter the code",
                    crate::api::auth::DeviceCode::manual_url()
                )))
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .justify_between()
                        .child(div().text_xs().text_color(p.text3).child(t("Waiting for approval…")))
                        .child(
                            div()
                                .flex()
                                .gap_2()
                                .child(cancel)
                                .child(pill("si-open", Some("external-link"), "Open browser", cx).bg(p.link).text_color(white()).on_click(
                                    cx.listener(|this, _, _, cx| this.open_sign_in_browser(cx)),
                                )),
                        ),
                );
        } else {
            col = col.child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(div().flex().items_center().gap_3().child(spinner(cx)).child(div().text_sm().text_color(p.text2).child(t("Getting a code…"))))
                    .child(cancel),
            );
        }
        col.into_any_element()
    }

    fn set_incognito_mode(&mut self, on: bool, cx: &mut Context<Self>) {
        if crate::incognito::global_active() == on {
            return;
        }
        cx.set_global(OpenMenu(None));
        crate::player::preview::stop(cx);
        self.dialog = None;
        self.close_drawer_immediately();
        self.dl_panel = false;
        self.show_suggestions = false;
        self.search_overlay_open = false;
        self.sel_suggestion = None;
        self.history_suggestions.clear();
        self.suggestions.clear();
        self.pending_watch_sync = None;
        if let Some(pip) = crate::ui::pip::handle(cx) {
            let _ = pip.update(cx, |_, window, cx| crate::ui::pip::close(window, cx));
        }
        crate::ui::music::set(false, cx);
        // Stop playback before toggling so entering Incognito flushes the normal
        // session's final progress/ping and exiting drops Incognito playback silently.
        let active_player = player(cx);
        let mut players: Vec<Entity<Player>> = vec![active_player];
        for p in crate::player::controller::tab_players(cx) {
            if !players.contains(&p) {
                players.push(p);
            }
        }
        for tab in &self.tabs {
            if let Some(p) = &tab.player
                && !players.contains(p) {
                    players.push(p.clone());
                }
        }
        for p in players {
            p.update(cx, |pl, cx| pl.stop(cx));
        }
        crate::incognito::set(on);
        crate::incognito::set_tab(self.tabs.get(self.active_tab).is_some_and(|t| t.incognito));
        self.history.clear();
        self.forward.clear();
        self.yt_playlists = None;
        self.yt_playlist_session = None;
        self.yt_saved.clear();
        self.favorite_membership = None;
        self.sidebar_cache = None;
        for tab in &mut self.tabs {
            tab.page = None;
            tab.history.clear();
            tab.forward.clear();
            tab.playback = None;
            if matches!(tab.route, Route::Watch { .. } | Route::Shorts(_) | Route::LocalPlaylist(_)) {
                tab.route = Route::Home;
            }
        }
        if matches!(self.route, Route::Watch { .. } | Route::Shorts(_) | Route::LocalPlaylist(_)) {
            self.route = Route::Home;
        }
        self.rebuild_page = true;
        super::history::refresh_current(cx, false);
        toast(cx, t(if on { "Incognito mode is on" } else { "Incognito mode is off" }));
        cx.notify();
        cx.refresh_windows();
    }

    /// The account's avatar, or the "Sign in" button (just its icon when `compact`).
    fn account_button(&mut self, compact: bool, cx: &mut Context<Self>) -> AnyElement {
        let p = pal(cx);
        if crate::incognito::active() {
            let is_global = crate::incognito::global_active();
            let can_close_tab = !is_global && self.tabs.len() > 1;
            let active_idx = self.active_tab;
            return div()
                .id("account-incognito")
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .size_9()
                .ml_2()
                .rounded_full()
                .bg(p.chip)
                .border_1()
                .border_color(if is_global { p.border } else { rgb(0x9333ea).into() })
                .cursor_pointer()
                .hover(move |s| s.bg(p.hover))
                .child(icon("incognito").size_5().text_color(if is_global { p.text } else { rgb(0xa855f7).into() }))
                .on_click(move |ev, window, cx| {
                    let mut items = vec![
                        MenuItem::new(
                            "incognito",
                            t(if is_global { "You're incognito" } else { "Incognito tab · Not signed in" }),
                            |_, _| {},
                        ),
                        MenuItem::new("incognito", t("New incognito tab"), |window, cx| {
                            open_in_incognito_tab(Route::Home, true, window, cx);
                        }),
                        MenuItem::new("settings", t("Settings"), |window, cx| navigate(Route::Settings, window, cx)),
                    ];
                    if is_global {
                        items.push(MenuItem::new("incognito", t("Turn off Incognito"), |_, cx| set_incognito(false, cx)));
                    } else if can_close_tab {
                        items.push(MenuItem::new("x", t("Close incognito tab"), move |window, cx| {
                            if let Some(app) = cx.try_global::<AppHandle>().and_then(|h| h.0.upgrade()) {
                                app.update(cx, |a, cx| a.close_tab(active_idx, window, cx));
                            }
                        }));
                    }
                    open_menu(ev.position(), items, window, cx);
                })
                .into_any_element();
        }
        if !crate::api::auth::signed_in() {
            return div()
                .id("sign-in")
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .gap_2()
                .h_9()
                .when(compact, |d| d.w_9())
                .when(!compact, |d| d.px_3())
                .ml_2()
                .rounded_full()
                .border_1()
                .border_color(p.border)
                .text_sm()
                .font_weight(FontWeight::MEDIUM)
                .text_color(p.link)
                .cursor_pointer()
                .hover(move |s| s.bg(p.hover))
                .child(icon("circle-user").size_5().text_color(p.link))
                .when(!compact, |d| d.child(t("Sign in")))
                .when(compact, |d| d.tooltip(|window, cx| gpui_kit::component::tooltip::Tooltip::new(t("Sign in")).build(window, cx)))
                .on_click(cx.listener(|this, _, _, cx| this.start_sign_in(cx)))
                .into_any_element();
        }
        let acc = crate::api::auth::account().unwrap_or_default();
        div()
            .id("account")
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size_10()
            .ml_1()
            .rounded_full()
            .cursor_pointer()
            .hover(move |s| s.bg(p.hover))
            .child(crate::ui::avatar(acc.avatar.as_deref(), px(30.), &acc.name, cx))
            .on_click(move |ev, window, cx| open_account_menu(ev.position(), window, cx))
            .into_any_element()
    }

    pub fn go(&mut self, route: Route, window: &mut Window, cx: &mut Context<Self>) {
        self.go_inner(route, false, window, cx);
    }

    /// `keep_playing` is set only by the explicit Miniplayer action, which must
    /// still minimize even when automatic minimization is turned off.
    fn go_inner(&mut self, route: Route, keep_playing: bool, window: &mut Window, cx: &mut Context<Self>) {
        // items without a known channel/video/playlist have nothing to open
        match &route {
            Route::Channel(id) | Route::Playlist(id) | Route::Watch { id, .. } if id.is_empty() => return,
            _ => {}
        }
        cx.set_global(OpenMenu(None));
        crate::player::preview::stop(cx);
        crate::ui::image_cache::on_navigate(cx);
        self.close_drawer_immediately();
        self.search_overlay_open = false;
        self.bg_tab_run = 0;
        if route == self.route {
            // re-navigating to the same place refreshes it (like clicking Home again)
            if !matches!(route, Route::Watch { .. }) {
                crate::ui::slot::clear_slot(window, cx);
                self.page = build_page(&route, window, cx);
                cx.notify();
            }
            return;
        }
        crate::ui::slot::clear_slot(window, cx);
        if cx.global::<UiState>().fullscreen && !matches!(route, Route::Watch { .. } | Route::Shorts(_)) {
            exit_fullscreen(window, cx);
        }
        // youtube.com empties the search box when you go back to Home
        if route == Route::Home && !self.search.read(cx).value().is_empty() {
            self.search.update(cx, |s, cx| s.set_value("", window, cx));
        }
        let page = build_page(&route, window, cx);
        let old_route = std::mem::replace(&mut self.route, route);
        let old_page = std::mem::replace(&mut self.page, page);
        pause_short_on_leave(&old_route, &self.route, cx);
        self.note_video_page();
        if !keep_playing {
            let new_route = self.route.clone();
            self.stop_on_leave(&old_route, &new_route, cx);
        }
        if let Route::Watch { id, .. } = &old_route {
            let id = id.clone();
            self.remember_tab_video(&id, cx);
        }
        // Don't keep stale watch pages in history for the same video
        self.history.push((old_route, old_page));
        if self.history.len() > 40 {
            self.history.remove(0);
        }
        self.forward.clear();
        self.record_session();
        window.set_window_title(&format!("{} - Stream Tube", self.route.title()));
        window.focus(&self.focus, cx);
        cx.notify();
    }

    // ───── tabs ─────

    pub fn new_tab(&mut self, route: Route, switch: bool, window: &mut Window, cx: &mut Context<Self>) {
        let inherit_incognito = self.tabs.get(self.active_tab).is_some_and(|t| t.incognito);
        self.new_tab_with(route, switch, inherit_incognito, window, cx);
    }

    pub fn new_normal_tab(&mut self, route: Route, switch: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.new_tab_with(route, switch, false, window, cx);
    }

    pub fn new_incognito_tab(&mut self, route: Route, switch: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.new_tab_with(route, switch, true, window, cx);
    }

    fn new_tab_with(&mut self, route: Route, switch: bool, incognito: bool, window: &mut Window, cx: &mut Context<Self>) {
        match &route {
            Route::Channel(id) | Route::Playlist(id) | Route::Watch { id, .. } if id.is_empty() => return,
            _ => {}
        }
        cx.set_global(OpenMenu(None));
        if self.tabs.len() >= MAX_TABS {
            toast(cx, tf!("You can have up to {0} tabs open", MAX_TABS));
            return;
        }
        let id = self.next_tab_id;
        self.next_tab_id += 1;
        // line up consecutive background tabs in open order after the current tab, like a browser
        let at = next_tab_insert_index(self.active_tab, self.tabs.len(), switch, &mut self.bg_tab_run);
        let tab = if incognito {
            Tab::new_incognito(id, route)
        } else {
            Tab::new(id, route, false)
        };
        self.tabs.insert(at, tab);
        if switch {
            self.switch_tab(at, window, cx);
        } else {
            self.record_session();
            toast(cx, t(if incognito { "Opened in an incognito tab" } else { "Opened in a new tab" }));
            cx.notify();
        }
    }

    /// The confirm dialog's button. Its action runs once this view is no longer being
    /// updated: actions that refresh the pages (clearing the watch history) update this
    /// view, which GPUI refuses from inside its own update and closed the app (#503).
    fn confirm_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(Dialog::Confirm { on_confirm, .. }) = self.dialog.take() {
            window.defer(cx, move |window, cx| on_confirm(window, cx));
        }
        cx.notify();
    }

    pub fn switch_tab(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.switch_tab_with_player(index, None, window, cx);
    }

    fn switch_tab_with_player(
        &mut self,
        index: usize,
        incoming_player: Option<Entity<Player>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if index >= self.tabs.len() || index == self.active_tab {
            return;
        }
        let old_route = self.route.clone();
        let old_incognito = self.tabs[self.active_tab].incognito;
        let new_incognito = self.tabs[index].incognito;
        let incognito_changed = old_incognito != new_incognito;
        self.bg_tab_run = 0;
        cx.set_global(OpenMenu(None));
        crate::player::preview::stop(cx);
        crate::ui::image_cache::on_navigate(cx);
        self.close_drawer_immediately();
        self.search_overlay_open = false;
        self.bg_tab_run = 0;
        // When crossing between a normal tab and an incognito tab on a shared player,
        // stop playback BEFORE flipping incognito state so normal playback flushes its
        // progress cleanly and incognito playback drops silently without recording.
        if incognito_changed && !self.independent_tab_playback {
            if let Some(pip) = crate::ui::pip::handle(cx) {
                let _ = pip.update(cx, |_, window, cx| crate::ui::pip::close(window, cx));
            }
            crate::ui::music::set(false, cx);
            self.stop_shared_video(cx);
        }
        // park the shown tab
        let outgoing_player = self.tabs[self.active_tab].player.clone();
        let cur = &mut self.tabs[self.active_tab];
        cur.route = self.route.clone();
        cur.page = Some(self.page.clone());
        cur.history = std::mem::take(&mut self.history);
        cur.forward = std::mem::take(&mut self.forward);
        if self.independent_tab_playback {
            if let Some(tab_pl) = outgoing_player.as_ref() {
                tab_pl.update(cx, |p, cx| {
                    p.end_boost();
                    p.set_foreground(false, cx);
                });
            }
            self.space_down = false;
            self.pending_watch_sync = None;
        }
        if let Route::Watch { id, .. } = &cur.route {
            let id = id.clone();
            let pl_ref = outgoing_player.as_ref().unwrap_or(&self.window_player);
            let pl = pl_ref.read(cx);
            cur.playback = pl.video.as_ref().filter(|v| v.id == id).map(|v| (v.id.clone(), pl.queue.clone(), pl.queue_pos, pl.time));
        }
        // a tab that left its watch page keeps the video it owned, so closing
        // it can still stop that video
        // and show the other one
        self.active_tab = index;
        if incognito_changed {
            self.show_suggestions = false;
            self.sel_suggestion = None;
            self.history_suggestions.clear();
            self.suggestions.clear();
            self.sidebar_cache = None;
            self.pending_watch_sync = None;
            crate::incognito::set_tab(new_incognito);
        }
        let had_incoming_player = incoming_player.is_some();
        if let Some(tp) = incoming_player {
            if self.independent_tab_playback {
                self.tabs[index].player = Some(tp);
            } else {
                let old_p = self.window_player.clone();
                if old_p != tp {
                    old_p.update(cx, |p, cx| p.stop(cx));
                }
                self.bind_window_player(tp, cx);
            }
        }
        if self.independent_tab_playback {
            self.activate_tab_player(index, cx);
        }
        let next = self.tabs[index].clone();
        self.route = next.route;
        self.history = next.history;
        self.forward = next.forward;
        // a watch page for another video than the one playing is built again,
        // which starts its video (the same as going back to it)
        let playing = self.current_player(cx).read(cx).video.as_ref().map(|v| v.id.clone());
        let mut stale = matches!(&self.route, Route::Watch { id, .. } if playing.as_deref() != Some(id.as_str()));
        if self.independent_tab_playback {
            if stale
                && let Some(id) = playing.as_ref() {
                    self.route = Route::Watch { id: id.clone(), playlist: None, start: None };
                }
            stale |= matches!(&self.route, Route::Shorts(_)) && playing.is_none();
        }
        if stale {
            let cur_player = self.current_player(cx);
            // put back this tab's queue (the watch page keeps a queue its video is in)
            // and carry on where it left off
            if let (Route::Watch { id, start, .. }, Some((vid, queue, pos, time))) = (&mut self.route, next.playback)
                && *id == vid {
                    if queue.iter().any(|v| v.id == vid) {
                        cur_player.update(cx, |p, _| p.replace_queue(queue, pos));
                    }
                    if time > 1.0 {
                        *start = Some(time);
                    }
                }
        }
        let reused_page = next.page.is_some() && !stale;
        self.page = match next.page {
            Some(p) if !stale => p,
            _ => build_page(&self.route.clone(), window, cx),
        };
        if matches!(self.route, Route::Shorts(_))
            && let Ok(page) = self.page.clone().downcast::<shorts::ShortsPage>() {
                page.update(cx, |page, cx| page.resume(cx));
            }
        crate::ui::slot::clear_slot(window, cx);
        if reused_page {
            // Invalidate the cached page so `player_slot` re-runs its prepaint canvas on this window.
            App::notify(cx, self.page.entity_id());
        }
        if cx.global::<UiState>().fullscreen && !matches!(self.route, Route::Watch { .. } | Route::Shorts(_)) {
            exit_fullscreen(window, cx);
        }
        self.note_video_page();
        // with independent playback the old tab keeps its own player running in
        // the background; the mini player setting only covers the shared player
        if !self.independent_tab_playback && !had_incoming_player {
            let new_route = self.route.clone();
            self.stop_on_leave(&old_route, &new_route, cx);
        }
        self.record_session();
        window.set_window_title(&format!("{} - Stream Tube", self.route.title()));
        window.focus(&self.focus, cx);
        cx.notify();
    }

    fn activate_tab_player(&mut self, index: usize, cx: &mut Context<Self>) {
        self.tabs[index].last_active = std::time::Instant::now();
        let tab_incog = self.tabs[index].incognito;
        let selected = self.tabs[index]
            .player
            .get_or_insert_with(|| new_tab_player_with_incognito(tab_incog, cx))
            .clone();
        set_active_player(selected.clone(), cx);
        selected.update(cx, |p, cx| {
            p.set_tab_incognito(tab_incog);
            p.set_window_hidden(false, cx);
            p.set_foreground(true, cx);
        });
        self.had_mini_video = Self::mini_video(selected.read(cx)).is_some();
        self.player_observer = Self::observe_current_player(&selected, cx);
        self.main_view = cx.new(|cx| PlayerView::new(selected.clone(), false, cx));
        self.mini_view = cx.new(|cx| PlayerView::new(selected.clone(), true, cx));

        let pip = crate::ui::pip::owner(cx);
        let mut running: Vec<_> = self.tabs.iter().enumerate().filter_map(|(i, tab)| {
            let player = tab.player.as_ref()?;
            (i != index && player.read(cx).has_engine()).then(|| (tab.last_active, i, player.clone()))
        }).collect();
        running.sort_by_key(|(last_active, _, player)| (pip.as_ref() == Some(player), *last_active));
        let excess = running.len().saturating_sub(MAX_BACKGROUND_PLAYERS);
        for (_, i, player) in running.into_iter().take(excess) {
            let playback = player.read(cx);
            if let Some(video) = &playback.video {
                let tab = &mut self.tabs[i];
                if matches!(&tab.route, Route::Watch { id, .. } if id != &video.id) {
                    tab.route = Route::Watch { id: video.id.clone(), playlist: None, start: None };
                }
                tab.playback = Some((video.id.clone(), playback.queue.clone(), playback.queue_pos, playback.time));
            }
            player.update(cx, |p, cx| p.release_tab_engine(cx));
        }
    }

    pub fn close_tab(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.tabs.len() < 2 || index >= self.tabs.len() || self.tabs[index].pinned {
            return;
        }
        if index == self.active_tab {
            // show the neighbour first, then drop this one
            let to = if index + 1 < self.tabs.len() { index + 1 } else { index - 1 };
            self.switch_tab(to, window, cx);
        }
        self.bg_tab_run = 0;
        let tab = self.tabs.remove(index);
        let closed_video = tab.playback.as_ref().map(|(id, ..)| id.clone());
        let had_own_player = tab.player.is_some();
        if let Some(player) = tab.player {
            if crate::ui::pip::owner(cx).as_ref() == Some(&player)
                && let Some(pip) = crate::ui::pip::handle(cx) {
                    let _ = pip.update(cx, |_, window, cx| crate::ui::pip::close(window, cx));
                }
            player.update(cx, |p, cx| p.release_tab_engine(cx));
        }
        // A shared player has no player on the tab: when the closed tab owned the
        // video still showing in the mini player, stop that video too.
        if !had_own_player {
            let playing = player(cx).read(cx).video.as_ref().map(|v| v.id.clone());
            if stops_closed_tab(
                store::settings_snapshot().miniplayer_on_leave,
                &self.route,
                closed_video.as_deref(),
                playing.as_deref(),
            ) {
                self.stop_shared_video(cx);
            }
        }
        if index < self.active_tab {
            self.active_tab -= 1;
        }
        self.record_session();
        cx.notify();
    }

    fn cycle_tab(&mut self, step: isize, window: &mut Window, cx: &mut Context<Self>) {
        let n = self.tabs.len() as isize;
        if n > 1 {
            let i = (self.active_tab as isize + step).rem_euclid(n) as usize;
            self.switch_tab(i, window, cx);
        }
    }

    /// Reorders a tab inside this window.
    fn move_tab(&mut self, tab_id: u64, to_index: usize, cx: &mut Context<Self>) {
        let Some(from) = self.tabs.iter().position(|t| t.id == tab_id) else {
            return;
        };
        let to = to_index.min(self.tabs.len().saturating_sub(1));
        if from == to {
            return;
        }
        let active_id = self.tabs[self.active_tab].id;
        self.bg_tab_run = 0;
        let tab = self.tabs.remove(from);
        self.tabs.insert(to, tab);
        if let Some(new_active) = self.tabs.iter().position(|t| t.id == active_id) {
            self.active_tab = new_active;
        }
        self.save_pinned_tabs();
        cx.notify();
    }

    /// Extracts a live `TransferredTab` (preserving page state, history, and playing video)
    /// and returns `(transferred, should_close_window)`.
    fn take_tab_for_transfer(&mut self, tab_id: u64, window: &mut Window, cx: &mut Context<Self>) -> Option<(TransferredTab, bool)> {
        let idx = self.tabs.iter().position(|t| t.id == tab_id)?;
        let is_active = idx == self.active_tab;
        let route = if is_active { self.route.clone() } else { self.tabs[idx].route.clone() };
        let incognito = self.tabs[idx].incognito;
        let is_media = matches!(route, Route::Watch { .. } | Route::Shorts(_));

        if self.tabs.len() <= 1 {
            // Closing this window: hand over the live page, history, and player directly!
            let moved_player = if self.independent_tab_playback {
                self.tabs[idx].player.take().or_else(|| is_media.then(|| self.window_player.clone()))
            } else if is_media || self.window_player.read(cx).video.is_some() {
                Some(self.window_player.clone())
            } else {
                None
            };
            let transferred = TransferredTab {
                route,
                page: Some(self.page.clone()),
                history: std::mem::take(&mut self.history),
                forward: std::mem::take(&mut self.forward),
                playback: self.tabs[idx].playback.take(),
                incognito,
                player: moved_player,
            };
            return Some((transferred, true));
        }

        if is_active {
            let live_page = self.page.clone();
            let live_history = std::mem::take(&mut self.history);
            let live_forward = std::mem::take(&mut self.forward);
            let moved_player = if self.independent_tab_playback {
                self.tabs[idx].player.take()
            } else if is_media {
                // Keep playback running seamlessly in the destination window; give this window a fresh player.
                let cur_p = self.window_player.clone();
                let fresh_p = new_tab_player(cx);
                self.bind_window_player(fresh_p, cx);
                Some(cur_p)
            } else {
                None
            };
            let to = if idx + 1 < self.tabs.len() { idx + 1 } else { idx - 1 };
            self.switch_tab(to, window, cx);
            let removed_idx = self.tabs.iter().position(|t| t.id == tab_id)?;
            let mut removed = self.tabs.remove(removed_idx);
            if removed_idx < self.active_tab {
                self.active_tab -= 1;
            }
            self.save_pinned_tabs();
            cx.notify();
            return Some((
                TransferredTab {
                    route,
                    page: Some(live_page),
                    history: live_history,
                    forward: live_forward,
                    playback: removed.playback.take(),
                    incognito,
                    player: moved_player,
                },
                false,
            ));
        }

        // Background tab: remove directly and preserve its cached live page/history/player.
        self.bg_tab_run = 0;
        let tab = self.tabs.remove(idx);
        if idx < self.active_tab {
            self.active_tab -= 1;
        }
        self.save_pinned_tabs();
        cx.notify();
        Some((
            TransferredTab {
                route: tab.route,
                page: tab.page,
                history: tab.history,
                forward: tab.forward,
                playback: tab.playback,
                incognito: tab.incognito,
                player: tab.player,
            },
            false,
        ))
    }

    /// Inserts a live `TransferredTab` into this window without reloading its page or stopping playback.
    fn insert_transferred_tab(&mut self, transferred: TransferredTab, target_index: Option<usize>, window: &mut Window, cx: &mut Context<Self>) {
        if self.tabs.len() >= MAX_TABS {
            toast(cx, tf!("You can have up to {0} tabs open", MAX_TABS));
            return;
        }
        let id = self.next_tab_id;
        self.next_tab_id += 1;
        let at = target_index.unwrap_or(self.tabs.len()).min(self.tabs.len());
        let mut tab = if transferred.incognito {
            Tab::new_incognito(id, transferred.route)
        } else {
            Tab::new(id, transferred.route, false)
        };
        tab.page = transferred.page;
        tab.history = transferred.history;
        tab.forward = transferred.forward;
        tab.playback = transferred.playback;
        self.tabs.insert(at, tab);
        if at <= self.active_tab {
            self.active_tab += 1;
        }
        self.switch_tab_with_player(at, transferred.player, window, cx);
        window.activate_window();
    }

    /// Detaches a tab into its own new window (only when this window has ≥ 2 tabs),
    /// preserving its live page state and playback without reloading.
    fn detach_tab(&mut self, tab_id: u64, window: &mut Window, cx: &mut Context<Self>) {
        self.detach_tab_at(tab_id, None, window, cx);
    }

    fn detach_tab_at(&mut self, tab_id: u64, drop_screen_pos: Option<Point<Pixels>>, window: &mut Window, cx: &mut Context<Self>) {
        let _ = ACTIVE_TAB_DRAG.lock().take();
        if self.tabs.len() < 2 {
            return;
        }
        let Some((transferred, _)) = self.take_tab_for_transfer(tab_id, window, cx) else {
            return;
        };
        let (next_bounds, next_display) = if let Some(pos) = drop_screen_pos {
            let sz = window.window_bounds().get_bounds().size;
            (
                Some(WindowBounds::Windowed(Bounds::new(
                    point((pos.x - px(100.)).max(px(0.)), (pos.y - px(24.)).max(px(0.))),
                    sz,
                ))),
                None,
            )
        } else {
            let (b, d) = placement_matching_window(window, cx);
            (Some(b), d)
        };
        let mut payload = Some(transferred);
        window.defer(cx, move |_, cx| {
            if let Some(t) = payload.take() {
                open_window_with_tab(t, next_bounds, next_display, cx);
            }
        });
    }

    /// Starts a browser-style tab drag on mouse-down (activates the tab immediately;
    /// actual drag begins once the cursor moves past the 6px threshold).
    fn begin_tab_drag(&mut self, tab_id: u64, start_pos: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(idx) = self.tabs.iter().position(|t| t.id == tab_id) else {
            return;
        };
        if idx != self.active_tab {
            self.switch_tab(idx, window, cx);
        }
        let Some(cur_idx) = self.tabs.iter().position(|t| t.id == tab_id) else {
            return;
        };
        let route = if cur_idx == self.active_tab {
            self.route.clone()
        } else {
            self.tabs[cur_idx].route.clone()
        };
        let incognito = self.tabs[cur_idx].incognito;
        let label = Self::tab_label(&route, self.tabs[cur_idx].player.as_ref(), cx);
        let icon_name = Self::tab_icon(&route);
        *ACTIVE_TAB_DRAG.lock() = Some(TabDragState {
            source_window: self.window_id,
            source_app: cx.entity().downgrade(),
            tab_id,
            label,
            icon_name,
            incognito,
            start_pos,
            current_pos: start_pos,
            active: false,
            intent: TabDragIntent::Reorder,
        });
        window.refresh();
        cx.notify();
    }

    /// Updates an in-progress tab drag on every mouse move:
    /// - Live-reorders tabs horizontally inside the tab bar (like Chrome/Edge/Firefox)
    /// - Highlights another open window's tab bar with an exact insertion bar when hovering it
    /// - Switches to Detach intent when pulled out of the tab bar onto the desktop
    fn update_tab_drag(
        &mut self,
        pos: Point<Pixels>,
        pressed_button: Option<MouseButton>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if pressed_button != Some(MouseButton::Left) {
            self.finish_tab_drag(pos, window, cx);
            return;
        }
        let mut drag = {
            let guard = ACTIVE_TAB_DRAG.lock();
            match guard.as_ref() {
                Some(d) if d.source_window == self.window_id => d.clone(),
                _ => return,
            }
        };
        let prev_merge_app = match &drag.intent {
            TabDragIntent::Merge { target_app, .. } => target_app.upgrade(),
            _ => None,
        };
        drag.current_pos = pos;
        if !drag.active {
            let dx: f32 = (pos.x - drag.start_pos.x).into();
            let dy: f32 = (pos.y - drag.start_pos.y).into();
            if dx.abs() + dy.abs() <= 6.0 {
                *ACTIVE_TAB_DRAG.lock() = Some(drag);
                return;
            }
            drag.active = true;
        }

        let (_, target_hit) = find_target_window_under_cursor(self.window_id, pos, window, cx);
        let mut next_merge_app: Option<Entity<AppView>> = None;
        if let Some((target_wid, _target_handle, target_app, target_local)) = target_hit {
            let target_tabs_len = target_app.read(cx).tabs.len();
            if target_tabs_len < MAX_TABS {
                let insert_index = compute_tab_insert_index(target_wid, target_local, target_tabs_len);
                drag.intent = TabDragIntent::Merge {
                    target_window: target_wid,
                    target_app: target_app.downgrade(),
                    insert_index,
                };
                next_merge_app = Some(target_app);
            } else {
                drag.intent = TabDragIntent::Reorder;
            }
        } else {
            let vp = window.viewport_size();
            let (in_bar_band, swap_target) = TAB_RECTS.with(|r| {
                let r = r.borrow();
                let Some((strip_bounds, rects)) = r.get(&self.window_id) else {
                    let in_band = pos.y >= px(0.)
                        && pos.y <= px(56. + TAB_BAR_HEIGHT + 36.)
                        && pos.x >= px(-24.)
                        && pos.x <= vp.width + px(24.);
                    return (in_band, None);
                };
                let (top, bottom) = strip_bounds
                    .map(|sb| (sb.top() - px(24.), sb.bottom() + px(38.)))
                    .unwrap_or((px(0.), px(56. + TAB_BAR_HEIGHT + 38.)));
                let in_band = pos.y >= top && pos.y <= bottom && pos.x >= px(-24.) && pos.x <= vp.width + px(24.);
                let mut swap = None;
                if in_band
                    && let Some(cur_idx) = self.tabs.iter().position(|t| t.id == drag.tab_id) {
                        for (other_id, b) in rects {
                            if *other_id == drag.tab_id {
                                continue;
                            }
                            if let Some(other_idx) = self.tabs.iter().position(|t| t.id == *other_id) {
                                if other_idx < cur_idx && pos.x < b.center().x {
                                    swap = Some(other_idx);
                                    break;
                                }
                                if other_idx > cur_idx && pos.x > b.center().x {
                                    swap = Some(other_idx);
                                    break;
                                }
                            }
                        }
                    }
                (in_band, swap)
            });

            if in_bar_band {
                drag.intent = TabDragIntent::Reorder;
                if let Some(to_idx) = swap_target {
                    self.move_tab(drag.tab_id, to_idx, cx);
                }
            } else if self.tabs.len() > 1 {
                drag.intent = TabDragIntent::Detach;
            } else {
                drag.intent = TabDragIntent::Reorder;
            }
        }

        *ACTIVE_TAB_DRAG.lock() = Some(drag);
        if let Some(prev) = prev_merge_app
            && next_merge_app.as_ref() != Some(&prev) {
                prev.update(cx, |_, cx| cx.notify());
            }
        if let Some(next) = next_merge_app {
            next.update(cx, |_, cx| cx.notify());
        }
        window.refresh();
        cx.notify();
    }

    /// Completes a browser-style tab drag on mouse release (merge, detach, or finish reorder).
    fn finish_tab_drag(&mut self, pos: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(drag) = ACTIVE_TAB_DRAG.lock().take() else {
            return;
        };
        if drag.source_window != self.window_id {
            return;
        }
        if let TabDragIntent::Merge { target_app, .. } = &drag.intent
            && let Some(app) = target_app.upgrade() {
                app.update(cx, |_, cx| cx.notify());
            }
        window.refresh();
        cx.notify();
        if !drag.active {
            return;
        }

        // Re-check target window at exact release position so quick flicks land accurately.
        let (screen_pos, target_hit) = find_target_window_under_cursor(self.window_id, pos, window, cx);
        if let Some((target_wid, target_handle, target_app, target_local)) = target_hit {
            let target_tabs_len = target_app.read(cx).tabs.len();
            if target_tabs_len >= MAX_TABS {
                toast(cx, tf!("You can have up to {0} tabs open", MAX_TABS));
                return;
            }
            let insert_index = compute_tab_insert_index(target_wid, target_local, target_tabs_len);
            let Some((transferred, close_self)) = self.take_tab_for_transfer(drag.tab_id, window, cx) else {
                return;
            };
            let mut payload = Some(transferred);
            window.defer(cx, move |src_win, cx| {
                if let Some(t) = payload.take() {
                    let _ = target_handle.update(cx, |_, dst_win, cx| {
                        target_app.update(cx, |dst, cx| dst.insert_transferred_tab(t, Some(insert_index), dst_win, cx));
                    });
                }
                if close_self {
                    src_win.remove_window();
                }
            });
            return;
        }

        let vp = window.viewport_size();
        let outside_window = !Bounds::new(Point::default(), vp).contains(&pos);
        // On Wayland, when released outside this window while other Stream Tube windows exist,
        // wait briefly (~100ms) for the compositor's `wl_pointer::Enter` to land on another
        // Stream Tube window and claim the merge; if none claims it, detach into a new window.
        if is_wayland_window(window) && outside_window && main_window_count(cx) > 1 {
            let src_handle = window.window_handle();
            let src_app = cx.entity().downgrade();
            let tab_id = drag.tab_id;
            let can_detach = self.tabs.len() > 1;
            *PENDING_CROSS_WINDOW_DROP.lock() = Some(PendingCrossWindowDrop {
                source_window: self.window_id,
                source_handle: src_handle,
                source_app: src_app.clone(),
                tab_id,
                created_at: std::time::Instant::now(),
            });
            cx.spawn(async move |_, cx| {
                cx.background_executor().timer(std::time::Duration::from_millis(100)).await;
                let still_pending = {
                    let mut guard = PENDING_CROSS_WINDOW_DROP.lock();
                    if guard.as_ref().is_some_and(|p| p.tab_id == tab_id) {
                        guard.take()
                    } else {
                        None
                    }
                };
                if still_pending.is_some() && can_detach {
                    cx.update(|cx| {
                        let _ = src_handle.update(cx, |_, w, cx| {
                            if let Some(app) = src_app.upgrade() {
                                app.update(cx, |a, cx| a.detach_tab_at(tab_id, None, w, cx));
                            }
                        });
                    });
                }
            })
            .detach();
            return;
        }

        // Detach into a new window at the drop position if pulled out of the tab bar.
        let should_detach = matches!(drag.intent, TabDragIntent::Detach) || {
            let below_bar = TAB_RECTS.with(|r| {
                let bottom = r
                    .borrow()
                    .get(&self.window_id)
                    .and_then(|(sb, _)| sb.map(|b| b.bottom() + px(38.)))
                    .unwrap_or(px(56. + TAB_BAR_HEIGHT + 38.));
                pos.y > bottom
            });
            outside_window || below_bar
        };
        if should_detach && self.tabs.len() > 1 {
            self.detach_tab_at(drag.tab_id, Some(screen_pos), window, cx);
        }
    }

    /// Claims a Wayland cross-window tab drop when the pointer enters this window right after release.
    fn claim_pending_drop(&mut self, pending: PendingCrossWindowDrop, local_pos: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        if self.tabs.len() >= MAX_TABS {
            toast(cx, tf!("You can have up to {0} tabs open", MAX_TABS));
            return;
        }
        let Some(src_app) = pending.source_app.upgrade() else {
            return;
        };
        let insert_index = compute_tab_insert_index(self.window_id, local_pos, self.tabs.len());
        let src_handle = pending.source_handle;
        let tab_id = pending.tab_id;
        let extracted = src_handle
            .update(cx, |_, src_win, cx| {
                src_app.update(cx, |src, cx| src.take_tab_for_transfer(tab_id, src_win, cx))
            })
            .ok()
            .flatten();
        let Some((transferred, close_source)) = extracted else {
            return;
        };
        self.insert_transferred_tab(transferred, Some(insert_index), window, cx);
        if close_source {
            window.defer(cx, move |_, cx| {
                let _ = src_handle.update(cx, |_, w, _| w.remove_window());
            });
        }
    }

    /// Merges all tabs from every other open main window into this window without reloading them.
    fn merge_other_windows(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let others: Vec<(WindowId, AnyWindowHandle, Entity<AppView>)> = cx
            .try_global::<WindowRegistry>()
            .map(|reg| {
                reg.windows
                    .iter()
                    .filter(|(wid, _, _)| *wid != self.window_id)
                    .filter_map(|(wid, handle, weak)| weak.upgrade().map(|e| (*wid, *handle, e)))
                    .collect()
            })
            .unwrap_or_default();
        if others.is_empty() {
            return;
        }
        let mut to_close = Vec::new();
        for (_, handle, other_app) in others {
            let tab_ids: Vec<u64> = other_app.read(cx).tabs.iter().map(|t| t.id).collect();
            let mut moved_all = true;
            for tid in tab_ids {
                if self.tabs.len() >= MAX_TABS {
                    moved_all = false;
                    break;
                }
                let extracted = handle
                    .update(cx, |_, src_win, cx| {
                        other_app.update(cx, |src, cx| src.take_tab_for_transfer(tid, src_win, cx))
                    })
                    .ok()
                    .flatten();
                if let Some((transferred, _)) = extracted {
                    let id = self.next_tab_id;
                    self.next_tab_id += 1;
                    let mut tab = if transferred.incognito {
                        Tab::new_incognito(id, transferred.route)
                    } else {
                        Tab::new(id, transferred.route, false)
                    };
                    tab.page = transferred.page;
                    tab.history = transferred.history;
                    tab.forward = transferred.forward;
                    tab.playback = transferred.playback;
                    if self.independent_tab_playback {
                        tab.player = transferred.player;
                    }
                    self.tabs.push(tab);
                }
            }
            if moved_all {
                to_close.push(handle);
            }
        }
        if !to_close.is_empty() {
            window.defer(cx, move |_, cx| {
                for handle in to_close {
                    let _ = handle.update(cx, |_, w, _| w.remove_window());
                }
            });
        }
        cx.notify();
    }

    /// A short name for a tab's page.
    /// A tab's label. A background tab's video isn't the one playing, and a channel
    /// may not be subscribed: both fall back to the titles seen this session (#386).
    fn tab_label(route: &Route, tab_player: Option<&Entity<Player>>, cx: &App) -> String {
        match route {
            Route::Watch { id, .. } => {
                let playing = |p: &Entity<Player>| {
                    p.read(cx).video.as_ref().filter(|v| &v.id == id && !v.title.is_empty()).map(|v| v.title.clone())
                };
                let title = playing(&player(cx)).or_else(|| tab_player.and_then(playing));
                if let Some(title) = &title {
                    remember_title(id, title);
                }
                title.or_else(|| known_title(id)).unwrap_or_else(|| t("Video").into())
            }
            Route::Channel(id) => store::subscriptions()
                .into_iter()
                .find(|s| &s.channel_id == id)
                .map(|s| s.name)
                .or_else(|| known_title(id))
                .unwrap_or_else(|| t("Channel").into()),
            r => r.title(),
        }
    }

    fn tab_icon(route: &Route) -> &'static str {
        match route {
            Route::Home | Route::Explore(_) => "house",
            Route::Shorts(_) => "zap",
            Route::Subscriptions | Route::Channels => "tv",
            Route::History => "history",
            Route::Library | Route::LocalPlaylist(_) | Route::Playlist(_) => "list-video",
            Route::Search(_) => "search",
            Route::Channel(_) => "circle-user",
            Route::Watch { .. } => "play",
            Route::Settings => "settings",
            Route::Downloads => "download",
            Route::Offline => "database",
        }
    }

    fn save_pinned_tabs(&self) {
        let pinned: Vec<Route> = self
            .tabs
            .iter()
            .enumerate()
            .filter(|(_, t)| t.pinned && !t.incognito)
            .map(|(i, t)| if i == self.active_tab { self.route.clone() } else { t.route.clone() })
            .collect();
        store::kv_set("pinned_tabs", &serde_json::to_string(&pinned).unwrap_or_default());
    }

    fn toggle_pin_tab(&mut self, index: usize, cx: &mut Context<Self>) {
        if let Some(tab) = self.tabs.get_mut(index) {
            if tab.incognito {
                return;
            }
            tab.pinned = !tab.pinned;
            self.save_pinned_tabs();
            self.record_session();
            cx.notify();
        }
    }

    fn tab_bar_visible(&self, cx: &App) -> bool {
        self.tabs.len() >= 2
            || self.tabs.iter().any(|t| t.incognito)
            || main_window_count(cx) >= 2
            || store::settings_snapshot().always_show_tab_bar
    }

    fn render_tabs(&mut self, _window: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let this_window = self.window_id;
        if !self.tab_bar_visible(cx) {
            TAB_RECTS.with(|r| {
                r.borrow_mut().remove(&this_window);
            });
            return None;
        }
        TAB_RECTS.with(|r| {
            let mut map = r.borrow_mut();
            let entry = map.entry(this_window).or_insert_with(|| (None, Vec::new()));
            entry.1.clear();
        });
        let p = pal(cx);
        let can_detach = self.tabs.len() > 1;
        let has_other_windows = main_window_count(cx) > 1;
        let dragging_id = dragging_tab_id(this_window);
        let merge_insert = merge_target_for_window(this_window);
        let mut strip = div()
            .id("tabs")
            .relative()
            .flex()
            .flex_none()
            .items_center()
            .gap_1()
            .h(rems(TAB_BAR_HEIGHT / 16.0))
            .px_3()
            .bg(if merge_insert.is_some() { p.accent.opacity(0.10) } else { p.bg })
            .border_b_1()
            .border_color(if merge_insert.is_some() { p.accent } else { p.border })
            .overflow_x_scroll()
            .child(
                canvas(
                    move |bounds, _, _| {
                        TAB_RECTS.with(|r| {
                            let mut map = r.borrow_mut();
                            let entry = map.entry(this_window).or_insert_with(|| (None, Vec::new()));
                            entry.0 = Some(bounds);
                        });
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .inset_0(),
            );
        let drop_bar = || {
            div()
                .flex_none()
                .w(px(3.))
                .h(rems(1.625))
                .rounded_full()
                .bg(p.accent)
        };
        for i in 0..self.tabs.len() {
            if merge_insert == Some(i) {
                strip = strip.child(drop_bar());
            }
            let active = i == self.active_tab;
            let pinned = self.tabs[i].pinned;
            let incognito = self.tabs[i].incognito;
            let route = if active { self.route.clone() } else { self.tabs[i].route.clone() };
            let id = self.tabs[i].id;
            let is_being_dragged = dragging_id == Some(id);
            let label = Self::tab_label(&route, self.tabs[i].player.as_ref(), cx);
            let icon_name = Self::tab_icon(&route);
            let incog_color: Hsla = rgb(0xa855f7).into();
            strip = strip.child(
                div()
                    .id(("tab", id))
                    .relative()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap_2()
                    .h(rems(1.875))
                    .pl_3()
                    .pr_1()
                    .w(if pinned { rems(10.) } else { rems(12.5) })
                    .rounded_lg()
                    .cursor_pointer()
                    .when(is_being_dragged, |d| d.opacity(0.35))
                    .when(active && !incognito, |d| d.bg(p.surface2))
                    .when(active && incognito, |d| d.bg(incog_color.opacity(0.16)).border_1().border_color(incog_color.opacity(0.5)))
                    .when(!active && incognito, |d| d.bg(incog_color.opacity(0.06)).hover(|d| d.bg(incog_color.opacity(0.14))))
                    .when(!active && !incognito, |d| d.hover(|d| d.bg(p.hover)))
                    .child(
                        canvas(
                            move |bounds, _, _| {
                                TAB_RECTS.with(|r| {
                                    let mut map = r.borrow_mut();
                                    let entry = map.entry(this_window).or_insert_with(|| (None, Vec::new()));
                                    entry.1.push((id, bounds));
                                });
                            },
                            |_, _, _, _| {},
                        )
                        .absolute()
                        .inset_0(),
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, ev: &MouseDownEvent, window, cx| {
                            cx.stop_propagation();
                            this.begin_tab_drag(id, ev.position, window, cx);
                        }),
                    )
                    // middle click closes (unless pinned), like a browser tab
                    .on_mouse_down(
                        MouseButton::Middle,
                        cx.listener(move |this, _, window, cx| {
                            if let Some(i) = this.tabs.iter().position(|t| t.id == id) {
                                this.close_tab(i, window, cx);
                            }
                        }),
                    )
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, ev: &MouseDownEvent, window, cx| {
                            cx.stop_propagation();
                            let can_close = !pinned && this.tabs.len() > 1;
                            let mut items = Vec::new();
                            if !incognito {
                                items.push(MenuItem::new(
                                    "pin",
                                    t(if pinned { "Unpin tab" } else { "Pin tab" }),
                                    move |window, cx| {
                                        if let Some(app) = app_for_window(window, cx) {
                                            app.update(cx, |a, cx| {
                                                if let Some(idx) = a.tabs.iter().position(|t| t.id == id) {
                                                    a.toggle_pin_tab(idx, cx);
                                                }
                                            });
                                        }
                                    },
                                ));
                            }
                            if can_detach {
                                items.push(MenuItem::new("app-window", t("Move tab to new window"), move |window, cx| {
                                    if let Some(app) = app_for_window(window, cx) {
                                        app.update(cx, |a, cx| a.detach_tab(id, window, cx));
                                    }
                                }));
                            }
                            if has_other_windows {
                                items.push(MenuItem::new("app-window", t("Merge all windows"), move |window, cx| {
                                    if let Some(app) = app_for_window(window, cx) {
                                        app.update(cx, |a, cx| a.merge_other_windows(window, cx));
                                    }
                                }));
                            }
                            if can_close {
                                items.push(MenuItem::new("x", t("Close tab"), move |window, cx| {
                                    if let Some(app) = app_for_window(window, cx) {
                                        app.update(cx, |a, cx| {
                                            if let Some(idx) = a.tabs.iter().position(|t| t.id == id) {
                                                a.close_tab(idx, window, cx);
                                            }
                                        });
                                    }
                                }));
                            }
                            if !items.is_empty() {
                                open_menu(ev.position, items, window, cx);
                            }
                        }),
                    )
                    .child(
                        icon(if incognito { "incognito" } else { icon_name })
                            .size_4()
                            .text_color(if incognito {
                                incog_color
                            } else if active {
                                p.accent
                            } else {
                                p.text2
                            }),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_sm()
                            .text_color(if active { p.text } else { p.text2 })
                            .child(label),
                    )
                    .when(pinned, |d| {
                        d.child(
                            div()
                                .flex()
                                .flex_none()
                                .items_center()
                                .justify_center()
                                .size(px(22.))
                                .child(icon("pin").size_3p5().text_color(p.accent)),
                        )
                    })
                    .when(!pinned, |d| {
                        d.child(
                            div()
                                .id(("tab-close", id))
                                .flex()
                                .flex_none()
                                .items_center()
                                .justify_center()
                                .size(px(22.))
                                .rounded_md()
                                .hover(|d| d.bg(p.hover))
                                .child(icon("x").size_3p5().text_color(p.text2))
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    cx.stop_propagation();
                                    if let Some(i) = this.tabs.iter().position(|t| t.id == id) {
                                        this.close_tab(i, window, cx);
                                    }
                                })),
                        )
                    }),
            );
        }
        if merge_insert.is_some_and(|idx| idx >= self.tabs.len()) {
            strip = strip.child(drop_bar());
        }
        strip = strip
            .child(
                div()
                    .id("tab-new")
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .size(px(30.))
                    .rounded_lg()
                    .cursor_pointer()
                    .hover(|d| d.bg(p.hover))
                    .tooltip(|window, cx| Tooltip::new(t("New tab")).build(window, cx))
                    .child(icon("plus").size_4().text_color(p.text2))
                    .on_click(cx.listener(|this, _, window, cx| this.new_normal_tab(Route::Home, true, window, cx))),
            )
            .child(
                div()
                    .id("tab-new-incognito")
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .size(px(30.))
                    .rounded_lg()
                    .cursor_pointer()
                    .hover(|d| d.bg(p.hover))
                    .tooltip(|window, cx| Tooltip::new(t("New incognito tab")).build(window, cx))
                    .child(icon("incognito").size_4().text_color(rgb(0xa855f7)))
                    .on_click(cx.listener(|this, _, window, cx| this.new_incognito_tab(Route::Home, true, window, cx))),
            );
        Some(strip.into_any_element())
    }

    pub fn back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.back_inner(false, window, cx);
    }

    /// `keep_playing` is set only by the explicit Miniplayer action, which must
    /// still minimize even when automatic minimization is turned off.
    fn back_inner(&mut self, keep_playing: bool, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((r, p)) = self.history.pop() {
            self.bg_tab_run = 0;
            crate::ui::slot::clear_slot(window, cx);
            let cur_r = std::mem::replace(&mut self.route, r);
            let cur_p = std::mem::replace(&mut self.page, p);
            pause_short_on_leave(&cur_r, &self.route, cx);
            self.note_video_page();
            if !keep_playing {
                let new_route = self.route.clone();
                self.stop_on_leave(&cur_r, &new_route, cx);
            }
            if let Route::Watch { id, .. } = &cur_r {
                let id = id.clone();
                self.remember_tab_video(&id, cx);
            }
            self.forward.push((cur_r, cur_p));
            if cx.global::<UiState>().fullscreen && !matches!(self.route, Route::Watch { .. } | Route::Shorts(_)) {
                toggle_fullscreen(window, cx);
            }
            // If we return to a watch page for a different video than is playing, rebuild it
            if let Route::Watch { id, .. } = &self.route {
                let playing = player(cx).read(cx).video.as_ref().map(|v| v.id.clone());
                if playing.as_deref() != Some(id.as_str()) {
                    self.page = build_page(&self.route.clone(), window, cx);
                }
            }
            self.record_session();
            window.set_window_title(&format!("{} - Stream Tube", self.route.title()));
            cx.notify();
        }
    }

    pub fn forward(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((r, p)) = self.forward.pop() {
            self.bg_tab_run = 0;
            crate::ui::slot::clear_slot(window, cx);
            let cur_r = std::mem::replace(&mut self.route, r);
            let cur_p = std::mem::replace(&mut self.page, p);
            pause_short_on_leave(&cur_r, &self.route, cx);
            self.note_video_page();
            let new_route = self.route.clone();
            self.stop_on_leave(&cur_r, &new_route, cx);
            if let Route::Watch { id, .. } = &cur_r {
                let id = id.clone();
                self.remember_tab_video(&id, cx);
            }
            self.history.push((cur_r, cur_p));
            if cx.global::<UiState>().fullscreen && !matches!(self.route, Route::Watch { .. } | Route::Shorts(_)) {
                toggle_fullscreen(window, cx);
            }
            if let Route::Watch { id, .. } = &self.route {
                let playing = player(cx).read(cx).video.as_ref().map(|v| v.id.clone());
                if playing.as_deref() != Some(id.as_str()) {
                    self.page = build_page(&self.route.clone(), window, cx);
                }
            }
            self.record_session();
            window.set_window_title(&format!("{} - Stream Tube", self.route.title()));
            cx.notify();
        }
    }

    fn all_suggestions(&self) -> Vec<String> {
        let mut v = self.history_suggestions.clone();
        for s in &self.suggestions {
            if !v.contains(s) {
                v.push(s.clone());
            }
        }
        v.truncate(14);
        v
    }

    fn update_suggestions(&mut self, q: String, cx: &mut Context<Self>) {
        self.show_suggestions = true;
        self.history_suggestions = if crate::incognito::active() {
            Vec::new()
        } else {
            store::search_history(&q, if q.is_empty() { 10 } else { 4 })
        };
        self.suggestion_serial += 1;
        let serial = self.suggestion_serial;
        if q.trim().is_empty() || q.contains("youtu") {
            self.suggestions.clear();
            cx.notify();
            return;
        }
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(std::time::Duration::from_millis(150)).await;
            let still = this.update(cx, |a, _| a.suggestion_serial == serial).unwrap_or(false);
            if !still {
                return;
            }
            let res = blocking(move || innertube::suggestions(&q).unwrap_or_default()).await;
            let _ = this.update(cx, |a, cx| {
                if a.suggestion_serial == serial {
                    a.suggestions = res;
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    fn submit_search(&mut self, q: String, window: &mut Window, cx: &mut Context<Self>) {
        let q = q.trim().to_string();
        if q.is_empty() {
            return;
        }
        self.show_suggestions = false;
        self.search_overlay_open = false;
        self.sel_suggestion = None;
        self.search.update(cx, |s, cx| s.set_value(q.clone(), window, cx));
        window.focus(&self.focus, cx);
        // Direct links (supports youtube.com, youtu.be, shorts, live, playlists, channels, t=1m30s, streamtube://)
        if let Some(route) = route_from_link(&q) {
            self.go(route, window, cx);
            return;
        }
        if q.contains("youtube.com/") || q.starts_with('@') {
            let url = if q.starts_with('@') { format!("https://www.youtube.com/{q}") } else { q.clone() };
            cx.spawn_in(window, async move |this, cx| {
                let r = blocking(move || innertube::resolve_url(&url)).await;
                let _ = this.update_in(cx, |a, window, cx| match r {
                    Ok(innertube::ResolvedUrl::Channel(id)) => a.go(Route::Channel(id), window, cx),
                    Ok(innertube::ResolvedUrl::Playlist(id)) => a.go(Route::Playlist(id), window, cx),
                    Ok(innertube::ResolvedUrl::Video(id)) => a.go(Route::Watch { id, playlist: None, start: None }, window, cx),
                    Err(e) => toast(cx, tf!("Could not open link: {0}", crate::ui::friendly_error(&e.to_string()))),
                });
            })
            .detach();
            return;
        }
        store::search_history_add(&q);
        self.go(Route::Search(q), window, cx);
    }

    /// Opens the "Open YouTube link" dialog directly from inside an `AppView` method
    /// (avoids re-entrant `app.update` when triggered by `Ctrl+O`).
    fn show_open_link_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let initial = clipboard_youtube_link(cx);
        let d = open_link_prompt();
        self.dialog_input.update(cx, |i, cx| i.set_value(initial, window, cx));
        if let Dialog::TextPrompt { placeholder, .. } = &d {
            self.dialog_input.update(cx, |input, cx| input.set_placeholder(t(placeholder).to_string(), window, cx));
            let fh = self.dialog_input.read(cx).focus_handle(cx);
            window.focus(&fh, cx);
        }
        self.dialog = Some(d);
        cx.notify();
    }

    /// Opens a YouTube URL (video, Shorts, live, playlist, channel, @handle, streamtube://)
    /// or a bare 11-character YouTube video ID.
    fn open_youtube_link(&mut self, raw: String, window: &mut Window, cx: &mut Context<Self>) {
        let q = raw.trim().to_string();
        if q.is_empty() {
            return;
        }
        if let Some(route) = route_from_link(&q) {
            self.go(route, window, cx);
            return;
        }
        if q.len() == 11 && q.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-') {
            self.go(Route::Watch { id: q, playlist: None, start: None }, window, cx);
            return;
        }
        if q.contains("youtube.com/") || q.starts_with('@') {
            let url = if q.starts_with('@') { format!("https://www.youtube.com/{q}") } else { q };
            cx.spawn_in(window, async move |this, cx| {
                let r = blocking(move || innertube::resolve_url(&url)).await;
                let _ = this.update_in(cx, |a, window, cx| match r {
                    Ok(innertube::ResolvedUrl::Channel(id)) => a.go(Route::Channel(id), window, cx),
                    Ok(innertube::ResolvedUrl::Playlist(id)) => a.go(Route::Playlist(id), window, cx),
                    Ok(innertube::ResolvedUrl::Video(id)) => a.go(Route::Watch { id, playlist: None, start: None }, window, cx),
                    Err(e) => toast(cx, tf!("Could not open link: {0}", crate::ui::friendly_error(&e.to_string()))),
                });
            })
            .detach();
            return;
        }
        toast(cx, t("Please enter a valid YouTube link"));
    }

    /// Reloads the current page (the watch page keeps the player going).
    pub fn refresh(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        cx.set_global(OpenMenu(None));
        if let Route::Watch { id, playlist, .. } = self.route.clone() {
            let t = player(cx).read(cx).time;
            self.route = Route::Watch { id, playlist, start: Some(t) };
        }
        self.page = build_page(&self.route, window, cx);
        cx.notify();
    }

    fn render_dl_button(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let p = pal(cx);
        let (active, prog) = crate::downloads::summary(cx);
        let open = self.dl_panel;
        let mut btn = div()
            .id("dl")
            .relative()
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size_10()
            .rounded_full()
            .cursor_pointer()
            .when(open, |d| d.bg(p.hover))
            .hover(move |s| s.bg(p.hover))
            .on_click(cx.listener(|this, _, _, cx| {
                this.dl_panel ^= true;
                cx.notify();
            }));
        if active > 0 {
            btn = btn
                .child(
                    icon("arrow-down-to-line").size_5().text_color(p.accent).with_animation(
                        "dl-bob",
                        Animation::new(std::time::Duration::from_millis(1100)).repeat().with_easing(pulsating_between(0.35, 1.0)),
                        |svg, d| svg.opacity(d),
                    ),
                )
                // progress track under the icon
                .child(
                    div()
                        .absolute()
                        .left(px(9.))
                        .right(px(9.))
                        .bottom(px(5.))
                        .h(px(3.))
                        .rounded_full()
                        .bg(p.border)
                        .child(div().h_full().rounded_full().bg(p.accent).w(relative(prog.clamp(0.04, 1.0)))),
                )
                .child(
                    div()
                        .absolute()
                        .top(px(1.))
                        .right(px(0.))
                        .min_w(px(16.))
                        .h(px(16.))
                        .px(px(4.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded_full()
                        .bg(p.accent)
                        .text_size(px(10.))
                        .font_weight(FontWeight::BOLD)
                        .text_color(white())
                        .child(active.to_string())
                        .with_animation(
                            SharedString::from(format!("dl-badge-{active}")),
                            Animation::new(std::time::Duration::from_millis(350)).with_easing(ease_out_quint()),
                            |d, t| d.opacity(t),
                        ),
                );
        } else {
            btn = btn.child(icon("download").text_color(p.text));
        }
        btn.into_any_element()
    }

    fn render_dl_panel(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.dl_panel {
            return None;
        }
        use crate::downloads::{self, JobStatus};
        let p = pal(cx);
        let radius = rems(0.375 * thumbnail_corner_scale());
        let mut jobs = cx.try_global::<downloads::Downloads>().map(|d| d.jobs.lock().clone()).unwrap_or_default();
        jobs.reverse();
        let small_btn = |id: SharedString, ic: &'static str, tip: &'static str| {
            let _ = tip;
            div()
                .id(id)
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .size_7()
                .rounded_full()
                .cursor_pointer()
                .hover(move |s| s.bg(p.hover))
                .child(icon(ic).size_4().text_color(p.text2))
        };
        let mut list = div().id("dlp-list").w_full().min_w_0().flex().flex_col().max_h(px(420.)).overflow_y_scroll().py_1();
        if jobs.is_empty() {
            list = list.child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap_2()
                    .py_8()
                    .child(icon("download").size_8().text_color(p.text3))
                    .child(div().text_sm().text_color(p.text2).child(t("No downloads yet"))),
            );
        }
        for j in jobs.iter().take(50) {
            let id = j.id;
            let title = if j.video.title.is_empty() { j.video.id.clone() } else { j.video.title.clone() };
            let (line, color, running) = match &j.status {
                JobStatus::Queued => (t("Waiting…").to_string(), p.text2, true),
                JobStatus::Running => (format!("{:.0}%{}", j.progress * 100.0, j.detail.split("at").nth(1).map(|s| format!(", {}", s.trim())).unwrap_or_default()), p.text2, true),
                JobStatus::Done(path) => (
                    std::fs::metadata(path).map(|m| tf!("{0} MB, {1}", format_args!("{:.1}", m.len() as f64 / 1e6), j.format)).unwrap_or_else(|_| t("File missing").into()),
                    p.text2,
                    false,
                ),
                JobStatus::Failed(e) => (tf!("Failed: {0}", e), rgb(0xff4e45).into(), false),
                JobStatus::Cancelled => (t("Cancelled").into(), p.text2, false),
            };
            let done_path = if let JobStatus::Done(pth) = &j.status { Some(pth.clone()) } else { None };
            let open_path = done_path.clone();
            let mut row = div()
                .id(SharedString::from(format!("dlp-{id}")))
                .w_full()
                .min_w_0()
                .flex()
                .items_center()
                .gap_2p5()
                .px_3()
                .py_2()
                .rounded_lg()
                .hover(move |s| s.bg(p.hover))
                .when(open_path.is_some(), |d| d.cursor_pointer())
                .on_click(move |_, _, cx| {
                    if let Some(pth) = &open_path {
                        downloads::open_file(pth, cx);
                    }
                })
                .child(
                    div()
                        .flex_none()
                        .w(px(72.))
                        .h(px(40.))
                        .rounded(radius)
                        .overflow_hidden()
                        .bg(p.chip)
                        .child(img(j.video.thumbnail.clone()).size_full().aspect_ratio(72. / 40.).rounded(radius).object_fit(ObjectFit::Cover)),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_w_0()
                        .gap_0p5()
                        .child(div().text_sm().font_weight(FontWeight::MEDIUM).text_color(p.text).truncate().child(title))
                        .child(div().text_xs().text_color(color).truncate().child(line))
                        .when(running, |d| {
                            d.child(
                                div()
                                    .mt_1()
                                    .h(px(3.))
                                    .w_full()
                                    .rounded_full()
                                    .bg(p.border)
                                    .child(div().h_full().rounded_full().bg(p.accent).w(relative(j.progress.clamp(0.02, 1.0)))),
                            )
                        }),
                );
            if running {
                row = row.child(small_btn(SharedString::from(format!("dlp-c-{id}")), "x", "Cancel").on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    downloads::cancel(id, cx)
                }));
            } else {
                if let Some(pth) = done_path.clone() {
                    row = row.child(small_btn(SharedString::from(format!("dlp-f-{id}")), "folder-open", t("Show in folder")).on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        reveal_in_folder(&pth, cx);
                    }));
                    row = row.child(small_btn(SharedString::from(format!("dlp-d-{id}")), "trash-2", t("Delete file")).on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        downloads::delete_file(id, cx)
                    }));
                }
                row = row.child(small_btn(SharedString::from(format!("dlp-r-{id}")), "x", t("Remove from list")).on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    downloads::remove(id, cx)
                }));
            }
            list = list.child(row);
        }
        let footer_btn = |id: &'static str, label: &'static str| {
            div()
                .id(id)
                .px_3()
                .py_1p5()
                .rounded_full()
                .text_sm()
                .font_weight(FontWeight::MEDIUM)
                .text_color(p.link)
                .cursor_pointer()
                .hover(move |s| s.bg(p.hover))
                .child(t(label))
        };
        let has_finished = jobs.iter().any(|j| !matches!(j.status, JobStatus::Running | JobStatus::Queued));
        Some(
            deferred(
                div()
                    .absolute()
                    .inset_0()
                    .child(
                        div().id("dlp-scrim").absolute().inset_0().occlude().on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, _, cx| {
                                this.dl_panel = false;
                                cx.notify();
                            }),
                        ),
                    )
                    .child(
                        crate::ui::motion::popover_in(
                            "dlp-in",
                            div()
                                .id("dlp")
                                .occlude()
                                .absolute()
                                .top(px(52.))
                                .right_4()
                                .w(px(400.))
                                .max_w(relative(0.92))
                                .rounded_xl()
                                .bg(p.surface2)
                                .border_1()
                                .border_color(p.border)
                                .shadow_2xl()
                                .overflow_hidden()
                                .flex()
                                .flex_col()
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .justify_between()
                                        .gap_2()
                                        .px_4()
                                        .pt_3()
                                        .pb_2()
                                        .child(div().min_w_0().truncate().text_base().font_weight(FontWeight::SEMIBOLD).text_color(p.text).child(t("Downloads")))
                                        .when(has_finished, |d| {
                                            d.child(footer_btn("dlp-clear", "Clear list").flex_none().on_click(|_, _, cx| downloads::clear_history(cx)))
                                        }),
                                )
                                .child(list)
                                .child(
                                    div()
                                        .flex()
                                        .flex_wrap()
                                        .items_center()
                                        .justify_between()
                                        .gap_1()
                                        .px_2()
                                        .py_2()
                                        .border_t_1()
                                        .border_color(p.border)
                                        .child(footer_btn("dlp-folder", "Open folder").on_click(|_, _, _| {
                                            let d = store::settings_snapshot().download_dir.clone();
                                            let _ = std::fs::create_dir_all(&d);
                                            let _ = open::that(d);
                                        }))
                                        .child(footer_btn("dlp-page", "Open downloads page").on_click(cx.listener(|this, _, window, cx| {
                                            this.dl_panel = false;
                                            this.go(Route::Downloads, window, cx)
                                        }))),
                                ),
                        ),
                    ),
            )
            .with_priority(3)
            .into_any_element(),
        )
    }

    // ───── keyboard ─────

    fn capture_fullscreen_escape(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if ev.keystroke.key == "escape" && has_tab_drag_for(self.window_id) {
            cancel_tab_drag(cx);
            window.refresh();
            cx.stop_propagation();
            return;
        }
        if ev.keystroke.key == "escape"
            && cx.global::<UiState>().fullscreen
            && !self.dl_panel
            && self.dialog.is_none()
            && cx.global::<OpenMenu>().0.is_none()
        {
            exit_fullscreen(window, cx);
            cx.stop_propagation();
        }
    }

    fn on_key_up(&mut self, ev: &KeyUpEvent, _window: &mut Window, cx: &mut Context<Self>) {
        if ev.keystroke.key != "space" || !std::mem::take(&mut self.space_down) {
            return;
        }
        player(cx).update(cx, |pl, cx| {
            if pl.boost.is_some() {
                pl.end_boost();
            } else {
                pl.toggle_pause_with_feedback(cx);
            }
            cx.notify();
        });
    }

    /// Ctrl + + / -: move interface scale one `UI_SCALE_STEP`; stops at the bounds.
    fn adjust_ui_scale(&mut self, steps: i32, window: &mut Window, cx: &mut Context<Self>) {
        store::update_settings(|s| s.ui_scale = store::ui_scale_step(s.ui_scale, steps));
        crate::ui::apply_theme(Some(window), cx);
        cx.refresh_windows();
    }

    /// Ctrl + 0: reset interface scale to `UI_SCALE_DEFAULT`.
    fn reset_ui_scale(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        store::update_settings(|s| s.ui_scale = store::UI_SCALE_DEFAULT);
        crate::ui::apply_theme(Some(window), cx);
        cx.refresh_windows();
    }

    fn on_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        use crate::shortcuts::{self, Action};
        let search_focused = self.search.read(cx).focus_handle(cx).is_focused(window);
        let dialog_focused = self.dialog_input.read(cx).focus_handle(cx).is_focused(window);
        let typing_other = window.focused(cx).map(|f| f != self.focus).unwrap_or(false);
        let typing = search_focused || dialog_focused || typing_other;
        let k = shortcut_key(&ev.keystroke.key);
        let m = &ev.keystroke.modifiers;
        let has_mod = m.control || m.alt;
        let settings = store::settings_snapshot();
        let sc = &settings.shortcuts;

        if (!typing || has_mod || k == "f5") && shortcuts::matches_event(sc, Action::Refresh, ev) {
            self.refresh(window, cx);
            return;
        }
        // tabs, sidebar, settings & UI scale
        if (!typing || has_mod) && shortcuts::matches_event(sc, Action::ToggleSidebar, ev) {
            if self.menu_is_drawer(window) {
                self.set_drawer_open(!self.drawer_open, cx);
            } else {
                self.toggle_sidebar(window, cx);
            }
            return;
        }
        if (!typing || has_mod) && shortcuts::matches_event(sc, Action::OpenSettings, ev) {
            if !matches!(self.route, Route::Settings) {
                self.go(Route::Settings, window, cx);
            }
            return;
        }
        if (!typing || has_mod) && shortcuts::matches_event(sc, Action::OpenLink, ev) {
            self.show_open_link_dialog(window, cx);
            return;
        }
        if (!typing || has_mod) && shortcuts::matches_event(sc, Action::NewWindow, ev) {
            open_new_window_from(Route::Home, false, window, cx);
            return;
        }
        if (!typing || has_mod) && shortcuts::matches_event(sc, Action::NewIncognitoTab, ev) {
            self.new_incognito_tab(Route::Home, true, window, cx);
            return;
        }
        if (!typing || has_mod) && shortcuts::matches_event(sc, Action::NewTab, ev) {
            self.new_normal_tab(Route::Home, true, window, cx);
            return;
        }
        if self.tabs.len() > 1 && (!typing || has_mod) && shortcuts::matches_event(sc, Action::CloseTab, ev) {
            self.close_tab(self.active_tab, window, cx);
            return;
        }
        if self.tabs.len() > 1 && (!typing || has_mod) && shortcuts::matches_event(sc, Action::PrevTab, ev) {
            self.cycle_tab(-1, window, cx);
            return;
        }
        if self.tabs.len() > 1 && (!typing || has_mod) && shortcuts::matches_event(sc, Action::NextTab, ev) {
            self.cycle_tab(1, window, cx);
            return;
        }
        let typed = ev.keystroke.key_char.as_deref().unwrap_or("");
        if (!typing || has_mod)
            && (shortcuts::matches_event(sc, Action::ZoomIn, ev)
                || (!shortcuts::is_custom(sc, Action::ZoomIn) && m.control && !m.alt && !m.platform && matches!(typed, "+" | "=")))
        {
            self.adjust_ui_scale(1, window, cx);
            return;
        }
        if (!typing || has_mod)
            && (shortcuts::matches_event(sc, Action::ZoomOut, ev)
                || (!shortcuts::is_custom(sc, Action::ZoomOut) && m.control && !m.alt && !m.platform && typed == "-"))
        {
            self.adjust_ui_scale(-1, window, cx);
            return;
        }
        if (!typing || has_mod) && shortcuts::matches_event(sc, Action::ResetZoom, ev) {
            self.reset_ui_scale(window, cx);
            return;
        }
        if m.control && !m.alt && self.tabs.len() > 1 && matches!(k, "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9") {
            let n: usize = k.parse().unwrap_or(1);
            // Ctrl+9 is the last tab, as in browsers
            let i = if n == 9 { self.tabs.len() - 1 } else { (n - 1).min(self.tabs.len() - 1) };
            self.switch_tab(i, window, cx);
            return;
        }
        if k == "escape" && self.dl_panel {
            self.dl_panel = false;
            cx.notify();
            return;
        }
        if k == "escape" && self.translate_popup.is_some() {
            self.translate_popup = None;
            cx.notify();
            return;
        }
        if k == "escape" {
            if self.dialog.is_some() {
                self.dialog = None;
                cx.notify();
                return;
            }
            if cx.global::<OpenMenu>().0.is_some() {
                cx.set_global(OpenMenu(None));
                cx.notify();
                return;
            }
            // the player's gear menu, like youtube.com: Esc closes it and stays on the video
            if self.main_view.update(cx, |v, cx| v.close_menu(cx)) || self.mini_view.update(cx, |v, cx| v.close_menu(cx)) {
                cx.notify();
                return;
            }
            // an open menu drawer closes before Esc goes back a page
            if self.drawer_open {
                self.set_drawer_open(false, cx);
                return;
            }
            if search_focused || self.search_overlay_open {
                self.show_suggestions = false;
                self.search_overlay_open = false;
                window.focus(&self.focus, cx);
                cx.notify();
                return;
            }
            if !dialog_focused && !self.history.is_empty() {
                self.back(window, cx);
                cx.stop_propagation();
                return;
            }
        }
        if search_focused || dialog_focused {
            if search_focused && (k == "down" || k == "up") {
                let suggestions = self.all_suggestions();
                let n = suggestions.len();
                if n > 0 {
                    let idx = match (self.sel_suggestion, k) {
                        (None, "down") => 0,
                        (None, _) => n - 1,
                        (Some(i), "down") => (i + 1) % n,
                        (Some(i), _) => (i + n - 1) % n,
                    };

                    self.sel_suggestion = Some(idx);
                    if let Some(text) = suggestions.get(idx).cloned() {
                        self.ignore_search_change = true;
                        self.search.update(cx, |s, cx| s.set_value(text, window, cx));
                    }
                    cx.notify();
                }
            }
            return;
        }
        if !typing_other || has_mod {
            if shortcuts::matches_event(sc, Action::NavBack, ev) {
                self.back(window, cx);
                return;
            }
            if shortcuts::matches_event(sc, Action::NavForward, ev) {
                self.forward(window, cx);
                return;
            }
            if shortcuts::matches_event(sc, Action::FocusSearch, ev)
                || (!shortcuts::is_custom(sc, Action::FocusSearch) && m.control && !m.alt && !m.shift && (k == "l" || k == "k"))
            {
                if window.viewport_size().width < window.rem_size() * 56. {
                    self.search_overlay_open = true;
                    cx.notify();
                }
                let fh = self.search.read(cx).focus_handle(cx);
                window.focus(&fh, cx);
                return;
            }
        }
        // typing in a text field (chat, filters, channel search...) isn't a shortcut
        if typing_other {
            return;
        }
        if !m.control && !m.platform && !m.alt && matches!(self.route, Route::Shorts(_))
            && let Ok(page) = self.page.clone().downcast::<shorts::ShortsPage>()
                && (k == "down" || k == "up") {
                    page.update(cx, |s, cx| s.step(if k == "down" { 1 } else { -1 }, cx));
                    return;
                }
        let p = self.current_player(cx);
        // scrolling from the keyboard: PageUp/PageDown everywhere; the arrows,
        // Home/End and Space too on pages without a big player (on the watch page
        // they seek, change the volume and pause)
        if !m.control && !m.platform && !m.alt {
            let watching = matches!(self.route, Route::Watch { .. } | Route::Shorts(_));
            let scroll_key = matches!(k, "pageup" | "pagedown")
                || (!watching && matches!(k, "up" | "down" | "home" | "end"))
                || (!watching && k == "space" && p.read(cx).video.is_none());
            if scroll_key && crate::ui::widgets::scroll_page_key(k, m.shift, window) {
                return;
            }
        }
        if p.read(cx).video.is_none() {
            return;
        }
        let step = settings.seek_step;
        let held = ev.is_held;
        const PLAYER_ACTIONS: &[Action] = &[
            Action::PlayPause,
            Action::SeekBackShort,
            Action::SeekForwardShort,
            Action::SeekBackLong,
            Action::SeekForwardLong,
            Action::VolumeUp,
            Action::VolumeDown,
            Action::Mute,
            Action::Captions,
            Action::SubTranslate,
            Action::SpeedDown,
            Action::SpeedUp,
            Action::ResetSpeed,
            Action::QualityUp,
            Action::QualityDown,
            Action::ToggleLoop,
            Action::Screenshot,
            Action::JumpToLive,
            Action::FramePrev,
            Action::FrameNext,
            Action::ChapterPrev,
            Action::ChapterNext,
            Action::AudioOnly,
            Action::AbMarkA,
            Action::AbMarkB,
            Action::AbClear,
            Action::AspectRatio,
            Action::RotateVideo,
            Action::Stats,
            Action::Fullscreen,
            Action::FillWindow,
            Action::Theater,
            Action::Miniplayer,
            Action::NextVideo,
            Action::PrevVideo,
        ];
        if let Some(action) = shortcuts::match_in(sc, PLAYER_ACTIONS, ev) {
            match action {
                Action::Fullscreen => {
                    toggle_fullscreen(window, cx);
                    return;
                }
                Action::FillWindow => {
                    toggle_windowed_fullscreen(window, cx);
                    return;
                }
                Action::Theater => {
                    toggle_theater_mode(cx);
                    return;
                }
                Action::Miniplayer => {
                    if matches!(self.route, Route::Watch { .. }) && settings.pip_always_on_top {
                        exit_fullscreen(window, cx);
                        crate::ui::pip::open(cx);
                    } else if matches!(self.route, Route::Watch { .. } | Route::Shorts(_)) {
                        exit_fullscreen(window, cx);
                        self.leave_to_mini_player(window, cx);
                    } else if let Some(v) = p.read(cx).video.clone() {
                        let route = if v.is_short && !settings.shorts_in_player {
                            Route::Shorts(Some(v.id))
                        } else {
                            Route::Watch { id: v.id, playlist: None, start: None }
                        };
                        self.go(route, window, cx);
                    }
                    return;
                }
                Action::NextVideo => {
                    if let Some(route) = next_video_route(&p, cx) {
                        self.go(route, window, cx);
                    }
                    return;
                }
                Action::PrevVideo => {
                    if let Some(route) = prev_video_route(&p, cx) {
                        self.go(route, window, cx);
                    }
                    return;
                }
                _ => {}
            }
            if action == Action::PlayPause && k == "space" {
                self.space_down = true;
            }
            p.update(cx, |pl: &mut Player, cx| {
                match action {
                    Action::PlayPause => {
                        if k == "space" {
                            if held {
                                pl.start_boost(cx);
                            }
                        } else {
                            pl.toggle_pause_with_feedback(cx);
                        }
                    }
                    Action::Stats => pl.show_stats = !pl.show_stats,
                    Action::SeekBackLong => pl.seek_by_with_feedback(-10.0, cx),
                    Action::SeekForwardLong => pl.seek_by_with_feedback(10.0, cx),
                    Action::SeekBackShort => pl.seek_by_with_feedback(-step, cx),
                    Action::SeekForwardShort => pl.seek_by_with_feedback(step, cx),
                    Action::VolumeUp => {
                        pl.set_volume(pl.volume + 5.0);
                        pl.show_keyboard_feedback(KeyboardFeedback::Volume(pl.volume), cx);
                    }
                    Action::VolumeDown => {
                        pl.set_volume(pl.volume - 5.0);
                        pl.show_keyboard_feedback(KeyboardFeedback::Volume(pl.volume), cx);
                    }
                    Action::Mute => pl.toggle_mute_with_feedback(cx),
                    Action::Captions => pl.toggle_captions(cx),
                    Action::SubTranslate => {
                        let on = !store::settings_snapshot().sub_translate;
                        pl.set_sub_translate(on, cx);
                        crate::ui::toast(cx, format!("{}: {}", t("Real-time subtitle translation"), t(if on { "On" } else { "Off" })));
                    }
                    Action::FramePrev if pl.paused => pl.frame_step(false),
                    Action::FrameNext if pl.paused => pl.frame_step(true),
                    Action::SpeedDown => pl.step_speed_with_feedback(false, cx),
                    Action::SpeedUp => pl.step_speed_with_feedback(true, cx),
                    Action::ResetSpeed => pl.reset_speed_with_feedback(cx),
                    Action::QualityUp => {
                        if let Some(q) = pl.step_quality(true, cx) {
                            crate::ui::toast(cx, format!("{}: {q}p", t("Quality")));
                        }
                    }
                    Action::QualityDown => {
                        if let Some(q) = pl.step_quality(false, cx) {
                            crate::ui::toast(cx, format!("{}: {q}p", t("Quality")));
                        }
                    }
                    Action::ToggleLoop => {
                        let on = !pl.loop_video;
                        pl.set_loop(on);
                        crate::ui::toast(cx, t(if on { "Loop: on" } else { "Loop: off" }));
                    }
                    Action::Screenshot => pl.screenshot(cx),
                    Action::JumpToLive if pl.is_live() => pl.seek_to_live(cx),
                    Action::ChapterPrev => {
                        pl.seek_chapter(-1);
                    }
                    Action::ChapterNext => {
                        pl.seek_chapter(1);
                    }
                    Action::AudioOnly => {
                        let a = !pl.audio_only;
                        pl.set_audio_only(a, cx);
                    }
                    Action::AbMarkA => pl.ab_mark_a(cx),
                    Action::AbMarkB => pl.ab_mark_b(cx),
                    Action::AbClear => pl.ab_clear(cx),
                    Action::AspectRatio => {
                        let next = crate::player::aspect::next_mode(&store::settings_snapshot().aspect_mode);
                        crate::player::view::set_aspect_mode(next, cx);
                        crate::ui::toast(cx, tf!("Aspect ratio: {0}", t(crate::player::aspect::label(next))));
                    }
                    Action::RotateVideo => {
                        let deg = pl.cycle_rotation();
                        crate::ui::toast(cx, format!("{} ({deg}°)", t("Video rotation")));
                    }
                    _ => {}
                }
                cx.notify();
            });
            return;
        }
        if m.control || m.platform || m.alt {
            return;
        }
        if k == "space" {
            self.space_down = true;
        }
        p.update(cx, |pl: &mut Player, cx| {
            let handled = match (k, m.shift) {
                ("space", _) => {
                    // acted on at release (tap) or while held (2x)
                    if held {
                        pl.start_boost(cx);
                    }
                    true
                }
                ("home", _) => {
                    pl.seek_to(0.0);
                    true
                }
                ("end", _) => {
                    if pl.is_live() {
                        pl.seek_to_live(cx);
                    } else {
                        let d = pl.duration;
                        pl.seek_to(d - 1.0);
                    }
                    true
                }
                (d, false) if d.len() == 1 && d.chars().all(|c| c.is_ascii_digit()) => {
                    let n: f64 = d.parse().unwrap();
                    let dur = pl.duration;
                    pl.seek_interactive(dur * n / 10.0);
                    true
                }
                _ => false,
            };
            if handled {
                cx.notify();
            }
        });
    }

    // ───── chrome ─────

    fn render_topbar(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        localize_placeholder(&self.search, "Search or paste a YouTube link", window, cx);
        let p = pal(cx);
        let can_back = !self.history.is_empty();
        let can_forward = !self.forward.is_empty();
        let suggestions = if self.show_suggestions { self.all_suggestions() } else { Vec::new() };
        let hist: std::collections::HashSet<String> = self.history_suggestions.iter().cloned().collect();
        let sel = self.sel_suggestion;
        let maximized = window.is_maximized();
        // a narrow window drops the extras first, so the search box and the window's own
        // buttons always fit (they used to be pushed off the right edge)
        let width = window.viewport_size().width;
        let rem = window.rem_size();
        // Progressive responsive breakpoints:
        // 1) Below 56rem (~896px), the search box collapses to a magnifying-glass button
        //    (YouTube-style overlay when opened), freeing ~180px for quick-access icons.
        // 2) Wordmark text hides first (below 74rem), before hiding any quick-access icon.
        // 3) Any quick-access icons that don't fit tuck cleanly into a single overflow menu (`⋮`)
        //    so no action is ever lost and the rightmost close (×) button is never clipped.
        let compact_search = width < rem * 56.;
        if !compact_search && self.search_overlay_open {
            self.search_overlay_open = false;
        }
        let show_wordmark = width >= rem * 74.;
        let wide = width >= rem * 66.;
        let show_all_quick = if compact_search { width >= rem * 52. } else { width >= rem * 64. };
        let show_primary_quick = if compact_search { width >= rem * 47. } else { true };
        let wid = self.window_id;

        let search_box = div()
            .relative()
            .flex()
            .items_center()
            .flex_shrink(1.)
            .min_w(rems(7.5))
            .when(compact_search && self.search_overlay_open, |d| d.flex_1().max_w(rems(40.)))
            .when(!(compact_search && self.search_overlay_open), |d| d.w(rems(40.)))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .h_10()
                    .items_center()
                    .pl_4()
                    .rounded_l_full()
                    .border_1()
                    .border_color(p.border)
                    .bg(if p.dark { rgb(0x121212).into() } else { p.bg })
                    // a long query scrolls inside the box instead of widening it (#574)
                    .min_w_0()
                    .overflow_hidden()
                    .child(Input::new(&self.search).appearance(false).cleanable(true)),
            )
            .child(
                div()
                    .id("search-btn")
                    .flex()
                    .items_center()
                    .justify_center()
                    .w(rems(4.))
                    .h_10()
                    .rounded_r_full()
                    .border_1()
                    .border_l_0()
                    .border_color(p.border)
                    .bg(p.chip)
                    .cursor_pointer()
                    .hover(move |s| s.bg(p.hover))
                    .child(icon("search").text_color(p.text))
                    .on_click(cx.listener(|this, _, window, cx| {
                        let q = this.search.read(cx).value().to_string();
                        this.submit_search(q, window, cx);
                    })),
            )
            .when(!suggestions.is_empty(), |d| {
                d.child(
                    deferred(
                        div()
                            .id("suggestions")
                            .when(cfg!(target_os = "linux"), |d| d.occlude())
                            .absolute()
                            .top(rems(2.75))
                            .left_0()
                            .right(rems(4.))
                            .py_2()
                            .rounded_xl()
                            .bg(p.surface2)
                            .border_1()
                            .border_color(p.border)
                            .shadow_lg()
                            .children(suggestions.into_iter().enumerate().map(|(i, s)| {
                                let is_hist = hist.contains(&s);
                                let s2 = s.clone();
                                let s3 = s.clone();
                                div()
                                    .id(SharedString::from(format!("sug-{i}")))
                                    .flex()
                                    .items_center()
                                    .gap_3()
                                    .px_4()
                                    .py_1p5()
                                    .cursor_pointer()
                                    .when(sel == Some(i), |d| d.bg(p.hover))
                                    .hover(move |st| st.bg(p.hover))
                                    .child(icon(if is_hist { "history" } else { "search" }).size_4().text_color(p.text2))
                                    // one line, cut with "…", so long queries stay inside the list (#574)
                                    .child(div().flex_1().min_w_0().truncate().text_color(p.text).font_weight(FontWeight::MEDIUM).child(s))
                                    .when(is_hist, |d| {
                                        d.child(
                                            div()
                                                .id(SharedString::from(format!("sugx-{i}")))
                                                .flex_none()
                                                .text_xs()
                                                .text_color(p.link)
                                                .child(t("Remove"))
                                                .on_mouse_down(MouseButton::Left, cx.listener(move |this, _, _, cx| {
                                                    cx.stop_propagation();
                                                    store::search_history_remove(&s3);
                                                    let q = this.search.read(cx).value().to_string();
                                                    this.update_suggestions(q, cx);
                                                })),
                                        )
                                    })
                                    .on_mouse_down(MouseButton::Left, cx.listener(move |this, _, window, cx| {
                                        this.submit_search(s2.clone(), window, cx);
                                    }))
                            })),
                    )
                    .with_priority(2),
                )
            });

        let show_win_controls = !cfg!(target_os = "linux")
            || matches!(window.window_decorations(), Decorations::Client { .. });

        if compact_search && self.search_overlay_open {
            let bar = div()
                .id("topbar")
                .flex()
                .flex_none()
                .w_full()
                .min_w_0()
                .items_center()
                .gap_2()
                .h(rems(3.5))
                .pl_3()
                .bg(if merge_target_for_window(wid).is_some() { p.accent.opacity(0.08) } else { p.bg })
                .child(
                    icon_button("search-close", "arrow-left", cx)
                        .tooltip(|window, cx| Tooltip::new(t("Back")).build(window, cx))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.search_overlay_open = false;
                            this.show_suggestions = false;
                            window.focus(&this.focus, cx);
                            cx.notify();
                        })),
                )
                .child(search_box)
                .child(drag_gap("drag-r").w_3().flex_none())
                .when(show_win_controls, |d| d.child(window_controls(maximized, cx)));
            #[cfg(any(target_os = "linux", target_os = "windows"))]
            let bar = super::topbar_drag::wrap(bar, self.search.clone(), window, cx);
            return bar;
        }

        let bar = div()
            .id("topbar")
            .flex()
            .flex_none()
            .w_full()
            .min_w_0()
            .items_center()
            .h(rems(3.5))
            .pl_4()
            .bg(if merge_target_for_window(wid).is_some() { p.accent.opacity(0.08) } else { p.bg })
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap_1()
                    .child(
                        icon_button("menu", "menu", cx)
                            .tooltip(topbar_tip("Toggle sidebar", crate::shortcuts::Action::ToggleSidebar))
                            .on_click(cx.listener(|this, _, window, cx| {
                                if this.menu_is_drawer(window) {
                                    this.set_drawer_open(!this.drawer_open, cx);
                                } else {
                                    this.toggle_sidebar(window, cx);
                                }
                            })),
                    )
                    .child(
                        icon_button("back", "arrow-left", cx)
                            .tooltip(topbar_tip("Back", crate::shortcuts::Action::NavBack))
                            .when(!can_back, |d| d.opacity(0.35))
                            .on_click(cx.listener(|this, _, window, cx| this.back(window, cx))),
                    )
                    .child(
                        icon_button("forward", "arrow-right", cx)
                            .tooltip(topbar_tip("Forward", crate::shortcuts::Action::NavForward))
                            .when(!can_forward, |d| d.opacity(0.35))
                            .on_click(cx.listener(|this, _, window, cx| this.forward(window, cx))),
                    )
                    .when(show_primary_quick, |d| {
                        d.child(
                            icon_button("refresh", "rotate-cw", cx)
                                .tooltip(topbar_tip("Refresh", crate::shortcuts::Action::Refresh))
                                .on_click(cx.listener(|this, _, window, cx| this.refresh(window, cx))),
                        )
                        .child(
                            icon_button("new-tab", "plus", cx)
                                .tooltip(topbar_tip("New tab", crate::shortcuts::Action::NewTab))
                                .on_click(cx.listener(|this, _, window, cx| this.new_normal_tab(Route::Home, true, window, cx))),
                        )
                    })
                    .when(show_all_quick, |d| {
                        d.child(
                            icon_button("new-incognito-tab", "incognito", cx)
                                .tooltip(topbar_tip("New incognito tab", crate::shortcuts::Action::NewIncognitoTab))
                                .on_click(cx.listener(|this, _, window, cx| this.new_incognito_tab(Route::Home, true, window, cx))),
                        )
                        .child(
                            icon_button("new-window", "app-window", cx)
                                .tooltip(topbar_tip("New window", crate::shortcuts::Action::NewWindow))
                                .on_click(|_, window, cx| open_new_window_from(Route::Home, false, window, cx)),
                        )
                        .child(
                            icon_button("open-link", "link", cx)
                                .tooltip(topbar_tip("Open YouTube link", crate::shortcuts::Action::OpenLink))
                                .on_click(|_, window, cx| open_link_dialog(window, cx)),
                        )
                    })
                    .when(!show_all_quick, |d| {
                        let include_primary = !show_primary_quick;
                        d.child(
                            icon_button("topbar-more", "ellipsis-vertical", cx)
                                .tooltip(|window, cx| Tooltip::new(t("More")).build(window, cx))
                                .on_click(cx.listener(move |_, ev: &ClickEvent, window, cx| {
                                    let mut items = Vec::new();
                                    if include_primary {
                                        items.push(MenuItem::new("rotate-cw", t("Refresh"), |window, cx| {
                                            if let Some(app) = app_for_window(window, cx) {
                                                app.update(cx, |a, cx| a.refresh(window, cx));
                                            }
                                        }));
                                        items.push(MenuItem::new("plus", t("New tab"), |window, cx| {
                                            if let Some(app) = app_for_window(window, cx) {
                                                app.update(cx, |a, cx| a.new_normal_tab(Route::Home, true, window, cx));
                                            }
                                        }));
                                    }
                                    items.push(MenuItem::new("incognito", t("New incognito tab"), |window, cx| {
                                        open_in_incognito_tab(Route::Home, true, window, cx);
                                    }));
                                    items.push(MenuItem::new("app-window", t("New window"), |window, cx| {
                                        open_new_window_from(Route::Home, false, window, cx);
                                    }));
                                    items.push(MenuItem::new("link", t("Open YouTube link"), |window, cx| {
                                        open_link_dialog(window, cx);
                                    }));
                                    let pos = point(ev.position().x, ev.position().y.max(px(52.)));
                                    open_menu(pos, items, window, cx);
                                })),
                        )
                    })
                    .child(
                        div()
                            .id("logo")
                            .flex()
                            .items_center()
                            .gap_1()
                            .ml_1p5()
                            .cursor_pointer()
                            .on_click(Self::open_route_click(Route::Home, cx))
                            .on_aux_click(Self::middle_click_new_tab(Route::Home, cx))
                            .child(crate::ui::logo(rem * 1.75))
                            .when(show_wordmark, |d| d.child(crate::ui::wordmark(cx))),
                    ),
            )
            // Native caption hit testing must leave the controls clickable.
            .child(drag_gap("drag-l").flex_1().min_w(px(8.)))
            .when(!compact_search, |d| {
                d.child(search_box)
                    .child(drag_gap("drag-r").flex_1().min_w(px(8.)))
            })
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap_1()
                    .when(compact_search, |d| {
                        d.child(
                            icon_button("search-open", "search", cx)
                                .tooltip(topbar_tip("Search", crate::shortcuts::Action::FocusSearch))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.search_overlay_open = true;
                                    let fh = this.search.read(cx).focus_handle(cx);
                                    window.focus(&fh, cx);
                                    cx.notify();
                                })),
                        )
                    })
                    .when(crate::offline::is_network_offline(), |d| {
                        let warn_color: Hsla = rgb(0xef4444).into();
                        let off_enabled = store::settings_snapshot().offline_enabled;
                        d.child(
                            div()
                                .id("net-offline-warn")
                                .flex()
                                .flex_none()
                                .items_center()
                                .gap_1p5()
                                .h_8()
                                .px_2p5()
                                .rounded_full()
                                .bg(warn_color.opacity(0.16))
                                .border_1()
                                .border_color(warn_color.opacity(0.45))
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(warn_color)
                                .when(off_enabled, |b| b.cursor_pointer().hover(move |s| s.bg(warn_color.opacity(0.24))))
                                .tooltip(|window, cx| Tooltip::new(t("No internet connection")).build(window, cx))
                                .child(icon("circle-alert").size_4().text_color(warn_color))
                                .when(wide, |b| b.child(t("No internet")))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    crate::offline::recheck_network();
                                    if off_enabled {
                                        this.go(Route::Offline, window, cx);
                                    }
                                })),
                        )
                    })
                    .when(crate::offline::is_save_locked(cx), |d| {
                        let lock_color: Hsla = rgb(0xd97706).into();
                        d.child(
                            div()
                                .id("disk-lock-warn")
                                .flex()
                                .flex_none()
                                .items_center()
                                .gap_1p5()
                                .h_8()
                                .px_2p5()
                                .rounded_full()
                                .bg(lock_color.opacity(0.16))
                                .border_1()
                                .border_color(lock_color.opacity(0.45))
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(lock_color)
                                .cursor_pointer()
                                .hover(move |s| s.bg(lock_color.opacity(0.24)))
                                .tooltip(|window, cx| Tooltip::new(t("Offline saving is locked (disk limit reached)")).build(window, cx))
                                .child(icon("lock").size_4().text_color(lock_color))
                                .when(wide, |b| b.child(t("Disk limit")))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.go(Route::Offline, window, cx);
                                })),
                        )
                    })
                    .child(self.render_dl_button(cx))
                    .child({
                        let (_, raw_src) = crate::api::translate::configured_source();
                        let (_, raw_name) = crate::api::translate::configured_target();
                        let cur_engine = store::settings_snapshot().translate_engine.clone();
                        let engine_label = crate::api::translate::ENGINES
                            .iter()
                            .find(|&&(k, _)| k == cur_engine)
                            .map(|&(_, label)| label)
                            .unwrap_or("Google Translate");
                        let tip = format!("{} → {} · {}", t(raw_src), t(raw_name), engine_label);
                        icon_button("quick-translate-lang", "globe", cx)
                            .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                            .on_click(cx.listener(|this, ev: &ClickEvent, window, cx| {
                                let settings = store::settings_snapshot();
                                let cur_src = settings.translate_source_lang.clone();
                                let cur_cfg = settings.translate_lang.clone();
                                let cur_eng = settings.translate_engine.clone();
                                let popup_src = this.translate_popup.as_ref().map(|p| p.source.clone());
                                let mut items: Vec<MenuItem> = crate::api::translate::ENGINES
                                    .iter()
                                    .map(|&(code, label)| {
                                        let active = cur_eng == code || (cur_eng.is_empty() && code == "google");
                                        let popup_src = popup_src.clone();
                                        MenuItem::new(
                                            if active { "check" } else { "settings" },
                                            label,
                                            move |window, cx| {
                                                store::update_settings(|s| s.translate_engine = code.to_string());
                                                if let Some(src) = popup_src.as_ref().filter(|s| !s.is_empty()) {
                                                    translate_selection(src.clone(), window, cx);
                                                }
                                                refresh_all_pages(cx);
                                            },
                                        )
                                    })
                                    .collect();
                                let src_label = format!(
                                    "{}: {}",
                                    t("Source language"),
                                    t(crate::api::translate::configured_source().1)
                                );
                                let popup_src_for_src = popup_src.clone();
                                let src_items = flat_language_submenu_items(
                                    crate::locale::app_source_languages(),
                                    &cur_src,
                                    move |code, window, cx| {
                                        store::update_settings(|s| s.translate_source_lang = code.to_string());
                                        if let Some(src) = popup_src_for_src.as_ref().filter(|s| !s.is_empty()) {
                                            translate_selection(src.clone(), window, cx);
                                        }
                                        refresh_all_pages(cx);
                                    },
                                );
                                items.push(
                                    MenuItem::new("globe", src_label, |_, _| {})
                                        .divider(true)
                                        .with_submenu(src_items),
                                );
                                let dst_label = format!(
                                    "{}: {}",
                                    t("Translation language"),
                                    t(crate::api::translate::configured_target().1)
                                );
                                let dst_items = flat_language_submenu_items(
                                    crate::locale::app_translation_languages(),
                                    &cur_cfg,
                                    move |code, window, cx| {
                                        store::update_settings(|s| s.translate_lang = code.to_string());
                                        if let Some(src) = popup_src.as_ref().filter(|s| !s.is_empty()) {
                                            translate_selection(src.clone(), window, cx);
                                        }
                                        refresh_all_pages(cx);
                                    },
                                );
                                items.push(
                                    MenuItem::new("globe", dst_label, |_, _| {})
                                        .with_submenu(dst_items),
                                );
                                // Anchor cleanly below the 56px topbar so the menu never overlaps the globe icon.
                                let pos = point(ev.position().x, ev.position().y.max(px(52.)));
                                open_menu(pos, items, window, cx);
                            }))
                    })
                    .child(
                        icon_button("settings", "settings", cx)
                            .tooltip(topbar_tip("Open settings", crate::shortcuts::Action::OpenSettings))
                            .on_click(cx.listener(|this, _, window, cx| this.go(Route::Settings, window, cx))),
                    )
                    .child(self.account_button(!wide, cx))
                    .child(drag_gap("drag-c").w_3())
                    .when(show_win_controls, |d| d.child(window_controls(maximized, cx))),
            );
        // On narrow windows the drag gaps shrink to a few pixels, so the controls
        // and search field move the window too.
        #[cfg(any(target_os = "linux", target_os = "windows"))]
        let bar = super::topbar_drag::wrap(bar, self.search.clone(), window, cx);
        bar
    }

    fn sync_account_playlists(&mut self, cx: &mut Context<Self>) {
        let session = auth::session_identity();
        let unchanged = match (&self.yt_playlist_session, &session) {
            (Some(old), Some(new)) => std::sync::Arc::ptr_eq(old, new),
            (None, None) => true,
            _ => false,
        };
        if unchanged {
            return;
        }
        self.yt_playlists = None;
        self.favorite_membership = None;
        self.yt_playlist_session = session.clone();
        let Some(session) = session else { return };
        cx.spawn(async move |this, cx| {
            let list = blocking(auth::my_playlists).await.unwrap_or_default();
            let _ = this.update(cx, |a, cx| {
                if auth::is_current_session(&session) {
                    a.yt_playlists = Some(list);
                    cx.notify();
                }
            });
        }).detach();
    }

    fn sync_favorite_membership(&mut self, cx: &mut Context<Self>) {
        let Some(Dialog::SaveToPlaylist(video)) = &self.dialog else {
            self.favorite_membership = None;
            self.yt_membership_for = None;
            return;
        };
        // tick the YouTube playlists that already hold the video, also when it was
        // added on youtube.com (#336)
        if self.yt_playlists.is_some() && self.yt_membership_for.as_deref() != Some(video.id.as_str())
            && let Some(session) = self.yt_playlist_session.clone() {
                let vid = video.id.clone();
                self.yt_membership_for = Some(vid.clone());
                cx.spawn(async move |this, cx| {
                    let (account, video) = (session.clone(), vid.clone());
                    let found = blocking(move || auth::playlists_containing(&account, &video)).await.unwrap_or_default();
                    let _ = this.update(cx, |a, cx| {
                        if !auth::is_current_session(&session) {
                            return;
                        }
                        for (playlist, contains) in found {
                            // a choice made in the dialog meanwhile wins
                            a.yt_saved.entry((playlist, vid.clone())).or_insert((contains, false));
                        }
                        cx.notify();
                    });
                })
                .detach();
            }
        let Some(Dialog::SaveToPlaylist(video)) = &self.dialog else { return };
        let Some(playlist) = self.yt_playlists.as_deref().and_then(account_favorites) else { return };
        if self.favorite_membership.as_ref().is_none_or(|favorite| favorite.video != video.id || favorite.playlist != playlist.id) {
            self.update_favorite_membership(None, cx);
        }
    }

    fn update_favorite_membership(&mut self, save: Option<bool>, cx: &mut Context<Self>) {
        let Some(Dialog::SaveToPlaylist(video)) = &self.dialog else { return };
        let Some(playlist) = self.yt_playlists.as_deref().and_then(account_favorites) else { return };
        let Some(session) = self.yt_playlist_session.clone() else { return };
        let (playlist, video) = (playlist.id.clone(), video.id.clone());
        let request = std::sync::Arc::new(());
        self.favorite_membership = Some(FavoriteMembership {
            playlist: playlist.clone(),
            video: video.clone(),
            contains: save.map(|value| !value),
            pending: true,
            request: request.clone(),
        });
        cx.notify();
        cx.spawn(async move |this, cx| {
            let (pid, vid, account) = (playlist.clone(), video.clone(), session.clone());
            let result = blocking(move || match save {
                Some(saved) => auth::set_account_playlist_saved(&account, &pid, &vid, saved).map(|()| saved),
                None => auth::account_playlist_contains(&account, &pid, &vid),
            }).await;
            let _ = this.update(cx, |a, cx| {
                if !auth::is_current_session(&session) { return; }
                let Some(favorite) = a.favorite_membership.as_mut().filter(|f| std::sync::Arc::ptr_eq(&f.request, &request)) else { return; };
                favorite.pending = false;
                match result {
                    Ok(saved) => {
                        favorite.contains = Some(saved);
                        if save.is_some() {
                            toast(cx, t(if saved { "Added to YouTube Favorites" } else { "Removed from YouTube Favorites" }));
                        }
                    }
                    Err(_) if save.is_some() => toast(cx, t("Couldn't update YouTube Favorites")),
                    Err(_) => {}
                }
                cx.notify();
            });
        }).detach();
    }

    /// The sidebar's lists, read from the database only after something was written
    /// (the sidebar is drawn on every shell render).
    fn sidebar_data(&mut self) -> SidebarData {
        let key = (store::generation(), crate::feed::status_generation());
        match &self.sidebar_cache {
            Some(c) if c.key == key => c.clone(),
            _ => {
                let mut subs = store::subscriptions();
                let statuses = crate::feed::channel_statuses();
                crate::feed::sort_subscriptions_by_status(&mut subs, &statuses);
                let d = SidebarData {
                    key,
                    playlists: store::playlists().into_iter().filter(|p| p.protected).collect(),
                    subs,
                    statuses,
                };
                self.sidebar_cache = Some(d.clone());
                d
            }
        }
    }

    fn open_route_click(route: Route, cx: &mut Context<Self>) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
        cx.listener(move |this, _, window, cx| {
            if window.modifiers().secondary(cx) {
                this.new_tab(route.clone(), false, window, cx);
            } else {
                this.go(route.clone(), window, cx);
            }
        })
    }

    fn middle_click_new_tab(route: Route, cx: &mut Context<Self>) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
        cx.listener(move |this, event: &ClickEvent, window, cx| {
            if let ClickEvent::Mouse(click) = event
                && click.down.button == MouseButton::Middle && click.up.button == MouseButton::Middle {
                    cx.stop_propagation();
                    this.new_tab(route.clone(), false, window, cx);
                }
        })
    }

    fn bind_sidebar_nav(el: Stateful<Div>, route: Route, unsub: Option<(String, String)>, cx: &mut Context<Self>) -> Stateful<Div> {
        Self::bind_sidebar_nav_ext(el, route, unsub, None, None, cx)
    }

    fn bind_sidebar_nav_ext(
        el: Stateful<Div>,
        route: Route,
        unsub: Option<(String, String)>,
        fav_channel: Option<(String, String, Option<String>)>,
        live_video_id: Option<String>,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let menu_route = route.clone();
        el.on_click(Self::open_route_click(route.clone(), cx))
            .on_aux_click(Self::middle_click_new_tab(route, cx))
            .on_mouse_down(MouseButton::Right, move |ev: &MouseDownEvent, window, cx| {
                cx.stop_propagation();
                let r = menu_route.clone();
                let mut items = Vec::new();
                if let Some(vid) = live_video_id.clone() {
                    items.push(MenuItem::new("radio", t("Watch live stream"), move |window, cx| {
                        navigate(Route::Watch { id: vid.clone(), playlist: None, start: None }, window, cx);
                    }));
                }
                items.push(MenuItem::new("app-window", t("Open in new tab"), move |window, cx| {
                    open_in_new_tab(r.clone(), false, window, cx);
                }));
                let r_incog = menu_route.clone();
                items.push(MenuItem::new("incognito", t("Open in incognito tab"), move |window, cx| {
                    open_in_incognito_tab(r_incog.clone(), true, window, cx);
                }));
                if let Some((cid, name, av)) = fav_channel.clone() {
                    let is_fav = store::is_favorite_channel(&cid);
                    let label = t(if is_fav { "Unpin from favorite channels" } else { "Pin to favorite channels" });
                    items.push(MenuItem::new("pin", label, move |_, cx| {
                        let pinned = store::toggle_favorite_channel(&cid, &name, av.as_deref());
                        toast(
                            cx,
                            if pinned {
                                tf!("Pinned {0} to favorite channels", name)
                            } else {
                                tf!("Unpinned {0} from favorite channels", name)
                            },
                        );
                        cx.refresh_windows();
                    }));
                }
                if let Some((cid, name)) = unsub.clone() {
                    items.push(MenuItem::new("user-minus", t("Unsubscribe"), move |_, cx| {
                        store::unsubscribe(&cid);
                        crate::ui::cards::sync_subscription(cid.clone(), false, cx);
                        toast(cx, tf!("Unsubscribed from {0}", name));
                        cx.refresh_windows();
                    }));
                }
                open_menu(ev.position, items, window, cx);
            })
    }

    /// The menu slides over the page, instead of sitting beside it, on watch pages and
    /// in narrow windows.
    fn menu_is_drawer(&self, window: &Window) -> bool {
        matches!(self.route, Route::Watch { .. }) || window.viewport_size().width < px(RAIL_BELOW)
    }

    /// The full menu, or the compact rail of the main destinations.
    fn render_sidebar(&mut self, full: bool, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let p = pal(cx);
        let route = self.route.clone();
        let s = store::settings_snapshot();
        let incognito = crate::incognito::active();
        let rem_scale = (f32::from(window.rem_size()) / 16.0).max(0.5);
        let collapsed_w = COLLAPSED_SIDEBAR_WIDTH * rem_scale;
        let expanded_w = EXPANDED_SIDEBAR_WIDTH * rem_scale;
        if !full {
            let (any_live, any_new) = if incognito {
                (false, false)
            } else {
                let data = self.sidebar_data();
                (
                    data.statuses.values().any(|st| st.is_live),
                    data.statuses.values().any(|st| st.has_new()),
                )
            };
            // compact rail (with tooltips so truncated labels in any locale stay readable, #NEW-03)
            let rail = |id: &'static str, ic: &'static str, label: &'static str, r: Route, active: bool, dot: Option<Hsla>, cx: &mut Context<Self>| {
                Self::bind_sidebar_nav(
                    div()
                        .id(id)
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap_1p5()
                        .py_3p5()
                        .w_full()
                        .px_1()
                        .rounded_xl()
                        .cursor_pointer()
                        .when(active, |d| d.bg(p.chip))
                        .hover(move |s| s.bg(p.hover))
                        .tooltip(move |window, cx| Tooltip::new(t(label)).build(window, cx))
                        .child(
                            div()
                                .relative()
                                .child(icon(ic).size_5().text_color(if active { p.accent } else { p.text }))
                                .when_some(dot, |d, color| {
                                    d.child(
                                        div()
                                            .absolute()
                                            .top(px(-2.))
                                            .right(px(-3.))
                                            .size(px(7.))
                                            .rounded_full()
                                            .bg(color),
                                    )
                                }),
                        )
                        .child(div().w_full().truncate().text_center().text_size(rems(0.625)).text_color(p.text).child(t(label))),
                    r,
                    None,
                    cx,
                )
            };
            let subs_dot = if any_live {
                Some(rgb(0xff0033).into())
            } else if any_new {
                Some(p.link)
            } else {
                None
            };
            return div()
                .flex()
                .flex_col()
                .flex_none()
                .gap_1()
                .w(px(collapsed_w))
                .px_1()
                .pt_1()
                .child(rail("r-home", "house", "Home", Route::Home, route == Route::Home, None, cx))
                .when(!s.hide_shorts, |d| d.child(rail("r-shorts", "zap", "Shorts", Route::Shorts(None), matches!(route, Route::Shorts(_)), None, cx)))
                .child(rail("r-subs", "tv", "Subscriptions", Route::Subscriptions, route == Route::Subscriptions, subs_dot, cx))
                .child(rail("r-you", "circle-user", "You", Route::Library, route == Route::Library, None, cx))
                .when(s.offline_enabled, |d| {
                    d.child(rail("r-offline", "database", "Offline", Route::Offline, route == Route::Offline, None, cx))
                })
                .child(rail("r-dl", "download", "Downloads", Route::Downloads, route == Route::Downloads, None, cx))
                .into_any_element();
        }
        // one row: icon (or avatar) + label, YouTube-like density
        let row = |id: SharedString, lead: AnyElement, label: String, active: bool| {
            div()
                .id(id)
                .flex()
                .flex_none()
                .items_center()
                .gap_5()
                .px_3()
                .h(rems(2.375))
                .rounded_lg()
                .cursor_pointer()
                .text_sm()
                .text_color(p.text)
                .when(active, |d| d.bg(p.chip).font_weight(FontWeight::MEDIUM))
                .hover(move |s| s.bg(p.hover))
                .child(div().flex().flex_none().items_center().justify_center().size(rems(1.5)).child(lead))
                .child(div().flex_1().min_w_0().truncate().child(label))
        };
        let ic = |name: &str, active: bool| -> AnyElement {
            icon(name).size_5().text_color(if active { p.accent } else { p.text }).into_any_element()
        };
        let entry = |id: &'static str, name: &'static str, label: &str, r: Route, active: bool, cx: &mut Context<Self>| {
            Self::bind_sidebar_nav(row(id.into(), ic(name, active), t(label).to_string(), active), r, None, cx)
        };
        let heading = |title: &str| {
            div()
                .flex()
                .items_center()
                .gap_1()
                .px_3()
                .pt_1()
                .pb_1()
                .text_sm()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(p.text)
                .child(t(title).to_string())
        };
        let sep = || div().flex_none().mx_3().my_3().h(px(1.)).bg(p.border);

        let mut col = div()
            .id("sidebar")
            .flex()
            .flex_col()
            .flex_none()
            .w(px(expanded_w))
            .h_full()
            .px_2()
            .pt_1()
            .pb_4()
            .overflow_y_scroll()
            .child(entry("s-home", "house", "Home", Route::Home, route == Route::Home, cx))
            .when(!s.hide_shorts, |d| d.child(entry("s-shorts", "zap", "Shorts", Route::Shorts(None), matches!(route, Route::Shorts(_)), cx)))
            .child(entry("s-subs", "tv", "Subscriptions", Route::Subscriptions, route == Route::Subscriptions, cx))
            .child(sep())
            .child(Self::bind_sidebar_nav(
                heading("You").id("s-you").cursor_pointer().rounded_lg().h(rems(2.375)).hover(move |s| s.bg(p.hover)).child(icon("chevron-right").size_4().text_color(p.text)),
                Route::Library,
                None,
                cx,
            ))
            .child(entry("s-hist", "history", "History", Route::History, route == Route::History, cx))
            .child(entry("s-pl", "list-video", "Playlists", Route::Library, route == Route::Library, cx));
        let SidebarData { playlists, subs, statuses, .. } = if incognito {
            SidebarData { key: (0, 0), playlists: Vec::new(), subs: Vec::new(), statuses: Default::default() }
        } else {
            self.sidebar_data()
        };
        let account = !incognito && self.yt_playlist_session.is_some();
        let favorites = self.yt_playlists.as_deref().and_then(account_favorites);
        for pl in playlists {
            let watch_later = pl.name == "Watch later";
            let name = if watch_later { "clock" } else { "bookmark" };
            let target = match (watch_later, account, favorites) {
                (true, true, _) => Route::Playlist("WL".into()),
                (false, true, Some(playlist)) if pl.name == "Favorites" => Route::Playlist(playlist.id.clone()),
                _ => Route::LocalPlaylist(pl.id),
            };
            let active = route == target;
            col = col.child(Self::bind_sidebar_nav(
                row(SharedString::from(format!("s-lp-{}", pl.id)), ic(name, active), t(&pl.name).to_string(), active),
                target,
                None,
                cx,
            ));
        }
        if account {
            let liked = Route::Playlist("LL".into());
            let active = route == liked;
            col = col.child(entry("s-account-liked", "thumbs-up", "Liked videos", liked, active, cx));
        }
        if s.offline_enabled {
            col = col.child(entry("s-offline", "database", "Offline videos", Route::Offline, route == Route::Offline, cx));
        }
        col = col.child(entry("s-dl", "download", "Downloads", Route::Downloads, route == Route::Downloads, cx));

        let sidebar_channel_status = |st: Option<&crate::feed::ChannelStatus>, av_src: Option<&str>, name: &str, cx: &mut Context<Self>| {
            let is_live = st.is_some_and(|s| s.is_live);
            let up_count = st.map_or(0, |s| s.upcoming_count);
            let new_count = st.map_or(0, |s| s.new_videos);
            let is_dead = st.is_some_and(|s| s.is_dead);
            let av = if is_live {
                div()
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(px(26.))
                    .rounded_full()
                    .border_2()
                    .border_color(rgb(0xff0033))
                    .child(avatar(av_src, px(20.), name, cx))
                    .into_any_element()
            } else {
                avatar(av_src, px(24.), name, cx)
            };
            let fmt_ts = |ts: Option<i64>| -> String {
                ts.and_then(|t| chrono::DateTime::from_timestamp(t, 0))
                    .map(|dt| dt.with_timezone(&chrono::Local).format("%d/%m %H:%M").to_string())
                    .unwrap_or_default()
            };
            let mut tip_parts: Vec<String> = Vec::new();
            if is_live {
                tip_parts.push(match st.and_then(|s| s.live_title.as_deref()) {
                    Some(title) => tf!("Live now · {0}", title),
                    None => t("Live now").to_string(),
                });
            }
            if up_count > 0 {
                let when = fmt_ts(st.and_then(|s| s.upcoming_ts));
                let title = st.and_then(|s| s.upcoming_title.as_deref());
                let line = match (when.is_empty(), title) {
                    (false, Some(ttl)) => format!("{} ({when}) · {ttl}", t("Scheduled live")),
                    (false, None) => format!("{} ({when})", t("Scheduled live")),
                    (true, Some(ttl)) => format!("{} · {ttl}", t("Scheduled live")),
                    (true, None) => t("Scheduled live").to_string(),
                };
                tip_parts.push(line);
            }
            if new_count == 1 {
                tip_parts.push(t("New video").to_string());
            } else if new_count > 1 {
                tip_parts.push(tf!("{0} new videos", new_count));
            }
            if is_dead {
                tip_parts.push(t("Channel deleted or terminated").to_string());
            }
            let tip = (!tip_parts.is_empty()).then(|| tip_parts.join("\n"));
            let indicator: Option<AnyElement> = if is_live {
                Some(icon("radio").size_4().text_color(rgb(0xff0033)).into_any_element())
            } else if up_count > 0 {
                Some(icon("radio").size_3p5().text_color(rgb(0xf43f5e)).into_any_element())
            } else if new_count > 0 {
                Some(div().flex_none().size(px(6.)).rounded_full().bg(p.link).into_any_element())
            } else if is_dead {
                Some(icon("ban").size_3p5().text_color(rgb(0xef4444)).into_any_element())
            } else {
                None
            };
            let live_vid = st.and_then(|s| s.live_video_id.clone());
            (av, indicator, tip, live_vid)
        };

        if !incognito {
            let fav_channels = store::favorite_channels();
            col = col.child(sep()).child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_3()
                    .pt_1()
                    .pb_1()
                    .text_sm()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(p.text)
                    .child(icon("pin").size_4().text_color(p.accent))
                    .child(t("Favorite channels").to_string()),
            );
            if fav_channels.is_empty() {
                col = col.child(
                    div()
                        .px_3()
                        .py_1()
                        .text_xs()
                        .text_color(p.text3)
                        .child(t("Pin channels you watch most")),
                );
            } else {
                for fav in &fav_channels {
                    let cid = fav.channel_id.clone();
                    let active = route == Route::Channel(cid.clone());
                    let st = statuses.get(&fav.channel_id);
                    let av_src = fav
                        .avatar
                        .as_deref()
                        .or_else(|| subs.iter().find(|s| s.channel_id == fav.channel_id).and_then(|s| s.avatar.as_deref()));
                    let (av, indicator, tip, live_vid) = sidebar_channel_status(st, av_src, &fav.name, cx);
                    let fav_el = div()
                        .id(SharedString::from(format!("s-fav-{}", fav.channel_id)))
                        .flex()
                        .flex_none()
                        .items_center()
                        .gap_4()
                        .px_3()
                        .h(px(38.))
                        .rounded_lg()
                        .cursor_pointer()
                        .text_sm()
                        .text_color(p.text)
                        .when(active, |d| d.bg(p.chip).font_weight(FontWeight::MEDIUM))
                        .hover(move |s| s.bg(p.hover))
                        .child(div().flex().flex_none().items_center().justify_center().size(px(26.)).child(av))
                        .child(div().flex_1().min_w_0().truncate().child(fav.name.clone()))
                        .children(indicator)
                        .when_some(tip, |d, tip| {
                            d.tooltip(move |window, cx| Tooltip::new(tip.clone()).max_w(px(320.)).build(window, cx))
                        });
                    col = col.child(Self::bind_sidebar_nav_ext(
                        fav_el,
                        Route::Channel(cid.clone()),
                        None,
                        Some((cid, fav.name.clone(), fav.avatar.clone())),
                        live_vid,
                        cx,
                    ));
                }
            }
        }

        if !subs.is_empty() {
            const SHOWN: usize = 7;
            col = col.child(sep()).child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .pr_1()
                    .child(heading("Subscriptions"))
                    .child(Self::bind_sidebar_nav(
                        div()
                            .id("s-manage")
                            .px_2()
                            .py_1()
                            .rounded_md()
                            .text_xs()
                            .text_color(p.text2)
                            .cursor_pointer()
                            .hover(move |s| s.bg(p.hover).text_color(p.text))
                            .child(t("Manage")),
                        Route::Channels,
                        None,
                        cx,
                    )),
            );
            let n = if self.subs_expanded { subs.len() } else { subs.len().min(SHOWN) };
            for sub in subs.iter().take(n) {
                let cid = sub.channel_id.clone();
                let active = route == Route::Channel(cid.clone());
                let st = statuses.get(&sub.channel_id);
                let (av, indicator, tip, live_vid) = sidebar_channel_status(st, sub.avatar.as_deref(), &sub.name, cx);
                let sub_el = div()
                    .id(SharedString::from(format!("s-sub-{}", sub.channel_id)))
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap_4()
                    .px_3()
                    .h(px(38.))
                    .rounded_lg()
                    .cursor_pointer()
                    .text_sm()
                    .text_color(p.text)
                    .when(active, |d| d.bg(p.chip).font_weight(FontWeight::MEDIUM))
                    .hover(move |s| s.bg(p.hover))
                    .child(div().flex().flex_none().items_center().justify_center().size(px(26.)).child(av))
                    .child(div().flex_1().min_w_0().truncate().child(sub.name.clone()))
                    .children(indicator)
                    .when_some(tip, |d, tip| {
                        d.tooltip(move |window, cx| Tooltip::new(tip.clone()).max_w(px(320.)).build(window, cx))
                    });
                col = col.child(Self::bind_sidebar_nav_ext(
                    sub_el,
                    Route::Channel(cid.clone()),
                    Some((cid.clone(), sub.name.clone())),
                    Some((cid, sub.name.clone(), sub.avatar.clone())),
                    live_vid,
                    cx,
                ));
            }
            if subs.len() > SHOWN {
                let expanded = self.subs_expanded;
                col = col.child(
                    row(
                        "s-subs-more".into(),
                        icon(if expanded { "chevron-up" } else { "chevron-down" }).size_5().text_color(p.text).into_any_element(),
                        if expanded { t("Show fewer").into() } else { tf!("Show {0} more", subs.len() - SHOWN) },
                        false,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.subs_expanded ^= true;
                        cx.notify();
                    })),
                );
            }
        }
        if !s.hide_explore {
            col = col.child(sep()).child(heading("Explore"));
            let icons = ["music", "gamepad-2", "newspaper", "trophy", "radio", "shirt", "lightbulb"];
            for (i, (name, _)) in innertube::EXPLORE.iter().enumerate() {
                let active = route == Route::Explore(i);
                col = col.child(Self::bind_sidebar_nav(
                    row(SharedString::from(format!("s-ex-{i}")), ic(icons.get(i).copied().unwrap_or("compass"), active), t(name).to_string(), active),
                    Route::Explore(i),
                    None,
                    cx,
                ));
            }
        }
        col = col
            .child(sep())
            .child(entry("s-set", "settings", "Settings", Route::Settings, route == Route::Settings, cx));
        col.into_any_element()
    }

    /// Opens or closes the overlay drawer with a smooth two-way slide/fade animation.
    fn set_drawer_open(&mut self, open: bool, cx: &mut Context<Self>) {
        if self.drawer_open == open {
            return;
        }
        let drawer_ms = crate::ui::motion::drawer_ms();
        let from = self.drawer_progress.get().clamp(0.0, 1.0);
        self.drawer_open = open;
        self.drawer_anim_from = from;
        self.drawer_anim_gen = self.drawer_anim_gen.wrapping_add(1);
        if drawer_ms == 0 {
            self.drawer_closing = false;
            self.drawer_progress.set(if open { 1.0 } else { 0.0 });
        } else if open {
            self.drawer_closing = false;
        } else if from <= 0.01 {
            self.drawer_closing = false;
            self.drawer_progress.set(0.0);
        } else {
            self.drawer_closing = true;
            let anim_gen = self.drawer_anim_gen;
            let dur_ms = ((from * drawer_ms as f32).max(60.0) as u64) + 16;
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(std::time::Duration::from_millis(dur_ms)).await;
                let _ = this.update(cx, |this, cx| {
                    if this.drawer_anim_gen == anim_gen && !this.drawer_open {
                        this.drawer_closing = false;
                        this.drawer_progress.set(0.0);
                        cx.notify();
                    }
                });
            })
            .detach();
        }
        cx.notify();
    }

    /// Drops the overlay drawer immediately (used on route navigation, tab switch, or widening).
    fn close_drawer_immediately(&mut self) {
        if self.drawer_open || self.drawer_closing {
            self.drawer_open = false;
            self.drawer_closing = false;
            self.drawer_progress.set(0.0);
            self.drawer_anim_gen = self.drawer_anim_gen.wrapping_add(1);
        }
    }

    /// Smoothly toggles the persistent sidebar between `COLLAPSED_SIDEBAR_WIDTH` and
    /// `EXPANDED_SIDEBAR_WIDTH` without mid-animation grid reflows or blocking SQLite writes.
    fn toggle_sidebar(&mut self, window: &Window, cx: &mut Context<Self>) {
        let open = !cx.global::<UiState>().sidebar_open;
        cx.global_mut::<UiState>().sidebar_open = open;
        cx.background_executor()
            .spawn(async move {
                store::kv_set("sidebar_open", &open.to_string());
            })
            .detach();

        let rem_scale = (f32::from(window.rem_size()) / 16.0).max(0.5);
        let collapsed_w = COLLAPSED_SIDEBAR_WIDTH * rem_scale;
        let expanded_w = EXPANDED_SIDEBAR_WIDTH * rem_scale;
        let sidebar_ms = crate::ui::motion::sidebar_ms();
        let from = self.sidebar_width.get().clamp(collapsed_w, expanded_w);
        let to = if open { expanded_w } else { collapsed_w };
        self.sidebar_anim_from = from;
        self.sidebar_anim_to = to;
        self.sidebar_anim_gen = self.sidebar_anim_gen.wrapping_add(1);
        self.sidebar_animating = sidebar_ms > 0 && (to - from).abs() > 0.5;

        // Pre-set the page's final content width once so video grids snap cleanly
        // to their final column count instead of reflowing 15 times mid-slide.
        let target_content_w = (window.viewport_size().width - px(to) - window.rem_size() * 3.0).max(px(0.));
        if cx.global::<UiState>().content_width != target_content_w {
            cx.global_mut::<UiState>().content_width = target_content_w;
            gpui_kit::App::notify(cx, self.page.entity_id());
        }

        if self.sidebar_animating {
            let anim_gen = self.sidebar_anim_gen;
            let span = (expanded_w - collapsed_w).max(1.0);
            let frac = ((to - from).abs() / span).clamp(0.25, 1.0);
            let dur_ms = (sidebar_ms as f32 * frac) as u64 + 16;
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(std::time::Duration::from_millis(dur_ms)).await;
                let _ = this.update(cx, |this, cx| {
                    if this.sidebar_anim_gen == anim_gen {
                        this.sidebar_animating = false;
                        this.sidebar_width.set(to);
                        cx.notify();
                    }
                });
            })
            .detach();
        } else {
            self.sidebar_width.set(to);
        }
        cx.notify();
    }

    /// Renders the persistent sidebar, smoothly animating width and cross-fading
    /// between the compact rail and full guide during a toggle.
    fn render_animated_sidebar(&mut self, full: bool, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let rem_scale = (f32::from(window.rem_size()) / 16.0).max(0.5);
        let collapsed_w = COLLAPSED_SIDEBAR_WIDTH * rem_scale;
        let expanded_w = EXPANDED_SIDEBAR_WIDTH * rem_scale;
        let target_w = if full { expanded_w } else { collapsed_w };
        let sidebar_ms = crate::ui::motion::sidebar_ms();
        if !self.sidebar_animating || sidebar_ms == 0 {
            self.sidebar_animating = false;
            self.sidebar_width.set(target_w);
            return self.render_sidebar(full, window, cx);
        }
        let from = self.sidebar_anim_from;
        let to = self.sidebar_anim_to;
        let anim_gen = self.sidebar_anim_gen;
        let span = (expanded_w - collapsed_w).max(1.0);
        let frac = ((to - from).abs() / span).clamp(0.25, 1.0);
        let dur = std::time::Duration::from_millis((sidebar_ms as f32 * frac) as u64);
        let width_cell = self.sidebar_width.clone();
        let rail = self.render_sidebar(false, window, cx);
        let expanded = self.render_sidebar(true, window, cx);
        div()
            .id("sidebar-shell")
            .relative()
            .flex_none()
            .h_full()
            .overflow_hidden()
            .child(
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .bottom_0()
                    .w(px(collapsed_w))
                    .child(rail)
                    .with_animation(
                        SharedString::from(format!("sb-rail-{anim_gen}")),
                        Animation::new(dur).with_easing(ease_out_quint()),
                        move |d, t| {
                            let w = from + (to - from) * t;
                            let norm = ((w - collapsed_w) / span).clamp(0.0, 1.0);
                            d.opacity(1.0 - norm)
                        },
                    ),
            )
            .child(
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .bottom_0()
                    .w(px(expanded_w))
                    .child(expanded)
                    .with_animation(
                        SharedString::from(format!("sb-full-{anim_gen}")),
                        Animation::new(dur).with_easing(ease_out_quint()),
                        move |d, t| {
                            let w = from + (to - from) * t;
                            let norm = ((w - collapsed_w) / span).clamp(0.0, 1.0);
                            d.opacity(norm)
                        },
                    ),
            )
            .with_animation(
                SharedString::from(format!("sb-w-{anim_gen}")),
                Animation::new(dur).with_easing(ease_out_quint()),
                move |d, t| {
                    let w = from + (to - from) * t;
                    width_cell.set(w);
                    d.w(px(w))
                },
            )
            .into_any_element()
    }

    /// The sidebar as a slide-over (watch pages and narrow windows), animated smoothly
    /// on both open and close like youtube.com.
    fn render_drawer(&mut self, window: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        if (!self.drawer_open && !self.drawer_closing) || !self.menu_is_drawer(window) {
            return None;
        }
        let p = pal(cx);
        let rem_scale = (f32::from(window.rem_size()) / 16.0).max(0.5);
        let expanded_w = EXPANDED_SIDEBAR_WIDTH * rem_scale;
        let side = self.render_sidebar(true, window, cx);
        let open = self.drawer_open;
        let drawer_ms = crate::ui::motion::drawer_ms();
        let from = self.drawer_anim_from;
        let target = if open { 1.0f32 } else { 0.0f32 };
        let anim_gen = self.drawer_anim_gen;
        let progress = self.drawer_progress.clone();
        if drawer_ms == 0 {
            if !open {
                return None;
            }
            progress.set(1.0);
            return Some(
                div()
                    .absolute()
                    .left_0()
                    .right_0()
                    .bottom_0()
                    .top(rems(3.5))
                    .child(
                        div()
                            .id("drawer-scrim")
                            .absolute()
                            .inset_0()
                            .bg(hsla(0., 0., 0., 0.45))
                            .occlude()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.set_drawer_open(false, cx);
                            })),
                    )
                    .child(
                        div()
                            .id("drawer")
                            .absolute()
                            .top_0()
                            .bottom_0()
                            .left_0()
                            .bg(p.bg)
                            .border_r_1()
                            .border_color(p.border)
                            .shadow_2xl()
                            .occlude()
                            .child(side),
                    )
                    .into_any_element(),
            );
        }
        let dur = std::time::Duration::from_millis(((target - from).abs() * drawer_ms as f32).max(60.0) as u64);
        let slide = crate::ui::motion::mode() != crate::ui::motion::MotionMode::Minimal;
        Some(
            div()
                .absolute()
                .left_0()
                .right_0()
                .bottom_0()
                .top(rems(3.5))
                .child(
                    div()
                        .id("drawer-scrim")
                        .absolute()
                        .inset_0()
                        .when(open, |d| {
                            d.occlude().on_click(cx.listener(|this, _, _, cx| {
                                this.set_drawer_open(false, cx);
                            }))
                        })
                        .with_animation(
                            SharedString::from(format!("drawer-scrim-{anim_gen}")),
                            Animation::new(dur).with_easing(ease_out_quint()),
                            move |d, t| {
                                let v = from + (target - from) * t;
                                d.bg(hsla(0., 0., 0., 0.45 * v))
                            },
                        ),
                )
                .child(
                    div()
                        .id("drawer")
                        .absolute()
                        .top_0()
                        .bottom_0()
                        .bg(p.bg)
                        .border_r_1()
                        .border_color(p.border)
                        .shadow_2xl()
                        .when(open, |d| d.occlude())
                        .child(side)
                        .with_animation(
                            SharedString::from(format!("drawer-slide-{anim_gen}")),
                            Animation::new(dur).with_easing(ease_out_quint()),
                            move |d, t| {
                                let v = from + (target - from) * t;
                                progress.set(v);
                                if slide {
                                    d.left(px(-expanded_w * (1.0 - v)))
                                } else {
                                    d.left_0().opacity(v)
                                }
                            },
                        ),
                )
                .into_any_element(),
        )
    }

    pub(crate) fn watch_scroll_mini_active(&self, cx: &App) -> bool {
        if !matches!(self.route, Route::Watch { .. }) {
            return false;
        }
        if !store::settings_snapshot().miniplayer_while_scrolling {
            return false;
        }
        if cx.global::<UiState>().fullscreen || super::music::on(cx) {
            return false;
        }
        if self.watch_mini_page != Some(self.page.entity_id()) || !self.watch_scrolled_out || self.watch_mini_dismissed {
            return false;
        }
        let pl = self.current_player(cx);
        if crate::ui::pip::owner(cx).as_ref() == Some(&pl) {
            return false;
        }
        Self::mini_video(pl.read(cx)).is_some()
    }

    fn scroll_watch_to_top(&mut self, cx: &mut Context<Self>) {
        if let Ok(watch) = self.page.clone().downcast::<crate::ui::pages::watch::WatchPage>() {
            watch.update(cx, |page, cx| {
                page.scroll_to_top();
                cx.notify();
            });
        }
        self.watch_scrolled_out = false;
        self.watch_mini_dismissed = false;
        self.mini_visible = false;
    }

    fn render_mini_player(&mut self, window: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let pl = self.current_player(cx);
        if crate::ui::pip::owner(cx).as_ref() == Some(&pl) || super::music::on(cx) {
            self.mini_visible = false;
            return None;
        }
        let p = pal(cx);
        let Some(video) = Self::mini_video(pl.read(cx)).cloned() else {
            self.mini_visible = false;
            return None;
        };
        let scroll_mini = self.watch_scroll_mini_active(cx);
        if matches!(self.route, Route::Shorts(_)) || (matches!(self.route, Route::Watch { .. }) && !scroll_mini) {
            self.mini_visible = false;
            return None;
        }
        if !self.mini_visible {
            let vp = window.viewport_size();
            self.mini_geom = clamp_mini(
                (MINI_DEFAULT_RIGHT, MINI_DEFAULT_BOTTOM, self.mini_geom.2),
                vp.width.into(),
                vp.height.into(),
            );
            self.mini_visible = true;
            self.mini_anim_gen = self.mini_anim_gen.wrapping_add(1);
        }
        let id = video.id.clone();
        let is_short = video.is_short;
        let (right, bottom, w) = self.mini_geom;
        let h = w * 9.0 / 16.0;
        let start = |resize: bool| {
            cx.listener(move |this: &mut Self, ev: &MouseDownEvent, _, cx| {
                cx.stop_propagation();
                let (right, bottom, w) = this.mini_geom;
                this.mini_drag = Some(MiniDrag { resize, start: ev.position, right, bottom, w, moved: false, from_video: false });
                cx.notify();
            })
        };
        let mini_box = div()
                .absolute()
                .right(px(right))
                .bottom(px(bottom))
                .w(px(w))
                .rounded(crate::player::view::mini_player_radius())
                .overflow_hidden()
                .bg(p.surface2)
                .shadow_2xl()
                .border_1()
                .border_color(p.border)
                // the cards under the mini player must not get its clicks and hovers
                // (a click on the video opened the video beneath it instead)
                .occlude()
                // the video itself is drawn over this slot by `Shell`
                .child(div().w_full().h(px(h)).child(crate::ui::slot::slot_canvas(cx.global::<crate::ui::slot::MiniSlot>().for_window(window))))
                .child(
                    div()
                        .id("mini-info")
                        .flex()
                        .flex_col()
                        .px_3()
                        .py_2()
                        // drag to move; a click without dragging opens the video
                        .cursor_grab()
                        .on_mouse_down(MouseButton::Left, start(false))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            if std::mem::take(&mut this.mini_dragged) {
                                return;
                            }
                            if this.watch_scroll_mini_active(cx) {
                                this.scroll_watch_to_top(cx);
                                cx.notify();
                                return;
                            }
                            let route = if is_short && !store::settings_snapshot().shorts_in_player {
                                Route::Shorts(Some(id.clone()))
                            } else {
                                Route::Watch { id: id.clone(), playlist: None, start: None }
                            };
                            this.go(route, window, cx)
                        }))
                        .child(div().text_sm().font_weight(FontWeight::SEMIBOLD).text_color(p.text).truncate().child(video.title.clone()))
                        .child(div().text_xs().text_color(p.text2).truncate().child(video.channel_name.clone())),
                )
                // resize from the top and left edges (the player is anchored bottom-right);
                // thin strips, so the player's own buttons stay clickable
                .child(deferred(div().id("mini-resize-top").absolute().top_0().left_0().right_0().h(px(6.)).cursor(CursorStyle::ResizeUpDown).on_mouse_down(MouseButton::Left, start(true))))
                .child(deferred(div().id("mini-resize-left").absolute().top_0().left_0().bottom_0().w(px(6.)).cursor(CursorStyle::ResizeLeftRight).on_mouse_down(MouseButton::Left, start(true))))
                .child(deferred(div().id("mini-resize-corner").absolute().top_0().left_0().size(px(12.)).cursor(CursorStyle::ResizeUpLeftDownRight).on_mouse_down(MouseButton::Left, start(true))));
        if self.mini_drag.is_some() {
            return Some(mini_box.into_any_element());
        }
        let rise = crate::ui::motion::slide_px(14.0);
        let anim_gen = self.mini_anim_gen;
        Some(match crate::ui::motion::base() {
            Some(dur) => mini_box
                .with_animation(
                    SharedString::from(format!("mini-in-{anim_gen}")),
                    Animation::new(dur).with_easing(ease_out_quint()),
                    move |d, t| {
                        let d = d.opacity(t);
                        if rise > 0.0 { d.bottom(px(bottom - (1.0 - t) * rise)) } else { d }
                    },
                )
                .into_any_element(),
            None => mini_box.into_any_element(),
        })
    }

    /// While the mini player is dragged: a layer over the whole window that follows
    /// the pointer (so nothing underneath reacts) and ends the drag on release.
    fn render_mini_drag(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        self.mini_drag.as_ref()?;
        Some(
            // deferred: above the mini player's video, which `Shell` draws over this view
            deferred(div()
                .id("mini-drag")
                .absolute()
                .inset_0()
                .occlude()
                .cursor(if self.mini_drag.as_ref().is_some_and(|d| d.resize) { CursorStyle::ResizeUpLeftDownRight } else { CursorStyle::ClosedHand })
                .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, window, cx| {
                    let Some(d) = this.mini_drag.as_mut() else { return };
                    if ev.pressed_button != Some(MouseButton::Left) {
                        this.end_mini_drag(cx);
                        return;
                    }
                    let dx: f32 = (ev.position.x - d.start.x).into();
                    let dy: f32 = (ev.position.y - d.start.y).into();
                    if dx.abs() + dy.abs() > 4.0 {
                        d.moved = true;
                    }
                    let vp = window.viewport_size();
                    let (vw, vh): (f32, f32) = (vp.width.into(), vp.height.into());
                    let (right, bottom, w) = if d.resize {
                        // the edge moved furthest decides (the top edge in width units)
                        let delta = if dx.abs() >= (dy * 16.0 / 9.0).abs() { dx } else { dy * 16.0 / 9.0 };
                        let w = (d.w - delta).clamp(MINI_MIN_W, (vw - d.right - 8.0).clamp(MINI_MIN_W, MINI_MAX_W));
                        (d.right, d.bottom, w)
                    } else {
                        (d.right - dx, d.bottom - dy, d.w)
                    };
                    this.mini_geom = clamp_mini((right, bottom, w), vw, vh);
                    cx.notify();
                }))
                .on_mouse_up(MouseButton::Left, cx.listener(|this, _, _, cx| this.end_mini_drag(cx)))
                .on_mouse_up_out(MouseButton::Left, cx.listener(|this, _, _, cx| this.end_mini_drag(cx)))
                )
                .into_any_element(),
        )
    }

    fn end_mini_drag(&mut self, cx: &mut Context<Self>) {
        if let Some(d) = self.mini_drag.take() {
            // the title strip's click after a drag from it isn't a click; a drag from
            // the video ends on the overlay, so no click follows it there
            self.mini_dragged = d.moved && !d.from_video;
            let (r, b, w) = self.mini_geom;
            store::kv_set("mini_geom", &format!("{r:.0},{b:.0},{w:.0}"));
        }
        cx.notify();
    }

    fn render_menu(&mut self, window: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        menu_element(window, cx)
    }

    fn render_dialog(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let p = pal(cx);
        let d = self.dialog.as_ref()?;
        let wide = matches!(d, Dialog::SignIn | Dialog::WebSignIn);
        let body: AnyElement = match d {
            Dialog::SignIn => self.render_sign_in(cx),
            Dialog::WebSignIn => self.render_web_sign_in(cx),
            Dialog::SaveToPlaylist(v) => {
                let v = v.clone();
                let hide_local = store::settings_snapshot().only_youtube_playlists_in_save && crate::api::auth::signed_in();
                let pls = if hide_local { Vec::new() } else { store::playlists() };
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .pb_2()
                            .child(div().flex_1().text_base().font_weight(FontWeight::SEMIBOLD).text_color(p.text).child(t("Save video to…")))
                            .child(icon_button("dlg-save-close", "x", cx).on_click(cx.listener(|this, _, _, cx| {
                                this.dialog = None;
                                cx.notify();
                            }))),
                    )
                    .children(pls.into_iter().map(|pl| {
                        let contains = store::playlist_contains(pl.id, &v.id);
                        let v2 = v.clone();
                        div()
                            .id(SharedString::from(format!("dlg-pl-{}", pl.id)))
                            .flex()
                            .items_center()
                            .gap_3()
                            .py_2()
                            .px_2()
                            .rounded_md()
                            .cursor_pointer()
                            .hover(move |s| s.bg(p.hover))
                            .child(icon(if contains { "square-check" } else { "square" }).text_color(p.text))
                            .child(div().flex_1().text_sm().text_color(p.text).child(if pl.protected { t(&pl.name).to_string() } else { pl.name.clone() }))
                            .child(icon(if pl.protected { "lock" } else { "globe-lock" }).size_4().text_color(p.text3))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if store::playlist_contains(pl.id, &v2.id) {
                                    store::playlist_remove(pl.id, &v2.id);
                                    toast(cx, tf!("Removed from {0}", pl.name));
                                } else {
                                    store::playlist_add(pl.id, &v2);
                                    toast(cx, tf!("Saved to playlist “{0}”", pl.name));
                                    this.dialog = None;
                                }
                                cx.notify();
                            }))
                    }))
                    .when(crate::api::auth::signed_in(), |d| {
                        let favorite = self.yt_playlists.as_deref().and_then(account_favorites);
                        let rows: Vec<AnyElement> = match &self.yt_playlists {
                            None => vec![div().py_2().px_2().text_sm().text_color(p.text2).child(t("Loading your YouTube playlists…")).into_any_element()],
                            Some(list) => list
                                .iter()
                                .filter(|pl| pl.id != "LL" && favorite.is_none_or(|favorite| pl.id != favorite.id))
                                .map(|pl| {
                                    let (pid, name, vid) = (pl.id.clone(), pl.title.clone(), v.id.clone());
                                    let state = self.yt_saved.get(&(pid.clone(), vid.clone())).copied();
                                    let (saved, pending) = state.unwrap_or((false, false));
                                    div()
                                        .id(SharedString::from(format!("dlg-yt-{}", pl.id)))
                                        .flex()
                                        .items_center()
                                        .gap_3()
                                        .py_2()
                                        .px_2()
                                        .rounded_md()
                                        .cursor_pointer()
                                        .hover(move |s| s.bg(p.hover))
                                        .child(icon(if pending { "loader" } else if saved { "square-check" } else { "square" }).text_color(p.text))
                                        .child(div().flex_1().text_sm().text_color(p.text).truncate().child(pl.title.clone()))
                                        .child(icon("list-video").size_4().text_color(p.text3))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            if pending {
                                                return;
                                            }
                                            // a second click removes it again, like youtube.com's checkboxes (#268)
                                            let save = !saved;
                                            let key = (pid.clone(), vid.clone());
                                            this.yt_saved.insert(key.clone(), (saved, true));
                                            cx.notify();
                                            let (pid, name, vid) = (pid.clone(), name.clone(), vid.clone());
                                            cx.spawn(async move |this, cx| {
                                                let res = blocking(move || {
                                                    if save {
                                                        crate::api::auth::add_to_playlist(&pid, &vid)
                                                    } else {
                                                        crate::api::auth::remove_many_from_playlist(&pid, &[vid])
                                                    }
                                                })
                                                .await;
                                                let _ = this.update(cx, |this, cx| {
                                                    match res {
                                                        Ok(()) => {
                                                            this.yt_saved.insert(key, (save, false));
                                                            toast(cx, if save { tf!("Saved to playlist “{0}”", name) } else { tf!("Removed from {0}", name) });
                                                            if save && matches!(this.dialog, Some(Dialog::SaveToPlaylist(_))) {
                                                                this.dialog = None;
                                                            }
                                                        }
                                                        Err(_) => {
                                                            this.yt_saved.insert(key, (saved, false));
                                                            toast(cx, t("Couldn't save to that YouTube playlist"));
                                                        }
                                                    }
                                                    cx.notify();
                                                });
                                            })
                                            .detach();
                                        }))
                                        .into_any_element()
                                })
                                .collect(),
                        };
                        d.child(div().pt_3().pb_1().px_2().text_xs().font_weight(FontWeight::SEMIBOLD).text_color(p.text2).child(t("Your YouTube playlists")))
                            .when_some(self.favorite_membership.as_ref().filter(|f| f.video == v.id), |d, favorite| {
                                let pending = favorite.pending;
                                let contains = favorite.contains;
                                d.child(div()
                                    .id("dlg-account-favorites")
                                    .flex().items_center().gap_3().py_2().px_2().rounded_md()
                                    .child(icon(match (pending, contains) {
                                        (true, _) => "loader",
                                        (false, Some(true)) => "square-check",
                                        (false, Some(false)) => "square",
                                        (false, None) => "refresh-cw",
                                    }).text_color(p.text))
                                    .child(div().flex_1().text_sm().text_color(p.text).child(t("Favorites")))
                                    .when(!pending, |row| row.cursor_pointer().hover(move |s| s.bg(p.hover)).on_click(
                                        cx.listener(move |a, _, _, cx| a.update_favorite_membership(contains.map(|saved| !saved), cx)),
                                    )))
                            })
                            .children(rows)
                    })
                    .child(
                        div()
                            .id("dlg-new")
                            .flex()
                            .items_center()
                            .gap_3()
                            .mt_2()
                            .py_2()
                            .px_2()
                            .rounded_md()
                            .cursor_pointer()
                            .hover(move |s| s.bg(p.hover))
                            .child(icon("plus").text_color(p.text))
                            .child(div().text_sm().text_color(p.text).child(t("Create new playlist")))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                let v3 = v.clone();
                                this.dialog = None;
                                cx.notify();
                                let v4 = v3.clone();
                                // window.defer, not defer_in: prompt_text updates this same
                                // AppView, which defer_in would still be holding (a crash)
                                window.defer(cx, move |window, cx| {
                                    prompt_text("New playlist", "Playlist name", window, cx, move |name, _, cx| {
                                        let id = store::playlist_create(&name);
                                        store::playlist_add(id, &v4);
                                        toast(cx, tf!("Saved to playlist “{0}”", name));
                                    });
                                });
                            })),
                    )
                    .into_any_element()
            }
            Dialog::TextPrompt { title, .. } => div()
                .flex()
                .flex_col()
                .gap_4()
                .child(div().text_base().font_weight(FontWeight::SEMIBOLD).text_color(p.text).child(t(title).to_string()))
                .child(div().border_b_1().border_color(p.text2).pb_1().child(Input::new(&self.dialog_input).appearance(false)))
                .child(
                    div().flex().justify_end().gap_2().child(pill("dlg-cancel", None, "Cancel", cx).on_click(cx.listener(|this, _, _, cx| {
                        this.dialog = None;
                        cx.notify();
                    }))).child(
                        pill("dlg-ok", None, if title == "Open YouTube link" { "Open" } else { "Create" }, cx).bg(p.link).text_color(white()).on_click(cx.listener(|this, _, window, cx| {
                            let v = this.dialog_input.read(cx).value().to_string();
                            if let Some(Dialog::TextPrompt { on_submit, .. }) = this.dialog.take()
                                && !v.trim().is_empty() {
                                    on_submit(v.trim().to_string(), window, cx);
                                }
                            cx.notify();
                        })),
                    ),
                )
                .into_any_element(),
            Dialog::Confirm { title, body, confirm, .. } => div()
                .flex()
                .flex_col()
                .gap_4()
                .child(div().text_base().font_weight(FontWeight::SEMIBOLD).text_color(p.text).child(t(title).to_string()))
                .child(div().text_sm().text_color(p.text2).child(t(body).to_string()))
                .child(
                    div().flex().justify_end().gap_2().child(pill("dlg-cancel", None, "Cancel", cx).on_click(cx.listener(|this, _, _, cx| {
                        this.dialog = None;
                        cx.notify();
                    }))).child(
                        pill("dlg-ok", None, confirm.clone(), cx).bg(rgb(0xcc0000)).text_color(white()).on_click(cx.listener(|this, _, window, cx| this.confirm_dialog(window, cx))),
                    ),
                )
                .into_any_element(),
            Dialog::OfflineDirChange { new_dir, count } => {
                let dir_move = new_dir.clone();
                let dir_del = new_dir.clone();
                let count = *count;
                div()
                    .flex()
                    .flex_col()
                    .gap_4()
                    .child(div().text_base().font_weight(FontWeight::SEMIBOLD).text_color(p.text).child(t("Change offline storage folder")))
                    .child(
                        div()
                            .text_sm()
                            .text_color(p.text2)
                            .child(tf!("You have {0} saved offline videos in the current folder. What would you like to do with them?", count)),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .justify_end()
                            .gap_2()
                            .child(pill("dlg-off-cancel", None, "Cancel", cx).on_click(cx.listener(|this, _, _, cx| {
                                this.dialog = None;
                                cx.notify();
                            })))
                            .child(
                                pill("dlg-off-delete", Some("trash-2"), "Delete old data", cx)
                                    .bg(rgb(0xcc0000))
                                    .text_color(white())
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.dialog = None;
                                        let dir = dir_del.clone();
                                        window.defer(cx, move |_, cx| crate::offline::delete_all_and_set_dir(dir, cx));
                                        cx.notify();
                                    })),
                            )
                            .child(
                                pill("dlg-off-move", Some("folder-cog"), "Move to new folder", cx)
                                    .bg(p.link)
                                    .text_color(white())
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.dialog = None;
                                        let dir = dir_move.clone();
                                        window.defer(cx, move |_, cx| crate::offline::move_all_to_dir(dir, cx));
                                        cx.notify();
                                    })),
                            ),
                    )
                    .into_any_element()
            }
        };
        Some(
            deferred(
                crate::ui::motion::backdrop_in(
                    "dialog-bg-in",
                    0.5,
                    div()
                        .id("dialog-backdrop")
                        .absolute()
                        .inset_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .occlude()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.dialog = None;
                            cx.notify();
                        }))
                        .child(crate::ui::motion::dialog_in(
                            "dialog-in",
                            div()
                                .id("dialog")
                                .w(px(if wide { 420. } else { 380. }))
                                .max_h(px(520.))
                                .overflow_y_scroll()
                                .p_5()
                                .rounded(px(12.))
                                .bg(p.surface2)
                                .shadow_2xl()
                                .on_click(|_, _, cx| cx.stop_propagation())
                                .child(body),
                        )),
                ),
            )
            .with_priority(4)
            .into_any_element(),
        )
    }

    fn start_selection_translate(&mut self, text: String, cx: &mut Context<Self>) {
        let (_, raw_source_name) = crate::api::translate::configured_source();
        let source_name = t(raw_source_name).to_string();
        let (target_code, raw_target_name) = crate::api::translate::configured_target();
        let target_name = t(raw_target_name).to_string();
        self.translate_serial += 1;
        let serial = self.translate_serial;
        self.translate_popup = Some(SelectionTranslatePopup {
            source: text.clone(),
            source_name,
            target_name,
            loading: true,
            translated: None,
            error: None,
            serial,
        });
        cx.notify();
        cx.spawn(async move |this, cx| {
            let res = blocking(move || crate::api::translate::translate(&text, target_code)).await;
            let _ = this.update(cx, |a, cx| {
                if let Some(p) = a.translate_popup.as_mut().filter(|p| p.serial == serial) {
                    p.loading = false;
                    match res {
                        Ok(tr) => p.translated = Some(tr),
                        Err(e) => p.error = Some(crate::ui::friendly_error(&e.to_string())),
                    }
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn render_translate_popup(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let popup = self.translate_popup.as_ref()?;
        let p = pal(cx);
        let copy_text = popup.translated.clone();
        let serial = popup.serial;
        Some(
            deferred(
                crate::ui::motion::popover_in(
                    SharedString::from(format!("sel-tr-pop-{serial}")),
                    div()
                        .id("selection-translate-popup")
                        .occlude()
                        .absolute()
                        .top(px(64.))
                        .right_4()
                        .w(px(380.))
                        .max_w(relative(0.92))
                        .max_h(px(420.))
                        .flex()
                        .flex_col()
                        .rounded_xl()
                        .bg(p.surface2)
                        .border_1()
                        .border_color(p.border)
                        .shadow_2xl()
                        .overflow_hidden()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                            if cx.try_global::<OpenMenu>().and_then(|m| m.0.as_ref()).is_some() {
                                return;
                            }
                            this.translate_popup = None;
                            cx.notify();
                        }))
                        .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .px_3()
                            .py_2()
                            .border_b_1()
                            .border_color(p.border)
                            .bg(p.surface)
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_1()
                                    .min_w_0()
                                    .child(
                                        div()
                                            .id("sel-tr-src-lang")
                                            .flex()
                                            .items_center()
                                            .gap_1()
                                            .min_w_0()
                                            .px_1p5()
                                            .py_1()
                                            .rounded_md()
                                            .cursor_pointer()
                                            .hover(move |s| s.bg(p.hover))
                                            .text_xs()
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(p.text2)
                                            .child(div().truncate().child(popup.source_name.clone()))
                                            .child(icon("chevron-down").size_3().text_color(p.text2))
                                            .on_click(cx.listener(|this, ev: &ClickEvent, window, cx| {
                                                cx.stop_propagation();
                                                let cur_src = store::settings_snapshot().translate_source_lang.clone();
                                                let src = this.translate_popup.as_ref().map(|p| p.source.clone()).unwrap_or_default();
                                                let items = source_language_menu_items(&cur_src, false, move |code, window, cx| {
                                                    store::update_settings(|s| s.translate_source_lang = code.to_string());
                                                    if !src.is_empty() {
                                                        translate_selection(src.clone(), window, cx);
                                                    }
                                                    cx.refresh_windows();
                                                });
                                                // Anchor cleanly below the 56px topbar so the menu never overlaps the globe icon.
                                let pos = point(ev.position().x, ev.position().y.max(px(52.)));
                                open_menu(pos, items, window, cx);
                                            })),
                                    )
                                    .child(div().text_xs().text_color(p.text2).child("→"))
                                    .child(
                                        div()
                                            .id("sel-tr-lang")
                                            .flex()
                                            .items_center()
                                            .gap_1()
                                            .min_w_0()
                                            .px_1p5()
                                            .py_1()
                                            .rounded_md()
                                            .cursor_pointer()
                                            .hover(move |s| s.bg(p.hover))
                                            .text_xs()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(p.text)
                                            .child(div().truncate().child(popup.target_name.clone()))
                                            .child(icon("chevron-down").size_3().text_color(p.text2))
                                            .on_click(cx.listener(|this, ev: &ClickEvent, window, cx| {
                                                cx.stop_propagation();
                                                let cur_cfg = store::settings_snapshot().translate_lang.clone();
                                                let src = this.translate_popup.as_ref().map(|p| p.source.clone()).unwrap_or_default();
                                                let items = translation_language_menu_items(&cur_cfg, false, move |code, window, cx| {
                                                    store::update_settings(|s| s.translate_lang = code.to_string());
                                                    if !src.is_empty() {
                                                        translate_selection(src.clone(), window, cx);
                                                    }
                                                    cx.refresh_windows();
                                                });
                                                // Anchor cleanly below the 56px topbar so the menu never overlaps the globe icon.
                                let pos = point(ev.position().x, ev.position().y.max(px(52.)));
                                open_menu(pos, items, window, cx);
                                            })),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_none()
                                    .items_center()
                                    .gap_1()
                                    .child({
                                        let is_bing = store::settings_snapshot().translate_engine == "bing";
                                        let src = popup.source.clone();
                                        div()
                                            .id("sel-tr-engine")
                                            .px_2()
                                            .py_0p5()
                                            .rounded_md()
                                            .bg(p.chip)
                                            .cursor_pointer()
                                            .hover(move |s| s.bg(p.hover))
                                            .text_size(px(11.))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(p.text2)
                                            .child(if is_bing { "Bing" } else { "Google" })
                                            .on_click(move |_, window, cx| {
                                                cx.stop_propagation();
                                                let next = if is_bing { "google" } else { "bing" };
                                                store::update_settings(|s| s.translate_engine = next.to_string());
                                                translate_selection(src.clone(), window, cx);
                                                cx.refresh_windows();
                                            })
                                    })
                                    .when_some(copy_text, |d, tr| {
                                        d.child(
                                            icon_button("sel-tr-copy", "copy", cx)
                                                .size_7()
                                                .tooltip(|window, cx| Tooltip::new(t("Copy")).build(window, cx))
                                                .on_click(move |_, _, cx| copy_text_to_clipboard(tr.clone(), cx)),
                                        )
                                    })
                                    .child(
                                        icon_button("sel-tr-close", "x", cx)
                                            .size_7()
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.translate_popup = None;
                                                cx.notify();
                                            })),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .id("sel-tr-body")
                            .flex()
                            .flex_col()
                            .gap_3()
                            .p_3()
                            .overflow_y_scroll()
                            .child(
                                div()
                                    .p_2()
                                    .rounded_lg()
                                    .bg(p.bg)
                                    .text_xs()
                                    .text_color(p.text2)
                                    .child(crate::ui::widgets::selectable_text(
                                        SharedString::from(format!("sel-tr-src-{serial}")),
                                        popup.source.clone(),
                                    )),
                            )
                            .child(if popup.loading {
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .py_2()
                                    .text_sm()
                                    .text_color(p.text2)
                                    .child(spinner(cx))
                                    .child(t("Translating…"))
                                    .into_any_element()
                            } else if let Some(err) = &popup.error {
                                div()
                                    .text_sm()
                                    .text_color(rgb(0xff4e45))
                                    .child(err.clone())
                                    .into_any_element()
                            } else if let Some(tr) = &popup.translated {
                                div()
                                    .text_sm()
                                    .text_color(p.text)
                                    .child(crate::ui::widgets::selectable_text(
                                        SharedString::from(format!("sel-tr-out-{serial}")),
                                        tr.clone(),
                                    ))
                                    .into_any_element()
                            } else {
                                div().into_any_element()
                            }),
                    ),
                ),
            )
            .with_priority(2)
            .into_any_element(),
        )
    }

    fn render_toasts(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let toasts = cx.try_global::<Toasts>().map(|t| t.items.clone()).unwrap_or_default();
        div()
            .absolute()
            .left_4()
            .bottom_4()
            .flex()
            .flex_col()
            .gap_2()
            .children(toasts.into_iter().map(|t| {
                let anim_id = SharedString::from(format!("toast-in-{}", t.id));
                let el = div()
                    .flex()
                    .items_center()
                    .gap_4()
                    .px_4()
                    .py_3()
                    .rounded_lg()
                    .bg(rgb(0x323232))
                    .text_sm()
                    .text_color(white())
                    .shadow_lg()
                    .child(t.text.clone())
                    .when_some(t.action.clone(), |d, (label, f)| {
                        let id = t.id;
                        d.child(
                            div()
                                .id(SharedString::from(format!("toast-{id}")))
                                .text_color(rgb(0x3ea6ff))
                                .font_weight(FontWeight::SEMIBOLD)
                                .cursor_pointer()
                                .child(label)
                                .on_click(move |_, window, cx| {
                                    f(window, cx);
                                    cx.default_global::<Toasts>().items.retain(|x| x.id != id);
                                    cx.refresh_windows();
                                }),
                        )
                    })
                    .children(t.extra.clone().into_iter().enumerate().map(|(i, (label, f))| {
                        let id = t.id;
                        div()
                            .id(SharedString::from(format!("toast-{id}-{i}")))
                            .text_color(rgb(0x3ea6ff))
                            .font_weight(FontWeight::SEMIBOLD)
                            .cursor_pointer()
                            .child(label)
                            .on_click(move |_, window, cx| {
                                f(window, cx);
                                cx.default_global::<Toasts>().items.retain(|x| x.id != id);
                                cx.refresh_windows();
                            })
                    }));
                crate::ui::motion::toast_in(anim_id, el)
            }))
    }
}

impl Render for AppView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        crate::perf::add(&crate::perf::APP_RENDERS, 1);
        let wid = self.window_id;
        CONTROL_RECTS.with(|r| {
            if let Some(entry) = r.borrow_mut().get_mut(&wid) {
                entry.0.clear();
            }
        });
        // once per expiry: the browser session stopped counting towards the YouTube history (#519)
        {
            static TOLD: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
            let expired = crate::api::web::expired();
            if expired && !TOLD.swap(true, std::sync::atomic::Ordering::SeqCst) {
                cx.defer(|cx| {
                    toast_with_action(
                        cx,
                        t("Your browser session expired, so videos you watch don't reach your YouTube history"),
                        Some((t("Connect").into(), Arc::new(|_, cx| open_web_sign_in(cx)))),
                    )
                });
            } else if !expired {
                TOLD.store(false, std::sync::atomic::Ordering::SeqCst);
            }
        }
        {
            static FIRST: std::sync::Once = std::sync::Once::new();
            FIRST.call_once(|| crate::perf::mark("first frame"));
        }
        if std::mem::take(&mut self.rebuild_page) {
            crate::ui::slot::clear_slot(window, cx);
            self.page = build_page(&self.route, window, cx);
            window.set_window_title(&format!("{} - Stream Tube", self.route.title()));
        } else if std::mem::take(&mut self.reload_page) {
            // account changed: feeds that depend on it are rebuilt (the watch page keeps playing)
            if matches!(self.route, Route::Home | Route::Subscriptions | Route::Channels) {
                self.page = build_page(&self.route, window, cx);
            }
        }
        self.sync_account_playlists(cx);
        self.sync_favorite_membership(cx);
        if let Some(id) = self.pending_watch_sync.take()
            && let Route::Watch { id: cur, playlist, .. } = &self.route
                && *cur != id {
                    let r = Route::Watch { id, playlist: playlist.clone(), start: None };
                    let page = build_page(&r, window, cx);
                    let old = std::mem::replace(&mut self.route, r);
                    let old_page = std::mem::replace(&mut self.page, page);
                    self.history.push((old, old_page));
                }
        let p = pal(cx);
        let is_watch = matches!(self.route, Route::Watch { .. });
        let is_shorts = matches!(self.route, Route::Shorts(_));
        // only on a change: writing a global notifies its observers, this view among them
        let vp = window.viewport_size();
        let tab_bar_open = self.tab_bar_visible(cx);
        if !self.menu_is_drawer(window) {
            // widened past the breakpoint: the menu sits beside the page again
            self.close_drawer_immediately();
        }
        let drawer_open = self.drawer_open;
        let drawer_closing = self.drawer_closing;
        let drawer_anim_gen = self.drawer_anim_gen;
        let ui = *cx.global::<UiState>();
        if ui.viewport != vp
            || ui.shorts != is_shorts
            || ui.tab_bar_open != tab_bar_open
            || ui.drawer_open != drawer_open
            || ui.drawer_closing != drawer_closing
            || ui.drawer_anim_gen != drawer_anim_gen
        {
            let ui = cx.global_mut::<UiState>();
            ui.viewport = vp;
            ui.shorts = is_shorts;
            ui.tab_bar_open = tab_bar_open;
            ui.drawer_open = drawer_open;
            ui.drawer_closing = drawer_closing;
            ui.drawer_anim_gen = drawer_anim_gen;
        }
        let fullscreen = ui.fullscreen && (is_watch || is_shorts);
        let mut root = div()
            .image_cache(self.images.clone())
            .id("app-root")
            .track_focus(&self.focus)
            .key_context("StreamTube")
            .size_full()
            .relative()
            .flex()
            .flex_col()
            .bg(p.bg)
            .text_color(p.text)
            .font_family(".SystemUIFont")
            .capture_key_down(cx.listener(Self::capture_fullscreen_escape))
            .on_key_down(cx.listener(Self::on_key))
            .on_key_up(cx.listener(Self::on_key_up))
            .on_mouse_down(
                MouseButton::Navigate(NavigationDirection::Back),
                cx.listener(|this, _, window, cx| this.back(window, cx)),
            )
            .on_mouse_down(
                MouseButton::Navigate(NavigationDirection::Forward),
                cx.listener(|this, _, window, cx| this.forward(window, cx)),
            )
            .on_mouse_down(MouseButton::Right, |ev, window, cx| {
                let selected = gpui_kit::base::TextSelection::selected_text(window, cx).trim().to_string();
                if selected.is_empty() {
                    return;
                }
                let copy_str = selected.clone();
                let mut items = vec![MenuItem::new("copy", t("Copy"), move |_, cx| {
                    copy_text_to_clipboard(copy_str.clone(), cx);
                })];
                if !crate::offline::is_network_offline() && crate::api::translate::is_translatable(&selected) {
                    let (_, raw_name) = crate::api::translate::configured_target();
                    let target_name = t(raw_name);
                    let tr_str = selected;
                    items.push(MenuItem::new("globe", tf!("Translate to {0}", target_name), move |window, cx| {
                        translate_selection(tr_str.clone(), window, cx);
                    }));
                }
                open_menu(ev.position, items, window, cx);
            });
        if !is_shorts {
            crate::player::shorts_preload::clear();
        }
        let page_id = self.page.entity_id();
        let sidebar_animating = self.sidebar_animating;
        let clip = cx.global::<crate::ui::slot::PageClip>().for_window(window);
        let page_area = div()
            .relative()
            .overflow_hidden()
            // the players drawn over this area (by `Shell`) are clipped to it
            .child(canvas(move |b, _, _| clip.set(Some(b)), |_, _, _, _| {}).absolute().size_full())
            // Measure inside the page's px_6 gutters before the cached page lays out its cards.
            .child(
                canvas(
                    move |bounds, _, cx| {
                        if sidebar_animating {
                            return;
                        }
                        let width = bounds.size.width;
                        if cx.global::<UiState>().content_width != width {
                            cx.global_mut::<UiState>().content_width = width;
                            cx.notify(page_id);
                        }
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .left_6()
                .right_6()
                .top_0()
                .h_0(),
            )
            .child(crate::ui::motion::page_in(
                SharedString::from(format!("page-in-{}", self.page.entity_id())),
                div()
                    .size_full()
                    .child(self.page.clone().cached(StyleRefinement::default().size_full())),
            ))
            // youtube.com's thin bar across the top while a page opens: it runs to the
            // end and fades, once for each page shown (back and forward too)
            .when(crate::ui::motion::mode() != crate::ui::motion::MotionMode::Off, |d| {
                let accent = pal(cx).accent;
                d.child(
                    div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .h(px(3.))
                        .bg(accent)
                        .with_animation(
                            SharedString::from(format!("page-bar-{}", self.page.entity_id())),
                            Animation::new(std::time::Duration::from_millis(650)),
                            |d, t| {
                                let grow = ease_out_quint()((t / 0.7).min(1.0));
                                d.w(relative(grow)).opacity(if t < 0.7 { 1.0 } else { 1.0 - (t - 0.7) / 0.3 })
                            },
                        ),
                )
            });
        let page_area = page_area.id("page-area");
        if fullscreen {
            self.mini_visible = false;
            root = root.child(page_area.size_full());
        } else {
            let sidebar = if is_watch || vp.width < px(NO_SIDEBAR_BELOW) {
                // on watch pages and very narrow windows the menu is only the drawer (like YouTube)
                None
            } else {
                Some(self.render_animated_sidebar(ui.sidebar_open && vp.width >= px(RAIL_BELOW), window, cx))
            };
            let incognito_banner = crate::incognito::active().then(|| {
                let is_global = crate::incognito::global_active();
                let can_close = !is_global && self.tabs.len() > 1;
                let active_idx = self.active_tab;
                div()
                    .id("incognito-banner")
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .gap_3()
                    .h(px(30.))
                    .px_4()
                    .bg(if is_global { p.surface2 } else { Hsla::from(rgb(0x9333ea)).opacity(0.12) })
                    .border_b_1()
                    .border_color(if is_global { p.border } else { Hsla::from(rgb(0x9333ea)).opacity(0.35) })
                    .text_xs()
                    .text_color(p.text2)
                    .child(icon("incognito").size_4().text_color(if is_global { p.text } else { rgb(0xa855f7).into() }))
                    .child(
                        div()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(p.text)
                            .child(t(if is_global { "You're incognito" } else { "Incognito tab · Not signed in" })),
                    )
                    .when(is_global, |d| {
                        d.child(
                            div()
                                .id("incognito-banner-off")
                                .px_2()
                                .py_0p5()
                                .rounded_md()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(p.link)
                                .cursor_pointer()
                                .hover(move |s| s.bg(p.hover))
                                .child(t("Turn off"))
                                .on_click(|_, _, cx| set_incognito(false, cx)),
                        )
                    })
                    .when(can_close, |d| {
                        d.child(
                            div()
                                .id("incognito-banner-close")
                                .px_2()
                                .py_0p5()
                                .rounded_md()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(p.link)
                                .cursor_pointer()
                                .hover(move |s| s.bg(p.hover))
                                .child(t("Close tab"))
                                .on_click(cx.listener(move |this, _, window, cx| this.close_tab(active_idx, window, cx))),
                        )
                    })
            });
            root = root.child(self.render_topbar(window, cx)).children(self.render_tabs(window, cx)).children(incognito_banner).child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .children(sidebar)
                    .child(page_area.flex_1().min_w_0().h_full()),
            );
            // Shorts keep their own player
            if super::music::on(cx) && !is_shorts {
                root = root.child(self.music_bar.clone());
            }
            {
                // a smaller window keeps the mini player on screen
                let vp = window.viewport_size();
                self.mini_geom = clamp_mini(self.mini_geom, vp.width.into(), vp.height.into());
            }
            root = root.children(self.render_mini_player(window, cx)).children(self.render_mini_drag(cx));
            // deferred: drawn above the player, which `Shell` draws over this view
            root = root.children(self.render_drawer(window, cx).map(deferred));
        }
        root = root.children(self.render_dl_panel(cx)).children(self.render_translate_popup(cx));
        root = root.children(self.render_menu(window, cx)).children(self.render_dialog(cx)).child(deferred(self.render_toasts(cx)).with_priority(5));
        root
    }
}

/// Maximizes, or restores a maximized window.
pub fn toggle_maximize(window: &mut Window) {
    if cfg!(target_os = "linux") || !window.is_maximized() {
        window.zoom_window();
        return;
    }
    #[cfg(windows)]
    {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        #[link(name = "user32")]
        unsafe extern "system" {
            fn ShowWindowAsync(hwnd: isize, cmd: i32) -> i32;
        }
        if let Ok(h) = HasWindowHandle::window_handle(&*window)
            && let RawWindowHandle::Win32(w) = h.as_raw() {
                const SW_RESTORE: i32 = 9;
                unsafe { ShowWindowAsync(w.hwnd.get(), SW_RESTORE) };
            }
    }
}

fn hide_to_tray(window: &Window) -> bool {
    #[cfg(windows)]
    { crate::tray::hide(window) }
    #[cfg(not(windows))]
    { let _ = window; false }
}

/// Brings a minimized window back to its exact prior state (maximized, snapped,
/// or normal position on its monitor) without altering already-visible windows.
pub fn restore_window(window: &mut Window) {
    #[cfg(windows)]
    if crate::tray::restore(window) {
        return;
    }
    if !window_minimized(window) {
        return;
    }
    #[cfg(windows)]
    {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        #[link(name = "user32")]
        unsafe extern "system" {
            fn ShowWindow(hwnd: isize, cmd: i32) -> i32;
        }
        if let Ok(h) = HasWindowHandle::window_handle(&*window)
            && let RawWindowHandle::Win32(w) = h.as_raw() {
                const SW_RESTORE: i32 = 9;
                // Synchronous ShowWindow ensures IsIconic() becomes false before
                // window.activate_window() runs, preventing GPUI's activate() from
                // queueing a second SW_RESTORE that would un-maximize the window.
                unsafe { ShowWindow(w.hwnd.get(), SW_RESTORE) };
            }
    }
}

/// Tooltip for a top-bar button showing its localized label and active shortcut key.
fn topbar_tip(label: &'static str, action: crate::shortcuts::Action) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
    move |window, cx| {
        let s = store::settings_snapshot();
        let key = crate::shortcuts::display_for(&s.shortcuts, action);
        let text = if key.is_empty() {
            t(label).to_string()
        } else {
            format!("{} ({key})", t(label))
        };
        Tooltip::new(text).build(window, cx)
    }
}

/// Empty top-bar space that moves the window (with snap and double-click maximize).
fn drag_gap(id: &'static str) -> Stateful<Div> {
    let gap = div()
        .id(id)
        .relative()
        .h(rems(3.5))
        .window_control_area(WindowControlArea::Drag)
        .child(control_rect(WindowControlArea::Drag));
    #[cfg(target_os = "linux")]
    let gap = gap.on_mouse_down(MouseButton::Left, |event, window, cx| {
        if event.click_count == 2 {
            toggle_maximize(window);
            cx.stop_propagation();
        }
    });
    gap
}

/// Minimize / maximize / close, drawn in the top bar. The OS handles the clicks
/// (WindowControlArea), so Snap Layouts on the maximize button work as usual.
fn window_controls(maximized: bool, cx: &App) -> impl IntoElement {
    let p = pal(cx);
    let btn = |id: &'static str, icon_name: &'static str, area: WindowControlArea, close: bool| {
        div()
            .id(id)
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .w(rems(2.875))
            .h(rems(3.5))
            .relative()
            .text_color(p.text)
            .window_control_area(area)
            .child(control_rect(area))
            .when(close, |d| d.hover(|s| s.bg(rgb(0xc42b1c)).text_color(white())))
            .when(!close, move |d| d.hover(move |s| s.bg(p.hover)))
            .child(icon(icon_name).size_4().text_color(p.text))
            // Handle the click ourselves too: Windows only routes it to the caption button
            // when its hit test caught up with the cursor, which isn't always the case.
            // Stopping propagation keeps Windows from acting on it a second time.
            .on_click(move |_, window, cx| {
                cx.stop_propagation();
                match area {
                    WindowControlArea::Min => {
                        if !hide_to_tray(window) {
                            window.minimize_window();
                        }
                    }
                    WindowControlArea::Max => toggle_maximize(window),
                    WindowControlArea::Close => {
                        crate::save_window_bounds(window, cx);
                        if !hide_to_tray(window) {
                            window.remove_window();
                        }
                    }
                    WindowControlArea::Drag => {}
                }
            })
    };
    div()
        .flex()
        .h_full()
        .self_start()
        .child(btn("win-min", "minus", WindowControlArea::Min, false))
        .child(btn("win-max", if maximized { "copy" } else { "square" }, WindowControlArea::Max, false))
        .child(btn("win-close", "x", WindowControlArea::Close, true))
}

fn build_page(route: &Route, window: &mut Window, cx: &mut App) -> AnyView {
    match route {
        Route::Home => cx.new(|cx| home::HomePage::new(0, window, cx)).into(),
        Route::Explore(i) => cx.new(|cx| home::HomePage::new(i + 1, window, cx)).into(),
        Route::Shorts(id) => cx.new(|cx| shorts::ShortsPage::new(id.clone(), window, cx)).into(),
        Route::Subscriptions => cx.new(|cx| subscriptions::FeedPage::new(window, cx)).into(),
        Route::Channels => cx.new(|cx| subscriptions::ChannelsPage::new(window, cx)).into(),
        Route::History => cx.new(|cx| library::HistoryPage::new(window, cx)).into(),
        Route::Library => cx.new(|cx| library::LibraryPage::new(window, cx)).into(),
        Route::LocalPlaylist(id) => cx.new(|cx| playlist::PlaylistPage::local(*id, window, cx)).into(),
        Route::Playlist(id) => cx.new(|cx| playlist::PlaylistPage::remote(id.clone(), window, cx)).into(),
        Route::Search(q) => cx.new(|cx| search::SearchPage::new(q.clone(), window, cx)).into(),
        Route::Channel(id) => cx.new(|cx| channel::ChannelPage::new(id.clone(), window, cx)).into(),
        Route::Watch { id, playlist, start } => {
            cx.new(|cx| watch::WatchPage::new(id.clone(), playlist.clone(), *start, window, cx)).into()
        }
        Route::Settings => cx.new(|cx| settings::SettingsPage::new(window, cx)).into(),
        Route::Downloads => cx.new(|cx| downloads::DownloadsPage::new(window, cx)).into(),
        Route::Offline => cx.new(|cx| offline::OfflinePage::new(window, cx)).into(),
    }
}

/// Shows a download in the system file manager.
pub fn reveal_in_folder(path: &str, cx: &mut App) {
    let path = std::path::Path::new(path);
    if !path.exists() {
        toast(cx, t("File not found (moved or deleted)"));
        return;
    }
    if path.is_dir() {
        let _ = open::that(path);
        return;
    }
    #[cfg(windows)]
    {
        // SHOpenFolderAndSelectItems can block and run its own message loop (it shows
        // an error dialog when Explorer can't open the folder). That must not happen on
        // GPUI's thread, so it runs on its own thread with its own COM apartment.
        let path = path.to_path_buf();
        let _ = std::thread::Builder::new().name("reveal-in-folder".into()).spawn(move || {
            if !select_in_explorer(&path)
                && let Some(folder) = path.parent() {
                    let _ = open::that(folder);
                }
        });
    }
    #[cfg(not(windows))]
    if let Some(folder) = path.parent() {
        let _ = open::that(folder);
    }
}

#[cfg(windows)]
fn select_in_explorer(path: &std::path::Path) -> bool {
    use std::os::windows::ffi::OsStrExt;
    use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize};
    use windows::Win32::UI::Shell::{ILCreateFromPathW, ILFree, SHOpenFolderAndSelectItems};
    use windows::core::PCWSTR;

    let Ok(path) = std::path::absolute(path) else { return false };
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    unsafe {
        let com = CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok();
        let item = ILCreateFromPathW(PCWSTR(wide.as_ptr()));
        let ok = !item.is_null() && {
            let result = SHOpenFolderAndSelectItems(item, None, 0);
            ILFree(Some(item));
            result.is_ok()
        };
        if com {
            CoUninitialize();
        }
        ok
    }
}

/// Notifies the active page in `window` so cached views (WatchPage / ShortsPage) repaint immediately.
pub(crate) fn notify_current_page(window: &Window, cx: &mut App) {
    if let Some(app) = app_for_window(window, cx) {
        let page_id = app.read(cx).page.entity_id();
        cx.notify(page_id);
        app.update(cx, |_, cx| cx.notify());
    }
}

/// Redraws every built page (current, back and forward history). Pages are cached
/// views, so a settings change (density, corners, columns, accent...) only shows
/// after their entities are notified.
pub fn refresh_all_pages(cx: &mut App) {
    let Some(app) = cx.try_global::<AppHandle>().and_then(|h| h.0.upgrade()) else { return };
    let ids: Vec<EntityId> = {
        let a = app.read(cx);
        [a.page.entity_id(), a.mini_view.entity_id()].into_iter()
            .chain(a.history.iter().map(|(_, v)| v.entity_id()))
            .chain(a.forward.iter().map(|(_, v)| v.entity_id()))
            .collect()
    };
    for id in ids {
        cx.notify(id);
    }
    app.update(cx, |_, cx| cx.notify());
    cx.refresh_windows();
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct RectI {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}

impl RectI {
    fn width(self) -> i64 {
        (self.right as i64 - self.left as i64).max(0)
    }

    fn height(self) -> i64 {
        (self.bottom as i64 - self.top as i64).max(0)
    }

    fn area(self) -> i64 {
        self.width() * self.height()
    }

    fn intersects(self, other: Self) -> bool {
        self.left < other.right
            && self.right > other.left
            && self.top < other.bottom
            && self.bottom > other.top
    }
}

/// Coverage threshold at which a window is considered occluded by windows stacked above it.
const OCCLUSION_COVER_RATIO: f64 = 0.85;

/// Returns true when at least `min_ratio` of `target` is covered by the union of `covers`.
/// Side-by-side split-screen and multi-monitor windows have 0% overlap and return false.
fn is_rect_covered(target: RectI, covers: &[RectI], min_ratio: f64) -> bool {
    let total = target.area();
    if total <= 0 {
        return false;
    }
    let mut remaining = vec![target];
    for &c in covers {
        if c.area() <= 0 {
            continue;
        }
        let mut next = Vec::with_capacity(remaining.len());
        for r in remaining {
            if !r.intersects(c) {
                next.push(r);
                continue;
            }
            if c.top > r.top {
                next.push(RectI { left: r.left, top: r.top, right: r.right, bottom: c.top });
            }
            if c.bottom < r.bottom {
                next.push(RectI { left: r.left, top: c.bottom, right: r.right, bottom: r.bottom });
            }
            let mid_top = r.top.max(c.top);
            let mid_bottom = r.bottom.min(c.bottom);
            if c.left > r.left {
                next.push(RectI { left: r.left, top: mid_top, right: c.left, bottom: mid_bottom });
            }
            if c.right < r.right {
                next.push(RectI { left: c.right, top: mid_top, right: r.right, bottom: mid_bottom });
            }
        }
        remaining = next;
        if remaining.is_empty() {
            return true;
        }
        if remaining.len() > 256 {
            break;
        }
    }
    let uncovered: i64 = remaining.iter().map(|r| r.area()).sum();
    let covered = (total - uncovered).max(0) as f64 / total as f64;
    covered >= min_ratio
}

#[cfg(target_os = "linux")]
fn x11_window_id(window: &Window) -> Option<u32> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    match HasWindowHandle::window_handle(window).ok()?.as_raw() {
        RawWindowHandle::Xlib(w) => u32::try_from(w.window).ok(),
        RawWindowHandle::Xcb(w) => Some(w.window.get()),
        _ => None,
    }
}

#[cfg(target_os = "linux")]
fn x11_window_is_hidden(
    conn: &x11rb::rust_connection::RustConnection,
    win: u32,
    net_wm_state: u32,
    net_wm_state_hidden: u32,
    wm_state: u32,
) -> bool {
    use x11rb::protocol::xproto::{AtomEnum, ConnectionExt};
    if let Ok(cookie) = conn.get_property(false, win, net_wm_state, AtomEnum::ATOM, 0, 64)
        && let Ok(reply) = cookie.reply()
        && reply.value32().is_some_and(|mut it| it.any(|a| a == net_wm_state_hidden))
    {
        return true;
    }
    // ICCCM WM_STATE: 3 == IconicState (minimized)
    if let Ok(cookie) = conn.get_property(false, win, wm_state, wm_state, 0, 2)
        && let Ok(reply) = cookie.reply()
        && reply.value32().and_then(|mut it| it.next()) == Some(3)
    {
        return true;
    }
    false
}

#[cfg(target_os = "linux")]
struct X11Cached {
    conn: x11rb::rust_connection::RustConnection,
    root: u32,
    stacking_atom: u32,
    state_atom: u32,
    hidden_atom: u32,
    wm_state_atom: u32,
    desktop_atom: u32,
}

#[cfg(target_os = "linux")]
impl X11Cached {
    fn connect() -> Option<Self> {
        use x11rb::connection::Connection;
        use x11rb::protocol::xproto::ConnectionExt;
        let (conn, screen_num) = x11rb::connect(None).ok()?;
        let root = conn.setup().roots.get(screen_num)?.root;
        let stacking_atom = conn.intern_atom(false, b"_NET_CLIENT_LIST_STACKING").ok()?.reply().ok()?.atom;
        let state_atom = conn.intern_atom(false, b"_NET_WM_STATE").ok()?.reply().ok()?.atom;
        let hidden_atom = conn.intern_atom(false, b"_NET_WM_STATE_HIDDEN").ok()?.reply().ok()?.atom;
        let wm_state_atom = conn.intern_atom(false, b"WM_STATE").ok()?.reply().ok()?.atom;
        let desktop_atom = conn.intern_atom(false, b"_NET_WM_DESKTOP").ok()?.reply().ok()?.atom;
        Some(Self {
            conn,
            root,
            stacking_atom,
            state_atom,
            hidden_atom,
            wm_state_atom,
            desktop_atom,
        })
    }
}

#[cfg(target_os = "linux")]
fn with_x11<T>(f: impl FnOnce(&X11Cached) -> Option<T>) -> Option<T> {
    static X11: std::sync::OnceLock<parking_lot::Mutex<Option<X11Cached>>> = std::sync::OnceLock::new();
    let mut guard = X11.get_or_init(|| parking_lot::Mutex::new(None)).lock();
    if guard.is_none() {
        *guard = X11Cached::connect();
    }
    if let Some(state) = guard.as_ref() {
        if let Some(res) = f(state) {
            return Some(res);
        }
        // Connection may have gone stale; drop so next call can reconnect cleanly.
        *guard = None;
    }
    None
}

/// True when the window is minimized (iconic) or hidden to the tray.
/// On Windows: checks tray state + `IsIconic`.
/// On Linux X11: checks EWMH `_NET_WM_STATE_HIDDEN` and ICCCM `WM_STATE == IconicState`.
/// On Linux Wayland: Wayland does not expose minimized state directly (visibility observer handles it).
fn window_minimized(window: &Window) -> bool {
    #[cfg(windows)]
    {
        if crate::tray::is_hidden(window) {
            return true;
        }
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        #[link(name = "user32")]
        unsafe extern "system" {
            fn IsIconic(hwnd: isize) -> i32;
        }
        if let Ok(h) = HasWindowHandle::window_handle(window)
            && let RawWindowHandle::Win32(w) = h.as_raw()
        {
            return unsafe { IsIconic(w.hwnd.get()) } != 0;
        }
        false
    }
    #[cfg(target_os = "linux")]
    {
        if let Some(win) = x11_window_id(window) {
            return with_x11(|x| Some(x11_window_is_hidden(&x.conn, win, x.state_atom, x.hidden_atom, x.wm_state_atom)))
                .unwrap_or(false);
        }
        // Wayland: surface hidden state is reported via `observe_window_visibility`.
        false
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = window;
        false
    }
}

/// True when the window is genuinely covered (>= 85% of its content area) by other visible
/// windows in front of it, or minimized/hidden. Returns false for side-by-side split-screen
/// and multi-monitor setups even when another app has keyboard focus.
fn window_occluded(window: &Window, window_visible: bool) -> bool {
    if window_minimized(window) {
        return true;
    }
    #[cfg(windows)]
    {
        let _ = window_visible;
        let Some(my_hwnd) = hwnd_of(window) else {
            return false;
        };
        use windows::Win32::Foundation::{POINT, RECT};
        const GW_HWNDPREV: u32 = 3;
        const GWL_EXSTYLE: i32 = -20;
        const WS_EX_TRANSPARENT: u32 = 0x0000_0020;
        const WS_EX_TOOLWINDOW: u32 = 0x0000_0080;
        const WS_EX_NOACTIVATE: u32 = 0x0800_0000;
        const DWMWA_EXTENDED_FRAME_BOUNDS: u32 = 9;
        const DWMWA_CLOAKED: u32 = 14;
        #[link(name = "user32")]
        unsafe extern "system" {
            fn GetWindow(hwnd: isize, ucmd: u32) -> isize;
            fn IsWindowVisible(hwnd: isize) -> i32;
            fn IsIconic(hwnd: isize) -> i32;
            fn GetWindowRect(hwnd: isize, lp_rect: *mut RECT) -> i32;
            fn GetClientRect(hwnd: isize, lp_rect: *mut RECT) -> i32;
            fn ClientToScreen(hwnd: isize, lp_point: *mut POINT) -> i32;
            fn GetWindowLongW(hwnd: isize, n_index: i32) -> i32;
        }
        #[link(name = "dwmapi")]
        unsafe extern "system" {
            fn DwmGetWindowAttribute(
                hwnd: isize,
                dw_attribute: u32,
                pv_attribute: *mut std::ffi::c_void,
                cb_attribute: u32,
            ) -> i32;
        }
        // Measure our client area in screen coordinates (excludes invisible Win10/11 drop shadow).
        let mut client = RECT::default();
        let mut origin = POINT { x: 0, y: 0 };
        if unsafe { GetClientRect(my_hwnd, &mut client) } == 0
            || unsafe { ClientToScreen(my_hwnd, &mut origin) } == 0
        {
            return false;
        }
        let my_rect = RectI {
            left: origin.x + client.left,
            top: origin.y + client.top,
            right: origin.x + client.right,
            bottom: origin.y + client.bottom,
        };
        if my_rect.area() <= 0 {
            return false;
        }

        let mut covers = Vec::new();
        let mut cur = unsafe { GetWindow(my_hwnd, GW_HWNDPREV) };
        let mut steps = 0usize;
        while cur != 0 && steps < 128 {
            steps += 1;
            if cur != my_hwnd
                && unsafe { IsWindowVisible(cur) } != 0
                && unsafe { IsIconic(cur) } == 0
            {
                let ex_style = unsafe { GetWindowLongW(cur, GWL_EXSTYLE) } as u32;
                let click_through = (ex_style & WS_EX_TRANSPARENT) != 0;
                let passive_tool = (ex_style & WS_EX_TOOLWINDOW) != 0 && (ex_style & WS_EX_NOACTIVATE) != 0;
                let mut cloaked: u32 = 0;
                let is_cloaked = unsafe {
                    DwmGetWindowAttribute(
                        cur,
                        DWMWA_CLOAKED,
                        (&mut cloaked as *mut u32).cast(),
                        std::mem::size_of::<u32>() as u32,
                    )
                } == 0
                    && cloaked != 0;
                if !click_through && !passive_tool && !is_cloaked {
                    let mut r = RECT::default();
                    let ok = unsafe {
                        DwmGetWindowAttribute(
                            cur,
                            DWMWA_EXTENDED_FRAME_BOUNDS,
                            (&mut r as *mut RECT).cast(),
                            std::mem::size_of::<RECT>() as u32,
                        )
                    } == 0
                        || unsafe { GetWindowRect(cur, &mut r) } != 0;
                    if ok {
                        let rect = RectI { left: r.left, top: r.top, right: r.right, bottom: r.bottom };
                        if rect.area() > 0 && rect.intersects(my_rect) {
                            covers.push(rect);
                        }
                    }
                }
            }
            cur = unsafe { GetWindow(cur, GW_HWNDPREV) };
        }
        is_rect_covered(my_rect, &covers, OCCLUSION_COVER_RATIO)
    }
    #[cfg(target_os = "linux")]
    {
        if !window_visible {
            return true;
        }
        use x11rb::protocol::xproto::{AtomEnum, ConnectionExt, MapState};
        let Some(my_win) = x11_window_id(window) else {
            // Wayland forbids cross-app window geometry queries; compositor visibility
            // (`window_visible == false` above) is the authoritative occlusion/minimize signal.
            return false;
        };
        with_x11(|x| {
            let conn = &x.conn;
            let root = x.root;
            let get_desktop = |w: u32| -> Option<u32> {
                conn.get_property(false, w, x.desktop_atom, AtomEnum::CARDINAL, 0, 1)
                    .ok()?
                    .reply()
                    .ok()?
                    .value32()?
                    .next()
            };
            let get_rect = |w: u32| -> Option<RectI> {
                let geom = conn.get_geometry(w).ok()?.reply().ok()?;
                let pos = conn.translate_coordinates(w, root, 0, 0).ok()?.reply().ok()?;
                Some(RectI {
                    left: pos.dst_x as i32,
                    top: pos.dst_y as i32,
                    right: pos.dst_x as i32 + geom.width as i32,
                    bottom: pos.dst_y as i32 + geom.height as i32,
                })
            };
            let my_rect = get_rect(my_win)?;
            if my_rect.area() <= 0 {
                return Some(false);
            }
            let my_desktop = get_desktop(my_win);
            let reply = conn
                .get_property(false, root, x.stacking_atom, AtomEnum::WINDOW, 0, 1024)
                .ok()?
                .reply()
                .ok()?;
            let stacking: Vec<u32> = reply.value32()?.collect();
            let Some(my_idx) = stacking.iter().position(|&w| w == my_win) else {
                return Some(false);
            };
            let mut covers = Vec::new();
            for &w in stacking.iter().skip(my_idx + 1) {
                if let Some(attr) = conn.get_window_attributes(w).ok().and_then(|c| c.reply().ok())
                    && attr.map_state != MapState::VIEWABLE
                {
                    continue;
                }
                if x11_window_is_hidden(conn, w, x.state_atom, x.hidden_atom, x.wm_state_atom) {
                    continue;
                }
                if let (Some(md), Some(od)) = (my_desktop, get_desktop(w))
                    && od != 0xFFFF_FFFF
                    && md != 0xFFFF_FFFF
                    && od != md
                {
                    continue;
                }
                if let Some(rect) = get_rect(w)
                    && rect.area() > 0
                    && rect.intersects(my_rect)
                {
                    covers.push(rect);
                }
            }
            Some(is_rect_covered(my_rect, &covers, OCCLUSION_COVER_RATIO))
        })
        .unwrap_or(false)
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        !window_visible
    }
}

struct MiniDrag {
    resize: bool,
    start: Point<Pixels>,
    right: f32,
    bottom: f32,
    w: f32,
    moved: bool,
    /// started by dragging the video (`begin_mini_drag`), not the title strip
    from_video: bool,
}

const MINI_MIN_W: f32 = 260.0;
const MINI_MAX_W: f32 = 960.0;
const MINI_DEFAULT_RIGHT: f32 = 16.0;
const MINI_DEFAULT_BOTTOM: f32 = 16.0;

/// Keeps the mini player (right, bottom, width) inside a vw x vh window.
fn clamp_mini((right, bottom, w): (f32, f32, f32), vw: f32, vh: f32) -> (f32, f32, f32) {
    let w = w.clamp(MINI_MIN_W, MINI_MAX_W).min((vw - 16.0).max(MINI_MIN_W));
    // video plus the title strip
    let h = w * 9.0 / 16.0 + 52.0;
    let right = right.clamp(8.0, (vw - w - 8.0).max(8.0));
    let bottom = bottom.clamp(8.0, (vh - h - 8.0).max(8.0));
    (right, bottom, w)
}

fn load_mini_geom() -> (f32, f32, f32) {
    let w = store::kv_get("mini_geom")
        .and_then(|s| {
            let v: Vec<f32> = s.split(',').filter_map(|x| x.parse().ok()).collect();
            (v.len() == 3).then(|| v[2].clamp(MINI_MIN_W, MINI_MAX_W))
        })
        .unwrap_or(400.0);
    (MINI_DEFAULT_RIGHT, MINI_DEFAULT_BOTTOM, w)
}

/// youtube.com's player menu: dark and translucent, rounded, 40 px rows with a
/// 24 px icon, and a switch-like checkbox at the end of on/off rows.
/// The open menu, drawn in the window it was opened in. A long menu scrolls
/// rather than running off a small window (the picture-in-picture one).
fn submenu_anchor_for_row(i: usize, window: &Window) -> Point<Pixels> {
    let vw = window.viewport_size().width;
    MENU_ROW_BOUNDS.with(|m| {
        if let Some(b) = m.borrow().get(&i).copied() {
            let x = if b.right() + px(220.) <= vw {
                b.right() - px(4.)
            } else {
                (b.left() - px(220.)).max(px(8.))
            };
            let y = if b.top() >= px(52.) { (b.top() - px(8.)).max(px(52.)) } else { (b.top() - px(8.)).max(px(8.)) };
            point(x, y)
        } else {
            window.mouse_position()
        }
    })
}

pub(crate) fn menu_element(window: &Window, cx: &App) -> Option<AnyElement> {
    if !menu_belongs_to(window, cx) {
        return None;
    }
    let p = pal(cx);
    let max_h = (window.viewport_size().height - px(16.)).max(px(80.));
    let (pos, content) = cx.global::<OpenMenu>().0.clone()?;
    let open_sub = cx.try_global::<OpenSubmenu>().and_then(|s| s.0.clone());
    if let MenuContent::Player(items) = content {
        return Some(player_menu(pos, items, open_sub, max_h));
    }
    let open_sub_idx = open_sub.as_ref().map(|(idx, _, _)| *idx);
    let active_bg = p.accent.opacity(if p.dark { 0.16 } else { 0.12 });
    let active_hover_bg = p.accent.opacity(if p.dark { 0.24 } else { 0.18 });
    let sub_active_bg = p.accent.opacity(if p.dark { 0.14 } else { 0.10 });
    let body = match content {
        MenuContent::View(view) => view.into_any_element(),
        MenuContent::Player(_) => unreachable!(),
        MenuContent::Items(items) => div()
            .flex()
            .flex_col()
            .gap_0p5()
            .children(items.into_iter().enumerate().flat_map(|(i, it)| {
                let mut elements = Vec::new();
                if it.divider {
                    elements.push(div().mx_2().my_1().h(px(1.)).bg(p.border).into_any_element());
                }
                let act = it.action.clone();
                let sub_items = it.submenu_items.clone();
                let has_hover_sub = sub_items.is_some();
                let active_sub = open_sub_idx == Some(i);
                let is_selected = it.icon == "check";
                let icon_color = if is_selected || active_sub { p.accent } else { p.text2 };
                let hover_bg = if is_selected { active_hover_bg } else { p.hover };
                let mut row = div()
                    .id(SharedString::from(format!("mi-{i}")))
                    .relative()
                    .flex()
                    .items_center()
                    .gap_3()
                    .px_3()
                    .h_9()
                    .rounded_lg()
                    .cursor_pointer()
                    .text_sm()
                    .text_color(p.text)
                    .when(is_selected, |d| d.bg(active_bg).font_weight(FontWeight::MEDIUM))
                    .when(!is_selected && active_sub, |d| d.bg(sub_active_bg).font_weight(FontWeight::MEDIUM))
                    .hover(move |s| s.bg(hover_bg))
                    .child(icon(it.icon).size_4().flex_none().text_color(icon_color))
                    .child(div().flex_1().min_w_0().truncate().child(it.label.clone()))
                    .when(it.submenu, |d| {
                        d.child(
                            icon("chevron-right")
                                .size_4()
                                .flex_none()
                                .text_color(if active_sub { p.accent } else { p.text2 }),
                        )
                    });
                if let Some(sub) = sub_items {
                    row = row
                        .child(
                            canvas(
                                move |bounds, _, _| {
                                    MENU_ROW_BOUNDS.with(|m| {
                                        m.borrow_mut().insert(i, bounds);
                                    });
                                },
                                |_, _, _, _| {},
                            )
                            .absolute()
                            .inset_0(),
                        )
                        .on_hover(move |hovered, window, cx| {
                            if *hovered {
                                let anchor = submenu_anchor_for_row(i, window);
                                cx.set_global(OpenSubmenu(Some((i, anchor, sub.clone()))));
                                cx.refresh_windows();
                            }
                        });
                } else {
                    row = row.on_hover(|hovered, _, cx| {
                        if *hovered && cx.try_global::<OpenSubmenu>().and_then(|s| s.0.as_ref()).is_some() {
                            cx.set_global(OpenSubmenu(None));
                            cx.refresh_windows();
                        }
                    });
                }
                if !has_hover_sub {
                    row = row.on_click(move |_, window, cx| {
                        cx.set_global(OpenMenu(None));
                        cx.set_global(OpenSubmenu(None));
                        act(window, cx);
                        cx.refresh_windows();
                    });
                }
                elements.push(row.into_any_element());
                elements
            }))
            .into_any_element(),
    };
    let sub_el = open_sub.map(|(sub_idx, sub_pos, sub_items)| {
        // Keep the submenu scrolled inside the space below its anchor so window
        // snapping never pushes a tall language list up over the topbar / globe icon.
        let sub_max_h = (window.viewport_size().height - sub_pos.y - px(12.)).clamp(px(160.), max_h);
        deferred(
            anchored().position(sub_pos).snap_to_window_with_margin(px(8.)).child(
                crate::ui::motion::popover_in(
                    SharedString::from(format!("ctx-submenu-in-{sub_idx}")),
                    div()
                        .id("ctx-submenu")
                        .occlude()
                        .flex()
                        .flex_col()
                        .gap_0p5()
                        .min_w(px(220.))
                        .max_w(px(320.))
                        .max_h(sub_max_h)
                        .overflow_y_scroll()
                        .p_1p5()
                        .rounded_xl()
                        .bg(p.surface2)
                        .border_1()
                        .border_color(p.border)
                        .shadow_xl()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .children(sub_items.into_iter().enumerate().flat_map(|(si, sit)| {
                            let mut elements = Vec::new();
                            if sit.divider {
                                elements.push(div().mx_2().my_1().h(px(1.)).bg(p.border).into_any_element());
                            }
                            let act = sit.action.clone();
                            let is_selected = sit.icon == "check";
                            let icon_color = if is_selected { p.accent } else { p.text2 };
                            let hover_bg = if is_selected { active_hover_bg } else { p.hover };
                            elements.push(
                                div()
                                    .id(SharedString::from(format!("smi-{si}")))
                                    .flex()
                                    .items_center()
                                    .gap_3()
                                    .px_3()
                                    .h_9()
                                    .rounded_lg()
                                    .cursor_pointer()
                                    .text_sm()
                                    .text_color(p.text)
                                    .when(is_selected, |d| d.bg(active_bg).font_weight(FontWeight::MEDIUM))
                                    .hover(move |s| s.bg(hover_bg))
                                    .child(icon(sit.icon).size_4().flex_none().text_color(icon_color))
                                    .child(div().flex_1().min_w_0().truncate().child(sit.label.clone()))
                                    .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                                        cx.stop_propagation();
                                        cx.set_global(OpenMenu(None));
                                        cx.set_global(OpenSubmenu(None));
                                        act(window, cx);
                                        cx.refresh_windows();
                                    })
                                    .into_any_element(),
                            );
                            elements
                        })),
                ),
            ),
        )
        .with_priority(4)
    });
    let menu_max_h = (window.viewport_size().height - pos.y - px(12.)).clamp(px(160.), max_h);
    Some(
        div()
            .child(
                deferred(
                    anchored().position(pos).snap_to_window_with_margin(px(8.)).child(
                        crate::ui::motion::popover_in(
                            "ctx-menu-in",
                            div()
                                .id("ctx-menu")
                                .occlude()
                                .min_w(px(240.))
                                .max_h(menu_max_h)
                                .overflow_y_scroll()
                                .p_1p5()
                                .rounded_xl()
                                .bg(p.surface2)
                                .border_1()
                                .border_color(p.border)
                                .shadow_xl()
                                .on_mouse_down_out(|_, _, cx| {
                                    cx.set_global(OpenMenu(None));
                                    cx.set_global(OpenSubmenu(None));
                                    cx.refresh_windows();
                                })
                                .child(body),
                        ),
                    ),
                )
                .with_priority(3),
            )
            .children(sub_el)
            .into_any_element(),
    )
}

fn player_menu(
    pos: Point<Pixels>,
    items: Vec<MenuItem>,
    open_sub: Option<(usize, Point<Pixels>, Vec<MenuItem>)>,
    max_h: Pixels,
) -> AnyElement {
    let text = hsla(0., 0., 0.933, 1.);
    let open_sub_idx = open_sub.as_ref().map(|(idx, _, _)| *idx);
    let rows = items.into_iter().enumerate().map(move |(i, it)| {
        let act = it.action.clone();
        let sub_items = it.submenu_items.clone();
        let has_hover_sub = sub_items.is_some();
        let active_sub = open_sub_idx == Some(i);
        let mut row = div()
            .id(SharedString::from(format!("pm-{i}")))
            .relative()
            .flex()
            .items_center()
            .h(px(40.))
            .pr(px(15.))
            .cursor_pointer()
            .text_size(px(13.))
            .font_weight(FontWeight::MEDIUM)
            .text_color(text)
            .when(active_sub, |d| d.bg(hsla(0., 0., 1., 0.1)))
            .hover(|s| s.bg(hsla(0., 0., 1., 0.1)))
            .child(div().w(px(44.)).flex_none().flex().justify_center().child(icon(it.icon).size(px(20.)).text_color(text)))
            .child(div().flex_1().min_w_0().truncate().pr_4().child(it.label.clone()))
            .when(it.submenu, |d| d.child(icon("chevron-right").size_4().flex_none().text_color(text)))
            .when_some(it.checked, |d, on| d.child(menu_checkbox(on)));
        if let Some(sub) = sub_items {
            row = row
                .child(
                    canvas(
                        move |bounds, _, _| {
                            MENU_ROW_BOUNDS.with(|m| {
                                m.borrow_mut().insert(i, bounds);
                            });
                        },
                        |_, _, _, _| {},
                    )
                    .absolute()
                    .inset_0(),
                )
                .on_hover(move |hovered, window, cx| {
                    if *hovered {
                        let anchor = submenu_anchor_for_row(i, window);
                        cx.set_global(OpenSubmenu(Some((i, anchor, sub.clone()))));
                        cx.refresh_windows();
                    }
                });
        } else {
            row = row.on_hover(|hovered, _, cx| {
                if *hovered && cx.try_global::<OpenSubmenu>().and_then(|s| s.0.as_ref()).is_some() {
                    cx.set_global(OpenSubmenu(None));
                    cx.refresh_windows();
                }
            });
        }
        if !has_hover_sub {
            row = row.on_click(move |_, window, cx| {
                cx.set_global(OpenMenu(None));
                cx.set_global(OpenSubmenu(None));
                act(window, cx);
                cx.refresh_windows();
            });
        }
        div()
            .when(it.divider, |d| d.child(div().mx_0().my_1().h(px(1.)).bg(hsla(0., 0., 1., 0.2))))
            .child(row)
    });
    let sub_el = open_sub.map(|(_, sub_pos, sub_items)| {
        deferred(
            anchored().position(sub_pos).snap_to_window_with_margin(px(8.)).child(
                div()
                    .id("ctx-player-submenu")
                    .occlude()
                    .min_w(px(210.))
                    .max_h(max_h)
                    .overflow_y_scroll()
                    .py_2()
                    .rounded(px(12.))
                    .bg(hsla(0., 0., 0.08, 0.94))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .children(sub_items.into_iter().enumerate().map(move |(si, sit)| {
                        let act = sit.action.clone();
                        div()
                            .id(SharedString::from(format!("psmi-{si}")))
                            .flex()
                            .items_center()
                            .h(px(38.))
                            .pr(px(15.))
                            .cursor_pointer()
                            .text_size(px(13.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(text)
                            .hover(|s| s.bg(hsla(0., 0., 1., 0.1)))
                            .child(div().w(px(40.)).flex_none().flex().justify_center().child(icon(sit.icon).size(px(18.)).text_color(text)))
                            .child(div().flex_1().child(sit.label.clone()))
                            .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                                cx.stop_propagation();
                                cx.set_global(OpenMenu(None));
                                cx.set_global(OpenSubmenu(None));
                                act(window, cx);
                                cx.refresh_windows();
                            })
                    })),
            ),
        )
        .with_priority(4)
    });
    div()
        .child(
            deferred(
                anchored().position(pos).snap_to_window_with_margin(px(8.)).child(
                    div()
                        .id("ctx-menu")
                        .occlude()
                        .w(px(310.))
                        .max_h(max_h)
                        .overflow_y_scroll()
                        .py_2()
                        .rounded(px(12.))
                        // youtube.com blurs what's behind its 60% black; without a blur, a darker fill keeps it readable
                        .bg(hsla(0., 0., 0.08, 0.9))
                        .on_mouse_down_out(|_, _, cx| {
                            cx.set_global(OpenMenu(None));
                            cx.set_global(OpenSubmenu(None));
                            cx.refresh_windows();
                        })
                        .children(rows),
                ),
            )
            .with_priority(3),
        )
        .children(sub_el)
        .into_any_element()
}

/// youtube.com's on/off checkbox in its menus: a small pill with a knob.
fn menu_checkbox(on: bool) -> impl IntoElement {
    div()
        .flex_none()
        .w(px(34.))
        .h(px(14.))
        .rounded_full()
        .bg(if on { hsla(0., 0., 1., 0.45) } else { hsla(0., 0., 1., 0.3) })
        .relative()
        .child(
            div()
                .absolute()
                .top(px(-3.))
                .when(on, |d| d.right(px(-2.)))
                .when(!on, |d| d.left(px(-2.)))
                .size(px(18.))
                .rounded_full()
                .bg(if on { hsla(0., 0., 1., 1.) } else { hsla(0., 0., 0.75, 1.) })
                .shadow_sm(),
        )
}

#[cfg(test)]
mod occlusion_tests {
    use super::{OCCLUSION_COVER_RATIO, RectI, is_rect_covered};

    #[test]
    fn split_screen_and_dual_monitor_are_not_occluded() {
        let stream_tube = RectI { left: 0, top: 0, right: 960, bottom: 1080 };
        let right_half = RectI { left: 960, top: 0, right: 1920, bottom: 1080 };
        let second_monitor = RectI { left: 1920, top: 0, right: 3840, bottom: 1080 };
        assert!(!is_rect_covered(stream_tube, &[right_half], OCCLUSION_COVER_RATIO));
        assert!(!is_rect_covered(stream_tube, &[second_monitor], OCCLUSION_COVER_RATIO));
        assert!(!is_rect_covered(stream_tube, &[right_half, second_monitor], OCCLUSION_COVER_RATIO));
    }

    #[test]
    fn small_floating_window_does_not_trigger_occlusion() {
        let stream_tube = RectI { left: 100, top: 100, right: 1100, bottom: 800 };
        // Small 300x200 calculator in one corner (~8.5% overlap)
        let calc = RectI { left: 100, top: 100, right: 400, bottom: 300 };
        assert!(!is_rect_covered(stream_tube, &[calc], OCCLUSION_COVER_RATIO));
    }

    #[test]
    fn maximized_or_combined_windows_covering_window_trigger_occlusion() {
        let stream_tube = RectI { left: 100, top: 100, right: 1100, bottom: 800 };
        let maximized = RectI { left: 0, top: 0, right: 1920, bottom: 1080 };
        assert!(is_rect_covered(stream_tube, &[maximized], OCCLUSION_COVER_RATIO));

        // Two side-by-side windows in front together covering 100% of Stream Tube
        let left_front = RectI { left: 0, top: 0, right: 600, bottom: 1080 };
        let right_front = RectI { left: 600, top: 0, right: 1920, bottom: 1080 };
        assert!(is_rect_covered(stream_tube, &[left_front, right_front], OCCLUSION_COVER_RATIO));

        // Almost fully covered (90% height) -> occluded
        let almost_full = RectI { left: 100, top: 170, right: 1100, bottom: 800 };
        assert!(is_rect_covered(stream_tube, &[almost_full], OCCLUSION_COVER_RATIO));

        // Half covered (50%) -> not occluded
        let half = RectI { left: 100, top: 100, right: 600, bottom: 800 };
        assert!(!is_rect_covered(stream_tube, &[half], OCCLUSION_COVER_RATIO));
    }
}

/// Insertion index for a newly opened tab. Consecutive background tabs opened
/// from the same page line up after `active_tab` in the order they were opened;
/// switching or opening a foreground tab resets the run.
fn next_tab_insert_index(active_tab: usize, tabs_len: usize, switch: bool, bg_tab_run: &mut usize) -> usize {
    if switch {
        *bg_tab_run = 0;
        (active_tab + 1).min(tabs_len)
    } else {
        let at = (active_tab + 1 + *bg_tab_run).min(tabs_len);
        *bg_tab_run = at.saturating_sub(active_tab);
        at
    }
}

#[cfg(test)]
mod background_tab_order_tests {
    use super::next_tab_insert_index;

    #[test]
    fn background_tabs_line_up_in_open_order() {
        let mut tabs = vec!["home", "existing"];
        let active = 0;
        let mut run = 0;

        for name in ["v1", "v2", "v3"] {
            let at = next_tab_insert_index(active, tabs.len(), false, &mut run);
            tabs.insert(at, name);
        }
        assert_eq!(tabs, vec!["home", "v1", "v2", "v3", "existing"]);
        assert_eq!(run, 3);
    }

    #[test]
    fn reset_or_foreground_tab_starts_a_new_run() {
        let mut tabs = vec!["home", "existing"];
        let active = 0;
        let mut run = 0;

        for name in ["v1", "v2"] {
            let at = next_tab_insert_index(active, tabs.len(), false, &mut run);
            tabs.insert(at, name);
        }
        // Navigating, switching, or closing a tab resets `run = 0`
        run = 0;
        for name in ["v3", "v4"] {
            let at = next_tab_insert_index(active, tabs.len(), false, &mut run);
            tabs.insert(at, name);
        }
        assert_eq!(tabs, vec!["home", "v3", "v4", "v1", "v2", "existing"]);

        // Opening a foreground tab resets the run and inserts right after active
        let at = next_tab_insert_index(active, tabs.len(), true, &mut run);
        assert_eq!(at, 1);
        assert_eq!(run, 0);
    }
}
