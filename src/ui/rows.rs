//! Realize only the rows in the viewport. Events bind to a stable transfer ID,
//! since progress sorting can change a row's position between two clicks.
mod progress;

use super::pacing::FrameClock;
use super::*;
use gpui_component::{scroll::Scrollbar, tooltip::Tooltip};
use motion::Tween;
use progress::Progress;
pub(super) use progress::percentage;
use std::time::Instant;

impl Desktop {
    pub(super) fn task_rows(&self, visible: Vec<usize>, cx: &mut Context<Self>) -> AnyElement {
        let items = uniform_list(
            "transfers",
            visible.len(),
            cx.processor(move |this, range: std::ops::Range<usize>, window, cx| {
                let animate = !this.modal() && this.motion_enabled(window);
                range
                    .filter_map(|index| this.store.tasks().get(*visible.get(index)?))
                    .map(|task| this.task_row(task, animate, cx))
                    .collect()
            }),
        )
        .track_scroll(self.scroll.clone())
        .size_full();
        div()
            .relative()
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_hidden()
            .tab_group()
            .child(items)
            .child(Self::wheel_input(cx))
            .child(Scrollbar::vertical(&self.scroll))
            .into_any_element()
    }

    fn task_row(&self, task: &Task, animate: bool, cx: &Context<Self>) -> Stateful<Div> {
        let selected = self.list.selected(&task.gid);
        let gid = task.gid.clone();
        let checkbox_gid = gid.clone();
        let compact = self.compact;
        row()
            .id(SharedString::from(gid.clone()))
            .group("transfer")
            .relative()
            .h(px(if compact { 60. } else { 88. }))
            .w_full()
            .pl(px(20.))
            .pr(px(12.))
            .gap(px(12.))
            .child(row_highlight(selected, animate, self.clock.clone()))
            .child(
                div()
                    .absolute()
                    .bottom_0()
                    .left(px(20.))
                    .right(px(12.))
                    .h(px(1.))
                    .bg(rgba(0x638bb026)),
            )
            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                let keys = event.modifiers();
                this.focus.focus(window);
                this.list.select(
                    this.store.tasks(),
                    &gid,
                    keys.control || keys.platform,
                    keys.shift,
                );
                if event.click_count() == 2 && !keys.modified() {
                    this.row_action(&gid, RowAction::Details, window, cx);
                }
                cx.notify();
            }))
            .child(
                row()
                    .id("select")
                    .flex_shrink_0()
                    .justify_center()
                    .size(px(24.))
                    .cursor_pointer()
                    .child(
                        row()
                            .justify_center()
                            .size(px(15.))
                            .rounded(px(4.))
                            .border_1()
                            .bg(rgba(0xffffff85))
                            .border_color(rgb(if selected { BLUE } else { 0xaebfd6 }))
                            .group_hover("transfer", |d| {
                                d.border_color(rgb(if selected { BLUE } else { 0x8eb5f2 }))
                            })
                            .when(selected, |d| {
                                d.bg(gradient(155., 0x3794ff, 0x1261ef))
                                    .child(icon("check", 13., WHITE))
                            }),
                    )
                    .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                        cx.stop_propagation();
                        this.focus.focus(window);
                        this.list.select(
                            this.store.tasks(),
                            &checkbox_gid,
                            true,
                            event.modifiers().shift,
                        );
                        cx.notify();
                    })),
            )
            .child(file_tile(task.category(), compact))
            .child(summary(
                task,
                compact,
                animate,
                self.clock.clone(),
                self.action_strip(task, cx),
            ))
    }
}

fn row_highlight(selected: bool, animate: bool, clock: FrameClock) -> impl IntoElement {
    // The checkbox's group hover invalidates the row on pointer crossings.
    // Sample only in paint, never when uniform_list measures its first item.
    canvas(
        |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
        move |bounds, hitbox, window, _| {
            let target = if selected {
                1.
            } else if hitbox.is_hovered(window) {
                0.45
            } else {
                0.
            };
            let alpha = if animate {
                window.with_global_id("highlight".into(), |id, window| {
                    window.with_element_state(id, |state: Option<Tween>, window| {
                        let now = Instant::now();
                        let mut fade = state.unwrap_or_default();
                        if state.is_none() {
                            fade.jump(target);
                        }
                        fade.move_to(target, 120., now);
                        let value = fade.sample(now);
                        if (value - target).abs() > 0.001 {
                            clock.request(window);
                        }
                        (value, fade)
                    })
                })
            } else {
                target
            };
            if alpha > 0. {
                // Inset just the material. The entire row remains clickable,
                // and adjacent selections still have a visible gutter.
                let mut pane = bounds.inset(px(3.));
                pane.origin.x += px(5.);
                pane.size.width -= px(10.);
                let radius = px(14.);
                let edge = px(1. / window.scale_factor());
                let wash = glass::tint(154., 0xdaf3ffc8, 0xafd4ffb5).opacity(alpha);
                window.paint_quad(
                    fill(pane, wash)
                        .corner_radii(radius)
                        .border_widths(edge)
                        .border_color(Rgba {
                            a: 0.24 * alpha,
                            ..rgb(0x5594df)
                        }),
                );
                window.paint_quad(
                    fill(
                        pane.inset(edge),
                        glass::tint(174., 0xffffff50, 0xffffff00).opacity(alpha),
                    )
                    .corner_radii(radius - edge)
                    .border_widths(edge)
                    .border_color(Rgba {
                        a: 0.78 * alpha,
                        ..rgb(WHITE)
                    }),
                );
            }
        },
    )
    .absolute()
    .inset_0()
}

fn file_tile(category: Category, compact: bool) -> Div {
    let (name, tint) = match category {
        Category::Video => ("video.svg", 0xded7ffc4),
        Category::Music => ("music.svg", 0xffdae6c4),
        Category::Archive => ("archive.svg", 0xffe8bec4),
        Category::Document => ("document.svg", 0xc6e3ffc4),
        Category::Program => ("program.svg", 0xbdeee9c4),
        Category::Other => ("other.svg", 0xdce5f2c4),
    };
    row()
        .flex_shrink_0()
        .justify_center()
        .size(px(if compact { 34. } else { 46. }))
        .rounded(px(if compact { 9. } else { 12. }))
        .border_1()
        .border_color(rgba(0xffffffca))
        .bg(glass::tint(150., 0xffffffce, tint))
        .shadow(vec![elevation(0x294c801a, 2., 6., -1.)])
        .child(
            artwork(name)
                .w(px(if compact { 22. } else { 30. }))
                .h(px(if compact { 24. } else { 33. })),
        )
}

fn actions(tab: Tab, status: Status) -> impl Iterator<Item = RowAction> {
    use RowAction::*;
    let first = match status {
        Status::Active | Status::Waiting | Status::Seeding => Pause,
        Status::Paused => Resume,
        Status::Error => Retry,
        Status::Complete => Verify,
        Status::Removed => Restore,
    };
    let normal = tab != Tab::Trash && status != Status::Removed;
    [
        Some(first),
        normal.then_some(Folder),
        normal.then_some(Copy),
        Some(Details),
        Some(Delete),
    ]
    .into_iter()
    .flatten()
}

impl Desktop {
    fn action_strip(&self, task: &Task, cx: &Context<Self>) -> Div {
        let compact = self.compact;
        row()
            .flex_shrink_0()
            .relative()
            .h(px(if compact { 28. } else { 32. }))
            .px(px(3.))
            .rounded_full()
            .bg(glass::tint(165., 0xffffffac, 0xeef6ff85))
            .border_1()
            .border_color(rgba(0xa7bfd878))
            .shadow(vec![elevation(0x1133760d, 1., 4., 0.)])
            .group_hover("transfer", |d| {
                d.bg(glass::tint(150., 0xfffffff5, 0xe3f1ffb0))
                    .border_color(rgba(0x95b6de80))
            })
            .children(actions(self.list.tab, task.status).map(|action| {
                action_button(
                    task.gid.clone(),
                    action,
                    self.list.tab,
                    !self.modal(),
                    compact,
                    cx,
                )
            }))
    }
}

fn action_button(
    gid: String,
    action: RowAction,
    tab: Tab,
    show_tips: bool,
    compact: bool,
    cx: &Context<Desktop>,
) -> Stateful<Div> {
    let (name, label, color) = match action {
        RowAction::Resume => ("play", "继续下载", BLUE),
        RowAction::Pause => ("pause", "暂停", BLUE),
        RowAction::Folder => ("folder", "打开所在文件夹", GRAY),
        RowAction::Copy => ("link", "复制下载地址", GRAY),
        RowAction::Verify => ("check-circle", "校验文件", BLUE),
        RowAction::Retry => ("retry", "重试", BLUE),
        RowAction::ChangeSource => ("link", "更换链接", BLUE),
        RowAction::Restore => ("undo", "还原记录", BLUE),
        RowAction::Details => ("info", "任务详情", GRAY),
        RowAction::Delete if tab == Tab::Trash => ("trash", "永久删除记录", RED),
        RowAction::Delete => ("trash", "移至回收站", RED),
    };
    row()
        .id(name)
        .justify_center()
        .w(px(36.))
        .h(px(if compact { 24. } else { 28. }))
        .rounded_full()
        .tab_index(0)
        .cursor_pointer()
        .hover(|d| {
            d.bg(if color == RED {
                glass::tint(155., 0xfff6f7f5, 0xffd7def0)
            } else {
                glass::tint(155., 0xfffffff5, 0xb0dbfff0)
            })
        })
        .active(|d| d.bg(rgb(if color == RED { 0xffdbe0 } else { 0xd0e4ff })))
        .focus(|d| d.bg(rgb(0xdfeeff)))
        .when(show_tips, |d| {
            d.tooltip(move |window, cx| Tooltip::new(label).build(window, cx))
        })
        .child(icon(name, if compact { 15. } else { 17. }, color))
        .on_click(cx.listener(move |this, _, window, cx| {
            cx.stop_propagation();
            this.row_action(&gid, action, window, cx);
        }))
}

// Preserve the accent on icons and bars, but deepen 12px text enough to
// stay legible against both its tinted badge and the selected-row surface.
fn caption_color(color: u32) -> Rgba {
    rgb(color).blend(Rgba {
        a: match color {
            GREEN => 0.47,
            GRAY => 0.38,
            _ => 0.32,
        },
        ..rgb(INK)
    })
}

fn summary(task: &Task, compact: bool, animate: bool, clock: FrameClock, controls: Div) -> Div {
    let (glyph, color, tint) = match task.status {
        Status::Active => ("arrow-down", BLUE, 0xeaf3ff),
        Status::Waiting => ("clock", GRAY, 0xf0f4f9),
        Status::Paused => ("pause", GRAY, 0xf0f4f9),
        Status::Error => ("alert", RED, 0xffeef1),
        Status::Removed => ("trash", GRAY, 0xf0f4f9),
        Status::Complete => ("check-circle", GREEN, 0xe6f8f2),
        Status::Seeding => ("arrow-up", GREEN, 0xe6f8f2),
    };
    let label = caption_color(color);
    let has_progress = !task.status.is_finished() && task.status != Status::Removed;
    let title = row()
        .gap(px(16.))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(px(if compact { 13. } else { 14. }))
                .text_color(rgb(INK))
                .font_weight(FontWeight::MEDIUM)
                .child(task.name.clone()),
        )
        .when(
            matches!(task.status, Status::Active | Status::Seeding),
            |d| {
                let speed = if task.status == Status::Active {
                    task.speed
                } else {
                    task.upload
                };
                d.child(
                    div()
                        .flex_shrink_0()
                        .text_color(label)
                        .font_weight(FontWeight::MEDIUM)
                        .child(rate(speed)),
                )
            },
        )
        .child(
            row()
                .flex_shrink_0()
                .gap(px(4.))
                .h(px(if compact { 18. } else { 21. }))
                .px(px(7.))
                .rounded_full()
                .text_color(label)
                .bg(glass::tint(157., 0xffffffae, (tint << 8) | 0xe0))
                .child(icon(glyph, 13., color))
                .child(task.status.label()),
        );
    let mut info = row().min_w_0().flex_1().gap(px(10.));
    if has_progress {
        let size = if task.total == 0 {
            format!("已下载 {}", bytes(task.done))
        } else {
            info = info.child(
                div()
                    .flex_shrink_0()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(label)
                    .child(percentage(task.progress(), task.done, task.total)),
            );
            format!("{} / {}", bytes(task.done), bytes(task.total))
        };
        info = info
            .child(div().flex_shrink_0().child(size))
            .child(div().flex_1());
        if task.status == Status::Error {
            info = info.child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_color(label)
                    .child(panels::error_summary(&task.error)),
            );
        } else if let Some(status) = task.peer_status() {
            let text = if task.speed > 0 && task.done < task.total {
                format!("{status}  ·  剩余 {}", task.eta())
            } else {
                status
            };
            info = info.child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_color(rgb(0x486992))
                    .child(text),
            );
        } else if task.status == Status::Active && task.speed > 0 && task.done < task.total {
            info = info.child(
                div()
                    .min_w_0()
                    .truncate()
                    .child(format!("剩余 {}", task.eta())),
            );
        }
    } else {
        info = info.justify_between().child(bytes(task.total));
        if task.created > 0
            && let Some(time) = chrono::DateTime::from_timestamp(task.created, 0)
        {
            info = info.child(div().min_w_0().truncate().child(format!(
                "添加于 {}",
                time.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M")
            )));
        }
    }
    col()
        .min_w_0()
        .flex_1()
        .text_size(px(12.))
        .text_color(caption_color(GRAY))
        .line_height(px(18.))
        .h_full()
        .pt(px(if compact { 4. } else { 10. }))
        .pb(px(if compact { 4. } else { 9. }))
        .justify_between()
        .child(title)
        .when(has_progress && task.total > 0, |d| {
            d.child(progress_bar(task, compact, color, animate, clock))
        })
        .child(row().w_full().gap(px(14.)).child(info).child(controls))
}

fn progress_bar(
    task: &Task,
    compact: bool,
    color: u32,
    animate: bool,
    clock: FrameClock,
) -> impl IntoElement {
    let active = task.status == Status::Active;
    let target = task.progress();
    let total = task.total;
    let paint = match task.status {
        Status::Active => gradient(90., BLUE, 0x41acff),
        Status::Paused | Status::Waiting => solid_background(rgb(0xa6b6cc)),
        _ => solid_background(rgb(color)),
    };
    canvas(
        move |bounds, window, _| {
            if !animate || !active {
                return target;
            }
            // The enclosing row is keyed by gid. Prepaint skips the offscreen
            // row used for list sizing and drops state when a row scrolls away.
            window.with_global_id("progress".into(), |id, window| {
                window.with_element_state(id, |state: Option<Progress>, window| {
                    let now = Instant::now();
                    let mut bar = state.unwrap_or_else(|| Progress::new(target, total, now));
                    let shown = bar.advance(target, total, bounds.size.width.into(), now);
                    if shown < target {
                        clock.request(window);
                    }
                    (shown, bar)
                })
            })
        },
        move |mut bounds, shown, window, _| {
            let radius = bounds.size.height * 0.5;
            window.paint_quad(fill(bounds, rgba(0x6e92ba30)).corner_radii(radius));
            if shown > 0. {
                bounds.size.width *= shown;
                let radius = radius.min(bounds.size.width * 0.5);
                window.paint_quad(fill(bounds, paint).corner_radii(radius));
            }
        },
    )
    .w_full()
    .h(px(if compact { 3. } else { 5. }))
}

#[cfg(test)]
mod tests {
    use super::{Category, RowAction::*, Status, Tab, actions};

    #[test]
    fn unfinished_rows_keep_the_same_controls_in_all_and_downloading() {
        for tab in [Tab::All, Tab::Downloading] {
            for status in [Status::Active, Status::Waiting] {
                assert!(matches!(
                    actions(tab, status).collect::<Vec<_>>().as_slice(),
                    [Pause, Folder, Copy, Details, Delete]
                ));
            }
            assert!(matches!(
                actions(tab, Status::Paused).collect::<Vec<_>>().as_slice(),
                [Resume, Folder, Copy, Details, Delete]
            ));
            assert!(matches!(
                actions(tab, Status::Error).collect::<Vec<_>>().as_slice(),
                [Retry, Folder, Copy, Details, Delete]
            ));
        }
    }

    #[test]
    fn finished_rows_keep_the_same_controls_in_all_and_finished() {
        for tab in [Tab::All, Tab::Finished] {
            assert!(matches!(
                actions(tab, Status::Complete)
                    .collect::<Vec<_>>()
                    .as_slice(),
                [Verify, Folder, Copy, Details, Delete]
            ));
            assert!(matches!(
                actions(tab, Status::Seeding).collect::<Vec<_>>().as_slice(),
                [Pause, Folder, Copy, Details, Delete]
            ));
        }
    }

    #[test]
    fn trash_has_one_delete_and_categories_keep_their_controls() {
        assert!(matches!(
            actions(Tab::Trash, Status::Removed)
                .collect::<Vec<_>>()
                .as_slice(),
            [Restore, Details, Delete]
        ));
        assert!(matches!(
            actions(Tab::Category(Category::Video), Status::Active)
                .collect::<Vec<_>>()
                .as_slice(),
            [Pause, Folder, Copy, Details, Delete]
        ));
    }
}
