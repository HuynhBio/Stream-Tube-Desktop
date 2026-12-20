use crate::api::types::VideoItem;
use crate::i18n::{t, tf};
use crate::offline::{OfflineLibrary, OfflineStatus, StorageStats};
use crate::player::controller::player;
use crate::store;
use crate::ui::app::{Route, navigate};
use crate::ui::widgets::*;
use crate::ui::*;
use gpui_kit::component::tooltip::Tooltip;

pub struct OfflinePage {
    scroll: ScrollHandle,
    unit_percent: bool,
    chart_pie: bool,
}

impl OfflinePage {
    pub fn new(_window: &mut Window, _cx: &mut Context<Self>) -> Self {
        Self {
            scroll: ScrollHandle::new(),
            unit_percent: false,
            chart_pie: false,
        }
    }

    fn render_storage_card(&self, stats: StorageStats, dir_str: &str, quality_label: &str, cx: &mut Context<Self>) -> AnyElement {
        let p = pal(cx);
        let total = stats.disk_total_bytes;
        let fmt_val = |bytes: u64| -> String {
            if self.unit_percent {
                crate::offline::format_pct(bytes, total)
            } else {
                crate::offline::format_gb(bytes)
            }
        };

        let off_color: Hsla = rgb(0x16a34a).into();
        let other_color: Hsla = rgb(0x64748b).into();
        let free_color: Hsla = if p.dark { hsla(0., 0., 1., 0.14) } else { hsla(0., 0., 0., 0.12) };

        let (off_frac, other_frac) = if total > 0 {
            let raw_off = (stats.offline_bytes as f64 / total as f64).clamp(0.0, 1.0) as f32;
            let raw_other = (stats.disk_other_used_bytes as f64 / total as f64).clamp(0.0, 1.0) as f32;
            let vis_off = if stats.offline_bytes > 0 { raw_off.max(0.015) } else { 0.0 };
            let vis_other = raw_other.min((1.0 - vis_off).max(0.0));
            (vis_off, vis_other)
        } else {
            (0.0, 0.0)
        };

        let seg_btn = |id: &'static str, label: String, active: bool| {
            div()
                .id(id)
                .px_2p5()
                .py_1()
                .rounded_md()
                .cursor_pointer()
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .when(active, |d| d.bg(p.accent).text_color(white()))
                .when(!active, |d| d.text_color(p.text2).hover(move |s| s.bg(p.hover).text_color(p.text)))
                .child(label)
        };

        let settings = store::settings_snapshot();
        let warn_pct = settings.offline_warn_percent;
        let lock_pct = settings.offline_lock_percent;
        let locked = stats.is_disk_locked(lock_pct);
        let nearly_full = !locked && stats.is_disk_nearly_full(warn_pct);
        let warn_color: Hsla = rgb(0xef4444).into();
        let lock_color: Hsla = rgb(0xd97706).into();

        let stat_tile = |dot: Option<Hsla>, label: &str, value: String, danger: bool| {
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w(px(140.))
                .gap_1()
                .p_3()
                .rounded_lg()
                .bg(p.bg)
                .when(danger, |d| d.border_1().border_color(warn_color.opacity(0.5)))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1p5()
                        .text_xs()
                        .text_color(if danger { warn_color } else { p.text2 })
                        .when_some(dot, |d, c| d.child(div().size_2p5().rounded_full().bg(c)))
                        .child(t(label).to_string()),
                )
                .child(
                    div()
                        .text_base()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(if danger { warn_color } else { p.text })
                        .child(value),
                )
        };

        let tiles = div()
            .flex()
            .flex_wrap()
            .gap_2p5()
            .child(stat_tile(Some(off_color), "Offline videos", fmt_val(stats.offline_bytes), false))
            .child(stat_tile(Some(other_color), "Other files", fmt_val(stats.disk_other_used_bytes), false))
            .child(stat_tile(Some(free_color), "Free space", fmt_val(stats.disk_free_bytes), locked || nearly_full))
            .child(stat_tile(None, "Disk capacity", fmt_val(stats.disk_total_bytes), false));

        let visual: AnyElement = if self.chart_pie {
            let center_text = fmt_val(stats.offline_bytes);
            let center_sub = t("Offline").to_string();
            let hole_bg = p.surface;
            div()
                .flex()
                .items_center()
                .gap_5()
                .child(
                    div()
                        .relative()
                        .flex_none()
                        .size(px(124.))
                        .child(render_pie_chart(off_frac, other_frac, off_color, other_color, free_color, hole_bg))
                        .child(
                            div()
                                .absolute()
                                .inset_0()
                                .flex()
                                .flex_col()
                                .items_center()
                                .justify_center()
                                .child(div().text_xs().font_weight(FontWeight::BOLD).text_color(p.text).child(center_text))
                                .child(div().text_size(px(10.)).text_color(p.text2).child(center_sub)),
                        ),
                )
                .child(div().flex_1().min_w_0().child(tiles))
                .into_any_element()
        } else {
            div()
                .flex()
                .flex_col()
                .gap_3()
                .child(
                    div()
                        .flex()
                        .w_full()
                        .h(px(14.))
                        .rounded_full()
                        .overflow_hidden()
                        .bg(free_color)
                        .when(off_frac > 0.0, |d| d.child(div().h_full().w(relative(off_frac)).min_w(px(5.)).bg(off_color)))
                        .when(other_frac > 0.0, |d| d.child(div().h_full().w(relative(other_frac)).bg(other_color))),
                )
                .child(tiles)
                .into_any_element()
        };

        div()
            .flex()
            .flex_col()
            .gap_3()
            .p_4()
            .rounded_xl()
            .bg(p.surface)
            .border_1()
            .border_color(p.border)
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .flex_wrap()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .gap_0p5()
                            .min_w_0()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .text_sm()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(p.text)
                                    .child(icon("database").size_4().text_color(p.accent))
                                    .child(t("Storage management")),
                            )
                            .child(
                                selectable_text("off-dir-info", format!("{dir_str} · {quality_label}"))
                                    .text_xs()
                                    .text_color(p.text2)
                                    .truncate(),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_0p5()
                                    .p_0p5()
                                    .rounded_lg()
                                    .bg(p.bg)
                                    .border_1()
                                    .border_color(p.border)
                                    .child(seg_btn("off-unit-gb", "GB".into(), !self.unit_percent).on_click(cx.listener(|this, _, _, cx| {
                                        this.unit_percent = false;
                                        cx.notify();
                                    })))
                                    .child(seg_btn("off-unit-pct", "%".into(), self.unit_percent).on_click(cx.listener(|this, _, _, cx| {
                                        this.unit_percent = true;
                                        cx.notify();
                                    }))),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_0p5()
                                    .p_0p5()
                                    .rounded_lg()
                                    .bg(p.bg)
                                    .border_1()
                                    .border_color(p.border)
                                    .child(seg_btn("off-chart-bar", t("Bar chart").into(), !self.chart_pie).on_click(cx.listener(|this, _, _, cx| {
                                        this.chart_pie = false;
                                        cx.notify();
                                    })))
                                    .child(seg_btn("off-chart-pie", t("Pie chart").into(), self.chart_pie).on_click(cx.listener(|this, _, _, cx| {
                                        this.chart_pie = true;
                                        cx.notify();
                                    }))),
                            ),
                    ),
            )
            .when(locked, |d| {
                d.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .px_3()
                        .py_2()
                        .rounded_lg()
                        .bg(lock_color.opacity(0.16))
                        .border_1()
                        .border_color(lock_color.opacity(0.5))
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(lock_color)
                        .child(icon("lock").size_4().text_color(lock_color))
                        .child(tf!(
                            "Offline saving is locked: drive reached {0}% ({1} free)",
                            format!("{:.1}", stats.used_percent()),
                            crate::offline::format_gb(stats.disk_free_bytes)
                        )),
                )
            })
            .when(nearly_full, |d| {
                d.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .px_3()
                        .py_2()
                        .rounded_lg()
                        .bg(warn_color.opacity(0.14))
                        .border_1()
                        .border_color(warn_color.opacity(0.45))
                        .text_xs()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(warn_color)
                        .child(icon("circle-alert").size_4().text_color(warn_color))
                        .child(tf!(
                            "Storage drive is nearly full ({0}% used, {1} free)",
                            format!("{:.1}", stats.used_percent()),
                            crate::offline::format_gb(stats.disk_free_bytes)
                        )),
                )
            })
            .child(visual)
            .into_any_element()
    }
}

fn render_pie_chart(
    off_frac: f32,
    other_frac: f32,
    off_color: Hsla,
    other_color: Hsla,
    free_color: Hsla,
    hole_bg: Hsla,
) -> AnyElement {
    canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            let w = f32::from(bounds.size.width);
            let h = f32::from(bounds.size.height);
            let r_out = w.min(h) * 0.5 - 2.0;
            if r_out <= 4.0 {
                return;
            }
            let cx_pt = f32::from(bounds.origin.x) + w * 0.5;
            let cy_pt = f32::from(bounds.origin.y) + h * 0.5;
            let tau = std::f32::consts::TAU;

            let paint_slice = |window: &mut Window, start: f32, sweep: f32, color: Hsla| {
                if sweep <= 0.001 {
                    return;
                }
                let steps = ((sweep / 0.06).ceil() as usize).clamp(3, 120);
                let mut pb = PathBuilder::fill();
                pb.move_to(point(px(cx_pt), px(cy_pt)));
                for s in 0..=steps {
                    let a = start + sweep * (s as f32 / steps as f32);
                    pb.line_to(point(px(cx_pt + r_out * a.cos()), px(cy_pt + r_out * a.sin())));
                }
                pb.close();
                if let Ok(path) = pb.build() {
                    window.paint_path(path, color);
                }
            };

            let start0 = -std::f32::consts::FRAC_PI_2;
            let off_sweep = (off_frac.clamp(0.0, 1.0)) * tau;
            let other_sweep = (other_frac.clamp(0.0, (1.0 - off_frac).max(0.0))) * tau;
            let free_sweep = (tau - off_sweep - other_sweep).max(0.0);

            paint_slice(window, start0, off_sweep, off_color);
            paint_slice(window, start0 + off_sweep, other_sweep, other_color);
            paint_slice(window, start0 + off_sweep + other_sweep, free_sweep, free_color);

            // Inner cutout for a clean donut look
            let r_in = r_out * 0.64;
            let steps = 72usize;
            let mut hole = PathBuilder::fill();
            for s in 0..=steps {
                let a = tau * (s as f32 / steps as f32);
                let pt = point(px(cx_pt + r_in * a.cos()), px(cy_pt + r_in * a.sin()));
                if s == 0 {
                    hole.move_to(pt);
                } else {
                    hole.line_to(pt);
                }
            }
            hole.close();
            if let Ok(path) = hole.build() {
                window.paint_path(path, hole_bg);
            }
        },
    )
    .size_full()
    .into_any_element()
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
        let stats = crate::offline::storage_stats(cx);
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
        let quality_label = t(crate::offline::quality_label(&settings.offline_quality));
        let storage_card = self.render_storage_card(stats, &dir_str, quality_label, cx);
        page_scroll("off-scroll", &self.scroll).child(
            div().flex().justify_center().px_6().pt_6().pb_24().child(
                div()
                    .w_full()
                    .max_w(px(900.))
                    .flex()
                    .flex_col()
                    .gap_4()
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .justify_between()
                            .gap_3()
                            .child(section_title(t("Offline videos"), cx).text_3xl())
                            .child(
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .items_center()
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
                    .child(storage_card)
                    .child(list),
            ),
        )
    }
}
