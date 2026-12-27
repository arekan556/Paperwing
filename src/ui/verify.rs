//! File integrity is independent of the download queue and never writes back
//! to history. Dropping the UI task closes its watch channel and cancels I/O.
use super::*;
use crate::verify::{Checksum, calculate, expected};
use std::time::Instant;
use tokio::sync::watch;

#[derive(Clone)]
enum Stage {
    Reading(u64),
    Checking,
    Ready(Checksum),
    Failed(String),
    Cancelled,
}

pub(super) struct Editor {
    name: String,
    path: PathBuf,
    len: u64,
    input: Entity<InputState>,
    stage: Stage,
    copied: bool,
    job: Option<gpui::Task<()>>,
}

impl Editor {
    fn notice(&self, cx: &App) -> (u32, &'static str, String) {
        let input = self.input.read(cx).value();
        let wanted = expected(&input);
        let (color, glyph, text) = match (&self.stage, wanted) {
            (Stage::Failed(message), _) => return (RED, "alert", message.clone()),
            (_, Err(message)) => (RED, "alert", message),
            (Stage::Reading(_), _) => (GRAY, "info", "仅在本机读取文件，计算时可以随时取消。"),
            (Stage::Checking, _) => (GRAY, "info", "正在确认文件未被修改…"),
            (Stage::Cancelled, _) => (GRAY, "info", "已取消计算，原文件保持不变。"),
            (Stage::Ready(_), Ok(None)) => (
                GRAY,
                "info",
                "已计算本地摘要。输入发布者提供的预期值即可比对。",
            ),
            (Stage::Ready(sum), Ok(Some(hex))) if sum.hex.eq_ignore_ascii_case(hex) => (
                GREEN,
                "check-circle",
                "校验通过，文件的 SHA-256 与预期值一致。",
            ),
            (Stage::Ready(_), Ok(Some(_))) => (
                RED,
                "x-circle",
                "校验值不一致。请核对文件和预期值，必要时重新下载。",
            ),
        };
        (color, glyph, text.to_owned())
    }

    fn result_view(&self, cx: &Context<Desktop>) -> Div {
        let header = row()
            .h(px(32.))
            .child(div().font_weight(FontWeight::SEMIBOLD).child("SHA-256"))
            .child(div().flex_1());
        let card = options::group().py(px(11.)).gap(px(9.)).h(px(98.));
        match &self.stage {
            Stage::Reading(done) => {
                let fraction = (*done as f64 / self.len.max(1) as f64).clamp(0., 1.) as f32;
                card.child(header.child(options::muted(format!(
                    "{} / {}  ·  {:.0}%",
                    bytes(*done),
                    bytes(self.len),
                    fraction * 100.
                ))))
                .child(
                    div()
                        .h(px(6.))
                        .w_full()
                        .mt(px(6.))
                        .bg(rgb(0xdce9f7))
                        .rounded_full()
                        .child(
                            div()
                                .h_full()
                                .w(relative(fraction))
                                .rounded_full()
                                .bg(glass::accent()),
                        ),
                )
            }
            Stage::Ready(sum) => card
                .child(
                    header.child(
                        options::minor(
                            "copy-checksum",
                            if self.copied {
                                "已复制"
                            } else {
                                "复制摘要"
                            },
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            if let Some(editor) = &mut this.verifier
                                && let Stage::Ready(result) = &editor.stage
                            {
                                cx.write_to_clipboard(ClipboardItem::new_string(
                                    result.hex.clone(),
                                ));
                                editor.copied = true;
                                cx.notify();
                            }
                        })),
                    ),
                )
                .child(
                    div()
                        .w_full()
                        .text_color(rgb(0x193f69))
                        .font_family("Consolas")
                        .text_size(px(13.))
                        .line_height(px(22.))
                        .truncate()
                        .child(sum.hex.clone()),
                ),
            stage => card.child(header).child(options::muted(match stage {
                Stage::Checking => "正在确认文件…",
                Stage::Cancelled => "已停止计算",
                _ => "无法生成摘要",
            })),
        }
    }
}

impl Desktop {
    pub(super) fn open_verify(&mut self, gid: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(task) = self
            .store
            .tasks()
            .iter()
            .find(|task| task.gid == gid && task.status == Status::Complete)
        else {
            self.message("请选择已完成的单个文件", true, cx);
            return;
        };
        // Preserve pasted newlines so a whole manifest cannot be mistaken
        // for the first filename of a single valid GNU checksum record.
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .multi_line(true)
                .rows(2)
                .placeholder("粘贴 64 位十六进制值或 SHA256SUMS 中对应的一行")
        });
        cx.subscribe(&input, |this, field, event, cx| {
            if matches!(event, InputEvent::Change)
                && let Some(edit) = &this.verifier
                && edit.input == field
            {
                // The file may have changed between calculating the digest
                // and the user entering an expected value later.
                if let Stage::Ready(checksum) = &edit.stage
                    && matches!(expected(&field.read(cx).value()), Ok(Some(_)))
                {
                    this.run_verification(Some(checksum.clone()), cx);
                }
                cx.notify();
            }
        })
        .detach();
        cx.focus_view(&input, window);
        self.details = Some(gid);
        self.verifier = Some(Editor {
            name: task.name.clone(),
            path: task.path.clone(),
            len: task.total,
            input,
            stage: Stage::Reading(0),
            copied: false,
            job: None,
        });
        self.run_verification(None, cx);
    }

    fn run_verification(&mut self, cached: Option<Checksum>, cx: &mut Context<Self>) {
        let Some(edit) = &mut self.verifier else {
            return;
        };
        edit.job = None;
        edit.copied = false;
        edit.stage = if cached.is_some() {
            Stage::Checking
        } else {
            Stage::Reading(0)
        };
        let id = edit.input.entity_id();
        let path = edit.path.clone();
        let total = edit.len;
        let (tx, mut rx) = watch::channel(edit.stage.clone());
        cx.background_executor()
            .spawn(async move {
                let outcome = if let Some(sum) = cached {
                    sum.check_current(&path).map(|()| sum)
                } else {
                    let mut last = Instant::now();
                    calculate(&path, total, |done, _| {
                        if tx.is_closed() {
                            return false;
                        }
                        if last.elapsed() >= Duration::from_millis(75) {
                            last = Instant::now();
                            return tx.send(Stage::Reading(done)).is_ok();
                        }
                        true
                    })
                };
                let _ = tx.send(match outcome {
                    Ok(sum) => Stage::Ready(sum),
                    Err(err) => Stage::Failed(err.to_string()),
                });
            })
            .detach();
        edit.job = Some(cx.spawn(async move |this, cx| {
            while rx.changed().await.is_ok() {
                let next = rx.borrow_and_update().clone();
                if !this
                    .update(cx, |this, cx| {
                        let Some(edit) =
                            this.verifier.as_mut().filter(|e| e.input.entity_id() == id)
                        else {
                            return false;
                        };
                        edit.stage = next;
                        cx.notify();
                        true
                    })
                    .unwrap_or(false)
                {
                    break;
                }
            }
        }));
        cx.notify();
    }

    pub(super) fn close_verify(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.verifier = None;
        self.focus.focus(window);
        cx.notify();
    }

    pub(super) fn verify_view(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(edit) = &self.verifier else {
            return div().into_any_element();
        };
        let (color, glyph, message) = edit.notice(cx);
        let running = matches!(edit.stage, Stage::Reading(_) | Stage::Checking);
        floating_panel(606.)
            .child(
                row()
                    .px(px(24.))
                    .h(px(70.))
                    .child(panels::panel_title("check-circle", "文件校验", BLUE).flex_1())
                    .child(options::muted(bytes(edit.len))),
            )
            .child(
                col()
                    .px(px(24.))
                    .gap(px(13.))
                    .child(
                        div()
                            .w_full()
                            .truncate()
                            .text_size(px(15.))
                            .font_weight(FontWeight::MEDIUM)
                            .child(edit.name.clone()),
                    )
                    .child(edit.result_view(cx))
                    .child(
                        col()
                            .gap(px(7.))
                            .child(
                                row()
                                    .gap(px(8.))
                                    .child("预期 SHA-256")
                                    .child(options::muted("可选")),
                            )
                            .child(
                                div()
                                    .h(px(62.))
                                    .w_full()
                                    .overflow_hidden()
                                    .child(forms::form_input(&edit.input)),
                            ),
                    )
                    .child(
                        row()
                            .gap(px(7.))
                            .h(px(39.))
                            .text_size(px(13.))
                            .text_color(rgb(color))
                            .child(icon(glyph, 16., color))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .line_height(px(18.))
                                    .line_clamp(2)
                                    .child(message),
                            ),
                    ),
            )
            .child(
                panels::footer()
                    .child(
                        button(
                            "verify-action",
                            if running {
                                "取消计算"
                            } else {
                                "重新计算"
                            },
                            false,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            if let Some(edit) = &mut this.verifier
                                && matches!(edit.stage, Stage::Reading(_) | Stage::Checking)
                            {
                                edit.job = None;
                                edit.stage = Stage::Cancelled;
                                cx.notify();
                            } else {
                                this.run_verification(None, cx);
                            }
                        })),
                    )
                    .child(
                        button("verify-back", "返回详情", true)
                            .on_click(cx.listener(|this, _, w, cx| this.close_verify(w, cx))),
                    ),
            )
            .into_any_element()
    }
}
