//! The native window frame, search and navigation rail.
use super::motion::{Frame, Hot};
use super::*;
use gpui_component::tooltip::Tooltip;

pub(super) const SIDEBAR: f32 = 192.;
const MUTED: u32 = 0x455e7e;

fn nav_icon(tab: Tab) -> Option<(&'static str, Hot)> {
    match tab {
        Tab::All => Some(("all", Hot::All)),
        Tab::Downloading => Some(("down-circle", Hot::Downloads)),
        Tab::Finished => Some(("check-circle", Hot::Complete)),
        Tab::Trash => Some(("trash", Hot::Trash)),
        Tab::Category(_) => None,
    }
}

fn caption(name: &'static str, area: WindowControlArea) -> Stateful<Div> {
    row()
        .id(name)
        .w(px(43.))
        .h(px(34.))
        .justify_center()
        .window_control_area(area)
        .rounded(px(8.))
        .hover(move |d| {
            if name == "close" {
                d.bg(rgb(0xffdbdf))
            } else {
                d.bg(rgba(0xffffffb3))
            }
        })
        .child(icon(name, 16., 0x334e72))
}

impl Desktop {
    pub(super) fn title(&self, f: &Frame, window: &Window, cx: &mut Context<Self>) -> Div {
        let drag = || row().h_full().window_control_area(WindowControlArea::Drag);
        let focus = f.focus;
        let gear = f.heat(Hot::Preferences);
        let stroke = rgb(0xffffff).blend(Rgba {
            a: focus,
            ..rgb(0x83b4ff)
        });
        row()
            .w_full()
            .h(px(58.))
            .flex_shrink_0()
            .text_color(rgb(INK))
            .child(
                drag()
                    .min_w(px(243.))
                    .pl(px(18.))
                    .gap(px(10.))
                    .child(artwork("app.png").size(px(41.)))
                    .child(
                        div()
                            .when(cfg!(windows), |title| title.font_family("Segoe UI"))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_size(px(18.))
                            .whitespace_nowrap()
                            .child(crate::TITLE),
                    ),
            )
            .child(drag().flex_1())
            .child(
                row()
                    .w(px(246. + 48. * focus))
                    .h(px(34.))
                    .pl(px(12.))
                    .pr(px(8.))
                    .gap(px(4.))
                    .rounded_full()
                    .relative()
                    .bg(glass::tint(155., 0xffffffdf, 0xf1f9ff8f))
                    .when(focus > 0., |d| {
                        d.bg(Rgba {
                            a: 0.7 + focus * 0.27,
                            ..rgb(WHITE)
                        })
                    })
                    .child(glass::rim(17., 0.76))
                    .border_1()
                    .border_color(stroke)
                    .shadow(glass::soft_shadow())
                    .child(icon(
                        "search",
                        16.,
                        if focus > 0.5 { BLUE } else { 0x597799 },
                    ))
                    .child(
                        div().flex_1().min_w_0().text_color(rgb(INK)).child(
                            Input::new(&self.search)
                                .appearance(false)
                                .bordered(false)
                                .focus_bordered(false),
                        ),
                    )
                    .when(self.list.query.is_empty() && focus < 1., |d| {
                        d.child(
                            row()
                                .h(px(20.))
                                .px(px(6.))
                                .rounded_full()
                                .bg(rgba(0xe4edfb9e))
                                .text_color(rgb(0x69819f))
                                .text_size(px(11.))
                                .font_family("Segoe UI")
                                .opacity(1. - focus)
                                .child("Ctrl F"),
                        )
                    })
                    .when(!self.list.query.is_empty(), |d| {
                        d.child(
                            row()
                                .id("reset-query")
                                .cursor_pointer()
                                .justify_center()
                                .size(px(20.))
                                .rounded_full()
                                .hover(|d| d.bg(rgb(PALE)))
                                .child(icon("close", 14., GRAY))
                                .on_click(
                                    cx.listener(|this, _, w, cx| {
                                        this.set_tab(this.list.tab, w, cx)
                                    }),
                                ),
                        )
                    }),
            )
            .child(drag().w(px(14.)))
            .child(
                watch(row().id("preferences"), Hot::Preferences, cx)
                    .size(px(34.))
                    .relative()
                    .rounded_full()
                    .shadow(glass::soft_shadow())
                    .border_1()
                    .border_color(rgba(0xffffffb9))
                    .child(glass::rim(16., 0.81))
                    .justify_center()
                    .cursor_pointer()
                    .bg(Rgba {
                        a: 0.49 + 0.44 * gear,
                        ..rgb(WHITE)
                    })
                    .when(!self.modal(), |d| {
                        d.tooltip(|w, cx| Tooltip::new("设置").build(w, cx))
                    })
                    .child(
                        icon("settings", 19., MUTED)
                            .with_transformation(Transformation::rotate(radians(0.81 * gear))),
                    )
                    .on_click(cx.listener(|this, _, w, cx| this.open_settings(w, cx))),
            )
            .when(cfg!(windows), |d| {
                d.child(div().bg(rgba(0x5e7cab42)).h(px(15.)).w(px(1.)).mx(px(10.)))
                    .child(
                        caption("minimize", WindowControlArea::Min)
                            .when(!self.modal(), |d| {
                                d.tooltip(|w, cx| Tooltip::new("最小化到任务栏").build(w, cx))
                            })
                            .on_click(|_, w, cx| {
                                cx.stop_propagation();
                                #[cfg(windows)]
                                crate::tray::request_minimize(w);
                                #[cfg(not(windows))]
                                w.minimize_window();
                            }),
                    )
                    .child(
                        caption(
                            if window.is_maximized() {
                                "restore"
                            } else {
                                "maximize"
                            },
                            WindowControlArea::Max,
                        )
                        .on_click(|_, w, _| w.zoom_window()),
                    )
                    .child(
                        caption("close", WindowControlArea::Close).on_click(|_, w, cx| {
                            cx.stop_propagation();
                            #[cfg(windows)]
                            crate::tray::request_close(w);
                            #[cfg(not(windows))]
                            w.remove_window();
                        }),
                    )
            })
            .child(div().w(px(8.)))
    }

    pub(super) fn navigation(&self, f: &Frame, cx: &mut Context<Self>) -> Div {
        let tasks = self.store.tasks();
        let create = f.heat(Hot::Create);
        let nav_heat = nav_icon(self.list.tab).map_or(0., |(_, target)| f.heat(target));
        let nav = col()
            .relative()
            .w_full()
            .gap(px(glass::GAP))
            .when(!matches!(self.list.tab, Tab::Category(_)), |d| {
                d.child(glass::selection(
                    f.rail,
                    f.travel,
                    nav_heat,
                    glass::frost(self.transparency()),
                ))
            })
            .children(
                Tab::PRIMARY
                    .into_iter()
                    .enumerate()
                    .filter_map(|(index, tab)| {
                        let (glyph, target) = nav_icon(tab)?;
                        let current = self.list.tab == tab;
                        let color = if current { 0x0759d6 } else { MUTED };
                        let count = tab.count(tasks);
                        let heat = f.heat(target);
                        let focus = (1. - (f.rail - index as f32).abs()).max(0.);
                        let scale = 1. + 0.065 * heat + 0.075 * focus;
                        let item = watch(row().id(glyph), target, cx)
                            .gap(px(11.))
                            .px(px(15.))
                            .h(px(glass::ROW_HEIGHT))
                            .rounded(px(12.))
                            .cursor_pointer()
                            .text_color(rgb(color))
                            .text_size(px(14.))
                            .when(current, |d| d.font_weight(FontWeight::SEMIBOLD))
                            .when(!current, |d| {
                                d.bg(Rgba {
                                    a: 0.39 * heat,
                                    ..rgb(WHITE)
                                })
                            })
                            .child(
                                icon(glyph, 19., color)
                                    .with_transformation(Transformation::scale(size(scale, scale))),
                            )
                            .child(tab.label())
                            .child(div().flex_1())
                            .when(count > 0, |d| {
                                d.child(
                                    row()
                                        .min_w(px(21.))
                                        .px(px(5.))
                                        .h(px(20.))
                                        .justify_center()
                                        .rounded(px(7.))
                                        .text_size(px(12.))
                                        .bg(if current {
                                            rgba(0xffffff9e)
                                        } else {
                                            rgba(0x4773a80e)
                                        })
                                        .child(count.to_string()),
                                )
                            })
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.set_tab(tab, window, cx)
                            }));
                        Some(item)
                    }),
            );
        let categories = [
            (Category::Video, "video.svg"),
            (Category::Music, "music.svg"),
            (Category::Archive, "archive.svg"),
            (Category::Document, "document.svg"),
            (Category::Program, "program.svg"),
            (Category::Other, "other.svg"),
        ];
        let mut present = [false; 6];
        for task in tasks.iter().filter(|t| t.status != Status::Removed) {
            present[task.category() as usize] = true;
            if present.iter().all(|p| *p) {
                break;
            }
        }
        let any = present.contains(&true) || matches!(self.list.tab, Tab::Category(_));

        col()
            .relative()
            .w(px(SIDEBAR))
            .h_full()
            .flex_shrink_0()
            .when(self.transparency() < 100, |d| {
                let frost = glass::frost(self.transparency());
                d.child(glass::backdrop(frost, 34., 0.)).child(
                    div()
                        .absolute()
                        .inset_0()
                        .bg(glass::tint(170., 0xffffff63, 0xd4ebff69).opacity(frost)),
                )
            })
            .child(
                col()
                    .id("side-nav")
                    .size_full()
                    .pt(px(18.))
                    .px(px(14.))
                    .overflow_y_scroll()
                    .child(
                        watch(row().id("new-task"), Hot::Create, cx)
                            .justify_center()
                            .gap(px(7.))
                            .relative()
                            .bg(glass::accent())
                            .border_1()
                            .border_color(rgba(0x0964ff52))
                            .child(glass::rim(21., 0.72))
                            .h(px(44.))
                            .mx(px(2.))
                            .flex_shrink_0()
                            .rounded_full()
                            .shadow(vec![
                                elevation(0x1976fc3c, 6. + 2. * create, 15. + 5. * create, -3.),
                                elevation(0x135cef19, 2., 4., -1.),
                            ])
                            .cursor_pointer()
                            .text_color(rgb(WHITE))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_size(px(15.))
                            .active(|d| d.bg(rgb(0x1155e1)).shadow(vec![]))
                            .child(icon("plus", 20., WHITE).with_transformation(
                                Transformation::rotate(radians(
                                    std::f32::consts::FRAC_PI_2 * create,
                                )),
                            ))
                            .child("新建下载")
                            .when(!self.modal(), |d| {
                                d.tooltip(|w, cx| Tooltip::new("新建下载  Ctrl+N").build(w, cx))
                            })
                            .on_click(
                                cx.listener(|this, _, w, cx| this.open_new(String::new(), w, cx)),
                            ),
                    )
                    .child(div().h(px(23.)).flex_shrink_0())
                    .child(nav.flex_shrink_0())
                    .when(any, |d| {
                        d.child(div().h(px(1.)).mx(px(12.)).mt(px(18.)).bg(rgba(0x6d93be33)))
                            .child(
                                div()
                                    .text_color(rgb(GRAY))
                                    .text_size(px(12.))
                                    .px(px(15.))
                                    .pt(px(17.))
                                    .pb(px(8.))
                                    .child("文件分类"),
                            )
                            .children(categories.into_iter().filter_map(|(cat, asset)| {
                                let tab = Tab::Category(cat);
                                if !present[cat as usize] && self.list.tab != tab {
                                    return None;
                                }
                                Some(
                                    row()
                                        .id(asset)
                                        .px(px(15.))
                                        .gap(px(12.))
                                        .h(px(36.))
                                        .flex_shrink_0()
                                        .rounded_full()
                                        .cursor_pointer()
                                        .text_size(px(14.))
                                        .text_color(rgb(MUTED))
                                        .hover(|d| d.bg(rgba(0xffffff87)))
                                        .when(self.list.tab == tab, |d| {
                                            d.bg(glass::clear())
                                                .shadow(glass::soft_shadow())
                                                .text_color(rgb(BLUE))
                                        })
                                        .child(artwork(asset).w(px(15.)).h(px(17.)))
                                        .child(cat.label())
                                        .on_click(cx.listener(move |this, _, w, cx| {
                                            this.set_tab(tab, w, cx)
                                        })),
                                )
                            }))
                    })
                    .child(div().flex_1().min_h(px(24.))),
            )
    }
}
