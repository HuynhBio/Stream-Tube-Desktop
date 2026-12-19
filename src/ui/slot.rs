//! The video players live outside the page and app trees (in `app::Shell`) so that
//! video frames only re-render the player itself, never the (cached) views around
//! it. Pages place a `player_slot()` where the video should appear; `SlotFollower`
//! draws the player over that slot in the same frame (it reads the slot bounds
//! during prepaint, after the views that record them).
use gpui_kit::*;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

type SlotCell = Rc<Cell<Option<Bounds<Pixels>>>>;
type SlotMap = Rc<RefCell<HashMap<WindowId, SlotCell>>>;

fn slot_for(map: &SlotMap, id: WindowId) -> SlotCell {
    map.borrow_mut().entry(id).or_default().clone()
}

#[derive(Clone, Default)]
pub struct PlayerSlot(pub SlotMap);

impl Global for PlayerSlot {}

impl PlayerSlot {
    pub fn for_window(&self, window: &Window) -> SlotCell {
        slot_for(&self.0, window.window_handle().window_id())
    }
}

/// Where the mini player's video goes (inside the mini player's frame).
#[derive(Clone, Default)]
pub struct MiniSlot(pub SlotMap);

impl Global for MiniSlot {}

impl MiniSlot {
    pub fn for_window(&self, window: &Window) -> SlotCell {
        slot_for(&self.0, window.window_handle().window_id())
    }
}

/// The page area: the main player and previews are clipped to it, as they were
/// when they were drawn inside it.
#[derive(Clone, Default)]
pub struct PageClip(pub SlotMap);

impl Global for PageClip {}

impl PageClip {
    pub fn for_window(&self, window: &Window) -> SlotCell {
        slot_for(&self.0, window.window_handle().window_id())
    }
}

/// Removes slot records when a window closes.
pub fn remove_window(id: WindowId, cx: &App) {
    if let Some(s) = cx.try_global::<PlayerSlot>() {
        s.0.borrow_mut().remove(&id);
    }
    if let Some(s) = cx.try_global::<MiniSlot>() {
        s.0.borrow_mut().remove(&id);
    }
    if let Some(s) = cx.try_global::<PageClip>() {
        s.0.borrow_mut().remove(&id);
    }
}

/// Clears the recorded player slot bounds for `window` (call on navigation so the
/// old page's slot size is never briefly drawn on the new page).
pub fn clear_slot(window: &Window, cx: &App) {
    if let Some(s) = cx.try_global::<PlayerSlot>() {
        s.for_window(window).set(None);
    }
}

/// Placeholder element that records where the player should be drawn in the current window.
pub fn player_slot(cx: &App) -> impl IntoElement {
    let map = cx.global::<PlayerSlot>().0.clone();
    canvas(move |b, window, _| slot_for(&map, window.window_handle().window_id()).set(Some(b)), |_, _, _, _| {}).size_full()
}

/// Fills its parent and records its bounds in `slot` while it is drawn.
pub fn slot_canvas(slot: SlotCell) -> impl IntoElement {
    canvas(move |b, _, _| slot.set(Some(b)), |_, _, _, _| {}).size_full()
}

pub struct SlotFollower {
    slot: SlotCell,
    child: AnyElement,
    clip: Option<SlotCell>,
}

impl SlotFollower {
    pub fn for_window(window: &Window, cx: &App, content: impl IntoElement) -> Self {
        Self::with_slot(cx.global::<PlayerSlot>().for_window(window), content)
    }

    /// Follows any slot (e.g. the thumbnail being previewed).
    pub fn with_slot(slot: SlotCell, content: impl IntoElement) -> Self {
        let child = div().size_full().child(content).into_any_element();
        Self { slot, child, clip: None }
    }

    /// Draws only inside the bounds `clip` holds (when it holds any).
    pub fn clip(mut self, clip: SlotCell) -> Self {
        self.clip = Some(clip);
        self
    }

    fn mask(&self) -> Option<ContentMask<Pixels>> {
        self.clip.as_ref().and_then(|c| c.get()).map(|bounds| ContentMask { bounds })
    }
}

impl IntoElement for SlotFollower {
    type Element = Self;
    fn into_element(self) -> Self {
        self
    }
}

impl Element for SlotFollower {
    type RequestLayoutState = ();
    type PrepaintState = bool;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let mut style = Style::default();
        style.position = Position::Absolute;
        style.inset.top = px(0.).into();
        style.inset.left = px(0.).into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> bool {
        let Some(slot) = self.slot.get() else {
            window.request_animation_frame();
            return false;
        };
        // The page records the slot during prepaint, so lay out the player
        // against that size in the same frame.
        let mask = self.mask();
        window.with_content_mask(mask, |window| {
            self.child.prepaint_as_root(slot.origin, slot.size.map(AvailableSpace::Definite), window, cx);
        });
        true
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _: &mut (),
        ready: &mut bool,
        window: &mut Window,
        cx: &mut App,
    ) {
        if *ready {
            let mask = self.mask();
            window.with_content_mask(mask, |window| self.child.paint(window, cx));
        }
    }
}
