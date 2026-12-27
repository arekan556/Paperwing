use super::motion::{Frame, Hot};
use super::*;
use gpui_component::tooltip::Tooltip;

const MUTED: u32 = 0x526a88;

fn tool(id: &'static str, glyph: &'static str, label: &'static str) -> Stateful<Div> {
    row()
        .id(id)
        .gap(px(6.))
        .h(px(32.))
        .px(px(9.))
        .rounded_full()
        .relative()
        .bg(glass::clear())
        .border_1()
        .border_color(rgba(0xffffffbb))
        .shadow(glass::soft_shadow())
        .child(glass::rim(15., 0.7))
        .text_color(rgb(MUTED))
        .text_size(px(13.))
        .cursor_pointer()
        .hover(|d| {
            d.bg(glass::tint(165., 0xffffffff, 0xd7ebffcb))
                .text_color(rgb(BLUE))
        })
        .child(icon(glyph, 17., MUTED))
        .when(!label.is_empty(), |d| d.child(label))
}

fn link(id: &'static str, label: &'static str, glyph: &'static str) -> Stateful<Div> {
    row()
        .id(id)
        .gap(px(6.))
        .rounded_full()
        .h(px(34.))
        .px(px(10.))
        .text_size(px(13.))
        .cursor_pointer()
        .hover(|d| d.bg(glass::clear()))
        .child(icon(glyph, 16., GRAY))
        .child(label)
}

impl Desktop {
    fn tools(&self, visible: &[usize], cx: &mut Context<Self>) -> Div {
        let tasks = self.store.tasks();
        let crate::list::Actions {
            selected,
            pause,
            resume,
        } = self.list.actions(tasks, visible);
        let count = selected.len();
        let trash = self.list.tab == Tab::Trash;
        let title = if count > 0 {
            format!("已选 {count} 项")
        } else {
            self.list.tab.label().to_string()
        };
        let bar = row()
            .flex_shrink_0()
            .w_full()
            .h(px(68.))
            .pl(px(22.))
            .pr(px(12.))
            .gap(px(4.))
            .when(!visible.is_empty(), |d| {
                d.border_b_1().border_color(rgba(0x6893c32e))
            });
        let bar = bar.when(!visible.is_empty(), |d| {
            d.child(
                row()
                    .id("select-all")
                    .size(px(20.))
                    .cursor_pointer()
                    .mr(px(6.))
                    .justify_center()
                    .on_click(cx.listener(|this, _, w, cx| {
                        this.focus.focus(w);
                        this.list.toggle_all(this.store.tasks());
                        cx.notify();
                    }))
                    .child(
                        row()
                            .size(px(15.))
                            .rounded(px(4.))
                            .border_1()
                            .border_color(rgb(0xbfcce0))
                            .justify_center()
                            .when(count > 0, |d| {
                                d.bg(rgb(BLUE)).border_color(rgb(BLUE)).child(icon(
                                    if count == visible.len() {
                                        "check"
                                    } else {
                                        "minimize"
                                    },
                                    13.,
                                    WHITE,
                                ))
                            }),
                    ),
            )
        });
        let mut bar = bar
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_size(px(19.))
                    .child(title),
            )
            .when(count == 0 && !visible.is_empty(), |d| {
                d.child(
                    row()
                        .justify_center()
                        .min_w(px(24.))
                        .h(px(22.))
                        .ml(px(4.))
                        .px(px(6.))
                        .rounded(px(7.))
                        .bg(rgb(PALE))
                        .text_size(px(12.))
                        .text_color(rgb(BLUE))
                        .child(visible.len().to_string()),
                )
            })
            .child(div().w(px(13.)));
        if !visible.is_empty() && !trash {
            if !resume.is_empty() {
                bar = bar.child(
                    tool(
                        "resume",
                        "play",
                        if count > 0 { "继续" } else { "全部继续" },
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.dispatch(Command::Resume(resume.clone()), cx);
                    })),
                );
            }
            if !pause.is_empty() {
                bar = bar.child(
                    tool(
                        "pause",
                        "pause",
                        if count > 0 { "暂停" } else { "全部暂停" },
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.dispatch(Command::Pause(pause.clone()), cx);
                    })),
                );
            }
        }
        if count > 0 {
            if trash {
                let restore = selected.clone();
                bar = bar.child(tool("restore-selected", "undo", "还原").on_click(
                    cx.listener(move |this, _, _, cx| this.restore(restore.clone(), cx)),
                ));
            }
            bar = bar.child(tool("delete-selected", "trash", "删除").on_click(
                cx.listener(move |this, _, w, cx| this.ask_delete(selected.clone(), w, cx)),
            ));
        } else if trash && !visible.is_empty() && self.list.query.is_empty() {
            let ids = visible
                .iter()
                .map(|&i| tasks[i].gid.clone())
                .collect::<Vec<_>>();
            bar =
                bar.child(tool("clear-trash", "trash", "清空回收站").on_click(
                    cx.listener(move |this, _, w, cx| this.ask_delete(ids.clone(), w, cx)),
                ));
        }
        bar.child(div().flex_1()).when(!visible.is_empty(), |d| {
            d.child(
                tool("sort", "sort", self.list.sort.label())
                    .child(icon("chevron-down", 13., GRAY))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.sorting = !this.sorting;
                        cx.notify();
                    })),
            )
            .child(
                tool(
                    "toggle-view",
                    if self.compact { "detail" } else { "list" },
                    "",
                )
                .when(!self.modal(), |d| {
                    d.tooltip(|w, cx| Tooltip::new("切换列表密度").build(w, cx))
                })
                .on_click(cx.listener(|this, _, _, cx| {
                    this.compact = !this.compact;
                    cx.notify();
                })),
            )
        })
    }

    fn empty(&self, f: &Frame, scale: f32, cx: &mut Context<Self>) -> Div {
        let is_search = !self.list.query.trim().is_empty();
        let (title, desc, glyph) = if is_search {
            (
                "没有匹配的任务",
                "换个关键词试试，或清除当前搜索",
                Some("search"),
            )
        } else {
            match self.list.tab {
                Tab::Trash => (
                    "回收站是空的",
                    "移除的任务会保留在这里，可随时还原",
                    Some("trash"),
                ),
                Tab::Finished => (
                    "暂无已完成的任务",
                    "下载完成后，可以在这里打开文件或查看详情",
                    Some("check-circle"),
                ),
                Tab::Category(_) => (
                    "这个分类还没有文件",
                    "新任务会按文件类型自动分类",
                    Some("file"),
                ),
                Tab::Downloading | Tab::All => (
                    if self.list.tab == Tab::All {
                        "还没有任务记录"
                    } else {
                        "暂无下载任务"
                    },
                    "粘贴下载链接，或将种子文件拖到这里",
                    None,
                ),
            }
        };
        let offset = f.arrow_offset - 4. * f.heat(Hot::Hero) - 2. * f.heat(Hot::Link);
        let art = if let Some(glyph) = glyph {
            row()
                .justify_center()
                .w(px(270.))
                .h(px(152.))
                .child(
                    row()
                        .justify_center()
                        .size(px(136.))
                        .rounded_full()
                        .bg(gradient(154., 0xe7f3ff, 0xf6fbff))
                        .child(
                            row()
                                .justify_center()
                                .size(px(102.))
                                .rounded_full()
                                .bg(gradient(155., 0xffffff, 0xd4e9ff))
                                .border_1()
                                .border_color(rgb(WHITE))
                                .shadow(vec![elevation(0x2c6bd328, 6., 16., -3.)])
                                .child(icon(glyph, 49., 0x388bfc)),
                        ),
                )
                .into_any_element()
        } else {
            // GPUI lays out each image on the physical pixel grid. Blend
            // adjacent samples to preserve subpixel movement at high Hz.
            let pixels = offset * scale;
            let lo = pixels.floor();
            let mix = pixels - lo;
            let layer = |name, y| {
                if name == "falcon.png" {
                    return artwork(name)
                        .absolute()
                        .left(px(46.))
                        .top(px(y - 12.))
                        .size(px(178.));
                }
                artwork(name)
                    .absolute()
                    .left_0()
                    .top(px(y))
                    .w(px(270.))
                    .h(px(162.))
            };
            let flying = matches!(self.list.tab, Tab::All | Tab::Downloading);
            let main = if flying {
                "falcon.png"
            } else {
                "landing-arrow.svg"
            };
            watch(div().id("landing"), Hot::Hero, cx)
                .relative()
                .flex_shrink_0()
                .w(px(270.))
                .h(px(162.))
                .child(layer(
                    if flying {
                        "flight-trail.svg"
                    } else {
                        "landing-halo.svg"
                    },
                    0.,
                ))
                .when(flying, |d| {
                    d.child(
                        layer("flight-reflection.svg", 0.)
                            .opacity((1. + offset * 0.065).clamp(0.42, 1.)),
                    )
                })
                .child(layer(main, lo / scale))
                .when(mix > 0.001, |d| {
                    d.child(layer(main, (lo + 1.) / scale).opacity(mix))
                })
                .when(!flying, |d| d.child(layer("landing-dock.svg", 0.)))
                .into_any_element()
        };
        let empty = col()
            .flex_1()
            .w_full()
            .items_center()
            .justify_center()
            .pb(px(44.))
            .child(art)
            .child(
                div()
                    .mt(px(14.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_size(px(19.))
                    .child(title),
            )
            .child(
                div()
                    .mt(px(7.))
                    .text_size(px(14.))
                    .text_color(rgb(GRAY))
                    .child(desc),
            );
        if is_search {
            empty.child(
                button("clear-search", "清除搜索", false)
                    .mt(px(23.))
                    .on_click(cx.listener(|this, _, w, cx| this.set_tab(this.list.tab, w, cx))),
            )
        } else if glyph.is_none() {
            let link = f.heat(Hot::Link);
            let torrent = f.heat(Hot::Torrent);
            empty.child(
                row()
                    .mt(px(24.))
                    .gap(px(13.))
                    .text_size(px(14.))
                    .child(
                        watch(row().id("add-link"), Hot::Link, cx)
                            .cursor_pointer()
                            .rounded_full()
                            .relative()
                            .bg(glass::accent())
                            .border_1()
                            .border_color(rgba(0x0959f742))
                            .child(glass::rim(19., 0.68))
                            .text_color(rgb(WHITE))
                            .shadow(vec![elevation(
                                0x1565ee38,
                                5. + 2. * link,
                                12. + 3. * link,
                                -3.,
                            )])
                            .active(|d| d.bg(rgb(0x0c53da)))
                            .h(px(39.))
                            .px(px(19.))
                            .gap(px(7.))
                            .child(
                                icon("link", 17., WHITE).with_transformation(
                                    Transformation::rotate(radians(-0.18 * link)),
                                ),
                            )
                            .child("添加链接")
                            .on_click(
                                cx.listener(|this, _, w, cx| this.open_new(String::new(), w, cx)),
                            ),
                    )
                    .child(
                        watch(row().id("add-torrent"), Hot::Torrent, cx)
                            .cursor_pointer()
                            .rounded_full()
                            .border_1()
                            .relative()
                            .border_color(rgba(0xffffffdd))
                            .bg(glass::clear())
                            .child(glass::rim(19., 0.82 + 0.18 * torrent))
                            .text_color(rgb(0x365474))
                            .shadow(vec![elevation(
                                0x2e59872e,
                                2. + torrent,
                                5. + 2. * torrent,
                                -2.,
                            )])
                            .active(|d| d.bg(rgb(PALE)))
                            .h(px(39.))
                            .px(px(18.))
                            .gap(px(7.))
                            .child(icon("torrent", 17., BLUE).with_transformation(
                                Transformation::rotate(radians(0.18 * torrent)),
                            ))
                            .child("打开种子")
                            .on_click(cx.listener(|this, _, w, cx| this.pick_torrent(w, cx))),
                    ),
            )
        } else {
            empty
        }
    }
    fn footer(&self, cx: &mut Context<Self>) -> Div {
        let speed = |glyph, color, tint, value| {
            row()
                .gap(px(8.))
                .child(
                    row()
                        .justify_center()
                        .size(px(23.))
                        .rounded(px(7.))
                        .bg(rgb(tint))
                        .child(icon(glyph, 15., color)),
                )
                .child(
                    div()
                        .font_family("Segoe UI")
                        .min_w(px(59.))
                        .text_size(px(13.))
                        .font_weight(FontWeight::MEDIUM)
                        .child(rate(value)),
                )
        };
        let down = self.store.tasks().iter().map(|t| t.speed).sum();
        let up = self.store.tasks().iter().map(|t| t.upload).sum();
        let settings = self.store.settings();
        let limited = settings.extra.schedule.limit_now(settings.download_limit) > 0
            || settings.upload_limit > 0;
        let directory = self.store.settings().directory.clone();
        row()
            .relative()
            .flex_shrink_0()
            .mx(px(10.))
            .mb(px(10.))
            .mt(px(4.))
            .h(px(44.))
            .rounded(px(15.))
            .border_1()
            .border_color(rgba(0xffffffbd))
            .bg(glass::tint(146., 0xffffffad, 0xeaf6ff76))
            .shadow(vec![elevation(0x255a9518, 3., 9., -2.)])
            .child(glass::rim(14., 0.79))
            .px(px(11.))
            .text_size(px(13.))
            .gap(px(7.))
            .text_color(rgb(MUTED))
            .child(speed("arrow-down", BLUE, 0xe8f3ff, down))
            .child(div().w(px(13.)))
            .child(speed("arrow-up", GREEN, 0xe6f8f4, up))
            .when(self.throughput.len() > 1, |d| {
                d.child(
                    div()
                        .w(px(110.))
                        .child(panels::speed_chart(&self.throughput, true)),
                )
            })
            .child(div().flex_1())
            .child(
                link("limits", if limited { "已限速" } else { "不限速" }, "speed")
                    .on_click(cx.listener(|this, _, w, cx| this.open_settings(w, cx))),
            )
            .child(div().h(px(14.)).w(px(1.)).bg(rgb(LINE)))
            .child(
                link("folder", "下载目录", "folder").on_click(
                    cx.listener(move |this, _, _, cx| this.folder(directory.clone(), cx)),
                ),
            )
    }

    fn sorting_menu(&self, f: &Frame, cx: &mut Context<Self>) -> Stateful<Div> {
        row()
            .id("sort-dismiss")
            .absolute()
            .inset_0()
            .occlude()
            .on_click(cx.listener(|this, _, _, cx| {
                this.sorting = false;
                cx.notify();
            }))
            .child(
                col()
                    .absolute()
                    .top(px(109. - 5. * (1. - f.menu)))
                    .opacity(f.menu)
                    .right(px(62.))
                    .w(px(143.))
                    .rounded(px(17.))
                    .shadow(vec![elevation(0x1e427131, 8., 26., -4.)])
                    .border_1()
                    .border_color(rgba(0xffffffed))
                    .bg(glass::sheet())
                    .child(glass::rim(16., 0.84))
                    .p(px(5.))
                    .children(
                        [
                            Sort::Newest,
                            Sort::Oldest,
                            Sort::Name,
                            Sort::Size,
                            Sort::Progress,
                        ]
                        .into_iter()
                        .map(|sort| {
                            row()
                                .id(sort.label())
                                .cursor_pointer()
                                .h(px(35.))
                                .px(px(10.))
                                .rounded(px(11.))
                                .text_size(px(13.))
                                .justify_between()
                                .hover(|d| d.bg(rgb(PALE)))
                                .child(sort.label())
                                .when(sort == self.list.sort, |d| {
                                    d.bg(rgba(0xc6e3ff77))
                                        .text_color(rgb(BLUE))
                                        .child(icon("check", 16., BLUE))
                                })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.sorting = false;
                                    this.list.sort = sort;
                                    this.scroll.scroll_to_item(0, ScrollStrategy::Top);
                                    cx.notify();
                                }))
                        }),
                    ),
            )
    }
}

impl Render for Desktop {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let visible = self.list.visible(self.store.tasks());
        #[cfg(feature = "frame-trace")]
        self.clock.record(
            window,
            if self.modal() {
                "form"
            } else if self.sorting {
                "menu"
            } else if self.toast.is_some() {
                "toast"
            } else if visible.is_empty() {
                "nav"
            } else {
                "rows"
            },
        );
        let focused = self.search.read(cx).focus_handle(cx).is_focused(window);
        self.advance_wheel(window, visible.is_empty());
        let f = self.motion_frame(window, visible.is_empty(), focused);
        let frost = glass::frost(self.transparency());
        let toolbar = self.tools(&visible, cx);
        let center = if visible.is_empty() {
            self.empty(&f, window.scale_factor(), cx).into_any_element()
        } else {
            self.task_rows(visible, cx)
        };
        let panel = if let Some(prompt) = &self.close_prompt {
            Some(prompt.view(cx))
        } else if self.verifier.is_some() {
            Some(self.verify_view(cx))
        } else if self.inspect.is_some() {
            Some(self.inspect_view(cx))
        } else if self.source_edit.is_some() {
            Some(self.source_view(cx))
        } else if self.form.is_some() {
            Some(self.form_view(&f, cx))
        } else if let Some(gid) = self.details.as_ref() {
            Some(self.info_view(gid, cx))
        } else {
            self.confirm.as_ref().map(|ids| self.confirm_view(ids, cx))
        };
        col()
            .relative()
            .size_full()
            .group("download-window")
            .track_focus(&self.focus)
            .text_size(px(14.))
            .bg(gradient(164., 0xeaf4ff, 0xe0ecff))
            .text_color(rgb(INK))
            .capture_key_down(cx.listener(Self::key))
            .on_drop(cx.listener(|this, files: &ExternalPaths, w, cx| {
                if this.modal() {
                    return;
                }
                let paths = files.paths();
                if paths.iter().all(|path| {
                    path.extension()
                        .is_some_and(|ext| ext.eq_ignore_ascii_case("torrent"))
                }) {
                    this.open_new(
                        paths
                            .iter()
                            .map(|p| p.display().to_string())
                            .collect::<Vec<_>>()
                            .join("\n"),
                        w,
                        cx,
                    );
                } else {
                    this.message("请拖入 .torrent 种子文件", true, cx);
                }
            }))
            .child(
                artwork("aurora.svg")
                    .absolute()
                    .left_0()
                    .top_0()
                    .size_full()
                    .object_fit(ObjectFit::Fill),
            )
            .when(frost > 0., |d| d.child(glass::backdrop(frost, 15., 0.)))
            .child(self.title(&f, window, cx))
            .child(
                row()
                    .w_full()
                    .flex_1()
                    .min_h_0()
                    .child(self.navigation(&f, cx))
                    .child(
                        col()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .pb(px(11.))
                            .pr(px(11.))
                            .child(
                                col()
                                    .size_full()
                                    .relative()
                                    .rounded(px(25.))
                                    .bg(glass::pane(frost))
                                    .border_1()
                                    .border_color(rgba(0xffffffc9))
                                    .shadow(vec![
                                        elevation(0x244e8620, 7., 23., -2.),
                                        elevation(0x3b689412, 1., 5., 0.),
                                    ])
                                    .child(glass::rim(24., 0.94))
                                    .overflow_hidden()
                                    .child(toolbar)
                                    .when_some(self.fault.clone(), |d, error| {
                                        d.child(
                                            row()
                                                .w_full()
                                                .gap(px(12.))
                                                .bg(rgb(0xfff3f4))
                                                .px(px(18.))
                                                .py(px(8.))
                                                .text_color(rgb(RED))
                                                .child(
                                                    div()
                                                        .min_w_0()
                                                        .flex_1()
                                                        .truncate()
                                                        .child(error),
                                                )
                                                .child(
                                                    button("restart", "重启引擎", false).on_click(
                                                        cx.listener(|this, _, _, cx| {
                                                            this.dispatch(Command::Restart, cx);
                                                        }),
                                                    ),
                                                ),
                                        )
                                    })
                                    .child(
                                        col()
                                            .w_full()
                                            .flex_1()
                                            .min_h_0()
                                            .relative()
                                            .top(px(9. * (1. - f.page)))
                                            .opacity(0.19 + 0.81 * f.page)
                                            .child(center),
                                    )
                                    .child(self.footer(cx)),
                            ),
                    ),
            )
            .when(!self.modal() && cx.has_active_drag(), |d| {
                d.child(
                    col()
                        .absolute()
                        .inset(px(12.))
                        .items_center()
                        .justify_center()
                        .rounded(px(22.))
                        .border_2()
                        .border_color(rgb(0x78affe))
                        .bg(rgba(0xf4f9fff2))
                        .invisible()
                        .group_drag_over::<ExternalPaths>("download-window", |d| d.visible())
                        .gap(px(14.))
                        .child(icon("torrent", 38., BLUE))
                        .child(
                            div()
                                .text_size(px(18.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .child("松开以添加种子文件"),
                        )
                        .child(
                            div()
                                .text_color(rgb(GRAY))
                                .child("确认文件和保存位置后再开始下载"),
                        ),
                )
            })
            .when(self.sorting, |d| d.child(self.sorting_menu(&f, cx)))
            .when_some(panel, |d, panel| {
                d.child(
                    row()
                        .absolute()
                        .inset_0()
                        .occlude()
                        .justify_center()
                        .bg(Rgba {
                            // The scrim belongs to the dialog, not to a settings page.
                            a: 0.245 * f.dialog,
                            ..rgb(0x112f55)
                        })
                        .when(frost > 0., |d| {
                            d.child(glass::backdrop(frost * f.dialog, 12., 0.))
                        })
                        .child(
                            div()
                                .relative()
                                .top(px((1. - f.dialog) * 18.))
                                .opacity(f.dialog)
                                .child(panel),
                        )
                        .when(self.motion.closing.is_some(), |d| {
                            d.child(div().absolute().inset_0().occlude())
                        }),
                )
            })
            .when_some(self.toast.as_ref(), |d, (text, error)| {
                d.child(
                    row()
                        .absolute()
                        .top(px(69. - 12. * (1. - f.toast)))
                        .opacity(f.toast)
                        .w_full()
                        .justify_center()
                        .child(
                            row()
                                .id("toast")
                                .max_w(px(630.))
                                .gap(px(9.))
                                .rounded(px(12.))
                                .shadow(vec![elevation(0x21406e24, 7., 26., -4.)])
                                .py(px(12.))
                                .px(px(16.))
                                .bg(glass::sheet())
                                .relative()
                                .text_size(px(13.))
                                .cursor_pointer()
                                .border_1()
                                .border_color(rgba(0xffffffd9))
                                .child(glass::rim(11., 0.75))
                                .child(if *error {
                                    icon("alert", 18., RED)
                                } else {
                                    icon("check-circle", 18., GREEN)
                                })
                                .child(div().min_w_0().line_clamp(4).child(text.clone()))
                                .child(icon("close", 13., GRAY))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.toast = None;
                                    cx.notify();
                                })),
                        ),
                )
            })
    }
}
