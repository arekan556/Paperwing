//! Deliberate one-link previews. The download form stays beneath this panel.
//! Dropping an editor cancels its network request and discards late replies.
use super::*;
use crate::engine::http::inspect::{self as probe, Info, Preview, Stream, Support};
use options::{group, minor, muted};
use std::rc::Rc;
use tokio::sync::oneshot;

pub(super) struct Editor {
    source: String,
    back: Option<(String, Vec<Stream>)>,
    id: Rc<()>,
    state: State,
}

enum State {
    Loading { _cancel: oneshot::Sender<()> },
    Ready(Preview),
    Error(String),
}

impl Desktop {
    pub(super) fn open_inspect(
        &mut self,
        source: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.focus.focus(window);
        self.request_preview(source, None, cx);
    }

    fn request_preview(
        &mut self,
        source: String,
        back: Option<(String, Vec<Stream>)>,
        cx: &mut Context<Self>,
    ) {
        let id = Rc::new(());
        let task = probe::input(&source)
            .and_then(|url| probe::start(url, self.store.settings().extra.network.clone()));
        let state = match task {
            Ok((cancel, result)) => {
                let expected = id.clone();
                cx.spawn(async move |this, cx| {
                    let value = match result.await {
                        Ok(Ok(data)) => State::Ready(data),
                        Ok(Err(e)) => State::Error(e.to_string()),
                        Err(_) => State::Error("解析任务已中断，请重试".into()),
                    };
                    let _ = this.update(cx, |this, cx| {
                        if let Some(editor) = this
                            .inspect
                            .as_mut()
                            .filter(|e| Rc::ptr_eq(&expected, &e.id))
                        {
                            editor.state = if editor.back.is_some()
                                && matches!(value, State::Ready(Preview::Master(_)))
                            {
                                State::Error("该码流还有多级清单，请返回并选择其他清晰度。".into())
                            } else {
                                value
                            };
                            cx.notify();
                        }
                    });
                })
                .detach();
                State::Loading { _cancel: cancel }
            }
            Err(error) => State::Error(error.to_string()),
        };
        self.inspect = Some(Editor {
            source,
            back,
            id,
            state,
        });
        cx.notify();
    }

    fn inspect_stream(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(editor) = &mut self.inspect else {
            return;
        };
        let State::Ready(Preview::Master(streams)) = &mut editor.state else {
            return;
        };
        let Some(source) = streams.get(index).map(|s| s.source.clone()) else {
            return;
        };
        let back = (editor.source.clone(), std::mem::take(streams));
        self.request_preview(source, Some(back), cx);
    }

    fn previous_streams(&mut self, cx: &mut Context<Self>) {
        if let Some(editor) = &mut self.inspect
            && let Some((source, streams)) = editor.back.take()
        {
            editor.source = source;
            editor.id = Rc::new(());
            editor.state = State::Ready(Preview::Master(streams));
            cx.notify();
        }
    }

    pub(super) fn confirm_inspect(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = &self.inspect else { return };
        if let State::Ready(Preview::File(file)) = &editor.state {
            if editor.back.is_some() {
                // Choosing a stream must not silently replace an existing custom name.
                self.finish_inspect(Some(editor.source.clone()), None, w, cx);
            } else if let Some(name) = &file.name {
                self.finish_inspect(None, Some(name.clone()), w, cx);
            }
        }
    }

    pub(super) fn inspect_view(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(editor) = &self.inspect else {
            return div().into_any_element();
        };
        let from_master = editor.back.is_some();
        let content = match &editor.state {
            State::Loading { .. } => status(
                "clock",
                BLUE,
                "正在读取链接信息",
                "可随时取消，不会添加下载任务。",
            ),
            State::Error(reason) => status("alert", RED, "无法完成解析", reason),
            State::Ready(Preview::File(file)) => {
                let stream = editor
                    .back
                    .as_ref()
                    .and_then(|(_, streams)| streams.iter().find(|s| s.source == editor.source));
                file_details(file, stream)
            }
            State::Ready(Preview::Master(streams)) => stream_list(streams, cx),
        };
        let action = match &editor.state {
            State::Ready(Preview::File(_)) if from_master => Some("采用此清晰度"),
            State::Ready(Preview::File(file)) if file.name.is_some() => Some("填入文件名"),
            _ => None,
        };
        let previous = from_master.then(|| {
            minor("inspect-return", "返回清晰度列表")
                .on_click(cx.listener(|this, _, _, cx| this.previous_streams(cx)))
        });
        let close = match &editor.state {
            State::Loading { .. } => "取消解析",
            _ if action.is_none() => "返回新建",
            _ => "取消",
        };
        floating_panel(570.)
            .h(px(430.))
            .child(
                row()
                    .px(px(24.))
                    .h(px(74.))
                    .flex_shrink_0()
                    .child(panels::panel_title("link", "解析链接", BLUE))
                    .child(div().flex_1())
                    .child(muted("仅预览，不会开始下载")),
            )
            .child(col().px(px(24.)).min_h_0().flex_1().child(content))
            .child(
                panels::footer()
                    .flex_shrink_0()
                    .children(previous)
                    .child(div().flex_1())
                    .child(button("inspect-cancel", close, false).on_click(
                        cx.listener(|this, _, w, cx| this.finish_inspect(None, None, w, cx)),
                    ))
                    .when(
                        matches!(editor.state, State::Error(_))
                            && probe::input(&editor.source).is_ok(),
                        |d| {
                            d.child(button("inspect-retry", "重新解析", true).on_click(
                                cx.listener(|this, _, _, cx| {
                                    if let Some(e) = this.inspect.take() {
                                        this.request_preview(e.source, e.back, cx);
                                    }
                                }),
                            ))
                        },
                    )
                    .when_some(action, |d, label| {
                        d.child(
                            button("inspect-confirm", label, true).on_click(
                                cx.listener(|this, _, w, cx| this.confirm_inspect(w, cx)),
                            ),
                        )
                    }),
            )
            .into_any_element()
    }
}

fn status(glyph: &'static str, color: u32, title: &'static str, message: &str) -> Div {
    group()
        .h_full()
        .justify_center()
        .items_center()
        .gap(px(12.))
        .child(icon(glyph, 31., color))
        .child(
            div()
                .text_size(px(16.))
                .font_weight(FontWeight::SEMIBOLD)
                .child(title),
        )
        .child(muted(message.to_owned()).line_clamp(3))
}

fn field(label: &'static str, text: String) -> Div {
    row()
        .h(px(40.))
        .gap(px(12.))
        .child(
            div()
                .w(px(76.))
                .text_size(px(13.))
                .text_color(rgb(GRAY))
                .child(label),
        )
        .child(div().min_w_0().flex_1().truncate().child(text))
}

fn file_details(info: &Info, stream: Option<&Stream>) -> Div {
    let (support, explanation) = match info.support {
        Support::Single => (
            "单连接".to_string(),
            "服务器未返回有效分段，恢复时可能需要从头下载。",
        ),
        Support::NoValidator => (
            "单连接 · 缺少稳定标识".to_string(),
            "服务器支持分段，但无法确认文件是否变更，将使用单连接。",
        ),
        Support::Resume => (
            "支持分段与断点续传".to_string(),
            "实际连接数由文件大小和下载设置决定。恢复时会重新核对文件。",
        ),
        Support::Segments(count) => (
            format!("{count} 个分片 · 按片恢复"),
            "已检查未加密的点播清单，尚未下载分片。清单变动后可能需要重下。",
        ),
    };
    let silent = stream.is_some_and(|s| s.audio == "可能无声");
    let note = if silent {
        "该码流只声明了视频编码，成片可能没有声音。可返回列表选择含音轨的清晰度。"
    } else if info.kind == "text/html" {
        "该链接返回网页内容，请确认是否为需要的文件。"
    } else {
        explanation
    };
    col()
        .gap(px(12.))
        .child(
            group()
                .py(px(10.))
                .child(field(
                    "建议文件名",
                    info.name.clone().unwrap_or_else(|| "保存时自动命名".into()),
                ))
                .child(field("响应站点", info.host.clone()))
                .child(field(
                    "文件类型",
                    match stream {
                        Some(s) => match s.resolution {
                            Some((w, h)) => format!("{} · {w} × {h} · {}", info.kind, s.audio),
                            None => format!("{} · {}", info.kind, s.audio),
                        },
                        None => info.kind.clone(),
                    },
                ))
                .child(field(
                    "文件大小",
                    info.size.map(bytes).unwrap_or_else(|| "未知".into()),
                ))
                .child(field("传输方式", support)),
        )
        .child(
            muted(note)
                .line_clamp(2)
                .when(silent, |d| d.text_color(rgb(0xb55219))),
        )
}

fn stream_list(streams: &[Stream], cx: &Context<Desktop>) -> Div {
    let mut list = col()
        .id("inspect-streams")
        .min_h_0()
        .flex_1()
        .overflow_y_scroll();
    for (i, s) in streams.iter().enumerate() {
        let size = s
            .resolution
            .map_or_else(|| format!("码流 {}", i + 1), |(w, h)| format!("{w} × {h}"));
        let rate = if s.bitrate >= 1_000_000 {
            format!("{:.2} Mb/s", s.bitrate as f64 / 1_000_000.)
        } else {
            format!("{} kb/s", s.bitrate.div_ceil(1000))
        };
        list = list.child(
            row()
                .id(("inspect-option", i))
                .flex_shrink_0()
                .cursor_pointer()
                .h(px(48.))
                .px(px(10.))
                .gap(px(9.))
                .rounded(px(10.))
                .hover(|d| d.bg(rgba(0xffffffd0)))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .font_weight(FontWeight::MEDIUM)
                        .child(size),
                )
                .child(muted(rate).w(px(94.)).truncate())
                .child(
                    muted(s.audio)
                        .w(px(90.))
                        .when(s.audio == "可能无声", |d| d.text_color(rgb(0xb55219))),
                )
                .child(
                    div()
                        .text_size(px(13.))
                        .text_color(rgb(BLUE))
                        .child("检查清单"),
                )
                .child(icon("chevron-right", 14., BLUE))
                .on_click(cx.listener(move |this, _, _, cx| this.inspect_stream(i, cx))),
        );
    }
    col()
        .h_full()
        .gap(px(10.))
        .child(
            row()
                .gap(px(9.))
                .child(div().font_weight(FontWeight::SEMIBOLD).child("选择清晰度"))
                .child(muted(format!("{} 个可选码流", streams.len()))),
        )
        .child(group().flex_1().min_h_0().px(px(6.)).py(px(6.)).child(list))
        .child(muted(
            "点击一项检查对应点播清单。已过滤需要单独合并音视频的码流。",
        ))
}
