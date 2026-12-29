//! Live task facts. Keep all four sections in the same window.
use super::*;
use diagnostics::status_line;
use std::time::Instant;

mod diagnostics;

const CAPTION: u32 = 0x526584;
const ACCENT: u32 = 0x3159ce;

fn section(icon_name: &'static str, title: &'static str, height: f32, extra: Div) -> Div {
    col()
        .flex_1()
        .min_w_0()
        .h(px(height))
        .px(px(15.))
        .py(px(11.))
        .gap(px(6.))
        .rounded(px(12.))
        .border_1()
        .border_color(rgba(0x718ab72b))
        .bg(glass::tint(150., 0xffffffed, 0xf6faffb8))
        .shadow(vec![elevation(0x314a8610, 2., 6., -2.)])
        .child(
            row()
                .h(px(22.))
                .min_w_0()
                .flex_shrink_0()
                .gap(px(7.))
                .child(icon(
                    icon_name,
                    16.,
                    if icon_name == "alert" { RED } else { ACCENT },
                ))
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(INK))
                        .child(title),
                )
                .child(extra.flex_1().min_w_0()),
        )
}

fn text_value(id: &'static str, value: String) -> Stateful<Div> {
    if matches!(id, "任务名称" | "GID" | "BTIH" | "eD2k 哈希") {
        // The measured label keeps both ends visible and cannot displace
        // its copy action, even for an unbroken legacy identifier.
        return filename::label(id, &value)
            .flex_1()
            .text_color(rgb(INK))
            .when(id == "任务名称", |d| d.font_weight(FontWeight::MEDIUM));
    }
    div()
        .id(id)
        .flex_1()
        .min_w_0()
        .truncate()
        .text_color(rgb(0x243b59))
        .child(value.clone())
        .tooltip(move |w, cx| filename::tip(&value, w, cx))
}

fn line(label: &'static str, value: String, copy: Option<String>, cx: &Context<Desktop>) -> Div {
    row()
        .gap(px(6.))
        .h(px(20.))
        .flex_shrink_0()
        .w_full()
        .text_size(px(12.))
        .min_w_0()
        .child(
            div()
                .w(px(60.))
                .flex_shrink_0()
                .text_color(rgb(CAPTION))
                .child(label),
        )
        .child(text_value(label, value))
        .when_some(copy, |d, value| {
            d.child(
                row()
                    .id(SharedString::from(format!("detail-copy-{label}")))
                    .size(px(22.))
                    .flex_shrink_0()
                    .justify_center()
                    .rounded(px(6.))
                    .cursor_pointer()
                    .hover(|d| d.bg(rgb(0xe4edff)))
                    .child(icon("copy", 14., 0x566e97))
                    .tooltip(move |w, cx| Tooltip::new(format!("复制{label}")).build(w, cx))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(value.clone()));
                        this.message(format!("已复制{label}"), false, cx);
                    })),
            )
        })
}

fn connection_limit(task: &Task, cx: &Context<Desktop>) -> Div {
    let gid = SharedString::from(task.gid.clone());
    let current = task.http_limit;
    row()
        .justify_end()
        .gap(px(4.))
        .text_size(px(12.))
        .child(div().text_color(rgb(CAPTION)).child("连接上限"))
        .children(crate::engine::http::HTTP_LIMITS.into_iter().map(|limit| {
            let selected = current == limit;
            let gid = gid.clone();
            row()
                .id(("http-limit", limit.unwrap_or_default() as usize))
                .tab_index(0)
                .w(px(if limit.is_some() { 26. } else { 38. }))
                .h(px(22.))
                .flex_shrink_0()
                .justify_center()
                .rounded(px(6.))
                .bg(rgb(if selected { ACCENT } else { PALE }))
                .text_color(rgb(if selected { WHITE } else { ACCENT }))
                .font_weight(FontWeight::MEDIUM)
                .when(!selected, |d| {
                    d.cursor_pointer().hover(|d| d.bg(rgb(0xdce8ff)))
                })
                .focus(|d| d.border_1().border_color(rgb(INK)))
                .child(limit.map_or_else(|| "自动".to_owned(), |n| n.to_string()))
                .tooltip(move |w, cx| {
                    let name = |value: Option<u32>| {
                        value.map_or_else(|| "自动".to_owned(), |n| format!("{n} 路"))
                    };
                    let action = if selected {
                        format!("当前为{}", name(current))
                    } else {
                        format!("当前为{}，点击改为{}", name(current), name(limit))
                    };
                    Tooltip::new(format!(
                        "{action}。实际连接数受全局和站点限制，已开始的分段会继续下载。"
                    ))
                    .build(w, cx)
                })
                .on_click(cx.listener(move |this, _, _, cx| {
                    if !selected {
                        this.dispatch(
                            Command::SetHttpLimit {
                                gid: gid.to_string(),
                                limit,
                            },
                            cx,
                        );
                    }
                }))
        }))
}

fn protocol(task: &Task) -> &'static str {
    if task.gid.starts_with("bt-") || task.source.starts_with("magnet:") {
        "BitTorrent"
    } else if task.source.starts_with("ed2k:") {
        "eD2k"
    } else if crate::engine::http::is_dash(&task.source) {
        "DASH · MPD"
    } else if crate::engine::http::is_media(&task.source) {
        "HLS · M3U8"
    } else if task.source.starts_with("https:") {
        "HTTPS"
    } else if task.source.starts_with("http:") {
        "HTTP"
    } else {
        "—"
    }
}

fn identity(
    task: &Task,
    info: Option<&crate::engine::bt::detail::Info>,
) -> Option<(&'static str, String)> {
    if let Ok(link) = crate::ed2k::FileLink::parse(&task.source) {
        return Some((
            "eD2k 哈希",
            format!("{:032X}", u128::from_be_bytes(link.hash)),
        ));
    }
    if let Some(meta) = info {
        return Some(("BTIH", meta.hash.clone()));
    }
    crate::model::magnet_key(&task.source).map(|(hash, _)| ("BTIH", hash.as_string()))
}

fn action_link(id: &'static str, glyph: &'static str, name: &'static str) -> Stateful<Div> {
    let danger = glyph == "trash";
    let color = if danger { 0xb93048 } else { ACCENT };
    row()
        .id(id)
        .tab_index(0)
        .gap(px(5.))
        .rounded(px(8.))
        .h(px(30.))
        .px(px(8.))
        .text_size(px(13.))
        .text_color(rgb(color))
        .font_weight(FontWeight::MEDIUM)
        .cursor_pointer()
        .hover(move |d| d.bg(rgb(if danger { 0xffedf0 } else { PALE })))
        .focus(|d| d.bg(rgb(PALE)))
        .child(icon(glyph, 15., color))
        .child(name)
}

impl Desktop {
    pub(in crate::ui) fn show_detail(
        &mut self,
        task: &Task,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.details = Some(task.gid.clone());
        self.bt_reselect = None;
        self.detail_files = None;
        self.focus.focus(window);
        if task.gid.starts_with("bt-") {
            let task = task.clone();
            let root = self.profile.clone();
            let gid = task.gid.clone();
            cx.spawn(async move |this, cx| {
                let metadata = cx
                    .background_executor()
                    .spawn(async move { crate::engine::bt::detail::files(&root, &task).ok() })
                    .await;
                let _ = this.update(cx, |this, cx| {
                    if this.details.as_ref() == Some(&gid) {
                        this.detail_files = Some((gid, metadata));
                        cx.notify();
                    }
                });
            })
            .detach();
        }
        cx.notify();
    }

    pub(in crate::ui) fn info_view(&self, gid: &str, cx: &mut Context<Self>) -> AnyElement {
        let close = button("detail-close", "关闭", false)
            .on_click(cx.listener(|this, _, w, cx| this.dismiss(w, cx)));
        let Some(t) = self.store.tasks().iter().find(|t| t.gid == gid) else {
            return floating_panel(390.)
                .child(div().p(px(24.)).child("任务已移除"))
                .child(footer().child(close))
                .into_any_element();
        };
        if let Some(view) = self.reselect_view(t, cx) {
            return view;
        }
        let act = |action| {
            let gid = gid.to_owned();
            cx.listener(move |this, _: &ClickEvent, w, cx| this.row_action(&gid, action, w, cx))
        };
        let (label, action) = match t.status {
            Status::Paused => ("继续下载", RowAction::Resume),
            Status::Waiting | Status::Active | Status::Seeding => ("暂停", RowAction::Pause),
            Status::Error => ("重试", RowAction::Retry),
            Status::Removed => ("还原记录", RowAction::Restore),
            Status::Complete => ("打开目录", RowAction::Folder),
        };
        let dir = t.path.parent().unwrap_or(t.path.as_path());
        let path = dir.to_string_lossy().into_owned();
        let source = display_source(&t.source);
        let created = DateTime::from_timestamp(t.created, 0)
            .filter(|_| t.created > 0)
            .map(|s| {
                s.with_timezone(&Local)
                    .format("%Y-%m-%d  %H:%M:%S")
                    .to_string()
            })
            .unwrap_or_else(|| "—".into());
        let meta = self
            .detail_files
            .as_ref()
            .filter(|(id, _)| id == gid)
            .and_then(|(_, v)| v.as_ref());
        let overview = section("info", "概要", 180., div())
            .child(line("任务名称", t.name.clone(), Some(t.name.clone()), cx))
            .child(line("下载类型", protocol(t).into(), None, cx))
            .child(line("添加时间", created, None, cx))
            .child(line("GID", gid.to_owned(), Some(gid.to_owned()), cx))
            .child(line(
                "下载来源",
                source,
                (!t.source.is_empty()).then(|| crate::model::variant_origin(&t.source).to_owned()),
                cx,
            ));
        let metric = |label: &'static str, value: String, color: u32| {
            col()
                .min_w_0()
                .gap(px(1.))
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(rgb(CAPTION))
                        .child(label),
                )
                .child(
                    div()
                        .truncate()
                        .text_size(px(17.))
                        .line_height(px(23.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(color))
                        .child(value),
                )
        };
        let reading = self.rates.reading(gid);
        let eta = row()
            .justify_end()
            .gap(px(6.))
            .text_size(px(12.))
            .text_color(rgb(CAPTION))
            .child(icon("clock", 13., CAPTION))
            .child("剩余时间")
            .child(
                div()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(rgb(INK))
                    .child(
                        reading
                            .seconds
                            .filter(|_| t.status == Status::Active && t.done < t.total)
                            .map(format_eta)
                            .unwrap_or_else(|| "—".into()),
                    ),
            );
        let activity = section("speed", "活动", 180., eta)
            .child(
                row()
                    .justify_between()
                    .gap(px(12.))
                    .child(metric("下载速度", rate(reading.download), ACCENT))
                    .child(metric("上传速度", rate(reading.upload), INK))
                    .child(metric("连接数", t.connections.to_string(), INK)),
            )
            .child(
                row()
                    .flex_1()
                    .min_h_0()
                    .rounded(px(8.))
                    .justify_center()
                    .bg(glass::tint(180., 0xf2f6ff7a, 0xe5edff94))
                    .map(|d| {
                        if let Some(values) = self.rates.history(gid) {
                            d.child(speed_chart(values, false))
                        } else {
                            d.child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(rgb(CAPTION))
                                    .child("当前没有传输数据"),
                            )
                        }
                    }),
            );
        let location = row().gap(px(6.)).when(!path.is_empty(), |d| {
            d.child(
                div()
                    .min_w_0()
                    .flex_1()
                    .truncate()
                    .text_size(px(12.))
                    .text_color(rgb(CAPTION))
                    .child(display_directory(dir)),
            )
            .child(
                action_link("detail-folder", "folder", "打开目录")
                    .flex_shrink_0()
                    .on_click(act(RowAction::Folder)),
            )
        });
        let mut files = section("file", "文件", 194., location)
            .child(line(
                "保存目录",
                if path.is_empty() {
                    "—".into()
                } else {
                    path.clone()
                },
                (!path.is_empty()).then_some(path),
                cx,
            ))
            .child(line(
                "文件大小",
                if t.total == 0 && !t.status.is_finished() {
                    if t.status == Status::Active {
                        "获取中"
                    } else {
                        "未知"
                    }
                    .to_owned()
                } else {
                    format!("{}  ·  {} 字节", bytes(t.total), t.total)
                },
                None,
                cx,
            ))
            .when_some(identity(t, meta), |d, (label, value)| {
                d.child(line(label, value.clone(), Some(value), cx))
            });
        if let Some(meta) = meta {
            let count = meta.files.len();
            files =
                files.child(
                    col()
                        .id("detail-files")
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .gap(px(4.))
                        .children(meta.files.iter().take(300).enumerate().map(
                            |(i, (file, length))| {
                                row()
                                    .min_w_0()
                                    .w_full()
                                    .h(px(21.))
                                    .flex_shrink_0()
                                    .gap(px(6.))
                                    .text_size(px(12.))
                                    .child(icon("file", 14., GRAY))
                                    .child(filename::label(("file-name", i), file).flex_1())
                                    .child(
                                        div()
                                            .flex_shrink_0()
                                            .text_color(rgb(GRAY))
                                            .child(bytes(*length)),
                                    )
                            },
                        ))
                        .when(count > 300, |d| {
                            d.child(options::muted(format!("共 {count} 个文件，显示前 300 个")))
                        }),
                );
        } else {
            files = files.child(
                filename::label("detail-file-name", &t.name)
                    .w_full()
                    .text_size(px(12.))
                    .text_color(rgb(0x405879)),
            );
        }
        let detail = status_line(t, reading, Instant::now());
        let state = section(
            if t.status == Status::Error {
                "alert"
            } else {
                "detail"
            },
            "状态",
            194.,
            if self.store.live(gid) && crate::engine::http::can_set_http_limit(t) {
                connection_limit(t, cx)
            } else {
                div()
            },
        )
        .child(progress(t))
        .child(
            col()
                .id("detail-status")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .children(detail.lines().enumerate().map(|(index, text)| {
                    div()
                        .w_full()
                        .flex_shrink_0()
                        .line_height(px(19.))
                        .text_size(px(if index == 0 { 13. } else { 12. }))
                        .when(index == 0, |d| d.font_weight(FontWeight::MEDIUM))
                        .text_color(rgb(if index == 0 && t.status == Status::Error {
                            0xb93048
                        } else if index == 0 {
                            INK
                        } else {
                            CAPTION
                        }))
                        .child(text.to_owned())
                })),
        );
        let can_change = gid.starts_with("http-")
            && !crate::engine::http::is_media(&t.source)
            && self.store.live(gid)
            && matches!(t.status, Status::Paused | Status::Error);
        floating_panel(780.)
            .child(
                row()
                    .h(px(64.))
                    .px(px(22.))
                    .gap(px(8.))
                    .child(panel_title("info", "任务详情", BLUE).flex_1())
                    .when(t.status == Status::Complete, |d| {
                        d.child(
                            action_link("verify-hash", "check-circle", "校验文件")
                                .on_click(act(RowAction::Verify)),
                        )
                    })
                    .when(can_change, |d| {
                        d.child(
                            action_link("change-source", "link", "更换链接")
                                .on_click(act(RowAction::ChangeSource)),
                        )
                    })
                    .when(
                        gid.starts_with("bt-")
                            && self.store.live(gid)
                            && t.status != Status::Removed,
                        |d| {
                            d.child(
                                action_link("bt-select-files", "list", "选择文件").on_click(
                                    cx.listener(|this, _, w, cx| this.open_reselect(w, cx)),
                                ),
                            )
                        },
                    )
                    .when(!t.source.is_empty(), |d| {
                        d.child(
                            action_link("copy-source", "link", "复制链接")
                                .on_click(act(RowAction::Copy)),
                        )
                    })
                    .child(
                        row()
                            .id("detail-x")
                            .justify_center()
                            .size(px(30.))
                            .rounded(px(8.))
                            .cursor_pointer()
                            .hover(|d| d.bg(rgb(PALE)))
                            .child(icon("close", 17., GRAY))
                            .on_click(cx.listener(|this, _, w, cx| this.dismiss(w, cx))),
                    ),
            )
            .child(
                col()
                    .px(px(20.))
                    .gap(px(12.))
                    .child(row().gap(px(12.)).child(overview).child(activity))
                    .child(row().gap(px(12.)).child(files).child(state)),
            )
            .child(
                footer()
                    .h(px(64.))
                    .child(
                        action_link(
                            "detail-delete",
                            "trash",
                            if t.status == Status::Removed {
                                if cfg!(windows) {
                                    "永久删除"
                                } else {
                                    "仅删除记录"
                                }
                            } else {
                                "删除任务"
                            },
                        )
                        .on_click(act(RowAction::Delete)),
                    )
                    .child(div().flex_1())
                    .child(close)
                    .child(button("detail-action", label, true).on_click(act(action))),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::{display_source, identity, protocol, status_line};
    use crate::model::{
        BtDiagnostics, Ed2kDiagnostics, HttpDiagnostics, KadState, PeerPhase, Status, Task,
        TransferDiagnostics,
    };
    use std::time::{Duration, Instant};

    #[test]
    fn dash_is_distinct_from_hls_even_with_a_signed_variant() {
        let t = Task {
            source: format!(
                "https://example.org/movie.MPD?key=secret#pf-v1=1-{}",
                "a".repeat(64)
            ),
            ..Default::default()
        };
        assert!(protocol(&t).contains("DASH"));
        assert_eq!(display_source(&t.source), "https://example.org/movie.MPD");
        assert_eq!(
            crate::model::variant_origin(&t.source),
            "https://example.org/movie.MPD?key=secret"
        );
    }

    #[test]
    fn an_invalid_historical_btih_must_not_echo_embedded_query_parameters() {
        let t = Task {
            source: format!("magnet:?xt=urn:btih:{}%26token%3Dsecret", "a".repeat(40)),
            ..Default::default()
        };
        assert!(identity(&t, None).is_none());
        assert!(!display_source(&t.source).contains("secret"));
    }

    #[test]
    fn adaptive_target_and_handoffs_are_distinct_from_live_connections() {
        let t = Task {
            status: Status::Active,
            connections: 2,
            diagnostics: Some(TransferDiagnostics::Http(HttpDiagnostics {
                target: 4,
                limit: 16,
                stalls: 3,
                retries: 5,
                handoffs: 7,
                cooling: true,
            })),
            ..Default::default()
        };
        let text = status_line(&t, Default::default(), Instant::now());
        for field in [
            "并发目标 4",
            "上限 16",
            "接手 7",
            "超时 3",
            "重试 5",
            "冷却",
        ] {
            assert!(text.contains(field), "{text}");
        }
    }

    #[test]
    fn bt_metadata_reports_responses_separately_from_live_connections() {
        let t = Task {
            status: Status::Active,
            peers: Some(PeerPhase::Metadata {
                attempted: 19,
                answered: 4,
            }),
            diagnostics: Some(TransferDiagnostics::Bt(BtDiagnostics {
                attempts: 19,
                handshakes: 4,
                trackers: 3,
                tracker_peers: 11,
                dht_peers: 8,
                connected: 0,
                ..Default::default()
            })),
            ..Default::default()
        };
        let text = status_line(&t, Default::default(), Instant::now());
        for field in [
            "种子信息",
            "已试 19",
            "握手 4",
            "Tracker",
            "11",
            "DHT 8",
            "已连接 0",
        ] {
            assert!(text.contains(field), "{text}");
        }
    }

    #[test]
    fn ed2k_has_no_retry_estimate_for_a_rank_alone() {
        let mut sample = Ed2kDiagnostics {
            candidates: 18,
            connecting: 5,
            confirmed: 4,
            queued: 2,
            best_rank: Some(27),
            kad: KadState::Ready(3),
            ..Default::default()
        };
        let mut t = Task {
            status: Status::Active,
            diagnostics: Some(TransferDiagnostics::Ed2k(sample)),
            ..Default::default()
        };
        let now = Instant::now();
        let text = status_line(&t, Default::default(), now);
        for field in [
            "候选 18",
            "连接中 5",
            "已确认 4",
            "排队 2",
            "第 27",
            "Kad",
            "3",
        ] {
            assert!(text.contains(field), "{text}");
        }
        assert!(!text.contains("重试") && !text.contains("秒"));
        sample.next_retry = Some(now + Duration::from_millis(7_050));
        t.diagnostics = Some(TransferDiagnostics::Ed2k(sample));
        let text = status_line(&t, Default::default(), now);
        assert!(text.contains("来源重试") && text.contains("8 秒"), "{text}");
        let tick = |ms| status_line(&t, Default::default(), now + Duration::from_millis(ms));
        assert!(tick(7_049).contains("1 秒"));
        assert!(!tick(7_050).contains("来源重试"));
        assert!(!tick(9_000).contains("来源重试"));
        t.status = Status::Paused;
        let text = status_line(&t, Default::default(), now);
        assert!(
            text.contains("暂停") && !text.contains("来源重试"),
            "{text}"
        );
    }

    #[test]
    fn ed2k_local_verification_takes_precedence_over_last_transfer_sample() {
        let now = Instant::now();
        let t = Task {
            status: Status::Active,
            peers: Some(PeerPhase::Checking),
            diagnostics: Some(TransferDiagnostics::Ed2k(Ed2kDiagnostics {
                transferring: 2,
                next_retry: Some(now + Duration::from_secs(8)),
                ..Default::default()
            })),
            ..Default::default()
        };
        let text = status_line(&t, Default::default(), now);
        assert!(
            text.contains("校验") && !text.contains("接收") && !text.contains("重试"),
            "{text}"
        );
    }

    #[test]
    fn ed2k_keeps_the_attempt_count_while_looking_for_more_candidates() {
        let mut t = Task {
            status: Status::Active,
            peers: Some(PeerPhase::Ed2k {
                tried: 12,
                connecting: 0,
                waiting: 0,
                transferring: 0,
            }),
            diagnostics: Some(TransferDiagnostics::Ed2k(Ed2kDiagnostics {
                candidates: 7,
                kad: KadState::NoBootstrap,
                ..Default::default()
            })),
            ..Default::default()
        };
        let text = status_line(&t, Default::default(), Instant::now());
        assert!(
            text.contains("候选 7") && text.contains("已试 12"),
            "{text}"
        );
        assert!(text.contains("引导节点") && !text.contains("秒"));
        t.status = Status::Error;
        t.error = "HTTP 403 https://host/lookup?token=sensitive".into();
        let text = status_line(&t, Default::default(), Instant::now());
        assert!(text.contains("403") && !text.contains("sensitive") && !text.contains("已试"));
    }

    #[test]
    fn bt_reconnecting_does_not_claim_data_from_an_old_rate() {
        let t = Task {
            status: Status::Active,
            peers: Some(PeerPhase::Connecting(5)),
            diagnostics: Some(TransferDiagnostics::Bt(BtDiagnostics {
                connecting: 5,
                queued: 8,
                ..Default::default()
            })),
            ..Default::default()
        };
        let reading = super::rates::Reading {
            download: 1024,
            ..Default::default()
        };
        let text = status_line(&t, reading, Instant::now());
        assert!(
            text.starts_with("正在连接") && !text.contains("正在接收"),
            "{text}"
        );
        assert!(text.contains("连接中 5") && text.contains("排队 8"));
    }

    #[test]
    fn only_show_hash_for_the_original_protocol() {
        let mut t = Task {
            source: "ed2k://|file|setup.iso|6557558784|6DBE9491E4C28661C858D40AFFD97814|/".into(),
            ..Default::default()
        };
        assert_eq!(protocol(&t), "eD2k");
        assert_eq!(
            identity(&t, None).unwrap().1,
            "6DBE9491E4C28661C858D40AFFD97814"
        );
        t.source = "https://example.org/test.m3u8?v=12".into();
        assert_eq!(protocol(&t), "HLS · M3U8");
        t.source = "https://example.org/test.MPD?v=12".into();
        assert_eq!(protocol(&t), "DASH · MPD");
        assert!(identity(&t, None).is_none());
        t.source="magnet:?tr=https%3A%2F%2Fexample.org%2Fsecret&xt=urn:btih:636c524239ee237a751a42ebed9e17e0dd1bb584".into();
        assert_eq!(
            identity(&t, None).unwrap().1,
            "636c524239ee237a751a42ebed9e17e0dd1bb584"
        );
        t.status = Status::Error;
        t.error = "读取 eD2k 包头失败: early eof".to_owned();
        assert!(status_line(&t, Default::default(), Instant::now()).contains("断开"));
    }
}
