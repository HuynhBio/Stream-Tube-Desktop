//! Picture-in-picture: the player in a small always-on-top window that stays
//! visible over other apps.
use crate::player::controller::{KeyboardFeedback, Player, player};
use crate::player::view::PlayerView;
use crate::ui::*;

#[derive(Default)]
pub struct PipWindow(Option<(AnyWindowHandle, Entity<Player>)>);
impl Global for PipWindow {}

/// The PiP window was opened because the main window was minimized (Settings >
/// Player > Automatic picture-in-picture), so the main window coming back closes
/// it again, as in Chrome. One opened by hand stays.
#[derive(Default)]
struct AutoOpened(bool);
impl Global for AutoOpened {}

fn auto_opened(cx: &App) -> bool {
    cx.try_global::<AutoOpened>().is_some_and(|a| a.0)
}

pub struct PipView {
    view: Entity<PlayerView>,
    player: Entity<Player>,
    focus: FocusHandle,
    _bounds: Subscription,
    save_bounds: Option<Task<()>>,
}

/// Where the window was last: its bounds as GPUI gives them and its display, kept
/// across openings and restarts.
const BOUNDS_KEY: &str = "pip_window";
const DEFAULT_SIZE: Size<Pixels> = Size { width: px(480.), height: px(270.) };
const MIN_SIZE: Size<Pixels> = Size { width: px(256.), height: px(144.) };

fn save_bounds(window: &Window, cx: &App) {
    let b = window.bounds();
    if b.size.width < MIN_SIZE.width || b.size.height < MIN_SIZE.height {
        return;
    }
    let display = window.display(cx).and_then(|d| d.uuid().ok()).map(|id| id.to_string());
    let v = serde_json::json!({
        "x": f32::from(b.origin.x), "y": f32::from(b.origin.y),
        "w": f32::from(b.size.width), "h": f32::from(b.size.height),
        "display": display,
    });
    crate::store::kv_set(BOUNDS_KEY, &v.to_string());
}

/// The saved PiP size, if valid. Position is always anchored to the bottom-right corner.
fn saved_size() -> Option<Size<Pixels>> {
    let v: serde_json::Value = serde_json::from_str(&crate::store::kv_get(BOUNDS_KEY)?).ok()?;
    let f = |k: &str| v.get(k).and_then(|x| x.as_f64()).map(|x| px(x as f32));
    let sz = size(f("w")?, f("h")?);
    (sz.width >= MIN_SIZE.width && sz.height >= MIN_SIZE.height).then_some(sz)
}

/// The display currently hosting the active main Stream Tube window, updated
/// whenever that window moves, activates, or opens so PiP always appears on the
/// same monitor (even if opened while the main window is borrowed or minimized).
#[derive(Default)]
struct MainDisplay(Option<DisplayId>);
impl Global for MainDisplay {}

pub(crate) fn set_main_display(window: &Window, cx: &mut App) {
    let b = window.bounds();
    if b.size.width < px(100.) || b.size.height < px(100.) {
        return;
    }
    if let Some(d) = window.display(cx) {
        cx.set_global(MainDisplay(Some(d.id())));
    }
}

/// The bottom right corner of the display hosting the active Stream Tube window
/// (falling back to the primary display), keeping the saved size if valid.
fn bottom_right_bounds(cx: &App) -> (Bounds<Pixels>, Option<DisplayId>) {
    let sz = saved_size().unwrap_or(DEFAULT_SIZE);
    let target_display = cx
        .try_global::<MainDisplay>()
        .and_then(|m| m.0)
        .and_then(|id| cx.displays().into_iter().find(|d| d.id() == id))
        .or_else(|| cx.primary_display());
    match target_display {
        Some(d) => {
            let b = d.visible_bounds();
            let w = sz.width.min((b.size.width - px(48.)).max(MIN_SIZE.width));
            let h = sz.height.min((b.size.height - px(48.)).max(MIN_SIZE.height));
            let clamped = Size { width: w, height: h };
            let origin = point(
                b.origin.x + b.size.width - clamped.width - px(24.),
                b.origin.y + b.size.height - clamped.height - px(24.),
            );
            (Bounds::new(origin, clamped), Some(d.id()))
        }
        None => (Bounds::new(point(px(80.), px(80.)), sz), None),
    }
}

pub fn handle(cx: &App) -> Option<AnyWindowHandle> {
    cx.try_global::<PipWindow>().and_then(|p| p.0.as_ref().map(|(handle, _)| *handle))
}

/// The main app window: any open window that isn't the picture-in-picture one.
/// Works while the app is minimized, hidden to the tray or behind another app,
/// when `cx.active_window()` is `None`.
pub fn main_window(cx: &App) -> Option<AnyWindowHandle> {
    let pip = handle(cx);
    cx.windows().into_iter().find(|w| Some(*w) != pip)
}

pub(crate) fn owner(cx: &App) -> Option<Entity<Player>> {
    cx.try_global::<PipWindow>().and_then(|p| p.0.as_ref().map(|(_, player)| player.clone()))
}

pub fn open(cx: &mut App) {
    if crate::store::settings_snapshot().pause_when_unfocused {
        crate::ui::toast(cx, crate::i18n::t("Disable 'Pause when window is minimized or unfocused' in Settings to use Picture-in-Picture"));
        return;
    }
    open_pip(cx, true);
}

/// Automatic picture-in-picture: the player that moves to a PiP window when the
/// main window is minimized now (a video with a picture plays, no PiP window yet),
/// which the caller must leave playing.
pub(crate) fn auto_pip_player(cx: &App) -> Option<Entity<Player>> {
    let s = crate::store::settings_snapshot();
    if !s.auto_pip || s.pause_when_unfocused || handle(cx).is_some() {
        return None;
    }
    let active = player(cx);
    let p = active.read(cx);
    (p.video.is_some() && !p.paused && !p.audio_only).then(|| active.clone())
}

/// The main window was minimized (`minimized`) or shown again. Minimizing opens
/// PiP when [`auto_pip_player`] has one, without taking the focus; showing the
/// window again closes a PiP window opened this way. Only minimizing counts, not
/// switching to another app, as in Chrome.
pub(crate) fn main_window_minimized(minimized: bool, cx: &mut App) {
    if !minimized {
        if auto_opened(cx)
            && let Some(h) = handle(cx) {
                let _ = h.update(cx, |_, window, cx| close(window, cx));
            }
        return;
    }
    if auto_pip_player(cx).is_none() {
        return;
    }
    open_pip(cx, false);
    if handle(cx).is_some() {
        cx.set_global(AutoOpened(true));
    }
}

fn open_pip(cx: &mut App, take_focus: bool) {
    cx.set_global(AutoOpened(false));
    let active = player(cx);
    if let Some(h) = handle(cx) {
        if owner(cx).as_ref() == Some(&active) {
            if !take_focus || h.update(cx, |_, window, _| window.activate_window()).is_ok() { return; }
        } else {
            let _ = h.update(cx, |_, window, cx| close(window, cx));
        }
    }
    let (bounds, display_id) = bottom_right_bounds(cx);
    let opts = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        display_id,
        titlebar: None,
        kind: WindowKind::PopUp,
        is_resizable: true,
        is_minimizable: false,
        // opened automatically, the app the user switched to keeps the focus
        focus: take_focus,
        window_min_size: Some(MIN_SIZE),
        // never the active window on macOS (see focus), which GPUI otherwise limits to ~30 fps
        inactive_frame_interval: None,
        // no 30 fps cap in the "power-saver" profile either (see main.rs)
        low_power_frame_interval: None,
        ..Default::default()
    };
    let res = gpui_kit::open_window(opts, cx, |window, cx| {
        let pl = active.clone();
        let view = cx.new(|cx| {
            let mut v = PlayerView::new(pl.clone(), false, cx);
            v.pip = true;
            v
        });
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        cx.new(|cx| {
            // saved a moment after the user stops moving or resizing it (not on every
            // step of a drag), and on close
            let _bounds = cx.observe_window_bounds(window, |this: &mut PipView, window, cx| {
                this.save_bounds = Some(cx.spawn_in(window, async move |_, cx| {
                    cx.background_executor().timer(std::time::Duration::from_millis(300)).await;
                    let _ = cx.update(|window, cx| save_bounds(window, cx));
                }));
            });
            PipView { view, player: pl, focus, _bounds, save_bounds: None }
        })
    });
    match res {
        Ok((h, _)) => {
            cx.set_global(PipWindow(Some((h, active.clone()))));
            let _ = h.update(cx, |_, window, cx| {
                crate::idle_inhibit::set_pip_window(cx, Some(window));
            });
            active.update(cx, |p, cx| p.set_in_pip(true, cx));
        }
        Err(e) => toast(cx, crate::ui::friendly_error(&e.to_string())),
    }
    cx.refresh_windows();
}

pub fn close(window: &mut Window, cx: &mut App) {
    save_bounds(window, cx);
    clear(cx);
    window.remove_window();
    cx.refresh_windows();
}

fn clear(cx: &mut App) {
    let previous = owner(cx);
    cx.set_global(PipWindow(None));
    cx.set_global(AutoOpened(false));
    if let Some(previous) = previous {
        previous.update(cx, |p, cx| p.set_in_pip(false, cx));
    }
    crate::idle_inhibit::set_pip_window(cx, None);
    player(cx).update(cx, |p, cx| p.refresh_idle_guard(cx));
}

/// Starts moving the window under the pointer, as if its title bar was pressed.
/// GPUI's Windows backend has no `start_window_move`, so Windows asks the
/// system directly. The request is posted, not sent: the system's move loop
/// must start from the message loop, not inside this event handler (it calls
/// back into GPUI, which is busy handling the event).
pub(crate) fn begin_window_move(window: &Window) {
    #[cfg(windows)]
    {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        #[repr(C)]
        struct Pt {
            x: i32,
            y: i32,
        }
        #[link(name = "user32")]
        unsafe extern "system" {
            fn ReleaseCapture() -> i32;
            fn GetCursorPos(p: *mut Pt) -> i32;
            fn PostMessageW(hwnd: isize, msg: u32, wparam: usize, lparam: isize) -> i32;
        }
        const WM_NCLBUTTONDOWN: u32 = 0x00A1;
        const HTCAPTION: usize = 2;
        if let Ok(h) = HasWindowHandle::window_handle(window)
            && let RawWindowHandle::Win32(w) = h.as_raw() {
                // SAFETY: plain Win32 calls on a live window owned by this process
                unsafe {
                    let mut p = Pt { x: 0, y: 0 };
                    GetCursorPos(&mut p);
                    let lparam = ((p.y as u16 as isize) << 16) | (p.x as u16 as isize);
                    ReleaseCapture();
                    PostMessageW(w.hwnd.get(), WM_NCLBUTTONDOWN, HTCAPTION, lparam);
                }
            }
    }
    #[cfg(not(windows))]
    window.start_window_move();
}

/// Starts resizing the PiP window from the given edge or corner.
/// On Windows, posts `WM_NCLBUTTONDOWN` with the matching `HT*` hit-test code
/// (ensuring `WS_THICKFRAME` is set so borderless popups resize smoothly);
/// on Linux, delegates to GPUI's `start_window_resize`.
fn begin_window_resize(window: &Window, edge: ResizeEdge) {
    #[cfg(windows)]
    {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        #[repr(C)]
        struct Pt {
            x: i32,
            y: i32,
        }
        #[link(name = "user32")]
        unsafe extern "system" {
            fn ReleaseCapture() -> i32;
            fn GetCursorPos(p: *mut Pt) -> i32;
            fn GetWindowLongW(hwnd: isize, index: i32) -> i32;
            fn SetWindowLongW(hwnd: isize, index: i32, new_long: i32) -> i32;
            fn PostMessageW(hwnd: isize, msg: u32, wparam: usize, lparam: isize) -> i32;
        }
        const GWL_STYLE: i32 = -16;
        const WS_THICKFRAME: i32 = 0x0004_0000;
        const WM_NCLBUTTONDOWN: u32 = 0x00A1;
        let hit: usize = match edge {
            ResizeEdge::Left => 10,        // HTLEFT
            ResizeEdge::Right => 11,       // HTRIGHT
            ResizeEdge::Top => 12,         // HTTOP
            ResizeEdge::TopLeft => 13,     // HTTOPLEFT
            ResizeEdge::TopRight => 14,    // HTTOPRIGHT
            ResizeEdge::Bottom => 15,      // HTBOTTOM
            ResizeEdge::BottomLeft => 16,  // HTBOTTOMLEFT
            ResizeEdge::BottomRight => 17, // HTBOTTOMRIGHT
        };
        if let Ok(h) = HasWindowHandle::window_handle(window)
            && let RawWindowHandle::Win32(w) = h.as_raw()
        {
            unsafe {
                let hwnd = w.hwnd.get();
                let style = GetWindowLongW(hwnd, GWL_STYLE);
                if (style & WS_THICKFRAME) == 0 {
                    SetWindowLongW(hwnd, GWL_STYLE, style | WS_THICKFRAME);
                }
                let mut p = Pt { x: 0, y: 0 };
                GetCursorPos(&mut p);
                let lparam = ((p.y as u16 as isize) << 16) | (p.x as u16 as isize);
                ReleaseCapture();
                PostMessageW(hwnd, WM_NCLBUTTONDOWN, hit, lparam);
            }
        }
    }
    #[cfg(not(windows))]
    window.start_window_resize(edge);
}

/// The PiP window was closed some other way (e.g. Alt+F4): forget it so the
/// main window shows the video again.
pub fn window_closed(id: WindowId, cx: &mut App) {
    if handle(cx).is_some_and(|h| h.window_id() == id) {
        clear(cx);
        cx.refresh_windows();
    }
}

/// What the main window shows where the player sits: the video, or while
/// the PiP window plays it, a placeholder (like YouTube) so the picture
/// isn't drawn twice.
pub(super) fn main_surface(view: &Entity<PlayerView>, window: &Window, cx: &App) -> super::slot::SlotFollower {
    let content = if handle(cx).is_some() {
        placeholder().into_any_element()
    } else {
        view.clone().into_any_element()
    };
    super::slot::SlotFollower::for_window(window, cx, content)
}

fn placeholder() -> impl IntoElement {
    div()
        .size_full()
        .bg(black())
        .text_color(white())
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap_3()
        .child(icon("picture-in-picture").size_8().text_color(white()))
        .child(crate::i18n::t("Playing in picture-in-picture").to_string())
        .child(
            div()
                .id("return-from-pip")
                .px_4()
                .py_2()
                .rounded_full()
                .bg(hsla(0., 0., 1., 0.15))
                .hover(|s| s.bg(hsla(0., 0., 1., 0.25)))
                .cursor_pointer()
                .text_sm()
                .child(crate::i18n::t("Return to player").to_string())
                .on_click(|_, _, cx| {
                    if let Some(h) = handle(cx) {
                        let _ = h.update(cx, |_, window, cx| close(window, cx));
                    }
                }),
        )
}

impl PipView {
    /// The main window's playback keys, for when the PiP window has the focus.
    fn on_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        use crate::shortcuts::{self, Action};
        let k = super::app::shortcut_key(&ev.keystroke.key);
        if k == "escape" {
            close(window, cx);
            return;
        }
        let settings = crate::store::settings_snapshot();
        let step = settings.seek_step;
        const PIP_ACTIONS: &[Action] = &[
            Action::PlayPause,
            Action::SeekBackLong,
            Action::SeekForwardLong,
            Action::SeekBackShort,
            Action::SeekForwardShort,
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
            Action::RotateVideo,
        ];
        let matched = shortcuts::match_in(&settings.shortcuts, PIP_ACTIONS, ev);
        let space = !ev.keystroke.modifiers.control && !ev.keystroke.modifiers.alt && !ev.keystroke.modifiers.platform && k == "space";
        let handled = self.player.update(cx, |pl, cx| {
            if pl.video.is_none() {
                return false;
            }
            match matched {
                Some(Action::PlayPause) => {
                    if !ev.is_held {
                        pl.toggle_pause_with_feedback(cx);
                    }
                }
                Some(Action::SeekBackLong) => pl.seek_by_with_feedback(-10.0, cx),
                Some(Action::SeekForwardLong) => pl.seek_by_with_feedback(10.0, cx),
                Some(Action::SeekBackShort) => pl.seek_by_with_feedback(-step, cx),
                Some(Action::SeekForwardShort) => pl.seek_by_with_feedback(step, cx),
                Some(Action::VolumeUp) => {
                    pl.set_volume(pl.volume + 5.0);
                    pl.show_keyboard_feedback(KeyboardFeedback::Volume(pl.volume), cx);
                }
                Some(Action::VolumeDown) => {
                    pl.set_volume(pl.volume - 5.0);
                    pl.show_keyboard_feedback(KeyboardFeedback::Volume(pl.volume), cx);
                }
                Some(Action::Mute) => pl.toggle_mute_with_feedback(cx),
                Some(Action::Captions) => pl.toggle_captions(cx),
                Some(Action::SubTranslate) => {
                    let on = !crate::store::settings_snapshot().sub_translate;
                    pl.set_sub_translate(on, cx);
                }
                Some(Action::SpeedDown) => pl.step_speed_with_feedback(false, cx),
                Some(Action::SpeedUp) => pl.step_speed_with_feedback(true, cx),
                Some(Action::ResetSpeed) => pl.reset_speed_with_feedback(cx),
                Some(Action::QualityUp) => {
                    pl.step_quality(true, cx);
                }
                Some(Action::QualityDown) => {
                    pl.step_quality(false, cx);
                }
                Some(Action::ToggleLoop) => {
                    let on = !pl.loop_video;
                    pl.set_loop(on);
                }
                Some(Action::Screenshot) => pl.screenshot(cx),
                Some(Action::JumpToLive) if pl.is_live() => pl.seek_to_live(cx),
                Some(Action::RotateVideo) => {
                    pl.cycle_rotation();
                }
                None if space => {
                    if !ev.is_held {
                        pl.toggle_pause_with_feedback(cx);
                    }
                }
                _ => return false,
            }
            cx.notify();
            true
        });
        if handled {
            cx.stop_propagation();
        }
    }
}

impl Render for PipView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // the player's right-click menu opens here, at the pointer (#280)
        let menu = crate::ui::app::menu_element(window, cx);
        div()
            .id("pip")
            .group("pip")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key))
            .on_mouse_down(MouseButton::Left, cx.listener(|this, _, window, cx| window.focus(&this.focus, cx)))
            .relative()
            .size_full()
            .bg(black())
            .child(self.view.clone())
            // top strip: the mini player's expand button, drag to move, close button
            .child(
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .right_0()
                    .h(px(32.))
                    .flex()
                    .items_center()
                    .justify_end()
                    .invisible()
                    .group_hover("pip", |s| s.visible())
                    .bg(linear_gradient(
                        180.,
                        linear_color_stop(hsla(0., 0., 0., 0.6), 0.),
                        linear_color_stop(hsla(0., 0., 0., 0.), 1.),
                    ))
                    .child(div().pl_1().child(crate::player::view::expand_button(self.player.clone())))
                    .child(
                        div()
                            .id("pip-drag")
                            .flex_1()
                            .h_full()
                            .window_control_area(WindowControlArea::Drag),
                    )
                    .child(
                        div()
                            .id("pip-close")
                            .flex()
                            .items_center()
                            .justify_center()
                            .size(px(32.))
                            .cursor_pointer()
                            .hover(|s| s.bg(hsla(0., 0., 1., 0.15)))
                            .child(icon("x").size_4().text_color(white()))
                            .on_click(|_, window, cx| {
                                cx.stop_propagation();
                                close(window, cx);
                            }),
                    ),
            )
            // Resize handles along all 4 edges and 4 corners
            .child(pip_resize_handle("pip-rz-t", ResizeEdge::Top))
            .child(pip_resize_handle("pip-rz-b", ResizeEdge::Bottom))
            .child(pip_resize_handle("pip-rz-l", ResizeEdge::Left))
            .child(pip_resize_handle("pip-rz-r", ResizeEdge::Right))
            .child(pip_resize_handle("pip-rz-tl", ResizeEdge::TopLeft))
            .child(pip_resize_handle("pip-rz-tr", ResizeEdge::TopRight))
            .child(pip_resize_handle("pip-rz-bl", ResizeEdge::BottomLeft))
            .child(pip_resize_handle("pip-rz-br", ResizeEdge::BottomRight))
            .children(menu)
    }
}

fn pip_resize_handle(id: &'static str, edge: ResizeEdge) -> Stateful<Div> {
    let edge_px = px(6.);
    let corner_px = px(12.);
    let d = div().id(id).absolute();
    let d = match edge {
        ResizeEdge::Top => d.top_0().left(corner_px).right(corner_px).h(edge_px).cursor_ns_resize(),
        ResizeEdge::Bottom => d.bottom_0().left(corner_px).right(corner_px).h(edge_px).cursor_ns_resize(),
        ResizeEdge::Left => d.left_0().top(corner_px).bottom(corner_px).w(edge_px).cursor_ew_resize(),
        ResizeEdge::Right => d.right_0().top(corner_px).bottom(corner_px).w(edge_px).cursor_ew_resize(),
        ResizeEdge::TopLeft => d.top_0().left_0().size(corner_px).cursor_nwse_resize(),
        ResizeEdge::TopRight => d.top_0().right_0().size(corner_px).cursor_nesw_resize(),
        ResizeEdge::BottomLeft => d.bottom_0().left_0().size(corner_px).cursor_nesw_resize(),
        ResizeEdge::BottomRight => d.bottom_0().right_0().size(corner_px).cursor_nwse_resize(),
    };
    d.on_mouse_down(MouseButton::Left, move |_, window, cx| {
        cx.stop_propagation();
        begin_window_resize(window, edge);
    })
}
