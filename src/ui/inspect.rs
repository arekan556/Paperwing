//! One explicit preview at a time, with the draft and saved choices underneath.
//! Dropping an editor cancels its network request and discards late replies.
use super::*;
use crate::engine::http::inspect::{self as probe, Info, Preview, Stream, Support};
use crate::model::{Submission, variant_origin};
use anyhow::{Result, ensure};
use gpui_component::scroll::Scrollbar;
use options::{group, minor, muted};
use std::rc::Rc;
use tokio::sync::oneshot;

pub(super) struct Editor {
    source: String,
    back: Option<(String, Vec<Stream>)>,
    name: Option<String>,
    selected: Option<String>,
    id: Rc<()>,
    state: State,
    scroll: ScrollHandle,
}

impl Editor {
    pub(super) fn origin(&self) -> &str {
        self.back.as_ref().map_or(&self.source, |(url, _)| url)
    }

    fn stream(&self) -> Option<&Stream> {
        self.back
            .as_ref()?
            .1
            .iter()
            .find(|s| s.source == self.source)
    }
}

/// The draft always displays the user's original URL. The pinned selection
/// travels only with a matching submission, never with a neighbouring row.
pub(super) struct Choice {
    source: String,
    pub(super) summary: String,
}

impl Choice {
    pub(super) fn from_stream(stream: &Stream) -> Self {
        Self {
            source: stream.source.clone(),
            summary: stream_summary(stream),
        }
    }

    pub(super) fn applies_to(&self, source: &str) -> bool {
        let original = variant_origin(&self.source);
        original != self.source && original == variant_origin(source)
    }

    pub(super) fn apply(&self, item: &mut Submission) -> Result<()> {
        ensure!(
            self.applies_to(&item.source),
            "链接已更改，请重新选择清晰度和音轨"
        );
        item.source.clone_from(&self.source);
        Ok(())
    }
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
        self.request_preview(source, None, ScrollHandle::new(), cx);
    }

    fn request_preview(
        &mut self,
        source: String,
        back: Option<(String, Vec<Stream>)>,
        scroll: ScrollHandle,
        cx: &mut Context<Self>,
    ) {
        let id = Rc::new(());
        let origin = back.as_ref().map_or(&source, |(url, _)| url);
        let name = crate::engine::http::is_media(origin).then(|| incoming::describe(origin).0);
        let selected = self
            .media_choice(origin)
            .map(|choice| choice.source.clone())
            .or_else(|| (variant_origin(origin) != origin).then(|| origin.clone()));
        let address = if back.is_some() {
            &source
        } else {
            variant_origin(&source)
        };
        let task = probe::input(address)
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
                            if let State::Ready(Preview::Master(streams)) = &value
                                && let Some(index) = streams
                                    .iter()
                                    .position(|s| Some(&s.source) == editor.selected.as_ref())
                            {
                                editor.scroll.scroll_to_item(index);
                            }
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
            name,
            selected,
            id,
            state,
            scroll,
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
        let scroll = editor.scroll.clone();
        self.request_preview(source, Some(back), scroll, cx);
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
            if let Some(stream) = editor.stream() {
                self.finish_inspect(Some(Choice::from_stream(stream)), None, w, cx);
            } else if self.capture.as_ref().is_none_or(|offers| offers.editing)
                && let Some(name) = &file.name
            {
                self.finish_inspect(None, Some(name.clone()), w, cx);
            } else {
                self.finish_inspect(None, None, w, cx);
            }
        }
    }

    pub(super) fn inspect_view(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(editor) = &self.inspect else {
            return div().into_any_element();
        };
        let from_master = editor.back.is_some();
        let in_list = self.capture.as_ref().is_some_and(|offers| !offers.editing);
        let media = editor.name.is_some();
        let title = if media {
            "清晰度和音轨"
        } else {
            "解析链接"
        };
        let content = match &editor.state {
            State::Loading { .. } => status(
                "clock",
                BLUE,
                "正在读取链接信息",
                "可随时取消，不会添加下载任务。",
            ),
            State::Error(reason) => status("alert", RED, "无法完成解析", reason),
            State::Ready(Preview::File(file)) => file_details(file, editor.stream()),
            State::Ready(Preview::Master(streams)) => stream_list(
                streams,
                editor.selected.as_deref(),
                editor.name.as_deref().unwrap_or("选择媒体版本"),
                &editor.scroll,
                cx,
            ),
        };
        let action = match &editor.state {
            State::Ready(Preview::File(_)) if from_master => Some("使用此选项"),
            State::Ready(Preview::File(_)) if in_list => None,
            State::Ready(Preview::File(file)) if file.name.is_some() => Some("填入文件名"),
            _ => None,
        };
        let previous = from_master.then(|| {
            minor("inspect-return", "返回选项列表")
                .on_click(cx.listener(|this, _, _, cx| this.previous_streams(cx)))
        });
        let close = match &editor.state {
            State::Loading { .. } => "取消解析",
            _ if action.is_none() && in_list => "返回列表",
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
                    .child(panels::panel_title(
                        if media { "play" } else { "link" },
                        title,
                        BLUE,
                    ))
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
                                        this.request_preview(e.source, e.back, e.scroll, cx);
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
                .flex_shrink_0()
                .text_size(px(13.))
                .text_color(rgb(GRAY))
                .child(label),
        )
        .child(if label == "建议文件名" {
            filename::label("suggested-name", &text)
                .flex_1()
                .into_any_element()
        } else {
            div()
                .min_w_0()
                .flex_1()
                .truncate()
                .child(text)
                .into_any_element()
        })
}

fn bitrate(rate: u64) -> String {
    match rate {
        0 => "码率未知".into(),
        1..1_000_000 => format!("{} kb/s", rate.div_ceil(1000)),
        _ => format!("{:.2} Mb/s", rate as f64 / 1_000_000.),
    }
}

fn audio_description(stream: &Stream) -> String {
    match stream
        .language
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(language) => format!("{} · {language}", stream.audio),
        None => stream.audio.to_string(),
    }
}

fn stream_summary(stream: &Stream) -> String {
    let mut description = bitrate(stream.bitrate);
    if let Some((_, height)) = stream.resolution {
        description = format!("{height}p · {description}");
    }
    description.push_str(" · ");
    description.push_str(&audio_description(stream));
    if stream.subtitles {
        description.push_str(" · 不下载字幕");
    }
    description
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
    let mut note = if silent {
        "只检测到视频编码，下载后可能没有声音。可以返回选择其他音轨。"
    } else if stream.is_some_and(|s| s.audio == "合并音轨") {
        "已检查视频和独立音轨清单，下载时将合并到同一文件。"
    } else if stream.is_some_and(|s| s.audio == "音频") {
        "此选项只下载音频，不含视频画面。"
    } else if info.kind == "text/html" {
        "该链接返回网页内容，请确认是否为需要的文件。"
    } else {
        explanation
    }
    .to_owned();
    if stream.is_some_and(|s| s.subtitles) {
        note.push_str("清单包含字幕，本次不会下载字幕。");
    }
    col()
        .gap(px(12.))
        .child(
            group()
                .py(px(10.))
                .child(field(
                    "建议文件名",
                    info.name.clone().unwrap_or_else(|| "保存时自动命名".into()),
                ))
                .child(match stream {
                    Some(s) => field("媒体选项", stream_summary(s)),
                    None => field("响应站点", info.host.clone()),
                })
                .child(field("文件类型", info.kind.clone()))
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

fn stream_list(
    streams: &[Stream],
    selected: Option<&str>,
    name: &str,
    scroll: &ScrollHandle,
    cx: &Context<Desktop>,
) -> Div {
    let mut list = col()
        .id("inspect-streams")
        .size_full()
        .track_scroll(scroll)
        .overflow_y_scroll();
    for (i, s) in streams.iter().enumerate() {
        let size = match s.resolution {
            Some((w, h)) => format!("{w} × {h}"),
            None if s.audio == "音频" => "仅音频".to_owned(),
            None => format!("码流 {}", i + 1),
        };
        let current = selected == Some(s.source.as_str());
        let subtitles = if s.subtitles {
            "有字幕"
        } else {
            "未标注字幕"
        };
        list = list.child(
            row()
                .id(("inspect-option", i))
                .flex_shrink_0()
                .cursor_pointer()
                .h(px(54.))
                .pl(px(12.))
                .pr(px(14.))
                .gap(px(10.))
                .rounded(px(10.))
                .when(current, |d| d.bg(glass::tint(112., 0xd3eaff9c, 0xe2f2ff62)))
                .hover(|d| d.bg(rgba(0xb6dcff55)))
                .active(|d| d.bg(rgba(0x96c9ff65)))
                .child(
                    col()
                        .w(px(150.))
                        .flex_shrink_0()
                        .child(div().truncate().font_weight(FontWeight::MEDIUM).child(size))
                        .child(muted(bitrate(s.bitrate)).truncate()),
                )
                .child(
                    col()
                        .flex_1()
                        .min_w_0()
                        .child(
                            div()
                                .text_size(px(13.))
                                .truncate()
                                .when(s.audio == "可能无声", |d| d.text_color(rgb(0xb55219)))
                                .child(audio_description(s)),
                        )
                        .child(muted(subtitles)),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .text_size(px(13.))
                        .text_color(rgb(BLUE))
                        .child(if current {
                            "当前选择"
                        } else {
                            "检查清单"
                        }),
                )
                .child(icon(
                    if current {
                        "check-circle"
                    } else {
                        "chevron-right"
                    },
                    14.,
                    BLUE,
                ))
                .when(s.language.is_some(), |d| {
                    let tracks = stream_summary(s);
                    d.tooltip(move |window, cx| filename::tip(&tracks, window, cx))
                })
                .on_click(cx.listener(move |this, _, _, cx| this.inspect_stream(i, cx))),
        );
    }
    col()
        .h_full()
        .gap(px(10.))
        .child(
            row()
                .gap(px(9.))
                .child(
                    filename::label("inspect-source", name)
                        .flex_1()
                        .font_weight(FontWeight::SEMIBOLD),
                )
                .child(muted(format!("共 {} 项", streams.len())).flex_shrink_0()),
        )
        .child(
            group()
                .relative()
                .flex_1()
                .min_h_0()
                .px(px(6.))
                .py(px(6.))
                .child(list)
                .child(Scrollbar::vertical(scroll)),
        )
        .child(muted(if streams.iter().any(|s| s.subtitles) {
            "点击检查所选清单。字幕仅供提示，不会随视频下载。"
        } else {
            "点击检查所选清单。确认下载前不会读取媒体分片。"
        }))
}
