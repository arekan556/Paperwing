use super::*;
use anyhow::{Result, ensure};

pub(super) struct Editor {
    pub(super) gid: String,
    name: String,
    input: Entity<InputState>,
    pub(super) error: Option<String>,
}

fn new_link(text: &str) -> Result<String> {
    let url = url::Url::parse(text.trim())?;
    ensure!(
        matches!(url.scheme(), "https" | "http")
            && url.host().is_some()
            && url.username().is_empty()
            && url.password().is_none()
            && !url.path().to_lowercase().ends_with(".m3u8")
            && !text.trim().contains(char::is_whitespace),
        "请输入一条不含账号或密码的 HTTP 或 HTTPS 直链"
    );
    Ok(url.into())
}

impl Desktop {
    pub(super) fn edit_source(&mut self, task: &Task, window: &mut Window, cx: &mut Context<Self>) {
        let input =
            cx.new(|cx| InputState::new(window, cx).placeholder("粘贴新的 HTTP 或 HTTPS 下载链接"));
        self.details = None;
        cx.focus_view(&input, window);
        self.source_edit = Some(Editor {
            gid: task.gid.clone(),
            name: task.name.clone(),
            input,
            error: None,
        });
    }

    pub(super) fn change_source(&mut self, cx: &mut Context<Self>) {
        if !self.online || self.busy {
            return;
        }
        let Some(edit) = &mut self.source_edit else {
            return;
        };
        let gid = edit.gid.clone();
        let source = match new_link(&edit.input.read(cx).value()) {
            Ok(url) => url,
            Err(_) => {
                edit.error = Some("请输入一条有效的 HTTP 或 HTTPS 文件直链".into());
                cx.notify();
                return;
            }
        };
        edit.error = None;
        self.dispatch(Command::ChangeSource { gid, source }, cx);
    }

    pub(super) fn source_view(&self, cx: &Context<Self>) -> AnyElement {
        let Some(edit) = &self.source_edit else {
            return div().into_any_element();
        };
        let enabled = self.online && !self.busy;
        let note = "文件名和保存目录不变。验证会访问新地址，一次性链接可能会失效。只有来源和内容都匹配时才会保留断点，否则下次下载将从头开始。";
        floating_panel(510.)
            .child(
                panels::panel_title("link", "更换下载链接", BLUE)
                    .px(px(24.))
                    .h(px(74.)),
            )
            .child(
                col()
                    .gap(px(12.))
                    .px(px(24.))
                    .pb(px(20.))
                    .child(
                        div()
                            .font_weight(FontWeight::MEDIUM)
                            .truncate()
                            .child(edit.name.clone()),
                    )
                    .child(forms::form_input(&edit.input))
                    .when_some(edit.error.clone(), |d, error| {
                        d.child(
                            row()
                                .gap(px(6.))
                                .text_color(rgb(RED))
                                .text_size(px(13.))
                                .child(icon("alert", 15., RED))
                                .child(div().flex_1().line_clamp(3).child(error)),
                        )
                    })
                    .child(
                        div()
                            .text_color(rgb(0x586b87))
                            .line_height(px(21.))
                            .text_size(px(13.))
                            .child(note),
                    ),
            )
            .child(
                panels::footer()
                    .child(
                        button(
                            "source-cancel",
                            if self.busy { "关闭" } else { "取消" },
                            false,
                        )
                        .on_click(cx.listener(|this, _, w, cx| this.dismiss(w, cx))),
                    )
                    .child(
                        button(
                            "source-save",
                            if self.busy {
                                "正在验证…"
                            } else {
                                "验证并更换"
                            },
                            true,
                        )
                        .when(!enabled, |d| d.opacity(0.55).cursor_default())
                        .when(enabled, |d| {
                            d.on_click(cx.listener(|this, _, _, cx| this.change_source(cx)))
                        }),
                    ),
            )
            .into_any_element()
    }
}

#[::core::prelude::v1::test]
fn source_edits_only_accept_one_ordinary_url() {
    assert!(new_link("https://example.invalid/file.zip?x=2").is_ok());
    for raw in [
        "https://x/stream.m3u8?key=s",
        "file:///tmp/file",
        "http://a@b/f",
        "https://a/ https://b",
    ] {
        assert!(new_link(raw).is_err());
    }
}
