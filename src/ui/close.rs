//! A first-close prompt is independent of other sheets. Cancelling or parking
//! must never submit or discard the user's current task, settings or draft.
use super::*;

pub(super) struct Prompt {
    tray: bool,
    previous: Option<FocusHandle>,
    saving: bool,
    error: Option<String>,
}

impl Desktop {
    #[cfg(windows)]
    pub(super) fn before_close(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.close_prompt.is_some() {
            return false;
        }
        let settings = self.store.settings();
        if settings.close_choice_made {
            // A configured tray close was already handled by the subclass.
            return true;
        }
        self.close_prompt = Some(Prompt {
            tray: settings.close_to_tray,
            previous: window.focused(cx),
            saving: false,
            error: None,
        });
        self.sorting = false;
        self.motion.closing = None;
        self.focus.focus(window);
        if crate::tray::parked(window) {
            crate::tray::show(window);
        }
        cx.notify();
        false
    }

    fn cancel_close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.close_prompt.as_ref().is_some_and(|p| p.saving) {
            return;
        }
        if let Some(prompt) = self.close_prompt.take() {
            prompt
                .previous
                .unwrap_or_else(|| self.focus.clone())
                .focus(window);
        }
        if (!self.modal() || self.can_merge()) && !self.busy && !self.inbox.is_empty() {
            self.present_draft(window, cx);
        }
        cx.notify();
    }

    fn choose_close(&mut self, tray: bool, cx: &mut Context<Self>) {
        if let Some(prompt) = &mut self.close_prompt
            && !prompt.saving
        {
            prompt.tray = tray;
            prompt.error = None;
            cx.notify();
        }
    }

    fn confirm_close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(prompt) = &mut self.close_prompt else {
            return;
        };
        if prompt.saving {
            return;
        }
        if self.configuring {
            prompt.error = Some("正在保存设置，请稍后重试".into());
        } else if prompt.error.is_some() && !prompt.tray {
            // A read-only profile or a lost journal must not trap the window.
            window.remove_window();
        } else if self.tx.send(Request::CloseChoice(prompt.tray)).is_ok() {
            prompt.saving = true;
        } else {
            prompt.error = Some("无法记住设置，仍可选择退出".into());
        }
        cx.notify();
    }

    pub(super) fn finish_close(
        &mut self,
        result: Result<bool, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(prompt) = self.close_prompt.as_mut().filter(|p| p.saving) else {
            return;
        };
        match result {
            Err(error) => {
                prompt.saving = false;
                prompt.error = Some(error);
                cx.notify();
            }
            Ok(false) => window.remove_window(),
            Ok(true) => {
                #[cfg(windows)]
                {
                    crate::tray::set_close_behavior(window, true);
                    let previous = self.close_prompt.take().and_then(|p| p.previous);
                    previous.unwrap_or_else(|| self.focus.clone()).focus(window);
                    cx.notify();
                    crate::tray::request_close(window);
                }
                #[cfg(not(windows))]
                window.remove_window();
            }
        }
    }

    pub(super) fn close_key(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) {
        match key {
            "escape" => self.cancel_close(window, cx),
            "up" | "left" | "1" => self.choose_close(true, cx),
            "down" | "right" | "2" => self.choose_close(false, cx),
            "enter" => self.confirm_close(window, cx),
            "tab" | "space" => {
                if let Some(p) = &self.close_prompt {
                    self.choose_close(!p.tray, cx);
                }
            }
            _ => {}
        }
        cx.stop_propagation();
        window.prevent_default();
    }
}

impl Prompt {
    fn option(&self, tray: bool, cx: &Context<Desktop>) -> Stateful<Div> {
        let selected = self.tray == tray;
        let (id, glyph, title, caption) = if tray {
            (
                "close-tray",
                "minimize",
                "收至系统托盘",
                "下载继续，单击托盘图标即可重新打开",
            )
        } else {
            (
                "close-quit",
                "close",
                "退出程序",
                "停止本次运行，保留任务和下载进度",
            )
        };
        row()
            .id(id)
            .w_full()
            .h(px(64.))
            .px(px(14.))
            .gap(px(12.))
            .rounded(px(14.))
            .border_1()
            .bg(if selected {
                rgba(0xe7f2ffde)
            } else {
                rgba(0xffffff99)
            })
            .border_color(if selected {
                rgba(0x4a92ffb8)
            } else {
                rgba(0xffffffed)
            })
            .child(
                row()
                    .justify_center()
                    .size(px(32.))
                    .rounded(px(10.))
                    .bg(rgba(0xffffffdf))
                    .child(icon(glyph, 17., if selected { BLUE } else { GRAY })),
            )
            .child(
                col()
                    .flex_1()
                    .gap(px(3.))
                    .child(div().font_weight(FontWeight::MEDIUM).child(title))
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(rgb(GRAY))
                            .child(caption),
                    ),
            )
            .child(
                row()
                    .justify_center()
                    .size(px(18.))
                    .rounded_full()
                    .border_1()
                    .border_color(rgb(if selected { BLUE } else { 0x9ab2d3 }))
                    .when(selected, |d| {
                        d.bg(rgb(BLUE)).child(icon("check", 13., WHITE))
                    }),
            )
            .when(!self.saving, |d| {
                d.cursor_pointer()
                    .hover(|d| d.border_color(rgb(0x72abff)))
                    .on_click(cx.listener(move |this, _, _, cx| this.choose_close(tray, cx)))
            })
    }

    pub(super) fn view(&self, cx: &Context<Desktop>) -> AnyElement {
        let label = match (self.saving, self.tray, self.error.is_some()) {
            (true, _, _) => "正在保存…",
            (_, true, _) => "收至托盘",
            (_, false, true) => "仅本次退出",
            _ => "退出程序",
        };
        floating_panel(448.)
            .child(
                col()
                    .px(px(24.))
                    .pt(px(23.))
                    .gap(px(10.))
                    .child(panels::panel_title("info", "关闭窗口时", BLUE))
                    .child(
                        div()
                            .text_size(px(13.))
                            .text_color(rgb(GRAY))
                            .child("记住本次选择，以后可在「设置 → 下载设置」中更改。"),
                    )
                    .child(self.option(true, cx))
                    .child(self.option(false, cx))
                    .when_some(self.error.as_ref(), |d, s| {
                        d.child(
                            div()
                                .text_size(px(12.))
                                .text_color(rgb(RED))
                                .child(s.clone()),
                        )
                    }),
            )
            .child(
                panels::footer()
                    .child(
                        button("cancel-close", "取消", false)
                            .on_click(cx.listener(|this, _, w, cx| this.cancel_close(w, cx))),
                    )
                    .child(
                        button("confirm-close", label, true)
                            .on_click(cx.listener(|this, _, w, cx| this.confirm_close(w, cx))),
                    ),
            )
            .into_any_element()
    }
}
