//! One selection surface for incoming links, including the first one.
use super::*;
use crate::ui::incoming::Offers;
use gpui_component::{scroll::Scrollbar, tooltip::Tooltip};

const ROW_HEIGHT: f32 = 54.;

fn offer_row(form: &Form, offers: &Offers, index: usize, cx: &Context<Desktop>) -> Div {
    let offer = &offers.rows[index];
    let single = offers.rows.len() == 1;
    let magnet = offer.source.starts_with("magnet:");
    let summary = form.magnets.summary(&offer.source);
    let origin = if let Some(choice) = &offer.choice {
        choice.summary.clone()
    } else if summary.is_some() {
        "BT 磁力".to_owned()
    } else {
        offer.origin.clone()
    };
    let (glyph, color, tint) = if offer.media {
        ("play", BLUE, 0xc6e3ffc4)
    } else if magnet {
        ("torrent", 0x7253ce, 0xded7ffc4)
    } else if !offer.receipts.is_empty() {
        ("link", BLUE, 0xc6e3ffc4)
    } else {
        ("file", 0x198584, 0xbdeee9c4)
    };
    // Keep the origin available after the choice summary replaces its line.
    // Never use the URL or the internal variant key as a tooltip.
    let tip = match &offer.choice {
        Some(choice) => format!("{} · {} · {}", offer.name, offer.origin, choice.summary),
        None => offer.name.clone(),
    };
    let toggle = row()
        .id(("offer", index))
        .h_full()
        .flex_1()
        .min_w_0()
        .pl(px(12.))
        .pr(px(if single || magnet || offer.media {
            8.
        } else {
            18.
        }))
        .gap(px(10.))
        .cursor_pointer()
        .hover(|d| d.bg(rgba(0xb6dcff55)))
        .active(|d| d.bg(rgba(0x96c9ff65)))
        .child(check(offer.selected, false))
        .child(
            row()
                .size(px(32.))
                .flex_shrink_0()
                .justify_center()
                .rounded(px(10.))
                .border_1()
                .border_color(rgba(0xffffffdf))
                .bg(glass::tint(150., 0xffffffce, tint))
                .shadow(glass::soft_shadow())
                .child(icon(glyph, 18., color)),
        )
        .child(
            col()
                .min_w_0()
                .flex_1()
                .gap(px(1.))
                .child(
                    filename::line(&offer.name)
                        .w_full()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(rgb(if offer.selected { INK } else { GRAY })),
                )
                .child(
                    options::muted(origin)
                        .w_full()
                        .truncate()
                        .when(offer.choice.is_some(), |d| d.text_color(rgb(0x245cab))),
                ),
        )
        .when(offer.repeated > 1, |d| {
            d.child(
                row()
                    .flex_shrink_0()
                    .h(px(20.))
                    .px(px(7.))
                    .rounded_full()
                    .bg(rgba(0xd7ebffb8))
                    .text_size(px(11.))
                    .text_color(rgb(0x2968b5))
                    .child(format!("合并 {} 条", offer.repeated)),
            )
        })
        .when_some(summary.or_else(|| offer.size.map(bytes)), |d, size| {
            d.child(options::muted(size).flex_shrink_0())
        })
        .tooltip(move |w, cx| filename::tip(&tip, w, cx))
        .on_click(cx.listener(move |this, _, _, cx| this.toggle_offer(index, cx)));

    row()
        .h(px(ROW_HEIGHT))
        .w_full()
        .flex_shrink_0()
        .when(!single && index == offers.cursor, |d| {
            d.bg(glass::tint(112., 0xd3eaff9c, 0xe2f2ff62))
        })
        .when(index + 1 < offers.rows.len() || single, |d| {
            d.border_b_1().border_color(rgba(0x6f9ac924))
        })
        .child(toggle)
        .when(offer.media, |d| {
            let source = offer.source.clone();
            let label = if offer.choice.is_some() {
                "更改画质"
            } else {
                "选择画质"
            };
            d.child(
                row()
                    .id(("select-quality", index))
                    .h(px(28.))
                    .px(px(8.))
                    .mr(px(if single { 2. } else { 14. }))
                    .gap(px(5.))
                    .flex_shrink_0()
                    .rounded(px(8.))
                    .cursor_pointer()
                    .text_size(px(13.))
                    .text_color(rgb(BLUE))
                    .hover(|d| d.bg(rgb(PALE)))
                    .active(|d| d.bg(rgb(0xd6e6fc)))
                    .child(icon("list", 15., BLUE))
                    .child(label)
                    .tooltip(|w, cx| Tooltip::new("选择清晰度和音轨  Enter").build(w, cx))
                    .on_click(
                        cx.listener(move |this, _, w, cx| this.inspect_offer(&source, w, cx)),
                    ),
            )
        })
        .when(magnet, |d| {
            d.child(
                magnet::select_button(&offer.source, index, cx).mr(px(if single {
                    2.
                } else {
                    14.
                })),
            )
        })
        .when(single, |d| {
            d.child(
                row()
                    .id("edit-offer")
                    .w(px(48.))
                    .h(px(28.))
                    .mr(px(14.))
                    .flex_shrink_0()
                    .justify_center()
                    .rounded(px(8.))
                    .cursor_pointer()
                    .text_color(rgb(BLUE))
                    .hover(|d| d.bg(rgb(PALE)))
                    .active(|d| d.bg(rgb(0xd6e6fc)))
                    .child("编辑")
                    .tooltip(|w, cx| Tooltip::new("编辑下载信息  F2").build(w, cx))
                    .on_click(cx.listener(move |this, _, w, cx| this.edit_offer(index, w, cx))),
            )
        })
}

fn offer_list(form: &Form, offers: &Offers, selected: usize, cx: &Context<Desktop>) -> Div {
    let total = offers.rows.len();
    let all = selected > 0 && selected == total;
    let items = col()
        .id("offer-list")
        .size_full()
        .overflow_y_scroll()
        .track_scroll(&offers.scroll)
        .children((0..total).map(|index| offer_row(form, offers, index, cx)))
        .when(total == 1, |d| {
            d.child(
                row()
                    .flex_1()
                    .justify_center()
                    .gap(px(7.))
                    .child(icon("plus", 15., 0x789cc5))
                    .child(options::muted("继续点击下载，新的链接会加入这里")),
            )
        });
    col()
        .mx(px(24.))
        .rounded(px(14.))
        .overflow_hidden()
        .border_1()
        .border_color(rgba(0x7796c238))
        .bg(glass::tint(163., 0xffffffed, 0xf7fbff95))
        .shadow(vec![elevation(0x35639711, 1., 4., -1.)])
        .text_size(px(13.))
        .child(
            row()
                .h(px(38.))
                .pl(px(12.))
                .pr(px(18.))
                .gap(px(10.))
                .rounded_t(px(13.))
                .bg(glass::tint(110., 0xcfe6ff94, 0xe1efff65))
                .child(
                    row()
                        .id("select-all-offers")
                        .gap(px(10.))
                        .h_full()
                        .cursor_pointer()
                        .text_color(rgb(0x364964))
                        .hover(|d| d.text_color(rgb(BLUE)))
                        .child(check(all, selected > 0 && !all))
                        .child("全选")
                        .on_click(cx.listener(move |this, _, _, cx| this.select_offers(!all, cx))),
                )
                .child(div().flex_1())
                .child(
                    div()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(rgb(if selected > 0 { BLUE } else { GRAY }))
                        .child(format!("已选 {selected} 项")),
                )
                .child(div().w(px(1.)).h(px(12.)).bg(rgba(0x6593cc45)))
                .child(options::muted(format!("共 {total} 项"))),
        )
        .child(
            div()
                .relative()
                .w_full()
                .h(px(4. * ROW_HEIGHT))
                .overflow_hidden()
                .child(items)
                .child(Scrollbar::vertical(&offers.scroll)),
        )
}

impl Desktop {
    pub(super) fn incoming_view(
        &self,
        form: &Form,
        offers: &Offers,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Fields::New { paused, .. } = &form.fields else {
            return div().into_any_element();
        };
        let selected = offers.rows.iter().filter(|o| o.selected).count();
        let enabled = selected > 0 && self.online && !self.busy && form.pending.is_none();
        let action = if form.pending.is_some() {
            "处理中…"
        } else if *paused {
            "添加任务"
        } else {
            "立即下载"
        };
        let error = form
            .error
            .as_deref()
            .map(panels::error_summary)
            .or_else(|| (!self.online).then(|| "下载引擎未就绪，请稍后再试".to_owned()));
        let status = if let Some(error) = error {
            row()
                .gap(px(6.))
                .flex_1()
                .min_w_0()
                .child(icon("alert", 15., RED))
                .child(
                    options::muted(error)
                        .text_color(rgb(0xbf354b))
                        .min_w_0()
                        .flex_1()
                        .line_clamp(2),
                )
        } else {
            let browser = offers.rows.iter().any(|o| !o.receipts.is_empty());
            let sizes = offers
                .rows
                .iter()
                .filter(|o| o.selected)
                .map(|o| form.magnets.offered_size(o));
            let space = form.free_space.map(|free| space_hint(free, sizes));
            col()
                .flex_1()
                .min_w_0()
                .gap(px(2.))
                .when_some(space, |d, (hint, short)| {
                    d.child(
                        options::muted(hint)
                            .text_color(rgb(if short { RED } else { GRAY }))
                            .text_size(px(12.))
                            .line_height(px(17.))
                            .truncate(),
                    )
                })
                .when(browser, |d| {
                    d.child(
                        options::muted("未勾选的浏览器下载将由浏览器处理")
                            .text_size(px(12.))
                            .line_height(px(17.))
                            .truncate(),
                    )
                })
        };

        floating_panel(572.)
            .h(px(468.))
            .child(
                row()
                    .h(px(62.))
                    .px(px(24.))
                    .child(panels::panel_title("download", "新建下载", BLUE).flex_1())
                    .child(
                        row()
                            .id("close-form")
                            .size(px(30.))
                            .rounded_full()
                            .bg(glass::clear())
                            .shadow(vec![elevation(0x224c7920, 1., 5., -1.)])
                            .justify_center()
                            .cursor_pointer()
                            .hover(|d| d.bg(rgb(PALE)))
                            .active(|d| d.bg(rgb(0xd6e6fc)))
                            .child(icon("close", 17., GRAY))
                            .on_click(cx.listener(|this, _, w, cx| this.dismiss(w, cx))),
                    ),
            )
            .child(offer_list(form, offers, selected, cx))
            .child(
                row().mt(px(16.)).pl(px(37.)).h(px(30.)).child(
                    row()
                        .id("start-now")
                        .h_full()
                        .gap(px(8.))
                        .cursor_pointer()
                        .text_size(px(13.))
                        .text_color(rgb(0x425370))
                        .hover(|d| d.text_color(rgb(BLUE)))
                        .child(self.switch(!*paused))
                        .child("添加后立即下载")
                        .on_click(cx.listener(|this, _, _, cx| {
                            if let Some(Form {
                                fields: Fields::New { paused, .. },
                                pending: None,
                                ..
                            }) = &mut this.form
                            {
                                *paused = !*paused;
                                cx.notify();
                            }
                        })),
                ),
            )
            .child(
                self.directory_row("保存到", &form.directory, cx)
                    .h(px(36.))
                    .mt(px(4.))
                    .mx(px(24.)),
            )
            .child(
                panels::footer()
                    .h(px(62.))
                    .child(status)
                    .child(
                        button("cancel-form", "取消", false)
                            .w(px(70.))
                            .on_click(cx.listener(|this, _, w, cx| this.dismiss(w, cx))),
                    )
                    .child(
                        button("submit-form", action, true)
                            .w(px(104.))
                            .when(!enabled, |d| d.opacity(0.5).cursor_default())
                            .when(enabled, |d| {
                                d.on_click(cx.listener(|this, _, _, cx| this.submit_form(cx)))
                            }),
                    ),
            )
            .when(form.pending.is_some(), |d| {
                d.child(div().absolute().inset_0().occlude())
            })
            .into_any_element()
    }
}
