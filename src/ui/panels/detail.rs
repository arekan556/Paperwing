//! Live task facts. Keep all four sections in the same window.
use super::*;

fn section(icon_name: &'static str, title: &'static str, height: f32) -> Div {
    col()
        .flex_1()
        .min_w_0()
        .h(px(height))
        .px(px(15.))
        .py(px(12.))
        .gap(px(7.))
        .rounded(px(16.))
        .border_1()
        .border_color(rgba(0xffffffdb))
        .bg(glass::tint(158., 0xffffffbe, 0xe6f1ff97))
        .shadow(glass::soft_shadow())
        .child(
            row()
                .h(px(20.))
                .gap(px(7.))
                .mb(px(2.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(0x203f67))
                .child(icon(icon_name, 16., BLUE))
                .child(title),
        )
}

fn text_value(id: &'static str, value: String) -> Stateful<Div> {
    div()
        .id(id)
        .flex_1()
        .min_w_0()
        .truncate()
        .text_color(rgb(0x243b59))
        .child(value.clone())
        .tooltip(move |w, cx| Tooltip::new(value.clone()).max_w(px(508.)).build(w, cx))
}

fn line(label: &'static str, value: String, copy: Option<String>, cx: &Context<Desktop>) -> Div {
    row()
        .gap(px(6.))
        .h(px(20.))
        .text_size(px(12.))
        .min_w_0()
        .child(
            div()
                .w(px(60.))
                .flex_shrink_0()
                .text_color(rgb(GRAY))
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
                    .hover(|d| d.bg(rgb(0xdcecff)))
                    .child(icon("copy", 14., 0x5a7597))
                    .tooltip(move |w, cx| Tooltip::new(format!("复制{label}")).build(w, cx))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(value.clone()));
                        this.message(format!("已复制{label}"), false, cx);
                    })),
            )
        })
}

fn protocol(task: &Task) -> &'static str {
    if task.gid.starts_with("bt-") || task.source.starts_with("magnet:") {
        "BitTorrent"
    } else if task.source.starts_with("ed2k:") {
        "eD2k"
    } else if crate::engine::http::is_hls(&task.source) {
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
    if task.source.starts_with("magnet:") {
        let url = url::Url::parse(&task.source).ok()?;
        return url.query_pairs().find_map(|(k, v)| {
            (k == "xt")
                .then(|| v.strip_prefix("urn:btih:").map(|h| ("BTIH", h.to_owned())))
                .flatten()
        });
    }
    None
}

fn pill(id: &'static str, glyph: &'static str, name: &'static str) -> Stateful<Div> {
    row()
        .id(id)
        .tab_index(0)
        .gap(px(5.))
        .rounded(px(8.))
        .h(px(30.))
        .px(px(8.))
        .text_size(px(13.))
        .text_color(rgb(0x405f83))
        .cursor_pointer()
        .hover(|d| d.bg(rgb(PALE)).text_color(rgb(BLUE)))
        .focus(|d| d.bg(rgb(PALE)))
        .child(icon(glyph, 15., 0x5076ad))
        .child(name)
}

fn status_line(task: &Task) -> String {
    if task.status == Status::Error {
        return error_detail(&task.error);
    }
    if let Some(phase) = task.peer_status() {
        return phase;
    }
    match task.status {
        Status::Removed => "已移至回收站，本地文件保持不变".into(),
        Status::Complete => "下载已完成，可以打开目录或校验文件".into(),
        Status::Paused => "任务已暂停，点击继续下载即可恢复".into(),
        Status::Waiting => "正在等待可用的下载位置".into(),
        Status::Seeding => "文件已完成，正在上传".into(),
        Status::Error => unreachable!(),
        Status::Active if task.speed == 0 => "已发出请求，正在等待数据".into(),
        Status::Active => format!("正在传输，预计剩余 {}", task.eta()),
    }
}

impl Desktop {
    pub(in crate::ui) fn show_detail(
        &mut self,
        task: &Task,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.details = Some(task.gid.clone());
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
        let overview = section("info", "概要", 180.)
            .child(line("任务名称", t.name.clone(), Some(t.name.clone()), cx))
            .child(line("下载类型", protocol(t).into(), None, cx))
            .child(line("添加时间", created, None, cx))
            .child(line("GID", gid.to_owned(), Some(gid.to_owned()), cx))
            .child(line(
                "下载来源",
                source,
                (!t.source.is_empty()).then(|| t.source.clone()),
                cx,
            ));
        let metric = |label: &'static str, value: String, color: u32| {
            col()
                .gap(px(3.))
                .child(div().text_size(px(12.)).text_color(rgb(GRAY)).child(label))
                .child(
                    div()
                        .text_size(px(14.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(color))
                        .child(value),
                )
        };
        let activity = section("speed", "活动", 180.)
            .child(
                row()
                    .justify_between()
                    .child(metric("下载速度", rate(t.speed), BLUE))
                    .child(metric("上传速度", rate(t.upload), INK))
                    .child(metric("连接数", t.connections.to_string(), INK)),
            )
            .child(
                row()
                    .flex_1()
                    .min_h_0()
                    .rounded(px(10.))
                    .justify_center()
                    .bg(rgba(0xd6e9ff5c))
                    .map(|d| {
                        if let Some(values) = self.speeds.get(gid).filter(|s| !s.is_empty()) {
                            d.child(speed_chart(values, false))
                        } else {
                            d.child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(rgb(GRAY))
                                    .child("当前没有传输数据"),
                            )
                        }
                    }),
            )
            .child(line("剩余时间", t.eta(), None, cx));
        let mut files = section("file", "文件", 194.)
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
                    "获取中".to_owned()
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
                                let full = file.clone();
                                row()
                                    .h(px(21.))
                                    .flex_shrink_0()
                                    .gap(px(6.))
                                    .text_size(px(12.))
                                    .child(icon("file", 14., GRAY))
                                    .child(
                                        div()
                                            .id(("file-name", i))
                                            .flex_1()
                                            .min_w_0()
                                            .truncate()
                                            .child(file.clone())
                                            .tooltip(move |w, cx| {
                                                Tooltip::new(full.clone())
                                                    .max_w(px(480.))
                                                    .build(w, cx)
                                            }),
                                    )
                                    .child(div().text_color(rgb(GRAY)).child(bytes(*length)))
                            },
                        ))
                        .when(count > 300, |d| {
                            d.child(options::muted(format!("共 {count} 个文件，显示前 300 个")))
                        }),
                );
        } else {
            files = files.child(
                div()
                    .flex_1()
                    .min_h_0()
                    .text_size(px(12.))
                    .line_height(px(17.))
                    .text_color(rgb(0x405879))
                    .line_clamp(3)
                    .child(t.name.clone()),
            );
        }
        let state = section(
            if t.status == Status::Error {
                "alert"
            } else {
                "detail"
            },
            "状态",
            194.,
        )
        .child(progress(t))
        .child(
            col()
                .id("detail-status")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .child(
                    div()
                        .w_full()
                        .line_height(px(19.))
                        .text_size(px(13.))
                        .text_color(rgb(if t.status == Status::Error {
                            RED
                        } else {
                            0x334d6c
                        }))
                        .child(status_line(t)),
                ),
        )
        .child(
            row()
                .justify_between()
                .child(options::muted(display_directory(dir)))
                .when(!dir.as_os_str().is_empty(), |d| {
                    d.child(
                        pill("detail-folder", "folder", "打开目录")
                            .on_click(act(RowAction::Folder)),
                    )
                }),
        );
        let can_change = gid.starts_with("http-")
            && !crate::engine::http::is_hls(&t.source)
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
                            pill("verify-hash", "check-circle", "校验文件")
                                .on_click(act(RowAction::Verify)),
                        )
                    })
                    .when(can_change, |d| {
                        d.child(
                            pill("change-source", "link", "更换链接")
                                .on_click(act(RowAction::ChangeSource)),
                        )
                    })
                    .when(!t.source.is_empty(), |d| {
                        d.child(
                            pill("copy-source", "link", "复制链接").on_click(act(RowAction::Copy)),
                        )
                    })
                    .child(
                        row()
                            .id("detail-x")
                            .justify_center()
                            .size(px(30.))
                            .rounded_full()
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
                        pill(
                            "detail-delete",
                            "trash",
                            if t.status == Status::Removed {
                                "永久删除"
                            } else {
                                "删除任务"
                            },
                        )
                        .text_color(rgb(RED))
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
    use super::{identity, protocol, status_line};
    use crate::model::{Status, Task};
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
        assert!(identity(&t, None).is_none());
        t.source="magnet:?tr=https%3A%2F%2Fexample.org%2Fsecret&xt=urn:btih:636c524239ee237a751a42ebed9e17e0dd1bb584".into();
        assert_eq!(
            identity(&t, None).unwrap().1,
            "636c524239ee237a751a42ebed9e17e0dd1bb584"
        );
        t.status = Status::Error;
        t.error = "读取 eD2k 包头失败: early eof".to_owned();
        assert!(status_line(&t).contains("断开"));
    }
}
