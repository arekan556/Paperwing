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

const SELECTION_END: u32 = 0xaec5ff79;

impl Desktop {
    pub(super) fn task_rows(
        &self,
        visible: std::rc::Rc<[usize]>,
        page: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let items = uniform_list(
            "transfers",
            visible.len(),
            cx.processor(move |this, range: std::ops::Range<usize>, window, cx| {
                let animate = !this.modal() && this.motion_enabled(window);
                range
                    .filter_map(|index| this.store.tasks().get(*visible.get(index)?))
                    .enumerate()
                    .map(|(index, task)| {
                        let (y, opacity) = motion::row_entry(page, index);
                        this.task_row(task, animate, cx).top(px(y)).opacity(opacity)
                    })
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
                    .bg(rgba(0x6688b81d)),
            )
            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                let keys = event.modifiers();
                this.focus.focus(window);
                this.list.select(
                    this.store.tasks(),
                    &gid,
                    shortcut_pressed(&keys),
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
                                d.bg(glass::accent()).child(icon("check", 13., WHITE))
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
                self.rates.reading(&task.gid),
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
                let wash = glass::tint(146., 0xcbe6ffad, SELECTION_END).opacity(alpha);
                window.paint_quad(
                    fill(pane, wash)
                        .corner_radii(radius)
                        .border_widths(edge)
                        .border_color(Rgba {
                            a: 0.18 * alpha,
                            ..rgb(BLUE)
                        }),
                );
                window.paint_quad(
                    fill(
                        pane.inset(edge),
                        glass::tint(180., 0xffffff63, 0xffffff00).opacity(alpha),
                    )
                    .corner_radii(radius - edge),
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
        .bg(glass::tint(154., 0xffffffb8, tint))
        .shadow(vec![elevation(0x294c8013, 2., 5., -1.)])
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
            // Preserve the original four-pixel inset and all hit targets.
            .px(px(4.))
            .child(
                div()
                    .absolute()
                    .left_0()
                    .w(px(1.))
                    .h(px(if compact { 13. } else { 16. }))
                    .bg(rgba(0x526e9c36)),
            )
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
        RowAction::Delete if tab == Tab::Trash => (
            "trash",
            if cfg!(windows) {
                "永久删除…"
            } else {
                "仅删除记录…"
            },
            RED,
        ),
        RowAction::Delete => ("trash", "移至回收站", RED),
    };
    row()
        .id(name)
        .justify_center()
        .w(px(36.))
        .h(px(if compact { 24. } else { 28. }))
        .rounded(px(8.))
        .border_1()
        .border_color(rgba(0x00000000))
        .tab_index(0)
        .cursor_pointer()
        .hover(|d| {
            d.bg(if color == RED {
                glass::tint(155., 0xfff8f9ef, 0xffdae3cf)
            } else {
                glass::tint(155., 0xffffffec, 0xd4e6ffc9)
            })
        })
        .active(|d| d.bg(rgb(if color == RED { 0xffdbe0 } else { 0xd0e4ff })))
        .focus(|d| {
            d.bg(rgba(0xffffffb0))
                .border_color(rgb(if color == RED { RED } else { BLUE }))
        })
        .when(show_tips, |d| {
            d.tooltip(move |window, cx| Tooltip::new(label).build(window, cx))
        })
        .child(icon(name, if compact { 15. } else { 17. }, color).text_color(glyph_color(color)))
        .on_click(cx.listener(move |this, _, window, cx| {
            cx.stop_propagation();
            this.row_action(&gid, action, window, cx);
        }))
}

fn glyph_color(color: u32) -> Rgba {
    // The action strip has no opaque background to lift its thin strokes.
    rgb(color).blend(Rgba {
        a: if color == GREEN { 0.30 } else { 0.15 },
        ..rgb(INK)
    })
}

// Preserve the accent on icons and bars, but deepen 12px text enough to
// stay legible against both its tinted badge and the selected-row surface.
fn caption_color(color: u32) -> Rgba {
    rgb(color).blend(Rgba {
        a: match color {
            GREEN => 0.55,
            GRAY => 0.45,
            _ => 0.40,
        },
        ..rgb(INK)
    })
}

fn transfer_notes(task: &Task, reading: rates::Reading) -> (Option<String>, Option<u64>) {
    // Rates publish once per second. The task can change state in between.
    let eta = reading
        .seconds
        .filter(|_| task.status == Status::Active && task.done < task.total);
    (task.peer_status(reading.download), eta)
}

fn summary(
    task: &Task,
    reading: rates::Reading,
    compact: bool,
    animate: bool,
    clock: FrameClock,
    controls: Div,
) -> Div {
    let (color, tint) = match task.status {
        Status::Active => (BLUE, 0xdbe9ff),
        Status::Waiting | Status::Paused | Status::Removed => (GRAY, 0xe6ecf6),
        Status::Error => (RED, 0xffe2ea),
        Status::Complete | Status::Seeding => (GREEN, 0xd8f6ec),
    };
    let label = caption_color(color);
    let has_progress = !task.status.is_finished() && task.status != Status::Removed;
    let title = row()
        .w_full()
        .min_w_0()
        .overflow_hidden()
        .gap(px(12.))
        .child(
            filename::label("task-name", &task.name)
                .flex_1()
                .text_size(px(if compact { 13. } else { 14. }))
                .text_color(rgb(INK))
                .font_weight(FontWeight::MEDIUM),
        )
        .when(
            matches!(task.status, Status::Active | Status::Seeding),
            |d| {
                let speed = if task.status == Status::Active {
                    reading.download
                } else {
                    reading.upload
                };
                d.child(
                    div()
                        .flex_shrink_0()
                        // Reserve the whole rate, including a unit change,
                        // so a new sample never reflows a long filename.
                        .min_w(px(88.))
                        .whitespace_nowrap()
                        .text_right()
                        .text_size(px(if compact { 12. } else { 13. }))
                        .text_color(label)
                        .font_weight(FontWeight::SEMIBOLD)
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
                .rounded(px(6.))
                .text_color(label)
                .bg(glass::tint(155., 0xffffff94, (tint << 8) | 0xce))
                .child(task.status.label()),
        );
    let mut info = row().min_w_0().flex_1().overflow_hidden().gap(px(8.));
    if has_progress {
        let size = if task.total == 0 {
            format!("已下载 {}", bytes(task.done))
        } else {
            info = info.child(
                div()
                    .flex_shrink_0()
                    .min_w(px(45.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(label)
                    .child(percentage(task.progress(), task.done, task.total)),
            );
            format!("{} / {}", bytes(task.done), bytes(task.total))
        };
        info = info.child(div().flex_shrink_0().child(size));
        let (report, eta) = transfer_notes(task, reading);
        // Keep a separate right-aligned slot for the ETA. Only the variable
        // length peer/error message should give up space in a narrow window.
        let note = div().min_w_0().flex_1().truncate().text_right();
        info = info.child(if task.status == Status::Error {
            note.text_color(label)
                .child(panels::error_summary(&task.error))
        } else if let Some(text) = report {
            note.text_color(rgb(0x405d88)).child(text)
        } else {
            note
        });
        if let Some(seconds) = eta {
            info = info.child(
                div()
                    .min_w(px(78.))
                    .truncate()
                    .text_right()
                    .child(format!("剩余 {}", format_eta(seconds))),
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
        .overflow_hidden()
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
        Status::Active => gradient(90., 0x4459ed, 0x269efa),
        Status::Paused | Status::Waiting => gradient(90., 0x899dbb, 0xa0b4d0),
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
            window.paint_quad(fill(bounds, rgba(0x5778a526)).corner_radii(radius));
            if shown > 0. {
                bounds.size.width *= shown;
                let radius = radius.min(bounds.size.width * 0.5);
                window.paint_quad(fill(bounds, paint).corner_radii(radius));
                if active && !compact {
                    // The highlight moves with the confirmed fill, with no
                    // extra animation or frame requests when a transfer stalls.
                    window.paint_quad(
                        fill(bounds, glass::tint(180., 0xffffff34, 0xffffff00))
                            .corner_radii(radius),
                    );
                }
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
    fn captions_and_controls_stay_readable_over_a_selected_row() {
        use super::{
            BLUE, GRAY, GREEN, RED, Rgba, SELECTION_END, caption_color, glyph_color, rgb, rgba,
        };

        fn luminance(c: Rgba) -> f32 {
            let linear = |v: f32| {
                if v <= 0.04045 {
                    v / 12.92
                } else {
                    ((v + 0.055) / 1.055).powf(2.4)
                }
            };
            0.2126 * linear(c.r) + 0.7152 * linear(c.g) + 0.0722 * linear(c.b)
        }

        // Sample the darker lower-right pane under the blue end of the
        // selection, without relying on any reflected light or hover fill.
        let selected = rgb(0xc6d7f8).blend(rgba(SELECTION_END));
        let contrast = |c| (luminance(selected) + 0.05) / (luminance(c) + 0.05);
        for color in [BLUE, GRAY, RED, GREEN] {
            assert!(contrast(caption_color(color)) >= 4.5, "caption {color:#x}");
            assert!(contrast(glyph_color(color)) >= 3., "icon {color:#x}");
        }
    }

    #[test]
    fn a_long_peer_report_cannot_elide_the_time_remaining() {
        let task = super::Task {
            status: Status::Active,
            total: 4096,
            done: 1024,
            peers: Some(crate::model::PeerPhase::Ed2k {
                tried: 1500,
                connecting: 24,
                waiting: 127,
                transferring: 16,
            }),
            ..Default::default()
        };
        let reading = super::rates::Reading {
            download: 1024,
            seconds: Some(9),
            ..Default::default()
        };
        let (report, eta) = super::transfer_notes(&task, reading);
        assert_eq!(eta, Some(9));
        let report = report.unwrap();
        assert!(report.contains("127") && report.contains("16"));
        assert!(!report.contains("00:00:09"));
    }

    #[test]
    fn a_previous_eta_never_survives_pause_unknown_size_or_final_bytes() {
        let reading = super::rates::Reading {
            download: 1024,
            seconds: Some(9),
            ..Default::default()
        };
        for (status, total, done) in [
            (Status::Paused, 4096, 1024),
            (Status::Waiting, 4096, 1024),
            (Status::Active, 0, 0),
            (Status::Active, 4096, 4096),
        ] {
            let task = super::Task {
                status,
                total,
                done,
                ..Default::default()
            };
            assert_eq!(super::transfer_notes(&task, reading).1, None);
        }
    }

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
