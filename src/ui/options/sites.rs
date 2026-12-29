//! The editor is local to the settings draft. An unfinished rule participates
//! in validation even when the user presses Save from a different page.
use super::*;
use crate::site_rules::{self, Rule};

pub(super) struct RuleForm {
    index: Option<usize>,
    domain: Field,
    tasks: Field,
    connections: Field,
    limit: Field,
}

impl RuleForm {
    pub(super) fn apply(&self, list: &mut Vec<Rule>, cx: &App) -> Result<()> {
        let value = |f: &Field| f.read(cx).value().trim().to_owned();
        let n = |f: &Field, label: &str| {
            value(f)
                .parse::<u32>()
                .with_context(|| format!("{label}需要输入整数"))
        };
        let rule = Rule {
            host: site_rules::normalize(&value(&self.domain))?,
            concurrent: n(&self.tasks, "同时下载数")?,
            connections: n(&self.connections, "连接数")?,
            limit: u64::from(n(&self.limit, "站点限速")?) * 1024,
        };
        let mut next = list.clone();
        if let Some(i) = self.index {
            *next.get_mut(i).context("规则已变化，请重新编辑")? = rule;
        } else {
            next.push(rule);
        }
        site_rules::validate(&next)?;
        *list = next;
        Ok(())
    }
}

impl Desktop {
    fn edit_site(&mut self, index: Option<usize>, w: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let Some(e) = &self.options else { return };
        let old = index.and_then(|i| e.draft.sites.get(i));
        let mut field = |text, hint| self.field(text, hint, false, w, cx);
        let form = RuleForm {
            index,
            domain: field(
                old.map_or_else(String::new, |r| r.host.clone()),
                "例如 example.org 或粘贴网页地址",
            ),
            tasks: field(old.map_or(2, |r| r.concurrent).to_string(), "1–32"),
            connections: field(old.map_or(4, |r| r.connections).to_string(), "1–16"),
            limit: field(old.map_or(0, |r| r.limit / 1024).to_string(), "0"),
        };
        cx.focus_view(&form.domain, w);
        if let Some(e) = &mut self.options {
            e.site_form = Some(form);
            e.note = None;
        }
        cx.notify();
    }

    fn apply_site(&mut self, keep: bool, w: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let Some(e) = &mut self.options else {
            return;
        };
        if keep
            && let Some(f) = &e.site_form
            && let Err(err) = f.apply(&mut e.draft.sites, cx)
        {
            e.note = Some((format!("{err:#}"), true));
            cx.notify();
            return;
        }
        self.focus.focus(w);
        if let Some(f) = &mut self.form {
            f.error = None;
        }
        e.note = None;
        e.site_form = None;
        cx.notify();
    }

    pub(in crate::ui) fn dismiss_site_editor(
        &mut self,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self
            .options
            .as_ref()
            .is_some_and(|e| e.page == Page::Sites && e.site_form.is_some())
        {
            self.apply_site(false, w, cx);
            return true;
        }
        false
    }

    pub(super) fn site_options(&self, e: &Editor, cx: &Context<Self>) -> Div {
        if let Some(f) = &e.site_form {
            return inner()
                .gap(px(17.))
                .child(
                    col()
                        .gap(px(7.))
                        .child(
                            div()
                                .font_weight(FontWeight::MEDIUM)
                                .child(if f.index.is_some() {
                                    "编辑站点"
                                } else {
                                    "新增站点"
                                }),
                        )
                        .child(form_input(&f.domain)),
                )
                .child(
                    row()
                        .gap(px(10.))
                        .child(number_field("同时下载数", "1–32", &f.tasks))
                        .child(number_field("单任务连接数", "1–16", &f.connections))
                        .child(number_field("站点总限速", "KB/s", &f.limit)),
                )
                .child(muted(
                    "只保留域名或 IP 地址。填 0 表示不额外限速，所有任务仍遵守全局上限。",
                ))
                .child(
                    row()
                        .justify_end()
                        .gap(px(8.))
                        .child(
                            minor("cancel-site", "返回").on_click(
                                cx.listener(|this, _, w, cx| this.apply_site(false, w, cx)),
                            ),
                        )
                        .child(
                            minor("apply-site", "应用到列表").on_click(
                                cx.listener(|this, _, w, cx| this.apply_site(true, w, cx)),
                            ),
                        ),
                );
        }
        let empty = e.draft.sites.is_empty();
        let mut list = col().id("site-list").h(px(203.)).overflow_y_scroll();
        for (i, rule) in e.draft.sites.iter().enumerate() {
            let limit = if rule.limit == 0 {
                "沿用全局限速".to_owned()
            } else {
                format!("{} KB/s", rule.limit / 1024)
            };
            list = list.child(
                row()
                    .id(("site-rule", i))
                    .flex_shrink_0()
                    .gap(px(10.))
                    .h(px(64.))
                    .child(
                        col()
                            .gap(px(3.))
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .truncate()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(rule.host.clone()),
                            )
                            .child(muted(format!(
                                "{} 个任务  ·  每项 {} 连接  ·  {limit}",
                                rule.concurrent, rule.connections
                            ))),
                    )
                    .child(minor("site-edit", "编辑").on_click(
                        cx.listener(move |this, _, w, cx| this.edit_site(Some(i), w, cx)),
                    ))
                    .child(minor("site-remove", "移除").on_click(cx.listener(
                        move |this, _, _, cx| {
                            if let Some(o) = &mut this.options
                                && !this.busy
                                && i < o.draft.sites.len()
                            {
                                o.draft.sites.remove(i);
                                o.note = Some(("保存设置后移除，取消可恢复".to_string(), false));
                                if let Some(f) = &mut this.form {
                                    f.error = None;
                                }
                                cx.notify();
                            }
                        },
                    ))),
            );
            if i + 1 < e.draft.sites.len() {
                list = list.child(separator().flex_shrink_0());
            }
        }
        inner()
            .child(
                row()
                    .justify_between()
                    .child(muted(format!(
                        "{} / {} 个站点",
                        e.draft.sites.len(),
                        site_rules::MAX_RULES
                    )))
                    .child(
                        minor("add-site", "添加站点")
                            .when(e.draft.sites.len() < site_rules::MAX_RULES, |d| {
                                d.on_click(
                                    cx.listener(|this, _, w, cx| this.edit_site(None, w, cx)),
                                )
                            })
                            .when(e.draft.sites.len() >= site_rules::MAX_RULES, |d| {
                                d.opacity(0.5).cursor_default()
                            }),
                    ),
            )
            .child(group().child(if empty {
                col()
                    .h(px(203.))
                    .justify_center()
                    .items_center()
                    .gap(px(9.))
                    .child(icon("speed", 29., BLUE))
                    .child(
                        div()
                            .font_weight(FontWeight::MEDIUM)
                            .child("所有站点沿用全局设置"),
                    )
                    .child(muted("可以为限制并发的站点单独设置更少的连接。"))
                    .into_any_element()
            } else {
                list.into_any_element()
            }))
            .child(muted(
                "保存后，站点限速和 HTTP 分段连接上限即时更新。同时下载数和 HLS、DASH 分片并发上限在任务开始或恢复时生效。",
            ))
    }
}
