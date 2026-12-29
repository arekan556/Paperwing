use super::motion::{Frame, Hot};
use super::*;
use gpui_component::tooltip::Tooltip;
use std::rc::Rc;

/// The journal publishes an immutable snapshot. Repaint can happen hundreds
/// of times before another snapshot, search, selection or sort arrives.
pub(super) struct RowsView {
    tab: Tab,
    sort: Sort,
    query: String,
    selection: u64,
    rows: Rc<[usize]>,
    counts: crate::list::Counts,
    actions: crate::list::Actions,
    trash_ids: Vec<String>,
}

impl RowsView {
    fn matches(&self, list: &ListState) -> bool {
        self.tab == list.tab
            && self.sort == list.sort
            && self.query == list.query
            && self.selection == list.selection_revision()
    }
    fn new(list: &ListState, tasks: &[Task]) -> Self {
        let rows = list.visible(tasks);
        let counts = list.counts(tasks);
        let actions = list.actions(tasks, &rows);
        let trash_ids =
            if list.tab == Tab::Trash && !list.has_query() && actions.selected.is_empty() {
                rows.iter().map(|&i| tasks[i].gid.clone()).collect()
            } else {
                vec![]
            };
        Self {
            tab: list.tab,
            sort: list.sort,
            query: list.query.clone(),
            selection: list.selection_revision(),
            rows: rows.into(),
            counts,
            actions,
            trash_ids,
        }
    }
}

const MUTED: u32 = 0x4c6081;

fn tool(id: &'static str, glyph: &'static str, label: &'static str) -> Stateful<Div> {
    row()
        .id(id)
        .gap(px(6.))
        .h(px(32.))
        .px(px(9.))
        .rounded(px(9.))
        .relative()
        .bg(glass::clear())
        .border_1()
        .border_color(rgba(0x7390c12c))
        .child(glass::rim(8., 0.6))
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
        .flex_shrink_0()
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
    fn rows_view(&mut self) -> Rc<RowsView> {
        if let Some(ref cached) = self.rows_view
            && cached.matches(&self.list)
        {
            return cached.clone();
        }
        let fresh = Rc::new(RowsView::new(&self.list, self.store.tasks()));
        self.rows_view = Some(fresh.clone());
        fresh
    }

    fn tools(&self, view: &Rc<RowsView>, cx: &mut Context<Self>) -> Div {
        let visible = &view.rows;
        let count = view.actions.selected.len();
        let trash = self.list.tab == Tab::Trash;
        let title = if count > 0 {
            format!("已选 {count} 项")
        } else {
            format!("共 {} 项", visible.len())
        };
        let bar = row()
            .flex_shrink_0()
            .w_full()
            .h(px(68.))
            .pl(px(22.))
            .pr(px(12.))
            .gap(px(4.))
            .when(!visible.is_empty(), |d| {
                d.border_b_1().border_color(rgba(0x6385b924))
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
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(rgb(0x435674))
                    .text_size(px(14.))
                    .child(title),
            )
            .child(div().w(px(13.)));
        if !visible.is_empty() && !trash {
            if !view.actions.resume.is_empty() {
                let view = view.clone();
                bar = bar.child(
                    tool(
                        "resume",
                        "play",
                        if count > 0 { "继续" } else { "全部继续" },
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.dispatch(Command::Resume(view.actions.resume.clone()), cx);
                    })),
                );
            }
            if !view.actions.pause.is_empty() {
                let view = view.clone();
                bar = bar.child(
                    tool(
                        "pause",
                        "pause",
                        if count > 0 { "暂停" } else { "全部暂停" },
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.dispatch(Command::Pause(view.actions.pause.clone()), cx);
                    })),
                );
            }
        }
        if count > 0 {
            if trash {
                let view = view.clone();
                bar = bar.child(
                    tool("restore-selected", "undo", "还原").on_click(cx.listener(
                        move |this, _, _, cx| this.restore(view.actions.selected.clone(), cx),
                    )),
                );
            }
            let view = view.clone();
            let delete_label = if trash && !cfg!(windows) {
                "仅删除记录"
            } else {
                "删除"
            };
            bar = bar.child(
                tool("delete-selected", "trash", delete_label).on_click(cx.listener(
                    move |this, _, w, cx| this.ask_delete(view.actions.selected.clone(), w, cx),
                )),
            );
        } else if !view.trash_ids.is_empty() {
            let view = view.clone();
            bar = bar.child(tool("clear-trash", "trash", "清空回收站").on_click(
                cx.listener(move |this, _, w, cx| this.ask_delete(view.trash_ids.clone(), w, cx)),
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

    fn empty(&self, f: &Frame, cx: &mut Context<Self>) -> Div {
        let is_search = self.list.has_query();
        let (title, desc, art) = if is_search {
            (
                "没有匹配的任务",
                "换个关键词，或清除当前搜索",
                "paper-search.svg",
            )
        } else {
            match self.list.tab {
                Tab::All => (
                    "还没有下载任务",
                    "粘贴下载链接，或将种子文件拖到这里",
                    "paper-inbox.svg",
                ),
                Tab::Downloading => (
                    "没有正在下载的文件",
                    "新建任务后，可以在这里查看进度",
                    "paper-down.svg",
                ),
                Tab::Finished => (
                    "还没有下载完成的文件",
                    "完成的文件会出现在这里",
                    "paper-finished.svg",
                ),
                Tab::Trash => (
                    "这里是空的",
                    "移入回收站的任务可以在这里还原",
                    "paper-bin.svg",
                ),
                Tab::Category(_) => (
                    "这个分类还没有文件",
                    "新任务会按文件类型自动分类",
                    "paper-full.svg",
                ),
            }
        };
        let (x, y) = f.viewpoint();
        let heat = f.heat(Hot::Hero);
        let bump = self.paper.bump();
        let lift = f.arrow_offset - 3. * heat - 9. * bump;
        let floating = self.paper.airborne();
        let (dx, dy) = if floating {
            (0., 0.)
        } else {
            (4. * x + 3. * bump, lift + 2.5 * y)
        };
        // The pointer target and the bird's takeoff point stay still while
        // every painted layer follows the same fractional translation.
        let offset = point(px(dx), px(dy));
        let layer = |name| {
            artwork(name)
                .absolute()
                .inset_0()
                .size_full()
                .subpixel_offset(offset)
        };
        let card = div()
            .id("paper-art")
            .absolute()
            .left(px(58.))
            .top(px(9.))
            .size(px(80.))
            .child(self.paper.marker(paper::Region::Hero))
            .child(layer(art))
            .when(art == "paper-inbox.svg", |d| {
                d.child(
                    layer("paper-letter.svg")
                        .subpixel_offset(point(
                            px(dx),
                            px(dy - if floating { 0. } else { 7. * heat }),
                        ))
                        .opacity(self.paper.letter()),
                )
                .child(layer("paper-pocket.svg"))
            })
            .when(art == "paper-bin.svg", |d| {
                d.child(
                    layer("paper-lid.svg")
                        .subpixel_offset(point(px(dx), px(dy - 5. * heat - 9. * bump))),
                )
            })
            .when(is_search || self.effects().motion, |d| d.cursor_pointer())
            .on_mouse_down(MouseButton::Left, cx.listener(Self::play_hero));
        let art = watch(div().id("landing"), Hot::Hero, cx)
            .relative()
            .flex_shrink_0()
            .w(px(196.))
            .h(px(112.))
            .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, w, _| {
                if !this.motion_enabled(w) || this.modal() {
                    return;
                }
                let size = w.viewport_size();
                let dx = ev.position.x - (size.width + px(super::chrome::SIDEBAR - 11.)) * 0.5;
                let dy = ev.position.y - (size.height * 0.5 - px(80.));
                this.motion.look(dx / px(98.), dy / px(60.));
                this.clock.after_input(w);
            }))
            .child(
                artwork("flight-reflection.svg")
                    .absolute()
                    .left(px(9.))
                    .top(px(11.))
                    .subpixel_offset(point(px(-5. * x), px(-1.5 * y)))
                    .w(px(178.))
                    .h(px(106.))
                    .opacity((0.62 + lift * 0.043).clamp(0.20, 0.82)),
            )
            .child(card);
        let empty = col()
            .flex_1()
            .w_full()
            .items_center()
            .justify_center()
            .pb(px(8.))
            .child(art);
        let words = col()
            .relative()
            .items_center()
            .child(self.paper.marker(paper::Region::Words))
            .child(
                div()
                    .mt(px(13.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_size(px(18.))
                    .child(title),
            )
            .child(
                div()
                    .mt(px(7.))
                    .text_size(px(14.))
                    .text_color(rgb(GRAY))
                    .child(desc),
            );
        let words = if is_search {
            words.child(
                button("clear-search", "清除搜索", false)
                    .mt(px(23.))
                    .on_click(cx.listener(|this, _, w, cx| this.clear_search(w, cx))),
            )
        } else if self.list.tab == Tab::All {
            let link = f.heat(Hot::Link);
            let torrent = f.heat(Hot::Torrent);
            words.child(
                row()
                    .mt(px(24.))
                    .gap(px(13.))
                    .text_size(px(14.))
                    .child(
                        watch(row().id("add-link"), Hot::Link, cx)
                            .cursor_pointer()
                            .rounded(px(11.))
                            .relative()
                            .bg(glass::accent())
                            .border_1()
                            .border_color(rgba(0x0959f742))
                            .child(glass::crystal(10., 0.55 + 0.45 * link))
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
                            .min_w(px(110.))
                            .justify_center()
                            .child("添加链接")
                            .on_click(
                                cx.listener(|this, _, w, cx| this.open_new(String::new(), w, cx)),
                            ),
                    )
                    .child(
                        watch(row().id("add-torrent"), Hot::Torrent, cx)
                            .cursor_pointer()
                            .rounded(px(11.))
                            .border_1()
                            .relative()
                            .border_color(rgba(0xffffffcf))
                            .bg(glass::clear())
                            .child(glass::crystal(10., 0.72 + 0.27 * torrent))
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
                            .min_w(px(110.))
                            .justify_center()
                            .child("打开种子")
                            .on_click(cx.listener(|this, _, w, cx| this.pick_torrent(w, cx))),
                    ),
            )
        } else {
            words
        };
        empty.child(words)
    }
    fn footer(&self, window: &Window, cx: &mut Context<Self>) -> Div {
        let clarity = 1. - glass::frost(self.transparency());
        let wide = chrome::content_size(window).width >= px(1160.);
        let speed = |glyph, color, tint, value| {
            row()
                .flex_shrink_0()
                .gap(px(8.))
                .child(
                    row()
                        .justify_center()
                        .size(px(23.))
                        .rounded_full()
                        .bg(Rgba {
                            a: 0.67,
                            ..rgb(tint)
                        })
                        .child(icon(glyph, 15., color)),
                )
                .child(
                    div()
                        .when(cfg!(windows), |d| d.font_family("Segoe UI"))
                        .min_w(px(59.))
                        .text_size(px(13.))
                        .font_weight(FontWeight::MEDIUM)
                        .child(rate(value)),
                )
        };
        let (down, up) = self.rates.total();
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
            .border_color(rgba(0xffffffef))
            .bg(glass::control(clarity))
            .shadow(glass::lift(clarity))
            .child(glass::crystal(14., clarity))
            .px(px(11.))
            .text_size(px(13.))
            .gap(px(7.))
            .text_color(rgb(MUTED))
            .child(speed("arrow-down", BLUE, 0xe8f3ff, down))
            .child(div().w(px(6.)))
            .child(speed("arrow-up", GREEN, 0xe6f8f4, up))
            .when(wide && self.rates.throughput.len() >= 6, |d| {
                d.child(
                    div()
                        .w(px(110.))
                        .min_w(px(12.))
                        .child(panels::speed_chart(&self.rates.throughput, true)),
                )
            })
            .child(div().flex_1().min_w_0())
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
                    .rounded(px(13.))
                    .shadow(vec![elevation(0x1e427131, 8., 26., -4.)])
                    .border_1()
                    .border_color(rgba(0xffffffed))
                    .bg(glass::sheet())
                    .child(glass::rim(12., 0.71))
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
        let snapshot = self.rows_view();
        let visible = snapshot.rows.clone();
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
        let settings_opacity = self.tuning_opacity(window);
        self.advance_wheel(window, visible.is_empty());
        let f = self.motion_frame(window, visible.is_empty());
        let count = visible.len();
        self.paper_frame(window, count == 0);
        let frost = glass::frost(self.transparency());
        let clarity = 1. - frost;
        let toolbar = (!visible.is_empty()).then(|| self.tools(&snapshot, cx));
        let empty = visible.is_empty();
        let center = if empty {
            self.empty(&f, cx).into_any_element()
        } else {
            self.task_rows(visible, f.page, cx)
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
            self.confirm
                .as_ref()
                .map(|prompt| self.confirm_view(prompt, cx))
        };
        col()
            .relative()
            .size_full()
            .group("download-window")
            .track_focus(&self.focus)
            .text_size(px(14.))
            .bg(gradient(164., 0xeaf3ff, 0xd6e8ff))
            .text_color(rgb(INK))
            .capture_key_down(cx.listener(Self::key))
            .capture_key_up(cx.listener(Self::appearance_key_up))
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
            .when(clarity > 0., |d| {
                d.child(
                    artwork("ice.svg")
                        .absolute()
                        .inset_0()
                        .size_full()
                        .object_fit(ObjectFit::Fill)
                        .opacity(clarity),
                )
            })
            .when(frost > 0., |d| d.child(glass::backdrop(frost, 15., 0.)))
            .child(self.title(&f, window, cx))
            .child(
                row()
                    .w_full()
                    .flex_1()
                    .min_h_0()
                    .child(self.navigation(&f, snapshot.counts, window, cx))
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
                                    .rounded(px(18.))
                                    .bg(glass::pane(frost))
                                    .border_1()
                                    .border_color(rgba(0xffffffcc))
                                    .shadow(vec![
                                        elevation(0x178cff17, 8., 24., -6.),
                                        elevation(0x225cf00a, 1., 5., 0.),
                                    ])
                                    .when(clarity > 0., |d| {
                                        d.child(
                                            artwork("refraction.svg")
                                                .absolute()
                                                .inset_0()
                                                .size_full()
                                                .rounded(px(17.))
                                                .object_fit(ObjectFit::Fill)
                                                .opacity(clarity),
                                        )
                                    })
                                    .child(glass::crystal(17., clarity))
                                    .overflow_hidden()
                                    .children(toolbar)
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
                                            .overflow_hidden()
                                            .child(self.paper.marker(paper::Region::Surface))
                                            .when(self.effects().flowers, |d| {
                                                d.child(self.paper.flowers())
                                                    .when(empty, |d| d.child(self.sprig()))
                                                    .on_mouse_down(
                                                        MouseButton::Left,
                                                        cx.listener(move |this, e, w, cx| {
                                                            this.blank_click(e, count, w, cx)
                                                        }),
                                                    )
                                            })
                                            .when(empty, |d| {
                                                d.top(px(20. * (1. - f.page)))
                                                    .opacity(0.30 + 0.70 * f.page)
                                            })
                                            .child(center),
                                    )
                                    .child(self.footer(window, cx)),
                            ),
                    ),
            )
            .child(self.paper_overlay(cx))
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
                            a: 0.19 * f.dialog * settings_opacity,
                            ..rgb(0x1a3051)
                        })
                        .when(settings_opacity > 0., |d| {
                            d.child(glass::backdrop(
                                f.dialog * settings_opacity,
                                7. + frost * 5.,
                                0.,
                            ))
                        })
                        .child(
                            div()
                                .relative()
                                .top(px(f.sheet_lift()))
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
                        .when(self.modal(), |d| d.top(px(69. - 12. * (1. - f.toast))))
                        .when(!self.modal(), |d| d.bottom(px(80. - 12. * (1. - f.toast))))
                        .opacity(f.toast)
                        .w_full()
                        .justify_center()
                        .child(
                            row()
                                .id("toast")
                                .block_mouse_except_scroll()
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
                                    cx.stop_propagation();
                                    this.toast = None;
                                    cx.notify();
                                })),
                        ),
                )
            })
    }
}
