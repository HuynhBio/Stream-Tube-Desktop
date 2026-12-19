use crate::api::types::VideoItem;
use crate::i18n::{t, tf};
use crate::offline::{OfflineLibrary, OfflineStatus};
use crate::player::controller::player;
use crate::store;
use crate::ui::app::{Route, navigate};
use crate::ui::widgets::*;
use crate::ui::*;
use gpui_kit::component::tooltip::Tooltip;

pub struct OfflinePage {
    scroll: ScrollHandle,
}

impl OfflinePage {
    pub fn new(_window: &mut Window, _cx: &mut Context<Self>) -> Self {
        Self { scroll: ScrollHandle::new() }
    }
}

pub(crate) fn watch_offline(video: VideoItem, path: String, window: &mut Window, cx: &mut App) {
    let id = video.id.clone();
    player(cx).update(cx, |p, cx| {
        p.reset_queue();
        p.play_offline(video, path, false, None, cx);
    });
    navigate(Route::Watch { id, playlist: None, start: None }, window, cx);
}

pub(crate) fn play_online(video: VideoItem, window: &mut Window, cx: &mut App) {
    let id = video.id.clone();
    player(cx).update(cx, |p, cx| {
        p.reset_queue();
        p.play(video, None, cx);
    });
    navigate(Route::Watch { id, playlist: None, start: None }, window, cx);
}

fn watch_all_offline(items: Vec<(VideoItem, String)>, window: &mut Window, cx: &mut App) {
    let Some((first_video, first_path)) = items.first().cloned() else {
        return;
    };
    let queue: Vec<VideoItem> = items.into_iter().map(|(v, _)| v).collect();
    let id = first_video.id.clone();
    player(cx).update(cx, |p, cx| {
        p.replace_queue(queue, Some(0));
        p.play_offline(first_video, first_path, false, None, cx);
    });
    navigate(Route::Watch { id, playlist: None, start: None }, window, cx);
}

impl Render for OfflinePage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = pal(cx);
        let settings = store::settings_snapshot();
        let items = cx
            .try_global::<OfflineLibrary>()
            .map(|l| l.items.lock().clone())
            .unwrap_or_default();
        let ready = crate::offline::ready_videos(cx);
        let total_size = crate::offline::total_bytes(cx);
        let dir = crate::offline::offline_dir();
        let dir_str = dir.to_string_lossy().into_owned();
        let radius = rems(0.5 * thumbnail_corner_scale());

        let mut list = div().flex().flex_col().gap_3();
        if !settings.offline_enabled && items.is_empty() {
            list = list.child(empty_state(
                "database",
                "Offline viewing is turned off in Settings",
                "",
                cx,
            ));
        } else if items.is_empty() {
            list = list.child(empty_state("database", "No offline videos yet", "", cx));
        } else {
            for item in items.iter().rev() {
                let id = item.id;
                let vid = item.video.id.clone();
                let running = matches!(item.status, OfflineStatus::Queued | OfflineStatus::Downloading);
                let (status, color): (String, Hsla) = match &item.status {
                    OfflineStatus::Queued => (t("Queued").into(), p.text2),
                    OfflineStatus::Downloading => (
                        if item.detail.is_empty() {
                            t("Saving for offline…").into()
                        } else {
                            item.detail.clone()
                        },
                        p.text2,
                    ),
                    OfflineStatus::Ready(path) => {
                        if std::path::Path::new(path).is_file() {
                            let size_label = crate::offline::format_bytes(item.size_bytes);
                            (format!("{} · {}", t("Saved for offline"), size_label), rgb(0x2ba640).into())
                        } else {
                            (t("File not found (moved or deleted)").into(), rgb(0xff4e45).into())
                        }
                    }
                    OfflineStatus::Failed(e) => (tf!("Failed: {0}", e), rgb(0xff4e45).into()),
                    OfflineStatus::Cancelled => (t("Cancelled").into(), p.text3),
                };
                let ready_path = match &item.status {
                    OfflineStatus::Ready(path) if std::path::Path::new(path).is_file() => Some(path.clone()),
                    _ => None,
                };
                let thumb_video = item.video.clone();
                let thumb_path = ready_path.clone();
                let thumb_el: AnyElement = if let Some(local) = item
                    .local_thumb
                    .as_ref()
                    .filter(|p| std::path::Path::new(p).is_file())
                {
                    img(std::path::PathBuf::from(local))
                        .size_full()
                        .aspect_ratio(16. / 9.)
                        .rounded(radius)
                        .object_fit(ObjectFit::Cover)
                        .into_any_element()
                } else {
                    img(SharedString::from(item.video.thumbnail.clone()))
                        .size_full()
                        .aspect_ratio(16. / 9.)
                        .rounded(radius)
                        .object_fit(ObjectFit::Cover)
                        .into_any_element()
                };
                let q_label = t(crate::offline::quality_label(&item.quality));
                let meta = if item.video.channel_name.is_empty() {
                    q_label.to_string()
                } else {
                    format!("{} · {}", item.video.channel_name, q_label)
                };
                list = list.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_4()
                        .p_3()
                        .rounded_xl()
                        .bg(p.surface)
                        .child(
                            div()
                                .id(SharedString::from(format!("offt-{id}")))
                                .flex_none()
                                .w(px(160.))
                                .h(px(90.))
                                .overflow_hidden()
                                .cursor_pointer()
                                .on_click(move |_, window, cx| {
                                    if let Some(path) = thumb_path.clone() {
                                        watch_offline(thumb_video.clone(), path, window, cx);
                                    } else {
                                        navigate(Route::Watch { id: vid.clone(), playlist: None, start: None }, window, cx);
                                    }
                                })
                                .child(thumb_el),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .flex_1()
                                .min_w_0()
                                .gap_2()
                                .child(
                                    selectable_text(SharedString::from(format!("off-title-{id}")), item.video.title.clone())
                                        .text_base()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(p.text)
                                        .truncate(),
                                )
                                .child(
                                    selectable_text(SharedString::from(format!("off-meta-{id}")), meta)
                                        .text_xs()
                                        .text_color(p.text2)
                                        .truncate(),
                                )
                                .when(running, |d| {
                                    d.child(
                                        div()
                                            .w_full()
                                            .h(px(4.))
                                            .rounded_full()
                                            .bg(p.hover)
                                            .child(div().h_full().rounded_full().w(relative(item.progress.clamp(0.0, 1.0))).bg(p.accent)),
                                    )
                                })
                                .child(
                                    selectable_text(SharedString::from(format!("off-status-{id}")), status)
                                        .text_xs()
                                        .text_color(color)
                                        .truncate(),
                                ),
                        )
                        .when(running, |d| {
                            d.child(
                                pill(SharedString::from(format!("offc-{id}")), Some("x"), "Cancel", cx)
                                    .on_click(move |_, _, cx| crate::offline::cancel(id, cx)),
                            )
                        })
                        .when_some(ready_path, |d, path| {
                            let p2 = path.clone();
                            let v_off = item.video.clone();
                            let v_on = item.video.clone();
                            let net_offline = crate::offline::is_network_offline();
                            d.child(
                                pill(SharedString::from(format!("offw-{id}")), Some("play"), "Watch offline", cx)
                                    .on_click(move |_, window, cx| watch_offline(v_off.clone(), path.clone(), window, cx)),
                            )
                            .when(!net_offline, |d| {
                                d.child(
                                    pill(SharedString::from(format!("offo-{id}")), Some("globe"), "Play online", cx)
                                        .on_click(move |_, window, cx| play_online(v_on.clone(), window, cx)),
                                )
                            })
                            .child(
                                icon_button(SharedString::from(format!("offf-{id}")), "folder-open", cx)
                                    .tooltip(|window, cx| Tooltip::new(t("Open folder")).build(window, cx))
                                    .on_click(move |_, _, cx| crate::ui::app::reveal_in_folder(&p2, cx)),
                            )
                            .child(
                                icon_button(SharedString::from(format!("offd-{id}")), "trash-2", cx)
                                    .tooltip(|window, cx| Tooltip::new(t("Delete")).build(window, cx))
                                    .on_click(move |_, _, cx| crate::offline::delete(id, cx)),
                            )
                        })
                        .when(!running && !matches!(item.status, OfflineStatus::Ready(ref path) if std::path::Path::new(path).is_file()), |d| {
                            d.child(
                                icon_button(SharedString::from(format!("offr-{id}")), "x", cx)
                                    .on_click(move |_, _, cx| crate::offline::remove(id, cx)),
                            )
                        }),
                );
            }
        }

        let dir_open = dir_str.clone();
        let summary = format!(
            "{} · {} · {}",
            dir_str,
            t(crate::offline::quality_label(&settings.offline_quality)),
            crate::offline::format_bytes(total_size),
        );
        page_scroll("off-scroll", &self.scroll).child(
            div().flex().justify_center().px_6().pt_6().pb_24().child(
                div()
                    .w(px(900.))
                    .flex()
                    .flex_col()
                    .gap_4()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(section_title(t("Offline videos"), cx).text_3xl())
                            .child(
                                div()
                                    .flex()
                                    .gap_2()
                                    .when(ready.len() >= 2, |d| {
                                        let all = ready.clone();
                                        d.child(
                                            pill("off-play-all", Some("list-video"), "Play all offline", cx)
                                                .on_click(move |_, window, cx| watch_all_offline(all.clone(), window, cx)),
                                        )
                                    })
                                    .when(!items.is_empty(), |d| {
                                        d.child(
                                            pill("off-clear", Some("trash-2"), "Clear all", cx)
                                                .on_click(|_, _, cx| crate::offline::clear_all(cx)),
                                        )
                                    })
                                    .child(pill("off-folder", Some("folder-open"), "Open folder", cx).on_click(move |_, _, _| {
                                        let _ = std::fs::create_dir_all(&dir_open);
                                        let _ = open::that(&dir_open);
                                    }))
                                    .child(
                                        icon_button("off-settings", "settings", cx)
                                            .tooltip(|window, cx| Tooltip::new(t("Settings")).build(window, cx))
                                            .on_click(|_, window, cx| navigate(Route::Settings, window, cx)),
                                    ),
                            ),
                    )
                    .child(selectable_text("off-dir-info", summary).text_sm().text_color(p.text2))
                    .child(list),
            ),
        )
    }
}
