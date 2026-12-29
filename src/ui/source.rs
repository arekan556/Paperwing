use super::*;
use anyhow::{Result, ensure};

pub(super) struct Editor {
    pub(super) gid: String,
    name: String,
    input: Entity<InputState>,
    conflict: Option<Conflict>,
    pub(super) error: Option<String>,
}

struct Conflict {
    source: String,
    reason: String,
    done: u64,
    total: Option<u64>,
}

impl Conflict {
    fn matches(&self, text: &str) -> bool {
        new_link(text).is_ok_and(|source| source == self.source)
    }

    fn warning(&self, same_source: bool) -> String {
        let saved = if self.done == 0 {
            "原进度无法核实".into()
        } else {
            format!("已下载 {}", bytes(self.done))
        };
        let cost = self.total.map_or_else(
            || "需重新下载的大小未知".into(),
            |size| format!("需重新下载 {}", bytes(size)),
        );
        let copy = if same_source {
            "另存副本会在原目录的“副本”子目录中新建任务"
        } else {
            "另存副本会在原目录新建独立任务"
        };
        format!(
            "{}。{saved}，{cost}。\n{copy}，保留原任务。从头下载会清除原断点和临时文件。",
            self.reason
        )
    }
}

fn new_link(text: &str) -> Result<String> {
    let url = url::Url::parse(text.trim())?;
    ensure!(
        matches!(url.scheme(), "https" | "http")
            && url.host().is_some()
            && url.username().is_empty()
            && url.password().is_none()
            && !crate::engine::http::is_media(url.as_str())
            && !text.trim().contains(char::is_whitespace),
        "请输入一条不含账号或密码的 HTTP 或 HTTPS 直链"
    );
    Ok(url.into())
}

fn copy_submission(task: &Task, source: &str) -> Result<Vec<crate::model::Submission>> {
    let Some(directory) = task.path.parent() else {
        anyhow::bail!("原任务保存目录无效");
    };
    // Same-source jobs cannot share a directory. A failed task no longer
    // reserves its name, so use an explicit copy name even for another URL.
    if source == task.source {
        parse_submissions(source, &directory.join("副本"), &task.name, false)
    } else {
        parse_submissions(source, directory, &format!("副本 - {}", task.name), false)
    }
}

impl Desktop {
    pub(super) fn edit_source(&mut self, task: &Task, window: &mut Window, cx: &mut Context<Self>) {
        let input =
            cx.new(|cx| InputState::new(window, cx).placeholder("粘贴新的 HTTP 或 HTTPS 下载链接"));
        cx.subscribe(&input, |this, field, event, cx| {
            if matches!(event, InputEvent::Change)
                && let Some(edit) = this.source_edit.as_mut().filter(|edit| edit.input == field)
            {
                edit.error = None;
                edit.conflict = None;
                this.refreshing = None;
                cx.notify();
            }
        })
        .detach();
        self.details = None;
        self.refreshing = None;
        cx.focus_view(&input, window);
        self.source_edit = Some(Editor {
            gid: task.gid.clone(),
            name: task.name.clone(),
            input,
            conflict: None,
            error: None,
        });
    }

    fn arm_refresh(&mut self, gid: String, cx: &mut Context<Self>) {
        if !self.online || self.busy {
            return;
        }
        let Some(edit) = self.source_edit.as_mut().filter(|edit| edit.gid == gid) else {
            return;
        };
        edit.error = None;
        self.refreshing = (self.refreshing.as_ref() != Some(&gid)).then_some(gid);
        cx.notify();
    }

    pub(super) fn offer_refresh(
        &mut self,
        gid: &str,
        source: &str,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(edit) = self.source_edit.as_mut().filter(|e| e.gid == gid) else {
            return false;
        };
        let Ok(source) = new_link(source) else {
            return false;
        };
        if self.busy {
            return false;
        }
        edit.conflict = None;
        edit.error = None;
        edit.input
            .update(cx, |input, cx| input.set_value(source, w, cx));
        cx.focus_view(&edit.input, w);
        cx.notify();
        true
    }

    pub(super) fn source_conflict(
        &mut self,
        gid: String,
        source: String,
        reason: String,
        done: u64,
        total: Option<u64>,
        cx: &mut Context<Self>,
    ) {
        if let Some(edit) = self.source_edit.as_mut().filter(|e| e.gid == gid)
            && new_link(&edit.input.read(cx).value()).is_ok_and(|value| value == source)
        {
            edit.conflict = Some(Conflict {
                source,
                reason,
                done,
                total,
            });
            edit.error = None;
            cx.notify();
        } else {
            self.message(format!("{reason}。已保留原链接和断点"), true, cx);
        }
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
        edit.conflict = None;
        self.refreshing = None;
        self.dispatch(
            Command::ChangeSource {
                gid,
                source,
                restart: false,
            },
            cx,
        );
    }

    fn resolve_conflict(&mut self, copy: bool, w: &mut Window, cx: &mut Context<Self>) {
        if !self.online || self.busy {
            return;
        }
        let Some(edit) = &mut self.source_edit else {
            return;
        };
        let Some(conflict) = edit.conflict.as_ref() else {
            return;
        };
        if !conflict.matches(&edit.input.read(cx).value()) {
            edit.conflict = None;
            edit.error = Some("链接已修改，请重新验证".into());
            cx.notify();
            return;
        }
        let Some(task) = self.store.tasks().iter().find(|task| {
            task.gid == edit.gid && matches!(task.status, Status::Paused | Status::Error)
        }) else {
            edit.error = Some("任务状态已变化，请关闭窗口后重试".into());
            cx.notify();
            return;
        };
        if copy {
            match copy_submission(task, &conflict.source) {
                Ok(batch) => {
                    if self.dispatch(Command::Add(batch), cx) {
                        self.dismiss_now(w, cx);
                    }
                }
                Err(error) => self.message(error.to_string(), true, cx),
            }
        } else {
            let command = Command::ChangeSource {
                gid: edit.gid.clone(),
                source: conflict.source.clone(),
                restart: true,
            };
            edit.conflict = None;
            self.dispatch(command, cx);
        }
    }

    fn conflict_footer(&self, enabled: bool, cx: &Context<Self>) -> Div {
        panels::footer()
            .child(
                button("source-restart", "确认从头下载", false)
                    .text_color(rgb(RED))
                    .when(!enabled, |d| d.opacity(0.55).cursor_default())
                    .when(enabled, |d| {
                        d.on_click(
                            cx.listener(|this, _, w, cx| this.resolve_conflict(false, w, cx)),
                        )
                    }),
            )
            .child(
                button("source-copy", "另存副本", false)
                    .when(!enabled, |d| d.opacity(0.55).cursor_default())
                    .when(enabled, |d| {
                        d.on_click(cx.listener(|this, _, w, cx| this.resolve_conflict(true, w, cx)))
                    }),
            )
            .child(
                button("source-keep", "保留断点", true)
                    .on_click(cx.listener(|this, _, w, cx| this.dismiss(w, cx))),
            )
    }

    pub(super) fn source_view(&self, cx: &Context<Self>) -> AnyElement {
        let Some(edit) = &self.source_edit else {
            return div().into_any_element();
        };
        let enabled = self.online && !self.busy;
        let task = self.store.tasks().iter().find(|task| task.gid == edit.gid);
        let refreshing = self.refreshing.as_ref() == Some(&edit.gid);
        let conflict = edit.conflict.as_ref();
        let note = if let Some(warning) = conflict {
            warning.warning(task.is_some_and(|t| t.source == warning.source))
        } else if refreshing {
            "请用浏览器扩展发送一条同名的公开 HTTPS 直链。收到后只会填入上方输入框，请核对后再验证。".to_owned()
        } else {
            "保留原文件名和保存目录。验证会访问链接，一次性链接可能失效。无法安全续传时，会先请你确认。".to_owned()
        };
        floating_panel(540.)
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
                        filename::label("source-name", &edit.name)
                            .w_full()
                            .font_weight(FontWeight::MEDIUM)
                            .flex_shrink_0(),
                    )
                    .child(forms::form_input(&edit.input))
                    .when(conflict.is_none(), |d| {
                        let target = edit.gid.clone();
                        d.child(
                            row()
                                .gap(px(10.))
                                .child(
                                    button(
                                        "source-browser",
                                        if refreshing {
                                            "取消等待"
                                        } else {
                                            "从浏览器获取新链接"
                                        },
                                        false,
                                    )
                                    .when(!enabled, |d| d.opacity(0.55).cursor_default())
                                    .when(enabled, |d| {
                                        d.on_click(cx.listener(move |this, _, _, cx| {
                                            this.arm_refresh(target.clone(), cx);
                                        }))
                                    }),
                                )
                                .when_some(
                                    task.filter(|t| t.done > 0 || t.error.contains("断点")),
                                    |d, task| {
                                        let gid = edit.gid.clone();
                                        let source = task.source.clone();
                                        d.child(
                                            button("source-original", "验证原链接", false)
                                                .when(!enabled, |d| {
                                                    d.opacity(0.55).cursor_default()
                                                })
                                                .when(enabled, |d| {
                                                    d.on_click(cx.listener(
                                                        move |this, _, w, cx| {
                                                            if this
                                                                .offer_refresh(&gid, &source, w, cx)
                                                            {
                                                                this.change_source(cx);
                                                            }
                                                        },
                                                    ))
                                                }),
                                        )
                                    },
                                ),
                        )
                    })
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
                            .text_color(rgb(if conflict.is_some() { INK } else { 0x586b87 }))
                            .line_height(px(21.))
                            .text_size(px(13.))
                            .child(note),
                    ),
            )
            .child(if conflict.is_some() {
                self.conflict_footer(enabled, cx)
            } else {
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
                    )
            })
            .into_any_element()
    }
}

#[::core::prelude::v1::test]
fn source_edits_only_accept_one_ordinary_url() {
    assert!(new_link("https://example.invalid/file.zip?x=2").is_ok());
    for raw in [
        "https://x/stream.m3u8?key=s",
        "https://x/stream.MPD?key=s",
        "file:///tmp/file",
        "http://a@b/f",
        "https://a/ https://b",
    ] {
        assert!(new_link(raw).is_err());
    }
}

#[::core::prelude::v1::test]
fn checkpoint_guard_confirmation_is_bound_to_the_verified_url() {
    let mut conflict = Conflict {
        source: "https://x/file?token=first".into(),
        reason: "服务器不支持续传".into(),
        done: 900,
        total: Some(1000),
    };
    assert!(conflict.matches("https://x/file?token=first"));
    assert!(!conflict.matches("https://x/file?token=second"));
    let note = conflict.warning(false);
    assert!(note.contains("900 B") && note.contains("1000 B"));
    assert!(!note.contains("token"));
    conflict.total = None;
    conflict.done = 0;
    let note = conflict.warning(true);
    assert!(note.contains("未知") && !note.contains("0 B"));
}

#[::core::prelude::v1::test]
fn checkpoint_guard_copies_preserve_the_original_path_and_extension() -> Result<()> {
    let folder = std::env::temp_dir();
    let task = Task {
        source: "https://x/original".into(),
        name: "文档.tar.gz".into(),
        path: folder.join("文档.tar.gz"),
        ..Task::default()
    };
    let same = copy_submission(&task, &task.source)?.remove(0);
    assert_eq!(same.directory, folder.join("副本"));
    assert_eq!(same.filename.as_deref(), Some(task.name.as_str()));
    let another = copy_submission(&task, "https://x/replacement")?.remove(0);
    assert_eq!(another.directory, folder);
    assert_eq!(another.filename.as_deref(), Some("副本 - 文档.tar.gz"));
    assert!(!another.paused);
    Ok(())
}
