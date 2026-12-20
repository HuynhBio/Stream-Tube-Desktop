use crate::api::types::*;
use crate::i18n::{t, tf};
use crate::store::{self, SubscriptionFilter as Kind};
use crate::ui::app::{MenuItem, Route, confirm, navigate, open_menu, prompt_text};
use crate::ui::cards::*;
use crate::ui::widgets::*;
use crate::ui::*;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::tooltip::Tooltip;
use std::sync::atomic::{AtomicUsize, Ordering};


#[derive(Clone, Default)]
struct FeedSnapshot {
    videos: Arc<[VideoItem]>,
    updated_at: Option<i64>,
}

struct AccountFeed {
    session: Arc<()>,
    snapshot: FeedSnapshot,
    continuation: Option<String>,
}

#[derive(PartialEq)]
enum SubscriptionRow {
    Heading(&'static str),
    Videos(Vec<usize>),
}

pub struct FeedPage {
    feed: FeedSnapshot,
    account_feed: Option<AccountFeed>,
    profile: Option<i64>,
    refreshing: bool,
    progress: Arc<(AtomicUsize, AtomicUsize)>,
    scroll: ListState,
    rows: Arc<Vec<SubscriptionRow>>,
    row_width: Pixels,
    loading_older: bool,
}

impl FeedPage {
    pub fn new(_window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut s = Self {
            feed: FeedSnapshot::default(),
            account_feed: None,
            profile: None,
            refreshing: false,
            progress: Arc::new((AtomicUsize::new(0), AtomicUsize::new(0))),
            scroll: ListState::new(0, ListAlignment::Top, px(200.)),
            rows: Arc::new(Vec::new()),
            row_width: px(0.),
            loading_older: false,
        };
        s.load_cached();
        let stale = s.feed.updated_at.map(|t| crate::api::json::now() - t > 30 * 60).unwrap_or(true);
        if !crate::incognito::active() && (crate::api::auth::signed_in() || (stale && !store::subscriptions().is_empty())) {
            s.refresh(cx);
        }
        s
    }

    fn filter(&self) -> Option<Vec<String>> {
        self.profile.and_then(|id| store::profiles().into_iter().find(|p| p.id == id).map(|p| p.channels))
    }

    fn load_cached(&mut self) {
        if self.profile.is_none()
            && let Some(account_feed) = &self.account_feed {
                self.feed = account_feed.snapshot.clone();
                return;
            }
        let f = self.filter();
        let (videos, updated_at) = crate::feed::cached_feed(f.as_deref());
        self.feed = FeedSnapshot { videos: videos.into(), updated_at };
    }

    fn clear_stale_account_feed(&mut self) {
        if let Some(feed) = &self.account_feed {
            let current = crate::api::auth::session_identity();
            if current.as_ref().is_none_or(|session| !Arc::ptr_eq(session, &feed.session)) {
                self.account_feed = None;
                if self.profile.is_none() {
                    self.load_cached();
                }
            }
        }
    }

    fn select_profile(&mut self, profile: Option<i64>, cx: &mut Context<Self>) {
        if self.profile == profile {
            return;
        }
        self.clear_stale_account_feed();
        self.profile = profile;
        self.load_cached();
        if profile.is_none() && self.account_feed.is_none() && crate::api::auth::signed_in() {
            self.refresh(cx);
        }
        cx.notify();
    }

    fn receive_feed(&mut self, profile: Option<i64>, snapshot: FeedSnapshot, session: Option<Arc<()>>, continuation: Option<String>) {
        if let Some(session) = session {
            self.account_feed = Some(AccountFeed { session, snapshot: snapshot.clone(), continuation });
        }
        if profile == self.profile {
            self.feed = match (&self.account_feed, profile) {
                (Some(feed), None) => feed.snapshot.clone(),
                _ => snapshot,
            };
        }
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        if self.refreshing || self.loading_older {
            return;
        }
        self.refreshing = true;
        self.progress.0.store(0, Ordering::SeqCst);
        let profile = self.profile;
        let filter = self.filter();
        let session = if profile.is_none() { crate::api::auth::session_identity() } else { None };
        let account = session.is_some();
        self.progress.1.store(if account { 0 } else { store::subscriptions().len() }, Ordering::SeqCst);
        let prog = self.progress.clone();
        // UI ticker for progress
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(std::time::Duration::from_millis(250)).await;
                let go = this
                    .update(cx, |t, cx| {
                        cx.notify();
                        t.refreshing
                    })
                    .unwrap_or(false);
                if !go {
                    break;
                }
            }
        })
        .detach();
        cx.spawn(async move |this, cx| {
            let (videos, failed, from_account, continuation) = blocking(move || {
                // signed in: the account's own subscriptions feed, one request instead of one per channel
                if account
                    && let Ok((mut v, continuation)) = crate::api::auth::subscriptions_videos(4)
                        && (!v.is_empty() || continuation.is_some()) {
                            // it isn't in date order, and the day headings repeat
                            // ("Yesterday", "This week", "Yesterday") unless it is
                            crate::feed::sort_feed(&mut v);
                            return (v, 0, true, continuation);
                        }
                let (videos, failed) = crate::feed::refresh(filter, move |d, t| {
                    prog.0.store(d, Ordering::SeqCst);
                    prog.1.store(t, Ordering::SeqCst);
                });
                (videos, failed, false, None)
            })
            .await;
            let _ = this.update(cx, |this, cx| {
                this.refreshing = false;
                this.clear_stale_account_feed();
                let account_session = session.filter(|session| {
                    crate::api::auth::session_identity().is_some_and(|current| Arc::ptr_eq(session, &current))
                });
                if !from_account || account_session.is_some() {
                    crate::feed::ingest_videos(&videos);
                    let snapshot = FeedSnapshot {
                        videos: videos.into(),
                        updated_at: Some(crate::api::json::now()),
                    };
                    this.receive_feed(profile, snapshot, if from_account { account_session } else { None }, continuation);
                }
                if profile.is_some() && this.profile.is_none() && this.account_feed.is_none() && crate::api::auth::signed_in() {
                    this.refresh(cx);
                }
                if failed > 0 && profile == this.profile {
                    toast(cx, tf!("{0} channels could not be refreshed", failed));
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn load_older(&mut self, cx: &mut Context<Self>) {
        let Some(feed) = self.account_feed.as_ref() else { return };
        let Some(token) = feed.continuation.clone() else { return };
        if self.profile.is_some() || self.refreshing || self.loading_older {
            return;
        }
        let session = feed.session.clone();
        self.loading_older = true;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let request = token.clone();
            let result = blocking(move || crate::api::auth::browse_continue(&request)).await;
            let _ = this.update(cx, |this, cx| {
                this.loading_older = false;
                cx.notify();
                this.clear_stale_account_feed();
                let Some(feed) = this.account_feed.as_mut().filter(|feed| {
                    Arc::ptr_eq(&feed.session, &session) && feed.continuation.as_deref() == Some(token.as_str())
                }) else { return };
                match result {
                    Ok(page) => {
                        let mut videos = feed.snapshot.videos.to_vec();
                        let mut seen: std::collections::HashSet<_> = videos.iter().map(|v| v.id.clone()).collect();
                        videos.extend(page.items.into_iter().filter_map(|item| match item {
                            Item::Video(v) if seen.insert(v.id.clone()) => Some(v),
                            _ => None,
                        }));
                        crate::feed::sort_feed(&mut videos);
                        crate::feed::ingest_videos(&videos);
                        feed.snapshot.videos = videos.into();
                        feed.continuation = page.continuation.filter(|next| next != &token);
                        if this.profile.is_none() {
                            this.feed = feed.snapshot.clone();
                        }
                    }
                    Err(error) => toast(cx, friendly_error(&error.to_string())),
                }
            });
        }).detach();
    }

    fn update_rows(&mut self, rows: Vec<SubscriptionRow>, width: Pixels, window: &mut Window, cx: &Context<Self>) {
        if self.rows.as_ref() == &rows && self.row_width == width {
            return;
        }
        let old = self.rows.len();
        let new = rows.len();
        let shared = old.min(new);
        if old != new {
            self.scroll.splice(shared..old, new - shared);
        }
        if self.row_width != width {
            self.scroll.remeasure();
        } else if let Some(first) = self.rows.iter().zip(&rows).position(|(old, new)| old != new) {
            self.scroll.remeasure_items(first..shared);
        }
        self.rows = Arc::new(rows);
        self.row_width = width;
        let estimate = width * (9. / 16.) + window.rem_size() * 7.0 + grid_row_gap();
        let state = self.scroll.clone();
        let entity = cx.entity_id();
        window.on_next_frame(move |_, cx| {
            state.with_uniform_item_height(estimate);
            cx.notify(entity);
        });
    }
}

impl Render for FeedPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if crate::incognito::active() {
            return incognito_state("Subscriptions are hidden while Incognito is on.", cx).into_any_element();
        }
        self.clear_stale_account_feed();
        let p = pal(cx);
        let s = store::settings_snapshot();
        let width = content_width(cx);
        let kind = if s.hide_shorts && s.subscription_filter == Kind::Shorts { Kind::All } else { s.subscription_filter };
        let min_width = if kind == Kind::Shorts { 200.0 } else { 300.0 };
        let (columns, card_w) = grid_columns(width, min_width, window.rem_size());
        if store::subscriptions().is_empty() && !crate::api::auth::signed_in() {
            return div().size_full().p_6().child(
                    div()
                        .flex()
                        .flex_col()
                        .items_center()
                        .child(empty_state("tv", "No subscriptions yet", "", cx))
                        .child(
                            div()
                                .flex()
                                .gap_3()
                                .child(pill("go-signin", Some("circle-user"), "Sign in", cx).on_click(|_, window, cx| crate::ui::app::open_sign_in(window, cx)))
                                .child(pill("go-import", Some("upload"), "Import subscriptions", cx).on_click(|_, window, cx| navigate(Route::Settings, window, cx))),
                        ),
                )
                .into_any_element();
        }
        let profiles = store::profiles();
        let mut bar = div().flex().items_center().gap_2().flex_wrap().child(chip("pf-all", t("All channels"), self.profile.is_none(), cx).on_click(cx.listener(|t, _, _, cx| {
            t.select_profile(None, cx);
        })));
        for pr in &profiles {
            let id = pr.id;
            bar = bar.child(chip(SharedString::from(format!("pf-{id}")), pr.name.clone(), self.profile == Some(id), cx).on_click(cx.listener(move |t, _, _, cx| {
                t.select_profile(Some(id), cx);
            })));
        }
        bar = bar.child(div().w(px(1.)).h_6().bg(p.border).mx_2());
        let has_live_now = self.feed.videos.iter().any(|v| v.is_live && !store::is_filtered(v, &s));
        for (k, l) in [(Kind::All, "All"), (Kind::Videos, "Videos"), (Kind::Shorts, "Shorts"), (Kind::Live, "Live")] {
            if k == Kind::Shorts && s.hide_shorts {
                continue;
            }
            let c = chip(SharedString::from(format!("k-{l}")), t(l), kind == k, cx)
                .when(k == Kind::Live && has_live_now, |d| {
                    d.flex().items_center().gap_1p5().child(div().size(px(6.)).rounded_full().bg(rgb(0xff0033)))
                })
                .on_click(cx.listener(move |_, _, _, cx| {
                    store::update_settings(|s| s.subscription_filter = k);
                    cx.notify();
                }));
            bar = bar.child(c);
        }
        let (done, total) = (self.progress.0.load(Ordering::SeqCst), self.progress.1.load(Ordering::SeqCst));
        let header = div()
            .flex()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap_3()
            .pb_4()
            .child(bar)
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .when_some(self.feed.updated_at.filter(|_| !self.refreshing), |d, t| d.child(div().text_xs().text_color(p.text2).child(tf!("Updated {0}", crate::api::json::relative_from_ts(t)))))
                    .when(self.refreshing, |d| d.child(div().text_xs().text_color(p.text2).child(if total == 0 { t("Refreshing…").to_string() } else { tf!("Refreshing {0}/{1}…", done, total) })))
                    .child(
                        pill("hide-watched", Some(if s.hide_watched_in_feed { "eye-off" } else { "eye" }), if s.hide_watched_in_feed { "Watched hidden" } else { "Hide watched" }, cx).on_click(|_, _, cx| {
                            store::update_settings(|s| s.hide_watched_in_feed ^= true);
                            cx.refresh_windows();
                        }),
                    )
                    .child(pill("refresh", Some("refresh-cw"), "Refresh", cx).on_click(cx.listener(|t, _, _, cx| t.refresh(cx))))
                    .child(pill("manage", Some("users"), "Manage", cx).on_click(|_, window, cx| navigate(Route::Channels, window, cx))),
            );
        let videos = self.feed.videos.clone();
        let filtered = videos.iter().enumerate()
            .filter(|(_, v)| !store::is_filtered(v, &s))
            .filter(|(_, v)| !(s.hide_watched_in_feed && is_watched(&v.id, cx)))
            .filter(|(_, v)| match kind {
                Kind::All => true,
                Kind::Videos => !v.is_short && !v.is_live,
                Kind::Shorts => v.is_short,
                Kind::Live => v.is_live || v.is_upcoming,
            });
        let rows = subscription_rows(filtered, columns, s.feed_group_by_day && kind != Kind::Shorts, crate::api::json::now());
        self.update_rows(rows, card_w, window, cx);

        let rows = self.rows.clone();
        let body = if rows.is_empty() {
            if self.refreshing {
                spinner(cx).into_any_element()
            } else if kind == Kind::Shorts && !s.feed_include_shorts && (self.profile.is_some() || self.account_feed.is_none()) {
                // Shorts are only fetched when the feed includes them (#275): say so
                // instead of a bare "No videos", and offer to turn them on
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap_3()
                    .child(empty_state("zap", "No videos", "", cx))
                    .child(pill("include-shorts", Some("zap"), "Include Shorts in feed", cx).on_click(cx.listener(|this, _, _, cx| {
                        store::update_settings(|s| s.feed_include_shorts = true);
                        this.refresh(cx);
                        cx.notify();
                    })))
                    .into_any_element()
            } else {
                empty_state("inbox", "No videos", "", cx).into_any_element()
            }
        } else {
            list(self.scroll.clone(), move |index, _, cx| {
                match &rows[index] {
                    SubscriptionRow::Heading(label) => div().pb_4().pt_2().child(section_title(t(label), cx)).into_any_element(),
                    SubscriptionRow::Videos(indices) => {
                        let cards = indices.iter().map(|&index| {
                            if kind == Kind::Shorts {
                                shorts_card(&videos[index], card_w, cx)
                            } else {
                                video_card(&videos[index], card_w, true, cx)
                            }
                        }).collect();
                        grid(cards, width).flex_nowrap().pb(grid_row_gap()).into_any_element()
                    }
                }
            }).absolute().inset_0().px_6().into_any_element()
        };
        let can_load_older = self.profile.is_none()
            && self.account_feed.as_ref().is_some_and(|feed| feed.continuation.is_some());
        div().size_full().flex().flex_col()
            .child(div().flex_none().px_6().pt_4().child(header))
            .child(div().relative().min_h_0().flex_1().child(scroll_viewport("feed-scroll", &self.scroll, body, window, cx)))
            .when(can_load_older, |page| {
                let loading = self.loading_older || self.refreshing;
                page.child(div().flex_none().flex().justify_center().p_3().child(
                    pill("load-older-subscriptions", Some("arrow-down"), if loading { "Refreshing…" } else { "Load older videos" }, cx)
                        .when(!loading, |d| d.on_click(cx.listener(|this, _, _, cx| this.load_older(cx)))),
                ))
            })
            .into_any_element()
    }
}

fn subscription_rows<'a>(
    videos: impl Iterator<Item = (usize, &'a VideoItem)>,
    columns: usize,
    grouped: bool,
    now: i64,
) -> Vec<SubscriptionRow> {
    let mut rows = Vec::new();
    let mut last_heading = None;
    for (index, video) in videos {
        if grouped {
            let elapsed = video.published_ts.map(|ts| now.saturating_sub(ts)).unwrap_or(i64::MAX);
            let heading = match elapsed {
                d if d < 86400 => "Today",
                d if d < 2 * 86400 => "Yesterday",
                d if d < 7 * 86400 => "This week",
                d if d < 30 * 86400 => "This month",
                _ => "Older",
            };
            if last_heading != Some(heading) {
                rows.push(SubscriptionRow::Heading(heading));
                last_heading = Some(heading);
            }
        }
        match rows.last_mut() {
            Some(SubscriptionRow::Videos(indices)) if indices.len() < columns => indices.push(index),
            _ => rows.push(SubscriptionRow::Videos(vec![index])),
        }
    }
    rows
}

#[cfg(test)]
mod feed_selection_tests {
    use super::*;

    fn feed(id: &str) -> FeedSnapshot {
        FeedSnapshot {
            videos: vec![VideoItem { id: id.to_string(), ..Default::default() }].into(),
            updated_at: Some(1),
        }
    }

    #[::core::prelude::v1::test]
    fn account_feed_survives_profile_switches_and_local_fallback() {
        let mut page = FeedPage {
            feed: feed("filtered"),
            account_feed: None,
            profile: Some(1),
            refreshing: false,
            progress: Arc::new((AtomicUsize::new(0), AtomicUsize::new(0))),
            scroll: ListState::new(0, ListAlignment::Top, px(200.)),
            rows: Arc::new(Vec::new()),
            row_width: px(0.),
            loading_older: false,
        };

        page.receive_feed(None, feed("account"), Some(Arc::new(())), Some("cursor".into()));
        assert_eq!(page.feed.videos[0].id, "filtered");

        page.profile = None;
        page.load_cached();
        assert_eq!(page.feed.videos[0].id, "account");

        page.receive_feed(Some(1), feed("late-filtered"), None, None);
        page.receive_feed(None, FeedSnapshot::default(), None, None);
        assert_eq!(page.feed.videos[0].id, "account");
        assert_eq!(page.account_feed.as_ref().unwrap().continuation.as_deref(), Some("cursor"));
    }

    #[::core::prelude::v1::test]
    fn older_feed_stays_virtualized_by_rows_in_both_layouts() {
        let videos: Vec<_> = (0..400).map(|i| VideoItem {
            id: format!("video-{i}"),
            published_ts: Some(-(i as i64) * 3600),
            ..Default::default()
        }).collect();
        let flat = subscription_rows(videos.iter().enumerate(), 5, false, 0);
        assert_eq!(flat.len(), 80);
        let grouped = subscription_rows(videos.iter().enumerate(), 5, true, 0);
        assert!(matches!(grouped.first(), Some(SubscriptionRow::Heading("Today"))));
        assert_eq!(grouped.iter().filter_map(|row| match row {
            SubscriptionRow::Videos(indices) => Some(indices.len()),
            SubscriptionRow::Heading(_) => None,
        }).sum::<usize>(), 400);
    }
}

// ───────────────────────── manage channels & profiles ─────────────────────────

#[derive(Clone, Copy, PartialEq, Eq)]
enum ChannelStatusFilter {
    All,
    Live,
    Premiering,
    ScheduledLive,
    Upcoming,
    NewVideos,
    Inactive,
    Dead,
}

const INACTIVE_THRESHOLDS: &[(i64, &str)] = &[
    (90, "> 3 months"),
    (180, "> 6 months"),
    (365, "> 1 year"),
    (730, "> 2 years"),
];

fn format_wait_badge(ts: Option<i64>, is_premiere: bool) -> String {
    if let Some(ts) = ts {
        use chrono::{Datelike, Local, TimeZone};
        let now_dt = Local::now();
        if let Some(dt) = Local.timestamp_opt(ts, 0).single() {
            if dt.date_naive() == now_dt.date_naive() {
                let diff = ts - now_dt.timestamp();
                if diff <= 0 {
                    return if is_premiere { t("Upcoming").to_string() } else { t("Scheduled live").to_string() };
                } else if diff < 3600 {
                    let mins = (diff / 60).max(1);
                    return if is_premiere { tf!("Premieres in {0}m", mins) } else { tf!("Live in {0}m", mins) };
                } else {
                    let hrs = diff / 3600;
                    let mins = (diff % 3600) / 60;
                    return if mins == 0 {
                        if is_premiere { tf!("Premieres in {0}h", hrs) } else { tf!("Live in {0}h", hrs) }
                    } else if is_premiere {
                        tf!("Premieres in {0}h {1}m", hrs, mins)
                    } else {
                        tf!("Live in {0}h {1}m", hrs, mins)
                    };
                }
            } else {
                let fmt = if dt.year() == now_dt.year() { "%d/%m %H:%M" } else { "%d/%m/%Y %H:%M" };
                let when = dt.format(fmt);
                return if is_premiere { tf!("Premieres on {0}", when) } else { tf!("Live on {0}", when) };
            }
        }
    }
    if is_premiere { t("Upcoming").to_string() } else { t("Scheduled live").to_string() }
}

fn is_channel_inactive(st: Option<&crate::feed::ChannelStatus>, cutoff_ts: i64) -> bool {
    match st {
        Some(s) if s.is_live || s.is_premiering || s.is_dead => false,
        Some(s) => match s.latest_video_ts {
            Some(ts) => ts <= cutoff_ts,
            None => s.latest_checked,
        },
        None => false,
    }
}

pub struct ChannelsPage {
    filter: Entity<InputState>,
    scroll: ScrollHandle,
    profile: Option<i64>,
    status_filter: ChannelStatusFilter,
    inactive_days: i64,
    refreshing: bool,
    scanning_activity: bool,
    scan_progress: Arc<(AtomicUsize, AtomicUsize)>,
}

impl ChannelsPage {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let filter = cx.new(|cx| InputState::new(window, cx).placeholder(t("Filter channels")));
        cx.observe(&filter, |_, _, cx| cx.notify()).detach();
        let mut s = Self {
            filter,
            scroll: ScrollHandle::new(),
            profile: None,
            status_filter: ChannelStatusFilter::All,
            inactive_days: 180,
            refreshing: false,
            scanning_activity: false,
            scan_progress: Arc::new((AtomicUsize::new(0), AtomicUsize::new(0))),
        };
        if !crate::incognito::active() && (crate::api::auth::signed_in() || !store::subscriptions().is_empty()) {
            s.refresh_statuses(false, cx);
        }
        s
    }

    fn refresh_statuses(&mut self, force: bool, cx: &mut Context<Self>) {
        if self.refreshing {
            return;
        }
        self.refreshing = true;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let updated = blocking(move || crate::feed::refresh_channel_statuses(force)).await;
            let _ = this.update(cx, |this, cx| {
                this.refreshing = false;
                cx.notify();
                if updated {
                    cx.refresh_windows();
                }
            });
        })
        .detach();
    }

    fn scan_activity(&mut self, cx: &mut Context<Self>) {
        if self.scanning_activity || crate::offline::is_network_offline() {
            return;
        }
        let total = store::subscriptions().len();
        if total == 0 {
            return;
        }
        self.scanning_activity = true;
        self.scan_progress.0.store(0, Ordering::SeqCst);
        self.scan_progress.1.store(total, Ordering::SeqCst);
        cx.notify();
        let prog = self.scan_progress.clone();
        // Periodic UI refresh so the progress counter updates live while workers scan.
        cx.spawn(async move |this, cx| loop {
            cx.background_executor().timer(std::time::Duration::from_millis(300)).await;
            let running = this
                .update(cx, |this, cx| {
                    if this.scanning_activity {
                        cx.notify();
                    }
                    this.scanning_activity
                })
                .unwrap_or(false);
            if !running {
                break;
            }
        })
        .detach();
        cx.spawn(async move |this, cx| {
            let (ok, failed) = blocking(move || {
                crate::feed::scan_channel_activity(move |done, total| {
                    prog.0.store(done, Ordering::SeqCst);
                    prog.1.store(total, Ordering::SeqCst);
                })
            })
            .await;
            let _ = this.update(cx, |this, cx| {
                this.scanning_activity = false;
                if failed > 0 {
                    toast(cx, tf!("Checked {0} channels ({1} failed)", ok, failed));
                } else {
                    toast(cx, tf!("Checked activity for {0} channels", ok));
                }
                cx.notify();
                cx.refresh_windows();
            });
        })
        .detach();
    }
}

impl Render for ChannelsPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if crate::incognito::active() {
            return incognito_state("Subscriptions are hidden while Incognito is on.", cx).into_any_element();
        }
        localize_placeholder(&self.filter, "Filter channels", window, cx);
        let p = pal(cx);
        let q = self.filter.read(cx).value().to_lowercase();
        let all_subs = store::subscriptions();
        let statuses = crate::feed::channel_statuses();
        let now = crate::api::json::now();
        let cutoff_ts = now.saturating_sub(self.inactive_days * 86400);
        let live_total = all_subs.iter().filter(|s| statuses.get(&s.channel_id).is_some_and(|st| st.is_live)).count();
        let premiering_total = all_subs.iter().filter(|s| statuses.get(&s.channel_id).is_some_and(|st| st.is_premiering)).count();
        let scheduled_live_total = all_subs.iter().filter(|s| statuses.get(&s.channel_id).is_some_and(|st| st.has_scheduled_live())).count();
        let upcoming_total = all_subs.iter().filter(|s| statuses.get(&s.channel_id).is_some_and(|st| st.has_upcoming())).count();
        let new_total = all_subs.iter().filter(|s| statuses.get(&s.channel_id).is_some_and(|st| st.has_new())).count();
        let inactive_total = all_subs
            .iter()
            .filter(|s| is_channel_inactive(statuses.get(&s.channel_id), cutoff_ts))
            .count();
        let dead_ids: Vec<String> = all_subs
            .iter()
            .filter(|s| statuses.get(&s.channel_id).is_some_and(|st| st.is_dead))
            .map(|s| s.channel_id.clone())
            .collect();
        let dead_total = dead_ids.len();
        let unchecked_total = all_subs
            .iter()
            .filter(|s| statuses.get(&s.channel_id).is_none_or(|st| !st.latest_checked && st.latest_video_ts.is_none() && !st.is_dead))
            .count();
        let mut subs: Vec<store::Subscription> = all_subs
            .iter()
            .filter(|s| q.is_empty() || s.name.to_lowercase().contains(&q))
            .filter(|s| match self.status_filter {
                ChannelStatusFilter::All => true,
                ChannelStatusFilter::Live => statuses.get(&s.channel_id).is_some_and(|st| st.is_live),
                ChannelStatusFilter::Premiering => statuses.get(&s.channel_id).is_some_and(|st| st.is_premiering),
                ChannelStatusFilter::ScheduledLive => statuses.get(&s.channel_id).is_some_and(|st| st.has_scheduled_live()),
                ChannelStatusFilter::Upcoming => statuses.get(&s.channel_id).is_some_and(|st| st.has_upcoming()),
                ChannelStatusFilter::NewVideos => statuses.get(&s.channel_id).is_some_and(|st| st.has_new()),
                ChannelStatusFilter::Inactive => is_channel_inactive(statuses.get(&s.channel_id), cutoff_ts),
                ChannelStatusFilter::Dead => statuses.get(&s.channel_id).is_some_and(|st| st.is_dead),
            })
            .cloned()
            .collect();
        if self.status_filter == ChannelStatusFilter::Inactive {
            // Longest inactive first (no videos first, then oldest upload timestamp).
            subs.sort_by(|a, b| {
                let ta = statuses.get(&a.channel_id).and_then(|st| st.latest_video_ts).unwrap_or(0);
                let tb = statuses.get(&b.channel_id).and_then(|st| st.latest_video_ts).unwrap_or(0);
                ta.cmp(&tb).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            });
        } else if self.status_filter == ChannelStatusFilter::ScheduledLive {
            // Shortest wait time first (unknown timestamps last).
            subs.sort_by(|a, b| {
                let wait_key = |cid: &str| {
                    let ts = statuses.get(cid).and_then(|st| {
                        st.scheduled_live_ts.or_else(|| {
                            st.scheduled_live_video_id
                                .as_deref()
                                .and_then(crate::api::streams::upcoming_slate)
                                .and_then(|s| s.start_time)
                        })
                    });
                    match ts {
                        Some(t) => (0u8, t.saturating_sub(now).max(0)),
                        None => (1u8, i64::MAX),
                    }
                };
                wait_key(&a.channel_id)
                    .cmp(&wait_key(&b.channel_id))
                    .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            });
        } else if self.status_filter == ChannelStatusFilter::Upcoming {
            // Shortest wait time first (unknown timestamps last).
            subs.sort_by(|a, b| {
                let wait_key = |cid: &str| {
                    let ts = statuses.get(cid).and_then(|st| {
                        st.upcoming_ts.or_else(|| {
                            st.upcoming_video_id
                                .as_deref()
                                .and_then(crate::api::streams::upcoming_slate)
                                .and_then(|s| s.start_time)
                        })
                    });
                    match ts {
                        Some(t) => (0u8, t.saturating_sub(now).max(0)),
                        None => (1u8, i64::MAX),
                    }
                };
                wait_key(&a.channel_id)
                    .cmp(&wait_key(&b.channel_id))
                    .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            });
        } else {
            crate::feed::sort_subscriptions_by_status(&mut subs, &statuses);
        }
        let profiles = store::profiles();
        let cur_profile = self.profile.and_then(|id| profiles.iter().find(|p| p.id == id).cloned());
        let mut pbar = div()
            .flex()
            .items_center()
            .gap_2()
            .flex_wrap()
            .child(
                chip("cs-all", t("All"), self.status_filter == ChannelStatusFilter::All, cx).on_click(cx.listener(|t, _, _, cx| {
                    t.status_filter = ChannelStatusFilter::All;
                    cx.notify();
                })),
            )
            .child(
                chip(
                    "cs-live",
                    if live_total > 0 { format!("{} ({live_total})", t("Live")) } else { t("Live").to_string() },
                    self.status_filter == ChannelStatusFilter::Live,
                    cx,
                )
                .when(live_total > 0, |d| {
                    d.flex().items_center().gap_1p5().child(icon("radio").size_3p5().text_color(rgb(0xff0033)))
                })
                .on_click(cx.listener(|t, _, _, cx| {
                    t.status_filter = ChannelStatusFilter::Live;
                    cx.notify();
                })),
            )
            .child(
                chip(
                    "cs-premiering",
                    if premiering_total > 0 { format!("{} ({premiering_total})", t("Premiering")) } else { t("Premiering").to_string() },
                    self.status_filter == ChannelStatusFilter::Premiering,
                    cx,
                )
                .when(premiering_total > 0, |d| {
                    d.flex().items_center().gap_1p5().child(icon("radio").size_3p5().text_color(rgb(0xa855f7)))
                })
                .on_click(cx.listener(|t, _, _, cx| {
                    t.status_filter = ChannelStatusFilter::Premiering;
                    cx.notify();
                })),
            )
            .child(
                chip(
                    "cs-sched-live",
                    if scheduled_live_total > 0 { format!("{} ({scheduled_live_total})", t("Scheduled live")) } else { t("Scheduled live").to_string() },
                    self.status_filter == ChannelStatusFilter::ScheduledLive,
                    cx,
                )
                .when(scheduled_live_total > 0, |d| {
                    d.flex().items_center().gap_1p5().child(icon("radio").size_3p5().text_color(rgb(0xf43f5e)))
                })
                .on_click(cx.listener(|t, _, _, cx| {
                    t.status_filter = ChannelStatusFilter::ScheduledLive;
                    cx.notify();
                })),
            )
            .child(
                chip(
                    "cs-upcoming",
                    if upcoming_total > 0 { format!("{} ({upcoming_total})", t("Upcoming")) } else { t("Upcoming").to_string() },
                    self.status_filter == ChannelStatusFilter::Upcoming,
                    cx,
                )
                .when(upcoming_total > 0, |d| {
                    d.flex().items_center().gap_1p5().child(icon("clock").size_3p5().text_color(rgb(0xa855f7)))
                })
                .on_click(cx.listener(|t, _, _, cx| {
                    t.status_filter = ChannelStatusFilter::Upcoming;
                    cx.notify();
                })),
            )
            .child(
                chip(
                    "cs-new",
                    if new_total > 0 { format!("{} ({new_total})", t("New videos")) } else { t("New videos").to_string() },
                    self.status_filter == ChannelStatusFilter::NewVideos,
                    cx,
                )
                .when(new_total > 0, |d| {
                    d.flex().items_center().gap_1p5().child(div().size(px(6.)).rounded_full().bg(p.link))
                })
                .on_click(cx.listener(|t, _, _, cx| {
                    t.status_filter = ChannelStatusFilter::NewVideos;
                    cx.notify();
                })),
            )
            .child(
                chip(
                    "cs-inactive",
                    if inactive_total > 0 { format!("{} ({inactive_total})", t("Inactive")) } else { t("Inactive").to_string() },
                    self.status_filter == ChannelStatusFilter::Inactive,
                    cx,
                )
                .when(inactive_total > 0, |d| {
                    d.flex().items_center().gap_1p5().child(icon("clock").size_3p5().text_color(rgb(0xf59e0b)))
                })
                .on_click(cx.listener(|t, _, _, cx| {
                    t.status_filter = ChannelStatusFilter::Inactive;
                    cx.notify();
                })),
            )
            .child(
                chip(
                    "cs-dead",
                    if dead_total > 0 { format!("{} ({dead_total})", t("Deleted / Terminated")) } else { t("Deleted / Terminated").to_string() },
                    self.status_filter == ChannelStatusFilter::Dead,
                    cx,
                )
                .when(dead_total > 0, |d| {
                    d.flex().items_center().gap_1p5().child(icon("ban").size_3p5().text_color(rgb(0xef4444)))
                })
                .on_click(cx.listener(|t, _, _, cx| {
                    t.status_filter = ChannelStatusFilter::Dead;
                    cx.notify();
                })),
            )
            .child(div().w(px(1.)).h_6().bg(p.border).mx_1())
            .child(chip("mp-none", t("All channels"), self.profile.is_none(), cx).on_click(cx.listener(|t, _, _, cx| {
                t.profile = None;
                cx.notify();
            })));
        for pr in &profiles {
            let id = pr.id;
            pbar = pbar.child(
                chip(SharedString::from(format!("mp-{id}")), format!("{} ({})", pr.name, pr.channels.len()), self.profile == Some(id), cx).on_click(cx.listener(move |t, _, _, cx| {
                    t.profile = Some(id);
                    cx.notify();
                })),
            );
        }
        pbar = pbar
            .child(pill("mp-new", Some("plus"), "New profile", cx).on_click(|_, window, cx| {
                prompt_text("New profile", "Profile name (e.g. Music, Tech)", window, cx, |name, _, cx| {
                    let colors = [0x3ea6ff, 0xff4e45, 0x2ba640, 0xffa000, 0xab47bc, 0x26c6da];
                    let c = colors[store::profiles().len() % colors.len()];
                    store::create_profile(&name, c);
                    cx.refresh_windows();
                });
            }))
            .when_some(self.profile, |d, id| {
                d.child(pill("mp-del", Some("trash-2"), "Delete profile", cx).on_click(cx.listener(move |t, _, window, cx| {
                    let ent = cx.entity().downgrade();
                    confirm("Delete profile?", "Channels stay subscribed.", "Delete", window, cx, move |_, cx| {
                        store::delete_profile(id);
                        if let Some(e) = ent.upgrade() {
                            e.update(cx, |t, cx| {
                                t.profile = None;
                                cx.notify();
                            });
                        }
                    });
                    let _ = t;
                })))
            });
        let mut list = div().flex().flex_col().gap_1();
        for s in &subs {
            let cid = s.channel_id.clone();
            let cid2 = s.channel_id.clone();
            let name = s.name.clone();
            let in_profile = cur_profile.as_ref().map(|pr| pr.channels.contains(&s.channel_id));
            let pid = self.profile;
            let st = statuses.get(&s.channel_id);
            let is_live = st.is_some_and(|st| st.is_live);
            let live_vid = st.and_then(|st| st.live_video_id.clone());
            let live_tip = st.and_then(|st| st.live_title.as_deref()).map(|title| tf!("Live now · {0}", title)).unwrap_or_else(|| t("Live now").to_string());
            let new_count = st.map_or(0, |st| st.new_videos);
            let upcoming_count = st.map_or(0, |st| st.upcoming_count);
            let upcoming_vid = st.and_then(|st| st.upcoming_video_id.clone());
            let upcoming_tip = match (
                st.and_then(|st| st.upcoming_title.as_deref()),
                st.and_then(|st| st.upcoming_ts),
            ) {
                (Some(title), Some(ts)) => {
                    let when = chrono::DateTime::from_timestamp(ts, 0)
                        .map(|dt| dt.with_timezone(&chrono::Local).format("%d/%m %H:%M").to_string())
                        .unwrap_or_default();
                    if when.is_empty() {
                        tf!("Upcoming · {0}", title)
                    } else {
                        format!("{} ({when}) · {title}", t("Upcoming"))
                    }
                }
                (Some(title), None) => tf!("Upcoming · {0}", title),
                _ => t("Upcoming").to_string(),
            };
            let s_cfg = store::settings_snapshot();
            let hide_views = s_cfg.hide_view_counts;
            let live_viewers_short = (!hide_views && s_cfg.show_live_viewers)
                .then(|| st.and_then(|st| st.live_viewers.as_deref()).and_then(crate::feed::compact_viewers))
                .flatten();
            let prem_viewers_short = (!hide_views && s_cfg.show_premiere_viewers)
                .then(|| st.and_then(|st| st.premiering_viewers.as_deref()).and_then(crate::feed::compact_viewers))
                .flatten();
            let is_premiering = st.is_some_and(|st| st.is_premiering);
            let premiering_vid = st.and_then(|st| st.premiering_video_id.clone());
            let premiering_tip = st
                .and_then(|st| st.premiering_title.as_deref())
                .map(|title| format!("{} · {title}", t("Premiering")))
                .unwrap_or_else(|| t("Premiering").to_string());
            let sched_live_count = st.map_or(0, |st| st.scheduled_live_count);
            let sched_live_vid = st.and_then(|st| st.scheduled_live_video_id.clone());
            let sched_live_tip = match (
                st.and_then(|st| st.scheduled_live_title.as_deref()),
                st.and_then(|st| st.scheduled_live_ts),
            ) {
                (Some(title), Some(ts)) => {
                    let when = chrono::DateTime::from_timestamp(ts, 0)
                        .map(|dt| dt.with_timezone(&chrono::Local).format("%d/%m %H:%M").to_string())
                        .unwrap_or_default();
                    if when.is_empty() {
                        format!("{} · {title}", t("Scheduled live"))
                    } else {
                        format!("{} ({when}) · {title}", t("Scheduled live"))
                    }
                }
                (Some(title), None) => format!("{} · {title}", t("Scheduled live")),
                _ => t("Scheduled live").to_string(),
            };
            let is_dead = st.is_some_and(|st| st.is_dead);
            let dead_reason = st.and_then(|st| st.dead_reason.clone());
            let last_ts = st.and_then(|st| st.latest_video_ts);
            let checked = st.is_some_and(|st| st.latest_checked);
            let inactive_here = is_channel_inactive(st, cutoff_ts);
            let last_label: Option<(String, Hsla)> = if is_dead {
                Some((
                    dead_reason.unwrap_or_else(|| t("Channel deleted or terminated").to_string()),
                    Hsla::from(rgb(0xef4444)),
                ))
            } else {
                match last_ts {
                    Some(ts) => Some((
                        tf!("Last upload: {0}", crate::api::json::relative_from_ts(ts)),
                        if inactive_here { Hsla::from(rgb(0xf59e0b)) } else { p.text2 },
                    )),
                    None if checked => Some((t("No videos").to_string(), Hsla::from(rgb(0xf59e0b)))),
                    None => None,
                }
            };
            let show_all_badges = self.status_filter == ChannelStatusFilter::All;
            let show_live = is_live && (show_all_badges || self.status_filter == ChannelStatusFilter::Live);
            let show_premiering = is_premiering && (show_all_badges || self.status_filter == ChannelStatusFilter::Premiering);
            let show_sched_live = sched_live_count > 0 && (show_all_badges || self.status_filter == ChannelStatusFilter::ScheduledLive);
            let show_upcoming = upcoming_count > 0 && (show_all_badges || self.status_filter == ChannelStatusFilter::Upcoming);
            let show_dead = is_dead && (show_all_badges || self.status_filter == ChannelStatusFilter::Dead);
            let show_new = new_count > 0 && (show_all_badges || self.status_filter == ChannelStatusFilter::NewVideos);
            let av = if show_live {
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .size(px(52.))
                    .rounded_full()
                    .border_2()
                    .border_color(rgb(0xff0033))
                    .child(avatar(s.avatar.as_deref(), px(44.), &s.name, cx))
                    .into_any_element()
            } else if show_premiering {
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .size(px(52.))
                    .rounded_full()
                    .border_2()
                    .border_color(rgb(0xa855f7))
                    .child(avatar(s.avatar.as_deref(), px(44.), &s.name, cx))
                    .into_any_element()
            } else {
                avatar(s.avatar.as_deref(), px(48.), &s.name, cx)
            };
            list = list.child(
                div()
                    .flex()
                    .items_center()
                    .gap_4()
                    .px_3()
                    .py_2()
                    .rounded_lg()
                    .hover(move |st| st.bg(p.surface))
                    .child(av)
                    .child(
                        div()
                            .id(SharedString::from(format!("mc-{}", s.channel_id)))
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap_0p5()
                            .cursor_pointer()
                            .on_click(move |_, window, cx| navigate(Route::Channel(cid.clone()), window, cx))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .flex_wrap()
                                    .child(div().text_base().text_color(p.text).truncate().child(s.name.clone()))
                                    .when(show_live, |d| {
                                        let vid = live_vid.clone();
                                        let tip = live_tip.clone();
                                        d.child(
                                            div()
                                                .id(SharedString::from(format!("mc-live-{}", s.channel_id)))
                                                .flex()
                                                .flex_none()
                                                .items_center()
                                                .gap_1()
                                                .px_2()
                                                .py_0p5()
                                                .rounded_full()
                                                .bg(rgb(0xcc0000))
                                                .hover(|st| st.bg(rgb(0xff0033)))
                                                .text_xs()
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(white())
                                                .tooltip(move |window, cx| Tooltip::new(tip.clone()).max_w(px(360.)).build(window, cx))
                                                .when_some(vid, |b, vid| {
                                                    b.on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                                        .on_click(move |_, window, cx| {
                                                            cx.stop_propagation();
                                                            navigate(Route::Watch { id: vid.clone(), playlist: None, start: None }, window, cx);
                                                        })
                                                })
                                                .child(icon("radio").size_3().text_color(white()))
                                                .child(match &live_viewers_short {
                                                    Some(cnt) => format!("{} · {cnt}", t("LIVE")),
                                                    None => t("LIVE").to_string(),
                                                }),
                                        )
                                    })
                                    .when(show_premiering, |d| {
                                        let vid = premiering_vid.clone();
                                        let tip = premiering_tip.clone();
                                        d.child(
                                            div()
                                                .id(SharedString::from(format!("mc-prem-{}", s.channel_id)))
                                                .flex()
                                                .flex_none()
                                                .items_center()
                                                .gap_1()
                                                .px_2()
                                                .py_0p5()
                                                .rounded_full()
                                                .bg(rgb(0x9333ea))
                                                .hover(|st| st.bg(rgb(0xa855f7)))
                                                .text_xs()
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(white())
                                                .tooltip(move |window, cx| Tooltip::new(tip.clone()).max_w(px(360.)).build(window, cx))
                                                .when_some(vid, |b, vid| {
                                                    b.on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                                        .on_click(move |_, window, cx| {
                                                            cx.stop_propagation();
                                                            navigate(Route::Watch { id: vid.clone(), playlist: None, start: None }, window, cx);
                                                        })
                                                })
                                                .child(icon("radio").size_3().text_color(white()))
                                                .child(match &prem_viewers_short {
                                                    Some(cnt) => format!("{} · {cnt}", t("PREMIERING")),
                                                    None => t("PREMIERING").to_string(),
                                                }),
                                        )
                                    })
                                    .when(show_sched_live, |d| {
                                        let rose: Hsla = rgb(0xf43f5e).into();
                                        let vid = sched_live_vid.clone();
                                        let tip = sched_live_tip.clone();
                                        let ts = st.and_then(|st| st.scheduled_live_ts).or_else(|| {
                                            vid.as_deref()
                                                .and_then(crate::api::streams::upcoming_slate)
                                                .and_then(|s| s.start_time)
                                        });
                                        let base = format_wait_badge(ts, false);
                                        let label = if sched_live_count > 1 {
                                            format!("{base} (+{})", sched_live_count - 1)
                                        } else {
                                            base
                                        };
                                        d.child(
                                            div()
                                                .id(SharedString::from(format!("mc-sl-{}", s.channel_id)))
                                                .flex()
                                                .flex_none()
                                                .items_center()
                                                .gap_1()
                                                .px_2()
                                                .py_0p5()
                                                .rounded_full()
                                                .bg(rose.opacity(0.16))
                                                .hover(move |st| st.bg(rose.opacity(0.28)))
                                                .text_xs()
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(rose)
                                                .tooltip(move |window, cx| Tooltip::new(tip.clone()).max_w(px(360.)).build(window, cx))
                                                .when_some(vid, |b, vid| {
                                                    b.on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                                        .on_click(move |_, window, cx| {
                                                            cx.stop_propagation();
                                                            navigate(Route::Watch { id: vid.clone(), playlist: None, start: None }, window, cx);
                                                        })
                                                })
                                                .child(icon("radio").size_3().text_color(rose))
                                                .child(label),
                                        )
                                    })
                                    .when(show_upcoming, |d| {
                                        let purple: Hsla = rgb(0xa855f7).into();
                                        let vid = upcoming_vid.clone();
                                        let tip = upcoming_tip.clone();
                                        let ts = st.and_then(|st| st.upcoming_ts).or_else(|| {
                                            vid.as_deref()
                                                .and_then(crate::api::streams::upcoming_slate)
                                                .and_then(|s| s.start_time)
                                        });
                                        let base = format_wait_badge(ts, true);
                                        let label = if upcoming_count > 1 {
                                            format!("{base} (+{})", upcoming_count - 1)
                                        } else {
                                            base
                                        };
                                        d.child(
                                            div()
                                                .id(SharedString::from(format!("mc-up-{}", s.channel_id)))
                                                .flex()
                                                .flex_none()
                                                .items_center()
                                                .gap_1()
                                                .px_2()
                                                .py_0p5()
                                                .rounded_full()
                                                .bg(purple.opacity(0.16))
                                                .hover(move |st| st.bg(purple.opacity(0.28)))
                                                .text_xs()
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(purple)
                                                .tooltip(move |window, cx| Tooltip::new(tip.clone()).max_w(px(360.)).build(window, cx))
                                                .when_some(vid, |b, vid| {
                                                    b.on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                                        .on_click(move |_, window, cx| {
                                                            cx.stop_propagation();
                                                            navigate(Route::Watch { id: vid.clone(), playlist: None, start: None }, window, cx);
                                                        })
                                                })
                                                .child(icon("clock").size_3().text_color(purple))
                                                .child(label),
                                        )
                                    })
                                    .when(show_dead, |d| {
                                        let red: Hsla = rgb(0xef4444).into();
                                        d.child(
                                            div()
                                                .flex()
                                                .flex_none()
                                                .items_center()
                                                .gap_1()
                                                .px_2()
                                                .py_0p5()
                                                .rounded_full()
                                                .bg(red.opacity(0.16))
                                                .text_xs()
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(red)
                                                .child(icon("ban").size_3().text_color(red))
                                                .child(t("Deleted")),
                                        )
                                    })
                                    .when(show_new, |d| {
                                        let label = if new_count == 1 {
                                            t("New video").to_string()
                                        } else {
                                            tf!("{0} new videos", new_count)
                                        };
                                        d.child(
                                            div()
                                                .flex()
                                                .flex_none()
                                                .items_center()
                                                .gap_1p5()
                                                .px_2()
                                                .py_0p5()
                                                .rounded_full()
                                                .bg(p.link.opacity(0.15))
                                                .text_xs()
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(p.link)
                                                .child(div().size(px(6.)).rounded_full().bg(p.link))
                                                .child(label),
                                        )
                                    }),
                            )
                            .when_some(last_label, |d, (lbl, col)| {
                                d.child(
                                    div()
                                        .text_xs()
                                        .text_color(col)
                                        .child(lbl),
                                )
                            }),
                    )
                    .when_some(in_profile.zip(pid), |d, (inp, pid)| {
                        let cid3 = s.channel_id.clone();
                        d.child(
                            pill(SharedString::from(format!("mpt-{}", s.channel_id)), Some(if inp { "square-check" } else { "square" }), "In profile", cx).on_click(move |_, _, cx| {
                                store::set_profile_channel(pid, &cid3, !inp);
                                cx.refresh_windows();
                            }),
                        )
                    })
                    .child(
                        icon_button(SharedString::from(format!("mpm-{}", s.channel_id)), "ellipsis-vertical", cx).on_click(move |ev, window, cx| {
                            let mut items = Vec::new();
                            if let Some(vid) = live_vid.clone() {
                                items.push(MenuItem::new("radio", t("Watch live stream"), move |window, cx| {
                                    navigate(Route::Watch { id: vid.clone(), playlist: None, start: None }, window, cx);
                                }));
                            }
                            if let Some(vid) = premiering_vid.clone() {
                                items.push(MenuItem::new("radio", t("Watch premiere"), move |window, cx| {
                                    navigate(Route::Watch { id: vid.clone(), playlist: None, start: None }, window, cx);
                                }));
                            }
                            if let Some(vid) = sched_live_vid.clone() {
                                items.push(MenuItem::new("radio", t("Scheduled live"), move |window, cx| {
                                    navigate(Route::Watch { id: vid.clone(), playlist: None, start: None }, window, cx);
                                }));
                            }
                            if let Some(vid) = upcoming_vid.clone() {
                                items.push(MenuItem::new("clock", t("Open upcoming premiere"), move |window, cx| {
                                    navigate(Route::Watch { id: vid.clone(), playlist: None, start: None }, window, cx);
                                }));
                            }
                            for pr in store::profiles() {
                                let member = pr.channels.contains(&cid2);
                                let c = cid2.clone();
                                items.push(MenuItem::new(if member { "square-check" } else { "square" }, tf!("Profile: {0}", pr.name), move |_, cx| {
                                    store::set_profile_channel(pr.id, &c, !member);
                                    cx.refresh_windows();
                                }));
                            }
                            let c = cid2.clone();
                            let n = name.clone();
                            items.push(MenuItem::new("user-minus", t("Unsubscribe"), move |_, cx| {
                                store::unsubscribe(&c);
                                crate::feed::forget_dead_channel(&c);
                                crate::ui::cards::sync_subscription(c.clone(), false, cx);
                                toast(cx, tf!("Unsubscribed from {0}", n));
                                cx.refresh_windows();
                            }));
                            open_menu(ev.position(), items, window, cx);
                        }),
                    ),
            );
        }
        let (scan_done, scan_total) = (
            self.scan_progress.0.load(Ordering::SeqCst),
            self.scan_progress.1.load(Ordering::SeqCst),
        );
        let scan_label = if self.scanning_activity {
            if scan_total > 0 {
                tf!("Checking {0}/{1}…", scan_done, scan_total)
            } else {
                t("Checking…").to_string()
            }
        } else {
            t("Check activity").to_string()
        };
        let inactive_bar = (self.status_filter == ChannelStatusFilter::Inactive).then(|| {
            let mut row = div().flex().items_center().gap_2().flex_wrap();
            for &(days, label) in INACTIVE_THRESHOLDS {
                row = row.child(
                    chip(SharedString::from(format!("inact-{days}")), t(label), self.inactive_days == days, cx)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.inactive_days = days;
                            cx.notify();
                        })),
                );
            }
            if unchecked_total > 0 && !self.scanning_activity {
                row = row.child(
                    div()
                        .ml_2()
                        .text_xs()
                        .text_color(p.text2)
                        .child(tf!("{0} channels not checked yet", unchecked_total)),
                );
            }
            row
        });
        let dead_bar = (self.status_filter == ChannelStatusFilter::Dead).then(|| {
            let mut row = div().flex().items_center().gap_3().flex_wrap();
            if dead_total > 0 {
                let ids = dead_ids.clone();
                let count = dead_total;
                let red: Hsla = rgb(0xef4444).into();
                row = row.child(
                    div()
                        .id("chans-unsub-dead")
                        .flex()
                        .items_center()
                        .gap_1p5()
                        .px_3()
                        .py_1p5()
                        .rounded_full()
                        .bg(red.opacity(0.16))
                        .border_1()
                        .border_color(red.opacity(0.4))
                        .text_sm()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(red)
                        .cursor_pointer()
                        .hover(move |s| s.bg(red.opacity(0.24)))
                        .child(icon("trash-2").size_4().text_color(red))
                        .child(tf!("Unsubscribe all deleted ({0})", count))
                        .on_click(move |_, window, cx| {
                            let ids = ids.clone();
                            confirm(
                                &t("Unsubscribe deleted channels?"),
                                &tf!("Remove {0} deleted or terminated channels from your subscriptions?", count),
                                &t("Unsubscribe"),
                                window,
                                cx,
                                move |_, cx| {
                                    for cid in &ids {
                                        store::unsubscribe(cid);
                                        crate::feed::forget_dead_channel(cid);
                                        crate::ui::cards::sync_subscription(cid.clone(), false, cx);
                                    }
                                    toast(cx, tf!("Unsubscribed from {0} deleted channels", ids.len()));
                                    cx.refresh_windows();
                                },
                            );
                        }),
                );
            }
            if unchecked_total > 0 && !self.scanning_activity {
                row = row.child(
                    div()
                        .text_xs()
                        .text_color(p.text2)
                        .child(tf!("{0} channels not checked yet", unchecked_total)),
                );
            }
            row
        });
        page_scroll("chans-scroll", &self.scroll).child(
            div().flex().justify_center().px_6().pt_6().pb_24().child(
                div()
                    .flex()
                    .flex_col()
                    .gap_4()
                    .w_full()
                    .max_w(px(900.))
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .justify_between()
                            .gap_3()
                            .child(section_title(tf!("Subscriptions ({0})", all_subs.len()), cx))
                            .child(
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        div()
                                            .id("chans-scan-act")
                                            .flex()
                                            .items_center()
                                            .gap_1p5()
                                            .px_3()
                                            .py_1p5()
                                            .rounded_full()
                                            .bg(p.chip)
                                            .text_sm()
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(p.text)
                                            .when(!self.scanning_activity, |d| d.cursor_pointer().hover(move |s| s.bg(p.hover)))
                                            .child(icon(if self.scanning_activity { "loader-circle" } else { "clock" }).size_4().text_color(p.text))
                                            .child(scan_label)
                                            .when(!self.scanning_activity, |d| {
                                                d.on_click(cx.listener(|t, _, _, cx| t.scan_activity(cx)))
                                            }),
                                    )
                                    .child(
                                        pill(
                                            "chans-refresh",
                                            Some("refresh-cw"),
                                            if self.refreshing { "Refreshing…" } else { "Refresh" },
                                            cx,
                                        )
                                        .when(!self.refreshing, |d| d.on_click(cx.listener(|t, _, _, cx| t.refresh_statuses(true, cx)))),
                                    )
                                    .child(div().w(px(240.)).px_3().py_1().rounded_full().border_1().border_color(p.border).child(Input::new(&self.filter).appearance(false).cleanable(true))),
                            ),
                    )
                    .child(pbar)
                    .children(inactive_bar)
                    .children(dead_bar)
                    .child(list),
            ),
        )
        .into_any_element()
    }
}
