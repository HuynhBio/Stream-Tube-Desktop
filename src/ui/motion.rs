//! Centralized UI animation presets and GPU-friendly motion helpers.
//!
//! All transitions run through GPUI's GPU renderer (opacity, absolute offsets,
//! transforms) so they behave identically on Windows and Linux (Wayland & X11)
//! without triggering mid-animation grid reflows.
use gpui_kit::*;
use std::cell::RefCell;
use std::collections::HashMap;
use std::time::Duration;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum MotionMode {
    /// Balanced YouTube-style transitions (fade + subtle slide).
    Standard,
    /// Richer native desktop transitions with extra travel and page motion.
    Fluid,
    /// Snappy opacity-only overlays with zero spatial shifts (lowest GPU cost).
    Minimal,
    /// Instant state changes (reduced motion).
    Off,
}

/// Settings dropdown options: `(stored_key, display_label)`.
pub const OPTIONS: &[(&str, &str)] = &[
    ("standard", "Standard"),
    ("fluid", "Fluid"),
    ("minimal", "Minimal"),
    ("off", "Off"),
];

pub fn mode() -> MotionMode {
    match crate::store::settings_snapshot().animations.as_str() {
        "fluid" => MotionMode::Fluid,
        "minimal" => MotionMode::Minimal,
        "off" => MotionMode::Off,
        _ => MotionMode::Standard,
    }
}

/// Fast overlays: menus, dropdowns, popovers, switches.
pub fn fast() -> Option<Duration> {
    match mode() {
        MotionMode::Standard => Some(Duration::from_millis(130)),
        MotionMode::Fluid => Some(Duration::from_millis(165)),
        MotionMode::Minimal => Some(Duration::from_millis(95)),
        MotionMode::Off => None,
    }
}

/// Medium transitions: dialogs, mini-player, panels.
pub fn base() -> Option<Duration> {
    match mode() {
        MotionMode::Standard => Some(Duration::from_millis(190)),
        MotionMode::Fluid => Some(Duration::from_millis(235)),
        MotionMode::Minimal => Some(Duration::from_millis(120)),
        MotionMode::Off => None,
    }
}

/// Duration in milliseconds for the 2-way slide-over drawer.
pub fn drawer_ms() -> u64 {
    match mode() {
        MotionMode::Standard => 200,
        MotionMode::Fluid => 240,
        MotionMode::Minimal => 130,
        MotionMode::Off => 0,
    }
}

/// Duration in milliseconds for the persistent sidebar width transition.
/// Returns `0` in Minimal and Off modes for an instant 1-frame snap.
pub fn sidebar_ms() -> u64 {
    match mode() {
        MotionMode::Standard => 180,
        MotionMode::Fluid => 225,
        MotionMode::Minimal | MotionMode::Off => 0,
    }
}

/// Duration in milliseconds for player controls & title bar fade in/out.
pub fn controls_ms() -> u64 {
    match mode() {
        MotionMode::Standard => 160,
        MotionMode::Fluid => 200,
        MotionMode::Minimal => 110,
        MotionMode::Off => 0,
    }
}

/// Scales a spatial travel distance (in px) according to the active motion preset.
pub fn slide_px(standard: f32) -> f32 {
    match mode() {
        MotionMode::Standard => standard,
        MotionMode::Fluid => standard * 1.45,
        MotionMode::Minimal | MotionMode::Off => 0.0,
    }
}

/// Popover / dropdown / context-menu entrance (fade + slight downward drop).
pub fn popover_in<E: Styled + IntoElement + 'static>(id: impl Into<ElementId>, el: E) -> AnyElement {
    let Some(dur) = fast() else {
        return el.into_any_element();
    };
    let drop = slide_px(6.0);
    el.with_animation(
        id,
        Animation::new(dur).with_easing(ease_out_quint()),
        move |d, t| {
            let d = d.opacity(t);
            if drop > 0.0 { d.mt(px((1.0 - t) * -drop)) } else { d }
        },
    )
    .into_any_element()
}

/// Bottom-anchored panel entrance (player settings menu, mini-player): fade + rise.
pub fn panel_up_in<E: Styled + IntoElement + 'static>(id: impl Into<ElementId>, el: E) -> AnyElement {
    let Some(dur) = fast() else {
        return el.into_any_element();
    };
    let rise = slide_px(8.0);
    el.with_animation(
        id,
        Animation::new(dur).with_easing(ease_out_quint()),
        move |d, t| {
            let d = d.opacity(t);
            if rise > 0.0 { d.mb(px((1.0 - t) * -rise)) } else { d }
        },
    )
    .into_any_element()
}

/// Modal dialog entrance (fade + upward settle).
pub fn dialog_in<E: Styled + IntoElement + 'static>(id: impl Into<ElementId>, el: E) -> AnyElement {
    let Some(dur) = base() else {
        return el.into_any_element();
    };
    let rise = slide_px(14.0);
    el.with_animation(
        id,
        Animation::new(dur).with_easing(ease_out_quint()),
        move |d, t| {
            let d = d.opacity(t);
            if rise > 0.0 { d.mt(px((1.0 - t) * rise)) } else { d }
        },
    )
    .into_any_element()
}

/// Modal backdrop scrim fade-in.
pub fn backdrop_in<E: Styled + IntoElement + 'static>(id: impl Into<ElementId>, alpha: f32, el: E) -> AnyElement {
    let Some(dur) = base() else {
        return el.bg(hsla(0., 0., 0., alpha)).into_any_element();
    };
    el.with_animation(
        id,
        Animation::new(dur).with_easing(ease_out_quint()),
        move |d, t| d.bg(hsla(0., 0., 0., alpha * t)),
    )
    .into_any_element()
}

/// Toast notification entrance (fade + gentle slide from the left).
pub fn toast_in<E: Styled + IntoElement + 'static>(id: impl Into<ElementId>, el: E) -> AnyElement {
    let Some(dur) = base() else {
        return el.into_any_element();
    };
    let shift = slide_px(20.0);
    el.with_animation(
        id,
        Animation::new(dur).with_easing(ease_out_quint()),
        move |d, t| {
            let d = d.opacity(t);
            if shift > 0.0 { d.ml(px((1.0 - t) * -shift)) } else { d }
        },
    )
    .into_any_element()
}

/// Page navigation transition. Minimal & Off keep page switches instant (zero GPU cost).
pub fn page_in<E: Styled + IntoElement + 'static>(id: impl Into<ElementId>, el: E) -> AnyElement {
    match mode() {
        MotionMode::Standard => el
            .with_animation(
                id,
                Animation::new(Duration::from_millis(150)).with_easing(ease_out_quint()),
                |d, t| d.opacity(0.4 + 0.6 * t),
            )
            .into_any_element(),
        MotionMode::Fluid => el
            .with_animation(
                id,
                Animation::new(Duration::from_millis(210)).with_easing(ease_out_quint()),
                |d, t| d.opacity(0.2 + 0.8 * t).mt(px((1.0 - t) * 8.0)),
            )
            .into_any_element(),
        MotionMode::Minimal | MotionMode::Off => el.into_any_element(),
    }
}

/// Subtle section cross-fade (e.g. switching between Settings categories).
pub fn section_in<E: Styled + IntoElement + 'static>(id: impl Into<ElementId>, el: E) -> AnyElement {
    match mode() {
        MotionMode::Standard => el
            .with_animation(
                id,
                Animation::new(Duration::from_millis(120)).with_easing(ease_out_quint()),
                |d, t| d.opacity(0.55 + 0.45 * t),
            )
            .into_any_element(),
        MotionMode::Fluid => el
            .with_animation(
                id,
                Animation::new(Duration::from_millis(170)).with_easing(ease_out_quint()),
                |d, t| d.opacity(0.3 + 0.7 * t).mt(px((1.0 - t) * 6.0)),
            )
            .into_any_element(),
        MotionMode::Minimal | MotionMode::Off => el.into_any_element(),
    }
}

thread_local! {
    /// Tracks each switch's last rendered value so it animates only on user toggle,
    /// never spuriously when a settings section first mounts.
    static SWITCH_STATE: RefCell<HashMap<&'static str, (bool, u64)>> = RefCell::new(HashMap::new());
}

/// Renders a toggle switch knob that slides smoothly between `0.1875rem` and `1.3125rem`
/// (3px to 21px at 16px rem) when toggled, scaling cleanly with UI zoom and respecting the active motion preset.
pub fn switch_knob(id: &'static str, on: bool) -> AnyElement {
    let anim_gen = SWITCH_STATE.with(|map| {
        let mut m = map.borrow_mut();
        match m.get_mut(id) {
            Some((prev, g)) if *prev != on => {
                *prev = on;
                *g = g.wrapping_add(1);
                Some(*g)
            }
            Some((_, g)) if *g > 0 => Some(*g),
            Some(_) => None,
            None => {
                m.insert(id, (on, 0));
                None
            }
        }
    });
    let target = if on { 1.3125 } else { 0.1875 };
    let knob = div().absolute().top(rems(0.1875)).size(rems(1.0)).rounded_full().bg(white());
    let Some(g) = anim_gen else {
        return knob.left(rems(target)).into_any_element();
    };
    let dur = match mode() {
        MotionMode::Standard => Some(Duration::from_millis(130)),
        MotionMode::Fluid => Some(Duration::from_millis(170)),
        MotionMode::Minimal => Some(Duration::from_millis(80)),
        MotionMode::Off => None,
    };
    let Some(dur) = dur else {
        return knob.left(rems(target)).into_any_element();
    };
    let from = if on { 0.1875 } else { 1.3125 };
    knob.with_animation(
        SharedString::from(format!("sw-{id}-{g}")),
        Animation::new(dur).with_easing(ease_out_quint()),
        move |d, t| d.left(rems(from + (target - from) * t)),
    )
    .into_any_element()
}

