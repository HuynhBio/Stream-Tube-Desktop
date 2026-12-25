use crate::api::innertube;
use crate::i18n::{t, tf};
use crate::api::types::*;
use crate::store;
use crate::ui::app::{MenuItem, open_menu};
use crate::ui::cards::*;
use crate::ui::widgets::*;
use crate::ui::*;
use gpui_kit::component::input::{Input, InputEvent, InputState};

#[derive(Clone, Copy, PartialEq, Eq)]
enum SpecialTab {
    None,
    LiveNow,
    Upcoming,
}

pub struct ChannelPage {
    id: String,
    data: Load<ChannelPage0>,
    tab: usize,
    special_tab: SpecialTab,
    tab_items: Load<Vec<Item>>,
    /// Latest / Popular / Oldest over the grid, like youtube.com
    sort_chips: Vec<crate::api::types::SortChip>,
    continuation: Option<String>,
    loading_more: bool,
    scroll: ScrollHandle,
    grid_top_y: std::rc::Rc<std::cell::Cell<f32>>,
    search: Entity<InputState>,
    searching: Option<String>,
    serial: u64,
    /// the channel description is shown in full
    about_open: bool,
    _sub: Subscription,
}

#[derive(Clone)]
struct ChannelPage0 {
    info: ChannelItem,
    banner: Option<String>,
    tabs: Vec<ChannelTab>,
}

/// Tabs shown, by kind (see ChannelTab::kind), so channels work in every content language.
const WANTED_TABS: &[&str] = &["featured", "videos", "shorts", "streams", "podcasts", "releases", "playlists", "courses", "shows"];

impl ChannelPage {
    pub fn new(id: String, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder(t("Search channel")));
        let sub = cx.subscribe_in(&search, window, |this: &mut Self, st, ev: &InputEvent, _, cx| {
            if let InputEvent::PressEnter { .. } = ev {
                let q = st.read(cx).value().to_string();
                if !q.trim().is_empty() {
                    this.search_channel(q, cx);
                }
            }
        });
        if !crate::incognito::active() && store::is_subscribed(&id) {
            store::mark_channel_seen(&id);
        }
        let mut s = Self {
            id,
            data: Load::Loading,
            tab: 0,
            special_tab: SpecialTab::None,
            tab_items: Load::Loading,
            sort_chips: Vec::new(),
            continuation: None,
            loading_more: false,
            scroll: ScrollHandle::new(),
            grid_top_y: std::rc::Rc::new(std::cell::Cell::new(0.0)),
            search,
            searching: None,
            serial: 0,
            about_open: false,
            _sub: sub,
        };
        s.load(cx);
        s
    }

    fn load(&mut self, cx: &mut Context<Self>) {
        let id = self.id.clone();
        cx.spawn(async move |this, cx| {
            // Videos tab first (most useful), header comes with it
            let res = blocking(move || innertube::channel(&id, Some(crate::feed::VIDEOS_TAB))).await;
            let _ = this.update(cx, |this, cx| {
                match res {
                    Ok(cp) => {
                        let tabs: Vec<ChannelTab> = cp
                            .tabs
                            .into_iter()
                            .filter(|t| WANTED_TABS.contains(&t.kind.as_str()))
                            .filter(|t| !(store::settings_snapshot().hide_shorts && t.kind == "shorts"))
                            .collect();
                        this.tab = tabs.iter().position(|t| t.kind == "videos").unwrap_or(0);
                        this.continuation = cp.page.continuation;
                        this.sort_chips = cp.sort_chips;
                        crate::ui::app::remember_title(&cp.info.id, &cp.info.name);
                        if !crate::incognito::active() && store::is_subscribed(&cp.info.id) {
                            store::subscribe(&cp.info.id, &cp.info.name, cp.info.avatar.as_deref());
                            store::mark_channel_seen(&cp.info.id);
                            crate::feed::update_channel_from_items(&cp.info.id, &cp.page.items);
                        }
                        this.tab_items = Load::Ready(cp.page.items);
                        this.data = Load::Ready(ChannelPage0 { info: cp.info, banner: cp.banner, tabs });
                    }
                    Err(e) => this.data = Load::Error(e.to_string()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn select_tab(&mut self, idx: usize, cx: &mut Context<Self>) {
        let Some(d) = self.data.ready() else { return };
        let Some(t) = d.tabs.get(idx).cloned() else { return };
        self.tab = idx;
        self.special_tab = SpecialTab::None;
        self.searching = None;
        self.tab_items = Load::Loading;
        self.sort_chips.clear();
        self.continuation = None;
        self.serial += 1;
        let serial = self.serial;
        let id = self.id.clone();
        cx.spawn(async move |this, cx| {
            let res = blocking(move || innertube::channel(&id, t.params.as_deref())).await;
            let _ = this.update(cx, |this, cx| {
                if this.serial != serial {
                    return;
                }
                match res {
                    Ok(cp) => {
                        this.tab_items = Load::Ready(cp.page.items);
                        this.continuation = cp.page.continuation;
                        this.sort_chips = cp.sort_chips;
                    }
                    Err(e) => this.tab_items = Load::Error(e.to_string()),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Reloads the tab sorted by the chip at `idx`.
    fn select_sort(&mut self, idx: usize, cx: &mut Context<Self>) {
        let Some(token) = self.sort_chips.get(idx).filter(|c| !c.selected).map(|c| c.token.clone()) else { return };
        for (i, c) in self.sort_chips.iter_mut().enumerate() {
            c.selected = i == idx;
        }
        self.tab_items = Load::Loading;
        self.continuation = None;
        self.serial += 1;
        let serial = self.serial;
        let info = self.data.ready().map(|d| d.info.clone());
        cx.spawn(async move |this, cx| {
            let res = blocking(move || innertube::browse_continue(&token)).await;
            let _ = this.update(cx, |this, cx| {
                if this.serial != serial {
                    return;
                }
                match res {
                    Ok(mut p) => {
                        if let Some(info) = &info {
                            for it in p.items.iter_mut() {
                                if let Item::Video(v) = it {
                                    if v.channel_name.is_empty() {
                                        v.channel_name = info.name.clone();
                                    }
                                    v.channel_id.get_or_insert(info.id.clone());
                                    if v.channel_avatar.is_none() {
                                        v.channel_avatar = info.avatar.clone();
                                    }
                                }
                            }
                        }
                        this.tab_items = Load::Ready(p.items);
                        this.continuation = p.continuation;
                    }
                    Err(e) => this.tab_items = Load::Error(e.to_string()),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn search_channel(&mut self, q: String, cx: &mut Context<Self>) {
        self.special_tab = SpecialTab::None;
        self.searching = Some(q.clone());
        self.tab_items = Load::Loading;
        self.continuation = None;
        self.serial += 1;
        let serial = self.serial;
        let id = self.id.clone();
        cx.spawn(async move |this, cx| {
            let res = blocking(move || innertube::channel_search(&id, &q)).await;
            let _ = this.update(cx, |this, cx| {
                if this.serial != serial {
                    return;
                }
                match res {
                    Ok(p) => {
                        this.tab_items = Load::Ready(p.items);
                        this.continuation = p.continuation;
                    }
                    Err(e) => this.tab_items = Load::Error(e.to_string()),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn load_more(&mut self, cx: &mut Context<Self>) {
        let Some(tok) = self.continuation.clone() else {
            self.loading_more = false;
            return;
        };
        let info = self.data.ready().map(|d| d.info.clone());
        cx.spawn(async move |this, cx| {
            let res = blocking(move || innertube::browse_continue(&tok)).await;
            let _ = this.update(cx, |this, cx| {
                this.loading_more = false;
                match res {
                    Ok(mut p) => {
                        if let Some(info) = &info {
                            for it in p.items.iter_mut() {
                                if let Item::Video(v) = it {
                                    if v.channel_name.is_empty() {
                                        v.channel_name = info.name.clone();
                                    }
                                    v.channel_id.get_or_insert(info.id.clone());
                                }
                            }
                        }
                        if let Some(items) = this.tab_items.ready_mut() {
                            items.extend(p.items);
                        }
                        this.continuation = p.continuation;
                    }
                    Err(_) => this.continuation = None,
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Computes the visible row slice `(start_row, end_row, top_spacer_px, bottom_spacer_px, top_marker)`
    /// so channels with hundreds of videos only construct GPUI card trees for visible + overscan rows (#PF-03).
    fn grid_window(
        scroll: &ScrollHandle,
        grid_top: &std::rc::Rc<std::cell::Cell<f32>>,
        total_rows: usize,
        row_h: f32,
    ) -> (usize, usize, f32, f32, AnyElement) {
        let sb = scroll.bounds();
        let vp_h = f32::from(sb.size.height).max(800.0);
        let scroll_top = (-f32::from(scroll.offset().y)).max(0.0);
        let sb_origin_y = f32::from(sb.origin.y);
        let top_cell = grid_top.clone();
        let marker = div()
            .w_full()
            .h(px(0.))
            .child(
                canvas(
                    move |b, _, _| {
                        let abs_y = (f32::from(b.origin.y) - sb_origin_y) + scroll_top;
                        if abs_y.is_finite() && abs_y >= 0.0 {
                            top_cell.set(abs_y);
                        }
                    },
                    |_, _, _, _| {},
                )
                .size_full(),
            )
            .into_any_element();
        if total_rows <= 6 || row_h <= 1.0 {
            return (0, total_rows, 0.0, 0.0, marker);
        }
        let overscan = 3usize;
        let rel_top = (scroll_top - grid_top.get()).max(0.0);
        let first = ((rel_top / row_h).floor() as usize).saturating_sub(overscan).min(total_rows);
        let visible_rows = (vp_h / row_h).ceil() as usize + overscan * 2 + 1;
        let last = (first + visible_rows).min(total_rows);
        let top_sp = first as f32 * row_h;
        let bot_sp = total_rows.saturating_sub(last) as f32 * row_h;
        (first, last, top_sp, bot_sp, marker)
    }
}

impl Render for ChannelPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        localize_placeholder(&self.search, "Search channel", window, cx);
        let p = pal(cx);
        let has_more = self.continuation.is_some();
        maybe_load_more(&self.scroll, &mut self.loading_more, has_more, cx, |this, cx| this.load_more(cx));
        let width = content_width(cx).min(px(1284.));
        let d = match &self.data {
            Load::Loading => return page_scroll("ch-scroll", &self.scroll).child(spinner(cx)).into_any_element(),
            Load::Error(e) => return page_scroll("ch-scroll", &self.scroll).child(error_state(e, cx)).into_any_element(),
            Load::Ready(d) => d.clone(),
        };
        let s = store::settings_snapshot();
        let subscribed = store::is_subscribed(&d.info.id);
        let speed = store::channel_speed(&d.info.id);
        let info2 = d.info.clone();
        let header = div()
            .flex()
            .flex_col()
            .gap_4()
            .when_some(d.banner.clone(), |el, b| {
                el.child(div().w_full().h(width / 6.2).rounded_2xl().overflow_hidden().bg(p.surface).child(img(SharedString::from(b)).size_full().rounded_2xl().object_fit(ObjectFit::Cover)))
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_6()
                    .py_2()
                    .child(avatar(d.info.avatar.as_deref(), px(160.), &d.info.name, cx))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_2()
                            .flex_1()
                            .child(selectable_text(SharedString::from(format!("ch-name-{}", d.info.id)), d.info.name.clone()).text_3xl().font_weight(FontWeight::BOLD).text_color(p.text))
                            .child(
                                selectable_text(
                                    SharedString::from(format!("ch-meta-{}", d.info.id)),
                                    [d.info.handle.clone(), d.info.subscribers_text.clone().filter(|_| !store::settings_snapshot().hide_subscriber_counts), d.info.video_count_text.clone()]
                                        .into_iter()
                                        .flatten()
                                        .collect::<Vec<_>>()
                                        .join(" • "),
                                )
                                .text_sm()
                                .text_color(p.text2),
                            )
                            .when_some(d.info.description.clone().filter(|x| !x.trim().is_empty()), |el, desc| {
                                // two lines unless opened: some channels write pages here
                                let short = clamp_text(desc.trim(), 2, 180);
                                let long = short.is_some();
                                let open = self.about_open;
                                el.child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .gap_1()
                                        .max_w(px(700.))
                                        .child(div().text_sm().text_color(p.text2).child(if open || !long {
                                            rich_text("ch-about", desc.trim().to_string(), cx)
                                        } else {
                                            selectable_text(SharedString::from(format!("ch-about-short-{}", d.info.id)), short.unwrap_or_default()).into_any_element()
                                        }))
                                        .when(long, |d| {
                                            d.child(
                                                div()
                                                    .id("ch-about-more")
                                                    .text_sm()
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(p.text)
                                                    .cursor_pointer()
                                                    .child(if open { t("Show less") } else { t("Show more") })
                                                    .on_click(cx.listener(|this, _, _, cx| {
                                                        this.about_open ^= true;
                                                        cx.notify();
                                                    })),
                                            )
                                        }),
                                )
                            })
                            .child({
                                let is_fav = store::is_favorite_channel(&d.info.id);
                                let fav_id = d.info.id.clone();
                                let fav_name = d.info.name.clone();
                                let fav_av = d.info.avatar.clone();
                                div()
                                    .flex()
                                    .gap_2()
                                    .pt_2()
                                    .child(subscribe_button("ch-sub".into(), &d.info, subscribed, cx))
                                    .child(
                                        pill("ch-fav", Some("pin"), if is_fav { "Pinned" } else { "Favorite" }, cx)
                                            .when(is_fav, |b| b.bg(p.accent).text_color(white()))
                                            .on_click(move |_, _, cx| {
                                                let pinned = store::toggle_favorite_channel(&fav_id, &fav_name, fav_av.as_deref());
                                                toast(
                                                    cx,
                                                    if pinned {
                                                        tf!("Pinned {0} to favorite channels", fav_name)
                                                    } else {
                                                        tf!("Unpinned {0} from favorite channels", fav_name)
                                                    },
                                                );
                                                cx.refresh_windows();
                                            }),
                                    )
                                    .when_some(speed, |el, sp| el.child(pill("ch-speed", Some("gauge"), tf!("{0}x speed", sp), cx)))
                                    .child(pill("ch-more", Some("ellipsis"), "", cx).w_9().px_0().justify_center().on_click(move |ev, window, cx| {
                                        // the channel's menu, as on its cards, plus what only its page knows
                                        let mut items = channel_menu_items(&info2);
                                        if store::speed_reset_available(&info2.id) {
                                            let id = info2.id.clone();
                                            items.push(MenuItem::new("gauge", t("Reset remembered speed"), move |_, cx| {
                                                store::clear_channel_speed(&id);
                                                cx.refresh_windows();
                                            }));
                                        }
                                        open_menu(ev.position(), items, window, cx);
                                    }))
                            }),
                    ),
            );
        let mut live_now_vids: Vec<VideoItem> = crate::feed::channel_live_videos(&d.info.id)
            .into_iter()
            .filter(|v| !s.hidden_videos.iter().any(|(id, _)| id == &v.id))
            .collect();
        if let Load::Ready(items) = &self.tab_items {
            for it in items {
                if let Item::Video(v) = it
                    && v.is_live
                    && !v.is_upcoming
                    && !s.hidden_videos.iter().any(|(id, _)| id == &v.id)
                    && !live_now_vids.iter().any(|p| p.id == v.id)
                {
                    live_now_vids.push(v.clone());
                }
            }
        }
        let now = crate::api::json::now();
        let mut upcoming_vids: Vec<VideoItem> = if !s.hide_upcoming {
            crate::feed::channel_upcoming(&d.info.id)
                .into_iter()
                .filter(|v| !s.hidden_videos.iter().any(|(id, _)| id == &v.id))
                .collect()
        } else {
            Vec::new()
        };
        if let Load::Ready(items) = &self.tab_items {
            for it in items {
                if let Item::Video(v) = it
                    && v.is_upcoming
                    && !s.hidden_videos.iter().any(|(id, _)| id == &v.id)
                {
                    crate::ui::cards::probe_upcoming_video_id(&v.id, cx);
                    if !s.hide_upcoming
                        && crate::feed::is_active_upcoming(v, now)
                        && !upcoming_vids.iter().any(|u| u.id == v.id)
                    {
                        upcoming_vids.push(v.clone());
                    }
                }
            }
        }
        for v in &upcoming_vids {
            crate::ui::cards::probe_upcoming_video_id(&v.id, cx);
        }
        let show_live_now_tab = !live_now_vids.is_empty() || self.special_tab == SpecialTab::LiveNow;
        let show_upcoming_tab = !upcoming_vids.is_empty() || self.special_tab == SpecialTab::Upcoming;
        let upcoming_insert_after = d
            .tabs
            .iter()
            .position(|t| t.kind == "streams")
            .or_else(|| d.tabs.iter().position(|t| t.kind == "videos"))
            .unwrap_or(d.tabs.len().saturating_sub(1));
        let make_special_tab = |id: &'static str, kind: SpecialTab, base: &'static str, count: usize, cx: &mut Context<Self>| {
            let active = self.special_tab == kind && self.searching.is_none();
            let label = if count == 0 {
                crate::i18n::t(base).to_string()
            } else {
                format!("{} ({count})", crate::i18n::t(base))
            };
            div()
                .id(id)
                .py_3()
                .text_base()
                .font_weight(FontWeight::MEDIUM)
                .cursor_pointer()
                .text_color(if active { p.text } else { p.text2 })
                .when(active, |el| el.border_b_2().border_color(p.text))
                .hover(move |s| s.text_color(p.text))
                .child(label)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.special_tab = kind;
                    this.searching = None;
                    cx.notify();
                }))
        };
        let mut tabs = div().flex().items_center().gap_6().border_b_1().border_color(p.border);
        let mut special_inserted = false;
        for (i, t) in d.tabs.iter().enumerate() {
            let active = self.special_tab == SpecialTab::None && i == self.tab && self.searching.is_none();
            tabs = tabs.child(
                div()
                    .id(SharedString::from(format!("ct-{i}")))
                    .py_3()
                    .text_base()
                    .font_weight(FontWeight::MEDIUM)
                    .cursor_pointer()
                    .text_color(if active { p.text } else { p.text2 })
                    .when(active, |el| el.border_b_2().border_color(p.text))
                    .hover(move |s| s.text_color(p.text))
                    .child(crate::i18n::t(&t.title).to_string())
                    .on_click(cx.listener(move |this, _, _, cx| this.select_tab(i, cx))),
            );
            if i == upcoming_insert_after {
                if show_live_now_tab {
                    tabs = tabs.child(make_special_tab("ct-live-now", SpecialTab::LiveNow, "Live now", live_now_vids.len(), cx));
                }
                if show_upcoming_tab {
                    tabs = tabs.child(make_special_tab("ct-sched-live", SpecialTab::Upcoming, "Scheduled live", upcoming_vids.len(), cx));
                }
                special_inserted = true;
            }
        }
        if !special_inserted {
            if show_live_now_tab {
                tabs = tabs.child(make_special_tab("ct-live-now", SpecialTab::LiveNow, "Live now", live_now_vids.len(), cx));
            }
            if show_upcoming_tab {
                tabs = tabs.child(make_special_tab("ct-sched-live", SpecialTab::Upcoming, "Scheduled live", upcoming_vids.len(), cx));
            }
        }
        tabs = tabs.child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .w(px(220.))
                .child(icon("search").size_4().text_color(p.text2))
                .child(Input::new(&self.search).appearance(false).cleanable(true)),
        );
        let tab_kind = d.tabs.get(self.tab).map(|t| t.kind.clone()).unwrap_or_default();
        let body: AnyElement = if self.special_tab != SpecialTab::None && self.searching.is_none() {
            let list = match self.special_tab {
                SpecialTab::LiveNow => &live_now_vids,
                SpecialTab::Upcoming => &upcoming_vids,
                SpecialTab::None => unreachable!(),
            };
            let empty_ic = "radio";
            if list.is_empty() {
                empty_state(empty_ic, "This channel has no content here", "", cx).into_any_element()
            } else {
                let (_, w) = grid_columns(width, 280.0, window.rem_size());
                grid(
                    list.iter()
                        .map(|v| grid_item(&Item::Video(v.clone()), w, false, cx))
                        .collect(),
                    width,
                )
                .into_any_element()
            }
        } else {
            match &self.tab_items {
                Load::Loading => spinner(cx).into_any_element(),
                Load::Error(e) => error_state(e, cx).into_any_element(),
                Load::Ready(items) => {
                    let items: Vec<&Item> = items
                        .iter()
                        .filter(|i| match i {
                            Item::Video(v) => {
                                // Live streams are separated into the dedicated "Live now" tab
                                // instead of mixing with past stream replays on the Live tab.
                                let moved_to_live_tab = tab_kind == "streams" && self.searching.is_none() && v.is_live && !v.is_upcoming;
                                !moved_to_live_tab
                                    && (!store::is_filtered(v, &s)
                                        || store::settings_snapshot().blocked_channels.iter().any(|(c, _)| Some(c) == v.channel_id.as_ref()))
                            }
                            // another blocked channel's card goes, like its videos (#267)
                            Item::Channel(c) => !store::is_blocked_channel(&c.id, &s),
                            _ => true,
                        })
                        .collect();
                    if items.is_empty() {
                        empty_state("video-off", "This channel has no content here", "", cx).into_any_element()
                    } else if tab_kind == "shorts" && self.searching.is_none() {
                        let (cols, w) = grid_columns(width, 200.0, window.rem_size());
                        let cols = cols.max(1);
                        let ch_shorts: Arc<Vec<VideoItem>> =
                            Arc::new(items.iter().filter_map(|i| i.as_video().cloned()).collect());
                        let ch_cont = self.continuation.clone();
                        let row_h = f32::from(w) * (16.0 / 9.0) + f32::from(window.rem_size()) * 4.5 + f32::from(grid_row_gap());
                        let total_rows = ch_shorts.len().div_ceil(cols);
                        let (start_row, end_row, top_sp, bot_sp, marker) =
                            Self::grid_window(&self.scroll, &self.grid_top_y, total_rows, row_h);
                        let mut col = div().flex().flex_col().w_full().child(marker);
                        if top_sp > 0.0 {
                            col = col.child(div().flex_none().h(px(top_sp)));
                        }
                        for r in start_row..end_row {
                            let from = r * cols;
                            let to = (from + cols).min(ch_shorts.len());
                            let row_els: Vec<AnyElement> = ch_shorts[from..to]
                                .iter()
                                .map(|v| {
                                    let seed = v.id.clone();
                                    let list = ch_shorts.clone();
                                    let cont = ch_cont.clone();
                                    let prep: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
                                        crate::ui::pages::shorts::set_channel_shorts_context(
                                            seed.clone(),
                                            (*list).clone(),
                                            cont.clone(),
                                        );
                                    });
                                    shorts_card_with_prepare(v, w, Some(prep), cx)
                                })
                                .collect();
                            col = col.child(grid(row_els, width).flex_nowrap().pb(grid_row_gap()));
                        }
                        if bot_sp > 0.0 {
                            col = col.child(div().flex_none().h(px(bot_sp)));
                        }
                        if self.loading_more {
                            col = col.child(spinner(cx));
                        }
                        col.into_any_element()
                    } else {
                        let (cols, w) = grid_columns(width, 280.0, window.rem_size());
                        let cols = cols.max(1);
                        let show_ch = tab_kind == "featured" || self.searching.is_some();
                        let row_h = f32::from(w) * (9.0 / 16.0) + f32::from(window.rem_size()) * 7.0 + f32::from(grid_row_gap());
                        let total_rows = items.len().div_ceil(cols);
                        let (start_row, end_row, top_sp, bot_sp, marker) =
                            Self::grid_window(&self.scroll, &self.grid_top_y, total_rows, row_h);
                        let mut col = div().flex().flex_col().w_full().child(marker);
                        if top_sp > 0.0 {
                            col = col.child(div().flex_none().h(px(top_sp)));
                        }
                        for r in start_row..end_row {
                            let from = r * cols;
                            let to = (from + cols).min(items.len());
                            let row_els: Vec<AnyElement> = items[from..to]
                                .iter()
                                .map(|i| grid_item(i, w, show_ch, cx))
                                .collect();
                            col = col.child(grid(row_els, width).flex_nowrap().pb(grid_row_gap()));
                        }
                        if bot_sp > 0.0 {
                            col = col.child(div().flex_none().h(px(bot_sp)));
                        }
                        if self.loading_more {
                            col = col.child(spinner(cx));
                        }
                        col.into_any_element()
                    }
                }
            }
        };
        page_scroll("ch-scroll", &self.scroll)
            .child(
                div()
                    .flex()
                    .justify_center()
                    .px_6()
                    .pt_4()
                    .pb_24()
                    .child(div().w(width).flex().flex_col().gap_4().child(header).child(tabs).when(self.special_tab == SpecialTab::None && self.searching.is_none() && !self.sort_chips.is_empty(), |d| {
                        d.child(div().flex().gap_3().children(self.sort_chips.iter().enumerate().map(|(i, c)| {
                            chip(SharedString::from(format!("ch-sort-{i}")), c.title.clone(), c.selected, cx)
                                .on_click(cx.listener(move |this, _, _, cx| this.select_sort(i, cx)))
                        })))
                    }).child(body)),
            )
            .into_any_element()
    }
}
