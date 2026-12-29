//! The native window frame, search and navigation rail.
use super::motion::{Frame, Hot};
use super::*;
use gpui_component::tooltip::Tooltip;

pub(super) const SIDEBAR: f32 = 192.;
const MUTED: u32 = 0x435676;

pub(super) fn content_size(window: &Window) -> Size<Pixels> {
    let mut size = window.viewport_size();
    if cfg!(target_os = "linux") {
        // Root reserves the resize shadow and a 1 px border on untiled edges.
        let padding = gpui_component::window_paddings(window);
        let inset = |p| if p > px(0.) { p + px(1.) } else { p };
        size.height -= inset(padding.top) + inset(padding.bottom);
        size.width -= inset(padding.left) + inset(padding.right);
    }
    size
}

struct RailLayout {
    header: f32,
    row: f32,
    vine: bool,
}

impl RailLayout {
    // The visible window starts the four primary rows at 143 DIP. Everything
    // below them adapts to the available height, without scrolling the header.
    fn for_height(height: f32) -> Self {
        let top = 143. + glass::ROW_HEIGHT * 4. + glass::GAP * 3.;
        let available = (height - top).max(0.);
        let header = (available - 196.).clamp(32., 52.);
        let row = ((available - header - 10.) / 6.).floor().clamp(24., 36.);
        Self {
            header,
            row,
            vine: available - header - 6. * row >= 88.,
        }
    }
}

fn label_ink(current: bool, heat: f32) -> Rgba {
    if current {
        rgb(0x0c46cb)
    } else {
        rgb(0x2d486d).blend(Rgba {
            a: heat,
            ..rgb(0x1558be)
        })
    }
}
fn badge(count: usize, current: bool) -> Div {
    row()
        .min_w(px(21.))
        .px(px(5.))
        .h(px(20.))
        .justify_center()
        .rounded(px(6.))
        .text_size(px(12.))
        .bg(if current {
            rgba(0x477aff17)
        } else {
            rgba(0x3855820d)
        })
        .child(count.to_string())
}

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
        .h(px(32.))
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
        // Some Linux compositors leave the title bar to the client. Root
        // already supplies its resize border. Keep native frames untouched.
        let client_frame = cfg!(target_os = "linux")
            && matches!(window.window_decorations(), Decorations::Client { .. })
            && !window.is_fullscreen();
        let controls = if client_frame {
            window.window_controls()
        } else {
            WindowControls::default()
        };
        let drag = || {
            row()
                .h_full()
                .window_control_area(WindowControlArea::Drag)
                .when(client_frame, |d| {
                    d.on_mouse_down(MouseButton::Left, move |event, w, _| {
                        if event.click_count == 2 && controls.maximize {
                            w.zoom_window();
                        } else {
                            w.start_window_move();
                        }
                    })
                    .when(controls.window_menu, |d| {
                        d.on_mouse_down(MouseButton::Right, |event, w, _| {
                            w.show_window_menu(event.position);
                        })
                    })
                })
        };
        let clarity = 1. - glass::frost(self.transparency());
        let gear = f.heat(Hot::Preferences);
        let divider = || div().w(px(1.)).h(px(14.)).bg(rgba(0x4673b436));
        row()
            .w_full()
            .h(px(58.))
            .flex_shrink_0()
            .text_color(rgb(INK))
            .child(
                drag()
                    .min_w(px(243.))
                    .pl(px(16.))
                    .gap(px(8.))
                    .child(artwork("app.png").size(px(34.)))
                    .child(artwork("paperwing.svg").w(px(139.)).h(px(34.))),
            )
            .child(drag().flex_1())
            .child(
                row()
                    .w(px(246.))
                    .h(px(37.))
                    .pl(px(12.))
                    .pr(px(8.))
                    .gap(px(4.))
                    .rounded(px(13.))
                    .relative()
                    .bg(glass::control(clarity))
                    .child(glass::crystal(12., clarity))
                    .border_1()
                    .border_color(rgba(0xffffffdf))
                    .shadow(glass::lift(clarity))
                    .child(icon("search", 16., 0x395979))
                    .child(
                        div().flex_1().min_w_0().text_color(rgb(INK)).child(
                            Input::new(&self.search)
                                .appearance(false)
                                .bordered(false)
                                .focus_bordered(false),
                        ),
                    )
                    .when(self.list.query.is_empty(), |d| {
                        d.child(
                            row()
                                .h(px(20.))
                                .px(px(6.))
                                .rounded(px(5.))
                                .border_1()
                                .border_color(rgba(0x7286ac27))
                                .bg(rgba(0xffffff84))
                                .text_color(rgb(0x5b6c8e))
                                .text_size(px(11.))
                                .when(cfg!(windows), |d| d.font_family("Segoe UI"))
                                .child(format!("{SHORTCUT_KEY} F")),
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
                                .on_click(cx.listener(|this, _, w, cx| this.clear_search(w, cx))),
                        )
                    }),
            )
            .child(drag().w(px(14.)))
            .child(
                watch(row().id("preferences"), Hot::Preferences, cx)
                    .size(px(37.))
                    .relative()
                    .rounded(px(12.))
                    .shadow(glass::lift(clarity))
                    .border_1()
                    .border_color(rgba(0xffffffdf))
                    .child(glass::crystal(11., clarity))
                    .justify_center()
                    .cursor_pointer()
                    .bg(glass::control(clarity * (1. - gear * 0.75)))
                    .when(!self.modal(), |d| {
                        d.tooltip(|w, cx| Tooltip::new("设置").build(w, cx))
                    })
                    .child(
                        icon("settings", 19., MUTED)
                            .with_transformation(Transformation::rotate(radians(0.81 * gear))),
                    )
                    .on_click(cx.listener(|this, _, w, cx| this.open_settings(w, cx))),
            )
            .when(cfg!(windows) || client_frame, |d| {
                d.child(drag().w(px(11.))).child(
                    row()
                        .relative()
                        .h(px(37.))
                        .border_1()
                        .border_color(rgba(0xffffffdf))
                        .rounded(px(13.))
                        .bg(glass::control(clarity))
                        .shadow(glass::lift(clarity))
                        .child(glass::crystal(12., clarity))
                        .when(controls.minimize, |d| {
                            d.child(
                                caption("minimize", WindowControlArea::Min)
                                    .when(!self.modal(), |d| {
                                        d.tooltip(|w, cx| {
                                            Tooltip::new(if cfg!(windows) {
                                                "最小化到任务栏"
                                            } else {
                                                "最小化"
                                            })
                                            .build(w, cx)
                                        })
                                    })
                                    .on_click(|_, w, cx| {
                                        cx.stop_propagation();
                                        #[cfg(windows)]
                                        crate::tray::request_minimize(w);
                                        #[cfg(not(windows))]
                                        w.minimize_window();
                                    }),
                            )
                            .child(divider())
                        })
                        .when(controls.maximize, |d| {
                            d.child(
                                caption(
                                    if window.is_maximized() {
                                        "restore"
                                    } else {
                                        "maximize"
                                    },
                                    WindowControlArea::Max,
                                )
                                .on_click(|_, w, cx| {
                                    // The native caption handler must not toggle it a second time.
                                    cx.stop_propagation();
                                    w.zoom_window();
                                }),
                            )
                            .child(divider())
                        })
                        .child(
                            caption("close", WindowControlArea::Close).on_click(|_, w, cx| {
                                cx.stop_propagation();
                                #[cfg(windows)]
                                crate::tray::request_close(w);
                                #[cfg(not(windows))]
                                w.remove_window();
                            }),
                        ),
                )
            })
            .child(div().w(px(8.)))
    }

    pub(super) fn navigation(
        &self,
        f: &Frame,
        counts: crate::list::Counts,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let create = f.heat(Hot::Create);
        let frost = glass::frost(self.transparency());
        let clarity = 1. - frost;
        let is_type = matches!(self.list.tab, Tab::Category(_));
        let base = if is_type { 4 } else { 0 };
        // Interpolate the color as the lens crosses the gap between rows.
        let i = f.rail.floor() as usize;
        let a = self.paper.near(base + i);
        let b = self.paper.near(base + i + 1);
        let nav_heat = a + (b - a) * f.rail.fract();
        let any = counts.has_categories || is_type;
        let metrics = RailLayout::for_height(f32::from(content_size(window).height));
        if !any {
            self.paper.clear_area(paper::Region::Categories);
        }
        if any && !metrics.vine {
            self.paper.clear_area(paper::Region::Vine);
        }
        let nav = col()
            .relative()
            .w_full()
            .child(self.paper.marker(paper::Region::Nav))
            .gap(px(glass::GAP))
            .when(!is_type, |d| {
                d.child(glass::selection(
                    f.rail,
                    f.travel,
                    nav_heat,
                    frost,
                    glass::ROW_HEIGHT,
                    glass::GAP,
                ))
            })
            .children(
                Tab::PRIMARY
                    .into_iter()
                    .enumerate()
                    .filter_map(|(index, tab)| {
                        let (glyph, target) = nav_icon(tab)?;
                        let current = self.list.tab == tab;
                        let near = self.paper.near(index);
                        let color = label_ink(current, near);
                        let count = counts.primary[index];
                        let heat = f.heat(target);
                        let focus = if is_type {
                            0.
                        } else {
                            (1. - (f.rail - index as f32).abs()).max(0.)
                        };
                        let scale = 1. + 0.045 * heat + 0.055 * focus;
                        let item = watch(row().id(glyph), target, cx)
                            .gap(px(11.))
                            .px(px(15.))
                            .h(px(glass::ROW_HEIGHT))
                            .rounded(px(10.))
                            .cursor_pointer()
                            .text_color(color)
                            .text_size(px(14.))
                            .when(current, |d| d.font_weight(FontWeight::SEMIBOLD))
                            .when(!current, |d| {
                                d.bg(Rgba {
                                    a: 0.155 * near + 0.018 * heat,
                                    ..rgb(0x147dff)
                                })
                            })
                            .child(
                                icon(glyph, 19., MUTED)
                                    .text_color(color)
                                    .with_transformation(Transformation::scale(size(scale, scale))),
                            )
                            .child(tab.label())
                            .child(div().flex_1())
                            .when(count > 0, |d| d.child(badge(count, current)))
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
                        .bg(glass::tint(170., 0xffffff46, 0xd4ebff32).opacity(frost)),
                )
            })
            .child(
                col()
                    .id("side-nav")
                    .size_full()
                    .pt(px(18.))
                    .px(px(14.))
                    .overflow_hidden()
                    .child(
                        watch(row().id("new-task"), Hot::Create, cx)
                            .justify_center()
                            .gap(px(7.))
                            .relative()
                            .bg(glass::tint(145., 0xf7fcffb9, 0x68c7ffc9))
                            .border_1()
                            .border_color(rgba(0xffffffeb))
                            .child(glass::folded_corner(create))
                            .child(glass::crystal(11., clarity))
                            .h(px(44.))
                            .mx(px(2.))
                            .flex_shrink_0()
                            .rounded(px(12.))
                            .shadow(vec![
                                elevation(0x2356f842, 6. + 2. * create, 15. + 5. * create, -4.),
                                elevation(0x1344bf14, 2., 4., -1.),
                            ])
                            .cursor_pointer()
                            .text_color(rgb(0x0549d1))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_size(px(15.))
                            .active(|d| d.bg(rgb(0x9ed6ff)).shadow(vec![]))
                            .child(icon("plus", 20., 0x064ff0).with_transformation(
                                Transformation::rotate(radians(
                                    std::f32::consts::FRAC_PI_2 * create,
                                )),
                            ))
                            .child("新建下载")
                            .when(!self.modal(), |d| {
                                d.tooltip(|w, cx| {
                                    Tooltip::new(format!("新建下载  {SHORTCUT_KEY}+N")).build(w, cx)
                                })
                            })
                            .on_click(
                                cx.listener(|this, _, w, cx| this.open_new(String::new(), w, cx)),
                            ),
                    )
                    .child(div().h(px(23.)).flex_shrink_0())
                    .child(nav.flex_shrink_0())
                    .when(any, |d| {
                        d.child(
                            col()
                                .h(px(metrics.header))
                                .flex_shrink_0()
                                .px(px(15.))
                                .pt(px(metrics.header * 0.23))
                                .child(div().h(px(1.)).w_full().bg(rgba(0x5277a733)))
                                .child(
                                    row()
                                        .flex_1()
                                        .text_size(px(12.))
                                        .text_color(rgb(0x526b8f))
                                        .child("文件分类"),
                                ),
                        )
                        .child(
                            col()
                                .w_full()
                                .flex_shrink_0()
                                .relative()
                                .child(self.paper.marker(paper::Region::Categories))
                                .when(is_type, |d| {
                                    d.child(glass::selection(
                                        f.rail,
                                        f.travel,
                                        nav_heat,
                                        frost,
                                        metrics.row,
                                        0.,
                                    ))
                                })
                                .children(categories.into_iter().enumerate().map(
                                    |(index, (cat, asset))| {
                                        let tab = Tab::Category(cat);
                                        let current = self.list.tab == tab;
                                        let near = self.paper.near(4 + index);
                                        let count = counts.categories[cat as usize];
                                        row()
                                            .id(asset)
                                            .w_full()
                                            .px(px(15.))
                                            .gap(px(11.))
                                            .h(px(metrics.row))
                                            .flex_shrink_0()
                                            .rounded(px(9.))
                                            .cursor_pointer()
                                            .text_size(px(14.))
                                            .text_color(label_ink(current, near))
                                            .when(current, |d| d.font_weight(FontWeight::SEMIBOLD))
                                            .when(!current, |d| {
                                                d.bg(Rgba {
                                                    a: near * 0.155,
                                                    ..rgb(0x147dff)
                                                })
                                                .hover(|d| {
                                                    d.bg(Rgba {
                                                        a: near * 0.155 + 0.018,
                                                        ..rgb(0x147dff)
                                                    })
                                                })
                                            })
                                            .child(row().w(px(19.)).justify_center().child(
                                                artwork(asset).w(px(15.)).h(px(17.)).opacity(
                                                    if count == 0 && !current { 0.65 } else { 1. },
                                                ),
                                            ))
                                            .child(cat.label())
                                            .child(div().flex_1())
                                            .when(count > 0, |d| d.child(badge(count, current)))
                                            .on_click(cx.listener(move |this, _, w, cx| {
                                                this.set_tab(tab, w, cx)
                                            }))
                                    },
                                )),
                        )
                    })
                    .when(!any || metrics.vine, |d| d.child(self.vine(cx))),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::{Modifiers, RailLayout, SHORTCUT_KEY, shortcut_pressed};

    #[test]
    fn shortcut_labels_match_the_native_command_modifier() {
        assert!(shortcut_pressed(&Modifiers::secondary_key()));
        assert!(!shortcut_pressed(&Modifiers::none()));
        let control = Modifiers {
            control: true,
            ..Modifiers::none()
        };
        assert_eq!(shortcut_pressed(&control), SHORTCUT_KEY == "Ctrl");
        assert_eq!(
            shortcut_pressed(&Modifiers::command()),
            cfg!(windows) || SHORTCUT_KEY == "Cmd"
        );
    }

    #[test]
    fn all_six_types_fit_without_moving_main_tabs() {
        // The smallest client-decorated Linux window leaves 534 px of content.
        for h in 534..=1600 {
            let m = RailLayout::for_height(h as f32);
            let end = 326. + m.header + 6. * m.row;
            assert!(end <= h as f32 - 10.);
            assert!(m.row >= if h < 560 { 27. } else { 31. });
            assert!(m.row <= 36.);
            if m.vine {
                assert!(h as f32 - end >= 88.);
            }
        }
    }
}
